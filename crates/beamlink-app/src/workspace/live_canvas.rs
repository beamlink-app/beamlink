//! 라이브 캔버스 — 실행 중인 웹 화면에서 요소를 골라 그 자리에서 에이전트에게 시키는 탭.
//!
//! 흐름: 탭을 열면 폴더에서 이미 도는 개발 서버를 찾는다 → 없으면 웹 프로젝트의 개발 서버를 뒤쪽 터미널 탭에서 켜고
//! (로그가 그대로 보이고, 탭을 닫으면 꺼진다) 포트가 열리면 띄운다 → 요소를 고르고 쓴 글이 요소 설명·스크린샷과 함께
//! 같은 폴더의 에이전트 세션에 들어간다.
//!
//! - 탭은 관리 탭과 같은 일시 탭이다(`PaneContent::Deck { view: "canvas", root }`, 폴더당 하나, 레이아웃 파일에 남지
//!   않는다). 위쪽 도구 줄은 gpui, 페이지는 `ext::surface` 의 개발 페이지 표면.
//! - 보낼 곳: 고른 세션 → 이 캔버스가 띄운 에이전트 → 폴더 안의 첫 에이전트 → 없으면 새로 띄운다. 이슈 위임과 달리
//!   워크트리를 만들지 않는다 — 고친 것이 보고 있는 화면에 나와야 한다.
//! - 에이전트가 승인을 기다리는 중이면 보내지 않는다. 뒤따르는 Enter 가 승인으로 먹힌다.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use beamlink_protocol::{Json, Uuid};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, Entity, Focusable as _, Hsla, InteractiveElement as _,
    IntoElement, ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    Window, div, px,
};

use super::context_menu::MenuBuilder;
use super::deck_surfaces::deck_key;
use super::model::agents::{AgentGroup, AgentRow};
use super::model::dev_server::{self, Server, WebProject};
use super::model::layout::Direction;
use super::model::sessions::agent_name;
use super::project_sidebar::text_tip;
use super::session_requests::Placement;
use super::style::colors::UiColors;
use super::style::metrics::{Sizes, base};
use super::view::{WorkspaceView, glyph};
use crate::ext::canvas;
use crate::l10n::{tr, trf};
use crate::text_field::{TextField, TextFieldEvent};

/// 관리 탭 종류 이름.
pub const VIEW: &str = "canvas";

/// 이 시간이 지나도 포트가 안 열리면 로그를 보라고 알린다(찾기는 계속한다).
const SLOW_START: Duration = Duration::from_secs(45);
/// 서버를 켠 뒤·그냥 기다릴 때 다시 찾는 간격.
const LOOK_STARTING: Duration = Duration::from_secs(1);
const LOOK_IDLE: Duration = Duration::from_secs(3);
/// 막 띄운 에이전트가 자기를 알릴 때까지 기다려 주는 시간.
const AGENT_START: Duration = Duration::from_secs(30);
/// 글을 넣은 뒤 Enter 까지(긴 글을 붙여넣기로 읽는 에이전트가 다 받을 시간).
const BEFORE_ENTER: Duration = Duration::from_millis(400);

fn server_tag(pane: Uuid) -> String {
    format!("canvas:server:{pane}")
}

fn agent_tag(pane: Uuid) -> String {
    format!("canvas:agent:{pane}")
}

/// 라이브 캔버스가 만든 세션의 꼬리표인가(노트 작성 도우미의 실행 id 와 구분).
pub fn is_canvas_tag(tag: &str) -> bool {
    tag.starts_with("canvas:")
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Phase {
    /// 처음 찾는 중.
    Looking,
    /// 켤 프로젝트나 띄울 서버를 고르는 중(뒤에서 계속 찾는다).
    Choose,
    /// 개발 서버를 켜고 포트를 기다리는 중.
    Starting(Instant),
    /// 페이지를 띄움.
    Open,
}

/// 글을 받을 곳.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    Session(String),
    /// 새로 띄울 에이전트 id.
    New(String),
}

