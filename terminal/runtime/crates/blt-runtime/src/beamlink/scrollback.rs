//! BeamLink-only: scrollback rows persisted across runtime restarts.
//!
//! 변경 전 정책 - 스크롤백은 live pane의 emulator(메모리)에만 존재했다. 런타임이
//!   재시작되면 restore 워커가 구조(워크스페이스/pane)와 launch 명령만 되살리므로,
//!   재시작 전 출력은 폰·Mac 어디에서도 다시 볼 수 없었다.
//! 변경 후 정책 - 스냅샗터가 주기적으로 각 pane의 최신 텍스트 행(MAX_ROWS 한도)을
//!   `state_dir/scrollback/<hex(workspace_id)>.txt`로 원자 저장하고, graceful
//!   종료(runtime.shutdown) 직전에 마지막 스냅샷을 확정한다. `terminal.history`
//!   페이징은 저장된 행을 live 버퍼 위의 논리 prefix로 붙여 반환한다(read_cap).
//!   스냅샗 저장 시에도 이전 prefix를 이어 붙여 여러 번 재시작을 넘어 체인된다.
//! 변경 이유 - "런타임 재시작·앱 종료를 넘어 이전 출력을 보존하라"는 요구.
//!   프로세스 자체는 herdr 스냅샷+명령 재실행으로 이미 보존되므로, 출력 이력만
//!   디스크에 남기면 된다.
//! 영향 범위 - 폰의 history 페이징(totalLines가 prefix만큼 커짐)과 state_dir의
//!   새 파일. GUI 동기 스트림(tap Sync)과 ANSI 스타일은 재시작 전 분량에 대해
//!   유지되지 않는다(텍스트 내용만). terminal.close·복원 프룬은 command map과
//!   같은 수명 정책으로 파일을 지운다. SIGKILL 등 비정상 종료 시 마지막
//!   SNAPSHOT_INTERVAL 이내 출력은 유실될 수 있다(최선 노력).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::beamlink::{read_cap, tap};

/// Rows kept per terminal, matching the phone's deepest page/search window
/// (read_cap::MAX_PAGE_LINES). Bounded by rows rather than bytes; for typical
/// terminal lines this is on the order of 16 MiB per terminal.
pub(crate) const MAX_ROWS: usize = 20_000;

/// How often the snapshotter wakes. A crash loses at most one interval.
pub(crate) const SNAPSHOT_INTERVAL: Duration = Duration::from_secs(30);

/// In-memory rows keyed by workspace (= terminal) id, shared between the
/// dispatcher (history reads) and the snapshotter thread (writes).
pub(crate) type SharedCache = Arc<Mutex<HashMap<String, Arc<Vec<String>>>>>;

fn archive_dir(state_dir: &Path) -> PathBuf {
    state_dir.join("scrollback")
}

/// Workspace ids are herdr ids; hex-encode so any byte is a safe filename.
fn archive_path(state_dir: &Path, workspace_id: &str) -> PathBuf {
    let hex: String = workspace_id
        .as_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    archive_dir(state_dir).join(format!("{hex}.txt"))
}

