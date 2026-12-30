//! 루프백 E2E: Rust 서버(127.0.0.1, OS 가 고른 포트) ↔ 같은 FFI 로 만든 msquic
//! 클라이언트. 실제 Host 포트 8484 는 바인드하지 않는다. dylib 이 없으면
//! 사유를 출력하고 통과한다.
//!
//! msquic 워커를 서로 덜 경쟁시키려고 테스트는 직렬로 돈다(`serial`).
#![allow(unsafe_code)]

mod support;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use beamlink_protocol::{
    ControlCodec, ControlMessage, ControlMessageType as T, DatagramFlags, FILE_CHANNEL_TAG,
    FileChunk, FileChunkFlags, TERMINAL_CHANNEL_TAG, TerminalFrameKind, TerminalStreamFrame, Uuid,
    VideoStreamFrame,
};
use beamlink_quic::{
    BeamLinkTransport, ConnectionId, DEFAULT_LISTEN_PORT, MAX_UNAUTHENTICATED_CONNECTIONS,
    MsQuicServer, ServerOptions, TransportConfiguration, TransportState,
};
use support::{LoopbackClient, TIMEOUT, library_or_skip, split_frames, test_identity, wait_until};

const SESSION: Uuid = Uuid::from_u128(0x00112233_4455_6677_8899_AABBCCDDEEFF);

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Harness {
    server: Arc<MsQuicServer>,
    port: u16,
    library: PathBuf,
    diagnostics: Arc<Mutex<Vec<String>>>,
    accepted: Arc<Mutex<Vec<Option<String>>>>,
    shutdowns: Arc<Mutex<Vec<String>>>,
}

impl Harness {
    fn start(library: &Path) -> Self {
        let diagnostics = Arc::new(Mutex::new(Vec::new()));
        let sink_lines = Arc::clone(&diagnostics);
        let server = Arc::new(MsQuicServer::new(
            TransportConfiguration::loopback_ephemeral(),
            test_identity(),
            ServerOptions {
                library_path: Some(library.to_path_buf()),
                verbose_transport_logging: false,
                diagnostics_sink: Some(Arc::new(move |line: &str| {
                    sink_lines.lock().unwrap().push(line.to_string());
                })),
            },
        ));
        let accepted = Arc::new(Mutex::new(Vec::new()));
        let shutdowns = Arc::new(Mutex::new(Vec::new()));
        let accepted_sink = Arc::clone(&accepted);
        server.set_on_connection_accepted(Some(Arc::new(
            move |_connection: ConnectionId, remote: Option<String>| {
                accepted_sink.lock().unwrap().push(remote);
            },
        )));
        let shutdown_sink = Arc::clone(&shutdowns);
        server.set_on_connection_shutdown(Some(Arc::new(
            move |_connection: ConnectionId, reason: &str| {
                shutdown_sink.lock().unwrap().push(reason.to_string());
            },
        )));
        server
            .start_listening()
            .expect("server starts on 127.0.0.1:0");
        let port = server.bound_port().expect("bound port");
        assert_ne!(port, 0);
        assert_ne!(
            port, DEFAULT_LISTEN_PORT,
            "tests must never bind the live host port"
        );
        assert_eq!(server.state(), TransportState::Listening { port });
        Self {
            server,
            port,
            library: library.to_path_buf(),
            diagnostics,
            accepted,
            shutdowns,
        }
    }

    fn connect(&self) -> LoopbackClient {
        let client = LoopbackClient::connect(&self.library, self.port).expect("client connects");
        assert!(
            wait_until(TIMEOUT, || self.server.is_control_stream_ready()),
            "server control stream"
        );
        client
    }

    fn receive(&self) -> ControlMessage {
        let mut received = None;
        assert!(
            wait_until(TIMEOUT, || {
                received = self.server.receive_control().expect("receive_control");
                received.is_some()
            }),
            "server did not receive a control message"
        );
        received.unwrap()
    }

    fn receive_from(&self) -> (ConnectionId, ControlMessage) {
        let mut received = None;
        assert!(
            wait_until(TIMEOUT, || {
                received = self
                    .server
                    .receive_control_from()
                    .expect("receive_control_from");
                received.is_some()
            }),
            "server did not receive a control message"
        );
        received.unwrap()
    }

    fn diagnostics(&self) -> Vec<String> {
        self.diagnostics.lock().unwrap().clone()
    }
}

