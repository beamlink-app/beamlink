//! 브라우저 화면 보기의 Host 쪽 왕복(웹 접속의 확장): 실제 `MsQuicServer`(127.0.0.1, OS 가 고른 포트) 위의 세션
//! 코어 + 실제 인코드 스레드·가짜 캡처에, 앱의 웹 화면 중계와 같은 순서로 `MsQuicClient`(지문 고정)가 붙는다:
//! 토큰 인증(DEVICE_AUTH) → VIDEO_CONFIG(FRAME_ACK 없음, 잠금·재우기 끔) → START_VIDEO → 단방향 영상 스트림의
//! 첫 프레임은 키프레임 → INPUT_EVENT 가 입력 주입까지 간다. 토큰이 틀리면 Host 가 끊는다.
//!
//! - 실제 Host 포트 8484 는 바인드하지 않는다. 화면·VideoToolbox 를 쓰지 않는다.
//! - pinned libmsquic dylib 이 없으면 사유를 출력하고 통과한다.
#![allow(unsafe_code)]

mod common;
#[path = "../../beamlink-quic/tests/support/mod.rs"]
mod support;

use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use beamlink_host::testing::{MediaRecorder, RecordingHost, ScriptedRandom, open_config};
use beamlink_host::{
    AdaptiveQualityControl, Clock, ConnectionEvents, DeviceToken, EncodeExecutor, EncodeThread,
    FlowVideoPipeline, HostSession, HostTransport, SystemClock, VideoStreamSink,
};
use beamlink_protocol::{ControlMessage, ControlMessageType as T, DatagramFlags, InputEventType};
use beamlink_quic::client::{
    ClientEvent, ClientOptions, DEFAULT_CONNECT_TIMEOUT, MsQuicClient, ServerPin, VideoFrame,
};
use beamlink_quic::{BeamLinkTransport, MsQuicServer, ServerOptions, TransportConfiguration};
use common::{TempDir, WALL_START_US};
use support::{TIMEOUT, library_or_skip, test_identity, wait_until};

/// 앱의 화면 보기 항목과 같은 모양(지문 자리 표식 포함 — Host 는 지문이 빈 항목을 읽지 않는다).
fn trust_json(token_hash: &str) -> String {
    format!(
        r#"{{"devices":[{{"addedAt":"2026-12-14T00:00:00Z","blocked":false,"fingerprint":"BEAMLINK-WEB-SCREEN","id":"beamlink-web-screen","kind":"web","lastConnectedAt":null,"name":"Browser screen (this Mac)","tokenHash":"{token_hash}"}}]}}"#
    )
}

struct Rig {
    server: Arc<MsQuicServer>,
    events: ConnectionEvents,
    session: HostSession,
    media: MediaRecorder,
    recorder: beamlink_host::testing::Recorder,
    port: u16,
    _dir: TempDir,
}

