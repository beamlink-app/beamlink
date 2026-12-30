//! 창 쪽 페인 심: 선택된 탭의 터미널 페인마다 엔티티를 두고 세션 피드의
//! 스트림을 잡는다. 화면·벨 알림을 페인에 넘기고, 스트림 실패를 다룬다.
//!
//! - 대상은 선택된 탭(지금 폴더)의 터미널 페인 전부 — 확대 중이어도 같은 탭의 다른 페인은 그대로 둔다
//!   (확대를 풀 때마다 새 sync 를 받지 않게).
//! - 페인이 다른 터미널로 바뀌면(제자리 다시 시작) 엔티티를 새로 만든다.
//! - 실패: `STREAM_UNAVAILABLE` 이면 프로세스 없이 복원된 세션은 자동으로 새 셸로 바꾸고, 아니면 페인 위에
//!   사유와 "다시 연결"·"새 셸로 다시 시작"(현행 복구 오버레이). 끊김 실패는 다시 연결이 처리하고, 그 밖의
//!   실패는 알림.

use std::collections::HashMap;

use beamlink_protocol::Uuid;
use gpui::{AppContext as _, Context};

use super::TerminalStream;
use super::pane::{PaneEvent, TerminalPane};
use crate::gui_client::ClientError;
use crate::l10n::tr;
use crate::workspace::view::WorkspaceView;

/// 런타임이 화면을 열 수 없는 세션(프로세스 없이 복원됐거나 끝남).
const STREAM_UNAVAILABLE: &str = "STREAM_UNAVAILABLE";

/// `terminal.stream.open` 실패를 어떻게 다룰지(현행 `ensureStream`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FailureAction {
    /// 프로세스 없이 복원된 세션: 같은 폴더·이름의 새 셸로 바꾼다.
    Restart,
    /// 페인 위 복구 오버레이(사유).
    Overlay(String),
    /// 알림(사유).
    Notice(String),
    /// 끊김: 다시 연결이 다시 연다.
    Ignore,
}

pub fn failure_action(error: ClientError, restored_without_process: bool) -> FailureAction {
    match error {
        ClientError::Runtime { code, .. }
            if code == STREAM_UNAVAILABLE && restored_without_process =>
        {
            FailureAction::Restart
        }
        ClientError::Runtime { code, message } if code == STREAM_UNAVAILABLE => {
            FailureAction::Overlay(message)
        }
        ClientError::Disconnected | ClientError::SocketUnavailable(_) => FailureAction::Ignore,
        ClientError::Runtime { message, .. } => FailureAction::Notice(message),
        ClientError::Timeout(_) | ClientError::Malformed(_) => {
            FailureAction::Notice(tr("The terminal runtime is not reachable."))
        }
    }
}

/// 보여야 할 터미널 페인 하나.
struct WantedPane {
    pane: Uuid,
    terminal: String,
    focused: bool,
    /// 원격 머신 id(None = 이 Mac).
    machine: Option<String>,
}

impl WorkspaceView {
    /// 지금 보여야 할 터미널 페인(이 Mac·원격).
    fn wanted_terminal_panes(&self) -> Vec<WantedPane> {
        let scope = self
            .arrangement
            .active_scope
            .clone()
            .filter(|s| !s.is_empty());
        let Some(tab) = self.arrangement.selected(scope.as_deref()) else {
            return Vec::new();
        };
        let leaves = tab.root.leaves();
        let focused = tab
            .focused_pane
            .filter(|p| tab.root.contains(*p))
            .or_else(|| leaves.first().map(|(id, _)| *id));
        leaves
            .into_iter()
            .filter_map(|(id, content)| {
                let (machine, terminal) = match content.remote_terminal() {
                    Some((machine, terminal)) => (Some(machine.to_string()), terminal),
                    None => (None, content.terminal_id()?),
                };
                Some(WantedPane {
                    pane: id,
                    terminal: terminal.to_string(),
                    focused: Some(id) == focused,
                    machine,
                })
            })
            .collect()
    }

