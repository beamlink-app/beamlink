//! 에이전트 컨트롤룸 — 실행 중인 에이전트마다 카드 하나: 터미널 화면 글자, 답장, 승인·거절 키,
//! 중단(Ctrl+C), 탭 열기, 세션 끝내기.
//!
//! - 진입점은 사이드바 Agents 섹션 머리의 단추 하나(사용자 정정 2026-12-05) → Home 프로젝트 탭 줄에 탭 하나
//!   (`PaneContent::Deck { view: "board", root: <홈> }`, 있으면 그리로). 본문은 deck 웹 표면.
//! - 카드 목록은 Agents 섹션과 같은 행(`agents_now`)을 문맥 `agents` 로 싣는다. 화면 글자는 컨트롤룸·노트 탭이 열려
//!   있는 동안만 몇 초마다 `terminal.history {source: visible, format: text}` 로 읽는다(연결 스레드가 저장소에 쓰고,
//!   글자가 바뀌었을 때만 창을 다시 그린다).
//! - 입력은 화면 동작(`deck.agentSend`·`deck.agentKey` 등)으로만 받는다. 대상은 지금 에이전트 행이거나 작성 도우미가
//!   만든 세션이어야 하고, 키는 정해 둔 것(Enter·Esc·Ctrl+C·1~3)만, 글은 제어 문자를 공백으로 바꾼 한 줄만 보낸다.
//! - 작성 도우미도 같은 경로로 노트 페이지 안에서 화면을 보고 답장한다(문맥 `helpers` = 실행 id → 세션·화면).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use beamlink_protocol::Json;
use gpui::{Context, Window};

use super::deck_surfaces::view_base;
use super::model::agents::AgentGroup;
use super::model::layout::PaneContent;
use super::view::WorkspaceView;

/// 저장소를 다시 볼 간격(바뀐 화면이 있으면 그린다).
const LOOK: Duration = Duration::from_secs(1);
/// 화면을 다시 읽는 간격(LOOK 몇 번마다).
const READ_EVERY: u32 = 3;
/// 한 번에 지켜보는 세션 수 상한.
const MAX_WATCH: usize = 24;
/// 카드에 남기는 화면 줄 수.
const SCREEN_LINES: usize = 60;
/// 답장 한 번 길이 상한(바이트).
const MAX_REPLY: usize = 8 * 1024;

/// 세션 하나의 화면 글자(또는 읽기 오류).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Screen {
    pub text: String,
    pub error: Option<String>,
}

#[derive(Debug, Default)]
pub struct Screens {
    pub map: HashMap<String, Screen>,
    /// 화면이 바뀔 때마다 하나씩 는다(창이 본 값과 다르면 다시 그린다).
    pub version: u64,
}

#[derive(Debug, Clone, Default)]
pub struct ScreenStore {
    inner: Arc<Mutex<Screens>>,
    /// 창이 마지막으로 그린 판.
    seen: Arc<Mutex<u64>>,
}

impl ScreenStore {
    fn lock(&self) -> std::sync::MutexGuard<'_, Screens> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn get(&self, id: &str) -> Option<Screen> {
        self.lock().map.get(id).cloned()
    }

    /// 읽은 결과를 넣는다(달라졌을 때만 판을 올린다).
    pub fn put(&self, id: &str, screen: Screen) {
        let mut guard = self.lock();
        if guard.map.get(id) != Some(&screen) {
            guard.map.insert(id.to_string(), screen);
            guard.version += 1;
        }
    }

    /// 지켜보지 않는 세션의 화면을 버린다.
    pub fn retain(&self, keep: &[String]) {
        let mut guard = self.lock();
        let before = guard.map.len();
        guard.map.retain(|id, _| keep.contains(id));
        if guard.map.len() != before {
            guard.version += 1;
        }
    }

    /// 창이 아직 그리지 않은 변경이 있나(있으면 본 것으로 표시한다).
    pub fn take_changed(&self) -> bool {
        let version = self.lock().version;
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        let changed = *seen != version;
        *seen = version;
        changed
    }
}

