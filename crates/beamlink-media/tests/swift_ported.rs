//! Swift `Tests/BeamLinkMediaTests` 1:1 이관. 테스트 이름은 Swift 이름을 snake_case 로
//! 옮겼다. 시각은 Swift 의 `Date` 대신 같은 간격의 단조 `Duration` 이다.
//!
//! 이관하지 않은 것(이유):
//! - `EncoderBurstCeilingTests.testBurstCeilingIsBoundedAndTracksTheTarget`:
//!   `VideoToolboxEncoder.dataRateWindowSeconds`·`dataRateBurstFactor` 상수 — VideoToolbox
//!   인코더 소관이라 이 crate 에 없다.
//! - `BeamLinkMediaTests.testEncoderCreatesValidAccessUnit`: 실제 VideoToolbox 세션과
//!   CVPixelBuffer 가 필요하다.

use std::time::Duration;

use beamlink_media::{
    AdaptiveQualityLevel, DEFAULT_CODEC_NAME, FrameFlowBitrate, FrameFlowWindow, MODULE_NAME,
    NetworkQualityDecision, NetworkQualityMonitor, VideoCodec, VideoConfig, VideoEncoderConfig,
    VideoQualityMode,
};

/// Swift `Date(timeIntervalSince1970: 1_000_000)`.
const START: Duration = Duration::from_secs(1_000_000);

fn at(seconds: f64) -> Duration {
    START + Duration::from_secs_f64(seconds)
}

fn assert_close(actual: f64, expected: f64, accuracy: f64) {
    assert!(
        (actual - expected).abs() <= accuracy,
        "{actual} vs {expected} (±{accuracy})"
    );
}

// MARK: - FrameFlowWindowTests (7)

#[test]
fn window_starts_at_three_and_follows_min_rtt_times_fps_plus_two() {
    let mut flow = FrameFlowWindow::new();
    assert_eq!(flow.window(60, START), 3);

    // 30 ms at 60 fps: ceil(1.8) + 2 = 4
    flow.sent(1, START);
    flow.acked(1, at(0.030));
    assert_eq!(flow.window(60, at(0.030)), 4);

    // A faster sample becomes the minimum: 5 ms → ceil(0.3) + 2 = 3
    flow.sent(2, at(0.1));
    flow.acked(2, at(0.105));
    assert_eq!(flow.window(60, at(0.105)), 3);
}

#[test]
fn window_is_clamped_between_two_and_eight() {
    let mut slow = FrameFlowWindow::new();
    slow.sent(1, START);
    slow.acked(1, at(0.5));
    assert_eq!(slow.window(60, at(0.5)), 8);

    let mut instant = FrameFlowWindow::new();
    instant.sent(1, START);
    instant.acked(1, START);
    assert_eq!(instant.window(60, START), 2);
}

#[test]
fn full_window_blocks_until_a_cumulative_ack_frees_it() {
    let mut flow = FrameFlowWindow::new();
    for id in 1..=3 {
        flow.sent(id, START);
    }
    assert!(
        !flow.can_send(60, START),
        "three outstanding fill the initial window"
    );

    flow.acked(2, at(0.01));
    assert_eq!(flow.frames_in_flight(), 1);
    assert!(flow.can_send(60, at(0.01)));
}

#[test]
fn frame_ids_with_gaps_are_acked_cumulatively() {
    let mut flow = FrameFlowWindow::new();
    flow.sent(4, START);
    flow.sent(9, START);
    flow.acked(7, at(0.01));
    assert_eq!(
        flow.frames_in_flight(),
        1,
        "frame 4 is covered, frame 9 is not"
    );
    flow.acked(9, at(0.02));
    assert_eq!(flow.frames_in_flight(), 0);
}

#[test]
fn late_ack_from_before_a_capture_restart_is_ignored() {
    let mut flow = FrameFlowWindow::new();
    flow.sent(500, START);
    flow.reset_frames();
    flow.sent(1, START);
    flow.sent(2, START);
    flow.acked(500, at(0.01));
    assert_eq!(
        flow.frames_in_flight(),
        2,
        "an ACK newer than anything sent since the restart is stale"
    );
}