/// Rows for `workspace_id`: cache first, then disk, else empty.
pub(crate) fn load(state_dir: &Path, cache: &SharedCache, workspace_id: &str) -> Arc<Vec<String>> {
    {
        let guard = cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(rows) = guard.get(workspace_id) {
            return rows.clone();
        }
    }
    let rows: Vec<String> = std::fs::read_to_string(archive_path(state_dir, workspace_id))
        .map(|text| {
            // 예전 파일에는 그림 자리표시 글자가 남아 있을 수 있다(read_cap::blank_placeholders).
            read_cap::blank_placeholders(text)
                .lines()
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let rows = Arc::new(rows);
    cache
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(workspace_id.to_owned(), rows.clone());
    rows
}

/// Atomic-ish write (tmp + rename), the command-map contract: a crash mid-save
/// can only cost the previous snapshot, never corrupt it.
pub(crate) fn save(state_dir: &Path, workspace_id: &str, rows: &[String]) {
    let path = archive_path(state_dir, workspace_id);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let mut text = rows.join("\n");
    if !text.is_empty() {
        text.push('\n');
    }
    let tmp = path.with_extension("txt.tmp");
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

/// Drop a terminal's archive: closing a session must not resurrect its output
/// on the next restart (same lifecycle as terminal-commands.json).
pub(crate) fn remove(state_dir: &Path, cache: &SharedCache, workspace_id: &str) {
    cache
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(workspace_id);
    let _ = std::fs::remove_file(archive_path(state_dir, workspace_id));
}

/// Boot-time prune for the restore worker: archives that already existed when
/// this runtime started (mtime < `boot`) are deleted unless their workspace
/// came back. Files written after boot (brand-new terminals) are untouched.
pub(crate) fn prune_boot_files(
    state_dir: &Path,
    seen: &HashSet<String>,
    boot: std::time::SystemTime,
) {
    let dir = archive_dir(state_dir);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    let keep: HashSet<PathBuf> = seen.iter().map(|id| archive_path(state_dir, id)).collect();
    for entry in entries.flatten() {
        let path = entry.path();
        if keep.contains(&path) {
            continue;
        }
        let is_ours = path.extension().is_some_and(|ext| ext == "txt")
            && path.file_stem().is_some_and(|stem| {
                stem.to_str()
                    .is_some_and(|s| s.len() % 2 == 0 && s.chars().all(|c| c.is_ascii_hexdigit()))
            });
        if !is_ours {
            continue;
        }
        let stale = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .map(|mtime| mtime < boot)
            .unwrap_or(false);
        if stale {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// prefix (older, pre-restart) + live tail, keeping only the newest `max`
/// rows so repeated restarts chain without growing past the cap.
pub(crate) fn merge_rows(prefix: &[String], live: &[String], max: usize) -> Vec<String> {
    let mut merged: Vec<String> = Vec::with_capacity(prefix.len() + live.len());
    merged.extend(prefix.iter().cloned());
    merged.extend(live.iter().cloned());
    if merged.len() > max {
        merged.drain(..merged.len() - max);
    }
    merged
}

/// One pass over live terminals: read each pane's newest rows, merge with the
/// pre-restart prefix and persist. Used by both the periodic snapshotter and
/// the graceful-shutdown flush. `entries` is `(workspace id, herdr target id)`;
/// panes that vanished mid-pass are skipped (their next pass or shutdown
/// handles them).
pub(crate) fn snapshot_terminals(
    entries: &[(String, String)],
    state_dir: &Path,
    cache: &SharedCache,
) {
    for (workspace_id, target_id) in entries {
        let live = match tap::read_recent_rows(target_id, MAX_ROWS) {
            Ok(rows) => rows,
            Err(_) => continue,
        };
        snapshot_one(state_dir, cache, workspace_id, &live);
    }
}

/*
 * 스냅샷 한 터미널
 *
 * 변경 전 정책 - 스냅샷이 `prefix + live` 를 파일에 쓰고 같은 값으로 캐시도 덮었다. 캐시는 history 페이징의
 *   "라이브 버퍼 위 prefix" 이기도 해서, 재시작하지 않아도 첫 스냅샷(30초) 뒤부터 라이브 행 사본이 라이브
 *   위에 다시 붙었고, 스냅샷마다 사본이 쌓여 20,000행 상한까지 찼다(폰·Mac history 모두 중복).
 * 변경 후 정책 - 캐시는 처음 읽은 값(부팅 때 디스크에 있던 재시작 전 행)만 들고, 스냅샷은 파일만 쓴다.
 *   파일 = 그 prefix + 최신 라이브(상한 안) — 다음 재시작에 그대로 이어진다. 첫 스냅샷도 쓰기 전에 `load`
 *   로 캐시를 채우므로 이번 실행에 쓴 파일이 prefix 로 읽히는 일은 없다.
 * 변경 이유 - 프로토콜 계약("재시작 뒤 아카이브 행이 라이브 위에 이어진다")대로. 같은 실행 안에서는 prefix 가
 *   변하지 않아야 페이지 offset 도 연속된다.
 * 영향 범위 - `terminal.history` 페이징의 totalLines·내용(같은 실행 안의 중복 제거), 아카이브 파일 내용.
 */
fn snapshot_one(state_dir: &Path, cache: &SharedCache, workspace_id: &str, live: &[String]) {
    let prefix = load(state_dir, cache, workspace_id);
    let merged = merge_rows(&prefix, live, MAX_ROWS);
    if merged.is_empty() {
        remove(state_dir, cache, workspace_id);
        return;
    }
    save(state_dir, workspace_id, &merged);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "beamlink-scrollback-test-{}-{:?}",
            std::process::id(),
            std::time::Instant::now()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn save_load_roundtrip_and_remove() {
        let dir = temp_dir();
        let cache: SharedCache = Arc::new(Mutex::new(HashMap::new()));
        save(&dir, "w1", &["one".into(), "two".into(), "three".into()]);
        let loaded = load(&dir, &cache, "w1");
        assert_eq!(
            loaded.as_slice(),
            &["one".to_owned(), "two".to_owned(), "three".to_owned()]
        );
        remove(&dir, &cache, "w1");
        let reloaded = load(&dir, &cache, "w1");
        assert!(reloaded.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn workspace_ids_with_any_bytes_map_to_distinct_files() {
        let dir = temp_dir();
        save(&dir, "w 1/칸", &["a".into()]);
        save(&dir, "w1", &["b".into()]);
        let rows_a = load(&dir, &Arc::new(Mutex::new(HashMap::new())), "w 1/칸");
        let rows_b = load(&dir, &Arc::new(Mutex::new(HashMap::new())), "w1");
        assert_eq!(rows_a.as_slice(), &["a".to_owned()]);
        assert_eq!(rows_b.as_slice(), &["b".to_owned()]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn merge_keeps_the_newest_rows_across_restart_chains() {
        let prefix: Vec<String> = (1..=100).map(|n| n.to_string()).collect();
        let live: Vec<String> = (101..=120).map(|n| n.to_string()).collect();
        let merged = merge_rows(&prefix, &live, 50);
        assert_eq!(merged.len(), 50);
        assert_eq!(merged.first().map(String::as_str), Some("71"));
        assert_eq!(merged.last().map(String::as_str), Some("120"));
        // A second restart chains: the previous merge becomes the next prefix.
        let next_live: Vec<String> = (121..=123).map(|n| n.to_string()).collect();
        let chained = merge_rows(&merged, &next_live, 50);
        assert_eq!(chained.len(), 50);
        assert_eq!(chained.last().map(String::as_str), Some("123"));
    }

    #[test]
    fn snapshots_in_one_run_never_feed_the_history_prefix() {
        let dir = temp_dir();
        // 재시작 전 아카이브.
        save(&dir, "w1", &["old1".into(), "old2".into()]);
        let cache: SharedCache = Arc::new(Mutex::new(HashMap::new()));
        let live = |rows: &[&str]| rows.iter().map(|r| r.to_string()).collect::<Vec<_>>();
        // 30초마다 스냅샷이 돌아도 history prefix 는 재시작 전 행 그대로다.
        snapshot_one(&dir, &cache, "w1", &live(&["a", "b"]));
        snapshot_one(&dir, &cache, "w1", &live(&["a", "b", "c"]));
        assert_eq!(
            load(&dir, &cache, "w1").as_slice(),
            &["old1".to_owned(), "old2".to_owned()]
        );
        // 파일 = prefix + 최신 라이브(사본이 쌓이지 않는다) — 다음 재시작의 prefix.
        let fresh: SharedCache = Arc::new(Mutex::new(HashMap::new()));
        assert_eq!(
            load(&dir, &fresh, "w1").as_slice(),
            &["old1", "old2", "a", "b", "c"].map(str::to_owned)
        );
        // 이번 실행에서 처음 생긴 터미널: 첫 스냅샷이 쓴 파일이 prefix 로 읽히지 않는다.
        snapshot_one(&dir, &cache, "new", &live(&["x"]));
        assert!(load(&dir, &cache, "new").is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn prune_boot_files_drops_only_stale_unseen_archives() {
        let dir = temp_dir();
        save(&dir, "kept", &["k".into()]);
        save(&dir, "gone", &["g".into()]);
        save(&dir, "fresh", &["f".into()]);
        std::thread::sleep(Duration::from_millis(30));
        // Runtime boots AFTER "kept"/"gone" were written; "fresh" is written
        // later still (created by this runtime), so boot sits between them.
        let boot = std::time::SystemTime::now();
        std::thread::sleep(Duration::from_millis(30));
        save(&dir, "fresh", &["f2".into()]);
        let mut seen = HashSet::new();
        seen.insert("kept".to_owned());
        prune_boot_files(&dir, &seen, boot);
        let cache: SharedCache = Arc::new(Mutex::new(HashMap::new()));
        assert_eq!(load(&dir, &cache, "kept").as_slice(), &["k".to_owned()]);
        assert!(load(&dir, &cache, "gone").is_empty());
        assert_eq!(load(&dir, &cache, "fresh").as_slice(), &["f2".to_owned()]);
        std::fs::remove_dir_all(&dir).ok();
    }
}
