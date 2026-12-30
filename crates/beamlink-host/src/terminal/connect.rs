//! 런타임 링크 열기 — Swift `TerminalAgent.connectAfterEnsuringRunning`·
//! `TerminalRuntimeSupervisor.startChildTransportLocked`·`resolveRuntimeBinary` 를 옮겼다.
//!
//! - 데몬(소켓) 모드 우선: `<state>/runtime.sock` 에 붙는다. 답이 없으면 상태 폴더별 잠금
//!   (`runtime-launch.lock`)을 잡고 0.5초 더 본 뒤 데몬을 띄우고 소켓을 최대 20초 기다린다.
//! - 자식 모드: `--parent-pid <Host pid> --state-dir <dir> --ipc stdio` 로 띄워 BLT1 stdio.
//!   명시 바이너리(시험·`BEAMLINK_TERMINAL_RUNTIME_BIN`)는 항상 자식 모드다.
//!
//! 소켓·상태 폴더 경로는 전부 주입한다 — 시험은 임시 폴더만 쓴다.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use super::runtime::{
    LinkCloser, LinkKind, RuntimeConnection, RuntimeConnector, RuntimeError, RuntimeProcess,
};
use crate::macos::spawn::{self, SpawnPlan};

/// 런타임 실행 파일의 번들 안 위치(`scripts/assemble-app.sh`).
pub const RUNTIME_RESOURCE_PATH: &str = "bin/beamlink-terminal-runtime";
/// 개발·시험에서 런타임 바이너리를 가리키는 환경 변수.
pub const RUNTIME_BINARY_ENV: &str = "BEAMLINK_TERMINAL_RUNTIME_BIN";
/// 런타임 데몬이 여는 소켓 파일 이름(gui.sock 과 별개 — Host 전용).
pub const RUNTIME_SOCKET_NAME: &str = "runtime.sock";
/// 런타임이 Mac 워크스페이스용으로 여는 소켓 파일 이름(여러 클라이언트가 함께 붙는다).
pub const GUI_SOCKET_NAME: &str = "gui.sock";
/// 데몬 소켓을 기다리는 최대 시간.
pub const DAEMON_SOCKET_TIMEOUT: Duration = Duration::from_secs(20);
/// macOS `sockaddr_un.sun_path` 는 104바이트 — 경로는 103바이트까지.
pub const MAX_SOCKET_PATH_BYTES: usize = 103;

/// 실사용 상태 폴더 `~/Library/Application Support/BeamLink/terminal`. 경로만 만든다.
pub fn default_state_directory(home: &Path) -> PathBuf {
    home.join("Library/Application Support/BeamLink/terminal")
}

/// 옛 BeamLink 가 런타임을 올리던 launchd 사용자 에이전트 라벨(Swift `TerminalAgent.label`).
/// 옮겨 가기만 하고 다시 설치하지 않는다.
pub const LEGACY_AGENT_LABEL: &str = "com.getbeamlink.terminal";

/// 옛 에이전트 plist `<home>/Library/LaunchAgents/com.getbeamlink.terminal.plist`.
pub fn legacy_agent_plist(home: &Path) -> PathBuf {
    home.join("Library/LaunchAgents")
        .join(format!("{LEGACY_AGENT_LABEL}.plist"))
}

