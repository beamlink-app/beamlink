//! 규칙 경계값 시험. Rust 는 시각을 정수 ns 로 다뤄 문턱값에 정확히 걸린
//! 경우를 그대로 시험할 수 있다(Swift 원본의 비교 방향 `>=`·`<=`·`>` 을 따른다).

use std::time::Duration;

use beamlink_media::{
    AdaptiveQualityLevel, FrameFlowBitrate, FrameFlowWindow, NetworkQualityDecision,
    NetworkQualityMonitor,
};

const T0: Duration = Duration::from_secs(100);

fn ms(value: u64) -> Duration {
    T0 + Duration::from_millis(value)
}

fn window_with_rtt(rtt: Duration) -> FrameFlowWindow {
    let mut flow = FrameFlowWindow::new();
    flow.sent(1, T0);
    flow.acked(1, T0 + rtt);
    flow
}

// MARK: - FrameFlowWindow

#[test]
fn window_clamps_to_two_and_eight_and_keeps_exact_integers() {
    // rtt 0 → ⌈0⌉ + 2 = 2 (하한 그대로).
    assert_eq!(window_with_rtt(Duration::ZERO).window(60, T0), 2);
    // 0.25초 × 20fps = 5 정확히 → 7(올림이 정수를 키우지 않는다).
    let quarter = window_with_rtt(Duration::from_millis(250));
    assert_eq!(quarter.window(20, ms(250)), 7);
    // × 24fps = 6 → 8, × 28fps = 7 → 9 → 상한 8.
    assert_eq!(quarter.window(24, ms(250)), 8);
    assert_eq!(quarter.window(28, ms(250)), 8);
    // 1ms 라도 있으면 올림으로 한 장 더: ⌈0.06⌉ + 2 = 3.
    assert_eq!(
        window_with_rtt(Duration::from_millis(1)).window(60, ms(1)),
        3
    );
}

#[test]
fn window_treats_fps_below_one_as_one() {
    let flow = window_with_rtt(Duration::from_millis(2_500));
    // ⌈2.5 × 1⌉ + 2 = 5.
    assert_eq!(flow.window(0, ms(2_500)), 5);
    assert_eq!(flow.window(-30, ms(2_500)), 5);
    assert_eq!(flow.window(1, ms(2_500)), 5);
}

#[test]
fn min_rtt_sample_counts_up_to_exactly_ten_seconds() {
    let flow = window_with_rtt(Duration::from_millis(40));
    let sampled = ms(40);
    assert_eq!(
        flow.min_rtt(sampled + FrameFlowWindow::MIN_RTT_PERIOD),
        Some(0.04)
    );
    assert_eq!(
        flow.min_rtt(sampled + FrameFlowWindow::MIN_RTT_PERIOD + Duration::from_nanos(1)),
        None
    );
    // 표본이 다 지나면 다시 처음 창 3.
    assert_eq!(
        flow.window(
            60,
            sampled + FrameFlowWindow::MIN_RTT_PERIOD + Duration::from_millis(1)
        ),
        FrameFlowWindow::INITIAL_WINDOW
    );
}

#[test]
fn sliding_minimum_drops_older_samples_beyond_ten_seconds_at_record_time() {
    let mut flow = FrameFlowWindow::new();
    // 5ms 표본(t=0), 그 뒤 10초 넘게 지나 들어온 80ms 표본은 5ms 를 밀어낸다.
    flow.sent(1, T0);
    flow.acked(1, ms(5));
    flow.sent(2, ms(10_000));
    flow.acked(2, ms(10_080));
    assert_eq!(flow.min_rtt(ms(10_080)), Some(0.08));
    // 더 큰 표본은 더 작은 표본 뒤에 남는다: 작은 것이 지나면 큰 것이 최솟값.
    flow.sent(3, ms(11_000));
    flow.acked(3, ms(11_030));
    flow.sent(4, ms(12_000));
    flow.acked(4, ms(12_090));
    assert_eq!(flow.min_rtt(ms(12_090)), Some(0.03));
    assert_eq!(flow.min_rtt(ms(21_031)), Some(0.09));
}

