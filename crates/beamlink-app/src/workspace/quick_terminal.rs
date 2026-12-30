//! 퀵 터미널: 전역 단축키로 여닫는, 화면 위쪽에 붙어 다른 창 위에 뜨는 터미널 패널.
//!
//! - 단축키: Carbon 전역 핫키(`macos::register_hot_key`, 손쉬운 사용 권한 불필요). 기본은 지정 안 함이고
//!   워크스페이스 설정 Quick Terminal 에서 녹화·지운다. 누르면 패널을 보이거나(이미 앞에 있으면) 숨긴다.
//! - 패널: gpui PopUp 창(NSPanel)을 테두리 없는 비활성화 패널로 바꿔 한 번 만들고, 숨기고 보이기만 한다.
//!   마우스가 있는 화면의 보이는 영역 위쪽 가운데에 설정 크기로 놓는다. 포커스가 다른 앱·창으로 가면
//!   숨긴다(설정으로 끌 수 있고, 끄면 모든 Space 에 남는다).
//! - 세션: 패널 전용 gui.sock 연결 하나(`SessionFeed`) — 워크스페이스 창·허브의 화면 스트림 참조 수와
//!   섞이지 않는다. 세션 id 를 UserDefaults 에 남겨 닫았다 열어도·앱을 다시 켜도 같은 세션에 붙고, 셸이
//!   끝났거나 프로세스 없이 복원된 세션이면 홈 폴더에서 새로 만든다. 워크스페이스 창은 이 세션을 자동으로
//!   탭에 열지 않는다([`claims`]).
//! - 패널 안에서 페인·탭 닫기 키(기본 ⌘W·⇧⌘W)는 패널 숨김이다(세션은 그대로).

use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Arc, Mutex};

use beamlink_protocol::Json;
use gpui::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, FocusHandle, Global,
    InteractiveElement as _, IntoElement, KeyBinding, ParentElement as _, Render, Styled as _,
    Subscription, WeakEntity, Window, WindowBackgroundAppearance, WindowBounds, WindowHandle,
    WindowKind, WindowOptions, actions, div, point, px, rgb, size,
};

use super::keys::WorkspaceKeymap;
use super::model::keymap::{self, Shortcut};
use super::model::quick_terminal::{
    HEIGHT_KEY, HIDE_ON_FOCUS_LOSS_KEY, OPACITY_KEY, QuickSettings, Rect, SESSION_KEY,
    SHORTCUT_KEY, ShortcutProblem, WIDTH_KEY, check_shortcut, hot_key, panel_frame, screen_for,
};
use super::model::sessions::{Session, SessionTable};
use super::sessions::{SessionFeed, SessionUpdate, runtime_dir};
use super::terminal::attach::{FailureAction, failure_action};
use super::terminal::pane::{PaneEvent, TerminalPane, WriteSink};
use super::terminal_size::{Drive, SizeDrive, runtime_grid};
use super::view::WorkspaceView;
use crate::l10n::{tr, trf};
use crate::macos::{self, HotKeySlot, UserDefaults};

actions!(quick_terminal, [HideQuickTerminal]);

/// 패널 안의 키 문맥(페인·탭 닫기 키를 숨김으로 묶는다).
pub const KEY_CONTEXT: &str = "QuickTerminal";
/// 새 세션의 첫 크기(패널이 그려지면 곧 맞춘다).
const NEW_COLS: u16 = 100;
const NEW_ROWS: u16 = 24;
/// UI 가 한 번에 꺼내 적용하는 갱신 수.
const DRAIN_BATCH: usize = 256;

/// 앱 전역 퀵 터미널 상태.
pub struct QuickTerminal {
    settings: QuickSettings,
    panel: Option<WindowHandle<QuickPanel>>,
    /// 마지막 핫키 등록이 실패했으면 Carbon 상태 코드(다른 앱이 쓰는 키 등).
    hot_key_error: Option<i32>,
    /// 설정 화면에서 전역 단축키를 녹화하는 중(그 창, 어느 패널의 것인지 — 퀵 메모도 여기서 녹화한다).
    capture: Option<(WeakEntity<WorkspaceView>, AnyWindowHandle, HotKeySlot)>,
}

impl Global for QuickTerminal {}

/// 패널이 쓰는 세션 id, 만드는 중이면 그 이름(워크스페이스 창이 자동 탭에서 뺀다 — 목록이 답보다 먼저
/// 올 수 있다).
static CLAIMED: Mutex<(Option<String>, Option<String>)> = Mutex::new((None, None));