/// A slow link delivers every frame, just late. The window waits for the ACK
/// however long it takes.
#[test]
fn full_window_stays_shut_through_long_ack_silence_and_a_late_ack_still_counts() {
    let mut flow = FrameFlowWindow::new();
    for id in 1..=3 {
        flow.sent(id, START);
    }
    assert!(!flow.can_send(60, at(1.0)));
    assert!(!flow.can_send(60, at(30.0)));
    assert_eq!(flow.frames_in_flight(), 3);

    flow.acked(3, at(30.0));
    assert_eq!(flow.frames_in_flight(), 0);
    assert_close(flow.min_rtt(at(30.0)).unwrap(), 30.0, 1e-6);
    assert!(flow.can_send(60, at(30.0)));
}

#[test]
fn min_rtt_expires_after_ten_seconds() {
    let mut flow = FrameFlowWindow::new();
    flow.sent(1, START);
    flow.acked(1, at(0.005));
    flow.sent(2, at(5.0));
    flow.acked(2, at(5.1));
    assert_close(flow.min_rtt(at(5.1)).unwrap(), 0.005, 1e-6);
    assert_close(flow.min_rtt(at(10.5)).unwrap(), 0.1, 1e-6);
}

// MARK: - FrameFlowBitrateTests (12)

#[test]
fn starts_at_target_with_floor_of_one_sixth_but_at_least_300k_and_never_above_target() {
    let fast = FrameFlowBitrate::new(6_000_000, START);
    assert_eq!(fast.current_bps(), 6_000_000);
    assert_eq!(fast.floor_bps(), 1_000_000);

    assert_eq!(FrameFlowBitrate::new(1_200_000, START).floor_bps(), 300_000);
    assert_eq!(FrameFlowBitrate::new(200_000, START).floor_bps(), 200_000);
}

#[test]
fn decides_at_most_once_per_second() {
    let mut flow = FrameFlowBitrate::new(6_000_000, START);
    flow.set_blocked(true, at(0.0));
    assert_eq!(
        flow.tick(None, None, at(0.5)),
        None,
        "no decision before a second has passed"
    );
    assert_eq!(flow.tick(None, None, at(1.0)), Some(4_500_000));
    assert_eq!(flow.tick(None, None, at(1.5)), None);
}

#[test]
fn window_closed_for_150ms_in_a_second_cuts_a_quarter() {
    let mut flow = FrameFlowBitrate::new(6_000_000, START);
    flow.set_blocked(true, at(0.10));
    flow.set_blocked(false, at(0.26));
    assert_eq!(flow.tick(None, None, at(1.0)), Some(4_500_000));
    assert_eq!(flow.current_bps(), 4_500_000);
}

#[test]
fn short_waits_below_the_limit_keep_the_bitrate() {
    let mut flow = FrameFlowBitrate::new(6_000_000, START);
    flow.set_blocked(true, at(0.10));
    flow.set_blocked(false, at(0.15));
    flow.set_blocked(true, at(0.50));
    flow.set_blocked(false, at(0.55));
    assert_eq!(
        flow.tick(None, None, at(1.0)),
        None,
        "0.1 s closed is below 0.15 s"
    );
    assert_eq!(flow.current_bps(), 6_000_000);
}

#[test]
fn a_wait_still_open_at_the_tick_counts_now_and_carries_into_the_next_second() {
    let mut flow = FrameFlowBitrate::new(6_000_000, START);
    flow.set_blocked(true, at(0.9));
    assert_eq!(
        flow.tick(None, None, at(1.0)),
        None,
        "only 0.1 s fell in the first second"
    );
    assert_eq!(
        flow.tick(None, None, at(2.0)),
        Some(4_500_000),
        "the whole next second was closed"
    );
}