pub struct Canvas {
    root: String,
    address: Entity<TextField>,
    phase: Phase,
    projects: Vec<WebProject>,
    servers: Vec<Server>,
    /// 이 Mac 에 설치된 에이전트(id, 이름).
    agents: Vec<(String, String)>,
    /// 켠 개발 서버의 폴더.
    run_dir: Option<PathBuf>,
    /// 방금 끈 서버의 포트 — 아직 닫히는 중일 때 다시 띄우지 않는다.
    stopped: Option<u16>,
    /// 열라고 한 주소와 지금 페이지 주소.
    url: String,
    page: String,
    load: u64,
    command: (&'static str, u64),
    loading: bool,
    error: Option<String>,
    selecting: bool,
    target: Option<Target>,
    /// 에이전트를 새로 띄운 때.
    agent_started: Option<Instant>,
    /// 찾기 순번(새로 찾기 시작하면 앞선 것은 멈춘다).
    look: u64,
}

/// 뒤에서 찾아 온 것.
struct Found {
    /// 첫 번째 찾기에서만.
    setup: Option<Setup>,
    servers: Vec<Server>,
}

struct Setup {
    projects: Vec<WebProject>,
    /// 설치된 에이전트(id, 이름).
    agents: Vec<(String, String)>,
}

fn port_of(url: &str) -> Option<u16> {
    let rest = url.split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next()?;
    authority.rsplit_once(':')?.1.parse().ok()
}

/// 폴더 안의 에이전트인가(폴더 자신 포함).
fn inside(folder: Option<&str>, root: &str) -> bool {
    folder.is_some_and(|f| {
        f.strip_prefix(root)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    })
}

impl WorkspaceView {
    /// 폴더(프로젝트·워크트리)의 라이브 캔버스를 연다(있으면 그 탭으로).
    pub(super) fn open_canvas(
        &mut self,
        folder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.open_manager(folder, VIEW, cx);
        if self.canvases.contains_key(&pane) {
            return;
        }
        let address = cx.new(|cx| TextField::new(tr("Address or port"), window, cx));
        cx.subscribe(&address, move |view, field, event: &TextFieldEvent, cx| {
            if *event != TextFieldEvent::Submitted {
                return;
            }
            match canvas::normalize_address(field.read(cx).text()) {
                Some(url) => view.open_canvas_url(pane, url, cx),
                None => {
                    view.show_notice(tr("Enter a localhost address or a port number."), None, cx)
                }
            }
        })
        .detach();
        self.canvases.insert(
            pane,
            Canvas {
                root: folder.trim_end_matches('/').to_string(),
                address,
                phase: Phase::Looking,
                projects: Vec::new(),
                servers: Vec::new(),
                agents: Vec::new(),
                run_dir: None,
                stopped: None,
                url: String::new(),
                page: String::new(),
                load: 0,
                command: ("", 0),
                loading: false,
                error: None,
                selecting: false,
                target: None,
                agent_started: None,
                look: 0,
            },
        );
        self.look_for_server(pane, true, cx);
    }

    /// 사라진 페인의 상태를 버린다. 켠 개발 서버는 자기 터미널 탭에서 계속 돈다.
    pub(super) fn prune_canvases(&mut self) {
        if self.canvases.is_empty() {
            return;
        }
        let live: std::collections::HashSet<Uuid> = self
            .arrangement
            .tabs
            .iter()
            .flat_map(|t| t.root.leaves())
            .map(|(pane, _)| pane)
            .collect();
        self.canvases.retain(|pane, _| live.contains(pane));
    }

    /// 페이지를 띄울 때까지 되풀이해 찾는다. `setup` 이면 프로젝트와 에이전트도 함께.
    fn look_for_server(&mut self, pane: Uuid, setup: bool, cx: &mut Context<Self>) {
        let Some(canvas) = self.canvases.get_mut(&pane) else {
            return;
        };
        canvas.look += 1;
        let look = canvas.look;
        let root = PathBuf::from(&canvas.root);
        cx.spawn(async move |view, cx| {
            let mut setup = setup;
            loop {
                let (at, first) = (root.clone(), std::mem::take(&mut setup));
                let found = cx
                    .background_executor()
                    .spawn(async move {
                        Found {
                            setup: first.then(|| Setup {
                                projects: dev_server::web_projects(&at),
                                agents: crate::ext::delegate_api::installed(),
                            }),
                            servers: dev_server::servers(&at),
                        }
                    })
                    .await;
                let wait = view.update(cx, |view, cx| view.canvas_looked(pane, look, found, cx));
                let Ok(Some(wait)) = wait else { break };
                cx.background_executor().timer(wait).await;
            }
        })
        .detach();
    }

