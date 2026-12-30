//! Agents 섹션의 XITA 하위 작업 행과 하위 작업 탭.
//!
//! - XITA 에이전트 행이 있는 동안 5초마다: 그 터미널의 보이는 화면에서 XITA 세션 id(상태 줄)를 찾고
//!   (`~/.xita/sessions/<id>` 가 있는 것만), 하위 작업 폴더를 훑는다(`model::subagents`, 백그라운드).
//! - 하위 작업은 부모 행 바로 아래에 들여 쓴 행으로 보인다. 끝난 것은 마지막 쓰기 5분 뒤, 또는 "목록에서 정리"로
//!   숨긴다(`sidebar.sub_hidden`). 행을 누르면 그 부모 폴더의 탭 줄에 하위 작업 탭 하나(deck `subagent:<부모>:<자식>`).
//! - 하위 작업은 자기 터미널이 없다: 탭의 "상위 에이전트 탭"은 부모 세션 터미널로 간다(컨트롤룸의 열기와 같은 경로).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use beamlink_protocol::Json;
use gpui::Context;

use super::model::agents::AgentRow;
use super::model::subagents::{self, DONE_LINGER_SECS, Subagent};
use super::view::WorkspaceView;

/// 다시 읽는 간격.
const EVERY: Duration = Duration::from_secs(5);

/// 하위 작업 탭 화면 이름.
pub fn subagent_view(parent: &str, child: &str) -> String {
    format!("subagent:{parent}:{child}")
}

/// 하위 작업 탭 화면 이름이면 (부모, 자식).
pub fn subagent_of_view(view: &str) -> Option<(&str, &str)> {
    let mut parts = view.strip_prefix("subagent:")?.split(':');
    let (parent, child) = (parts.next()?, parts.next()?);
    (parts.next().is_none() && subagents::is_session_id(parent) && subagents::is_session_id(child))
        .then_some((parent, child))
}

fn is_xita(row: &AgentRow) -> bool {
    row.agent.eq_ignore_ascii_case("xita")
}

fn is_claude(row: &AgentRow) -> bool {
    row.agent.eq_ignore_ascii_case("claude")
}

/// Claude Code 행(id, 작업 폴더). 같은 폴더에 Claude 터미널이 둘 이상이면 어느 쪽 세션인지 알 수 없어 뺀다.
fn claude_rows(view: &WorkspaceView) -> Vec<(String, String)> {
    let rows: Vec<(String, String)> = view
        .agents_now
        .iter()
        .filter(|r| is_claude(r))
        .filter_map(|r| Some((r.id.clone(), view.sessions.get(&r.id)?.cwd.clone()?)))
        .collect();
    rows.iter()
        .filter(|(_, cwd)| rows.iter().filter(|(_, c)| c == cwd).count() == 1)
        .cloned()
        .collect()
}

/// 사이드바에 보일 하위 작업인가(숨기지 않았고, 끝났으면 5분 안).
pub fn shown(sub: &Subagent, hidden: &std::collections::BTreeSet<String>, now: u64) -> bool {
    !hidden.contains(&sub.child) && !(sub.done && now.saturating_sub(sub.mtime) > DONE_LINGER_SECS)
}

