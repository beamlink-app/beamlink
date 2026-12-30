//! W5 영상 경로 통합 시험: 세션 코어 + 실제 [`FlowVideoPipeline`]·
//! [`AdaptiveQualityControl`] 위에 캡처·인코더·영상 스트림만 fake 로 둔다. 인코딩은
//! 수동 실행기를 테스트가 돌리고, 시간은 수동 시계로만 움직인다.
//!
//! 테스트 이름 앞의 `par_*` 는 검증 번호다:
//! - 창 공식·늦은 ACK 무시(세션 연동)
//! - flow bitrate tick·retarget(세션 연동)
//! - 품질 평활·지속·간격 → 단계 변경(세션 연동)
//! - 최신 프레임 선택·IDR 간격
//! - FRAME_ACK 연동(여기서는 fake 스트림, 실제 QUIC 은 `video_loopback.rs`)

mod common;

use std::sync::Arc;
use std::time::Duration;

use beamlink_host::testing::{
    ManualEncodeExecutor, MediaRecorder, Recorder, RecordingHost, ScriptedRandom, open_config,
};
use beamlink_host::{
    AudioDatagramSender, CaptureStartError, HostEvent, HostSession, ManualClock, StatsSnapshot,
    VIDEO_STREAM_FRAME_HEADER_SIZE,
};
use beamlink_media::EncodedAudioPacket;
use beamlink_protocol::{ControlMessage, ControlMessageType as T, DatagramFlags, ErrorCode};
use common::{SESSION, TempDir, WALL_START_US, hello};

struct VideoRig {
    session: HostSession,
    recorder: Recorder,
    clock: ManualClock,
    media: MediaRecorder,
    executor: Arc<ManualEncodeExecutor>,
    _dir: TempDir,
}

impl VideoRig {
    fn new() -> Self {
        let dir = TempDir::new("video");
        let mut host = RecordingHost::new(WALL_START_US, ScriptedRandom::new(0..=255));
        let (media, executor) = host.use_flow_video();
        let session =
            HostSession::new(open_config(dir.file("trusted_devices.json")), host.services);
        let mut rig = Self {
            session,
            recorder: host.recorder,
            clock: host.clock,
            media,
            executor,
            _dir: dir,
        };
        rig.session
            .note_client_connected(Some("127.0.0.1:50000".into()));
        rig.recorder.clear_calls();
        rig.recorder.take_events();
        rig.recorder.take_sent();
        rig
    }

    fn feed(&mut self, message: ControlMessage) {
        self.session.handle(message);
        self.session.run_deferred();
    }

    fn advance(&mut self, by: Duration) {
        self.clock.advance(by);
        self.session.tick();
    }

    /// 지금 캡처가 화면 한 장을 내고, 인코드 실행기를 비운다.
    fn frame(&mut self, timestamp_us: u64) -> u64 {
        let id = self.media.deliver(timestamp_us).expect("capture running");
        self.executor.run_pending();
        id
    }

    fn ack(&mut self, frame_id: u64) {
        self.feed(ControlMessage {
            session_id: Some(SESSION),
            frame_id: Some(frame_id),
            ..ControlMessage::new(T::FrameAck)
        });
        self.executor.run_pending();
    }

    fn stats(&mut self) -> StatsSnapshot {
        self.session.emit_stats().expect("session active")
    }

    fn sent_ids(&self) -> Vec<u64> {
        self.media
            .sent_frames()
            .iter()
            .map(|frame| frame.frame_id)
            .collect()
    }

    fn video_configs(&self) -> Vec<ControlMessage> {
        self.recorder
            .sent()
            .into_iter()
            .filter(|message| message.message_type == T::VideoConfig)
            .collect()
    }

    fn warnings(&self, event_name: &str) -> usize {
        self.recorder
            .events()
            .iter()
            .filter(
                |event| matches!(event, HostEvent::Warning { event, .. } if *event == event_name),
            )
            .count()
    }
}

fn start(
    width: u16,
    height: u16,
    fps: u16,
    bitrate: u32,
    frame_ack: Option<bool>,
) -> ControlMessage {
    ControlMessage {
        session_id: Some(SESSION),
        requested_video_stream_id: Some(1),
        default_width: Some(width),
        default_height: Some(height),
        default_fps: Some(fps),
        target_bitrate_bps: Some(bitrate),
        frame_ack,
        ..ControlMessage::new(T::StartVideo)
    }
}