    /// 찾은 결과를 반영한다. 더 찾아야 하면 다음까지의 시간.
    fn canvas_looked(
        &mut self,
        pane: Uuid,
        look: u64,
        found: Found,
        cx: &mut Context<Self>,
    ) -> Option<Duration> {
        let server_gone = self.canvas_server_failed(pane);
        let canvas = self.canvases.get_mut(&pane).filter(|c| c.look == look)?;
        // 탭을 막 열었을 때만 — 사용자가 끈 서버를 다시 켜지 않는다.
        let opening = canvas.phase == Phase::Looking;
        if let Some(setup) = found.setup {
            canvas.projects = setup.projects;
            canvas.agents = setup.agents;
        }
        let mut servers = found.servers;
        if let Some(port) = canvas.stopped {
            if servers.iter().any(|s| s.port == port) {
                servers.retain(|s| s.port != port);
            } else {
                canvas.stopped = None;
            }
        }
        if let (Phase::Starting(_), Some(dir)) = (canvas.phase, &canvas.run_dir) {
            // 다른 폴더의 서버를 방금 켠 것으로 잘못 띄우지 않는다.
            let dir = dir.canonicalize().unwrap_or_else(|_| dir.clone());
            servers.retain(|s| s.dir.starts_with(&dir));
        }
        if canvas.phase == Phase::Open {
            return None;
        }
        let ready = dev_server::obvious(&servers).map(Server::url);
        canvas.servers = servers;
        if let Some(url) = ready {
            self.open_canvas_url(pane, url, cx);
            return None;
        }
        match canvas.phase {
            Phase::Starting(_) if server_gone => canvas.phase = Phase::Choose,
            Phase::Looking => canvas.phase = Phase::Choose,
            _ => {}
        }
        cx.notify();
        // 켤 것이 하나뿐이고 바로 켤 수 있으면 묻지 않는다.
        if opening && canvas.servers.is_empty() {
            let only = match canvas.projects.as_slice() {
                [only] if !only.needs_install => Some(only.clone()),
                _ => None,
            };
            if let Some(project) = only {
                self.start_canvas_server(pane, project, cx);
                return None;
            }
        }
        Some(match self.canvases.get(&pane)?.phase {
            Phase::Starting(_) => LOOK_STARTING,
            _ => LOOK_IDLE,
        })
    }

    /// 켠 개발 서버의 터미널(아직 살아 있을 때).
    fn canvas_server(&self, pane: Uuid) -> Option<&String> {
        self.requests
            .tagged
            .get(&server_tag(pane))
            .filter(|id| self.session_alive(id))
    }

    fn session_alive(&self, id: &str) -> bool {
        self.sessions.get(id).is_some() || self.requests.not_listed_yet.contains(id)
    }

    /// 켜려던 서버의 터미널이 만들어지지 못했거나 닫혔다.
    fn canvas_server_failed(&self, pane: Uuid) -> bool {
        let tag = server_tag(pane);
        let waiting = self
            .requests
            .pending
            .iter()
            .any(|p| p.tag.as_ref() == Some(&tag));
        !waiting && self.canvas_server(pane).is_none()
    }

    fn start_canvas_server(&mut self, pane: Uuid, project: WebProject, cx: &mut Context<Self>) {
        let Some(root) = self.canvases.get(&pane).map(|c| c.root.clone()) else {
            return;
        };
        let tag = server_tag(pane);
        self.requests.tagged.remove(&tag);
        self.requests.next_tag = Some(tag);
        let sent = self.send_create(
            Some(project.dir.display().to_string()),
            Some(root),
            Placement::Behind,
            Some(tr("Dev Server")),
            Some(project.command),
            None,
            cx,
        );
        self.requests.next_tag = None;
        if let Some(canvas) = self.canvases.get_mut(&pane) {
            canvas.stopped = None;
            canvas.run_dir = Some(project.dir);
            canvas.phase = if sent {
                Phase::Starting(Instant::now())
            } else {
                Phase::Choose
            };
        }
        self.look_for_server(pane, false, cx);
        cx.notify();
    }

    /// 이 캔버스가 켠 개발 서버를 끈다(그 터미널을 닫는다).
    fn stop_canvas_server(&mut self, pane: Uuid, cx: &mut Context<Self>) {
        if let Some(id) = self.requests.tagged.remove(&server_tag(pane))
            && let Some(feed) = &self.session_feed
        {
            feed.close_terminal(&id);
        }
        if let Some(canvas) = self.canvases.get_mut(&pane) {
            canvas.stopped = port_of(&canvas.url);
            canvas.run_dir = None;
        }
        self.leave_canvas_page(pane, cx);
    }

    /// 페이지를 내리고 고르는 화면으로.
    fn leave_canvas_page(&mut self, pane: Uuid, cx: &mut Context<Self>) {
        if let Some(canvas) = self.canvases.get_mut(&pane) {
            canvas.phase = Phase::Choose;
            canvas.servers.clear();
            canvas.selecting = false;
            canvas.error = None;
            canvas.loading = false;
        }
        self.look_for_server(pane, true, cx);
        cx.notify();
    }

    fn open_canvas_url(&mut self, pane: Uuid, url: String, cx: &mut Context<Self>) {
        let Some(canvas) = self.canvases.get_mut(&pane) else {
            return;
        };
        canvas.phase = Phase::Open;
        canvas.load += 1;
        canvas.loading = true;
        canvas.error = None;
        canvas.page = url.clone();
        canvas
            .address
            .update(cx, |field, cx| field.set_text(url.clone(), cx));
        canvas.url = url;
        cx.notify();
    }