    /*
     * 확인한 세션 알리기
     *
     * 변경 전 정책 - 이 Mac 이나 다른 Mac 에서 세션을 봐도 폰에 온 에이전트 알림은 그대로 남아 쌓였다.
     * 변경 후 정책 - 활성 창에 터미널이 새로 보이면(탭 고르기, 창이 앞으로 옴) 그 세션을 확인한 것으로 보고 폰 알림을
     *   지우게 한다. 원격 머신의 세션이면 알림을 보낸 그 Mac 에 `agent.seen` 으로 알린다(모르는 옛 판은 거절하고
     *   끝난다). 켜 둔 채 보고 있던 탭은 다시 세지 않아, 자리를 비운 사이 온 알림은 남는다.
     * 변경 이유 - 이미 확인한 세션의 알림이 폰에 쌓이지 않게.
     * 영향 범위 - 에이전트 알림을 받는 폰. 알림을 보내는 조건은 그대로다.
     */
    pub(in crate::workspace) fn note_seen_sessions(
        &mut self,
        window: &gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let visible: Vec<(Option<String>, String)> =
            if window.is_window_active() && !self.settings_active() {
                self.wanted_terminal_panes()
                    .into_iter()
                    .map(|p| (p.machine, p.terminal))
                    .collect()
            } else {
                Vec::new()
            };
        if visible == self.seen_sessions {
            return;
        }
        let before = std::mem::replace(&mut self.seen_sessions, visible.clone());
        for (machine, terminal) in visible.into_iter().filter(|s| !before.contains(s)) {
            match machine {
                None => crate::push_alerts::seen(cx, &terminal),
                Some(machine) => {
                    if let Some(machines) = self.machines() {
                        let params = beamlink_protocol::Json::Object(vec![(
                            "terminalId".into(),
                            beamlink_protocol::Json::String(terminal),
                        )]);
                        machines.app_call(&machine, "agent.seen", params, Box::new(|_| {}));
                    }
                }
            }
        }
    }