fn report(rtt_ms: Option<u32>, loss: Option<f64>) -> ControlMessage {
    ControlMessage {
        session_id: Some(SESSION),
        rtt_ms,
        packet_loss_percent: loss,
        ..ControlMessage::new(T::TelemetryReport)
    }
}

const IDR_FLAGS: DatagramFlags = DatagramFlags(0x000f);
const P_FLAGS: DatagramFlags = DatagramFlags(0x0006);

// MARK: - 최신 프레임 선택·IDR

/// 인코더가 바쁜 사이 들어온 화면은 최신 1장만 남고, 덮인 것은 droppedFrames.
#[test]
fn par_1_647_latest_frame_replaces_the_waiting_one_and_counts_drops() {
    let mut rig = VideoRig::new();
    rig.feed(start(1280, 720, 30, 4_000_000, None));
    for timestamp in [0, 33_000, 66_000] {
        rig.media.deliver(timestamp);
    }
    rig.executor.run_pending();
    assert_eq!(rig.sent_ids(), [3], "only the newest screen is encoded");
    assert_eq!(rig.stats().dropped_frames, 2);
    // 첫 프레임은 캡처 시작의 강제 IDR.
    assert_eq!(rig.media.sent_frames()[0].flags, IDR_FLAGS);
    // 다음 화면은 자기 드레인을 다시 연다.
    rig.frame(99_000);
    assert_eq!(rig.sent_ids(), [3, 4]);
    assert_eq!(rig.media.sent_frames()[1].flags, P_FLAGS);
}

/// 미지원 폰: 주기 IDR 2초(인코더 설정), 창 없음 — ACK 없이도 계속 보낸다.
#[test]
fn par_1_647_phone_without_frame_ack_keeps_a_two_second_idr_and_no_window() {
    let mut rig = VideoRig::new();
    rig.feed(start(1280, 720, 30, 4_000_000, None));
    assert_eq!(rig.media.encoder_configs()[0].keyframe_interval_seconds, 2);
    for index in 0..10 {
        rig.frame(index * 500_000);
    }
    let frames = rig.media.sent_frames();
    assert_eq!(frames.len(), 10, "no ACK needed");
    let idr: Vec<u64> = frames
        .iter()
        .filter(|frame| frame.flags == IDR_FLAGS)
        .map(|frame| frame.timestamp_us)
        .collect();
    assert_eq!(idr, [0, 2_000_000, 4_000_000]);
    // 그 폰의 FRAME_ACK 는 세션이 걸러 창에 닿지 않는다.
    rig.ack(10);
    let stats = rig.stats();
    assert!(!stats.frame_ack);
    assert_eq!(stats.frames_in_flight, 0);
    assert_eq!(stats.flow_bitrate_bps, None);
}

/// ACK 폰: 주기 IDR 3600초(사실상 끔). 첫 프레임만 IDR.
#[test]
fn par_1_647_frame_ack_phone_gets_a_3600_second_idr_interval() {
    let mut rig = VideoRig::new();
    rig.feed(start(1280, 720, 30, 4_000_000, Some(true)));
    assert_eq!(
        rig.media.encoder_configs()[0].keyframe_interval_seconds,
        3_600
    );
    for index in 0..10 {
        let id = rig.frame(index * 500_000);
        rig.ack(id);
    }
    let flags: Vec<DatagramFlags> = rig.media.sent_frames().iter().map(|f| f.flags).collect();
    assert_eq!(flags.len(), 10);
    assert_eq!(flags[0], IDR_FLAGS);
    assert!(flags[1..].iter().all(|flags| *flags == P_FLAGS));
}

/// REQUEST_KEYFRAME: 다음 인코딩 프레임이 IDR(파라미터 셋 포함), 번호는 이어진다.
#[test]
fn par_1_627_request_keyframe_makes_the_next_encoded_frame_an_idr() {
    let mut rig = VideoRig::new();
    rig.feed(start(1280, 720, 30, 4_000_000, None));
    rig.frame(0);
    rig.frame(33_000);
    rig.feed(ControlMessage {
        session_id: Some(SESSION),
        reason: Some("decoder_reset".into()),
        ..ControlMessage::new(T::RequestKeyframe)
    });
    rig.frame(66_000);
    rig.frame(99_000);
    let frames = rig.media.sent_frames();
    let flags: Vec<DatagramFlags> = frames.iter().map(|frame| frame.flags).collect();
    assert_eq!(flags, [IDR_FLAGS, P_FLAGS, IDR_FLAGS, P_FLAGS]);
    assert_eq!(rig.sent_ids(), [1, 2, 3, 4]);
    let forced: Vec<bool> = rig.media.encodes().iter().map(|e| e.forced).collect();
    assert_eq!(forced, [true, false, true, false]);
}

