//! 터미널 브리지 QUIC 루프백 E2E.
//!
//! 실제 `MsQuicServer`(127.0.0.1, OS 가 고른 포트) 위의 세션 코어 + [`TerminalChannel`] ↔
//! beamlink-quic 루프백 클라이언트(폰 역할) ↔ 임시 폴더 Unix 소켓의 가짜 런타임. 폰이 보낸
//! TERMINAL_* 가 인증 게이트·직렬 큐·브리지·BLT1 링크를 지나 런타임에 닿고, 응답·이벤트는
//! control 스트림으로, 화면 조각은 0x03 터미널 스트림으로 돌아오는지 본다.
//!
//! - 실제 Host 포트 8484 는 바인드하지 않는다. 런타임 소켓·신뢰 파일은 시험이 만든 임시
//!   폴더에만 있다(실제 `~/Library/Application Support/BeamLink` 는 건드리지 않는다).
//! - 실제 런타임 바이너리 상대 확인은 사용자 허락 뒤(포팅 W7).
//! - 루프백은 실제로 돌아야 의미가 있어서 pinned dylib 이 없으면 건너뛰지 않고 실패한다.
//!
//! 클라이언트 하네스는 beamlink-quic 의 것을 그대로 재사용한다(사본 없음). 그 하네스가 FFI 를
//! 쓰므로 이 테스트 crate 에서만 unsafe lint 를 푼다 — 이 파일 자체에는 unsafe 가 없다.
#![allow(unsafe_code)]

mod common;
#[path = "../../beamlink-quic/tests/support/mod.rs"]
mod support;
mod terminal_support;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use beamlink_host::terminal::{
    ConnectorFactory, DaemonSocketConnector, RuntimeConnector, TerminalChannel,
    TerminalChannelConfig,
};
use beamlink_host::testing::{RecordingHost, ScriptedRandom};
use beamlink_host::{
    Clock, ConnectionEvents, DeviceToken, HostSession, HostSessionConfig, HostTransport,
    SystemClock,
};
use beamlink_protocol::{
    ControlCodec, ControlMessage, ControlMessageType as T, Json, TERMINAL_CHANNEL_TAG,
    TerminalFrameKind, TerminalStreamFrame, Uuid, parse_json,
};
use beamlink_quic::{
    BeamLinkTransport, DEFAULT_LISTEN_PORT, MsQuicServer, ServerOptions, TransportConfiguration,
};
use common::{DEVICE, TempDir, WALL_START_US, device_auth, trust_entry, trust_file};
use support::{LoopbackClient, TIMEOUT, split_frames, test_identity, wait_until};
use terminal_support::{
    FakeGui, FakeLauncher, FakeRuntime, ShortTempDir, next_request_id, quiet_diagnostics,
    raw_payload, terminal_request,
};

/// 신뢰 파일에 해시로 들어 있는 기기 토큰(시험 전용 값).
const TOKEN: &str = "w7-terminal-loopback-token";
/// 두 번째 기기(다른 Mac 클라이언트 역할)의 토큰 — 다중 연결 시험용.
const SECOND_TOKEN: &str = "remote-mac-loopback-token";

/// msquic 워커끼리 덜 경쟁하도록 이 파일의 시험은 직렬로 돈다.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 워크트리의 pinned libmsquic. 건너뛰지 않는다.
fn required_library() -> PathBuf {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../third_party/msquic/install/lib/libmsquic.dylib");
    assert!(
        path.exists(),
        "terminal loopback needs libmsquic 2.6.4 at {} (scripts/fetch-msquic.sh && \
         scripts/build-msquic-macos.sh)",
        path.display()
    );
    path
}

/// 드라이버(폴 루프)처럼 `poll_once` 를 돌리며 조건을 기다린다.
fn drive(
    session: &mut HostSession,
    events: &ConnectionEvents,
    mut done: impl FnMut(&HostSession) -> bool,
) -> bool {
    wait_until(TIMEOUT, || {
        let _ = session.poll_once(events);
        done(session)
    })
}

