//! 터미널 브리지 경계 시험(W7): 봉투·오류 코드·상한, 이벤트 보관·오류 이벤트, 링크 끊김·
//! 재접속·타임아웃, 데몬 기동 경로, Host 배선(직렬 큐·lazy 기동·기동 실패 응답·다운로드
//! 루트). 런타임은 임시 폴더 Unix 소켓의 가짜만 쓴다.

mod terminal_support;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use beamlink_host::files::{TerminalRootError, TerminalRootResolver};
use beamlink_host::seams::{HostEventSink, TerminalHooks, shared_event_sink};
use beamlink_host::terminal::{
    DaemonSocketConnector, HostToolError, MAX_PENDING_LIFECYCLE_EVENTS, RuntimeBinarySearch,
    RuntimeConnector, RuntimeError, RuntimeEvent, RuntimeSupervisor, TerminalChannel,
    TerminalChannelConfig, TerminalHostTools, error_envelope, event_body, runtime_error_code,
    success_envelope,
};
use beamlink_host::{Clock, HostEvent, SystemClock};
use beamlink_protocol::{ControlMessage, ControlMessageType, Json, parse_json};
use terminal_support::{
    BridgeRig, FailingConnector, FakeLauncher, FakeRuntime, InProcessChildConnector,
    RecordingStreamServer, RecordingTransport, ShortTempDir, error_code, is_ok, lock,
    next_request_id, quiet_diagnostics, socket_connector, terminal_request, wait_for,
};

fn s(value: &str) -> Json {
    Json::String(value.to_string())
}

// MARK: - 봉투(순수)