/// 손실 ≥5% keyframe 과 스트림 송신 실패 keyframe 은 같은 3초 rate limit 을 쓴다.
#[test]
fn par_1_647_loss_and_send_failure_share_the_three_second_keyframe_limit() {
    let mut rig = VideoRig::new();
    rig.feed(start(1280, 720, 30, 4_000_000, None));
    rig.frame(0);
    rig.advance(Duration::from_secs(10));
    rig.feed(report(None, Some(6.0)));
    rig.frame(1_000);
    rig.advance(Duration::from_secs(1));
    rig.media.set_fail_send(true);
    rig.frame(2_000); // 실패: 10초 강제 뒤 1초라 IDR 강제 없음
    rig.media.set_fail_send(false);
    rig.frame(3_000);
    rig.advance(Duration::from_secs(2));
    rig.media.set_fail_send(true);
    rig.frame(4_000); // 실패: 마지막 강제 뒤 3초 → 강제
    rig.media.set_fail_send(false);
    rig.frame(5_000);
    rig.advance(Duration::from_secs(1));
    // 송신 실패 강제 뒤 1초 → 생략. (손실 평활 5.7% 로 혼잡 2표본 — 단계는 그대로.)
    rig.feed(report(None, Some(5.0)));
    rig.frame(6_000);

    let idr: Vec<u64> = rig
        .media
        .sent_frames()
        .iter()
        .filter(|frame| frame.flags == IDR_FLAGS)
        .map(|frame| frame.frame_id)
        .collect();
    assert_eq!(idr, [1, 2, 6], "start, loss, then the send failure at 13 s");
    assert_eq!(rig.sent_ids(), [1, 2, 4, 6, 7]);
    assert_eq!(
        rig.warnings("beamlink_real_msquic_video_frame_send_failed"),
        2
    );
}

/// 인코딩 실패도 같은 경로(경고 + rate limit 안의 IDR 강제).
#[test]
fn par_1_647_encode_failure_forces_the_next_keyframe() {
    let mut rig = VideoRig::new();
    rig.feed(start(1280, 720, 30, 4_000_000, None));
    rig.frame(0);
    rig.advance(Duration::from_secs(5));
    rig.media.set_fail_encode(true);
    rig.frame(1_000);
    rig.media.set_fail_encode(false);
    rig.frame(2_000);
    let frames = rig.media.sent_frames();
    assert_eq!(rig.sent_ids(), [1, 3]);
    assert_eq!(frames[1].flags, IDR_FLAGS);
    assert_eq!(
        rig.warnings("beamlink_real_msquic_video_frame_send_failed"),
        1
    );
}

/// 송출 레코드: 프레임당 1개, session_id·frame_id·timestamp 는 캡처 값 그대로.
#[test]
fn par_1_647_each_frame_is_one_stream_record_with_capture_ids() {
    let mut rig = VideoRig::new();
    rig.feed(start(1280, 720, 30, 4_000_000, None));
    rig.frame(123_456);
    let frame = &rig.media.sent_frames()[0];
    assert_eq!(frame.session_id, SESSION);
    assert_eq!(frame.frame_id, 1);
    assert_eq!(frame.timestamp_us, 123_456);
    assert_eq!(frame.payload, [0, 0, 0, 1, 0x65, 1]);
    assert!(
        frame
            .flags
            .contains(DatagramFlags::FRAME_START | DatagramFlags::FRAME_END)
    );
}

// MARK: - 창(세션 연동)

