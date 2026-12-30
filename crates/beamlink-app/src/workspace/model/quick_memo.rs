//! 퀵 메모의 순수 값: 임시 메모 파일, 전역 단축키 고르기, 목록 입력 규칙, 옛 스티키
//! 노트 파일 읽기. 화면은 `workspace/quick_memo.rs`.
//!
//! - 임시 메모는 한 장이고 정식 노트(노트 폴더의 Markdown)와 따로 상태 폴더의 `quick-memo.json` 에 둔다.
//!   "노트로 저장"을 눌러야 정식 노트가 된다.
//! - 입력 규칙: 줄 첫머리 `[] `·`[ ] ` → `☐ `([`checkbox_on_input`]), Enter 는 `☐`·`☑`·`-`·`•`·`*`·`1.` 목록을
//!   이어 가고 빈 항목에서는 그 표시를 지워 목록을 끝낸다([`continue_list`]), 상자를 누르면 ☐↔☑([`toggle_box`]).

use beamlink_protocol::{Json, parse_json};

use super::keymap::{self, Keymap};
use super::quick_terminal::{check_shortcut, hot_key};

pub const FILE_NAME: &str = "quick-memo.json";
/// 없앤 스티키 노트의 파일. 노트로 옮긴 뒤 [`LEGACY_DONE_NAME`] 으로 이름을 바꿔 남긴다.
pub const LEGACY_FILE_NAME: &str = "sticky-notes.json";
pub const LEGACY_DONE_NAME: &str = "sticky-notes.migrated.json";
/// 파일 형식 판.
const VERSION: u32 = 1;
/// 입력 뒤 저장까지 기다리는 시간(연달아 치면 마지막 것만 쓴다).
pub const SAVE_DELAY_MS: u64 = 300;
/// 최근 노트 목록에 보이는 수.
pub const RECENT_LIMIT: usize = 12;

/// 전역 단축키 저장 키. 없음 = 기본 키, 빈 문자열 = 지정 안 함.
pub const SHORTCUT_KEY: &str = "workspace.quickMemo.shortcut";
pub const DEFAULT_SHORTCUT: &str = "ctrl-alt-n";

// ── 임시 메모 ────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Draft {
    pub text: String,
    /// 고친 시각(유닉스 ms).
    pub updated_ms: u64,
}

impl Draft {
    /// 객체가 아니거나 `text` 가 없으면 None.
    pub fn from_json(bytes: &[u8]) -> Option<Self> {
        let json = parse_json(bytes).ok()?;
        Some(Self {
            text: json.get("text").and_then(Json::as_str)?.to_string(),
            updated_ms: millis(&json, "updatedAt"),
        })
    }

    pub fn to_json(&self) -> String {
        Json::Object(vec![
            ("version".into(), Json::Number(VERSION.to_string())),
            ("text".into(), Json::String(self.text.clone())),
            (
                "updatedAt".into(),
                Json::Number(self.updated_ms.to_string()),
            ),
        ])
        .to_compact_string()
    }
}

fn millis(json: &Json, key: &str) -> u64 {
    json.get(key)
        .and_then(Json::integer)
        .and_then(|n| u64::try_from(n).ok())
        .unwrap_or(0)
}

// ── 전역 단축키 ──────────────────────────────────────────────────────────

/*
 * 퀵 메모 전역 단축키 고르기
 *
 * 변경 전 정책 - (없음) ⌃⌥N 은 워크스페이스 창 안에서 새 스티키 노트를 만들었다.
 * 변경 후 정책 - 저장값이 없으면 ⌃⌥N. 단, 사용자가 그 키를 워크스페이스 단축키나 퀵 터미널(`terminal`)에 이미 쓰고
 *   있으면 지정하지 않는다. 빈 문자열은 사용자가 지운 것이라 지정 안 함. 읽을 수 없는 값도 지정 안 함.
 * 변경 이유 - 전역 핫키는 이 앱 안에서도 먼저 가로채므로 사용자가 정해 둔 키를 가리면 안 된다.
 * 영향 범위 - 앱 시작 때 퀵 메모 전역 핫키 등록.
 */