    fn canvas_command(&mut self, pane: Uuid, name: &'static str, cx: &mut Context<Self>) {
        let Some(canvas) = self.canvases.get_mut(&pane) else {
            return;
        };
        // 열지 못한 페이지는 다시 읽을 것이 없다 — 주소를 새로 연다.
        if canvas.error.is_some() {
            let url = canvas.page.clone();
            return self.open_canvas_url(pane, url, cx);
        }
        canvas.command = (name, canvas.command.1 + 1);
        cx.notify();
    }

    fn set_canvas_selecting(&mut self, pane: Uuid, on: bool, cx: &mut Context<Self>) {
        if let Some(canvas) = self.canvases.get_mut(&pane) {
            canvas.selecting = on;
            if on {
                // Esc 로 바로 끌 수 있게.
                self.ext_slots.give_keyboard(&deck_key(pane));
            }
            cx.notify();
        }
    }

    /// 표면이 알린 일: 페이지 상태, 선택 끄기, 고른 요소 보내기.
    pub(super) fn apply_canvas_action(
        &mut self,
        key: &str,
        verb: &str,
        args: &Json,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.canvases.keys().copied().find(|p| deck_key(*p) == key) else {
            return;
        };
        let field = |name: &str| args.get(name).and_then(Json::as_str).unwrap_or_default();
        match verb {
            "canvas.page" => {
                let Some(canvas) = self.canvases.get_mut(&pane) else {
                    return;
                };
                match field("state") {
                    "loading" => canvas.loading = true,
                    "failed" => {
                        canvas.loading = false;
                        canvas.error = Some(field("error").to_string());
                    }
                    "done" => {
                        canvas.loading = false;
                        canvas.error = None;
                    }
                    _ => {}
                }
                let url = field("url").to_string();
                if !url.is_empty() && url != canvas.page {
                    canvas.page = url.clone();
                    canvas
                        .address
                        .update(cx, |field, cx| field.set_text(url, cx));
                }
                cx.notify();
            }
            "canvas.exit" => self.set_canvas_selecting(pane, false, cx),
            "canvas.send" => {
                let result = self.send_pick(pane, field("prompt"), cx);
                match &result {
                    Ok(name) => {
                        self.ext_slots.finish_pick(key, Ok(()));
                        self.show_notice(trf("Sent to %@", &[name]), None, cx);
                    }
                    Err(why) => self.ext_slots.finish_pick(key, Err(why)),
                }
            }
            _ => {}
        }
    }

    /// 이 폴더 안에서 도는 에이전트들.
    fn canvas_agents(&self, root: &str) -> Vec<AgentRow> {
        self.agent_rows()
            .into_iter()
            .filter(|row| inside(row.folder.as_deref(), root))
            .collect()
    }

    /// 지금 글을 받을 곳.
    fn canvas_target(&self, pane: Uuid, canvas: &Canvas, rows: &[AgentRow]) -> Option<Target> {
        let running = |id: &str| rows.iter().any(|r| r.id == id);
        match &canvas.target {
            Some(Target::Session(id)) if running(id) => return canvas.target.clone(),
            Some(Target::New(_)) => return canvas.target.clone(),
            _ => {}
        }
        if let Some(id) = self.requests.tagged.get(&agent_tag(pane))
            && (running(id) || self.agent_is_starting(pane, canvas))
        {
            return Some(Target::Session(id.clone()));
        }
        rows.first()
            .map(|r| Target::Session(r.id.clone()))
            .or_else(|| canvas.agents.first().map(|(id, _)| Target::New(id.clone())))
    }

    /// 띄운 에이전트가 아직 자기를 알리지 않았다.
    fn agent_is_starting(&self, pane: Uuid, canvas: &Canvas) -> bool {
        canvas
            .agent_started
            .is_some_and(|at| at.elapsed() < AGENT_START)
            && self
                .requests
                .tagged
                .get(&agent_tag(pane))
                .is_none_or(|id| self.session_alive(id))
    }

