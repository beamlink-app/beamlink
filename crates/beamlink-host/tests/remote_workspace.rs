//! 원격 머신 3단계(원격 머신 계획) — Host 의 지원 확인(A)·원격 워크스페이스 모드(B)·앱 소유 기능(C).
//!
//! 실제 런타임 소켓에는 붙지 않는다: Host 런타임 링크는 임시 폴더의 가짜 런타임(runtime.sock), 워크스페이스 모드는
//! 같은 폴더의 가짜 gui.sock 에 붙는다. 전송은 기록 전송(QUIC 없음).

mod terminal_support;

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use beamlink_host::terminal::{
    AppCallBroker, AppCallHandler, BridgeConfig, RAW_BURST_MAX, RAW_BURST_MIN,
    RAW_BYTES_IN_FLIGHT_LIMIT, RAW_CONGESTION_BYTES, RuntimeSupervisor, TerminalBridge,
    TerminalSessionTransport, WebUrls,
};
use beamlink_protocol::{ControlMessageType, Json, TerminalFrameKind, Uuid, parse_json};
use terminal_support::{
    FakeGui, FakeRuntime, RecordingTransport, ShortTempDir, bridge_config, error_code, is_ok, lock,
    next_request_id, quiet_diagnostics, raw_payload, socket_connector, terminal_request, wait_for,
};

const WAIT: Duration = Duration::from_secs(10);

struct Rig {
    _dir: ShortTempDir,
    fake: FakeRuntime,
    gui: FakeGui,
    bridge: TerminalBridge,
    web_urls: WebUrls,
    _supervisor: Arc<RuntimeSupervisor>,
}

impl Rig {
    fn new(label: &str, app_calls: Option<Arc<dyn AppCallHandler>>) -> Self {
        let dir = ShortTempDir::new(label);
        let fake = FakeRuntime::new();
        fake.listen(&dir.socket());
        let gui = FakeGui::default();
        gui.listen(&dir.path().join("gui.sock"));
        let supervisor = Arc::new(RuntimeSupervisor::new(
            vec![Box::new(socket_connector(&dir))],
            Duration::from_secs(5),
            quiet_diagnostics(),
        ));
        let web_urls = WebUrls::default();
        let config = BridgeConfig {
            gui_socket: Some(dir.path().join("gui.sock")),
            app_calls,
            web_urls: web_urls.clone(),
            ..bridge_config("/Users/demo")
        };
        let bridge = TerminalBridge::new(Arc::clone(&supervisor), None, config);
        let before = fake.connections();
        supervisor.start().expect("supervisor connects");
        assert!(wait_for(WAIT, || fake.connections() > before));
        Self {
            _dir: dir,
            fake,
            gui,
            bridge,
            web_urls,
            _supervisor: supervisor,
        }
    }

    fn link(&self, id: u64) -> Arc<RecordingTransport> {
        let transport = RecordingTransport::new();
        self.bridge.link_started(
            id,
            transport.clone() as Arc<dyn TerminalSessionTransport>,
            Some(format!("device-{id}")),
        );
        transport
    }

    fn command(&self, link: u64, transport: &RecordingTransport, payload: &str) -> Option<Json> {
        let request_id = next_request_id();
        self.bridge
            .handle_on(link, terminal_request(request_id, payload));
        reply(transport, request_id)
    }
}

fn reply(transport: &RecordingTransport, request_id: Uuid) -> Option<Json> {
    let mut text = None;
    wait_for(WAIT, || {
        text = transport.response_text(request_id);
        text.is_some()
    });
    text.map(|text| parse_json(text.as_bytes()).expect("envelope json"))
}

fn data<'a>(envelope: &'a Option<Json>, key: &str) -> Option<&'a Json> {
    envelope.as_ref()?.get("data")?.get(key)
}