/// Swift `standardizedFileURL.path`: `.`·`..`·끝 `/` 를 글자로만 정리한다(심볼릭 링크는 풀지 않음).
fn standardized(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// Swift `TerminalAgent.managesLegacyAgent`: 옛 에이전트는 실사용 상태 폴더만 맡았다. 다른
/// 폴더(시험·개발)는 사용자의 실제 launchd 작업에 절대 닿지 않는다.
pub fn manages_legacy_agent(state_directory: &Path, home: &Path) -> bool {
    standardized(state_directory) == standardized(&default_state_directory(home))
}

/// 옛 launchd 에이전트 다루기. 실구현은 [`LaunchdLegacyAgent`], 시험은 가짜를 쓴다.
pub trait LegacyLaunchAgent: Send + Sync {
    /// plist 파일이 있는지.
    fn plist_exists(&self) -> bool;
    /// plist 만 지운다(살아 있는 데몬은 그대로 둔다 — 다음 로그인부터 뜨지 않는다).
    fn remove_plist(&self);
    /// launchd 가 지금 이 에이전트를 아는지(Swift `isBootstrapped`).
    fn is_bootstrapped(&self) -> bool;
    /// 에이전트를 내리고 사라질 때까지 기다린다(Swift `bootoutAndWait`). 실패는 무시한다.
    fn bootout_and_wait(&self);
    /// 에이전트 내리기를 시작만 하고 기다리지 않는다(Swift `bootoutDetached` — 앱 종료를 붙잡지
    /// 않는다). 기본은 [`Self::bootout_and_wait`].
    fn bootout_detached(&self) {
        self.bootout_and_wait();
    }
}

/// 실제 `/bin/launchctl`·`~/Library/LaunchAgents` 를 쓰는 구현(Swift `TerminalAgent`).
#[derive(Debug, Clone)]
pub struct LaunchdLegacyAgent {
    pub plist: PathBuf,
    /// bootout 뒤에도 남으면 `pkill -f` 로 끝낼 런타임 경로(Swift 의 마지막 수단).
    pub runtime_binary: Option<PathBuf>,
}

impl LaunchdLegacyAgent {
    fn service() -> String {
        format!("gui/{}/{LEGACY_AGENT_LABEL}", spawn::current_user_id())
    }

    fn run(program: &str, arguments: &[&str]) -> Option<i32> {
        Command::new(program)
            .args(arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .ok()
            .map(exit_code)
    }

    fn wait_until_gone(&self, budget: Duration) -> bool {
        let deadline = Instant::now() + budget;
        while Instant::now() < deadline {
            if !self.is_bootstrapped() {
                return true;
            }
            thread::sleep(Duration::from_millis(200));
        }
        false
    }
}

impl LegacyLaunchAgent for LaunchdLegacyAgent {
    fn plist_exists(&self) -> bool {
        self.plist.exists()
    }

    fn remove_plist(&self) {
        let _ = std::fs::remove_file(&self.plist);
    }

    fn is_bootstrapped(&self) -> bool {
        Self::run("/bin/launchctl", &["print", &Self::service()]) == Some(0)
    }

    fn bootout_and_wait(&self) {
        // 3 = 이미 없음(원하는 상태).
        let status = Self::run("/bin/launchctl", &["bootout", &Self::service()]);
        if !matches!(status, Some(0 | 3)) {
            return;
        }
        if self.wait_until_gone(Duration::from_secs(15)) {
            return;
        }
        if let Some(binary) = &self.runtime_binary {
            let _ = Self::run("/usr/bin/pkill", &["-f", &binary.to_string_lossy()]);
        }
        self.wait_until_gone(Duration::from_secs(5));
    }

    fn bootout_detached(&self) {
        // 띄우기만 하고 거두지 않는다 — launchctl 은 앱이 끝나도 제 일을 마친다.
        let _ = Command::new("/bin/launchctl")
            .args(["bootout", &Self::service()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

/// 앱 종료 때 런타임을 어떻게 멈췄는지(Swift `TerminalAgent.stopRuntime` 의 두 갈래).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeStop {
    /// 옛 launchd 에이전트가 올라와 있었다: bootout + plist 삭제(KeepAlive 가 그냥 끝난 데몬을
    /// 다시 띄우므로 소켓 종료 요청은 쓰지 않는다).
    LegacyAgentRetired,
    /// 런타임 소켓에 `runtime.shutdown` 을 한 번 보냈다.
    ShutdownRequested,
}

/*
 * 앱 종료 때 런타임 멈추기 (Swift `TerminalAgent.stopRuntime`)
 *
 * 변경 전 정책 - Rust 앱은 종료 때 런타임을 멈추지 않았다(설정 "종료 뒤에도 터미널 유지"를 꺼도 효과가
 *   없었다). 옛 launchd 에이전트도 종료 경로에서는 다루지 않았다.
 * 변경 후 정책 - `legacy` 가 있고(실사용 상태 폴더일 때만 넣는다 — [`legacy_agent_for`]) 에이전트가 올라와
 *   있으면 bootout 을 띄우고 plist 를 지운다. 그 밖에는 상태 폴더의 런타임 소켓에 `runtime.shutdown` 을
 *   보낸다(`request_shutdown`, 실구현 [`request_runtime_shutdown`]).
 * 변경 이유 - Swift 와 같은 종료 동작. 옛 에이전트는 KeepAlive 라 데몬만 끝내면 launchd 가 다시 띄운다.
 * 영향 범위 - 앱 종료 때 "터미널 유지"가 꺼져 있는 경우만(앱이 부른다). 시험·개발 상태 폴더는 launchd 에
 *   닿지 않는다.
 */
pub fn stop_runtime(
    state_directory: &Path,
    legacy: Option<&dyn LegacyLaunchAgent>,
    request_shutdown: impl FnOnce(&Path),
) -> RuntimeStop {
    if let Some(agent) = legacy
        && agent.is_bootstrapped()
    {
        agent.bootout_detached();
        agent.remove_plist();
        return RuntimeStop::LegacyAgentRetired;
    }
    request_shutdown(&runtime_socket_path(state_directory));
    RuntimeStop::ShutdownRequested
}

/// 런타임 소켓에 `runtime.shutdown` 을 쓰고 답을 짧게(최대 1초) 기다린다 — 요청이 소비된 뒤에
/// 링크를 닫기 위해서다. 소켓이 없거나 실패하면 아무것도 하지 않는다(Swift 와 같음).
pub fn request_runtime_shutdown(socket_path: &Path) {
    use std::io::{Read, Write};
    let Some(mut stream) = connect_socket(socket_path) else {
        return;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
    let Ok(frame) = blt_ipc::encode_message(
        blt_ipc::TYPE_CONTROL_JSON,
        br#"{"id":1,"type":"runtime.shutdown"}"#,
    ) else {
        return;
    };
    if stream.write_all(&frame).is_err() {
        return;
    }
    let mut buffer = [0u8; 512];
    let _ = stream.read(&mut buffer);
}

/// 실사용 상태 폴더일 때만 옛 에이전트 처리기를 돌려준다(다른 폴더는 `None`).
pub fn legacy_agent_for(
    state_directory: &Path,
    home: &Path,
    runtime_binary: Option<PathBuf>,
) -> Option<Arc<dyn LegacyLaunchAgent>> {
    manages_legacy_agent(state_directory, home).then(|| {
        Arc::new(LaunchdLegacyAgent {
            plist: legacy_agent_plist(home),
            runtime_binary,
        }) as Arc<dyn LegacyLaunchAgent>
    })
}

/// 상태 폴더 안의 런타임 소켓.
pub fn runtime_socket_path(state_directory: &Path) -> PathBuf {
    state_directory.join(RUNTIME_SOCKET_NAME)
}

/// 데몬 모드 런타임 인자(Swift `TerminalAgent.runtimeArguments`).
pub fn daemon_arguments(state_directory: &Path, socket_path: &Path) -> Vec<String> {
    vec![
        "--state-dir".into(),
        state_directory.display().to_string(),
        "--ipc".into(),
        "socket".into(),
        "--socket-path".into(),
        socket_path.display().to_string(),
    ]
}

/// 자식 모드 런타임 인자(Swift `startChildTransportLocked`).
pub fn child_arguments(parent_pid: u32, state_directory: &Path) -> Vec<String> {
    vec![
        "--parent-pid".into(),
        parent_pid.to_string(),
        "--state-dir".into(),
        state_directory.display().to_string(),
        "--ipc".into(),
        "stdio".into(),
    ]
}

fn is_executable_file(path: &Path) -> bool {
    std::fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

/// 런타임 바이너리 찾기(Swift `resolveRuntimeBinary`): 명시 경로 → 환경 변수 → 실행 파일
/// 기준 `Contents/Resources/bin` → 리소스 폴더 → 저장소 빌드 산출물.
#[derive(Debug, Clone, Default)]
pub struct RuntimeBinarySearch {
    /// 명시 경로(시험·개발). 있으면 이것만 본다.
    pub configured: Option<PathBuf>,
    /// `BEAMLINK_TERMINAL_RUNTIME_BIN` 값.
    pub env_override: Option<PathBuf>,
    /// 지금 실행 파일(번들이면 `Contents/Helpers/BeamLinkHost`).
    pub main_executable: Option<PathBuf>,
    /// 번들 리소스 폴더(Helpers CLI 에서는 Helpers 자체로 풀린다).
    pub main_resources: Option<PathBuf>,
    /// 개발 저장소 루트(MacApp).
    pub repo_root: Option<PathBuf>,
}

impl RuntimeBinarySearch {
    /// 명시 경로나 환경 변수가 있으면 자식 모드만 쓴다.
    pub fn uses_explicit_binary(&self) -> bool {
        self.configured.is_some() || self.env_override.is_some()
    }

    /// 찾은 경로. 못 찾으면 찾아본 경로 전부를 `, ` 로 이어 `BinaryNotFound`.
    pub fn resolve(&self) -> Result<PathBuf, RuntimeError> {
        if let Some(configured) = &self.configured {
            return if is_executable_file(configured) {
                Ok(configured.clone())
            } else {
                Err(RuntimeError::BinaryNotFound(
                    configured.display().to_string(),
                ))
            };
        }
        let mut candidates = Vec::new();
        if let Some(path) = &self.env_override {
            candidates.push(path.clone());
        }
        if let Some(contents) = self
            .main_executable
            .as_deref()
            .and_then(Path::parent)
            .and_then(Path::parent)
        {
            candidates.push(contents.join("Resources").join(RUNTIME_RESOURCE_PATH));
        }
        if let Some(resources) = &self.main_resources {
            candidates.push(resources.join(RUNTIME_RESOURCE_PATH));
        }
        if let Some(repo) = &self.repo_root {
            candidates.push(repo.join("terminal/runtime/target/release/beamlink-terminal-runtime"));
        }
        candidates
            .iter()
            .find(|candidate| is_executable_file(candidate))
            .cloned()
            .ok_or_else(|| {
                RuntimeError::BinaryNotFound(
                    candidates
                        .iter()
                        .map(|path| path.display().to_string())
                        .collect::<Vec<_>>()
                        .join(", "),
                )
            })
    }
}

/// 띄운 데몬 프로세스(시작 중 죽었는지 확인·거두기).
pub trait LaunchedDaemon: Send {
    /// 이미 끝났으면 종료 상태.
    fn exit_code_if_exited(&mut self) -> Option<i32>;
    /// 기다리지 않고 끝나면 거둔다(좀비 방지).
    fn reap_in_background(self: Box<Self>);
}

/// 데몬을 띄우는 방법. 실구현은 [`ProcessDaemonLauncher`], 시험은 가짜를 쓴다.
pub trait DaemonLauncher: Send + Sync {
    fn launch(
        &self,
        state_directory: &Path,
        socket_path: &Path,
    ) -> Result<Box<dyn LaunchedDaemon>, RuntimeError>;
}

/// 실행 파일 하나로 데몬을 띄운다. 번들 안에서는 BeamLink.app 메인 실행 파일의 host 모드
/// (`leading_arguments = ["--terminal-host"]`), 아니면 런타임 바이너리 자체.
///
/// Swift `ProcessSpawner.spawn` 그대로 posix_spawn 으로 띄운다([`crate::macos::spawn`]): 새
/// 프로세스 그룹·신호 기본값·빈 마스크·stdio 밖 descriptor 닫기(`CLOEXEC_DEFAULT`), stdin 은
/// /dev/null, stdout·stderr 는 `runtime-daemon.log`(실행마다 비움, 0600). `disclaim_responsibility`
/// 면 macOS 책임 분리 속성을 켠다(번들 host 갈래만, Swift `TerminalAgent.launchDaemon`).
#[derive(Debug, Clone)]
pub struct ProcessDaemonLauncher {
    pub program: PathBuf,
    pub leading_arguments: Vec<String>,
    pub disclaim_responsibility: bool,
}

impl ProcessDaemonLauncher {
    /// 데몬 로그 파일(Swift `TerminalAgent.logURL`).
    pub fn log_path(state_directory: &Path) -> PathBuf {
        state_directory.join("runtime-daemon.log")
    }

    /// 실제로 넘길 인자 전체.
    pub fn arguments(&self, state_directory: &Path, socket_path: &Path) -> Vec<String> {
        let mut arguments = self.leading_arguments.clone();
        arguments.extend(daemon_arguments(state_directory, socket_path));
        arguments
    }

    /// 이 launcher 가 쓸 spawn 값(시험은 이것을 조립까지만 본다).
    pub fn spawn_plan(&self, state_directory: &Path) -> SpawnPlan {
        SpawnPlan::detached_daemon(
            Self::log_path(state_directory),
            self.disclaim_responsibility,
        )
    }
}

fn exit_code(status: std::process::ExitStatus) -> i32 {
    status
        .code()
        .or_else(|| status.signal().map(|signal| 128 + signal))
        .unwrap_or(-1)
}

/// posix_spawn 으로 띄운 데몬(Swift 는 pid 로 들고 `waitpid` 로 거뒀다).
struct SpawnedDaemon(libc::pid_t);

impl LaunchedDaemon for SpawnedDaemon {
    fn exit_code_if_exited(&mut self) -> Option<i32> {
        spawn::exit_code_if_exited(self.0)
    }

    fn reap_in_background(self: Box<Self>) {
        let pid = self.0;
        let _ = thread::Builder::new()
            .name("beamlink-terminal-daemon-reap".into())
            .spawn(move || {
                spawn::wait_for_exit(pid);
            });
    }
}

fn owner_only_log(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
}

impl DaemonLauncher for ProcessDaemonLauncher {
    /*
     * 변경 전 정책 - 데몬을 `std::process::Command`(새 프로세스 그룹, 로그 파일은 부모가 열어 넘김)로
     *   띄웠고 책임 분리 속성은 없었다. 번들 host(`--terminal-host`) 로 띄워도 자식이 Host 의
     *   권한 책임을 이어받았다(README S1 마무리 ④).
     * 변경 후 정책 - Swift `ProcessSpawner.spawn` 과 같은 posix_spawn 속성·파일 동작으로 띄우고,
     *   `disclaim_responsibility` 가 켜진 launcher(번들 host 갈래)만 `responsibility_spawnattrs_setdisclaim`
     *   를 부른다(심볼이 없으면 부르지 않음). 직접 띄우는 런타임은 끈 채로 같은 속성을 쓴다.
     * 변경 이유 - 번들 안에서 런타임이 BeamLink.app 의 권한 주체로 잡히게 하는 Swift 동작과 같게.
     * 영향 범위 - 데몬 소켓 모드에서 런타임을 새로 띄울 때만. 자식(stdio) 모드·이미 떠 있는
     *   데몬 재접속은 그대로.
     */
    fn launch(
        &self,
        state_directory: &Path,
        socket_path: &Path,
    ) -> Result<Box<dyn LaunchedDaemon>, RuntimeError> {
        spawn::spawn(
            &self.program,
            &self.arguments(state_directory, socket_path),
            &self.spawn_plan(state_directory),
        )
        .map(|pid| Box::new(SpawnedDaemon(pid)) as Box<dyn LaunchedDaemon>)
        .map_err(|error| {
            RuntimeError::Ipc(format!("could not start the terminal runtime: {error}"))
        })
    }
}

struct SocketCloser(UnixStream);

impl LinkCloser for SocketCloser {
    fn close(&self) {
        let _ = self.0.shutdown(std::net::Shutdown::Both);
    }
}

fn connect_socket(path: &Path) -> Option<UnixStream> {
    UnixStream::connect(path).ok()
}

fn wait_for_socket(path: &Path, budget: Duration, interval: Duration) -> Option<UnixStream> {
    let deadline = Instant::now() + budget;
    loop {
        if let Some(stream) = connect_socket(path) {
            return Some(stream);
        }
        if Instant::now() >= deadline {
            return None;
        }
        thread::sleep(interval);
    }
}

/// 상태 폴더별 시작 잠금 — 두 번째 런타임이 같은 소켓 경로를 두고 다투지 않게.
struct LaunchLock(File);

impl LaunchLock {
    fn acquire(state_directory: &Path) -> Result<Self, RuntimeError> {
        let path = state_directory.join("runtime-launch.lock");
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&path)
            .map_err(|error| {
                RuntimeError::Ipc(format!("cannot open {} ({error})", path.display()))
            })?;
        file.lock().map_err(|error| {
            RuntimeError::Ipc(format!("cannot lock {} ({error})", path.display()))
        })?;
        Ok(Self(file))
    }
}

impl Drop for LaunchLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// 데몬 소켓 링크(Swift `startAgentTransportLocked`).
pub struct DaemonSocketConnector {
    pub state_directory: PathBuf,
    pub socket_path: PathBuf,
    pub socket_timeout: Duration,
    pub launcher: Box<dyn DaemonLauncher>,
    /// 옛 launchd 에이전트 처리기. 실사용 상태 폴더일 때만 넣는다([`legacy_agent_for`]).
    pub legacy_agent: Option<Arc<dyn LegacyLaunchAgent>>,
}

impl DaemonSocketConnector {
    /// 살아 있는 옛 데몬은 스스로 끝날 때까지 계속 쓰고, plist 만 지워 다음 로그인부터 뜨지
    /// 않게 한다(Swift `retireLegacyPlistIfPresent`).
    fn retire_legacy_plist(&self) {
        if let Some(agent) = &self.legacy_agent
            && agent.plist_exists()
        {
            agent.remove_plist();
        }
    }

    fn link(stream: UnixStream) -> Result<RuntimeConnection, RuntimeError> {
        let clone = |stream: &UnixStream| {
            stream
                .try_clone()
                .map_err(|error| RuntimeError::Ipc(format!("runtime socket: {error}")))
        };
        let reader = clone(&stream)?;
        let closer = clone(&stream)?;
        Ok(RuntimeConnection {
            reader: Box::new(reader),
            writer: Box::new(stream),
            kind: LinkKind::Daemon,
            closer: Some(Box::new(SocketCloser(closer))),
            process: None,
        })
    }
}

impl RuntimeConnector for DaemonSocketConnector {
    fn name(&self) -> &'static str {
        "daemon"
    }

    /*
     * 변경 전 정책 - 옛 launchd 에이전트(`com.getbeamlink.terminal`, 구버전 설치본)를 전혀 보지
     *   않았다. 소켓에 답이 없으면 0.5초만 기다리고 바로 새 데몬을 띄웠고, 옛 plist 는 남았다.
     * 변경 후 정책 - Swift `TerminalAgent.connectAfterEnsuringRunning` 처럼 `legacy_agent` 가 있을
     *   때(실사용 상태 폴더일 때만 넣는다)만: 소켓에 바로 붙으면 plist 만 지운다(살아 있는
     *   데몬은 재사용). 답이 없고 launchd 가 에이전트를 알면 느린 시동일 수 있어 5초 기다리고,
     *   그래도 없으면 bootout 한 뒤 plist 를 지우고 새로 띄운다. 에이전트가 없으면 종전처럼
     *   0.5초 뒤 새로 띄우되 남은 plist 는 지운다. 다른 상태 폴더(시험·개발)는 손대지 않는다.
     * 변경 이유 - 옛 launchd 에이전트 정리 로직(살아 있으면 재사용, plist 만 삭제) 유지.
     * 영향 범위 - 실사용 상태 폴더의 데몬 소켓 연결 경로만. `~/Library/LaunchAgents` 의 옛 plist
     *   하나와 launchd `gui/<uid>/com.getbeamlink.terminal` 작업에만 닿는다.
     */
    fn connect(&self) -> Result<RuntimeConnection, RuntimeError> {
        let socket = &self.socket_path;
        let length = socket.as_os_str().len();
        if length > MAX_SOCKET_PATH_BYTES {
            return Err(RuntimeError::Ipc(format!(
                "terminal socket path is too long ({length} bytes, limit {MAX_SOCKET_PATH_BYTES}): {}",
                socket.display()
            )));
        }
        std::fs::create_dir_all(&self.state_directory)
            .map_err(|error| RuntimeError::Ipc(format!("state dir: {error}")))?;
        if let Some(stream) = connect_socket(socket) {
            self.retire_legacy_plist();
            return Self::link(stream);
        }
        let _lock = LaunchLock::acquire(&self.state_directory)?;
        let legacy = self
            .legacy_agent
            .as_ref()
            .is_some_and(|agent| agent.is_bootstrapped());
        // 옛 에이전트가 올라와 있으면 느린 시동일 수 있어 5초, 아니면 다른 시작자가 막 띄운
        // 경우만 짧게 확인한다.
        let budget = Duration::from_millis(if legacy { 5_000 } else { 500 });
        if let Some(stream) = wait_for_socket(socket, budget, Duration::from_millis(150)) {
            if legacy {
                self.retire_legacy_plist();
            }
            return Self::link(stream);
        }
        if let Some(agent) = &self.legacy_agent {
            if legacy {
                // 올라와 있는데 답이 없다: 멈췄거나 죽었다.
                agent.bootout_and_wait();
            }
            agent.remove_plist();
        }
        // 죽은 데몬이 남긴 소켓 파일은 런타임이 다시 bind 한다.
        let mut daemon = self.launcher.launch(&self.state_directory, socket)?;
        let deadline = Instant::now() + self.socket_timeout;
        loop {
            if let Some(stream) = connect_socket(socket) {
                daemon.reap_in_background();
                return Self::link(stream);
            }
            if let Some(status) = daemon.exit_code_if_exited() {
                return Err(RuntimeError::Ipc(format!(
                    "terminal runtime exited during start (status {status}); see {}",
                    ProcessDaemonLauncher::log_path(&self.state_directory).display()
                )));
            }
            if Instant::now() >= deadline {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        daemon.reap_in_background();
        Err(RuntimeError::Ipc(format!(
            "terminal runtime did not serve its socket within {}s",
            self.socket_timeout.as_secs()
        )))
    }
}

/*
 * 변경 전 정책 - 런타임 데몬은 Host 가 폰의 터미널 요청을 받을 때(`DaemonSocketConnector`)만 띄웠다.
 *   Mac 워크스페이스는 gui.sock 에 붙기만 하고, 못 붙으면 3초마다 다시 시도할 뿐이었다.
 * 변경 후 정책 - 워크스페이스가 gui.sock 에 못 붙으면 이 함수로 데몬을 띄운다. 살아 있는지는
 *   gui.sock(여러 클라이언트 허용)으로만 본다 — runtime.sock 은 Host 단일 연결이라 붙는 순간 Host 를
 *   밀어낸다. 시작은 Host 와 같은 `runtime-launch.lock`·launcher 를 쓰고, 소켓을 연 데몬은 놓아 준다.
 *   런타임은 runtime.sock 을 먼저 bind 하므로 gui.sock 이 답하면 Host 도 바로 붙을 수 있다.
 * 변경 이유 - 재부팅 등으로 런타임이 꺼진 뒤 폰 없이 워크스페이스를 열면 터미널이 전혀 열리지
 *   않았다(2026-12-10, 예전 판 워크스페이스의 런타임 자동 시작이 포팅에서 빠진 회귀).
 * 영향 범위 - 데몬이 없을 때만 새 데몬을 띄운다. 떠 있으면 gui.sock 연결 확인 한 번뿐. 옛 launchd
 *   에이전트 처리는 하지 않는다(Host 연결 경로가 맡는다).
 */
/// gui.sock 이 답하지 않으면 데몬을 띄우고 gui.sock 이 열릴 때까지 `timeout` 만큼 기다린다.
/// runtime.sock 에는 붙지 않는다.
pub fn ensure_daemon_serving_gui(
    state_directory: &Path,
    launcher: &dyn DaemonLauncher,
    timeout: Duration,
) -> Result<(), RuntimeError> {
    let gui = state_directory.join(GUI_SOCKET_NAME);
    let socket = runtime_socket_path(state_directory);
    let length = socket.as_os_str().len();
    if length > MAX_SOCKET_PATH_BYTES {
        return Err(RuntimeError::Ipc(format!(
            "terminal socket path is too long ({length} bytes, limit {MAX_SOCKET_PATH_BYTES}): {}",
            socket.display()
        )));
    }
    if connect_socket(&gui).is_some() {
        return Ok(());
    }
    std::fs::create_dir_all(state_directory)
        .map_err(|error| RuntimeError::Ipc(format!("state dir: {error}")))?;
    let _lock = LaunchLock::acquire(state_directory)?;
    // 잠금을 기다리는 사이 다른 시작자(Host·다른 창)가 막 띄웠을 수 있다.
    if wait_for_socket(&gui, Duration::from_millis(500), Duration::from_millis(150)).is_some() {
        return Ok(());
    }
    let mut daemon = launcher.launch(state_directory, &socket)?;
    let deadline = Instant::now() + timeout;
    loop {
        if connect_socket(&gui).is_some() {
            daemon.reap_in_background();
            return Ok(());
        }
        if let Some(status) = daemon.exit_code_if_exited() {
            return Err(RuntimeError::Ipc(format!(
                "terminal runtime exited during start (status {status}); see {}",
                ProcessDaemonLauncher::log_path(state_directory).display()
            )));
        }
        if Instant::now() >= deadline {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    daemon.reap_in_background();
    Err(RuntimeError::Ipc(format!(
        "terminal runtime did not serve {GUI_SOCKET_NAME} within {}s",
        timeout.as_secs()
    )))
}

struct ChildRuntime(Child);

impl RuntimeProcess for ChildRuntime {
    fn try_wait(&mut self) -> Option<i32> {
        self.0.try_wait().ok().flatten().map(exit_code)
    }

    fn terminate(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
        }
    }
}

/// 자식 프로세스 링크(BLT1 stdio). stderr 는 `terminal-runtime-stderr.log`.
pub struct ChildProcessConnector {
    pub state_directory: PathBuf,
    pub binary: RuntimeBinarySearch,
}

impl RuntimeConnector for ChildProcessConnector {
    fn name(&self) -> &'static str {
        "child process"
    }

    fn connect(&self) -> Result<RuntimeConnection, RuntimeError> {
        let binary = self.binary.resolve()?;
        std::fs::create_dir_all(&self.state_directory)
            .map_err(|error| RuntimeError::Ipc(format!("state dir: {error}")))?;
        let stderr = owner_only_log(&self.state_directory.join("terminal-runtime-stderr.log"))
            .map(Stdio::from)
            .unwrap_or_else(|_| Stdio::null());
        let mut child = Command::new(&binary)
            .args(child_arguments(std::process::id(), &self.state_directory))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(stderr)
            .spawn()
            .map_err(|error| {
                RuntimeError::Ipc(format!("could not start {}: {error}", binary.display()))
            })?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            return Err(RuntimeError::Ipc("runtime stdio unavailable".to_string()));
        };
        Ok(RuntimeConnection {
            reader: Box::new(stdout),
            writer: Box::new(stdin),
            kind: LinkKind::Child,
            closer: None,
            process: Some(Box::new(ChildRuntime(child))),
        })
    }
}
