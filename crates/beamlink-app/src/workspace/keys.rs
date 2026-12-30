//! 워크스페이스 단축키: 단축키 표([`Keymap`])를 gpui 묶음으로 걸고, 루트에서
//! 액션을 처리하고, 설정 화면의 키 녹화를 받는다.
//!
//! - 묶음은 모두 `Workspace` 문맥 — 문맥이 깊은 묶음이 앱 전역 묶음보다 이긴다. 처리기가 할 일이
//!   없으면 전파해서 다음 묶음(예: ⌘W → 앱의 창 닫기)으로 넘긴다.
//! - 덮어쓰기를 바꾸면 gpui 에 묶음 하나만 지우는 길이 없어 전부 지우고 앱 메뉴·입력창·워크스페이스
//!   묶음을 다시 건다([`rebind_all`]), 메뉴의 키 표시도 다시 만든다.
//! - 대화상자·메뉴가 열려 있으면 피커를 여는 키(팔레트·전환)만 받고, 나머지는 무시한다(⌘W 는 그
//!   대화상자를 닫는다).
//! - 키 녹화는 묶음보다 먼저 도는 키 가로채기로 받는다(이미 묶인 키도 잡힌다): Esc = 취소, ⌫ = 키 없음,
//!   ⌘·⌃·⌥ 없는 맨 키는 거절, 다른 단축키·앱 키와 겹치면 거절하고 안내.

use gpui::{
    AnyWindowHandle, App, Context, Div, Global, InteractiveElement as _, KeyBinding, WeakEntity,
    Window, actions,
};

use super::dialog::PromptPurpose;
use super::model::keymap::{self, Keymap, Shortcut, is_modifier_only, usable_shortcut};
use super::model::layout::Direction;
use super::panes::PaneAction;
use super::view::{WorkspaceRequest, WorkspaceView};
use crate::l10n::{tr, trf};
use crate::macos::UserDefaults;

/// 워크스페이스 창의 키 문맥.
pub const KEY_CONTEXT: &str = "Workspace";

actions!(
    workspace,
    [
        CommandPalette,
        SwitchProject,
        SwitchWorktree,
        SelectTheme,
        WorkspaceSettings,
        AddProject,
        ToggleSidebar,
        NavigateBack,
        NavigateForward,
        NewTab,
        ExistingTerminals,
        CloseTab,
        RenameTab,
        NextTab,
        PreviousTab,
        SelectTab1,
        SelectTab2,
        SelectTab3,
        SelectTab4,
        SelectTab5,
        SelectTab6,
        SelectTab7,
        SelectTab8,
        SelectTab9,
        NextProject,
        PreviousProject,
        SelectProject1,
        SelectProject2,
        SelectProject3,
        SelectProject4,
        SelectProject5,
        SelectProject6,
        SelectProject7,
        SelectProject8,
        SelectProject9,
        ClosePane,
        SplitRight,
        SplitDown,
        ToggleZoomPane,
        FocusPaneLeft,
        FocusPaneRight,
        FocusPaneUp,
        FocusPaneDown,
        ToggleFiles,
        QuickOpen,
        FindInFiles,
        QuickNote,
        VoiceInput,
    ]
);

/// 지금 단축키 표(앱 전역).
pub struct WorkspaceKeymap(pub Keymap);

impl Global for WorkspaceKeymap {}

/// 설정 화면에서 녹화 중인 단축키.
struct KeyCapture {
    view: WeakEntity<WorkspaceView>,
    window: AnyWindowHandle,
    target: Shortcut,
}

#[derive(Default)]
struct CaptureState(Option<KeyCapture>);

impl Global for CaptureState {}