fn claimed() -> std::sync::MutexGuard<'static, (Option<String>, Option<String>)> {
    CLAIMED.lock().unwrap_or_else(|e| e.into_inner())
}

/// 퀵 터미널 패널이 쓰는 세션인가: 저장한 id, 또는 만드는 중인 같은 이름의 세션(워크스페이스 자동 탭에서
/// 뺀다 — `sessions_changed`). 기존 터미널 피커에서 직접 고르면 탭으로 열 수 있다.
pub fn claims(session: &Session) -> bool {
    let state = claimed();
    state.0.as_deref() == Some(session.id.as_str())
        || (state.1.is_some() && session.label.as_deref() == state.1.as_deref())
}

/// 앱 시작 때 한 번: 설정을 읽고, 핫키 동작을 걸고, 단축키 녹화 가로채기를 건다.
pub fn init(cx: &mut App) {
    // 지난번 세션은 패널을 열기 전에도 워크스페이스 자동 탭에서 뺀다.
    claimed().0 = crate::launch::Preferences::string(&UserDefaults::standard(), SESSION_KEY);
    cx.set_global(QuickTerminal {
        settings: QuickSettings::load(&UserDefaults::standard()),
        panel: None,
        hot_key_error: None,
        capture: None,
    });
    // Carbon 처리기는 메인 스레드에서 gpui 를 빌리지 않은 채 불린다 — 다음 작업으로 넘겨 토글한다.
    let app = cx.to_async();
    let executor = cx.foreground_executor().clone();
    macos::set_hot_key_action(HotKeySlot::Terminal, move || {
        let app = app.clone();
        executor
            .spawn(async move {
                let _ = app.update(toggle);
            })
            .detach();
    });
    register(cx);
    cx.intercept_keystrokes(|event, window, cx| {
        let Some((view, capture_window, slot)) = cx.global::<QuickTerminal>().capture.clone()
        else {
            return;
        };
        if capture_window != window.window_handle()
            || keymap::is_modifier_only(&event.keystroke.key)
        {
            return;
        }
        cx.stop_propagation();
        let key = event.keystroke.unparse();
        let _ = view.update(cx, |view, cx| view.finish_quick_capture(slot, &key, cx));
    })
    .detach();
}

/// 지금 설정대로 핫키를 다시 건다(꺼져 있거나 녹화 중이거나 지정이 없으면 푼다). 퀵 메모 핫키도 함께 다시 건다.
pub(super) fn register(cx: &mut App) {
    let state = cx.global::<QuickTerminal>();
    let wanted = state
        .settings
        .shortcut
        .clone()
        .filter(|_| state.settings.enabled && state.capture.is_none());
    let error = bind_hot_key(HotKeySlot::Terminal, wanted.as_deref());
    cx.global_mut::<QuickTerminal>().hot_key_error = error;
    super::quick_memo::register(cx);
}

/// 그 자리의 핫키를 `key` 로 바꾼다(None 이면 푼다). 등록에 실패하면 Carbon 상태 코드.
pub(super) fn bind_hot_key(slot: HotKeySlot, key: Option<&str>) -> Option<i32> {
    macos::unregister_hot_key(slot);
    let key = key?;
    let mut hot = hot_key(key)?;
    // 글자 키는 지금 자판 배열에서 그 글자를 내는 자리로(비US 배열 — `macos::layout_key_code`).
    if let Some(code) = layout_char(key).and_then(macos::layout_key_code) {
        hot.code = code;
    }
    macos::register_hot_key(slot, hot.code, hot.modifiers).err()
}

/// 전역 단축키를 녹화하는 중인가(두 패널의 핫키를 모두 풀어 둔다).
pub(super) fn recording(cx: &App) -> bool {
    cx.try_global::<QuickTerminal>()
        .is_some_and(|q| q.capture.is_some())
}

/// 단축키 표기의 키가 글자 하나(문자·숫자·기호)면 그 글자. 이름 있는 키(space·f1·화살표 등)는 None.
fn layout_char(key: &str) -> Option<char> {
    let stroke = keymap::normalize(key).and_then(|k| gpui::Keystroke::parse(&k).ok())?;
    let mut chars = stroke.key.chars();
    let ch = chars.next()?;
    (chars.next().is_none() && !ch.is_whitespace()).then_some(ch)
}

