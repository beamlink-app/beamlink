//! 주입 가능한 시계. 세션 코어의 마감(10초 인증·30초 승인·0.4초 지연 정리·
//! 3초 keyframe rate limit·80ms 포커스 검사·2초 통계)은 전부 [`Clock::now`]
//! 로 계산하므로, 테스트는 [`ManualClock`] 을 앞으로 돌려 실제 대기 없이 시험한다.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub trait Clock: Send + Sync {
    /// 단조 시각(임의 기준점부터 경과). 마감·간격 계산 전용.
    fn now(&self) -> Duration;

    /// epoch 기준 µs 벽시계. 폰이 보낸 `timestamp_us` 와 빼서 입력 지연을
    /// 재는 데만 쓴다(Swift `Date().timeIntervalSince1970 * 1_000_000`).
    fn wall_time_us(&self) -> u64;
}

/// 실제 시계: 단조는 [`Instant`], 벽시계는 [`SystemTime`].
pub struct SystemClock {
    origin: Instant,
}

impl SystemClock {
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now(&self) -> Duration {
        self.origin.elapsed()
    }

    fn wall_time_us(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_micros() as u64)
            .unwrap_or(0)
    }
}

#[derive(Debug, Clone, Copy)]
struct ManualTime {
    monotonic: Duration,
    wall_us: u64,
}

/// 테스트용 시계. 복제본끼리 같은 시각을 공유한다. [`ManualClock::advance`]
/// 는 단조·벽시계를 같은 양만큼 움직인다.
#[derive(Debug, Clone)]
pub struct ManualClock {
    time: Arc<Mutex<ManualTime>>,
}

impl ManualClock {
    /// 단조 0, 벽시계 `wall_time_us` 에서 시작한다.
    pub fn new(wall_time_us: u64) -> Self {
        Self {
            time: Arc::new(Mutex::new(ManualTime {
                monotonic: Duration::ZERO,
                wall_us: wall_time_us,
            })),
        }
    }

    pub fn advance(&self, by: Duration) {
        let mut time = self.time.lock().unwrap_or_else(PoisonError::into_inner);
        time.monotonic += by;
        time.wall_us = time.wall_us.saturating_add(by.as_micros() as u64);
    }

    /// 벽시계만 바꾼다(폰과 시계가 어긋난 상황 재현용).
    pub fn set_wall_time_us(&self, wall_time_us: u64) {
        self.time
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .wall_us = wall_time_us;
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Duration {
        self.time
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .monotonic
    }

    fn wall_time_us(&self) -> u64 {
        self.time
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .wall_us
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_clock_clones_share_time() {
        let clock = ManualClock::new(1_000);
        let other = clock.clone();
        clock.advance(Duration::from_millis(400));
        assert_eq!(other.now(), Duration::from_millis(400));
        assert_eq!(other.wall_time_us(), 401_000);
        other.set_wall_time_us(5);
        assert_eq!(clock.wall_time_us(), 5);
        assert_eq!(clock.now(), Duration::from_millis(400));
    }

    #[test]
    fn system_clock_is_monotonic() {
        let clock = SystemClock::new();
        let first = clock.now();
        assert!(clock.now() >= first);
        assert!(clock.wall_time_us() > 1_600_000_000_000_000);
    }
}
