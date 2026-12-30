//! `terminal.integrations.list` — Swift `TerminalIntegrations`
//! (`Sources/BeamLinkHost/TerminalIntegrations.swift`). 홈 아래 AI 코딩 도구(claude·codex·xal·
//! opencode)의 세션 파일 머리만 읽어 "이어서 열기" 명령과 함께 내려준다. 읽기 전용이고, 실행 파일
//! 탐색은 [`BinaryLocator`] seam 뒤에 있다(실구현 `/usr/bin/which`).

use std::fs::File;
use std::io::Read as _;
use std::os::unix::fs::PermissionsExt as _;
use std::process::{Command, Stdio};

use beamlink_protocol::{Json, parse_json};

use super::{number, object, string};
use crate::macos::foundation;
use crate::trust::is_swift_whitespace;

/// 스캔 상한 — 세션 파일 수백 개를 다 읽지 않게.
const FILES_PER_PROVIDER: usize = 40;
const MAX_SESSIONS_IN_RESPONSE: usize = 100;
const TITLE_LIMIT: usize = 80;
/// 세션 파일은 수 MB 일 수 있어 앞부분만 읽는다.
const HEAD_BYTES: u64 = 128 * 1024;

/// 실행 파일 찾기(Swift `resolveBinary` 의 두 단계).
pub trait BinaryLocator: Send + Sync {
    /// Swift `FileManager.isExecutableFile(atPath:)`.
    fn is_executable(&self, path: &str) -> bool;
    /// Swift `/usr/bin/which <name>`: 성공하면 다듬은 경로, 아니면 `None`.
    fn which(&self, name: &str) -> Option<String>;
}

/// 실제 구현: 실행 권한 비트 확인 + `/usr/bin/which`.
#[derive(Debug, Clone, Copy, Default)]
pub struct WhichLocator;

impl BinaryLocator for WhichLocator {
    fn is_executable(&self, path: &str) -> bool {
        std::fs::metadata(path).is_ok_and(|metadata| metadata.permissions().mode() & 0o111 != 0)
    }

    fn which(&self, name: &str) -> Option<String> {
        let output = Command::new("/usr/bin/which")
            .arg(name)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8(output.stdout).ok()?;
        let path = text.trim_matches(is_swift_whitespace);
        (!path.is_empty()).then(|| path.to_string())
    }
}

/// Swift `CharacterSet.whitespaces`(Unicode Zs + 탭).
fn is_whitespace_no_newline(c: char) -> bool {
    matches!(
        c,
        '\t' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}'
    )
}

/// Swift `cleanedTitle`: 다듬고 줄바꿈을 공백으로, 머리 `#`·`<` 하나를 떼고, 80자를 넘으면
/// 잘라 `…` 를 붙인다. 글자 수는 Unicode 스칼라로 센다(Swift 는 grapheme).
pub fn cleaned_title(text: &str) -> String {
    let mut title = text.trim_matches(is_swift_whitespace).replace('\n', " ");
    if title.starts_with('#') || title.starts_with('<') {
        title = title[1..]
            .trim_matches(is_whitespace_no_newline)
            .to_string();
    }
    if title.chars().count() > TITLE_LIMIT {
        title = title.chars().take(TITLE_LIMIT).collect::<String>() + "…";
    }
    title
}