#[test]
fn ack_up_to_the_last_sent_frame_counts_and_one_past_is_ignored() {
    let mut flow = FrameFlowWindow::new();
    flow.sent(1, T0);
    flow.sent(2, T0);
    flow.acked(3, ms(10));
    assert_eq!(flow.frames_in_flight(), 2, "newer than anything sent");
    assert_eq!(flow.smoothed_rtt(), None, "an ignored ACK is not a sample");
    flow.acked(2, ms(10));
    assert_eq!(flow.frames_in_flight(), 0);
    assert_eq!(flow.smoothed_rtt(), Some(0.01));
    // 이미 지운 프레임의 중복 ACK 는 표본이 아니다.
    flow.acked(2, ms(50));
    assert_eq!(flow.smoothed_rtt(), Some(0.01));
}

#[test]
fn rtt_is_measured_from_the_newest_frame_the_ack_covers() {
    let mut flow = FrameFlowWindow::new();
    flow.sent(1, T0);
    flow.sent(2, ms(20));
    flow.acked(2, ms(50));
    assert_eq!(flow.min_rtt(ms(50)), Some(0.03));
}

#[test]
fn smoothed_rtt_is_seven_eighths_old_plus_one_eighth_new() {
    let mut flow = FrameFlowWindow::new();
    flow.sent(1, T0);
    flow.acked(1, ms(80));
    flow.sent(2, ms(100));
    flow.acked(2, ms(116));
    assert_eq!(flow.smoothed_rtt(), Some(0.08 * 0.875 + 0.016 * 0.125));
}

#[test]
fn reset_frames_keeps_rtt_history_and_numbers_restart_from_one() {
    let mut flow = window_with_rtt(Duration::from_millis(40));
    flow.sent(2, ms(50));
    flow.reset_frames();
    assert_eq!(flow.frames_in_flight(), 0);
    assert_eq!(flow.last_sent_frame_id(), 0);
    assert_eq!(flow.min_rtt(ms(60)), Some(0.04));
    assert_eq!(flow.smoothed_rtt(), Some(0.04));
}

#[test]
fn no_timeout_release_even_after_minutes() {
    let mut flow = FrameFlowWindow::new();
    for id in 1..=3 {
        flow.sent(id, T0);
    }
    assert!(!flow.can_send(60, T0 + Duration::from_secs(600)));
    assert_eq!(flow.frames_in_flight(), 3);
}

// MARK: - FrameFlowBitrate

#[test]
fn tick_decides_at_exactly_one_second_not_before() {
    let mut flow = FrameFlowBitrate::new(6_000_000, T0);
    flow.set_blocked(true, T0);
    assert_eq!(flow.tick(None, None, ms(999)), None);
    assert_eq!(flow.tick(None, None, ms(1_000)), Some(4_500_000));
}

#[test]
fn exactly_150ms_closed_cuts_and_just_below_does_not() {
    let mut cut = FrameFlowBitrate::new(6_000_000, T0);
    cut.set_blocked(true, ms(100));
    cut.set_blocked(false, ms(250));
    assert_eq!(cut.tick(None, None, ms(1_000)), Some(4_500_000));

    let mut keep = FrameFlowBitrate::new(6_000_000, T0);
    keep.set_blocked(true, ms(100));
    keep.set_blocked(false, ms(250) - Duration::from_nanos(1));
    assert_eq!(keep.tick(None, None, ms(1_000)), None);
}

#[test]
fn repeated_blocked_true_keeps_the_first_start() {
    let mut flow = FrameFlowBitrate::new(6_000_000, T0);
    flow.set_blocked(true, ms(100));
    flow.set_blocked(true, ms(240));
    flow.set_blocked(false, ms(250));
    assert_eq!(flow.tick(None, None, ms(1_000)), Some(4_500_000));
    // 열린 채 false 만 오면 아무것도 쌓이지 않는다.
    let mut idle = FrameFlowBitrate::new(6_000_000, T0);
    idle.set_blocked(false, ms(500));
    assert_eq!(idle.tick(None, None, ms(1_000)), None);
}

