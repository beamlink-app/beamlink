//! 번들 런타임이 바뀌면 실행 중인 런타임을 무중단 교체한다.
//!
//! 앱이 이 Mac 런타임에 붙을 때마다 `runtime.info` 의 실행 파일 정체(경로·크기·수정 시각)를 앱 번들의
//! 런타임 파일과 비교한다. 다르면 `runtime.upgrade {binary: 번들 경로}` 를 한 번 보낸다 — 런타임이 같은
//! 프로세스에서 새 바이너리로 exec 하고 터미널을 이어받는다(연결이 끊겼다가 다시 붙는다). 같은 (런타임 pid, 번들
//! 파일) 짝에는 다시 보내지 않아, 교체가 실패해도 되풀이하지 않는다. `runtime.info` 에 `upgrade` 가 없는 옛
//! 런타임은 바꾸지 않는다(한 번은 직접 다시 시작해야 한다).

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use beamlink_protocol::Json;

/// 파일 정체: 크기·수정 시각(초).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileIdentity {
    pub size: u64,
    pub mtime: u64,
}

pub fn file_identity(path: &Path) -> Option<FileIdentity> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    Some(FileIdentity {
        size: meta.len(),
        mtime,
    })
}

/// `runtime.info` 답과 번들 파일 정체로 교체가 필요한지. 런타임이 교체를 모르거나 정체를 알 수 없으면 false.
pub fn upgrade_needed(info: &Json, bundled: FileIdentity) -> bool {
    if !matches!(info.get("upgrade"), Some(Json::Bool(true))) {
        return false;
    }
    let Some(binary) = info.get("binary") else {
        return false;
    };
    let number = |key: &str| binary.get(key).and_then(Json::integer);
    match (number("size"), number("mtime")) {
        (Some(size), Some(mtime)) => {
            size != i128::from(bundled.size) || mtime != i128::from(bundled.mtime)
        }
        _ => false,
    }
}

/// 이 앱 번들의 런타임 파일(개발 실행처럼 번들 밖이면 None).
pub fn bundled_runtime() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let path = beamlink_host::terminal::runtime_host::bundled_runtime(&exe);
    path.is_file().then_some(path)
}

/// 이미 교체를 요청한 (런타임 pid, 번들 정체) — 같은 짝에 되풀이하지 않는다.
static REQUESTED: Mutex<Option<(i128, FileIdentity)>> = Mutex::new(None);

/// 이 짝에 처음 요청하는가(처음이면 기록한다).
pub fn first_request(pid: i128, bundled: FileIdentity) -> bool {
    let mut last = REQUESTED.lock().unwrap_or_else(|e| e.into_inner());
    if *last == Some((pid, bundled)) {
        return false;
    }
    *last = Some((pid, bundled));
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use beamlink_protocol::parse_json;

    fn info(text: &str) -> Json {
        parse_json(text.as_bytes()).unwrap()
    }

    const BUNDLED: FileIdentity = FileIdentity {
        size: 6_345_136,
        mtime: 1_797_300_000,
    };

    #[test]
    fn only_a_different_bundled_runtime_asks_for_an_upgrade() {
        let same =
            info(r#"{"upgrade":true,"binary":{"path":"/A/rt","size":6345136,"mtime":1797300000}}"#);
        assert!(!upgrade_needed(&same, BUNDLED));
        let older =
            info(r#"{"upgrade":true,"binary":{"path":"/A/rt","size":6300000,"mtime":1797200000}}"#);
        assert!(upgrade_needed(&older, BUNDLED));
        // 교체를 모르는 옛 런타임·정체를 모를 때는 건드리지 않는다.
        let legacy = info(r#"{"version":"0.1.0","pid":7}"#);
        assert!(!upgrade_needed(&legacy, BUNDLED));
        let unknown = info(r#"{"upgrade":true,"binary":{"path":"/A/rt"}}"#);
        assert!(!upgrade_needed(&unknown, BUNDLED));
    }

    #[test]
    fn the_same_runtime_and_bundle_are_asked_once() {
        assert!(first_request(41, BUNDLED));
        assert!(!first_request(41, BUNDLED));
        assert!(
            first_request(42, BUNDLED),
            "a new runtime process may be asked again"
        );
    }
}
