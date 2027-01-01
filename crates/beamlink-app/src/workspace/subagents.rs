//! Agents 섹션의 XITA 하위 작업 행과 하위 작업 탭.
//!
//! - XITA 에이전트 행이 있는 동안 5초마다: 그 터미널의 보이는 화면에서 XITA 세션 id(상태 줄)를 찾고
//!   (`~/.xita/sessions/<id>` 가 있는 것만), 하위 작업 폴더를 훑는다(`model::subagents`, 백그라운드).
//! - 하위 작업은 부모 행 바로 아래에 들여 쓴 행으로 보인다. 끝난 것은 마지막 쓰기 5분 뒤, 또는 "목록에서 정리"로
//!   숨긴다(`sidebar.sub_hidden`). 행을 누르면 그 부모 폴더의 탭 줄에 하위 작업 탭 하나(deck `subagent:<부모>:<자식>`).
//! - 하위 작업은 자기 터미널이 없다: 탭의 "상위 에이전트 탭"은 부모 세션 터미널로 간다(컨트롤룸의 열기와 같은 경로).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use beamlink_protocol::Json;
use gpui::Context;

use super::model::agent_processes::{self, ClaudeSession};
use super::model::agents::AgentRow;
use super::model::subagents::{self, DONE_LINGER_SECS, Subagent};
use super::sessions::SessionFeed;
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

/// Claude Code 행(id, 작업 폴더).
fn claude_rows(view: &WorkspaceView) -> Vec<(String, String)> {
    view.agents_now
        .iter()
        .filter(|r| is_claude(r))
        .map(|r| {
            let cwd = view.sessions.get(&r.id).and_then(|s| s.cwd.clone());
            (r.id.clone(), cwd.unwrap_or_default())
        })
        .collect()
}

/// XITA 하위 작업 전부와 `claude` 터미널들(id, 작업 폴더)의 서브에이전트, 그리고 그 터미널마다의 Claude Code 세션.
/// 세션은 `live`(실행 중인 프로세스)로 알고, 거기 없으면 그 폴더에 혼자인 터미널만 폴더의 최근 세션으로 본다.
fn scan_all(
    home: &str,
    claude: &[(String, String)],
    live: &HashMap<String, ClaudeSession>,
    now: u64,
) -> (Vec<Subagent>, HashMap<String, String>) {
    let mut scanned = subagents::scan(&subagents::sessions_dir(home), now);
    let mut sessions: HashMap<String, String> = HashMap::new();
    for (row, cwd) in claude {
        let (project, session) = match live.get(row) {
            Some(live) => (
                subagents::claude_project_dir(home, &live.cwd),
                Some(live.session.clone()),
            ),
            None => {
                let alone = claude.iter().filter(|(_, c)| c == cwd).count() == 1;
                let project = subagents::claude_project_dir(home, cwd);
                let latest = (alone && !cwd.is_empty())
                    .then(|| subagents::latest_claude_session(&project))
                    .flatten();
                (project, latest)
            }
        };
        let Some(session) = session else { continue };
        // 두 터미널이 한 세션을 열었으면 한 번만 읽는다.
        if !sessions.values().any(|known| *known == session) {
            scanned.extend(subagents::scan_claude(&project, &session, now));
        }
        sessions.insert(row.clone(), session);
    }
    (scanned, sessions)
}

/// 사이드바에 보일 하위 작업인가(숨기지 않았고, 끝났으면 5분 안).
pub fn shown(sub: &Subagent, hidden: &std::collections::BTreeSet<String>, now: u64) -> bool {
    !hidden.contains(&sub.child) && !(sub.done && now.saturating_sub(sub.mtime) > DONE_LINGER_SECS)
}

/// 답 하나에 싣는 하위 작업 수와 설명 길이(글자). 답 한도(256 KiB)보다 한참 작게 둔다.
const ANSWER_ROWS: usize = 100;
const ANSWER_TEXT: usize = 200;
/// 답하기 전에 화면 글자를 기다리는 시간.
const SCREENS_WAIT: Duration = Duration::from_secs(3);

