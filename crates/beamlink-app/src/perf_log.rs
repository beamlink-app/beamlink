//! 리스너 세션 성능 CSV(Swift `HostPerformanceLogger`).
//!
//! `~/Library/Logs/BeamLink/performance/host_<UUID>_<ISO8601 의 : 를 - 로>.csv`. 헤더·행 형식은 Swift 와
//! 같다(로그 파일 호환). 최근 20개만 남긴다. 리스너가 멈추면 CSV 를 분석해 요약을 앱 로그에 남긴다.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const HEADER: &str = "timestamp,elapsed_sec,cpu_percent,memory_mb,fps,bitrate_mbps,connected_clients,encode_latency_ms,capture_latency_ms,dropped_frames,network_errors\n";
const KEEP_FILES: usize = 20;
/// 기록 주기(Swift `startPeriodicLogging(intervalMs: 5000)`).
pub const INTERVAL: Duration = Duration::from_secs(5);

/// 한 행. encode/capture 지연·dropped·errors 는 GUI 가 채우지 않아 늘 0 이지만 열은 유지한다.
#[derive(Debug, Clone, Copy, Default)]
pub struct Metrics {
    pub timestamp: f64,
    pub elapsed_seconds: i64,
    pub cpu_percent: f64,
    pub memory_mb: f64,
    pub fps: f64,
    pub bitrate_mbps: f64,
    pub connected_clients: i64,
    pub encode_latency_ms: f64,
    pub capture_latency_ms: f64,
    pub dropped_frames: i64,
    pub network_errors: i64,
}

#[derive(Default)]
pub struct PerfLog {
    file: Option<PathBuf>,
    started: Option<SystemTime>,
}

fn log_dir() -> Option<PathBuf> {
    Some(std::env::home_dir()?.join("Library/Logs/BeamLink/performance"))
}

impl PerfLog {
    pub fn start_session(&mut self, session_id: &str) {
        self.stop_session();
        let Some(dir) = log_dir() else { return };
        let now = SystemTime::now();
        self.started = Some(now);
        let _ = std::fs::create_dir_all(&dir);
        let stamp = iso8601(now).replace(':', "-");
        let path = dir.join(format!("host_{session_id}_{stamp}.csv"));
        let _ = std::fs::write(&path, HEADER);
        crate::macos::ns_log(&format!("[HostPerf] Logging started: {}", path.display()));
        self.file = Some(path);
        prune(&dir, KEEP_FILES);
    }

    /// 세션 시작부터 흐른 정수 초.
    pub fn elapsed_seconds(&self) -> i64 {
        self.started
            .and_then(|s| SystemTime::now().duration_since(s).ok())
            .map_or(0, |d| d.as_secs() as i64)
    }

    pub fn file(&self) -> Option<&Path> {
        self.file.as_deref()
    }

    pub fn log(&self, metrics: &Metrics) {
        let Some(file) = &self.file else { return };
        let line = row(metrics);
        if let Ok(mut handle) = std::fs::OpenOptions::new().append(true).open(file) {
            let _ = handle.write_all(line.as_bytes());
        }
        for warning in anomalies(metrics) {
            crate::macos::ns_log(&warning);
        }
    }

    pub fn stop_session(&mut self) {
        if let Some(file) = self.file.take() {
            let duration = self.elapsed_seconds();
            crate::macos::ns_log(&format!(
                "[HostPerf] Logging stopped. Duration: {duration}s, File: {}",
                file.display()
            ));
        }
        self.started = None;
    }
}

/// `host_*.csv` 를 수정 시각 최신순으로 `keep` 개만 남긴다.
fn prune(dir: &Path, keep: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(SystemTime, PathBuf)> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.extension().is_some_and(|e| e == "csv")
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("host_"))
        })
        .map(|p| {
            let modified = std::fs::metadata(&p)
                .and_then(|m| m.modified())
                .unwrap_or(UNIX_EPOCH);
            (modified, p)
        })
        .collect();
    if files.len() <= keep {
        return;
    }
    files.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
    for (_, stale) in files.into_iter().skip(keep) {
        let _ = std::fs::remove_file(stale);
    }
}

/// Swift `ISO8601DateFormatter()` 기본: UTC, 초 단위, `Z`.
fn iso8601(time: SystemTime) -> String {
    let secs = time
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    crate::trust_store::iso8601(secs)
}