#[test]
fn queueing_needs_strictly_more_than_twice_min_plus_60ms_and_a_positive_min() {
    let min = 0.050;
    let limit = min * 2.0 + 0.060;
    let mut at_limit = FrameFlowBitrate::new(6_000_000, T0);
    assert_eq!(at_limit.tick(Some(limit), Some(min), ms(1_000)), None);
    let mut above = FrameFlowBitrate::new(6_000_000, T0);
    assert_eq!(
        above.tick(Some(limit + 1e-9), Some(min), ms(1_000)),
        Some(4_500_000)
    );
    let mut zero_min = FrameFlowBitrate::new(6_000_000, T0);
    assert_eq!(zero_min.tick(Some(5.0), Some(0.0), ms(1_000)), None);
    let mut no_srtt = FrameFlowBitrate::new(6_000_000, T0);
    assert_eq!(no_srtt.tick(None, Some(min), ms(1_000)), None);
}

#[test]
fn raise_waits_exactly_three_calm_seconds_then_one_second() {
    let mut flow = FrameFlowBitrate::new(6_000_000, T0);
    flow.set_blocked(true, T0);
    flow.set_blocked(false, ms(500));
    assert_eq!(flow.tick(None, None, ms(1_000)), Some(4_500_000));
    // 마지막 감속 1.0초 → 평온 3초는 정확히 4.0초.
    assert_eq!(flow.tick(None, None, ms(2_000)), None);
    assert_eq!(flow.tick(None, None, ms(3_000)), None);
    let first = flow.tick(None, None, ms(4_000)).expect("raise");
    assert_eq!(first, (4_500_000_f64 * 1.12) as i64 + 100_000);
    // 다음 올림은 1초 뒤 — tick 간격과 같아 평온하면 매 tick 올린다.
    assert_eq!(
        flow.tick(None, None, ms(5_000)),
        Some((first as f64 * 1.12) as i64 + 100_000)
    );

    // 같은 감속 뒤 3.999초에 평가된 tick 은 아직 올리지 않는다.
    let mut early = FrameFlowBitrate::new(6_000_000, T0);
    early.set_blocked(true, T0);
    early.set_blocked(false, ms(500));
    early.tick(None, None, ms(1_000));
    assert_eq!(early.tick(None, None, ms(2_999)), None);
    assert_eq!(early.tick(None, None, ms(3_999)), None);
    assert!(early.tick(None, None, ms(4_999)).is_some());
}

#[test]
fn first_raise_counts_calm_from_creation() {
    // 만든 시점부터 평온을 센다: 목표가 오르면 3초 뒤 첫 올림.
    let mut flow = FrameFlowBitrate::new(2_000_000, T0);
    flow.retarget(8_000_000);
    assert_eq!(flow.tick(None, None, ms(2_999)), None);
    assert_eq!(
        flow.tick(None, None, ms(4_000)),
        Some((2_000_000_f64 * 1.12) as i64 + 100_000)
    );
}

#[test]
fn calm_mark_near_clock_start_does_not_underflow() {
    // 시계 시작 직후에 올려도 다음 올림은 1초 뒤다(Swift `now - 2` 와 같은 결과).
    let mut flow = FrameFlowBitrate::new(1_000_000, Duration::ZERO);
    flow.retarget(4_000_000);
    let first = flow
        .tick(None, None, Duration::from_secs(3))
        .expect("raise");
    assert_eq!(first, 1_220_000);
    assert_eq!(flow.tick(None, None, Duration::from_millis(3_999)), None);
    assert!(flow.tick(None, None, Duration::from_secs(4)).is_some());
}

#[test]
fn floor_is_target_over_six_at_least_300k_capped_by_target() {
    for (target, floor) in [
        (12_000_000, 2_000_000),
        (1_800_000, 300_000),
        (1_800_006, 300_001),
        (300_000, 300_000),
        (299_999, 299_999),
        (0, 0),
    ] {
        assert_eq!(
            FrameFlowBitrate::new(target, T0).floor_bps(),
            floor,
            "{target}"
        );
    }
}

// MARK: - NetworkQualityMonitor

fn record(
    monitor: &mut NetworkQualityMonitor,
    rtt: Option<u32>,
    loss: Option<f64>,
    at: u64,
) -> Option<NetworkQualityDecision> {
    monitor.record(rtt, loss, ms(at))
}