    /*
     * 심 ①: 페인 엔티티 맞추기 (원격 머신 5단계로 머신 문맥 추가)
     *
     * 변경 전 정책 - 선택된 탭의 이 Mac 터미널 페인만 창의 세션 공급으로 스트림을 잡고 입력을 보냈다.
     * 변경 후 정책 - 원격 터미널 페인은 그 머신의 세션 공급으로 retain/release·입력·크기를 다룬다. 페인마다 머신을
     *   기억해(`pane_machines`) 같은 페인이 다른 머신·터미널을 보이면 새로 만든다. 공급이 없으면(머신이 아직 붙지
     *   않음) 빈 화면으로 두고, 붙으면 새로 만든다(`remote_view::renew_unattached_panes`).
     * 변경 이유 - 원격 세션을 탭으로(사용자 확정 범위 2).
     * 영향 범위 - 터미널 페인 엔티티 생성·해제. 이 Mac 페인의 동작은 그대로.
     */
    /// 심 ①: 그리기 전에 페인 엔티티를 지금 배치에 맞춘다(새 페인은 스트림을 잡고, 떠난 페인은 놓는다).
    pub(in crate::workspace) fn sync_terminal_panes(&mut self, cx: &mut Context<Self>) {
        let wanted = self.wanted_terminal_panes();
        let font_size = self.settings.terminal_font_size as f32;
        let mut panes = std::mem::take(&mut self.terminal_panes);
        let mut machines = std::mem::take(&mut self.pane_machines);
        panes.retain(|pane, entity| {
            let terminal = entity.read(cx).terminal_id().to_string();
            let machine = machines.get(pane).cloned();
            let keep = wanted
                .iter()
                .any(|w| w.pane == *pane && w.terminal == terminal && w.machine == machine);
            if !keep {
                if let Some(feed) = self.feed_for(machine.as_deref()) {
                    feed.release_stream(&terminal);
                }
                machines.remove(pane);
            }
            keep
        });
        for WantedPane {
            pane,
            terminal,
            focused,
            machine,
        } in wanted
        {
            let entity = match panes.get(&pane) {
                Some(entity) => entity.clone(),
                None => {
                    let feed = self.feed_for(machine.as_deref());
                    let writer: Option<super::pane::WriteSink> = feed.as_ref().map(|feed| {
                        let feed = feed.clone();
                        std::sync::Arc::new(move |terminal: &str, bytes: &[u8]| {
                            feed.write(terminal, bytes)
                        }) as super::pane::WriteSink
                    });
                    let stream = feed
                        .as_ref()
                        .and_then(|feed| feed.retain_stream(&terminal))
                        .or_else(TerminalStream::new);
                    let Some(stream) = stream else { continue };
                    // 탭이 가려진 동안 다른 기기(폰)가 크기를 바꿨을 수 있다 — 새 페인의 첫 측정 크기를 꼭
                    // 보내도록 기록을 지운다(`SizeDrive::forget`).
                    match machine.as_deref() {
                        None => self.size_drive.forget(&terminal),
                        Some(m) => {
                            if let Some(drive) = self.remote_sizes.get_mut(m) {
                                drive.forget(&terminal);
                            }
                        }
                    }
                    let entity = cx.new(|cx| {
                        let mut pane = TerminalPane::new(
                            terminal.clone(),
                            stream,
                            font_size,
                            cx.focus_handle(),
                        );
                        if let Some(writer) = &writer {
                            pane.set_writer(writer.clone());
                        }
                        // 원격 머신 탭: 마우스는 클릭만 프로그램에 보낸다(끌기는 이 Mac 선택).
                        pane.set_remote(machine.is_some());
                        pane
                    });
                    // 벨 표시가 꺼질 때 머리줄·탭 글리프도 다시, 칸 수가 바뀌면 크기 주도권,
                    // 키보드 포커스가 들어오면 그 페인이 활성(현행 `onFocus` → `store.focus(pane:)`).
                    let pane_id = pane;
                    let pane_machine = machine.clone();
                    cx.subscribe(
                        &entity,
                        move |view, pane, event: &PaneEvent, cx| match event {
                            PaneEvent::BellChanged => cx.notify(),
                            // 선택해 복사했다(사용자 요청 2026-12-12) — 위쪽 가운데 '복사됨'.
                            PaneEvent::Copied => {
                                view.show_notice(crate::l10n::tr("Copied"), None, cx)
                            }
                            PaneEvent::Outgoing => {
                                view.send_to_machine(pane_machine.as_deref(), &pane, cx)
                            }
                            PaneEvent::OlderHistory { from_bottom } => {
                                let terminal = pane.read(cx).terminal_id().to_string();
                                if let Some(feed) = view.feed_for(pane_machine.as_deref()) {
                                    feed.reload_history(&terminal, Some(*from_bottom));
                                }
                            }
                            PaneEvent::RemoteScroll { rows } => {
                                let terminal = pane.read(cx).terminal_id().to_string();
                                if let Some(feed) = view.feed_for(pane_machine.as_deref()) {
                                    feed.scroll(&terminal, *rows);
                                }
                            }
                            PaneEvent::FocusIn => {
                                let tab = view
                                    .arrangement
                                    .tabs
                                    .iter()
                                    .find(|t| t.root.contains(pane_id))
                                    .map(|t| t.id);
                                if let Some(tab) = tab {
                                    view.focus_pane(tab, pane_id, cx);
                                }
                            }
                            PaneEvent::Resized {
                                cols,
                                rows,
                                cell_px,
                            } => {
                                let terminal = pane.read(cx).terminal_id().to_string();
                                view.request_size(
                                    pane_machine.as_deref(),
                                    &terminal,
                                    *cols,
                                    *rows,
                                    *cell_px,
                                    cx,
                                );
                            }
                        },
                    )
                    .detach();
                    panes.insert(pane, entity.clone());
                    if let Some(machine) = &machine {
                        machines.insert(pane, machine.clone());
                    }
                    entity
                }
            };
            // ⌘클릭 경로를 풀 지금 폴더(이 Mac 터미널만 — 원격 머신 경로는 이 Mac 에 없다).
            let local = machine.is_none();
            let cwd = local
                .then(|| self.sessions.get(&terminal).and_then(|s| s.cwd.clone()))
                .flatten();
            entity.update(cx, |pane, cx| {
                pane.set_focused(focused, cx);
                pane.set_font_size(font_size, cx);
                pane.set_location(cwd, local);
            });
        }
        self.terminal_panes = panes;
        self.pane_machines = machines;
    }

