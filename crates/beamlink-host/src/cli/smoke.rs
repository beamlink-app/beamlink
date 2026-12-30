//! `--real-quic-smoke`(디버그 빌드) — Swift `RealQuicLoopbackSmoke`
//! (`Sources/BeamLinkHost/main.swift:4169-4314`). 시나리오와 stdout `m2_real_msquic_*` 줄은
//! 원본 그대로다: 리스너 시작 → 클라이언트 연결 → 서버 HELLO(control 스트림이 설 때까지
//! 재시도) → 클라이언트 START_VIDEO → 서버 수신 → 레거시 VideoDatagram → 클라이언트
//! DISCONNECT. 클라이언트는 원본의 `MsQuicLoopbackClient` + C shim 대신
//! [`beamlink_quic::loopback`] 을 쓴다.

use std::path::Path;
use std::time::{Duration, Instant};

use beamlink_protocol::{
    ControlMessage, ControlMessageType as T, DatagramFlags, Uuid, VIDEO_STREAM_ID, VideoDatagram,
};
use beamlink_quic::loopback::LoopbackClient;
use beamlink_quic::{ALPN, BeamLinkTransport, MsQuicServer, TransportError};

use crate::diag::LogOutput;
use crate::token::{SystemRandom, random_uuid};

/// Swift `RealQuicLoopbackSmokeResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmokeResult {
    pub success: bool,
    pub control_round_trip: bool,
    pub datagram_round_trip: bool,
    pub log_lines: Vec<String>,
}

/// 원본 HELLO(`main.swift:4206-4211`).
pub fn smoke_hello(session: Uuid) -> ControlMessage {
    ControlMessage {
        session_id: Some(session),
        supports_datagram: Some(true),
        video_stream_id: Some(VIDEO_STREAM_ID),
        ..ControlMessage::new(T::Hello)
    }
}

/// 원본 START_VIDEO(`main.swift:4220-4228`).
pub fn smoke_start_video(session: Uuid) -> ControlMessage {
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

/// 원본 datagram(`main.swift:4240-4249`): 00 00 00 01 65 + AB×32, 플래그 4개.
pub fn smoke_datagram(session: Uuid) -> Result<VideoDatagram, TransportError> {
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
    .map_err(|error| TransportError::MsquicUnavailable(error.to_string()))
}

fn unavailable(message: &str) -> TransportError {
    TransportError::MsquicUnavailable(message.to_string())
}

fn wait_for_server_control(
    server: &MsQuicServer,
    message_type: T,
    timeout: Duration,
) -> Result<Option<ControlMessage>, TransportError> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Some(message) = server.receive_control()?
            && message.message_type == message_type
        {
            return Ok(Some(message));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(None)
}

fn record(output: &LogOutput, logs: &mut Vec<String>, event: &str, fields: Vec<(&str, String)>) {
    let line = crate::diag::JsonLogLine::new(event, fields).render();
    output.line(&line);
    logs.push(line);
}

/// 시작된 리스너(`server`, 실제 포트 `port`)에 붙어 원본 시나리오를 돈다. 실패면 원본처럼
/// 오류를 던진다(호출자가 `beamlink_host_error` 로 낸다).
pub fn run(
    server: &MsQuicServer,
    library: &Path,
    port: u16,
    fingerprint: &str,
    timeout: Duration,
    output: &LogOutput,
) -> Result<SmokeResult, TransportError> {
    let mut logs = Vec::new();
    let session = random_uuid(&mut SystemRandom);
    record(
        output,
        &mut logs,
        "m2_real_msquic_listener_started",
        vec![
            ("listen_port", port.to_string()),
            ("fingerprint", fingerprint.to_string()),
        ],
    );

    let client = LoopbackClient::connect_with(library, port, ALPN, timeout)
        .map_err(|message| unavailable(&message))?;
    std::thread::sleep(Duration::from_millis(100));
    record(
        output,
        &mut logs,
        "m2_real_msquic_connection_accepted",
        vec![
            ("host", "127.0.0.1".into()),
            ("listen_port", port.to_string()),
            ("tls_handshake", "complete".into()),
        ],
    );

    let hello = smoke_hello(session);
    let deadline = Instant::now() + timeout;
    loop {
        match server.send_control(&hello) {
            Ok(()) => break,
            Err(error) if Instant::now() >= deadline => return Err(error),
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
    let control = client
        .server_control_stream()
        .ok_or_else(|| unavailable("loopback client did not receive HELLO"))?;
    let received_hello = client
        .wait_for_control(control, 1)
        .map_err(|message| unavailable(&message))?;
    let received_hello = received_hello.first().map(|message| message.message_type);
    if received_hello != Some(T::Hello) {
        return Err(unavailable("loopback client did not receive HELLO"));
    }

    let start_video = smoke_start_video(session);
    client
        .send_control(control, &start_video)
        .map_err(|message| unavailable(&message))?;
    let received_start = wait_for_server_control(server, T::StartVideo, timeout)?;
    let control_round_trip = received_start
        .as_ref()
        .is_some_and(|message| message.session_id == Some(session));
    record(
        output,
        &mut logs,
        "m2_real_msquic_control_round_trip",
        vec![
            ("server_sent", hello.message_type.as_str().into()),
            (
                "client_received",
                received_hello
                    .map(|kind| kind.as_str())
                    .unwrap_or("")
                    .into(),
            ),
            ("client_sent", start_video.message_type.as_str().into()),
            (
                "server_received",
                received_start
                    .as_ref()
                    .map(|message| message.message_type.as_str())
                    .unwrap_or("")
                    .into(),
            ),
            (
                "result",
                if control_round_trip { "PASS" } else { "FAIL" }.into(),
            ),
        ],
    );

    let datagram = smoke_datagram(session)?;
    server.send_video_datagram(&datagram)?;
    let received = client.wait_for_datagrams(1);
    let received_datagram = received
        .first()
        .and_then(|bytes| VideoDatagram::decode(bytes).ok());
    let datagram_round_trip = received_datagram.as_ref() == Some(&datagram);
    record(
        output,
        &mut logs,
        "m2_real_msquic_video_datagram_round_trip",
        vec![
            ("frame_id", datagram.header.frame_id.to_string()),
            ("payload_bytes", datagram.payload.len().to_string()),
            (
                "client_received",
                if received_datagram.is_some() {
                    "true"
                } else {
                    "false"
                }
                .into(),
            ),
            (
                "result",
                if datagram_round_trip { "PASS" } else { "FAIL" }.into(),
            ),
        ],
    );

    let disconnect = ControlMessage {
        session_id: Some(session),
        reason: Some("m2_loopback_smoke_complete".into()),
        ..ControlMessage::new(T::Disconnect)
    };
    client
        .send_control(control, &disconnect)
        .map_err(|message| unavailable(&message))?;
    let received_disconnect = wait_for_server_control(server, T::Disconnect, timeout)?;
    record(
        output,
        &mut logs,
        "m2_real_msquic_disconnect",
        vec![
            ("client_sent", disconnect.message_type.as_str().into()),
            (
                "server_received",
                received_disconnect
                    .as_ref()
                    .map(|message| message.message_type.as_str())
                    .unwrap_or("")
                    .into(),
            ),
            (
                "clean",
                if received_disconnect.is_some() {
                    "true"
                } else {
                    "false"
                }
                .into(),
            ),
        ],
    );
    client.close();

    Ok(SmokeResult {
        success: control_round_trip && datagram_round_trip,
        control_round_trip,
        datagram_round_trip,
        log_lines: logs,
    })
}