fn hello() -> ControlMessage {
    ControlMessage {
        session_id: Some(SESSION),
        client_name: Some("Loopback".into()),
        supports_datagram: Some(true),
        requested_video_stream_id: Some(1),
        ..ControlMessage::new(T::Hello)
    }
}

fn ping(sequence: u64) -> ControlMessage {
    ControlMessage {
        sequence: Some(sequence),
        timestamp_us: Some(10),
        ..ControlMessage::new(T::Ping)
    }
}

fn pong(sequence: u64) -> ControlMessage {
    ControlMessage {
        sequence: Some(sequence),
        ..ControlMessage::new(T::Pong)
    }
}

#[test]
fn alpn_beamlink_is_negotiated_and_others_are_refused() {
    let Some(library) = library_or_skip("alpn") else {
        return;
    };
    let _serial = serial();
    let harness = Harness::start(&library);

    let client = harness.connect();
    assert!(client.is_connected());
    let accepted = harness.accepted.lock().unwrap().clone();
    assert_eq!(accepted.len(), 1);
    let remote = accepted[0].clone().expect("remote address");
    assert!(remote.starts_with("127.0.0.1:"), "{remote}");

    // 다른 ALPN 은 핸드셰이크가 실패한다.
    let refused =
        LoopbackClient::connect_with_alpn(&harness.library, harness.port, b"not-beamlink");
    assert!(refused.is_err());
    assert_eq!(harness.accepted.lock().unwrap().len(), 1);

    client.close();
    harness.server.stop();
    assert_eq!(harness.server.state(), TransportState::Stopped);
}

