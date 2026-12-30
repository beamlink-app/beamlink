//! Host CLI 자식 프로세스와 그 IPC(Swift `HostController`).
//!
//! GUI 는 호스트를 프로세스 안에 갖지 않는다. `BeamLinkHost` 를 띄워 stdin 으로 줄 단위 JSON 명령을
//! 보내고, stdout·stderr 를 한 파이프로 합쳐 줄 단위로 받는다. 줄은 전용 읽기 스레드가 잘라
//! 메인 스레드에 **순서대로** 넘긴다(붙어 온 줄 유실 수정이 계약).

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use beamlink_host::pairing_qr::{
    PairingEnvironment, preferred_local_ipv4, tailscale_ipv4_from_ifconfig,
    tailscale_ipv4_from_interfaces,
};
use beamlink_protocol::{Json, NewlineDelimitedBuffer, parse_json};
use gpui::{App, AsyncApp, Global};

use crate::app_log;
use crate::host_state::{HostState, LatencyStats, LogLevel};
use crate::launch::Preferences;
use crate::macos::UserDefaults;
use crate::settings;
use crate::trust_store::quoted;

/// 현재 실행 중인 BeamLinkHost 자식 PID (SIGTERM 정상 종료 시 SIGINT 전달용).
static HOST_CHILD_PID: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// 실행 중인 `BeamLinkHost` 의 PID(없으면 0). async-signal-safe.
pub fn current_host_pid() -> i32 {
    HOST_CHILD_PID.load(std::sync::atomic::Ordering::SeqCst)
}

/// 멈춘 CLI 를 기다리는 한도. 넘으면 SIGKILL.
const STOP_WAIT: Duration = Duration::from_secs(5);
/// 페어링 QR 갱신 주기(Swift `startPairingQRRefreshTimer`).
const QR_REFRESH: Duration = Duration::from_secs(5);
/// 페어링 QR 1회용 비밀의 수명. Host 에도 같은 값을 넘긴다(`pairingOffer ttlMs`).
const PAIRING_OFFER_LIFETIME: Duration = Duration::from_secs(10 * 60);

/// 지금 화면 QR 에 실은 1회용 비밀(원문은 이 프로세스에만, Host 에는 해시만).
struct PairingOffer {
    secret: String,
    opened: Instant,
}

struct Running {
    child: Arc<Mutex<Child>>,
    stdin: ChildStdin,
}

/// 컨트롤러 상태(gpui Global). 화면이 읽는 값은 `HostState` 에 둔다.
#[derive(Default)]
pub struct HostController {
    running: Option<Running>,
    /// 프로세스마다 하나씩 올린다. 끝난 프로세스의 늦은 줄·EOF 를 버리는 데 쓴다.
    generation: u64,
    has_certificate: bool,
    /// 정지 대기 중(그동안 Start 는 무시 — Swift 는 대기 동안 메인 스레드가 멈췄다).
    stopping: bool,
    /// 정지가 끝나면 다시 시작(인증서 교체).
    restart_after_stop: bool,
    virtual_display_ids: Vec<u32>,
    /// 마지막으로 CLI 에 요청한 가상 디스플레이 스펙(중복 요청 방지·생성 중 해제 누락 방지).
    requested_virtual_display: Option<VirtualDisplaySpec>,
    /// 화면 세션 활성 여부(원격 Mac 터미널 연결과 분리).
    screen_session_active: bool,
    client_privacy_preference: Option<bool>,
    /// 폰이 맞춰 달라고 한 가상 화면 크기(화소, 이미 다듬은 값). None 이면 모니터와 같은 크기.
    client_fit: Option<(i64, i64)>,
    live: LiveQuality,
    shield: beamlink_host::macos::privacy_shield::PrivacyShield,
    /// 화면 변경 디바운스(500ms) — 새 알림이 오면 올려 이전 대기를 무효로 한다.
    reconcile_generation: u64,
    /// 옮긴 창 다시 맞추기([`finish_window_restore`])의 세대.
    restore_generation: u64,
    perf: crate::perf_log::PerfLog,
    /// 오류 알럿이 메인 창에 떠 있다.
    error_alert_open: bool,
    /// Host 가 바로 앞에 알린 다른 연결 수(`beamlink_connection_peers`). 다음 수락·종료 줄이 한 번 쓴다.
    pending_peers: Option<usize>,
    /// BeamLinkHost 비정상 종료 시 자동 자가복구(지수 백오프 + 상한).
    host_recovery: CrashRecovery,
    /// 화면 QR 의 1회용 페어링 비밀. 쓰이거나 수명이 다하면 새로 연다.
    pairing_offer: Option<PairingOffer>,
}

/// Host 프로세스 비정상 종료 자가복구 정책: 최근 60초 내 최대 5회, 1s→2s→4s→8s→16s 백오프.
#[derive(Default)]
struct CrashRecovery {
    recent_crashes: Vec<Instant>,
}

const HOST_RECOVERY_WINDOW: Duration = Duration::from_secs(60);
const HOST_RECOVERY_MAX_ATTEMPTS: usize = 5;

impl CrashRecovery {
    fn record_crash(&mut self, now: Instant) -> Option<(usize, Duration)> {
        self.recent_crashes
            .retain(|t| now.saturating_duration_since(*t) < HOST_RECOVERY_WINDOW);
        if self.recent_crashes.len() >= HOST_RECOVERY_MAX_ATTEMPTS {
            return None;
        }
        self.recent_crashes.push(now);
        let attempt = self.recent_crashes.len();
        let secs = 1u64 << (attempt - 1).min(4);
        Some((attempt, Duration::from_secs(secs)))
    }
}

impl Global for HostController {}

#[derive(Default, Clone)]
struct LiveQuality {
    codec: String,
    width: i64,
    height: i64,
    fps: f64,
    bitrate_bps: i64,
}

impl LiveQuality {
    /// Swift `LiveVideoQuality.summary`.
    fn summary(&self) -> String {
        if self.width <= 0 || self.height <= 0 {
            return String::new();
        }
        format!(
            "{}x{}@{} {}Mbps codec={}",
            self.width,
            self.height,
            self.fps as i64,
            self.bitrate_bps / 1_000_000,
            self.codec
        )
    }
}

/// 앱 시작 때(② 인증서, ⑦ 종료 훅, ⑧ 버전 로그). 트러스트 저장소 뒤에 부른다.
pub fn init(cx: &mut App) {
    let mut controller = HostController::default();
    let certificate = crate::trust_store::TrustStore::default_path()
        .and_then(|path| path.parent().map(PathBuf::from))
        .ok_or_else(|| "no Application Support folder".to_string())
        .and_then(|dir| {
            beamlink_host::certificate::current_or_create(
                &dir,
                beamlink_host::certificate::DEFAULT_COMMON_NAME,
                beamlink_host::certificate::DEFAULT_VALIDITY_DAYS,
                &mut beamlink_host::SystemRandom,
            )
        });
    controller.has_certificate = certificate.is_ok();
    cx.set_global(controller);
    crate::local_input::init(cx);
    if let Err(error) = certificate {
        app_log::add(
            cx,
            LogLevel::Error,
            format!("Failed to load certificate: {error}"),
        );
    }
    cx.on_app_quit(|cx| {
        app_log::add(cx, LogLevel::Info, QUITTING_LINE);
        crate::local_input::disarm(cx);
        // 화면 세션 중에 끄면 옮긴 창부터 되돌린다(가상 화면은 아래에서 Host 와 함께 사라진다).
        cx.global_mut::<HostController>()
            .shield
            .remove(&mut crate::macos::AppShieldUi);
        // 터미널 유지(기본 켬)가 꺼져 있을 때만 런타임을 함께 정리한다. 소켓에 한 번 쓰고 최대 1초만
        // 답을 기다리므로 종료를 붙잡지 않는다(Swift willTerminate 와 같은 순서 — CLI 보다 먼저).
        let home = std::env::home_dir();
        stop_terminal_runtime_on_quit(
            UserDefaults::standard()
                .bool(settings::KEEP_ALIVE_ON_QUIT_KEY)
                .unwrap_or(true),
            crate::workspace::sessions::runtime_dir().as_deref(),
            home.as_deref(),
            |dir, home| beamlink_host::terminal::legacy_agent_for(dir, home, None),
            beamlink_host::terminal::request_runtime_shutdown,
        );
        // CLI(와 가상 디스플레이)를 고아로 남기지 않는다.
        if let Some(running) = &cx.global::<HostController>().running
            && let Ok(child) = running.child.lock()
        {
            beamlink_host::macos::signals::send_sigint(&child);
        }
        async {}
    })
    .detach();
    register_login_item_once(cx);
    app_log::add(
        cx,
        LogLevel::Info,
        launched_line(&crate::macos::bundle_version()),
    );
}

/// 앱 로그의 실행·종료 줄(진단 때 앱이 언제 켜지고 꺼졌는지 본다 — Swift `addLog` 문구 그대로).
const QUITTING_LINE: &str = "BeamLink app quitting";

fn launched_line(version: &str) -> String {
    format!("BeamLink app launched (v{version})")
}

/*
 * 종료 때 터미널 런타임 정리 (Swift `HostController` willTerminate 의 `TerminalAgent.stopRuntime()`)
 *
 * 변경 전 정책 - 앱 종료 때 런타임을 건드리지 않았다. 설정 "종료 뒤에도 터미널 세션 유지"를 꺼도 저장만
 *   되고 세션이 계속 살았다.
 * 변경 후 정책 - 그 설정이 꺼져 있으면 런타임 상태 폴더 기준으로 멈춘다: 옛 launchd 에이전트가 올라와
 *   있으면 bootout + plist 삭제(기본 상태 폴더일 때만 — `legacy_for` 가 그 판정), 아니면 런타임 소켓에
 *   `runtime.shutdown`. 설정이 켜져 있거나(기본) 상태 폴더를 모르면 아무것도 하지 않는다.
 * 변경 이유 - Swift 와 같은 종료 동작(설정이 실제로 효과를 갖게).
 * 영향 범위 - 앱 종료 순간, 그 설정이 꺼진 경우만. 개발·시험 상태 폴더(`BEAMLINK_WORKSPACE_RUNTIME_DIR`)는
 *   launchd 에 닿지 않는다.
 */
fn stop_terminal_runtime_on_quit(
    keep_alive: bool,
    runtime_dir: Option<&std::path::Path>,
    home: Option<&std::path::Path>,
    legacy_for: impl FnOnce(
        &std::path::Path,
        &std::path::Path,
    ) -> Option<Arc<dyn beamlink_host::terminal::LegacyLaunchAgent>>,
    request_shutdown: impl FnOnce(&std::path::Path),
) -> Option<beamlink_host::terminal::RuntimeStop> {
    if keep_alive {
        return None;
    }
    let dir = runtime_dir?;
    let legacy = home.and_then(|home| legacy_for(dir, home));
    Some(beamlink_host::terminal::stop_runtime(
        dir,
        legacy.as_deref(),
        request_shutdown,
    ))
}

const DID_OFFER_LOGIN_ITEM_KEY: &str = "beamlink.didOfferLoginItem";

/*
 * 로그인 항목 자동 등록(Swift registerLoginItemOnce 와 같은 정책)
 *
 * 변경 전 정책 - Rust 앱은 로그인 항목을 스스로 등록하지 않았다.
 * 변경 후 정책 - 첫 실행에 한 번(beamlink.didOfferLoginItem 을 먼저 true 로 저장) .app 번들일 때만
 *   SMAppService.mainApp 이 notRegistered 면 등록한다. 사용자가 끄면 다시 켜지 않는다.
 * 변경 이유 - 리스너가 앱의 자식이라 재부팅 뒤 무인 연결 복구에는 로그인 시 실행이 필요하다.
 *   Swift 에서 올라온 설치본은 플래그가 이미 true 라 아무것도 하지 않는다.
 * 영향 범위 - 로그인 항목 상태. 리스너·업데이트 동작과 무관.
 */
fn register_login_item_once(cx: &mut App) {
    let defaults = UserDefaults::standard();
    if defaults.bool(DID_OFFER_LOGIN_ITEM_KEY) == Some(true) {
        return;
    }
    defaults.set_bool(DID_OFFER_LOGIN_ITEM_KEY, true);
    if !crate::macos::is_in_app_bundle() {
        return;
    }
    match crate::macos::login_item_status() {
        Some(0) => match crate::macos::register_login_item() {
            Ok(()) => app_log::add(
                cx,
                LogLevel::Info,
                "Login item registered — BeamLink starts at login",
            ),
            Err(error) => app_log::add(
                cx,
                LogLevel::Warning,
                format!("Login item registration failed: {error}"),
            ),
        },
        Some(status) => app_log::add(
            cx,
            LogLevel::Info,
            format!("Login item already registered (status {status})"),
        ),
        None => {}
    }
}

pub fn is_listening(cx: &App) -> bool {
    cx.global::<HostState>().is_listening
}

pub fn toggle_listening(cx: &mut App) {
    if is_listening(cx) {
        stop_listening(cx);
    } else {
        start_listening(cx);
    }
}

/// 오류 알럿(Swift `.alert("BeamLink", isPresented: errorMessage != nil)`): 값이 생기면
/// 메인 창에 띄우고, OK 로 닫으면 값을 비운다. 값이 먼저 비면 그 알럿을 닫는다(다른 시트는 그대로).
fn set_error(cx: &mut App, message: Option<String>) {
    let previous = std::mem::replace(
        &mut cx.global_mut::<HostState>().error_message,
        message.clone(),
    );
    let alert_open = cx.global::<HostController>().error_alert_open;
    let Some(change) = error_alert_change(previous.as_deref(), message.as_deref(), alert_open)
    else {
        return;
    };
    if change.close_open_alert {
        cx.global_mut::<HostController>().error_alert_open = false;
        crate::shell::with_main_window(cx, |window, _| crate::macos::end_sheet(window));
    }
    let (Some(alert), Some(text)) = (change.show, message) else {
        cx.refresh_windows();
        return;
    };
    let app = cx.to_async();
    let mut opened = false;
    crate::shell::with_main_window(cx, |window, _| {
        opened = alert.show(window, move |_| {
            let text = text.clone();
            let _ = app.update(|cx| {
                cx.global_mut::<HostController>().error_alert_open = false;
                if clears_on_dismiss(cx.global::<HostState>().error_message.as_deref(), &text) {
                    cx.global_mut::<HostState>().error_message = None;
                }
                cx.refresh_windows();
            });
        });
    });
    cx.global_mut::<HostController>().error_alert_open = opened;
}

/// 오류 값이 바뀔 때 알럿에 할 일.
#[derive(Debug, PartialEq)]
struct ErrorAlertChange {
    /// 떠 있는 오류 알럿을 닫는다.
    close_open_alert: bool,
    /// 새로 띄울 알럿(제목 "BeamLink", 본문 = 오류 문구).
    show: Option<crate::alerts::Alert>,
}

