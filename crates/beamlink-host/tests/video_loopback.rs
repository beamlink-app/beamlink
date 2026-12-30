//! 루프백 E2E: 실제 `MsQuicServer`(127.0.0.1, OS 가 고른 포트) 위의 세션
//! 코어 + [`FlowVideoPipeline`](실제 인코드 스레드·시스템 시계) ↔ beamlink-quic 루프백
//! 클라이언트(폰 역할). START_VIDEO(frame_ack) → fake 캡처 프레임 → 영상 스트림 수신 →
//! 창 3장이 차면 멈춤 → FRAME_ACK → 그사이 최신 프레임 송출까지 왕복한다.
//!
//! - 실제 Host 포트 8484 는 바인드하지 않는다.
//! - 캡처·인코더는 fake(`MediaRecorder`)라 화면·VideoToolbox 를 쓰지 않는다.
//! - pinned libmsquic dylib 이 없으면 사유를 출력하고 통과한다.
//!
//! 클라이언트 하네스는 beamlink-quic 의 것을 그대로 재사용한다(사본 없음). 그 하네스가
//! FFI 를 쓰므로 이 테스트 crate 에서만 unsafe lint 를 푼다 — 이 파일 자체에는 unsafe 가
//! 없다.
#![allow(unsafe_code)]

mod common;
#[path = "../../beamlink-quic/tests/support/mod.rs"]
mod support;

use std::sync::Arc;
use std::time::Duration;

use beamlink_host::testing::{MediaRecorder, RecordingHost, ScriptedRandom, open_config};
use beamlink_host::{
    AdaptiveQualityControl, Clock, ConnectionEvents, EncodeExecutor, EncodeThread,
    FlowVideoPipeline, HostSession, HostTransport, SystemClock, VideoStreamSink,
};
use beamlink_protocol::{ControlMessage, ControlMessageType as T, DatagramFlags};
use beamlink_quic::{
    BeamLinkTransport, DEFAULT_LISTEN_PORT, MsQuicServer, ServerOptions, TransportConfiguration,
};
use common::{SESSION, TempDir, WALL_START_US};
use support::{LoopbackClient, PeerStream, TIMEOUT, library_or_skip, test_identity, wait_until};

/// 영상 스트림 바이트를 VideoStreamFrame 레코드로 잘라 (frame_id, flags) 만 꺼낸다.
fn records(bytes: &[u8]) -> Vec<(u64, u16)> {
    let mut out = Vec::new();
    let mut offset = 0;
    while bytes.len() >= offset + 4 {
        let length = u32::from_be_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize;
        let end = offset + 4 + length;
        if bytes.len() < end {
            break;
        }
        let record = &bytes[offset..end];
        assert_eq!(u16::from_be_bytes([record[4], record[5]]), 3, "version");
        assert_eq!(&record[6..22], SESSION.as_bytes());
        let frame_id = u64::from_be_bytes(record[22..30].try_into().unwrap());
        let flags = u16::from_be_bytes([record[38], record[39]]);
        out.push((frame_id, flags));
        offset = end;
    }
    out
}

fn video_stream(client: &LoopbackClient) -> Option<PeerStream> {
    client
        .peer_streams()
        .into_iter()
        .find(|stream| stream.unidirectional)
}

fn received(client: &LoopbackClient) -> Vec<(u64, u16)> {
    video_stream(client).map_or_else(Vec::new, |stream| records(&client.received(stream.handle)))
}