/// 지금 설정(설정 화면).
pub fn settings(cx: &App) -> QuickSettings {
    cx.try_global::<QuickTerminal>()
        .map(|q| q.settings.clone())
        .unwrap_or_default()
}

/// 지정한 단축키의 등록이 실패했나(설정 화면 안내).
pub fn registration_failed(cx: &App) -> bool {
    cx.try_global::<QuickTerminal>()
        .is_some_and(|q| q.hot_key_error.is_some())
}

/// 설정 하나를 바꿔 저장하고 핫키·패널에 반영한다.
pub fn update_settings(cx: &mut App, change: impl FnOnce(&mut QuickSettings)) {
    let Some(state) = cx.try_global::<QuickTerminal>() else {
        return;
    };
    let mut next = state.settings.clone();
    change(&mut next);
    let defaults = UserDefaults::standard();
    defaults.set_bool(super::model::quick_terminal::ENABLED_KEY, next.enabled);
    match &next.shortcut {
        Some(key) => defaults.set_string(SHORTCUT_KEY, key),
        None => defaults.remove(SHORTCUT_KEY),
    }
    defaults.set_double(WIDTH_KEY, f64::from(next.width));
    defaults.set_double(HEIGHT_KEY, f64::from(next.height));
    defaults.set_bool(HIDE_ON_FOCUS_LOSS_KEY, next.hide_on_focus_loss);
    defaults.set_double(OPACITY_KEY, f64::from(next.opacity));
    let disabled = !next.enabled;
    let alpha = f64::from(next.opacity) / 100.0;
    cx.global_mut::<QuickTerminal>().settings = next;
    register(cx);
    if disabled {
        hide(cx);
    } else if let Some(handle) = live_panel(cx) {
        let _ = handle.update(cx, |_, window, _| {
            macos::set_quick_panel_alpha(window, alpha)
        });
    }
}

/// 패널 안의 닫기 키: 워크스페이스 키맵의 페인 닫기·탭 닫기 키를 그대로(묶음을 다시 걸 때마다).
pub fn bind_keys(cx: &mut App) {
    let Some(keymap) = cx.try_global::<WorkspaceKeymap>().map(|k| k.0.clone()) else {
        return;
    };
    let bindings: Vec<KeyBinding> = [Shortcut::ClosePane, Shortcut::CloseTab]
        .into_iter()
        .flat_map(|s| keymap.keys(s))
        .filter(|k| keymap::normalize(k).is_some())
        .map(|k| KeyBinding::new(&k, HideQuickTerminal, Some(KEY_CONTEXT)))
        .collect();
    cx.bind_keys(bindings);
}

// ── 보이기·숨기기 ─────────────────────────────────────────────────────────

fn live_panel(cx: &mut App) -> Option<WindowHandle<QuickPanel>> {
    let handle = cx.try_global::<QuickTerminal>()?.panel?;
    handle.update(cx, |_, _, _| ()).ok().map(|_| handle)
}

/// 단축키·메뉴: 앞에 떠 있으면 숨기고, 아니면 보인다(떠 있지만 포커스가 없으면 다시 앞으로).
pub fn toggle(cx: &mut App) {
    if !cx
        .try_global::<QuickTerminal>()
        .is_some_and(|q| q.settings.enabled)
    {
        return;
    }
    let front = live_panel(cx).is_some_and(|handle| {
        handle
            .update(cx, |panel, window, _| {
                panel.visible && window.is_window_active()
            })
            .unwrap_or(false)
    });
    if front { hide(cx) } else { show(cx) }
}

fn show(cx: &mut App) {
    let settings = cx.global::<QuickTerminal>().settings.clone();
    let Some(frame) = place(settings.width, settings.height) else {
        return;
    };
    let handle = match live_panel(cx) {
        Some(handle) => handle,
        None => match open_panel(cx, &frame) {
            Some(handle) => handle,
            None => return,
        },
    };
    let _ = handle.update(cx, |panel, window, cx| {
        macos::set_quick_panel_all_spaces(window, !settings.hide_on_focus_loss);
        macos::show_quick_panel(
            window,
            [frame.x, frame.y, frame.width, frame.height],
            f64::from(settings.opacity) / 100.0,
        );
        panel.shown(window, cx);
    });
}

