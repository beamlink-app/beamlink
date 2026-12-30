//! 워크스페이스 요청을 런타임 세션으로.
//!
//! - 새 탭·옆 탭: `terminal.create {cwd: 지금 폴더, cols 100, rows 30}` → 응답의 id 로 탭을 만들어
//!   고른다. 이 Mac 이 만든 세션(createdHere)·생성 폴더(sessionScopes)를 기록한다. 실패는 알림.
//! - 분할: 포커스 세션의 cwd(없으면 탭 폴더)에서 만들어 그 페인을 나눈다. 새 페인 포커스, 확대 해제.
//! - 닫기 입구(×·휠·⌘W·⇧⌘W·메뉴): 지우기 전에, 다른 탭에 안 남는 세션이 있으면 정책
//!   (`workspace.closeTabSessions`, 매번 UserDefaults 에서 읽음): ask = 시트(세션 종료 / 탭만 닫기 /
//!   취소, 이 선택 기억하기), keep = 닫고 dismissedSessions 에 기록, end = 닫고 `terminal.close`.
//!   시트는 한 번에 하나.
//! - 목록·닫힘을 받으면: 죽은 세션의 페인을 정리(prune)하고, 설정이 켜져 있으면 탭 없는 남의 세션을
//!   그 폴더 탭 끝에 붙인다(adopt, 선택은 그대로). 둘 다 목록을 받은 뒤·복원 중 아닐 때·연결돼
//!   있을 때만. 방금 만들어 아직 목록에 없는 세션은 살아 있는 것으로 본다.
//! - 배치 디스크 저장은 뷰가 그릴 때 바뀐 것만 쓴다(`view.rs` `persist_layout`).

use std::collections::HashSet;

use beamlink_protocol::{Json, Uuid};
use gpui::{AnyWindowHandle, Context};

use crate::gui_client::ClientError;
use crate::l10n::tr;
use crate::macos::UserDefaults;
use crate::settings::{CLOSE_TAB_SESSIONS_KEY, OPEN_OTHER_DEVICE_SESSIONS_KEY};

use super::model::layout::{Direction, Node, PaneContent};
use super::model::sessions::{orphaned_remote_terminals, orphaned_terminals};
use super::model::state::Tab;
use super::view::{WorkspaceRequest, WorkspaceView};

/// 새 세션 크기.
pub(super) const NEW_COLS: u16 = 100;
pub(super) const NEW_ROWS: u16 = 30;

/*
 * 원격 머신 세션 정리에서 방금 만든 세션 빼기 (원격 머신 5단계 결함)
 *
 * 변경 전 정책 - 원격 머신 목록(List)·닫힘(Closed)을 받으면 그 목록에 없는 원격 탭을 바로 지웠다. 이 Mac 세션과
 *   달리 "만들었지만 아직 목록에 없음" 보호가 없었다.
 * 변경 후 정책 - 이 창이 그 머신에 만든 세션은 그 머신 목록에 처음 나타날 때까지 살아 있는 것으로 본다(이 Mac 의
 *   `not_listed_yet` 과 같은 규칙). 목록에 나타나거나 닫힘을 받으면 기록에서 지운다.
 * 변경 이유 - 원격 탭을 보다가 새 탭을 누르면 탭이 탭 목록에 안 보였다 — 세션이 생기기 전에 받은
 *   목록이 뒤늦게 와 방금 만든 탭을 지웠고, 세션은 원격에 살아 있어 사이드바에만 보였다.
 * 영향 범위 - 원격 머신 탭 정리. 이 Mac 탭 정리는 그대로.
 */
/// 원격 머신 `machine` 의 탭을 정리할 때 살아 있다고 볼 세션: 그 머신 목록 `listed` + 이 창이 만들었지만 아직
/// 목록에 안 온 것. 목록에 나타난 것과 `closed` 는 기록에서 지운다.
pub(super) fn remote_alive(
    machine: &str,
    listed: &HashSet<String>,
    closed: Option<&str>,
    not_listed_yet: &mut HashSet<(String, String)>,
) -> HashSet<String> {
    // 보호는 목록(List)이 그 세션을 보여 줄 때만 푼다. 다른 세션의 닫힘 때 풀면, 생성 이벤트로 표에만 들어온 세션이
    // 뒤늦게 온 옛 목록에 지워질 수 있다.
    not_listed_yet.retain(|(m, id)| {
        m != machine
            || match closed {
                Some(closed) => id != closed,
                None => !listed.contains(id),
            }
    });
    listed
        .iter()
        .cloned()
        .chain(
            not_listed_yet
                .iter()
                .filter(|(m, _)| m == machine)
                .map(|(_, id)| id.clone()),
        )
        .collect()
}