fn binding(shortcut: Shortcut, key: &str) -> KeyBinding {
    let c = Some(KEY_CONTEXT);
    macro_rules! numbered {
        ($n:expr, [$($a:ident),*]) => {{
            let actions: [fn(&str, Option<&str>) -> KeyBinding; 9] =
                [$(|k, c| KeyBinding::new(k, $a, c)),*];
            actions[usize::from($n).clamp(1, 9) - 1](key, c)
        }};
    }
    match shortcut {
        Shortcut::CommandPalette => KeyBinding::new(key, CommandPalette, c),
        Shortcut::SwitchProject => KeyBinding::new(key, SwitchProject, c),
        Shortcut::SwitchWorktree => KeyBinding::new(key, SwitchWorktree, c),
        Shortcut::SelectTheme => KeyBinding::new(key, SelectTheme, c),
        Shortcut::WorkspaceSettings => KeyBinding::new(key, WorkspaceSettings, c),
        Shortcut::AddProject => KeyBinding::new(key, AddProject, c),
        Shortcut::ToggleSidebar => KeyBinding::new(key, ToggleSidebar, c),
        Shortcut::NavigateBack => KeyBinding::new(key, NavigateBack, c),
        Shortcut::NavigateForward => KeyBinding::new(key, NavigateForward, c),
        Shortcut::NewTab => KeyBinding::new(key, NewTab, c),
        Shortcut::ExistingTerminals => KeyBinding::new(key, ExistingTerminals, c),
        Shortcut::CloseTab => KeyBinding::new(key, CloseTab, c),
        Shortcut::RenameTab => KeyBinding::new(key, RenameTab, c),
        Shortcut::NextTab => KeyBinding::new(key, NextTab, c),
        Shortcut::PreviousTab => KeyBinding::new(key, PreviousTab, c),
        Shortcut::SelectTab(n) => numbered!(
            n,
            [
                SelectTab1, SelectTab2, SelectTab3, SelectTab4, SelectTab5, SelectTab6, SelectTab7,
                SelectTab8, SelectTab9
            ]
        ),
        Shortcut::NextProject => KeyBinding::new(key, NextProject, c),
        Shortcut::PreviousProject => KeyBinding::new(key, PreviousProject, c),
        Shortcut::SelectProject(n) => numbered!(
            n,
            [
                SelectProject1,
                SelectProject2,
                SelectProject3,
                SelectProject4,
                SelectProject5,
                SelectProject6,
                SelectProject7,
                SelectProject8,
                SelectProject9
            ]
        ),
        Shortcut::ClosePane => KeyBinding::new(key, ClosePane, c),
        Shortcut::SplitRight => KeyBinding::new(key, SplitRight, c),
        Shortcut::SplitDown => KeyBinding::new(key, SplitDown, c),
        Shortcut::ToggleZoomPane => KeyBinding::new(key, ToggleZoomPane, c),
        Shortcut::FocusPane(Direction::Left) => KeyBinding::new(key, FocusPaneLeft, c),
        Shortcut::FocusPane(Direction::Right) => KeyBinding::new(key, FocusPaneRight, c),
        Shortcut::FocusPane(Direction::Up) => KeyBinding::new(key, FocusPaneUp, c),
        Shortcut::FocusPane(Direction::Down) => KeyBinding::new(key, FocusPaneDown, c),
        Shortcut::ToggleFiles => KeyBinding::new(key, ToggleFiles, c),
        Shortcut::QuickOpen => KeyBinding::new(key, QuickOpen, c),
        Shortcut::FindInFiles => KeyBinding::new(key, FindInFiles, c),
        Shortcut::QuickNote => KeyBinding::new(key, QuickNote, c),
        Shortcut::VoiceInput => KeyBinding::new(key, VoiceInput, c),
    }
}

fn bind_workspace(cx: &mut App) {
    let keymap = cx.global::<WorkspaceKeymap>().0.clone();
    let bindings: Vec<KeyBinding> = Shortcut::all()
        .into_iter()
        .flat_map(|s| {
            keymap
                .keys(s)
                .into_iter()
                // decode 가 거른 키만 남지만, 묶음 생성이 잘못된 키에서 멈추지 않게 한 번 더.
                .filter(|k| keymap::normalize(k).is_some())
                .map(move |k| binding(s, &k))
        })
        .collect();
    cx.bind_keys(bindings);
    // 퀵 터미널·퀵 메모 패널의 닫기 키(페인·탭 닫기 키 = 패널 숨김)도 같은 키맵으로.
    super::quick_terminal::bind_keys(cx);
    super::quick_memo::bind_keys(cx);
}

/// 앱 시작 때 한 번: 단축키 표를 읽어 묶고, 키 녹화 가로채기를 건다.
pub fn init(cx: &mut App) {
    let defaults = UserDefaults::standard();
    let keymap = Keymap::load(|key| crate::launch::Preferences::string(&defaults, key));
    cx.set_global(WorkspaceKeymap(keymap));
    cx.set_global(CaptureState::default());
    bind_workspace(cx);
    cx.intercept_keystrokes(|event, window, cx| {
        let Some((view, capture_window)) = cx
            .global::<CaptureState>()
            .0
            .as_ref()
            .map(|c| (c.view.clone(), c.window))
        else {
            return;
        };
        if capture_window != window.window_handle() || is_modifier_only(&event.keystroke.key) {
            return;
        }
        cx.stop_propagation();
        let key = event.keystroke.unparse();
        let _ = view.update(cx, |view, cx| view.finish_capture(&key, cx));
    })
    .detach();
}

