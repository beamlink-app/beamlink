//! 실제 터미널 런타임 상대 E2E(`#[ignore]`) — Swift `TerminalAgentE2ETests`·`TerminalRuntimeSupervisorTests`
//! 의 실제 런타임 시험 5건을 Rust Host 경로(데몬 연결·감독·자식 모드)로 옮겼다.
//!
//! 실행: `BEAMLINK_TEST_RUNTIME=$PWD/terminal/runtime/target/release/beamlink-terminal-runtime \
//!   cargo test -p beamlink-host --test runtime_e2e -- --ignored`. 환경 변수가 없거나 파일이 없으면
//! 건너뛴다(SKIP 한 줄).
//!
//! 안전: 상태 폴더·소켓·HOME 은 전부 시험이 만든 임시 폴더다. 런타임은 `env HOME=<임시> ZDOTDIR=<임시>`
//! 로 띄워 셸 rc 영향을 없앤다. 실사용 런타임(`~/Library/Application Support/BeamLink/terminal`)·
//! 그 소켓·launchd 는 건드리지 않는다(옛 에이전트 처리기는 넣지 않는다). 띄운 데몬은 끝에
//! `runtime.shutdown` 으로 멈춘다.

mod terminal_support;

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use beamlink_host::terminal::{
    ChildProcessConnector, DaemonSocketConnector, ProcessDaemonLauncher, RuntimeBinarySearch,
    RuntimeConnector, RuntimeError, RuntimeEvent, RuntimeSupervisor, legacy_agent_for,
    runtime_socket_path,
};
use beamlink_protocol::Json;
use blt_ipc::{FrameDecoder, MessageType, TYPE_CONTROL_JSON, encode_message};
use terminal_support::{ShortTempDir, quiet_diagnostics, wait_for};

const RUNTIME_ENV: &str = "BEAMLINK_TEST_RUNTIME";

fn runtime_binary(test: &str) -> Option<PathBuf> {
    let path = std::env::var_os(RUNTIME_ENV).map(PathBuf::from);
    match path {
        Some(path) if path.is_file() => Some(path),
        _ => {
            eprintln!("SKIP {test}: set {RUNTIME_ENV} to a built beamlink-terminal-runtime");
            None
        }
    }
}

fn s(value: &str) -> Json {
    Json::String(value.to_string())
}

fn n(value: i64) -> Json {
    Json::Number(value.to_string())
}

fn fields(pairs: &[(&str, Json)]) -> Vec<(String, Json)> {
    pairs
        .iter()
        .map(|(key, value)| (key.to_string(), value.clone()))
        .collect()
}

/// 격리 폴더 하나: 상태 폴더(소켓 포함)와 그 안의 빈 HOME.
struct Isolated {
    dir: ShortTempDir,
    binary: PathBuf,
}

impl Isolated {
    fn new(label: &str, binary: PathBuf) -> Self {
        let dir = ShortTempDir::new(label);
        std::fs::create_dir_all(dir.path().join("home")).unwrap();
        Self { dir, binary }
    }

