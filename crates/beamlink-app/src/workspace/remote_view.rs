//! 창 쪽 원격 머신(원격 머신 5단계): 머신 세션 갱신 적용, 원격 세션 탭 열기·새 세션, 원격 세션 조회.
//!
//! - 머신마다 세션 공급은 허브의 연결 관리자([`super::machine_hub::Machines`])가 가진다. 창은 그것을 빌려 쓴다.
//! - 원격 페인의 크기 주도권·스트림 실패는 머신마다 따로 둔다(이 Mac 런타임의 터미널 id 와 겹칠 수 있다).
//! - 원격 탭의 범위는 `machine:<id>:<폴더>`([`super::machine_hub::remote_scope`]).

use std::sync::Arc;

use beamlink_protocol::{Json, Uuid};
use gpui::Context;

use crate::l10n::{tr, trf};

use super::machine_hub::{Machines, remote_scope};
use super::model::layout::{Node, PaneContent};
use super::model::sessions::Session;
use super::model::state::Tab;
use super::session_requests::{NEW_COLS, NEW_ROWS, PendingCreate, Placement};
use super::sessions::{SessionFeed, SessionUpdate};
use super::terminal::attach::{FailureAction, failure_action};
use super::view::WorkspaceView;

impl WorkspaceView {
    /// 앱 전역 머신 연결 관리자(허브가 없으면 — 시험 — None).
    pub(super) fn machines(&self) -> Option<Arc<Machines>> {
        super::hub::Hub::global().map(|hub| hub.machines().clone())
    }

    /// 그 머신(None = 이 Mac)의 세션 공급.
    pub(super) fn feed_for(&self, machine: Option<&str>) -> Option<Arc<SessionFeed>> {
        match machine {
            None => self.session_feed.clone(),
            Some(machine) => self.machines()?.feed(machine),
        }
    }

    /// 지금 고른 범위가 원격(머신·Connection)이면 (출처, 그 출처의 폴더).
    pub(super) fn active_remote(&self) -> Option<(crate::remote::fs::RemoteSource, String)> {
        self.arrangement
            .active_scope
            .as_deref()
            .and_then(crate::remote::fs::RemoteSource::from_scope)
    }

    /// 그 탭의 범위가 원격이면 (출처, 그 출처의 폴더).
    pub(super) fn tab_remote(
        &self,
        tab: Uuid,
    ) -> Option<(crate::remote::fs::RemoteSource, String)> {
        self.arrangement
            .tabs
            .iter()
            .find(|t| t.id == tab)?
            .scope
            .as_deref()
            .and_then(crate::remote::fs::RemoteSource::from_scope)
    }

    /// 원격 머신의 세션 하나.
    pub(super) fn remote_session(&self, machine: &str, id: &str) -> Option<Session> {
        self.machines()?.session(machine, id)
    }

    /// 머신 이름(지웠으면 None).
    pub(super) fn machine_name(&self, machine: &str) -> Option<String> {
        self.machines()?.name(machine)
    }

    /// 원격 머신에 새 세션을 만든다. 답은 그 머신의 세션 공급에서 `CreateResult` 로 와 [`Self::finish_create`] 가
    /// 같은 배치 규칙으로 원격 페인을 둔다.
    pub(super) fn send_remote_create(
        &mut self,
        machine: &str,
        cwd: String,
        folder: Option<String>,
        placement: Placement,
        cx: &mut Context<Self>,
    ) {
        let connected = self
            .machines()
            .is_some_and(|machines| machines.is_connected(machine));
        let Some(feed) = self.feed_for(Some(machine)).filter(|_| connected) else {
            let name = self
                .machine_name(machine)
                .unwrap_or_else(|| machine.to_string());
            self.report_problem(
                super::toast::ProblemKind::Error,
                tr("Couldn't create a session"),
                Some(trf("%@ is not connected.", &[&name])),
                cx,
            );
            return;
        };
        self.requests.next_token += 1;
        let token = self.requests.next_token;
        self.requests.pending.push(PendingCreate {
            token,
            folder,
            cwd: Some(cwd.clone()),
            placement,
            replaces: None,
            tag: None,
            issue: None,
            machine: Some(machine.to_string()),
        });
        feed.create(
            vec![
                ("cols".to_string(), Json::Number(NEW_COLS.to_string())),
                ("rows".to_string(), Json::Number(NEW_ROWS.to_string())),
                ("cwd".to_string(), Json::String(cwd)),
            ],
            token,
        );
    }

