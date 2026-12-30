//! 창 막힘 기반 인코더 bitrate — Swift
//! `Sources/BeamLinkMedia/FrameFlowBitrate.swift`.
//!
//! FRAME_ACK 폰과의 화면 연결 전용. 1초마다, 그 1초 동안 인코딩할 화면이 있는데 창이
//! 닫혀 있던 시간이 0.15초 이상이거나 ACK smoothed RTT 가 최소 RTT × 2 + 60ms 를 넘으면
//! bitrate 를 25% 내린다(하한 = max(목표/6, 300 kbps), 목표 초과 금지). 3초 동안 그런
//! 일이 없으면 12% + 100 kbps 씩 목표까지 올리고, 이후 1초마다 다시 올린다.

use std::time::Duration;

/// 창 기반 인코더 bitrate. 시간은 주입한다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameFlowBitrate {
    target_bps: i64,
    current_bps: i64,
    blocked_since: Option<Duration>,
    blocked_total: Duration,
    tick_start: Duration,
    /// Swift `calmSince + calmBeforeRaise`. Swift 는 올린 뒤 `calmSince = now - 2` 로
    /// "다음 올림은 1초 뒤"를 표현했는데, `Duration` 은 음수가 될 수 없어 시계 시작
    /// 2초 안에서 잘린다. 그래서 비교 대상인 "올림 가능 시각"을 직접 들고 있는다 —
    /// `now - calmSince >= 3` 과 `now >= calmSince + 3` 은 같은 조건이다.
    raise_allowed_at: Duration,
}

impl FrameFlowBitrate {
    pub const TICK_INTERVAL: Duration = Duration::from_secs(1);
    /// 한 tick 안 창 닫힘 대기가 이 이상이면 혼잡.
    pub const BLOCKED_LIMIT: Duration = Duration::from_millis(150);
    pub const CALM_BEFORE_RAISE: Duration = Duration::from_secs(3);
    /// 올린 뒤 다음 올림까지.
    pub const RAISE_INTERVAL: Duration = Duration::from_secs(1);
    pub const MINIMUM_BPS: i64 = 300_000;
    /// smoothed RTT > 최소 RTT × 2 + 이 값(초)이면 대기열이 쌓인 것으로 본다.
    pub const QUEUEING_MARGIN_SECONDS: f64 = 0.060;
    pub const CUT_FACTOR: f64 = 0.75;
    pub const RAISE_FACTOR: f64 = 1.12;
    pub const RAISE_STEP_BPS: i64 = 100_000;

    pub fn new(target_bps: i64, now: Duration) -> Self {
        Self {
            target_bps,
            current_bps: target_bps,
            blocked_since: None,
            blocked_total: Duration::ZERO,
            tick_start: now,
            raise_allowed_at: now + Self::CALM_BEFORE_RAISE,
        }
    }

    pub fn target_bps(&self) -> i64 {
        self.target_bps
    }

    pub fn current_bps(&self) -> i64 {
        self.current_bps
    }

    /// 목표/6, 최소 300 kbps, 목표보다 크면 목표.
    pub fn floor_bps(&self) -> i64 {
        (self.target_bps / 6)
            .max(Self::MINIMUM_BPS)
            .min(self.target_bps)
    }

    /// 설정·adaptive quality 의 새 목표. 혼잡 감속은 유지하고, 더 높은 목표는 평소
    /// 올림 규칙으로 따라간다(현재값을 새 하한~새 목표로 클램프만).
    pub fn retarget(&mut self, new_target_bps: i64) {
        self.target_bps = new_target_bps;
        self.current_bps = self.current_bps.max(self.floor_bps()).min(new_target_bps);
    }

    /// 창이 닫힌 채 인코딩할 화면이 기다리는지.
    pub fn set_blocked(&mut self, blocked: bool, now: Duration) {
        if blocked {
            if self.blocked_since.is_none() {
                self.blocked_since = Some(now);
            }
        } else if let Some(since) = self.blocked_since.take() {
            self.blocked_total += now.saturating_sub(since);
        }
    }

    /// [`FrameFlowBitrate::TICK_INTERVAL`] 마다 한 번 판단한다. 바뀌었으면 새 bitrate.
    /// `smoothed_rtt`·`min_rtt` 는 초.
    pub fn tick(
        &mut self,
        smoothed_rtt: Option<f64>,
        min_rtt: Option<f64>,
        now: Duration,
    ) -> Option<i64> {
        if now.saturating_sub(self.tick_start) < Self::TICK_INTERVAL {
            return None;
        }
        let mut blocked = self.blocked_total;
        if let Some(since) = self.blocked_since {
            blocked += now.saturating_sub(since);
            self.blocked_since = Some(now);
        }
        self.blocked_total = Duration::ZERO;
        self.tick_start = now;

        let previous = self.current_bps;
        let queueing = match (smoothed_rtt, min_rtt) {
            (Some(smoothed), Some(min)) if min > 0.0 => {
                smoothed > min * 2.0 + Self::QUEUEING_MARGIN_SECONDS
            }
            _ => false,
        };
        if blocked >= Self::BLOCKED_LIMIT || queueing {
            self.current_bps =
                ((self.current_bps as f64 * Self::CUT_FACTOR) as i64).max(self.floor_bps());
            self.raise_allowed_at = now + Self::CALM_BEFORE_RAISE;
        } else if now >= self.raise_allowed_at && self.current_bps < self.target_bps {
            self.current_bps = ((self.current_bps as f64 * Self::RAISE_FACTOR) as i64
                + Self::RAISE_STEP_BPS)
                .min(self.target_bps);
            self.raise_allowed_at = now + Self::RAISE_INTERVAL;
        }
        (self.current_bps != previous).then_some(self.current_bps)
    }
}