/// 만든 세션을 어디에 둘지.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    /// 폴더 탭 끝에 새 탭.
    End,
    /// 폴더 탭 끝에 새 탭을 두되 보던 탭을 그대로 둔다(라이브 캔버스가 켜는 개발 서버).
    Behind,
    /// `anchor` 탭 옆(오른쪽이면 true)에 새 탭.
    Beside { anchor: Uuid, right: bool },
    /// 그 탭의 그 페인을 `edge` 쪽으로 나눠.
    Split {
        tab: Uuid,
        pane: Uuid,
        edge: Direction,
    },
}

/// 진행 중인 생성 요청.
#[derive(Debug, Clone)]
pub struct PendingCreate {
    pub token: u64,
    pub folder: Option<String>,
    pub cwd: Option<String>,
    pub placement: Placement,
    /// 제자리 다시 시작: 이 세션을 보여 주던 페인을 새 세션으로 바꾸고 옛 세션을 닫는다.
    pub replaces: Option<String>,
    /// 만든 세션 id 를 이 꼬리표로 기억한다(작성 도우미 실행 id).
    pub tag: Option<String>,
    /// 이슈 실행이면 Agents 행 이름(`#번호 제목`).
    pub issue: Option<String>,
    /// 원격 머신에 만든 세션이면 그 머신 id(답은 그 머신의 세션 공급에서 온다).
    pub machine: Option<String>,
}

/// 닫으면 어느 탭에도 남지 않는 세션: 이 Mac 세션 id 와 원격 (머신, id).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Orphans {
    local: Vec<String>,
    remote: Vec<(String, String)>,
}

impl Orphans {
    fn is_empty(&self) -> bool {
        self.local.is_empty() && self.remote.is_empty()
    }
}

/// 확인을 기다리는 닫기.
#[derive(Debug, Clone, PartialEq, Eq)]
enum CloseTarget {
    Tabs(Vec<Uuid>),
    Pane { tab: Uuid, pane: Uuid },
}

/// 이 창의 세션 요청 상태.
#[derive(Default)]
pub struct SessionRequests {
    pub next_token: u64,
    pub pending: Vec<PendingCreate>,
    /// 이 Mac 이 만든 세션(자동 탭 제외).
    pub created_here: HashSet<String>,
    /// 만들었지만 아직 목록에 안 온 세션(정리 제외).
    pub not_listed_yet: HashSet<String>,
    /// 원격 머신에 만들었지만 그 머신 목록에 아직 안 온 세션 (머신, 세션) — 원격 정리 제외.
    pub remote_not_listed_yet: HashSet<(String, String)>,
    pub prompt_open: bool,
    /// 확인창을 띄울 창(첫 그리기 때).
    pub window: Option<AnyWindowHandle>,
    /// 다시 시작 중인 세션(같은 세션을 두 번 바꾸지 않게).
    pub restarting: HashSet<String>,
    /// 다음 `send_create` 에 붙일 꼬리표(한 번 쓰면 비운다).
    pub next_tag: Option<String>,
    /// 꼬리표 → 만든 세션 id(작성 도우미 실행 id → 그 에이전트 세션).
    pub tagged: std::collections::HashMap<String, String>,
    /// 다음 `send_create` 의 이슈 이름(한 번 쓰면 비운다).
    pub next_issue: Option<String>,
    /// 세션 id → 이슈 실행 이름(Agents 행 제목).
    pub issue_names: std::collections::HashMap<String, String>,
}

