//! 옛 launchd 에이전트 처리(Swift `TerminalRuntimeHostTests.testLegacyAgentIsOnlyManagedForTheProductionStateDirectory`
//! + `TerminalAgent.connectAfterEnsuringRunning` 의 옛 에이전트 갈래).
//!
//! 안전: launchctl·`~/Library/LaunchAgents` 는 가짜 에이전트로 바꾼다. 판정 함수는 경로만 비교하고,
//! 연결 시험은 임시 폴더 Unix 소켓의 가짜 런타임에만 붙는다.

mod terminal_support;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use beamlink_host::terminal::{
    DaemonSocketConnector, LEGACY_AGENT_LABEL, LegacyLaunchAgent, RuntimeConnector, RuntimeStop,
    default_state_directory, legacy_agent_for, legacy_agent_plist, manages_legacy_agent,
    request_runtime_shutdown, stop_runtime,
};
use terminal_support::{FakeLauncher, FakeRuntime, ShortTempDir, lock};

/// Swift `testLegacyAgentIsOnlyManagedForTheProductionStateDirectory`: 실사용 상태 폴더만 맡고,
/// 다른 폴더(시험·개발)는 맡지 않는다.
#[test]
fn legacy_agent_is_only_managed_for_the_production_state_directory() {
    let home = Path::new("/Users/demo");
    let production = default_state_directory(home);
    assert!(manages_legacy_agent(&production, home));
    // Swift `standardizedFileURL` 처럼 끝 `/`·`.`·`..` 는 같은 폴더로 본다.
    assert!(manages_legacy_agent(
        Path::new("/Users/demo/Library/Application Support/BeamLink/terminal/"),
        home
    ));
    assert!(manages_legacy_agent(
        Path::new("/Users/demo/Library/./Application Support/BeamLink/x/../terminal"),
        home
    ));
    let root = ShortTempDir::new("legacy-root");
    assert!(!manages_legacy_agent(root.path(), home));
    assert!(!manages_legacy_agent(
        Path::new("/Users/demo/Library/Application Support/BeamLink"),
        home
    ));
    assert!(!manages_legacy_agent(
        &default_state_directory(Path::new("/Users/other")),
        home
    ));

    // 처리기는 실사용 폴더일 때만 생긴다(만들기만 해서는 아무것도 부르지 않는다).
    assert!(legacy_agent_for(root.path(), home, None).is_none());
    assert!(legacy_agent_for(&production, home, None).is_some());
    assert_eq!(
        legacy_agent_plist(home),
        PathBuf::from("/Users/demo/Library/LaunchAgents/com.getbeamlink.terminal.plist")
    );
    assert_eq!(LEGACY_AGENT_LABEL, "com.getbeamlink.terminal");
}

/// launchctl·plist 대신 부른 순서만 기록한다.
#[derive(Default)]
struct FakeAgent {
    bootstrapped: bool,
    plist: Mutex<bool>,
    calls: Mutex<Vec<&'static str>>,
}

impl FakeAgent {
    fn new(bootstrapped: bool, plist: bool) -> Arc<Self> {
        Arc::new(Self {
            bootstrapped,
            plist: Mutex::new(plist),
            calls: Mutex::default(),
        })
    }

    fn calls(&self) -> Vec<&'static str> {
        lock(&self.calls).clone()
    }

    fn plist_left(&self) -> bool {
        *lock(&self.plist)
    }
}

impl LegacyLaunchAgent for FakeAgent {
    fn plist_exists(&self) -> bool {
        lock(&self.calls).push("plist_exists");
        *lock(&self.plist)
    }

    fn remove_plist(&self) {
        lock(&self.calls).push("remove_plist");
        *lock(&self.plist) = false;
    }

    fn is_bootstrapped(&self) -> bool {
        lock(&self.calls).push("is_bootstrapped");
        self.bootstrapped
    }

    fn bootout_and_wait(&self) {
        lock(&self.calls).push("bootout");
    }
}

fn connector(
    dir: &ShortTempDir,
    launcher: FakeLauncher,
    agent: Option<Arc<FakeAgent>>,
) -> DaemonSocketConnector {
    DaemonSocketConnector {
        state_directory: dir.path().to_path_buf(),
        socket_path: dir.socket(),
        socket_timeout: Duration::from_secs(5),
        launcher: Box::new(launcher),
        legacy_agent: agent.map(|agent| agent as Arc<dyn LegacyLaunchAgent>),
    }
}

/// 살아서 답하는 옛 데몬은 그대로 쓰고 plist 만 지운다(launchd 는 건드리지 않음).
#[test]
fn a_live_legacy_daemon_is_reused_and_only_its_plist_is_retired() {
    let dir = ShortTempDir::new("legacy-live");
    FakeRuntime::new().listen(&dir.socket());
    let agent = FakeAgent::new(true, true);
    let launcher = FakeLauncher::default();
    let link = connector(&dir, launcher.clone(), Some(agent.clone())).connect();
    assert!(link.is_ok());
    assert_eq!(agent.calls(), ["plist_exists", "remove_plist"]);
    assert!(!agent.plist_left());
    assert!(lock(&launcher.launches).is_empty(), "no new daemon");
}

