//! 터미널 브리지 — Swift
//! `Sources/BeamLinkTerminal/TerminalBridge.swift` 를 옮긴 뒤 연결 여러 개를 받도록 넓혔다.
//!
//! 원격 클라이언트의 TERMINAL_* control 메시지를 런타임 명령으로 넘기고, 런타임 화면 조각을
//! 0x03 스트림(TerminalStreamFrame)으로, 런타임 이벤트를 TERMINAL_EVENT 로 내보낸다.
//!
//! - 런타임 이벤트 소비자는 브리지 수명 동안 하나다. 연결 하나는 **링크** 하나다(번호 = 세션이
//!   붙인 연결 번호). 링크마다 전송·0x03 스트림 상태·보는 터미널·혼잡 상태를 따로 둔다.
//! - 소유권은 Host 개념이다(BLT1 은 어느 연결이 보냈는지 모른다): 터미널마다 control attach 한
//!   링크 번호를 기록한다. PTY 쓰기 명령은 도착한 링크가 소유자와 다르면 `CONTROLLER_STALE`.
//!   소유 링크가 이미 끝났으면 다음 control attach 는 조용히 선점한다(takeover=true).
//! - 링크가 끝날 때: 다른 링크가 살아 있으면 그 링크가 소유한 터미널만 런타임에서 놓는다
//!   (`terminal.release`, 다른 링크가 보는 터미널은 기록만 지운다). 살아 있는 링크가 없으면 옛
//!   동작대로 다음 링크가 넘겨받을 때 `terminal.release_all` 을 먼저 보낸다(fence).
//! - 같은 링크의 control attach 는 도착 즉시 터미널별로 기록하고, 뒤따르는 같은 링크의
//!   쓰기·attach 는 그 결과를 기다린다. 소유자 자신의 재attach 는 캐시된 성공 봉투로 답한다.
//! - 화면 조각은 그 터미널을 attach·resync 한 링크에만 보낸다. 링크마다 미송신 바이트가
//!   512 KiB 를 넘으면 delta 를 버리고(snapshot 은 안 버림), 64 KiB 아래로 빠지면 그 링크에
//!   터미널마다 `frame.overflow` 를 한 번 보낸다.
//! - 원격 클라이언트가 보낼 수 있는 명령은 [`REMOTE_CLIENT_COMMANDS`] 뿐이다.
//!
//! 번호 없는 옛 메서드(`session_started`·`connection_took_over`·`handle` 등)는 링크 하나를
//! 넘겨받을 때마다 번호를 올리는 단일 연결 모델 그대로다(시험·진단용).
//!
//! Swift 의 Task 는 스레드로 옮겼다: 요청 하나 = 스레드 하나, 스트림 열기·fence·attach 완료는
//! [`Signal`] 로 기다린다.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;
use std::time::Duration;

use beamlink_protocol::{
    ControlMessage, ControlMessageType, Json, TerminalFrameKind, TerminalStreamFrame, Uuid,
    parse_json,
};

use super::json::{JsonObject, field, swift_json_escaped};
use super::runtime::{
    RUNTIME_REQUEST_TIMEOUT, RuntimeDiagnostics, RuntimeError, RuntimeEvent, RuntimeSupervisor,
};
use super::workspace::{WorkspaceGuiLink, WorkspaceSink, raw_terminal_id};
use crate::clock::Clock;

/// 미송신 프레임 바이트가 이보다 많으면 delta 를 버린다(1 Mbit/s 에서 약 4초 지연).
pub const FRAME_BYTES_IN_FLIGHT_HIGH_WATER: usize = 512 * 1024;
/// 이보다 적어지면 버린 터미널에 새 화면을 요청한다.
pub const FRAME_BYTES_IN_FLIGHT_LOW_WATER: usize = 64 * 1024;
/// 혼잡이 풀렸는지 보는 간격.
pub const CONGESTION_DRAIN_POLL: Duration = Duration::from_millis(100);
/// 스트림 재개설 시도 간격.
pub const FRAME_STREAM_REPAIR_INTERVAL: Duration = Duration::from_secs(2);
/// 전송 연결 전 보관하는 수명주기 이벤트 수.
pub const MAX_PENDING_LIFECYCLE_EVENTS: usize = 16;

/// PTY 에 쓰는 명령 — 컨트롤 연결만 보낼 수 있다.
pub const CONTROLLER_WRITE_COMMANDS: [&str; 14] = [
    "terminal.input",
    "terminal.paste",
    "terminal.resize",
    "terminal.scroll",
    "terminal.touch_scroll",
    "terminal.touch_scroll_bottom",
    "terminal.touch_tap",
    "terminal.file.write",
    "terminal.file.create",
    "terminal.file.operation",
    "terminal.file.upload.begin",
    "terminal.file.upload.chunk",
    "terminal.file.upload.finish",
    "terminal.file.upload.abort",
];

/// attach 없이 Host 도구가 답하는 명령(허브 진입점). 루트는 홈.
pub const HOST_GLOBAL_TOOL_COMMANDS: [&str; 3] = [
    "terminal.integrations.list",
    "push.register",
    "push.unregister",
];

/// 런타임 대신 Host 도구가 답하는 명령. 루트는 런타임 `terminal.context` cwd.
pub const HOST_TOOL_COMMANDS: [&str; 14] = [
    "terminal.file.list",
    "terminal.file.read",
    "terminal.file.write",
    "terminal.file.create",
    "terminal.file.operation",
    "terminal.file.upload.begin",
    "terminal.file.upload.chunk",
    "terminal.file.upload.finish",
    "terminal.file.upload.abort",
    "terminal.git.status",
    "terminal.git.worktrees",
    "terminal.git.repos",
    "terminal.git.log",
    "terminal.git.diff",
];

/// Host 자신이 답하는 원격 명령(docs/remote-machines 3단계 A·B·C). 폰은 `host.capabilities` 만 부른다
/// (웹 접속 주소를 읽으려고).
pub const HOST_COMMANDS: [&str; 3] = ["host.capabilities", "host.workspace.enable", "app.call"];

/// `host.capabilities` 가 알리는 지원 기능(`frames` — 원격 Mac 화면 프레임 모드, [`FRAMES_FEATURE`]).
pub const HOST_CAPABILITIES: [&str; 3] = ["workspace", "app", "frames"];

/// 워크스페이스 모드 연결에만 더 허용하는 gui.sock 전용 명령(런타임 관리·메타 쓰기·전체 해제는 여전히 금지).
pub const WORKSPACE_ONLY_COMMANDS: [&str; 5] = [
    "terminal.stream.open",
    "terminal.stream.close",
    "terminal.write",
    "terminal.statuses",
    "runtime.info",
];

/// 원시 스트림 레코드의 연결별 미송신 상한. 넘으면 그 터미널 스트림을 닫고 `terminal.stream.ended` 를 보낸다
/// (원시 스트림은 순서·완전성이 필요해 delta 처럼 버리지 않는다).
/*
 * 원격 Mac 원시 스트림 상한 8 MiB → 32 MiB (결함 beamlink-mac-mxorhqadvwt "원격 머신 입력이 못 쓸 정도로 느림")
 *
 * 변경 전 정책 - 연결의 미송신이 8 MiB 를 넘으면 그 터미널 스트림을 닫았다. 스트림을 열 때 런타임은 sync 뒤에
 *   화면 속 kitty 그림을 다시 보낸다(그림이 있는 xita 세션에서 5.8 MB 실측). 다시 열기(미송신 1 MiB 아래) →
 *   그림 5.8 MB + 다른 터미널 출력 + 다음 1 MB 레코드로 또 8 MiB 를 넘어 닫힘 → 다시 열기가 초당 ~7 회 이어졌고,
 *   그동안 그 터미널의 입력 에코가 계속 버려졌다(Mac app.log 1,100+ 회, 7.3~8.3 MB).
 * 변경 후 정책 - 상한을 32 MiB 로 올린다. 열 때 한 번 몰리는 sync·그림(수 MB)은 정상 전송으로 지나가고, 상대가
 *   정말 받지 못하는 연결만 32 MiB 에서 닫는다. 다시 열기 조건(RAW_RESUME_BYTES)은 그대로.
 * 변경 이유 - 그림이 있는 터미널을 다른 Mac 에서 열면 입력이 쓸 수 없을 만큼 느려졌다(폰은 렌더된 화면만 받아 무관).
 * 영향 범위 - 원격 Mac(워크스페이스 모드) 연결의 원시 스트림 닫힘 판단만. 연결당 보낼 대기 메모리가 최대 32 MiB.
 *   폰 delta 경로는 그대로.
 */
pub const RAW_BYTES_IN_FLIGHT_LIMIT: usize = 32 * 1024 * 1024;

/*
 * 원격 Mac 원시 스트림: 혼잡하면 최신 화면으로 건너뛰기
 *
 * 변경 전 정책 - 미송신이 RAW_BYTES_IN_FLIGHT_LIMIT 를 넘을 때만 그 터미널 스트림을 닫고 클라이언트에 다시 열게
 *   했다. 그 아래로는 얼마가 밀려도 다 보냈다 — 같은 QUIC 스트림에 수 MB 가 줄 서면 그 뒤 입력 에코가 그만큼
 *   늦었다.
 * 변경 후 정책 - `rawResync` 를 알린 클라이언트에는 평소 미송신을 RAW_CONGESTION_BYTES 로 작게 묶는다. 넘으면 그
 *   터미널 바이트를 건너뛰고(폰 delta 처럼), 미송신이 RAW_RESYNC_RESUME_BYTES 아래로 내려오면 Host 가 스스로 다시
 *   구독해 최신 sync 를 보낸다(그림 세대가 같으면 그림 없이 — 클라이언트가 자기 그림을 다시 놓는다). sync 바로 뒤
 *   몰림(처음 열 때 그림 등)은 비워질 때까지 RAW_BYTES_IN_FLIGHT_LIMIT 까지 허용해 고리가 생기지 않게 한다.
 *   알리지 않은 옛 클라이언트는 지금 동작 그대로.
 * 변경 이유 - 원격 머신이어도 반응성이 조금이라도 늦으면 안 된다.
 * 영향 범위 - `rawResync` 를 알린 원격 Mac 연결의 원시 스트림. 폰·옛 클라이언트는 그대로.
 */
/// `rawResync` 클라이언트의 평소 미송신 상한 — 넘으면 그 터미널 바이트를 건너뛰고 나중에 재동기한다.
pub const RAW_CONGESTION_BYTES: usize = 1024 * 1024;

/*
 * 원시 스트림 혼잡 상한을 연결이 정한다 ("버퍼 상한만 설정으로")
 *
 * 변경 전 정책 - `rawResync` 연결의 평소 미송신 상한은 늘 RAW_CONGESTION_BYTES(1 MiB)였다.
 * 변경 후 정책 - `host.workspace.enable` 의 `rawCongestionMaxBytes` 가 있으면 그 값을
 *   [RAW_CONGESTION_MIN_BYTES, RAW_CONGESTION_MAX_BYTES] 로 잘라 그 연결의 상한으로 쓴다. 없거나 숫자가 아니면 1 MiB.
 * 변경 이유 - 원격 머신(회선)마다 알맞은 여유가 달라, 보는 쪽 앱 설정으로 고르게.
 * 영향 범위 - 그 값을 보낸 원격 Mac 연결의 평소 상한만. sync 뒤 몰림 상한(32 MiB)·재동기 기준은 그대로.
 */
/// 연결이 고를 수 있는 혼잡 상한의 아래 끝(재동기 기준 RAW_RESYNC_RESUME_BYTES 보다 넉넉히 커야 고리가 없다).
pub const RAW_CONGESTION_MIN_BYTES: usize = 512 * 1024;
/// 연결이 고를 수 있는 혼잡 상한의 위 끝(닫는 상한 RAW_BYTES_IN_FLIGHT_LIMIT 아래).
pub const RAW_CONGESTION_MAX_BYTES: usize = 16 * 1024 * 1024;

/// `rawCongestionMaxBytes` 값을 허용 범위로 자른 상한. 없거나 숫자가 아니면 RAW_CONGESTION_BYTES.
pub fn raw_congestion_limit(value: Option<&Json>) -> usize {
    value
        .and_then(Json::integer)
        .map_or(RAW_CONGESTION_BYTES, |bytes| {
            usize::try_from(bytes.max(0))
                .unwrap_or(usize::MAX)
                .clamp(RAW_CONGESTION_MIN_BYTES, RAW_CONGESTION_MAX_BYTES)
        })
}

/// 건너뛴 터미널을 Host 가 다시 구독하는 미송신 기준(이만큼 비워지면 최신 화면을 보낸다).
pub const RAW_RESYNC_RESUME_BYTES: usize = 256 * 1024;

/// sync 뒤 몰림 허용의 최소 시간 — 그림 다시 보내기 조각은 sync 와 같은 순간에 큐에 들어가 이 안에 모두 지나간다
/// (조각 사이에 미송신이 잠깐 비어도 허용을 끝내지 않는다).
pub const RAW_BURST_MIN: Duration = Duration::from_millis(50);

/*
 * sync 뒤 몰림 허용을 끝내는 때
 *
 * 변경 전 정책 - sync 를 보낸 뒤 미송신이 RAW_RESYNC_RESUME_BYTES(256 KiB) 아래로 내려올 때까지 큰 상한(32 MiB)을 썼다.
 *   그 사이 출력이 이어지면 미송신이 그 아래로 내려오지 않아 큰 상한이 풀리지 않았고, 친 글자의 에코가 최대 32 MiB 뒤에
 *   줄을 섰다. 혼잡해서 다시 보내는 화면도 sync 라 매번 이 상태로 돌아갔다.
 * 변경 후 정책 - RAW_BURST_MIN 이 지난 뒤 미송신이 그 연결의 평소 상한 아래로 내려오거나 RAW_BURST_MAX 가 지나면 끝낸다.
 *   시간이 지나 끝낼 때는 몰림 자체(그림 포함)는 이미 순서대로 다 보낸 뒤이므로 그림 세대는 그대로 둔다 — 이어지는
 *   재동기가 그림을 다시 보내는 고리에 들지 않는다.
 * 변경 이유 - 출력이 많은 화면에서도 입력이 바로 보이게.
 * 영향 범위 - `rawResync` 를 알린 원격 Mac 연결의 원시 스트림. 폰·옛 클라이언트는 그대로.
 */