/// `terminal.create` 요청 필드(새 크기 + 있으면 cwd·이름·명령). 빈 명령은 싣지 않는다.
pub(super) fn create_fields(
    cwd: Option<String>,
    label: Option<String>,
    command: Option<String>,
) -> Vec<(String, Json)> {
    let mut fields = vec![
        ("cols".to_string(), Json::Number(NEW_COLS.to_string())),
        ("rows".to_string(), Json::Number(NEW_ROWS.to_string())),
    ];
    if let Some(cwd) = cwd {
        fields.push(("cwd".to_string(), Json::String(cwd)));
    }
    if let Some(label) = label {
        fields.push(("label".to_string(), Json::String(label)));
    }
    if let Some(command) = command.filter(|c| !c.trim().is_empty()) {
        fields.push(("command".to_string(), Json::String(command)));
    }
    fields
}

pub(super) fn error_text(error: &ClientError) -> String {
    match error {
        ClientError::Runtime { message, .. } => message.clone(),
        _ => tr("The terminal runtime is not reachable."),
    }
}

impl WorkspaceView {
    /// 뷰 자신의 요청을 받는다(창이 처음 그려질 때 한 번).
    pub(super) fn start_requests(&mut self, window: AnyWindowHandle, cx: &mut Context<Self>) {
        if self.requests.window.is_some() {
            return;
        }
        self.requests.window = Some(window);
        cx.subscribe_self(|view, request: &WorkspaceRequest, cx| {
            view.handle_request(request.clone(), cx);
        })
        .detach();
    }

    /*
     * 원격 폴더의 새 탭·분할 (원격 머신 5단계)
     *
     * 변경 전 정책 - 새 탭·옆 탭·분할은 늘 이 Mac 런타임에 `terminal.create {cwd: 지금 폴더}` 를 보냈다.
     * 변경 후 정책 - 지금 폴더가 원격 머신 폴더(`machine:<id>:<폴더>` 범위)면 그 머신에 `terminal.create {cwd: 그 폴더}`
     *   를 보내고, 답이 오면 같은 배치 규칙으로 원격 터미널 페인을 둔다. 원격 탭을 나누면 그 세션의 cwd(모르면 탭
     *   폴더)에서 같은 머신에 만든다.
     * 변경 이유 - 원격 머신에서 새 세션(사용자 확정 범위 2).
     * 영향 범위 - 원격 범위의 새 탭·분할. 이 Mac 범위는 그대로.
     */
    fn handle_request(&mut self, request: WorkspaceRequest, cx: &mut Context<Self>) {
        let folder = self
            .arrangement
            .active_scope
            .clone()
            .filter(|s| !s.is_empty());
        if let Some((machine, remote)) = folder
            .as_deref()
            .and_then(super::machine_hub::parse_remote_scope)
            .map(|(m, f)| (m.to_string(), f.to_string()))
        {
            let placement = match &request {
                WorkspaceRequest::NewTab => Some(Placement::End),
                WorkspaceRequest::NewTabBeside { anchor, right } => Some(Placement::Beside {
                    anchor: *anchor,
                    right: *right,
                }),
                WorkspaceRequest::SplitPane { tab, pane, edge } => Some(Placement::Split {
                    tab: *tab,
                    pane: *pane,
                    edge: *edge,
                }),
                _ => None,
            };
            if let Some(placement) = placement {
                let cwd = match placement {
                    Placement::Split { tab, pane, .. } => self
                        .arrangement
                        .tabs
                        .iter()
                        .find(|t| t.id == tab)
                        .and_then(|t| t.root.content(pane))
                        .and_then(|c| c.remote_terminal())
                        .and_then(|(m, id)| self.remote_session(m, id))
                        .and_then(|s| s.cwd),
                    _ => None,
                }
                .unwrap_or(remote);
                self.send_remote_create(&machine, cwd, folder, placement, cx);
                return;
            }
        }
        match request {
            WorkspaceRequest::NewTab => {
                self.create_session(folder.clone(), folder, Placement::End, cx)
            }
            WorkspaceRequest::NewTabBeside { anchor, right } => {
                self.create_session(
                    folder.clone(),
                    folder,
                    Placement::Beside { anchor, right },
                    cx,
                );
            }
            WorkspaceRequest::SplitPane { tab, pane, edge } => {
                let Some(t) = self.arrangement.tabs.iter().find(|t| t.id == tab) else {
                    return;
                };
                let scope = t.scope.clone();
                // 포커스 세션의 cwd, 모르면 탭 폴더.
                let cwd = t
                    .root
                    .terminal_id(pane)
                    .and_then(|id| self.sessions.get(id))
                    .and_then(|s| s.cwd.clone())
                    .or_else(|| scope.clone());
                self.create_session(cwd, scope, Placement::Split { tab, pane, edge }, cx);
            }
            // 닫기 정책은 지우기 전에 입구에서 정했다. 배치 저장은 다음 그리기에서(`persist_layout`).
            WorkspaceRequest::TabClosed(_)
            | WorkspaceRequest::PaneClosed(_)
            | WorkspaceRequest::LayoutChanged(_) => {}
        }
    }

