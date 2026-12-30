//! 파일 경로·이름·목록 규칙 — Swift `main.swift` 의 `resolveFilePath`(940-955),
//! `isWithinHome`(957-968), `isListablePath`(970-993), `listDirectory`(995-1025),
//! `uniqueDestinationPath`(1417-1439), `diskHeadroomBytes`·`sizeOfItem`(1708-1738),
//! `isProtectedPath`(1752-1771), `sanitizedName`(1773-1802).
//!
//! 경로 정규화·심링크 해석·경로 조각 함수는 Swift 가 쓰던 Foundation 함수를 그대로 부른다
//! ([`crate::macos::foundation`]). 홈 폴더는 주입한다 — 테스트는 임시 폴더를 홈으로 쓴다.

use std::cmp::Ordering;

use beamlink_protocol::FileEntry;

use crate::macos::{cf, foundation};
use crate::token::{RandomSource, random_uuid, uuid_string};
use crate::trust::is_swift_whitespace;

/// 목록 하나의 항목 상한 — 넘으면 control 스트림을 막지 않도록 거부한다.
pub const MAX_LIST_ENTRIES: usize = 5_000;
/// 전송 뒤에도 남겨 둘 디스크 여유(Swift `diskHeadroomBytes` = 2 GiB, `main.swift:1710`).
pub const DISK_HEADROOM_BYTES: i64 = 2 * 1024 * 1024 * 1024;
/// 충돌 이름 `" (n)"` 시도 상한. 넘으면 UUID 앞 8자를 붙인다.
pub const MAX_UNIQUE_NAME_ATTEMPTS: u32 = 1_000;
/// 폴더 크기 계산이 볼 항목 상한. 넘으면 크기를 모른다고 보고 복사를 진행한다.
pub const SIZE_WALK_LIMIT: usize = 200_000;
/// 이름 UTF-8 바이트 상한(파일시스템 한도).
pub const MAX_NAME_BYTES: usize = 255;

/// 목록이 막히는 시스템 경로(그 아래 전부).
pub const BLOCKED_LIST_PREFIXES: [&str; 7] = [
    "/System", "/usr", "/bin", "/sbin", "/private", "/var", "/etc",
];

/// 클라이언트가 준 이름·경로가 규칙에 걸렸다. 메시지는 Swift 원문 그대로다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileOperationError {
    pub message: String,
}

impl FileOperationError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// 홈 폴더를 기준으로 하는 규칙.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRules {
    home: String,
}

impl FileRules {
    /// `FileManager.default.homeDirectoryForCurrentUser.path`.
    pub fn for_current_user() -> Self {
        Self::with_home(foundation::home_directory_for_current_user())
    }

    /// 홈을 정한다(테스트는 임시 폴더).
    pub fn with_home(home: impl Into<String>) -> Self {
        Self { home: home.into() }
    }

    pub fn home(&self) -> &str {
        &self.home
    }

    /// Swift `resolveFilePath`: `~` 를 펼치고 lexical 정규화(`standardizingPath`). Host 는
    /// 샌드박스가 아니라 정규화만 하고 가두지 않는다.
    pub fn resolve_file_path(&self, path: &str) -> String {
        let expanded = if path.is_empty() || path == "~" {
            self.home.clone()
        } else if let Some(rest) = path.strip_prefix("~/") {
            format!("{}/{rest}", self.home)
        } else {
            path.to_string()
        };
        foundation::standardizing_path(&expanded)
    }

    /// Swift `isWithinHome`: 심링크를 푼 뒤 홈 자신이거나 그 아래인지. 홈 밖은 읽기·
    /// 다운로드만 되고 쓰기는 거부한다.
    pub fn is_within_home(&self, path: &str) -> bool {
        let real_home = foundation::resolving_symlinks_in_path(&self.home);
        let real = foundation::resolving_symlinks_in_path(path);
        real == real_home || real.starts_with(&format!("{real_home}/"))
    }

    /// Swift `isProtectedPath`: 이름 바꾸기·이동·삭제를 막는 폴더 자체(안의 내용은 됨).
    pub fn is_protected_path(&self, path: &str) -> bool {
        let real = foundation::resolving_symlinks_in_path(path);
        let home = self.home.as_str();
        let fixed = [
            "/",
            "/System",
            "/Library",
            "/Applications",
            "/Users",
            "/bin",
            "/sbin",
            "/usr",
            "/etc",
            "/var",
            "/private",
            "/Volumes",
        ];
        let under_home = [
            "/Library",
            "/Desktop",
            "/Documents",
            "/Downloads",
            "/Movies",
            "/Music",
            "/Pictures",
            "/Public",
        ];
        fixed.contains(&real.as_str())
            || real == home
            || under_home
                .iter()
                .any(|suffix| real == format!("{home}{suffix}"))
    }
}

/// Swift `isListablePath`: 심링크를 푼 뒤 시스템 루트와 그 아래, `/` 자체를 막는다
/// (마운트된 볼륨은 허용).
pub fn is_listable_path(path: &str) -> bool {
    let real = foundation::resolving_symlinks_in_path(path);
    for prefix in BLOCKED_LIST_PREFIXES {
        if real == prefix || real.starts_with(&format!("{prefix}/")) {
            return false;
        }
    }
    real != "/"
}

/// 방향 전환·보이지 않는 서식 문자(이름이 다르게 읽히게 만든다).
fn is_disallowed_name_scalar(scalar: char) -> bool {
    matches!(
        u32::from(scalar),
        0x00..=0x1F | 0x7F | 0x200E | 0x200F | 0x202A..=0x202E | 0x2066..=0x2069
    )
}