/// 묶음을 모두 지우고 다시 건다(앱 메뉴·입력창·워크스페이스), 메뉴 키 표시도 다시.
pub fn rebind_all(cx: &mut App) {
    cx.clear_key_bindings();
    crate::menus::bind_keys(cx);
    crate::text_field::init(cx);
    crate::text_area::init(cx);
    bind_workspace(cx);
    crate::menus::refresh(cx);
}

/// 단축키 첫 키의 글리프(없으면 None).
pub fn label(cx: &App, shortcut: Shortcut) -> Option<String> {
    cx.try_global::<WorkspaceKeymap>()
        .and_then(|k| k.0.label(shortcut))
}

/// 단축키 이름(지역화, 번호 붙은 것 포함).
pub fn shortcut_title(shortcut: Shortcut) -> String {
    match shortcut.title_key() {
        (key, Some(n)) => trf(key, &[&n.to_string()]),
        (key, None) => tr(key),
    }
}

/// 툴팁 힌트 "이름 (키)". 키가 없으면 이름만.
pub fn hint(cx: &App, title: String, shortcut: Shortcut) -> String {
    match label(cx, shortcut) {
        Some(key) => format!("{title} ({key})"),
        None => title,
    }
}

/// `len` 개 중 `current` 에서 `delta` 만큼(양 끝에서 돎). 목록이 비면 None, 지금 것이 없으면 처음/끝.
pub fn step_index(len: usize, current: Option<usize>, delta: isize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let len_i = len as isize;
    Some(match current {
        Some(i) => (i as isize + delta).rem_euclid(len_i) as usize,
        None if delta < 0 => len - 1,
        None => 0,
    })
}

impl WorkspaceView {
    fn busy(&self) -> bool {
        self.dialog.is_some() || self.context_menu.is_some()
    }

    fn scope(&self) -> Option<String> {
        self.arrangement
            .active_scope
            .clone()
            .filter(|s| !s.is_empty())
    }

    /// 고른 탭과 그 포커스 페인(없으면 첫 페인).
    pub(super) fn focused_pane(
        &self,
    ) -> Option<(beamlink_protocol::Uuid, beamlink_protocol::Uuid)> {
        if self.settings_active() {
            return None;
        }
        let scope = self.scope();
        let tab = self.arrangement.selected(scope.as_deref())?;
        let pane = tab
            .focused_pane
            .filter(|p| tab.root.contains(*p))
            .or_else(|| tab.root.leaves().first().map(|(id, _)| *id))?;
        Some((tab.id, pane))
    }

    fn select_tab_at(&mut self, index: usize, cx: &mut Context<Self>) {
        let scope = self.scope();
        let id = self
            .arrangement
            .tabs_in(scope.as_deref())
            .get(index)
            .map(|t| t.id);
        if let Some(id) = id {
            self.select_tab(id, cx);
        }
    }

    fn cycle_tab(&mut self, delta: isize, cx: &mut Context<Self>) {
        let scope = self.scope();
        let tabs: Vec<_> = self
            .arrangement
            .tabs_in(scope.as_deref())
            .iter()
            .map(|t| t.id)
            .collect();
        let current = if self.settings_active() {
            None
        } else {
            let selected = self.arrangement.selected(scope.as_deref()).map(|t| t.id);
            tabs.iter().position(|t| Some(*t) == selected)
        };
        if let Some(i) = step_index(tabs.len(), current, delta) {
            self.select_tab(tabs[i], cx);
        }
    }

    fn go_to_project(&mut self, index: Option<usize>, delta: isize, cx: &mut Context<Self>) {
        let order: Vec<String> = self.project_order().into_iter().map(|(p, _)| p).collect();
        let target = match index {
            Some(i) => order.get(i).cloned(),
            None => {
                let current = self.current_project();
                let at = order.iter().position(|p| Some(p) == current.as_ref());
                step_index(order.len(), at, delta).map(|i| order[i].clone())
            }
        };
        if let Some(path) = target {
            self.switch_to_project(&path, cx);
        }
    }