/*
 * 폰에 하위 작업 알려 주기
 *
 * 변경 전 정책 - (새 기능) 하위 작업은 이 Mac 의 Agents 섹션에만 보였다.
 * 변경 후 정책 - 폰이 `app.call` 로 `agent.subagents` 를 물으면 그때 기록을 읽어 Agents 섹션과 같은 규칙으로 답한다.
 *   창이 닫혀 있거나 이 Mac 이 잠겨 있어도 답한다. 프롬프트와 보고서는 싣지 않는다.
 * 변경 이유 - 폰의 워크스페이스와 터미널 화면에서도 하위 작업이 보여야 하고, 폰은 이 Mac 앞에 없을 때 쓴다.
 * 영향 범위 - 페어링된 기기가 물을 때의 답만. Agents 섹션과 5초 주기는 그대로다.
 */
/// `{"subagents":[{terminalId,id,description,kind,state}]}`. state: `working`·`done`·`waiting`.
fn subagents_answer(rows: &[(String, Vec<Subagent>)]) -> Json {
    let text = |text: &str| Json::String(text.chars().take(ANSWER_TEXT).collect());
    let list = rows
        .iter()
        .flat_map(|(terminal, subs)| subs.iter().map(move |sub| (terminal, sub)))
        .take(ANSWER_ROWS)
        .map(|(terminal, sub)| {
            let state = if sub.done {
                "done"
            } else if sub.working {
                "working"
            } else {
                "waiting"
            };
            Json::Object(vec![
                ("terminalId".into(), Json::String(terminal.clone())),
                ("id".into(), Json::String(sub.child.clone())),
                ("description".into(), text(&sub.description)),
                ("kind".into(), text(&sub.kind)),
                ("state".into(), Json::String(state.into())),
            ])
        })
        .collect();
    Json::Object(vec![("subagents".into(), Json::Array(list))])
}

/// 에이전트가 도는 터미널 하나.
pub(super) struct AgentTerminal {
    pub id: String,
    pub agent: String,
    pub cwd: Option<String>,
}

/// 터미널마다 마지막으로 알아낸 XITA 세션. 상태 줄이 잠깐 가려져도 하위 작업이 사라지지 않는다.
static XITA_SESSIONS: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());

/// 터미널들의 지금 모습: 세션을 알아내는 근거.
#[derive(Default)]
pub(super) struct Live {
    /// XITA 터미널들의 보이는 화면 글자.
    pub screens: Vec<(String, String)>,
    pub claude: HashMap<String, ClaudeSession>,
    pub xita: HashMap<String, String>,
}

fn ids_of(agents: &[AgentTerminal], name: &str) -> Vec<String> {
    agents
        .iter()
        .filter(|a| a.agent.eq_ignore_ascii_case(name))
        .map(|a| a.id.clone())
        .collect()
}

/// 부른 스레드에서 화면 글자를 기다린다.
pub(super) fn look(home: &str, agents: &[AgentTerminal], feed: &SessionFeed) -> Live {
    let xita = ids_of(agents, "xita");
    let mut live = Live::default();
    if !xita.is_empty() {
        live.screens = read_screens(feed, &xita);
        live.xita = agent_processes::xita_sessions();
    }
    if !ids_of(agents, "claude").is_empty() {
        live.claude = agent_processes::claude_sessions(home);
    }
    live
}

