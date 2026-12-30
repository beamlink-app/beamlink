//! 사이드바 Agents 섹션과 에이전트 활동 표시.
//!
//! - 펼친 사이드바: 프로젝트 목록 아래, 설정 단추 위. 위 경계는 높이 조절 스플리터(끌기 = 높이, 두 번
//!   누르기 = 기본, 높이는 `workspace-sidebar.json`). 머리줄 = 아이콘·"Agents"·개수·눈 단추·접기.
//! - 행: 종류 배지 + 제목·프로젝트·브랜치 + 상태 점. 누르면 그 세션을 보여 주는 탭으로(없으면 세션
//!   폴더에 새 탭). 우클릭 = 이름 변경·이름 되돌리기·탭으로 이동·세션 종료(확인).
//! - 접힌 아이콘 열: 프로젝트 아래에 배지만(상태 점은 모서리).
//! - 프로젝트·워크트리 아이콘: 그 폴더의 에이전트가 작업 중이면 accent, 입력 대기면 주황으로 깜빡인다.
//! - 런타임과 끊겨 있으면 세션 표가 낡았으므로 아무것도 보이지 않는다.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, FontWeight, Hsla, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Window, canvas,
    div, px,
};

use super::context_menu::MenuBuilder;
use super::dialog::PromptPurpose;
use super::model::agents::{
    AgentGroup, AgentRow, LIST_MIN, RemoteAgent, SECTION_COLLAPSE_KEY, SECTION_DEFAULT_MAX,
    SECTION_KEY, brand, fitted_height, grouped, remote_agent_id, resized_height, row_title,
};
use super::project_sidebar::text_tip;
use super::style::colors::UiColors;
use super::style::metrics::{Sizes, base};
use super::view::{WorkspaceView, glyph};
use crate::l10n::{tr, trf};

/// 머신과 끊긴(마지막으로 받은) 다른 머신 행의 불투명도.
const STALE_OPACITY: f32 = 0.65;
/// 다른 머신 행 표시 아이콘 색.
const REMOTE_MARK: u32 = 0x4AA8E0;

/// 지금 보이는 탭의 행인가: 이 Mac 행은 보이는 터미널 id, 다른 머신 행은 보이는 (머신, 터미널).
fn row_selected(row: &AgentRow, shown: &[String], shown_remote: Option<&(String, String)>) -> bool {
    match &row.remote {
        Some(remote) => {
            shown_remote.is_some_and(|(m, id)| *m == remote.machine && *id == remote.terminal)
        }
        None => shown.contains(&row.id),
    }
}

/// 입력 대기 색(주황).
const WAITING: u32 = 0xff_9f_0a;
/// 섹션 아이콘 색(분홍).
const SECTION_ICON: u32 = 0xe5_6b_b0;
/// 작업 중 점의 맥동 주기.
const DOT_PULSE: Duration = Duration::from_millis(1200);
/// 아이콘 깜빡임 주기(작업 중 / 입력 대기).
const BLINK_WORKING: Duration = Duration::from_millis(1300);
const BLINK_WAITING: Duration = Duration::from_millis(800);
/// 활동 표시 시계 간격. gpui 애니메이션은 매 프레임 창 전체(루트 뷰)를 다시 그리므로, 활동 중인
/// 에이전트가 있을 때만 이 간격(초당 8회)으로 다시 그린다.
const TICK: Duration = Duration::from_millis(125);

/// 스플리터를 끄는 중: 시작 포인터 y(창 px)·시작 높이·위 목록 높이(기준 단위).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AgentsDrag {
    pub start_y: f32,
    pub start_height: f32,
    pub room: f32,
}

/// 활동 색: 작업 중 = accent, 입력 대기 = 주황. 대기는 None.
pub(super) fn activity_color(group: AgentGroup, colors: &UiColors) -> Option<Hsla> {
    match group {
        AgentGroup::Working => Some(colors.accent),
        AgentGroup::Waiting => Some(gpui::rgb(WAITING).into()),
        AgentGroup::Idle => None,
    }
}

/// 0 → 1 → 0 물결(ease-in-out). `elapsed` = 시계 시작부터 지난 시간.
pub fn wave(elapsed: Duration, period: Duration) -> f32 {
    let period = period.as_secs_f32().max(0.001);
    let t = (elapsed.as_secs_f32() % period) / period;
    let x = if t < 0.5 { t * 2.0 } else { (1.0 - t) * 2.0 };
    if x < 0.5 {
        2.0 * x * x
    } else {
        let y = -2.0 * x + 2.0;
        1.0 - y * y / 2.0
    }
}

/// 아이콘을 그 불투명도로 감싼다(깜빡임은 시계가 다시 그릴 때마다 값이 바뀐다).
pub(super) fn blinking(icon: AnyElement, opacity: f32) -> AnyElement {
    div()
        .flex()
        .flex_none()
        .opacity(opacity)
        .child(icon)
        .into_any_element()
}

fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// 상태 점(8): 작업 중 = accent 맥동(`pulse` 불투명도), 입력 대기 = 주황, 대기 = 흐린 회색.
/// 미확인 완료(`unseen`)인 대기 행은 accent 색으로 강조한다.
fn status_dot(
    group: AgentGroup,
    unseen: bool,
    colors: &UiColors,
    sizes: Sizes,
    pulse: f32,
) -> AnyElement {
    let dot = div().flex_none().size(sizes.px(8.0)).rounded_full();
    match group {
        AgentGroup::Working => dot.bg(colors.accent).opacity(pulse).into_any_element(),
        AgentGroup::Waiting => dot.bg(gpui::rgb(WAITING)).into_any_element(),
        AgentGroup::Idle if unseen => dot.bg(colors.accent).into_any_element(),
        AgentGroup::Idle => dot.bg(colors.fg_muted).opacity(0.5).into_any_element(),
    }
}

/// 종류 배지(모서리 둥근 사각형 + 흰 글자).
fn badge(agent: &str, size: f32, sizes: Sizes) -> gpui::Div {
    let brand = brand(agent);
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(sizes.px(size))
        .rounded(sizes.px(6.0))
        .bg(gpui::rgb(brand.color))
        .text_color(gpui::white())
        .text_size(sizes.px(10.0))
        .font_weight(FontWeight::BOLD)
        .line_height(sizes.px(10.0))
        .child(brand.monogram)
}

fn base_name(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned())
}

impl WorkspaceView {
    /// 활동 아이콘의 지금 불투명도(1 → 0.2 → 1). 대기는 1.
    pub(super) fn blink_opacity(&self, group: AgentGroup) -> f32 {
        let period = match group {
            AgentGroup::Waiting => BLINK_WAITING,
            AgentGroup::Working => BLINK_WORKING,
            AgentGroup::Idle => return 1.0,
        };
        1.0 - 0.8 * wave(self.agents_epoch.elapsed(), period)
    }