/// 창 3장이 차면 인코딩을 멈추고, ACK 가 드레인을 다시 열어 그사이 최신 화면을 보낸다.
#[test]
fn par_1_644_full_window_holds_the_newest_frame_until_an_ack_restarts_the_drain() {
    let mut rig = VideoRig::new();
    rig.feed(start(1280, 720, 30, 4_000_000, Some(true)));
    for index in 0..3 {
        rig.frame(index * 33_000);
    }
    assert_eq!(rig.sent_ids(), [1, 2, 3]);
    rig.media.deliver(99_000);
    rig.media.deliver(132_000);
    assert_eq!(
        rig.executor.pending(),
        0,
        "closed window schedules no drain"
    );
    rig.executor.run_pending();
    assert_eq!(rig.sent_ids(), [1, 2, 3]);
    let stats = rig.stats();
    assert!(stats.frame_ack);
    assert_eq!((stats.frame_window, stats.frames_in_flight), (3, 3));
    assert_eq!(stats.dropped_frames, 1, "frame 4 was replaced by 5");

    rig.clock.advance(Duration::from_millis(20));
    rig.ack(1);
    assert_eq!(
        rig.sent_ids(),
        [1, 2, 3, 5],
        "the ACK drains the newest screen"
    );
    let stats = rig.stats();
    assert_eq!(stats.frames_in_flight, 3);
    assert_eq!(stats.frame_ack_min_rtt_ms, Some(20.0));
    assert_eq!(stats.frame_ack_srtt_ms, Some(20.0));
    // ⌈0.02 × 30⌉ + 2 = 3
    assert_eq!(stats.frame_window, 3);
}

/// 창은 시간 초과로 열리지 않는다 — ACK 가 오지 않으면 영상이 멈춘다.
#[test]
fn par_1_644_window_never_reopens_on_a_timeout() {
    let mut rig = VideoRig::new();
    rig.feed(start(1280, 720, 30, 4_000_000, Some(true)));
    for index in 0..3 {
        rig.frame(index * 33_000);
    }
    rig.advance(Duration::from_secs(60));
    rig.media.deliver(200_000);
    rig.executor.run_pending();
    assert_eq!(rig.sent_ids(), [1, 2, 3]);
}

/// 캡처 재시작 뒤 번호는 1부터, 재시작 전 프레임의 늦은 ACK 는 무시한다.
#[test]
fn par_1_644_late_ack_from_before_a_capture_restart_is_ignored() {
    let mut rig = VideoRig::new();
    rig.feed(start(1280, 720, 30, 4_000_000, Some(true)));
    for index in 0..3 {
        rig.frame(index * 33_000);
    }
    rig.feed(ControlMessage::new(T::StopVideo));
    rig.feed(start(1280, 720, 30, 4_000_000, Some(true)));
    rig.media.take_sent_frames();
    rig.frame(0);
    rig.frame(33_000);
    assert_eq!(rig.sent_ids(), [1, 2], "the new capture numbers from 1");
    rig.ack(3);
    assert_eq!(
        rig.stats().frames_in_flight,
        2,
        "ACK 3 is from the old capture"
    );
    rig.ack(2);
    assert_eq!(rig.stats().frames_in_flight, 0);
}

/// 정지한 캡처·옛 캡처의 늦은 프레임은 받지 않는다(드롭으로도 세지 않는다).
#[test]
fn par_1_644_frames_from_a_stopped_capture_are_not_taken() {
    let mut rig = VideoRig::new();
    rig.feed(start(1280, 720, 30, 4_000_000, None));
    rig.frame(0);
    rig.feed(ControlMessage::new(T::StopVideo));
    rig.media.deliver_from(0, 9, 99_000);
    rig.executor.run_pending();
    rig.feed(start(1280, 720, 30, 4_000_000, None));
    rig.media.deliver_from(0, 10, 132_000);
    rig.executor.run_pending();
    assert_eq!(rig.sent_ids(), [1]);
    assert_eq!(rig.stats().dropped_frames, 0);
}

/// 새 연결의 HELLO 는 FRAME_ACK 지원·창·flow bitrate 를 지운다.
#[test]
fn par_1_644_hello_forgets_the_previous_phones_window() {
    let mut rig = VideoRig::new();
    rig.feed(start(1280, 720, 30, 4_000_000, Some(true)));
    let id = rig.frame(0);
    rig.clock.advance(Duration::from_millis(30));
    rig.ack(id);
    rig.frame(33_000);
    assert!(rig.stats().frame_ack_min_rtt_ms.is_some());
    rig.feed(hello());
    rig.executor.run_pending();
    let stats = rig.stats();
    assert!(!stats.frame_ack);
    assert_eq!(stats.frames_in_flight, 0);
    assert_eq!(stats.frame_ack_min_rtt_ms, None);
    assert_eq!(stats.frame_ack_srtt_ms, None);
    assert_eq!(stats.flow_bitrate_bps, None);
}