    /// 고른 요소와 글을 에이전트에게 보낸다. 받은 에이전트 이름을 돌려준다.
    fn send_pick(
        &mut self,
        pane: Uuid,
        prompt: &str,
        cx: &mut Context<Self>,
    ) -> Result<String, String> {
        let canvas = self
            .canvases
            .get(&pane)
            .ok_or_else(|| tr("Couldn't read this element."))?;
        let root = canvas.root.clone();
        let rows = self.canvas_agents(&root);
        match self.canvas_target(pane, canvas, &rows) {
            Some(Target::Session(id)) => {
                let Some(row) = rows.iter().find(|r| r.id == id) else {
                    return Err(tr("The agent is still starting. Try again in a moment."));
                };
                if row.group == AgentGroup::Waiting {
                    return Err(tr(
                        "This agent is waiting for your answer. Reply in its tab first.",
                    ));
                }
                let Some(feed) = self.session_feed.clone().filter(|_| self.runtime_connected)
                else {
                    return Err(tr("The terminal runtime is not reachable."));
                };
                feed.write(&id, prompt.as_bytes());
                cx.spawn(async move |_, cx| {
                    cx.background_executor().timer(BEFORE_ENTER).await;
                    feed.write(&id, b"\r");
                })
                .detach();
                Ok(agent_name(&row.agent))
            }
            Some(Target::New(agent)) => {
                if self.agent_is_starting(pane, canvas) {
                    return Err(tr("The agent is still starting. Try again in a moment."));
                }
                let (name, command) = crate::ext::delegate_api::launch_here(&root, &agent, prompt)?;
                // 답이 보이게 캔버스 오른쪽에 나란히 연다.
                let tab = self
                    .arrangement
                    .tabs
                    .iter()
                    .find(|t| t.root.content(pane).is_some())
                    .map(|t| t.id);
                let placement = tab.map_or(Placement::End, |tab| Placement::Split {
                    tab,
                    pane,
                    edge: Direction::Right,
                });
                let tag = agent_tag(pane);
                self.requests.tagged.remove(&tag);
                self.requests.next_tag = Some(tag);
                let sent = self.send_create(
                    Some(root.clone()),
                    Some(root),
                    placement,
                    Some(name.clone()),
                    Some(command),
                    None,
                    cx,
                );
                self.requests.next_tag = None;
                if !sent {
                    return Err(tr("The terminal runtime is not reachable."));
                }
                if let Some(canvas) = self.canvases.get_mut(&pane) {
                    canvas.agent_started = Some(Instant::now());
                    // 다음부터는 방금 띄운 세션으로.
                    canvas.target = None;
                }
                Ok(name)
            }
            None => Err(tr("No coding agent was found on this Mac.")),
        }
    }

    fn open_canvas_agent_menu(
        &mut self,
        pane: Uuid,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(canvas) = self.canvases.get(&pane) else {
            return;
        };
        let rows = self.canvas_agents(&canvas.root);
        let current = self.canvas_target(pane, canvas, &rows);
        let mut menu = MenuBuilder::new();
        let set = move |target: Target| {
            move |view: &mut Self, _: &mut Window, cx: &mut Context<Self>| {
                if let Some(canvas) = view.canvases.get_mut(&pane) {
                    canvas.target = Some(target.clone());
                    cx.notify();
                }
            }
        };
        if !rows.is_empty() {
            menu.heading(tr("Running in This Folder"));
        }
        for row in &rows {
            let target = Target::Session(row.id.clone());
            let name = agent_name(&row.agent);
            let label = if row.title == name {
                name
            } else {
                format!("{name} · {}", row.title)
            };
            let checked = current.as_ref() == Some(&target);
            menu.item(label, set(target)).set_checked(checked);
        }
        menu.separator();
        for (id, name) in &canvas.agents {
            let target = Target::New(id.clone());
            let checked = current.as_ref() == Some(&target);
            menu.item(trf("New %@", &[name]), set(target))
                .set_checked(checked);
        }
        if let Some(Target::Session(id)) = current.filter(|_| !rows.is_empty()) {
            menu.separator();
            menu.item(tr("Show Agent Tab"), move |view, _, cx| {
                view.focus_agent(&id, cx)
            });
        }
        self.open_context_menu(menu, at, window, cx);
    }

    // ── 그리기 ──────────────────────────────────────────────────────────