/// 값이 그대로면 아무것도 안 한다(None). 바뀌면 떠 있던 알럿을 닫고, 새 값이 있으면 그 알럿을 띄운다.
fn error_alert_change(
    previous: Option<&str>,
    next: Option<&str>,
    alert_open: bool,
) -> Option<ErrorAlertChange> {
    if previous == next {
        return None;
    }
    Some(ErrorAlertChange {
        close_open_alert: alert_open,
        show: next.map(crate::alerts::error),
    })
}

/// OK 로 닫았을 때 오류 값을 비우는지 — 그 사이 다른 오류로 바뀌었으면 새 값은 둔다.
fn clears_on_dismiss(current: Option<&str>, shown: &str) -> bool {
    current == Some(shown)
}

fn port_is_valid(port: u16) -> bool {
    (1024..=65535).contains(&port)
}

/// 사전 검사 순서·문구는 Swift 와 같다.
pub fn start_listening(cx: &mut App) {
    if is_listening(cx) || cx.global::<HostController>().stopping {
        return;
    }
    let port = cx.global::<HostState>().port;
    if let Err(blocked) = preflight(
        cx.global::<HostController>().has_certificate,
        port,
        beamlink_host::macos::accessibility_trusted,
        beamlink_host::macos::screen_capture_preflight,
    ) {
        match blocked.action {
            PreflightAction::None => {}
            PreflightAction::PromptAccessibility => {
                beamlink_host::macos::prompt_accessibility();
            }
            PreflightAction::OpenScreenRecordingSettings => {
                let _ = Command::new("/usr/bin/open")
                    .arg(SCREEN_RECORDING_SETTINGS_URL)
                    .spawn();
            }
        }
        set_error(cx, Some(blocked.error));
        app_log::add(cx, blocked.level, blocked.log);
        return;
    }
    set_error(cx, None);
    app_log::add(
        cx,
        LogLevel::Info,
        format!("Starting BeamLinkHost on port {port}..."),
    );
    // spawn 전에 성능 로그 세션(Swift UUID().uuidString 은 대문자).
    let session_id = beamlink_host::random_uuid(&mut beamlink_host::SystemRandom)
        .to_string()
        .to_uppercase();
    cx.global_mut::<HostController>()
        .perf
        .start_session(&session_id);

    match spawn_cli(port) {
        Ok((running, lines)) => {
            let generation = {
                let pid = running
                    .child
                    .lock()
                    .ok()
                    .and_then(|c| i32::try_from(c.id()).ok())
                    .unwrap_or(0);
                HOST_CHILD_PID.store(pid, std::sync::atomic::Ordering::SeqCst);
                let controller = cx.global_mut::<HostController>();
                controller.generation += 1;
                controller.running = Some(running);
                controller.generation
            };
            let state = cx.global_mut::<HostState>();
            state.is_listening = true;
            state.reset_session();
            pump_lines(cx, lines, generation);
            send_video_config(cx);
            send_verbose(cx);
            send_web_urls(cx);
            refresh_pairing_qr(cx, true);
            start_qr_timer(cx, generation);
            start_perf_timer(cx, generation);
            app_log::add(
                cx,
                LogLevel::Success,
                format!("BeamLinkHost started on port {port}"),
            );
            let summary = video_config_summary();
            app_log::add(cx, LogLevel::Info, summary);
        }
        Err(error) => {
            cx.global_mut::<HostController>().perf.stop_session();
            set_error(cx, Some(error.to_string()));
            app_log::add(
                cx,
                LogLevel::Error,
                format!("Failed to start BeamLinkHost: {error}"),
            );
        }
    }
    cx.refresh_windows();
}

const SCREEN_RECORDING_SETTINGS_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture";

/// 시작을 막을 때 할 일(권한 창을 띄우거나 설정을 연다).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PreflightAction {
    None,
    PromptAccessibility,
    OpenScreenRecordingSettings,
}

#[derive(Debug, Clone, PartialEq)]
struct Blocked {
    error: String,
    level: LogLevel,
    log: String,
    action: PreflightAction,
}

/// 사전 검사(Swift 순서): 인증서 → 포트 → 손쉬운 사용 → 화면 기록. 권한 확인은 앞 단계가
/// 통과했을 때만 부른다.
fn preflight(
    has_certificate: bool,
    port: u16,
    accessibility_trusted: impl FnOnce() -> bool,
    screen_recording_allowed: impl FnOnce() -> bool,
) -> Result<(), Blocked> {
    if !has_certificate {
        return Err(Blocked {
            error: "No certificate available".into(),
            level: LogLevel::Error,
            log: "Cannot start: no certificate".into(),
            action: PreflightAction::None,
        });
    }
    if !port_is_valid(port) {
        return Err(Blocked {
            error: format!(
                "Port must be between 1024 and 65535 (current: {port}). Fix it in Settings, then click Start again."
            ),
            level: LogLevel::Error,
            log: format!("Cannot start: invalid port {port}"),
            action: PreflightAction::None,
        });
    }
    if !accessibility_trusted() {
        return Err(Blocked {
            error: "Accessibility permission required. Enable BeamLink in System Settings > Privacy & Security > Accessibility, then click Start again.".into(),
            level: LogLevel::Warning,
            log: "Accessibility permission not granted — prompting user".into(),
            action: PreflightAction::PromptAccessibility,
        });
    }
    if !screen_recording_allowed() {
        return Err(Blocked {
            error: "Screen Recording permission required. Enable BeamLink in System Settings > Privacy & Security > Screen & System Audio Recording, then click Start again.".into(),
            level: LogLevel::Warning,
            log: "Screen Recording permission not granted — opening System Settings".into(),
            action: PreflightAction::OpenScreenRecordingSettings,
        });
    }
    Ok(())
}

/// 번들 `Contents/Helpers/BeamLinkHost`, 없으면 이 실행 파일 옆(cargo 산출물 폴더).
fn cli_path() -> PathBuf {
    let exe = std::env::current_exe().unwrap_or_default();
    let macos_dir = exe.parent().map(PathBuf::from).unwrap_or_default();
    let bundled = macos_dir.join("../Helpers/BeamLinkHost");
    if bundled.exists() {
        return bundled;
    }
    macos_dir.join("BeamLinkHost")
}

/// 현재 실행 파일이 `*.app/Contents/MacOS/...` 번들 안이면 그 `.app` 경로를 돌려준다.
fn current_app_bundle_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let macos = exe.parent()?;
    if macos.file_name()? != "MacOS" {
        return None;
    }
    let contents = macos.parent()?;
    if contents.file_name()? != "Contents" {
        return None;
    }
    let bundle = contents.parent()?;
    (bundle.extension().and_then(|e| e.to_str()) == Some("app")).then(|| bundle.to_path_buf())
}

fn spawn_cli(port: u16) -> std::io::Result<(Running, Receiver<Vec<String>>)> {
    let path = cli_path();
    let mut command = Command::new(&path);
    if let Some(dir) = path.parent() {
        command.current_dir(dir);
    }
    if let Some(bundle) = current_app_bundle_path() {
        // 부모 앱이 비정상 종료(크래시)했을 때 Host 가 가상 화면을 정리한 뒤 앱을 자동 재실행하게 한다.
        command.env("BEAMLINK_RELAUNCH_APP_BUNDLE", bundle);
    }
    command.args(cli_arguments(port));
    spawn_process(command)
}

/// 인수 계약. 가상 디스플레이는 세션이 생긴 뒤 stdin 으로 요청한다.
fn cli_arguments(port: u16) -> Vec<String> {
    [
        "--listen",
        "--listen-port",
        &port.to_string(),
        "--fingerprint-out",
        "--duration",
        "0",
        "--virtual-displays",
        "0",
        "--require-pairing-approval",
    ]
    .map(str::to_string)
    .to_vec()
}

/// stdout·stderr 를 한 파이프로 합쳐 띄우고, 줄 묶음을 채널로 넘기는 읽기 스레드를 단다.
fn spawn_process(mut command: Command) -> std::io::Result<(Running, Receiver<Vec<String>>)> {
    let (mut reader, writer) = std::io::pipe()?;
    command
        .stdin(Stdio::piped())
        .stdout(writer.try_clone()?)
        .stderr(writer);
    let mut child = command.spawn()?;
    // Command 가 쥔 쓰기 끝을 닫아야 자식이 끝날 때 EOF 가 온다.
    drop(command);
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| std::io::Error::other("no stdin"))?;
    let (tx, rx) = channel();
    std::thread::Builder::new()
        .name("beamlink.cli-output".into())
        .spawn(move || {
            let buffer = NewlineDelimitedBuffer::new();
            let mut chunk = [0u8; 16 * 1024];
            loop {
                let lines = match reader.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => buffer.append(&chunk[..n]),
                };
                if !lines.is_empty() && tx.send(lines).is_err() {
                    return;
                }
            }
            let tail = buffer.flush();
            if !tail.is_empty() {
                let _ = tx.send(tail);
            }
        })?;
    Ok((
        Running {
            child: Arc::new(Mutex::new(child)),
            stdin,
        },
        rx,
    ))
}

/// 읽기 스레드의 줄 묶음을 메인 스레드에서 순서대로 처리한다. 채널이 닫히면(EOF) 종료 처리.
fn pump_lines(cx: &mut App, lines: Receiver<Vec<String>>, generation: u64) {
    let lines = Arc::new(Mutex::new(lines));
    cx.spawn(async move |cx: &mut AsyncApp| {
        loop {
            let source = lines.clone();
            let batch = cx
                .background_executor()
                .spawn(async move { source.lock().ok()?.recv().ok() })
                .await;
            let alive = cx
                .update(|cx| {
                    if cx.global::<HostController>().generation != generation {
                        return false;
                    }
                    match &batch {
                        Some(batch) => {
                            for line in batch {
                                handle_line(cx, line);
                            }
                        }
                        None => handle_unexpected_exit(cx, generation),
                    }
                    cx.refresh_windows();
                    batch.is_some()
                })
                .unwrap_or(false);
            if !alive {
                break;
            }
        }
    })
    .detach();
}

/// 순서는 Swift 와 같고, 대기만 백그라운드에서 한도와 함께 한다.
pub fn stop_listening(cx: &mut App) {
    if !is_listening(cx) || cx.global::<HostController>().stopping {
        return;
    }
    // Swift 순서: 가리기 해제(입력 모니터 disarm 포함) → 대기 페어링 취소 → SIGINT.
    remove_privacy_shield(cx);
    let controller = cx.global_mut::<HostController>();
    controller.stopping = true;
    // 이 세대의 남은 줄·EOF 는 버린다(정지는 예상된 종료).
    controller.generation += 1;
    let Some(running) = controller.running.take() else {
        return;
    };
    HOST_CHILD_PID.store(0, std::sync::atomic::Ordering::SeqCst);
    crate::pairing::cancel_pending(cx);
    let child = running.child.clone();
    if let Ok(child) = child.lock() {
        beamlink_host::macos::signals::send_sigint(&child);
    }
    cx.spawn(async move |cx: &mut AsyncApp| {
        let waiter = child.clone();
        cx.background_executor()
            .spawn(async move { wait_or_kill(&waiter) })
            .await;
        drop(running.stdin);
        let _ = cx.update(|cx| {
            let controller = cx.global_mut::<HostController>();
            controller.stopping = false;
            controller.virtual_display_ids.clear();
            controller.requested_virtual_display = None;
            controller.screen_session_active = false;
            controller.client_privacy_preference = None;
            controller.client_fit = None;
            let state = cx.global_mut::<HostState>();
            state.is_listening = false;
            state.reset_session();
            clear_pairing_qr(cx);
            finalize_performance_logging(cx);
            app_log::add(cx, LogLevel::Info, "BeamLinkHost stopped");
            if std::mem::take(&mut cx.global_mut::<HostController>().restart_after_stop) {
                start_listening(cx);
            }
            cx.refresh_windows();
        });
    })
    .detach();
}