// MARK: - flow bitrate(세션 연동)

/// 창이 닫힌 채 1초 → bitrate ×0.75. 실제 인코더 적용은 다음 드레인(인코드 실행 맥락).
#[test]
fn par_1_645_closed_window_cuts_the_bitrate_and_the_next_drain_applies_it() {
    let mut rig = VideoRig::new();
    rig.feed(start(1280, 720, 30, 4_000_000, Some(true)));
    for index in 0..3 {
        rig.frame(index * 33_000);
    }
    assert_eq!(rig.stats().flow_bitrate_bps, Some(4_000_000));
    rig.media.deliver(99_000); // 창이 닫힌 채 대기 시작
    rig.clock.advance(Duration::from_secs(1));
    rig.media.deliver(132_000); // 1초 tick: 1초 내내 막힘 → 감속
    assert_eq!(rig.stats().flow_bitrate_bps, Some(3_000_000));
    assert!(
        rig.media
            .bitrate_updates()
            .iter()
            .all(|bps| *bps == 4_000_000),
        "nothing touches the encoder outside a drain"
    );
    rig.ack(3);
    let last = rig.media.encodes().last().cloned().unwrap();
    assert_eq!(last.frame_id, 5);
    assert_eq!(last.bitrate_bps, 3_000_000, "applied right before encoding");
}

/// 같은 해상도 단계 변경 + ACK 폰: 캡처를 그대로 두고 flow bitrate 목표만 바꾼다.
#[test]
fn par_1_645_same_shape_quality_step_retargets_the_flow_bitrate_for_an_ack_phone() {
    let mut rig = VideoRig::new();
    rig.feed(start(1280, 720, 30, 8_000_000, Some(true)));
    rig.frame(0);
    rig.media.clear_calls();
    for _ in 0..5 {
        rig.feed(report(Some(220), None));
    }
    assert!(
        !rig.media
            .calls()
            .iter()
            .any(|call| call.starts_with("capture.")),
        "no capture restart: {:?}",
        rig.media.calls()
    );
    assert_eq!(rig.stats().flow_bitrate_bps, Some(4_000_000));
    let resent = rig.video_configs();
    assert_eq!(resent.last().unwrap().target_bitrate_bps, Some(4_000_000));
    rig.ack(1);
    rig.frame(33_000);
    assert_eq!(rig.media.encodes().last().unwrap().bitrate_bps, 4_000_000);
}

/// 같은 해상도 단계 변경 + 미지원 폰: 인코더 bitrate 를 인코드 실행 맥락에서 바로 바꾼다.
#[test]
fn par_1_645_same_shape_quality_step_updates_the_encoder_for_a_phone_without_ack() {
    let mut rig = VideoRig::new();
    rig.feed(start(1280, 720, 30, 8_000_000, None));
    rig.frame(0);
    rig.media.clear_calls();
    for _ in 0..5 {
        rig.feed(report(Some(220), None));
    }
    assert_eq!(rig.media.bitrate_updates(), [4_000_000]);
    assert!(rig.media.calls().is_empty(), "{:?}", rig.media.calls());
    rig.frame(33_000);
    assert_eq!(rig.media.encodes().last().unwrap().bitrate_bps, 4_000_000);
}

/// 미지원 폰의 bitrate 변경이 실패하면 경고 후 캡처를 다시 세운다(Swift 와 같은 대체 경로).
#[test]
fn par_1_645_failed_bitrate_update_falls_back_to_a_capture_restart() {
    let mut rig = VideoRig::new();
    rig.feed(start(1280, 720, 30, 8_000_000, None));
    rig.frame(0);
    rig.media.set_fail_bitrate(true);
    rig.media.clear_calls();
    for _ in 0..5 {
        rig.feed(report(Some(220), None));
    }
    assert_eq!(
        rig.warnings("beamlink_real_msquic_bitrate_retarget_failed"),
        1
    );
    assert_eq!(
        rig.media.calls(),
        [
            "capture.stop_and_wait",
            "encoder.finish",
            "stream.open",
            "encoder.create 1280x720@30 4000000 kf=2",
            "capture.start 1280x720@30",
        ]
    );
}

// MARK: - 품질 단계(세션 연동)

