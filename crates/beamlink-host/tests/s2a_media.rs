//! 시험: 화면 캡처 규칙과 VideoToolbox 인코더 규칙(프레임워크 없이 도는 부분).
//!
//! - 캡처는 규칙 모듈([`beamlink_host::capture`])만 부른다. ScreenCaptureKit·화면 기록 권한·
//!   실제 화면은 건드리지 않는다.
//! - 인코더는 이 Mac 의 실제 VideoToolbox 로 **합성** BGRA 화소 버퍼를 인코딩한다(화면 권한
//!   불필요). Swift `BeamLinkMediaTests.testEncoderCreatesValidAccessUnit` 이관 포함.
//! - 파이프라인 E2E 는 실제 인코더 + 수동 실행기 + fake 캡처(합성 버퍼)·fake 스트림이다.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use beamlink_host::capture::{
    ALREADY_RUNNING_MESSAGE, BGRA_PIXEL_FORMAT, CaptureEngineError, CaptureSettings, CaptureState,
    CaptureTarget, DEFAULT_QUEUE_DEPTH, FALLBACK_FIRST_FIRE, FALLBACK_SILENCE, FallbackSource,
    HIGH_FPS_QUEUE_DEPTH, NO_DISPLAY_MESSAGE, PERMISSION_DENIED_MESSAGE, choose_capture_target,
    composite_layout, fallback_source, media_start_error, timestamp_us,
};
use beamlink_host::macos::{
    MacPixelBuffer, VideoToolboxEncoder, VideoToolboxEncoderFactory, encode_pixel_buffer,
    is_hardware_hevc_supported,
};
use beamlink_host::testing::{
    ManualEncodeExecutor, MediaRecorder, Recorder, RecordingHost, ScriptedRandom, open_config,
};
use beamlink_host::{
    CaptureStartError, CapturedFrame, Clock, DisplaySelection, EncodeExecutor, FlowVideoPipeline,
    FrameSink, HostSession, ManualClock, Rect, ScreenCapture, VideoEncoder, VideoEncoderFactory,
    VideoPipeline,
};
use beamlink_media::annex_b::{START_CODE, has_parameter_sets_before_idr, nal_unit_types};
use beamlink_media::{MediaError, VideoCodec, VideoEncoderConfig};
use beamlink_protocol::{DatagramFlags, ErrorCode};
use common::{SESSION, TempDir, WALL_START_US, video_config};

// MARK: - 캡처 규칙

#[test]
fn bgra_pixel_format_is_core_video_32bgra() {
    assert_eq!(
        BGRA_PIXEL_FORMAT,
        objc2_core_video::kCVPixelFormatType_32BGRA
    );
    assert_eq!(&BGRA_PIXEL_FORMAT.to_be_bytes(), b"BGRA");
}

#[test]
fn capture_settings_clamp_to_one_and_default_queue_depth() {
    let settings = CaptureSettings::new(0, -5, 0, 0, DisplaySelection::Main);
    assert_eq!(
        (
            settings.width,
            settings.height,
            settings.frames_per_second,
            settings.queue_depth
        ),
        (1, 1, 1, 1)
    );
    let host = CaptureSettings::for_encoder(&VideoEncoderConfig::DEFAULT, DisplaySelection::All);
    assert_eq!(
        (
            host.width,
            host.height,
            host.frames_per_second,
            host.queue_depth
        ),
        (1_280, 720, 30, DEFAULT_QUEUE_DEPTH)
    );
    assert_eq!(DEFAULT_QUEUE_DEPTH, 3);
    assert_eq!(host.selection, DisplaySelection::All);
    assert_eq!(host.minimum_frame_interval(), (1, 30));
}

#[test]
fn high_fps_capture_gets_a_deeper_queue() {
    let sixty = VideoEncoderConfig {
        frames_per_second: 60,
        ..VideoEncoderConfig::DEFAULT
    };
    let host = CaptureSettings::for_encoder(&sixty, DisplaySelection::Main);
    assert_eq!(host.queue_depth, DEFAULT_QUEUE_DEPTH);
    let fast = VideoEncoderConfig {
        frames_per_second: 120,
        ..VideoEncoderConfig::DEFAULT
    };
    let host = CaptureSettings::for_encoder(&fast, DisplaySelection::Main);
    assert_eq!(host.queue_depth, HIGH_FPS_QUEUE_DEPTH);
    assert_eq!(host.minimum_frame_interval(), (1, 120));
    assert_eq!(
        host.fallback_interval(),
        Duration::from_secs_f64(1.0 / 120.0)
    );
}