fn wait_or_kill(child: &Mutex<Child>) {
    let deadline = Instant::now() + STOP_WAIT;
    loop {
        let Ok(mut child) = child.lock() else { return };
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return;
        }
        drop(child);
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// 인증서 교체. 모든 기기 등록을 지우고, 청취 중이었으면 리스너를 다시 켜 QR 과 실제
/// 인증서를 맞춘다(`reloadCertificate` 명령은 쓰지 않는다).
pub fn rotate_certificate(cx: &mut App) {
    let Some(dir) = crate::trust_store::TrustStore::default_path()
        .and_then(|path| path.parent().map(PathBuf::from))
    else {
        app_log::add(cx, LogLevel::Error, "Certificate manager not available");
        return;
    };
    match beamlink_host::certificate::rotate(
        &dir,
        beamlink_host::certificate::DEFAULT_COMMON_NAME,
        beamlink_host::certificate::DEFAULT_VALIDITY_DAYS,
        &mut beamlink_host::SystemRandom,
    ) {
        Ok(certificate) => {
            let fingerprint = beamlink_host::cli::sha256_fingerprint(&certificate.certificate_der);
            cx.global_mut::<HostController>().has_certificate = true;
            crate::push_alerts::set_mac_fingerprint(&fingerprint);
            let state = cx.global_mut::<HostState>();
            state.fingerprint = fingerprint.clone();
            state.connected_device_id = None;
            let prefix: String = fingerprint.chars().take(16).collect();
            app_log::add(
                cx,
                LogLevel::Success,
                format!("Certificate rotated: {prefix}... — every phone pairs again"),
            );
            let plan = after_rotation_plan(is_listening(cx));
            run_steps(cx, plan);
        }
        Err(error) => app_log::add(
            cx,
            LogLevel::Error,
            format!("Failed to rotate certificate: {error}"),
        ),
    }
    cx.refresh_windows();
}

// ---- 세션 정리 순서 ----------------------------------------------------

/// 이벤트·정지 경로가 로컬 상태에 하는 일 하나. 순서가 계약이라 계획([`unexpected_exit_plan`] 등)은
/// 순수 함수로 만들고 [`run_steps`] 가 그대로 실행한다.
#[derive(Debug, Clone, PartialEq)]
enum Step {
    /// 화면 변경 재조정을 끈다(가리기 세션 감시).
    StopScreenChangeReconcile,
    /// 가리기를 내린다(독점 캡처 해제·배치 복원·창 원위치).
    LiftPrivacyShield,
    /// 로컬 입력 감시를 끈다.
    DisarmLocalInput,
    /// 떠 있는 페어링 승인을 응답 없이 닫는다.
    CancelPendingPairing,
    /// 성능 기록을 끝내고 요약을 남긴다(5초 타이머도 세대가 바뀌어 멈춘다).
    FinalizePerformanceLog,
    /// 끝난 CLI 프로세스를 거둔다.
    ReapCli,
    ForgetVirtualDisplays,
    ForgetPrivacyPreference,
    ForgetLiveQuality,
    /// 청취 꺼짐 + 세션 값 비우기.
    MarkListenerStopped,
    ClearPairingQr,
    /// 연결 표시 켜기.
    MarkConnected,
    /// 폰이 가리기를 원하면 세션 가상 디스플레이를 요청한다.
    StartPrivateSession,
    /// 가리기 먼저 내리고, 가상 디스플레이가 있으면 0 으로.
    EndPrivateSession,
    /// CLI stdin 에 한 줄.
    SendLine(String),
    /// 신뢰 기기 목록을 모두 지운다.
    ClearTrustedDevices,
    /// 지금 리스너를 멈춘 뒤 다시 켠다.
    RestartListener,
    Log(LogLevel, &'static str),
    /// 오류 알럿.
    ShowError(&'static str),
}

fn run_steps(cx: &mut App, steps: Vec<Step>) {
    for step in steps {
        match step {
            Step::StopScreenChangeReconcile => disarm_screen_change_reconcile(cx),
            Step::LiftPrivacyShield => {
                cx.global_mut::<HostController>()
                    .shield
                    .remove(&mut crate::macos::AppShieldUi);
                finish_window_restore(cx);
            }
            Step::DisarmLocalInput => crate::local_input::disarm(cx),
            Step::CancelPendingPairing => crate::pairing::cancel_pending(cx),
            Step::FinalizePerformanceLog => finalize_performance_logging(cx),
            Step::ReapCli => {
                HOST_CHILD_PID.store(0, std::sync::atomic::Ordering::SeqCst);
                if let Some(running) = cx.global_mut::<HostController>().running.take()
                    && let Ok(mut child) = running.child.lock()
                {
                    let _ = child.wait();
                }
            }
            Step::ForgetVirtualDisplays => {
                let controller = cx.global_mut::<HostController>();
                controller.virtual_display_ids.clear();
                controller.requested_virtual_display = None;
            }
            Step::ForgetPrivacyPreference => {
                let controller = cx.global_mut::<HostController>();
                controller.screen_session_active = false;
                controller.client_privacy_preference = None;
                controller.client_fit = None;
            }
            Step::ForgetLiveQuality => {
                cx.global_mut::<HostController>().live = LiveQuality::default();
            }
            Step::MarkListenerStopped => {
                let state = cx.global_mut::<HostState>();
                state.is_listening = false;
                state.reset_session();
            }
            Step::ClearPairingQr => clear_pairing_qr(cx),
            Step::MarkConnected => cx.global_mut::<HostState>().connection_active = true,
            Step::StartPrivateSession => start_private_session_if_needed(cx),
            Step::EndPrivateSession => end_private_session(cx),
            Step::SendLine(line) => send_line(cx, &line),
            Step::ClearTrustedDevices => crate::trust_store::clear_all(cx),
            Step::RestartListener => {
                if is_listening(cx) {
                    cx.global_mut::<HostController>().restart_after_stop = true;
                    stop_listening(cx);
                }
            }
            Step::Log(level, line) => app_log::add(cx, level, line),
            Step::ShowError(text) => set_error(cx, Some(text.into())),
        }
    }
}

/// 가리기 해제: 재조정 끄기 → 가리기 내리기 → 로컬 입력 감시 끄기(Swift `removePrivacyShield`).
fn privacy_shield_teardown() -> Vec<Step> {
    vec![
        Step::StopScreenChangeReconcile,
        Step::LiftPrivacyShield,
        Step::DisarmLocalInput,
    ]
}

const UNEXPECTED_EXIT_ERROR: &str =
    "BeamLinkHost stopped unexpectedly. Check the Logs tab, then click Start again.";

/// Swift `handleCLIProcessTermination`: 지금 세대의 청취 중 CLI 가 스스로 끝났을 때만.
/// 검은 화면·입력 감시가 남지 않게 가리기를 먼저 내리고, 청취를 끈 뒤 오류를 띄운다. 자동 재시작은 없다.
fn unexpected_exit_plan(current_generation: bool, listening: bool) -> Vec<Step> {
    if !current_generation || !listening {
        return Vec::new();
    }
    let mut steps = privacy_shield_teardown();
    steps.extend([
        Step::CancelPendingPairing,
        Step::FinalizePerformanceLog,
        Step::ReapCli,
        Step::ForgetVirtualDisplays,
        Step::MarkListenerStopped,
        Step::ClearPairingQr,
        Step::Log(
            LogLevel::Warning,
            "BeamLinkHost process terminated unexpectedly",
        ),
        Step::ShowError(UNEXPECTED_EXIT_ERROR),
    ]);
    steps
}

/// Swift `disconnectClientDueToLocalInput`: 세션 중 실제 하드웨어 입력 — 연결만 끊고 리스너는
/// 둔다(폰이 다시 붙을 수 있게). 물리 모니터가 가상 디스플레이보다 먼저 돌아오게 가리기부터 내린다.
fn local_input_plan(connection_active: bool) -> Vec<Step> {
    if !connection_active {
        return Vec::new();
    }
    let mut steps = vec![
        Step::Log(
            LogLevel::Warning,
            "Local physical input detected during remote session — disconnecting client",
        ),
        Step::DisarmLocalInput,
    ];
    steps.extend(privacy_shield_teardown());
    steps.push(Step::SendLine(local_input_disconnect_command()));
    steps
}

/// 연결을 받으면 세션 가상 디스플레이를 요청한다. 로컬 입력 감시는 여기서 켜지 않는다 —
/// 일반 모드에서 켜면 Mac 앞 조작이 곧바로 끊김을 일으켰다. 가리기가 실제로 올라간 뒤에만 켠다.
/*
 * 변경 전 정책 - 연결을 받을 때마다 비공개 세션(가상 디스플레이)을 요청했고, 종료 줄마다 세션을 정리했다.
 * 변경 후 정책 - Host 가 다른 연결 수를 함께 알린다. 다른 연결이 이미 있으면 비공개 세션을 다시 요청하지
 *   않고(연결됨 표시만), 종료 때 다른 연결이 남아 있으면 정리하지 않는다. 알림이 없으면(옛 Host) 전과 같다.
 * 변경 이유 - Host 다중 연결(사용자 결정 2026-12-12): 다른 Mac 이 붙고 끊길 때 폰 화면 세션이 흔들리지 않게.
 * 영향 범위 - Host 연결 수락·종료 줄 처리. 혼자 붙은 폰은 전과 같다.
 */
fn connection_accepted_plan(others: usize) -> Vec<Step> {
    if others > 0 {
        vec![Step::MarkConnected]
    } else {
        vec![Step::MarkConnected, Step::StartPrivateSession]
    }
}

/// Swift `handleClientDisconnected` 의 세션 정리. 화면 값은 [`reset_on_disconnect`] 가 먼저
/// 비우고, 연결 중이었을 때만 이 순서가 이어진다.
fn disconnect_cleanup_plan() -> Vec<Step> {
    vec![
        Step::ForgetLiveQuality,
        Step::EndPrivateSession,
        Step::ForgetPrivacyPreference,
        // 이벤트 유실 대비: 다음 세션 개수 계산이 오염되지 않게 여기서도 비운다.
        Step::ForgetVirtualDisplays,
        Step::DisarmLocalInput,
    ]
}

/// 인증서 교체 뒤: 모든 폰이 다시 페어링하도록 신뢰 목록을 비우고, 청취 중이면 리스너를
/// 다시 켜 새 인증서로 서비스한다(살아 있는 리스너는 옛 인증서를 계속 내민다).
fn after_rotation_plan(listening: bool) -> Vec<Step> {
    let mut steps = vec![Step::ClearTrustedDevices];
    if listening {
        steps.push(Step::RestartListener);
    }
    steps
}

/*
 * BeamLinkHost 비정상 종료 시 자동 자가복구(지수 백오프 + 상한)
 *
 * 변경 전 정책 - BeamLinkHost 가 예기치 않게 종료되면 가리기 해제·오류 알럿만 띄우고 리스너가 영구 정지됐다.
 * 변경 후 정책 - 가리기·가상화면·세션을 즉시 정리한 뒤, 최근 60초 내 5회 이하라면 1s→2s→4s→8s→16s 백오프로
 *   자동 재시작한다. 60초 내 5회 연속 실패 시에만 오류 알럿을 띄우고 멈춘다.
 * 변경 이유 - 크래시 시에도 사용자 개입 없이 자가복구되어야 함(사용자 요구 2026-12-18).
 * 영향 범위 - BeamLinkHost 비정상 종료 경로만. 사용자가 직접 끈 stop_listening 과는 무관.
 */
fn handle_unexpected_exit(cx: &mut App, generation: u64) {
    let current = cx.global::<HostController>().generation == generation;
    let listening = cx.global::<HostState>().is_listening;
    let mut plan = unexpected_exit_plan(current, listening);
    if plan.is_empty() {
        return;
    }
    let recovery = cx
        .global_mut::<HostController>()
        .host_recovery
        .record_crash(Instant::now());
    if let Some((attempt, delay)) = recovery {
        // 자동 복구 시도 중에는 오류 알럿 대신 로그만 남기고 백오프 뒤 재시작한다.
        plan.retain(|step| !matches!(step, Step::ShowError(_)));
        run_steps(cx, plan);
        app_log::add(
            cx,
            LogLevel::Warning,
            format!(
                "BeamLinkHost auto-recovery: restarting in {}s (attempt {attempt}/{HOST_RECOVERY_MAX_ATTEMPTS})",
                delay.as_secs()
            ),
        );
        cx.spawn(async move |cx: &mut AsyncApp| {
            cx.background_executor().timer(delay).await;
            let _ = cx.update(|cx| {
                let controller = cx.global::<HostController>();
                if controller.generation == generation && !controller.stopping && !is_listening(cx)
                {
                    start_listening(cx);
                }
            });
        })
        .detach();
    } else {
        run_steps(cx, plan);
    }
}

/// 청취 중이고 입력 파이프가 있을 때만 한 줄 쓴다. 실패는 조용히 버린다.
pub fn send_command(cx: &mut App, fields: &[(&str, CommandValue<'_>)]) {
    send_line(cx, &command_line(fields));
}

/// 이미 만든 명령 줄(끝 LF 포함)을 그대로 쓴다(원격 `app.call` 답 — [`crate::workspace::remote_calls`]).
pub(crate) fn send_raw_line(cx: &mut App, line: &str) {
    send_line(cx, line);
}

fn send_line(cx: &mut App, line: &str) {
    if !is_listening(cx) {
        return;
    }
    if let Some(running) = &mut cx.global_mut::<HostController>().running {
        let _ = running.stdin.write_all(line.as_bytes());
    }
}

/// `setVideoConfig`(화질 표시명과 코덱으로).
fn video_config_command(mode: &str, codec: &str) -> String {
    let (_, width, height, fps, bitrate) = video_mode(mode);
    command_line(&[
        ("command", CommandValue::Text("setVideoConfig")),
        ("codec", CommandValue::Text(codec)),
        ("width", CommandValue::Int(width)),
        ("height", CommandValue::Int(height)),
        ("fps", CommandValue::Int(fps)),
        ("bitrateBps", CommandValue::Int(bitrate)),
    ])
}

fn verbose_command(enabled: bool) -> String {
    command_line(&[
        ("command", CommandValue::Text("setVerbose")),
        ("enabled", CommandValue::Bool(enabled)),
    ])
}

/// `setVirtualDisplays` — 최대 4대로 자른다(맞춤 없음).
#[cfg(test)]
fn virtual_displays_command(count: usize) -> String {
    virtual_displays_command_sized(count, None)
}

/// 폰 맞춤이면 `width`·`height` 를 함께 싣는다(개수가 0 이면 싣지 않는다).
fn virtual_displays_command_sized(count: usize, size: Option<(i64, i64)>) -> String {
    let count = CommandValue::Int(count.min(MAX_VIRTUAL_DISPLAYS) as i64);
    match size.filter(|_| !matches!(count, CommandValue::Int(0))) {
        Some((width, height)) => command_line(&[
            ("command", CommandValue::Text("setVirtualDisplays")),
            ("count", count),
            ("width", CommandValue::Int(width)),
            ("height", CommandValue::Int(height)),
        ]),
        None => command_line(&[
            ("command", CommandValue::Text("setVirtualDisplays")),
            ("count", count),
        ]),
    }
}

/// 가상 화면 맞춤 상한(긴 변). 폰 화면이 더 크면(태블릿) 비율을 지켜 줄인다.
const FIT_MAX_LONG_SIDE: i64 = 2560;

/// 폰이 보낸 화면 크기(화소)를 가상 화면 크기로: 긴 변 [`FIT_MAX_LONG_SIDE`] 이하, 두 변 짝수(인코더), 짧은 변 320 이상.
/// 0×0(끔)·말이 안 되는 값은 None.
fn fit_display_size(width: i64, height: i64) -> Option<(i64, i64)> {
    if width < 320 || height < 320 {
        return None;
    }
    let long = width.max(height);
    let (w, h) = if long > FIT_MAX_LONG_SIDE {
        (
            width * FIT_MAX_LONG_SIDE / long,
            height * FIT_MAX_LONG_SIDE / long,
        )
    } else {
        (width, height)
    };
    let even = |v: i64| v - v % 2;
    let (w, h) = (even(w), even(h));
    (w >= 320 && h >= 320).then_some((w, h))
}

/// 로컬 입력으로 끊을 때.
fn local_input_disconnect_command() -> String {
    command_line(&[
        ("command", CommandValue::Text("disconnectClient")),
        ("reason", CommandValue::Text("host_local_input")),
    ])
}

#[derive(Debug, Clone, Copy)]
pub enum CommandValue<'a> {
    Text(&'a str),
    Int(i64),
    Bool(bool),
    /// 문자열 배열.
    List(&'a [String]),
}

/// `{"command":…,…}\n`. 키 순서는 계약이 아니다 — CLI 는 키로 읽는다.
fn command_line(fields: &[(&str, CommandValue<'_>)]) -> String {
    let body: Vec<String> = fields
        .iter()
        .map(|(key, value)| {
            let value = match value {
                CommandValue::Text(text) => quoted(text),
                CommandValue::Int(n) => n.to_string(),
                CommandValue::Bool(b) => b.to_string(),
                CommandValue::List(items) => format!(
                    "[{}]",
                    items
                        .iter()
                        .map(|item| quoted(item))
                        .collect::<Vec<_>>()
                        .join(",")
                ),
            };
            format!("{}:{value}", quoted(key))
        })
        .collect();
    format!("{{{}}}\n", body.join(","))
}

/// Swift `VideoQualityMode` 의 (width, height, fps, bitrate).
fn video_mode(raw: &str) -> (&'static str, i64, i64, i64, i64) {
    match raw {
        "1080p30" => ("1080p30", 1920, 1080, 30, 8_000_000),
        "1080p60" => ("1080p60", 1920, 1080, 60, 12_000_000),
        _ => ("720p30", 1280, 720, 30, 4_000_000),
    }
}

fn preferred_codec() -> String {
    match UserDefaults::standard()
        .string(settings::CODEC_KEY)
        .as_deref()
    {
        Some("h264") => "h264".into(),
        _ => "hevc".into(),
    }
}

fn current_video_mode_raw() -> String {
    UserDefaults::standard()
        .string(settings::VIDEO_MODE_KEY)
        .unwrap_or_else(|| settings::DEFAULT_VIDEO_MODE.into())
}

fn current_video_mode() -> (&'static str, i64, i64, i64, i64) {
    video_mode(&current_video_mode_raw())
}

/// Swift `videoConfigSummary`.
fn video_config_summary() -> String {
    let (raw, width, height, fps, bitrate) = current_video_mode();
    format!(
        "Video config {raw} {width}x{height}@{fps} {}Mbps codec={}",
        bitrate / 1_000_000,
        preferred_codec()
    )
}

pub fn send_video_config(cx: &mut App) {
    let line = video_config_command(&current_video_mode_raw(), &preferred_codec());
    send_line(cx, &line);
}

fn debug_logging() -> bool {
    UserDefaults::standard()
        .bool(settings::DEBUG_LOGGING_KEY)
        .unwrap_or(false)
}

pub fn send_verbose(cx: &mut App) {
    send_line(cx, &verbose_command(debug_logging()));
}

/// `setWebUrls` — 폰이 `host.capabilities` 로 읽는 이 Mac 의 웹 접속 주소.
fn web_urls_command(urls: &[String]) -> String {
    command_line(&[
        ("command", CommandValue::Text("setWebUrls")),
        ("urls", CommandValue::List(urls)),
    ])
}

/*
 * 웹 접속 주소를 Host 에 알리기
 *
 * 변경 전 정책 - 웹 접속 주소는 앱 설정 화면에만 있었고 Host·폰은 몰랐다.
 * 변경 후 정책 - Host 가 켜질 때와 웹 접속 설정을 적용할 때마다 다른 기기에서 쓸 수 있는 주소를 `setWebUrls` 로
 *   보낸다(꺼짐·이 Mac 한정이면 빈 목록).
 * 변경 이유 - 폰 앱의 기기 관리에서 Mac 의 웹 접속 주소를 보고 복사하게(2026-12-15).
 * 영향 범위 - 청취 중인 Host 의 stdin 에 한 줄. 꺼져 있으면 아무것도 쓰지 않는다(`send_line`).
 */
pub fn send_web_urls(cx: &mut App) {
    let urls = crate::web_access::phone_urls(cx);
    send_line(cx, &web_urls_command(&urls));
}

// ---- 성능 로그 ------------------------------------------------------------------

/// 5초마다 현재 통계로 한 행. 이 세대의 리스너가 끝나면 멈춘다.
fn start_perf_timer(cx: &mut App, generation: u64) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        loop {
            cx.background_executor()
                .timer(crate::perf_log::INTERVAL)
                .await;
            let alive = cx
                .update(|cx| {
                    let current =
                        cx.global::<HostController>().generation == generation && is_listening(cx);
                    if current {
                        log_performance_metrics(cx);
                    }
                    current
                })
                .unwrap_or(false);
            if !alive {
                break;
            }
        }
    })
    .detach();
}

/// Swift `collectPerformanceMetrics`: encode/capture 지연·dropped·errors 는 0.
fn log_performance_metrics(cx: &mut App) {
    let controller = cx.global::<HostController>();
    let metrics = performance_metrics(
        cx.global::<HostState>(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |d| d.as_secs_f64()),
        controller.perf.elapsed_seconds(),
    );
    controller.perf.log(&metrics);
}

/// 성능 한 행: CPU·메모리·fps·bitrate 는 CLI 통계(`beamlink_stats`)에서 받은 값 그대로.
fn performance_metrics(
    state: &HostState,
    timestamp: f64,
    elapsed_seconds: i64,
) -> crate::perf_log::Metrics {
    crate::perf_log::Metrics {
        timestamp,
        elapsed_seconds,
        cpu_percent: state.host_cpu_percent,
        memory_mb: state.host_mem_mb,
        fps: state.video_fps,
        bitrate_mbps: state.video_bitrate_bps as f64 / 1_000_000.0,
        connected_clients: i64::from(state.connection_active),
        ..crate::perf_log::Metrics::default()
    }
}

/// 리스너가 끝날 때: CSV 분석 → 세션 종료 → 요약 블록을 앱 로그에.
fn finalize_performance_logging(cx: &mut App) {
    let summary = cx
        .global::<HostController>()
        .perf
        .file()
        .map(crate::perf_log::analyze_file);
    cx.global_mut::<HostController>().perf.stop_session();
    if let Some(summary) = summary {
        app_log::add(cx, LogLevel::Info, summary.formatted());
    }
}

// ---- 페어링 QR (Swift refreshPairingQRCode) -------------------------------------------------

fn start_qr_timer(cx: &mut App, generation: u64) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        loop {
            cx.background_executor().timer(QR_REFRESH).await;
            let alive = cx
                .update(|cx| {
                    let current =
                        cx.global::<HostController>().generation == generation && is_listening(cx);
                    if current {
                        refresh_pairing_qr(cx, false);
                    }
                    current
                })
                .unwrap_or(false);
            if !alive {
                break;
            }
        }
    })
    .detach();
}

/*
 * 페어링 QR 의 1회용 비밀(offer)
 *
 * 변경 전 정책 - QR 은 연결 정보만 실었고, QR 로 온 페어링도 매번 승인 알럿을 거쳤다.
 * 변경 후 정책 - 화면 QR 에 32바이트 난수 비밀을 싣고 Host 에는 그 해시와 수명(10분)만 `pairingOffer` 로 넘긴다.
 *   새 Host 프로세스·인증서 교체(강제 갱신), 수명 만료(5초 주기 확인, 한 주기 일찍), 그 비밀로 페어링이 끝났을 때
 *   새 비밀로 바꾼다. 복사용 코드("Copy Pairing Code")와 CLI 상태에는 비밀을 넣지 않는다.
 * 변경 이유 - 화면 QR 을 스캔한 폰은 이 Mac 앞에 있었다는 증거라 알럿 없이 페어링한다(2026-12-24).
 *   클립보드·상태 출력은 그 증거가 아니다.
 * 영향 범위 - GUI 페어링 QR 그림. 비밀 없는 경로(복사 코드·CLI QR·수동 입력)는 지금처럼 알럿.
 */
/// 지금 쓸 비밀. 없거나 수명이 다했으면(또는 `renew`) 새로 열어 Host 에 해시를 보낸다. 난수 실패면 None(비밀 없는 QR).
fn pairing_offer_secret(cx: &mut App, renew: bool) -> Option<String> {
    let stale = cx
        .global::<HostController>()
        .pairing_offer
        .as_ref()
        .is_none_or(|offer| offer.opened.elapsed() + QR_REFRESH >= PAIRING_OFFER_LIFETIME);
    if renew || stale {
        let issued = match beamlink_host::DeviceToken::issue(&mut beamlink_host::SystemRandom) {
            Ok(issued) => issued,
            Err(error) => {
                cx.global_mut::<HostController>().pairing_offer = None;
                app_log::add(
                    cx,
                    LogLevel::Warning,
                    format!("Pairing QR secret unavailable: {error}"),
                );
                return None;
            }
        };
        send_command(
            cx,
            &[
                ("command", CommandValue::Text("pairingOffer")),
                ("secretHash", CommandValue::Text(&issued.hash)),
                (
                    "ttlMs",
                    CommandValue::Int(PAIRING_OFFER_LIFETIME.as_millis() as i64),
                ),
            ],
        );
        cx.global_mut::<HostController>().pairing_offer = Some(PairingOffer {
            secret: issued.token,
            opened: Instant::now(),
        });
    }
    cx.global::<HostController>()
        .pairing_offer
        .as_ref()
        .map(|offer| offer.secret.clone())
}

/// QR 비밀로 페어링이 끝났다: 그 비밀은 Host 가 이미 태웠으니 화면 QR 도 새 비밀로 바꾼다.
pub fn renew_pairing_offer(cx: &mut App) {
    cx.global_mut::<HostController>().pairing_offer = None;
    refresh_pairing_qr(cx, false);
}

fn refresh_pairing_qr(cx: &mut App, force: bool) {
    let fingerprint = cx.global::<HostState>().fingerprint.clone();
    if !is_listening(cx) || fingerprint.is_empty() {
        clear_pairing_qr(cx);
        return;
    }
    let environment = beamlink_host::macos::MacPairingEnvironment::new();
    let interfaces = environment.ipv4_interfaces();
    let local = preferred_local_ipv4(&interfaces).unwrap_or_else(|| "127.0.0.1".into());
    let tailscale = tailscale_ipv4_from_interfaces(&interfaces).or_else(|| {
        environment
            .ifconfig_output()
            .and_then(|output| tailscale_ipv4_from_ifconfig(&output))
    });
    let name = environment.device_name();
    let port = cx.global::<HostState>().port;
    let payload = crate::qr::payload(
        &name,
        &local,
        tailscale.as_deref(),
        port,
        &fingerprint,
        None,
    );
    // 강제 갱신은 새 Host 프로세스(또는 새 인증서)라 Host 쪽 offer 가 없다 — 새로 연다.
    let secret = pairing_offer_secret(cx, force);
    let qr_payload = crate::qr::payload(
        &name,
        &local,
        tailscale.as_deref(),
        port,
        &fingerprint,
        secret.as_deref(),
    );
    let connection_changed = payload != cx.global::<HostState>().pairing_payload;
    if !force && !connection_changed && qr_payload == cx.global::<HostState>().pairing_qr_payload {
        return;
    }
    let address = tailscale.unwrap_or_else(|| local.clone());
    let state = cx.global_mut::<HostState>();
    state.host_name = name;
    state.host_address = address.clone();
    state.pairing_payload = payload;
    state.pairing_qr_payload = qr_payload;
    // 비밀만 바뀐 교체(10분마다·페어링 뒤)는 로그를 남기지 않는다.
    if !force && !connection_changed {
        return;
    }
    let verb = if force { "ready" } else { "updated" };
    app_log::add(
        cx,
        LogLevel::Info,
        format!("Pairing QR {verb} for {address}:{port} fallback={local}"),
    );
}

fn clear_pairing_qr(cx: &mut App) {
    cx.global_mut::<HostController>().pairing_offer = None;
    let state = cx.global_mut::<HostState>();
    state.host_address.clear();
    state.pairing_payload.clear();
    state.pairing_qr_payload.clear();
}

// ---- 이벤트 --------------------------------------------------------------------

/// 관용 값: CLI 일반 로그는 모든 필드를 문자열로, raw 이벤트는 실제 JSON 값으로 쓴다.
pub(crate) fn string_value(value: Option<&Json>) -> Option<String> {
    match value? {
        Json::String(text) => Some(text.clone()),
        Json::Number(text) => Some(text.clone()),
        Json::Bool(b) => Some(if *b { "1" } else { "0" }.into()),
        _ => None,
    }
}

pub(crate) fn double_value(value: Option<&Json>) -> Option<f64> {
    match value? {
        number @ Json::Number(_) => number.double(),
        Json::String(text) => text.trim().parse::<f64>().ok().filter(|v| v.is_finite()),
        _ => None,
    }
}

pub(crate) fn int_value(value: Option<&Json>) -> Option<i64> {
    match value? {
        number @ Json::Number(_) => number.integer().and_then(|v| i64::try_from(v).ok()),
        Json::String(text) => text.trim().parse::<i64>().ok(),
        _ => None,
    }
}

/// `x as? Bool ?? (stringValue(x) == "true")`.
pub(crate) fn bool_value(value: Option<&Json>) -> bool {
    match value {
        Some(Json::Bool(b)) => *b,
        Some(Json::String(text)) => text == "true",
        _ => false,
    }
}

fn handle_line(cx: &mut App, line: &str) {
    let line = line.trim();
    if line.is_empty() {
        return;
    }
    let json = parse_json(line.as_bytes()).ok();
    let event = json.as_ref().and_then(|json| match json.get("event") {
        Some(Json::String(event)) => Some(event.clone()),
        _ => None,
    });
    match (json, event) {
        (Some(json), Some(event)) => handle_event(cx, &event, &json, line),
        _ => app_log::add(cx, LogLevel::Info, line),
    }
}

fn handle_event(cx: &mut App, event: &str, json: &Json, raw: &str) {
    let info = |cx: &mut App| app_log::add(cx, LogLevel::Info, raw);
    match event {
        "beamlink_stats" => {
            // 세션 중 2초마다 — 원문 로그는 debug 일 때만.
            if debug_logging() {
                app_log::add(cx, LogLevel::Debug, raw);
            }
            handle_stats(cx, json);
        }
        "beamlink_real_msquic_listener_started" => {
            info(cx);
            if let Some(Json::String(fingerprint)) = json.get("fingerprint") {
                crate::push_alerts::set_mac_fingerprint(fingerprint);
                cx.global_mut::<HostState>().fingerprint = fingerprint.clone();
                refresh_pairing_qr(cx, true);
            }
        }
        /*
         * 변경 전 정책 - (새 줄) Host 줄 중 이 이벤트는 없었다.
         * 변경 후 정책 - 원격 Mac 의 `app.call` 을 처리하고 stdin `appCallReply` 로 답한다. 로그에는 원문을 남기지 않는다
         *   (파일 내용 등이 실릴 수 있다).
         * 변경 이유 - 원격 머신 3단계 C.
         * 영향 범위 - 페어링된 원격 Mac 이 `app.call` 을 보낼 때만.
         */
        "beamlink_app_call" => {
            if let Some(call) = crate::workspace::remote_calls::parse_call(json) {
                crate::workspace::remote_calls::handle(cx, call);
            }
        }
        /*
         * 변경 전 정책 - (새 줄) Host 줄 중 이 이벤트는 없었다.
         * 변경 후 정책 - Host 가 워크스페이스 모드를 켠 연결의 신뢰 기기 id 와 종류를 알리면 신뢰 파일에 `kind` 로
         *   기록한다(이미 같으면 쓰지 않음). 아는 종류("mac")만 받는다.
         * 변경 이유 - 기기 목록에서 Mac 클라이언트를 폰과 구분해 보이기 위해(B5).
         * 영향 범위 - 워크스페이스 모드를 켠 인증 연결의 신뢰 항목만.
         */
        "beamlink_device_kind" => {
            if let Some((id, kind)) = crate::trust_store::device_kind_from_event(json) {
                crate::trust_store::record_kind(cx, &id, &kind);
            }
        }
        "beamlink_connection_peers" => {
            cx.global_mut::<HostController>().pending_peers = json
                .get("others")
                .and_then(Json::integer)
                .and_then(|n| usize::try_from(n).ok());
        }
        "beamlink_real_msquic_connection_accepted" => {
            info(cx);
            let others = cx.global_mut::<HostController>().pending_peers.take();
            run_steps(cx, connection_accepted_plan(others.unwrap_or(0)));
        }
        "beamlink_real_msquic_listener_stopped" => {
            info(cx);
            client_disconnected(cx, None);
        }
        "beamlink_real_msquic_control_received" => {
            info(cx);
            // `type == "disconnect"` 분기는 영원히 안 맞는 죽은 코드 — 카운터만.
            cx.global_mut::<HostState>().control_message_count += 1;
        }
        "beamlink_virtual_displays_changed" => {
            info(cx);
            let ids: Vec<u32> = match json.get("display_ids") {
                Some(Json::String(text)) => text
                    .split(',')
                    .filter_map(|part| part.trim().parse().ok())
                    .collect(),
                Some(Json::Array(items)) => items
                    .iter()
                    .filter_map(|item| item.integer().and_then(|v| u32::try_from(v).ok()))
                    .collect(),
                _ => cx.global::<HostController>().virtual_display_ids.clone(),
            };
            cx.global_mut::<HostController>().virtual_display_ids = ids.clone();
            app_log::add(
                cx,
                LogLevel::Info,
                format!("Virtual displays changed: {ids:?}"),
            );
            if current_desired_virtual_display(cx).is_none() {
                // 세션이 이미 끝났거나 맞춤·가리기가 꺼졌는데 생성 중이던 디스플레이가 뒤늦게 도착했다.
                // 실드를 올리지 않고 즉시 0 으로 내려 고아 가상 화면을 막는다.
                if !ids.is_empty() {
                    cx.global_mut::<HostController>().requested_virtual_display = None;
                    send_line(cx, &virtual_displays_command_sized(0, None));
                }
            } else {
                apply_privacy_shield_if_needed(cx);
            }
        }
        "beamlink_privacy_mode_requested" => {
            info(cx);
            let enabled = bool_value(json.get("enabled"));
            let controller = cx.global_mut::<HostController>();
            let changed = controller.client_privacy_preference != Some(enabled);
            controller.screen_session_active = true;
            controller.client_privacy_preference = Some(enabled);
            app_log::add(
                cx,
                LogLevel::Info,
                format!(
                    "Client requested private session: {}",
                    if enabled { "on" } else { "off" }
                ),
            );
            if cx.global::<HostState>().connection_active {
                reconcile_virtual_displays(cx, changed);
            }
        }
        "beamlink_display_fit_requested" => {
            info(cx);
            let width = int_value(json.get("width")).unwrap_or(0);
            let height = int_value(json.get("height")).unwrap_or(0);
            let fit = fit_display_size(width, height);
            let controller = cx.global_mut::<HostController>();
            controller.screen_session_active = true;
            if controller.client_fit == fit {
                return;
            }
            controller.client_fit = fit;
            app_log::add(
                cx,
                LogLevel::Info,
                match fit {
                    Some((w, h)) => {
                        format!("Client asked for a virtual display fitted to its screen: {w}x{h}")
                    }
                    None => "Client turned off the fitted virtual display".to_string(),
                },
            );
            if cx.global::<HostState>().connection_active {
                reconcile_virtual_displays(cx, false);
            }
        }
        "beamlink_screen_session_ended" => {
            info(cx);
            // 원격 Mac 등 다른 연결이 남아 있어도 화면 세션 주인이 끊겼으면 가상 화면·가리기·로컬 입력을 즉시 내린다.
            end_screen_session(cx);
        }
        "beamlink_virtual_displays_failed" => {
            let detail =
                string_value(json.get("message")).unwrap_or_else(|| "unknown error".into());
            app_log::add(
                cx,
                LogLevel::Error,
                format!("Virtual display creation failed: {detail}"),
            );
            set_error(cx, Some(privacy_failure_message(&detail)));
            let controller = cx.global_mut::<HostController>();
            controller.client_privacy_preference = None;
            controller.client_fit = None;
            controller.requested_virtual_display = None;
            remove_privacy_shield(cx);
        }
        "beamlink_virtual_displays_removed" => {
            info(cx);
            cx.global_mut::<HostController>()
                .virtual_display_ids
                .clear();
        }
        "beamlink_pairing_request" => {
            info(cx);
            crate::pairing::request(cx, json);
        }
        "beamlink_pairing_result" => {
            info(cx);
            crate::pairing::result(cx, json);
        }
        "beamlink_device_authenticated" => {
            if let Some(id) = string_value(json.get("deviceId")) {
                crate::trust_store::record_connection(cx, &id);
                cx.global_mut::<HostState>().connected_device_id = Some(id);
            }
            let name = string_value(json.get("deviceName")).unwrap_or_else(|| "?".into());
            app_log::add(cx, LogLevel::Info, format!("Phone verified: {name}"));
        }
        "beamlink_device_auth_failed" => {
            let reason = string_value(json.get("reason")).unwrap_or_default();
            app_log::add(
                cx,
                LogLevel::Warning,
                if reason == "device_blocked" {
                    "A blocked phone tried to connect and was refused"
                } else {
                    "A phone without a valid pairing tried to connect and was refused"
                },
            );
        }
        "beamlink_client_disconnected" | "beamlink_quic_shutdown" => {
            info(cx);
            let others = cx.global_mut::<HostController>().pending_peers.take();
            if others.is_some_and(|n| n > 0) {
                // 다른 연결(폰·다른 Mac)이 남아 있다 — 그 연결의 화면 세션을 정리하지 않는다.
                if let Some(reason) = string_value(json.get("reason")).filter(|r| !r.is_empty()) {
                    app_log::add(cx, LogLevel::Info, format!("Client disconnected: {reason}"));
                }
            } else {
                client_disconnected(cx, string_value(json.get("reason")));
            }
        }
        "beamlink_video_config_changed" => {
            info(cx);
            let mut live = cx.global::<HostController>().live.clone();
            let applied = apply_video_config_changed(cx.global_mut::<HostState>(), &mut live, json);
            cx.global_mut::<HostController>().live = live;
            if let Some(line) = applied {
                app_log::add(cx, LogLevel::Info, line);
            }
        }
        "beamlink_verbose_changed" => {
            let enabled = bool_value(json.get("enabled"));
            app_log::add(
                cx,
                LogLevel::Info,
                format!(
                    "CLI verbose logging {}",
                    if enabled { "enabled" } else { "disabled" }
                ),
            );
        }
        "beamlink_certificate_reloaded" => {
            if let Some(fingerprint) =
                apply_certificate_reloaded(cx.global_mut::<HostState>(), json)
            {
                crate::push_alerts::set_mac_fingerprint(&fingerprint);
                refresh_pairing_qr(cx, true);
            }
            app_log::add(cx, LogLevel::Success, "CLI certificate reloaded");
        }
        // `beamlink_real_msquic_video_datagram_sent` 는 아무도 내보내지 않는 이름 — 기본 로그로.
        _ => info(cx),
    }
}

/// 가상 디스플레이를 못 만들면 사용자에게 화면이 가려지지 않았다고 분명히 알린다.
fn privacy_failure_message(detail: &str) -> String {
    format!(
        "Could not create the virtual displays for the private session — your screens are NOT hidden. {detail}"
    )
}

/// Swift `handleStatsEvent`.
fn handle_stats(cx: &mut App, json: &Json) {
    let mut live = cx.global::<HostController>().live.clone();
    apply_stats(cx.global_mut::<HostState>(), &mut live, json);
    cx.global_mut::<HostController>().live = live;
}

/// 통계 한 줄을 화면 상태와 실제 화질에 반영한다(있는 값만, client 지표는 없으면 None).
fn apply_stats(state: &mut HostState, live: &mut LiveQuality, json: &Json) {
    let get = |key| json.get(key);
    if let Some(fps) = double_value(get("fps")) {
        state.video_fps = fps;
    }
    if let Some(v) = int_value(get("videoBitrateBps")) {
        state.video_bitrate_bps = v.max(0) as u64;
    }
    if let Some(v) = int_value(get("audioBitrateBps")) {
        state.audio_bitrate_bps = v.max(0) as u64;
    }
    if let Some(v) = int_value(get("datagramsSent")) {
        state.datagram_count = v.max(0) as u64;
    }
    if let Some(v) = int_value(get("controlMessages")) {
        state.control_message_count = v.max(0) as u64;
    }
    if let Some(average_ms) = double_value(get("inputLatencyAvgMs")) {
        state.latency = LatencyStats {
            count: int_value(get("inputLatencyCount")).unwrap_or(0).max(0) as u64,
            average_ms,
            p95_ms: double_value(get("inputLatencyP95Ms")).unwrap_or(0.0),
        };
    }
    if let Some(v) = double_value(get("rttMs")) {
        state.round_trip_ms = v;
    }
    if let Some(v) = double_value(get("lossPct")) {
        state.packet_loss_percent = v;
    }
    state.client_jitter_ms = double_value(get("jitterMs"));
    state.client_dropped_frames = int_value(get("clientDroppedFrames")).map(|v| v.max(0) as u64);
    state.client_decode_ms = double_value(get("clientDecodeMs"));
    state.client_render_ms = double_value(get("clientRenderMs"));
    state.client_rendered_fps = double_value(get("clientRenderedFps"));
    state.client_received_fps = double_value(get("clientReceivedFps"));
    if let Some(v) = double_value(get("hostCpuPercent")) {
        state.host_cpu_percent = v;
    }
    if let Some(v) = double_value(get("hostMemMB")) {
        state.host_mem_mb = v;
    }
    if let Some(quality @ Json::Object(_)) = get("quality") {
        state.live_quality = apply_quality(live, quality);
    }
}

/// `beamlink_video_config_changed`(Swift `applyLiveQuality`) — 있는 필드만 덮고 개요 Quality
/// 표시를 바꾼다. 화질이 정해졌으면 앱 로그 한 줄을 돌려준다.
fn apply_video_config_changed(
    state: &mut HostState,
    live: &mut LiveQuality,
    json: &Json,
) -> Option<String> {
    state.live_quality = apply_quality(live, json);
    let summary = live.summary();
    (!summary.is_empty()).then(|| format!("Video config applied: {summary}"))
}

/// `beamlink_certificate_reloaded` — 빈 값이 아닌 새 지문이면 화면 지문을 바꾸고 그 지문을
/// 돌려준다(QR·푸시 지문을 맞추는 것은 호출자).
fn apply_certificate_reloaded(state: &mut HostState, json: &Json) -> Option<String> {
    let fingerprint = string_value(json.get("fingerprint")).filter(|f| !f.is_empty())?;
    state.fingerprint = fingerprint.clone();
    Some(fingerprint)
}

/// 있는 필드만 덮고 개요 Quality 표시를 돌려준다.
fn apply_quality(live: &mut LiveQuality, json: &Json) -> Option<String> {
    if let Some(codec) = string_value(json.get("codec")) {
        live.codec = codec;
    }
    if let Some(v) = int_value(json.get("width")) {
        live.width = v;
    }
    if let Some(v) = int_value(json.get("height")) {
        live.height = v;
    }
    if let Some(v) = double_value(json.get("fps")) {
        live.fps = v;
    }
    if let Some(v) = int_value(json.get("bitrateBps")) {
        live.bitrate_bps = v;
    }
    live_label(live)
}

/// 개요 Quality 값 — Swift `qualityLabel`: `width > 0` 일 때 `"\(height)p\(Int(fps)) \(codec.uppercased())"`.
/// 없으면 None(설정 화질 표시명으로 대체된다).
fn live_label(live: &LiveQuality) -> Option<String> {
    if live.width <= 0 {
        return None;
    }
    Some(format!(
        "{}p{} {}",
        live.height,
        live.fps as i64,
        live.codec.to_uppercase()
    ))
}

// ---- 프라이빗 세션 (051) ---------------------------------------------------------

/// 가상 디스플레이 최대 수(Swift `DisplayMode.maximumVirtualDisplayCount`).
const MAX_VIRTUAL_DISPLAYS: usize = 4;
/// 화면 변경 재조정 디바운스.
const RECONCILE_DEBOUNCE: Duration = Duration::from_millis(500);

/// 활성 디스플레이 − 알려진 가상 − vendor 가 BeamLink 인 것(생성 중인 가상까지 뺀다).
fn physical_display_count(cx: &App) -> usize {
    use beamlink_host::macos::privacy_shield::{active_display_ids, is_beamlink_virtual_display};
    let known = &cx.global::<HostController>().virtual_display_ids;
    active_display_ids()
        .into_iter()
        .filter(|id| !known.contains(id) && !is_beamlink_virtual_display(*id))
        .count()
}

/// CLI 에 요청하는 가상 디스플레이 목표 스펙.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct VirtualDisplaySpec {
    count: usize,
    fit_size: Option<(i64, i64)>,
}

/// 가상 디스플레이 상태 재조정 결과(순수 결정).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VirtualDisplayAction {
    /// 이미 같은 스펙이 요청·유지 중이고 실드 전환도 필요 없다.
    NoChange,
    /// 가상 디스플레이 스펙은 같지만 가리기(블랙아웃)만 켜거나 꺼야 한다.
    ReapplyShieldOnly,
    /// 기존 실드를 내리고 새 스펙으로 가상 디스플레이를 요청한다.
    Request(VirtualDisplaySpec),
    /// 기존 실드를 내리고 가상 디스플레이를 0 으로 해제한다.
    Clear,
}

