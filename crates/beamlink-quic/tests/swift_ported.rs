//! Tests/BeamLinkTransportTests 중 서버 계층(MsQuicServer·스트림 수명·전송
//! 설정·FakeTransport) 테스트를 1:1 로 옮겼다. 모듈·함수 이름은 Swift 클래스·
//! 테스트 이름을 따른다(매핑).
//!
//! Swift 가 소스 문자열을 grep 하던 두 테스트(verbose 로깅·터미널 전용 스트림
//! 수명)는 같은 계약을 실제 동작으로 확인하게 바꿨다 — Rust 소스 문자열은
//! 계약이 아니다. 실제 msquic 이 필요한 테스트는 dylib 이 없으면 skip 한다.
//!
//! 이관하지 않음(W6 InputInjector·클립보드·Bonjour 소관, 18개):
//! - BeamLinkTransportTests.testTextFocusCheckIsDelayedAndRunsAfterMouseOrKeyboardFocusChanges
//!   (입력 포커스 — InputInjector)
//! - BeamLinkTransportTests.testMacClipboardPushSyncSendsInitialAndChangedPasteboardText,
//!   testMacClipboardPushSyncDoesNotEchoAndroidOriginatedClipboardSet (MacClipboardPushSync)
//! - BonjourAdvertiserTests 6개, ClipboardTextLimitsTests 4개, InputLatencyStatsTests 5개
#![allow(unsafe_code)]

mod support;

use std::sync::{Arc, Mutex};

use beamlink_protocol::{
    AudioDatagram, ControlMessage, ControlMessageType as T, DatagramFlags, TerminalFrameKind,
    TerminalStreamFrame, Uuid, VideoDatagram,
};
use beamlink_quic::{
    BeamLinkTransport, FakeTransport, HostCertificate, MsQuicServer, ServerOptions,
    TransportConfiguration, TransportError, TransportState,
};
use support::{LoopbackClient, TIMEOUT, library_or_skip, test_identity, wait_until};

const SESSION: Uuid = Uuid::from_u128(0x0F0E0D0C_0B0A_0908_0706_050403020100);

fn datagram(flags: DatagramFlags, payload: Vec<u8>, timestamp_us: u64) -> VideoDatagram {
    VideoDatagram::new(SESSION, 1, 0, 1, timestamp_us, flags, payload).unwrap()
}

mod beam_link_transport_tests {
    use super::*;

    #[test]
    fn test_module_exports_transport_constants() {
        assert_eq!(beamlink_quic::MODULE_NAME, "BeamLinkTransport");
        assert_eq!(beamlink_quic::DEFAULT_LISTEN_PORT, 8_484);
        assert_eq!(beamlink_quic::MSQUIC_PINNED_VERSION, "2.6.4");
        assert_eq!(
            beamlink_quic::VIDEO_STREAM_ID,
            beamlink_protocol::VIDEO_STREAM_ID
        );
    }

    #[test]
    fn test_transport_configuration_rejects_invalid_ports() {
        assert_eq!(
            TransportConfiguration::new(0, true),
            Err(TransportError::InvalidPort(0))
        );
        assert_eq!(
            TransportConfiguration::new(65_536, true),
            Err(TransportError::InvalidPort(65_536))
        );
    }