pub fn shortcut_from(
    stored: Option<&str>,
    workspace: &Keymap,
    terminal: Option<&str>,
) -> Option<String> {
    match stored {
        Some(key) => keymap::normalize(key).filter(|k| hot_key(k).is_some()),
        None => check_shortcut(DEFAULT_SHORTCUT, workspace)
            .ok()
            .filter(|key| !terminal.is_some_and(|t| keymap::same_key(t, key))),
    }
}

// ── 옛 스티키 노트 ───────────────────────────────────────────────────────

/// 노트로 옮길 스티키 노트 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyNote {
    pub id: String,
    pub title: String,
    pub text: String,
    /// 전용 프로젝트 폴더. None = 어디서나.
    pub project: Option<String>,
    pub created_ms: u64,
}

/*
 * 옛 스티키 노트 읽기
 *
 * 변경 전 정책 - 앱이 `sticky-notes.json` 의 노트를 창 가장자리 리본으로 보였다.
 * 변경 후 정책 - 노트로 옮길 것만 고른다: 제목·본문이 모두 빈 노트와, 만든 뒤 한 번도 고치지 않은 노트(첫 실행 안내
 *   노트)는 뺀다. 제목이 없으면 본문 첫 줄을 제목으로 쓴다. 파일을 못 읽으면 None(부른 쪽이 파일을 그대로 둔다).
 * 변경 이유 - 스티키 노트를 없애도 사용자가 쓴 글은 남아야 하고, 앱이 넣은 안내 글은 노트에 섞이면 안 된다.
 * 영향 범위 - 스티키 노트 파일이 있는 Mac 에서 앱을 처음 켤 때 한 번.
 */
pub fn legacy_notes(bytes: &[u8]) -> Option<Vec<LegacyNote>> {
    let json = parse_json(bytes).ok()?;
    let Json::Object(_) = &json else {
        return None;
    };
    let Some(Json::Array(items)) = json.get("notes") else {
        return Some(Vec::new());
    };
    Some(items.iter().filter_map(legacy_note).collect())
}