/*
 * 가상 디스플레이 목표 상태와 전이 결정 일원화
 *
 * 변경 전 정책 - fit·privacy·연결 수락·화면 변경 재조정·종료가 각자 `setVirtualDisplays` 를 보내
 *   중복 요청·생성 중 해제 누락(virtual_display_ids 가 비어 0 요청 생략)·재조정 전 실드 미해제가 발생했다.
 * 변경 후 정책 - (screen_active, privacy, fit, physical_count) 로 목표 스펙(`VirtualDisplaySpec`) 하나를
 *   계산하고, 직전 요청(`requested`)과 비교해 단일 전이(`reconcile_virtual_displays`)로만 CLI 에 요청한다.
 *   해제(`None`)는 `virtual_display_ids` 가 아직 비어 있어도 직전 요청이 있었으면 무조건 `count: 0` 을 보낸다.
 * 변경 이유 - 폰 맞춤·가리기·다중 연결에서 발생하던 고아 가상화면, 이중 요청, 실드 꼬임을 근본 제거.
 * 영향 범위 - GUI 의 모든 가상 디스플레이 요청·해제 경로.
 */
fn desired_virtual_display(
    screen_active: bool,
    privacy: Option<bool>,
    fit: Option<(i64, i64)>,
    physical: usize,
) -> Option<VirtualDisplaySpec> {
    if !screen_active {
        return None;
    }
    if let Some(size) = fit {
        return Some(VirtualDisplaySpec {
            count: 1,
            fit_size: Some(size),
        });
    }
    let count = session_count(privacy, physical);
    (count > 0).then_some(VirtualDisplaySpec {
        count,
        fit_size: None,
    })
}