#[test]
fn envelopes_follow_swift_interpolation() {
    assert_eq!(
        success_envelope(&parse_json(br#"{"a":[1,true,null],"p":"/x"}"#).unwrap()),
        r#"{"ok":true,"data":{"a":[1,true,null],"p":"\/x"}}"#
    );
    // Swift jsonEscaped: \ " \n \r \t 만. code 는 그대로.
    assert_eq!(
        error_envelope("NO_SUCH", "a\"b\\c\nd\re\tf/g"),
        r#"{"ok":false,"error":{"code":"NO_SUCH","message":"a\"b\\c\nd\re\tf/g"}}"#
    );
    assert_eq!(
        runtime_error_code(&RuntimeError::ResponseTimeout {
            command: "terminal.list".into()
        }),
        (
            "API_TIMEOUT".into(),
            "runtime did not answer 'terminal.list'".into()
        )
    );
    assert_eq!(
        runtime_error_code(&RuntimeError::NotRunning),
        (
            "RUNTIME_NOT_RUNNING".into(),
            "terminal runtime is not running".into()
        )
    );
    assert_eq!(
        runtime_error_code(&RuntimeError::Ipc("x".into())).0,
        "RUNTIME_IPC"
    );
    assert_eq!(
        runtime_error_code(&RuntimeError::BinaryNotFound("p".into())).0,
        "RUNTIME_MISSING"
    );
    assert_eq!(
        runtime_error_code(&RuntimeError::AlreadyRunning),
        ("RUNTIME_STATE".into(), "already running".into())
    );
}

#[test]
fn event_body_inserts_type_and_passes_non_objects_through() {
    let body = event_body("agent.status", r#"{"type":"old","terminalId":"t1"}"#);
    let parsed = parse_json(body.as_bytes()).unwrap();
    assert_eq!(parsed.get("type"), Some(&s("agent.status")));
    assert_eq!(parsed.get("terminalId"), Some(&s("t1")));
    assert_eq!(event_body("x", "not json"), "not json");
    assert_eq!(event_body("x", "[1]"), "[1]");
}

// MARK: - 요청 경계

#[test]
fn malformed_payloads_get_invalid_request() {
    let rig = BridgeRig::new("invalid");
    for payload in ["not json", r#"{"x":1}"#, r#"{"type":7}"#, "[1]"] {
        let reply = rig.command(payload);
        assert_eq!(
            error_code(&reply).as_deref(),
            Some("INVALID_REQUEST"),
            "{payload}"
        );
        assert_eq!(
            reply
                .as_ref()
                .and_then(|r| r.get("error"))
                .and_then(|e| e.get("message")),
            Some(&s("terminal_payload must be a JSON object with a type"))
        );
    }
    assert!(
        rig.fake.commands().is_empty(),
        "malformed requests never reach the runtime"
    );
}

#[test]
fn oversized_success_reply_becomes_response_too_large() {
    let rig = BridgeRig::new("big");
    // 옛 시험은 가짜 런타임 전용 명령 `terminal.big` 을 보냈다. 원격 명령 허용 목록(보안 보강)
    // 밖이라 이제 런타임까지 가지 않으므로, 허용된 명령(`terminal.agent_read`)에 큰 답을 붙였다.
    let request_id = rig.send(r#"{"type":"terminal.agent_read"}"#, None);
    let text = {
        rig.reply(request_id);
        rig.transport.response_text(request_id).unwrap()
    };
    // {"ok":true,"data":{"blob":"x…"}} = 18 + 9 + 300000 + 2 + 1
    let size = r#"{"ok":true,"data":{"blob":""}}"#.len() + 300_000;
    assert_eq!(
        text,
        format!(
            r#"{{"ok":false,"error":{{"code":"RESPONSE_TOO_LARGE","message":"runtime reply is {size} bytes; the terminal control limit is 262144 bytes"}}}}"#
        )
    );
}

#[test]
fn host_tools_missing_answers_tool_unavailable() {
    let rig = BridgeRig::new("notools");
    let id = rig.create("/tmp");
    for payload in [
        r#"{"type":"terminal.integrations.list"}"#.to_string(),
        format!(r#"{{"type":"terminal.git.status","terminalId":"{id}"}}"#),
        r#"{"type":"terminal.file.list"}"#.to_string(),
    ] {
        let reply = rig.command(&payload);
        assert_eq!(
            error_code(&reply).as_deref(),
            Some("TOOL_UNAVAILABLE"),
            "{payload}"
        );
    }
    assert!(
        !rig.fake
            .commands()
            .iter()
            .any(|c| c.starts_with("terminal.git")
                || c.starts_with("terminal.file")
                || c.starts_with("terminal.integrations"))
    );
}

struct ScriptedTools {
    answer: Result<Json, HostToolError>,
    roots: Mutex<Vec<String>>,
}

impl TerminalHostTools for ScriptedTools {
    fn handle(
        &self,
        _: &str,
        _: &str,
        root: &str,
        _: &[(String, Json)],
    ) -> Result<Json, HostToolError> {
        lock(&self.roots).push(root.to_string());
        self.answer.clone()
    }
}

#[test]
fn global_tools_use_home_and_tool_errors_pass_through() {
    let tools = Arc::new(ScriptedTools {
        answer: Err(HostToolError::Tool {
            code: "NOT_PAIRED".into(),
            message: "device is not paired".into(),
        }),
        roots: Mutex::new(vec![]),
    });
    let rig = BridgeRig::build(
        "global",
        FakeRuntime::new(),
        RecordingTransport::new(),
        Some(tools.clone()),
        true,
    );
    let reply = rig.command(r#"{"type":"push.register","token":"x"}"#);
    assert_eq!(error_code(&reply).as_deref(), Some("NOT_PAIRED"));
    assert_eq!(lock(&tools.roots).clone(), vec!["/Users/demo".to_string()]);
    assert!(
        !rig.fake
            .commands()
            .contains(&"terminal.context".to_string()),
        "global tools need no root"
    );
}

#[test]
fn root_tool_without_cwd_answers_no_cwd() {
    let tools = Arc::new(ScriptedTools {
        answer: Ok(Json::Null),
        roots: Mutex::new(vec![]),
    });
    let rig = BridgeRig::build(
        "nocwd",
        FakeRuntime::new(),
        RecordingTransport::new(),
        Some(tools.clone()),
        true,
    );
    let id = rig.create("");
    let reply = rig.command(&format!(
        r#"{{"type":"terminal.file.read","terminalId":"{id}"}}"#
    ));
    assert_eq!(error_code(&reply).as_deref(), Some("NO_CWD"));
    assert!(lock(&tools.roots).is_empty());
    // 모르는 터미널: 런타임 거절 코드가 그대로.
    let reply = rig.command(r#"{"type":"terminal.file.read","terminalId":"nope"}"#);
    assert_eq!(error_code(&reply).as_deref(), Some("NO_SUCH_TERMINAL"));
}

#[test]
fn bridge_closed_event_clears_the_attach_cache() {
    let rig = BridgeRig::new("closed");
    let id = rig.create("/tmp");
    let attach = format!(
        r#"{{"type":"terminal.attach","terminalId":"{id}","mode":"control","takeover":true}}"#
    );
    assert!(is_ok(&rig.command(&attach)));
    assert!(is_ok(&rig.command(&attach)));
    let count = || {
        rig.fake
            .commands()
            .iter()
            .filter(|c| *c == "terminal.attach")
            .count()
    };
    assert_eq!(
        count(),
        1,
        "the owner's re-attach is answered from the cache"
    );
    rig.fake.emit_event(&format!(
        r#"{{"type":"bridge.closed","terminalId":"{id}","link":"control"}}"#
    ));
    assert!(wait_for(Duration::from_secs(5), || !rig
        .transport
        .events_of("bridge.closed")
        .is_empty()));
    assert!(is_ok(&rig.command(&attach)));
    assert_eq!(
        count(),
        2,
        "a closed control link must be rebuilt by the runtime"
    );
}

#[test]
fn lifecycle_events_are_held_up_to_sixteen_before_binding() {
    let transport = RecordingTransport::new();
    let rig = BridgeRig::build("held", FakeRuntime::quiet(), transport.clone(), None, false);
    for index in 0..20 {
        rig.fake
            .emit_event(&format!(r#"{{"type":"terminals.restored","n":{index}}}"#));
    }
    // 제어 이벤트는 전송이 없으면 버린다.
    rig.fake
        .emit_event(r#"{"type":"agent.status","terminalId":"t1"}"#);
    std::thread::sleep(Duration::from_millis(200));
    rig.bridge.session_started(transport.clone());
    assert!(wait_for(Duration::from_secs(5), || transport
        .events_of("terminals.restored")
        .len()
        == MAX_PENDING_LIFECYCLE_EVENTS));
    std::thread::sleep(Duration::from_millis(100));
    let held = transport.events_of("terminals.restored");
    assert_eq!(held.len(), MAX_PENDING_LIFECYCLE_EVENTS);
    assert_eq!(held[0].get("n").and_then(Json::integer), Some(0));
    assert!(transport.events_of("agent.status").is_empty());
}

#[test]
fn stream_open_and_frame_send_failures_raise_bridge_errors_once() {
    let transport = RecordingTransport::failing_open(r#"no "stream" \ here"#);
    let rig = BridgeRig::build("repair", FakeRuntime::new(), transport.clone(), None, true);
    let id = rig.create("/tmp");
    rig.stream_start();
    assert!(wait_for(Duration::from_secs(5), || !transport
        .events_of("terminal.bridge.error")
        .is_empty()));
    let first = transport.events_of("terminal.bridge.error");
    assert_eq!(first[0].get("code"), Some(&s("STREAM_OPEN")));
    assert_eq!(first[0].get("message"), Some(&s(r#"no "stream" \ here"#)));

    assert!(is_ok(&rig.command(&format!(
        r#"{{"type":"terminal.attach","terminalId":"{id}","mode":"control"}}"#
    ))));
    assert!(wait_for(Duration::from_secs(5), || transport
        .events_of("terminal.bridge.error")
        .len()
        == 2));
    let errors = transport.events_of("terminal.bridge.error");
    assert_eq!(errors[1].get("code"), Some(&s("FRAME_SEND_FAILED")));
    assert_eq!(
        errors[1].get("message"),
        Some(&s(
            r#"terminal stream is not open; reopen: no "stream" \ here"#
        ))
    );
    // 2초 안의 다음 실패는 재시도·오류 이벤트 없이 버린다.
    rig.fake.emit_delta(&id, b"more");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(transport.events_of("terminal.bridge.error").len(), 2);
}

#[test]
fn stream_stop_halts_frames_but_keeps_events() {
    let rig = BridgeRig::new("stop");
    rig.stream_start();
    let id = rig.create("/tmp");
    assert!(is_ok(&rig.command(&format!(
        r#"{{"type":"terminal.attach","terminalId":"{id}","mode":"control"}}"#
    ))));
    assert!(wait_for(Duration::from_secs(5), || !rig
        .transport
        .frames_for(&id)
        .is_empty()));
    rig.bridge
        .handle(ControlMessage::new(ControlMessageType::TerminalStreamStop));
    let before = rig.transport.frames_for(&id).len();
    rig.fake.emit_delta(&id, b"hidden");
    rig.fake
        .emit_event(&format!(r#"{{"type":"agent.status","terminalId":"{id}"}}"#));
    assert!(wait_for(Duration::from_secs(5), || !rig
        .transport
        .events_of("agent.status")
        .is_empty()));
    assert_eq!(
        rig.transport.frames_for(&id).len(),
        before,
        "STOP halts fan-out"
    );
    assert!(
        rig.fake.terminal(&id).is_some(),
        "the terminal itself lives on"
    );
}

// MARK: - 감독자 경계

#[test]
fn request_timeout_answers_api_timeout() {
    let dir = ShortTempDir::new("timeout");
    let fake = FakeRuntime::new();
    fake.listen(&dir.socket());
    fake.delay("terminal.list", Duration::from_millis(600));
    let supervisor = RuntimeSupervisor::new(
        vec![Box::new(socket_connector(&dir))],
        Duration::from_millis(150),
        quiet_diagnostics(),
    );
    supervisor.start().unwrap();
    assert_eq!(
        supervisor.request("terminal.list", &[]),
        Err(RuntimeError::ResponseTimeout {
            command: "terminal.list".into()
        })
    );
    // 늦게 온 응답은 다음 요청에 섞이지 않는다.
    fake.delay("terminal.list", Duration::ZERO);
    std::thread::sleep(Duration::from_millis(600));
    assert!(
        supervisor
            .request("terminal.list", &[])
            .unwrap()
            .get("terminals")
            .is_some()
    );
}

#[test]
fn daemon_link_loss_fails_in_flight_and_reattaches() {
    let dir = ShortTempDir::new("linklost");
    let fake = FakeRuntime::new();
    fake.listen(&dir.socket());
    fake.delay("terminal.list", Duration::from_millis(300));
    let supervisor = Arc::new(RuntimeSupervisor::new(
        vec![Box::new(socket_connector(&dir))],
        Duration::from_secs(5),
        quiet_diagnostics(),
    ));
    let events = supervisor.take_events().unwrap();
    supervisor.start().unwrap();
    let waiting = {
        let supervisor = Arc::clone(&supervisor);
        std::thread::spawn(move || supervisor.request("terminal.list", &[]))
    };
    std::thread::sleep(Duration::from_millis(100));
    fake.drop_link();
    assert_eq!(
        waiting.join().unwrap(),
        Err(RuntimeError::Ipc(
            "runtime link closed; reattaches on next use".into()
        ))
    );
    assert!(wait_for(Duration::from_secs(5), || !supervisor.is_running()));
    assert_eq!(
        supervisor.request("terminal.list", &[]),
        Err(RuntimeError::NotRunning)
    );
    // 데몬 링크 끊김은 Exited 를 내지 않는다.
    let exited = events
        .try_iter()
        .any(|event| matches!(event, RuntimeEvent::Exited(_)));
    assert!(!exited);
    fake.delay("terminal.list", Duration::ZERO);
    supervisor.start().unwrap();
    assert!(supervisor.request("terminal.list", &[]).is_ok());
    assert_eq!(fake.connections(), 2);
}

#[test]
fn decode_failure_closes_the_link_with_exited_minus_one() {
    let broken = RuntimeSupervisor::new(
        vec![Box::new(GarbageChild)],
        Duration::from_secs(5),
        quiet_diagnostics(),
    );
    let events = broken.take_events().unwrap();
    broken.start().unwrap();
    assert_eq!(
        events.recv_timeout(Duration::from_secs(5)).unwrap(),
        RuntimeEvent::Exited(-1)
    );
    assert!(wait_for(Duration::from_secs(5), || !broken.is_running()));
    // 디코드 실패 뒤에는 종료 이벤트를 한 번만 낸다.
    assert!(events.recv_timeout(Duration::from_millis(200)).is_err());
}

#[test]
fn child_exit_reaches_the_phone_as_runtime_exited() {
    let fake = FakeRuntime::quiet();
    let exit_status = Arc::new(Mutex::new(None));
    let host_side = Arc::new(Mutex::new(None));
    let supervisor = Arc::new(RuntimeSupervisor::new(
        vec![Box::new(InProcessChildConnector {
            fake,
            exit_status: exit_status.clone(),
            host_side: host_side.clone(),
        })],
        Duration::from_secs(5),
        quiet_diagnostics(),
    ));
    let transport = RecordingTransport::new();
    let bridge = beamlink_host::terminal::TerminalBridge::new(
        Arc::clone(&supervisor),
        None,
        terminal_support::bridge_config("/Users/demo"),
    );
    supervisor.start().unwrap();
    bridge.session_started(transport.clone());
    *lock(&exit_status) = Some(7);
    if let Some(stream) = lock(&host_side).as_ref() {
        let _ = stream.shutdown(std::net::Shutdown::Both);
    }
    assert!(wait_for(Duration::from_secs(5), || !transport
        .events_of("runtime.exited")
        .is_empty()));
    assert_eq!(
        transport.events_of("runtime.exited")[0],
        parse_json(br#"{"status":7,"type":"runtime.exited"}"#).unwrap()
    );
}

/// BLT1 이 아닌 바이트만 내고 끝나는 자식.
struct GarbageChild;

struct DoneProcess;

impl beamlink_host::terminal::RuntimeProcess for DoneProcess {
    fn try_wait(&mut self) -> Option<i32> {
        Some(0)
    }

    fn terminate(&mut self) {}
}

impl RuntimeConnector for GarbageChild {
    fn name(&self) -> &'static str {
        "garbage"
    }

    fn connect(&self) -> Result<beamlink_host::terminal::RuntimeConnection, RuntimeError> {
        Ok(beamlink_host::terminal::RuntimeConnection {
            reader: Box::new(std::io::Cursor::new(b"NOPE-not-blt1-frames".to_vec())),
            writer: Box::new(std::io::sink()),
            kind: beamlink_host::terminal::LinkKind::Child,
            closer: None,
            process: Some(Box::new(DoneProcess)),
        })
    }
}

#[test]
fn connectors_fall_back_in_order_with_a_diagnostic() {
    let lines = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = lines.clone();
    let dir = ShortTempDir::new("fallback");
    let fake = FakeRuntime::new();
    fake.listen(&dir.socket());
    let supervisor = RuntimeSupervisor::new(
        vec![
            Box::new(FailingConnector("daemon")),
            Box::new(socket_connector(&dir)),
        ],
        Duration::from_secs(5),
        Arc::new(move |line| lock(&sink).push(line)),
    );
    supervisor.start().unwrap();
    assert_eq!(
        lock(&lines).clone(),
        vec!["beamlink terminal daemon unavailable (ipcFailure(daemon refused)); falling back to daemon".to_string()]
    );
    let failing = RuntimeSupervisor::new(
        vec![
            Box::new(FailingConnector("daemon")),
            Box::new(FailingConnector("child process")),
        ],
        Duration::from_secs(5),
        quiet_diagnostics(),
    );
    assert_eq!(
        failing.start(),
        Err(RuntimeError::Ipc("child process refused".into()))
    );
}

// MARK: - 데몬 기동 경로

#[test]
fn daemon_connector_rejects_overlong_socket_paths() {
    let dir = ShortTempDir::new("long");
    let socket = dir.path().join("x".repeat(120));
    let connector = DaemonSocketConnector {
        state_directory: dir.path().to_path_buf(),
        socket_path: socket.clone(),
        socket_timeout: Duration::from_secs(1),
        launcher: Box::new(FakeLauncher::default()),
        legacy_agent: None,
    };
    match connector.connect() {
        Err(RuntimeError::Ipc(message)) => {
            assert!(
                message.starts_with("terminal socket path is too long ("),
                "{message}"
            );
            assert!(message.contains("limit 103"));
        }
        other => panic!("unexpected: {:?}", other.map(|_| ())),
    }
}

#[test]
fn daemon_dying_during_start_reports_its_status() {
    let dir = ShortTempDir::new("dies");
    let launcher = FakeLauncher {
        dies_with: Some(9),
        ..FakeLauncher::default()
    };
    let connector = DaemonSocketConnector {
        state_directory: dir.path().to_path_buf(),
        socket_path: dir.socket(),
        socket_timeout: Duration::from_secs(5),
        launcher: Box::new(launcher.clone()),
        legacy_agent: None,
    };
    match connector.connect() {
        Err(RuntimeError::Ipc(message)) => {
            assert!(
                message.starts_with("terminal runtime exited during start (status 9); see "),
                "{message}"
            );
            assert!(message.ends_with("runtime-daemon.log"));
        }
        other => panic!("unexpected: {:?}", other.map(|_| ())),
    }
    assert_eq!(
        lock(&launcher.launches).clone(),
        vec![(dir.path().to_path_buf(), dir.socket())]
    );
    assert!(
        dir.path().join("runtime-launch.lock").exists(),
        "launches hold the per-state-dir lock"
    );
}

#[test]
fn daemon_that_never_serves_times_out() {
    let dir = ShortTempDir::new("slow");
    let launcher = FakeLauncher {
        bind_delay: Duration::from_secs(30),
        ..FakeLauncher::default()
    };
    let connector = DaemonSocketConnector {
        state_directory: dir.path().to_path_buf(),
        socket_path: dir.socket(),
        socket_timeout: Duration::from_millis(400),
        launcher: Box::new(launcher),
        legacy_agent: None,
    };
    match connector.connect() {
        Err(RuntimeError::Ipc(message)) => {
            assert_eq!(
                message,
                "terminal runtime did not serve its socket within 0s"
            );
        }
        other => panic!("unexpected: {:?}", other.map(|_| ())),
    }
}

#[test]
fn explicit_binary_uses_child_mode_only() {
    let explicit = RuntimeBinarySearch {
        configured: Some(PathBuf::from("/nonexistent/runtime")),
        ..RuntimeBinarySearch::default()
    };
    assert!(explicit.uses_explicit_binary());
    let env = RuntimeBinarySearch {
        env_override: Some(PathBuf::from("/nonexistent/runtime")),
        ..RuntimeBinarySearch::default()
    };
    assert!(env.uses_explicit_binary());
    let factory = beamlink_host::terminal::standard_connectors(
        PathBuf::from("/tmp/never"),
        PathBuf::from("/tmp/never/runtime.sock"),
        explicit,
        Arc::new(FakeLauncher::default()),
        None,
    );
    let names: Vec<&str> = factory().iter().map(|c| c.name()).collect();
    assert_eq!(names, ["child process"]);
    let factory = beamlink_host::terminal::standard_connectors(
        PathBuf::from("/tmp/never"),
        PathBuf::from("/tmp/never/runtime.sock"),
        RuntimeBinarySearch::default(),
        Arc::new(FakeLauncher::default()),
        None,
    );
    let names: Vec<&str> = factory().iter().map(|c| c.name()).collect();
    assert_eq!(names, ["daemon", "child process"]);
}

// MARK: - Host 배선(채널)

struct EventLog(Arc<Mutex<Vec<HostEvent>>>);

impl HostEventSink for EventLog {
    fn emit(&mut self, event: HostEvent) {
        lock(&self.0).push(event);
    }
}

fn channel_config(
    connectors: beamlink_host::terminal::ConnectorFactory,
    events: Arc<Mutex<Vec<HostEvent>>>,
) -> TerminalChannelConfig {
    TerminalChannelConfig {
        connectors,
        request_timeout: Duration::from_secs(5),
        home_directory: "/Users/demo".into(),
        clock: Arc::new(SystemClock::new()) as Arc<dyn Clock>,
        tools: None,
        events: Some(shared_event_sink(Box::new(EventLog(events)))),
        diagnostics: quiet_diagnostics(),
        drain_poll_interval: Duration::from_millis(20),
        gui_socket: None,
        app_calls: None,
        web_urls: Default::default(),
    }
}

fn socket_factory(dir: &ShortTempDir) -> beamlink_host::terminal::ConnectorFactory {
    let state = dir.path().to_path_buf();
    let socket = dir.socket();
    Arc::new(move || {
        vec![Box::new(DaemonSocketConnector {
            state_directory: state.clone(),
            socket_path: socket.clone(),
            socket_timeout: Duration::from_secs(1),
            launcher: Box::new(FakeLauncher {
                dies_with: Some(1),
                ..FakeLauncher::default()
            }),
            legacy_agent: None,
        }) as Box<dyn RuntimeConnector>]
    })
}

#[test]
fn channel_starts_the_runtime_lazily_and_keeps_order() {
    let dir = ShortTempDir::new("lazy");
    let fake = FakeRuntime::new();
    fake.listen(&dir.socket());
    let server = Arc::new(RecordingStreamServer::default());
    let channel = TerminalChannel::new(
        server.clone(),
        channel_config(socket_factory(&dir), Arc::new(Mutex::new(vec![]))),
    );
    let mut hooks = channel.hooks();
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(
        fake.connections(),
        0,
        "no runtime link before the first terminal message"
    );
    assert!(channel.bridge().is_none());

    hooks.connection_took_over();
    hooks.handle(ControlMessage::new(ControlMessageType::TerminalStreamStart));
    let create = next_request_id();
    hooks.handle(terminal_request(
        create,
        r#"{"type":"terminal.create","cwd":"/tmp"}"#,
    ));
    // 클라이언트는 만들기 답에서 터미널 id 를 안다. 요청마다 따로 도는 스레드라 답을 기다리지 않고 보내면 붙기가 먼저
    // 닿아 NO_SUCH_TERMINAL 이 된다.
    let created = server.reply(create);
    assert!(is_ok(&created), "{created:?}");
    let id = created
        .as_ref()
        .and_then(|reply| {
            reply
                .get("data")?
                .get("terminal")?
                .get("terminalId")?
                .as_str()
        })
        .expect("terminal id");
    let attach = next_request_id();
    hooks.handle(terminal_request(
        attach,
        &format!(r#"{{"type":"terminal.attach","terminalId":"{id}","mode":"control"}}"#),
    ));
    let attached = server.reply(attach);
    assert!(is_ok(&attached), "{attached:?} {:?}", fake.commands());
    assert!(
        wait_for(Duration::from_secs(5), || !server.frames().is_empty()),
        "attach snapshot reaches the QUIC stream"
    );
    let (opens, tags) = server.opens_and_tags();
    assert_eq!(opens, 1, "the 0x03 stream opens once");
    assert!(tags >= 1);
    assert_eq!(fake.connections(), 1);
    // 첫 연결은 브리지가 없을 때 인수했으므로 release_all 이 없다(Swift 와 같음).
    assert_eq!(fake.commands(), ["terminal.create", "terminal.attach"]);
    assert_eq!(channel.bridge().unwrap().current_generation(), 1);
}

#[test]
fn channel_relinks_a_dropped_daemon_and_forgets_cached_attaches() {
    let dir = ShortTempDir::new("relink");
    let fake = FakeRuntime::new();
    fake.listen(&dir.socket());
    let server = Arc::new(RecordingStreamServer::default());
    let channel = TerminalChannel::new(
        server.clone(),
        channel_config(socket_factory(&dir), Arc::new(Mutex::new(vec![]))),
    );
    let mut hooks = channel.hooks();
    let send = |hooks: &mut Box<dyn TerminalHooks>, payload: &str| {
        let id = next_request_id();
        hooks.handle(terminal_request(id, payload));
        server.reply(id)
    };
    assert!(is_ok(&send(
        &mut hooks,
        r#"{"type":"terminal.create","cwd":"/tmp"}"#
    )));
    let attach = r#"{"type":"terminal.attach","terminalId":"t1","mode":"control","takeover":true}"#;
    assert!(is_ok(&send(&mut hooks, attach)));
    assert!(is_ok(&send(&mut hooks, attach)));
    let attaches = || {
        fake.commands()
            .iter()
            .filter(|c| *c == "terminal.attach")
            .count()
    };
    assert_eq!(attaches(), 1);

    fake.drop_link();
    let bridge = channel.bridge().unwrap();
    assert!(wait_for(Duration::from_secs(5), || !bridge
        .supervisor()
        .is_running()));
    assert!(
        is_ok(&send(&mut hooks, attach)),
        "the next message relinks to the same daemon"
    );
    assert_eq!(
        attaches(),
        2,
        "a relinked runtime's control slots are unknown — no cached answer"
    );
    assert_eq!(fake.connections(), 2);
}

#[test]
fn channel_start_failure_answers_runtime_start_failed() {
    let events = Arc::new(Mutex::new(vec![]));
    let server = Arc::new(RecordingStreamServer::default());
    let failing: beamlink_host::terminal::ConnectorFactory =
        Arc::new(|| vec![Box::new(FailingConnector("daemon")) as Box<dyn RuntimeConnector>]);
    let channel = TerminalChannel::new(server.clone(), channel_config(failing, events.clone()));
    let mut hooks = channel.hooks();
    let id = next_request_id();
    hooks.handle(terminal_request(id, r#"{"type":"terminal.list"}"#));
    let reply = server.reply(id);
    assert_eq!(error_code(&reply).as_deref(), Some("RUNTIME_START_FAILED"));
    let message = reply
        .unwrap()
        .get("error")
        .unwrap()
        .get("message")
        .and_then(Json::as_str)
        .unwrap()
        .to_string();
    assert_eq!(
        message,
        "terminal runtime failed to start: ipcFailure(daemon refused)"
    );
    assert!(channel.flush(Duration::from_secs(5)));
    assert!(lock(&events).contains(&HostEvent::log(
        "beamlink_terminal_runtime_start_failed",
        vec![("message", message)]
    )));
    assert!(
        channel.bridge().is_none(),
        "a failed start leaves no bridge — the next message retries"
    );
}

#[test]
fn channel_resolves_download_roots_from_the_runtime_cwd() {
    let dir = ShortTempDir::new("dlchan");
    let root = dir.path().join("work");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("note.txt"), "n").unwrap();
    let fake = FakeRuntime::new();
    fake.listen(&dir.socket());
    let server = Arc::new(RecordingStreamServer::default());
    let channel = TerminalChannel::new(
        server.clone(),
        channel_config(socket_factory(&dir), Arc::new(Mutex::new(vec![]))),
    );
    let resolver: Arc<dyn TerminalRootResolver> = channel.root_resolver();
    assert_eq!(
        resolver.resolve_download_path("t1", "note.txt"),
        Err(TerminalRootError::Tool {
            code: "RUNTIME_NOT_RUNNING".into(),
            message: "terminal runtime is not running".into()
        })
    );
    let mut hooks = channel.hooks();
    let id = next_request_id();
    hooks.handle(terminal_request(
        id,
        &format!(r#"{{"type":"terminal.create","cwd":"{}"}}"#, root.display()),
    ));
    assert!(is_ok(&server.reply(id)));
    let resolved = resolver.resolve_download_path("t1", "note.txt").unwrap();
    assert_eq!(
        PathBuf::from(resolved).canonicalize().unwrap(),
        root.join("note.txt").canonicalize().unwrap()
    );
    assert!(matches!(
        resolver.resolve_download_path("t1", "../runtime-launch.lock"),
        Err(TerminalRootError::Tool { ref code, .. }) if code == "ROOT_ESCAPE"
    ));
    assert!(matches!(
        resolver.resolve_download_path("missing", "note.txt"),
        Err(TerminalRootError::Other(ref message)) if message.contains("NO_SUCH_TERMINAL")
    ));
}
