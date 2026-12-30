//! 적응형 품질 — Swift `CLIStreamingSession` 의 `qualityMonitor`·`qualityLevel`
//! 과 `effectiveVideoConfig` 의 단계 부분(`main.swift:656-657, 2243-2246, 2613-2632,
//! 3414-3415`).
//!
//! 디스플레이 비율 맞춤(`videoConfig(_:fittedTo:)`·`expandedVideoConfig`)은
//! [`AdaptiveQualityControl::with_monitors`] 로 모니터 선택을 이으면 단계 상한 뒤에
//! 씌운다(Swift `effectiveVideoConfig` 순서). [`AdaptiveQualityControl::new`] 는 단계
//! 상한만 씌운다.

use std::sync::Arc;

use beamlink_media::{AdaptiveQualityLevel, NetworkQualityDecision, NetworkQualityMonitor};

use crate::clock::Clock;
use crate::config::VideoEncoderConfig;
use crate::monitors::Monitors;
use crate::seams::{QualityControl, QualityDecision};

impl From<NetworkQualityDecision> for QualityDecision {
    fn from(decision: NetworkQualityDecision) -> Self {
        QualityDecision {
            level: decision.level.label().to_string(),
            reason: decision.reason.to_string(),
        }
    }
}

/// [`QualityControl`] 기본 구현: 망 품질 모니터 + 적용 중인 단계.
pub struct AdaptiveQualityControl {
    clock: Arc<dyn Clock>,
    monitor: NetworkQualityMonitor,
    level: AdaptiveQualityLevel,
    monitors: Option<Monitors>,
}

impl AdaptiveQualityControl {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            monitor: NetworkQualityMonitor::new(),
            level: AdaptiveQualityLevel::High,
            monitors: None,
        }
    }

    /// 단계 상한 뒤에 선택한 디스플레이 비율 맞춤까지 씌운다.
    pub fn with_monitors(clock: Arc<dyn Clock>, monitors: Monitors) -> Self {
        Self {
            monitors: Some(monitors),
            ..Self::new(clock)
        }
    }

    /// 적용 중인 단계(모니터의 단계와 별개로 세션이 정한다).
    pub fn level(&self) -> AdaptiveQualityLevel {
        self.level
    }

    pub fn monitor(&self) -> &NetworkQualityMonitor {
        &self.monitor
    }
}

impl QualityControl for AdaptiveQualityControl {
    fn reset(&mut self) {
        self.monitor.reset();
        self.level = AdaptiveQualityLevel::High;
    }

    fn record(
        &mut self,
        rtt_ms: Option<u32>,
        packet_loss_percent: Option<f64>,
    ) -> Option<QualityDecision> {
        let now = self.clock.now();
        self.monitor
            .record(rtt_ms, packet_loss_percent, now)
            .map(QualityDecision::from)
    }

    /// 모르는 단계 이름이면 그대로 둔다.
    fn set_level(&mut self, decision: &QualityDecision) {
        if let Some(level) = AdaptiveQualityLevel::from_label(&decision.level) {
            self.level = level;
        }
    }

    fn effective_config(&self, base: &VideoEncoderConfig) -> VideoEncoderConfig {
        let adaptive = self.level.encoder_config(base);
        match &self.monitors {
            Some(monitors) => monitors.fit_video_config(&adaptive, base),
            None => adaptive,
        }
    }

    fn smoothed_rtt_ms(&self) -> Option<f64> {
        self.monitor.smoothed_rtt_ms()
    }

    fn smoothed_loss_percent(&self) -> Option<f64> {
        self.monitor.smoothed_loss_percent()
    }
}