fn plan_virtual_display_reconcile(
    desired: Option<VirtualDisplaySpec>,
    requested: Option<VirtualDisplaySpec>,
    has_active_ids: bool,
    privacy_toggled: bool,
) -> VirtualDisplayAction {
    if desired == requested {
        return if desired.is_some() && has_active_ids && privacy_toggled {
            VirtualDisplayAction::ReapplyShieldOnly
        } else {
            VirtualDisplayAction::NoChange
        };
    }
    match desired {
        Some(spec) => VirtualDisplayAction::Request(spec),
        None if requested.is_some() || has_active_ids => VirtualDisplayAction::Clear,
        None => VirtualDisplayAction::NoChange,
    }
}

fn current_desired_virtual_display(cx: &App) -> Option<VirtualDisplaySpec> {
    let controller = cx.global::<HostController>();
    let active = cx.global::<HostState>().connection_active && controller.screen_session_active;
    desired_virtual_display(
        active,
        controller.client_privacy_preference,
        controller.client_fit,
        physical_display_count(cx),
    )
}

fn session_count(preference: Option<bool>, physical: usize) -> usize {
    if preference != Some(true) {
        return 0;
    }
    physical.clamp(1, MAX_VIRTUAL_DISPLAYS)
}

fn reconcile_virtual_displays(cx: &mut App, privacy_toggled: bool) {
    let desired = current_desired_virtual_display(cx);
    let (requested, has_active_ids) = {
        let controller = cx.global::<HostController>();
        (
            controller.requested_virtual_display,
            !controller.virtual_display_ids.is_empty(),
        )
    };
    match plan_virtual_display_reconcile(desired, requested, has_active_ids, privacy_toggled) {
        VirtualDisplayAction::NoChange => {}
        VirtualDisplayAction::ReapplyShieldOnly => {
            lift_shield_for_rebuild(cx);
            apply_privacy_shield_if_needed(cx);
        }
        VirtualDisplayAction::Request(spec) => {
            lift_shield_for_rebuild(cx);
            // 가상 화면이 생기는 순간 macOS 가 창을 먼저 옮길 수 있어, 원래 자리를 지금 적어 둔다.
            if UserDefaults::standard()
                .bool(settings::MOVE_WINDOWS_KEY)
                .unwrap_or(true)
            {
                cx.global_mut::<HostController>().shield.remember_windows();
            }
            cx.global_mut::<HostController>().requested_virtual_display = Some(spec);
            app_log::add(
                cx,
                LogLevel::Info,
                match spec.fit_size {
                    Some((w, h)) => {
                        format!("Virtual display session: requesting 1 fitted display ({w}x{h})")
                    }
                    None => format!(
                        "Private session: requesting {} virtual display(s)",
                        spec.count
                    ),
                },
            );
            send_line(
                cx,
                &virtual_displays_command_sized(spec.count, spec.fit_size),
            );
        }
        VirtualDisplayAction::Clear => {
            remove_privacy_shield(cx);
            cx.global_mut::<HostController>().requested_virtual_display = None;
            send_line(cx, &virtual_displays_command_sized(0, None));
        }
    }
}