#[test]
fn control_messages_round_trip_and_host_stream_stays_preferred() {
    let Some(library) = library_or_skip("control") else {
        return;
    };
    let _serial = serial();
    let harness = Harness::start(&library);
    let client = harness.connect();
    let control = client.server_control_stream();

    client.send_control(control, &hello());
    assert_eq!(harness.receive(), hello());

    harness.server.send_control(&pong(1)).unwrap();
    assert_eq!(client.wait_for_control(control, 1), [pong(1)]);

    // 폰이 연 control 스트림(첫 바이트 0x00)도 받지만 송신은 Host 스트림으로.
    let phone_stream = client.open_stream_and_send(&ControlCodec::encode(&ping(2)).unwrap());
    assert_eq!(harness.receive(), ping(2));
    harness.server.send_control(&pong(2)).unwrap();
    assert_eq!(client.wait_for_control(control, 2), [pong(1), pong(2)]);
    assert!(client.received(phone_stream).is_empty());
    assert!(harness.diagnostics().iter().any(|line| {
        line.starts_with(r#"{"event":"beamlink_msquic_stream_classified","first_byte":"0x00","#)
    }));

    client.close();
    harness.server.stop();
}

#[test]
fn file_tag_streams_carry_uploads_and_downloads() {
    let Some(library) = library_or_skip("file") else {
        return;
    };
    let _serial = serial();
    let harness = Harness::start(&library);
    let client = harness.connect();

    // 업로드: 폰이 0x02 태그로 연 스트림은 file 로 분류되고 태그는 소비된다.
    let upload = FileChunk {
        transfer_id: Uuid::from_u128(7),
        offset: 0,
        total_length: 5,
        flags: FileChunkFlags::END_OF_FILE,
        payload: b"hello".to_vec(),
    };
    let mut bytes = vec![FILE_CHANNEL_TAG];
    bytes.extend(upload.encode());
    client.open_stream_and_send(&bytes);
    let mut received = None;
    assert!(wait_until(TIMEOUT, || {
        received = harness.server.receive_file_chunk();
        received.is_some()
    }));
    assert_eq!(received, Some(upload));
    assert_eq!(harness.server.receive_control().unwrap(), None);

    // 다운로드: Host 가 연 스트림의 첫 송신은 태그, 이어서 청크.
    harness.server.open_file_stream().unwrap();
    assert!(wait_until(TIMEOUT, || harness
        .server
        .is_file_stream_ready()));
    harness.server.send_channel_tag(FILE_CHANNEL_TAG).unwrap();
    let download = FileChunk {
        transfer_id: Uuid::from_u128(8),
        offset: 0,
        total_length: 3,
        flags: FileChunkFlags::END_OF_FILE,
        payload: vec![1, 2, 3],
    };
    harness.server.send_file_chunk(&download).unwrap();
    assert!(
        harness
            .server
            .wait_for_file_sends_drained(TIMEOUT, || false)
    );
    let streams = client.wait_for_peer_streams(2);
    let file_stream = streams[1].handle;
    let mut expected = vec![FILE_CHANNEL_TAG];
    expected.extend(download.encode());
    assert_eq!(client.wait_for_bytes(file_stream, expected.len()), expected);

    // 취소(abort 0x6)는 스트림을 떼어 내고 ready 를 내린다.
    harness.server.close_file_stream();
    assert!(!harness.server.is_file_stream_ready());
    assert!(harness.server.send_file_chunk(&download).is_err());

    client.close();
    harness.server.stop();
}

#[test]
fn terminal_tag_streams_are_ignored_and_host_terminal_stream_tags_once() {
    let Some(library) = library_or_skip("terminal") else {
        return;
    };
    let _serial = serial();
    let harness = Harness::start(&library);
    let client = harness.connect();
    let control = client.server_control_stream();

    // 폰이 0x03 으로 연 스트림의 바이트는 control 로 새지 않고 버려진다.
    let mut ignored = vec![TERMINAL_CHANNEL_TAG];
    ignored.extend(ControlCodec::encode(&ping(1)).unwrap());
    client.open_stream_and_send(&ignored);
    assert!(wait_until(TIMEOUT, || harness.diagnostics().iter().any(
        |line| line.contains("beamlink_msquic_stream_classified") && line.contains("0x03")
    )));
    client.send_control(control, &ping(2));
    assert_eq!(harness.receive(), ping(2));
    assert_eq!(harness.server.receive_control().unwrap(), None);

    // Host 터미널 스트림: 태그 0x03 은 한 번만, 프레임은 ready+태그 뒤에만.
    assert!(harness.server.send_terminal_frame(&frame(1)).is_err());
    harness.server.open_terminal_stream().unwrap();
    harness.server.open_terminal_stream().unwrap();
    assert!(wait_until(TIMEOUT, || harness
        .server
        .is_terminal_stream_ready()));
    harness.server.send_terminal_channel_tag().unwrap();
    harness.server.send_terminal_channel_tag().unwrap();
    harness.server.send_terminal_frame(&frame(1)).unwrap();
    harness.server.send_terminal_frame(&frame(2)).unwrap();

    let streams = client.wait_for_peer_streams(2);
    assert_eq!(
        streams.len(),
        2,
        "reopening must not add a second terminal stream"
    );
    let mut expected = vec![TERMINAL_CHANNEL_TAG];
    expected.extend(frame(1).encode());
    expected.extend(frame(2).encode());
    assert_eq!(
        client.wait_for_bytes(streams[1].handle, expected.len()),
        expected
    );
    assert!(wait_until(TIMEOUT, || harness
        .server
        .terminal_frame_bytes_in_flight()
        == 0));

    harness.server.close_terminal_stream();
    assert!(!harness.server.is_terminal_stream_ready());

    client.close();
    harness.server.stop();
}

fn frame(seq: u64) -> TerminalStreamFrame {
    TerminalStreamFrame::new(
        "term-1",
        TerminalFrameKind::Delta,
        seq,
        80,
        24,
        b"\x1b[0mhi".to_vec(),
    )
    .unwrap()
}

#[test]
fn version_mismatch_is_answered_in_the_client_version() {
    let Some(library) = library_or_skip("version_mismatch") else {
        return;
    };
    let _serial = serial();
    let harness = Harness::start(&library);
    let client = harness.connect();
    let control = client.server_control_stream();

    let v2_hello = br#"{"protocol_version":2,"session_id":"00112233-4455-6677-8899-AABBCCDDEEFF","type":"HELLO"}"#;
    let mut frame = (v2_hello.len() as u32).to_be_bytes().to_vec();
    frame.extend_from_slice(v2_hello);
    client.send(control, &frame);

    let mut mismatch = None;
    assert!(wait_until(TIMEOUT, || {
        mismatch = harness.server.poll_protocol_version_mismatch();
        mismatch.is_some()
    }));
    assert_eq!(mismatch, Some(2));
    // 프레임은 드롭됐고 수신 오류도 남기지 않았다.
    assert_eq!(harness.server.receive_control(), Ok(None));

    harness.server.reply_protocol_version_mismatch(2);
    // v2 로 인코딩돼 우리 v3 디코더는 거절하므로 프레임 단위로만 자른다.
    assert!(wait_until(TIMEOUT, || !split_frames(
        &client.received(control)
    )
    .is_empty()));
    let frames = split_frames(&client.received(control));
    assert_eq!(frames.len(), 1);
    assert!(ControlCodec::decode(&frames[0]).is_err());
    let json = std::str::from_utf8(&frames[0][4..]).unwrap();
    let timestamp_us: u64 = json
        .split("\"timestamp_us\":")
        .nth(1)
        .and_then(|rest| rest.split(|c: char| !c.is_ascii_digit()).next())
        .and_then(|digits| digits.parse().ok())
        .expect("timestamp_us in reply");
    assert_eq!(
        frames[0],
        ControlCodec::encode_version_mismatch_error_at(2, 3, timestamp_us)
    );
    assert_eq!(
        harness.shutdowns.lock().unwrap().as_slice(),
        ["protocol_version_mismatch".to_string()]
    );
    assert!(
        harness.diagnostics().iter().any(|line| line
            == r#"{"event":"beamlink_msquic_control_frame_dropped","peeked_version":"2"}"#)
    );

    client.close();
    harness.server.stop();
}

/*
 * 옛 시험 `second_client_replaces_the_first` 는 "두 번째 클라이언트가 첫 클라이언트를 대체한다"는
 * 옛 정책을 고정했다. 새 정책(사용자 결정: Host 다중 연결, 미인증 접속은 기존 연결을 끊지 못함)에
 * 맞게 "두 클라이언트가 함께 붙고 각자 control 을 주고받는다"로 고쳤다.
 */
#[test]
fn second_client_joins_without_displacing_the_first() {
    let Some(library) = library_or_skip("multi_connection") else {
        return;
    };
    let _serial = serial();
    let harness = Harness::start(&library);
    let first = harness.connect();
    let first_control = first.server_control_stream();
    first.send_control(first_control, &ping(1));
    let (first_id, message) = harness.receive_from();
    assert_eq!(message, ping(1));

    let second = LoopbackClient::connect(&harness.library, harness.port).expect("second client");
    let second_control = second.server_control_stream();
    second.send_control(second_control, &ping(2));
    let (second_id, message) = harness.receive_from();
    assert_eq!(message, ping(2));
    assert_ne!(first_id, second_id);

    // 첫 연결은 끊기지 않았다.
    std::thread::sleep(Duration::from_millis(200));
    assert!(first.is_connected(), "first client must stay connected");
    assert!(second.is_connected());
    assert_eq!(harness.accepted.lock().unwrap().len(), 2);
    assert!(harness.shutdowns.lock().unwrap().is_empty());

    // 연결을 골라 보내면 그 연결에만 간다.
    harness.server.send_control_to(first_id, &pong(1)).unwrap();
    harness.server.send_control_to(second_id, &pong(2)).unwrap();
    assert_eq!(first.wait_for_control(first_control, 1), [pong(1)]);
    assert_eq!(second.wait_for_control(second_control, 1), [pong(2)]);
    assert!(harness.server.is_control_stream_ready_on(first_id));
    assert!(harness.server.is_control_stream_ready_on(second_id));

    // 한 연결의 DISCONNECT 는 그 연결만 놓는다.
    let disconnect = ControlMessage {
        reason: Some("user".into()),
        ..ControlMessage::new(T::Disconnect)
    };
    second.send_control(second_control, &disconnect);
    assert_eq!(harness.receive_from(), (second_id, disconnect));
    assert!(!harness.server.is_control_stream_ready_on(second_id));
    assert!(harness.server.is_control_stream_ready_on(first_id));
    harness.server.send_control_to(first_id, &pong(3)).unwrap();
    assert_eq!(first.wait_for_control(first_control, 2), [pong(1), pong(3)]);

    first.close();
    second.close();
    harness.server.stop();
}

/// 인증된 연결이 있을 때 미인증 연결이 상한까지 쌓여도 인증 연결은 살아 있고, 상한을 넘는 새
/// 연결은 거절된다.
#[test]
fn unauthenticated_connections_are_capped_and_cannot_displace_an_authenticated_one() {
    let Some(library) = library_or_skip("unauthenticated_cap") else {
        return;
    };
    let _serial = serial();
    let harness = Harness::start(&library);
    let phone = harness.connect();
    let phone_control = phone.server_control_stream();
    phone.send_control(phone_control, &ping(1));
    let (phone_id, _) = harness.receive_from();
    assert!(harness.server.mark_connection_authenticated(phone_id));
    harness.server.set_primary_connection(Some(phone_id));

    let mut strangers = Vec::new();
    for _ in 0..MAX_UNAUTHENTICATED_CONNECTIONS {
        strangers
            .push(LoopbackClient::connect(&harness.library, harness.port).expect("within the cap"));
    }
    let refused = beamlink_quic::loopback::LoopbackClient::connect_with(
        &harness.library,
        harness.port,
        beamlink_quic::ALPN,
        Duration::from_secs(2),
    );
    assert!(
        refused.is_err(),
        "connection over the unauthenticated cap must be refused"
    );
    assert!(
        harness
            .diagnostics()
            .iter()
            .any(|line| line.contains("beamlink_msquic_connection_refused")
                && line.contains("too_many_unauthenticated"))
    );

    // 인증 연결은 그대로이고 기본 대상(주 연결)도 그대로다.
    assert!(phone.is_connected());
    harness.server.send_control(&pong(1)).unwrap();
    assert_eq!(phone.wait_for_control(phone_control, 1), [pong(1)]);

    for stranger in strangers {
        stranger.close();
    }
    phone.close();
    harness.server.stop();
}

#[test]
fn video_stream_opens_lazily_as_unidirectional() {
    let Some(library) = library_or_skip("video") else {
        return;
    };
    let _serial = serial();
    let harness = Harness::start(&library);
    let client = harness.connect();
    client.server_control_stream();

    // 터미널 전용 세션: 연결만으로는 영상 스트림이 없다.
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(client.peer_streams().len(), 1);
    let video_frame = VideoStreamFrame {
        session_id: SESSION,
        frame_id: 1,
        timestamp_us: 99,
        flags: DatagramFlags::KEYFRAME | DatagramFlags::FRAME_START | DatagramFlags::FRAME_END,
        payload: vec![0, 0, 0, 1, 0x65],
    };
    assert!(harness.server.send_video_frame(&video_frame).is_err());

    harness.server.open_video_stream().unwrap();
    harness.server.open_video_stream().unwrap();
    assert!(wait_until(TIMEOUT, || harness
        .server
        .send_video_frame(&video_frame)
        .is_ok()));
    let streams = client.wait_for_peer_streams(2);
    assert_eq!(streams.len(), 2, "video opens once");
    assert!(streams[1].unidirectional);
    let expected = video_frame.encode();
    assert_eq!(
        client.wait_for_bytes(streams[1].handle, expected.len()),
        expected
    );
    let lines = harness.diagnostics();
    assert!(
        lines
            .iter()
            .any(|line| line.contains("beamlink_msquic_video_stream_opened"))
    );

    client.close();
    harness.server.stop();
}

#[test]
fn disconnect_message_releases_the_session_and_keeps_listening() {
    let Some(library) = library_or_skip("disconnect") else {
        return;
    };
    let _serial = serial();
    let harness = Harness::start(&library);
    let first = harness.connect();
    let control = first.server_control_stream();

    let disconnect = ControlMessage {
        reason: Some("user".into()),
        ..ControlMessage::new(T::Disconnect)
    };
    first.send_control(control, &disconnect);
    assert_eq!(harness.receive(), disconnect);
    assert!(!harness.server.is_control_stream_ready());
    assert!(harness.server.send_control(&pong(1)).is_err());
    first.close();

    // 리스너는 살아 있어 다음 연결을 바로 받는다.
    let second = harness.connect();
    let control = second.server_control_stream();
    second.send_control(control, &ping(3));
    assert_eq!(harness.receive(), ping(3));

    second.close();
    harness.server.stop();
}

#[test]
fn host_disconnect_sends_disconnect_before_dropping_the_client() {
    let Some(library) = library_or_skip("host_disconnect") else {
        return;
    };
    let _serial = serial();
    let harness = Harness::start(&library);
    let client = harness.connect();
    let control = client.server_control_stream();

    harness.server.disconnect_client("host_stopping");
    let messages = client.wait_for_control(control, 1);
    assert_eq!(messages[0].message_type, T::Disconnect);
    assert_eq!(messages[0].reason.as_deref(), Some("host_stopping"));
    // grace(0.25초) 뒤 세션이 버려지고 리스너는 유지된다.
    assert!(wait_until(TIMEOUT, || !harness
        .server
        .is_control_stream_ready()));
    assert!(matches!(
        harness.server.state(),
        TransportState::Listening { .. }
    ));

    client.close();
    harness.server.stop();
}