/// 패널을 숨긴다(세션은 그대로).
pub fn hide(cx: &mut App) {
    if let Some(handle) = live_panel(cx) {
        let _ = handle.update(cx, |panel, window, cx| panel.hide_in(window, cx));
    }
}

/// 마우스가 있는 화면의 보이는 영역 위쪽 가운데 자리(화면이 없으면 None).
pub(super) fn place(width: u16, height: u16) -> Option<Rect> {
    let (mouse, screens) = macos::mouse_and_screens();
    let rect = |r: [f64; 4]| Rect::new(r[0], r[1], r[2], r[3]);
    let frames: Vec<Rect> = screens.iter().map(|(f, _)| rect(*f)).collect();
    let (_, visible) = screens.get(screen_for(mouse, &frames))?;
    Some(panel_frame(rect(*visible), width, height))
}

/// 떠 있는 패널 창의 옵션(퀵 터미널·퀵 메모).
pub(super) fn panel_options(frame: &Rect) -> WindowOptions {
    WindowOptions {
        titlebar: None,
        kind: WindowKind::PopUp,
        show: false,
        focus: false,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Opaque,
        // 자리는 보일 때 AppKit 으로 다시 놓는다.
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(frame.width as f32), px(frame.height as f32)),
        ))),
        ..Default::default()
    }
}

fn open_panel(cx: &mut App, frame: &Rect) -> Option<WindowHandle<QuickPanel>> {
    let handle = cx
        .open_window(panel_options(frame), |window, cx| {
            macos::prepare_quick_panel(window);
            cx.new(|cx| QuickPanel::new(window, cx))
        })
        .map_err(|error| eprintln!("BeamLink: quick terminal panel failed to open: {error:#}"))
        .ok()?;
    cx.global_mut::<QuickTerminal>().panel = Some(handle);
    Some(handle)
}

// ── 패널 뷰 ─────────────────────────────────────────────────────────────

pub struct QuickPanel {
    feed: Option<Arc<SessionFeed>>,
    sessions: SessionTable,
    connected: bool,
    /// 패널이 보여 주는 세션.
    terminal: Option<String>,
    pane: Option<Entity<TerminalPane>>,
    size_drive: SizeDrive,
    /// 보낸 `terminal.create` 의 표식(답을 기다리는 중).
    creating: Option<u64>,
    next_token: u64,
    /// 세션을 열지 못한 사유(패널 가운데 안내).
    problem: Option<String>,
    visible: bool,
    /// 페인이 없을 때 키 문맥을 잡을 포커스.
    focus: FocusHandle,
    /// 페인을 새로 만들었다 — 다음 그리기에서 키보드 포커스를 페인으로 옮긴다.
    focus_pane: bool,
    _activation: Subscription,
}

