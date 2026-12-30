//! 루프백 E2E: 실제 `MsQuicServer`(127.0.0.1, OS 가 고른 포트) 위의 세션 코어 ↔
//! beamlink-quic 루프백 클라이언트(폰 역할). 페어링 → 토큰 발급 → 새 연결의
//! DEVICE_AUTH(보관 HELLO 재생) → PING/PONG 까지 왕복한다.
//!
//! - 실제 Host 포트 8484 는 바인드하지 않는다.
//! - 신뢰 파일은 임시 폴더에만 쓴다.
//! - 캡처·입력·잠금 등은 기록 fake 라 실제 시스템을 건드리지 않는다.
//! - pinned libmsquic dylib 이 없으면 사유를 출력하고 통과한다.
//!
//! 클라이언트 하네스는 beamlink-quic 의 것을 그대로 재사용한다(사본 없음). 그
//! 하네스가 FFI 를 쓰므로 이 테스트 crate 에서만 unsafe lint 를 푼다 — 이 파일
//! 자체에는 unsafe 가 없다.
#![allow(unsafe_code)]

mod common;
#[path = "../../beamlink-quic/tests/support/mod.rs"]
mod support;

use std::sync::Arc;

use beamlink_host::testing::{RecordingHost, ScriptedRandom};
use beamlink_host::{
    ConnectionEvents, DeviceToken, HostEvent, HostSession, HostSessionConfig, HostTransport,
};
use beamlink_protocol::ControlMessageType as T;
use beamlink_quic::{
    BeamLinkTransport, DEFAULT_LISTEN_PORT, MsQuicServer, ServerOptions, TransportConfiguration,
};
use common::{
    DEVICE, SESSION, TempDir, WALL_START_US, device_auth, hello, pairing_request, ping,
    trust_entry, trust_file,
};
use support::{LoopbackClient, TIMEOUT, library_or_skip, split_frames, test_identity, wait_until};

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

#[test]
fn loopback_pairing_auth_hello_ping_round_trip() {
    let Some(library) = library_or_skip("loopback_pairing_auth_hello_ping_round_trip") else {
        return;
    };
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

    let dir = TempDir::new("loopback");
    let trust_path = dir.file("trusted_devices.json");
    let mut host = RecordingHost::new(WALL_START_US, ScriptedRandom::new(0..=255));
    let recorder = host.recorder.clone();
    let inbox = host.inbox.clone();
    let transport: Arc<dyn HostTransport> = server.clone();
    host.services.transport = transport;
    let mut session = HostSession::new(
        HostSessionConfig {
            require_pairing_approval: true,
            expected_pin: None,
            trust_store_path: trust_path.clone(),
            host_name: Some("BeamLink Test Mac".into()),
            wake_macs: Vec::new(),
        },
        host.services,
    );

    // 1) 첫 연결: QR 페어링 → Mac 승인 → PAIRING_RESPONSE(토큰).
    let first = LoopbackClient::connect(&library, port).expect("client connects");
    let control = first.server_control_stream();
    assert!(drive(&mut session, &events, |s| s.connection_serial() == 1));
    first.send_control(control, &pairing_request("AA:BB"));
    assert!(drive(
        &mut session,
        &events,
        HostSession::is_pairing_pending
    ));
    let request_id = recorder
        .events()
        .iter()
        .find_map(|event| match event {
            HostEvent::PairingRequest { request_id, .. } => Some(request_id.clone()),
            _ => None,
        })
        .expect("pairing request event");
    assert!(inbox.respond(&request_id, true));
    assert!(drive(
        &mut session,
        &events,
        HostSession::is_current_connection_authorized
    ));
    let replies = first.wait_for_control(control, 1);
    assert_eq!(replies[0].message_type, T::PairingResponse);
    assert_eq!(replies[0].accepted, Some(true));
    let token = replies[0].auth_token.clone().expect("issued token");
    let token_hash = recorder
        .events()
        .iter()
        .find_map(|event| match event {
            HostEvent::PairingResult { token_hash, .. } => token_hash.clone(),
            _ => None,
        })
        .expect("token hash event");
    assert_eq!(DeviceToken::hash(&token), token_hash);
    first.close();

    // GUI 가 결과 이벤트로 신뢰 파일에 해시를 저장한 상황.
    let device_id = DEVICE
        .hyphenated()
        .encode_upper(&mut beamlink_protocol::Uuid::encode_buffer())
        .to_string();
    std::fs::write(
        &trust_path,
        trust_file(&[trust_entry(
            &device_id,
            "Galaxy S25",
            "AA:BB",
            false,
            Some(&token_hash),
        )]),
    )
    .expect("write trust file");

    // 2) 새 연결: HELLO 가 DEVICE_AUTH 보다 먼저 와도 보관 후 재생 → PING/PONG.
    let second = LoopbackClient::connect(&library, port).expect("client reconnects");
    let control = second.server_control_stream();
    assert!(drive(&mut session, &events, |s| s.connection_serial() == 2));
    assert!(
        !session.is_current_connection_authorized(),
        "auth is per connection"
    );
    second.send_control(control, &hello());
    second.send_control(control, &device_auth(&token));
    second.send_control(control, &ping(9));
    assert!(drive(&mut session, &events, |_| {
        split_frames(&second.received(control)).len() >= 3
    }));
    let replies = second.wait_for_control(control, 3);
    let types: Vec<&str> = replies
        .iter()
        .map(|message| message.message_type.as_str())
        .collect();
    assert_eq!(types, ["VIDEO_CONFIG", "AUDIO_CONFIG", "PONG"]);
    assert_eq!(replies[0].frame_ack, Some(true));
    assert_eq!(replies[0].session_id, Some(SESSION));
    assert_eq!(replies[1].codec.as_deref(), Some("aac"));
    assert_eq!(
        (
            replies[2].sequence,
            replies[2].timestamp_us,
            replies[2].session_id
        ),
        (Some(9), Some(1_009), Some(SESSION))
    );
    assert_eq!(
        session.current_authorized_device_id(),
        Some(device_id.as_str())
    );
    assert!(recorder.events().contains(&HostEvent::DeviceAuthenticated {
        device_id: device_id.clone(),
        device_name: "Galaxy S25".into(),
    }));

    second.close();
    server.stop();
}