    #[test]
    fn test_fake_transport_uses_reliable_control_and_datagram_video_queues() {
        let transport = FakeTransport::new(TransportConfiguration::new(49_200, true).unwrap());
        assert_eq!(transport.state(), TransportState::Idle);

        let start = ControlMessage {
            session_id: Some(Uuid::from_u128(1)),
            ..ControlMessage::new(T::StartVideo)
        };
        assert_eq!(
            transport.send_control(&start),
            Err(TransportError::NotListening)
        );

        transport.start_listening().unwrap();
        assert_eq!(
            transport.state(),
            TransportState::Listening { port: 49_200 }
        );

        let hello = ControlMessage {
            session_id: Some(SESSION),
            supports_datagram: Some(true),
            video_stream_id: Some(beamlink_protocol::VIDEO_STREAM_ID),
            ..ControlMessage::new(T::Hello)
        };
        transport.send_control(&hello).unwrap();
        assert_eq!(
            transport.sent_control_messages(),
            std::slice::from_ref(&hello)
        );

        let video = datagram(
            DatagramFlags::KEYFRAME
                | DatagramFlags::FRAME_START
                | DatagramFlags::FRAME_END
                | DatagramFlags::CONFIG,
            vec![0x00, 0x00, 0x00, 0x01, 0x65],
            123,
        );
        transport.send_video_datagram(&video).unwrap();
        assert_eq!(
            transport.sent_video_datagrams(),
            std::slice::from_ref(&video)
        );

        transport.enqueue_inbound_control(hello.clone());
        transport
            .enqueue_inbound_video_datagram(video.clone())
            .unwrap();
        assert_eq!(transport.receive_control(), Ok(Some(hello)));
        assert_eq!(transport.receive_video_datagram(), Ok(Some(video)));
        assert_eq!(transport.receive_control(), Ok(None));
        assert_eq!(transport.receive_video_datagram(), Ok(None));
    }

    #[test]
    fn test_fake_transport_can_disable_datagram_path_without_control_fallback() {
        let transport = FakeTransport::new(TransportConfiguration::new(8_484, false).unwrap());
        transport.start_listening().unwrap();
        let video = datagram(
            DatagramFlags::FRAME_START | DatagramFlags::FRAME_END,
            vec![0x01],
            1,
        );

        assert_eq!(
            transport.send_video_datagram(&video),
            Err(TransportError::DatagramDisabled)
        );
        assert!(transport.sent_control_messages().is_empty());
        assert!(transport.sent_video_datagrams().is_empty());
    }

    #[test]
    fn test_ms_quic_server_fails_actionably_when_library_is_unavailable() {
        let server = MsQuicServer::new(
            TransportConfiguration::new(49_200, true).unwrap(),
            HostCertificate::new(vec![0x30, 0x00], None),
            ServerOptions {
                library_path: Some("/tmp/beamlink-missing-libmsquic.dylib".into()),
                ..ServerOptions::default()
            },
        );

        let Err(TransportError::MsquicUnavailable(message)) = server.start_listening() else {
            panic!("expected msquicUnavailable");
        };
        assert!(message.contains("scripts/fetch-msquic.sh"));
        assert!(message.contains("scripts/build-msquic-macos.sh"));
        assert_eq!(server.state(), TransportState::Idle);
    }