/// 올라와 있지만 늦게 답하는 옛 데몬은 5초 안이면 기다려 재사용한다(bootout 없음).
#[test]
fn a_slow_loaded_legacy_daemon_is_awaited_instead_of_booted_out() {
    let dir = ShortTempDir::new("legacy-slow");
    let socket = dir.socket();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(1_500));
        FakeRuntime::new().listen(&socket);
    });
    let agent = FakeAgent::new(true, true);
    let launcher = FakeLauncher::default();
    let link = connector(&dir, launcher.clone(), Some(agent.clone())).connect();
    assert!(link.is_ok());
    assert_eq!(
        agent.calls(),
        ["is_bootstrapped", "plist_exists", "remove_plist"]
    );
    assert!(lock(&launcher.launches).is_empty(), "no new daemon");
}

/// 올라와 있는데 5초 동안 답이 없으면 bootout·plist 삭제 뒤 새 데몬을 띄운다.
#[test]
fn a_wedged_legacy_agent_is_booted_out_before_a_fresh_start() {
    let dir = ShortTempDir::new("legacy-wedged");
    let agent = FakeAgent::new(true, true);
    let launcher = FakeLauncher::default();
    let started = Instant::now();
    let link = connector(&dir, launcher.clone(), Some(agent.clone())).connect();
    assert!(link.is_ok());
    assert!(
        started.elapsed() >= Duration::from_millis(4_500),
        "waited ~5s"
    );
    assert_eq!(
        agent.calls(),
        ["is_bootstrapped", "bootout", "remove_plist"]
    );
    assert!(!agent.plist_left());
    assert_eq!(lock(&launcher.launches).len(), 1);
}

/// launchd 가 모르는 옛 plist 는 0.5초만 보고 새로 띄우며 지운다.
#[test]
fn a_stale_plist_without_a_loaded_agent_is_removed_on_a_fresh_start() {
    let dir = ShortTempDir::new("legacy-stale");
    let agent = FakeAgent::new(false, true);
    let launcher = FakeLauncher::default();
    let started = Instant::now();
    let link = connector(&dir, launcher.clone(), Some(agent.clone())).connect();
    assert!(link.is_ok());
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "no 5s legacy wait"
    );
    assert_eq!(agent.calls(), ["is_bootstrapped", "remove_plist"]);
    assert_eq!(lock(&launcher.launches).len(), 1);
}

/// Swift `TerminalAgent.stopRuntime`: 옛 에이전트가 올라와 있으면 bootout(기다리지 않음) + plist
/// 삭제만 하고 소켓 종료 요청은 보내지 않는다. 그렇지 않으면 런타임 소켓에 종료를 요청한다.
#[test]
fn quit_retires_a_loaded_legacy_agent_instead_of_asking_the_daemon() {
    let dir = ShortTempDir::new("legacy-quit");
    let agent = FakeAgent::new(true, true);
    let mut asked = Vec::new();
    let stop = stop_runtime(
        dir.path(),
        Some(&*agent as &dyn LegacyLaunchAgent),
        |socket| asked.push(socket.to_path_buf()),
    );
    assert_eq!(stop, RuntimeStop::LegacyAgentRetired);
    assert_eq!(
        agent.calls(),
        ["is_bootstrapped", "bootout", "remove_plist"]
    );
    assert!(!agent.plist_left());
    assert!(asked.is_empty());

    // 에이전트가 내려가 있으면 plist 는 두고(다음 연결이 치운다) 소켓에 요청한다.
    let agent = FakeAgent::new(false, true);
    let stop = stop_runtime(
        dir.path(),
        Some(&*agent as &dyn LegacyLaunchAgent),
        |socket| asked.push(socket.to_path_buf()),
    );
    assert_eq!(stop, RuntimeStop::ShutdownRequested);
    assert_eq!(agent.calls(), ["is_bootstrapped"]);
    assert_eq!(asked, [dir.socket()]);

    // 처리기가 없는 폴더(시험·개발)는 에이전트를 묻지도 않는다.
    asked.clear();
    let stop = stop_runtime(dir.path(), None, |socket| asked.push(socket.to_path_buf()));
    assert_eq!(stop, RuntimeStop::ShutdownRequested);
    assert_eq!(asked, [dir.socket()]);
}

/// 실제 요청: 임시 폴더 가짜 런타임에 `runtime.shutdown` 이 닿는다. 소켓이 없으면 조용히 끝난다.
#[test]
fn quit_shutdown_request_reaches_the_runtime_socket() {
    let dir = ShortTempDir::new("legacy-quit-sock");
    request_runtime_shutdown(&dir.socket());
    let runtime = FakeRuntime::new();
    runtime.listen(&dir.socket());
    request_runtime_shutdown(&dir.socket());
    assert!(terminal_support::wait_for(Duration::from_secs(5), || {
        runtime.commands().contains(&"runtime.shutdown".to_string())
    }));
}

/// 처리기가 없는 폴더(시험·개발)는 옛 에이전트 경로를 전혀 타지 않는다 — 종전 흐름 그대로.
#[test]
fn other_state_directories_never_touch_the_legacy_agent() {
    let dir = ShortTempDir::new("legacy-none");
    let launcher = FakeLauncher::default();
    let link = connector(&dir, launcher.clone(), None).connect();
    assert!(link.is_ok());
    assert_eq!(lock(&launcher.launches).len(), 1);
}