    fn close_pane_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog.is_some() {
            self.close_dialog(cx);
            return;
        }
        if self.context_menu.is_some() {
            self.close_context_menu(window, cx);
            return;
        }
        if self.settings_active() {
            self.close_settings_tab(cx);
            return;
        }
        let scope = self.scope();
        let pinned_single = self
            .arrangement
            .selected(scope.as_deref())
            .is_some_and(|t| t.pinned && t.root.leaves().len() == 1);
        match self.focused_pane() {
            // 고정 탭은 키로 닫지 않는다 — 마지막 페인이면 탭이 닫히므로 막는다.
            Some(_) if pinned_single => {}
            Some((tab, pane)) => self.close_pane(tab, pane, cx),
            // 닫을 게 없으면 다음 묶음(앱의 창 닫기)으로.
            None => cx.propagate(),
        }
    }

    fn close_tab_key(&mut self, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        if self.settings_active() {
            self.close_settings_tab(cx);
            return;
        }
        let scope = self.scope();
        if let Some(tab) = self.arrangement.selected(scope.as_deref())
            && !tab.pinned
        {
            let id = tab.id;
            self.close_tabs(&[id], cx);
        }
    }

    fn rename_tab_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy() || self.settings_active() {
            return;
        }
        let scope = self.scope();
        let Some(tab) = self.arrangement.selected(scope.as_deref()) else {
            return;
        };
        let (id, title) = (tab.id, self.tab_label(tab));
        self.open_prompt(
            PromptPurpose::RenameTab(id),
            tr("Rename Tab"),
            &title,
            window,
            cx,
        );
    }

    fn pane_key(&mut self, action: PaneAction, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        if let Some((tab, pane)) = self.focused_pane() {
            self.pane_action(tab, pane, action, cx);
        }
    }

    fn focus_pane_key(&mut self, direction: Direction, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        let Some((tab, pane)) = self.focused_pane() else {
            return;
        };
        let next = self
            .arrangement
            .tabs
            .iter()
            .find(|t| t.id == tab)
            .and_then(|t| t.root.neighbor(pane, direction));
        if let Some(next) = next {
            self.focus_pane(tab, next, cx);
        }
    }

    /// 루트에 워크스페이스 액션 처리기를 단다.
    pub(super) fn with_key_actions(root: Div, cx: &mut Context<Self>) -> Div {
        macro_rules! on {
            ($root:expr, $action:ty, |$view:ident, $window:ident, $cx:ident| $body:expr) => {
                $root.on_action(cx.listener(|$view, _: &$action, $window, $cx| $body))
            };
        }
        macro_rules! quiet {
            ($view:ident, $body:expr) => {
                if !$view.busy() {
                    $body
                }
            };
        }
        let root = on!(root, CommandPalette, |view, window, cx| {
            view.open_command_palette(window, cx)
        });
        let root = on!(root, SwitchProject, |view, window, cx| {
            view.open_project_switcher(window, cx)
        });
        let root = on!(root, SwitchWorktree, |view, window, cx| {
            view.open_worktree_picker(window, cx)
        });
        let root = on!(root, SelectTheme, |view, window, cx| {
            view.open_theme_picker(window, cx)
        });
        let root = on!(root, WorkspaceSettings, |view, _w, cx| quiet!(
            view,
            view.open_settings_tab(cx)
        ));
        let root = on!(root, AddProject, |view, window, cx| quiet!(
            view,
            view.add_folders(None, window, cx)
        ));
        let root = on!(root, ToggleSidebar, |view, _w, cx| quiet!(
            view,
            view.toggle_sidebar(cx)
        ));
        let root = on!(root, ToggleFiles, |view, _w, cx| quiet!(
            view,
            view.set_files_panel(!view.settings.files_panel_open, cx)
        ));
        let root = on!(root, QuickOpen, |view, window, cx| quiet!(
            view,
            view.open_quick_open(window, cx)
        ));
        let root = on!(root, FindInFiles, |view, window, cx| quiet!(
            view,
            view.open_find_in_files(window, cx)
        ));
        let root = on!(root, QuickNote, |view, _w, cx| quiet!(
            view,
            view.quick_note(cx)
        ));
        let root = on!(root, VoiceInput, |view, _w, cx| quiet!(
            view,
            view.toggle_voice(cx)
        ));
        let root = on!(root, NavigateBack, |view, _w, cx| quiet!(
            view,
            view.navigate(false, cx)
        ));
        let root = on!(root, NavigateForward, |view, _w, cx| quiet!(
            view,
            view.navigate(true, cx)
        ));
        let root = on!(root, NewTab, |view, _w, cx| quiet!(
            view,
            cx.emit(WorkspaceRequest::NewTab)
        ));
        let root = on!(root, ExistingTerminals, |view, window, cx| {
            view.open_session_picker(window, cx)
        });
        let root = on!(root, CloseTab, |view, _w, cx| view.close_tab_key(cx));
        let root = on!(root, RenameTab, |view, window, cx| view
            .rename_tab_key(window, cx));
        let root = on!(root, NextTab, |view, _w, cx| quiet!(
            view,
            view.cycle_tab(1, cx)
        ));
        let root = on!(root, PreviousTab, |view, _w, cx| quiet!(
            view,
            view.cycle_tab(-1, cx)
        ));
        let root = on!(root, SelectTab1, |view, _w, cx| quiet!(
            view,
            view.select_tab_at(0, cx)
        ));
        let root = on!(root, SelectTab2, |view, _w, cx| quiet!(
            view,
            view.select_tab_at(1, cx)
        ));
        let root = on!(root, SelectTab3, |view, _w, cx| quiet!(
            view,
            view.select_tab_at(2, cx)
        ));
        let root = on!(root, SelectTab4, |view, _w, cx| quiet!(
            view,
            view.select_tab_at(3, cx)
        ));
        let root = on!(root, SelectTab5, |view, _w, cx| quiet!(
            view,
            view.select_tab_at(4, cx)
        ));
        let root = on!(root, SelectTab6, |view, _w, cx| quiet!(
            view,
            view.select_tab_at(5, cx)
        ));
        let root = on!(root, SelectTab7, |view, _w, cx| quiet!(
            view,
            view.select_tab_at(6, cx)
        ));
        let root = on!(root, SelectTab8, |view, _w, cx| quiet!(
            view,
            view.select_tab_at(7, cx)
        ));
        let root = on!(root, SelectTab9, |view, _w, cx| quiet!(
            view,
            view.select_tab_at(8, cx)
        ));
        let root = on!(root, NextProject, |view, _w, cx| quiet!(
            view,
            view.go_to_project(None, 1, cx)
        ));
        let root = on!(root, PreviousProject, |view, _w, cx| quiet!(
            view,
            view.go_to_project(None, -1, cx)
        ));
        let root = on!(root, SelectProject1, |view, _w, cx| quiet!(
            view,
            view.go_to_project(Some(0), 0, cx)
        ));
        let root = on!(root, SelectProject2, |view, _w, cx| quiet!(
            view,
            view.go_to_project(Some(1), 0, cx)
        ));
        let root = on!(root, SelectProject3, |view, _w, cx| quiet!(
            view,
            view.go_to_project(Some(2), 0, cx)
        ));
        let root = on!(root, SelectProject4, |view, _w, cx| quiet!(
            view,
            view.go_to_project(Some(3), 0, cx)
        ));
        let root = on!(root, SelectProject5, |view, _w, cx| quiet!(
            view,
            view.go_to_project(Some(4), 0, cx)
        ));
        let root = on!(root, SelectProject6, |view, _w, cx| quiet!(
            view,
            view.go_to_project(Some(5), 0, cx)
        ));
        let root = on!(root, SelectProject7, |view, _w, cx| quiet!(
            view,
            view.go_to_project(Some(6), 0, cx)
        ));
        let root = on!(root, SelectProject8, |view, _w, cx| quiet!(
            view,
            view.go_to_project(Some(7), 0, cx)
        ));
        let root = on!(root, SelectProject9, |view, _w, cx| quiet!(
            view,
            view.go_to_project(Some(8), 0, cx)
        ));
        let root = on!(root, ClosePane, |view, window, cx| view
            .close_pane_key(window, cx));
        let root = on!(root, SplitRight, |view, _w, cx| view
            .pane_key(PaneAction::SplitRight, cx));
        let root = on!(root, SplitDown, |view, _w, cx| view
            .pane_key(PaneAction::SplitDown, cx));
        let root = on!(root, ToggleZoomPane, |view, _w, cx| view
            .pane_key(PaneAction::Zoom, cx));
        let root = on!(root, FocusPaneLeft, |view, _w, cx| view
            .focus_pane_key(Direction::Left, cx));
        let root = on!(root, FocusPaneRight, |view, _w, cx| view
            .focus_pane_key(Direction::Right, cx));
        let root = on!(root, FocusPaneUp, |view, _w, cx| view
            .focus_pane_key(Direction::Up, cx));
        on!(root, FocusPaneDown, |view, _w, cx| view
            .focus_pane_key(Direction::Down, cx))
    }

    // ── 키 녹화(설정 Keyboard) ────────────────────────────────────────────

    /// `shortcut` 의 키 녹화를 시작한다(다른 녹화는 끝난다).
    pub(super) fn start_capture(
        &mut self,
        shortcut: Shortcut,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        super::quick_terminal::cancel_capture(cx);
        let view = cx.entity().downgrade();
        cx.global_mut::<CaptureState>().0 = Some(KeyCapture {
            view,
            window: window.window_handle(),
            target: shortcut,
        });
        cx.notify();
    }

    /// 녹화 중인 단축키(이 창의 것만).
    pub(super) fn capturing(&self, cx: &Context<Self>) -> Option<Shortcut> {
        let me = cx.entity_id();
        cx.try_global::<CaptureState>()
            .and_then(|s| s.0.as_ref())
            .filter(|c| c.view.entity_id() == me)
            .map(|c| c.target)
    }

    pub(super) fn cancel_capture(&mut self, cx: &mut Context<Self>) {
        // 전역 단축키(퀵 터미널·퀵 메모) 녹화도 같이 끝낸다(설정 분류를 옮기거나 탭을 닫을 때).
        if super::quick_terminal::capturing(&cx.entity().downgrade(), cx).is_some() {
            super::quick_terminal::cancel_capture(cx);
            cx.notify();
        }
        if self.capturing(cx).is_some() {
            cx.global_mut::<CaptureState>().0 = None;
            cx.notify();
        }
    }

    fn finish_capture(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(target) = self.capturing(cx) else {
            return;
        };
        cx.global_mut::<CaptureState>().0 = None;
        cx.notify();
        match key {
            "escape" => return,
            // ⌫ = 이 단축키의 키를 없앤다.
            "backspace" | "delete" => {
                self.save_shortcut(target, Vec::new(), cx);
                return;
            }
            _ => {}
        }
        let glyph = keymap::glyph(key);
        if !usable_shortcut(key) {
            self.show_notice(
                tr("Use ⌘, ⌃ or ⌥ in a shortcut"),
                Some(trf("%@ would block typing.", &[&glyph])),
                cx,
            );
            return;
        }
        let keymap = cx.global::<WorkspaceKeymap>().0.clone();
        if let Some(owner) = keymap.owner(key, target) {
            self.show_notice(
                trf("%@ is already in use", &[&glyph]),
                Some(shortcut_title(owner)),
                cx,
            );
            return;
        }
        if let Some(app) = Keymap::app_owner(key, target) {
            self.show_notice(
                trf("%@ is already in use", &[&glyph]),
                Some(format!("BeamLink: {}", tr(app))),
                cx,
            );
            return;
        }
        self.save_shortcut(target, vec![key.to_string()], cx);
    }

    /// 덮어쓰기를 저장하고 묶음을 다시 건다.
    fn save_shortcut(&mut self, shortcut: Shortcut, keys: Vec<String>, cx: &mut Context<Self>) {
        UserDefaults::standard().set_string(
            &format!("{}{}", keymap::OVERRIDE_PREFIX, shortcut.id()),
            &keymap::encode(&keys),
        );
        cx.global_mut::<WorkspaceKeymap>().0.set(shortcut, keys);
        rebind_all(cx);
        cx.notify();
    }

    /// 기본 키로 되돌린다.
    pub(super) fn reset_shortcut(&mut self, shortcut: Shortcut, cx: &mut Context<Self>) {
        UserDefaults::standard().remove(&format!("{}{}", keymap::OVERRIDE_PREFIX, shortcut.id()));
        cx.global_mut::<WorkspaceKeymap>().0.reset(shortcut);
        rebind_all(cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stepping_wraps_and_starts_from_an_end() {
        assert_eq!(step_index(0, None, 1), None);
        assert_eq!(step_index(3, Some(2), 1), Some(0));
        assert_eq!(step_index(3, Some(0), -1), Some(2));
        assert_eq!(step_index(3, Some(1), 1), Some(2));
        assert_eq!(step_index(3, None, 1), Some(0));
        assert_eq!(step_index(3, None, -1), Some(2));
    }

    #[test]
    fn every_shortcut_has_a_binding() {
        // 모든 단축키(번호 1~9 포함)가 묶음을 만든다(잘못된 액션 매핑이면 패닉).
        for shortcut in Shortcut::all() {
            for key in shortcut.defaults() {
                let b = binding(shortcut, &key);
                assert_eq!(b.keystrokes().len(), 1);
            }
        }
    }
}