impl QuickPanel {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let activation = cx.observe_window_activation(window, |panel, window, cx| {
            let hides = cx
                .try_global::<QuickTerminal>()
                .is_some_and(|q| q.settings.hide_on_focus_loss);
            if panel.visible && hides && !window.is_window_active() {
                panel.hide_in(window, cx);
            }
        });
        Self {
            feed: None,
            sessions: SessionTable::default(),
            connected: false,
            terminal: None,
            pane: None,
            size_drive: SizeDrive::default(),
            creating: None,
            next_token: 0,
            problem: None,
            visible: false,
            focus: cx.focus_handle(),
            focus_pane: false,
            _activation: activation,
        }
    }

    fn hide_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.visible = false;
        macos::order_out(window);
        cx.notify();
    }

    /// 막 앞으로 나왔다: 연결·세션을 챙기고 키보드 포커스를 터미널에.
    fn shown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.visible = true;
        self.start_feed(cx);
        self.ensure_session(cx);
        let font = super::settings::WorkspaceSettings::load(&UserDefaults::standard())
            .terminal_font_size as f32;
        match &self.pane {
            Some(pane) => {
                pane.update(cx, |pane, cx| pane.set_font_size(font, cx));
                window.focus(&pane.read(cx).focus_handle());
            }
            None => window.focus(&self.focus),
        }
        cx.notify();
    }

    /// 패널 전용 런타임 연결(처음 보일 때 한 번). 갱신은 이 뷰가 받는다.
    fn start_feed(&mut self, cx: &mut Context<Self>) {
        if self.feed.is_some() {
            return;
        }
        let Some(dir) = runtime_dir() else {
            self.problem = Some(tr("The terminal runtime is not reachable."));
            return;
        };
        let (feed, rx) = SessionFeed::start(&dir);
        self.feed = Some(feed);
        let rx: Arc<Mutex<Receiver<SessionUpdate>>> = Arc::new(Mutex::new(rx));
        cx.spawn(async move |panel, cx| {
            loop {
                let source = rx.clone();
                // 하나를 기다린 뒤 쌓인 것을 함께 꺼낸다(출력 폭주 때 UI 깨우기를 줄인다).
                let Some(updates) = cx
                    .background_executor()
                    .spawn(async move {
                        let source = source.lock().ok()?;
                        let mut updates = vec![source.recv().ok()?];
                        while updates.len() < DRAIN_BATCH {
                            match source.try_recv() {
                                Ok(update) => updates.push(update),
                                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
                            }
                        }
                        Some(updates)
                    })
                    .await
                else {
                    break;
                };
                let applied = panel.update(cx, |panel, cx| {
                    for update in updates {
                        panel.apply(update, cx);
                    }
                });
                if applied.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn apply(&mut self, update: SessionUpdate, cx: &mut Context<Self>) {
        match update {
            SessionUpdate::CreateResult { token, result } => {
                if self.creating != Some(token) {
                    return;
                }
                self.creating = None;
                claimed().1 = None;
                match result {
                    Ok(id) if !id.is_empty() => self.adopt(id, cx),
                    Ok(_) => self.problem = Some(tr("Couldn't create a session")),
                    Err(error) => self.problem = Some(super::session_requests::error_text(&error)),
                }
                cx.notify();
            }
            SessionUpdate::Screen(id) => self.screen_changed(&id, cx),
            SessionUpdate::StreamOpened(id) => {
                if self.terminal.as_deref() == Some(id.as_str()) && self.problem.take().is_some() {
                    cx.notify();
                }
            }
            SessionUpdate::StreamFailed { id, error } => {
                if self.terminal.as_deref() != Some(id.as_str()) {
                    return;
                }
                let restored = self
                    .sessions
                    .get(&id)
                    .is_some_and(|s| s.restored_without_process);
                match failure_action(error, restored) {
                    // 프로세스 없이 복원된 세션: 버리고 새 셸로.
                    FailureAction::Restart => {
                        self.forget_session(cx);
                        if let Some(feed) = &self.feed {
                            feed.close_terminal(&id);
                        }
                        self.ensure_session(cx);
                    }
                    FailureAction::Overlay(reason) | FailureAction::Notice(reason) => {
                        self.problem = Some(reason);
                    }
                    FailureAction::Ignore => {}
                }
                cx.notify();
            }
            SessionUpdate::ResizeFailed { id, .. } => self.size_drive.failed(&id),
            SessionUpdate::Closed(id) if self.terminal.as_deref() == Some(id.as_str()) => {
                let mut connected = self.connected;
                SessionUpdate::Closed(id).apply(&mut self.sessions, &mut connected);
                // 셸이 끝났다: 패널을 숨기고, 다음에 열 때 새로 만든다.
                self.forget_session(cx);
                if self.visible {
                    cx.defer(hide);
                }
                cx.notify();
            }
            other => {
                let listed = matches!(other, SessionUpdate::List(_));
                if matches!(other, SessionUpdate::Connected(false)) {
                    self.size_drive.disconnected();
                }
                if matches!(other, SessionUpdate::Connected(true))
                    && let Some(pane) = &self.pane
                {
                    pane.update(cx, |pane, cx| pane.report_size_again(cx));
                }
                other.apply(&mut self.sessions, &mut self.connected);
                if listed && self.visible {
                    self.ensure_session(cx);
                }
                cx.notify();
            }
        }
    }

    /*
     * 퀵 터미널 세션 고르기
     *
     * 변경 전 정책 - (없음) 퀵 터미널이 없었다.
     * 변경 후 정책 - 목록을 받았고 복원 중이 아니면: 저장한 세션이 살아 있으면 그 세션, 프로세스 없이 복원된
     *   것이면 닫고 새로, 없으면 홈 폴더에서 새 세션을 만든다. 만드는 중이거나 이미 붙어 있으면 아무것도 안 한다.
     * 변경 이유 - 닫았다 다시 열어도 같은 세션(작업이 그대로), 셸이 끝났으면 새 셸.
     * 영향 범위 - 퀵 터미널 세션 하나. 다른 세션은 건드리지 않는다.
     */
    fn ensure_session(&mut self, cx: &mut Context<Self>) {
        if self.terminal.is_some()
            || self.creating.is_some()
            || !self.connected
            || !self.sessions.loaded
            || self.sessions.restoring
        {
            return;
        }
        let Some(feed) = self.feed.clone() else {
            return;
        };
        let saved = crate::launch::Preferences::string(&UserDefaults::standard(), SESSION_KEY);
        if let Some(id) = saved {
            match self.sessions.get(&id) {
                Some(session) if !session.restored_without_process => {
                    self.adopt(id, cx);
                    return;
                }
                Some(_) => feed.close_terminal(&id),
                None => {}
            }
        }
        self.next_token += 1;
        let token = self.next_token;
        self.creating = Some(token);
        let label = tr("Quick Terminal");
        claimed().1 = Some(label.clone());
        let home = std::env::home_dir()
            .map(|h| h.display().to_string())
            .unwrap_or_else(|| "/".into());
        let field = |key: &str, value: Json| (key.to_string(), value);
        feed.create(
            vec![
                field("cols", Json::Number(NEW_COLS.to_string())),
                field("rows", Json::Number(NEW_ROWS.to_string())),
                field("cwd", Json::String(home)),
                field("label", Json::String(label)),
            ],
            token,
        );
    }

    /// 그 세션을 패널의 세션으로: 기억하고 페인을 붙인다.
    fn adopt(&mut self, id: String, cx: &mut Context<Self>) {
        UserDefaults::standard().set_string(SESSION_KEY, &id);
        claimed().0 = Some(id.clone());
        self.problem = None;
        self.terminal = Some(id.clone());
        let Some(feed) = self.feed.clone() else {
            return;
        };
        let Some(stream) = feed.retain_stream(&id) else {
            return;
        };
        let font = super::settings::WorkspaceSettings::load(&UserDefaults::standard())
            .terminal_font_size as f32;
        let writer: WriteSink = {
            let feed = feed.clone();
            Arc::new(move |terminal: &str, bytes: &[u8]| feed.write(terminal, bytes))
        };
        let pane = cx.new(|cx| {
            let mut pane = TerminalPane::new(id.clone(), stream, font, cx.focus_handle());
            pane.set_writer(writer);
            pane
        });
        cx.subscribe(&pane, |panel, pane, event: &PaneEvent, cx| {
            let terminal = pane.read(cx).terminal_id().to_string();
            let Some(feed) = panel.feed.clone() else {
                return;
            };
            match event {
                PaneEvent::Resized {
                    cols,
                    rows,
                    cell_px,
                } => {
                    // 붙은 뒤에만 보낸다 — 붙으면 페인이 다시 알린다(`WorkspaceView::request_size` 와 같은 규칙).
                    if !feed.is_connected() {
                        return;
                    }
                    // 런타임 범위(20~1000)로 묶은 값으로 판정하고 그대로 보낸다.
                    let (cols, rows) = runtime_grid(*cols, *rows);
                    match panel
                        .size_drive
                        .next_with_pixels(&terminal, cols, rows, *cell_px)
                    {
                        Drive::Skip => {}
                        Drive::Attach => feed.drive(&terminal, cols, rows, *cell_px, true),
                        Drive::Resize => feed.drive(&terminal, cols, rows, *cell_px, false),
                    }
                }
                PaneEvent::OlderHistory { from_bottom } => {
                    feed.reload_history(&terminal, Some(*from_bottom));
                }
                // 퀵 터미널은 이 Mac 세션이라 프레임 모드가 아니다(feed.scroll 이 무시한다).
                PaneEvent::RemoteScroll { rows } => feed.scroll(&terminal, *rows),
                // 퀵 터미널 패널은 알림 자리가 없다 — 선택 복사는 페인이 이미 했다.
                // 이 Mac 세션이라 올릴 것도 없다.
                PaneEvent::BellChanged
                | PaneEvent::FocusIn
                | PaneEvent::Copied
                | PaneEvent::Outgoing => {}
            }
        })
        .detach();
        pane.update(cx, |pane, cx| pane.set_focused(true, cx));
        self.pane = Some(pane);
        self.focus_pane = true;
        cx.notify();
    }

    /// 세션을 놓는다(페인·스트림·저장한 id).
    fn forget_session(&mut self, cx: &mut Context<Self>) {
        if let (Some(feed), Some(id)) = (&self.feed, &self.terminal) {
            feed.release_stream(id);
        }
        self.pane = None;
        self.terminal = None;
        UserDefaults::standard().remove(SESSION_KEY);
        claimed().0 = None;
        cx.notify();
    }

    /// 화면이 바뀌었다: 페인을 다시 그리고, OSC52 쓰기는 클립보드로, 벨은 경고음(워크스페이스 페인과 같다).
    fn screen_changed(&mut self, terminal: &str, cx: &mut Context<Self>) {
        let Some(stream) = self.feed.as_ref().and_then(|feed| feed.stream(terminal)) else {
            return;
        };
        stream.notice_seen();
        if stream.take_remote_resize() {
            self.size_drive.remote_resize(terminal);
        }
        for bytes in stream.take_clipboard_writes() {
            let text = String::from_utf8_lossy(&bytes)
                .trim_end_matches('\0')
                .to_string();
            if !text.is_empty() {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
            }
        }
        let bells = stream.take_bells();
        if let Some(pane) = self
            .pane
            .clone()
            .filter(|p| p.read(cx).terminal_id() == terminal)
        {
            pane.update(cx, |pane, cx| {
                if bells > 0 {
                    pane.ring(cx);
                }
                pane.screen_changed(cx);
            });
        }
        if bells > 0 {
            macos::beep();
        }
    }
}

impl Render for QuickPanel {
    /* 키보드 포커스
     * 변경 전 정책: 보일 때 페인이 있으면 페인에, 없으면 루트에 포커스를 줬다. 세션이 늦게 붙어 페인이 나중에
     *   생기면 포커스가 루트에 남아, Enter 같은 키는 갔지만 글자(입력기 경로)는 페인에 닿지 않았다.
     * 변경 후 정책: 페인을 새로 만들면 다음 그리기에서 패널이 보이는 동안 포커스를 페인으로 옮긴다.
     * 변경 이유: 퀵 터미널을 처음 열었을 때 글자가 입력되지 않았다(VM 확인 2026-12-06).
     * 영향 범위: 퀵 터미널 패널의 첫 세션·셸이 끝난 뒤 새 세션. */
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.focus_pane
            && let Some(pane) = &self.pane
        {
            self.focus_pane = false;
            if self.visible {
                window.focus(&pane.read(cx).focus_handle());
            }
        }
        let root = div()
            .id("quick-terminal")
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|panel, _: &HideQuickTerminal, window, cx| {
                panel.hide_in(window, cx);
            }))
            .size_full()
            .bg(rgb(0x1c1c1e));
        match &self.pane {
            // Finder 에서 끌어 온 파일: 워크스페이스 터미널과 같게 경로를 붙여 넣는다.
            Some(pane) => root
                .on_drop(
                    cx.listener(|panel, files: &gpui::ExternalPaths, window, cx| {
                        if let Some(pane) = panel.pane.clone() {
                            pane.update(cx, |pane, cx| {
                                pane.insert_files(files.paths().to_vec(), cx);
                            });
                            window.focus(&pane.read(cx).focus_handle());
                        }
                    }),
                )
                .child(pane.clone()),
            None => {
                let message = self.problem.clone().unwrap_or_else(|| {
                    if self.connected || self.feed.is_none() {
                        tr("Starting the terminal…")
                    } else {
                        tr("The terminal runtime is not reachable.")
                    }
                });
                root.flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(13.0))
                    .text_color(rgb(0xa1a1a6))
                    .child(message)
            }
        }
    }
}