/// 조건 없이 `duration` 동안 폴 루프만 돌린다(아무 일도 없어야 하는 구간).
fn settle(session: &mut HostSession, events: &ConnectionEvents, duration: Duration) {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        let _ = session.poll_once(events);
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// 폰 역할 클라이언트 하나.
struct Phone {
    client: LoopbackClient,
    control: usize,
}

impl Phone {
    fn send(&self, message: &ControlMessage) {
        self.client.send_control(self.control, message);
    }

    /// 지금까지 받은 control 메시지 전부.
    fn messages(&self) -> Vec<ControlMessage> {
        split_frames(&self.client.received(self.control))
            .into_iter()
            .map(|frame| ControlCodec::decode(&frame).expect("server control frame decodes"))
            .collect()
    }

    fn response(&self, request_id: Uuid) -> Option<Json> {
        self.messages()
            .into_iter()
            .find(|message| {
                message.message_type == T::TerminalResponse
                    && message.request_id == Some(request_id)
            })
            .and_then(|message| message.terminal_payload)
            .map(|text| parse_json(text.as_bytes()).expect("envelope json"))
    }

    fn responses(&self) -> usize {
        self.messages()
            .iter()
            .filter(|message| message.message_type == T::TerminalResponse)
            .count()
    }

    /// TERMINAL_EVENT 본문 중 `type` 이 `event_type` 인 것.
    fn events_of(&self, event_type: &str) -> Vec<Json> {
        self.messages()
            .into_iter()
            .filter(|message| message.message_type == T::TerminalEvent)
            .filter_map(|message| parse_json(message.terminal_payload?.as_bytes()).ok())
            .filter(|json| json.get("type").and_then(Json::as_str) == Some(event_type))
            .collect()
    }

    /// Host 가 연 두 번째 bidi 스트림(0x03 터미널 스트림)의 원시 바이트.
    fn terminal_stream_bytes(&self) -> Vec<u8> {
        self.client
            .peer_streams()
            .iter()
            .filter(|stream| !stream.unidirectional)
            .nth(1)
            .map(|stream| self.client.received(stream.handle))
            .unwrap_or_default()
    }

    /// 터미널 스트림의 완성된 레코드(태그 바이트 뒤, recordLength 로 자른다).
    fn terminal_frames(&self) -> Vec<TerminalStreamFrame> {
        let bytes = self.terminal_stream_bytes();
        let Some((&tag, mut rest)) = bytes.split_first() else {
            return Vec::new();
        };
        assert_eq!(
            tag, TERMINAL_CHANNEL_TAG,
            "terminal stream starts with its tag"
        );
        let mut frames = Vec::new();
        while rest.len() >= 4 {
            let length = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
            if rest.len() < 4 + length {
                break;
            }
            frames.push(TerminalStreamFrame::decode(&rest[..4 + length]).expect("terminal frame"));
            rest = &rest[4 + length..];
        }
        frames
    }
}

/// 실제 QUIC 서버 + 세션 코어 + 터미널 채널 + 가짜 런타임.
struct Rig {
    library: PathBuf,
    port: u16,
    server: Arc<MsQuicServer>,
    events: ConnectionEvents,
    session: HostSession,
    channel: TerminalChannel,
    fake: FakeRuntime,
    gui: FakeGui,
    _socket_dir: ShortTempDir,
    _trust_dir: TempDir,
}

fn socket_factory(dir: &ShortTempDir) -> ConnectorFactory {
    let state = dir.path().to_path_buf();
    let socket = dir.socket();
    Arc::new(move || {
        vec![Box::new(DaemonSocketConnector {
            state_directory: state.clone(),
            socket_path: socket.clone(),
            socket_timeout: Duration::from_secs(1),
            legacy_agent: None,
            // 데몬은 시험이 이미 띄웠다 — 다시 띄우려 하면 바로 죽는 런처로 실패시킨다.
            launcher: Box::new(FakeLauncher {
                dies_with: Some(1),
                ..FakeLauncher::default()
            }),
        }) as Box<dyn RuntimeConnector>]
    })
}

impl Rig {
    fn start() -> Self {
        let library = required_library();
        let server = Arc::new(MsQuicServer::new(
            TransportConfiguration::loopback_ephemeral(),
            test_identity(),
            ServerOptions {
                library_path: Some(library.clone()),
                verbose_transport_logging: false,
                diagnostics_sink: Some(Arc::new(|_: &str| {})),
            },
        ));
        let events = ConnectionEvents::new();
        events.install(&server);
        server
            .start_listening()
            .expect("server starts on 127.0.0.1:0");
        let port = server.bound_port().expect("bound port");
        assert_ne!(port, 0);
        assert_ne!(
            port, DEFAULT_LISTEN_PORT,
            "tests must never bind the live host port"
        );

        let socket_dir = ShortTempDir::new("quic");
        let fake = FakeRuntime::new();
        fake.listen(&socket_dir.socket());
        // 원격 워크스페이스 모드(원격 머신 3단계 B)가 붙는 가짜 gui.sock. 모드를 켜지 않는 연결은 닿지 않는다.
        let gui = FakeGui::default();
        gui.listen(&socket_dir.path().join("gui.sock"));
        let channel = TerminalChannel::new(
            server.clone(),
            TerminalChannelConfig {
                connectors: socket_factory(&socket_dir),
                request_timeout: Duration::from_secs(5),
                home_directory: "/Users/demo".into(),
                clock: Arc::new(SystemClock::new()) as Arc<dyn Clock>,
                tools: None,
                events: None,
                diagnostics: quiet_diagnostics(),
                drain_poll_interval: Duration::from_millis(20),
                gui_socket: Some(socket_dir.path().join("gui.sock")),
                app_calls: None,
                web_urls: Default::default(),
            },
        );

        let trust_dir = TempDir::new("terminal-loopback");
        let trust_path = trust_dir.file("trusted_devices.json");
        let device_id = DEVICE
            .hyphenated()
            .encode_upper(&mut Uuid::encode_buffer())
            .to_string();
        std::fs::write(
            &trust_path,
            trust_file(&[
                trust_entry(
                    &device_id,
                    "Galaxy S25",
                    "AA:BB",
                    false,
                    Some(&DeviceToken::hash(TOKEN)),
                ),
                trust_entry(
                    "REMOTE-MAC-1",
                    "Studio",
                    "CC:DD",
                    false,
                    Some(&DeviceToken::hash(SECOND_TOKEN)),
                ),
            ]),
        )
        .expect("write trust file");

        let mut host = RecordingHost::new(WALL_START_US, ScriptedRandom::new(0..=255));
        let transport: Arc<dyn HostTransport> = server.clone();
        host.services.transport = transport;
        host.services.terminal = channel.hooks();
        let session = HostSession::new(
            HostSessionConfig {
                require_pairing_approval: true,
                expected_pin: None,
                trust_store_path: trust_path,
                host_name: Some("BeamLink Test Mac".into()),
                wake_macs: Vec::new(),
            },
            host.services,
        );
        Self {
            library,
            port,
            server,
            events,
            session,
            channel,
            fake,
            gui,
            _socket_dir: socket_dir,
            _trust_dir: trust_dir,
        }
    }

    /// 새 연결 하나(아직 인증 전). 세션이 그 연결을 받아들일 때까지 돈다.
    fn connect(&mut self) -> Phone {
        let before = self.session.connection_serial();
        let client = LoopbackClient::connect(&self.library, self.port).expect("client connects");
        let control = client.server_control_stream();
        assert!(drive(&mut self.session, &self.events, |s| {
            s.connection_serial() > before
        }));
        Phone { client, control }
    }

    /// 새 연결 + DEVICE_AUTH(신뢰 파일의 토큰).
    fn connect_authorized(&mut self) -> Phone {
        self.connect_authorized_with(TOKEN)
    }

    /// 새 연결 + 이 토큰으로 DEVICE_AUTH.
    fn connect_authorized_with(&mut self, token: &str) -> Phone {
        let phone = self.connect();
        phone.send(&device_auth(token));
        assert!(drive(
            &mut self.session,
            &self.events,
            HostSession::is_current_connection_authorized
        ));
        phone
    }

    /// TERMINAL_REQUEST 하나를 보내고 같은 id 의 봉투를 기다린다.
    fn request(&mut self, phone: &Phone, payload: &str) -> Json {
        let request_id = next_request_id();
        phone.send(&terminal_request(request_id, payload));
        let mut reply = None;
        assert!(
            drive(&mut self.session, &self.events, |_| {
                reply = phone.response(request_id);
                reply.is_some()
            }),
            "no TERMINAL_RESPONSE for {payload}: phone got {:?}, runtime saw {:?}, links {}, \
             serial {} authorized {} phone connected {}",
            phone
                .messages()
                .iter()
                .map(|message| message.message_type.as_str())
                .collect::<Vec<_>>(),
            self.fake.commands(),
            self.fake.connections(),
            self.session.connection_serial(),
            self.session.is_current_connection_authorized(),
            phone.client.is_connected()
        );
        reply.expect("reply")
    }

    fn wait(&mut self, mut condition: impl FnMut() -> bool) -> bool {
        drive(&mut self.session, &self.events, |_| condition())
    }

    fn stop(self) {
        self.server.stop();
    }
}

fn is_ok(envelope: &Json) -> bool {
    envelope.get("ok") == Some(&Json::Bool(true))
}

fn created_terminal(envelope: &Json) -> String {
    assert!(is_ok(envelope), "{envelope:?}");
    envelope
        .get("data")
        .and_then(|data| data.get("terminal"))
        .and_then(|terminal| terminal.get("terminalId"))
        .and_then(Json::as_str)
        .expect("terminal id")
        .to_string()
}

fn attach_control(terminal_id: &str) -> String {
    format!(r#"{{"type":"terminal.attach","terminalId":"{terminal_id}","mode":"control"}}"#)
}

#[test]
fn request_response_event_fan_out_and_frames_over_real_quic() {
    let _serial = serial();
    let mut rig = Rig::start();
    let phone = rig.connect_authorized();
    assert_eq!(
        rig.fake.connections(),
        0,
        "no runtime link before the first terminal message"
    );

    // TERMINAL_REQUEST → 런타임 → TERMINAL_RESPONSE(같은 request_id).
    let terminal =
        created_terminal(&rig.request(&phone, r#"{"type":"terminal.create","cwd":"/tmp"}"#));
    assert_eq!(terminal, "t1");
    assert_eq!(
        rig.fake.connections(),
        1,
        "the first message starts the runtime link"
    );
    let listed = rig.request(&phone, r#"{"type":"terminal.list"}"#);
    assert!(is_ok(&listed), "{listed:?}");
    let unknown = rig.request(&phone, r#"{"type":"terminal.nope"}"#);
    assert_eq!(
        unknown
            .get("error")
            .and_then(|error| error.get("code"))
            .and_then(Json::as_str),
        Some("INVALID_REQUEST")
    );

    // 링크를 맺을 때 런타임이 보낸 수명주기 이벤트가 폰까지 온다.
    assert!(rig.wait(|| !phone.events_of("runtime.ready").is_empty()));
    assert!(rig.wait(|| !phone.events_of("terminals.restored").is_empty()));

    // 런타임 이벤트 fan-out: TERMINAL_EVENT 로 그대로(type 포함) 간다.
    rig.fake
        .emit_event(r#"{"type":"agent.status","terminalId":"t1","status":"working"}"#);
    assert!(rig.wait(|| !phone.events_of("agent.status").is_empty()));
    let status = &phone.events_of("agent.status")[0];
    assert_eq!(status.get("terminalId").and_then(Json::as_str), Some("t1"));
    assert_eq!(status.get("status").and_then(Json::as_str), Some("working"));

    // STREAM_START + control attach: 첫 snapshot 이 0x03 스트림으로 온다.
    assert!(phone.terminal_stream_bytes().is_empty());
    phone.send(&ControlMessage::new(T::TerminalStreamStart));
    let attached = rig.request(&phone, &attach_control("t1"));
    assert!(is_ok(&attached), "{attached:?}");
    assert!(rig.wait(|| !phone.terminal_frames().is_empty()));
    assert_eq!(phone.terminal_stream_bytes()[0], TERMINAL_CHANNEL_TAG);
    let snapshot = phone.terminal_frames()[0].clone();
    assert_eq!(snapshot.terminal_id(), "t1");
    assert_eq!(snapshot.kind, TerminalFrameKind::Snapshot);
    assert_eq!((snapshot.seq, snapshot.cols, snapshot.rows), (1, 80, 24));
    assert_eq!(snapshot.payload, b"\x1b[2Jscreen");

    // 런타임 delta → 같은 스트림의 Delta 레코드.
    rig.fake.emit_delta("t1", b"hello");
    assert!(rig.wait(|| phone.terminal_frames().len() >= 2));
    let delta = phone.terminal_frames()[1].clone();
    assert_eq!(delta.kind, TerminalFrameKind::Delta);
    assert_eq!(delta.seq, 2);
    assert_eq!(delta.payload, b"hello");

    // STREAM_STOP: 프레임은 멈추고 이벤트는 계속 간다. 이벤트는 delta 뒤에 같은 소비자를
    // 지나므로, 이벤트가 왔으면 그 앞의 delta 는 이미 처리(버림)됐다.
    phone.send(&ControlMessage::new(T::TerminalStreamStop));
    // 직렬 큐는 순서를 지킨다 — 뒤에 보낸 요청이 답했으면 STOP 은 이미 브리지에 닿았다.
    assert!(is_ok(&rig.request(&phone, r#"{"type":"terminal.list"}"#)));
    rig.fake.emit_delta("t1", b"after-stop");
    rig.fake
        .emit_event(r#"{"type":"agent.status","terminalId":"t1","status":"idle"}"#);
    assert!(rig.wait(|| phone.events_of("agent.status").len() >= 2));
    assert_eq!(
        phone.terminal_frames().len(),
        2,
        "no frames after TERMINAL_STREAM_STOP"
    );

    phone.client.close();
    rig.stop();
}

/// 다중 연결(원격 머신 2단계 완료 기준): 두 기기가 실제 QUIC 로 동시에 붙어 같은 터미널의 화면
/// 조각을 각자 0x03 스트림으로 받고, 응답은 요청한 연결로만 간다. 다른 연결이 소유한 터미널의
/// 쓰기는 `CONTROLLER_STALE`, 한 연결이 끊겨도 다른 연결은 계속 받는다. 두 번째 연결의 인수가
/// 첫 연결의 컨트롤러를 놓게 하지 않는다(`release_all` 없음).
#[test]
fn two_connections_receive_terminal_frames_side_by_side() {
    let _serial = serial();
    let mut rig = Rig::start();
    let phone = rig.connect_authorized();
    let mac = rig.connect_authorized_with(SECOND_TOKEN);
    assert!(
        phone.client.is_connected(),
        "second connection must not displace the first"
    );

    let terminal =
        created_terminal(&rig.request(&phone, r#"{"type":"terminal.create","cwd":"/tmp"}"#));
    phone.send(&ControlMessage::new(T::TerminalStreamStart));
    mac.send(&ControlMessage::new(T::TerminalStreamStart));
    assert!(is_ok(&rig.request(&phone, &attach_control(&terminal))));
    let observe =
        format!(r#"{{"type":"terminal.attach","terminalId":"{terminal}","mode":"observe"}}"#);
    assert!(is_ok(&rig.request(&mac, &observe)));
    assert!(rig.wait(|| !phone.terminal_frames().is_empty() && !mac.terminal_frames().is_empty()));

    // 런타임 delta 하나가 두 연결의 0x03 스트림 모두로 간다.
    rig.fake.emit_delta(&terminal, b"both");
    let has_delta = |frames: Vec<TerminalStreamFrame>, payload: &[u8]| {
        frames
            .iter()
            .any(|frame| frame.kind == TerminalFrameKind::Delta && frame.payload == payload)
    };
    assert!(
        rig.wait(|| has_delta(phone.terminal_frames(), b"both")
            && has_delta(mac.terminal_frames(), b"both"))
    );

    // 응답은 요청한 연결로만: 폰은 create·attach 2개, Mac 은 observe 1개.
    assert_eq!(phone.responses(), 2);
    assert_eq!(mac.responses(), 1);

    // 폰이 쥔 터미널에 Mac 이 쓰면 거절된다(연결은 유지).
    let stale = rig.request(
        &mac,
        &format!(r#"{{"type":"terminal.input","terminalId":"{terminal}","text":"x"}}"#),
    );
    assert_eq!(
        stale
            .get("error")
            .and_then(|error| error.get("code"))
            .and_then(Json::as_str),
        Some("CONTROLLER_STALE")
    );
    // 허용 목록 밖 관리 명령은 런타임에 가지 않고 거절된다(연결은 유지).
    let refused = rig.request(&mac, r#"{"type":"runtime.shutdown"}"#);
    assert_eq!(
        refused
            .get("error")
            .and_then(|error| error.get("code"))
            .and_then(Json::as_str),
        Some("INVALID_REQUEST")
    );
    assert!(
        !rig.fake
            .commands()
            .contains(&"runtime.shutdown".to_string())
    );
    assert!(mac.client.is_connected());
    assert!(
        !rig.fake
            .commands()
            .contains(&"terminal.release_all".to_string()),
        "the second connection must not release the first one's controllers: {:?}",
        rig.fake.commands()
    );

    // Mac 이 끊겨도 폰은 계속 받는다(이 리그는 수동 시계라 peer_shutdown 0.4초 정리 대신
    // 실제 클라이언트처럼 DISCONNECT 를 먼저 보낸다).
    mac.send(&ControlMessage {
        reason: Some("user".into()),
        lock_screen: Some(false),
        sleep_display: Some(false),
        ..ControlMessage::new(T::Disconnect)
    });
    assert!(drive(&mut rig.session, &rig.events, |session| session
        .connection_count()
        == 1));
    mac.client.close();
    rig.fake.emit_delta(&terminal, b"after");
    assert!(rig.wait(|| has_delta(phone.terminal_frames(), b"after")));
    assert!(rig.fake.terminal(&terminal).expect("terminal").controller);

    phone.client.close();
    rig.stop();
}

/// 원격 머신 3단계 A·B 를 실제 QUIC 으로: 다른 Mac 연결이 지원을 확인하고 워크스페이스 모드를 켜면, 그 연결의
/// 런타임 요청은 연결 전용 gui.sock 으로 가고 원시 스트림은 0x03 스트림의 kind 0x04 레코드로 바이트 그대로 온다.
/// 같은 시각 붙은 폰은 원시 레코드·gui 이벤트를 받지 않고 렌더된 snapshot 경로 그대로다.
#[test]
fn remote_workspace_mode_streams_raw_records_over_real_quic() {
    let _serial = serial();
    let mut rig = Rig::start();
    let phone = rig.connect_authorized();
    let mac = rig.connect_authorized_with(SECOND_TOKEN);

    let capabilities = rig.request(&mac, r#"{"type":"host.capabilities"}"#);
    assert!(is_ok(&capabilities), "{capabilities:?}");
    assert!(is_ok(
        &rig.request(&mac, r#"{"type":"host.workspace.enable"}"#)
    ));
    let opened = rig.request(
        &mac,
        r#"{"type":"terminal.stream.open","terminalId":"w_7"}"#,
    );
    assert_eq!(
        opened
            .get("data")
            .and_then(|data| data.get("via"))
            .and_then(Json::as_str),
        Some("gui"),
        "{opened:?}"
    );
    let raw = |frames: Vec<TerminalStreamFrame>| -> Vec<(u64, Vec<u8>)> {
        frames
            .into_iter()
            .filter(|frame| frame.kind == TerminalFrameKind::Raw && frame.terminal_id() == "w_7")
            .map(|frame| (frame.seq, frame.payload))
            .collect()
    };
    assert!(rig.wait(|| raw(mac.terminal_frames()).len() == 2));
    assert_eq!(
        raw(mac.terminal_frames()),
        vec![
            (1, raw_payload(1, "w_7", 80, 24, b"\x1b[2Jhello")),
            (2, raw_payload(2, "w_7", 0, 0, b" world")),
        ]
    );
    assert!(rig.wait(|| !mac.events_of("agent.status").is_empty()));

    // 폰은 그대로: 렌더된 snapshot 만, 원시 레코드·gui 이벤트 없음.
    let terminal =
        created_terminal(&rig.request(&phone, r#"{"type":"terminal.create","cwd":"/tmp"}"#));
    phone.send(&ControlMessage::new(T::TerminalStreamStart));
    assert!(is_ok(&rig.request(&phone, &attach_control(&terminal))));
    assert!(rig.wait(|| !phone.terminal_frames().is_empty()));
    assert!(
        phone
            .terminal_frames()
            .iter()
            .all(|frame| frame.kind != TerminalFrameKind::Raw)
    );
    assert!(phone.events_of("agent.status").is_empty());
    assert_eq!(
        rig.gui.accepted.load(std::sync::atomic::Ordering::SeqCst),
        1
    );

    phone.client.close();
    mac.client.close();
    rig.stop();
}

/// 앱이 강제 종료돼 컨트롤러를 놓지 못한 채 사라져도, 같은 기기의 새 연결이 첫 TERMINAL_*
/// 에서 `terminal.release_all` 로 정리한 뒤 control attach 를 얻는다(CONTROLLER_BUSY 없음).
/// 화면 조각도 새 연결의 0x03 스트림으로만 간다. 이어서 런타임 링크가 끊기면 다음 메시지가
/// 같은 데몬에 다시 붙고, 알던 control slot 은 잊는다(attach 가 캐시 대신 런타임까지 간다).
#[test]
fn ownership_moves_to_the_new_connection_and_a_dropped_link_relinks() {
    let _serial = serial();
    let mut rig = Rig::start();
    let attaches = |fake: &FakeRuntime| {
        fake.commands()
            .iter()
            .filter(|command| *command == "terminal.attach")
            .count()
    };

    let first = rig.connect_authorized();
    let terminal =
        created_terminal(&rig.request(&first, r#"{"type":"terminal.create","cwd":"/tmp"}"#));
    assert!(is_ok(&rig.request(&first, &attach_control(&terminal))));
    assert!(rig.fake.terminal(&terminal).expect("terminal").controller);
    let bridge = rig
        .channel
        .bridge()
        .expect("bridge after the first message");
    let first_generation = bridge.current_generation();
    assert_eq!(
        bridge.controller_owners().get(&terminal),
        Some(&first_generation)
    );
    // 강제 종료: release 없이 연결만 사라진다.
    first.client.close();

    let second = rig.connect_authorized();
    second.send(&ControlMessage::new(T::TerminalStreamStart));
    let attached = rig.request(&second, &attach_control(&terminal));
    assert!(
        is_ok(&attached),
        "new connection takes the control slot: {attached:?}"
    );
    let commands = rig.fake.commands();
    let release = commands
        .iter()
        .position(|command| command == "terminal.release_all")
        .expect("the new connection releases stale controllers");
    let last_attach = commands
        .iter()
        .rposition(|command| command == "terminal.attach")
        .expect("attach");
    assert!(
        release < last_attach,
        "release_all fences the new attach: {commands:?}"
    );
    let second_generation = bridge.current_generation();
    assert!(second_generation > first_generation);
    assert_eq!(
        bridge.controller_owners().get(&terminal),
        Some(&second_generation)
    );
    assert!(rig.wait(|| !second.terminal_frames().is_empty()));
    assert_eq!(
        second.terminal_frames()[0].kind,
        TerminalFrameKind::Snapshot
    );

    // 같은 연결의 두 번째 control attach 는 캐시로 답한다(런타임까지 가지 않는다).
    let before = attaches(&rig.fake);
    assert!(is_ok(&rig.request(&second, &attach_control(&terminal))));
    assert_eq!(attaches(&rig.fake), before);

    // 런타임 링크 끊김 → 다음 메시지에서 같은 데몬에 다시 붙는다.
    rig.fake.drop_link();
    assert!(rig.wait(|| !bridge.supervisor().is_running()));
    let listed = rig.request(&second, r#"{"type":"terminal.list"}"#);
    assert!(is_ok(&listed), "relinked on the next message: {listed:?}");
    assert_eq!(rig.fake.connections(), 2);
    // 가짜 런타임은 링크가 바뀌어도 control slot 을 그대로 두므로 takeover 를 명시한다.
    // 여기서 보는 것은 캐시가 아니라 런타임까지 가는지다.
    let takeover = format!(
        r#"{{"type":"terminal.attach","terminalId":"{terminal}","mode":"control","takeover":true}}"#
    );
    let reattached = rig.request(&second, &takeover);
    assert!(is_ok(&reattached), "{reattached:?}");
    assert_eq!(
        attaches(&rig.fake),
        before + 1,
        "a relinked runtime's control slots are unknown — the attach goes to the runtime"
    );
    // 새 링크에서 미는 delta 도 지금 연결로 온다.
    let frames_before = second.terminal_frames().len();
    rig.fake.emit_delta(&terminal, b"after-relink");
    assert!(rig.wait(|| {
        second
            .terminal_frames()
            .iter()
            .skip(frames_before)
            .any(|frame| frame.payload == b"after-relink")
    }));

    second.client.close();
    rig.stop();
}

/// 인증 게이트: DEVICE_AUTH 전 연결의 TERMINAL_* 는 보관만 되고 런타임에 닿지
/// 않는다(런타임 lazy 기동도 없다). 토큰이 틀리면 연결이 끊기고 보관분은 버려진다 — 다음
/// 인증 연결에서 재생되지 않는다.
#[test]
fn unauthenticated_terminal_messages_never_reach_the_runtime() {
    let _serial = serial();
    let mut rig = Rig::start();

    let stranger = rig.connect();
    stranger.send(&ControlMessage::new(T::TerminalStreamStart));
    stranger.send(&terminal_request(
        next_request_id(),
        r#"{"type":"terminal.create","cwd":"/tmp"}"#,
    ));
    stranger.send(&terminal_request(
        next_request_id(),
        r#"{"type":"terminal.list"}"#,
    ));
    settle(&mut rig.session, &rig.events, Duration::from_millis(500));
    assert!(!rig.session.is_current_connection_authorized());
    assert_eq!(
        rig.fake.connections(),
        0,
        "no runtime link for an unauthenticated connection"
    );
    assert!(rig.fake.requests().is_empty());
    assert!(
        rig.channel.bridge().is_none(),
        "the terminal channel was never armed"
    );
    assert_eq!(stranger.responses(), 0);
    assert!(stranger.terminal_stream_bytes().is_empty());

    stranger.send(&device_auth("not-the-paired-token"));
    let disconnect = |phone: &Phone| {
        phone
            .messages()
            .into_iter()
            .find(|message| message.message_type == T::Disconnect)
    };
    assert!(
        rig.wait(|| disconnect(&stranger).is_some()),
        "a wrong token closes the connection with DISCONNECT"
    );
    assert_eq!(
        disconnect(&stranger)
            .and_then(|message| message.reason)
            .as_deref(),
        Some("pairing_required")
    );
    settle(&mut rig.session, &rig.events, Duration::from_millis(300));
    assert_eq!(rig.fake.connections(), 0);
    assert!(rig.fake.requests().is_empty());
    assert_eq!(stranger.responses(), 0);
    stranger.client.close();

    // 인증한 새 연결: 자기 요청만 런타임에 간다.
    let phone = rig.connect_authorized();
    let listed = rig.request(&phone, r#"{"type":"terminal.list"}"#);
    assert!(is_ok(&listed), "{listed:?}");
    assert_eq!(rig.fake.commands(), ["terminal.list"]);

    phone.client.close();
    rig.stop();
}

/// Host 주도 끊기의 grace(250ms) 안에 다시 붙은 연결은 grace 가 끝나도 살아 있어야 한다
/// (beamlink-quic `take_for_disconnect` — 전에는 grace 뒤 '그 시점의 현재 연결'을 끊었다).
#[test]
fn reconnect_within_disconnect_grace_survives() {
    let _serial = serial();
    let mut rig = Rig::start();

    let stranger = rig.connect();
    stranger.send(&device_auth("not-the-paired-token"));
    assert!(
        rig.wait(|| stranger
            .messages()
            .iter()
            .any(|message| message.message_type == T::Disconnect)),
        "a wrong token closes the connection with DISCONNECT"
    );
    // 정리 시간 없이 바로 다시 붙는다 — grace 가 아직 진행 중이다.
    let phone = rig.connect_authorized();
    settle(&mut rig.session, &rig.events, Duration::from_millis(600));
    assert!(rig.session.is_current_connection_authorized());
    let listed = rig.request(&phone, r#"{"type":"terminal.list"}"#);
    assert!(is_ok(&listed), "{listed:?}");

    stranger.client.close();
    phone.client.close();
    rig.stop();
}
