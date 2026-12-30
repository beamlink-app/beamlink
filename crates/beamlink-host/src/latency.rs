//! 원격 입력 지연(Swift `BeamLinkTransport/InputLatencyStats.swift` 와
//! `MsQuicServer.recordInputLatency`).

/// 폰 `timestamp_us` 와 주입 시각 차가 이 값 이상이면 시계 영역이 다르다고 보고
/// 버린다(Swift `clock_domain_mismatch`).
pub const MAX_INPUT_LATENCY_US: u64 = 60_000_000;
/// 롤링 창 크기.
pub const INPUT_LATENCY_WINDOW: usize = 240;

/// 측정한 입력 지연 하나(보냄 → Host 주입).
#[derive(Debug, Clone, PartialEq)]
pub struct InputLatencySample {
    pub event_type: String,
    pub latency_ms: f64,
    pub send_time_us: u64,
    pub receive_time_us: u64,
    pub inject_time_us: u64,
}

impl InputLatencySample {
    /// 주입 시각이 보낸 시각보다 이르거나(음수), 60초 이상 늦으면 `None`.
    pub fn measure(
        event_type: &str,
        send_time_us: u64,
        receive_time_us: u64,
        inject_time_us: u64,
    ) -> Option<Self> {
        if inject_time_us < send_time_us || inject_time_us - send_time_us >= MAX_INPUT_LATENCY_US {
            return None;
        }
        Some(Self {
            event_type: event_type.to_string(),
            latency_ms: (inject_time_us as f64 - send_time_us as f64) / 1_000.0,
            send_time_us,
            receive_time_us,
            inject_time_us,
        })
    }
}

/// 롤링 창 집계. `count` 는 창과 무관하게 누적 개수다.
#[derive(Debug, Clone, PartialEq)]
pub struct InputLatencyStats {
    window_size: usize,
    total_count: usize,
    window: Vec<f64>,
}

impl Default for InputLatencyStats {
    fn default() -> Self {
        Self::new(INPUT_LATENCY_WINDOW)
    }
}

impl InputLatencyStats {
    /// 창 크기는 최소 1.
    pub fn new(window_size: usize) -> Self {
        Self {
            window_size: window_size.max(1),
            total_count: 0,
            window: Vec::new(),
        }
    }

    pub fn window_size(&self) -> usize {
        self.window_size
    }

    pub fn count(&self) -> usize {
        self.total_count
    }

    /// 창 평균(앞에서부터 더한다). 빈 창은 0.
    pub fn average_ms(&self) -> f64 {
        if self.window.is_empty() {
            return 0.0;
        }
        self.window.iter().fold(0.0, |sum, value| sum + value) / self.window.len() as f64
    }

    /// nearest-rank p95: 정렬 후 `ceil(n × 0.95) − 1` 번째. 빈 창은 0.
    pub fn p95_ms(&self) -> f64 {
        if self.window.is_empty() {
            return 0.0;
        }
        let mut sorted = self.window.clone();
        sorted.sort_by(f64::total_cmp);
        let rank = (sorted.len() as f64 * 0.95).ceil() as usize;
        sorted[rank.saturating_sub(1).min(sorted.len() - 1)]
    }

    pub fn record(&mut self, sample: &InputLatencySample) {
        self.total_count += 1;
        self.window.push(sample.latency_ms);
        if self.window.len() > self.window_size {
            let excess = self.window.len() - self.window_size;
            self.window.drain(..excess);
        }
    }

    pub fn reset(&mut self) {
        self.total_count = 0;
        self.window = Vec::new();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measure_rejects_negative_and_sixty_seconds() {
        assert!(InputLatencySample::measure("key_up", 10, 10, 9).is_none());
        assert!(InputLatencySample::measure("key_up", 0, 0, MAX_INPUT_LATENCY_US).is_none());
        let sample = InputLatencySample::measure("key_up", 0, 0, MAX_INPUT_LATENCY_US - 1).unwrap();
        assert_eq!(sample.latency_ms, 59_999.999);
        let zero = InputLatencySample::measure("mouse_move", 5, 5, 5).unwrap();
        assert_eq!(zero.latency_ms, 0.0);
    }
}