    /// 원격 폴더에서 새 세션(사이드바 `+`·메뉴): 그 폴더로 가서 탭 끝에 둔다.
    pub(super) fn new_remote_session(
        &mut self,
        machine: &str,
        folder: &str,
        cx: &mut Context<Self>,
    ) {
        let scope = remote_scope(machine, folder);
        self.set_active_folder(Some(scope.clone()), cx);
        self.send_remote_create(machine, folder.to_string(), Some(scope), Placement::End, cx);
    }

    /// 원격 세션 하나를 탭으로 연다(이미 탭에 있으면 그 탭으로). `folder` 는 그 세션이 속한 그 머신의 폴더.
    pub(super) fn open_remote_session_tab(
        &mut self,
        machine: &str,
        terminal: &str,
        folder: &str,
        cx: &mut Context<Self>,
    ) {
        let existing = self
            .arrangement
            .tabs
            .iter()
            .find(|t| {
                t.root
                    .leaves()
                    .into_iter()
                    .any(|(_, c)| c.remote_terminal() == Some((machine, terminal)))
            })
            .map(|t| (t.id, t.scope.clone()));
        let (id, scope) = match existing {
            Some(found) => found,
            None => {
                let scope = Some(remote_scope(machine, folder));
                let mut random = beamlink_host::SystemRandom;
                let tab_id = beamlink_host::random_uuid(&mut random);
                let pane = beamlink_host::random_uuid(&mut random);
                let mut tab = Tab::new(
                    tab_id,
                    Node::leaf(
                        pane,
                        PaneContent::RemoteTerminal {
                            machine: machine.to_string(),
                            id: terminal.to_string(),
                        },
                    ),
                    scope.clone(),
                );
                tab.focused_pane = Some(pane);
                self.arrangement.tabs.push(tab);
                (tab_id, scope)
            }
        };
        self.arrangement.select(id, scope.as_deref());
        self.set_active_folder(scope, cx);
    }