#[test]
fn fallback_timer_constants_and_interval() {
    assert_eq!(FALLBACK_FIRST_FIRE, Duration::from_millis(300));
    assert_eq!(FALLBACK_SILENCE, Duration::from_millis(300));
    let at = |fps| CaptureSettings::new(10, 10, fps, 3, DisplaySelection::Main).fallback_interval();
    assert_eq!(at(30), Duration::from_secs_f64(1.0 / 30.0));
    // 120fps 보다 빠르게 돌지 않는다.
    assert_eq!(at(240), Duration::from_secs_f64(1.0 / 120.0));
    assert_eq!(at(120), Duration::from_secs_f64(1.0 / 120.0));
}

#[test]
fn display_choice_follows_swift_rules() {
    // 목록이 비면 메인 디스플레이 폴링.
    assert_eq!(
        choose_capture_target(&[], DisplaySelection::All, 7),
        CaptureTarget::Polling {
            display_id: Some(7),
            probe_all: false
        }
    );
    // .all 은 SCK 대신 폴링 합성.
    assert_eq!(
        choose_capture_target(&[3, 1], DisplaySelection::All, 7),
        CaptureTarget::Polling {
            display_id: None,
            probe_all: true
        }
    );
    // .main 은 CGMainDisplayID 가 아니라 id 정렬 첫 디스플레이.
    assert_eq!(
        choose_capture_target(&[9, 4, 6], DisplaySelection::Main, 6),
        CaptureTarget::Stream { display_id: 4 }
    );
    assert_eq!(
        choose_capture_target(&[9, 4, 6], DisplaySelection::Single(6), 9),
        CaptureTarget::Stream { display_id: 6 }
    );
    // 없는 id 는 정렬 첫 디스플레이로.
    assert_eq!(
        choose_capture_target(&[9, 4, 6], DisplaySelection::Single(5), 9),
        CaptureTarget::Stream { display_id: 4 }
    );
}

#[test]
fn fallback_source_uses_configured_selection() {
    assert_eq!(
        fallback_source(DisplaySelection::All, Some(3), 1),
        FallbackSource::Composite
    );
    assert_eq!(
        fallback_source(DisplaySelection::Single(3), Some(3), 1),
        FallbackSource::Display(3)
    );
    assert_eq!(
        fallback_source(DisplaySelection::Main, None, 1),
        FallbackSource::Display(1)
    );
}

#[test]
fn timestamp_uses_pts_or_wall_clock() {
    assert_eq!(timestamp_us(Some(1.5), 99), 1_500_000);
    // 버림(UInt64(Double)).
    assert_eq!(timestamp_us(Some(0.000_001_9), 99), 1);
    assert_eq!(timestamp_us(Some(0.0), 99), 0);
    assert_eq!(timestamp_us(Some(-0.1), 99), 99);
    assert_eq!(timestamp_us(Some(f64::NAN), 99), 99);
    assert_eq!(timestamp_us(Some(f64::INFINITY), 99), 99);
    assert_eq!(timestamp_us(None, 99), 99);
}

#[test]
fn composite_layout_offsets_and_flips_y() {
    assert_eq!(composite_layout(&[]), None);
    // 메인 1440×900 at (0,0), 오른쪽 아래로 걸친 1920×1080 at (1440,300)(디스플레이 좌표는
    // 위가 원점). 캔버스 = 합집합 3360×1380, maxY 1380.
    let layout = composite_layout(&[
        Rect::new(0.0, 0.0, 1_440.0, 900.0),
        Rect::new(1_440.0, 300.0, 1_920.0, 1_080.0),
    ])
    .expect("layout");
    assert_eq!((layout.width, layout.height), (3_360, 1_380));
    assert_eq!(
        layout.draw_rects,
        vec![
            // y = 1380 - 900: CG 비트맵은 아래가 원점이라 위쪽 모니터가 큰 y 에 그려진다.
            Rect::new(0.0, 480.0, 1_440.0, 900.0),
            Rect::new(1_440.0, 0.0, 1_920.0, 1_080.0),
        ]
    );
    // 음수 원점(왼쪽 위 모니터)도 원점 오프셋을 뺀다.
    let left = composite_layout(&[
        Rect::new(0.0, 0.0, 100.0, 100.0),
        Rect::new(-50.0, -20.0, 50.0, 40.0),
    ])
    .expect("layout");
    assert_eq!((left.width, left.height), (150, 120));
    assert_eq!(
        left.draw_rects,
        vec![
            Rect::new(50.0, 0.0, 100.0, 100.0),
            Rect::new(0.0, 80.0, 50.0, 40.0)
        ]
    );
    // 소수 크기는 올림, 최소 1.
    let tiny = composite_layout(&[Rect::new(0.0, 0.0, 0.2, 10.4)]).expect("layout");
    assert_eq!((tiny.width, tiny.height), (1, 11));
}