#[test]
fn queueing_rtt_cuts_even_with_an_open_window() {
    let mut queued = FrameFlowBitrate::new(6_000_000, START);
    // 2 × 50 ms + 60 ms = 160 ms
    assert_eq!(
        queued.tick(Some(0.200), Some(0.050), at(1.0)),
        Some(4_500_000)
    );

    let mut normal = FrameFlowBitrate::new(6_000_000, START);
    assert_eq!(normal.tick(Some(0.150), Some(0.050), at(1.0)), None);

    let mut no_sample = FrameFlowBitrate::new(6_000_000, START);
    assert_eq!(
        no_sample.tick(Some(0.200), None, at(1.0)),
        None,
        "no minimum RTT yet"
    );
}

#[test]
fn cuts_stop_at_the_floor() {
    let mut flow = FrameFlowBitrate::new(6_000_000, START);
    flow.set_blocked(true, at(0.0));
    for second in 1..=20 {
        flow.tick(None, None, at(f64::from(second)));
    }
    assert_eq!(flow.current_bps(), flow.floor_bps());
    assert_eq!(flow.current_bps(), 1_000_000);
}

#[test]
fn raises_after_three_calm_seconds_then_every_second_up_to_the_target() {
    let mut flow = FrameFlowBitrate::new(6_000_000, START);
    flow.set_blocked(true, at(0.0));
    flow.set_blocked(false, at(0.5));
    assert_eq!(flow.tick(None, None, at(1.0)), Some(4_500_000));

    assert_eq!(flow.tick(None, None, at(2.0)), None, "1 s calm");
    assert_eq!(flow.tick(None, None, at(3.0)), None, "2 s calm");

    let first = flow.tick(None, None, at(4.0));
    assert_close(
        first.unwrap_or(0) as f64,
        4_500_000.0 * 1.12 + 100_000.0,
        1.0,
    );

    let second = flow.tick(None, None, at(5.0));
    assert_close(
        second.unwrap_or(0) as f64,
        first.unwrap_or(0) as f64 * 1.12 + 100_000.0,
        1.0,
    );

    assert_eq!(
        flow.tick(None, None, at(6.0)),
        Some(6_000_000),
        "capped at the target"
    );
    assert_eq!(
        flow.tick(None, None, at(7.0)),
        None,
        "nothing to do at the target"
    );
}

#[test]
fn lower_target_keeps_the_congestion_cut_instead_of_jumping_up() {
    let mut flow = FrameFlowBitrate::new(6_000_000, START);
    flow.set_blocked(true, at(0.0));
    for second in 1..=5 {
        flow.tick(None, None, at(f64::from(second)));
    }
    let cut = flow.current_bps();
    assert!(cut < 2_000_000);

    flow.retarget(4_000_000);
    assert_eq!(flow.target_bps(), 4_000_000);
    assert_eq!(
        flow.current_bps(),
        cut,
        "a lower target must not raise a congested rate"
    );

    flow.retarget(1_200_000);
    assert_eq!(flow.current_bps(), 1_200_000, "capped at the new target");
}

#[test]
fn higher_target_is_reached_by_raises_not_a_jump() {
    let mut flow = FrameFlowBitrate::new(6_000_000, START);
    flow.retarget(12_000_000);
    assert_eq!(flow.current_bps(), 6_000_000);
    let raised = flow.tick(None, None, at(3.0));
    assert_close(
        raised.unwrap_or(0) as f64,
        6_000_000.0 * 1.12 + 100_000.0,
        1.0,
    );
}

#[test]
fn retarget_lifts_a_rate_below_the_new_floor() {
    let mut flow = FrameFlowBitrate::new(1_200_000, START);
    flow.set_blocked(true, at(0.0));
    for second in 1..=10 {
        flow.tick(None, None, at(f64::from(second)));
    }
    assert_eq!(flow.current_bps(), 300_000);
    flow.retarget(12_000_000);
    assert_eq!(flow.current_bps(), 2_000_000, "new floor is 12 M / 6");
}