    /// 작업 중 점의 지금 불투명도(1 → 0.35 → 1).
    fn dot_opacity(&self) -> f32 {
        1.0 - 0.65 * wave(self.agents_epoch.elapsed(), DOT_PULSE)
    }

    /// 활동 중인(작업 중·입력 대기) 에이전트가 보이면 시계를 돌린다. 없어지면 시계가 스스로 멈춘다.
    pub(super) fn tick_agents(&mut self, cx: &mut Context<Self>) {
        let active = |view: &Self| {
            view.agents_now
                .iter()
                .chain(&view.remote_agents_now)
                .any(|r| r.group != AgentGroup::Idle)
        };
        if self.agents_ticking || !active(self) {
            return;
        }
        self.agents_ticking = true;
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let go = view
                    .update(cx, |view, cx| {
                        let go = active(view);
                        if go {
                            cx.notify();
                        } else {
                            view.agents_ticking = false;
                        }
                        go
                    })
                    .unwrap_or(false);
                if !go {
                    break;
                }
            }
        })
        .detach();
    }

    /// 지금 세션 표의 에이전트 행(위 규칙). 런타임과 끊겨 있으면 없음.
    pub(super) fn agent_rows(&self) -> Vec<AgentRow> {
        if !self.runtime_connected {
            return Vec::new();
        }
        let index = self.folder_index();
        self.sessions
            .sessions
            .values()
            .filter_map(|s| {
                let agent = s
                    .agent
                    .as_deref()
                    .map(str::trim)
                    .filter(|a| !a.is_empty())?
                    .to_string();
                let folder = self.session_folder(&index, s);
                let owner = folder
                    .as_deref()
                    .and_then(|f| index.owner(f))
                    .map(|(_, p)| p.to_string());
                let project = owner
                    .as_deref()
                    .and_then(|p| self.projects.get(p))
                    .map(|p| p.name.clone());
                let branch = match (folder.as_deref(), owner.as_deref()) {
                    (Some(f), Some(p)) if f != p => Some(
                        self.worktrees_of(p)
                            .iter()
                            .find(|w| w.path == f)
                            .and_then(|w| w.branch.clone())
                            .unwrap_or_else(|| base_name(f)),
                    ),
                    _ => None,
                };
                let alias = self
                    .sidebar
                    .agent_aliases
                    .get(&s.id)
                    .map(String::as_str)
                    .filter(|a| !a.trim().is_empty());
                // 이슈 실행(위임)이면 별칭 다음으로 `#번호 제목`(에이전트가 정한 제목보다 앞).
                let issue = self.requests.issue_names.get(&s.id).map(String::as_str);
                let title = row_title(alias.or(issue), s, project.as_deref());
                let own_title = s
                    .title
                    .as_deref()
                    .map(str::trim)
                    .filter(|t| !t.is_empty() && *t != title)
                    .map(str::to_string);
                Some(AgentRow {
                    id: s.id.clone(),
                    agent,
                    group: AgentGroup::of(s.status),
                    title,
                    named: alias.is_some(),
                    own_title,
                    folder,
                    project,
                    branch,
                    remote: None,
                })
            })
            .collect()
    }

    /*
     * 다른 머신 세션의 에이전트 행 (사용자 요청 2026-12-14)
     *
     * 변경 전 정책 - Agents 섹션은 이 Mac 런타임의 세션만 보였다. 원격 머신 에이전트는 원격 사이드바 세션 줄의
     *   상태 색으로만 알 수 있었다.
     * 변경 후 정책 - 등록한 머신마다 그 머신의 세션 표(머신 연결 관리자가 가진 것)에서 에이전트가 있는 세션을 행으로
     *   만든다. 이 Mac 행과 같은 상태 묶음(입력 대기·작업 중·대기)에 섞고 행에 머신 표시를 붙인다
     *   (원격은 같은 묶음에 섞고 표시만 더한다). 폴더·프로젝트·브랜치는 그 머신 사이드바(`sidebar.get`)로 판정하고,
     *   어느 폴더에도 없으면 그 머신의 홈 폴더로 연다. 머신과 끊겼으면 마지막 표를 흐리게 보인다(한 번도 붙지 않은
     *   머신은 없음). 행 id 는 [`remote_agent_id`] 로 감싸 이 Mac id 와 섞이지 않는다.
     * 변경 이유 - 여러 머신의 에이전트를 한 곳에서 보고 바로 그 탭으로 가게.
     * 영향 범위 - Agents 섹션·접힌 레일 그리기만. `agents_now`(컨트롤룸·하위 작업·워크트리 확인이 쓰는 이 Mac 행)는
     *   그대로이고, 원격 행은 `remote_agents_now` 에 따로 둔다. 미확인 완료 표시·이름 바꾸기·세션 끝내기는 이 Mac 행만.
     */
    pub(super) fn remote_agent_rows(&self) -> Vec<AgentRow> {
        let Some(machines) = self.machines() else {
            return Vec::new();
        };
        let mut rows = Vec::new();
        for machine in machines.book().machines {
            let Some(view) = machines.view(&machine.id) else {
                continue;
            };
            let stale = !machines.is_connected(&machine.id);
            let remote = view.sidebar.clone().unwrap_or_default();
            let index =
                super::model::worktrees::FolderIndex::new(&remote.projects, &remote.worktrees);
            for s in view.sessions.sessions.values() {
                let Some(agent) = s
                    .agent
                    .as_deref()
                    .map(str::trim)
                    .filter(|a| !a.is_empty())
                    .map(str::to_string)
                else {
                    continue;
                };
                let owner = s.cwd.as_deref().and_then(|cwd| index.owner(cwd));
                let folder = owner.map(|(f, _)| f.to_string());
                let project_path = owner.map(|(_, p)| p.to_string());
                let project = project_path
                    .as_deref()
                    .and_then(|p| remote.projects.get(p))
                    .map(|p| p.name.clone());
                let branch = match (folder.as_deref(), project_path.as_deref()) {
                    (Some(f), Some(p)) if f != p => Some(
                        remote
                            .worktrees
                            .get(p)
                            .and_then(|trees| trees.iter().find(|w| w.path == f))
                            .and_then(|w| w.branch.clone())
                            .unwrap_or_else(|| base_name(f)),
                    ),
                    _ => None,
                };
                let title = row_title(None, s, project.as_deref());
                let own_title = s
                    .title
                    .as_deref()
                    .map(str::trim)
                    .filter(|t| !t.is_empty() && *t != title)
                    .map(str::to_string);
                rows.push(AgentRow {
                    id: remote_agent_id(&machine.id, &s.id),
                    agent,
                    group: AgentGroup::of(s.status),
                    title,
                    named: false,
                    own_title,
                    folder: folder.clone(),
                    project,
                    branch,
                    remote: Some(RemoteAgent {
                        machine: machine.id.clone(),
                        machine_name: machine.name.clone(),
                        terminal: s.id.clone(),
                        // 폴더 밖 세션은 그 머신 홈(원격 사이드바 "기타"와 같게), 사이드바를 아직 못 받았으면 세션 폴더.
                        folder: folder.unwrap_or_else(|| {
                            if remote.home.is_empty() {
                                s.cwd.clone().unwrap_or_default()
                            } else {
                                remote.home.clone()
                            }
                        }),
                        stale,
                    }),
                });
            }
        }
        rows
    }

    /// Agents 섹션에 보일 행: 이 Mac 행 + 다른 머신 행.
    fn all_agent_rows(&self) -> Vec<AgentRow> {
        self.agents_now
            .iter()
            .chain(&self.remote_agents_now)
            .cloned()
            .collect()
    }

    /// 행 누르기: 이 Mac 행은 그 탭으로, 다른 머신 행은 그 머신 세션 탭으로.
    fn open_agent_row(&mut self, id: &str, cx: &mut Context<Self>) {
        let remote = self
            .remote_agents_now
            .iter()
            .find(|r| r.id == id)
            .and_then(|r| r.remote.clone());
        match remote {
            Some(remote) => {
                self.open_remote_session_tab(&remote.machine, &remote.terminal, &remote.folder, cx);
                cx.notify();
            }
            None => self.focus_agent(id, cx),
        }
    }

    /// `keep` 폴더들의 가장 급한 에이전트 활동(작업 중·입력 대기만).
    pub(super) fn folder_activity(&self, keep: impl Fn(&str) -> bool) -> Option<AgentGroup> {
        self.agents_now
            .iter()
            .filter(|r| r.folder.as_deref().is_some_and(&keep))
            .map(|r| r.group)
            .filter(|g| *g != AgentGroup::Idle)
            .min()
    }

    /// 탭이 보여 주는 터미널들의 가장 급한 에이전트 활동(작업 중·입력 대기만 — 사이드바 탭 행 깜빡임).
    pub(super) fn tab_activity(&self, tab: &super::model::state::Tab) -> Option<AgentGroup> {
        let terminals: Vec<&str> = tab
            .root
            .leaves()
            .into_iter()
            .filter_map(|(_, c)| c.terminal_id())
            .collect();
        self.agents_now
            .iter()
            .filter(|r| terminals.contains(&r.id.as_str()))
            .map(|r| r.group)
            .filter(|g| *g != AgentGroup::Idle)
            .min()
    }

    /// 지금 고른 탭이 보여 주는 터미널(그 행을 강조).
    fn shown_now(&self) -> Vec<String> {
        if self.settings_active() {
            return Vec::new();
        }
        let scope = self
            .arrangement
            .active_scope
            .clone()
            .filter(|s| !s.is_empty());
        self.arrangement
            .selected(scope.as_deref())
            .map(|tab| {
                tab.root
                    .leaves()
                    .into_iter()
                    .filter_map(|(_, c)| c.terminal_id().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    }

    /*
     * 에이전트 행 누르기
     *
     * 변경 전 정책 - Agents 섹션이 없었다. 에이전트 세션은 탭 스트립·사이드바 탭 행에서만 찾을 수 있었다.
     * 변경 후 정책 - 그 세션을 보여 주는 탭이 있으면 그 탭의 폴더로 가서 탭을 고르고 그 페인에 포커스를
     *   준다. 탭이 없으면 세션이 속한 폴더(없으면 기타)로 가서 새 탭으로 연다.
     * 변경 이유 - 에이전트 행을 누르면 그 탭으로 간다. 탭 없는 세션(다른 기기·닫힌 탭)도 행이
     *   있으므로 열 수 있어야 한다.
     * 영향 범위 - Agents 섹션 행·접힌 열 배지·메뉴 "Go to Tab". 배치(탭)와 선택만 바뀐다.
     */
    /*
     * 미확인 완료 에이전트 표시 (2026-12-08)
     *
     * 변경 전 정책 - 작업 중이던 에이전트가 대기/입력 대기로 끝나면 일반 대기 행과 구분되지 않아
     *   아직 확인하지 않은 완료 결과를 놓치기 쉬웠다.
     * 변경 후 정책 - 작업 중 → 대기/입력 대기로 바뀔 때 해당 탭이 화면에 보이지 않으면 완료 시각을
     *   `agent_unseen` 에 기록(7일 보관)하고 굵은 글씨·풀컬러·accent 점(접힌 레일은 테두리 링)으로
     *   강조한다. 행을 누르거나 그 탭이 화면에 보이거나 다시 작업 중이 되면 해제한다.
     * 변경 이유 - 보지 않은 완료 에이전트를 사이드바에서 한눈에 알아볼 수 있게 하기 위함.
     * 영향 범위 - 최상위 Agents 행 및 접힌 레일 배지(하위 작업 행은 제외).
     */
    pub(super) fn sync_unseen_agents(&mut self) {
        let now = now_epoch_ms();
        let shown = self.shown_now();
        let mut changed = false;
        let before = self.sidebar.agent_unseen.len();
        self.sidebar
            .agent_unseen
            .retain(|_, ts| now - *ts <= super::model::sidebar::UNSEEN_KEEP_MS);
        if self.sidebar.agent_unseen.len() != before {
            changed = true;
        }
        for id in &shown {
            if self.sidebar.agent_unseen.remove(id).is_some() {
                changed = true;
            }
        }
        for row in &self.agents_now {
            let prev = self.agent_prev.get(&row.id).copied();
            if row.group == AgentGroup::Working {
                if self.sidebar.agent_unseen.remove(&row.id).is_some() {
                    changed = true;
                }
            } else if prev == Some(AgentGroup::Working) && !shown.contains(&row.id) {
                self.sidebar.agent_unseen.insert(row.id.clone(), now);
                changed = true;
            }
            self.agent_prev.insert(row.id.clone(), row.group);
        }
        if changed {
            self.save_sidebar();
        }
    }

    fn is_agent_unseen(&self, row: &AgentRow) -> bool {
        row.group != AgentGroup::Working && self.sidebar.agent_unseen.contains_key(&row.id)
    }

    fn mark_agent_seen(&mut self, id: &str) {
        if self.sidebar.agent_unseen.remove(id).is_some() {
            self.save_sidebar();
        }
    }

    pub(super) fn focus_agent(&mut self, id: &str, cx: &mut Context<Self>) {
        self.mark_agent_seen(id);
        self.focus_agent_tab(id, cx);
    }

    /*
     * 외부 앱의 터미널 열기 (사용자 요청 2026-12-07, `beamlink://terminal/<id>`)
     *
     * 변경 전 정책 - 바깥에서 특정 터미널 탭을 가리켜 열 방법이 없었다.
     * 변경 후 정책 - 런타임 터미널 id(pane env `BEAMLINK_TERMINAL_ID`)를 받으면 에이전트 행 누르기와 같게
     *   그 탭·페인으로 간다(탭이 없으면 세션 폴더의 새 탭). 세션 목록이 아직 없으면(창을 막 열었을 때)
     *   기억해 두었다가 목록이 오면 처리한다. 모르는 id 는 기록만 하고 무시한다.
     * 변경 이유 - 에이전트 알림을 띄우는 외부 앱이 그 에이전트의 탭으로 바로 데려가게 한다.
     * 영향 범위 - URL 로 들어온 요청만. 탭 배치·선택만 바뀐다.
     */
    pub(crate) fn reveal_terminal(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.sessions.loaded || self.sessions.restoring || !self.runtime_connected {
            self.pending_reveal = Some(id.to_string());
            return;
        }
        self.pending_reveal = None;
        if self.sessions.get(id).is_none() {
            crate::app_log::add_to_file(
                crate::host_state::LogLevel::Warning,
                &format!("open terminal link: unknown terminal {id}"),
            );
            return;
        }
        self.focus_agent(id, cx);
    }

    /*
     * 분할 탭에서 다른 페인이 확대된 상태의 터미널 포커스
     *
     * 변경 전 정책 - 목표 터미널 페인을 찾아 focused_pane 만 바꾸고 zoomed_pane 은 그대로 두었다.
     *   같은 탭의 다른 페인이 확대돼 있으면 그 페인이 화면을 가려 목표 터미널이 보이지 않았다.
     * 변경 후 정책 - 목표 페인이 아닌 다른 페인이 확대돼 있으면 zoomed_pane 을 해제한다(목표 페인
     *   자체가 확대된 상태는 유지).
     * 변경 이유 - 딥링크(beamlink://terminal/<id>)나 Agents 행 클릭으로 이동할 때 해당 터미널이
     *   화면에 바로 보여야 한다.
     * 영향 범위 - Agents 행·딥링크로 기존 탭의 터미널 페인에 포커스할 때만.
     */
    fn focus_agent_tab(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(tab) = focus_terminal_pane(&mut self.arrangement.tabs, id) {
            self.select_tab_from_sidebar(tab, cx);
            return;
        }
        let index = self.folder_index();
        let folder = self
            .sessions
            .get(id)
            .and_then(|s| self.session_folder(&index, s));
        self.set_active_folder(folder, cx);
        self.open_session_tab(id, cx);
    }

    fn agent_title(&self, id: &str) -> String {
        self.agents_now
            .iter()
            .find(|r| r.id == id)
            .map_or_else(|| id.to_string(), |r| r.title.clone())
    }

    /// 행 우클릭 메뉴.
    fn open_agent_menu(
        &mut self,
        id: String,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 다른 머신 행: 이름 바꾸기·끝내기는 이 Mac 런타임 명령이라 두지 않는다.
        if self.remote_agents_now.iter().any(|r| r.id == id) {
            let mut menu = MenuBuilder::new();
            menu.item(tr("Go to Tab"), move |view, _, cx| {
                view.open_agent_row(&id, cx)
            });
            self.open_context_menu(menu, at, window, cx);
            return;
        }
        let named = self.sidebar.agent_aliases.contains_key(&id);
        let mut menu = MenuBuilder::new();
        let i = id.clone();
        menu.item(tr("Rename…"), move |view, window, cx| {
            let current = view.agent_title(&i);
            view.open_prompt(
                PromptPurpose::RenameAgent(i.clone()),
                tr("Agent Name"),
                &current,
                window,
                cx,
            );
        });
        if named {
            let i = id.clone();
            menu.item(tr("Reset Name"), move |view, _, cx| {
                view.sidebar.agent_aliases.remove(&i);
                view.save_sidebar();
                cx.notify();
            });
        }
        let i = id.clone();
        menu.item(tr("Go to Tab"), move |view, _, cx| view.focus_agent(&i, cx));
        menu.separator();
        menu.item(tr("End Session…"), move |view, window, cx| {
            view.confirm_end_agent(id.clone(), window, cx);
        })
        .set_destructive();
        self.open_context_menu(menu, at, window, cx);
    }

    fn confirm_end_agent(&self, id: String, window: &Window, cx: &mut Context<Self>) {
        let name = self.agent_title(&id);
        self.confirm_end_terminal(id, &name, window, cx);
    }

    /// 세션을 끝낼지 확인한 뒤 런타임에 닫기를 보낸다(닫히면 목록 갱신이 페인을 정리한다).
    pub(super) fn confirm_end_terminal(
        &self,
        id: String,
        name: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let app = cx.to_async();
        let view = cx.entity().downgrade();
        crate::alerts::end_terminal(name).show(window, move |choice| {
            if choice == 0 {
                let _ = view.update(&mut app.clone(), |view, _| {
                    if let Some(feed) = &view.session_feed {
                        feed.close_terminal(&id);
                    }
                });
            }
        });
    }

    fn toggle_collapse_key(&mut self, key: &str, cx: &mut Context<Self>) {
        self.sidebar.toggle_collapsed(key);
        self.save_sidebar();
        cx.notify();
    }

    // ── 그리기 ─────────────────────────────────────────────────────────────

    #[allow(
        clippy::too_many_arguments,
        reason = "render helper takes the shared style values"
    )]
    fn agent_row(
        &self,
        row: &AgentRow,
        selected: bool,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let brand = brand(&row.agent);
        let machine_name = row.remote.as_ref().map(|r| r.machine_name.as_str());
        let sub: Vec<&str> = [machine_name, row.project.as_deref(), row.branch.as_deref()]
            .into_iter()
            .flatten()
            .collect();
        let unseen = self.is_agent_unseen(row);
        let stale = row.remote.as_ref().is_some_and(|r| r.stale);
        let tip: Vec<String> = [
            Some(row.title.clone()),
            row.own_title.clone(),
            machine_name.map(|m| trf("Machine: %@", &[m])),
            row.project.clone(),
            row.branch.clone(),
            Some(format!("{} · {}", brand.name, tr(row.group.label()))),
            stale.then(|| tr("Last known state (not connected)")),
            unseen.then(|| tr("Not looked at yet")),
        ]
        .into_iter()
        .flatten()
        .collect();
        let idle = row.group == AgentGroup::Idle;
        let click = row.id.clone();
        let menu = row.id.clone();
        let remote = row.remote.is_some();
        div()
            .id(SharedString::from(format!("agent-row-{}", row.id)))
            .flex()
            .items_center()
            .gap(sizes.px(8.0))
            .px(sizes.px(8.0))
            .py(sizes.px(5.0))
            .my(sizes.px(1.0))
            .rounded(sizes.px(base::RADIUS_MD))
            .cursor_pointer()
            .tooltip(text_tip(tip, colors))
            .when(selected, |r| r.bg(colors.accent_soft))
            .when(!selected, |r| r.hover(|s| s.bg(colors.hover)))
            .when(stale, |r| r.opacity(STALE_OPACITY))
            .on_click(cx.listener(move |view, _, _, cx| view.open_agent_row(&click, cx)))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    view.open_agent_menu(menu.clone(), event.position, window, cx);
                }),
            )
            .child(badge(&row.agent, 20.0, sizes))
            .when(remote, |r| {
                r.child(glyph(
                    "desktopcomputer",
                    f32::from(sizes.px(11.0)),
                    gpui::rgb(REMOTE_MARK).into(),
                    window,
                ))
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(
                        div()
                            .truncate()
                            .text_size(sizes.px(12.5))
                            .when(unseen, |d| {
                                d.font_weight(FontWeight::SEMIBOLD).text_color(colors.fg)
                            })
                            .when(idle && !unseen, |d| d.text_color(colors.fg_muted))
                            .child(row.title.clone()),
                    )
                    .when(!sub.is_empty(), |c| {
                        c.child(
                            div()
                                .truncate()
                                .text_size(sizes.px(11.0))
                                .text_color(colors.fg_muted)
                                .child(sub.join(" · ")),
                        )
                    }),
            )
            .child(div().ml(sizes.px(3.0)).child(status_dot(
                row.group,
                unseen,
                colors,
                sizes,
                self.dot_opacity(),
            )))
            .into_any_element()
    }

    /// 하위 작업 행: 들여 쓰고, 상태(작업 중 점·대기 점·끝남 체크)와 과제 설명. 누르면 하위 작업 탭, 우클릭은 정리.
    fn subagent_row(
        &self,
        parent: &str,
        sub: &super::model::subagents::Subagent,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let title = if sub.description.trim().is_empty() {
            tr("Subagent")
        } else {
            sub.description.clone()
        };
        let state = if sub.done {
            glyph(
                "checkmark",
                f32::from(sizes.px(9.0)),
                colors.fg_muted,
                window,
            )
        } else {
            let group = if sub.working {
                AgentGroup::Working
            } else {
                AgentGroup::Idle
            };
            status_dot(group, false, colors, sizes, self.dot_opacity())
        };
        let tip: Vec<String> = [
            Some(title.clone()),
            Some(tr("Subagent")),
            Some(sub.kind.clone()),
        ]
        .into_iter()
        .flatten()
        .filter(|t| !t.is_empty())
        .collect();
        let (click_parent, click_sub) = (parent.to_string(), sub.clone());
        let hide = sub.child.clone();
        div()
            .id(SharedString::from(format!("subagent-row-{}", sub.child)))
            .flex()
            .items_center()
            .gap(sizes.px(6.0))
            .pl(sizes.px(30.0))
            .pr(sizes.px(8.0))
            .py(sizes.px(3.0))
            .rounded(sizes.px(base::RADIUS_MD))
            .cursor_pointer()
            .tooltip(text_tip(tip, colors))
            .hover(|s| s.bg(colors.hover))
            .on_click(cx.listener(move |view, _, _, cx| {
                view.open_subagent(&click_parent, &click_sub, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    let child = hide.clone();
                    let mut menu = MenuBuilder::new();
                    menu.item(tr("Clear from List"), move |view, _, cx| {
                        view.hide_subagent(&child, cx)
                    });
                    view.open_context_menu(menu, event.position, window, cx);
                }),
            )
            .child(glyph(
                "arrow.turn.down.right",
                f32::from(sizes.px(10.0)),
                colors.fg_dim,
                window,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(sizes.px(11.5))
                    .when(sub.done, |d| d.text_color(colors.fg_muted))
                    .child(title),
            )
            .child(state)
            .into_any_element()
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "render helper takes the shared style values"
    )]
    fn agent_group_head(
        &self,
        group: AgentGroup,
        count: usize,
        open: bool,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = group.collapse_key();
        div()
            .id(SharedString::from(format!("agent-group-{key}")))
            .flex()
            .items_center()
            .gap(sizes.px(6.0))
            .px(sizes.px(8.0))
            .py(sizes.px(5.0))
            .my(sizes.px(1.0))
            .rounded(sizes.px(base::RADIUS_MD))
            .text_size(sizes.px(base::FONT_BODY))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(colors.fg_muted)
            .cursor_pointer()
            .hover(|s| s.bg(colors.hover))
            .on_click(cx.listener(move |view, _, _, cx| view.toggle_collapse_key(key, cx)))
            .child(status_dot(group, false, colors, sizes, self.dot_opacity()))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .child(tr(group.label())),
            )
            .child(
                div()
                    .font_weight(FontWeight::NORMAL)
                    .opacity(0.7)
                    .child(count.to_string()),
            )
            .child(glyph(
                if open {
                    "chevron.down"
                } else {
                    "chevron.right"
                },
                f32::from(sizes.px(9.0)),
                colors.fg_dim,
                window,
            ))
            .into_any_element()
    }

    /// 섹션 위 경계: 끌면 높이, 두 번 누르면 기본 높이.
    fn agents_splitter(
        &self,
        colors: &UiColors,
        sizes: Sizes,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let active = self.agents_drag.is_some();
        let group = SharedString::from("agents-splitter");
        let body = self.agents_body_height.clone();
        let list = self.sidebar_list_height.clone();
        let factor = sizes.factor();
        // 배치에는 1px 선만 차지하고, 끌기 영역(9)은 그 위아래로 겹쳐 둔다(음수 여백은 배치 엔진의
        // 내용 높이 계산을 깨뜨려 섹션 몸통이 창 밖으로 밀렸다).
        let hit = div()
            .id("agents-splitter")
            .group(group.clone())
            .absolute()
            .left_0()
            .right_0()
            .top(px(-4.0))
            .h(px(9.0))
            .flex()
            .items_center()
            .cursor_row_resize()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if event.click_count >= 2 {
                        view.agents_drag = None;
                        view.sidebar.section_heights.remove(SECTION_KEY);
                        view.save_sidebar();
                    } else {
                        view.agents_drag = Some(AgentsDrag {
                            start_y: f32::from(event.position.y),
                            start_height: body.get() / factor,
                            room: list.get() / factor,
                        });
                    }
                    cx.notify();
                }),
            )
            .child(
                div()
                    .w_full()
                    .h(px(3.0))
                    .rounded(px(2.0))
                    .bg(colors.accent)
                    .opacity(if active { 1.0 } else { 0.0 })
                    .group_hover(group, |s| s.opacity(1.0)),
            );
        div()
            .relative()
            .flex_none()
            .h(px(1.0))
            .bg(colors.border)
            .child(hit)
            .into_any_element()
    }

    /// 스플리터를 끄는 동안 창 전체를 덮어 포인터를 받는 층.
    pub(super) fn agents_resize_layer(
        &self,
        sizes: Sizes,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let drag = self.agents_drag?;
        let factor = sizes.factor();
        let height = move |y: gpui::Pixels| {
            resized_height(
                drag.start_height,
                (f32::from(y) - drag.start_y) / factor,
                drag.room,
            )
        };
        Some(
            div()
                .id("agents-resize-layer")
                .absolute()
                .inset_0()
                .occlude()
                .cursor_row_resize()
                .on_mouse_move(
                    cx.listener(move |view, event: &gpui::MouseMoveEvent, _, cx| {
                        if event.pressed_button != Some(MouseButton::Left) {
                            view.agents_drag = None;
                            view.save_sidebar();
                        } else {
                            view.sidebar
                                .section_heights
                                .insert(SECTION_KEY.to_string(), height(event.position.y));
                        }
                        cx.notify();
                    }),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |view, event: &gpui::MouseUpEvent, _, cx| {
                        view.sidebar
                            .section_heights
                            .insert(SECTION_KEY.to_string(), height(event.position.y));
                        view.agents_drag = None;
                        view.save_sidebar();
                        cx.notify();
                    }),
                )
                .into_any_element(),
        )
    }

    /// 펼친 사이드바의 Agents 섹션(위 스플리터 포함). 에이전트가 하나도 없으면 None.
    pub(super) fn agents_section(
        &self,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let all = self.all_agent_rows();
        if all.is_empty() {
            return None;
        }
        let open = !self.sidebar.collapsed.contains(SECTION_COLLAPSE_KEY);
        let show_idle = self.sidebar.show_idle;
        let groups = grouped(&all, show_idle);
        let visible: usize = groups.iter().map(|g| g.rows.len()).sum();
        let eye = div()
            .id("agents-show-idle")
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .px(sizes.px(4.0))
            .py(sizes.px(2.0))
            .rounded(sizes.px(base::RADIUS_SM))
            .hover(|s| s.bg(colors.hover))
            .tooltip(text_tip(
                vec![tr(if show_idle {
                    "Hide Idle Agents"
                } else {
                    "Show Idle Agents"
                })],
                colors,
            ))
            .on_click(cx.listener(|view, _, _, cx| {
                cx.stop_propagation();
                view.sidebar.show_idle = !view.sidebar.show_idle;
                view.save_sidebar();
                cx.notify();
            }))
            .child(glyph(
                if show_idle { "eye" } else { "eye.slash" },
                f32::from(sizes.px(12.0)),
                if show_idle {
                    colors.accent
                } else {
                    colors.fg_muted
                },
                window,
            ));
        // 머리줄 컨트롤룸 단추(사용자 정정 2026-12-05).
        let board = div()
            .id("agents-control-room")
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .px(sizes.px(4.0))
            .py(sizes.px(2.0))
            .rounded(sizes.px(base::RADIUS_SM))
            .hover(|s| s.bg(colors.hover))
            .tooltip(text_tip(vec![tr("Control Room")], colors))
            .on_click(cx.listener(|view, _, _, cx| {
                cx.stop_propagation();
                view.open_control_room(cx);
            }))
            .child(glyph(
                "rectangle.3.group",
                f32::from(sizes.px(12.0)),
                colors.fg_muted,
                window,
            ));
        let head = div()
            .id("agents-head")
            .flex()
            .flex_none()
            .items_center()
            .gap(sizes.px(7.0))
            .px(sizes.px(8.0))
            .py(sizes.px(5.0))
            .rounded(sizes.px(base::RADIUS_MD))
            .text_size(sizes.px(base::FONT_BODY))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(colors.fg_muted)
            .cursor_pointer()
            .hover(|s| s.bg(colors.hover))
            .on_click(
                cx.listener(|view, _, _, cx| view.toggle_collapse_key(SECTION_COLLAPSE_KEY, cx)),
            )
            .child(glyph(
                "sparkles",
                f32::from(sizes.px(14.0)),
                gpui::rgb(SECTION_ICON).into(),
                window,
            ))
            .child(div().flex_1().min_w(px(0.0)).truncate().child(tr("Agents")))
            .child(
                div()
                    .font_weight(FontWeight::NORMAL)
                    .opacity(0.7)
                    .child(visible.to_string()),
            )
            .child(board)
            .child(eye)
            .child(glyph(
                if open {
                    "chevron.down"
                } else {
                    "chevron.right"
                },
                f32::from(sizes.px(9.0)),
                colors.fg_dim,
                window,
            ));
        // 섹션은 줄지 않는다: 창이 작을 때는 몸통 높이만 `fitted_height` 로 줄인다(머리줄은 그대로).
        let mut section = div()
            .flex()
            .flex_col()
            .flex_none()
            .px(sizes.spacing(2))
            .pb(sizes.px(4.0))
            .child(head);
        if open {
            let shown = self.shown_now();
            let shown_remote = self.shown_remote_terminal();
            let mut rows: Vec<AnyElement> = Vec::new();
            if visible == 0 {
                rows.push(
                    div()
                        .px(sizes.px(12.0))
                        .py(sizes.px(6.0))
                        .text_size(sizes.px(11.0))
                        .text_color(colors.fg_muted)
                        .opacity(0.8)
                        .child(tr(
                            "No agents are working. Use the eye button to show idle ones.",
                        ))
                        .into_any_element(),
                );
            }
            let headed = groups.len() > 1;
            for g in &groups {
                let group_open =
                    !headed || !self.sidebar.collapsed.contains(g.group.collapse_key());
                if headed {
                    rows.push(self.agent_group_head(
                        g.group,
                        g.rows.len(),
                        group_open,
                        colors,
                        sizes,
                        window,
                        cx,
                    ));
                }
                if group_open {
                    for row in &g.rows {
                        let selected = row_selected(row, &shown, shown_remote.as_ref());
                        rows.push(self.agent_row(row, selected, colors, sizes, window, cx));
                        if row.remote.is_some() {
                            continue;
                        }
                        // XITA 하위 작업은 자기 터미널이 없어 부모 행 아래에 단다.
                        for sub in self.subagents_of(row) {
                            rows.push(self.subagent_row(&row.id, &sub, colors, sizes, window, cx));
                        }
                    }
                }
            }
            let measured = self.agents_body_height.clone();
            let content = self.agents_content_height.clone();
            let saved = self.sidebar.section_heights.get(SECTION_KEY).copied();
            // 몸통 높이: 끈 높이가 있으면 그것, 없으면 잰 내용 높이만큼 최대 150. 창이 작아 위 목록이 최소
            // 높이보다 줄어들 처지면 그만큼 몸통을 줄인다(지난 프레임의 목록 여유로, 다음 프레임에 맞아든다).
            let wanted = match saved {
                Some(h) => sizes.px(h),
                None => px(content.get()).min(sizes.px(SECTION_DEFAULT_MAX)),
            };
            let room = f32::from(sizes.px(LIST_MIN));
            let height = px(fitted_height(
                f32::from(wanted),
                measured.get(),
                self.sidebar_list_height.get(),
                room,
            ));
            let inner = div()
                .relative()
                .flex()
                .flex_col()
                .flex_none()
                .children(rows)
                .child(
                    canvas(
                        move |bounds, window, _| {
                            let next = f32::from(bounds.size.height);
                            if (content.replace(next) - next).abs() > 0.5 {
                                window.on_next_frame(|window, _| window.refresh());
                            }
                        },
                        |_, (), _, _| {},
                    )
                    .absolute()
                    .size_full(),
                );
            // 높이는 보통 상자에 명시하고, 스크롤은 그 안을 꽉 채운 상자가 한다.
            let body = div()
                .relative()
                .flex_none()
                .h(height)
                .child(
                    div()
                        .id("agents-body")
                        .size_full()
                        .flex()
                        .flex_col()
                        .overflow_y_scroll()
                        .child(inner),
                )
                .child(
                    canvas(
                        move |bounds, _, _| measured.set(f32::from(bounds.size.height)),
                        |_, (), _, _| {},
                    )
                    .absolute()
                    .size_full(),
                );
            section = section.child(body);
        }
        Some(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .when(open, |d| d.child(self.agents_splitter(colors, sizes, cx)))
                .when(!open, |d| {
                    d.child(div().flex_none().h(px(1.0)).bg(colors.border))
                })
                .child(section)
                .into_any_element(),
        )
    }

    /// 접힌 아이콘 열의 에이전트 배지(구분선 + 배지, 상태 점은 모서리).
    pub(super) fn agents_rail_items(
        &self,
        colors: &UiColors,
        sizes: Sizes,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let rows: Vec<AgentRow> = grouped(&self.all_agent_rows(), self.sidebar.show_idle)
            .into_iter()
            .flat_map(|g| g.rows)
            .collect();
        if rows.is_empty() {
            return Vec::new();
        }
        let shown = self.shown_now();
        let shown_remote = self.shown_remote_terminal();
        let mut items = vec![
            div()
                .flex_none()
                .w(sizes.px(24.0))
                .h(px(1.0))
                .my(sizes.spacing(2))
                .bg(colors.border)
                .into_any_element(),
        ];
        for row in rows {
            let brand = brand(&row.agent);
            let click = row.id.clone();
            let menu = row.id.clone();
            let selected = row_selected(&row, &shown, shown_remote.as_ref());
            let unseen = self.is_agent_unseen(&row);
            let stale = row.remote.as_ref().is_some_and(|r| r.stale);
            let mut tip = vec![row.title.clone()];
            if let Some(remote) = &row.remote {
                tip.push(trf("Machine: %@", &[&remote.machine_name]));
            }
            tip.push(format!("{} · {}", brand.name, tr(row.group.label())));
            if stale {
                tip.push(tr("Last known state (not connected)"));
            }
            if unseen {
                tip.push(tr("Not looked at yet"));
            }
            items.push(
                div()
                    .id(SharedString::from(format!("agent-rail-{}", row.id)))
                    .relative()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(sizes.px(34.0))
                    .rounded(sizes.px(9.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(colors.hover))
                    .when(selected, |r| r.bg(colors.accent_soft))
                    .when(unseen, |r| r.border_1().border_color(colors.accent))
                    .when(stale, |r| r.opacity(STALE_OPACITY))
                    .tooltip(text_tip(tip, colors))
                    .on_click(cx.listener(move |view, _, _, cx| view.open_agent_row(&click, cx)))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            view.open_agent_menu(menu.clone(), event.position, window, cx);
                        }),
                    )
                    .child(badge(&row.agent, 22.0, sizes))
                    .child(
                        div()
                            .absolute()
                            .top(sizes.px(3.0))
                            .right(sizes.px(5.0))
                            .child(status_dot(
                                row.group,
                                unseen,
                                colors,
                                sizes,
                                self.dot_opacity(),
                            )),
                    )
                    .into_any_element(),
            );
        }
        items
    }
}