#[test]
fn capture_state_numbers_frames_and_guards_old_streams() {
    let mut state = CaptureState::new();
    assert!(!state.is_active());
    assert_eq!(state.stream_frame(1, Duration::ZERO), None);
    state.install_stream(1, 42);
    assert_eq!(state.display_id(), Some(42));
    assert_eq!(state.stream_frame(1, Duration::from_millis(10)), Some(1));
    assert_eq!(state.stream_frame(1, Duration::from_millis(20)), Some(2));
    // 옛 스트림의 늦은 콜백은 번호를 받지 않는다.
    assert_eq!(state.stream_frame(7, Duration::from_millis(30)), None);
    // 재시작은 1부터.
    state.install_stream(2, 42);
    assert_eq!(state.stream_frame(1, Duration::from_millis(40)), None);
    assert_eq!(state.stream_frame(2, Duration::from_millis(40)), Some(1));
    assert_eq!(state.stop(), Some(2));
    assert!(!state.is_active());
    assert_eq!(state.display_id(), None);
    assert_eq!(state.stream_frame(2, Duration::from_millis(50)), None);
    assert_eq!(state.fallback_frame_id(), None);
}

#[test]
fn fallback_fires_only_after_300ms_of_stream_silence() {
    let mut state = CaptureState::new();
    assert!(!state.fallback_due(Duration::from_secs(10)), "stopped");
    state.install_stream(1, 1);
    // SCK 가 아직 아무것도 안 줬으면 곧바로 대상.
    assert!(state.fallback_due(Duration::ZERO));
    state.stream_frame(1, Duration::from_millis(1_000));
    assert!(!state.fallback_due(Duration::from_millis(1_299)));
    assert!(state.fallback_due(Duration::from_millis(1_300)));
    // 폴백 프레임도 같은 번호 열을 쓴다.
    assert_eq!(state.fallback_frame_id(), Some(2));
    assert_eq!(state.stream_frame(1, Duration::from_millis(1_310)), Some(3));
    // 폴링 전용은 스트림 없이 돈다.
    state.install_polling(None);
    assert!(state.is_active());
    assert!(state.fallback_due(Duration::ZERO));
    assert_eq!(state.fallback_frame_id(), Some(1));
    assert_eq!(state.stop(), None);
}

#[test]
fn start_errors_match_swift_messages_and_codes() {
    let denied = CaptureEngineError::ScreenRecordingPermissionDenied.start_error();
    assert_eq!(
        denied.message,
        "Mac Screen Recording permission is required. Enable it in System Settings > Privacy & Security > Screen & System Audio Recording, then restart BeamLink."
    );
    assert_eq!(denied.message, PERMISSION_DENIED_MESSAGE);
    assert_eq!(
        denied.code,
        Some(ErrorCode::ScreenRecordingPermissionDenied)
    );
    assert_eq!(
        denied.code.map(ErrorCode::as_str),
        Some("SCREEN_RECORDING_PERMISSION_DENIED")
    );
    let none = CaptureEngineError::NoDisplayAvailable.start_error();
    assert_eq!(
        (none.message.as_str(), none.code),
        ("No Mac display is available for capture.", None)
    );
    assert_eq!(none.message, NO_DISPLAY_MESSAGE);
    let running = CaptureEngineError::AlreadyRunning.start_error();
    assert_eq!(
        (running.message.as_str(), running.code),
        ("Screen capture is already running.", None)
    );
    assert_eq!(running.message, ALREADY_RUNNING_MESSAGE);
    let media = media_start_error(&MediaError::EncoderCreationFailed(-12_902));
    assert_eq!(
        (media.message.as_str(), media.code),
        ("encoder creation failed (-12902)", None)
    );
}

// MARK: - VideoToolbox 인코더(합성 버퍼)

fn small_config() -> VideoEncoderConfig {
    VideoEncoderConfig {
        width: 128,
        height: 72,
        frames_per_second: 30,
        target_bitrate_bps: 250_000,
        ..VideoEncoderConfig::DEFAULT
    }
}