    /// 심 ②④: 그 머신(None = 이 Mac)의 그 터미널 화면이 바뀌었다 — 보이는 페인을 다시 그리고, 벨이 울렸으면
    /// 표시·경고음.
    pub(in crate::workspace) fn terminal_screen_changed(
        &mut self,
        machine: Option<&str>,
        terminal: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(stream) = self
            .feed_for(machine)
            .and_then(|feed| feed.stream(terminal))
        else {
            return;
        };
        // 먼저 봤다고 표시해야 이 뒤의 바뀜이 다시 알려진다.
        stream.notice_seen();
        // 다른 기기가 크기를 바꿨으면 이 Mac 은 손을 뗀다.
        if stream.take_remote_resize() {
            match machine {
                None => self.size_drive.remote_resize(terminal),
                Some(machine) => self
                    .remote_sizes
                    .entry(machine.to_string())
                    .or_default()
                    .remote_resize(terminal),
            }
        }
        /* 프로그램이 보낸 복사(OSC 52) 알림
         * 변경 전 정책 - OSC52 쓰기를 클립보드에 넣기만 하고 알림은 없었다.
         * 변경 후 정책 - 넣은 것이 있으면 '복사됨' 알림을 한 번 띄운다. 조회는 전처럼 오지 않는다(읽기 금지).
         * 변경 이유 - 마우스를 잡는 TUI(xita 등)는 고른 글을 OSC 52 로만 이 Mac 에 넘긴다(원격 머신
         *   터미널에서는 그 머신의 pbcopy 가 이 Mac 클립보드에 닿지 않는다). 알림이 없어 복사가 안 된 것처럼 보였다.
         * 영향 범위 - 이 Mac·원격 머신 터미널의 OSC 52 쓰기. 클립보드에 넣는 내용은 그대로.
         */
        let mut copied = false;
        for bytes in stream.take_clipboard_writes() {
            let text = String::from_utf8_lossy(&bytes)
                .trim_end_matches('\0')
                .to_string();
            if !text.is_empty() {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                copied = true;
            }
        }
        if copied {
            self.show_notice(crate::l10n::tr("Copied"), None, cx);
        }
        let bells = stream.take_bells();
        let panes: Vec<_> = self
            .terminal_panes
            .iter()
            .filter(|(pane, e)| {
                e.read(cx).terminal_id() == terminal
                    && self.pane_machines.get(*pane).map(String::as_str) == machine
            })
            .map(|(_, e)| e.clone())
            .collect();
        for entity in panes {
            entity.update(cx, |pane, cx| {
                if bells > 0 {
                    pane.ring(cx);
                }
                pane.screen_changed(cx);
            });
        }
        if bells > 0 {
            crate::macos::beep();
            cx.notify();
        }
    }

    /// 그 페인이 벨 표시 중인가(머리줄·탭 글리프).
    pub(in crate::workspace) fn pane_bell(&self, pane: Uuid, cx: &gpui::App) -> bool {
        self.terminal_panes
            .get(&pane)
            .is_some_and(|e| e.read(cx).bell_flashing())
    }