    fn state(&self) -> PathBuf {
        self.dir.path().to_path_buf()
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    fn socket(&self) -> PathBuf {
        runtime_socket_path(self.dir.path())
    }

    fn env_prefix(&self) -> Vec<String> {
        vec![
            format!("HOME={}", self.home().display()),
            format!("ZDOTDIR={}", self.home().display()),
        ]
    }

    /// Host 데몬 경로 그대로(posix_spawn 분리 실행) — 실행 파일만 `env` 로 감싼다.
    fn daemon_connector(&self) -> DaemonSocketConnector {
        let mut leading = self.env_prefix();
        leading.push(self.binary.display().to_string());
        DaemonSocketConnector {
            state_directory: self.state(),
            socket_path: self.socket(),
            socket_timeout: Duration::from_secs(60),
            launcher: Box::new(ProcessDaemonLauncher {
                program: PathBuf::from("/usr/bin/env"),
                leading_arguments: leading,
                disclaim_responsibility: false,
            }),
            legacy_agent: None,
        }
    }

    /// 자식(stdio) 모드: 명시 바이너리 자리에 HOME 을 바꿔 런타임을 exec 하는 스크립트를 둔다.
    fn child_connector(&self) -> ChildProcessConnector {
        let script = self.dir.path().join("runtime.sh");
        let env = self.env_prefix().join(" ");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nexec /usr/bin/env {env} '{}' \"$@\"\n",
                self.binary.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        ChildProcessConnector {
            state_directory: self.state(),
            binary: RuntimeBinarySearch {
                configured: Some(script),
                ..RuntimeBinarySearch::default()
            },
        }
    }
}

/// 끝(실패 포함)에 이 시험이 띄운 데몬에 `runtime.shutdown` 을 보내고 소켓이 닫힐 때까지 본다.
struct DaemonGuard(PathBuf);

impl DaemonGuard {
    fn shutdown(&self) -> bool {
        if let Ok(mut stream) = UnixStream::connect(&self.0) {
            let frame = encode_message(TYPE_CONTROL_JSON, br#"{"id":1,"type":"runtime.shutdown"}"#)
                .unwrap();
            let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
            let _ = stream.write_all(&frame);
            let _ = stream.read(&mut [0u8; 512]);
        }
        wait_for(Duration::from_secs(10), || {
            UnixStream::connect(&self.0).is_err()
        })
    }
}

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn terminal_id(created: &Json) -> String {
    created
        .get("terminal")
        .and_then(|terminal| terminal.get("terminalId"))
        .and_then(Json::as_str)
        .unwrap_or_default()
        .to_string()
}

fn create(supervisor: &RuntimeSupervisor, cwd: &Path, label: &str) -> String {
    let created = supervisor
        .request(
            "terminal.create",
            &fields(&[
                ("cwd", s(&cwd.display().to_string())),
                ("label", s(label)),
                ("cols", n(80)),
                ("rows", n(24)),
            ]),
        )
        .unwrap();
    let id = terminal_id(&created);
    assert!(
        !id.is_empty(),
        "terminal.create should return the new terminal: {created:?}"
    );
    id
}

/// Swift `TerminalAgentE2ETests.testDaemonStartConnectAndStop`: Host 데몬 경로로 띄운 런타임이
/// 0600 소켓을 열고, BLT1 `terminal.list` 에 답하고, `runtime.shutdown` 뒤 소켓을 닫는다.
/// 이 상태 폴더는 옛 launchd 에이전트를 맡지 않는다.
#[test]
#[ignore = "실제 런타임 — BEAMLINK_TEST_RUNTIME 필요"]
fn daemon_start_connect_and_stop() {
    let Some(binary) = runtime_binary("daemon_start_connect_and_stop") else {
        return;
    };
    let rig = Isolated::new("e2e-daemon", binary);
    let guard = DaemonGuard(rig.socket());
    let real_home = std::env::home_dir().unwrap_or_default();
    assert!(legacy_agent_for(&rig.state(), &real_home, None).is_none());

    let link = rig.daemon_connector().connect().expect("daemon link");
    let mode = std::fs::metadata(rig.socket())
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600, "socket must be owner-only");