fn gray_buffer(width: usize, height: usize, value: u8) -> MacPixelBuffer {
    let buffer = MacPixelBuffer::create_bgra(width, height).expect("pixel buffer");
    buffer.fill_bgra([value, value, value, 0xff]).expect("fill");
    buffer
}

#[test]
fn synthetic_pixel_buffer_is_bgra_of_requested_size() {
    let buffer = gray_buffer(128, 72, 0x40);
    assert_eq!((buffer.width(), buffer.height()), (128, 72));
    assert_eq!(buffer.pixel_format(), BGRA_PIXEL_FORMAT);
}

/// Swift `BeamLinkMediaTests.testEncoderCreatesValidAccessUnit`.
#[test]
fn swift_test_encoder_creates_valid_access_unit() {
    let mut encoder = VideoToolboxEncoder::new(small_config()).expect("encoder");
    let buffer = gray_buffer(128, 72, 0);
    let unit = encode_pixel_buffer(&mut encoder, 1, 0, &buffer, true).expect("encode");
    assert!(!unit.data.is_empty());
    assert!(unit.is_idr);
    let units = [unit];
    let idr: Vec<_> = units.iter().filter(|unit| unit.is_idr).collect();
    assert!(!idr.is_empty());
    assert!(idr.iter().any(|unit| unit.includes_configuration));
    assert!(
        idr.iter()
            .any(|unit| has_parameter_sets_before_idr(&unit.data))
    );
    assert!(units.iter().all(|unit| unit.data.starts_with(&START_CODE)));
}

#[test]
fn h264_keyframe_carries_sps_pps_then_idr_and_frame_fields() {
    let mut encoder = VideoToolboxEncoder::new(small_config()).expect("encoder");
    assert_eq!(encoder.active_codec(), VideoCodec::H264);
    assert_eq!(encoder.active_target_bitrate_bps(), 250_000);
    let buffer = gray_buffer(128, 72, 0x80);
    // 첫 프레임은 강제 없이도 IDR.
    let first = encode_pixel_buffer(&mut encoder, 1, 1_234, &buffer, false).expect("encode");
    assert_eq!((first.frame_id, first.timestamp_us), (1, 1_234));
    assert_eq!(first.codec, VideoCodec::H264);
    assert!(first.is_idr && first.includes_configuration);
    let types = nal_unit_types(&first.data);
    assert_eq!(&types[..2], &[7, 8], "SPS, PPS first: {types:?}");
    assert!(types.contains(&5), "IDR slice: {types:?}");
    // 4바이트 스타트 코드만(3바이트 코드 없음): 각 NAL 앞이 00 00 00 01.
    let four_byte_codes = first
        .data
        .windows(4)
        .filter(|window| *window == START_CODE)
        .count();
    assert_eq!(four_byte_codes, types.len());

    // 이어지는 프레임: IDR 판정과 파라미터 셋 동반이 함께 움직인다.
    for frame_id in 2..=5 {
        let unit = encode_pixel_buffer(&mut encoder, frame_id, frame_id * 33_333, &buffer, false)
            .expect("encode");
        assert_eq!(unit.includes_configuration, unit.is_idr, "frame {frame_id}");
        assert_eq!(
            unit.includes_configuration,
            nal_unit_types(&unit.data).starts_with(&[7, 8])
        );
    }
    // 강제 IDR(REQUEST_KEYFRAME 등).
    let forced = encode_pixel_buffer(&mut encoder, 6, 200_000, &buffer, true).expect("encode");
    assert!(forced.is_idr && forced.includes_configuration);
    assert!(has_parameter_sets_before_idr(&forced.data));
}

#[test]
fn bitrate_updates_ignore_same_and_non_positive_values() {
    let mut encoder = VideoToolboxEncoder::new(small_config()).expect("encoder");
    encoder.update_target_bitrate(250_000).expect("same");
    encoder.update_target_bitrate(0).expect("zero");
    encoder.update_target_bitrate(-1).expect("negative");
    assert_eq!(encoder.active_target_bitrate_bps(), 250_000);
    encoder
        .update_target_bitrate(180_000)
        .expect("live retarget");
    assert_eq!(encoder.active_target_bitrate_bps(), 180_000);
    // 바꾼 뒤에도 같은 세션으로 계속 인코딩한다.
    let buffer = gray_buffer(128, 72, 0x20);
    let unit = encode_pixel_buffer(&mut encoder, 1, 0, &buffer, false).expect("encode");
    assert!(unit.is_idr);
    encoder.finish();
}