/// Swift `sanitizedName`: 앞뒤 공백을 자르고, 비었거나 `.`·`..`·`/`·NUL·제어/방향 문자·
/// 255바이트 초과면 거부.
pub fn sanitized_name(name: &str) -> Result<String, FileOperationError> {
    let trimmed = name.trim_matches(is_swift_whitespace);
    let valid = !trimmed.is_empty()
        && trimmed != "."
        && trimmed != ".."
        && !trimmed.contains('/')
        && !trimmed.contains('\0')
        && !trimmed.chars().any(is_disallowed_name_scalar)
        && trimmed.len() <= MAX_NAME_BYTES;
    if valid {
        Ok(trimmed.to_string())
    } else {
        Err(FileOperationError::new(format!("invalid name: {name}")))
    }
}

/// Swift `uniqueDestinationPath`: 이미 있으면 Finder 처럼 확장자 앞에 `" (1)"`, `" (2)"` …
/// 를 붙인다(1000번까지). 그래도 있으면 UUID 앞 8자.
pub fn unique_destination_path(
    directory: &str,
    file_name: &str,
    random: &mut dyn RandomSource,
) -> String {
    let base = foundation::deleting_path_extension(file_name);
    let extension = foundation::path_extension(file_name);
    let named = |suffix: &str| {
        let name = if extension.is_empty() {
            format!("{base} ({suffix})")
        } else {
            format!("{base} ({suffix}).{extension}")
        };
        foundation::appending_path_component(directory, &name)
    };
    let mut candidate = foundation::appending_path_component(directory, file_name);
    let mut index = 1;
    while foundation::file_exists(&candidate).is_some() && index <= MAX_UNIQUE_NAME_ATTEMPTS {
        candidate = named(&index.to_string());
        index += 1;
    }
    if foundation::file_exists(&candidate).is_some() {
        let unique = uuid_string(random_uuid(random));
        candidate = named(&unique[..8]);
    }
    candidate
}

/// Swift `localizedStandardCompare`(Finder 정렬, 현재 locale).
pub fn localized_standard_compare(first: &str, second: &str) -> Ordering {
    cf::localized_standard_compare(first, second)
}

/// 같은 비교를 정해진 locale(예: `"ko_KR"`)로 — 골든 대조용.
pub fn localized_standard_compare_in(first: &str, second: &str, locale: &str) -> Ordering {
    cf::localized_standard_compare_in(first, second, locale)
}

/// 현재 locale 식별자(골든이 기록한 locale 과 같은지 볼 때).
pub fn current_locale_identifier() -> Option<String> {
    cf::current_locale_identifier()
}

/// Swift `UInt64(max(0, date.timeIntervalSince1970) * 1_000_000)`.
fn modified_at_us(seconds_since_1970: f64) -> u64 {
    (seconds_since_1970.max(0.0) * 1_000_000.0) as u64
}

/// Swift `listDirectory`: 심링크를 따라가 존재 여부·디렉터리인지 보고(끊긴 링크는 뺀다),
/// 크기·수정 시각은 항목 자체(링크면 링크)에서 읽는다. 5000개를 넘으면 오류. 정렬은
/// 디렉터리 먼저, 그다음 Finder 순서. 오류 문구는 Foundation `localizedDescription`.
pub fn list_directory(path: &str) -> Result<Vec<FileEntry>, String> {
    let names = foundation::contents_of_directory(path)?;
    let mut entries: Vec<FileEntry> = Vec::with_capacity(names.len().min(MAX_LIST_ENTRIES));
    for name in names {
        if entries.len() >= MAX_LIST_ENTRIES {
            return Err(format!(
                "directory listing exceeded {MAX_LIST_ENTRIES} entries; refusing to send an \
                 oversized response that could block the control stream"
            ));
        }
        let full = foundation::appending_path_component(path, &name);
        let Some(is_directory) = foundation::file_exists(&full) else {
            continue;
        };
        let attributes = foundation::attributes_of_item(&full);
        entries.push(FileEntry {
            is_readable: foundation::is_readable_file(&full),
            name,
            is_directory,
            size_bytes: attributes.and_then(|a| a.size).unwrap_or(0),
            modified_at_us: attributes
                .and_then(|a| a.modified_since_1970)
                .map(modified_at_us),
            is_truncated: false,
        });
    }
    entries.sort_by(|lhs, rhs| {
        if lhs.is_directory != rhs.is_directory {
            return if lhs.is_directory {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        }
        localized_standard_compare(&lhs.name, &rhs.name)
    });
    Ok(entries)
}

/// Swift `sizeOfItem`: 파일이면 그 크기, 폴더면 안의 항목(링크는 링크 자체) 크기 합.
/// 20만 항목을 넘으면 `None`(크기를 모름).
pub fn size_of_item(path: &str) -> Option<i64> {
    let is_directory = foundation::file_exists(path)?;
    if !is_directory {
        return foundation::attributes_of_item(path)
            .and_then(|attributes| attributes.size)
            .map(|size| size as i64);
    }
    let mut total: i64 = 0;
    let mut visited = 0usize;
    let mut pending = vec![std::path::PathBuf::from(path)];
    while let Some(directory) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited > SIZE_WALK_LIMIT {
                return None;
            }
            let Ok(metadata) = std::fs::symlink_metadata(entry.path()) else {
                continue;
            };
            total += metadata.len() as i64;
            if metadata.is_dir() {
                pending.push(entry.path());
            }
        }
    }
    Some(total)
}

/// Swift `wouldRecurse`(복사·이동 대상이 원본 자신이거나 그 안인지 — 실제 경로로 판정).
pub fn would_recurse(source: &str, destination: &str) -> bool {
    let real_source = foundation::resolving_symlinks_in_path(source);
    let real_destination = foundation::resolving_symlinks_in_path(destination);
    real_destination == real_source || real_destination.starts_with(&format!("{real_source}/"))
}