/// 가리기는 디스플레이가 실제로 생긴 뒤(changed 이벤트) 올린다.
fn start_private_session_if_needed(cx: &mut App) {
    cx.global_mut::<HostController>().screen_session_active = true;
    reconcile_virtual_displays(cx, false);
}

fn apply_privacy_shield_if_needed(cx: &mut App) {
    if current_desired_virtual_display(cx).is_none() {
        return;
    }
    let ids = cx.global::<HostController>().virtual_display_ids.clone();
    if ids.is_empty() {
        app_log::add(
            cx,
            LogLevel::Warning,
            "Privacy shield skipped: no virtual display available",
        );
        return;
    }
    let move_windows = UserDefaults::standard()
        .bool(settings::MOVE_WINDOWS_KEY)
        .unwrap_or(true);
    // 폰 맞춤만 켰다: 모니터는 그대로 두고 창만 옮긴다. Mac 앞 사용자가 계속 쓰므로 로컬 입력 감지는 켜지 않는다.
    if cx.global::<HostController>().client_privacy_preference != Some(true) {
        let result = cx
            .global_mut::<HostController>()
            .shield
            .apply_fit(&ids, move_windows);
        let to_restore = cx.global::<HostController>().shield.windows_to_restore();
        app_log::add(
            cx,
            LogLevel::Info,
            format!(
                "Fitted virtual display ready (monitors left as they are); moved {} window(s), {to_restore} to put back later",
                result.moved_window_count
            ),
        );
        if move_windows && !result.accessibility_granted {
            app_log::add(
                cx,
                LogLevel::Warning,
                "Windows were not moved: Accessibility permission is not granted.",
            );
        }
        return;
    }
    // 폰 맞춤은 항상 1대 고정이므로 모니터 수 변화 재조정이 필요 없다.
    if cx.global::<HostController>().client_fit.is_none() {
        arm_screen_change_reconcile(cx);
    }
    app_log::add(cx, LogLevel::Info, "Privacy shield: applying");
    let result = cx.global_mut::<HostController>().shield.apply(
        &ids,
        move_windows,
        &mut crate::macos::AppShieldUi,
    );
    // 가리기가 올라간 뒤에만 로컬 입력 감지(물리 조작이 들어오면 세션을 끊는 게 의도).
    crate::local_input::arm(cx);
    for (level, line) in shield_report(&result, move_windows) {
        app_log::add(cx, level, line);
    }
}

/// 가리기를 올린 뒤 앱 로그: 적용 한 줄, 창 이동을 켰으면 권한 없음 경고 또는 이동 결과.
fn shield_report(
    result: &beamlink_host::macos::privacy_shield::ApplyResult,
    move_windows: bool,
) -> Vec<(LogLevel, String)> {
    let mut lines = vec![(
        LogLevel::Info,
        "Privacy shield applied (physical monitors blacked out)".to_string(),
    )];
    if !move_windows {
        return lines;
    }
    if !result.accessibility_granted {
        lines.push((
            LogLevel::Warning,
            "Windows were left on the blacked-out monitors: Accessibility permission is not granted. Enable BeamLink in System Settings > Privacy & Security > Accessibility.".into(),
        ));
        return lines;
    }
    let mut summary = format!(
        "Moved {} window(s) to the virtual displays",
        result.moved_window_count
    );
    if result.skipped_window_count > 0 {
        summary.push_str(&format!(
            " — {} left behind (full-screen or minimised windows cannot be moved)",
            result.skipped_window_count
        ));
    }
    let level = if result.skipped_window_count > 0 {
        LogLevel::Warning
    } else {
        LogLevel::Info
    };
    lines.push((level, summary));
    lines
}

/// 가리기 세션 동안 화면 구성 변경을 지켜보고 늘어난 경우만 재요청.
fn arm_screen_change_reconcile(cx: &mut App) {
    let app = cx.to_async();
    crate::macos::observe_screen_changes(move || {
        let _ = app.update(debounced_reconcile);
    });
}

fn debounced_reconcile(cx: &mut App) {
    let generation = {
        let controller = cx.global_mut::<HostController>();
        controller.reconcile_generation += 1;
        controller.reconcile_generation
    };
    cx.spawn(async move |cx: &mut AsyncApp| {
        cx.background_executor().timer(RECONCILE_DEBOUNCE).await;
        let _ = cx.update(|cx| {
            if cx.global::<HostController>().reconcile_generation != generation
                || !is_listening(cx)
                || !cx.global::<HostState>().connection_active
                || !cx.global::<HostController>().screen_session_active
                || cx.global::<HostController>().client_fit.is_some()
            {
                return;
            }
            let desired = current_desired_virtual_display(cx);
            let current_count = cx.global::<HostController>().virtual_display_ids.len();
            if desired.is_some_and(|spec| spec.count > current_count) {
                reconcile_virtual_displays(cx, false);
            }
        });
    })
    .detach();
}

fn disarm_screen_change_reconcile(cx: &mut App) {
    cx.global_mut::<HostController>().reconcile_generation += 1;
    crate::macos::stop_observing_screen_changes();
}

/// 가리기 먼저 내리고, 요청 중이거나 활성인 가상 디스플레이가 있으면 무조건 0 으로 해제한다.
fn end_private_session(cx: &mut App) {
    remove_privacy_shield(cx);
    let should_clear = {
        let controller = cx.global_mut::<HostController>();
        let had_request = controller.requested_virtual_display.take().is_some();
        had_request || !controller.virtual_display_ids.is_empty()
    };
    if should_clear {
        send_line(cx, &virtual_displays_command_sized(0, None));
    }
}

/// 화면 세션 주인이 끝났을 때(원격 Mac 등 다른 연결이 남아 있어도) 화면 관련 상태만 즉시 정리한다.
fn end_screen_session(cx: &mut App) {
    run_steps(cx, disconnect_cleanup_plan());
}

fn remove_privacy_shield(cx: &mut App) {
    run_steps(cx, privacy_shield_teardown());
}

/// 가상 화면을 다시 만들거나 가리기만 바꾸는 동안: 가리기는 내리고, 옮긴 창의 원래 자리 기록은 지킨다.
fn lift_shield_for_rebuild(cx: &mut App) {
    disarm_screen_change_reconcile(cx);
    cx.global_mut::<HostController>()
        .shield
        .lift(&mut crate::macos::AppShieldUi);
    crate::local_input::disarm(cx);
}

/// 가상 화면이 사라지면서 macOS 가 창을 다시 옮길 수 있어, 되돌린 뒤 몇 번 더 맞춘다(앞 차례부터의 간격).
const WINDOW_RESTORE_CHECKS: [Duration; 3] = [
    Duration::from_millis(400),
    Duration::from_millis(800),
    Duration::from_millis(1300),
];

/// 옮긴 창을 다시 맞추고 마지막 차례에 기록을 버린다. 그 사이 새 화면 세션이 시작되면 그만둔다(기록은 그 세션이 쓴다).
fn finish_window_restore(cx: &mut App) {
    let generation = {
        let controller = cx.global_mut::<HostController>();
        if controller.shield.windows_to_restore() == 0 {
            return;
        }
        controller.restore_generation += 1;
        controller.restore_generation
    };
    cx.spawn(async move |cx: &mut AsyncApp| {
        for (index, wait) in WINDOW_RESTORE_CHECKS.iter().enumerate() {
            cx.background_executor().timer(*wait).await;
            let last = index + 1 == WINDOW_RESTORE_CHECKS.len();
            let _ = cx.update(|cx| {
                let controller = cx.global_mut::<HostController>();
                if controller.restore_generation != generation
                    || controller.requested_virtual_display.is_some()
                {
                    return;
                }
                let left = controller.shield.restore_windows(last);
                if last && left > 0 {
                    app_log::add(
                        cx,
                        LogLevel::Warning,
                        format!("{left} window(s) did not go back to their original size"),
                    );
                }
            });
        }
    })
    .detach();
}

/// 세션 중 실제 하드웨어 입력 — 연결만 끊고 리스너는 둔다(폰이 다시 붙을 수 있게).
pub fn local_input_detected(cx: &mut App) {
    let active = cx.global::<HostState>().connection_active
        && cx.global::<HostController>().screen_session_active;
    let plan = local_input_plan(active);
    run_steps(cx, plan);
}

/// 끊김을 화면 상태에 반영한다. 연결 중이었으면 true(그때만 세션 정리가 이어진다).
fn reset_on_disconnect(state: &mut HostState) -> bool {
    state.connected_device_id = None;
    if !state.connection_active {
        return false;
    }
    state.connection_active = false;
    state.video_fps = 0.0;
    state.video_bitrate_bps = 0;
    state.audio_bitrate_bps = 0;
    state.client_jitter_ms = None;
    state.client_dropped_frames = None;
    state.client_decode_ms = None;
    state.client_render_ms = None;
    state.client_rendered_fps = None;
    state.client_received_fps = None;
    state.live_quality = None;
    true
}