#[test]
fn encoder_trait_rejects_frames_without_a_pixel_buffer() {
    let mut encoder = VideoToolboxEncoder::new(small_config()).expect("encoder");
    let frame = CapturedFrame {
        frame_id: 1,
        timestamp_us: 0,
        image: Arc::new(42_u32),
    };
    assert_eq!(
        VideoEncoder::encode(&mut encoder, &frame, true),
        Err(MediaError::SampleBufferUnavailable)
    );
    let frame = CapturedFrame {
        frame_id: 1,
        timestamp_us: 7,
        image: gray_buffer(128, 72, 0).into_frame_image(),
    };
    let unit = VideoEncoder::encode(&mut encoder, &frame, false).expect("encode");
    assert_eq!(unit.timestamp_us, 7);
}

#[test]
fn factory_reports_the_codec_the_encoder_really_uses() {
    let factory = VideoToolboxEncoderFactory;
    assert_eq!(factory.resolve_codec(VideoCodec::H264), VideoCodec::H264);
    let expected = if is_hardware_hevc_supported() {
        VideoCodec::Hevc
    } else {
        VideoCodec::H264
    };
    assert_eq!(factory.resolve_codec(VideoCodec::Hevc), expected);
    let encoder = VideoToolboxEncoder::new(small_config().with_codec(VideoCodec::Hevc))
        .expect("hevc request");
    assert_eq!(encoder.active_codec(), expected);
}

/// Baseline 요청은 실제로 Baseline SPS(profile_idc 66)를 내고, 상대에게는 `h264` 로 알린다.
#[test]
fn baseline_request_encodes_a_baseline_stream() {
    let requested = VideoCodec::from_wire(VideoCodec::H264_BASELINE_REQUEST).expect("known name");
    assert_eq!(
        VideoToolboxEncoderFactory.resolve_codec(requested),
        requested
    );
    assert_eq!(requested.as_str(), "h264");
    for (codec, profile_idc) in [(requested, 66), (VideoCodec::H264, 100)] {
        let mut encoder =
            VideoToolboxEncoder::new(small_config().with_codec(codec)).expect("encoder");
        let unit = encode_pixel_buffer(&mut encoder, 1, 0, &gray_buffer(128, 72, 0), true)
            .expect("encode");
        assert!(unit.is_idr && unit.includes_configuration);
        assert_eq!(unit.data[4] & 0x1f, 7, "SPS first");
        assert_eq!(unit.data[5], profile_idc);
    }
}

#[test]
fn hevc_keyframe_carries_vps_sps_pps_when_hardware_is_present() {
    if !is_hardware_hevc_supported() {
        // 하드웨어 HEVC 가 없는 Mac 은 fallback 만 본다(위 시험).
        return;
    }
    let mut encoder =
        VideoToolboxEncoder::new(small_config().with_codec(VideoCodec::Hevc)).expect("encoder");
    let unit =
        encode_pixel_buffer(&mut encoder, 1, 0, &gray_buffer(128, 72, 0), true).expect("encode");
    assert_eq!(unit.codec, VideoCodec::Hevc);
    assert!(unit.is_idr && unit.includes_configuration);
    // HEVC NAL type = (byte0 & 0x7e) >> 1: VPS 32, SPS 33, PPS 34.
    let hevc_types: Vec<u8> = unit
        .data
        .windows(5)
        .filter(|window| window[..4] == START_CODE)
        .map(|window| (window[4] & 0x7e) >> 1)
        .collect();
    assert_eq!(&hevc_types[..3], &[32, 33, 34], "{hevc_types:?}");
    assert!(
        hevc_types.iter().any(|t| (19..=21).contains(t)),
        "{hevc_types:?}"
    );
}

// MARK: - 파이프라인 E2E(실제 인코더, 합성 버퍼)

/// 시작마다 손잡이를 남기는 fake 캡처 — 화면 대신 합성 버퍼를 낸다.
#[derive(Clone, Default)]
struct SyntheticCapture(Arc<Mutex<Option<FrameSink>>>);

impl ScreenCapture for SyntheticCapture {
    fn start(
        &mut self,
        _config: &VideoEncoderConfig,
        frames: FrameSink,
    ) -> Result<(), CaptureStartError> {
        *self.0.lock().unwrap() = Some(frames);
        Ok(())
    }

    fn stop(&mut self) {
        *self.0.lock().unwrap() = None;
    }

    fn stop_and_wait(&mut self) {
        self.stop();
    }
}