/// 폰의 물음에 지금 기록을 읽어 답한다(백그라운드에서 부른다).
pub(super) fn answer_phone(
    home: &str,
    agents: &[AgentTerminal],
    hidden: &BTreeSet<String>,
    live: Live,
) -> Json {
    let xita = ids_of(agents, "xita");
    // 시작할 때의 세션보다 화면의 세션이 먼저다(`/new` 로 바뀌었을 수 있다).
    let mut sessions = live.xita;
    sessions.retain(|id, _| xita.contains(id));
    {
        let dir = subagents::sessions_dir(home);
        let mut known = XITA_SESSIONS.lock().unwrap_or_else(|e| e.into_inner());
        known.retain(|id, _| xita.contains(id));
        for (id, screen) in live.screens {
            if let Some(session) = subagents::session_on_screen(&screen, &dir) {
                known.insert(id, session);
            }
        }
        sessions.extend(known.clone());
    }
    let claude: Vec<(String, String)> = agents
        .iter()
        .filter(|a| a.agent.eq_ignore_ascii_case("claude"))
        .map(|a| (a.id.clone(), a.cwd.clone().unwrap_or_default()))
        .collect();
    let now = subagents::now_secs();
    let (scanned, claude_sessions) = scan_all(home, &claude, &live.claude, now);
    sessions.extend(claude_sessions);
    let rows: Vec<(String, Vec<Subagent>)> = agents
        .iter()
        .filter_map(|a| {
            let session = sessions.get(&a.id)?;
            let subs = scanned
                .iter()
                .filter(|s| &s.parent == session && shown(s, hidden, now));
            Some((a.id.clone(), subs.cloned().collect()))
        })
        .collect();
    subagents_answer(&rows)
}

