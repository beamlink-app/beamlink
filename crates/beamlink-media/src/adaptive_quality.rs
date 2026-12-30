//! 적응형 화질 단계와 망 품질 모니터 — Swift
//! `Sources/BeamLinkMedia/AdaptiveQuality.swift`.
//!
//! 설정 프리셋이 천장이다: 단계는 해상도·fps·bitrate 를 내리기만 한다. 모니터는
//! TELEMETRY_REPORT 의 RTT·손실을 0.7/0.3 으로 평활하고, 혼잡이 이어지면 내리고 건강이
//! 이어지면 올린다.

use std::time::Duration;

use crate::config::VideoEncoderConfig;

/// Swift `AdaptiveQualityLevel` (rawValue 0·1·2).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AdaptiveQualityLevel {
    #[default]
    High = 0,
    Medium = 1,
    Low = 2,
}

impl AdaptiveQualityLevel {
    pub const ALL: [AdaptiveQualityLevel; 3] = [
        AdaptiveQualityLevel::High,
        AdaptiveQualityLevel::Medium,
        AdaptiveQualityLevel::Low,
    ];

    /// 로그·이벤트에 나가는 이름.
    pub const fn label(self) -> &'static str {
        match self {
            AdaptiveQualityLevel::High => "high",
            AdaptiveQualityLevel::Medium => "medium",
            AdaptiveQualityLevel::Low => "low",
        }
    }

    pub fn from_label(label: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|level| level.label() == label)
    }

    pub const fn raw_value(self) -> i64 {
        self as i64
    }

    /// 단계 상한을 씌운 설정. medium = min(1280×720, 30fps, 4 Mbps), low =
    /// min(960×540, 30fps, 2 Mbps). IDR 간격·코덱은 그대로.
    pub fn encoder_config(self, base: &VideoEncoderConfig) -> VideoEncoderConfig {
        let (width, height, fps, bitrate) = match self {
            AdaptiveQualityLevel::High => return *base,
            AdaptiveQualityLevel::Medium => (1_280, 720, 30, 4_000_000),
            AdaptiveQualityLevel::Low => (960, 540, 30, 2_000_000),
        };
        VideoEncoderConfig {
            width: base.width.min(width),
            height: base.height.min(height),
            frames_per_second: base.frames_per_second.min(fps),
            target_bitrate_bps: base.target_bitrate_bps.min(bitrate),
            keyframe_interval_seconds: base.keyframe_interval_seconds,
            codec: base.codec,
        }
    }

    /// 심각하면 바로 low, 아니면 한 단계.
    pub fn degraded(self, severe: bool) -> Self {
        if severe {
            return AdaptiveQualityLevel::Low;
        }
        match self {
            AdaptiveQualityLevel::High => AdaptiveQualityLevel::Medium,
            AdaptiveQualityLevel::Medium | AdaptiveQualityLevel::Low => AdaptiveQualityLevel::Low,
        }
    }

    pub fn recovered(self) -> Self {
        match self {
            AdaptiveQualityLevel::High | AdaptiveQualityLevel::Medium => AdaptiveQualityLevel::High,
            AdaptiveQualityLevel::Low => AdaptiveQualityLevel::Medium,
        }
    }
}

/// Swift `NetworkQualityDecision`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetworkQualityDecision {
    pub level: AdaptiveQualityLevel,
    /// [`NetworkQualityDecision::SEVERE`]·[`NetworkQualityDecision::SUSTAINED`]·
    /// [`NetworkQualityDecision::RECOVERED`] 중 하나(로그로 나가는 원문).
    pub reason: &'static str,
}

impl NetworkQualityDecision {
    pub const SEVERE: &'static str = "severe congestion";
    pub const SUSTAINED: &'static str = "sustained congestion";
    pub const RECOVERED: &'static str = "network recovered";
}

/// 평활 RTT/손실로 단계를 언제 내리고 올릴지 정하는 모니터. 시간은 주입한다.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NetworkQualityMonitor {
    level: AdaptiveQualityLevel,
    smoothed_rtt_ms: Option<f64>,
    smoothed_loss_percent: Option<f64>,
    congested_samples: u32,
    healthy_samples: u32,
    /// 마지막 단계 변경 시각. `None` 은 Swift `Date.distantPast`(언제든 바꿀 수 있음).
    last_change_at: Option<Duration>,
}

