//! XITA 하위 작업(서브에이전트).
//!
//! XITA 세션의 하위 작업은 `~/.xita/sessions/<세션>/agents/<자식>/` 에 `task.json`(parent·kind·description·prompt)과
//! 자기 로그 `session.v1.jsonl`(줄마다 JSON, `type` = "turn/end"·"assistant/message" 등)을 둔다. 자기 프로세스·터미널이
//! 없어서 런타임 탐지로는 보이지 않는다 — 파일을 직접 읽는다(셸을 거치지 않는다).
//!
//! 상태 판정: 로그 끝 20KB 의 마지막 `type` 이 없거나 `system/…` 이면 대기, `turn/end` 면
//! 끝남, 그 밖이면 15분 안에 썼을 때만 작업 중. 목록에는 1시간 안에 쓴 것만 싣는다.

use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};

use beamlink_protocol::{Json, parse_json};

/// 목록에 싣는 기간(마지막 쓰기부터).
const LISTED_SECS: u64 = 3600;
/// 이 안에 썼으면 작업 중일 수 있다.
const WORKING_SECS: u64 = 900;
/// 끝난 하위 작업을 사이드바에서 거두는 시간.
pub const DONE_LINGER_SECS: u64 = 300;
/// 상태를 볼 로그 끝 크기.
const TAIL_BYTES: u64 = 20_000;
/// 보고서를 찾느라 읽는 로그 한도.
const LOG_LIMIT: u64 = 32 * 1024 * 1024;
/// task.json 한도.
const TASK_LIMIT: u64 = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subagent {
    pub child: String,
    pub parent: String,
    pub working: bool,
    pub done: bool,
    /// 로그 마지막 쓰기(유닉스 초).
    pub mtime: u64,
    pub description: String,
    pub kind: String,
    /// Claude Code 서브에이전트(XITA 하위 작업 탭이 없다 — 누르면 부모 터미널로).
    pub claude: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detail {
    pub description: String,
    pub kind: String,
    pub prompt: String,
    pub working: bool,
    pub done: bool,
    /// 마지막 비어 있지 않은 에이전트 메시지(끝났으면 보고서, 아니면 진행 상황).
    pub report: String,
}

/// XITA 세션·하위 작업 id 형태: 16진 11자 `-` 16진 6자.
pub fn is_session_id(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 18
        && bytes[11] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(i, b)| i == 11 || matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// 화면 글자 속 세션 id 후보(나온 순서, 앞뒤가 영숫자에 붙어 있지 않은 것만).
pub fn session_ids(screen: &str) -> Vec<String> {
    let bytes = screen.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 18 <= bytes.len() {
        let before_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
        let after_ok = i + 18 == bytes.len() || !bytes[i + 18].is_ascii_alphanumeric();
        if before_ok
            && after_ok
            && let Ok(candidate) = std::str::from_utf8(&bytes[i..i + 18])
            && is_session_id(candidate)
        {
            out.push(candidate.to_string());
            i += 18;
            continue;
        }
        i += 1;
    }
    out
}

/// 화면에 보이는 id 가운데 실제 세션 폴더가 있는 마지막 것(`/new` 뒤면 새 세션이 아래에 나온다).
pub fn session_on_screen(screen: &str, sessions_dir: &Path) -> Option<String> {
    session_ids(screen)
        .into_iter()
        .rev()
        .find(|id| sessions_dir.join(id).is_dir())
}

pub fn sessions_dir(home: &str) -> PathBuf {
    Path::new(home).join(".xita/sessions")
}

fn mtime_secs(path: &Path) -> Option<u64> {
    path.metadata()
        .ok()?
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs())
}

/// 로그 끝의 마지막 `"type":"a/b"` 값.
fn last_type(log: &Path) -> Option<String> {
    let mut file = std::fs::File::open(log).ok()?;
    let len = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(TAIL_BYTES)))
        .ok()?;
    let mut tail = Vec::new();
    file.take(TAIL_BYTES).read_to_end(&mut tail).ok()?;
    let text = String::from_utf8_lossy(&tail);
    let key = "\"type\":\"";
    let mut found = None;
    let mut rest = text.as_ref();
    while let Some(at) = rest.find(key) {
        rest = &rest[at + key.len()..];
        let value: String = rest.chars().take_while(|c| *c != '"').collect();
        let (a, b) = value.split_once('/').unwrap_or(("", ""));
        if !a.is_empty()
            && !b.is_empty()
            && a.chars().all(|c| c.is_ascii_lowercase())
            && b.chars().all(|c| c.is_ascii_lowercase() || c == '_')
        {
            found = Some(value);
        }
    }
    found
}