/// Swift `msFromISO`: 소수 초가 있는 RFC 3339 → 없는 RFC 3339 순으로 읽는다.
pub fn ms_from_iso(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    let digits = |range: std::ops::Range<usize>| -> Option<i64> {
        let part = bytes.get(range)?;
        part.iter().all(u8::is_ascii_digit).then(|| {
            part.iter()
                .fold(0i64, |acc, d| acc * 10 + i64::from(d - b'0'))
        })
    };
    if bytes.len() < 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let (year, month, day) = (digits(0..4)?, digits(5..7)?, digits(8..10)?);
    let (hour, minute, second) = (digits(11..13)?, digits(14..16)?, digits(17..19)?);
    let mut index = 19;
    let mut millis = 0i64;
    if bytes[index] == b'.' {
        let start = index + 1;
        let mut end = start;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
        if end == start {
            return None;
        }
        let fraction = &text[start..end];
        millis = format!("{fraction:0<3}")[..3].parse().ok()?;
        index = end;
    }
    let offset_seconds = match &text[index..] {
        "Z" => 0,
        zone if zone.len() == 6 && (zone.starts_with('+') || zone.starts_with('-')) => {
            if zone.as_bytes()[3] != b':' {
                return None;
            }
            let hours = digits(index + 1..index + 3)?;
            let minutes = digits(index + 4..index + 6)?;
            let sign = if zone.starts_with('-') { -1 } else { 1 };
            sign * (hours * 3_600 + minutes * 60)
        }
        _ => return None,
    };
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let month_days = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if !(1..=12).contains(&month)
        || day < 1
        || day > month_days[(month - 1) as usize]
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    // 1970-01-01 부터의 일수(그레고리력).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let year_of_era = y - era * 400;
    let shifted_month = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    let seconds = days * 86_400 + hour * 3_600 + minute * 60 + second - offset_seconds;
    Some(seconds * 1_000 + millis)
}

/// Swift `msFromAny`: 숫자(Bool 도 NSNumber)는 초·ms 를 1e12 로 가르고, 문자열은 ISO.
fn ms_from_any(value: Option<&Json>) -> Option<i64> {
    match value? {
        Json::Bool(flag) => Some(if *flag { 1_000 } else { 0 }),
        number @ Json::Number(_) => {
            let v = number.double()?;
            Some(if v < 1_000_000_000_000.0 {
                (v * 1_000.0) as i64
            } else {
                v as i64
            })
        }
        Json::String(text) => ms_from_iso(text),
        _ => None,
    }
}

fn file_mtime_ms(path: &str) -> i64 {
    foundation::attributes_of_item(path)
        .and_then(|attributes| attributes.modified_since_1970)
        .map_or(0, |seconds| (seconds * 1_000.0) as i64)
}

/// Swift `recentJSONLFiles`: 폴더 아래(재귀, symlink 폴더는 따라가지 않음) 이름이 `suffix` 로
/// 끝나는 항목을 수정 시각 최신순으로 `limit` 개.
fn recent_files(directory: &str, suffix: &str, limit: usize) -> Vec<String> {
    let mut files: Vec<(String, f64)> = Vec::new();
    let mut pending = vec![String::new()];
    while let Some(relative) = pending.pop() {
        let folder = if relative.is_empty() {
            directory.to_string()
        } else {
            format!("{directory}/{relative}")
        };
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let child = if relative.is_empty() {
                name
            } else {
                format!("{relative}/{name}")
            };
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                pending.push(child.clone());
            }
            if !child.ends_with(suffix) {
                continue;
            }
            let full = format!("{directory}/{child}");
            if let Some(mtime) = foundation::attributes_of_item(&full)
                .and_then(|attributes| attributes.modified_since_1970)
            {
                files.push((full, mtime));
            }
        }
    }
    files.sort_by(|a, b| b.1.total_cmp(&a.1));
    files
        .into_iter()
        .take(limit)
        .map(|(path, _)| path)
        .collect()
}

/// Swift `headLines`: 앞 128 KiB 를 UTF-8 로 읽어(깨지면 빈 목록) 줄마다 JSON 객체만.
fn head_lines(path: &str) -> Vec<Json> {
    let mut data = Vec::new();
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    if file.take(HEAD_BYTES).read_to_end(&mut data).is_err() {
        return Vec::new();
    }
    let Ok(text) = String::from_utf8(data) else {
        return Vec::new();
    };
    text.split('\n')
        .filter(|line| !line.is_empty())
        .filter_map(|line| parse_json(line.as_bytes()).ok())
        .filter(|value| matches!(value, Json::Object(_)))
        .collect()
}

fn json_object(path: &str) -> Option<Json> {
    let data = std::fs::read(path).ok()?;
    parse_json(&data)
        .ok()
        .filter(|value| matches!(value, Json::Object(_)))
}

fn text(value: Option<&Json>) -> Option<&str> {
    value.and_then(Json::as_str)
}

/// Swift `as? [[String: Any]]`: 원소가 전부 객체인 배열.
fn object_array(value: Option<&Json>) -> Option<&[Json]> {
    match value? {
        Json::Array(items) if items.iter().all(|item| matches!(item, Json::Object(_))) => {
            Some(items)
        }
        _ => None,
    }
}

