//! Swift 터미널 시험 이관(W7). 원본 시험 이름을 함수 이름 끝에 남긴다.
//!
//! 원본 중 실제 런타임 바이너리를 띄우던 시험은 임시 폴더 Unix 소켓의 가짜 런타임
//! (`terminal_support`)을 상대로 옮겼다 — 실제 런타임 상대 확인은 사용자 허락 뒤(README W7).

mod terminal_support;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use beamlink_host::terminal::{
    FRAME_BYTES_IN_FLIGHT_HIGH_WATER, HostToolError, OwnerUpdate, RuntimeBinarySearch,
    RuntimeError, RuntimeEvent, RuntimeSupervisor, TerminalHostTools, control_attach_preempts,
    controller_write_is_stale, daemon_arguments, owner_update, resolve_existing_download_path,
    terminal_id_in, terminal_losing_controller,
};
use beamlink_protocol::{Json, TerminalFrameKind};
use blt_ipc::{
    DecodeError, FrameDecoder, HEADER_SIZE, MessageType, TYPE_CONTROL_JSON, TYPE_EVENT_JSON,
    TerminalFramePayload, encode_message,
};
use terminal_support::{
    BridgeRig, FakeLauncher, FakeRuntime, InProcessChildConnector, RecordingTransport,
    ShortTempDir, error_code, is_ok, lock, quiet_diagnostics, wait_for,
};

fn s(value: &str) -> Json {
    Json::String(value.to_string())
}

fn fields(pairs: &[(&str, Json)]) -> Vec<(String, Json)> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}

fn owners(pairs: &[(&str, u64)]) -> HashMap<String, u64> {
    pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect()
}

// MARK: - TerminalBridgeTests

#[test]
fn controller_generation_policy_test_controller_generation_policy() {
    let w1 = owners(&[("w1", 1)]);
    assert!(controller_write_is_stale(
        "terminal.input",
        Some("w1"),
        2,
        &w1
    ));
    assert!(!controller_write_is_stale(
        "terminal.input",
        Some("w1"),
        2,
        &owners(&[("w1", 2)])
    ));
    assert!(!controller_write_is_stale(
        "terminal.paste",
        Some("w1"),
        2,
        &HashMap::new()
    ));
    assert!(controller_write_is_stale(
        "terminal.touch_scroll",
        Some("w1"),
        2,
        &w1
    ));
    assert!(controller_write_is_stale(
        "terminal.touch_scroll_bottom",
        Some("w1"),
        2,
        &w1
    ));
    assert!(!controller_write_is_stale("terminal.input", None, 2, &w1));
    assert!(!controller_write_is_stale(
        "terminal.history",
        Some("w1"),
        2,
        &w1
    ));
    assert!(!controller_write_is_stale("terminal.list", None, 2, &w1));

    let attach = fields(&[("terminalId", s("w1"))]);
    assert!(control_attach_preempts(
        "terminal.attach",
        &attach,
        Some("w1"),
        2,
        &w1
    ));
    assert!(!control_attach_preempts(
        "terminal.attach",
        &attach,
        Some("w1"),
        1,
        &w1
    ));
    assert!(!control_attach_preempts(
        "terminal.attach",
        &fields(&[("terminalId", s("w1")), ("takeover", Json::Bool(true))]),
        Some("w1"),
        2,
        &w1
    ));
    assert!(!control_attach_preempts(
        "terminal.attach",
        &attach,
        Some("w1"),
        1,
        &HashMap::new()
    ));
    assert!(!control_attach_preempts(
        "terminal.attach",
        &fields(&[("terminalId", s("w1")), ("mode", s("observe"))]),
        Some("w1"),
        2,
        &w1
    ));

    assert_eq!(
        owner_update("terminal.attach", &attach, Some("w1")),
        OwnerUpdate::Set("w1".into())
    );
    assert_eq!(
        owner_update(
            "terminal.attach",
            &fields(&[("terminalId", s("w1")), ("mode", s("observe"))]),
            Some("w1")
        ),
        OwnerUpdate::Clear("w1".into())
    );
    assert_eq!(
        owner_update("terminal.close", &attach, Some("w1")),
        OwnerUpdate::Clear("w1".into())
    );
    assert_eq!(
        owner_update("terminal.release_all", &[], None),
        OwnerUpdate::ClearAll
    );
    assert_eq!(
        owner_update("terminal.input", &attach, Some("w1")),
        OwnerUpdate::None
    );

    assert_eq!(
        terminal_id_in(&fields(&[("terminalId", s("w7"))])),
        Some("w7".into())
    );
    assert_eq!(
        terminal_id_in(&fields(&[("terminal_id", s("w8"))])),
        Some("w8".into())
    );
    assert_eq!(terminal_id_in(&fields(&[("label", s("smoke"))])), None);
}