/// sync 뒤 몰림 허용의 최대 시간.
pub const RAW_BURST_MAX: Duration = Duration::from_secs(1);

/*
 * 상한보다 큰 그림의 되풀이 막기
 *
 * 변경 전 정책 - sync 뒤 그림을 다 보내지 못하면 비워질 때마다 그림을 처음부터 다시 받았다. 화면 속 그림이 몰림 상한
 *   (32 MiB)보다 크면(그림 14장, 87 MB 실측) 끝날 수 없어, 그 터미널을 열어 둔 동안 수십 MB 를 계속 되풀이해 보냈다.
 * 변경 후 정책 - 구독할 때 그림을 압축해 달라고 하고(`compressImages`, 모르는 런타임은 무시한다), 그래도
 *   RAW_IMAGE_ATTEMPTS 번 다 보내지 못하면 그다음 재동기부터 그림을 빼고 화면만 받는다. 클라이언트는 이미 받은
 *   그림을 유지한다. 그림이 바뀌면 런타임이 새 그림을 보내고, 클라이언트가 터미널을 새로 열면 처음부터 센다.
 * 변경 이유 - 다른 Mac 에서 그 터미널을 보면 회선이 계속 차 입력과 스크롤이 멈춘 듯 느려졌다.
 * 영향 범위 - `rawResync` 를 알린 원격 Mac 연결. 폰·이 Mac 창·브라우저는 그대로.
 */
/// 그림 다시 보내기를 끝까지 보내 보는 횟수.
pub const RAW_IMAGE_ATTEMPTS: u32 = 2;

fn compress_images_field() -> (String, Json) {
    ("compressImages".to_string(), Json::Bool(true))
}

/// 원시 스트림 클라이언트가 `host.workspace.enable` 의 `features` 로 알리는 재동기 지원.
pub const RAW_RESYNC_FEATURE: &str = "rawResync";

/*
 * 원격 Mac 터미널 화면 프레임 모드 (2026-12-16)
 *
 * 변경 전 정책 - 워크스페이스 모드 연결의 런타임 요청은 모두 그 연결의 gui.sock 으로 갔다. 터미널 화면은 원시 PTY
 *   바이트(terminal.stream.open)로만 받았다.
 * 변경 후 정책 - `host.workspace.enable` 의 `features` 에 `frames` 를 알린 연결은 [`FRAME_MODE_COMMANDS`] 를 폰과
 *   같은 경로(runtime.sock, 보는 터미널·control 소유·혼잡 시 delta 버리기·frame.overflow)로 보낸다. 나머지 명령은
 *   그대로 gui.sock 으로. 알리지 않은 연결은 바이트 그대로.
 * 변경 이유 - 출력이 많거나 링크가 느릴 때 원시 바이트는 밀린다. 렌더된 최신 화면만 받으면 밀리지 않는다(폰이
 *   빠른 이유). 설정에서 두 방식을 바꿔 가며 비교한다.
 * 영향 범위 - `frames` 를 알린 원격 Mac 연결의 화면·입력·크기·스크롤 명령. 폰·옛 클라이언트는 그대로.
 */
/// 원격 Mac 클라이언트가 `host.workspace.enable` 의 `features` 로 알리는 화면 프레임 모드.
pub const FRAMES_FEATURE: &str = "frames";

/// 프레임 모드 연결이 폰 경로로 보내는 명령(화면 연결과 그 연결의 PTY 쓰기 — control 소유를 한 경로로 지킨다).
pub const FRAME_MODE_COMMANDS: [&str; 10] = [
    "terminal.attach",
    "terminal.release",
    "terminal.resync",
    "terminal.input",
    "terminal.paste",
    "terminal.resize",
    "terminal.scroll",
    "terminal.touch_scroll",
    "terminal.touch_scroll_bottom",
    "terminal.touch_tap",
];

/// 상한으로 닫은 터미널을 다시 열 때, 그 연결의 미송신이 이만큼 내려올 때까지 다시 열기를 미룬다.
pub const RAW_RESUME_BYTES: usize = 1024 * 1024;

/// 다시 열기를 미루는 최대 시간 — 클라이언트 요청 시한(30초 이상)보다 충분히 짧게.
pub const RAW_RESUME_WAIT: Duration = Duration::from_secs(10);

/// 한 연결이 동시에 기다리는 `app.call` 수(넘으면 바로 `BUSY`).
pub const MAX_APP_CALLS_PER_LINK: usize = 8;

/*
 * 변경 전 정책 - 원격 클라이언트 허용 목록은 폰이 쓰는 39개 명령뿐이었다.
 * 변경 후 정책 - 인증된 원격 연결에 Host 명령 `host.capabilities`·`host.workspace.enable`·`app.call` 을 더한다(42개).
 *   gui.sock 전용 명령([`WORKSPACE_ONLY_COMMANDS`])은 워크스페이스 모드를 켠 연결에만 허용한다
 *   ([`is_workspace_client_command`]). `runtime.shutdown`·`workspace.meta.set`·`terminal.release_all` 은 계속 금지.
 * 변경 이유 - 원격 머신 3단계: 다른 Mac 이 지원 확인·원격 워크스페이스·앱 소유 기능을 쓴다.
 * 영향 범위 - QUIC 원격 연결의 TERMINAL_REQUEST 허용 판단. 폰이 보내는 명령은 전과 같이 지나간다.
 */
/// 원격 클라이언트(QUIC 으로 붙은 페어링 기기)가 TERMINAL_REQUEST 로 보낼 수 있는 명령. 폰
/// (AndroidApp `TerminalRepository`·`TerminalWorkspaceScreen`·`MainActivity`·`PushRegistration`)이
/// 실제로 보내는 명령 전부 + Host 명령([`HOST_COMMANDS`]). 런타임 관리(`runtime.shutdown`)·GUI 전용
/// (`workspace.meta.set`·`terminal.stream.open/close`·`terminal.release_all` 등)은 들어 있지 않다.
pub const REMOTE_CLIENT_COMMANDS: [&str; 42] = [
    // 터미널 목록·수명
    "terminal.list",
    "terminal.create",
    "terminal.close",
    "terminal.rename",
    "terminal.context",
    "terminal.history",
    "terminal.agent_read",
    "terminal.modes",
    // 화면 연결
    "terminal.attach",
    "terminal.release",
    "terminal.resync",
    // PTY 쓰기
    "terminal.input",
    "terminal.paste",
    "terminal.resize",
    "terminal.scroll",
    "terminal.touch_scroll",
    "terminal.touch_scroll_bottom",
    "terminal.touch_tap",
    // Host 도구(파일·git·통합·푸시)
    "terminal.file.list",
    "terminal.file.read",
    "terminal.file.write",
    "terminal.file.create",
    "terminal.file.operation",
    "terminal.file.upload.begin",
    "terminal.file.upload.chunk",
    "terminal.file.upload.finish",
    "terminal.file.upload.abort",
    "terminal.git.status",
    "terminal.git.worktrees",
    "terminal.git.repos",
    "terminal.git.log",
    "terminal.git.diff",
    "terminal.integrations.list",
    "push.register",
    "push.unregister",
    // 워크스페이스(프로젝트 목록)
    "workspace.meta.get",
    "workspace.folder.list",
    "workspace.project.add",
    "workspace.project.remove",
    // Host 명령(지원 확인·원격 워크스페이스·앱 소유 기능)
    "host.capabilities",
    "host.workspace.enable",
    "app.call",
];

/// 원격 클라이언트에게 허용된 명령인가.
pub fn is_remote_client_command(command: &str) -> bool {
    REMOTE_CLIENT_COMMANDS.contains(&command)
}

/// 워크스페이스 모드를 켠 원격 연결에게 허용된 명령인가.
pub fn is_workspace_client_command(command: &str) -> bool {
    is_remote_client_command(command) || WORKSPACE_ONLY_COMMANDS.contains(&command)
}

/// 기록된 소유자 뒤의 control slot 이 비었다는 런타임 거절 코드.
pub const CONTROLLER_LOST_CODES: [&str; 2] = ["NO_CONTROLLER", "NO_BRIDGE"];

/// 브리지가 쓰는 전송 표면(QUIC 없이 시험할 수 있게 좁게).
pub trait TerminalSessionTransport: Send + Sync {
    fn send_control(&self, message: &ControlMessage) -> Result<(), String>;
    /// 0x03 스트림을 연다(이미 열렸으면 그대로). 열릴 때까지 막을 수 있다.
    fn open_terminal_frame_stream(&self) -> Result<(), String>;
    fn send_terminal_frame(&self, frame: &TerminalStreamFrame) -> Result<(), String>;
    /// 넘겼지만 아직 다 보내지 못한 프레임 바이트.
    fn terminal_frame_bytes_in_flight(&self) -> usize;
}

/// Host 도구 실패.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostToolError {
    /// 도구가 정한 코드·문구(Swift `TerminalHostToolError`) — 그대로 보낸다.
    Tool { code: String, message: String },
    /// 런타임 오류(루트 해석 등).
    Runtime(RuntimeError),
    /// 그 밖의 실패 — `TOOL_ERROR`.
    Other(String),
}

/// 런타임 옆에서 Host 가 직접 답하는 도구(root 안 파일·읽기 전용 git·통합 목록·푸시 등록).
/// 구현은 이 단위 밖이다(README W7 "못 한 것").
pub trait TerminalHostTools: Send + Sync {
    fn handle(
        &self,
        command: &str,
        terminal_id: &str,
        root_directory: &str,
        fields: &[(String, Json)],
    ) -> Result<Json, HostToolError>;

    /// 요청을 보낸 연결이 증명한 신뢰 기기 id 와 함께(`push.*` 가 그 기기로 등록한다). 기본은
    /// 기기 id 를 쓰지 않는 [`Self::handle`].
    fn handle_as(
        &self,
        _device_id: Option<&str>,
        command: &str,
        terminal_id: &str,
        root_directory: &str,
        fields: &[(String, Json)],
    ) -> Result<Json, HostToolError> {
        self.handle(command, terminal_id, root_directory, fields)
    }
}

/// `app.call` 실패.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppCallError {
    /// 시한 안에 부모 앱이 답하지 않았다 — `API_TIMEOUT`.
    Timeout,
    /// 부모 앱이 없거나 이 호출을 받을 수 없다(코드·문구 그대로).
    Unavailable { code: String, message: String },
}

/// 앱 소유 기능(`app.call`)을 부모 앱에 넘기는 곳. 답은 TERMINAL_RESPONSE 봉투 원문(`{"ok":…}`)이다.
/// 막는 호출이다(최대 시한까지) — 브리지가 요청 스레드에서 부른다.
pub trait AppCallHandler: Send + Sync {
    fn call(
        &self,
        device_id: Option<&str>,
        method: &str,
        params: &Json,
    ) -> Result<String, AppCallError>;

    /// 인증된 연결의 신뢰 기기 종류를 부모 앱에 알린다(답 없음). 기본은 아무것도 하지 않는다.
    fn device_kind(&self, _device_id: &str, _kind: &str) {}
}

/// 소유권 변경(Swift `OwnerUpdate`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnerUpdate {
    None,
    Set(String),
    Clear(String),
    ClearAll,
}

/// 브리지 설정.
#[derive(Clone)]
pub struct BridgeConfig {
    /// 전역 Host 도구의 루트(Swift `NSHomeDirectory()`).
    pub home_directory: String,
    /// 스트림 재개설 간격 판정용 단조 시계.
    pub clock: Arc<dyn Clock>,
    pub drain_poll_interval: Duration,
    pub diagnostics: RuntimeDiagnostics,
    /// 원격 워크스페이스 모드가 붙을 런타임 gui.sock(Host 가 runtime.sock 을 찾는 상태 폴더의 `gui.sock`).
    /// 없으면 `host.workspace.enable` 은 `WORKSPACE_UNAVAILABLE`.
    pub gui_socket: Option<PathBuf>,
    /// `app.call` 을 넘길 부모 앱. 없으면 `TOOL_UNAVAILABLE`.
    pub app_calls: Option<Arc<dyn AppCallHandler>>,
    /// `host.capabilities` 가 알리는 이 Mac 의 웹 접속 주소.
    pub web_urls: WebUrls,
}

/// 이 Mac 의 웹 접속 주소(부모 앱이 stdin `setWebUrls` 로 넘긴다). 비어 있으면 웹 접속이 꺼졌거나
/// 다른 기기에서 닿을 수 없는 범위다. 복제본은 같은 값을 본다.
#[derive(Clone, Default)]
pub struct WebUrls(Arc<Mutex<Vec<String>>>);

impl WebUrls {
    pub fn set(&self, urls: Vec<String>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = urls;
    }