struct Session {
    provider: &'static str,
    id: String,
    cwd: Option<String>,
    title: Option<String>,
    updated_at_ms: i64,
    resume_args: String,
    binary_candidates: Vec<String>,
}

fn session_payload(session: Session, home: &str, locator: &dyn BinaryLocator) -> (i64, Json) {
    let binary = session
        .binary_candidates
        .iter()
        .find(|candidate| locator.is_executable(candidate))
        .cloned()
        .or_else(|| locator.which(session.provider));
    let command = format!(
        "{} {}",
        binary.as_deref().unwrap_or(session.provider),
        session.resume_args
    );
    let payload = object(vec![
        ("provider", string(session.provider)),
        ("id", string(session.id)),
        (
            "title",
            string(
                session
                    .title
                    .map_or_else(|| "(제목 없음)".to_string(), |title| cleaned_title(&title)),
            ),
        ),
        ("updatedAtMs", number(session.updated_at_ms)),
        // cwd 를 모르는 세션은 홈에서 연다 — resume 이 세션 자체를 복원한다.
        (
            "cwd",
            string(session.cwd.unwrap_or_else(|| home.to_string())),
        ),
        ("resumeCommand", string(command)),
    ]);
    (session.updated_at_ms, payload)
}

fn claude_user_text(message: Option<&Json>) -> Option<String> {
    let message = message.filter(|value| matches!(value, Json::Object(_)))?;
    if let Some(content) = text(message.get("content")) {
        return Some(cleaned_title(content));
    }
    for item in object_array(message.get("content"))? {
        if text(item.get("type")) == Some("text")
            && let Some(content) = text(item.get("text"))
        {
            return Some(cleaned_title(content));
        }
    }
    None
}

/// 프로젝트 폴더 이름(`-Users-…`)에서 cwd 를 되살린다(줄에 cwd 가 없을 때).
fn decoded_claude_project_dir(path: &str) -> String {
    let name = foundation::last_path_component(&foundation::deleting_last_path_component(path));
    let trimmed = name.strip_prefix('-').unwrap_or(&name);
    format!("/{}", trimmed.replace('-', "/"))
}

fn claude_sessions(home: &str) -> Vec<Session> {
    recent_files(
        &format!("{home}/.claude/projects"),
        ".jsonl",
        FILES_PER_PROVIDER,
    )
    .into_iter()
    .filter_map(|path| {
        let lines = head_lines(&path);
        if lines.is_empty() {
            return None;
        }
        let (mut session_id, mut cwd, mut title) = (None, None, None);
        for line in &lines {
            if session_id.is_none() {
                session_id = text(line.get("sessionId")).map(str::to_string);
            }
            if cwd.is_none() {
                cwd = text(line.get("cwd")).map(str::to_string);
            }
            if title.is_none()
                && text(line.get("type")) == Some("summary")
                && let Some(summary) = text(line.get("summary"))
            {
                title = Some(summary.to_string());
            }
            if title.is_none() && text(line.get("type")) == Some("user") {
                // "<…" 는 슬래시 명령·시스템 태그, "#…" 는 지시문 머리다.
                if let Some(user) = claude_user_text(line.get("message"))
                    && !user.is_empty()
                    && !user.starts_with('<')
                    && !user.starts_with('#')
                {
                    title = Some(user);
                }
            }
            if session_id.is_some() && cwd.is_some() && title.is_some() {
                break;
            }
        }
        let id = session_id?;
        Some(Session {
            provider: "claude",
            resume_args: format!("--resume {id}"),
            cwd: Some(cwd.unwrap_or_else(|| decoded_claude_project_dir(&path))),
            updated_at_ms: file_mtime_ms(&path),
            id,
            title,
            binary_candidates: vec![format!("{home}/.local/bin/claude")],
        })
    })
    .collect()
}