    pub(in crate::workspace) fn stream_opened(&mut self, terminal: &str, cx: &mut Context<Self>) {
        if self.stream_failures.remove(terminal).is_some() {
            cx.notify();
        }
    }

    pub(in crate::workspace) fn stream_failed(
        &mut self,
        terminal: &str,
        error: ClientError,
        cx: &mut Context<Self>,
    ) {
        // 그 사이 페인이 사라졌으면 버린다.
        if !self
            .session_feed
            .as_ref()
            .is_some_and(|feed| feed.shows(terminal))
        {
            return;
        }
        let restored = self
            .sessions
            .get(terminal)
            .is_some_and(|s| s.restored_without_process);
        match failure_action(error, restored) {
            FailureAction::Restart => self.restart_session(terminal, cx),
            FailureAction::Overlay(reason) => {
                self.stream_failures.insert(terminal.to_string(), reason);
                cx.notify();
            }
            FailureAction::Notice(detail) => {
                self.report_problem(
                    crate::workspace::toast::ProblemKind::Error,
                    tr("Couldn't open the session screen"),
                    Some(detail),
                    cx,
                );
            }
            // 끊김은 다시 연결되면 열린 표시가 없는 것을 다시 연다.
            FailureAction::Ignore => {}
        }
    }

    /*
     * 붙은 뒤에만 크기 보내기
     *
     * 변경 전 정책 - 런타임에 붙었는지 보지 않고 크기를 보냈다. 앱을 켜서 창이 연결보다 먼저 그려지면 요청이
     *   끊김으로 실패해 "터미널 크기를 바꾸지 못했어요" 배너가 떴고, 페인은 이미 알린 크기라며 다시 알리지 않아
     *   입력하거나 창을 다시 활성화할 때까지 런타임 크기가 페인과 어긋날 수 있었다.
     * 변경 후 정책 - 붙어 있지 않으면 보내지도 기록하지도 않는다. 붙으면(처음·다시 연결) 보이는 페인이 지금 크기를
     *   다시 알린다(`resend_sizes`). 보내는 도중 끊겨 실패한 요청은 배너 없이 넘긴다(`resize_problem`).
     * 변경 이유 - 연결 순서에 따라 가끔 뜨던 오류를 없애고, 붙은 뒤 크기가 반드시 맞게 한다.
     * 영향 범위 - 이 Mac·원격 머신 터미널 페인(퀵 터미널도 같은 규칙). 런타임이 거절하거나 답이 없는 오류는
     *   전처럼 알린다.
     */
    /// 크기 주도권: 페인이 잰 칸 수가 바뀌었다 — 규칙대로 attach(control) 또는 resize 를 보낸다. 원격 페인은
    /// 그 머신의 크기 기록·공급으로.
    pub(in crate::workspace) fn request_size(
        &mut self,
        machine: Option<&str>,
        terminal: &str,
        cols: u16,
        rows: u16,
        cell_px: Option<(u32, u32)>,
        _cx: &mut Context<Self>,
    ) {
        use super::super::terminal_size::{Drive, runtime_grid};
        // 런타임 범위(20~1000)로 묶은 값으로 판정하고 그대로 보낸다(사용자 결정 "20열 하한").
        let (cols, rows) = runtime_grid(cols, rows);
        let Some(feed) = self.feed_for(machine).filter(|feed| feed.is_connected()) else {
            return;
        };
        let drive = match machine {
            None => &mut self.size_drive,
            Some(machine) => self.remote_sizes.entry(machine.to_string()).or_default(),
        }
        .next_with_pixels(terminal, cols, rows, cell_px);
        match drive {
            Drive::Skip => {}
            Drive::Attach => feed.drive(terminal, cols, rows, cell_px, true),
            Drive::Resize => feed.drive(terminal, cols, rows, cell_px, false),
        }
    }