impl WorkspaceView {
    /*
     * XITA 하위 작업 읽기
     *
     * 변경 전 정책 - (없음) XITA 가 띄운 하위 작업은 자기 터미널이 없어 Agents 섹션에 보이지 않았다.
     * 변경 후 정책 - XITA 에이전트 행이 있는 동안 5초마다 그 화면의 세션 id 와 하위 작업 폴더를 읽어 부모 행 아래에
     *   싣는다. XITA 행이 없어지면 주기가 멈추고 목록을 비운다. 목록에서 사라진 숨김 id 는 거둔다.
     * 변경 이유 - 하위 작업 행·하위 작업 탭을 Agents 섹션 한 곳에서 연다.
     * 영향 범위 - Agents 섹션 행, `workspace-sidebar.json` 의 subHidden. ~/.xita 는 읽기만 한다.
     */
    pub(super) fn poll_subagents(&mut self, cx: &mut Context<Self>) {
        // Claude Code 행도 하위 작업을 읽는다(model::subagents::scan_claude, 2026-12-16).
        if self.subagents_polling || !self.agents_now.iter().any(|r| is_xita(r) || is_claude(r)) {
            return;
        }
        self.subagents_polling = true;
        let found: Arc<Mutex<HashMap<String, String>>> = Arc::default();
        let sessions_dir = subagents::sessions_dir(&self.home);
        let home = self.home.clone();
        cx.spawn(async move |view, cx| {
            loop {
                let mut claude: Vec<(String, String)> = Vec::new();
                let go = view
                    .update(cx, |view, cx| {
                        let xita: Vec<String> = view
                            .agents_now
                            .iter()
                            .filter(|r| is_xita(r))
                            .map(|r| r.id.clone())
                            .collect();
                        claude = claude_rows(view);
                        if xita.is_empty() && claude.is_empty() {
                            view.subagents_polling = false;
                            if !view.subagents.is_empty() || !view.xita_sessions.is_empty() {
                                view.subagents.clear();
                                view.xita_sessions.clear();
                                cx.notify();
                            }
                            return false;
                        }
                        found
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .retain(|id, _| xita.contains(id));
                        if let Some(feed) =
                            view.session_feed.clone().filter(|_| view.runtime_connected)
                        {
                            for id in xita {
                                let found = found.clone();
                                let dir = sessions_dir.clone();
                                let key = id.clone();
                                feed.read_screen(
                                    &id,
                                    Box::new(move |result| {
                                        let Ok(text) = result else { return };
                                        if let Some(session) =
                                            subagents::session_on_screen(&text, &dir)
                                        {
                                            found
                                                .lock()
                                                .unwrap_or_else(|e| e.into_inner())
                                                .insert(key, session);
                                        }
                                    }),
                                );
                            }
                        }
                        true
                    })
                    .unwrap_or(false);
                if !go {
                    break;
                }
                let dir = sessions_dir.clone();
                let home = home.clone();
                let (scanned, claude_sessions) = cx
                    .background_executor()
                    .spawn(async move {
                        let now = subagents::now_secs();
                        let mut scanned = subagents::scan(&dir, now);
                        let mut sessions = HashMap::new();
                        for (row, cwd) in claude {
                            let project = subagents::claude_project_dir(&home, &cwd);
                            if let Some(session) = subagents::latest_claude_session(&project) {
                                scanned.extend(subagents::scan_claude(&project, &session, now));
                                sessions.insert(row, session);
                            }
                        }
                        (scanned, sessions)
                    })
                    .await;
                let mut sessions = found.lock().unwrap_or_else(|e| e.into_inner()).clone();
                sessions.extend(claude_sessions);
                let alive = view
                    .update(cx, |view, cx| {
                        let before = view.sidebar.sub_hidden.len();
                        view.sidebar
                            .sub_hidden
                            .retain(|id| scanned.iter().any(|s| &s.child == id));
                        if view.sidebar.sub_hidden.len() != before {
                            view.save_sidebar();
                        }
                        if view.subagents != scanned || view.xita_sessions != sessions {
                            view.subagents = scanned;
                            view.xita_sessions = sessions;
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
                cx.background_executor().timer(EVERY).await;
            }
        })
        .detach();
    }

    /// 이 에이전트 행 아래에 보일 하위 작업(최근 것 먼저).
    pub(super) fn subagents_of(&self, row: &AgentRow) -> Vec<Subagent> {
        let Some(session) = self.xita_sessions.get(&row.id) else {
            return Vec::new();
        };
        let now = subagents::now_secs();
        self.subagents
            .iter()
            .filter(|s| &s.parent == session && shown(s, &self.sidebar.sub_hidden, now))
            .cloned()
            .collect()
    }

    /// 하위 작업 행 누르기: 부모 행의 폴더(없으면 홈) 탭 줄에 그 하위 작업 탭(있으면 그리로).
    /// Claude Code 서브에이전트는 하위 작업 탭이 없어 부모 터미널로 간다.
    pub(super) fn open_subagent(
        &mut self,
        parent_row: &str,
        sub: &Subagent,
        cx: &mut Context<Self>,
    ) {
        if sub.claude {
            self.focus_agent(parent_row, cx);
            return;
        }
        let folder = self
            .agents_now
            .iter()
            .find(|r| r.id == parent_row)
            .and_then(|r| r.folder.clone())
            .unwrap_or_else(|| super::model::projects::normalize(&self.home, &self.home));
        self.set_active_folder(Some(folder.clone()), cx);
        self.open_deck_at(&subagent_view(&sub.parent, &sub.child), folder, cx);
    }

    /// "목록에서 정리": 이 하위 작업 행을 숨긴다(기록은 그대로).
    pub(super) fn hide_subagent(&mut self, child: &str, cx: &mut Context<Self>) {
        if self.sidebar.sub_hidden.insert(child.to_string()) {
            self.save_sidebar();
            cx.notify();
        }
    }

    /// 하위 작업 탭 문맥: 부모·자식 id 와 부모 세션이 도는 터미널(있으면).
    pub(super) fn subagent_context(&self, view: &str) -> Json {
        let Some((parent, child)) = subagent_of_view(view) else {
            return Json::Null;
        };
        let terminal = self
            .xita_sessions
            .iter()
            .find(|(_, s)| s.as_str() == parent)
            .map_or(Json::Null, |(id, _)| Json::String(id.clone()));
        Json::Object(vec![
            ("parent".into(), Json::String(parent.to_string())),
            ("child".into(), Json::String(child.to_string())),
            ("parentTerminal".into(), terminal),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn views_and_visibility() {
        let p = "1a242a57e1c-b60d02";
        let c = "1a242bf8fc1-f7bc02";
        let view = subagent_view(p, c);
        assert_eq!(subagent_of_view(&view), Some((p, c)));
        assert_eq!(super::super::deck_surfaces::view_base(&view), "subagent");
        assert!(subagent_of_view("subagent:../x:y").is_none());
        assert!(subagent_of_view(&format!("{view}:extra")).is_none());
        let sub = Subagent {
            child: c.into(),
            parent: p.into(),
            working: false,
            done: true,
            mtime: 1000,
            description: "d".into(),
            kind: String::new(),
            claude: false,
        };
        let mut hidden = std::collections::BTreeSet::new();
        assert!(shown(&sub, &hidden, 1000 + DONE_LINGER_SECS));
        assert!(
            !shown(&sub, &hidden, 1001 + DONE_LINGER_SECS),
            "끝나고 5분 지나면 거둔다"
        );
        let running = Subagent {
            done: false,
            ..sub.clone()
        };
        assert!(shown(&running, &hidden, 99_999));
        hidden.insert(c.into());
        assert!(!shown(&running, &hidden, 1000));
    }
}