    /// Swift 는 소스에 `verboseTransportLogging: Bool = false` 와 verbose 가드가
    /// 있는지 grep 했다. 같은 계약(기본은 verbose 꺼짐, 송신·스트림 이벤트 줄은
    /// verbose 에서만, 런타임 토글 가능)을 실제 서버로 확인한다.
    #[test]
    fn test_ms_quic_transport_logging_is_verbose_only_by_default() {
        assert!(!ServerOptions::default().verbose_transport_logging);
        let Some(library) = library_or_skip("verbose_logging") else {
            return;
        };
        let _serial = support_serial();
        let lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let sink = Arc::clone(&lines);
        let server = MsQuicServer::new(
            TransportConfiguration::loopback_ephemeral(),
            test_identity(),
            ServerOptions {
                library_path: Some(library.clone()),
                diagnostics_sink: Some(Arc::new(move |line: &str| {
                    sink.lock().unwrap().push(line.into())
                })),
                ..ServerOptions::default()
            },
        );
        server.start_listening().unwrap();
        let client = LoopbackClient::connect(&library, server.bound_port().unwrap()).unwrap();
        assert!(wait_until(TIMEOUT, || server.is_control_stream_ready()));
        let control = client.server_control_stream();
        let pong = ControlMessage::new(T::Pong);

        let video = datagram(DatagramFlags::FRAME_START, vec![1, 2, 3], 10);
        let audio = AudioDatagram::new(1, 10, vec![4, 5]);

        server.send_control(&pong).unwrap();
        client.wait_for_control(control, 1);
        server.send_video_datagram(&video).unwrap();
        server.send_audio_datagram(&audio).unwrap();
        assert_eq!(client.wait_for_datagrams(2).len(), 2);
        let verbose_only = |lines: &[String]| {
            lines.iter().any(|line| {
                line.contains("beamlink_msquic_control_send_start")
                    || line.contains("beamlink_msquic_stream_event")
                    || line.contains("beamlink_msquic_video_datagram_sent")
                    || line.contains("beamlink_msquic_audio_datagram_sent")
            })
        };
        assert!(!verbose_only(&lines.lock().unwrap()));

        server.set_verbose_logging(true);
        server.send_control(&pong).unwrap();
        client.wait_for_control(control, 2);
        server.send_video_datagram(&video).unwrap();
        server.send_audio_datagram(&audio).unwrap();
        assert_eq!(client.wait_for_datagrams(4).len(), 4);
        let lines = lines.lock().unwrap().clone();
        assert!(lines.iter().any(|line| {
            line.starts_with(r#"{"event":"beamlink_msquic_control_send_start","type":"PONG""#)
        }));
        // Swift 의 `beamlink_msquic_video_datagram_sent`·`..._audio_...` grep 을 동작으로.
        assert!(lines.iter().any(|line| {
            line.starts_with(
                r#"{"event":"beamlink_msquic_video_datagram_sent","frame_count":"2","frame_id":"1""#,
            )
        }));
        assert!(lines.iter().any(|line| {
            line.starts_with(
                r#"{"event":"beamlink_msquic_audio_datagram_sent","packet_count":"2","packet_id":"1""#,
            )
        }));

        client.close();
        server.stop();
    }
}

mod terminal_only_stream_lifecycle_tests {
    use super::*;

    /// Swift 는 connectionReady 본문에 `openVideoStream(on: connection)` 이
    /// 없는지 grep 했다. 같은 계약을 동작으로: 터미널만 쓰는 세션은 폰의
    /// unidirectional 슬롯을 쓰지 않고, 영상 스트림은 open_video_stream 에서만 열린다.
    #[test]
    fn test_video_stream_is_lazy_and_terminal_only_does_not_claim_the_peer_unidirectional_slot() {
        let Some(library) = library_or_skip("terminal_only_lifecycle") else {
            return;
        };
        let _serial = support_serial();
        let server = MsQuicServer::new(
            TransportConfiguration::loopback_ephemeral(),
            test_identity(),
            ServerOptions {
                library_path: Some(library.clone()),
                diagnostics_sink: Some(Arc::new(|_: &str| {})),
                ..ServerOptions::default()
            },
        );
        server.start_listening().unwrap();
        let client = LoopbackClient::connect(&library, server.bound_port().unwrap()).unwrap();
        assert!(wait_until(TIMEOUT, || server.is_control_stream_ready()));

        server.open_terminal_stream().unwrap();
        assert!(wait_until(TIMEOUT, || server.is_terminal_stream_ready()));
        server.send_terminal_channel_tag().unwrap();
        let frame =
            TerminalStreamFrame::new("t", TerminalFrameKind::Snapshot, 1, 80, 24, b"$ ".to_vec())
                .unwrap();
        server.send_terminal_frame(&frame).unwrap();
        let streams = client.wait_for_peer_streams(2);
        client.wait_for_bytes(streams[1].handle, 1 + frame.encode().len());
        assert!(
            client
                .peer_streams()
                .iter()
                .all(|stream| !stream.unidirectional)
        );

        server.open_video_stream().unwrap();
        let streams = client.wait_for_peer_streams(3);
        assert_eq!(
            streams
                .iter()
                .filter(|stream| stream.unidirectional)
                .count(),
            1
        );

        client.close();
        server.stop();
    }
}

/// loopback.rs 와 같은 프로세스가 아니므로 이 바이너리 안에서만 직렬화한다.
fn support_serial() -> std::sync::MutexGuard<'static, ()> {
    static SERIAL: Mutex<()> = Mutex::new(());
    SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