/// 화면 글자 다듬기: 줄 끝 공백·가로줄(카드 폭에서는 잡음)·연속 빈 줄을 없애고 끝 `SCREEN_LINES` 줄만.
pub fn tidy(text: &str) -> String {
    let is_rule = |line: &str| {
        let chars: Vec<char> = line.chars().filter(|c| !c.is_whitespace()).collect();
        chars.len() >= 6
            && chars.iter().all(|c| {
                matches!(
                    c,
                    '─' | '━' | '═' | '—' | '_' | '│' | '┃' | '╌' | '╍' | '┄' | '┈' | '-'
                )
            })
    };
    let mut lines: Vec<&str> = Vec::new();
    for line in text.lines().map(str::trim_end) {
        if is_rule(line) {
            continue;
        }
        if line.is_empty() && lines.last().is_some_and(|l| l.is_empty()) {
            continue;
        }
        lines.push(line);
    }
    while lines.first().is_some_and(|l| l.is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    let start = lines.len().saturating_sub(SCREEN_LINES);
    lines[start..].join("\n")
}

/// 보낼 수 있는 키 → 바이트.
pub fn key_bytes(key: &str) -> Option<&'static [u8]> {
    Some(match key {
        "enter" => b"\r",
        "escape" => b"\x1b",
        "interrupt" => b"\x03",
        "1" => b"1",
        "2" => b"2",
        "3" => b"3",
        _ => return None,
    })
}

/// 답장 글: 제어 문자(줄바꿈 포함)는 공백으로, 앞뒤 공백을 떼고 길이 상한. 비면 None.
pub fn reply_text(text: &str) -> Option<String> {
    let line: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let mut end = line.len().min(MAX_REPLY);
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    Some(line[..end].to_string())
}

fn group_name(group: AgentGroup) -> &'static str {
    match group {
        AgentGroup::Waiting => "waiting",
        AgentGroup::Working => "working",
        AgentGroup::Idle => "idle",
    }
}

fn screen_json(screen: Option<Screen>) -> (Json, Json) {
    match screen {
        Some(s) => (
            Json::String(s.text),
            s.error.map_or(Json::Null, Json::String),
        ),
        None => (Json::Null, Json::Null),
    }
}

impl WorkspaceView {
    /*
     * 에이전트 컨트롤룸 열기 (사용자 정정 2026-12-05)
     *
     * 변경 전 정책 - (없음) 실행 중 에이전트는 사이드바 Agents 행과 각 터미널 탭에서만 볼 수 있었다.
     * 변경 후 정책 - Agents 섹션 머리 단추로 Home 프로젝트 탭 줄에 컨트롤룸 탭 하나를 연다(있으면 그리로).
     * 변경 이유 - 진입점을 한 곳으로 모으려고 별도 묶음 기능이 아니라 사이드바 구성 안에 둔다.
     * 영향 범위 - 홈 폴더로 전환하고 탭 하나를 더한다(레이아웃 파일에는 남지 않는 일시 탭).
     */
    pub(super) fn open_control_room(&mut self, cx: &mut Context<Self>) {
        let home = super::model::projects::normalize(&self.home, &self.home);
        self.open_manager(&home, "board", cx);
    }

    /// 화면을 지켜볼 세션: 컨트롤룸 탭이 있으면 에이전트 행 전부, 노트 탭이 있으면 작성 도우미 세션.
    fn watched_screens(&self) -> Vec<String> {
        let (mut board, mut notes) = (false, false);
        for tab in &self.arrangement.tabs {
            for (_, content) in tab.root.leaves() {
                if let PaneContent::Deck { view, .. } = content {
                    match view_base(view) {
                        "board" => board = true,
                        "notes" => notes = true,
                        _ => {}
                    }
                }
            }
        }
        let mut ids: Vec<String> = Vec::new();
        if board {
            ids.extend(self.agents_now.iter().map(|r| r.id.clone()));
        }
        if notes {
            ids.extend(
                self.helper_runs()
                    .map(|(_, id)| id.clone())
                    .filter(|id| self.sessions.get(id).is_some()),
            );
        }
        ids.sort();
        ids.dedup();
        ids.truncate(MAX_WATCH);
        ids
    }

    fn read_screens(&self, ids: &[String]) {
        let Some(feed) = self.session_feed.clone().filter(|_| self.runtime_connected) else {
            return;
        };
        for id in ids {
            let store = self.screens.clone();
            let key = id.clone();
            feed.read_screen(
                id,
                Box::new(move |result| {
                    store.put(
                        &key,
                        match result {
                            Ok(text) => Screen {
                                text: tidy(&text),
                                error: None,
                            },
                            Err(error) => Screen {
                                text: String::new(),
                                error: Some(error),
                            },
                        },
                    );
                }),
            );
        }
    }