    /// 그 머신(None = 이 Mac)에 붙었다: 보이는 페인이 다음 그리기에서 지금 크기를 다시 알린다.
    pub(in crate::workspace) fn resend_sizes(
        &mut self,
        machine: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        for (id, pane) in &self.terminal_panes {
            if self.pane_machines.get(id).map(String::as_str) == machine {
                pane.update(cx, |pane, cx| pane.report_size_again(cx));
            }
        }
    }

    /// 원격 페인 오버레이 "다시 연결": 끊긴 머신이면 다시 붙고, 붙어 있으면 그 화면을 다시 연다.
    pub(in crate::workspace) fn retry_remote(
        &mut self,
        machine: &str,
        terminal: &str,
        cx: &mut Context<Self>,
    ) {
        self.remote_failures
            .remove(&(machine.to_string(), terminal.to_string()));
        if let Some(machines) = self.machines() {
            if machines.is_connected(machine) {
                if let Some(feed) = machines.feed(machine) {
                    feed.open_stream(terminal);
                }
            } else {
                machines.want(machine);
            }
        }
        cx.notify();
    }

    /// 복구 오버레이 "다시 연결".
    pub(in crate::workspace) fn retry_stream(&mut self, terminal: &str, cx: &mut Context<Self>) {
        self.stream_failures.remove(terminal);
        if let Some(feed) = &self.session_feed {
            feed.open_stream(terminal);
        }
        cx.notify();
    }
}

/// 크기 요청 실패를 알릴 문구. 끊김은 None — 다시 붙으면 크기를 다시 보낸다(`resend_sizes`).
pub(in crate::workspace) fn resize_problem(error: ClientError) -> Option<String> {
    match error {
        ClientError::Disconnected | ClientError::SocketUnavailable(_) => None,
        ClientError::Runtime { message, .. } => Some(message),
        _ => Some(tr("The terminal runtime is not reachable.")),
    }
}

/// 페인마다 엔티티(창이 가진다).
pub type TerminalPanes = HashMap<Uuid, gpui::Entity<TerminalPane>>;

#[cfg(test)]
mod tests {
    use super::*;

    fn unavailable() -> ClientError {
        ClientError::Runtime {
            code: STREAM_UNAVAILABLE.into(),
            message: "no live pane".into(),
        }
    }

    /// 끊겨서 실패한 크기 요청은 조용히 넘기고, 런타임이 거절했거나 답이 없으면 알린다.
    #[test]
    fn a_lost_connection_is_not_a_resize_problem() {
        assert_eq!(resize_problem(ClientError::Disconnected), None);
        assert_eq!(
            resize_problem(ClientError::SocketUnavailable("/x".into())),
            None
        );
        assert_eq!(resize_problem(unavailable()), Some("no live pane".into()));
        assert_eq!(
            resize_problem(ClientError::Timeout("terminal.resize".into())),
            Some(tr("The terminal runtime is not reachable."))
        );
    }

    #[test]
    fn stream_failures_follow_the_current_rules() {
        assert_eq!(failure_action(unavailable(), true), FailureAction::Restart);
        assert_eq!(
            failure_action(unavailable(), false),
            FailureAction::Overlay("no live pane".into())
        );
        assert_eq!(
            failure_action(ClientError::Disconnected, true),
            FailureAction::Ignore
        );
        assert_eq!(
            failure_action(ClientError::SocketUnavailable("/x".into()), false),
            FailureAction::Ignore
        );
        assert_eq!(
            failure_action(
                ClientError::Runtime {
                    code: "NOT_FOUND".into(),
                    message: "gone".into()
                },
                true
            ),
            FailureAction::Notice("gone".into())
        );
        assert_eq!(
            failure_action(ClientError::Timeout("terminal.stream.open".into()), false),
            FailureAction::Notice(tr("The terminal runtime is not reachable."))
        );
    }
}