    pub(super) fn canvas_view(
        &self,
        pane: Uuid,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(canvas) = self.canvases.get(&pane) else {
            return div().size_full().bg(colors.bg).into_any_element();
        };
        let shows_page = canvas.phase == Phase::Open && canvas.error.is_none();
        let body = if shows_page {
            div()
                .size_full()
                // 투명한 바탕을 둔 페이지가 앱 색으로 비치지 않게 브라우저처럼 흰 바탕을 깐다.
                .bg(gpui::white())
                .child(crate::ext::host::slot(
                    &self.ext_slots,
                    &deck_key(pane),
                    canvas::OWNER,
                    "",
                    canvas_context(canvas, colors),
                ))
                .into_any_element()
        } else {
            self.canvas_message(pane, canvas, colors, sizes, window, cx)
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(colors.bg)
            .child(self.canvas_toolbar(pane, canvas, shows_page, colors, sizes, window, cx))
            .child(div().flex_1().min_h(px(0.0)).child(body))
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments, reason = "one toolbar")]
    fn canvas_toolbar(
        &self,
        pane: Uuid,
        canvas: &Canvas,
        shows_page: bool,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        type Act = fn(&mut WorkspaceView, Uuid, &mut Context<WorkspaceView>);
        let icon = |name: &'static str,
                    symbol: &'static str,
                    enabled: bool,
                    act: Act,
                    cx: &mut Context<Self>| {
            div()
                .id(SharedString::from(format!("canvas-{name}-{pane}")))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(sizes.px(base::CONTROL_MEDIUM))
                .rounded(sizes.px(base::RADIUS_SM))
                .tooltip(text_tip(vec![tr(name)], colors))
                .when(enabled, |b| {
                    b.cursor_pointer()
                        .hover(|s| s.bg(colors.hover))
                        .on_click(cx.listener(move |view, _, _, cx| act(view, pane, cx)))
                })
                .child(glyph(
                    symbol,
                    f32::from(sizes.px(base::ICON_SM)),
                    if enabled {
                        colors.fg_muted
                    } else {
                        colors.fg_dim
                    },
                    window,
                ))
        };
        let can_select = shows_page && canvas::is_local_url(&canvas.page);
        let selecting = canvas.selecting && can_select;
        let open = canvas.phase == Phase::Open;
        let on = selecting;
        let select = pill(
            format!("canvas-select-{pane}"),
            selecting.then_some((colors.accent, colors.on_accent)),
            can_select,
            colors,
            sizes,
        )
        .tooltip(text_tip(
            vec![if can_select || !open {
                tr("Pick an element on the page and ask an agent about it")
            } else {
                tr("Elements can be picked only on localhost pages")
            }],
            colors,
        ))
        .child(glyph(
            "cursorarrow.rays",
            f32::from(sizes.px(base::ICON_SM)),
            match (selecting, can_select) {
                (true, _) => colors.on_accent,
                (_, true) => colors.fg,
                _ => colors.fg_dim,
            },
            window,
        ))
        .child(tr("Select Element"))
        .when(can_select, |b| {
            b.on_click(cx.listener(move |view, _, _, cx| view.set_canvas_selecting(pane, !on, cx)))
        });
        let rows = self.canvas_agents(&canvas.root);
        let target = match self.canvas_target(pane, canvas, &rows) {
            Some(Target::Session(id)) => rows
                .iter()
                .find(|r| r.id == id)
                .map_or_else(|| tr("Starting…"), |r| agent_name(&r.agent)),
            Some(Target::New(id)) => {
                let name = canvas.agents.iter().find(|(a, _)| *a == id);
                trf("New %@", &[name.map_or(id.as_str(), |(_, n)| n)])
            }
            None => tr("No Agent"),
        };
        // 화면을 나눠 좁아지면 이 단추가 먼저 줄어든다 — 그러지 않으면 막대가 넘쳐 주소 칸이 눌리지 않고 끝의
        // 서버 단추가 잘린다. 줄어든 이름은 툴팁으로 보인다.
        let mut receiver = pill(format!("canvas-target-{pane}"), None, true, colors, sizes)
            .min_w(sizes.px(28.0))
            .max_w(sizes.px(180.0))
            .overflow_hidden()
            .tooltip(text_tip(
                vec![target.clone(), tr("Agent that gets your requests")],
                colors,
            ))
            .on_click(
                cx.listener(move |view, event: &gpui::ClickEvent, window, cx| {
                    view.open_canvas_agent_menu(pane, event.position(), window, cx)
                }),
            )
            .child(div().min_w(px(0.0)).truncate().child(target))
            .child(glyph(
                "chevron.down",
                f32::from(sizes.px(base::FONT_XS)),
                colors.fg_muted,
                window,
            ));
        receiver.style().flex_shrink = Some(1.0);
        let server = self.canvas_server(pane).is_some();
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(sizes.spacing(2))
            .h(sizes.px(base::HEADER))
            .px(sizes.spacing(3))
            .border_b_1()
            .border_color(colors.border)
            .text_size(sizes.px(base::FONT_BODY))
            .child(icon(
                "Back",
                "chevron.left",
                shows_page,
                |v, p, cx| v.canvas_command(p, "back", cx),
                cx,
            ))
            .child(icon(
                "Refresh",
                "arrow.clockwise",
                open,
                |v, p, cx| v.canvas_command(p, "reload", cx),
                cx,
            ))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w(sizes.px(80.0))
                    .items_center()
                    .h(sizes.px(base::CONTROL_MEDIUM))
                    .px(sizes.spacing(3))
                    .rounded(sizes.px(base::RADIUS_SM))
                    .border_1()
                    .border_color(if canvas.address.focus_handle(cx).is_focused(window) {
                        colors.accent
                    } else {
                        colors.border
                    })
                    .bg(colors.surface)
                    // 긴 주소는 칸 안에서 잘린다.
                    .child(
                        div()
                            .flex_1()
                            .min_w(sizes.px(48.0))
                            .overflow_hidden()
                            .child(canvas.address.clone()),
                    )
                    .when(canvas.loading, |f| {
                        f.child(
                            div()
                                .flex_shrink()
                                .min_w(px(0.0))
                                .truncate()
                                .pl(sizes.spacing(2))
                                .text_size(sizes.px(base::FONT_FOOTNOTE))
                                .text_color(colors.fg_dim)
                                .child(tr("Loading…")),
                        )
                    }),
            )
            .child(select)
            .child(receiver)
            .when(server, |bar| {
                bar.child(icon(
                    "Show Server Log",
                    "terminal",
                    true,
                    |v, p, cx| {
                        if let Some(id) = v.canvas_server(p).cloned() {
                            v.focus_agent(&id, cx);
                        }
                    },
                    cx,
                ))
                .child(icon(
                    "Stop Dev Server",
                    "stop.fill",
                    true,
                    |v, p, cx| v.stop_canvas_server(p, cx),
                    cx,
                ))
            })
            .into_any_element()
    }