    /*
     * 원격 머신 세션 갱신 적용 (원격 머신 5단계)
     *
     * 변경 전 정책 - (새 기능) 창은 이 Mac 런타임의 갱신만 받았다.
     * 변경 후 정책 - 허브가 머신 표에 적용한 뒤 넘긴 갱신을 그 머신의 원격 페인에만 쓴다: 화면 바뀜은 그 머신의 그
     *   터미널 페인만 다시 그리고, 생성 답은 같은 배치 규칙으로 원격 페인을 둔다. 스트림 실패는 머신별 표에 남긴다(새
     *   셸로 다시 시작은 원격에서 하지 않는다). 다시 붙으면 공급 없이 만든 페인을 새로 만들어 스트림을 잡게 한다.
     *   원격 런타임의 프로젝트 추가·제거 사건은 그 머신 사이드바를 다시 받는다.
     * 변경 이유 - 원격 세션을 탭으로(사용자 확정 범위 2), 이 Mac 의 같은 id 터미널과 섞이지 않게.
     * 영향 범위 - 원격 페인·원격 사이드바. 이 Mac 세션 표·페인은 그대로.
     */
    pub(super) fn apply_machine_update(
        &mut self,
        machine: &str,
        update: SessionUpdate,
        cx: &mut Context<Self>,
    ) {
        match update {
            SessionUpdate::CreateResult { token, result } => self.finish_create(token, result, cx),
            SessionUpdate::Screen(id) => self.terminal_screen_changed(Some(machine), &id, cx),
            SessionUpdate::StreamOpened(id) => {
                if self
                    .remote_failures
                    .remove(&(machine.to_string(), id))
                    .is_some()
                {
                    cx.notify();
                }
            }
            SessionUpdate::StreamFailed { id, error } => {
                if !self
                    .feed_for(Some(machine))
                    .is_some_and(|feed| feed.shows(&id))
                {
                    return;
                }
                match failure_action(error, false) {
                    FailureAction::Restart => {}
                    FailureAction::Overlay(reason) => {
                        self.remote_failures
                            .insert((machine.to_string(), id), reason);
                        cx.notify();
                    }
                    FailureAction::Notice(detail) => self.report_problem(
                        super::toast::ProblemKind::Error,
                        tr("Couldn't open the session screen"),
                        Some(detail),
                        cx,
                    ),
                    FailureAction::Ignore => {}
                }
            }
            SessionUpdate::ResizeFailed { id, .. } => {
                self.remote_sizes
                    .entry(machine.to_string())
                    .or_default()
                    .failed(&id);
            }
            SessionUpdate::Connected(false) => {
                // 새 연결에서는 크기도 컨트롤도 처음부터(다시 attach).
                self.remote_sizes.remove(machine);
                cx.notify();
            }
            SessionUpdate::Connected(true) => {
                self.renew_unattached_panes(machine, cx);
                self.resend_sizes(Some(machine), cx);
                // 붙기 전에 읽어 비었던 상태바 브랜치 칩을 다시 읽는다(그 머신 범위를 보고 있을 때).
                if matches!(
                    self.active_remote(),
                    Some((crate::remote::fs::RemoteSource::Machine(m), _)) if m == machine
                ) {
                    self.refresh_git_chips(false, cx);
                }
                cx.notify();
            }
            SessionUpdate::ProjectAdd(_) | SessionUpdate::ProjectRemove(_) => {
                if let Some(machines) = self.machines() {
                    machines.refresh_sidebar(machine);
                }
            }
            // 그 머신에서 끝난 세션의 원격 탭은 로컬과 같은 규칙으로 정리한다(목록을 받고 붙어 있을 때만). 방금
            // 만들어 아직 목록에 없는 세션은 살아 있는 것으로 본다(`remote_alive`).
            update @ (SessionUpdate::List(_) | SessionUpdate::Closed(_)) => {
                let closed = match &update {
                    SessionUpdate::Closed(id) => Some(id.as_str()),
                    _ => None,
                };
                if let Some(listed) = self.machines().and_then(|m| m.live_sessions(machine)) {
                    let alive = super::session_requests::remote_alive(
                        machine,
                        &listed,
                        closed,
                        &mut self.requests.remote_not_listed_yet,
                    );
                    let before = self.arrangement.tabs.len();
                    self.arrangement.prune_remote(machine, &alive);
                    if self.arrangement.tabs.len() != before {
                        cx.notify();
                    }
                }
            }
            _ => {}
        }
    }

    /// 그 머신에 공급이 없을 때 만든(스트림을 못 잡은) 페인을 버려, 다음 그리기에서 공급으로 다시 만들게 한다.
    fn renew_unattached_panes(&mut self, machine: &str, cx: &Context<Self>) {
        let Some(feed) = self.feed_for(Some(machine)) else {
            return;
        };
        let stale: Vec<beamlink_protocol::Uuid> = self
            .pane_machines
            .iter()
            .filter(|(_, m)| m.as_str() == machine)
            .map(|(pane, _)| *pane)
            .collect();
        for pane in stale {
            let shown = self
                .terminal_panes
                .get(&pane)
                .is_some_and(|entity| feed.shows(entity.read(cx).terminal_id()));
            if !shown {
                self.terminal_panes.remove(&pane);
                self.pane_machines.remove(&pane);
            }
        }
    }
}