/// `tabs` 에서 터미널 `id` 를 가진 페인을 찾아 `focused_pane` 으로 옮기고 탭 id 를 돌려준다.
/// 같은 탭의 다른 페인이 확대(zoom)돼 있으면 목표 페인이 가려지지 않도록 줌을 푼다.
fn focus_terminal_pane(
    tabs: &mut [super::model::state::Tab],
    id: &str,
) -> Option<beamlink_protocol::Uuid> {
    tabs.iter_mut().find_map(|t| {
        let pane = t
            .root
            .leaves()
            .into_iter()
            .find(|(_, c)| c.terminal_id() == Some(id))
            .map(|(p, _)| p)?;
        t.focused_pane = Some(pane);
        if t.zoomed_pane.is_some_and(|z| z != pane) {
            t.zoomed_pane = None;
        }
        Some(t.id)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::model::projects::ProjectList;
    use crate::workspace::model::worktrees::parse_worktrees;
    use crate::workspace::view::Loaded;

    fn view() -> WorkspaceView {
        let mut projects = ProjectList::default();
        projects.add("/r/alpha", "/h", 1.0);
        projects.add("/r/beta", "/h", 2.0);
        let mut view = WorkspaceView::new(Loaded {
            settings: Default::default(),
            catalog: crate::workspace::style::catalog::Catalog::built_in(),
            arrangement: Default::default(),
            projects,
            sidebar: Default::default(),
            home: "/h".into(),
            state_dir: None,
        });
        view.worktrees.insert(
            "/r/alpha".into(),
            parse_worktrees(
                "worktree /r/alpha\nHEAD 1\nbranch refs/heads/main\n\nworktree /r/alpha.worktrees/feat\nHEAD 1\nbranch refs/heads/feat\n\n",
            ),
        );
        view.runtime_connected = true;
        view.sessions.apply_list(
            &beamlink_protocol::parse_json(
                br#"{"terminals": [
                    {"terminalId": "w1", "agent": "xita", "status": "working", "title": "refactor login", "cwd": "/r/alpha"},
                    {"terminalId": "w2", "agent": "claude", "status": "idle", "cwd": "/r/alpha.worktrees/feat/src"},
                    {"terminalId": "w3", "agent": "xita", "status": "blocked", "title": "cleanup", "cwd": "/r/beta"},
                    {"terminalId": "w4", "cwd": "/r/beta"},
                    {"terminalId": "w5", "agent": "codex", "status": "done", "cwd": "/elsewhere"}
                ]}"#,
            )
            .unwrap(),
        );
        view
    }

    /// (id, 묶음, 제목, 프로젝트, 브랜치).
    type Summary<'a> = (
        &'a str,
        AgentGroup,
        &'a str,
        Option<&'a str>,
        Option<&'a str>,
    );

    #[test]
    fn rows_come_from_agent_sessions_with_their_project_and_branch() {
        let mut view = view();
        let rows = view.agent_rows();
        let summary: Vec<Summary> = rows
            .iter()
            .map(|r| {
                (
                    r.id.as_str(),
                    r.group,
                    r.title.as_str(),
                    r.project.as_deref(),
                    r.branch.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                (
                    "w1",
                    AgentGroup::Working,
                    "refactor login",
                    Some("alpha"),
                    None
                ),
                ("w2", AgentGroup::Idle, "alpha", Some("alpha"), Some("feat")),
                ("w3", AgentGroup::Waiting, "cleanup", Some("beta"), None),
                ("w5", AgentGroup::Idle, "Codex", None, None),
            ],
            "plain shells have no row; a session outside every folder has no project"
        );
        // 사용자 이름이 제목을 이긴다.
        view.sidebar
            .agent_aliases
            .insert("w3".into(), "review bot".into());
        let rows = view.agent_rows();
        let w3 = rows.iter().find(|r| r.id == "w3").unwrap();
        assert_eq!((w3.title.as_str(), w3.named), ("review bot", true));
        assert_eq!(w3.own_title.as_deref(), Some("cleanup"));
        // 활동: alpha 는 작업 중, beta 는 입력 대기, feat 워크트리는 대기라 없음.
        view.agents_now = rows;
        assert_eq!(
            view.folder_activity(|f| f == "/r/alpha"),
            Some(AgentGroup::Working)
        );
        assert_eq!(
            view.folder_activity(|f| f.starts_with("/r/")),
            Some(AgentGroup::Waiting),
            "most urgent wins"
        );
        assert_eq!(view.folder_activity(|f| f.ends_with("/feat")), None);
        // 런타임과 끊기면 행이 없다.
        view.runtime_connected = false;
        assert!(view.agent_rows().is_empty());
    }

    #[test]
    fn the_wave_goes_up_and_back_over_one_period() {
        let period = Duration::from_millis(1000);
        assert_eq!(wave(Duration::ZERO, period), 0.0);
        assert!((wave(Duration::from_millis(500), period) - 1.0).abs() < 1e-6);
        assert!((wave(Duration::from_millis(1000), period)).abs() < 1e-6);
        let quarter = wave(Duration::from_millis(250), period);
        assert!((quarter - 0.5).abs() < 1e-6, "{quarter}");
    }

    /// 다른 머신 행은 id 가 머신으로 감싸져 이 Mac 의 같은 터미널 id 와 섞이지 않고, 선택은 (머신, 터미널)로 본다.
    #[test]
    fn remote_rows_are_selected_by_machine_and_terminal() {
        let local = AgentRow {
            id: "w1".into(),
            agent: "claude".into(),
            group: AgentGroup::Working,
            title: "a".into(),
            named: false,
            own_title: None,
            folder: None,
            project: None,
            branch: None,
            remote: None,
        };
        let remote = AgentRow {
            id: remote_agent_id("M1", "w1"),
            remote: Some(RemoteAgent {
                machine: "M1".into(),
                machine_name: "Office".into(),
                terminal: "w1".into(),
                folder: "/Users/me".into(),
                stale: false,
            }),
            ..local.clone()
        };
        assert_ne!(local.id, remote.id);
        let shown = vec!["w1".to_string()];
        assert!(row_selected(&local, &shown, None));
        assert!(
            !row_selected(&remote, &shown, None),
            "이 Mac 의 w1 을 보고 있을 뿐"
        );
        let on_remote = ("M1".to_string(), "w1".to_string());
        assert!(row_selected(&remote, &[], Some(&on_remote)));
        let other = ("M2".to_string(), "w1".to_string());
        assert!(!row_selected(&remote, &[], Some(&other)));
    }

    #[test]
    fn focus_terminal_pane_clears_zoom_on_other_pane() {
        use crate::workspace::model::layout::{Axis, Node, PaneContent};
        use crate::workspace::model::state::Tab;
        let id = beamlink_protocol::Uuid::from_u128;
        let pane_a = id(1);
        let pane_b = id(2);
        let tab_id = id(10);
        let root = Node::Split {
            id: id(3),
            axis: Axis::Horizontal,
            ratio: 0.5,
            first: Box::new(Node::leaf(pane_a, PaneContent::Terminal("w1".into()))),
            second: Box::new(Node::leaf(pane_b, PaneContent::Terminal("w2".into()))),
        };
        let mut tab = Tab::new(tab_id, root, Some("/r/alpha".into()));
        tab.focused_pane = Some(pane_a);
        tab.zoomed_pane = Some(pane_a);
        let mut tabs = vec![tab];

        // 다른 페인(pane_a)이 확대된 상태에서 w2 로 포커스하면 줌이 해제된다.
        assert_eq!(focus_terminal_pane(&mut tabs, "w2"), Some(tab_id));
        assert_eq!(tabs[0].focused_pane, Some(pane_b));
        assert_eq!(tabs[0].zoomed_pane, None);

        // 목표 페인 자신이 확대된 상태라면 줌을 유지한다.
        tabs[0].zoomed_pane = Some(pane_b);
        assert_eq!(focus_terminal_pane(&mut tabs, "w2"), Some(tab_id));
        assert_eq!(tabs[0].focused_pane, Some(pane_b));
        assert_eq!(tabs[0].zoomed_pane, Some(pane_b));
    }
}