    /// 페이지 대신 보이는 안내: 찾는 중·고르기·켜는 중·열지 못함.
    fn canvas_message(
        &self,
        pane: Uuid,
        canvas: &Canvas,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut buttons: Vec<AnyElement> = Vec::new();
        let button = |id: String, label: String, main: bool| {
            pill(
                format!("canvas-{id}-{pane}"),
                main.then_some((colors.accent, colors.on_accent)),
                true,
                colors,
                sizes,
            )
            .child(div().min_w(px(0.0)).truncate().child(label))
        };
        let (title, detail) = match (canvas.phase, &canvas.error) {
            (Phase::Open, Some(why)) => {
                buttons.push(
                    button("retry".into(), tr("Retry"), true)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.canvas_command(pane, "reload", cx)
                        }))
                        .into_any_element(),
                );
                buttons.push(
                    button("find".into(), tr("Find Dev Server"), false)
                        .on_click(
                            cx.listener(move |view, _, _, cx| view.leave_canvas_page(pane, cx)),
                        )
                        .into_any_element(),
                );
                (tr("Couldn't open the page"), why.clone())
            }
            (Phase::Looking | Phase::Open, _) => (tr("Looking for a dev server…"), String::new()),
            (Phase::Starting(at), _) => {
                buttons.push(
                    button("log".into(), tr("Show Server Log"), false)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if let Some(id) = view.canvas_server(pane).cloned() {
                                view.focus_agent(&id, cx);
                            }
                        }))
                        .into_any_element(),
                );
                let detail = if at.elapsed() < SLOW_START {
                    tr("The page opens here when the server is ready.")
                } else {
                    tr("This is taking a while. Check the server log for errors.")
                };
                (tr("Starting the dev server…"), detail)
            }
            (Phase::Choose, _) => {
                for server in &canvas.servers {
                    let url = server.url();
                    buttons.push(
                        button(
                            format!("server-{}", server.port),
                            trf("Open localhost:%@", &[&server.port.to_string()]),
                            true,
                        )
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.open_canvas_url(pane, url.clone(), cx)
                        }))
                        .into_any_element(),
                    );
                }
                for (n, project) in canvas.projects.iter().enumerate() {
                    let label = if project.needs_install {
                        trf("Install and Start %@", &[&project.name])
                    } else {
                        trf("Start %@", &[&project.name])
                    };
                    let run = project.clone();
                    buttons.push(
                        button(format!("project-{n}"), label, canvas.servers.is_empty())
                            .tooltip(text_tip(
                                vec![project.command.clone(), project.dir.display().to_string()],
                                colors,
                            ))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.start_canvas_server(pane, run.clone(), cx)
                            }))
                            .into_any_element(),
                    );
                }
                if canvas.projects.is_empty() && canvas.servers.is_empty() {
                    (
                        tr("No web project here"),
                        tr(
                            "Live Canvas shows web projects that have a dev script in package.json. You can also start a server yourself and type its address above.",
                        ),
                    )
                } else {
                    (
                        tr("Choose what to show"),
                        tr("The dev server runs in a terminal tab of this project."),
                    )
                }
            }
        };
        div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .size_full()
            .px(sizes.spacing(8))
            .gap(sizes.spacing(4))
            .child(glyph(
                "cursorarrow.rays",
                f32::from(sizes.px(base::ICON_XXL)),
                colors.fg_dim,
                window,
            ))
            .child(
                div()
                    .text_size(sizes.px(base::FONT_HEADLINE))
                    .text_color(colors.fg)
                    .child(title),
            )
            .when(!detail.is_empty(), |m| {
                m.child(
                    div()
                        .max_w(sizes.px(420.0))
                        .text_center()
                        .text_size(sizes.px(base::FONT_BODY))
                        .text_color(colors.fg_muted)
                        .child(detail),
                )
            })
            .when(!buttons.is_empty(), |m| {
                m.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .justify_center()
                        .max_w(sizes.px(420.0))
                        .gap(sizes.spacing(3))
                        .children(buttons),
                )
            })
            .into_any_element()
    }
}

