//! 실제 msquic 루프백 스모크 — Swift `RealQuicLoopbackSmoke`
//! (`Sources/BeamLinkHost/main.swift:4179-4314`, `--real-quic-smoke`)의 시나리오를
//! 통합 시험으로 옮긴 것.
//!
//! 시나리오(원본 순서 그대로): 리스너 시작 → 클라이언트 연결(TLS 완료) → 서버가
//! HELLO 송신(control 스트림이 설 때까지 재시도) → 클라이언트 HELLO 수신 →
//! 클라이언트 START_VIDEO 송신 → 서버 수신·session_id 일치 → 서버가 레거시
//! VideoDatagram(44B 헤더 + 37B payload, 플래그 4개) 송신 → 클라이언트 수신·동일 →
//! 클라이언트 DISCONNECT 송신 → 서버 수신. 성공 = 제어 왕복 && datagram 왕복.
//!
//! 원본과 다른 점:
//! - 원본은 고정 포트(`--listen-port`, 스크립트 기본 49200)를 받는다. 여기서는
//!   127.0.0.1 에 OS 가 고른 포트만 쓴다(실제 Host 포트 8484 금지).
//! - 원본 클라이언트(`MsQuicLoopbackClient` + C shim)는 옮기지 않고 beamlink-quic
//!   테스트 하네스의 Rust 클라이언트를 재사용한다(사본 없음).
//! - 원본이 stdout 에 찍는 `m2_real_msquic_*` 로그 줄은 Host CLI 출력이라 CLI 플래그
//!   연결(W8)과 함께 옮긴다. 여기서는 그 줄의 PASS/FAIL 판정 값을 단언한다.
//! - 스모크는 실제로 돌아야 의미가 있어서 pinned dylib 이 없으면 건너뛰지 않고
//!   실패한다.
//!
//! 하네스가 FFI 를 쓰므로 이 테스트 crate 에서만 unsafe lint 를 푼다 — 이 파일
//! 자체에는 unsafe 가 없다.
#![allow(unsafe_code)]

#[path = "../../beamlink-quic/tests/support/mod.rs"]
mod support;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use beamlink_protocol::{
    ControlMessage, ControlMessageType as T, DatagramFlags, Uuid, VIDEO_STREAM_ID, VideoDatagram,
};
use beamlink_quic::{
    BeamLinkTransport, DEFAULT_LISTEN_PORT, MsQuicServer, ServerOptions, TransportConfiguration,
    TransportState,
};
use support::{LoopbackClient, TIMEOUT, test_identity, wait_until};

const SESSION: Uuid = Uuid::from_u128(0x5E55_1011_2233_4455_6677_8899_AABB_CCDD);
const SECOND_SESSION: Uuid = Uuid::from_u128(0x5E55_2011_2233_4455_6677_8899_AABB_CCDD);

/// msquic 워커끼리 덜 경쟁하도록 이 파일의 시험은 직렬로 돈다.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 워크트리의 pinned libmsquic. 스모크는 SKIP 하지 않는다.
fn required_library() -> PathBuf {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../third_party/msquic/install/lib/libmsquic.dylib");
    assert!(
        path.exists(),
        "loopback smoke needs libmsquic 2.6.4 at {} (scripts/fetch-msquic.sh && \
         scripts/build-msquic-macos.sh)",
        path.display()
    );
    path
}

/// Swift `RealQuicLoopbackSmokeResult` 의 판정 값.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SmokeResult {
    control_round_trip: bool,
    datagram_round_trip: bool,
    clean_disconnect: bool,
    /// 클라이언트가 받은 datagram 원시 바이트(서버가 보낸 인코딩과 비교용).
    datagram_bytes: Vec<u8>,
}

impl SmokeResult {
    /// 원본 `success = controlRoundTrip && datagramRoundTrip`.
    fn success(&self) -> bool {
        self.control_round_trip && self.datagram_round_trip
    }
}

fn start_server(library: &Path) -> (Arc<MsQuicServer>, u16) {
    let server = Arc::new(MsQuicServer::new(
        TransportConfiguration::loopback_ephemeral(),
        test_identity(),
        ServerOptions {
            library_path: Some(library.to_path_buf()),
            verbose_transport_logging: false,
            diagnostics_sink: Some(Arc::new(|_: &str| {})),
        },
    ));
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
    (server, port)
}

/// 원본 `retryUntil`: control 스트림이 서기 전 송신 실패를 기한까지 다시 시도.
fn send_with_retry(server: &MsQuicServer, message: &ControlMessage) {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        match server.send_control(message) {
            Ok(()) => return,
            Err(error) if Instant::now() >= deadline => {
                panic!("server could not send {:?}: {error}", message.message_type)
            }
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(20)),
        }
    }
}

/// 원본 `waitForServerControl`: 원하는 타입이 올 때까지 다른 메시지는 버린다.
fn wait_for_server_control(server: &MsQuicServer, message_type: T) -> Option<ControlMessage> {
    let mut found = None;
    wait_until(TIMEOUT, || {
        if let Some(message) = server.receive_control().expect("receive_control")
            && message.message_type == message_type
        {
            found = Some(message);
        }
        found.is_some()
    });
    found
}

