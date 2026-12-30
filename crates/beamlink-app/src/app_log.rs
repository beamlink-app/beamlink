//! 앱 로그(Swift `HostController.addLog`·`clearLogs`·`persistLogEntry`).
//!
//! 메모리 링버퍼는 `HostState.logs`(최대 `beamlink.maxLogEntries`, 기본 1000), 같은 줄을
//! `~/Library/Logs/BeamLink/app.log` 에 `[ISO8601 소수초 UTC] LEVEL message` 로 덧붙인다. 파일 I/O 는
//! 전용 스레드 하나에서 순서대로(Swift 의 serial 큐), 2MB 넘으면 `app.log.1` 하나로 회전한다.

use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::App;

use crate::host_state::{HostState, LogEntry, LogLevel};

const DEFAULT_MAX_ENTRIES: usize = 1000;
const ROTATE_BYTES: u64 = 2 * 1024 * 1024;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub fn add(cx: &mut App, level: LogLevel, message: impl Into<String>) {
    let message = message.into();
    let now = SystemTime::now();
    persist(format!(
        "[{}] {} {}\n",
        iso8601_millis(now),
        level.raw(),
        message
    ));
    let entry = LogEntry {
        id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
        time: crate::macos::local_log_time(),
        level,
        message,
    };
    let max = crate::macos::UserDefaults::standard()
        .integer(crate::settings::MAX_LOG_ENTRIES_KEY)
        .and_then(|v| usize::try_from(v).ok())
        .unwrap_or(DEFAULT_MAX_ENTRIES);
    let logs = &mut cx.global_mut::<HostState>().logs;
    logs.push(entry);
    trim(logs, max);
}

/// 창 문맥이 없는 백그라운드 스레드에서: 화면 목록에는 넣지 않고 로그 파일에만 한 줄.
pub(crate) fn add_to_file(level: LogLevel, message: &str) {
    persist(format!(
        "[{}] {} {}\n",
        iso8601_millis(SystemTime::now()),
        level.raw(),
        message
    ));
}

/// Swift `clearLogs`: 비운 뒤 "Log cleared" 한 줄.
pub fn clear(cx: &mut App) {
    cx.global_mut::<HostState>().logs.clear();
    add(cx, LogLevel::Info, "Log cleared");
}

fn trim<T>(logs: &mut Vec<T>, max: usize) {
    if logs.len() > max {
        logs.drain(..logs.len() - max);
    }
}

fn log_dir() -> Option<PathBuf> {
    Some(std::env::home_dir()?.join("Library/Logs/BeamLink"))
}

pub(crate) fn default_log_path() -> Option<PathBuf> {
    Some(log_dir()?.join("app.log"))
}

fn persist(line: String) {
    static WRITER: OnceLock<Option<Sender<String>>> = OnceLock::new();
    let writer = WRITER.get_or_init(|| {
        let dir = log_dir()?;
        let (tx, rx) = channel::<String>();
        std::thread::Builder::new()
            .name("beamlink.log-persist".into())
            .spawn(move || {
                for line in rx {
                    let _ = write_line(&dir, &line);
                }
            })
            .ok()?;
        Some(tx)
    });
    if let Some(tx) = writer {
        let _ = tx.send(line);
    }
}

fn write_line(dir: &std::path::Path, line: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let file = dir.join("app.log");
    if std::fs::metadata(&file).is_ok_and(|m| m.len() > ROTATE_BYTES) {
        let backup = dir.join("app.log.1");
        let _ = std::fs::remove_file(&backup);
        let _ = std::fs::rename(&file, &backup);
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)?
        .write_all(line.as_bytes())
}

/// Swift `ISO8601DateFormatter([.withInternetDateTime, .withFractionalSeconds])` — UTC, 밀리초.
fn iso8601_millis(time: SystemTime) -> String {
    let d = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let base = crate::trust_store::iso8601(d.as_secs() as i64);
    format!("{}.{:03}Z", base.trim_end_matches('Z'), d.subsec_millis())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_oldest_and_formats_utc_millis() {
        let mut v: Vec<u32> = (0..5).collect();
        trim(&mut v, 3);
        assert_eq!(v, [2, 3, 4]);
        let t = UNIX_EPOCH + std::time::Duration::from_millis(1_700_000_000_042);
        assert_eq!(iso8601_millis(t), "2023-11-14T22:13:20.042Z");
    }

    /// testEventLogIsMirroredToAppLogFile: 2MB 를 넘으면 app.log.1 하나로 돌리고 새 app.log 에 이어 쓴다.
    #[test]
    fn app_log_rotates_to_a_single_backup_past_two_megabytes() {
        let dir = std::env::temp_dir().join(format!("bl-app-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let big = "x".repeat(ROTATE_BYTES as usize + 1);
        write_line(&dir, &big).unwrap();
        write_line(&dir, "first\n").unwrap();
        assert_eq!(
            std::fs::metadata(dir.join("app.log.1")).unwrap().len(),
            ROTATE_BYTES + 1
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("app.log")).unwrap(),
            "first\n"
        );
        // 다시 넘쳐도 백업은 하나(옛 백업을 버린다).
        write_line(&dir, &big).unwrap();
        write_line(&dir, "second\n").unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("app.log")).unwrap(),
            "second\n"
        );
        let names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names.len(), 2, "{names:?}");
        assert_eq!(ROTATE_BYTES, 2 * 1024 * 1024);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// testEventLogIsMirroredToAppLogFile: 위치는 `~/Library/Logs/BeamLink/app.log`.
    #[test]
    fn app_log_lives_in_library_logs() {
        let home = std::env::home_dir().unwrap();
        assert_eq!(log_dir().unwrap(), home.join("Library/Logs/BeamLink"));
    }
}