/// 터미널들의 보이는 화면 글자(끝내 답이 없는 것은 뺀다). 부른 스레드에서 기다린다.
fn read_screens(feed: &SessionFeed, ids: &[String]) -> Vec<(String, String)> {
    let (done, answers) = std::sync::mpsc::channel();
    for id in ids {
        let (done, key) = (done.clone(), id.clone());
        feed.read_screen(
            id,
            Box::new(move |result| {
                let _ = done.send((key, result));
            }),
        );
    }
    drop(done);
    let until = Instant::now() + SCREENS_WAIT;
    let mut out = Vec::new();
    while let Ok((id, result)) =
        answers.recv_timeout(until.saturating_duration_since(Instant::now()))
    {
        if let Ok(text) = result {
            out.push((id, text));
        }
    }
    out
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
                let mut has_xita = false;
                let go = view
                    .update(cx, |view, cx| {
                        let xita: Vec<String> = view
                            .agents_now
                            .iter()
                            .filter(|r| is_xita(r))
                            .map(|r| r.id.clone())
                            .collect();
                        claude = claude_rows(view);
                        has_xita = !xita.is_empty();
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
                let home = home.clone();
                let ((scanned, claude_sessions), mut sessions) = cx
                    .background_executor()
                    .spawn(async move {
                        let live = match claude.is_empty() {
                            true => HashMap::new(),
                            false => agent_processes::claude_sessions(&home),
                        };
                        let started = match has_xita {
                            true => agent_processes::xita_sessions(),
                            false => HashMap::new(),
                        };
                        let now = subagents::now_secs();
                        (scan_all(&home, &claude, &live, now), started)
                    })
                    .await;
                sessions.extend(found.lock().unwrap_or_else(|e| e.into_inner()).clone());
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

    #[test]
    fn the_phone_gets_each_terminals_subagents_without_their_contents() {
        let sub = |child: &str, working: bool, done: bool| Subagent {
            child: child.into(),
            parent: "p".into(),
            working,
            done,
            mtime: 940,
            description: "가".repeat(300),
            kind: "explore".into(),
            claude: false,
        };
        let rows = vec![
            (
                "w5".to_string(),
                vec![sub("a", true, false), sub("b", false, true)],
            ),
            ("w6".to_string(), Vec::new()),
            ("w7".to_string(), vec![sub("c", false, false)]),
        ];
        let answer = subagents_answer(&rows);
        let Some(Json::Array(list)) = answer.get("subagents") else {
            panic!("no list");
        };
        let field =
            |row: &Json, key: &str| row.get(key).and_then(Json::as_str).unwrap().to_string();
        let seen: Vec<_> = list
            .iter()
            .map(|row| {
                (
                    field(row, "terminalId"),
                    field(row, "id"),
                    field(row, "state"),
                )
            })
            .collect();
        let expected = [
            ("w5", "a", "working"),
            ("w5", "b", "done"),
            ("w7", "c", "waiting"),
        ]
        .map(|(t, i, s)| (t.to_string(), i.to_string(), s.to_string()));
        assert_eq!(seen, expected);
        assert_eq!(field(&list[0], "description").chars().count(), ANSWER_TEXT);

        let many = vec![(
            "w5".to_string(),
            vec![sub("a", true, false); ANSWER_ROWS + 1],
        )];
        let Some(Json::Array(list)) = subagents_answer(&many).get("subagents").cloned() else {
            panic!("no list");
        };
        assert_eq!(list.len(), ANSWER_ROWS);
    }

    #[test]
    fn the_phone_is_answered_from_the_records_without_a_window() {
        let home = std::env::temp_dir().join(format!("bl-sub-phone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let write = |path: String, text: &str| {
            let path = home.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        let (session, child) = ("1a242a57e1c-b60d02", "1a242bf8fc1-f7bc02");
        let dir = format!(".xita/sessions/{session}/agents/{child}");
        write(format!("{dir}/task.json"), r#"{"description":"look"}"#);
        write(format!("{dir}/session.v1.jsonl"), r#"{"type":"tool/call"}"#);
        for (folder, session) in [("-p-one", "s1"), ("-p-two", "s2"), ("-p-two", "s3")] {
            let dir = format!(".claude/projects/{folder}");
            write(format!("{dir}/{session}.jsonl"), "{}");
            write(
                format!("{dir}/{session}/subagents/agent-{session}.jsonl"),
                "{}",
            );
        }
        let terminal = |id: &str, agent: &str, cwd: &str| AgentTerminal {
            id: id.into(),
            agent: agent.into(),
            cwd: Some(cwd.into()),
        };
        let agents = [
            terminal("w1", "xita", "/p/one"),
            terminal("w2", "claude", "/p/one"),
            terminal("w3", "claude", "/p/two"),
            terminal("w4", "claude", "/p/two"),
            terminal("w5", "codex", "/p/one"),
        ];
        let ask = |live: Live, hidden: &[&str]| -> Vec<(String, String)> {
            let hidden = hidden.iter().map(|h| h.to_string()).collect();
            let answer = answer_phone(&home.display().to_string(), &agents, &hidden, live);
            let Some(Json::Array(list)) = answer.get("subagents") else {
                panic!("no list");
            };
            let field = |row: &Json, key: &str| row.get(key).unwrap().as_str().unwrap().to_string();
            list.iter()
                .map(|row| (field(row, "terminalId"), field(row, "id")))
                .collect()
        };
        let rows = |rows: &[(&str, &str)]| -> Vec<(String, String)> {
            rows.iter()
                .map(|(t, c)| (t.to_string(), c.to_string()))
                .collect()
        };
        let screen = |text: &str| Live {
            screens: vec![("w1".into(), text.into())],
            ..Live::default()
        };
        let claude = |session: &str| ClaudeSession {
            session: session.into(),
            cwd: "/p/two".into(),
        };
        // 화면에 없어도 시작할 때의 세션으로 안다.
        let started = Live {
            xita: HashMap::from([("w1".into(), session.into())]),
            ..Live::default()
        };
        // 같은 폴더의 Claude 둘(w3·w4)은 프로세스로 알 수 없으면 뺀다.
        let both = rows(&[("w1", child), ("w2", "claude-s1")]);
        assert_eq!(ask(started, &[]), both);
        assert_eq!(ask(screen("covered"), &[]), both[1..]);
        assert_eq!(ask(screen(&format!("xita {session}")), &[]), both);
        assert_eq!(
            ask(screen("covered"), &[]),
            both,
            "상태 줄이 가려져도 그대로"
        );
        assert_eq!(
            ask(screen("covered"), &[child]),
            both[1..],
            "Mac 에서 정리한 것은 뺀다"
        );
        let known = Live {
            claude: HashMap::from([("w3".into(), claude("s2")), ("w4".into(), claude("s3"))]),
            ..Live::default()
        };
        let apart = [("w3", "claude-s2"), ("w4", "claude-s3")];
        assert_eq!(
            ask(known, &[child])[1..],
            rows(&apart),
            "프로세스로 알면 같은 폴더라도 가른다"
        );
        let _ = std::fs::remove_dir_all(&home);
    }
}