    /// 지켜볼 세션이 있으면 읽기 주기를 돌린다. 없어지면 주기가 스스로 멈추고 저장된 화면을 버린다.
    pub(super) fn poll_screens(&mut self, cx: &mut Context<Self>) {
        if self.screens_polling || self.watched_screens().is_empty() {
            return;
        }
        self.screens_polling = true;
        cx.spawn(async move |view, cx| {
            let mut round: u32 = 0;
            loop {
                let go = view
                    .update(cx, |view, cx| {
                        let ids = view.watched_screens();
                        view.screens.retain(&ids);
                        if ids.is_empty() {
                            view.screens_polling = false;
                            return false;
                        }
                        if round.is_multiple_of(READ_EVERY) {
                            view.read_screens(&ids);
                        }
                        if view.screens.take_changed() {
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false);
                if !go {
                    break;
                }
                round = round.wrapping_add(1);
                cx.background_executor().timer(LOOK).await;
            }
        })
        .detach();
    }

    /// 작성 도우미 실행 id → 세션 id. 라이브 캔버스가 만든 세션도 꼬리표를 쓰지만 노트의 것이 아니다.
    fn helper_runs(&self) -> impl Iterator<Item = (&String, &String)> {
        self.requests
            .tagged
            .iter()
            .filter(|(tag, _)| !super::live_canvas::is_canvas_tag(tag))
    }

    /// 페이지가 입력을 보낼 수 있는 세션: 지금 에이전트 행이거나 작성 도우미가 만든 세션.
    fn may_drive(&self, id: &str) -> bool {
        self.agents_now.iter().any(|r| r.id == id) || self.helper_runs().any(|(_, t)| t == id)
    }

    /// 컨트롤룸 문맥의 카드 목록.
    pub(super) fn board_context(&self) -> Json {
        let home = &self.home;
        let short = |path: &str| match path.strip_prefix(home.as_str()) {
            Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("~{rest}"),
            _ => path.to_string(),
        };
        Json::Array(
            self.agents_now
                .iter()
                .map(|row| {
                    let (screen, error) = screen_json(self.screens.get(&row.id));
                    let text = |v: &Option<String>| v.clone().map_or(Json::Null, Json::String);
                    Json::Object(vec![
                        ("id".into(), Json::String(row.id.clone())),
                        ("agent".into(), Json::String(row.agent.clone())),
                        ("state".into(), Json::String(group_name(row.group).into())),
                        ("title".into(), Json::String(row.title.clone())),
                        ("project".into(), text(&row.project)),
                        ("branch".into(), text(&row.branch)),
                        (
                            "folder".into(),
                            row.folder
                                .as_deref()
                                .map_or(Json::Null, |f| Json::String(short(f))),
                        ),
                        ("screen".into(), screen),
                        ("error".into(), error),
                    ])
                })
                .collect(),
        )
    }

    /// 노트 문맥의 작성 도우미 세션(실행 id → 세션 id·화면). 끝난 세션은 뺀다.
    pub(super) fn helper_context(&self) -> Json {
        let mut runs: Vec<(&String, &String)> = self
            .helper_runs()
            .filter(|(_, id)| self.sessions.get(id).is_some())
            .collect();
        runs.sort();
        Json::Object(
            runs.into_iter()
                .map(|(run, id)| {
                    let (screen, error) = screen_json(self.screens.get(id));
                    (
                        run.clone(),
                        Json::Object(vec![
                            ("id".into(), Json::String(id.clone())),
                            ("screen".into(), screen),
                            ("error".into(), error),
                        ]),
                    )
                })
                .collect(),
        )
    }

    /*
     * 컨트롤룸·작성 도우미의 세션 입력
     *
     * 변경 전 정책 - (없음) 페이지는 세션에 아무것도 보낼 수 없었다.
     * 변경 후 정책 - 화면 동작으로 받은 답장·키를 그 세션에 쓴다. 대상은 지금 에이전트 행이거나 작성 도우미 세션만,
     *   키는 Enter·Esc·Ctrl+C·1~3 만, 답장은 제어 문자를 공백으로 바꾼 한 줄(8 KiB)만. Enter 를 붙이면 글을 쓴 뒤
     *   잠시 두고 Enter 를 따로 보낸다(한 번에 오면 붙여넣기로 읽는 에이전트가 있다). 끝내기는 에이전트 행만, 늘 묻는다.
     * 변경 이유 - 페이지가 임의 세션·임의 바이트를 넣지 못하게 앱이 거른다.
     * 영향 범위 - 컨트롤룸 카드의 답장·승인/거절·숫자·중단·열기·끝내기·새로고침, 노트 작성 도우미의 답장.
     */
    pub(super) fn apply_agent_action(
        &mut self,
        verb: &str,
        args: &Json,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = args.get("id").and_then(Json::as_str).map(str::to_string) else {
            return;
        };
        if !self.may_drive(&id) {
            return;
        }
        let Some(feed) = self.session_feed.clone() else {
            return;
        };
        match verb {
            "deck.agentSend" => {
                let Some(text) = args.get("text").and_then(Json::as_str).and_then(reply_text)
                else {
                    return;
                };
                feed.write(&id, text.as_bytes());
                if matches!(args.get("enter"), Some(Json::Bool(true))) {
                    let feed = feed.clone();
                    let key = id.clone();
                    cx.spawn(async move |_, cx| {
                        cx.background_executor()
                            .timer(Duration::from_millis(150))
                            .await;
                        feed.write(&key, b"\r");
                    })
                    .detach();
                }
                self.read_soon(id, cx);
            }
            "deck.agentKey" => {
                if let Some(bytes) = args.get("key").and_then(Json::as_str).and_then(key_bytes) {
                    feed.write(&id, bytes);
                    self.read_soon(id, cx);
                }
            }
            "deck.agentRefresh" => self.read_screens(&[id]),
            "deck.agentOpen" => self.focus_agent(&id, cx),
            // 끝내기는 에이전트 행만(작성 도우미는 노트의 "대화 끝내기"로), 늘 묻는다.
            "deck.agentEnd" if self.agents_now.iter().any(|r| r.id == id) => {
                let name = self
                    .agents_now
                    .iter()
                    .find(|r| r.id == id)
                    .map_or_else(|| id.clone(), |r| r.title.clone());
                self.confirm_end_terminal(id, &name, window, cx);
            }
            _ => {}
        }
    }

    /// 입력 뒤 화면을 조금 있다 다시 읽는다(에이전트가 그리는 시간).
    fn read_soon(&self, id: String, cx: &mut Context<Self>) {
        cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            let _ = view.update(cx, |view, _| view.read_screens(&[id]));
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tidy_drops_rules_blank_runs_and_keeps_the_tail() {
        let text = "\n\nhello   \n──────────\n\n\n\nworld\n -- -- -- \n\n";
        assert_eq!(tidy(text), "hello\n\nworld");
        let many: String = (0..100).map(|n| format!("line {n}\n")).collect();
        let kept = tidy(&many);
        assert_eq!(kept.lines().count(), SCREEN_LINES);
        assert!(kept.ends_with("line 99"));
        assert_eq!(tidy("a - b"), "a - b", "짧은 대시는 가로줄이 아니다");
    }

    #[test]
    fn keys_and_replies_are_filtered() {
        assert_eq!(key_bytes("enter"), Some(&b"\r"[..]));
        assert_eq!(key_bytes("interrupt"), Some(&b"\x03"[..]));
        assert!(
            key_bytes("4").is_none() && key_bytes("ctrl+d").is_none() && key_bytes("").is_none()
        );
        assert_eq!(
            reply_text("  hi\nthere\x1b[2J ").as_deref(),
            Some("hi there [2J")
        );
        assert!(reply_text(" \n\t ").is_none());
        assert!(reply_text(&"가".repeat(5000)).unwrap().len() <= MAX_REPLY);
    }

    #[test]
    fn store_counts_changes_once() {
        let store = ScreenStore::default();
        assert!(!store.take_changed());
        store.put(
            "a",
            Screen {
                text: "x".into(),
                error: None,
            },
        );
        store.put(
            "a",
            Screen {
                text: "x".into(),
                error: None,
            },
        );
        assert!(store.take_changed());
        assert!(!store.take_changed(), "같은 화면은 판을 올리지 않는다");
        store.retain(&["b".into()]);
        assert!(store.take_changed() && store.get("a").is_none());
    }
}