fn legacy_note(json: &Json) -> Option<LegacyNote> {
    let text = |key: &str| {
        json.get(key)
            .and_then(Json::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let id = text("id").trim().to_string();
    let body = text("text");
    let (created_ms, updated_ms) = (millis(json, "createdAt"), millis(json, "updatedAt"));
    let title = Some(text("title").trim().to_string())
        .filter(|t| !t.is_empty())
        .or_else(|| {
            body.lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .map(|l| l.chars().take(100).collect())
        })?;
    if id.is_empty() || created_ms == updated_ms {
        return None;
    }
    Some(LegacyNote {
        id,
        title,
        text: body,
        project: Some(text("project")).filter(|p| !p.is_empty()),
        created_ms,
    })
}

// ── 편집 규칙 ────────────────────────────────────────────────────────────

/// 편집 결과: 바뀐 전체 글과 커서(바이트).
pub type Edit = (String, usize);

fn line_start(text: &str, pos: usize) -> usize {
    text[..pos].rfind('\n').map_or(0, |i| i + 1)
}

fn indent_len(line: &str) -> usize {
    line.len() - line.trim_start_matches([' ', '\t']).len()
}

const OPEN_BOX: &str = "☐ ";
const DONE_BOX: &str = "☑ ";

/// 줄 첫머리(들여쓰기 뒤)에서 커서 바로 앞이 `[] `·`[ ] ` 이면 체크 상자 `☐ ` 로 바꾼다.
pub fn checkbox_on_input(text: &str, caret: usize) -> Option<Edit> {
    if caret > text.len() || !text.is_char_boundary(caret) {
        return None;
    }
    let start = line_start(text, caret);
    let line = &text[start..caret];
    let indent = indent_len(line);
    let rest = &line[indent..];
    if rest != "[] " && rest != "[ ] " {
        return None;
    }
    let at = start + indent;
    let mut out = String::with_capacity(text.len() + OPEN_BOX.len());
    out.push_str(&text[..at]);
    out.push_str(OPEN_BOX);
    out.push_str(&text[caret..]);
    Some((out, at + OPEN_BOX.len()))
}

/// 커서 앞 줄의 목록 표시(들여쓰기 포함 길이, 다음 줄에 쓸 표시).
fn list_marker(line: &str) -> Option<(usize, String)> {
    let indent = indent_len(line);
    let rest = &line[indent..];
    for marker in [OPEN_BOX, DONE_BOX, "- ", "• ", "* "] {
        if rest.starts_with(marker) {
            let next = if marker == DONE_BOX { OPEN_BOX } else { marker };
            return Some((indent + marker.len(), next.to_string()));
        }
    }
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if digits > 0 && rest[digits..].starts_with(". ") {
        let n: u64 = rest[..digits].parse().ok()?;
        return Some((indent + digits + 2, format!("{}. ", n.saturating_add(1))));
    }
    None
}

/*
 * Enter 목록 이어 가기
 *
 * 변경 전 정책 - 스티키 노트 본문에서만 쓰였다.
 * 변경 후 정책 - 퀵 메모에서 쓴다. 규칙은 같다: 커서 앞 줄(줄 처음~커서)이 `☐ `·`☑ `·`- `·`• `·`* `·`<숫자>. ` 로
 *   시작하면, 표시 뒤에 글이 있으면 줄을 바꾸고 같은 들여쓰기 + 같은 표시(☑ 는 ☐, 숫자는 +1)를 넣는다. 표시뿐인 빈
 *   항목이면 그 줄의 처음~커서를 지워 목록을 끝낸다(줄은 바꾸지 않는다). 목록이 아니면 None(보통 줄 바꿈).
 * 변경 이유 - 스티키 노트를 없애고 퀵 메모가 그 입력 방식을 이어받는다.
 * 영향 범위 - 퀵 메모에서 수정키 없는 Enter(⇧Enter 는 늘 보통 줄 바꿈).
 */
pub fn continue_list(text: &str, caret: usize) -> Option<Edit> {
    if caret > text.len() || !text.is_char_boundary(caret) {
        return None;
    }
    let start = line_start(text, caret);
    let line = &text[start..caret];
    let (marker_len, next) = list_marker(line)?;
    let indent = &line[..indent_len(line)];
    if line.len() == marker_len {
        let mut out = String::with_capacity(text.len());
        out.push_str(&text[..start]);
        out.push_str(&text[caret..]);
        return Some((out, start));
    }
    let insert = format!("\n{indent}{next}");
    let mut out = String::with_capacity(text.len() + insert.len());
    out.push_str(&text[..caret]);
    out.push_str(&insert);
    out.push_str(&text[caret..]);
    Some((out, caret + insert.len()))
}

/// 커서가 줄 첫 상자(☐·☑) 바로 앞이나 뒤에 있으면(클릭) 그 상자를 뒤집고 커서를 상자+빈칸 뒤로.
pub fn toggle_box(text: &str, caret: usize) -> Option<Edit> {
    if caret > text.len() || !text.is_char_boundary(caret) {
        return None;
    }
    let start = line_start(text, caret);
    let end = text[start..].find('\n').map_or(text.len(), |i| start + i);
    let line = &text[start..end];
    let at = start + indent_len(line);
    let mark = text[at..end].chars().next()?;
    let flipped = match mark {
        '☐' => '☑',
        '☑' => '☐',
        _ => return None,
    };
    let width = mark.len_utf8();
    if caret < at || caret > at + width {
        return None;
    }
    let mut out = String::with_capacity(text.len());
    out.push_str(&text[..at]);
    out.push(flipped);
    out.push_str(&text[at + width..]);
    let after = (at + width + 1).min(out.len());
    let after = if out.is_char_boundary(after) {
        after
    } else {
        at + width
    };
    Some((out, after))
}

#[cfg(test)]
mod tests {
    use super::super::keymap::Shortcut;
    use super::*;

    #[test]
    fn the_draft_round_trips_and_bad_files_are_refused() {
        let draft = Draft {
            text: "첫 줄\n\"둘째\"".into(),
            updated_ms: 1_798_000_000_123,
        };
        assert_eq!(
            Draft::from_json(draft.to_json().as_bytes()),
            Some(draft.clone())
        );
        assert_eq!(Draft::from_json(b"{not json"), None);
        assert_eq!(Draft::from_json(b"{\"version\":1}"), None);
    }

    #[test]
    fn the_global_shortcut_yields_to_keys_the_user_already_chose() {
        let keymap = Keymap::default();
        assert_eq!(
            shortcut_from(None, &keymap, None).as_deref(),
            Some("ctrl-alt-n")
        );
        // 사용자가 지웠으면 기본 키로 돌아오지 않는다.
        assert_eq!(shortcut_from(Some(""), &keymap, None), None);
        assert_eq!(shortcut_from(Some("n"), &keymap, None), None);
        assert_eq!(
            shortcut_from(Some("alt-ctrl-m"), &keymap, None).as_deref(),
            Some("ctrl-alt-m")
        );
        assert_eq!(shortcut_from(None, &keymap, Some("alt-ctrl-n")), None);
        let mut taken = Keymap::default();
        taken.set(Shortcut::NewTab, vec!["ctrl-alt-n".into()]);
        assert_eq!(shortcut_from(None, &taken, None), None);
    }

    #[test]
    fn legacy_notes_keep_what_the_user_wrote_and_skip_the_rest() {
        let file = r#"{"version":1,"initialized":true,"visible":true,"notes":[
            {"id":"n-1","title":"Sticky Notes","text":"guide","project":null,"createdAt":5,"updatedAt":5},
            {"id":"n-2","title":"","text":"\n  할 일\n☐ 하나","project":"/p/app","createdAt":10,"updatedAt":20},
            {"id":"n-3","title":" ","text":"  ","project":null,"createdAt":10,"updatedAt":30},
            {"id":"n-4","title":"제목만","text":"","project":null,"createdAt":11,"updatedAt":31}]}"#;
        let notes = legacy_notes(file.as_bytes()).unwrap();
        let rows: Vec<_> = notes
            .iter()
            .map(|n| (n.id.as_str(), n.title.as_str(), n.project.as_deref()))
            .collect();
        assert_eq!(
            rows,
            [("n-2", "할 일", Some("/p/app")), ("n-4", "제목만", None)]
        );
        assert_eq!(notes[0].text, "\n  할 일\n☐ 하나");
        assert_eq!(legacy_notes(b"{}"), Some(Vec::new()));
        assert_eq!(legacy_notes(b"[]"), None);
        assert_eq!(legacy_notes(b"broken"), None);
    }

    #[test]
    fn enter_continues_lists_and_ends_on_an_empty_item() {
        let text = "☑ 하나";
        assert_eq!(
            continue_list(text, text.len()),
            Some(("☑ 하나\n☐ ".into(), "☑ 하나\n☐ ".len()))
        );
        let text = "☐ 하나\n☐ ";
        assert_eq!(
            continue_list(text, text.len()),
            Some(("☐ 하나\n".into(), "☐ 하나\n".len()))
        );
        assert_eq!(continue_list("  - a", 5), Some(("  - a\n  - ".into(), 10)));
        assert_eq!(continue_list("9. a", 4), Some(("9. a\n10. ".into(), 9)));
        assert_eq!(continue_list("plain", 5), None);
    }

    #[test]
    fn brackets_become_a_box_only_at_the_line_start() {
        assert_eq!(checkbox_on_input("[] ", 3), Some(("☐ ".into(), "☐ ".len())));
        assert_eq!(
            checkbox_on_input("a\n  [ ] b", 8),
            Some(("a\n  ☐ b".into(), "a\n  ☐ ".len()))
        );
        assert_eq!(checkbox_on_input("a [] ", 5), None);
    }

    #[test]
    fn clicking_a_box_ticks_it() {
        assert_eq!(toggle_box("☐ a", 0), Some(("☑ a".into(), "☑ ".len())));
        assert_eq!(
            toggle_box("☑ a", "☑".len()),
            Some(("☐ a".into(), "☐ ".len()))
        );
        assert_eq!(toggle_box("☐ a", "☐ a".len()), None);
        assert_eq!(toggle_box("a", 0), None);
    }
}
