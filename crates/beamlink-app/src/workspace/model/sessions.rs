//! 런타임 세션 표: gui.sock 의 `terminal.list`
//! + `terminal.statuses` 와 이벤트로 만든 순수 값. 연결·스레드는 `workspace/sessions.rs`.
//!
//! - 목록 항목 필드(런타임 `terminal.list`): terminalId, label, command, restoredWithoutProcess 와 마지막
//!   상태(agent, status, title, cwd, process). `restoring` 이 true 인 동안은 목록에서 빠진 세션을
//!   닫힌 것으로 보지 않는다.
//! - 상태(`agent.status`·`terminal.statuses`): agent·status·title 은 덮고, cwd·process 는 값이 있을 때만.
//! - 표시 이름: 사용자 label(id 와 같으면 무시) > 에이전트 이름 > 실행 중 프로그램 > 셸 제목 >
//!   "Shell".
//! - 상태: working/blocked/idle/done/unknown, 정렬 blocked < working < idle < done < 그 외.

use std::collections::{BTreeMap, HashSet};

use beamlink_protocol::{Json, Uuid};

use super::sidebar::natural_compare;
use super::state::Arrangement;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SessionStatus {
    Blocked,
    Working,
    Idle,
    Done,
    #[default]
    Unknown,
}

impl SessionStatus {
    pub fn parse(value: Option<&str>) -> Self {
        match value {
            Some("blocked") => Self::Blocked,
            Some("working") => Self::Working,
            Some("idle") => Self::Idle,
            Some("done") => Self::Done,
            _ => Self::Unknown,
        }
    }

    /// 영어 라벨 키(띄울 때 지역화). 현행 한국어: 입력 필요/작업 중/완료/대기/shell.
    pub fn label(self) -> &'static str {
        match self {
            Self::Blocked => "Needs Input",
            Self::Working => "Working",
            Self::Done => "Done",
            Self::Idle => "Idle",
            Self::Unknown => "Shell",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Session {
    pub id: String,
    pub label: Option<String>,
    pub command: Option<String>,
    pub cwd: Option<String>,
    pub agent: Option<String>,
    pub status: SessionStatus,
    pub title: Option<String>,
    pub process: Option<String>,
    pub restored_without_process: bool,
}

/// 에이전트 이름.
pub fn agent_name(agent: &str) -> String {
    match agent {
        "claude" => "Claude Code".into(),
        "codex" => "Codex".into(),
        "opencode" => "OpenCode".into(),
        "xal" => "Xal".into(),
        other => {
            let mut chars = other.chars();
            chars
                .next()
                .map(|c| c.to_uppercase().chain(chars).collect())
                .unwrap_or_default()
        }
    }
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|v| !v.is_empty())
}

impl Session {
    /// 표시 이름. None = 기본 "Shell"(띄울 때 지역화).
    pub fn display_name(&self) -> Option<String> {
        if let Some(label) = non_empty(self.label.as_deref()).filter(|l| *l != self.id) {
            return Some(label.to_string());
        }
        if let Some(agent) = non_empty(self.agent.as_deref()) {
            return Some(agent_name(agent));
        }
        non_empty(self.process.as_deref())
            .or_else(|| non_empty(self.title.as_deref()))
            .map(str::to_string)
    }

    /*
     * 탭 이름
     *
     * 변경 전 정책 - 탭은 [`Self::display_name`] 을 썼다: 붙인 이름 → 에이전트 종류 이름("Claude Code" 등) →
     *   프로세스 → 터미널 제목. 에이전트가 돌면 탭마다 종류 이름만 보였다.
     * 변경 후 정책 - 붙인 이름이 먼저인 것은 같고, 에이전트가 돌면 그 에이전트가 정한 터미널 제목을 쓴다(프로세스
     *   이름과 같은 제목은 건너뛴다). 제목이 없으면 지금과 같다.
     * 변경 이유 - 사용자 2026-12-15 "탭 이름을 가능한 경우 에이전트의 타이틀로". 에이전트 목록은 이미 제목을 쓴다.
     * 영향 범위 - 탭 줄·사이드바 탭 행·탭 고르기 목록의 이름. 세션 이름 바꾸기·창 머리줄 등은 그대로.
     */
    pub fn tab_name(&self) -> Option<String> {
        if non_empty(self.label.as_deref()).is_some_and(|l| l != self.id) {
            return self.display_name();
        }
        let agent_title = non_empty(self.agent.as_deref())
            .and(non_empty(self.title.as_deref()))
            .filter(|title| non_empty(self.process.as_deref()) != Some(*title));
        agent_title
            .map(str::to_string)
            .or_else(|| self.display_name())
    }
}

/// 세션 표. `loaded` 는 목록을 한 번이라도 받았는지(받기 전엔 버튼을 숨긴다).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionTable {
    pub sessions: BTreeMap<String, Session>,
    pub restoring: bool,
    pub loaded: bool,
}

