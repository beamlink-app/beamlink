//! 터미널 범위 다운로드 경로 해석(`terminal_id` 가 있는 요청) — Swift
//! `TerminalHostTools.resolveExistingDownloadPath`(`Sources/BeamLinkHost/TerminalHostTools.swift`)
//! 를 옮겼다. 루트는 런타임이 알려 준 cwd 이고, 요청 경로는 그 안에서만 symlink 를 다 푼 뒤
//! 받아들인다.

use std::path::Path;

use super::bridge::HostToolError;
use crate::macos::foundation;

pub(crate) fn tool_error(code: &str, message: impl Into<String>) -> HostToolError {
    HostToolError::Tool {
        code: code.to_string(),
        message: message.into(),
    }
}

/// Swift `URL.pathComponents`(절대 경로): `"/"` 다음에 비지 않은 구성 요소들.
fn components(path: &str) -> Vec<&str> {
    let mut parts = vec!["/"];
    parts.extend(path.split('/').filter(|part| !part.is_empty()));
    parts
}

pub(crate) fn is_inside(candidate: &str, root: &str) -> bool {
    let root = components(root);
    let candidate = components(candidate);
    candidate.len() >= root.len() && candidate[..root.len()] == root[..]
}

/// 루트: lexical 정규화 → symlink 해석. 디렉터리가 아니면 `NO_CWD`.
pub(crate) fn resolved_root(path: &str) -> Result<String, HostToolError> {
    let root = foundation::resolving_symlinks_in_path(&foundation::standardizing_path(path));
    if Path::new(&root).is_dir() {
        Ok(root)
    } else {
        Err(tool_error(
            "NO_CWD",
            format!("terminal cwd is not a directory: {path}"),
        ))
    }
}

/// 이미 있는 파일 경로: 절대 경로는 그대로, 상대 경로는 루트 아래로 놓고 정규화한 뒤
/// symlink 를 전부 풀어 루트 안인지 본다. 밖이면 `ROOT_ESCAPE`.
pub fn resolve_existing_download_path(
    raw: &str,
    root_directory: &str,
) -> Result<String, HostToolError> {
    let root = resolved_root(root_directory)?;
    existing_path(raw, &root)
}

/// Swift `lexicalPath`: 절대 경로는 그대로, 상대 경로는 루트 아래로 놓고 정규화한다.
pub(crate) fn lexical_path(raw: &str, root: &str) -> String {
    if raw.starts_with('/') {
        foundation::standardizing_path(raw)
    } else {
        foundation::standardizing_path(&format!("{}/{raw}", root.trim_end_matches('/')))
    }
}

/// Swift `existingPath`: 이미 있는 대상 — symlink 를 전부 푼 뒤 루트(해석된 값) 안인지 본다.
pub(crate) fn existing_path(raw: &str, root: &str) -> Result<String, HostToolError> {
    let resolved = foundation::resolving_symlinks_in_path(&lexical_path(raw, root));
    if !is_inside(&resolved, root) {
        return Err(tool_error(
            "ROOT_ESCAPE",
            "path is outside this terminal's directory",
        ));
    }
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn containment_compares_whole_components() {
        assert!(is_inside("/a/b/c", "/a/b"));
        assert!(is_inside("/a/b", "/a/b"));
        assert!(!is_inside("/a/bc", "/a/b"));
        assert!(!is_inside("/a", "/a/b"));
        assert!(is_inside("/anything", "/"));
    }
}