    let mut writer = link.writer;
    let mut reader = link.reader;
    writer
        .write_all(
            &encode_message(TYPE_CONTROL_JSON, br#"{"id":1,"type":"terminal.list"}"#).unwrap(),
        )
        .unwrap();
    let (sender, answers) = mpsc::channel();
    std::thread::spawn(move || {
        let mut decoder = FrameDecoder::default();
        let mut buffer = [0u8; 4096];
        while let Ok(count) = reader.read(&mut buffer) {
            if count == 0 {
                return;
            }
            for message in decoder.feed(&buffer[..count]).unwrap_or_default() {
                if message.message_type == MessageType::ControlJson
                    && sender.send(message.payload).is_err()
                {
                    return;
                }
            }
        }
    });
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut answered = false;
    while !answered {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let Ok(payload) = answers.recv_timeout(remaining) else {
            break;
        };
        let reply = beamlink_protocol::parse_json(&payload).unwrap();
        answered = reply.get("id").and_then(Json::integer) == Some(1)
            && reply.get("ok") == Some(&Json::Bool(true));
    }
    assert!(
        answered,
        "runtime should answer terminal.list over the daemon socket"
    );
    if let Some(closer) = link.closer {
        closer.close();
    }
    assert!(guard.shutdown(), "runtime.shutdown should stop the daemon");
}

/// Swift `testSupervisorDaemonModeStartAndStopKeepsSessions`: 감독이 데몬 모드로 붙고, stop 은
/// 링크만 끊어 다시 붙으면 세션이 남아 있다.
#[test]
#[ignore = "실제 런타임 — BEAMLINK_TEST_RUNTIME 필요"]
fn supervisor_daemon_mode_start_and_stop_keeps_sessions() {
    let Some(binary) = runtime_binary("supervisor_daemon_mode_start_and_stop_keeps_sessions")
    else {
        return;
    };
    let rig = Isolated::new("e2e-keep", binary);
    let _guard = DaemonGuard(rig.socket());
    let supervisor = RuntimeSupervisor::new(
        vec![Box::new(rig.daemon_connector()) as Box<dyn RuntimeConnector>],
        Duration::from_secs(20),
        quiet_diagnostics(),
    );
    supervisor.start().unwrap();
    assert!(supervisor.is_running());
    let id = create(&supervisor, &rig.home(), "daemon-smoke");

    let modes = supervisor
        .request("terminal.modes", &fields(&[("terminalId", s(&id))]))
        .unwrap();
    assert_eq!(modes.get("mouseReporting"), Some(&Json::Bool(false)));
    let tap = supervisor
        .request(
            "terminal.touch_tap",
            &fields(&[("terminalId", s(&id)), ("col", n(1)), ("row", n(1))]),
        )
        .unwrap();
    assert_eq!(tap.get("delivered"), Some(&Json::Bool(false)));
    assert_eq!(
        tap.get("reason").and_then(Json::as_str),
        Some("no_mouse_reporting")
    );

    supervisor.stop();
    assert!(
        wait_for(Duration::from_secs(5), || !supervisor.is_running()),
        "stop should drop the link"
    );

    supervisor.start().unwrap();
    let listed = supervisor.request("terminal.list", &[]).unwrap();
    let ids: Vec<String> = match listed.get("terminals") {
        Some(Json::Array(terminals)) => terminals
            .iter()
            .filter_map(|terminal| terminal.get("terminalId").and_then(Json::as_str))
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    };
    assert!(
        ids.contains(&id),
        "session must survive a link drop: {ids:?}"
    );
    supervisor.stop();
}

/// Swift `TerminalRuntimeSupervisorTests.testLaunchCreateInputFrameCloseAgainstRealRuntime`: 자식
/// 모드 런타임에서 만들기→control attach→입력이 실제로 실행됨(파일 생성)→프레임→닫기→stop 뒤
/// 런타임 종료.
#[test]
#[ignore = "실제 런타임 — BEAMLINK_TEST_RUNTIME 필요"]
fn launch_create_input_frame_close_against_real_runtime() {
    let Some(binary) = runtime_binary("launch_create_input_frame_close_against_real_runtime")
    else {
        return;
    };
    let rig = Isolated::new("e2e-child", binary);
    let supervisor = RuntimeSupervisor::new(
        vec![Box::new(rig.child_connector()) as Box<dyn RuntimeConnector>],
        Duration::from_secs(20),
        quiet_diagnostics(),
    );
    let events = supervisor.take_events().unwrap();
    supervisor.start().unwrap();
    let ready = (0..30).find_map(|_| match events.recv_timeout(Duration::from_secs(1)) {
        Ok(RuntimeEvent::Ready(_)) => Some(()),
        _ => None,
    });
    assert!(ready.is_some(), "runtime.ready was not emitted");

    let id = create(&supervisor, &rig.home(), "xctest");
    supervisor
        .request(
            "terminal.attach",
            &fields(&[
                ("terminalId", s(&id)),
                ("mode", s("control")),
                ("cols", n(80)),
                ("rows", n(24)),
            ]),
        )
        .unwrap();
    // 프롬프트 echo 는 실행 증거가 아니다 — 파일이 생겨야 실행된 것이다.
    let touch = rig.home().join("bl-touch");
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut executed = false;
    while !executed && Instant::now() < deadline {
        supervisor
            .request(
                "terminal.input",
                &fields(&[
                    ("terminalId", s(&id)),
                    ("text", s(&format!("touch '{}'\r", touch.display()))),
                ]),
            )
            .unwrap();
        executed = wait_for(Duration::from_secs(3), || touch.exists());
    }
    assert!(executed, "input never executed in the PTY");
    let frame = (0..20).find_map(|_| match events.recv_timeout(Duration::from_millis(500)) {
        Ok(RuntimeEvent::Frame { .. }) => Some(()),
        _ => None,
    });
    assert!(frame.is_some(), "no frame streamed after input");
    supervisor
        .request("terminal.close", &fields(&[("terminalId", s(&id))]))
        .unwrap();

    supervisor.stop();
    let exited = (0..30).find_map(|_| match events.recv_timeout(Duration::from_millis(500)) {
        Ok(RuntimeEvent::Exited(status)) => Some(status),
        _ => None,
    });
    assert!(exited.is_some(), "runtime did not exit after shutdown");
}

/// Swift `testControllerOwnershipIsEnforced`: 두 번째 non-takeover control attach 는 실제 런타임이
/// `CONTROLLER_BUSY` 로 거절하고, takeover 는 받아들인다.
#[test]
#[ignore = "실제 런타임 — BEAMLINK_TEST_RUNTIME 필요"]
fn controller_ownership_is_enforced() {
    let Some(binary) = runtime_binary("controller_ownership_is_enforced") else {
        return;
    };
    let rig = Isolated::new("e2e-owner", binary);
    let supervisor = RuntimeSupervisor::new(
        vec![Box::new(rig.child_connector()) as Box<dyn RuntimeConnector>],
        Duration::from_secs(20),
        quiet_diagnostics(),
    );
    supervisor.start().unwrap();
    let id = create(&supervisor, &rig.home(), "owner");
    let attach = |takeover: Option<bool>| {
        let mut pairs = vec![("terminalId", s(&id)), ("mode", s("control"))];
        if let Some(takeover) = takeover {
            pairs.push(("takeover", Json::Bool(takeover)));
        }
        supervisor.request("terminal.attach", &fields(&pairs))
    };
    attach(None).unwrap();
    match attach(Some(false)) {
        Err(RuntimeError::Rejected { code, .. }) => assert_eq!(code, "CONTROLLER_BUSY"),
        other => panic!("second non-takeover attach must fail: {other:?}"),
    }
    attach(Some(true)).expect("takeover=true must succeed");
    supervisor.stop();
}

/// Swift `testRuntimeDiesWithParentEvenWhenStdinNeverCloses`: 자식 모드 런타임은 stdin 이 닫히지
/// 않아도 `--parent-pid` 부모가 죽으면 끝난다.
#[test]
#[ignore = "실제 런타임 — BEAMLINK_TEST_RUNTIME 필요"]
fn runtime_dies_with_parent_even_when_stdin_never_closes() {
    let Some(binary) = runtime_binary("runtime_dies_with_parent_even_when_stdin_never_closes")
    else {
        return;
    };
    let rig = Isolated::new("e2e-parent", binary.clone());
    let mut parent = Command::new("/bin/sleep").arg("120").spawn().unwrap();
    let mut runtime = Command::new(&binary)
        .args([
            "--parent-pid".to_string(),
            parent.id().to_string(),
            "--state-dir".to_string(),
            rig.state().display().to_string(),
            "--ipc".to_string(),
            "stdio".to_string(),
        ])
        .env("HOME", rig.home())
        .env("ZDOTDIR", rig.home())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    parent.kill().unwrap();
    parent.wait().unwrap();
    let died = wait_for(Duration::from_secs(10), || {
        matches!(runtime.try_wait(), Ok(Some(_)))
    });
    if !died {
        let _ = runtime.kill();
        let _ = runtime.wait();
    }
    assert!(died, "runtime survived parent death; watchdog failed");
}