/// (작업 중, 끝남).
fn state(log: &Path, mtime: u64, now: u64) -> (bool, bool) {
    match last_type(log).as_deref() {
        None => (false, false),
        Some(t) if t.starts_with("system/") => (false, false),
        Some("turn/end") => (false, true),
        Some(_) => (now.saturating_sub(mtime) < WORKING_SECS, false),
    }
}

fn read_task(dir: &Path) -> Option<Json> {
    let path = dir.join("task.json");
    if path.metadata().ok()?.len() > TASK_LIMIT {
        return None;
    }
    let task = parse_json(&std::fs::read(path).ok()?).ok()?;
    matches!(task, Json::Object(_)).then_some(task)
}

fn text(value: &Json, key: &str) -> String {
    value
        .get(key)
        .and_then(Json::as_str)
        .unwrap_or_default()
        .to_string()
}

/// 최근 1시간 안에 쓴 하위 작업 전부(세션·자식 폴더 이름이 id 형태인 것만).
pub fn scan(sessions_dir: &Path, now: u64) -> Vec<Subagent> {
    let mut out = Vec::new();
    let Ok(sessions) = std::fs::read_dir(sessions_dir) else {
        return out;
    };
    for session in sessions.flatten() {
        let parent = session.file_name().to_string_lossy().into_owned();
        if !is_session_id(&parent) {
            continue;
        }
        let Ok(children) = std::fs::read_dir(session.path().join("agents")) else {
            continue;
        };
        for child in children.flatten() {
            let id = child.file_name().to_string_lossy().into_owned();
            if !is_session_id(&id) {
                continue;
            }
            let dir = child.path();
            let log = dir.join("session.v1.jsonl");
            let Some(mtime) = mtime_secs(&log) else {
                continue;
            };
            if now.saturating_sub(mtime) >= LISTED_SECS {
                continue;
            }
            let Some(task) = read_task(&dir) else {
                continue;
            };
            let (working, done) = state(&log, mtime, now);
            out.push(Subagent {
                child: id,
                parent: parent.clone(),
                working,
                done,
                mtime,
                description: text(&task, "description"),
                kind: text(&task, "kind"),
                claude: false,
            });
        }
    }
    // 같은 부모 안에서는 최근 것 먼저.
    out.sort_by(|a, b| a.parent.cmp(&b.parent).then(b.mtime.cmp(&a.mtime)));
    out
}

/*
 * Claude Code 서브에이전트 (2026-12-16)
 *
 * 변경 전 정책 - XITA 하위 작업만 읽었다. Claude Code 가 띄운 서브에이전트는 보이지 않았다.
 * 변경 후 정책 - Claude Code 기록(`~/.claude/projects/<작업 폴더 이름>/<세션>/subagents/agent-<id>.jsonl` 과
 *   `.meta.json`)도 읽는다. 그 터미널 작업 폴더의 가장 최근 세션을 부모로 보고, 1시간 안에 쓴 것만 싣는다.
 *   상태: 마지막 줄이 도구 호출 없는 assistant 면 끝남, 아니면 15분 안에 썼을 때 작업 중. 읽기만 한다.
 * 변경 이유 - 다른 에이전트의 서브에이전트도 Agents 섹션에 보여야 한다.
 * 영향 범위 - Agents 섹션의 Claude Code 행 아래. XITA 하위 작업은 그대로.
 */
/// Claude Code 가 작업 폴더별 기록을 두는 폴더(경로의 영숫자 아닌 글자를 `-` 로).
pub fn claude_project_dir(home: &str, cwd: &str) -> PathBuf {
    let name: String = cwd
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    Path::new(home).join(".claude/projects").join(name)
}

/// 그 폴더에서 가장 최근에 쓴 세션 기록(`<세션>.jsonl`)의 세션 id.
pub fn latest_claude_session(project_dir: &Path) -> Option<String> {
    std::fs::read_dir(project_dir)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let stem = path.file_stem()?.to_str()?.to_string();
            (path.extension()? == "jsonl").then_some(())?;
            Some((mtime_secs(&path)?, stem))
        })
        .max()
        .map(|(_, stem)| stem)
}