#[test]
fn par_2_642_loopback_frame_ack_window_round_trip() {
    let Some(library) = library_or_skip("par_2_642_loopback_frame_ack_window_round_trip") else {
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

    let dir = TempDir::new("video-loopback");
    let mut host = RecordingHost::new(WALL_START_US, ScriptedRandom::new(0..=255));
    let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
    let media = MediaRecorder::default();
    let executor: Arc<dyn EncodeExecutor> = EncodeThread::spawn().expect("encode thread");
    let stream: Arc<dyn VideoStreamSink> = server.clone();
    let transport: Arc<dyn HostTransport> = server.clone();
    host.services.transport = transport;
    host.services.clock = Arc::clone(&clock);
    host.services.video = Box::new(FlowVideoPipeline::new(
        Arc::clone(&clock),
        stream,
        executor,
        media.capture(),
        media.encoders(),
        host.recorder.event_sink(),
    ));
    host.services.quality = Box::new(AdaptiveQualityControl::new(Arc::clone(&clock)));
    let mut session =
        HostSession::new(open_config(dir.file("trusted_devices.json")), host.services);
    let drive = |session: &mut HostSession, done: &mut dyn FnMut(&HostSession) -> bool| {
        wait_until(TIMEOUT, || {
            let _ = session.poll_once(&events);
            done(session)
        })
    };

    let client = LoopbackClient::connect(&library, port).expect("client connects");
    let control = client.server_control_stream();
    assert!(drive(&mut session, &mut |s| s.connection_serial() == 1));
    client.send_control(
        control,
        &ControlMessage {
            session_id: Some(SESSION),
            requested_video_stream_id: Some(1),
            default_width: Some(1280),
            default_height: Some(720),
            default_fps: Some(30),
            target_bitrate_bps: Some(4_000_000),
            frame_ack: Some(true),
            ..ControlMessage::new(T::StartVideo)
        },
    );
    assert!(drive(&mut session, &mut HostSession::is_running));
    assert!(session.client_supports_frame_ack());

    // 영상 스트림은 START_VIDEO 에서 열리고, 준비되기 전 송신은 실패(경고)한다. 첫 레코드가
    // 도착할 때까지 화면을 계속 낸다.
    let mut timestamp = 0;
    let mut deliver = |media: &MediaRecorder| {
        timestamp += 33_000;
        media.deliver(timestamp).expect("capture running")
    };
    assert!(
        drive(&mut session, &mut |_| {
            deliver(&media);
            std::thread::sleep(Duration::from_millis(20));
            !received(&client).is_empty()
        }),
        "the first frame arrives on the video stream"
    );
    assert!(video_stream(&client).is_some_and(|stream| stream.unidirectional));

    // ACK 없이 창 3장을 채운다(첫 RTT 표본 전의 창).
    assert!(drive(&mut session, &mut |_| {
        if received(&client).len() < 3 {
            deliver(&media);
        }
        std::thread::sleep(Duration::from_millis(20));
        received(&client).len() >= 3
    }));
    let held = deliver(&media);
    std::thread::sleep(Duration::from_millis(300));
    let _ = session.poll_once(&events);
    let before = received(&client);
    assert_eq!(before.len(), 3, "the full window holds frame {held}");
    let flags = DatagramFlags::FRAME_START | DatagramFlags::FRAME_END;
    assert!(
        before
            .iter()
            .all(|(_, bits)| bits & flags.bits() == flags.bits())
    );

    // 누적 ACK 하나가 창을 열고, 그사이 기다린 최신 화면이 나간다.
    client.send_control(
        control,
        &ControlMessage {
            session_id: Some(SESSION),
            frame_id: Some(before[2].0),
            ..ControlMessage::new(T::FrameAck)
        },
    );
    assert!(drive(&mut session, &mut |_| received(&client).len() >= 4));
    let after = received(&client);
    assert_eq!(after[3].0, held, "the waiting frame goes out after the ACK");
    let stats = session.emit_stats().expect("session active");
    assert!(stats.frame_ack);
    assert_eq!(stats.frames_in_flight, 1);
    assert!(stats.frame_ack_min_rtt_ms.is_some());
    // 창을 300ms 닫아 둔 동안 1초 tick 이 지나면 규칙대로 ×0.75 감속될 수 있다.
    let flow = stats
        .flow_bitrate_bps
        .expect("frame-ACK phone has a flow bitrate");
    assert!(
        (666_666..=4_000_000).contains(&flow),
        "between the floor and the target: {flow}"
    );

    client.close();
    server.stop();
}