    /// `terminal.create` 를 보낸다. 답은 세션 피드 채널로 [`Self::finish_create`] 에.
    fn create_session(
        &mut self,
        cwd: Option<String>,
        folder: Option<String>,
        placement: Placement,
        cx: &mut Context<Self>,
    ) {
        self.send_create(cwd, folder, placement, None, None, None, cx);
    }

    /// `command` 는 새 셸에 바로 입력할 명령(워크트리 setup — 런타임이 셸에 넣어 출력이
    /// 그 세션에 보인다).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn send_create(
        &mut self,
        cwd: Option<String>,
        folder: Option<String>,
        placement: Placement,
        label: Option<String>,
        command: Option<String>,
        replaces: Option<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(feed) = self.session_feed.clone().filter(|_| self.runtime_connected) else {
            self.report_problem(
                super::toast::ProblemKind::Error,
                tr("Couldn't create a session"),
                Some(tr("The terminal runtime is not reachable.")),
                cx,
            );
            return false;
        };
        self.requests.next_token += 1;
        let token = self.requests.next_token;
        self.requests.pending.push(PendingCreate {
            token,
            folder,
            cwd: cwd.clone(),
            placement,
            replaces,
            tag: self.requests.next_tag.take(),
            issue: self.requests.next_issue.take(),
            machine: None,
        });
        feed.create(create_fields(cwd, label, command), token);
        true
    }

    /*
     * 화면을 열 수 없는 세션 다시 시작(현행 WorkspaceStore.restartSession)
     *
     * 같은 폴더(세션 소속 폴더, 없으면 지금 폴더)·같은 이름으로 새 셸을 만들고, 옛 세션을 보여 주던 페인을
     * 모두 새 세션으로 바꾼 뒤 옛 세션을 닫는다. 이름은 사용자가 붙인 것(비어 있지 않고 id 와 다를 때)만
     * 넘긴다. 프로세스 없이 복원된 세션은 열 때 자동으로, 그 밖의 세션은 복구 오버레이 단추로만 이 길을
     * 탄다(살아 있는 프로세스가 있을 수 있어서).
     */
    pub(super) fn restart_session(&mut self, old: &str, cx: &mut Context<Self>) {
        if self.requests.restarting.contains(old) {
            return;
        }
        let index = self.folder_index();
        let session = self.sessions.get(old).cloned();
        let folder = session
            .as_ref()
            .and_then(|s| self.session_folder(&index, s));
        let scope = self
            .arrangement
            .active_scope
            .clone()
            .filter(|s| !s.is_empty());
        let cwd = session
            .as_ref()
            .and_then(|s| s.cwd.clone())
            .or_else(|| folder.clone())
            .or(scope);
        let label = session
            .as_ref()
            .and_then(|s| s.label.clone())
            .filter(|l| !l.is_empty() && l != old);
        if self.send_create(
            cwd,
            folder,
            Placement::End,
            label,
            None,
            Some(old.to_string()),
            cx,
        ) {
            self.requests.restarting.insert(old.to_string());
            cx.notify();
        }
    }

    /// 생성 응답(피드 채널에서, 목록 갱신과 같은 순서).
    pub(super) fn finish_create(
        &mut self,
        token: u64,
        result: Result<String, ClientError>,
        cx: &mut Context<Self>,
    ) {
        let Some(at) = self.requests.pending.iter().position(|p| p.token == token) else {
            return;
        };
        let pending = self.requests.pending.remove(at);
        if let Some(old) = &pending.replaces {
            self.requests.restarting.remove(old);
            cx.notify();
        }
        let id = match result {
            Ok(id) if !id.is_empty() => id,
            // 답에 세션 id 가 없다: 조용히 넘기면 세션은 생겼는데 탭만 없는 상태가 된다 — 알린다.
            Ok(_) => {
                self.report_problem(
                    super::toast::ProblemKind::Error,
                    tr("Couldn't create a session"),
                    None,
                    cx,
                );
                return;
            }
            Err(error) => {
                self.report_problem(
                    super::toast::ProblemKind::Error,
                    tr("Couldn't create a session"),
                    Some(error_text(&error)),
                    cx,
                );
                return;
            }
        };
        // 원격 머신 세션: 이 Mac 세션 표·소속 기록은 건드리지 않고 원격 페인만 둔다. 그 머신 목록에 오기 전에
        // 받은 옛 목록이 이 탭을 지우지 않게 "아직 목록에 없음"으로 적어 둔다([`remote_alive`]).
        let leaf_content = match pending.machine.clone() {
            Some(machine) => {
                self.requests
                    .remote_not_listed_yet
                    .insert((machine.clone(), id.clone()));
                PaneContent::RemoteTerminal {
                    machine,
                    id: id.clone(),
                }
            }
            None => {
                self.note_created_here(&pending, &id);
                PaneContent::Terminal(id.clone())
            }
        };
        if pending.machine.is_none()
            && let Some(old) = pending.replaces
        {
            // 제자리 다시 시작: 페인을 바꿔 끼우고 옛 세션을 닫는다(탭은 새로 만들지 않는다).
            self.arrangement.replace_terminal(&old, &id);
            self.stream_failures.remove(&old);
            if let Some(feed) = &self.session_feed {
                feed.close_terminal(&old);
            }
            cx.notify();
            return;
        }
        let mut random = beamlink_host::SystemRandom;
        let new_pane = beamlink_host::random_uuid(&mut random);
        let leaf = Node::leaf(new_pane, leaf_content);
        self.place_created(
            pending.placement,
            pending.folder.clone(),
            leaf,
            new_pane,
            cx,
        );
    }

    /// 이 Mac 에서 만든 세션의 기록(createdHere·소속 폴더·꼬리표·요청 cwd).
    fn note_created_here(&mut self, pending: &PendingCreate, id: &str) {
        let id = id.to_string();
        self.requests.created_here.insert(id.clone());
        self.requests.not_listed_yet.insert(id.clone());
        if let Some(tag) = &pending.tag {
            self.requests.tagged.insert(tag.clone(), id.clone());
        }
        if let Some(issue) = &pending.issue {
            self.requests.issue_names.insert(id.clone(), issue.clone());
        }
        if let Some(folder) = &pending.folder {
            self.arrangement
                .session_scopes
                .get_or_insert_with(Default::default)
                .insert(id.clone(), folder.clone());
        }
        // 실제 cwd 는 다음 상태에야 오므로 요청 cwd 를 먼저 보인다.
        self.sessions.note_created(&id, pending.cwd.clone());
    }

    /// 만든 세션의 페인을 배치 규칙대로 둔다(새 탭·옆 탭·분할).
    fn place_created(
        &mut self,
        placement: Placement,
        folder: Option<String>,
        leaf: Node,
        new_pane: Uuid,
        cx: &mut Context<Self>,
    ) {
        let mut random = beamlink_host::SystemRandom;
        match placement {
            Placement::Split { tab, pane, edge } => {
                let split_id = beamlink_host::random_uuid(&mut random);
                if let Some(t) = self.arrangement.tabs.iter_mut().find(|t| t.id == tab)
                    && t.root.split(pane, edge, leaf, split_id)
                {
                    t.focused_pane = Some(new_pane);
                    t.zoomed_pane = None;
                    cx.emit(WorkspaceRequest::LayoutChanged(tab));
                }
                cx.notify();
            }
            Placement::End | Placement::Behind | Placement::Beside { .. } => {
                let tab_id = beamlink_host::random_uuid(&mut random);
                let mut tab = Tab::new(tab_id, leaf, folder);
                tab.focused_pane = Some(new_pane);
                let at = match placement {
                    Placement::Beside { anchor, right } => self
                        .arrangement
                        .tabs
                        .iter()
                        .position(|t| t.id == anchor)
                        .map(|i| if right { i + 1 } else { i }),
                    _ => None,
                };
                let scope = tab.scope.clone();
                match at {
                    Some(i) => self.arrangement.tabs.insert(i, tab),
                    None => self.arrangement.tabs.push(tab),
                }
                if placement == Placement::Behind {
                    cx.notify();
                    return;
                }
                // 고른 탭은 폴더마다 기억한다. 답이 오기 전에 다른 폴더로 갔으면 그 폴더의 선택은 건드리지 않고, 요청한
                // 폴더로 돌아왔을 때 새 탭이 골라져 있게 한다.
                let here = self
                    .arrangement
                    .active_scope
                    .clone()
                    .filter(|s| !s.is_empty());
                if here == scope {
                    self.select_tab(tab_id, cx);
                } else {
                    self.arrangement.select(tab_id, scope.as_deref());
                    cx.notify();
                }
            }
        }
    }

    // ── 닫기 입구 ────────────────────────────────────────────────

    /*
     * 원격 탭 닫기 정책 (원격 머신 5단계 남은 위험)
     *
     * 변경 전 정책 - 닫기 정책(묻기·탭만 닫기·세션 끝내기)은 이 Mac 세션만 셌다. 원격 터미널 탭은 묻지 않고 닫혔고
     *   원격 세션은 그 머신에 남았다.
     * 변경 후 정책 - 다른 탭에 남지 않는 원격 세션도 같은 정책을 따른다: 묻기 시트에 이름이 같이 오르고, "세션 종료"면
     *   그 머신 공급으로 `terminal.close`. "탭만 닫기"는 원격 세션을 그대로 둔다(원격 세션은 이 Mac 이 자동으로 탭을
     *   열지 않으므로 닫은 기록은 남기지 않는다).
     * 변경 이유 - 원격 탭도 로컬과 같은 닫기 확인·동작(사용자 확정 "어느 머신에 앉든 같은 작업 환경").
     * 영향 범위 - 원격 터미널 페인이 있는 탭·페인 닫기.
     */
    /// 탭 닫기 입구.
    pub(super) fn close_tabs(&mut self, tabs: &[Uuid], cx: &mut Context<Self>) {
        let orphans = Orphans {
            local: orphaned_terminals(&self.arrangement, tabs, None),
            remote: orphaned_remote_terminals(&self.arrangement, tabs, None),
        };
        self.close_with_policy(CloseTarget::Tabs(tabs.to_vec()), orphans, cx);
    }

    /// 페인 닫기 입구.
    pub(super) fn close_pane(&mut self, tab: Uuid, pane: Uuid, cx: &mut Context<Self>) {
        let orphans = Orphans {
            local: orphaned_terminals(&self.arrangement, &[], Some((tab, pane))),
            remote: orphaned_remote_terminals(&self.arrangement, &[], Some((tab, pane))),
        };
        self.close_with_policy(CloseTarget::Pane { tab, pane }, orphans, cx);
    }

    fn close_with_policy(&mut self, target: CloseTarget, orphans: Orphans, cx: &mut Context<Self>) {
        if orphans.is_empty() {
            self.finish_close(&target, &orphans, false, cx);
            return;
        }
        let policy =
            crate::launch::Preferences::string(&UserDefaults::standard(), CLOSE_TAB_SESSIONS_KEY);
        match policy.as_deref() {
            Some("keep") => self.finish_close(&target, &orphans, false, cx),
            Some("end") => self.finish_close(&target, &orphans, true, cx),
            _ => self.ask_close(target, orphans, cx),
        }
    }

    fn ask_close(&mut self, target: CloseTarget, orphans: Orphans, cx: &mut Context<Self>) {
        if self.requests.prompt_open {
            return;
        }
        let Some(window) = self.requests.window else {
            return;
        };
        let mut names: Vec<String> = orphans
            .local
            .iter()
            .map(|id| {
                self.sessions
                    .get(id)
                    .and_then(|s| s.display_name())
                    .unwrap_or_else(|| tr("Shell"))
            })
            .collect();
        names.extend(orphans.remote.iter().map(|(machine, id)| {
            let name = self
                .remote_session(machine, id)
                .and_then(|s| s.display_name())
                .unwrap_or_else(|| tr("Shell"));
            match self.machine_name(machine) {
                Some(host) => format!("{name} ({host})"),
                None => name,
            }
        }));
        let alert = crate::alerts::end_sessions(&names);
        self.requests.prompt_open = true;
        let view = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let app = cx.clone();
            let shown = window.update(cx, |_, window, _| {
                let view = view.clone();
                alert.show_remembering(window, move |choice, remember| {
                    let target = target.clone();
                    let orphans = orphans.clone();
                    let _ = view.update(&mut app.clone(), |view, cx| {
                        view.requests.prompt_open = false;
                        let end = match choice {
                            0 => true,
                            1 => false,
                            _ => return,
                        };
                        if remember {
                            UserDefaults::standard().set_string(
                                CLOSE_TAB_SESSIONS_KEY,
                                if end { "end" } else { "keep" },
                            );
                        }
                        view.finish_close(&target, &orphans, end, cx);
                    });
                })
            });
            if !matches!(shown, Ok(true)) {
                let _ = view.update(cx, |view, _| view.requests.prompt_open = false);
            }
        })
        .detach();
    }

    /// 지우고, 정책대로 세션을 끝내거나(end) 탭만 닫은 것으로 기록한다(keep).
    fn finish_close(
        &mut self,
        target: &CloseTarget,
        orphans: &Orphans,
        end: bool,
        cx: &mut Context<Self>,
    ) {
        match target {
            CloseTarget::Tabs(tabs) => self.remove_tabs(tabs, cx),
            CloseTarget::Pane { tab, pane } => self.remove_pane(*tab, *pane, cx),
        }
        if orphans.is_empty() {
            return;
        }
        if end {
            if let Some(feed) = self.session_feed.clone() {
                for id in &orphans.local {
                    feed.close_terminal(id);
                }
            }
            // 원격 세션은 그 머신 공급으로 끝낸다(끊겨 있으면 그 머신에 남는다).
            for (machine, id) in &orphans.remote {
                if let Some(feed) = self.feed_for(Some(machine)) {
                    feed.close_terminal(id);
                }
            }
        } else if !orphans.local.is_empty() {
            let dismissed = self
                .arrangement
                .dismissed_sessions
                .get_or_insert_with(Vec::new);
            for id in &orphans.local {
                if !dismissed.contains(id) {
                    dismissed.push(id.clone());
                }
            }
            dismissed.sort();
        }
        cx.notify();
    }

    // ── 목록을 받은 뒤: 정리·자동 탭 ──────────────────────────

    /// 세션 목록이 바뀐 뒤 부른다.
    /*
     * 자동 탭에서 퀵 터미널 세션 빼기
     *
     * 변경 전 정책 - 탭에 없고, 물리지 않았고, 이 창이 만들지 않은 세션은 모두 자동으로 탭을 줬다.
     * 변경 후 정책 - 그중 퀵 터미널 패널이 쓰는 세션(`quick_terminal::claims`)은 빼고 준다.
     * 변경 이유 - 패널은 자기 연결로 세션을 만들어 이 창에는 다른 기기 세션처럼 보인다 — 패널을 열 때마다
     *   워크스페이스에 탭이 생기면 안 된다.
     * 영향 범위 - 다른 기기 세션 자동 탭만. 정리·피커·폰 표시는 그대로.
     */
    pub(super) fn sessions_changed(&mut self, cx: &mut Context<Self>) {
        if !self.sessions.loaded || self.sessions.restoring || !self.runtime_connected {
            return;
        }
        // 목록에 들어온 것은 더는 "아직" 이 아니다.
        let listed: HashSet<String> = self.sessions.sessions.keys().cloned().collect();
        self.requests
            .not_listed_yet
            .retain(|id| !listed.contains(id));
        let alive: HashSet<String> = listed
            .iter()
            .chain(self.requests.not_listed_yet.iter())
            .cloned()
            .collect();
        self.arrangement.prune(&alive);
        // 끝난 세션에 붙인 에이전트 이름도 지운다(파일이 끝없이 자라지 않게).
        let aliases = self.sidebar.agent_aliases.len();
        self.sidebar
            .agent_aliases
            .retain(|id, _| alive.contains(id));
        if self.sidebar.agent_aliases.len() != aliases {
            self.save_sidebar();
        }

        let open_others = crate::launch::Preferences::bool(
            &UserDefaults::standard(),
            OPEN_OTHER_DEVICE_SESSIONS_KEY,
        )
        .unwrap_or(true);
        if open_others {
            let shown = self.arrangement.shown_terminals();
            let dismissed = self
                .arrangement
                .dismissed_sessions
                .clone()
                .unwrap_or_default();
            let mut adopt =
                self.sessions
                    .adoptable(&shown, &dismissed, &self.requests.created_here);
            // 퀵 터미널 패널의 세션은 탭으로 열지 않는다(`quick_terminal::claims`).
            adopt.retain(|id| {
                !self
                    .sessions
                    .get(id)
                    .is_some_and(super::quick_terminal::claims)
            });
            if !adopt.is_empty() {
                let index = self.folder_index();
                let mut random = beamlink_host::SystemRandom;
                for id in adopt {
                    let folder = self
                        .sessions
                        .get(&id)
                        .and_then(|s| self.session_folder(&index, s));
                    let pane = beamlink_host::random_uuid(&mut random);
                    let mut tab = Tab::new(
                        beamlink_host::random_uuid(&mut random),
                        Node::leaf(pane, PaneContent::Terminal(id)),
                        folder,
                    );
                    tab.focused_pane = Some(pane);
                    self.arrangement.tabs.push(tab);
                }
            }
        }
        // 목록 전에 받은 외부 열기 요청(`beamlink://terminal/<id>`)을 이제 처리한다.
        if let Some(id) = self.pending_reveal.take() {
            self.reveal_terminal(&id, cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(ids: &[&str]) -> HashSet<String> {
        ids.iter().map(|s| s.to_string()).collect()
    }

    /// 원격 탭을 보다가 새 탭: 세션이 생기기 전에 받은 목록이 뒤늦게 와도 방금 만든 탭은 남고, 목록에 나타나면
    /// 보호를 풀며, 닫히면 바로 정리 대상이 된다. 다른 머신의 기록은 건드리지 않는다.
    #[test]
    fn freshly_created_remote_sessions_survive_a_stale_list() {
        let mut pending: HashSet<(String, String)> = [
            ("m1".to_string(), "w_new".to_string()),
            ("m2".to_string(), "w_other".to_string()),
        ]
        .into();
        // 옛 목록(새 세션 없음): 새 세션도 살아 있다.
        let alive = remote_alive("m1", &set(&["w_1"]), None, &mut pending);
        assert_eq!(alive, set(&["w_1", "w_new"]));
        // 다른 머신 m2 의 기록은 m1 목록이 지우지 않는다.
        assert!(pending.contains(&("m2".into(), "w_other".into())));
        // 목록에 나타나면 보호를 푼다 — 그 뒤 목록에서 빠지면 정리된다.
        let alive = remote_alive("m1", &set(&["w_1", "w_new"]), None, &mut pending);
        assert_eq!(alive, set(&["w_1", "w_new"]));
        assert!(!pending.contains(&("m1".into(), "w_new".into())));
        let alive = remote_alive("m1", &set(&["w_1"]), None, &mut pending);
        assert_eq!(alive, set(&["w_1"]));
        // 목록에 오기 전에 닫혀도 보호가 풀린다.
        pending.insert(("m2".into(), "w_gone".into()));
        let alive = remote_alive("m2", &set(&[]), Some("w_gone"), &mut pending);
        assert_eq!(alive, set(&["w_other"]));
        assert!(!pending.contains(&("m2".into(), "w_gone".into())));
        // 생성 이벤트로 표에 먼저 들어온 세션: 다른 세션이 닫혀도 보호가 남아 옛 목록에 지워지지 않는다.
        pending.insert(("m1".into(), "w_2".into()));
        remote_alive("m1", &set(&["w_1", "w_2"]), Some("w_x"), &mut pending);
        let alive = remote_alive("m1", &set(&["w_1"]), None, &mut pending);
        assert_eq!(alive, set(&["w_1", "w_2"]));
    }
}