#[test]
fn congestion_during_recovery_restarts_the_calm_wait() {
    let mut flow = FrameFlowBitrate::new(6_000_000, START);
    flow.set_blocked(true, at(0.0));
    flow.set_blocked(false, at(0.5));
    flow.tick(None, None, at(1.0));
    flow.tick(None, None, at(4.0));
    let raised = flow.current_bps();

    flow.set_blocked(true, at(4.2));
    flow.set_blocked(false, at(4.4));
    assert_eq!(
        flow.tick(None, None, at(5.0)),
        Some((raised as f64 * 0.75) as i64)
    );
    assert_eq!(flow.tick(None, None, at(6.0)), None);
    assert_eq!(flow.tick(None, None, at(7.0)), None);
    assert!(
        flow.tick(None, None, at(8.0)).is_some(),
        "3 s after the last cut"
    );
}

// MARK: - AdaptiveQualityTests (9; EncoderBurstCeilingTests 1 은 이관 불가 — 머리말)

const BASE: VideoEncoderConfig = VideoEncoderConfig {
    width: 1920,
    height: 1080,
    frames_per_second: 60,
    target_bitrate_bps: 12_000_000,
    keyframe_interval_seconds: 2,
    codec: VideoCodec::Hevc,
};

#[test]
fn high_level_keeps_base_preset() {
    assert_eq!(AdaptiveQualityLevel::High.encoder_config(&BASE), BASE);
}

#[test]
fn medium_level_caps_at_720p30_and_4mbps() {
    let config = AdaptiveQualityLevel::Medium.encoder_config(&BASE);
    assert_eq!(config.width, 1280);
    assert_eq!(config.height, 720);
    assert_eq!(config.frames_per_second, 30);
    assert_eq!(config.target_bitrate_bps, 4_000_000);
    assert_eq!(config.codec, VideoCodec::Hevc);
    assert_eq!(config.keyframe_interval_seconds, 2);
}

#[test]
fn low_level_caps_at_540p30_and_2mbps() {
    let config = AdaptiveQualityLevel::Low.encoder_config(&BASE);
    assert_eq!(config.width, 960);
    assert_eq!(config.height, 540);
    assert_eq!(config.frames_per_second, 30);
    assert_eq!(config.target_bitrate_bps, 2_000_000);
}

#[test]
fn adaptive_steps_never_exceed_low_base_preset() {
    let low_base = VideoEncoderConfig {
        width: 1280,
        height: 720,
        frames_per_second: 30,
        target_bitrate_bps: 4_000_000,
        ..VideoEncoderConfig::default()
    };
    let config = AdaptiveQualityLevel::Low.encoder_config(&low_base);
    assert!(config.width <= low_base.width);
    assert!(config.height <= low_base.height);
    assert!(config.frames_per_second <= low_base.frames_per_second);
    assert!(config.target_bitrate_bps <= low_base.target_bitrate_bps);
}

#[test]
fn monitor_degrades_immediately_on_severe_congestion() {
    let mut monitor = NetworkQualityMonitor::new();
    let decision = monitor.record(Some(350), Some(0.0), START);
    assert_eq!(decision.map(|d| d.level), Some(AdaptiveQualityLevel::Low));
    assert_eq!(decision.map(|d| d.reason), Some("severe congestion"));
}

#[test]
fn monitor_degrades_after_sustained_congestion() {
    let mut monitor = NetworkQualityMonitor::new();
    let mut now = START;
    for _ in 0..4 {
        assert_eq!(monitor.record(Some(220), Some(6.0), now), None);
    }
    let decision = monitor.record(Some(220), Some(6.0), now);
    assert_eq!(
        decision.map(|d| d.level),
        Some(AdaptiveQualityLevel::Medium)
    );
    assert_eq!(
        decision.map(|d| d.reason),
        Some(NetworkQualityDecision::SUSTAINED)
    );

    // Rate limit: another downgrade needs at least 5s since the last change.
    now += Duration::from_secs(6);
    for _ in 0..5 {
        monitor.record(Some(220), Some(6.0), now);
    }
    assert_eq!(monitor.level(), AdaptiveQualityLevel::Low);
}