fn codex_sessions(home: &str) -> Vec<Session> {
    recent_files(
        &format!("{home}/.codex/sessions"),
        ".jsonl",
        FILES_PER_PROVIDER,
    )
    .into_iter()
    .filter_map(|path| {
        let lines = head_lines(&path);
        let meta = lines
            .iter()
            .find(|line| text(line.get("type")) == Some("session_meta"))?
            .get("payload")
            .filter(|value| matches!(value, Json::Object(_)))?;
        let id = text(meta.get("session_id")).or_else(|| text(meta.get("id")))?;
        let mut title = None;
        for line in &lines {
            let Some(payload) = line.get("payload") else {
                continue;
            };
            if text(line.get("type")) != Some("response_item")
                || !matches!(payload, Json::Object(_))
                || text(payload.get("type")) != Some("message")
                || text(payload.get("role")) != Some("user")
            {
                continue;
            }
            let Some(content) = object_array(payload.get("content")) else {
                continue;
            };
            for item in content {
                if text(item.get("type")) == Some("input_text")
                    && let Some(input) = text(item.get("text"))
                    && !input.starts_with('#')
                    && !input.starts_with('<')
                {
                    title = Some(cleaned_title(input));
                    break;
                }
            }
            if title.is_some() {
                break;
            }
        }
        Some(Session {
            provider: "codex",
            id: id.to_string(),
            cwd: text(meta.get("cwd")).map(str::to_string),
            title,
            updated_at_ms: text(meta.get("timestamp"))
                .and_then(ms_from_iso)
                .unwrap_or_else(|| file_mtime_ms(&path)),
            resume_args: format!("resume {id}"),
            binary_candidates: vec![
                "/opt/homebrew/bin/codex".into(),
                "/usr/local/bin/codex".into(),
                format!("{home}/.local/bin/codex"),
            ],
        })
    })
    .collect()
}

fn xal_sessions(home: &str) -> Vec<Session> {
    recent_files(
        &format!("{home}/.xal/sessions"),
        ".jsonl",
        FILES_PER_PROVIDER,
    )
    .into_iter()
    .filter_map(|path| {
        let lines = head_lines(&path);
        let meta = lines
            .iter()
            .find(|line| text(line.get("type")) == Some("meta"))?
            .get("meta")
            .filter(|value| matches!(value, Json::Object(_)))?;
        let id = text(meta.get("id"))?;
        let title = lines.iter().find_map(|line| {
            let event = line.get("event").filter(|v| matches!(v, Json::Object(_)))?;
            (text(event.get("type")) == Some("session_title_changed"))
                .then(|| text(event.get("title")))
                .flatten()
                .filter(|title| !title.is_empty())
                .map(cleaned_title)
        });
        Some(Session {
            provider: "xal",
            id: id.to_string(),
            cwd: text(meta.get("cwd")).map(str::to_string),
            title,
            updated_at_ms: ms_from_any(meta.get("startedAt"))
                .unwrap_or_else(|| file_mtime_ms(&path)),
            resume_args: format!("resume {id}"),
            binary_candidates: vec![format!("{home}/.local/bin/xal")],
        })
    })
    .collect()
}

fn opencode_sessions(home: &str) -> Vec<Session> {
    recent_files(
        &format!("{home}/.local/share/opencode/storage/session"),
        ".json",
        FILES_PER_PROVIDER,
    )
    .into_iter()
    .filter_map(|path| {
        let raw = json_object(&path)?;
        let id = text(raw.get("id"))?;
        let time = raw
            .get("time")
            .filter(|value| matches!(value, Json::Object(_)));
        Some(Session {
            provider: "opencode",
            id: id.to_string(),
            cwd: text(raw.get("directory")).map(str::to_string),
            title: text(raw.get("title")).map(str::to_string),
            updated_at_ms: ms_from_any(time.and_then(|time| time.get("updated")))
                .or_else(|| ms_from_any(time.and_then(|time| time.get("created"))))
                .unwrap_or_else(|| file_mtime_ms(&path)),
            resume_args: format!("-s {id}"),
            binary_candidates: vec![
                format!("{home}/.bun/bin/opencode"),
                "/opt/homebrew/bin/opencode".into(),
            ],
        })
    })
    .collect()
}

