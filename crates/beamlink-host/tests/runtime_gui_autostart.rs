//! 워크스페이스용 런타임 자동 시작(`ensure_daemon_serving_gui`).
//!
//! 안전: 임시 폴더의 Unix 소켓과 가짜 launcher 만 쓴다. 실제 런타임은 띄우지 않는다.

mod terminal_support;

use std::os::unix::net::UnixListener;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use beamlink_host::terminal::{
    DaemonLauncher, GUI_SOCKET_NAME, LaunchedDaemon, RUNTIME_SOCKET_NAME, RuntimeError,
    ensure_daemon_serving_gui,
};
use terminal_support::{ShortTempDir, lock};

/// 런타임처럼 runtime.sock → gui.sock 순서로 bind 한다(`dies_with` 면 띄우자마자 죽는다).
#[derive(Clone, Default)]
struct GuiLauncher {
    launches: Arc<Mutex<Vec<String>>>,
    listeners: Arc<Mutex<Vec<UnixListener>>>,
    dies_with: Option<i32>,
}

struct Daemon(Option<i32>);

impl LaunchedDaemon for Daemon {
    fn exit_code_if_exited(&mut self) -> Option<i32> {
        self.0
    }

    fn reap_in_background(self: Box<Self>) {}
}

impl DaemonLauncher for GuiLauncher {
    fn launch(
        &self,
        state_directory: &Path,
        socket_path: &Path,
    ) -> Result<Box<dyn LaunchedDaemon>, RuntimeError> {
        lock(&self.launches).push(socket_path.display().to_string());
        if self.dies_with.is_some() {
            return Ok(Box::new(Daemon(self.dies_with)));
        }
        let runtime = UnixListener::bind(socket_path).expect("bind runtime.sock");
        runtime.set_nonblocking(true).expect("nonblocking");
        let gui = UnixListener::bind(state_directory.join(GUI_SOCKET_NAME)).expect("bind gui");
        lock(&self.listeners).extend([runtime, gui]);
        Ok(Box::new(Daemon(None)))
    }
}

#[test]
fn a_serving_runtime_is_left_alone() {
    let dir = ShortTempDir::new("gui-live");
    let _gui = UnixListener::bind(dir.path().join(GUI_SOCKET_NAME)).expect("bind gui");
    let launcher = GuiLauncher::default();
    ensure_daemon_serving_gui(dir.path(), &launcher, Duration::from_secs(5)).expect("ok");
    assert!(lock(&launcher.launches).is_empty(), "no new daemon");
}

#[test]
fn a_missing_runtime_is_started_without_touching_the_host_socket() {
    let dir = ShortTempDir::new("gui-start");
    let launcher = GuiLauncher::default();
    ensure_daemon_serving_gui(dir.path(), &launcher, Duration::from_secs(5)).expect("ok");
    let launches = lock(&launcher.launches).clone();
    assert_eq!(launches.len(), 1);
    assert!(launches[0].ends_with(RUNTIME_SOCKET_NAME));
    // runtime.sock(Host 단일 연결)에는 아무도 붙지 않았다.
    let listeners = lock(&launcher.listeners);
    assert!(listeners[0].accept().is_err(), "runtime.sock untouched");
    drop(listeners);
    // 다시 불러도 이미 떠 있으니 또 띄우지 않는다.
    ensure_daemon_serving_gui(dir.path(), &launcher, Duration::from_secs(5)).expect("ok");
    assert_eq!(lock(&launcher.launches).len(), 1);
}

/// 실제 런타임 바이너리로 임시 폴더에서 띄워 본다(`#[ignore]`). 실행:
/// `BEAMLINK_TEST_RUNTIME=$PWD/terminal/runtime/target/release/beamlink-terminal-runtime \
///   cargo test -p beamlink-host --test runtime_gui_autostart -- --ignored`
#[test]
#[ignore]
fn e2e_the_real_runtime_starts_and_serves_both_sockets() {
    let Some(binary) = std::env::var_os("BEAMLINK_TEST_RUNTIME").map(std::path::PathBuf::from)
    else {
        eprintln!("SKIP: set BEAMLINK_TEST_RUNTIME to a built beamlink-terminal-runtime");
        return;
    };
    let dir = ShortTempDir::new("gui-e2e");
    let launcher = beamlink_host::terminal::ProcessDaemonLauncher {
        program: binary,
        leading_arguments: Vec::new(),
        disclaim_responsibility: false,
    };
    ensure_daemon_serving_gui(dir.path(), &launcher, Duration::from_secs(20)).expect("started");
    let socket = beamlink_host::terminal::runtime_socket_path(dir.path());
    assert!(std::os::unix::net::UnixStream::connect(dir.path().join(GUI_SOCKET_NAME)).is_ok());
    assert!(socket.exists(), "runtime.sock bound for the Host");
    // 두 번째 호출은 떠 있는 데몬을 그대로 쓴다.
    ensure_daemon_serving_gui(dir.path(), &launcher, Duration::from_secs(20)).expect("reused");
    beamlink_host::terminal::request_runtime_shutdown(&socket);
}

#[test]
fn a_runtime_dying_during_start_is_reported() {
    let dir = ShortTempDir::new("gui-dies");
    let launcher = GuiLauncher {
        dies_with: Some(3),
        ..GuiLauncher::default()
    };
    let error = ensure_daemon_serving_gui(dir.path(), &launcher, Duration::from_secs(5))
        .expect_err("start failed");
    assert!(error.to_string().contains("status 3"), "{error}");
}