/// 글자 단추. `fill` = (바탕, 글자) 강조색.
fn pill(
    id: String,
    fill: Option<(Hsla, Hsla)>,
    enabled: bool,
    colors: &UiColors,
    sizes: Sizes,
) -> gpui::Stateful<gpui::Div> {
    let hover = colors.hover;
    div()
        .id(SharedString::from(id))
        .flex()
        .flex_none()
        .items_center()
        .gap(sizes.spacing(2))
        .max_w_full()
        .h(sizes.px(base::CONTROL_MEDIUM))
        .px(sizes.spacing(4))
        .rounded(sizes.px(base::RADIUS_SM))
        .border_1()
        .text_size(sizes.px(base::FONT_BODY))
        .whitespace_nowrap()
        .map(|b| match fill {
            Some((bg, fg)) => b.bg(bg).border_color(bg).text_color(fg),
            None => b.border_color(colors.border).text_color(if enabled {
                colors.fg
            } else {
                colors.fg_dim
            }),
        })
        .when(enabled, |b| {
            b.cursor_pointer()
                .when(fill.is_none(), |b| b.hover(move |s| s.bg(hover)))
        })
}

/// 표면에 건넬 문맥(`ext::surface::dev` 의 `apply` 가 읽는다).
fn canvas_context(canvas: &Canvas, colors: &UiColors) -> Json {
    let object = |fields: Vec<(&str, Json)>| {
        Json::Object(
            fields
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect(),
        )
    };
    let css = |color: Hsla| Json::String(super::git_surfaces::css(color));
    let label = |text: String| Json::String(text);
    object(vec![
        ("root", Json::String(canvas.root.clone())),
        ("url", Json::String(canvas.url.clone())),
        ("load", Json::String(canvas.load.to_string())),
        (
            "command",
            Json::String(format!("{}:{}", canvas.command.0, canvas.command.1)),
        ),
        (
            "picker",
            object(vec![
                ("on", Json::Bool(canvas.selecting)),
                (
                    "labels",
                    object(vec![
                        (
                            "placeholder",
                            label(tr("Ask a question or describe a change")),
                        ),
                        ("hint", label(tr("Return to send, Esc to cancel"))),
                        ("parent", label(tr("Wider"))),
                        ("cancel", label(tr("Cancel"))),
                        ("send", label(tr("Send"))),
                        ("gone", label(tr("This element is gone. Pick it again."))),
                    ]),
                ),
                (
                    "colors",
                    object(vec![
                        ("bg", css(colors.raised())),
                        ("fg", css(colors.fg)),
                        ("border", css(colors.border)),
                        ("accent", css(colors.accent)),
                        ("on-accent", css(colors.on_accent)),
                        ("danger", css(colors.danger)),
                    ]),
                ),
            ]),
        ),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canvas_sessions_are_not_note_helpers() {
        let pane = Uuid::from_u128(3);
        assert!(is_canvas_tag(&server_tag(pane)) && is_canvas_tag(&agent_tag(pane)));
        assert_ne!(server_tag(pane), agent_tag(pane));
        assert!(!is_canvas_tag("0a1b2c"));
    }

    #[test]
    fn agents_belong_to_the_shown_folder() {
        assert!(inside(Some("/w/app"), "/w/app"));
        assert!(inside(Some("/w/app/web"), "/w/app"));
        assert!(!inside(Some("/w/app.worktrees/x"), "/w/app"));
        assert!(!inside(Some("/w"), "/w/app") && !inside(None, "/w/app"));
    }

    #[test]
    fn ports_come_from_addresses() {
        assert_eq!(port_of("http://localhost:5173/a:1"), Some(5173));
        assert_eq!(port_of("http://[::1]:80/"), Some(80));
        assert_eq!(port_of("https://localhost/"), None);
    }
}
