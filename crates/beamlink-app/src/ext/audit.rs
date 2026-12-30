//! 내장 기능 감사 기록.
//!
//! 확인 게이트를 거친 작업만 남긴다: `<상태 폴더>/ext-audit.log` 에 JSON 한 줄씩
//! `{"time":<유닉스 초>,"owner":…,"action":…,"target":…,"decision":…}`. 1 MiB 를 넘으면 뒤쪽 256 KiB 를
//! 줄 경계부터 남긴다. 권한 0600. 기록 실패는 작업을 막지 않는다(부르는 쪽이 무시).

use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};

use beamlink_protocol::Json;

use super::gate::{Action, Decision};

const TRIM_ABOVE: u64 = 1024 * 1024;
const KEEP_BYTES: usize = 256 * 1024;

pub fn default_path() -> Option<PathBuf> {
    crate::workspace::state_directory().map(|dir| dir.join("ext-audit.log"))
}

/// 한 줄.
pub fn line(time: u64, action: &Action, decision: Decision) -> String {
    Json::Object(vec![
        ("time".into(), Json::Number(time.to_string())),
        ("owner".into(), Json::String(action.owner.clone())),
        ("action".into(), Json::String(action.kind.clone())),
        ("target".into(), Json::String(action.target.clone())),
        ("decision".into(), Json::String(decision.label().into())),
    ])
    .to_compact_string()
}

/// 덧붙이고, 커졌으면 줄인다.
pub fn append(path: &Path, time: u64, action: &Action, decision: Decision) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(path)?;
        file.write_all(line(time, action, decision).as_bytes())?;
        file.write_all(b"\n")?;
    }
    if std::fs::metadata(path)?.len() > TRIM_ABOVE {
        let bytes = std::fs::read(path)?;
        let tail = &bytes[bytes.len().saturating_sub(KEEP_BYTES)..];
        // 잘린 첫 줄은 버린다(줄 경계부터).
        let start = tail.iter().position(|b| *b == b'\n').map_or(0, |i| i + 1);
        super::storage::write_atomic(path, &tail[start..])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_append_and_trim_on_line_boundaries() {
        let path = std::env::temp_dir().join(format!("bl-ext-audit-{}.log", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let action = Action {
            owner: "deck".into(),
            kind: "send.kakao".into(),
            target: "팀방\"".into(),
            summary: String::new(),
        };
        append(&path, 1, &action, Decision::AllowOnce).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{\"time\":1,\"owner\":\"deck\",\"action\":\"send.kakao\",\"target\":\"팀방\\\"\",\"decision\":\"allow-once\"}\n"
        );
        let big = Action {
            target: "x".repeat(4000),
            ..action.clone()
        };
        for i in 0..300 {
            append(&path, i, &big, Decision::Deny).unwrap();
        }
        let text = std::fs::read_to_string(&path).unwrap();
        // 301줄(≈1.2 MB)을 썼지만 1 MiB 를 넘을 때 줄였으므로 그보다 적고 1 MiB 이하다.
        assert!(text.lines().count() < 301, "{}", text.lines().count());
        assert!(text.len() as u64 <= TRIM_ABOVE, "{}", text.len());
        assert!(text.starts_with("{\"time\":"), "starts on a line");
        assert!(text.ends_with("\"decision\":\"deny\"}\n"));
        let _ = std::fs::remove_file(&path);
    }
}