#[test]
fn runtime_ready_reaches_hub_before_stream_start_test_runtime_ready_reaches_hub_before_terminal_frame_stream_starts()
 {
    let transport = RecordingTransport::new();
    let rig = BridgeRig::build("ready", FakeRuntime::new(), transport.clone(), None, false);
    // 첫 QUIC 바인딩 전에 runtime.ready·terminals.restored 가 온다(차가운 Host 시동).
    std::thread::sleep(Duration::from_millis(250));
    rig.bridge.session_started(transport.clone());
    assert!(
        wait_for(Duration::from_secs(10), || !transport
            .events_of("runtime.ready")
            .is_empty()),
        "Hub must receive runtime.ready before selecting a terminal/frame stream"
    );
    assert!(
        wait_for(Duration::from_secs(10), || !transport
            .events_of("terminals.restored")
            .is_empty()),
        "Hub must learn that a zero-session restore is settled"
    );
    assert_eq!(
        transport.opened(),
        0,
        "readiness control must not require TERMINAL_STREAM_START"
    );
    // 보관했다가 보낸 이벤트도 런타임 값 그대로 + type.
    assert_eq!(
        transport.events_of("runtime.ready")[0].get("version"),
        Some(&s("fake"))
    );
}

#[test]
fn stale_controller_input_never_phantom_delivers_test_stale_controller_input_never_phantom_delivers()
 {
    let rig = BridgeRig::new("ghost");
    let id = rig.create("/tmp");
    let attach = format!(r#"{{"type":"terminal.attach","terminalId":"{id}","mode":"control"}}"#);
    assert!(is_ok(&rig.command(&attach)), "first control attach failed");

    let before = rig.bridge.current_generation();
    rig.bridge.connection_took_over();
    assert_eq!(
        rig.bridge.current_generation(),
        before + 1,
        "generation must advance per connection"
    );
    assert!(
        wait_for(Duration::from_secs(10), || rig
            .fake
            .terminal(&id)
            .is_some_and(|t| !t.controller)),
        "release_all never cleared the ghost controller"
    );
    assert!(
        is_ok(&rig.command(&attach)),
        "cross-session attach must preempt"
    );
    let input = format!(r#"{{"type":"terminal.input","terminalId":"{id}","text":"echo hi\r"}}"#);
    assert!(is_ok(&rig.command(&input)), "owner input must deliver");
    // 선점 attach 에는 Host 가 takeover=true 를 넣었다.
    let attaches: Vec<Json> = rig
        .fake
        .requests()
        .into_iter()
        .filter(|request| request.get("type") == Some(&s("terminal.attach")))
        .collect();
    assert_eq!(attaches[1].get("takeover"), Some(&Json::Bool(true)));

    let owner_generation = rig.bridge.current_generation();
    rig.bridge.connection_took_over();
    let stale = rig.command_on(
        &format!(r#"{{"type":"terminal.input","terminalId":"{id}","text":"echo stale\r"}}"#),
        Some(owner_generation),
    );
    assert!(!is_ok(&stale), "stale input must not report delivered");
    assert_eq!(error_code(&stale).as_deref(), Some("CONTROLLER_STALE"));

    let not_mine = rig.command(&format!(
        r#"{{"type":"terminal.input","terminalId":"{id}","text":"echo notmine\r"}}"#
    ));
    assert_eq!(error_code(&not_mine).as_deref(), Some("CONTROLLER_STALE"));

    let took_over = rig.command(&format!(
        r#"{{"type":"terminal.attach","terminalId":"{id}","mode":"control","takeover":true}}"#
    ));
    assert!(is_ok(&took_over), "explicit takeover must succeed");
    assert!(is_ok(&rig.command(&format!(
        r#"{{"type":"terminal.input","terminalId":"{id}","text":"echo mine\r"}}"#
    ))));
    // 거절된 쓰기는 런타임에 가지 않았다.
    let inputs = rig
        .fake
        .commands()
        .iter()
        .filter(|c| *c == "terminal.input")
        .count();
    assert_eq!(inputs, 2, "only the owner's two inputs reached the runtime");
}

#[test]
fn takeover_release_finishes_before_fresh_attach_test_takeover_release_finishes_before_fresh_controller_attach()
 {
    let rig = BridgeRig::new("fence");
    let id = rig.create("/tmp");
    rig.fake
        .delay("terminal.release_all", Duration::from_millis(300));
    rig.bridge.connection_took_over();
    let attached = rig.command(&format!(
        r#"{{"type":"terminal.attach","terminalId":"{id}","mode":"control"}}"#
    ));
    assert!(is_ok(&attached), "fresh attach must wait for release_all");
    std::thread::sleep(Duration::from_millis(250));
    let input = rig.command(&format!(
        r#"{{"type":"terminal.input","terminalId":"{id}","text":"echo fenced\r"}}"#
    ));
    assert!(is_ok(&input), "controller must survive takeover cleanup");
    let commands = rig.fake.commands();
    let release = commands
        .iter()
        .position(|c| c == "terminal.release_all")
        .unwrap();
    let attach = commands
        .iter()
        .position(|c| c == "terminal.attach")
        .unwrap();
    assert!(
        release < attach,
        "release_all must reach the runtime first: {commands:?}"
    );
}

#[test]
fn lost_controller_is_rebuilt_not_cached_test_lost_controller_is_rebuilt_instead_of_answered_from_the_attach_cache()
 {
    let rig = BridgeRig::new("lost");
    let id = rig.create("/tmp");
    let attach = format!(
        r#"{{"type":"terminal.attach","terminalId":"{id}","mode":"control","takeover":true}}"#
    );
    let input = format!(r#"{{"type":"terminal.input","terminalId":"{id}","text":"echo lost\r"}}"#);
    assert!(is_ok(&rig.command(&attach)));

    rig.supervisor
        .request("terminal.release_all", &[])
        .expect("direct release");
    let refused = rig.command(&input);
    assert_eq!(error_code(&refused).as_deref(), Some("NO_CONTROLLER"));

    let attaches_before = rig
        .fake
        .commands()
        .iter()
        .filter(|c| *c == "terminal.attach")
        .count();
    assert!(is_ok(&rig.command(&attach)), "recovery attach failed");
    let attaches_after = rig
        .fake
        .commands()
        .iter()
        .filter(|c| *c == "terminal.attach")
        .count();
    assert_eq!(
        attaches_after,
        attaches_before + 1,
        "recovery attach must reach the runtime"
    );
    assert!(
        is_ok(&rig.command(&input)),
        "input after recovery must deliver"
    );
}

#[test]
fn writes_behind_reconnect_attach_wait_test_writes_behind_a_reconnect_attach_wait_instead_of_being_refused()
 {
    let rig = BridgeRig::new("window");
    let id = rig.create("/tmp");
    let attach = format!(
        r#"{{"type":"terminal.attach","terminalId":"{id}","mode":"control","takeover":true}}"#
    );
    assert!(is_ok(&rig.command(&attach)));
    rig.bridge.connection_took_over();
    rig.fake
        .delay("terminal.attach", Duration::from_millis(150));

    let attach_id = rig.send(&attach, None);
    let input_id = rig.send(
        &format!(r#"{{"type":"terminal.input","terminalId":"{id}","text":"echo window\r"}}"#),
        None,
    );
    let resize_id = rig.send(
        &format!(r#"{{"type":"terminal.resize","terminalId":"{id}","cols":90,"rows":30}}"#),
        None,
    );
    let second_id = rig.send(&attach, None);
    for (name, id) in [
        ("attach", attach_id),
        ("input", input_id),
        ("resize", resize_id),
        ("second attach", second_id),
    ] {
        let reply = rig.reply(id);
        assert!(is_ok(&reply), "{name} must not be refused: {reply:?}");
    }
    // 두 번째 attach 는 캐시로 답했다(런타임 attach 는 처음 것 + 재연결 첫 것 = 2).
    let attaches = rig
        .fake
        .commands()
        .iter()
        .filter(|c| *c == "terminal.attach")
        .count();
    assert_eq!(attaches, 2);
}

#[test]
fn congested_link_drops_deltas_then_asks_for_fresh_screen_test_congested_link_drops_deltas_then_asks_for_a_fresh_screen()
 {
    let rig = BridgeRig::new("congest");
    rig.stream_start();
    let id = rig.create("/tmp");
    assert!(is_ok(&rig.command(&format!(
        r#"{{"type":"terminal.attach","terminalId":"{id}","mode":"control","takeover":true}}"#
    ))));
    assert!(wait_for(Duration::from_secs(5), || !rig
        .transport
        .frames_for(&id)
        .is_empty()));
    let input =
        format!(r#"{{"type":"terminal.input","terminalId":"{id}","text":"echo congested\r"}}"#);
    let overflows = || rig.transport.events_of("frame.overflow");

    rig.transport
        .set_in_flight(FRAME_BYTES_IN_FLIGHT_HIGH_WATER + 1);
    let sent_before = rig.transport.frames_for(&id).len();
    assert!(is_ok(&rig.command(&input)));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        rig.transport.frames_for(&id).len(),
        sent_before,
        "a delta went out on a congested link"
    );
    assert!(
        overflows().is_empty(),
        "resync was requested before the link could carry it"
    );

    assert!(is_ok(&rig.command(&format!(
        r#"{{"type":"terminal.resync","terminalId":"{id}"}}"#
    ))));
    assert!(
        wait_for(Duration::from_secs(5), || rig.transport.frames_for(&id)
            [sent_before..]
            .iter()
            .any(|f| f.kind == TerminalFrameKind::Snapshot)),
        "a snapshot must get through congestion"
    );

    assert!(is_ok(&rig.command(&input)));
    std::thread::sleep(Duration::from_millis(200));
    rig.transport.set_in_flight(0);
    assert!(wait_for(Duration::from_secs(5), || !overflows().is_empty()));
    std::thread::sleep(Duration::from_millis(100));
    let overflow = overflows();
    assert_eq!(
        overflow.len(),
        1,
        "a drained link must ask for one fresh screen"
    );
    assert_eq!(overflow[0].get("terminalId"), Some(&s(&id)));
    assert_eq!(overflow[0].get("hint"), Some(&s("resync")));
    let last_seq = rig.fake.terminal(&id).unwrap().seq;
    assert_eq!(
        overflow[0].get("lastSeq").and_then(Json::integer),
        Some(i128::from(last_seq))
    );

    let sent_after = rig.transport.frames_for(&id).len();
    assert!(is_ok(&rig.command(&input)));
    assert!(
        wait_for(Duration::from_secs(5), || rig
            .transport
            .frames_for(&id)
            .len()
            > sent_after),
        "deltas must flow again after the link drained"
    );
}

#[test]
fn only_terminals_this_connection_opened_send_frames_test_only_terminals_this_connection_opened_send_frames()
 {
    let rig = BridgeRig::new("viewed");
    rig.stream_start();
    let busy = rig.create("/tmp");
    for _ in 0..5 {
        rig.fake.emit_delta(&busy, b"date");
    }
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        rig.transport.frames_for(&busy).is_empty(),
        "frames of a terminal the phone never opened went out"
    );

    assert!(is_ok(&rig.command(&format!(
        r#"{{"type":"terminal.attach","terminalId":"{busy}","mode":"control","takeover":true}}"#
    ))));
    assert!(
        wait_for(Duration::from_secs(5), || rig
            .transport
            .frames_for(&busy)
            .iter()
            .any(|f| f.kind == TerminalFrameKind::Snapshot)),
        "the attach snapshot must get through"
    );

    rig.bridge.connection_took_over();
    let after = rig.transport.frames_for(&busy).len();
    for _ in 0..5 {
        rig.fake.emit_delta(&busy, b"date");
    }
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        rig.transport.frames_for(&busy).len(),
        after,
        "a new connection got frames it never asked for"
    );
}

#[test]
fn only_a_closed_control_link_drops_the_controller_test_only_a_closed_control_link_drops_the_controller()
 {
    let closed = Json::Object(fields(&[("terminalId", s("t1")), ("link", s("control"))]));
    assert_eq!(
        terminal_losing_controller("bridge.closed", &closed),
        Some("t1".into())
    );
    let observe = Json::Object(fields(&[("terminalId", s("t1")), ("link", s("observe"))]));
    assert_eq!(terminal_losing_controller("bridge.closed", &observe), None);
    assert_eq!(terminal_losing_controller("agent.status", &closed), None);
}

#[test]
fn attach_snapshot_waits_for_frame_stream_test_attach_snapshot_waits_for_the_frame_stream_to_open()
{
    let transport = RecordingTransport::slow_opening(Duration::from_millis(600));
    let rig = BridgeRig::build(
        "slowopen",
        FakeRuntime::new(),
        transport.clone(),
        None,
        true,
    );
    let id = rig.create("/tmp");
    rig.stream_start();
    assert!(is_ok(&rig.command(&format!(
        r#"{{"type":"terminal.attach","terminalId":"{id}","mode":"control","takeover":true,"cols":80,"rows":24}}"#
    ))));
    assert!(
        wait_for(Duration::from_secs(5), || !transport
            .frames_for(&id)
            .is_empty()),
        "the attach snapshot never reached the phone"
    );
    assert_eq!(
        transport.frames_before_open(),
        0,
        "a frame went out before the stream was open"
    );
}

#[derive(Default)]
struct RecordingTools {
    calls: Mutex<Vec<(String, String, String)>>,
}

impl TerminalHostTools for RecordingTools {
    fn handle(
        &self,
        command: &str,
        terminal_id: &str,
        root_directory: &str,
        _fields: &[(String, Json)],
    ) -> Result<Json, HostToolError> {
        lock(&self.calls).push((command.into(), terminal_id.into(), root_directory.into()));
        Ok(Json::Object(fields(&[
            ("root", s(root_directory)),
            ("kind", s(command)),
            ("entries", Json::Array(vec![])),
        ])))
    }
}

#[test]
fn host_tool_uses_runtime_cwd_test_host_tool_uses_runtime_cwd_instead_of_client_root() {
    let tools = Arc::new(RecordingTools::default());
    let rig = BridgeRig::build(
        "toolroot",
        FakeRuntime::new(),
        RecordingTransport::new(),
        Some(tools.clone()),
        true,
    );
    let id = rig.create("/tmp");
    let response = rig.command(&format!(
        r#"{{"type":"terminal.file.list","terminalId":"{id}","path":"/definitely-not-a-client-root"}}"#
    ));
    assert!(is_ok(&response), "{response:?}");
    let calls = lock(&tools.calls).clone();
    assert_eq!(
        calls,
        vec![(
            "terminal.file.list".to_string(),
            id.clone(),
            "/tmp".to_string()
        )]
    );
    assert!(
        rig.fake
            .commands()
            .contains(&"terminal.context".to_string())
    );
    assert!(
        !rig.fake
            .commands()
            .contains(&"terminal.file.list".to_string()),
        "host tools never reach the runtime"
    );
}

#[test]
fn request_is_forwarded_and_correlated_test_request_is_forwarded_and_response_correlated() {
    let rig = BridgeRig::new("forward");
    rig.stream_start();
    let response = rig.command(r#"{"type":"terminal.list","id":99}"#);
    assert!(is_ok(&response));
    assert!(wait_for(Duration::from_secs(2), || rig.transport.opened() == 1));
    assert_eq!(
        rig.transport.opened(),
        1,
        "TERMINAL_STREAM_START must open the frame stream once"
    );
    // 폰이 넣은 내부 id 는 무시하고 런타임 id(1부터)를 쓴다.
    let list = rig
        .fake
        .requests()
        .into_iter()
        .find(|r| r.get("type") == Some(&s("terminal.list")))
        .unwrap();
    assert_ne!(list.get("id").and_then(Json::integer), Some(99));
}

#[test]
fn unknown_command_gets_error_envelope_test_unknown_command_type_gets_error_envelope() {
    let rig = BridgeRig::new("unknown");
    let envelope = rig.command(r#"{"type":"terminal.not_a_command"}"#);
    assert_eq!(
        envelope.as_ref().and_then(|e| e.get("ok")),
        Some(&Json::Bool(false))
    );
    assert_eq!(error_code(&envelope).as_deref(), Some("INVALID_REQUEST"));
}

// MARK: - TerminalRuntimeSupervisorTests

#[test]
fn supervisor_create_input_frame_close_test_launch_create_input_frame_close_against_real_runtime() {
    let fake = FakeRuntime::new();
    let exit_status = Arc::new(Mutex::new(None));
    let host_side = Arc::new(Mutex::new(None));
    let supervisor = RuntimeSupervisor::new(
        vec![Box::new(InProcessChildConnector {
            fake: fake.clone(),
            exit_status: exit_status.clone(),
            host_side: host_side.clone(),
        })],
        Duration::from_secs(5),
        quiet_diagnostics(),
    );
    let events = supervisor.take_events().expect("single consumer");
    assert!(
        supervisor.take_events().is_none(),
        "the event stream has one consumer"
    );
    supervisor.start().unwrap();
    assert_eq!(supervisor.start(), Err(RuntimeError::AlreadyRunning));
    let ready = events.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(
        matches!(ready, RuntimeEvent::Ready(_)),
        "runtime.ready was not emitted"
    );

    let created = supervisor
        .request(
            "terminal.create",
            &fields(&[("cwd", s("/tmp")), ("cols", Json::Number("80".into()))]),
        )
        .unwrap();
    let id = created
        .get("terminal")
        .and_then(|t| t.get("terminalId"))
        .and_then(Json::as_str)
        .unwrap()
        .to_string();
    supervisor
        .request(
            "terminal.attach",
            &fields(&[("terminalId", s(&id)), ("mode", s("control"))]),
        )
        .unwrap();
    let input = supervisor
        .request(
            "terminal.input",
            &fields(&[("terminalId", s(&id)), ("text", s("touch x\r"))]),
        )
        .unwrap();
    assert_eq!(input.get("delivered"), Some(&Json::Bool(true)));
    let frame = (0..10).find_map(|_| match events.recv_timeout(Duration::from_secs(2)) {
        Ok(RuntimeEvent::Frame {
            frame,
            snapshot: false,
        }) => Some(frame),
        _ => None,
    });
    assert_eq!(
        frame.map(|f| f.ansi),
        Some(b"typed".to_vec()),
        "no frame streamed after input"
    );
    supervisor
        .request("terminal.close", &fields(&[("terminalId", s(&id))]))
        .unwrap();

    supervisor.stop();
    assert!(wait_for(Duration::from_secs(5), || fake
        .commands()
        .contains(&"runtime.shutdown".to_string())));
    // 자식이 끝났다: 종료 상태가 생기고 stdout 이 닫힌다.
    *lock(&exit_status) = Some(0);
    if let Some(stream) = lock(&host_side).as_ref() {
        let _ = stream.shutdown(std::net::Shutdown::Both);
    }
    let exited = (0..10).find_map(|_| match events.recv_timeout(Duration::from_secs(2)) {
        Ok(RuntimeEvent::Exited(status)) => Some(status),
        _ => None,
    });
    assert_eq!(exited, Some(0), "runtime did not exit after shutdown");
    assert!(!supervisor.is_running());
    assert!(fake.commands().contains(&"runtime.shutdown".to_string()));
}

#[test]
fn controller_rejection_passes_through_test_controller_ownership_is_enforced() {
    let rig = BridgeRig::new("busy");
    let id = rig.create("/tmp");
    let supervisor = &rig.supervisor;
    supervisor
        .request(
            "terminal.attach",
            &fields(&[("terminalId", s(&id)), ("mode", s("control"))]),
        )
        .unwrap();
    let second = supervisor.request(
        "terminal.attach",
        &fields(&[
            ("terminalId", s(&id)),
            ("mode", s("control")),
            ("takeover", Json::Bool(false)),
        ]),
    );
    assert!(
        matches!(second, Err(RuntimeError::Rejected { ref code, .. }) if code == "CONTROLLER_BUSY")
    );
    supervisor
        .request(
            "terminal.attach",
            &fields(&[
                ("terminalId", s(&id)),
                ("mode", s("control")),
                ("takeover", Json::Bool(true)),
            ]),
        )
        .unwrap();
}

#[test]
fn resolve_binary_fails_with_candidates_test_resolve_binary_fails_with_candidates_not_silent_nil() {
    let search = RuntimeBinarySearch {
        configured: Some(PathBuf::from("/nonexistent/beamlink-terminal-runtime")),
        ..RuntimeBinarySearch::default()
    };
    match search.resolve() {
        Err(RuntimeError::BinaryNotFound(listed)) => {
            assert!(listed.contains("/nonexistent/beamlink-terminal-runtime"));
        }
        other => panic!("unexpected: {other:?}"),
    }
}

#[test]
fn resolve_binary_finds_resources_bin_from_helpers_test_resolve_binary_finds_resources_bin_from_helpers_executable()
 {
    use std::os::unix::fs::PermissionsExt;
    let root = ShortTempDir::new("resolve");
    let bundled = root
        .path()
        .join("Contents/Resources/bin/beamlink-terminal-runtime");
    std::fs::create_dir_all(bundled.parent().unwrap()).unwrap();
    std::fs::write(&bundled, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&bundled, std::fs::Permissions::from_mode(0o755)).unwrap();
    let search = RuntimeBinarySearch {
        main_executable: Some(root.path().join("Contents/Helpers/BeamLinkHost")),
        main_resources: Some(root.path().join("Contents/Helpers")),
        ..RuntimeBinarySearch::default()
    };
    assert_eq!(search.resolve().unwrap(), bundled);
}

// MARK: - TerminalIPCTests
//
// BLT1 코덱은 blt-ipc crate(런타임과 공유) 것이다. Swift 시험을 그 crate 공개 API 로 옮겼다.

#[test]
fn control_json_frame_round_trip_test_control_json_frame_round_trip() {
    let payload = br#"{"id":1,"type":"ping"}"#;
    let encoded = encode_message(TYPE_CONTROL_JSON, payload).unwrap();
    assert_eq!(encoded.len(), HEADER_SIZE + payload.len());
    assert_eq!(&encoded[..4], &[0x42, 0x4c, 0x54, 0x31]);
    let messages = FrameDecoder::default().feed(&encoded).unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].message_type, MessageType::ControlJson);
    assert_eq!(messages[0].payload, payload);
}

#[test]
fn terminal_frame_golden_vector_test_terminal_frame_golden_vector_matches_rust_layout() {
    let expected = [
        0x02, 0x00, 0x77, 0x31, 0x50, 0x00, 0x18, 0x00, 0x09, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1b, 0x5b, 0x32, 0x4a, 0x68, 0x69,
    ];
    let frame = TerminalFramePayload {
        terminal_id: "w1".into(),
        cols: 80,
        rows: 24,
        seq: 9,
        herdr_seq: 3,
        ansi: vec![0x1b, 0x5b, 0x32, 0x4a, 0x68, 0x69],
    };
    assert_eq!(frame.encode(), expected);
    assert_eq!(TerminalFramePayload::decode(&expected).unwrap(), frame);
}

#[test]
fn decoder_does_not_keep_read_frames_test_decoder_does_not_keep_frames_it_has_read() {
    let frame = encode_message(TYPE_EVENT_JSON, &[0x41; 4_000]).unwrap();
    let mut decoder = FrameDecoder::default();
    let mut decoded = 0;
    for _ in 0..2_000 {
        decoded += decoder.feed(&frame[..1_500]).unwrap().len();
        decoded += decoder.feed(&frame[1_500..]).unwrap().len();
    }
    assert_eq!(decoded, 2_000);
    assert_eq!(
        decoder.buffered_len(),
        0,
        "read frames are still held in the decoder's storage"
    );
}

#[test]
fn stream_decoder_handles_byte_splitting_test_stream_decoder_handles_byte_splitting() {
    let encoded = encode_message(TYPE_EVENT_JSON, b"hello").unwrap();
    let mut decoder = FrameDecoder::default();
    let mut emitted = Vec::new();
    for byte in encoded {
        emitted.extend(decoder.feed(&[byte]).unwrap());
    }
    assert_eq!(emitted.len(), 1);
    assert_eq!(emitted[0].payload, b"hello");
}

#[test]
fn bad_magic_throws_test_bad_magic_throws() {
    let bytes: Vec<u8> = (0..12).collect();
    assert_eq!(
        FrameDecoder::default().feed(&bytes),
        Err(DecodeError::BadMagic)
    );
}

#[test]
fn unsupported_version_throws_test_unsupported_version_throws() {
    let bytes = [0x42, 0x4c, 0x54, 0x31, 0x99, 0x01, 0, 0, 0, 0, 0, 0];
    assert_eq!(
        FrameDecoder::default().feed(&bytes),
        Err(DecodeError::UnsupportedVersion(0x99))
    );
}

#[test]
fn unknown_message_type_is_skipped_test_unknown_message_type_is_skipped_without_desync() {
    let mut stream = vec![
        0x42, 0x4c, 0x54, 0x31, 0x01, 0x09, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00,
    ];
    stream.extend([0xff, 0xfe, 0xfd]);
    stream.extend(encode_message(TYPE_CONTROL_JSON, b"{}").unwrap());
    let messages = FrameDecoder::default().feed(&stream).unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].message_type, MessageType::ControlJson);
}

#[test]
fn payload_above_cap_rejected_test_payload_above_cap_rejected() {
    let header = [
        0x42, 0x4c, 0x54, 0x31, 0x01, 0x01, 0x00, 0x00, 0x64, 0x00, 0x00, 0x00,
    ];
    assert_eq!(
        FrameDecoder::new(8).feed(&header),
        Err(DecodeError::PayloadTooLarge {
            length: 100,
            max: 8
        })
    );
}

// MARK: - TerminalAgentE2ETests (가짜 데몬)

#[test]
fn daemon_mode_start_stop_keeps_sessions_test_supervisor_daemon_mode_start_and_stop_keeps_sessions()
{
    let dir = ShortTempDir::new("daemon");
    let launcher = FakeLauncher::default();
    let connector = beamlink_host::terminal::DaemonSocketConnector {
        state_directory: dir.path().to_path_buf(),
        socket_path: dir.socket(),
        socket_timeout: Duration::from_secs(5),
        launcher: Box::new(launcher.clone()),
        legacy_agent: None,
    };
    let supervisor = RuntimeSupervisor::new(
        vec![Box::new(connector)],
        Duration::from_secs(5),
        quiet_diagnostics(),
    );
    supervisor
        .start()
        .expect("launches the daemon and connects");
    assert!(supervisor.is_running());
    assert_eq!(lock(&launcher.launches).len(), 1);
    let created = supervisor
        .request("terminal.create", &fields(&[("label", s("daemon-smoke"))]))
        .unwrap();
    let id = created
        .get("terminal")
        .and_then(|t| t.get("terminalId"))
        .and_then(Json::as_str)
        .unwrap()
        .to_string();

    supervisor.stop();
    assert!(
        wait_for(Duration::from_secs(5), || !supervisor.is_running()),
        "stop should drop the link"
    );

    supervisor.start().expect("reattaches to the same daemon");
    assert_eq!(
        lock(&launcher.launches).len(),
        1,
        "a live daemon is reused, not relaunched"
    );
    let listed = supervisor.request("terminal.list", &[]).unwrap();
    let ids: Vec<&str> = match listed.get("terminals") {
        Some(Json::Array(items)) => items
            .iter()
            .filter_map(|t| t.get("terminalId").and_then(Json::as_str))
            .collect(),
        _ => vec![],
    };
    assert!(
        ids.contains(&id.as_str()),
        "session must survive a link drop: {ids:?}"
    );
    supervisor.stop();
}

// MARK: - TerminalRuntimeHostTests

#[test]
fn daemon_arguments_use_state_dir_socket_test_daemon_arguments_use_the_state_dir_socket() {
    let state = PathBuf::from("/tmp/bl-state");
    let socket = beamlink_host::terminal::runtime_socket_path(&state);
    assert_eq!(
        daemon_arguments(&state, &socket),
        [
            "--state-dir",
            "/tmp/bl-state",
            "--ipc",
            "socket",
            "--socket-path",
            "/tmp/bl-state/runtime.sock"
        ]
    );
}

// MARK: - TerminalSessionStateErrorTests

#[test]
fn start_failed_message_carries_cause_test_start_failed_localized_description_carries_cause() {
    // 기동 실패는 감독자 오류 문구를 그대로 실어 폰에 RUNTIME_START_FAILED 로 간다.
    let supervisor = RuntimeSupervisor::new(
        vec![Box::new(beamlink_host::terminal::ChildProcessConnector {
            state_directory: std::env::temp_dir().join("blt-never-created"),
            binary: RuntimeBinarySearch {
                configured: Some(PathBuf::from(
                    "/Applications/BeamLink.app/Contents/Resources/bin/beamlink-terminal-runtime-missing",
                )),
                ..RuntimeBinarySearch::default()
            },
        })],
        Duration::from_secs(1),
        quiet_diagnostics(),
    );
    let error = supervisor.start().unwrap_err();
    let detail = format!("terminal runtime failed to start: {error}");
    assert!(detail.contains("runtimeBinaryNotFound"), "{detail}");
    assert!(!detail.contains("error 0."), "{detail}");
}

// MARK: - TerminalHostToolsTests(다운로드 경로 해석만)

#[test]
fn stream_download_resolver_never_escapes_root_test_stream_download_resolver_never_escapes_terminal_root()
 {
    let base = ShortTempDir::new("dlroot");
    let root = base.path().join("root");
    let outside = base.path().join("outside");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let note = root.join("note.txt");
    std::fs::write(&note, "note\n").unwrap();
    let root_text = root.to_str().unwrap();
    let resolved = resolve_existing_download_path(note.to_str().unwrap(), root_text).unwrap();
    assert_eq!(
        PathBuf::from(&resolved).canonicalize().unwrap(),
        note.canonicalize().unwrap()
    );

    let escape =
        resolve_existing_download_path(outside.join("secret.txt").to_str().unwrap(), root_text);
    assert!(matches!(escape, Err(HostToolError::Tool { ref code, .. }) if code == "ROOT_ESCAPE"));

    std::fs::write(outside.join("secret.txt"), "outside\n").unwrap();
    let link = root.join("download-escape");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    let escape =
        resolve_existing_download_path(link.join("secret.txt").to_str().unwrap(), root_text);
    assert!(matches!(escape, Err(HostToolError::Tool { ref code, .. }) if code == "ROOT_ESCAPE"));
}