/// 원본 HELLO(`main.swift:4206-4211`).
fn smoke_hello(session: Uuid) -> ControlMessage {
    ControlMessage {
        session_id: Some(session),
        supports_datagram: Some(true),
        video_stream_id: Some(VIDEO_STREAM_ID),
        ..ControlMessage::new(T::Hello)
    }
}

/// 원본 START_VIDEO(`main.swift:4220-4228`).
fn smoke_start_video(session: Uuid) -> ControlMessage {
    ControlMessage {
        session_id: Some(session),
        requested_video_stream_id: Some(VIDEO_STREAM_ID),
        default_width: Some(64),
        default_height: Some(64),
        default_fps: Some(30),
        target_bitrate_bps: Some(1_000_000),
        ..ControlMessage::new(T::StartVideo)
    }
}

/// 원본 datagram(`main.swift:4240-4249`): 00 00 00 01 65 + AB×32, 모든 플래그.
fn smoke_datagram(session: Uuid) -> VideoDatagram {
    let mut payload = vec![0x00, 0x00, 0x00, 0x01, 0x65];
    payload.extend(std::iter::repeat_n(0xAB, 32));
    VideoDatagram::new(
        session,
        1,
        0,
        1,
        0,
        DatagramFlags::KEYFRAME
            | DatagramFlags::FRAME_START
            | DatagramFlags::FRAME_END
            | DatagramFlags::CONFIG,
        payload,
    )
    .expect("smoke datagram is valid")
}

/// 원본 `RealQuicLoopbackSmoke.run` 한 회차.
fn run_smoke(server: &MsQuicServer, library: &Path, port: u16, session: Uuid) -> SmokeResult {
    let client = LoopbackClient::connect(library, port).expect("TLS handshake completes");
    let control = client.server_control_stream();

    let hello = smoke_hello(session);
    send_with_retry(server, &hello);
    let received_hello = client.wait_for_control(control, 1);
    assert_eq!(
        received_hello.first().map(|message| message.message_type),
        Some(T::Hello),
        "loopback client did not receive HELLO"
    );
    assert_eq!(received_hello[0], hello);

    let start_video = smoke_start_video(session);
    client.send_control(control, &start_video);
    let received_start = wait_for_server_control(server, T::StartVideo);
    let control_round_trip = received_start
        .as_ref()
        .is_some_and(|message| message.session_id == Some(session));
    assert_eq!(received_start.as_ref(), Some(&start_video));

    let datagram = smoke_datagram(session);
    server
        .send_video_datagram(&datagram)
        .expect("server sends the legacy video datagram");
    let received = client.wait_for_datagrams(1);
    let datagram_bytes = received.first().cloned().unwrap_or_default();
    let datagram_round_trip =
        VideoDatagram::decode(&datagram_bytes).ok().as_ref() == Some(&datagram);

    let disconnect = ControlMessage {
        session_id: Some(session),
        reason: Some("m2_loopback_smoke_complete".into()),
        ..ControlMessage::new(T::Disconnect)
    };
    client.send_control(control, &disconnect);
    let clean_disconnect =
        wait_for_server_control(server, T::Disconnect).as_ref() == Some(&disconnect);
    client.close();

    SmokeResult {
        control_round_trip,
        datagram_round_trip,
        clean_disconnect,
        datagram_bytes,
    }
}

#[test]
fn w6_real_quic_loopback_smoke_passes_like_swift() {
    let _serial = serial();
    let library = required_library();
    let (server, port) = start_server(&library);

    let result = run_smoke(&server, &library, port, SESSION);

    assert!(result.control_round_trip, "control round trip: {result:?}");
    assert!(
        result.datagram_round_trip,
        "datagram round trip: {result:?}"
    );
    assert!(result.clean_disconnect, "DISCONNECT reached the host");
    assert!(result.success());
    // 와이어 바이트: 44B 레거시 헤더 + 37B payload, 서버 인코딩 그대로.
    assert_eq!(result.datagram_bytes, smoke_datagram(SESSION).encode());
    assert_eq!(result.datagram_bytes.len(), 44 + 37);
    server.stop();
}

/// DISCONNECT 는 그 연결만 놓고 리스너는 남긴다 — 같은 리스너에서 스모크가 한 번
/// 더 통과해야 한다(원본 `MsQuicServer.receiveControl` 의 releaseCurrentConnection).
#[test]
fn w6_real_quic_loopback_smoke_repeats_on_the_same_listener() {
    let _serial = serial();
    let library = required_library();
    let (server, port) = start_server(&library);

    let first = run_smoke(&server, &library, port, SESSION);
    assert!(first.success() && first.clean_disconnect, "{first:?}");
    assert_eq!(server.state(), TransportState::Listening { port });

    let second = run_smoke(&server, &library, port, SECOND_SESSION);
    assert!(second.success() && second.clean_disconnect, "{second:?}");
    assert_eq!(
        second.datagram_bytes,
        smoke_datagram(SECOND_SESSION).encode()
    );
    server.stop();
}