/// A: 지원 확인은 `workspace`·`app` 를 성공 봉투로 알린다.
#[test]
fn host_capabilities_lists_workspace_and_app() {
    let rig = Rig::new("caps", None);
    let mac = rig.link(1);
    let reply = rig.command(1, &mac, r#"{"type":"host.capabilities"}"#);
    assert!(is_ok(&reply), "{reply:?}");
    assert_eq!(
        data(&reply, "capabilities"),
        Some(&Json::Array(vec![
            Json::String("workspace".into()),
            Json::String("app".into()),
            Json::String("frames".into())
        ]))
    );
    // 런타임에는 가지 않는다.
    assert!(
        !rig.fake
            .commands()
            .contains(&"host.capabilities".to_string())
    );
}

/// 웹 접속 주소: 부모 앱이 알리기 전·끈 뒤에는 빈 배열, 알린 뒤에는 그 주소를 폰 연결에도 답한다.
#[test]
fn host_capabilities_carry_the_web_urls_to_phones() {
    let rig = Rig::new("weburls", None);
    let phone = rig.link(2);
    let urls = |rig: &Rig| {
        let reply = rig.command(2, &phone, r#"{"type":"host.capabilities"}"#);
        assert!(is_ok(&reply), "{reply:?}");
        data(&reply, "webUrls").cloned()
    };
    assert_eq!(urls(&rig), Some(Json::Array(Vec::new())));

    rig.web_urls.set(vec![
        "http://100.64.0.10:8485".into(),
        "http://mac.local:8485".into(),
    ]);
    assert_eq!(
        urls(&rig),
        Some(Json::Array(vec![
            Json::String("http://100.64.0.10:8485".into()),
            Json::String("http://mac.local:8485".into()),
        ]))
    );

    rig.web_urls.set(Vec::new());
    assert_eq!(urls(&rig), Some(Json::Array(Vec::new())));
}

/// B 허용 목록: 모드 전에는 gui.sock 전용 명령이 막히고, 켠 뒤에는 그 연결에만 열린다. 관리 명령은 계속 금지.
#[test]
fn workspace_mode_widens_the_allowlist_only_for_that_link() {
    let rig = Rig::new("allow", None);
    let mac = rig.link(1);
    let phone = rig.link(2);
    for command in [
        "terminal.stream.open",
        "terminal.write",
        "terminal.statuses",
        "runtime.info",
    ] {
        let refused = rig.command(
            1,
            &mac,
            &format!(r#"{{"type":"{command}","terminalId":"w_1"}}"#),
        );
        assert_eq!(
            error_code(&refused).as_deref(),
            Some("INVALID_REQUEST"),
            "{command} before"
        );
    }
    let enabled = rig.command(1, &mac, r#"{"type":"host.workspace.enable"}"#);
    assert!(is_ok(&enabled), "{enabled:?}");
    assert!(wait_for(WAIT, || rig.gui.accepted.load(Ordering::SeqCst) == 1));
    // 다시 켜도 그 클라이언트 그대로.
    assert!(is_ok(&rig.command(
        1,
        &mac,
        r#"{"type":"host.workspace.enable"}"#
    )));
    assert_eq!(rig.gui.accepted.load(Ordering::SeqCst), 1);

    for command in ["terminal.statuses", "runtime.info", "terminal.list"] {
        let answered = rig.command(1, &mac, &format!(r#"{{"type":"{command}"}}"#));
        assert!(is_ok(&answered), "{command}: {answered:?}");
        assert_eq!(
            data(&answered, "via").and_then(Json::as_str),
            Some("gui"),
            "{command} goes to the link's gui.sock client"
        );
    }
    for admin in [
        "runtime.shutdown",
        "workspace.meta.set",
        "terminal.release_all",
    ] {
        let refused = rig.command(1, &mac, &format!(r#"{{"type":"{admin}"}}"#));
        assert_eq!(
            error_code(&refused).as_deref(),
            Some("INVALID_REQUEST"),
            "{admin} after"
        );
    }
    assert!(
        rig.gui.commands().iter().all(|command| ![
            "runtime.shutdown",
            "workspace.meta.set",
            "terminal.release_all"
        ]
        .contains(&command.as_str())),
        "{:?}",
        rig.gui.commands()
    );
    // 다른 연결(폰)은 모드 밖 그대로: gui 전용 명령은 막히고 런타임 요청은 Host 런타임 링크로 간다.
    let refused = rig.command(2, &phone, r#"{"type":"terminal.statuses"}"#);
    assert_eq!(error_code(&refused).as_deref(), Some("INVALID_REQUEST"));
    let listed = rig.command(2, &phone, r#"{"type":"terminal.list"}"#);
    assert!(is_ok(&listed), "{listed:?}");
    assert_eq!(data(&listed, "via"), None);
}

/// B 원시 스트림: gui.sock 0x04 payload 가 그 연결의 0x03 스트림에 kind 0x04 레코드로 바이트 그대로 순서대로 실리고,
/// gui 이벤트는 그 연결에만, 런타임 방송 이벤트는 폰에만 간다(중복 없음). 폰은 원시 레코드를 받지 않는다.
#[test]
fn raw_stream_and_events_reach_only_the_workspace_link() {
    let rig = Rig::new("raw", None);
    let mac = rig.link(1);
    let phone = rig.link(2);
    assert!(is_ok(&rig.command(
        1,
        &mac,
        r#"{"type":"host.workspace.enable"}"#
    )));
    let opened = rig.command(
        1,
        &mac,
        r#"{"type":"terminal.stream.open","terminalId":"w_1"}"#,
    );
    assert!(is_ok(&opened), "{opened:?}");
    assert!(wait_for(WAIT, || mac.frames_for("w_1").len() == 2));
    let frames = mac.frames_for("w_1");
    assert!(
        frames
            .iter()
            .all(|frame| frame.kind == TerminalFrameKind::Raw)
    );
    assert_eq!(
        frames.iter().map(|frame| frame.seq).collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert!(
        frames
            .iter()
            .all(|frame| frame.cols == 0 && frame.rows == 0)
    );
    assert_eq!(
        frames[0].payload,
        raw_payload(1, "w_1", 80, 24, b"\x1b[2Jhello")
    );
    assert_eq!(frames[1].payload, raw_payload(2, "w_1", 0, 0, b" world"));
    // 와이어 kind 바이트가 0x04 다(헤더: recordLength 4 + version 2 + kind 1).
    assert_eq!(frames[0].encode()[6], 0x04);
    assert!(mac.opened() >= 1, "enabling opens the link's 0x03 stream");

    assert!(wait_for(WAIT, || !mac.events_of("agent.status").is_empty()));
    assert_eq!(
        mac.events_of("agent.status")[0]
            .get("from")
            .and_then(Json::as_str),
        Some("gui")
    );
    rig.fake
        .emit_event(r#"{"type":"agent.status","terminalId":"w_1","from":"runtime"}"#);
    assert!(wait_for(WAIT, || !phone
        .events_of("agent.status")
        .is_empty()));
    thread::sleep(Duration::from_millis(100));
    assert!(
        mac.events_of("agent.status")
            .iter()
            .all(|event| event.get("from").and_then(Json::as_str) == Some("gui")),
        "the workspace link does not get the runtime broadcast twice"
    );
    assert!(
        phone
            .events_of("agent.status")
            .iter()
            .all(|event| { event.get("from").and_then(Json::as_str) == Some("runtime") })
    );
    assert!(phone.frames().is_empty(), "phones never get raw records");
}

/// B 혼잡: 미송신이 상한을 넘으면 원시 바이트를 버리지 않고 그 터미널 스트림을 닫은 뒤 `terminal.stream.ended` 로
/// 다시 열게 한다. 다시 열면 새 sync 부터 다시 실린다.
#[test]
fn raw_backpressure_closes_the_stream_and_asks_for_a_reopen() {
    let rig = Rig::new("pressure", None);
    let mac = rig.link(1);
    assert!(is_ok(&rig.command(
        1,
        &mac,
        r#"{"type":"host.workspace.enable"}"#
    )));
    mac.set_in_flight(RAW_BYTES_IN_FLIGHT_LIMIT);
    assert!(is_ok(&rig.command(
        1,
        &mac,
        r#"{"type":"terminal.stream.open","terminalId":"w_9"}"#
    )));
    assert!(wait_for(WAIT, || !mac
        .events_of("terminal.stream.ended")
        .is_empty()));
    assert_eq!(
        mac.events_of("terminal.stream.ended")[0]
            .get("terminalId")
            .and_then(Json::as_str),
        Some("w_9")
    );
    assert!(wait_for(WAIT, || rig
        .gui
        .commands()
        .contains(&"terminal.stream.close".to_string())));
    thread::sleep(Duration::from_millis(100));
    assert!(mac.frames_for("w_9").is_empty(), "nothing partial was sent");
    assert_eq!(
        mac.events_of("terminal.stream.ended").len(),
        1,
        "one ended event per close"
    );

    mac.set_in_flight(0);
    assert!(is_ok(&rig.command(
        1,
        &mac,
        r#"{"type":"terminal.stream.open","terminalId":"w_9"}"#
    )));
    assert!(wait_for(WAIT, || mac.frames_for("w_9").len() == 2));
    assert_eq!(
        mac.frames_for("w_9")[0].payload[0],
        1,
        "reopen starts with a sync"
    );
}

/// 그림 다시 보내기 몰림(결함 beamlink-mac-mxorhqadvwt): 스트림을 열면 런타임이 화면 속 그림을 수 MB 다시 보낸다
/// (xita 세션 5.8 MB 실측). 그 몰림으로 미송신이 옛 상한(8 MiB)에 닿아도 닫지 않고 보낸다 — 닫으면 다시 열 때 또
/// 같은 몰림이 와 닫힘·열기가 초당 수 회 돌고 입력 에코가 버려졌다(Mac 로그 7.3~8.3 MB 에서 반복).
#[test]
fn an_image_replay_burst_does_not_close_the_stream() {
    let rig = Rig::new("burst", None);
    let mac = rig.link(1);
    assert!(is_ok(&rig.command(
        1,
        &mac,
        r#"{"type":"host.workspace.enable"}"#
    )));
    mac.set_in_flight(8 * 1024 * 1024);
    assert!(is_ok(&rig.command(
        1,
        &mac,
        r#"{"type":"terminal.stream.open","terminalId":"w_9"}"#
    )));
    assert!(wait_for(WAIT, || mac.frames_for("w_9").len() == 2));
    assert_eq!(
        mac.frames_for("w_9")[0].payload[0],
        1,
        "starts with the sync"
    );
    thread::sleep(Duration::from_millis(100));
    assert!(
        mac.events_of("terminal.stream.ended").is_empty(),
        "an 8 MiB backlog is a burst, not a stuck connection"
    );
    assert!(
        !rig.gui
            .commands()
            .contains(&"terminal.stream.close".to_string()),
        "the runtime stream stays open"
    );
}

/// rawResync 클라이언트: 혼잡하면 스트림을 닫지 않고 그 터미널 바이트를 건너뛰다가,
/// 미송신이 비워지면 Host 가 스스로 다시 구독한다(직전 그림 세대를 keepImages 로). 클라이언트는 다시 열 필요가
/// 없다 — stream.ended 없이 새 sync 를 받는다.
#[test]
fn a_resync_client_gets_a_fresh_sync_without_reopening() {
    let rig = Rig::new("resync", None);
    let mac = rig.link(1);
    assert!(is_ok(&rig.command(
        1,
        &mac,
        r#"{"type":"host.workspace.enable","features":["rawResync"]}"#
    )));
    assert!(is_ok(&rig.command(
        1,
        &mac,
        r#"{"type":"terminal.stream.open","terminalId":"w_9"}"#
    )));
    assert!(wait_for(WAIT, || mac.frames_for("w_9").len() == 2));

    // 막힌 링크: 다시 여는 sync 도 보낼 수 없다 → 건너뛰기. 닫지도, 클라이언트에 알리지도 않는다.
    mac.set_in_flight(RAW_BYTES_IN_FLIGHT_LIMIT);
    assert!(is_ok(&rig.command(
        1,
        &mac,
        r#"{"type":"terminal.stream.open","terminalId":"w_9"}"#
    )));
    let opens = |rig: &Rig| {
        rig.gui
            .commands()
            .iter()
            .filter(|c| *c == "terminal.stream.open")
            .count()
    };
    assert!(wait_for(WAIT, || opens(&rig) == 2));
    thread::sleep(Duration::from_millis(150));
    assert_eq!(mac.frames_for("w_9").len(), 2, "skipped while congested");
    assert_eq!(opens(&rig), 2, "no resync before the link drains");

    // 비워지면 Host 가 스스로 다시 구독하고, 새 sync 부터 다시 보낸다.
    mac.set_in_flight(0);
    assert!(wait_for(WAIT, || opens(&rig) == 3));
    assert!(wait_for(WAIT, || mac.frames_for("w_9").len() == 4));
    assert_eq!(
        mac.frames_for("w_9")[2].payload[0],
        1,
        "resync starts with a sync"
    );
    // 다시 연 sync·그림 몰림 자체를 건너뛰었다: 클라이언트 그림이 모자랄 수 있어 그림까지 다시 받는다.
    assert_eq!(
        last_open(&rig).get("keepImages").and_then(Json::integer),
        None,
        "a skipped burst asks for the images again"
    );
    assert!(
        mac.events_of("terminal.stream.ended").is_empty(),
        "the client never reopens"
    );
    assert!(
        !rig.gui
            .commands()
            .contains(&"terminal.stream.close".to_string()),
        "the runtime stream is replaced, not closed"
    );

    // 몰림이 다 지나간 뒤의 평범한 혼잡: 그림은 이미 다 보냈으니 재동기는 keepImages(세대 7)로 그림을 빼고 받는다.
    thread::sleep(RAW_BURST_MIN * 2);
    rig.gui.emit_raw(2, "w_9", b" live");
    assert!(wait_for(WAIT, || mac.frames_for("w_9").len() == 5));
    mac.set_in_flight(2 * RAW_CONGESTION_BYTES);
    rig.gui.emit_raw(2, "w_9", b" more");
    thread::sleep(Duration::from_millis(100));
    assert_eq!(
        mac.frames_for("w_9").len(),
        5,
        "congested output is skipped"
    );
    mac.set_in_flight(0);
    assert!(wait_for(WAIT, || opens(&rig) == 4));
    assert_eq!(
        last_open(&rig).get("keepImages").and_then(Json::integer),
        Some(7),
        "asks to keep the images it already sent"
    );
    assert!(wait_for(WAIT, || mac.frames_for("w_9").len() == 7));
    assert!(mac.events_of("terminal.stream.ended").is_empty());

    // 몰림 뒤에도 출력이 이어져 미송신이 평소 상한 위에 머물면: 잠깐은 보내지만 RAW_BURST_MAX 가 지나면 건너뛴다.
    // 몰림 자체는 다 보냈으므로 그림은 유지하게 한다.
    mac.set_in_flight(2 * RAW_CONGESTION_BYTES);
    rig.gui.emit_raw(2, "w_9", b" burst");
    assert!(wait_for(WAIT, || mac.frames_for("w_9").len() == 8));
    thread::sleep(RAW_BURST_MAX);
    rig.gui.emit_raw(2, "w_9", b" sustained");
    thread::sleep(Duration::from_millis(100));
    assert_eq!(
        mac.frames_for("w_9").len(),
        8,
        "the burst allowance ends even while output continues"
    );
    mac.set_in_flight(0);
    assert!(wait_for(WAIT, || opens(&rig) == 5));
    assert_eq!(
        last_open(&rig).get("keepImages").and_then(Json::integer),
        Some(7),
        "the images were already sent"
    );
}

/// 화면 속 그림이 몰림 상한보다 크다(그림 14장, 87 MB 실측): 두 번 못 보내면 그다음 재동기부터 그림을 빼고 받는다.
/// 전에는 비워질 때마다 그림을 처음부터 다시 보내, 그 터미널을 열어 둔 동안 회선이 계속 찼다.
#[test]
fn images_over_the_burst_limit_are_not_resent_forever() {
    let rig = Rig::new("huge-images", None);
    let mac = rig.link(1);
    assert!(is_ok(&rig.command(
        1,
        &mac,
        r#"{"type":"host.workspace.enable","features":["rawResync"]}"#
    )));
    mac.fill_after_sync(RAW_BYTES_IN_FLIGHT_LIMIT);
    assert!(is_ok(&rig.command(
        1,
        &mac,
        r#"{"type":"terminal.stream.open","terminalId":"w_9"}"#
    )));
    let opens = |rig: &Rig| {
        rig.gui
            .commands()
            .iter()
            .filter(|c| *c == "terminal.stream.open")
            .count()
    };
    let mut kept = Vec::new();
    for round in 2..=5 {
        // 이번 구독의 응답(그림 세대)까지 처리된 뒤에 비운다.
        thread::sleep(Duration::from_millis(100));
        mac.set_in_flight(0);
        assert!(wait_for(WAIT, || opens(&rig) == round), "round {round}");
        kept.push(last_open(&rig).get("keepImages").and_then(Json::integer));
    }
    assert_eq!(
        kept,
        [None, Some(7), Some(7), Some(7)],
        "one full retry, then only the screen"
    );
    assert!(mac.events_of("terminal.stream.ended").is_empty());

    // 클라이언트가 그 터미널을 새로 열면 처음부터 다시 시도한다.
    thread::sleep(Duration::from_millis(100));
    assert!(is_ok(&rig.command(
        1,
        &mac,
        r#"{"type":"terminal.stream.open","terminalId":"w_9"}"#
    )));
    thread::sleep(Duration::from_millis(100));
    mac.set_in_flight(0);
    assert!(wait_for(WAIT, || opens(&rig) >= 7));
    thread::sleep(Duration::from_millis(100));
    assert_eq!(
        opens(&rig),
        7,
        "the resync that was waiting before the reopen steps aside"
    );
    assert_eq!(
        last_open(&rig).get("keepImages").and_then(Json::integer),
        None
    );

    // 원격 연결의 구독은 그림을 압축해 달라고 한다(클라이언트가 연 것, Host 가 다시 연 것 모두).
    assert!(
        lock_requests(&rig)
            .iter()
            .filter(|r| r.get("type").and_then(Json::as_str) == Some("terminal.stream.open"))
            .all(|r| r.get("compressImages") == Some(&Json::Bool(true))),
        "every open asks for compressed images"
    );
}

fn last_open(rig: &Rig) -> Json {
    lock_requests(rig)
        .into_iter()
        .filter(|r| r.get("type").and_then(Json::as_str) == Some("terminal.stream.open"))
        .last()
        .expect("an open")
}

fn lock_requests(rig: &Rig) -> Vec<Json> {
    rig.gui
        .requests
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// B 혼잡 반복 막기: 상한으로 닫은 터미널을 미송신이 여전히 높은 채 다시 열면, 내려올 때까지 다시 열기를
/// 런타임에 넘기지 않는다(닫힘·열기·전체 sync 반복으로 CPU 를 태우지 않게). 내려오면 넘기고 새 sync 부터 보낸다.
#[test]
fn a_reopen_waits_until_the_backlog_drains() {
    let rig = Rig::new("drain", None);
    let mac = rig.link(1);
    assert!(is_ok(&rig.command(
        1,
        &mac,
        r#"{"type":"host.workspace.enable"}"#
    )));
    mac.set_in_flight(RAW_BYTES_IN_FLIGHT_LIMIT);
    assert!(is_ok(&rig.command(
        1,
        &mac,
        r#"{"type":"terminal.stream.open","terminalId":"w_9"}"#
    )));
    assert!(wait_for(WAIT, || !mac
        .events_of("terminal.stream.ended")
        .is_empty()));
    let opens = |rig: &Rig| {
        rig.gui
            .commands()
            .iter()
            .filter(|c| *c == "terminal.stream.open")
            .count()
    };
    assert_eq!(opens(&rig), 1);

    // 아직 밀려 있다: 다시 열기는 붙잡힌다(런타임에 두 번째 open 이 가지 않는다). 그 사이 내려가면 넘긴다.
    let drained = {
        let mac = mac.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(400));
            assert_eq!(
                mac.events_of("terminal.stream.ended").len(),
                1,
                "no close loop"
            );
            mac.set_in_flight(0);
        })
    };
    let started = std::time::Instant::now();
    assert!(is_ok(&rig.command(
        1,
        &mac,
        r#"{"type":"terminal.stream.open","terminalId":"w_9"}"#
    )));
    assert!(
        started.elapsed() >= Duration::from_millis(300),
        "the reopen was answered only after the backlog drained"
    );
    drained.join().unwrap();
    assert_eq!(opens(&rig), 2);
    assert!(wait_for(WAIT, || mac.frames_for("w_9").len() == 2));
    assert_eq!(
        mac.frames_for("w_9")[0].payload[0],
        1,
        "reopen starts with a sync"
    );
    assert_eq!(mac.events_of("terminal.stream.ended").len(), 1);
}

/// B 수명: 연결이 끝나면 그 연결 전용 gui.sock 클라이언트를 닫는다.
#[test]
fn ending_the_link_closes_its_gui_client() {
    let rig = Rig::new("end", None);
    let mac = rig.link(1);
    assert!(is_ok(&rig.command(
        1,
        &mac,
        r#"{"type":"host.workspace.enable"}"#
    )));
    assert!(wait_for(WAIT, || rig.gui.accepted.load(Ordering::SeqCst) == 1));
    rig.bridge.link_ended(1);
    assert!(wait_for(WAIT, || rig.gui.closed.load(Ordering::SeqCst) == 1));
}

/// C: `app.call` 이 부모 앱 줄로 나가고 앱의 답이 같은 request_id 로 돌아온다. 답이 없으면 API_TIMEOUT, 앱이 없으면
/// TOOL_UNAVAILABLE, 형식이 틀리면 INVALID_REQUEST.
#[test]
fn app_calls_round_trip_through_the_parent_app() {
    let lines = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = Arc::clone(&lines);
    let broker = Arc::new(AppCallBroker::new(Arc::new(move |line| {
        lock(&sink).push(line)
    })));
    let rig = Rig::new("app", Some(broker.clone() as Arc<dyn AppCallHandler>));
    let mac = rig.link(1);

    // 가짜 앱: 줄을 읽어 답한다.
    let answering = Arc::clone(&broker);
    let watched = Arc::clone(&lines);
    let app = thread::spawn(move || {
        assert!(wait_for(WAIT, || !lock(&watched).is_empty()));
        let line = lock(&watched)[0].clone();
        let call = parse_json(line.as_bytes()).unwrap();
        assert_eq!(
            call.get("event").and_then(Json::as_str),
            Some("beamlink_app_call")
        );
        assert_eq!(
            call.get("deviceId").and_then(Json::as_str),
            Some("device-1")
        );
        assert_eq!(
            call.get("method").and_then(Json::as_str),
            Some("sidebar.get")
        );
        assert_eq!(
            call.get("params")
                .and_then(|p| p.get("x"))
                .and_then(Json::integer),
            Some(7)
        );
        let id = call.get("callId").and_then(Json::as_str).unwrap();
        assert!(answering.reply(id, r#"{"ok":true,"data":{"groups":[]}}"#.into()));
    });
    let answered = rig.command(
        1,
        &mac,
        r#"{"type":"app.call","method":"sidebar.get","params":{"x":7}}"#,
    );
    app.join().unwrap();
    assert!(is_ok(&answered), "{answered:?}");
    assert_eq!(data(&answered, "groups"), Some(&Json::Array(Vec::new())));

    let malformed = rig.command(1, &mac, r#"{"type":"app.call","params":{}}"#);
    assert_eq!(error_code(&malformed).as_deref(), Some("INVALID_REQUEST"));

    // 너무 큰 답은 RESPONSE_TOO_LARGE(조용히 버리지 않는다).
    let big_lines = Arc::new(Mutex::new(Vec::<String>::new()));
    let big_sink = Arc::clone(&big_lines);
    let big = Arc::new(AppCallBroker::new(Arc::new(move |line| {
        lock(&big_sink).push(line)
    })));
    let rig_big = Rig::new("app-big", Some(big.clone() as Arc<dyn AppCallHandler>));
    let mac_big = rig_big.link(1);
    let answering = Arc::clone(&big);
    let app = thread::spawn(move || {
        assert!(wait_for(WAIT, || !lock(&big_lines).is_empty()));
        let call = parse_json(lock(&big_lines)[0].as_bytes()).unwrap();
        let id = call
            .get("callId")
            .and_then(Json::as_str)
            .unwrap()
            .to_string();
        let text = "x".repeat(300 * 1024);
        answering.reply(&id, format!(r#"{{"ok":true,"data":{{"text":"{text}"}}}}"#));
    });
    let too_large = rig_big.command(
        1,
        &mac_big,
        r#"{"type":"app.call","method":"ext.dispatch"}"#,
    );
    app.join().unwrap();
    assert_eq!(
        error_code(&too_large).as_deref(),
        Some("RESPONSE_TOO_LARGE")
    );
}

#[test]
fn app_calls_time_out_and_need_a_parent_app() {
    let silent = Arc::new(AppCallBroker::with_timeout(
        Arc::new(|_| {}),
        Duration::from_millis(200),
    ));
    let rig = Rig::new("timeout", Some(silent as Arc<dyn AppCallHandler>));
    let mac = rig.link(1);
    let timed_out = rig.command(1, &mac, r#"{"type":"app.call","method":"sidebar.get"}"#);
    assert_eq!(error_code(&timed_out).as_deref(), Some("API_TIMEOUT"));

    let without_app = Rig::new("no-app", None);
    let mac = without_app.link(1);
    let unavailable = without_app.command(1, &mac, r#"{"type":"app.call","method":"sidebar.get"}"#);
    assert_eq!(
        error_code(&unavailable).as_deref(),
        Some("TOOL_UNAVAILABLE")
    );
}

/// 폰 경로 불변: 새 명령을 보내지 않는 연결은 전과 같은 control·0x03 흐름(렌더된 snapshot·delta, 방송 이벤트)만 받는다.
#[test]
fn phone_links_keep_the_rendered_frame_path() {
    let rig = Rig::new("phone", None);
    let phone = rig.link(1);
    rig.bridge.handle_on(
        1,
        beamlink_protocol::ControlMessage::new(ControlMessageType::TerminalStreamStart),
    );
    let created = rig.command(1, &phone, r#"{"type":"terminal.create","cwd":"/tmp"}"#);
    let id = created
        .as_ref()
        .and_then(|c| c.get("data"))
        .and_then(|d| d.get("terminal"))
        .and_then(|t| t.get("terminalId"))
        .and_then(Json::as_str)
        .expect("terminal id")
        .to_string();
    let attached = rig.command(
        1,
        &phone,
        &format!(r#"{{"type":"terminal.attach","terminalId":"{id}","mode":"control"}}"#),
    );
    assert!(is_ok(&attached), "{attached:?}");
    assert!(wait_for(WAIT, || !phone.frames_for(&id).is_empty()));
    assert!(
        phone
            .frames()
            .iter()
            .all(|frame| frame.kind != TerminalFrameKind::Raw)
    );
    assert_eq!(phone.frames_for(&id)[0].kind, TerminalFrameKind::Snapshot);
    assert_eq!(
        rig.gui.accepted.load(Ordering::SeqCst),
        0,
        "no gui.sock client for phones"
    );
}

/// 화면 프레임 모드: `frames` 를 알린 원격 Mac 연결은 attach 를 폰 경로로 보내 렌더된
/// 프레임을 받는다(원시 레코드 없음). 화면 명령이 아닌 것은 그대로 그 연결의 gui.sock 으로 간다.
#[test]
fn a_frames_client_attaches_like_a_phone() {
    let rig = Rig::new("frames", None);
    let mac = rig.link(1);
    let phone = rig.link(2);
    let enabled = rig.command(
        1,
        &mac,
        r#"{"type":"host.workspace.enable","features":["rawResync","frames"]}"#,
    );
    assert!(is_ok(&enabled), "{enabled:?}");
    let created = rig.command(2, &phone, r#"{"type":"terminal.create","cwd":"/tmp"}"#);
    let id = created
        .as_ref()
        .and_then(|c| c.get("data"))
        .and_then(|d| d.get("terminal"))
        .and_then(|t| t.get("terminalId"))
        .and_then(Json::as_str)
        .expect("terminal id")
        .to_string();
    let attached = rig.command(
        1,
        &mac,
        &format!(r#"{{"type":"terminal.attach","terminalId":"{id}","mode":"control","takeover":true,"cols":80,"rows":24}}"#),
    );
    assert!(is_ok(&attached), "{attached:?}");
    assert_eq!(
        data(&attached, "via"),
        None,
        "attach goes to the runtime link"
    );
    assert!(!rig.gui.commands().contains(&"terminal.attach".to_string()));
    assert!(wait_for(WAIT, || !mac.frames_for(&id).is_empty()));
    assert_eq!(mac.frames_for(&id)[0].kind, TerminalFrameKind::Snapshot);
    assert!(
        mac.frames()
            .iter()
            .all(|frame| frame.kind != TerminalFrameKind::Raw)
    );
    let listed = rig.command(1, &mac, r#"{"type":"terminal.list"}"#);
    assert_eq!(data(&listed, "via").and_then(Json::as_str), Some("gui"));
}

/// B5: 워크스페이스 모드를 켠 연결의 신뢰 기기 id 로 부모 앱에 `beamlink_device_kind {kind:"mac"}` 를 알린다.
/// 모드를 켜지 않은 연결은 아무 줄도 내지 않는다.
#[test]
fn workspace_enable_reports_the_device_kind_to_the_app() {
    let lines = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = Arc::clone(&lines);
    let broker = Arc::new(AppCallBroker::new(Arc::new(move |line| {
        lock(&sink).push(line)
    })));
    let rig = Rig::new("kind", Some(broker as Arc<dyn AppCallHandler>));
    let phone = rig.link(2);
    assert!(is_ok(&rig.command(
        2,
        &phone,
        r#"{"type":"host.capabilities"}"#
    )));
    assert!(
        lock(&lines).is_empty(),
        "no kind line without workspace mode"
    );

    let mac = rig.link(1);
    assert!(is_ok(&rig.command(
        1,
        &mac,
        r#"{"type":"host.workspace.enable"}"#
    )));
    let seen = lock(&lines).clone();
    assert_eq!(seen.len(), 1, "{seen:?}");
    let event = parse_json(seen[0].as_bytes()).unwrap();
    assert_eq!(
        event.get("event").and_then(Json::as_str),
        Some("beamlink_device_kind")
    );
    assert_eq!(
        event.get("deviceId").and_then(Json::as_str),
        Some("device-1")
    );
    assert_eq!(event.get("kind").and_then(Json::as_str), Some("mac"));
}