/// 그 세션의 서브에이전트(최근 1시간, 최근 것 먼저).
pub fn scan_claude(project_dir: &Path, session: &str, now: u64) -> Vec<Subagent> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(project_dir.join(session).join("subagents")) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(id) = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_prefix("agent-"))
            .and_then(|n| n.strip_suffix(".jsonl"))
            .map(str::to_string)
        else {
            continue;
        };
        let Some(mtime) = mtime_secs(&path) else {
            continue;
        };
        if now.saturating_sub(mtime) >= LISTED_SECS {
            continue;
        }
        let meta = std::fs::read(path.with_extension("meta.json"))
            .ok()
            .and_then(|bytes| parse_json(&bytes).ok())
            .unwrap_or(Json::Null);
        let done = claude_finished(&path);
        out.push(Subagent {
            child: format!("claude-{id}"),
            parent: session.to_string(),
            working: !done && now.saturating_sub(mtime) < WORKING_SECS,
            done,
            mtime,
            description: text(&meta, "description"),
            kind: text(&meta, "agentType"),
            claude: true,
        });
    }
    out.sort_by(|a, b| b.mtime.cmp(&a.mtime));
    out
}

/// 기록 마지막 줄이 도구 호출 없는 assistant 응답이면 끝난 것이다.
fn claude_finished(log: &Path) -> bool {
    let Ok(mut file) = std::fs::File::open(log) else {
        return false;
    };
    let len = file.metadata().map_or(0, |m| m.len());
    if file
        .seek(SeekFrom::Start(len.saturating_sub(TAIL_BYTES)))
        .is_err()
    {
        return false;
    }
    let mut tail = Vec::new();
    if file.take(TAIL_BYTES).read_to_end(&mut tail).is_err() {
        return false;
    }
    let Some(last) = tail
        .split(|b| *b == b'\n')
        .rev()
        .find(|line| !line.iter().all(u8::is_ascii_whitespace))
    else {
        return false;
    };
    let Ok(value) = parse_json(last) else {
        return false;
    };
    if value.get("type").and_then(Json::as_str) != Some("assistant") {
        return false;
    }
    match value.get("message").and_then(|m| m.get("content")) {
        Some(Json::Array(parts)) => {
            !parts.is_empty()
                && parts
                    .iter()
                    .all(|p| p.get("type").and_then(Json::as_str) != Some("tool_use"))
        }
        Some(Json::String(text)) => !text.trim().is_empty(),
        _ => false,
    }
}

/// 마지막 비어 있지 않은 `assistant/message` 글.
fn last_report(log: &Path) -> String {
    let Ok(meta) = log.metadata() else {
        return String::new();
    };
    let Ok(mut file) = std::fs::File::open(log) else {
        return String::new();
    };
    let _ = file.seek(SeekFrom::Start(meta.len().saturating_sub(LOG_LIMIT)));
    let mut bytes = Vec::new();
    if file.take(LOG_LIMIT).read_to_end(&mut bytes).is_err() {
        return String::new();
    }
    const NEEDLE: &[u8] = b"\"type\":\"assistant/message\"";
    for line in bytes.split(|b| *b == b'\n').rev() {
        if !line.windows(NEEDLE.len()).any(|w| w == NEEDLE) {
            continue;
        }
        let Ok(value) = parse_json(line) else {
            continue;
        };
        if value.get("type").and_then(Json::as_str) != Some("assistant/message") {
            continue;
        }
        let body = text(&value, "text");
        if !body.trim().is_empty() {
            return body;
        }
    }
    String::new()
}