#[test]
fn severe_threshold_is_inclusive_and_jumps_straight_to_low() {
    let mut by_rtt = NetworkQualityMonitor::new();
    let decision = record(&mut by_rtt, Some(300), None, 0).expect("severe");
    assert_eq!(decision.level, AdaptiveQualityLevel::Low);
    assert_eq!(decision.reason, NetworkQualityDecision::SEVERE);

    let mut by_loss = NetworkQualityMonitor::new();
    assert_eq!(
        record(&mut by_loss, None, Some(10.0), 0).map(|d| d.level),
        Some(AdaptiveQualityLevel::Low)
    );

    let mut below = NetworkQualityMonitor::new();
    assert_eq!(record(&mut below, Some(299), Some(9.99), 0), None);
}

#[test]
fn congestion_needs_five_samples_and_thresholds_are_inclusive() {
    let mut monitor = NetworkQualityMonitor::new();
    for step in 0..4 {
        assert_eq!(record(&mut monitor, Some(200), None, step * 7), None);
    }
    assert_eq!(
        record(&mut monitor, Some(200), None, 28).map(|d| (d.level, d.reason)),
        Some((
            AdaptiveQualityLevel::Medium,
            NetworkQualityDecision::SUSTAINED
        ))
    );

    let mut by_loss = NetworkQualityMonitor::new();
    for step in 0..4 {
        assert_eq!(record(&mut by_loss, None, Some(5.0), step), None);
    }
    assert!(record(&mut by_loss, None, Some(5.0), 4).is_some());

    let mut just_below = NetworkQualityMonitor::new();
    for step in 0..20 {
        assert_eq!(record(&mut just_below, Some(199), Some(4.99), step), None);
    }
}

#[test]
fn degrade_needs_five_seconds_since_the_last_change() {
    let mut monitor = NetworkQualityMonitor::new();
    for step in 0..5 {
        record(&mut monitor, Some(220), None, step);
    }
    assert_eq!(monitor.level(), AdaptiveQualityLevel::Medium);
    // 변경은 t=4ms. 5초 - 1ns 시점의 다섯 번째 혼잡 표본은 아직 못 내린다.
    let changed = ms(4);
    for _ in 0..4 {
        monitor.record(Some(220), None, changed + Duration::from_secs(1));
    }
    assert_eq!(
        monitor.record(
            Some(220),
            None,
            changed + Duration::from_secs(5) - Duration::from_nanos(1)
        ),
        None
    );
    // 다음 표본(여섯 번째 연속 혼잡)은 정확히 5초에 내린다.
    assert_eq!(
        monitor
            .record(Some(220), None, changed + Duration::from_secs(5))
            .map(|d| d.level),
        Some(AdaptiveQualityLevel::Low)
    );
    // low 에서는 더 내리지 않는다.
    assert_eq!(
        monitor.record(Some(400), Some(50.0), changed + Duration::from_secs(60)),
        None
    );
}

#[test]
fn severe_still_respects_the_five_second_gap() {
    let mut monitor = NetworkQualityMonitor::new();
    for step in 0..5 {
        record(&mut monitor, Some(220), None, step);
    }
    assert_eq!(monitor.level(), AdaptiveQualityLevel::Medium);
    assert_eq!(record(&mut monitor, Some(900), None, 4_999), None);
    assert_eq!(
        record(&mut monitor, Some(900), None, 5_004).map(|d| d.level),
        Some(AdaptiveQualityLevel::Low)
    );
}

#[test]
fn recovery_needs_twelve_healthy_samples_and_fifteen_seconds() {
    let mut monitor = NetworkQualityMonitor::new();
    record(&mut monitor, Some(400), None, 0);
    assert_eq!(monitor.level(), AdaptiveQualityLevel::Low);
    // 평활이 150 이하로 내려오게 0ms 표본을 넣는다: 400 → 280 → 196 → 137.2.
    let changed = ms(0);
    let early = changed + Duration::from_secs(15) - Duration::from_nanos(1);
    for _ in 0..2 {
        assert_eq!(monitor.record(Some(0), None, early), None);
    }
    // 건강 표본 1~11개째: 아직 12 미만.
    for _ in 0..11 {
        assert_eq!(monitor.record(Some(0), None, early), None);
    }
    // 12개째지만 15초가 안 됐다.
    assert_eq!(monitor.record(Some(0), None, early), None);
    // 13개째, 정확히 15초 → medium.
    assert_eq!(
        monitor
            .record(Some(0), None, changed + Duration::from_secs(15))
            .map(|d| (d.level, d.reason)),
        Some((
            AdaptiveQualityLevel::Medium,
            NetworkQualityDecision::RECOVERED
        ))
    );
}