/// Swift `handleClientDisconnected`.
fn client_disconnected(cx: &mut App, reason: Option<String>) {
    if !reset_on_disconnect(cx.global_mut::<HostState>()) {
        return;
    }
    run_steps(cx, disconnect_cleanup_plan());
    if let Some(reason) = reason.filter(|r| !r.is_empty()) {
        app_log::add(cx, LogLevel::Info, format!("Client disconnected: {reason}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_lines_are_one_json_object_per_line() {
        let line = command_line(&[
            ("command", CommandValue::Text("pairingRespond")),
            ("requestId", CommandValue::Text("a/\"b")),
            ("approve", CommandValue::Bool(true)),
            ("count", CommandValue::Int(2)),
        ]);
        assert_eq!(
            line,
            "{\"command\":\"pairingRespond\",\"requestId\":\"a\\/\\\"b\",\"approve\":true,\"count\":2}\n"
        );
        let parsed = parse_json(line.trim_end().as_bytes()).unwrap();
        assert_eq!(
            string_value(parsed.get("requestId")).as_deref(),
            Some("a/\"b")
        );
    }

    /// 계약: 합류 파이프, 한 write 에 붙은 두 줄, 쪼개 온 줄, EOF 꼬리, stdin 유지.
    #[test]
    fn merged_pipe_keeps_every_line_in_order() {
        let mut command = Command::new("/bin/sh");
        command.args([
            "-c",
            "read go; printf 'a\\nb\\n'; printf 'sp' >&2; sleep 0.2; printf 'lit\\n' >&2; printf 'tail'",
        ]);
        let (mut running, rx) = spawn_process(command).unwrap();
        running.stdin.write_all(b"go\n").unwrap();
        let mut lines = Vec::new();
        while let Ok(batch) = rx.recv_timeout(Duration::from_secs(5)) {
            lines.extend(batch);
        }
        assert_eq!(lines, ["a", "b", "split", "tail"]);
        assert!(running.child.lock().unwrap().wait().unwrap().success());
    }

    #[test]
    fn lenient_values_accept_strings_and_numbers() {
        let json =
            parse_json(br#"{"a":"true","b":true,"c":"12","d":12,"e":"1.5","f":1.5,"g":"x"}"#)
                .unwrap();
        assert!(bool_value(json.get("a")) && bool_value(json.get("b")));
        assert!(!bool_value(json.get("g")));
        assert_eq!(int_value(json.get("c")), Some(12));
        assert_eq!(int_value(json.get("d")), Some(12));
        assert_eq!(double_value(json.get("e")), Some(1.5));
        assert_eq!(double_value(json.get("f")), Some(1.5));
        assert_eq!(double_value(json.get("g")), None);
    }

    #[test]
    fn video_modes_and_summaries_match_swift() {
        assert_eq!(
            video_mode("1080p60"),
            ("1080p60", 1920, 1080, 60, 12_000_000)
        );
        assert_eq!(video_mode("bogus").0, "720p30");
        let live = LiveQuality {
            codec: "hevc".into(),
            width: 1920,
            height: 1080,
            fps: 29.97,
            bitrate_bps: 8_500_000,
        };
        assert_eq!(live.summary(), "1920x1080@29 8Mbps codec=hevc");
        assert_eq!(live_label(&live).as_deref(), Some("1080p29 HEVC"));
        let h264 = LiveQuality {
            codec: "h264".into(),
            ..live
        };
        assert_eq!(live_label(&h264).as_deref(), Some("1080p29 H264"));
        assert_eq!(LiveQuality::default().summary(), "");
        assert!(port_is_valid(1024) && port_is_valid(65535) && !port_is_valid(1023));
    }

    /// 폰이 가리기를 켰을 때만, 모니터 수를 1~4 로.
    #[test]
    fn session_count_follows_client_preference_and_clamps() {
        assert_eq!(session_count(None, 2), 0);
        assert_eq!(session_count(Some(false), 2), 0);
        assert_eq!(session_count(Some(true), 0), 1);
        assert_eq!(session_count(Some(true), 3), 3);
        assert_eq!(session_count(Some(true), 6), 4);
    }

    /// 폰 맞춤: 화면 크기를 짝수·긴 변 2560 이하로 다듬고, 명령에는 개수가 있을 때만 크기를 싣는다.
    #[test]
    fn fitted_display_size_and_command() {
        assert_eq!(fit_display_size(1080, 2340), Some((1080, 2340)));
        assert_eq!(fit_display_size(2340, 1080), Some((2340, 1080)));
        assert_eq!(fit_display_size(1081, 2341), Some((1080, 2340)));
        // 태블릿(2800×1752) → 긴 변 2560.
        assert_eq!(fit_display_size(2800, 1752), Some((2560, 1600)));
        assert_eq!(fit_display_size(0, 0), None);
        assert_eq!(fit_display_size(200, 2340), None);
        assert_eq!(
            virtual_displays_command_sized(1, Some((1080, 2340))),
            "{\"command\":\"setVirtualDisplays\",\"count\":1,\"width\":1080,\"height\":2340}\n"
        );
        assert_eq!(
            virtual_displays_command_sized(0, Some((1080, 2340))),
            virtual_displays_command(0)
        );
    }

    // ── Swift BeamLinkAppTests 의 계약을 행동으로 ──

    /// testHostControllerHasNoInProcessHostCode: GUI 는 CLI 를 승인 필수 리스너로 띄운다.
    #[test]
    fn cli_is_launched_as_an_approval_gated_listener() {
        assert_eq!(
            cli_arguments(4900),
            [
                "--listen",
                "--listen-port",
                "4900",
                "--fingerprint-out",
                "--duration",
                "0",
                "--virtual-displays",
                "0",
                "--require-pairing-approval",
            ]
        );
    }

    /// testHostControllerSendsCLICommandsAsJSON·testVideoConfigCommandUsesQualityPresetValues.
    #[test]
    fn each_command_is_one_json_line_with_its_fields() {
        assert_eq!(
            video_config_command("1080p30", "h264"),
            "{\"command\":\"setVideoConfig\",\"codec\":\"h264\",\"width\":1920,\"height\":1080,\"fps\":30,\"bitrateBps\":8000000}\n"
        );
        assert_eq!(
            video_config_command("720p30", "hevc"),
            "{\"command\":\"setVideoConfig\",\"codec\":\"hevc\",\"width\":1280,\"height\":720,\"fps\":30,\"bitrateBps\":4000000}\n"
        );
        assert_eq!(
            video_config_command("1080p60", "hevc"),
            "{\"command\":\"setVideoConfig\",\"codec\":\"hevc\",\"width\":1920,\"height\":1080,\"fps\":60,\"bitrateBps\":12000000}\n"
        );
        // 모르는 값은 720p30.
        assert_eq!(video_mode("4k"), ("720p30", 1280, 720, 30, 4_000_000));
        assert_eq!(
            verbose_command(true),
            "{\"command\":\"setVerbose\",\"enabled\":true}\n"
        );
        assert_eq!(
            virtual_displays_command(2),
            "{\"command\":\"setVirtualDisplays\",\"count\":2}\n"
        );
        assert_eq!(
            virtual_displays_command(9),
            "{\"command\":\"setVirtualDisplays\",\"count\":4}\n"
        );
        assert_eq!(
            local_input_disconnect_command(),
            "{\"command\":\"disconnectClient\",\"reason\":\"host_local_input\"}\n"
        );
        assert_eq!(
            web_urls_command(&[
                "http://100.64.0.10:8485".into(),
                "http://mac.local:8485".into()
            ]),
            // 문자열 표기는 Foundation 규칙(`/` → `\/`)이고 Host 는 같은 JSON 으로 읽는다(w8_cli 시험).
            "{\"command\":\"setWebUrls\",\"urls\":[\"http:\\/\\/100.64.0.10:8485\",\"http:\\/\\/mac.local:8485\"]}\n"
        );
        assert_eq!(
            web_urls_command(&[]),
            "{\"command\":\"setWebUrls\",\"urls\":[]}\n"
        );
    }

    fn state() -> HostState {
        HostState::new("Mac".into(), 4900)
    }

    /// Swift 시험의 문서 샘플 그대로.
    const STATS_SAMPLE: &str = r#"{"event":"beamlink_stats","fps":30.0,"videoBitrateBps":8000000,"audioBitrateBps":128000,
        "datagramsSent":1200,"controlMessages":42,"inputLatencyAvgMs":12.5,"inputLatencyP95Ms":30.1,
        "inputLatencyCount":500,"rttMs":18.0,"lossPct":0.5,"hostCpuPercent":23.4,"hostMemMB":145.2,
        "jitterMs":4,"clientDroppedFrames":7,"clientDecodeMs":9,"clientRenderMs":3,
        "clientRenderedFps":59.7,"clientReceivedFps":58.2,
        "quality":{"codec":"h264","width":1920,"height":1080,"fps":30,"bitrateBps":8000000}}"#;

    /// testHostControllerParsesBeamlinkStatsEvent·testBeamlinkStatsSampleParsesWithDocumentedKeys.
    #[test]
    fn documented_stats_fill_every_live_value() {
        let mut state = state();
        let mut live = LiveQuality::default();
        apply_stats(
            &mut state,
            &mut live,
            &parse_json(STATS_SAMPLE.as_bytes()).unwrap(),
        );
        assert_eq!(state.video_fps, 30.0);
        assert_eq!(state.video_bitrate_bps, 8_000_000);
        assert_eq!(state.audio_bitrate_bps, 128_000);
        assert_eq!(state.datagram_count, 1200);
        assert_eq!(state.control_message_count, 42);
        assert_eq!(
            state.latency,
            LatencyStats {
                count: 500,
                average_ms: 12.5,
                p95_ms: 30.1
            }
        );
        assert_eq!(state.round_trip_ms, 18.0);
        assert_eq!(state.packet_loss_percent, 0.5);
        assert_eq!(state.host_cpu_percent, 23.4);
        assert_eq!(state.host_mem_mb, 145.2);
        assert_eq!(state.client_jitter_ms, Some(4.0));
        assert_eq!(state.client_dropped_frames, Some(7));
        assert_eq!(state.client_decode_ms, Some(9.0));
        assert_eq!(state.client_render_ms, Some(3.0));
        assert_eq!(state.client_rendered_fps, Some(59.7));
        assert_eq!(state.client_received_fps, Some(58.2));
        assert_eq!(state.live_quality.as_deref(), Some("1080p30 H264"));
        assert_eq!(live.bitrate_bps, 8_000_000);
        // 관용 값: 문자열 숫자도 받는다.
        apply_stats(
            &mut state,
            &mut live,
            &parse_json(br#"{"fps":"60","clientDroppedFrames":"4"}"#).unwrap(),
        );
        assert_eq!(state.video_fps, 60.0);
        assert_eq!(state.client_dropped_frames, Some(4));
    }

    /// testBeamlinkStatsSampleWithNullClientStatsParsesTolerantly: 옛 폰은 null — 화면은 "—".
    #[test]
    fn null_client_stats_become_missing_values() {
        let mut state = state();
        let mut live = LiveQuality::default();
        apply_stats(
            &mut state,
            &mut live,
            &parse_json(STATS_SAMPLE.as_bytes()).unwrap(),
        );
        let nulls = STATS_SAMPLE
            .replace("\"jitterMs\":4", "\"jitterMs\":null")
            .replace("\"clientDroppedFrames\":7", "\"clientDroppedFrames\":null")
            .replace("\"clientDecodeMs\":9", "\"clientDecodeMs\":null")
            .replace("\"clientRenderMs\":3", "\"clientRenderMs\":null")
            .replace("\"clientRenderedFps\":59.7", "\"clientRenderedFps\":null")
            .replace("\"clientReceivedFps\":58.2", "\"clientReceivedFps\":null");
        apply_stats(
            &mut state,
            &mut live,
            &parse_json(nulls.as_bytes()).unwrap(),
        );
        assert_eq!(state.client_jitter_ms, None);
        assert_eq!(state.client_dropped_frames, None);
        assert_eq!(state.client_decode_ms, None);
        assert_eq!(state.client_render_ms, None);
        assert_eq!(state.client_rendered_fps, None);
        assert_eq!(state.client_received_fps, None);
        // 호스트 값은 그대로.
        assert_eq!(state.video_fps, 30.0);
    }

    /// testStartPreflightsScreenRecordingPermission: 순서·문구·조치, 앞 단계가 막으면 뒤 권한은 묻지 않는다.
    #[test]
    fn start_checks_certificate_port_then_permissions() {
        let never = || -> bool { panic!("must not be asked") };
        let blocked = preflight(false, 4900, never, never).unwrap_err();
        assert_eq!(blocked.error, "No certificate available");
        assert_eq!(blocked.action, PreflightAction::None);
        let blocked = preflight(true, 80, never, never).unwrap_err();
        assert_eq!(
            blocked.error,
            "Port must be between 1024 and 65535 (current: 80). Fix it in Settings, then click Start again."
        );
        let blocked = preflight(true, 4900, || false, never).unwrap_err();
        assert_eq!(blocked.action, PreflightAction::PromptAccessibility);
        assert!(
            blocked
                .error
                .starts_with("Accessibility permission required.")
        );
        let blocked = preflight(true, 4900, || true, || false).unwrap_err();
        assert_eq!(blocked.action, PreflightAction::OpenScreenRecordingSettings);
        assert!(
            blocked
                .error
                .starts_with("Screen Recording permission required.")
        );
        assert_eq!(blocked.level, LogLevel::Warning);
        assert!(preflight(true, 4900, || true, || true).is_ok());
        assert!(SCREEN_RECORDING_SETTINGS_URL.ends_with("Privacy_ScreenCapture"));
    }

    /// testConnectionLifecycleCleansUpLocalState: 끊기면 세션 값이 비고, 이미 끊긴 뒤엔 정리하지 않는다.
    #[test]
    fn disconnect_clears_session_values_once() {
        let mut state = state();
        state.connection_active = true;
        state.connected_device_id = Some("pixel".into());
        let mut live = LiveQuality::default();
        apply_stats(
            &mut state,
            &mut live,
            &parse_json(STATS_SAMPLE.as_bytes()).unwrap(),
        );
        assert!(reset_on_disconnect(&mut state));
        assert!(!state.connection_active);
        assert_eq!(state.connected_device_id, None);
        assert_eq!(state.video_fps, 0.0);
        assert_eq!(state.video_bitrate_bps, 0);
        assert_eq!(state.client_dropped_frames, None);
        assert_eq!(state.live_quality, None);
        assert!(!reset_on_disconnect(&mut state));
    }

    /// testHostReportsWhenWindowsCouldNotBeMoved.
    #[test]
    fn shield_logs_why_windows_stayed_behind() {
        use beamlink_host::macos::privacy_shield::ApplyResult;
        let off = shield_report(&ApplyResult::default(), false);
        assert_eq!(off.len(), 1);
        assert!(off[0].1.contains("physical monitors blacked out"));
        let denied = shield_report(&ApplyResult::default(), true);
        assert_eq!(denied[1].0, LogLevel::Warning);
        assert!(
            denied[1]
                .1
                .contains("Accessibility permission is not granted")
        );
        let partial = shield_report(
            &ApplyResult {
                moved_window_count: 3,
                skipped_window_count: 1,
                accessibility_granted: true,
            },
            true,
        );
        assert_eq!(
            partial[1],
            (
                LogLevel::Warning,
                "Moved 3 window(s) to the virtual displays — 1 left behind (full-screen or minimised windows cannot be moved)".into()
            )
        );
        let all = shield_report(
            &ApplyResult {
                moved_window_count: 2,
                skipped_window_count: 0,
                accessibility_granted: true,
            },
            true,
        );
        assert_eq!(all[1].0, LogLevel::Info);
    }

    #[test]
    fn virtual_display_reconcile_covers_fit_privacy_and_in_flight_cancel() {
        let fit = Some((720, 1560));
        let fit_spec = VirtualDisplaySpec {
            count: 1,
            fit_size: fit,
        };
        let privacy_spec = VirtualDisplaySpec {
            count: 3,
            fit_size: None,
        };

        // 화면 세션이 꺼져 있으면 privacy·fit 이 남아 있어도 목표는 None.
        assert_eq!(desired_virtual_display(false, Some(true), fit, 3), None);
        // fit 이 켜져 있으면 privacy·물리 모니터 수와 무관하게 1대 맞춤.
        assert_eq!(
            desired_virtual_display(true, Some(true), fit, 3),
            Some(fit_spec)
        );
        assert_eq!(
            desired_virtual_display(true, Some(false), fit, 3),
            Some(fit_spec)
        );
        // fit 이 꺼지고 privacy 만 켜면 물리 모니터 수만큼.
        assert_eq!(
            desired_virtual_display(true, Some(true), None, 3),
            Some(privacy_spec)
        );

        // 같은 VIDEO_CONFIG 안에서 fit → privacy 가 연달아 와도 중복 요청하지 않는다.
        assert_eq!(
            plan_virtual_display_reconcile(Some(fit_spec), None, false, false),
            VirtualDisplayAction::Request(fit_spec)
        );
        assert_eq!(
            plan_virtual_display_reconcile(Some(fit_spec), Some(fit_spec), false, true),
            VirtualDisplayAction::NoChange
        );
        // 이미 가상 화면이 떠 있을 때 fit 유지 + privacy 토글은 재생성 없이 실드만 전환한다.
        assert_eq!(
            plan_virtual_display_reconcile(Some(fit_spec), Some(fit_spec), true, true),
            VirtualDisplayAction::ReapplyShieldOnly
        );
        // 생성 중(has_active_ids=false)에 세션이 끝나거나 꺼져도 반드시 Clear(count=0)를 보낸다.
        assert_eq!(
            plan_virtual_display_reconcile(None, Some(fit_spec), false, false),
            VirtualDisplayAction::Clear
        );
        // 이미 비어 있고 요청도 없으면 아무것도 보내지 않는다.
        assert_eq!(
            plan_virtual_display_reconcile(None, None, false, false),
            VirtualDisplayAction::NoChange
        );
    }

    #[test]
    fn host_crash_recovery_backs_off_and_caps_within_window() {
        let mut recovery = CrashRecovery::default();
        let t0 = Instant::now();
        assert_eq!(recovery.record_crash(t0), Some((1, Duration::from_secs(1))));
        assert_eq!(
            recovery.record_crash(t0 + Duration::from_secs(1)),
            Some((2, Duration::from_secs(2)))
        );
        assert_eq!(
            recovery.record_crash(t0 + Duration::from_secs(3)),
            Some((3, Duration::from_secs(4)))
        );
        assert_eq!(
            recovery.record_crash(t0 + Duration::from_secs(7)),
            Some((4, Duration::from_secs(8)))
        );
        assert_eq!(
            recovery.record_crash(t0 + Duration::from_secs(15)),
            Some((5, Duration::from_secs(16)))
        );
        // 60초 내 6회차는 크래시 루프 방지로 중단.
        assert_eq!(recovery.record_crash(t0 + Duration::from_secs(20)), None);
        // 60초 창이 지나면 다시 복구 허용.
        assert_eq!(
            recovery.record_crash(t0 + Duration::from_secs(80)),
            Some((1, Duration::from_secs(1)))
        );
    }

    /// testPrivacyFailureReachesBothTheHostAndTheClient(Mac 쪽).
    #[test]
    fn privacy_failure_says_the_screens_are_not_hidden() {
        let text = privacy_failure_message("CGVirtualDisplay class not available");
        assert!(text.contains("NOT hidden"));
        assert!(text.ends_with("CGVirtualDisplay class not available"));
    }

    /// testPerformanceMetricsComeFromBeamlinkStats: 0 하드코딩이 아니라 통계 값.
    #[test]
    fn performance_rows_use_the_live_stats() {
        let mut state = state();
        state.connection_active = true;
        let mut live = LiveQuality::default();
        apply_stats(
            &mut state,
            &mut live,
            &parse_json(STATS_SAMPLE.as_bytes()).unwrap(),
        );
        let row = performance_metrics(&state, 1.5, 10);
        assert_eq!(row.cpu_percent, 23.4);
        assert_eq!(row.memory_mb, 145.2);
        assert_eq!(row.fps, 30.0);
        assert_eq!(row.bitrate_mbps, 8.0);
        assert_eq!(row.connected_clients, 1);
        assert_eq!(row.elapsed_seconds, 10);
    }

    /// testPairingQRRefreshesWhileListening: 청취 중 5초마다(Tailscale·로컬 주소 변화 반영).
    #[test]
    fn pairing_qr_refreshes_every_five_seconds() {
        assert_eq!(QR_REFRESH, Duration::from_secs(5));
    }

    fn position(steps: &[Step], step: &Step) -> usize {
        steps
            .iter()
            .position(|s| s == step)
            .unwrap_or_else(|| panic!("{step:?} 가 계획에 없다: {steps:?}"))
    }

    /// testLocalInputDropsTheClientButKeepsTheListener: 로컬 입력은 `disconnectClient` 로 폰만 끊고
    /// 리스너는 그대로, 물리 모니터가 먼저 돌아오게 가리기를 명령보다 먼저 내린다.
    #[test]
    fn local_input_drops_the_client_but_keeps_the_listener() {
        assert!(
            local_input_plan(false).is_empty(),
            "세션이 없으면 아무것도 안 한다"
        );
        let plan = local_input_plan(true);
        let command = Step::SendLine(local_input_disconnect_command());
        let Step::SendLine(line) = &command else {
            unreachable!()
        };
        let json = parse_json(line.trim_end().as_bytes()).unwrap();
        assert_eq!(
            string_value(json.get("command")).as_deref(),
            Some("disconnectClient")
        );
        assert_eq!(
            string_value(json.get("reason")).as_deref(),
            Some("host_local_input")
        );
        assert_eq!(plan.last(), Some(&command), "끊기 명령이 마지막");
        assert!(position(&plan, &Step::LiftPrivacyShield) < position(&plan, &command));
        assert!(position(&plan, &Step::DisarmLocalInput) < position(&plan, &command));
        for listener_step in [
            Step::MarkListenerStopped,
            Step::ReapCli,
            Step::RestartListener,
        ] {
            assert!(
                !plan.contains(&listener_step),
                "리스너를 건드리면 안 된다: {plan:?}"
            );
        }
    }

    /// testUnexpectedCLITerminationRestoresLocalState: 가리기 해제·입력 감시 끄기·성능 기록 종료·
    /// 청취 꺼짐·오류 표시. 이미 멈춘(예상된) 종료나 옛 세대의 EOF 는 무시한다.
    #[test]
    fn unexpected_cli_exit_restores_local_state_and_reports() {
        assert!(unexpected_exit_plan(false, true).is_empty());
        assert!(unexpected_exit_plan(true, false).is_empty());
        let plan = unexpected_exit_plan(true, true);
        for step in [
            Step::LiftPrivacyShield,
            Step::DisarmLocalInput,
            Step::CancelPendingPairing,
            Step::FinalizePerformanceLog,
            Step::ForgetVirtualDisplays,
            Step::MarkListenerStopped,
            Step::ClearPairingQr,
        ] {
            position(&plan, &step);
        }
        // 검은 화면이 남지 않게 가리기가 가장 먼저.
        assert_eq!(plan[..3], privacy_shield_teardown()[..]);
        assert_eq!(plan.last(), Some(&Step::ShowError(UNEXPECTED_EXIT_ERROR)));
        assert!(UNEXPECTED_EXIT_ERROR.contains("click Start again"));
        assert!(!plan.contains(&Step::RestartListener), "자동 재시작은 없다");
    }

    /// testConnectionLifecycleCleansUpLocalState: 연결 → 가상 디스플레이 요청(입력 감시는 가리기가
    /// 올라간 뒤에만), 끊김 → 가리기 먼저 내리고 가상 디스플레이를 거둔 뒤 입력 감시 끄기.
    #[test]
    fn connection_lifecycle_sets_up_and_cleans_up_local_state() {
        let accepted = connection_accepted_plan(0);
        assert_eq!(accepted, [Step::MarkConnected, Step::StartPrivateSession]);
        // 다른 연결이 이미 있으면 비공개 세션을 다시 요청하지 않는다(다중 연결).
        assert_eq!(connection_accepted_plan(1), [Step::MarkConnected]);
        let cleanup = disconnect_cleanup_plan();
        assert!(
            position(&cleanup, &Step::EndPrivateSession)
                < position(&cleanup, &Step::DisarmLocalInput)
        );
        position(&cleanup, &Step::ForgetPrivacyPreference);
        position(&cleanup, &Step::ForgetVirtualDisplays);
        position(&cleanup, &Step::ForgetLiveQuality);
        // 연결 중이 아니었으면 정리가 이어지지 않는다(끊김 이벤트 중복).
        let mut idle = state();
        assert!(!reset_on_disconnect(&mut idle));
    }

    /// testCertificateRotationRepairsEveryPhoneAndRestartsTheListener: 신뢰 목록 비우기, 청취 중이면
    /// 리스너를 멈춘 뒤 다시 켠다(옛 인증서를 내미는 리스너를 남기지 않는다).
    #[test]
    fn rotation_clears_every_phone_and_restarts_a_live_listener() {
        assert_eq!(
            after_rotation_plan(true),
            [Step::ClearTrustedDevices, Step::RestartListener]
        );
        assert_eq!(after_rotation_plan(false), [Step::ClearTrustedDevices]);
    }

    /// testCLIImplementsGUIIPCContract(GUI 쪽): CLI 가 내는 `beamlink_video_config_changed` 는 개요
    /// Quality 와 앱 로그를, `beamlink_certificate_reloaded` 는 지문을 바꾼다.
    #[test]
    fn gui_applies_video_config_and_certificate_reload_events() {
        let mut state = state();
        let mut live = LiveQuality::default();
        let changed = parse_json(
            br#"{"event":"beamlink_video_config_changed","codec":"hevc","width":1920,"height":1080,"fps":60,"bitrateBps":12000000}"#,
        )
        .unwrap();
        assert_eq!(
            apply_video_config_changed(&mut state, &mut live, &changed).as_deref(),
            Some("Video config applied: 1920x1080@60 12Mbps codec=hevc")
        );
        assert_eq!(state.live_quality.as_deref(), Some("1080p60 HEVC"));
        // 일부 필드만 오면 나머지는 그대로.
        let fps_only =
            parse_json(br#"{"event":"beamlink_video_config_changed","fps":30}"#).unwrap();
        apply_video_config_changed(&mut state, &mut live, &fps_only);
        assert_eq!(state.live_quality.as_deref(), Some("1080p30 HEVC"));
        // 크기가 없으면 로그 줄도, Quality 표시도 없다.
        let mut empty = LiveQuality::default();
        let codec_only = parse_json(br#"{"codec":"h264"}"#).unwrap();
        assert_eq!(
            apply_video_config_changed(&mut state, &mut empty, &codec_only),
            None
        );
        assert_eq!(state.live_quality, None);

        let reloaded =
            parse_json(br#"{"event":"beamlink_certificate_reloaded","fingerprint":"AB:CD"}"#)
                .unwrap();
        assert_eq!(
            apply_certificate_reloaded(&mut state, &reloaded).as_deref(),
            Some("AB:CD")
        );
        assert_eq!(state.fingerprint, "AB:CD");
        let blank =
            parse_json(br#"{"event":"beamlink_certificate_reloaded","fingerprint":""}"#).unwrap();
        assert_eq!(apply_certificate_reloaded(&mut state, &blank), None);
        assert_eq!(state.fingerprint, "AB:CD", "빈 지문은 무시한다");
    }

    /// testErrorMessageIsSurfacedAsAlert: 오류 문구는 "BeamLink" 알럿으로 뜨고, 바뀌면 떠 있던 것을
    /// 닫고 새로 띄운다. OK 는 그 문구가 아직 현재 값일 때만 비운다.
    #[test]
    fn error_message_is_surfaced_as_a_beamlink_alert() {
        let change = error_alert_change(None, Some("boom"), false).unwrap();
        assert!(!change.close_open_alert);
        let alert = change.show.unwrap();
        assert_eq!(alert.title, "BeamLink");
        assert_eq!(alert.message, "boom");
        assert_eq!(alert.buttons, &[("OK", false)]);
        assert_eq!(error_alert_change(Some("boom"), Some("boom"), true), None);
        let replaced = error_alert_change(Some("boom"), Some("bang"), true).unwrap();
        assert!(replaced.close_open_alert);
        assert_eq!(replaced.show.unwrap().message, "bang");
        let cleared = error_alert_change(Some("boom"), None, true).unwrap();
        assert!(cleared.close_open_alert && cleared.show.is_none());
        assert!(clears_on_dismiss(Some("boom"), "boom"));
        assert!(!clears_on_dismiss(Some("bang"), "boom"));
        assert!(!clears_on_dismiss(None, "boom"));
    }

    /// testEventLogIsMirroredToAppLogFile: 실행·종료 줄.
    #[test]
    fn app_log_records_launch_and_quit() {
        assert_eq!(
            launched_line("0.12.0-beta.39"),
            "BeamLink app launched (v0.12.0-beta.39)"
        );
        assert_eq!(QUITTING_LINE, "BeamLink app quitting");
    }

    /// 종료 때 런타임 정리(Swift willTerminate `stopRuntime` 갈래). 가짜 에이전트만 쓴다 —
    /// 이 Mac 의 launchctl·`~/Library/LaunchAgents` 에는 닿지 않는다.
    #[test]
    fn quit_stops_the_runtime_without_keep_alive_and_retires_legacy_agent_only_by_default() {
        use beamlink_host::terminal::{
            LegacyLaunchAgent, RuntimeStop, default_state_directory, manages_legacy_agent,
        };
        use std::path::Path;

        #[derive(Default)]
        struct FakeAgent(Mutex<Vec<&'static str>>);
        impl LegacyLaunchAgent for FakeAgent {
            fn plist_exists(&self) -> bool {
                true
            }
            fn remove_plist(&self) {
                self.0.lock().unwrap().push("remove_plist");
            }
            fn is_bootstrapped(&self) -> bool {
                self.0.lock().unwrap().push("is_bootstrapped");
                true
            }
            fn bootout_and_wait(&self) {
                self.0.lock().unwrap().push("bootout_and_wait");
            }
            fn bootout_detached(&self) {
                self.0.lock().unwrap().push("bootout_detached");
            }
        }
        let home = Path::new("/Users/demo");
        let production = default_state_directory(home);
        let dev = Path::new("/tmp/beamlink-dev-runtime");
        // 실구현 `legacy_agent_for` 와 같은 판정에 가짜를 꽂는다.
        let run = |keep_alive: bool, dir: Option<&Path>| {
            let agent = Arc::new(FakeAgent::default());
            let mut asked = Vec::new();
            let stop = stop_terminal_runtime_on_quit(
                keep_alive,
                dir,
                Some(home),
                |dir, home| {
                    manages_legacy_agent(dir, home)
                        .then(|| agent.clone() as Arc<dyn LegacyLaunchAgent>)
                },
                |socket| asked.push(socket.to_path_buf()),
            );
            let calls = agent.0.lock().unwrap().clone();
            (stop, calls, asked)
        };

        // 유지 켬(기본): 아무것도 하지 않는다.
        assert_eq!(run(true, Some(&production)), (None, vec![], vec![]));
        // 유지 끔 + 기본 상태 폴더 + 옛 에이전트가 올라와 있음: 기다리지 않는 bootout + plist 삭제만.
        assert_eq!(
            run(false, Some(&production)),
            (
                Some(RuntimeStop::LegacyAgentRetired),
                vec!["is_bootstrapped", "bootout_detached", "remove_plist"],
                vec![]
            )
        );
        // 유지 끔 + 다른 폴더: 에이전트는 묻지 않고 그 폴더 런타임 소켓에 종료 요청.
        assert_eq!(
            run(false, Some(dev)),
            (
                Some(RuntimeStop::ShutdownRequested),
                vec![],
                vec![dev.join("runtime.sock")]
            )
        );
        // 상태 폴더를 모르면 아무것도 하지 않는다.
        assert_eq!(run(false, None), (None, vec![], vec![]));
    }
}