/// 하위 작업 하나 전부(탭에서 볼 것). 폴더가 없거나 id 형태가 아니면 None.
pub fn read(sessions_dir: &Path, parent: &str, child: &str, now: u64) -> Option<Detail> {
    if !is_session_id(parent) || !is_session_id(child) {
        return None;
    }
    let dir = sessions_dir.join(parent).join("agents").join(child);
    let task = read_task(&dir)?;
    let log = dir.join("session.v1.jsonl");
    let mtime = mtime_secs(&log).unwrap_or(0);
    let (working, done) = state(&log, mtime, now);
    Some(Detail {
        description: text(&task, "description"),
        kind: text(&task, "kind"),
        prompt: text(&task, "prompt"),
        working,
        done,
        report: last_report(&log),
    })
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dir(PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn temp(tag: &str) -> Dir {
        let dir = std::env::temp_dir().join(format!("bl-sub-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }

    const P: &str = "1a242a57e1c-b60d02";
    const C1: &str = "1a242bf8fc1-f7bc02";
    const C2: &str = "1a242bf8fc2-000003";

    fn child(root: &Path, child: &str, task: &str, log: &[&str]) -> PathBuf {
        let dir = root.join(P).join("agents").join(child);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("task.json"), task).unwrap();
        std::fs::write(dir.join("session.v1.jsonl"), log.join("\n")).unwrap();
        dir
    }

    #[test]
    fn ids_on_screen() {
        assert!(is_session_id(P) && !is_session_id("1A242a57e1c-b60d02") && !is_session_id("x"));
        let screen = format!("xita · {P} · opus\nold x{C1} next {C2}");
        assert_eq!(
            session_ids(&screen),
            vec![P.to_string(), C2.to_string()],
            "영숫자에 붙은 것은 뺀다"
        );
        let dir = temp("ids");
        std::fs::create_dir_all(dir.0.join(P)).unwrap();
        assert_eq!(
            session_on_screen(&screen, &dir.0).as_deref(),
            Some(P),
            "폴더가 있는 것만"
        );
    }

    #[test]
    fn scan_and_read_report_states() {
        let dir = temp("scan");
        let task = r#"{"parent":"1a242a57e1c-b60d02","kind":"general","description":"Fix S1","prompt":"do it\nwell"}"#;
        child(
            &dir.0,
            C1,
            task,
            &[
                r#"{"type":"turn/start"}"#,
                r#"{"type":"assistant/message","text":"Result:\nall \"good\""}"#,
                r#"{"type":"assistant/message","text":""}"#,
                r#"{"type":"turn/end"}"#,
            ],
        );
        child(
            &dir.0,
            C2,
            r#"{"description":"Look"}"#,
            &[r#"{"type":"tool/result"}"#],
        );
        // 형태가 아닌 폴더·task 없는 폴더는 건너뛴다.
        std::fs::create_dir_all(dir.0.join(P).join("agents").join("junk")).unwrap();
        let now = now_secs();
        let list = scan(&dir.0, now);
        assert_eq!(list.len(), 2);
        let one = list.iter().find(|s| s.child == C1).unwrap();
        assert!(one.done && !one.working && one.description == "Fix S1" && one.kind == "general");
        let two = list.iter().find(|s| s.child == C2).unwrap();
        assert!(two.working && !two.done);
        let detail = read(&dir.0, P, C1, now).unwrap();
        assert_eq!(detail.prompt, "do it\nwell");
        assert_eq!(
            detail.report, "Result:\nall \"good\"",
            "마지막 비어 있지 않은 메시지"
        );
        // 1시간 넘게 쓰지 않았으면 목록에서 빠지고, 15분 넘었으면 작업 중이 아니다.
        assert!(scan(&dir.0, now + LISTED_SECS + 1).is_empty());
        assert!(!read(&dir.0, P, C2, now + WORKING_SECS + 1).unwrap().working);
        assert!(
            read(&dir.0, "../x", C1, now).is_none()
                && read(&dir.0, P, "1a242bf8fc9-999999", now).is_none()
        );
        assert!(scan(&dir.0.join("missing"), now).is_empty());
    }

    #[test]
    fn claude_code_subagents_under_the_latest_session() {
        let home = temp("claude");
        let home_str = home.0.to_str().unwrap();
        let project = claude_project_dir(home_str, "/Users/me/work.app");
        assert!(project.ends_with(".claude/projects/-Users-me-work-app"));
        let session = "83fcade5-077c-452c-8bf3-7f71a34e0c39";
        let subs = project.join(session).join("subagents");
        std::fs::create_dir_all(&subs).unwrap();
        std::fs::write(project.join(format!("{session}.jsonl")), "{}").unwrap();
        std::fs::write(
            subs.join("agent-a1.meta.json"),
            r#"{"agentType":"scout","description":"Audit ads"}"#,
        )
        .unwrap();
        std::fs::write(
            subs.join("agent-a1.jsonl"),
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use"}]}}"#,
        )
        .unwrap();
        std::fs::write(
            subs.join("agent-a2.jsonl"),
            "{\"type\":\"user\"}\n{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"done\"}]}}\n",
        )
        .unwrap();
        assert_eq!(latest_claude_session(&project).as_deref(), Some(session));
        let now = now_secs();
        let found = scan_claude(&project, session, now);
        assert_eq!(found.len(), 2);
        let a1 = found.iter().find(|s| s.child == "claude-a1").unwrap();
        assert!(a1.claude && a1.working && !a1.done);
        assert_eq!(
            (a1.kind.as_str(), a1.description.as_str()),
            ("scout", "Audit ads")
        );
        assert_eq!(a1.parent, session);
        let a2 = found.iter().find(|s| s.child == "claude-a2").unwrap();
        assert!(
            a2.done && !a2.working,
            "tool-free last assistant message = finished"
        );
        assert!(scan_claude(&project, session, now + LISTED_SECS).is_empty());
    }
}