// ── 단축키 녹화(워크스페이스 설정 Quick Terminal) ───────────────────────────

/// 이 창에서 녹화 중인 전역 단축키(어느 패널의 것인지).
pub fn capturing(view: &WeakEntity<WorkspaceView>, cx: &App) -> Option<HotKeySlot> {
    cx.try_global::<QuickTerminal>()
        .and_then(|q| q.capture.as_ref())
        .filter(|(v, _, _)| v.entity_id() == view.entity_id())
        .map(|(_, _, slot)| *slot)
}

/// 녹화를 그만둔다(녹화 중이었으면 핫키를 다시 건다).
pub fn cancel_capture(cx: &mut App) {
    if cx
        .try_global::<QuickTerminal>()
        .is_some_and(|q| q.capture.is_some())
    {
        cx.global_mut::<QuickTerminal>().capture = None;
        register(cx);
    }
}

impl WorkspaceView {
    /// 퀵 터미널·퀵 메모의 전역 단축키 녹화를 시작한다. 녹화하는 동안은 핫키를 풀어 눌러도 패널이 뜨지 않는다.
    pub(super) fn start_quick_capture(
        &mut self,
        slot: HotKeySlot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_capture(cx);
        let view = cx.entity().downgrade();
        cx.global_mut::<QuickTerminal>().capture = Some((view, window.window_handle(), slot));
        register(cx);
        cx.notify();
    }