fn text(item: &Json, key: &str) -> Option<String> {
    item.get(key).and_then(Json::as_str).map(str::to_string)
}

impl SessionTable {
    /// `terminal.list` 응답을 받는다. 상태 필드가 함께 오면 그것도 덮는다.
    pub fn apply_list(&mut self, list: &Json) {
        let restoring = matches!(list.get("restoring"), Some(Json::Bool(true)));
        let mut next = BTreeMap::new();
        if let Some(Json::Array(items)) = list.get("terminals") {
            for item in items {
                let Some(id) = item.get("terminalId").and_then(Json::as_str) else {
                    continue;
                };
                let mut session = self.sessions.get(id).cloned().unwrap_or(Session {
                    id: id.to_string(),
                    ..Session::default()
                });
                session.label = text(item, "label");
                session.command = text(item, "command");
                session.restored_without_process =
                    matches!(item.get("restoredWithoutProcess"), Some(Json::Bool(true)));
                if let Some(cwd) = text(item, "cwd") {
                    session.cwd = Some(cwd);
                }
                next.insert(id.to_string(), session);
                if item.get("status").is_some() || item.get("agent").is_some() {
                    apply_status_to(item, &mut next);
                }
            }
        }
        // 복원 중에는 목록에서 빠진 세션을 지우지 않는다.
        if restoring {
            for (id, session) in &self.sessions {
                next.entry(id.clone()).or_insert_with(|| session.clone());
            }
        }
        self.sessions = next;
        self.restoring = restoring;
        self.loaded = true;
    }

    /// `agent.status` 하나(또는 `terminal.statuses` 의 항목).
    pub fn apply_status(&mut self, status: &Json) {
        apply_status_to(status, &mut self.sessions);
    }

    /// `terminal.statuses` 응답.
    pub fn apply_statuses(&mut self, statuses: &Json) {
        if let Some(Json::Array(items)) = statuses.get("statuses") {
            for item in items {
                self.apply_status(item);
            }
        }
    }

    /// `terminal.created` 이벤트: 요청 때의 cwd 를 먼저 적어 둔다 — 실제 cwd 는 다음 상태
    /// 갱신에야 오므로, 그 전에도 세션을 폴더에 넣을 수 있게.
    pub fn note_created(&mut self, id: &str, cwd: Option<String>) {
        let session = self
            .sessions
            .entry(id.to_string())
            .or_insert_with(|| Session {
                id: id.to_string(),
                ..Session::default()
            });
        if session.cwd.is_none() {
            session.cwd = cwd;
        }
    }

    pub fn remove(&mut self, id: &str) -> bool {
        self.sessions.remove(id).is_some()
    }

    pub fn get(&self, id: &str) -> Option<&Session> {
        self.sessions.get(id)
    }

    /// 탭에 없는 세션 중 `owner(세션)` 이 `folder` 인 것. `folder` 가 None 이면 폴더가 없는
    /// 세션(기타). 표시 이름 순.
    pub fn background<'a>(
        &'a self,
        folder: Option<&str>,
        shown: &HashSet<String>,
        owner: impl Fn(&Session) -> Option<String>,
        fallback_name: &str,
    ) -> Vec<&'a Session> {
        let mut out: Vec<&Session> = self
            .sessions
            .values()
            .filter(|s| !shown.contains(&s.id))
            .filter(|s| owner(s).as_deref() == folder)
            .collect();
        out.sort_by_key(|s| {
            (
                s.display_name()
                    .unwrap_or_else(|| fallback_name.to_string())
                    .to_lowercase(),
                s.id.clone(),
            )
        });
        out
    }

    /// 자동으로 탭을 줄 세션: 탭에 없고, "탭만 닫기"로 물린 것도 아니고, 이 Mac 이 만든 것도
    /// 아닌 세션. id 자연 정렬. 복원 중이거나 목록을 아직 못 받았으면 없음.
    pub fn adoptable(
        &self,
        shown: &HashSet<String>,
        dismissed: &[String],
        created_here: &HashSet<String>,
    ) -> Vec<String> {
        if self.restoring || !self.loaded {
            return Vec::new();
        }
        let mut out: Vec<String> = self
            .sessions
            .keys()
            .filter(|id| {
                !shown.contains(*id) && !dismissed.contains(id) && !created_here.contains(*id)
            })
            .cloned()
            .collect();
        out.sort_by(|a, b| natural_compare(a, b));
        out
    }
}