impl NetworkQualityMonitor {
    /// 이 RTT(ms) 이상이면 혼잡.
    pub const CONGESTED_RTT_MS: f64 = 200.0;
    /// 이 손실(%) 이상이면 혼잡.
    pub const CONGESTED_LOSS_PERCENT: f64 = 5.0;
    pub const SEVERE_RTT_MS: f64 = 300.0;
    pub const SEVERE_LOSS_PERCENT: f64 = 10.0;
    /// 이 RTT 이하 **그리고** 이 손실 이하면 건강(없는 신호는 따지지 않는다).
    pub const HEALTHY_RTT_MS: f64 = 150.0;
    pub const HEALTHY_LOSS_PERCENT: f64 = 2.0;
    /// 혼잡이 이만큼 이어지면 내린다(심각은 즉시).
    pub const CONGESTED_SAMPLES_TO_DEGRADE: u32 = 5;
    pub const HEALTHY_SAMPLES_TO_RECOVER: u32 = 12;
    /// 마지막 변경 뒤 이만큼 지나야 내린다.
    pub const DEGRADE_INTERVAL: Duration = Duration::from_secs(5);
    /// 마지막 변경 뒤 이만큼 지나야 올린다.
    pub const RECOVER_INTERVAL: Duration = Duration::from_secs(15);

    pub fn new() -> Self {
        Self::default()
    }

    pub fn level(&self) -> AdaptiveQualityLevel {
        self.level
    }

    pub fn smoothed_rtt_ms(&self) -> Option<f64> {
        self.smoothed_rtt_ms
    }

    pub fn smoothed_loss_percent(&self) -> Option<f64> {
        self.smoothed_loss_percent
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// 표본 하나. 단계가 바뀌면 결정을 돌려준다.
    pub fn record(
        &mut self,
        rtt_ms: Option<u32>,
        packet_loss_percent: Option<f64>,
        now: Duration,
    ) -> Option<NetworkQualityDecision> {
        if let Some(rtt_ms) = rtt_ms {
            self.smoothed_rtt_ms = Some(Self::smoothed(self.smoothed_rtt_ms, f64::from(rtt_ms)));
        }
        if let Some(loss) = packet_loss_percent {
            self.smoothed_loss_percent = Some(Self::smoothed(self.smoothed_loss_percent, loss));
        }

        let has_rtt = self.smoothed_rtt_ms.is_some();
        let has_loss = self.smoothed_loss_percent.is_some();
        if !has_rtt && !has_loss {
            return None;
        }
        let rtt = self.smoothed_rtt_ms.unwrap_or(0.0);
        let loss = self.smoothed_loss_percent.unwrap_or(0.0);

        let severe = rtt >= Self::SEVERE_RTT_MS || loss >= Self::SEVERE_LOSS_PERCENT;
        let congested =
            severe || rtt >= Self::CONGESTED_RTT_MS || loss >= Self::CONGESTED_LOSS_PERCENT;
        let healthy = (!has_rtt || rtt <= Self::HEALTHY_RTT_MS)
            && (!has_loss || loss <= Self::HEALTHY_LOSS_PERCENT);

        if congested {
            self.congested_samples += 1;
            self.healthy_samples = 0;
        } else if healthy {
            self.healthy_samples += 1;
            self.congested_samples = 0;
        } else {
            self.congested_samples = 0;
            self.healthy_samples = 0;
        }

        let level = self.level;
        if (severe || self.congested_samples >= Self::CONGESTED_SAMPLES_TO_DEGRADE)
            && level != AdaptiveQualityLevel::Low
            && self.elapsed_since_change(now, Self::DEGRADE_INTERVAL)
        {
            return Some(self.change(
                level.degraded(severe),
                if severe {
                    NetworkQualityDecision::SEVERE
                } else {
                    NetworkQualityDecision::SUSTAINED
                },
                now,
            ));
        }

        if self.healthy_samples >= Self::HEALTHY_SAMPLES_TO_RECOVER
            && level != AdaptiveQualityLevel::High
            && self.elapsed_since_change(now, Self::RECOVER_INTERVAL)
        {
            return Some(self.change(level.recovered(), NetworkQualityDecision::RECOVERED, now));
        }

        None
    }

    fn elapsed_since_change(&self, now: Duration, interval: Duration) -> bool {
        self.last_change_at
            .is_none_or(|at| now.saturating_sub(at) >= interval)
    }

    fn change(
        &mut self,
        level: AdaptiveQualityLevel,
        reason: &'static str,
        now: Duration,
    ) -> NetworkQualityDecision {
        self.level = level;
        self.congested_samples = 0;
        self.healthy_samples = 0;
        self.last_change_at = Some(now);
        NetworkQualityDecision { level, reason }
    }

    fn smoothed(previous: Option<f64>, next: f64) -> f64 {
        match previous {
            Some(previous) => previous * 0.7 + next * 0.3,
            None => next,
        }
    }
}
