//! Host 자원 측정(`beamlink_stats` 의 `hostCpuPercent`·`hostMemMB` — Swift
//! `HostResources.swift` `HostResourceMonitor`).
//!
//! - CPU %: 직전 표본과의 (user+system CPU 시간 차) / (경과 시간) × 100. 첫 표본은 0.
//!   `[0, 100 × 활성 프로세서 수]` 로 자른다. CPU 시간이 줄었거나 경과가 0 이하면 0.
//! - 메모리 MB: resident 바이트 / 1024².
//! - 측정 실패(`task_info` 오류)는 (0, 0)이고 직전 표본을 바꾸지 않는다.
//! - 새 연결마다 [`ResourceSampler::reset`] 으로 직전 표본을 잊는다(Swift 는 새
//!   `HostResourceMonitor()`).
//!
//! 프로세스 값 읽기는 [`TaskUsageReader`] 뒤에 둔다 — macOS 구현은
//! [`crate::macos::MachTaskUsage`](`task_info(MACH_TASK_BASIC_INFO)`).

use std::sync::Arc;
use std::time::Duration;

use crate::clock::Clock;
use crate::seams::ResourceSampler;
use crate::stats::HostResources;

/// 프로세스 하나의 누적 CPU 시간과 resident 메모리.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskUsage {
    /// user + system, µs.
    pub cpu_time_us: u64,
    pub resident_bytes: u64,
}

pub trait TaskUsageReader: Send {
    /// 읽지 못하면 `None`.
    fn read(&mut self) -> Option<TaskUsage>;
}

/// [`ResourceSampler`] 기본 구현.
pub struct ProcessResourceMonitor {
    reader: Box<dyn TaskUsageReader>,
    clock: Arc<dyn Clock>,
    active_processors: usize,
    last: Option<(Duration, u64)>,
}

impl ProcessResourceMonitor {
    /// `active_processors` 는 CPU % 상한(× 100)이다 — Swift
    /// `ProcessInfo.activeProcessorCount`.
    pub fn new(
        reader: Box<dyn TaskUsageReader>,
        clock: Arc<dyn Clock>,
        active_processors: usize,
    ) -> Self {
        Self {
            reader,
            clock,
            active_processors,
            last: None,
        }
    }
}

/*
 * 변경 전 정책 - Swift 는 경과 시간을 벽시계(`Date`) 차로 쟀다.
 * 변경 후 정책 - 주입 시계의 단조 시각 차로 잰다. 공식·첫 표본 0·상한·실패 처리는 같다.
 * 변경 이유 - 벽시계가 뒤로 가면 Swift 는 그 표본을 0 으로 냈다. 단조 시각은 그런 일이 없고
 *   시험에서 시각을 주입할 수 있다.
 * 영향 범위 - 시스템 시계가 바뀐 직후 한 표본의 `hostCpuPercent` 만.
 */
impl ResourceSampler for ProcessResourceMonitor {
    fn reset(&mut self) {
        self.last = None;
    }

    fn sample(&mut self) -> HostResources {
        let Some(usage) = self.reader.read() else {
            return HostResources::default();
        };
        let now = self.clock.now();
        let memory_mb = usage.resident_bytes as f64 / (1_024.0 * 1_024.0);
        let mut cpu_percent = 0.0;
        if let Some((last_at, last_cpu_us)) = self.last {
            let wall = now.saturating_sub(last_at).as_secs_f64();
            if wall > 0.0 && usage.cpu_time_us >= last_cpu_us {
                cpu_percent = (usage.cpu_time_us - last_cpu_us) as f64 / 1_000_000.0 / wall * 100.0;
            }
        }
        self.last = Some((now, usage.cpu_time_us));
        let cap = 100.0 * self.active_processors as f64;
        HostResources {
            cpu_percent: cpu_percent.max(0.0).min(cap),
            memory_mb,
        }
    }
}