    pub fn get(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// 한 번 열리면 계속 열려 있는 문. 기다리는 쪽은 열릴 때까지 막힌다.
#[derive(Clone, Default)]
pub struct Signal(Arc<(Mutex<bool>, Condvar)>);

impl Signal {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn finish(&self) {
        *self.0.0.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.0.1.notify_all();
    }

    pub fn wait(&self) {
        let mut done = self.0.0.lock().unwrap_or_else(PoisonError::into_inner);
        while !*done {
            done = self.0.1.wait(done).unwrap_or_else(PoisonError::into_inner);
        }
    }

    pub fn is_finished(&self) -> bool {
        *self.0.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

struct AttachInFlight {
    generation: u64,
    token: u64,
    done: Signal,
}

/// 연결 하나의 fan-out 상태.
#[derive(Default)]
struct Link {
    transport: Option<Arc<dyn TerminalSessionTransport>>,
    stream_started: bool,
    stream_open: Option<Signal>,
    last_stream_repair_at: Option<Duration>,
    /// 터미널 → 마지막으로 버린 delta 의 seq. 이름순으로 돌려 frame.overflow 순서를 고정한다
    /// (Swift 사전 순서는 정해져 있지 않았다).
    dropped_frame_seqs: BTreeMap<String, u64>,
    viewed_terminals: HashSet<String>,
    congestion_watch: bool,
    /// 이 연결이 증명한 신뢰 기기 id(`push.*`).
    device_id: Option<String>,
    /// 원격 워크스페이스 모드의 연결 전용 gui.sock 클라이언트(`host.workspace.enable`).
    workspace: Option<WorkspaceGuiLink>,
    /// 지금 gui.sock 클라이언트의 번호 — 닫은 옛 클라이언트의 늦은 원시 바이트·이벤트를 버린다.
    workspace_id: u64,
    /// 원시 스트림 레코드의 터미널별 seq.
    raw_seqs: HashMap<String, u64>,
    /// 미송신 상한을 넘어 스트림을 닫은 터미널 — 다시 `terminal.stream.open` 할 때까지 원시 바이트를 버린다.
    raw_closed: HashSet<String>,
    /// 클라이언트가 `rawResync` 를 알렸다(Host 재동기·그림 유지 sync 를 받는다).
    raw_resync: bool,
    /// `rawResync` 연결의 평소 미송신 상한(`rawCongestionMaxBytes`, 없으면 RAW_CONGESTION_BYTES).
    raw_congestion: usize,
    /// 클라이언트가 `frames` 를 알렸다(화면 명령은 폰 경로 — [`FRAME_MODE_COMMANDS`]).
    frames: bool,
    /// 혼잡으로 건너뛰는 중인 터미널 — 다음 sync 가 올 때까지 원시 바이트를 버린다(`rawResync` 만).
    /// 값은 그 건너뛰기의 번호 — 비워지기를 기다리는 스레드가 자기 것인지 본다.
    raw_stale: HashMap<String, u64>,
    raw_stale_token: u64,
    /// sync 바로 뒤 몰림을 큰 상한으로 보내는 중인 터미널 → 그 sync 를 받은 때(RAW_BURST_MIN 이 지나고 미송신이
    /// 비워지면 평소 상한으로).
    raw_burst: HashMap<String, std::time::Instant>,
    /// 클라이언트가 열어 둔 원시 스트림 터미널(재동기는 열려 있을 때만).
    raw_open: HashSet<String>,
    /// 터미널별 마지막 구독의 kitty 그림 세대(런타임 `imageGeneration`) — 재동기 때 `keepImages` 로 보낸다.
    raw_image_generations: HashMap<String, u64>,
    /// 클라이언트가 연 뒤로 그림 다시 보내기를 끝까지 보내지 못한 횟수([`RAW_IMAGE_ATTEMPTS`]).
    raw_image_overflows: HashMap<String, u32>,
    /// 터미널별 마지막 구독 때 런타임의 그림 세대. 다 보내지 못한 그림의 세대도 남는다.
    raw_runtime_generations: HashMap<String, u64>,
    /// 기다리는 `app.call` 수.
    app_calls_in_flight: usize,
}

impl Link {
    fn is_live(&self) -> bool {
        self.transport.is_some()
    }

    /// 워크스페이스 모드인가(런타임 요청은 gui.sock 으로, 런타임 방송 이벤트는 받지 않는다).
    fn in_workspace_mode(&self) -> bool {
        self.workspace.is_some()
    }

    /// gui.sock 클라이언트가 바뀌거나 끊겼다: 재동기 상태를 비운다(지원 여부는 enable 이 다시 정한다).
    fn clear_raw_resync(&mut self) {
        self.raw_stale.clear();
        self.raw_burst.clear();
        self.raw_open.clear();
        self.raw_image_generations.clear();
        self.raw_image_overflows.clear();
        self.raw_runtime_generations.clear();
    }

    /// `token` 번 건너뛰기를 끝낸다. 그 뒤에 시작한 건너뛰기는 그대로 둔다.
    fn end_raw_skip(&mut self, terminal: &str, token: u64) {
        if self.raw_stale.get(terminal) == Some(&token) {
            self.raw_stale.remove(terminal);
        }
    }

    /// 재동기 때 런타임에 알릴 그림 세대(`keepImages`). 끝까지 보내지 못한 그림도 [`RAW_IMAGE_ATTEMPTS`] 번을 넘기면
    /// 받은 것으로 쳐서 다시 보내지 않게 한다.
    fn raw_images_to_keep(&self, terminal: &str) -> Option<u64> {
        let gave_up = self
            .raw_image_overflows
            .get(terminal)
            .is_some_and(|count| *count >= RAW_IMAGE_ATTEMPTS);
        self.raw_image_generations
            .get(terminal)
            .or_else(|| {
                self.raw_runtime_generations
                    .get(terminal)
                    .filter(|_| gave_up)
            })
            .copied()
    }
}

struct State {
    links: BTreeMap<u64, Link>,
    /// 가장 최근에 넘겨받은 링크(진단·옛 API 의 "현재 generation").
    latest: u64,
    /// 번호 없는 옛 메서드가 쓰는 링크.
    legacy: u64,
    controller_owners: HashMap<String, u64>,
    attach_envelopes: HashMap<String, String>,
    release_fence: Option<Signal>,
    attaches_in_flight: HashMap<String, AttachInFlight>,
    next_attach_token: u64,
    pending_lifecycle_events: Vec<(String, String)>,
    /// 워크스페이스 gui.sock 클라이언트 번호(브리지마다 올린다).
    next_workspace_id: u64,
}

impl State {
    fn has_live_link_other_than(&self, link: u64) -> bool {
        self.links
            .iter()
            .any(|(id, state)| *id != link && state.is_live())
    }

    fn live_transports(&self) -> Vec<Arc<dyn TerminalSessionTransport>> {
        self.links
            .values()
            .filter_map(|link| link.transport.clone())
            .collect()
    }

    /// 런타임 방송 이벤트를 받을 전송: 워크스페이스 모드 연결은 자기 gui.sock 이벤트를 받으므로 뺀다(중복 방지).
    fn broadcast_transports(&self) -> Vec<Arc<dyn TerminalSessionTransport>> {
        self.links
            .values()
            .filter(|link| !link.in_workspace_mode())
            .filter_map(|link| link.transport.clone())
            .collect()
    }

    fn transport_of(&self, link: u64) -> Option<Arc<dyn TerminalSessionTransport>> {
        self.links.get(&link)?.transport.clone()
    }
}

struct Inner {
    supervisor: Arc<RuntimeSupervisor>,
    tools: Option<Arc<dyn TerminalHostTools>>,
    config: BridgeConfig,
    state: Mutex<State>,
}

/// 한 Host 프로세스의 터미널 브리지. 복제본끼리 같은 상태를 쓴다.
#[derive(Clone)]
pub struct TerminalBridge {
    inner: Arc<Inner>,
}

fn same_transport(
    a: &Arc<dyn TerminalSessionTransport>,
    b: &Arc<dyn TerminalSessionTransport>,
) -> bool {
    std::ptr::eq(Arc::as_ptr(a) as *const (), Arc::as_ptr(b) as *const ())
}

fn spawn(name: &str, body: impl FnOnce() + Send + 'static) {
    // 스레드를 못 만들면 그 일은 하지 않는다(Swift Task 생성은 실패하지 않았다 — 자원
    // 고갈 때만 생기는 차이).
    let _ = thread::Builder::new().name(name.to_string()).spawn(body);
}

// MARK: - 소유권 정책(순수 함수)

fn mode_is_control(fields: &[(String, Json)]) -> bool {
    field(fields, "mode")
        .and_then(Json::as_str)
        .unwrap_or("control")
        == "control"
}

/// 와이어 터미널 키: `terminalId`, 옛 Host 용 `terminal_id` 도 받는다.
pub fn terminal_id_in(fields: &[(String, Json)]) -> Option<String> {
    field(fields, "terminalId")
        .and_then(Json::as_str)
        .or_else(|| field(fields, "terminal_id").and_then(Json::as_str))
        .map(str::to_string)
}

/// 이 명령이 소유하지 않은 연결의 PTY 쓰기인가.
pub fn controller_write_is_stale(
    command: &str,
    terminal_id: Option<&str>,
    generation: u64,
    owners: &HashMap<String, u64>,
) -> bool {
    if !CONTROLLER_WRITE_COMMANDS.contains(&command) {
        return false;
    }
    terminal_id
        .and_then(|id| owners.get(id))
        .is_some_and(|owner| *owner != generation)
}

/// 죽은 generation 이 소유한 터미널의 control attach 는 조용히 선점한다(takeover=true).
/// 소유자 자신의 재attach·명시 takeover·observe·소유자 없음은 그대로. `owners` 에는 죽은
/// 소유자만 넘긴다(살아 있는 다른 연결의 터미널은 런타임이 판단한다).
pub fn control_attach_preempts(
    command: &str,
    fields: &[(String, Json)],
    terminal_id: Option<&str>,
    generation: u64,
    owners: &HashMap<String, u64>,
) -> bool {
    command == "terminal.attach"
        && mode_is_control(fields)
        && field(fields, "takeover") != Some(&Json::Bool(true))
        && terminal_id
            .and_then(|id| owners.get(id))
            .is_some_and(|owner| *owner != generation)
}

/// 런타임이 받아들인 명령의 소유권 변화.
pub fn owner_update(
    command: &str,
    fields: &[(String, Json)],
    terminal_id: Option<&str>,
) -> OwnerUpdate {
    if command == "terminal.release_all" {
        return OwnerUpdate::ClearAll;
    }
    let Some(terminal_id) = terminal_id else {
        return OwnerUpdate::None;
    };
    match command {
        "terminal.attach" if mode_is_control(fields) => OwnerUpdate::Set(terminal_id.to_string()),
        "terminal.attach" | "terminal.detach" | "terminal.release" | "terminal.close" => {
            OwnerUpdate::Clear(terminal_id.to_string())
        }
        _ => OwnerUpdate::None,
    }
}

/// control 링크가 닫혔다고 알리는 런타임 이벤트의 터미널.
pub fn terminal_losing_controller(event_type: &str, payload: &Json) -> Option<String> {
    if event_type != "bridge.closed"
        || payload.get("link").and_then(Json::as_str) != Some("control")
    {
        return None;
    }
    payload
        .get("terminalId")
        .and_then(Json::as_str)
        .map(str::to_string)
}

/// 성공 봉투 `{"ok":true,"data":…}`.
pub fn success_envelope(data: &Json) -> String {
    format!("{{\"ok\":true,\"data\":{}}}", data.to_compact_string())
}

/// 오류 봉투(Swift 문자열 보간 그대로 — code 는 이스케이프하지 않는다).
pub fn error_envelope(code: &str, message: &str) -> String {
    format!(
        "{{\"ok\":false,\"error\":{{\"code\":\"{code}\",\"message\":\"{}\"}}}}",
        swift_json_escaped(message)
    )
}

/// 런타임 오류의 와이어 코드·문구.
pub fn runtime_error_code(error: &RuntimeError) -> (String, String) {
    match error {
        RuntimeError::Rejected { code, message } => (code.clone(), message.clone()),
        RuntimeError::ResponseTimeout { command } => (
            "API_TIMEOUT".into(),
            format!("runtime did not answer '{command}'"),
        ),
        RuntimeError::NotRunning => (
            "RUNTIME_NOT_RUNNING".into(),
            "terminal runtime is not running".into(),
        ),
        RuntimeError::Ipc(message) => ("RUNTIME_IPC".into(), message.clone()),
        RuntimeError::BinaryNotFound(message) => ("RUNTIME_MISSING".into(), message.clone()),
        RuntimeError::AlreadyRunning => ("RUNTIME_STATE".into(), "already running".into()),
    }
}

/// 상관 id 가 붙은 TERMINAL_RESPONSE. 검증에 실패하면(빈·초과 payload) `None`.
pub fn terminal_response(request_id: Uuid, payload: String) -> Option<ControlMessage> {
    let mut message = ControlMessage::new(ControlMessageType::TerminalResponse);
    message.request_id = Some(request_id);
    message.terminal_payload = Some(payload);
    message.validated().ok()
}

/// TERMINAL_EVENT 본문: 이벤트 JSON 객체에 `type` 을 넣는다. 객체가 아니면 그대로.
pub fn event_body(event_type: &str, payload_json: &str) -> String {
    match parse_json(payload_json.as_bytes())
        .ok()
        .and_then(JsonObject::from_json)
    {
        Some(mut object) => {
            object.set("type", Json::String(event_type.to_string()));
            object.into_json().to_compact_string()
        }
        None => payload_json.to_string(),
    }
}

fn lock(mutex: &Mutex<State>) -> MutexGuard<'_, State> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 연결 하나의 gui.sock 클라이언트가 받은 것을 그 연결로 넘긴다(읽기 스레드에서).
struct LinkWorkspaceSink {
    inner: Weak<Inner>,
    link: u64,
    /// 이 클라이언트 번호 — 바뀐 뒤 늦게 온 것은 버린다.
    id: u64,
}

impl WorkspaceSink for LinkWorkspaceSink {
    fn raw(&self, payload: Vec<u8>) {
        if let Some(inner) = self.inner.upgrade() {
            inner.forward_raw(self.link, self.id, payload);
        }
    }

    fn event(&self, event: Json) {
        if let Some(inner) = self.inner.upgrade() {
            inner.forward_workspace_event(self.link, self.id, event);
        }
    }

    fn closed(&self) {
        if let Some(inner) = self.inner.upgrade() {
            inner.workspace_closed(self.link, self.id);
        }
    }
}

/// attach 완료 표시를 요청 스레드가 어떤 경로로 끝나든 한 번 세운다.
struct AttachCompletion {
    inner: Arc<Inner>,
    terminal_id: String,
    token: u64,
    done: Signal,
}

impl Drop for AttachCompletion {
    fn drop(&mut self) {
        {
            let mut state = lock(&self.inner.state);
            if state
                .attaches_in_flight
                .get(&self.terminal_id)
                .is_some_and(|attach| attach.token == self.token)
            {
                state.attaches_in_flight.remove(&self.terminal_id);
            }
        }
        self.done.finish();
    }
}

impl TerminalBridge {
    /// 브리지를 만들고 런타임 이벤트 소비자를 한 번 띄운다. 이벤트 수신자를 이미 다른 곳이
    /// 가져갔으면 화면·이벤트 fan-out 은 없다.
    pub fn new(
        supervisor: Arc<RuntimeSupervisor>,
        tools: Option<Arc<dyn TerminalHostTools>>,
        config: BridgeConfig,
    ) -> Self {
        let events = supervisor.take_events();
        let inner = Arc::new(Inner {
            supervisor,
            tools,
            config,
            state: Mutex::new(State {
                links: BTreeMap::new(),
                latest: 1,
                legacy: 1,
                controller_owners: HashMap::new(),
                attach_envelopes: HashMap::new(),
                release_fence: None,
                attaches_in_flight: HashMap::new(),
                next_attach_token: 0,
                pending_lifecycle_events: Vec::new(),
                next_workspace_id: 0,
            }),
        });
        if let Some(events) = events {
            let weak = Arc::downgrade(&inner);
            spawn("beamlink-terminal-events", move || consume(&weak, &events));
        }
        Self { inner }
    }

    pub fn supervisor(&self) -> &Arc<RuntimeSupervisor> {
        &self.inner.supervisor
    }

    /// 페어링된 세션이 올라왔다(옛 단일 연결 링크): 프레임·이벤트는 이제 여기로.
    pub fn session_started(&self, transport: Arc<dyn TerminalSessionTransport>) {
        let link = lock(&self.inner.state).legacy;
        self.link_started(link, transport, None);
    }

    /// 링크 `link` 의 전송을 잇는다(없으면 만든다). 보관한 수명주기 이벤트를 보낸다.
    pub fn link_started(
        &self,
        link: u64,
        transport: Arc<dyn TerminalSessionTransport>,
        device_id: Option<String>,
    ) {
        let pending = {
            let mut state = lock(&self.inner.state);
            let entry = state.links.entry(link).or_default();
            entry.transport = Some(transport);
            if device_id.is_some() {
                entry.device_id = device_id;
            }
            std::mem::take(&mut state.pending_lifecycle_events)
        };
        if pending.is_empty() {
            return;
        }
        let inner = Arc::clone(&self.inner);
        spawn("beamlink-terminal-flush", move || {
            for (event_type, payload) in pending {
                inner.emit_event(&event_type, &payload);
            }
        });
    }

    /// 세션이 끝났다(옛 단일 연결): 그 전송의 fan-out 만 멈춘다. 런타임 쪽은 아무것도 죽이지
    /// 않는다.
    pub fn session_ended(&self, transport: &Arc<dyn TerminalSessionTransport>) {
        let mut closing = Vec::new();
        {
            let mut state = lock(&self.inner.state);
            for link in state.links.values_mut() {
                if link
                    .transport
                    .as_ref()
                    .is_some_and(|current| same_transport(current, transport))
                {
                    link.transport = None;
                    link.stream_started = false;
                    closing.extend(link.workspace.take());
                }
            }
        }
        for workspace in closing {
            workspace.close();
        }
    }

    /*
     * 변경 전 정책 - 세션이 끝나면 전송 슬롯만 비웠다. 남은 컨트롤러는 다음 연결이 넘겨받을 때
     *   `terminal.release_all` 로 한꺼번에 놓았다(연결은 늘 하나).
     * 변경 후 정책 - 링크(연결)를 지운다. 다른 링크가 살아 있으면 끝난 링크가 소유한 터미널만
     *   놓는다: 다른 링크가 보지 않는 터미널은 런타임에 `terminal.release`, 보는 터미널은 소유
     *   기록만 지운다(다른 링크가 control attach 하면 그대로 받는다). 살아 있는 링크가 없으면 옛
     *   동작 그대로 소유 기록을 남겨 두고, 다음 링크가 넘겨받을 때 `release_all` 이 정리한다.
     * 변경 이유 - Host 다중 연결(사용자 결정): 한 연결이 끝날 때 `release_all` 은 다른 연결의
     *   컨트롤러까지 떨어뜨린다.
     * 영향 범위 - 원격 연결이 둘 이상일 때 한 연결의 종료. 혼자 붙은 폰은 전과 같다.
     */
    /// 링크가 끝났다. 워크스페이스 모드였으면 그 연결 전용 gui.sock 클라이언트를 닫는다(런타임 터미널은 계속 돈다).
    pub fn link_ended(&self, link: u64) {
        let closing = lock(&self.inner.state)
            .links
            .get_mut(&link)
            .and_then(|entry| entry.workspace.take());
        if let Some(workspace) = closing {
            workspace.close();
        }
        let releases = {
            let mut state = lock(&self.inner.state);
            if state.links.remove(&link).is_none() {
                return;
            }
            if !state.has_live_link_other_than(link) {
                return;
            }
            let owned: Vec<String> = state
                .controller_owners
                .iter()
                .filter(|(_, owner)| **owner == link)
                .map(|(terminal, _)| terminal.clone())
                .collect();
            let mut releases = Vec::new();
            for terminal in owned {
                state.controller_owners.remove(&terminal);
                state.attach_envelopes.remove(&terminal);
                let viewed_elsewhere = state
                    .links
                    .values()
                    .any(|other| other.viewed_terminals.contains(&terminal));
                if !viewed_elsewhere {
                    releases.push(terminal);
                }
            }
            if releases.is_empty() {
                return;
            }
            let fence = Signal::new();
            let previous = state.release_fence.replace(fence.clone());
            (releases, fence, previous)
        };
        let (terminals, fence, previous) = releases;
        let supervisor = Arc::clone(&self.inner.supervisor);
        spawn("beamlink-terminal-release", move || {
            if let Some(previous) = previous {
                previous.wait();
            }
            for terminal in terminals {
                let _ = supervisor.request(
                    "terminal.release",
                    &[("terminalId".to_string(), Json::String(terminal))],
                );
            }
            fence.finish();
        });
    }

    /// 새 연결이 브리지를 넘겨받았다(옛 단일 연결): 번호를 올리고, 볼 터미널 목록을 비우고,
    /// 이전 연결의 컨트롤러를 런타임에서 놓게 한다(fence — 새 연결의 첫 attach·쓰기보다
    /// 먼저 끝난다). 소유자 기록은 지우지 않는다 — 죽은 연결의 쓰기를 거절하고 그 터미널의
    /// 다음 attach 를 선점으로 바꾸는 근거다.
    pub fn connection_took_over(&self) {
        let mut state = lock(&self.inner.state);
        let previous = state.legacy;
        let next = previous.max(state.latest).wrapping_add(1);
        let mut carried = state.links.remove(&previous).unwrap_or_default();
        // 넘겨받은 연결은 워크스페이스 모드를 새로 켜야 한다(옛 gui.sock 클라이언트는 닫는다 — 콜백 없음).
        if let Some(workspace) = carried.workspace.take() {
            workspace.close();
        }
        state.links.insert(
            next,
            Link {
                transport: carried.transport,
                stream_started: carried.stream_started,
                stream_open: carried.stream_open,
                device_id: carried.device_id,
                ..Link::default()
            },
        );
        state.legacy = next;
        self.inner.took_over(state, next);
    }

    /*
     * 변경 전 정책 - 새 연결의 첫 TERMINAL_* 마다 generation 을 올리고 `terminal.release_all` 로
     *   이전 연결의 컨트롤러를 모두 놓았다.
     * 변경 후 정책 - 링크 `link` 를 새로 시작한다(보는 터미널 없음). 살아 있는 다른 링크가 없을
     *   때만 `release_all` fence 를 보낸다 — 다른 연결의 컨트롤러는 건드리지 않는다.
     * 변경 이유 - Host 다중 연결(사용자 결정).
     * 영향 범위 - 원격 연결의 첫 TERMINAL_* 처리. 혼자 붙은 폰은 전과 같다.
     */
    /// 연결 `link` 의 첫 TERMINAL_* 직전 한 번.
    pub fn link_took_over(&self, link: u64, device_id: Option<String>) {
        let mut state = lock(&self.inner.state);
        let entry = state.links.entry(link).or_default();
        entry.viewed_terminals.clear();
        entry.dropped_frame_seqs.clear();
        if device_id.is_some() {
            entry.device_id = device_id;
        }
        self.inner.took_over(state, link);
    }

    /// 가장 최근에 넘겨받은 연결(링크) 번호(시험·진단).
    pub fn current_generation(&self) -> u64 {
        lock(&self.inner.state).latest
    }

    /// 런타임 링크를 다시 맺었다: 알던 control slot 은 전부 모르는 상태다.
    pub fn runtime_link_restarted(&self) {
        self.inner.apply_owner_update(OwnerUpdate::ClearAll, 0);
    }

    /// 옛 단일 연결 링크에서 받은 TERMINAL_* 메시지.
    pub fn handle(&self, message: ControlMessage) {
        let link = lock(&self.inner.state).legacy;
        Inner::dispatch(&self.inner, message, link, link);
    }

    /// 연결 `link` 에서 받은 TERMINAL_* 메시지.
    pub fn handle_on(&self, link: u64, message: ControlMessage) {
        Inner::dispatch(&self.inner, message, link, link);
    }

    /// 도착한 연결 번호를 직접 준다 — 죽은 연결이 남긴 요청을 결정적으로 재현하는 시험 경로
    /// (Swift `handle(_:arrivedOn:)`). 응답은 옛 단일 연결 링크로 간다.
    pub fn handle_arrived_on(&self, message: ControlMessage, generation: u64) {
        let link = lock(&self.inner.state).legacy;
        Inner::dispatch(&self.inner, message, generation, link);
    }

    /// 터미널의 실제 cwd(런타임 `terminal.context`). 폰이 준 경로는 믿지 않는다 — 터미널
    /// 범위 다운로드의 루트.
    pub fn root_directory(&self, terminal_id: &str) -> Result<String, HostToolError> {
        self.inner.current_directory(terminal_id)
    }

    /// 가장 최근 연결이 화면을 받는 터미널(시험·진단).
    pub fn viewed_terminals(&self) -> Vec<String> {
        let state = lock(&self.inner.state);
        Self::sorted(state.links.get(&state.latest))
    }

    /// 연결 `link` 가 화면을 받는 터미널(시험·진단).
    pub fn viewed_terminals_on(&self, link: u64) -> Vec<String> {
        Self::sorted(lock(&self.inner.state).links.get(&link))
    }

    fn sorted(link: Option<&Link>) -> Vec<String> {
        let mut viewed: Vec<String> = link
            .map(|link| link.viewed_terminals.iter().cloned().collect())
            .unwrap_or_default();
        viewed.sort();
        viewed
    }

    /// 기록된 소유자(시험·진단).
    pub fn controller_owners(&self) -> HashMap<String, u64> {
        lock(&self.inner.state).controller_owners.clone()
    }
}

fn consume(inner: &Weak<Inner>, events: &std::sync::mpsc::Receiver<RuntimeEvent>) {
    loop {
        match events.recv_timeout(Duration::from_millis(200)) {
            Ok(event) => match inner.upgrade() {
                Some(inner) => inner.forward(event),
                None => return,
            },
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if inner.strong_count() == 0 {
                    return;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

impl Inner {
    /// 넘겨받기 공통: 최근 링크를 바꾸고, 살아 있는 다른 링크가 없으면 `release_all` fence.
    fn took_over(&self, mut state: MutexGuard<'_, State>, link: u64) {
        state.latest = link;
        if state.has_live_link_other_than(link) {
            return;
        }
        let fence = Signal::new();
        let previous = state.release_fence.replace(fence.clone());
        drop(state);
        let supervisor = Arc::clone(&self.supervisor);
        spawn("beamlink-terminal-release-all", move || {
            if let Some(previous) = previous {
                previous.wait();
            }
            let _ = supervisor.request("terminal.release_all", &[]);
            fence.finish();
        });
    }

    fn apply_owner_update(&self, update: OwnerUpdate, generation: u64) {
        let mut state = lock(&self.state);
        match update {
            OwnerUpdate::None => {}
            OwnerUpdate::Set(terminal_id) => {
                state.controller_owners.insert(terminal_id, generation);
            }
            OwnerUpdate::Clear(terminal_id) => {
                state.controller_owners.remove(&terminal_id);
                state.attach_envelopes.remove(&terminal_id);
            }
            OwnerUpdate::ClearAll => {
                state.controller_owners.clear();
                state.attach_envelopes.clear();
            }
        }
    }

    /// control slot 이 빈 신호(control bridge.closed, NO_CONTROLLER/NO_BRIDGE): 다음 attach
    /// 는 캐시가 아니라 런타임까지 가서 다시 만든다.
    fn note_controller_lost(&self, terminal_id: &str) {
        self.apply_owner_update(OwnerUpdate::Clear(terminal_id.to_string()), 0);
    }

    fn dispatch(this: &Arc<Self>, message: ControlMessage, origin: u64, reply_to: u64) {
        match message.message_type {
            ControlMessageType::TerminalStreamStart => this.start_streaming(reply_to),
            ControlMessageType::TerminalStreamStop => {
                if let Some(link) = lock(&this.state).links.get_mut(&reply_to) {
                    link.stream_started = false;
                }
            }
            ControlMessageType::TerminalRequest => {
                Self::handle_request(this, message, origin, reply_to)
            }
            _ => {}
        }
    }

    // MARK: - 프레임 스트림

    /// STREAM_START: 받는 즉시 켜고 여는 작업을 기억한다. 프레임은 열기가 끝날 때까지
    /// 기다린다 — attach 의 첫 snapshot 이 유일한 전체 화면이다.
    fn start_streaming(self: &Arc<Self>, link: u64) {
        let mut state = lock(&self.state);
        let entry = state.links.entry(link).or_default();
        entry.stream_started = true;
        entry.stream_open = entry.transport.clone().map(|transport| {
            let done = Signal::new();
            let finished = done.clone();
            let inner = Arc::clone(self);
            spawn("beamlink-terminal-stream-open", move || {
                if let Err(error) = transport.open_terminal_frame_stream() {
                    inner.emit_bridge_error(link, "STREAM_OPEN", &error);
                }
                finished.finish();
            });
            done
        });
    }

    fn forward(self: &Arc<Self>, event: RuntimeEvent) {
        match event {
            RuntimeEvent::Frame { frame, snapshot } => self.forward_frame(frame, snapshot),
            RuntimeEvent::Ready(info) => {
                self.emit_lifecycle_event("runtime.ready", &info.to_compact_string());
            }
            RuntimeEvent::Event {
                event_type,
                payload,
            } => {
                if let Some(terminal_id) = terminal_losing_controller(&event_type, &payload) {
                    self.note_controller_lost(&terminal_id);
                }
                if event_type == "terminals.restored" {
                    self.emit_lifecycle_event(&event_type, &payload.to_compact_string());
                } else {
                    self.emit_control_event(&event_type, &payload.to_compact_string());
                }
            }
            RuntimeEvent::Exited(status) => {
                self.emit_lifecycle_event("runtime.exited", &format!("{{\"status\":{status}}}"));
            }
        }
    }

    /// 그 터미널을 보는 링크마다 보낸다(링크마다 혼잡·재개설을 따로 판단).
    fn forward_frame(self: &Arc<Self>, frame: blt_ipc::TerminalFramePayload, snapshot: bool) {
        let targets: Vec<(u64, Arc<dyn TerminalSessionTransport>, Option<Signal>)> = {
            let state = lock(&self.state);
            state
                .links
                .iter()
                .filter(|(_, link)| {
                    link.stream_started && link.viewed_terminals.contains(&frame.terminal_id)
                })
                .filter_map(|(id, link)| {
                    link.transport
                        .clone()
                        .map(|transport| (*id, transport, link.stream_open.clone()))
                })
                .collect()
        };
        if targets.is_empty() {
            return;
        }
        let Ok(wire) = TerminalStreamFrame::new(
            frame.terminal_id,
            if snapshot {
                TerminalFrameKind::Snapshot
            } else {
                TerminalFrameKind::Delta
            },
            frame.seq,
            frame.cols,
            frame.rows,
            frame.ansi,
        ) else {
            return;
        };
        for (link, transport, opening) in targets {
            if let Some(opening) = opening {
                opening.wait();
            }
            if self.drops_delta_for_congestion(link, &wire, transport.as_ref()) {
                continue;
            }
            if let Err(error) = transport.send_terminal_frame(&wire) {
                self.repair_frame_stream(link, transport.as_ref(), &wire, &error);
            }
        }
    }

    /// 송신 실패: 스트림을 다시 열고 그 프레임을 한 번 더 보낸다. 링크마다 2초에 한 번만, 그
    /// 사이 프레임은 버린다. 오류 이벤트는 재시도까지 실패할 때만.
    fn repair_frame_stream(
        self: &Arc<Self>,
        link: u64,
        transport: &dyn TerminalSessionTransport,
        frame: &TerminalStreamFrame,
        send_error: &str,
    ) {
        let now = self.config.clock.now();
        {
            let mut state = lock(&self.state);
            let Some(entry) = state.links.get_mut(&link) else {
                return;
            };
            if entry
                .last_stream_repair_at
                .is_some_and(|last| now.saturating_sub(last) < FRAME_STREAM_REPAIR_INTERVAL)
            {
                return;
            }
            entry.last_stream_repair_at = Some(now);
        }
        let retried = transport
            .open_terminal_frame_stream()
            .and_then(|()| transport.send_terminal_frame(frame));
        if let Err(error) = retried {
            self.emit_bridge_error(
                link,
                "FRAME_SEND_FAILED",
                &format!("{send_error}; reopen: {error}"),
            );
        }
    }

    /// 링크의 미송신이 512 KiB 를 넘으면 delta 를 버린다. 버린 터미널은 snapshot 이 올 때까지
    /// 계속 버린다. snapshot 은 절대 버리지 않는다(복구 수단).
    fn drops_delta_for_congestion(
        self: &Arc<Self>,
        link: u64,
        frame: &TerminalStreamFrame,
        transport: &dyn TerminalSessionTransport,
    ) -> bool {
        let in_flight = transport.terminal_frame_bytes_in_flight();
        let mut state = lock(&self.state);
        let Some(entry) = state.links.get_mut(&link) else {
            return true;
        };
        if frame.kind != TerminalFrameKind::Delta {
            entry.dropped_frame_seqs.remove(frame.terminal_id());
            return false;
        }
        if in_flight <= FRAME_BYTES_IN_FLIGHT_HIGH_WATER
            && !entry.dropped_frame_seqs.contains_key(frame.terminal_id())
        {
            return false;
        }
        entry
            .dropped_frame_seqs
            .insert(frame.terminal_id().to_string(), frame.seq);
        if !entry.congestion_watch {
            entry.congestion_watch = true;
            let inner = Arc::clone(self);
            spawn("beamlink-terminal-congestion", move || {
                inner.request_resync_once_drained(link)
            });
        }
        true
    }

    fn request_resync_once_drained(&self, link: u64) {
        loop {
            let transport = lock(&self.state).transport_of(link);
            match transport {
                Some(transport)
                    if transport.terminal_frame_bytes_in_flight()
                        > FRAME_BYTES_IN_FLIGHT_LOW_WATER =>
                {
                    thread::sleep(self.config.drain_poll_interval);
                }
                _ => break,
            }
        }
        let dropped = {
            let mut state = lock(&self.state);
            match state.links.get_mut(&link) {
                Some(entry) => {
                    entry.congestion_watch = false;
                    std::mem::take(&mut entry.dropped_frame_seqs)
                }
                None => return,
            }
        };
        (self.config.diagnostics)(format!(
            "beamlink terminal: link drained, asking for fresh screens on {} terminal(s)",
            dropped.len()
        ));
        for (terminal_id, last_seq) in dropped {
            self.emit_event_to(
                link,
                "frame.overflow",
                &format!(
                    "{{\"terminalId\":\"{}\",\"lastSeq\":{last_seq},\"hint\":\"resync\"}}",
                    swift_json_escaped(&terminal_id)
                ),
            );
        }
    }

    // MARK: - 이벤트

    /// 수명주기 이벤트(runtime.ready·terminals.restored·runtime.exited): 살아 있는 링크가
    /// 있으면 모두에게 바로, 없으면 16개까지 보관했다가 링크가 이어질 때 보낸다.
    fn emit_lifecycle_event(&self, event_type: &str, payload_json: &str) {
        {
            let mut state = lock(&self.state);
            if state.live_transports().is_empty() {
                if state.pending_lifecycle_events.len() < MAX_PENDING_LIFECYCLE_EVENTS {
                    state
                        .pending_lifecycle_events
                        .push((event_type.to_string(), payload_json.to_string()));
                }
                return;
            }
        }
        self.emit_event(event_type, payload_json);
    }

    /// 런타임 이벤트는 살아 있는 링크 모두에게(런타임도 모든 클라이언트에게 방송한다).
    fn emit_control_event(&self, event_type: &str, payload_json: &str) {
        self.emit_event(event_type, payload_json);
    }

    fn event_message(event_type: &str, payload_json: &str) -> Option<ControlMessage> {
        let mut message = ControlMessage::new(ControlMessageType::TerminalEvent);
        message.terminal_payload = Some(event_body(event_type, payload_json));
        message.validated().ok()
    }

    /*
     * 변경 전 정책 - 런타임 이벤트는 살아 있는 모든 연결에 보냈다.
     * 변경 후 정책 - 워크스페이스 모드 연결은 뺀다 — 그 연결은 자기 gui.sock 이벤트를 받는다.
     * 변경 이유 - 원격 워크스페이스 모드(3단계 B)에서 같은 이벤트가 두 번 가지 않게.
     * 영향 범위 - `host.workspace.enable` 을 보낸 연결만. 폰 연결은 전과 같다.
     */
    fn emit_event(&self, event_type: &str, payload_json: &str) {
        let transports = lock(&self.state).broadcast_transports();
        if transports.is_empty() {
            return;
        }
        if let Some(message) = Self::event_message(event_type, payload_json) {
            for transport in transports {
                let _ = transport.send_control(&message);
            }
        }
    }

    fn emit_event_to(&self, link: u64, event_type: &str, payload_json: &str) {
        let Some(transport) = lock(&self.state).transport_of(link) else {
            return;
        };
        if let Some(message) = Self::event_message(event_type, payload_json) {
            let _ = transport.send_control(&message);
        }
    }

    fn emit_bridge_error(&self, link: u64, code: &str, message: &str) {
        let escaped = message.replace('\\', "\\\\").replace('"', "\\\"");
        self.emit_event_to(
            link,
            "terminal.bridge.error",
            &format!("{{\"code\":\"{code}\",\"message\":\"{escaped}\"}}"),
        );
    }

    // MARK: - 요청·응답

    /*
     * 변경 전 정책 - TERMINAL_REQUEST 의 `type` 을 거의 그대로 런타임에 넘겼다(Host 도구 명령만
     *   가로챘다). 원격 기기가 `runtime.shutdown`·`workspace.meta.set` 같은 관리·GUI 전용 명령도
     *   보낼 수 있었다.
     * 변경 후 정책 - [`REMOTE_CLIENT_COMMANDS`](폰이 실제로 쓰는 명령) 밖의 명령은 런타임에 가지
     *   않고 같은 request_id 로 `INVALID_REQUEST` 오류 봉투를 받는다. 연결은 유지된다.
     * 변경 이유 - 보안 보강(사용자 결정): 원격 클라이언트 관리 명령 허용 목록.
     * 영향 범위 - QUIC 으로 붙은 원격 클라이언트의 TERMINAL_REQUEST 전부. 폰이 쓰는 명령은 그대로
     *   지나간다. Mac 앱 GUI 는 gui.sock 을 직접 쓰므로 영향이 없다.
     */
    /*
     * 변경 전 정책 - 허용된 명령은 모두 Host 도구 또는 Host 의 런타임 링크(runtime.sock)로 갔다.
     * 변경 후 정책 - Host 명령(`host.*`·`app.call`)은 Host 가 답한다. 워크스페이스 모드 연결은 Host 도구가 아닌
     *   명령을 그 연결 전용 gui.sock 클라이언트로 보내고 응답을 그대로 돌려준다(도착 순서대로 바로 쓴다). 허용
     *   목록은 모드에 따라 [`is_remote_client_command`]·[`is_workspace_client_command`].
     * 변경 이유 - 원격 머신 3단계 A·B·C.
     * 영향 범위 - 새 명령을 보낸 원격 Mac 연결만. 폰(이 명령들을 보내지 않음)은 전과 같은 경로·바이트다.
     */
    fn handle_request(this: &Arc<Self>, message: ControlMessage, origin: u64, reply_to: u64) {
        let Some(request_id) = message.request_id else {
            // 상관 id 가 없으면 답할 곳이 없다.
            return;
        };
        let Some(payload) = message.terminal_payload else {
            this.respond_error(
                reply_to,
                request_id,
                "INVALID_REQUEST",
                "terminal_payload is required",
            );
            return;
        };
        let parsed = parse_json(payload.as_bytes())
            .ok()
            .and_then(JsonObject::from_json);
        let Some((command, mut fields)) = parsed.and_then(|mut object| {
            let command = object.get("type").and_then(Json::as_str)?.to_string();
            object.remove("id");
            object.remove("type");
            Some((command, object))
        }) else {
            this.respond_error(
                reply_to,
                request_id,
                "INVALID_REQUEST",
                "terminal_payload must be a JSON object with a type",
            );
            return;
        };
        let (workspace, frames) = lock(&this.state)
            .links
            .get(&origin)
            .map_or((None, false), |link| (link.workspace.clone(), link.frames));
        let allowed = if workspace.is_some() {
            is_workspace_client_command(&command)
        } else {
            is_remote_client_command(&command)
        };
        if !allowed {
            this.respond_error(
                reply_to,
                request_id,
                "INVALID_REQUEST",
                &format!("'{command}' is not available to remote clients"),
            );
            return;
        }
        if HOST_COMMANDS.contains(&command.as_str()) {
            let inner = Arc::clone(this);
            spawn("beamlink-terminal-host-command", move || {
                inner.run_host_command(request_id, &command, &fields, origin, reply_to)
            });
            return;
        }
        // 프레임 모드 연결의 화면 명령은 폰 경로(아래 run_request)로 — 보는 터미널·control 소유가 거기서 정해진다.
        let frame_route = frames && FRAME_MODE_COMMANDS.contains(&command.as_str());
        if let Some(workspace) = workspace
            && !frame_route
            && !HOST_TOOL_COMMANDS.contains(&command.as_str())
            && !HOST_GLOBAL_TOOL_COMMANDS.contains(&command.as_str())
        {
            this.forward_to_workspace(&workspace, request_id, &command, &fields, origin, reply_to);
            return;
        }
        let terminal_id = terminal_id_in(fields.fields());
        let is_control_attach = command == "terminal.attach" && mode_is_control(fields.fields());
        let waits_for_attach =
            is_control_attach || CONTROLLER_WRITE_COMMANDS.contains(&command.as_str());

        let (attach_ahead, completion) = {
            let mut state = lock(&this.state);
            let attach_ahead = if waits_for_attach {
                terminal_id
                    .as_ref()
                    .and_then(|id| state.attaches_in_flight.get(id))
                    .filter(|attach| attach.generation == origin)
                    .map(|attach| attach.done.clone())
            } else {
                None
            };
            let completion = match (&terminal_id, is_control_attach) {
                (Some(terminal_id), true) => {
                    state.next_attach_token += 1;
                    let token = state.next_attach_token;
                    let done = Signal::new();
                    state.attaches_in_flight.insert(
                        terminal_id.clone(),
                        AttachInFlight {
                            generation: origin,
                            token,
                            done: done.clone(),
                        },
                    );
                    Some(AttachCompletion {
                        inner: Arc::clone(this),
                        terminal_id: terminal_id.clone(),
                        token,
                        done,
                    })
                }
                _ => None,
            };
            (attach_ahead, completion)
        };

        let inner = Arc::clone(this);
        spawn("beamlink-terminal-request", move || {
            let _completion = completion;
            let fence = lock(&inner.state).release_fence.clone();
            if let Some(fence) = fence {
                fence.wait();
            }
            if let Some(attach_ahead) = attach_ahead {
                attach_ahead.wait();
            }
            let (has_transport, origin_alive, owners, dead_owners, device_id) = {
                let state = lock(&inner.state);
                let dead_owners: HashMap<String, u64> = state
                    .controller_owners
                    .iter()
                    .filter(|(_, owner)| !state.links.get(owner).is_some_and(|link| link.is_live()))
                    .map(|(terminal, owner)| (terminal.clone(), *owner))
                    .collect();
                (
                    state
                        .links
                        .get(&reply_to)
                        .is_some_and(|link| link.is_live()),
                    state.links.contains_key(&origin),
                    state.controller_owners.clone(),
                    dead_owners,
                    state
                        .links
                        .get(&origin)
                        .and_then(|link| link.device_id.clone()),
                )
            };
            if !has_transport {
                inner.respond_error(
                    reply_to,
                    request_id,
                    "NO_SESSION",
                    "no active paired session",
                );
                return;
            }
            if !origin_alive {
                // 보낸 연결이 사라졌다 — 그 연결의 요청을 처리하지 않는다.
                inner.respond_error(
                    reply_to,
                    request_id,
                    "CONTROLLER_STALE",
                    &format!(
                        "the connection that sent '{command}' was replaced by a newer session"
                    ),
                );
                return;
            }
            inner.run_request(Request {
                request_id,
                command: &command,
                fields: &mut fields,
                terminal_id: terminal_id.as_deref(),
                origin,
                reply_to,
                owners: &owners,
                dead_owners: &dead_owners,
                device_id: device_id.as_deref(),
            });
        });
    }

    fn run_request(&self, request: Request<'_>) {
        let Request {
            request_id,
            command,
            fields,
            terminal_id,
            origin,
            reply_to,
            owners,
            dead_owners,
            device_id,
        } = request;
        if (command == "terminal.attach" || command == "terminal.resync")
            && let Some(terminal_id) = terminal_id
        {
            // 런타임이 보기 전에 — attach 의 첫 snapshot 이 응답보다 먼저 올 수 있다.
            if let Some(link) = lock(&self.state).links.get_mut(&origin) {
                link.viewed_terminals.insert(terminal_id.to_string());
            }
        }
        if control_attach_preempts(command, fields.fields(), terminal_id, origin, dead_owners) {
            fields.set("takeover", Json::Bool(true));
        }
        let owned_elsewhere =
            terminal_id.is_some_and(|id| self.owned_by_other_live_link(id, origin));
        if controller_write_is_stale(command, terminal_id, origin, owners)
            || (command == "terminal.release" && owned_elsewhere)
        {
            self.respond_error(
                reply_to,
                request_id,
                "CONTROLLER_STALE",
                &format!(
                    "'{}' is controlled by another session; attach with takeover first",
                    terminal_id.unwrap_or("?")
                ),
            );
            return;
        }
        let control_attach = command == "terminal.attach" && mode_is_control(fields.fields());
        let cached = match terminal_id {
            Some(terminal_id) if control_attach && owners.get(terminal_id) == Some(&origin) => {
                lock(&self.state).attach_envelopes.get(terminal_id).cloned()
            }
            _ => None,
        };
        if let Some(envelope) = cached {
            // 이 연결이 이미 소유하고 런타임 bridge 도 살아 있다. 다시 보내면 bridge 를
            // 닫았다 재건하고 그 사이 키 입력을 잃는다 — 캐시로 답한다.
            self.respond_success(reply_to, request_id, envelope);
            return;
        }
        let tool_call = ToolCall {
            request_id,
            command,
            fields,
            terminal_id,
            origin,
            reply_to,
            device_id,
        };
        if HOST_GLOBAL_TOOL_COMMANDS.contains(&command) {
            self.run_global_tool(&tool_call);
            return;
        }
        if HOST_TOOL_COMMANDS.contains(&command) {
            self.run_root_tool(&tool_call);
            return;
        }
        match self.supervisor.request(command, fields.fields()) {
            Ok(data) => {
                let envelope = success_envelope(&data);
                self.respond_success(reply_to, request_id, envelope.clone());
                if control_attach && let Some(terminal_id) = terminal_id {
                    lock(&self.state)
                        .attach_envelopes
                        .insert(terminal_id.to_string(), envelope);
                }
                let update = match owner_update(command, fields.fields(), terminal_id) {
                    // 다른 연결이 쥔 터미널을 보기만(observe) 한 연결이 그 소유를 지우지 않는다.
                    OwnerUpdate::Clear(_) if owned_elsewhere && command != "terminal.close" => {
                        OwnerUpdate::None
                    }
                    update => update,
                };
                self.apply_owner_update(update, origin);
            }
            Err(error) => {
                if let (RuntimeError::Rejected { code, .. }, Some(terminal_id)) =
                    (&error, terminal_id)
                    && CONTROLLER_LOST_CODES.contains(&code.as_str())
                {
                    self.note_controller_lost(terminal_id);
                }
                self.respond_runtime_error(reply_to, request_id, &error);
            }
        }
    }

    fn link_alive(&self, link: u64) -> bool {
        lock(&self.state).links.contains_key(&link)
    }

    // MARK: - Host 명령(3단계 A·B·C)

    /// `host.capabilities`·`host.workspace.enable`·`app.call` — 요청 스레드에서.
    /*
     * Host 명령 처리
     *
     * 변경 전 정책 - `host.workspace.enable` 은 모드만 켜고 부모 앱에는 아무것도 알리지 않았다.
     * 변경 후 정책 - 모드 켜기에 성공하면 그 연결의 신뢰 기기 id 로 부모 앱에
     *   `{"event":"beamlink_device_kind","deviceId":…,"kind":"mac"}` 줄을 낸다(켤 때마다, 중복은 앱이 거른다).
     * 변경 이유 - 신뢰 기기 목록에서 워크스페이스에 접근하는 Mac 클라이언트를 폰과 구분해 보이기 위해(B5).
     * 영향 범위 - 워크스페이스 모드를 켠 인증 연결만. 폰은 이 명령을 부르지 않으므로 와이어·줄 출력 불변.
     */
    fn run_host_command(
        self: &Arc<Self>,
        request_id: Uuid,
        command: &str,
        fields: &JsonObject,
        origin: u64,
        reply_to: u64,
    ) {
        let (live, device_id) = {
            let state = lock(&self.state);
            (
                state.links.get(&reply_to).is_some_and(Link::is_live)
                    && state.links.contains_key(&origin),
                state
                    .links
                    .get(&origin)
                    .and_then(|link| link.device_id.clone()),
            )
        };
        if !live {
            self.respond_error(
                reply_to,
                request_id,
                "NO_SESSION",
                "no active paired session",
            );
            return;
        }
        match command {
            /*
             * 웹 접속 주소 알리기
             *
             * 변경 전 정책 - `host.capabilities` 는 지원 기능 목록만 답했다. 웹 접속 주소는 Mac 설정 화면에서만 보였다.
             * 변경 후 정책 - `webUrls`(부모 앱이 알린 주소, 꺼짐·이 Mac 한정이면 빈 배열)를 함께 답한다.
             * 변경 이유 - 폰 앱의 기기 관리에서 Mac 마다 웹 접속 주소를 보고 복사하게(2026-12-15).
             * 영향 범위 - `host.capabilities` 응답에 키 하나. 이 키를 모르는 클라이언트(원격 Mac)는 무시한다.
             */
            "host.capabilities" => {
                let capabilities = HOST_CAPABILITIES
                    .iter()
                    .map(|name| Json::String((*name).to_string()))
                    .collect();
                let web_urls = self
                    .config
                    .web_urls
                    .get()
                    .into_iter()
                    .map(Json::String)
                    .collect();
                let mut data = JsonObject::new();
                data.set("capabilities", Json::Array(capabilities));
                data.set("webUrls", Json::Array(web_urls));
                self.respond_success(reply_to, request_id, success_envelope(&data.into_json()));
            }
            "host.workspace.enable" => match self.enable_workspace(origin) {
                Ok(()) => {
                    // 클라이언트가 알린 원시 스트림 기능(`rawResync` — 혼잡 시 Host 재동기를 받는다).
                    let has = |feature: &str| {
                        matches!(
                            fields.get("features"),
                            Some(Json::Array(names))
                                if names.iter().any(|name| name.as_str() == Some(feature))
                        )
                    };
                    let resync = has(RAW_RESYNC_FEATURE);
                    // 화면 프레임 모드(`frames`): 화면 명령은 폰 경로로(FRAME_MODE_COMMANDS).
                    let frames = has(FRAMES_FEATURE);
                    // 이 연결의 평소 혼잡 상한(보는 쪽 설정 — raw_congestion_limit).
                    let congestion = raw_congestion_limit(fields.get("rawCongestionMaxBytes"));
                    if let Some(entry) = lock(&self.state).links.get_mut(&origin) {
                        entry.raw_resync = resync;
                        entry.raw_congestion = congestion;
                        entry.frames = frames;
                    }
                    if let (Some(handler), Some(device_id)) =
                        (self.config.app_calls.as_ref(), device_id.as_deref())
                    {
                        handler.device_kind(device_id, "mac");
                    }
                    let mut data = JsonObject::new();
                    data.set("workspace", Json::Bool(true));
                    self.respond_success(reply_to, request_id, success_envelope(&data.into_json()));
                }
                Err((code, message)) => self.respond_error(reply_to, request_id, code, &message),
            },
            "app.call" => {
                self.run_app_call(request_id, fields, origin, reply_to, device_id.as_deref())
            }
            _ => self.respond_error(
                reply_to,
                request_id,
                "INVALID_REQUEST",
                &format!("'{command}' is not a host command"),
            ),
        }
    }

    /*
     * 원격 워크스페이스 모드 켜기 (3단계 B)
     *
     * 변경 전 정책 - (새 기능) 원격 연결은 Host 의 런타임 링크로만 런타임을 썼다(렌더된 ANSI 화면 조각).
     * 변경 후 정책 - 이 연결 전용 gui.sock 클라이언트를 열고(이미 열려 있으면 그대로) 0x03 스트림을 연다. 이후
     *   이 연결의 런타임 요청은 그 클라이언트로, 원시 스트림은 kind 0x04 레코드로, gui 이벤트는 TERMINAL_EVENT 로
     *   간다. 연결이 끝나면 클라이언트를 닫는다(런타임 터미널은 계속 돈다).
     * 변경 이유 - 다른 Mac 의 워크스페이스가 이 Mac 의 런타임을 로컬과 같은 의미로 쓴다(원격 머신).
     * 영향 범위 - `host.workspace.enable` 을 보낸 연결만.
     */
    fn enable_workspace(self: &Arc<Self>, link: u64) -> Result<(), (&'static str, String)> {
        let Some(socket) = self.config.gui_socket.clone() else {
            return Err((
                "WORKSPACE_UNAVAILABLE",
                "this host has no workspace runtime socket".into(),
            ));
        };
        let id = {
            let mut state = lock(&self.state);
            match state.links.get(&link) {
                None => return Err(("NO_SESSION", "no active paired session".into())),
                Some(entry)
                    if entry
                        .workspace
                        .as_ref()
                        .is_some_and(WorkspaceGuiLink::is_open) =>
                {
                    return Ok(());
                }
                Some(_) => {}
            }
            state.next_workspace_id += 1;
            state.next_workspace_id
        };
        let sink = Arc::new(LinkWorkspaceSink {
            inner: Arc::downgrade(self),
            link,
            id,
        });
        let gui = WorkspaceGuiLink::connect(&socket, RUNTIME_REQUEST_TIMEOUT, sink)
            .map_err(|error| ("WORKSPACE_UNAVAILABLE", error.to_string()))?;
        let (previous, start_stream) = {
            let mut state = lock(&self.state);
            match state.links.get_mut(&link) {
                Some(entry) if entry.is_live() => {
                    let previous = entry.workspace.replace(gui.clone());
                    entry.workspace_id = id;
                    entry.raw_seqs.clear();
                    entry.raw_closed.clear();
                    entry.clear_raw_resync();
                    (previous, !entry.stream_started)
                }
                _ => {
                    drop(state);
                    gui.close();
                    return Err(("NO_SESSION", "no active paired session".into()));
                }
            }
        };
        if let Some(previous) = previous {
            previous.close();
        }
        if start_stream {
            self.start_streaming(link);
        }
        Ok(())
    }

    /// 워크스페이스 모드의 런타임 요청: 부른(직렬) 스레드에서 바로 gui.sock 에 쓰고, 응답은 읽기 스레드가 돌려준다.
    fn forward_to_workspace(
        self: &Arc<Self>,
        workspace: &WorkspaceGuiLink,
        request_id: Uuid,
        command: &str,
        fields: &JsonObject,
        origin: u64,
        reply_to: u64,
    ) {
        // `rawResync` 클라이언트: 연 터미널을 기억하고(재동기 대상), 열기 응답의 그림 세대를 남긴다.
        if matches!(command, "terminal.stream.open" | "terminal.stream.close")
            && let Some(terminal) = terminal_id_in(fields.fields())
            && self.track_client_stream(origin, command, &terminal)
            && command == "terminal.stream.open"
        {
            let inner = Arc::downgrade(self);
            let mut fields = fields.fields().to_vec();
            fields.push(compress_images_field());
            workspace.submit(
                command,
                &fields,
                Box::new(move |result| {
                    let Some(inner) = inner.upgrade() else { return };
                    match result {
                        Ok(data) => {
                            inner.record_image_generation(origin, &terminal, &data);
                            inner.respond_success(reply_to, request_id, success_envelope(&data));
                        }
                        Err(error) => inner.respond_runtime_error(reply_to, request_id, &error),
                    }
                }),
            );
            return;
        }
        if command == "terminal.stream.open"
            && let Some(terminal) = terminal_id_in(fields.fields())
        {
            /*
             * 상한으로 닫은 터미널의 다시 열기 미루기 (결함 backpressure-host-cpu-100-mac)
             *
             * 변경 전 정책 - 다시 열기를 바로 런타임에 넘겼다. 연결의 미송신이 아직 상한 위면 새 sync 의 첫 레코드에서
             *   또 닫히고 클라이언트가 또 열어, 초당 수 회 닫힘·열기와 매번 전체 sync 생성(런타임·Host CPU 100%)이
             *   이어졌다 — 그 Mac 의 원격 터미널 입력이 느려졌다.
             * 변경 후 정책 - 상한으로 닫은 터미널이면 미송신이 RAW_RESUME_BYTES 아래로 내려올 때까지(최대
             *   RAW_RESUME_WAIT) 다시 열기를 붙잡았다가 넘긴다. 그 사이 원시 바이트는 전처럼 버린다. 응답은 넘긴 뒤에
             *   간다(클라이언트는 기다리기만 한다 — 옛 클라이언트도 그대로 동작).
             * 변경 이유 - 다른 Mac 에서 이 Mac 터미널 입력이 느림. 로그에 같은 터미널의 닫힘이
             *   초당 ~8회.
             * 영향 범위 - 원격 워크스페이스 연결의 `terminal.stream.open` 중 상한으로 닫았던 터미널만. 처음 열기·
             *   폰 연결은 그대로.
             */
            let held = lock(&self.state).links.get(&origin).and_then(|entry| {
                entry
                    .raw_closed
                    .contains(&terminal)
                    .then(|| entry.transport.clone())
                    .flatten()
            });
            if let Some(transport) = held {
                let inner = Arc::downgrade(self);
                let (workspace, command, fields) =
                    (workspace.clone(), command.to_string(), fields.clone());
                let _ = thread::Builder::new()
                    .name("beamlink.terminal.raw-resume".into())
                    .spawn(move || {
                        let started = std::time::Instant::now();
                        while transport.terminal_frame_bytes_in_flight() > RAW_RESUME_BYTES
                            && started.elapsed() < RAW_RESUME_WAIT
                        {
                            thread::sleep(Duration::from_millis(100));
                        }
                        if let Some(inner) = inner.upgrade() {
                            inner.reopen_raw(
                                &workspace, request_id, &command, &fields, origin, reply_to,
                                &terminal,
                            );
                        }
                    });
                return;
            }
        }
        self.submit_to_workspace(workspace, request_id, command, fields, reply_to);
    }

    /// 상한으로 닫았던 터미널을 다시 연다: 원시 바이트를 다시 받고 새 sync 부터 보낸다.
    #[allow(
        clippy::too_many_arguments,
        reason = "forwards one deferred request as is"
    )]
    fn reopen_raw(
        self: &Arc<Self>,
        workspace: &WorkspaceGuiLink,
        request_id: Uuid,
        command: &str,
        fields: &JsonObject,
        origin: u64,
        reply_to: u64,
        terminal: &str,
    ) {
        if let Some(entry) = lock(&self.state).links.get_mut(&origin) {
            entry.raw_closed.remove(terminal);
        }
        self.submit_to_workspace(workspace, request_id, command, fields, reply_to);
    }

    fn submit_to_workspace(
        self: &Arc<Self>,
        workspace: &WorkspaceGuiLink,
        request_id: Uuid,
        command: &str,
        fields: &JsonObject,
        reply_to: u64,
    ) {
        let inner = Arc::downgrade(self);
        workspace.submit(
            command,
            fields.fields(),
            Box::new(move |result| {
                let Some(inner) = inner.upgrade() else { return };
                match result {
                    Ok(data) => {
                        inner.respond_success(reply_to, request_id, success_envelope(&data))
                    }
                    Err(error) => inner.respond_runtime_error(reply_to, request_id, &error),
                }
            }),
        );
    }

    /// gui.sock 원시 스트림 한 건 → 이 연결의 0x03 스트림 kind 0x04 레코드(payload 그대로, 순서대로).
    fn forward_raw(self: &Arc<Self>, link: u64, id: u64, payload: Vec<u8>) {
        let Some(terminal) = raw_terminal_id(&payload).map(str::to_string) else {
            return;
        };
        // 첫 바이트: 1 sync, 4 그림 유지 sync, 2 출력, 3 크기(런타임 gui.rs RAW_KIND_*).
        let is_sync = matches!(payload.first(), Some(1 | 4));
        let (transport, opening, seq, gui, resync, burst, congestion) = {
            let mut state = lock(&self.state);
            let Some(entry) = state.links.get_mut(&link) else {
                return;
            };
            if entry.workspace_id != id || entry.raw_closed.contains(&terminal) {
                return;
            }
            // 건너뛰는 중(rawResync): 새 sync 가 올 때까지 버린다 — 그 sync 부터 다시 보낸다.
            if entry.raw_resync {
                if is_sync {
                    entry.raw_stale.remove(&terminal);
                    entry
                        .raw_burst
                        .insert(terminal.clone(), std::time::Instant::now());
                } else if entry.raw_stale.contains_key(&terminal) {
                    return;
                }
            }
            let (Some(transport), Some(gui)) = (entry.transport.clone(), entry.workspace.clone())
            else {
                return;
            };
            let seq = entry.raw_seqs.entry(terminal.clone()).or_insert(0);
            *seq += 1;
            (
                transport,
                entry.stream_open.clone(),
                *seq,
                gui,
                entry.raw_resync,
                entry.raw_burst.get(&terminal).copied(),
                // 0 = 아직 정하지 않음(기본값) → 1 MiB.
                if entry.raw_congestion == 0 {
                    RAW_CONGESTION_BYTES
                } else {
                    entry.raw_congestion
                },
            )
        };
        if let Some(opening) = opening {
            opening.wait();
        }
        let in_flight = transport.terminal_frame_bytes_in_flight();
        // rawResync: 평소엔 작은 상한, sync 뒤 몰림만 잠깐 큰 상한(끝내는 때는 RAW_BURST_MAX 참고).
        let limit = if !resync {
            RAW_BYTES_IN_FLIGHT_LIMIT
        } else if burst.is_some_and(|since| {
            is_sync
                || since.elapsed() < RAW_BURST_MIN
                || (since.elapsed() < RAW_BURST_MAX && in_flight > congestion)
        }) {
            RAW_BYTES_IN_FLIGHT_LIMIT
        } else {
            if burst.is_some() {
                if let Some(entry) = lock(&self.state).links.get_mut(&link) {
                    entry.raw_burst.remove(&terminal);
                }
            }
            congestion
        };
        let over_limit = in_flight.saturating_add(payload.len()) > limit;
        let sent = !over_limit
            && TerminalStreamFrame::new(
                terminal.clone(),
                TerminalFrameKind::Raw,
                seq,
                0,
                0,
                payload,
            )
            .is_ok_and(|frame| transport.send_terminal_frame(&frame).is_ok());
        if !sent {
            if resync {
                self.skip_raw_until_resync(link, id, &terminal, &gui, transport, in_flight);
            } else {
                self.end_raw_stream(link, &terminal, &gui, in_flight);
            }
        }
    }

    /// `rawResync` 클라이언트가 연 터미널 기록(열기·닫기). 그 클라이언트가 아니면 false(지금 경로대로).
    fn track_client_stream(&self, link: u64, command: &str, terminal: &str) -> bool {
        let mut state = lock(&self.state);
        let Some(entry) = state.links.get_mut(&link).filter(|entry| entry.raw_resync) else {
            return false;
        };
        // 클라이언트가 직접 열거나 닫으면 건너뛰기·몰림 상태는 끝난다(새 sync 가 오거나 스트림이 없다).
        entry.raw_stale.remove(terminal);
        entry.raw_burst.remove(terminal);
        if command == "terminal.stream.open" {
            entry.raw_open.insert(terminal.to_string());
        } else {
            entry.raw_open.remove(terminal);
            entry.raw_image_generations.remove(terminal);
            entry.raw_runtime_generations.remove(terminal);
        }
        // 새로 연 클라이언트는 그림이 없을 수 있다: 처음부터 다시 시도한다.
        entry.raw_image_overflows.remove(terminal);
        true
    }

    /// 런타임 `terminal.stream.open` 응답의 `imageGeneration` 을 남긴다(다음 재동기의 `keepImages`).
    fn record_image_generation(&self, link: u64, terminal: &str, data: &Json) {
        let generation = data
            .get("imageGeneration")
            .and_then(Json::integer)
            .and_then(|value| u64::try_from(value).ok());
        if let Some(entry) = lock(&self.state).links.get_mut(&link) {
            match generation {
                Some(generation) => entry
                    .raw_runtime_generations
                    .insert(terminal.to_string(), generation),
                None => entry.raw_runtime_generations.remove(terminal),
            };
            // 그 구독의 몰림을 이미 건너뛰고 있으면 클라이언트가 그 그림을 다 받았다고 볼 수 없다.
            let generation = generation.filter(|_| !entry.raw_stale.contains_key(terminal));
            match generation {
                Some(generation) => {
                    entry
                        .raw_image_generations
                        .insert(terminal.to_string(), generation);
                }
                // 옛 런타임(세대를 모름): 그림 유지를 청하지 않는다.
                None => {
                    entry.raw_image_generations.remove(terminal);
                }
            }
        }
    }

    /// 혼잡(`rawResync`): 그 터미널 바이트를 건너뛰고, 미송신이 비워지면 Host 가 다시 구독해 최신 sync 를 보낸다.
    /// 클라이언트에는 아무것도 알리지 않는다 — 다음에 받는 것이 새 sync 다.
    fn skip_raw_until_resync(
        self: &Arc<Self>,
        link: u64,
        id: u64,
        terminal: &str,
        gui: &WorkspaceGuiLink,
        transport: Arc<dyn TerminalSessionTransport>,
        in_flight: usize,
    ) {
        let token = lock(&self.state).links.get_mut(&link).and_then(|entry| {
            // sync 뒤 몰림(그림 다시 보내기)을 다 보내지 못했다: 클라이언트 그림이 모자랄 수 있으니 다음 재동기는
            // 그림까지 다시 받는다(세대를 잊는다).
            if entry.raw_burst.remove(terminal).is_some() {
                entry.raw_image_generations.remove(terminal);
                *entry
                    .raw_image_overflows
                    .entry(terminal.to_string())
                    .or_insert(0) += 1;
            }
            if entry.raw_stale.contains_key(terminal) {
                return None;
            }
            entry.raw_stale_token += 1;
            entry
                .raw_stale
                .insert(terminal.to_string(), entry.raw_stale_token);
            Some(entry.raw_stale_token)
        });
        let Some(token) = token else {
            return;
        };
        (self.config.diagnostics)(format!(
            "beamlink terminal: remote workspace stream for {terminal} skipped (congested, {in_flight} bytes in flight); resync when drained"
        ));
        let inner = Arc::downgrade(self);
        let (gui, terminal) = (gui.clone(), terminal.to_string());
        let _ = thread::Builder::new()
            .name("beamlink.terminal.raw-resync".into())
            .spawn(move || {
                // 아직 이 건너뛰기 중이고 클라이언트가 열어 둔 동안만 — 비워지면 다시 구독한다. 그 사이 클라이언트가 새로
                // 열어 또 건너뛰면 번호가 바뀌어, 그때 생긴 스레드만 남는다(둘이 함께 구독해 그림을 두 번 보내지 않게).
                let still_wanted = |inner: &Inner| {
                    lock(&inner.state).links.get(&link).and_then(|entry| {
                        (entry.workspace_id == id
                            && entry.raw_stale.get(&terminal) == Some(&token)
                            && entry.raw_open.contains(&terminal))
                        .then(|| entry.raw_images_to_keep(&terminal))
                    })
                };
                let keep_images = loop {
                    let Some(inner) = inner.upgrade() else { return };
                    let Some(keep) = still_wanted(&inner) else {
                        if let Some(entry) = lock(&inner.state).links.get_mut(&link) {
                            entry.end_raw_skip(&terminal, token);
                        }
                        return;
                    };
                    if transport.terminal_frame_bytes_in_flight() <= RAW_RESYNC_RESUME_BYTES {
                        break keep;
                    }
                    drop(inner);
                    thread::sleep(Duration::from_millis(5));
                };
                let mut fields = vec![
                    ("terminalId".to_string(), Json::String(terminal.clone())),
                    compress_images_field(),
                ];
                if let Some(generation) = keep_images {
                    fields.push((
                        "keepImages".to_string(),
                        Json::Number(generation.to_string()),
                    ));
                }
                let reply = {
                    let inner = inner.clone();
                    let terminal = terminal.clone();
                    Box::new(move |result: Result<Json, RuntimeError>| {
                        let Some(inner) = inner.upgrade() else { return };
                        match result {
                            Ok(data) => inner.record_image_generation(link, &terminal, &data),
                            // 다시 구독하지 못했다: 클라이언트가 스스로 다시 열게 한다(옛 경로).
                            Err(_) => {
                                if let Some(entry) = lock(&inner.state).links.get_mut(&link) {
                                    entry.end_raw_skip(&terminal, token);
                                }
                                inner.emit_event_to(
                                    link,
                                    "terminal.stream.ended",
                                    &format!(
                                        "{{\"terminalId\":\"{}\",\"reason\":\"backpressure\"}}",
                                        swift_json_escaped(&terminal)
                                    ),
                                );
                            }
                        }
                    })
                };
                gui.submit("terminal.stream.open", &fields, reply);
            });
    }

    /// 원시 스트림을 보낼 수 없다(미송신 상한·송신 실패): 그 터미널 스트림을 런타임에서 닫고 클라이언트에
    /// `terminal.stream.ended` 를 보낸다 — 클라이언트는 다시 열어 새 sync 부터 받는다. 버린 바이트는 보내지 않는다.
    fn end_raw_stream(&self, link: u64, terminal: &str, gui: &WorkspaceGuiLink, in_flight: usize) {
        let newly = lock(&self.state)
            .links
            .get_mut(&link)
            .is_some_and(|entry| entry.raw_closed.insert(terminal.to_string()));
        if !newly {
            return;
        }
        // 읽기 스레드 안이라 답을 기다리지 않는다(기다리면 그 답을 읽을 스레드가 자기 자신이다).
        gui.send_ignoring(
            "terminal.stream.close",
            &[("terminalId".to_string(), Json::String(terminal.to_string()))],
        );
        // 미송신 바이트를 함께 남긴다 — 줄지 않는 막힘인지 일시 밀림인지 로그로 가린다.
        (self.config.diagnostics)(format!(
            "beamlink terminal: remote workspace stream for {terminal} closed (backpressure, {in_flight} bytes in flight)"
        ));
        self.emit_event_to(
            link,
            "terminal.stream.ended",
            &format!(
                "{{\"terminalId\":\"{}\",\"reason\":\"backpressure\"}}",
                swift_json_escaped(terminal)
            ),
        );
    }

    /// gui.sock 이벤트 → 이 연결에만 TERMINAL_EVENT(본문 그대로).
    fn forward_workspace_event(&self, link: u64, id: u64, event: Json) {
        let transport = {
            let state = lock(&self.state);
            match state.links.get(&link) {
                Some(entry) if entry.workspace_id == id && entry.workspace.is_some() => {
                    entry.transport.clone()
                }
                _ => None,
            }
        };
        let Some(transport) = transport else { return };
        let mut message = ControlMessage::new(ControlMessageType::TerminalEvent);
        message.terminal_payload = Some(event.to_compact_string());
        if let Ok(message) = message.validated() {
            let _ = transport.send_control(&message);
        }
    }

    /// gui.sock 이 끊겼다(런타임 재시작 등): 워크스페이스 모드를 풀고 `workspace.disconnected` 를 알린다.
    /// 클라이언트는 다시 `host.workspace.enable` 해서 새로 붙는다.
    fn workspace_closed(&self, link: u64, id: u64) {
        let closed = {
            let mut state = lock(&self.state);
            match state.links.get_mut(&link) {
                Some(entry) if entry.workspace_id == id && entry.workspace.is_some() => {
                    entry.workspace = None;
                    entry.raw_seqs.clear();
                    entry.raw_closed.clear();
                    entry.clear_raw_resync();
                    true
                }
                _ => false,
            }
        };
        if closed {
            self.emit_event_to(link, "workspace.disconnected", "{}");
        }
    }

    /*
     * 앱 소유 기능 (3단계 C)
     *
     * 변경 전 정책 - (새 기능) 원격 연결은 앱이 가진 상태(사이드바)·확장 기능(files·git)을 쓸 수 없었다.
     * 변경 후 정책 - `app.call {method, params}` 를 부모 앱에 넘기고(stdout 줄 이벤트) 앱의 답(stdin 줄)을 같은
     *   request_id 로 돌려준다. 시한 30초(`API_TIMEOUT`), 256 KiB 넘는 답은 `RESPONSE_TOO_LARGE`, 연결마다 동시
     *   [`MAX_APP_CALLS_PER_LINK`] 건(넘으면 `BUSY`).
     * 변경 이유 - 원격 머신의 그룹·정렬·파일·git 은 그 Mac 의 앱이 정본이다(사용자 결정: 그룹은 각 머신에 귀속).
     * 영향 범위 - `app.call` 을 보낸 연결만.
     */
    fn run_app_call(
        &self,
        request_id: Uuid,
        fields: &JsonObject,
        origin: u64,
        reply_to: u64,
        device_id: Option<&str>,
    ) {
        let Some(handler) = self.config.app_calls.clone() else {
            self.respond_error(
                reply_to,
                request_id,
                "TOOL_UNAVAILABLE",
                "this host has no app to answer app.call",
            );
            return;
        };
        let method = field(fields.fields(), "method")
            .and_then(Json::as_str)
            .filter(|method| !method.is_empty());
        let params = match field(fields.fields(), "params") {
            None | Some(Json::Null) => Some(Json::Object(Vec::new())),
            Some(object @ Json::Object(_)) => Some(object.clone()),
            Some(_) => None,
        };
        let (Some(method), Some(params)) = (method, params) else {
            self.respond_error(
                reply_to,
                request_id,
                "INVALID_REQUEST",
                "app.call needs a method and object params",
            );
            return;
        };
        let admitted = lock(&self.state)
            .links
            .get_mut(&origin)
            .is_some_and(|entry| {
                let admit = entry.app_calls_in_flight < MAX_APP_CALLS_PER_LINK;
                if admit {
                    entry.app_calls_in_flight += 1;
                }
                admit
            });
        if !admitted {
            self.respond_error(reply_to, request_id, "BUSY", "too many app calls in flight");
            return;
        }
        let result = handler.call(device_id, method, &params);
        if let Some(entry) = lock(&self.state).links.get_mut(&origin) {
            entry.app_calls_in_flight = entry.app_calls_in_flight.saturating_sub(1);
        }
        match result {
            Ok(envelope) => self.respond_success(reply_to, request_id, envelope),
            Err(AppCallError::Timeout) => self.respond_error(
                reply_to,
                request_id,
                "API_TIMEOUT",
                &format!("the app did not answer '{method}'"),
            ),
            Err(AppCallError::Unavailable { code, message }) => {
                self.respond_error(reply_to, request_id, &code, &message)
            }
        }
    }

    /*
     * 변경 전 정책 - 소유자는 늘 지금 연결이거나 끝난 연결이었다. observe attach·detach·release·
     *   close 가 성공하면 누가 보냈든 그 터미널의 소유 기록을 지웠다.
     * 변경 후 정책 - 살아 있는 다른 연결이 소유한 터미널이면: 이 연결의 observe attach·detach 는
     *   소유 기록을 지우지 않고(close 만 지운다), 이 연결의 `terminal.release` 는 런타임에 가지 않고
     *   `CONTROLLER_STALE` 이다.
     * 변경 이유 - Host 다중 연결: 보기만 하는 연결이 다른 연결의 컨트롤을 풀거나 쓰기 권한을
     *   얻으면 안 된다(시험 `two_connections_receive_terminal_frames_side_by_side` 에서 발견).
     * 영향 범위 - 원격 연결이 둘 이상이고 한 터미널을 함께 볼 때. 혼자 붙은 폰은 전과 같다.
     */
    /// 이 터미널을 `origin` 이 아닌 살아 있는 링크가 쥐고 있는지.
    fn owned_by_other_live_link(&self, terminal_id: &str, origin: u64) -> bool {
        let state = lock(&self.state);
        state
            .controller_owners
            .get(terminal_id)
            .is_some_and(|owner| {
                *owner != origin && state.links.get(owner).is_some_and(Link::is_live)
            })
    }

    fn run_global_tool(&self, call: &ToolCall<'_>) {
        let &ToolCall {
            request_id,
            command,
            fields,
            terminal_id,
            origin,
            reply_to,
            device_id,
        } = call;
        let Some(tools) = &self.tools else {
            self.respond_error(
                reply_to,
                request_id,
                "TOOL_UNAVAILABLE",
                "terminal host tools are unavailable",
            );
            return;
        };
        match tools.handle_as(
            device_id,
            command,
            terminal_id.unwrap_or(""),
            &self.config.home_directory,
            fields.fields(),
        ) {
            Ok(data) => {
                if !self.link_alive(origin) {
                    self.respond_error(
                        reply_to,
                        request_id,
                        "CONTROLLER_STALE",
                        &format!(
                            "the connection that sent '{command}' was replaced by a newer session"
                        ),
                    );
                    return;
                }
                self.respond_success(reply_to, request_id, success_envelope(&data));
            }
            Err(HostToolError::Tool { code, message }) => {
                self.respond_error(reply_to, request_id, &code, &message)
            }
            Err(HostToolError::Runtime(error)) => {
                self.respond_error(reply_to, request_id, "TOOL_ERROR", &error.to_string());
            }
            Err(HostToolError::Other(message)) => {
                self.respond_error(reply_to, request_id, "TOOL_ERROR", &message)
            }
        }
    }

    fn run_root_tool(&self, call: &ToolCall<'_>) {
        let &ToolCall {
            request_id,
            command,
            fields,
            terminal_id,
            origin,
            reply_to,
            device_id,
        } = call;
        let (Some(tools), Some(terminal_id)) = (&self.tools, terminal_id) else {
            self.respond_error(
                reply_to,
                request_id,
                "TOOL_UNAVAILABLE",
                "terminal host tools are unavailable",
            );
            return;
        };
        let result = self.current_directory(terminal_id).and_then(|root| {
            if !self.link_alive(origin) {
                return Err(HostToolError::Tool {
                    code: "CONTROLLER_STALE".into(),
                    message: "the connection was replaced while resolving the terminal root".into(),
                });
            }
            tools.handle_as(device_id, command, terminal_id, &root, fields.fields())
        });
        match result {
            Ok(data) => self.respond_success(reply_to, request_id, success_envelope(&data)),
            Err(HostToolError::Tool { code, message }) => {
                self.respond_error(reply_to, request_id, &code, &message)
            }
            Err(HostToolError::Runtime(error)) => {
                self.respond_runtime_error(reply_to, request_id, &error)
            }
            Err(HostToolError::Other(message)) => {
                self.respond_error(reply_to, request_id, "TOOL_ERROR", &message)
            }
        }
    }

    /// 터미널 cwd 는 폰이 아니라 런타임에 묻는다(`terminal.context`, 셸 `cd` 반영).
    fn current_directory(&self, terminal_id: &str) -> Result<String, HostToolError> {
        let response = self
            .supervisor
            .request(
                "terminal.context",
                &[(
                    "terminalId".to_string(),
                    Json::String(terminal_id.to_string()),
                )],
            )
            .map_err(HostToolError::Runtime)?;
        match response.get("cwd").and_then(Json::as_str) {
            Some(cwd) if !cwd.is_empty() => Ok(cwd.to_string()),
            _ => Err(HostToolError::Tool {
                code: "NO_CWD".into(),
                message: format!("terminal {terminal_id} has no resolved working directory"),
            }),
        }
    }

    /// 256 KiB 를 넘는 성공 응답은 같은 id 로 RESPONSE_TOO_LARGE(조용히 버리지 않는다).
    fn respond_success(&self, link: u64, request_id: Uuid, payload: String) {
        let size = payload.len();
        if size > ControlMessage::MAX_TERMINAL_PAYLOAD_BYTES {
            self.respond_error(
                link,
                request_id,
                "RESPONSE_TOO_LARGE",
                &format!(
                    "runtime reply is {size} bytes; the terminal control limit is {} bytes",
                    ControlMessage::MAX_TERMINAL_PAYLOAD_BYTES
                ),
            );
            return;
        }
        self.respond(link, terminal_response(request_id, payload));
    }

    fn respond_runtime_error(&self, link: u64, request_id: Uuid, error: &RuntimeError) {
        let (code, message) = runtime_error_code(error);
        self.respond_error(link, request_id, &code, &message);
    }

    fn respond_error(&self, link: u64, request_id: Uuid, code: &str, message: &str) {
        self.respond(
            link,
            terminal_response(request_id, error_envelope(code, message)),
        );
    }

    /// 응답은 요청이 온 연결로만 간다.
    fn respond(&self, link: u64, message: Option<ControlMessage>) {
        let Some(message) = message else {
            return;
        };
        let transport = lock(&self.state).transport_of(link);
        if let Some(transport) = transport {
            let _ = transport.send_control(&message);
        }
    }
}

/// 요청 하나의 처리 문맥.
struct Request<'a> {
    request_id: Uuid,
    command: &'a str,
    fields: &'a mut JsonObject,
    terminal_id: Option<&'a str>,
    /// 요청이 도착한 링크(소유권 판단).
    origin: u64,
    /// 응답을 보낼 링크.
    reply_to: u64,
    owners: &'a HashMap<String, u64>,
    /// 소유 링크가 이미 끝난 터미널(조용한 선점 대상).
    dead_owners: &'a HashMap<String, u64>,
    device_id: Option<&'a str>,
}

/// Host 도구 명령 하나.
struct ToolCall<'a> {
    request_id: Uuid,
    command: &'a str,
    fields: &'a JsonObject,
    terminal_id: Option<&'a str>,
    origin: u64,
    reply_to: u64,
    device_id: Option<&'a str>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 연결이 고른 혼잡 상한: 없거나 숫자가 아니면 1 MiB, 범위 밖은 0.5~16 MiB 로 자른다.
    #[test]
    fn congestion_limit_comes_from_the_client_within_bounds() {
        let n = |v: &str| Json::Number(v.into());
        assert_eq!(raw_congestion_limit(None), RAW_CONGESTION_BYTES);
        assert_eq!(
            raw_congestion_limit(Some(&Json::String("4".into()))),
            RAW_CONGESTION_BYTES
        );
        assert_eq!(raw_congestion_limit(Some(&n("4194304"))), 4 * 1024 * 1024);
        assert_eq!(
            raw_congestion_limit(Some(&n("1"))),
            RAW_CONGESTION_MIN_BYTES
        );
        assert_eq!(
            raw_congestion_limit(Some(&n("-5"))),
            RAW_CONGESTION_MIN_BYTES
        );
        assert_eq!(
            raw_congestion_limit(Some(&n("999999999999"))),
            RAW_CONGESTION_MAX_BYTES
        );
        assert!(RAW_CONGESTION_MIN_BYTES > RAW_RESYNC_RESUME_BYTES);
        assert!(RAW_CONGESTION_MAX_BYTES < RAW_BYTES_IN_FLIGHT_LIMIT);
    }

    /// 폰이 실제로 보내는 명령은 모두 허용되고, 관리·GUI 전용 명령은 막힌다.
    #[test]
    fn remote_allowlist_covers_phone_commands_and_blocks_admin_ones() {
        for phone in [
            "terminal.list",
            "terminal.create",
            "terminal.attach",
            "terminal.input",
            "terminal.resync",
            "terminal.release",
            "terminal.close",
            "terminal.rename",
            "terminal.context",
            "terminal.history",
            "terminal.agent_read",
            "terminal.modes",
            "workspace.meta.get",
            "workspace.folder.list",
            "workspace.project.add",
            "workspace.project.remove",
            "push.register",
            "push.unregister",
        ] {
            assert!(is_remote_client_command(phone), "{phone} must be allowed");
        }
        for command in HOST_TOOL_COMMANDS
            .iter()
            .chain(HOST_GLOBAL_TOOL_COMMANDS.iter())
            .chain(CONTROLLER_WRITE_COMMANDS.iter())
        {
            assert!(
                is_remote_client_command(command),
                "{command} must be allowed"
            );
        }
        for admin in [
            "runtime.shutdown",
            "workspace.meta.set",
            "terminal.stream.open",
            "terminal.stream.close",
            "terminal.release_all",
            "terminal.not_a_command",
        ] {
            assert!(!is_remote_client_command(admin), "{admin} must be refused");
        }
    }

    /// Host 명령은 모든 원격 연결에, gui.sock 전용 명령은 워크스페이스 모드에만. 관리 명령은 어느 쪽도 금지.
    #[test]
    fn workspace_allowlist_adds_gui_commands_but_keeps_admin_ones_out() {
        for host in HOST_COMMANDS {
            assert!(is_remote_client_command(host), "{host}");
            assert!(is_workspace_client_command(host), "{host}");
        }
        for gui in WORKSPACE_ONLY_COMMANDS {
            assert!(
                !is_remote_client_command(gui),
                "{gui} outside workspace mode"
            );
            assert!(is_workspace_client_command(gui), "{gui} in workspace mode");
        }
        for command in REMOTE_CLIENT_COMMANDS {
            assert!(is_workspace_client_command(command), "{command}");
        }
        for admin in [
            "runtime.shutdown",
            "workspace.meta.set",
            "terminal.release_all",
        ] {
            assert!(
                !is_workspace_client_command(admin),
                "{admin} must stay refused"
            );
        }
    }
}