/// 혼잡 5표본 → medium: VIDEO_CONFIG 재송신, 해상도가 바뀌어 캡처 재시작, 새 캡처는
/// frame_id 1 부터 IDR 로 시작한다. 오디오도 재시작 체인을 따른다.
#[test]
fn par_1_646_sustained_congestion_steps_down_and_restarts_the_capture() {
    let mut rig = VideoRig::new();
    let mut message = start(1920, 1080, 30, 8_000_000, Some(true));
    message.audio_enabled = Some(true);
    rig.feed(message);
    for index in 0..3 {
        let id = rig.frame(index * 33_000);
        rig.ack(id);
    }
    rig.recorder.clear_calls();
    rig.recorder.take_sent();
    rig.recorder.take_events();
    rig.media.clear_calls();
    for _ in 0..4 {
        rig.feed(report(Some(220), Some(-1.0)));
    }
    assert!(rig.video_configs().is_empty());
    rig.feed(report(Some(220), Some(-1.0)));

    let events = rig.recorder.events();
    let HostEvent::QualityChanged {
        level,
        reason,
        config,
    } = &events[0]
    else {
        panic!("quality change first: {events:?}");
    };
    assert_eq!(
        (level.as_str(), reason.as_str()),
        ("medium", "sustained congestion")
    );
    assert_eq!(
        (config.width, config.height, config.frames_per_second),
        (1280, 720, 30)
    );
    let resent = rig.video_configs();
    assert_eq!(resent.len(), 1);
    assert_eq!(
        (resent[0].default_width, resent[0].default_height),
        (Some(1280), Some(720))
    );
    assert_eq!(resent[0].target_bitrate_bps, Some(4_000_000));
    assert_eq!(
        rig.media.calls(),
        [
            "capture.stop_and_wait",
            "encoder.finish",
            "stream.open",
            "encoder.create 1280x720@30 4000000 kf=3600",
            "capture.start 1280x720@30",
        ]
    );
    let session_calls = rig.recorder.calls();
    assert_eq!(
        session_calls,
        [
            "send VIDEO_CONFIG".to_string(),
            "audio.stop".to_string(),
            format!("audio.start {SESSION}"),
        ]
    );
    assert!(rig.session.is_running());

    // 새 캡처: frame_id 1, 강제 IDR. 옛 캡처의 늦은 ACK 는 창에 닿지 않는다.
    rig.media.take_sent_frames();
    rig.frame(0);
    let frame = &rig.media.sent_frames()[0];
    assert_eq!((frame.frame_id, frame.flags), (1, IDR_FLAGS));
    rig.ack(3);
    assert_eq!(rig.stats().frames_in_flight, 1);
    // 음수 손실은 평활에 들어가지 않았다.
    assert_eq!(rig.stats().loss_pct, 0.0);
}

/// 심각(RTT ≥300)은 첫 표본에서 바로 low.
#[test]
fn par_1_646_severe_congestion_drops_straight_to_low() {
    let mut rig = VideoRig::new();
    rig.feed(start(1920, 1080, 60, 12_000_000, None));
    rig.recorder.take_sent();
    rig.feed(report(Some(350), Some(0.0)));
    let resent = rig.video_configs();
    assert_eq!(resent.len(), 1);
    assert_eq!(
        (
            resent[0].default_width,
            resent[0].default_height,
            resent[0].default_fps,
            resent[0].target_bitrate_bps
        ),
        (Some(960), Some(540), Some(30), Some(2_000_000))
    );
    assert_eq!(
        rig.media
            .encoder_configs()
            .last()
            .map(|c| (c.width, c.height)),
        Some((960, 540))
    );
}

/// VIDEO_CONFIG(폰→Mac) 적용은 단계를 high 로 되돌린다 — 재송신하는 값도 프리셋 그대로.
#[test]
fn par_1_646_client_video_config_resets_the_level_to_high() {
    let mut rig = VideoRig::new();
    rig.feed(start(1920, 1080, 60, 12_000_000, None));
    rig.feed(report(Some(350), None));
    assert_eq!(rig.stats().quality.width, 960);
    rig.feed(ControlMessage {
        default_width: Some(1920),
        default_height: Some(1080),
        default_fps: Some(60),
        target_bitrate_bps: Some(12_000_000),
        ..ControlMessage::new(T::VideoConfig)
    });
    let stats = rig.stats();
    assert_eq!(stats.quality.width, 1920);
    assert_eq!(stats.rtt_ms, 0.0, "smoothing starts over");
}