/// Swift `"%@,%d,%.1f,%.1f,%.1f,%.1f,%d,%.1f,%.1f,%d,%d\n"`.
fn row(m: &Metrics) -> String {
    let when = UNIX_EPOCH + Duration::from_secs_f64(m.timestamp.max(0.0));
    format!(
        "{},{},{:.1},{:.1},{:.1},{:.1},{},{:.1},{:.1},{},{}\n",
        iso8601(when),
        m.elapsed_seconds,
        m.cpu_percent,
        m.memory_mb,
        m.fps,
        m.bitrate_mbps,
        m.connected_clients,
        m.encode_latency_ms,
        m.capture_latency_ms,
        m.dropped_frames,
        m.network_errors
    )
}

/// 임계값(NSLog 전용).
fn anomalies(m: &Metrics) -> Vec<String> {
    let mut out = Vec::new();
    if m.cpu_percent > 80.0 {
        out.push(format!("[HostPerf] HIGH_CPU: {:.1}%", m.cpu_percent));
    }
    if m.memory_mb > 500.0 {
        out.push(format!("[HostPerf] HIGH_MEMORY: {:.1} MB", m.memory_mb));
    }
    if m.fps < 30.0 && m.fps > 0.0 {
        out.push(format!("[HostPerf] LOW_FPS: {:.1}", m.fps));
    }
    if m.encode_latency_ms > 50.0 {
        out.push(format!(
            "[HostPerf] HIGH_ENCODE_LATENCY: {:.1} ms",
            m.encode_latency_ms
        ));
    }
    out
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Summary {
    pub duration_seconds: i64,
    pub avg_cpu: f64,
    pub max_cpu: f64,
    pub avg_memory: f64,
    pub max_memory: f64,
    pub avg_fps: f64,
    pub min_fps: f64,
    pub avg_bitrate: f64,
    pub avg_encode_latency: f64,
    pub max_clients: i64,
    pub dropped: i64,
    pub errors: i64,
    pub samples: i64,
}

/// Swift `analyzeLogFile`. 파일이 없거나 비면 빈 요약.
pub fn analyze_file(path: &Path) -> Summary {
    std::fs::read_to_string(path).map_or_else(|_| Summary::default(), |c| analyze(&c))
}

/// duration 은 Swift 처럼 (헤더 뒤 줄 수 × 5) — 끝 줄바꿈 뒤 빈 줄도 센다(실측 시간 아님).
fn analyze(content: &str) -> Summary {
    if content.is_empty() {
        return Summary::default();
    }
    // `components(separatedBy: .newlines)`: \n·\r 등 각각이 구분자.
    let lines: Vec<&str> = content
        .split([
            '\n', '\r', '\u{85}', '\u{2028}', '\u{2029}', '\u{b}', '\u{c}',
        ])
        .skip(1)
        .collect();
    let mut s = Summary {
        duration_seconds: lines.len() as i64 * 5,
        min_fps: f64::MAX,
        ..Summary::default()
    };
    let (mut cpu, mut mem, mut fps, mut bitrate, mut encode) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for line in lines.iter().filter(|l| !l.is_empty()) {
        let parts: Vec<&str> = line.split(',').collect();
        if parts.len() < 11 {
            continue;
        }
        let d = |i: usize| parts[i].parse::<f64>().ok();
        let n = |i: usize| parts[i].parse::<i64>().ok();
        let (Some(c), Some(m), Some(f), Some(b), Some(cl), Some(e), Some(dr), Some(er)) =
            (d(2), d(3), d(4), d(5), n(6), d(7), n(9), n(10))
        else {
            continue;
        };
        cpu += c;
        mem += m;
        fps += f;
        bitrate += b;
        encode += e;
        s.max_memory = s.max_memory.max(m);
        s.max_cpu = s.max_cpu.max(c);
        s.min_fps = s.min_fps.min(f);
        s.max_clients = s.max_clients.max(cl);
        s.dropped = dr;
        s.errors = er;
        s.samples += 1;
    }
    if s.samples > 0 {
        let k = s.samples as f64;
        s.avg_cpu = cpu / k;
        s.avg_memory = mem / k;
        s.avg_fps = fps / k;
        s.avg_bitrate = bitrate / k;
        s.avg_encode_latency = encode / k;
    }
    if s.min_fps == f64::MAX {
        s.min_fps = 0.0;
    }
    s
}

impl Summary {
    /// Swift `toFormattedString`.
    pub fn formatted(&self) -> String {
        let d = self.duration_seconds;
        format!(
            "=== Host Performance Summary ===\nDuration: {}h {}m {}s\nSamples: {}\nCPU: avg={:.1}%, max={:.1}%\nMemory: avg={:.1}MB, max={:.1}MB\nFPS: avg={:.1}, min={:.1}\nBitrate: {:.1} Mbps (avg)\nEncode latency: {:.1}ms (avg)\nMax clients: {}\nDropped frames: {}\nNetwork errors: {}\n================================",
            d / 3600,
            d % 3600 / 60,
            d % 60,
            self.samples,
            self.avg_cpu,
            self.max_cpu,
            self.avg_memory,
            self.max_memory,
            self.avg_fps,
            self.min_fps,
            self.avg_bitrate,
            self.avg_encode_latency,
            self.max_clients,
            self.dropped,
            self.errors
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_matches_swift_format() {
        let m = Metrics {
            timestamp: 1_700_000_000.9,
            elapsed_seconds: 15,
            cpu_percent: 12.34,
            memory_mb: 256.0,
            fps: 29.96,
            bitrate_mbps: 4.05,
            connected_clients: 1,
            ..Metrics::default()
        };
        assert_eq!(
            row(&m),
            "2023-11-14T22:13:20Z,15,12.3,256.0,30.0,4.0,1,0.0,0.0,0,0\n"
        );
    }

    #[test]
    fn analyze_counts_trailing_empty_line_like_swift() {
        let csv = format!(
            "{HEADER}t,5,10.0,100.0,30.0,4.0,1,0.0,0.0,0,0\nt,10,30.0,300.0,20.0,6.0,1,0.0,0.0,0,0\nbad\n"
        );
        let s = analyze(&csv);
        // 헤더 뒤 4줄(2행 + bad + 끝 빈 줄) × 5.
        assert_eq!(s.duration_seconds, 20);
        assert_eq!(s.samples, 2);
        assert_eq!(
            (s.avg_cpu, s.max_cpu, s.min_fps, s.max_memory),
            (20.0, 30.0, 20.0, 300.0)
        );
        assert_eq!(analyze(""), Summary::default());
        assert!(s.formatted().starts_with("=== Host Performance Summary ===\nDuration: 0h 0m 20s\nSamples: 2\nCPU: avg=20.0%, max=30.0%"));
    }

    #[test]
    fn anomaly_thresholds() {
        let m = Metrics {
            cpu_percent: 81.0,
            memory_mb: 500.0,
            fps: 0.0,
            ..Metrics::default()
        };
        assert_eq!(
            anomalies(&m),
            vec!["[HostPerf] HIGH_CPU: 81.0%".to_string()]
        );
    }

    #[test]
    fn prune_keeps_newest() {
        let dir = std::env::temp_dir().join(format!("bl-perf-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..4 {
            std::fs::write(dir.join(format!("host_{i}.csv")), "x").unwrap();
            std::thread::sleep(Duration::from_millis(20));
        }
        std::fs::write(dir.join("other.csv"), "x").unwrap();
        prune(&dir, 2);
        let mut left: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["host_2.csv", "host_3.csv", "other.csv"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// testPerformanceLoggerUsesLibraryLogsWithRotation: `~/Library/Logs/BeamLink/performance` 에
    /// 쓰고(옛 `~/Documents/performance_logs` 아님), 새 세션마다 최신 20개만 남긴다.
    #[test]
    fn perf_logs_live_in_library_logs_and_keep_twenty() {
        let home = std::env::home_dir().unwrap();
        assert_eq!(
            log_dir().unwrap(),
            home.join("Library/Logs/BeamLink/performance")
        );
        let dir = std::env::temp_dir().join(format!("bl-perf-keep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let base = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        for i in 0..23u64 {
            let path = dir.join(format!("host_{i:02}.csv"));
            std::fs::write(&path, "x").unwrap();
            std::fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(base + Duration::from_secs(i))
                .unwrap();
        }
        prune(&dir, KEEP_FILES);
        let mut left: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left.len(), 20);
        assert_eq!(left.first().map(String::as_str), Some("host_03.csv"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