#[test]
fn healthy_rtt_bound_is_inclusive() {
    let mut monitor = NetworkQualityMonitor::new();
    // 손실 10% 로 바로 low. RTT 는 처음부터 150 에 머문다.
    assert_eq!(
        record(&mut monitor, Some(150), Some(10.0), 0).map(|d| d.level),
        Some(AdaptiveQualityLevel::Low)
    );
    let mut decision = None;
    for step in 1..=40 {
        decision = record(&mut monitor, Some(150), Some(0.0), 15_000 + step).or(decision);
    }
    assert_eq!(monitor.smoothed_rtt_ms(), Some(150.0));
    assert_eq!(
        decision.map(|d| d.level),
        Some(AdaptiveQualityLevel::Medium),
        "150ms 는 건강으로 센다"
    );

    // 151ms 에 머물면 건강이 아니다(혼잡도 아님) — 올라가지 않는다.
    let mut middle = NetworkQualityMonitor::new();
    record(&mut middle, Some(151), Some(10.0), 0);
    for step in 1..=40 {
        assert_eq!(
            record(&mut middle, Some(151), Some(0.0), 15_000 + step),
            None
        );
    }
    assert_eq!(middle.level(), AdaptiveQualityLevel::Low);
}

#[test]
fn middle_band_resets_the_congestion_count() {
    let mut monitor = NetworkQualityMonitor::new();
    for step in 0..4 {
        assert_eq!(record(&mut monitor, Some(220), None, step), None);
    }
    // 평활 220 → 184: 혼잡도 건강도 아님 → 혼잡 카운터 0.
    assert_eq!(record(&mut monitor, Some(100), None, 4), None);
    assert!(monitor.smoothed_rtt_ms().unwrap() < 200.0);
    // 다시 혼잡 4개는 아직 못 내린다(카운터가 이어졌다면 첫 표본에서 내렸다).
    for (step, rtt) in [(5, 260), (6, 220), (7, 220), (8, 220)] {
        assert_eq!(record(&mut monitor, Some(rtt), None, step), None, "{step}");
    }
    assert_eq!(
        record(&mut monitor, Some(220), None, 9).map(|d| d.level),
        Some(AdaptiveQualityLevel::Medium)
    );
}

#[test]
fn missing_signal_is_not_held_against_health() {
    let mut monitor = NetworkQualityMonitor::new();
    record(&mut monitor, Some(400), None, 0);
    // 손실은 한 번도 안 왔다: RTT 만으로 건강 판정.
    let mut decision = None;
    for step in 0..30 {
        decision = record(&mut monitor, Some(10), None, 16_000 + step).or(decision);
    }
    assert_eq!(
        decision.map(|d| d.level),
        Some(AdaptiveQualityLevel::Medium)
    );
    assert_eq!(monitor.smoothed_loss_percent(), None);
}

#[test]
fn no_signal_at_all_decides_nothing() {
    let mut monitor = NetworkQualityMonitor::new();
    for step in 0..20 {
        assert_eq!(record(&mut monitor, None, None, step), None);
    }
    assert_eq!(monitor.smoothed_rtt_ms(), None);
}

/// 세션 코어가 음수 손실을 걸러야 하는 이유: 모니터는 받은 값을 그대로 평활한다.
#[test]
fn monitor_itself_smooths_whatever_loss_it_is_given() {
    let mut monitor = NetworkQualityMonitor::new();
    record(&mut monitor, None, Some(-1.0), 0);
    record(&mut monitor, None, Some(6.0), 1);
    // -1 × 0.7 + 6 × 0.3
    assert_eq!(monitor.smoothed_loss_percent(), Some(-0.7 + 6.0 * 0.3));
}