/// 세션이 돌지 않으면 단계 변경은 VIDEO_CONFIG(session_id 없음)만 보내고 캡처는 건드리지
/// 않는다.
#[test]
fn par_1_646_quality_change_without_a_running_capture_only_resends_video_config() {
    let mut rig = VideoRig::new();
    rig.feed(report(Some(350), None));
    let resent = rig.video_configs();
    assert_eq!(resent.len(), 1);
    assert_eq!(resent[0].session_id, None);
    assert_eq!(rig.media.capture_starts(), 0);
}

// MARK: - 시작 실패

#[test]
fn video_stream_open_failure_is_a_fatal_start_error() {
    let mut rig = VideoRig::new();
    rig.media.set_fail_open(true);
    rig.feed(start(1280, 720, 30, 4_000_000, None));
    let error = rig
        .recorder
        .sent()
        .into_iter()
        .find(|message| message.message_type == T::Error)
        .expect("fatal ERROR");
    assert_eq!(error.fatal, Some(true));
    assert!(!rig.session.is_running());
    assert_eq!(rig.media.capture_starts(), 0);
}

/// 캡처가 나중에 실패하면 tick 이 fatal ERROR(권한 코드 그대로) 후 정지한다. 이미 다시
/// 시작한 뒤에 온 옛 캡처의 실패는 버린다.
#[test]
fn late_capture_failure_stops_only_the_capture_it_belongs_to() {
    let mut rig = VideoRig::new();
    rig.feed(start(1280, 720, 30, 4_000_000, None));
    let first = rig.media.current_sink().unwrap();
    rig.feed(ControlMessage::new(T::StopVideo));
    rig.feed(start(1280, 720, 30, 4_000_000, None));
    first.start_failed(CaptureStartError {
        message: "old".into(),
        code: None,
    });
    rig.advance(Duration::from_millis(5));
    assert!(rig.session.is_running(), "a stale failure is dropped");

    rig.media
        .current_sink()
        .unwrap()
        .start_failed(CaptureStartError {
            message: "permission".into(),
            code: Some(ErrorCode::ScreenRecordingPermissionDenied),
        });
    rig.advance(Duration::from_millis(5));
    assert!(!rig.session.is_running());
    let error = rig
        .recorder
        .sent()
        .into_iter()
        .find(|message| message.message_type == T::Error)
        .expect("fatal ERROR");
    assert_eq!(error.code, Some(ErrorCode::ScreenRecordingPermissionDenied));
    assert_eq!(error.message.as_deref(), Some("permission"));
}

// MARK: - 통계

/// 인코드 경로는 프레임 수·payload+40B 를, 오디오 경로는 datagram 수·payload+20B 를 센다.
#[test]
fn encode_and_audio_sends_are_counted_in_the_stats_window() {
    let mut rig = VideoRig::new();
    rig.feed(start(1280, 720, 30, 4_000_000, None));
    rig.frame(0);
    rig.frame(33_000);
    let audio = AudioDatagramSender::new(rig.media.audio_sink(), rig.session.stats_handle());
    let packets: Vec<EncodedAudioPacket> = (1..=3)
        .map(|packet_id| EncodedAudioPacket {
            packet_id,
            timestamp_us: packet_id * 21_333,
            data: vec![0x21; 10],
            codec: beamlink_media::AudioCodec::Aac,
        })
        .collect();
    assert_eq!(audio.send(&packets, || true).unwrap(), 3);
    assert_eq!(audio.send(&packets, || false).unwrap(), 0, "stopped");
    rig.media.set_fail_audio_send(true);
    assert!(audio.send(&packets, || true).is_err());

    let stats = rig.stats();
    assert_eq!(stats.fps, 1.0);
    let video_bytes = 2 * (6 + VIDEO_STREAM_FRAME_HEADER_SIZE) as i64;
    assert_eq!(stats.video_bitrate_bps, video_bytes * 8 / 2);
    assert_eq!(stats.audio_bitrate_bps, 3 * (10 + 20) * 8 / 2);
    assert_eq!(stats.datagrams_sent, 5);
    assert_eq!(rig.media.audio_datagrams().len(), 3);
    assert_eq!(rig.media.audio_datagrams()[0].header.packet_id, 1);
}