fn rig(library: &std::path::Path, token_hash: &str) -> Rig {
    let server = Arc::new(MsQuicServer::new(
        TransportConfiguration::loopback_ephemeral(),
        test_identity(),
        ServerOptions {
            library_path: Some(library.to_path_buf()),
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
    assert_ne!(port, beamlink_quic::DEFAULT_LISTEN_PORT);

    let dir = TempDir::new("web-screen-loopback");
    let trust = dir.write("trusted_devices.json", &trust_json(token_hash));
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
    let recorder = host.recorder.clone();
    let mut config = open_config(trust);
    // 실제 앱처럼 인증 게이트를 켠다(`--require-pairing-approval`).
    config.require_pairing_approval = true;
    let session = HostSession::new(config, host.services);
    Rig {
        server,
        events,
        session,
        media,
        recorder,
        port,
        _dir: dir,
    }
}

fn connect(library: &std::path::Path, port: u16) -> (MsQuicClient, Receiver<ClientEvent>) {
    MsQuicClient::connect(ClientOptions {
        host: "127.0.0.1".into(),
        port,
        pin: ServerPin::of_certificate(&test_identity().certificate_der),
        library: Some(library.to_path_buf()),
        connect_timeout: DEFAULT_CONNECT_TIMEOUT,
        receive_video: true,
    })
    .expect("pinned connect")
}

/// 앱 웹 화면 중계가 보내는 첫 메시지들.
fn opening(token: &str) -> [ControlMessage; 3] {
    let settings = |message_type| ControlMessage {
        default_width: Some(1920),
        default_height: Some(1080),
        default_fps: Some(30),
        target_bitrate_bps: Some(4_000_000),
        codec: Some("h264".into()),
        audio_enabled: Some(false),
        lock_screen: Some(false),
        sleep_display: Some(false),
        ..ControlMessage::new(message_type)
    };
    [
        ControlMessage {
            auth_token: Some(token.into()),
            ..ControlMessage::new(T::DeviceAuth)
        },
        settings(T::VideoConfig),
        settings(T::StartVideo),
    ]
}

#[test]
fn web_screen_relay_authenticates_receives_video_and_injects_input() {
    let Some(library) = library_or_skip("web screen loopback") else {
        return;
    };
    let issued = DeviceToken::from_random_bytes(&[7; 32]);
    let mut rig = rig(&library, &issued.hash);
    let (client, events) = connect(&library, rig.port);
    for message in opening(&issued.token) {
        client.send_control(&message).expect("send");
    }
    assert!(
        wait_until(TIMEOUT, || {
            let _ = rig.session.poll_once(&rig.events);
            rig.session.is_running()
        }),
        "START_VIDEO after token auth starts the stream"
    );

    // 영상이 올 때까지 화면을 낸다. 클라이언트 이벤트에서 세션 id(VIDEO_CONFIG)와 첫 프레임을 받는다.
    let mut session_id = None;
    let mut frames: Vec<VideoFrame> = Vec::new();
    let mut timestamp = 0;
    let deadline = Instant::now() + TIMEOUT;
    while frames.len() < 3 && Instant::now() < deadline {
        timestamp += 33_000;
        let _ = rig.media.deliver(timestamp);
        let _ = rig.session.poll_once(&rig.events);
        while let Ok(event) = events.recv_timeout(Duration::from_millis(20)) {
            match event {
                ClientEvent::Control(message) if message.message_type == T::VideoConfig => {
                    session_id = message.session_id.or(session_id);
                }
                ClientEvent::Control(message) if message.message_type == T::Disconnect => {
                    panic!("host disconnected: {:?}", message.reason)
                }
                ClientEvent::Video(frame) => frames.push(frame),
                ClientEvent::Closed { reason } => panic!("closed: {reason}"),
                _ => {}
            }
        }
    }
    assert!(
        frames.len() >= 3,
        "video frames arrive on the client: {}",
        frames.len()
    );
    assert_ne!(
        frames[0].flags & DatagramFlags::KEYFRAME.bits(),
        0,
        "the first frame is a keyframe"
    );
    assert!(frames.windows(2).all(|w| w[0].frame_id < w[1].frame_id));
    assert!(!frames[0].payload.is_empty());
    let session_id = session_id.expect("the host tells the session id in VIDEO_CONFIG");

    // 브라우저 입력: 세션 id 를 실은 INPUT_EVENT 가 입력 주입까지 간다(화면 연결 소유자).
    rig.recorder.clear_calls();
    client
        .send_control(&ControlMessage {
            session_id: Some(session_id),
            timestamp_us: Some(1),
            event_type: Some(InputEventType::MouseMove),
            x: Some(0.5),
            y: Some(0.5),
            ..ControlMessage::new(T::InputEvent)
        })
        .expect("send input");
    assert!(
        wait_until(TIMEOUT, || {
            let _ = rig.session.poll_once(&rig.events);
            rig.recorder
                .calls()
                .iter()
                .any(|call| call.starts_with("input.inject"))
        }),
        "the move is injected: {:?}",
        rig.recorder.calls()
    );

    client.close();
    rig.server.stop();
}

#[test]
fn web_screen_relay_with_a_stale_token_is_refused() {
    let Some(library) = library_or_skip("web screen stale token") else {
        return;
    };
    let current = DeviceToken::from_random_bytes(&[8; 32]);
    let stale = DeviceToken::from_random_bytes(&[9; 32]);
    let mut rig = rig(&library, &current.hash);
    let (client, events) = connect(&library, rig.port);
    for message in opening(&stale.token) {
        let _ = client.send_control(&message);
    }
    let mut refused = false;
    let deadline = Instant::now() + TIMEOUT;
    while !refused && Instant::now() < deadline {
        let _ = rig.session.poll_once(&rig.events);
        while let Ok(event) = events.recv_timeout(Duration::from_millis(20)) {
            match event {
                ClientEvent::Control(message) if message.message_type == T::Disconnect => {
                    refused = true;
                }
                ClientEvent::Closed { .. } => refused = true,
                ClientEvent::Video(_) => panic!("no video for a stale token"),
                _ => {}
            }
        }
    }
    assert!(refused, "the host refuses a token it no longer knows");
    assert!(!rig.session.is_running());
    client.close();
    rig.server.stop();
}