impl SyntheticCapture {
    fn deliver(&self, frame_id: u64, timestamp_us: u64, value: u8) {
        let sink = self.0.lock().unwrap().clone().expect("capture running");
        sink.deliver(CapturedFrame {
            frame_id,
            timestamp_us,
            image: gray_buffer(128, 72, value).into_frame_image(),
        });
    }
}

#[test]
fn pipeline_sends_real_h264_frames_with_wire_flags() {
    let media = MediaRecorder::default();
    let recorder = Recorder::default();
    let executor = ManualEncodeExecutor::new();
    let executor_handle: Arc<dyn EncodeExecutor> = executor.clone();
    let clock: Arc<dyn Clock> = Arc::new(ManualClock::new(WALL_START_US));
    let capture = SyntheticCapture::default();
    let mut pipeline = FlowVideoPipeline::new(
        clock,
        media.stream(),
        executor_handle,
        Box::new(capture.clone()),
        Box::new(VideoToolboxEncoderFactory),
        recorder.event_sink(),
    );
    pipeline
        .start_capture(SESSION, &small_config())
        .expect("start");
    executor.run_pending();
    for frame_id in 1..=3 {
        capture.deliver(frame_id, frame_id * 1_000, frame_id as u8 * 40);
        executor.run_pending();
    }
    let frames = media.take_sent_frames();
    assert_eq!(frames.len(), 3);
    let first = &frames[0];
    assert_eq!(
        (first.session_id, first.frame_id, first.timestamp_us),
        (SESSION, 1, 1_000)
    );
    assert_eq!(
        first.flags,
        DatagramFlags::KEYFRAME
            | DatagramFlags::FRAME_START
            | DatagramFlags::FRAME_END
            | DatagramFlags::CONFIG
    );
    assert!(has_parameter_sets_before_idr(&first.payload));
    for frame in &frames[1..] {
        assert!(
            frame
                .flags
                .contains(DatagramFlags::FRAME_START | DatagramFlags::FRAME_END)
        );
        assert!(frame.payload.starts_with(&START_CODE));
    }
    // 정지 후 늦은 프레임은 보내지 않는다.
    pipeline.stop_capture_and_wait();
    executor.run_pending();
    assert!(media.take_sent_frames().is_empty());
}

// MARK: - P-1 비재현: VIDEO_CONFIG 코덱 = 실제 인코더 코덱

/// 하드웨어 HEVC 가 없는 Mac 의 인코더 공장 흉내.
struct NoHevcFactory(Box<dyn VideoEncoderFactory>);

impl VideoEncoderFactory for NoHevcFactory {
    fn create(
        &mut self,
        config: &VideoEncoderConfig,
    ) -> Result<Box<dyn VideoEncoder>, CaptureStartError> {
        self.0.create(config)
    }

    fn resolve_codec(&self, _requested: VideoCodec) -> VideoCodec {
        VideoCodec::H264
    }
}

#[test]
fn video_config_announces_the_codec_the_encoder_will_use() {
    let dir = TempDir::new("s2a-codec");
    let mut host = RecordingHost::new(WALL_START_US, ScriptedRandom::new(0..=255));
    let media = MediaRecorder::default();
    let executor: Arc<dyn EncodeExecutor> = ManualEncodeExecutor::new();
    host.services.video = Box::new(FlowVideoPipeline::new(
        Arc::clone(&host.services.clock),
        media.stream(),
        executor,
        media.capture(),
        Box::new(NoHevcFactory(media.encoders())),
        host.recorder.event_sink(),
    ));
    let recorder = host.recorder.clone();
    let mut session =
        HostSession::new(open_config(dir.file("trusted_devices.json")), host.services);
    session.note_client_connected(Some("127.0.0.1:50000".into()));
    let mut message = video_config(1280, 720, Some(true));
    message.codec = Some("hevc".into());
    session.handle(message);
    session.run_deferred();
    assert_eq!(session.video_config().codec, VideoCodec::H264);
    recorder.take_sent();
    // 그 설정이 VIDEO_CONFIG 로 나간다.
    session.handle(common::start_video(Some(SESSION)));
    session.run_deferred();
    let codecs: Vec<Option<String>> = recorder
        .take_sent()
        .into_iter()
        .filter(|sent| sent.default_width.is_some())
        .map(|sent| sent.codec)
        .collect();
    assert!(!codecs.is_empty(), "VIDEO_CONFIG sent");
    assert!(
        codecs.iter().all(|codec| codec.as_deref() == Some("h264")),
        "{codecs:?}"
    );
}