    /*
     * 전역 단축키 녹화 끝
     *
     * 변경 전 정책 - 퀵 터미널 단축키 하나만 녹화했다.
     * 변경 후 정책 - 퀵 터미널과 퀵 메모가 같은 규칙을 쓴다. ⎋ 는 취소, ⌫ 는 지정 해제. 그 밖의 키는 ⌘·⌃·⌥(또는 F
     *   키)가 있고 전역 핫키로 등록할 수 있고 워크스페이스·앱 단축키, 다른 패널의 전역 단축키와 겹치지 않을 때만
     *   저장하고 바로 등록한다. 다른 앱이 쓰는 키라 등록이 실패하면 저장은 하되 알리고, 설정 화면에 등록 실패를 보인다.
     * 변경 이유 - 전역 핫키는 이 앱 안에서도 먼저 가로채므로 기존 단축키를 가리면 안 된다.
     * 영향 범위 - 전역 단축키 설정(`workspace.quickTerminal.shortcut`·`workspace.quickMemo.shortcut`)과 핫키 등록.
     */
    fn finish_quick_capture(&mut self, slot: HotKeySlot, key: &str, cx: &mut Context<Self>) {
        cx.global_mut::<QuickTerminal>().capture = None;
        cx.notify();
        let glyph = keymap::glyph(key);
        let keymap = cx.global::<WorkspaceKeymap>().0.clone();
        // 다른 패널이 쓰는 전역 단축키.
        let (other, other_name) = match slot {
            HotKeySlot::Terminal => (super::quick_memo::shortcut(cx), "Quick Memo"),
            HotKeySlot::Memo => (settings(cx).shortcut, "Quick Terminal"),
        };
        let shortcut = match key {
            "escape" => {
                register(cx);
                return;
            }
            "backspace" | "delete" => None,
            _ => match check_shortcut(key, &keymap) {
                Ok(shortcut)
                    if other
                        .as_deref()
                        .is_some_and(|k| keymap::same_key(k, &shortcut)) =>
                {
                    register(cx);
                    self.show_notice(
                        trf("%@ is already in use", &[&glyph]),
                        Some(tr(other_name)),
                        cx,
                    );
                    return;
                }
                Ok(shortcut) => Some(shortcut),
                Err(problem) => {
                    register(cx);
                    let (message, body) = match problem {
                        ShortcutProblem::NeedsModifier => (
                            tr("Use ⌘, ⌃ or ⌥ in a shortcut"),
                            Some(trf("%@ would block typing.", &[&glyph])),
                        ),
                        ShortcutProblem::Unsupported => {
                            (tr("This key can't be used as a global shortcut"), None)
                        }
                        ShortcutProblem::Workspace(owner) => (
                            trf("%@ is already in use", &[&glyph]),
                            Some(super::keys::shortcut_title(owner)),
                        ),
                        ShortcutProblem::App(name) => (
                            trf("%@ is already in use", &[&glyph]),
                            Some(format!("BeamLink: {}", tr(name))),
                        ),
                    };
                    self.show_notice(message, body, cx);
                    return;
                }
            },
        };
        let failed = match slot {
            HotKeySlot::Terminal => {
                update_settings(cx, |settings| settings.shortcut = shortcut);
                registration_failed(cx)
            }
            HotKeySlot::Memo => {
                super::quick_memo::set_shortcut(cx, shortcut);
                super::quick_memo::registration_failed(cx)
            }
        };
        if failed {
            self.show_notice(
                trf("%@ is already in use", &[&glyph]),
                Some(tr(
                    "Another app may already use this shortcut. Choose a different one.",
                )),
                cx,
            );
        }
    }
}

/// 너비·높이 선택지의 표시(pt).
pub fn size_label(value: u16) -> String {
    format!("{value} pt")
}