/// `{"sessions": [...]}` — 네 도구의 세션을 갱신 시각 최신순으로 100개까지.
pub(super) fn list(home: &str, locator: &dyn BinaryLocator) -> Json {
    let mut sessions: Vec<(i64, Json)> = claude_sessions(home)
        .into_iter()
        .chain(codex_sessions(home))
        .chain(xal_sessions(home))
        .chain(opencode_sessions(home))
        .map(|session| session_payload(session, home, locator))
        .collect();
    sessions.sort_by_key(|session| std::cmp::Reverse(session.0));
    sessions.truncate(MAX_SESSIONS_IN_RESPONSE);
    object(vec![(
        "sessions",
        Json::Array(sessions.into_iter().map(|(_, payload)| payload).collect()),
    )])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleaned_title_trims_strips_one_marker_and_caps() {
        assert_eq!(cleaned_title("  # hello\nworld "), "hello world");
        assert_eq!(cleaned_title("<tag"), "tag");
        assert_eq!(cleaned_title(&"가".repeat(81)), "가".repeat(80) + "…");
        assert_eq!(cleaned_title(&"가".repeat(80)), "가".repeat(80));
    }

    #[test]
    fn iso_dates_with_and_without_fraction() {
        assert_eq!(ms_from_iso("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(ms_from_iso("1970-01-01T00:00:01.5Z"), Some(1_500));
        assert_eq!(ms_from_iso("1970-01-01T09:00:00+09:00"), Some(0));
        assert_eq!(ms_from_iso("2026-02-30T00:00:00Z"), None);
        assert_eq!(ms_from_iso("2026-01-01"), None);
    }

    #[test]
    fn decoded_project_dir_turns_dashes_into_slashes() {
        assert_eq!(
            decoded_claude_project_dir("/h/.claude/projects/-Users-me-app/x.jsonl"),
            "/Users/me/app"
        );
    }

    // ── Swift `TerminalIntegrationsTests` 5개: 픽스처 홈, 실제 홈은 읽지 않는다. ──

    /// 실행 파일을 하나도 못 찾는 locator — 재개 명령은 provider 이름으로 시작한다.
    struct NoBinaries;

    impl BinaryLocator for NoBinaries {
        fn is_executable(&self, _: &str) -> bool {
            false
        }

        fn which(&self, _: &str) -> Option<String> {
            None
        }
    }

    struct Home(String);

    impl Home {
        fn new() -> Self {
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "beamlink-integrations-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path.display().to_string())
        }

        fn write(&self, relative: &str, contents: &str) {
            let path = std::path::Path::new(&self.0).join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        }

        fn session(&self, provider: &str, id: &str) -> Json {
            let root = list(&self.0, &NoBinaries);
            let Some(Json::Array(sessions)) = root.get("sessions") else {
                panic!("no sessions array");
            };
            sessions
                .iter()
                .find(|s| {
                    s.get("provider").and_then(Json::as_str) == Some(provider)
                        && s.get("id")
                            .and_then(Json::as_str)
                            .is_some_and(|i| i.ends_with(id))
                })
                .cloned()
                .unwrap_or_else(|| panic!("session {provider}/{id} not found"))
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn field<'a>(session: &'a Json, key: &str) -> Option<&'a str> {
        session.get(key).and_then(Json::as_str)
    }

    #[test]
    fn response_carries_only_ai_sessions() {
        let home = Home::new();
        // 다른 앱 저장소가 홈에 있어도 응답은 AI 세션 목록 하나뿐이다.
        home.write(
            "Library/Application Support/Other/workspaces.json",
            r#"[{"worktreePath":"/tmp"}]"#,
        );
        let Json::Object(root) = list(&home.0, &NoBinaries) else {
            panic!("object expected");
        };
        assert_eq!(
            root.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(),
            ["sessions"]
        );
    }

    #[test]
    fn xal_session_meta_and_title_event() {
        let home = Home::new();
        let id = "7f293b6e-9e5a-4107-952e-8fd6ea561129";
        home.write(
            &format!(".xal/sessions/-Users-demo-workspace-sample-app/{id}.jsonl"),
            &format!(
                "{{\"type\":\"meta\",\"meta\":{{\"version\":2,\"id\":\"{id}\",\"cwd\":\"/Users/demo/workspace/sample-app\",\"startedAt\":1768000000}}}}\n\
                 {{\"type\":\"event\",\"event\":{{\"type\":\"model_changed\",\"model\":\"qwen3.8-flash\"}}}}\n\
                 {{\"type\":\"event\",\"event\":{{\"type\":\"session_title_changed\",\"title\":\"WON-221 이슈 확인해서 작업계획수립하고 진행해줘.\"}}}}"
            ),
        );
        let session = home.session("xal", id);
        assert_eq!(
            field(&session, "cwd"),
            Some("/Users/demo/workspace/sample-app")
        );
        assert_eq!(
            field(&session, "title"),
            Some("WON-221 이슈 확인해서 작업계획수립하고 진행해줘.")
        );
        // 초 → ms 정규화.
        assert_eq!(
            session.get("updatedAtMs").and_then(Json::integer),
            Some(1_768_000_000_000)
        );
        assert!(
            field(&session, "resumeCommand")
                .is_some_and(|c| c.ends_with(&format!("xal resume {id}")))
        );
    }

    #[test]
    fn codex_session_meta_and_user_title_skips_instructions() {
        let home = Home::new();
        let id = "01a05de1-3986-7221-9729-8ad2cf91ccaa";
        home.write(
            &format!(".codex/sessions/2026/09/02/rollout-2026-09-02T01-50-36-{id}.jsonl"),
            &format!(
                "{{\"timestamp\":\"2026-09-01T16:51:00.306Z\",\"type\":\"session_meta\",\"payload\":{{\"session_id\":\"{id}\",\"cwd\":\"/Users/demo\",\"timestamp\":\"2026-09-01T16:50:36.553Z\"}}}}\n\
                 {{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"# AGENTS.md instructions\"}}]}}}}\n\
                 {{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"q\"}}]}}}}"
            ),
        );
        let session = home.session("codex", id);
        assert_eq!(field(&session, "cwd"), Some("/Users/demo"));
        // 지시문(# …)은 건너뛴다.
        assert_eq!(field(&session, "title"), Some("q"));
        assert!(
            field(&session, "resumeCommand")
                .is_some_and(|c| c.ends_with(&format!("codex resume {id}")))
        );
    }

    #[test]
    fn claude_summary_line_wins_and_cwd_falls_back_to_dir_name() {
        let home = Home::new();
        let id = "587f4cd0-354e-4eda-bbc3-5c7754f7241e";
        home.write(
            &format!(".claude/projects/-Users-demo-workspace-notesapp/{id}.jsonl"),
            &format!(
                "{{\"type\":\"mode\",\"sessionId\":\"{id}\"}}\n\
                 {{\"type\":\"summary\",\"summary\":\"로그인 리팩터링 계획\"}}\n\
                 {{\"type\":\"user\",\"message\":{{\"role\":\"user\",\"content\":\"무시되는 첫 유저 텍스트\"}}}}"
            ),
        );
        let session = home.session("claude", id);
        assert_eq!(field(&session, "title"), Some("로그인 리팩터링 계획"));
        // 디렉터리 이름으로 복원.
        assert_eq!(
            field(&session, "cwd"),
            Some("/Users/demo/workspace/notesapp")
        );
        assert!(
            field(&session, "resumeCommand")
                .is_some_and(|c| c.ends_with(&format!("claude --resume {id}")))
        );
    }

    #[test]
    fn opencode_session_json_carries_everything() {
        let home = Home::new();
        let id = "ses_44a879bf0ffe2iSHdzyp771PEK";
        home.write(
            &format!(
                ".local/share/opencode/storage/session/8863f86ce98e76368473199aae3eacf3d7bed5b6/{id}.json"
            ),
            &format!(
                "{{\"id\":\"{id}\",\"directory\":\"/Users/demo/workspace/shop-api\",\"title\":\"Analyzing update\",\"time\":{{\"created\":1768276124687,\"updated\":1768285037327}}}}"
            ),
        );
        let session = home.session("opencode", id);
        assert_eq!(
            field(&session, "cwd"),
            Some("/Users/demo/workspace/shop-api")
        );
        assert_eq!(field(&session, "title"), Some("Analyzing update"));
        assert_eq!(
            session.get("updatedAtMs").and_then(Json::integer),
            Some(1_768_285_037_327)
        );
        assert!(
            field(&session, "resumeCommand")
                .is_some_and(|c| c.ends_with(&format!("opencode -s {id}")))
        );
    }
}