/// 닫으면 어느 탭에도 안 남는 터미널 세션: `closing_tabs` 의 탭 전체와 `closing_pane`
/// (탭, 페인)이 빠졌을 때. 편집기·diff 페인은 대상이 아니다. id 자연 정렬.
pub fn orphaned_terminals(
    arrangement: &Arrangement,
    closing_tabs: &[Uuid],
    closing_pane: Option<(Uuid, Uuid)>,
) -> Vec<String> {
    let mut closing: Vec<String> = Vec::new();
    let mut kept: HashSet<String> = HashSet::new();
    for tab in &arrangement.tabs {
        let whole = closing_tabs.contains(&tab.id);
        for (pane, content) in tab.root.leaves() {
            let Some(terminal) = content.terminal_id() else {
                continue;
            };
            if whole || closing_pane == Some((tab.id, pane)) {
                closing.push(terminal.to_string());
            } else {
                kept.insert(terminal.to_string());
            }
        }
    }
    closing.retain(|t| !kept.contains(t));
    closing.sort_by(|a, b| natural_compare(a, b));
    closing.dedup();
    closing
}

/// [`orphaned_terminals`] 의 원격 판: 닫는 탭·페인에만 있던 원격 터미널 (머신, id). 같은 머신의 같은 id 가 다른 탭에
/// 남아 있으면 빼고, 머신이 다르면 다른 세션이다.
pub fn orphaned_remote_terminals(
    arrangement: &Arrangement,
    closing_tabs: &[Uuid],
    closing_pane: Option<(Uuid, Uuid)>,
) -> Vec<(String, String)> {
    let mut closing: Vec<(String, String)> = Vec::new();
    let mut kept: HashSet<(String, String)> = HashSet::new();
    for tab in &arrangement.tabs {
        let whole = closing_tabs.contains(&tab.id);
        for (pane, content) in tab.root.leaves() {
            let Some((machine, terminal)) = content.remote_terminal() else {
                continue;
            };
            let key = (machine.to_string(), terminal.to_string());
            if whole || closing_pane == Some((tab.id, pane)) {
                closing.push(key);
            } else {
                kept.insert(key);
            }
        }
    }
    closing.retain(|t| !kept.contains(t));
    closing.sort();
    closing.dedup();
    closing
}