#[test]
fn monitor_recovers_stepwise_after_sustained_health() {
    let mut monitor = NetworkQualityMonitor::new();
    let mut now = START;
    monitor.record(Some(400), Some(0.0), now);
    assert_eq!(monitor.level(), AdaptiveQualityLevel::Low);

    // Smoothed RTT decays gradually, so recovery needs enough healthy
    // samples for both the smoother and the 12-sample threshold.
    now += Duration::from_secs(16);
    let mut decision = None;
    for _ in 0..30 {
        if let Some(next) = monitor.record(Some(40), Some(0.0), now) {
            decision = Some(next);
        }
    }
    assert_eq!(
        decision.map(|d| d.level),
        Some(AdaptiveQualityLevel::Medium)
    );
    assert_eq!(decision.map(|d| d.reason), Some("network recovered"));

    now += Duration::from_secs(16);
    for _ in 0..30 {
        monitor.record(Some(40), Some(0.0), now);
    }
    assert_eq!(monitor.level(), AdaptiveQualityLevel::High);
}

#[test]
fn monitor_reset_returns_to_high() {
    let mut monitor = NetworkQualityMonitor::new();
    monitor.record(Some(400), Some(12.0), START);
    assert_eq!(monitor.level(), AdaptiveQualityLevel::Low);
    monitor.reset();
    assert_eq!(monitor.level(), AdaptiveQualityLevel::High);
    assert_eq!(monitor.smoothed_rtt_ms(), None);
    assert_eq!(monitor.smoothed_loss_percent(), None);
}

#[test]
fn monitor_smoothing_blends_samples() {
    let mut monitor = NetworkQualityMonitor::new();
    monitor.record(Some(100), Some(2.0), START);
    monitor.record(Some(200), Some(4.0), START);
    assert_close(monitor.smoothed_rtt_ms().unwrap_or(0.0), 130.0, 0.0001);
    assert_close(monitor.smoothed_loss_percent().unwrap_or(0.0), 2.6, 0.0001);
}

// MARK: - BeamLinkMediaTests (3; 인코더 시험 1 은 이관 불가 — 머리말)

#[test]
fn placeholder_exports_default_codec() {
    assert_eq!(MODULE_NAME, "BeamLinkMedia");
    assert_eq!(DEFAULT_CODEC_NAME, "H.264 Annex-B");
}

#[test]
fn default_encoder_config_matches_protocol_contract() {
    let config = VideoEncoderConfig::default();
    assert_eq!(config.width, 1280);
    assert_eq!(config.height, 720);
    assert_eq!(config.frames_per_second, 30);
    assert_eq!(config.target_bitrate_bps, 4_000_000);
    assert_eq!(config.keyframe_interval_seconds, 2);
    assert_eq!(config.codec, VideoCodec::H264);
}

#[test]
fn video_config_quality_modes_map_to_encoder_settings() {
    let mode = |mode| VideoConfig {
        mode,
        ..VideoConfig::default()
    };
    assert_eq!(mode(VideoQualityMode::P720p30).encoder_config().width, 1280);
    assert_eq!(mode(VideoQualityMode::P720p30).encoder_config().height, 720);
    assert_eq!(
        mode(VideoQualityMode::P720p30)
            .encoder_config()
            .frames_per_second,
        30
    );
    assert_eq!(
        mode(VideoQualityMode::P1080p30).encoder_config().width,
        1920
    );
    assert_eq!(
        mode(VideoQualityMode::P1080p30).encoder_config().height,
        1080
    );
    assert_eq!(
        mode(VideoQualityMode::P1080p30)
            .encoder_config()
            .frames_per_second,
        30
    );
    let hevc = VideoConfig {
        mode: VideoQualityMode::P1080p60,
        codec: VideoCodec::Hevc,
        ..VideoConfig::default()
    };
    assert_eq!(hevc.encoder_config().width, 1920);
    assert_eq!(hevc.encoder_config().height, 1080);
    assert_eq!(hevc.encoder_config().frames_per_second, 60);
    assert_eq!(hevc.encoder_config().codec, VideoCodec::Hevc);
}