fn apply_status_to(status: &Json, sessions: &mut BTreeMap<String, Session>) {
    let Some(id) = status.get("terminalId").and_then(Json::as_str) else {
        return;
    };
    let Some(session) = sessions.get_mut(id) else {
        return;
    };
    session.agent = text(status, "agent");
    session.status = SessionStatus::parse(status.get("status").and_then(Json::as_str));
    session.title = text(status, "title");
    if let Some(cwd) = text(status, "cwd") {
        session.cwd = Some(cwd);
    }
    if let Some(process) = text(status, "process") {
        session.process = Some(process);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn j(text: &str) -> Json {
        beamlink_protocol::parse_json(text.as_bytes()).unwrap()
    }

    #[test]
    fn list_then_statuses_build_the_table() {
        let mut table = SessionTable::default();
        table.apply_list(&j(r#"{
            "restoring": false,
            "terminals": [
                {"terminalId": "w1", "label": null, "command": "zsh", "restoredWithoutProcess": false,
                 "agent": "claude", "status": "working", "title": "fix", "cwd": "/r", "process": "node"},
                {"terminalId": "w2", "label": "w2", "restoredWithoutProcess": true}
            ]
        }"#));
        assert!(table.loaded);
        let w1 = table.get("w1").unwrap();
        assert_eq!(w1.status, SessionStatus::Working);
        assert_eq!(w1.cwd.as_deref(), Some("/r"));
        assert_eq!(w1.display_name().as_deref(), Some("Claude Code"));
        // 탭 이름은 에이전트가 정한 제목이 먼저다.
        assert_eq!(w1.tab_name().as_deref(), Some("fix"));
        assert_eq!(table.get("w2").unwrap().tab_name(), None);
        assert!(table.get("w2").unwrap().restored_without_process);
        // label 이 id 와 같으면 무시 → 이름 없음(Shell).
        assert_eq!(table.get("w2").unwrap().display_name(), None);
        // 상태: cwd·process 는 값이 있을 때만 덮는다.
        table.apply_statuses(&j(r#"{"statuses": [
            {"terminalId": "w1", "agent": null, "status": "blocked", "title": "t", "cwd": null, "process": null},
            {"terminalId": "gone", "status": "idle"}
        ]}"#));
        let w1 = table.get("w1").unwrap();
        assert_eq!(w1.status, SessionStatus::Blocked);
        assert_eq!(w1.cwd.as_deref(), Some("/r"));
        assert_eq!(w1.display_name().as_deref(), Some("node"));
        assert!(table.get("gone").is_none());
    }

    #[test]
    fn restoring_keeps_missing_sessions_until_restored() {
        let mut table = SessionTable::default();
        table.apply_list(&j(
            r#"{"terminals": [{"terminalId": "a"}, {"terminalId": "b"}]}"#,
        ));
        table.apply_list(&j(
            r#"{"restoring": true, "terminals": [{"terminalId": "a"}]}"#,
        ));
        assert!(table.get("b").is_some(), "kept while restoring");
        table.apply_list(&j(
            r#"{"restoring": false, "terminals": [{"terminalId": "a"}]}"#,
        ));
        assert!(table.get("b").is_none());
        // 생성 이벤트의 cwd 는 목록이 다시 와도 남고, 이미 있으면 덮지 않는다.
        table.note_created("c", Some("/r".into()));
        table.apply_list(&j(
            r#"{"terminals": [{"terminalId": "a"}, {"terminalId": "c"}]}"#,
        ));
        assert_eq!(table.get("c").unwrap().cwd.as_deref(), Some("/r"));
        table.note_created("c", Some("/other".into()));
        assert_eq!(table.get("c").unwrap().cwd.as_deref(), Some("/r"));
        assert!(table.remove("a") && !table.remove("a"));
    }

    #[test]
    fn display_names_follow_the_priority() {
        let mut s = Session {
            id: "x".into(),
            title: Some("~/r".into()),
            ..Session::default()
        };
        assert_eq!(s.display_name().as_deref(), Some("~/r"));
        s.process = Some("vim".into());
        assert_eq!(s.display_name().as_deref(), Some("vim"));
        s.agent = Some("gemini".into());
        assert_eq!(s.display_name().as_deref(), Some("Gemini"));
        s.label = Some("  build ".into());
        assert_eq!(s.display_name().as_deref(), Some("build"));
        assert_eq!(agent_name("codex"), "Codex");
        assert_eq!(SessionStatus::parse(Some("weird")), SessionStatus::Unknown);
        assert!(SessionStatus::Blocked < SessionStatus::Working);
    }

    #[test]
    fn background_sessions_are_the_folders_tabless_ones_by_name() {
        let mut table = SessionTable::default();
        table.apply_list(&j(r#"{"terminals": [
            {"terminalId": "a", "label": "zeta", "cwd": "/r"},
            {"terminalId": "b", "label": "Alpha", "cwd": "/r/src"},
            {"terminalId": "c", "label": "shown", "cwd": "/r"},
            {"terminalId": "d", "label": "other", "cwd": "/elsewhere"},
            {"terminalId": "e", "label": "loose"}
        ]}"#));
        let shown: HashSet<String> = ["c".to_string()].into();
        let owner = |s: &Session| {
            s.cwd
                .as_deref()
                .filter(|cwd| *cwd == "/r" || cwd.starts_with("/r/"))
                .map(|_| "/r".to_string())
        };
        let ids: Vec<&str> = table
            .background(Some("/r"), &shown, owner, "Shell")
            .iter()
            .map(|s| s.id.as_str())
            .collect();
        assert_eq!(ids, ["b", "a"]);
        let loose: Vec<&str> = table
            .background(None, &shown, owner, "Shell")
            .iter()
            .map(|s| s.id.as_str())
            .collect();
        assert_eq!(
            loose,
            ["e", "d"],
            "no cwd or outside every folder → Other Sessions"
        );
    }

    #[test]
    fn adoption_skips_shown_dismissed_and_own_sessions_and_waits_for_restore() {
        let mut table = SessionTable::default();
        let none = HashSet::new();
        assert!(
            table.adoptable(&none, &[], &none).is_empty(),
            "not loaded yet"
        );
        table.apply_list(&j(r#"{"restoring": true, "terminals": [
            {"terminalId": "w10"}, {"terminalId": "w2"}, {"terminalId": "w3"},
            {"terminalId": "w4"}, {"terminalId": "w1"}
        ]}"#));
        assert!(table.adoptable(&none, &[], &none).is_empty(), "restoring");
        table.restoring = false;
        let shown: HashSet<String> = ["w1".to_string()].into();
        let mine: HashSet<String> = ["w4".to_string()].into();
        assert_eq!(
            table.adoptable(&shown, &["w3".to_string()], &mine),
            ["w2", "w10"],
            "natural order"
        );
    }

    /// 원격 탭 닫기: 그 머신의 같은 세션이 다른 탭에 남아 있으면 끝낼 대상이 아니다. 다른 머신의 같은 id 는 별개.
    #[test]
    fn orphaned_remote_terminals_follow_the_local_rule_per_machine() {
        use super::super::layout::{Node, PaneContent};
        use super::super::state::Tab;
        let id = Uuid::from_u128;
        let remote = |m: &str, t: &str| PaneContent::RemoteTerminal {
            machine: m.into(),
            id: t.into(),
        };
        let arrangement = Arrangement {
            tabs: vec![
                Tab::new(id(1), Node::leaf(id(11), remote("M1", "w1")), None),
                Tab::new(id(2), Node::leaf(id(21), remote("M1", "w1")), None),
                Tab::new(id(3), Node::leaf(id(31), remote("M2", "w1")), None),
                Tab::new(
                    id(4),
                    Node::leaf(id(41), PaneContent::Terminal("w1".into())),
                    None,
                ),
            ],
            ..Arrangement::default()
        };
        assert!(orphaned_remote_terminals(&arrangement, &[id(1)], None).is_empty());
        assert_eq!(
            orphaned_remote_terminals(&arrangement, &[id(1), id(2)], None),
            [("M1".to_string(), "w1".to_string())]
        );
        assert_eq!(
            orphaned_remote_terminals(&arrangement, &[], Some((id(3), id(31)))),
            [("M2".to_string(), "w1".to_string())]
        );
        // 이 Mac 터미널은 원격 대상이 아니다.
        assert!(orphaned_remote_terminals(&arrangement, &[id(4)], None).is_empty());
    }

    #[test]
    fn orphaned_terminals_are_the_ones_no_other_tab_shows() {
        use super::super::layout::{Direction, Node, PaneContent};
        use super::super::state::Tab;
        let id = Uuid::from_u128;
        let term = |s: &str| PaneContent::Terminal(s.into());
        let mut split = Node::leaf(id(11), term("w1"));
        split.split(
            id(11),
            Direction::Right,
            Node::leaf(id(12), term("w2")),
            id(19),
        );
        let tabs = vec![
            Tab::new(id(1), split, None),
            Tab::new(id(2), Node::leaf(id(21), term("w2")), None),
            Tab::new(
                id(3),
                Node::leaf(id(31), PaneContent::Editor { path: "/a".into() }),
                None,
            ),
        ];
        let arrangement = Arrangement {
            tabs,
            ..Arrangement::default()
        };
        // 탭 1을 닫으면 w2 는 탭 2에 남아 w1 만.
        assert_eq!(orphaned_terminals(&arrangement, &[id(1)], None), ["w1"]);
        // 탭 1·2를 닫으면 둘 다. 편집기 탭은 대상 아님.
        assert_eq!(
            orphaned_terminals(&arrangement, &[id(1), id(2), id(3)], None),
            ["w1", "w2"]
        );
        // 탭 2의 페인 하나만 닫으면 w2 는 탭 1에 남는다.
        assert!(orphaned_terminals(&arrangement, &[], Some((id(2), id(21)))).is_empty());
    }
}
