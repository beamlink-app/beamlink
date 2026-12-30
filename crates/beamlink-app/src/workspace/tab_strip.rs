//! 탭 스트립.
//!
//! - 높이 32. 탭 폭 = (창 폭 − 사이드바 − 앞 여백 − 새 탭 단추) / 탭 수, 44~200 으로 자른다. 이상
//!   폭이 44 보다 작으면 새 탭 단추는 스트립 밖 오른쪽에 붙는다. 탭이 많으면 가로로 스크롤.
//! - 셀: 오른쪽 1px 경계, 12pt. 선택 탭은 면 바탕·전경·Medium, 나머지는 흐린 글자. 80 이상이면
//!   글리프 + 제목, 아니면 글리프만 가운데. 닫기 단추(14, ✕ 10)는 선택 탭이나 hover 때만, 고정 탭은
//!   없다. 선택 탭 아래 2px 강조선. 왼쪽 = 선택, 가운데 = 닫기, 오른쪽 = 탭 메뉴.

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, FontWeight, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    Window, div, px,
};

use super::dialog::PromptPurpose;
use super::model::layout::PaneContent;
use super::model::sessions::SessionStatus;
use super::model::state::{CloseWhich, Tab};
use super::style::colors::UiColors;
use super::style::metrics::{Sizes, base};
use super::view::{WorkspaceRequest, WorkspaceView, drag_area, glyph, navigation_width};
use crate::l10n::tr;
use beamlink_protocol::Uuid;

const MIN_TAB: f32 = 44.0;
const MAX_TAB: f32 = 200.0;
const TITLE_FROM: f32 = 80.0;
/// 기존 터미널 단추가 차지하는 폭(글리프·숫자·여백).
const EXISTING_BUTTON: f32 = 44.0;

/// 끌고 있는 탭(탭 줄 안에서 자리 바꾸기).
pub struct DraggedTab {
    pub id: Uuid,
    pub title: String,
}

/// 세션 상태 색(테마 색으로): 입력 필요 = danger, 작업 중 = accent, 완료 = 초록, 그 외 = 기본.
pub fn status_color(status: SessionStatus, colors: &UiColors) -> Option<gpui::Hsla> {
    match status {
        SessionStatus::Blocked => Some(colors.danger),
        SessionStatus::Working => Some(colors.accent),
        SessionStatus::Done => Some(colors.diff_added),
        SessionStatus::Idle | SessionStatus::Unknown => None,
    }
}

/// 탭 폭(이상 폭, 실제 폭).
pub fn tab_widths(available: f32, count: usize, sizes: Sizes) -> (f32, f32) {
    let ideal = available / count.max(1) as f32;
    let width = ideal.clamp(f32::from(sizes.px(MIN_TAB)), f32::from(sizes.px(MAX_TAB)));
    (ideal, width)
}

/// 탭의 대표 페인 콘텐츠: 포커스 페인, 없으면 첫 페인.
fn tab_content(tab: &Tab) -> Option<&PaneContent> {
    tab.focused_pane
        .and_then(|p| tab.root.content(p))
        .or_else(|| tab.root.leaves().first().map(|(_, c)| *c))
}

/*
 * 탭 제목·아이콘 (사용자 보고 2026-12-08 "이슈관리, 배포관리, 노트 등 열었을 때 탭 타이틀 표시가 안됨. 아이콘도 같이 표시")
 *
 * 변경 전 정책 - `tab_title` 은 `Terminal` 과 파일 경로가 있는 페인만 처리해 `Deck`(이슈·배포·노트·브랜치 정리·
 *   컨트롤 룸·하위 작업) 탭이 빈 제목으로 보였고, 탭 아이콘도 늘 `terminal` 글리프였다.
 * 변경 후 정책 - `Deck` 페인은 `deck_surfaces::view_title` 의 지역화 문자열을 제목으로 쓰고, 탭 아이콘도
 *   `Deck` → `view_symbol`, `Diff` → `arrow.triangle.branch`, `Editor` → 파일 아이콘, `Terminal` → `terminal` 로 구분한다.
 * 변경 이유 - 관리 탭을 여러 개 열었을 때 어떤 탭인지 제목과 아이콘으로 바로 식별할 수 있게.
 * 영향 범위 - 워크스페이스 탭 스트립의 제목과 아이콘 표시.
 */
/// 탭에 보일 이름: 정한 제목, 아니면 포커스(없으면 첫) 페인이 보여 주는 것. 세션 이름은 스토어가
/// 붙인다.
pub fn tab_title(tab: &Tab) -> String {
    if let Some(title) = tab.title.as_deref().filter(|t| !t.trim().is_empty()) {
        return title.to_string();
    }
    match tab_content(tab) {
        Some(PaneContent::Terminal(id) | PaneContent::RemoteTerminal { id, .. }) => id.clone(),
        Some(PaneContent::Deck { view, .. }) => tr(super::deck_surfaces::view_title(view)),
        Some(other) => super::panes::file_title(other),
        None => String::new(),
    }
}

/// 탭에 보일 SF Symbol 이름(벨·핀이 아닐 때).
pub fn tab_symbol(tab: &Tab) -> &'static str {
    match tab_content(tab) {
        Some(PaneContent::Deck { view, .. }) => super::deck_surfaces::view_symbol(view),
        Some(PaneContent::Diff { .. }) => "arrow.triangle.branch",
        Some(PaneContent::Editor { path }) => {
            let name = std::path::Path::new(path)
                .file_name()
                .map_or("", |n| n.to_str().unwrap_or(""));
            super::files_panel::file_symbol(name, false, false)
        }
        Some(PaneContent::RemoteTerminal { .. }) => "desktopcomputer",
        Some(PaneContent::Terminal(_)) | None => "terminal",
    }
}

/// 탭 메뉴 항목(순서 = 메뉴 행, None = 구분선).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MenuItem {
    Pin,
    NewLeft,
    NewRight,
    MoveLeft,
    MoveRight,
    Close,
    CloseOthers,
    CloseLeft,
    CloseRight,
}

const MENU: [Option<MenuItem>; 12] = [
    Some(MenuItem::Pin),
    None,
    Some(MenuItem::NewLeft),
    Some(MenuItem::NewRight),
    None,
    Some(MenuItem::MoveLeft),
    Some(MenuItem::MoveRight),
    None,
    Some(MenuItem::Close),
    Some(MenuItem::CloseOthers),
    Some(MenuItem::CloseLeft),
    Some(MenuItem::CloseRight),
];

impl WorkspaceView {
    fn current_scope(&self) -> Option<String> {
        self.arrangement
            .active_scope
            .clone()
            .filter(|s| !s.is_empty())
    }

    pub(super) fn select_tab(&mut self, tab: Uuid, cx: &mut Context<Self>) {
        let scope = self.current_scope();
        self.arrangement.select(tab, scope.as_deref());
        self.deactivate_settings(cx);
        cx.notify();
    }

    /// 탭 줄에서 끌어 온 탭을 `target` 탭 자리에 놓는다(같은 폴더 탭 사이만).
    pub(super) fn drop_tab_on(&mut self, tab: Uuid, target: Uuid, cx: &mut Context<Self>) {
        if tab != target && self.arrangement.move_tab_to(tab, target) {
            cx.notify();
        }
    }

    /// 탭을 바로 지운다. 세션 정책은 입구 [`Self::close_tabs`](`session_requests.rs`)가
    /// 먼저 정한다.
    pub(super) fn remove_tabs(&mut self, tabs: &[Uuid], cx: &mut Context<Self>) {
        for tab in tabs {
            if self.arrangement.remove_tab(*tab).is_some() {
                cx.emit(WorkspaceRequest::TabClosed(*tab));
            }
        }
        cx.notify();
    }

    fn menu_chosen(&mut self, tab: Uuid, item: MenuItem, cx: &mut Context<Self>) {
        match item {
            MenuItem::Pin => {
                if let Some(t) = self.arrangement.tabs.iter_mut().find(|t| t.id == tab) {
                    t.pinned = !t.pinned;
                }
                cx.notify();
            }
            MenuItem::NewLeft => cx.emit(WorkspaceRequest::NewTabBeside {
                anchor: tab,
                right: false,
            }),
            MenuItem::NewRight => cx.emit(WorkspaceRequest::NewTabBeside {
                anchor: tab,
                right: true,
            }),
            MenuItem::MoveLeft => {
                self.arrangement.move_tab(tab, -1);
                cx.notify();
            }
            MenuItem::MoveRight => {
                self.arrangement.move_tab(tab, 1);
                cx.notify();
            }
            MenuItem::Close => self.close_tabs(&[tab], cx),
            MenuItem::CloseOthers => {
                let tabs = self.arrangement.tabs_to_close(tab, CloseWhich::Others);
                self.close_tabs(&tabs, cx);
            }
            MenuItem::CloseLeft => {
                let tabs = self.arrangement.tabs_to_close(tab, CloseWhich::Left);
                self.close_tabs(&tabs, cx);
            }
            MenuItem::CloseRight => {
                let tabs = self.arrangement.tabs_to_close(tab, CloseWhich::Right);
                self.close_tabs(&tabs, cx);
            }
        }
    }

    fn open_tab_menu(
        &mut self,
        tab: Uuid,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pinned = self
            .arrangement
            .tabs
            .iter()
            .any(|t| t.id == tab && t.pinned);
        let title = |item: MenuItem| -> String {
            tr(match item {
                MenuItem::Pin if pinned => "Unpin Tab",
                MenuItem::Pin => "Pin Tab",
                MenuItem::NewLeft => "New Tab to the Left",
                MenuItem::NewRight => "New Tab to the Right",
                MenuItem::MoveLeft => "Move Tab Left",
                MenuItem::MoveRight => "Move Tab Right",
                MenuItem::Close => "Close Tab",
                MenuItem::CloseOthers => "Close Other Tabs",
                MenuItem::CloseLeft => "Close Tabs to the Left",
                MenuItem::CloseRight => "Close Tabs to the Right",
            })
        };
        let mut menu = super::context_menu::MenuBuilder::new();
        for row in MENU {
            match row {
                Some(item) => {
                    menu.item(title(item), move |view, _, cx| {
                        view.menu_chosen(tab, item, cx)
                    });
                }
                None => menu.separator(),
            }
        }
        // 세션이 하나인 탭: 세션 이름 변경·세션 종료(현행 탭 메뉴).
        let single = self
            .arrangement
            .tabs
            .iter()
            .find(|t| t.id == tab)
            .and_then(|t| self.single_session(t))
            .map(|s| {
                let name = s.display_name().unwrap_or_else(|| tr("Shell"));
                (s.id.clone(), name)
            });
        if let Some((id, name)) = single {
            menu.separator();
            let (i, current) = (id.clone(), name.clone());
            menu.item(tr("Rename Session…"), move |view, window, cx| {
                view.open_prompt(
                    PromptPurpose::RenameSession(i.clone()),
                    tr("Session Name"),
                    &current,
                    window,
                    cx,
                );
            });
            menu.item(tr("End Session…"), move |view, window, cx| {
                view.confirm_end_terminal(id.clone(), &name, window, cx);
            })
            .set_destructive();
        }
        self.open_context_menu(menu, at, window, cx);
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "one tab cell with its look and handlers"
    )]
    fn tab_cell(
        &self,
        tab: &Tab,
        width: f32,
        selected: bool,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = tab.id;
        let group = SharedString::from(format!("tab-{id}"));
        let shows_title = width >= f32::from(sizes.px(TITLE_FROM));
        let foreground = if selected { colors.fg } else { colors.fg_muted };
        let icon = f32::from(sizes.px(14.0));
        // 활동 표시: 터미널 글리프를 가장 급한 세션 상태색으로, 입력이 필요하면 빨간 테두리.
        let status = self.tab_status(tab);
        // 벨이 울린 페인이 있으면 벨(accent)이 먼저(글리프 순서: 벨 > 핀 > 터미널).
        let bell = tab
            .root
            .leaves()
            .into_iter()
            .any(|(pane, _)| self.pane_bell(pane, cx));
        let mark = if bell {
            glyph("bell", icon, colors.accent, window)
        } else if tab.pinned {
            glyph("pin.fill", icon, foreground, window)
        } else {
            glyph(
                tab_symbol(tab),
                icon,
                status
                    .and_then(|s| status_color(s, colors))
                    .unwrap_or(foreground),
                window,
            )
        };
        let blocked = status == Some(SessionStatus::Blocked);
        let title = self.tab_label(tab);
        let title_for_drag = title.clone();
        let ghost_colors = colors.clone();
        let drop_mark = colors.accent;
        // 미리보기 탭(손대지 않아 다음 파일이 바꿔 쓸 탭)은 제목을 기울인다.
        let preview = self.preview_tab == Some(id);
        let label = div()
            .flex()
            .flex_1()
            .min_w(px(0.0))
            .items_center()
            .gap(sizes.px(6.0))
            .h_full()
            .when(shows_title, |row| row.pl(sizes.px(12.0)).pr(sizes.px(28.0)))
            .when(!shows_title, |row| row.justify_center())
            .child(
                div()
                    .flex()
                    .flex_none()
                    .when(!shows_title && !tab.pinned, |m| {
                        m.group_hover(group.clone(), |s| s.opacity(0.0))
                    })
                    .child(mark),
            )
            .when(shows_title, |row| {
                row.child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .font_weight(if selected {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .when(preview, |t| t.italic())
                        .truncate()
                        .child(title),
                )
            });
        let close = div()
            .id(SharedString::from(format!("close-{id}")))
            .absolute()
            .top_0()
            .h_full()
            .w(sizes.px(14.0))
            .flex()
            .items_center()
            .justify_center()
            .when(shows_title, |b| b.right(sizes.px(10.0)))
            .when(!shows_title, |b| {
                b.left(gpui::relative(0.5)).ml(sizes.px(-7.0))
            })
            .opacity(if selected && shows_title { 1.0 } else { 0.0 })
            .group_hover(group.clone(), |s| s.opacity(1.0))
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |view, _, _, cx| {
                cx.stop_propagation();
                view.close_tabs(&[id], cx);
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(sizes.px(14.0))
                    .rounded(sizes.px(4.0))
                    .hover(|s| s.bg(colors.hover))
                    .child(glyph(
                        "xmark",
                        f32::from(sizes.px(10.0)),
                        colors.fg_muted,
                        window,
                    )),
            );
        div()
            .id(group.clone())
            .group(group)
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .w(px(width))
            .h_full()
            .overflow_hidden()
            .border_r(px(1.0))
            .border_color(colors.border)
            .cursor_pointer()
            .text_size(sizes.px(base::FONT_BODY))
            .text_color(foreground)
            .when(selected, |c| c.bg(colors.surface))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    view.select_tab(id, cx);
                    // 두 번 누르면 미리보기 탭을 고정한다.
                    if event.click_count >= 2 {
                        view.keep_tab(id, cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |view, _, _, cx| {
                    cx.stop_propagation();
                    view.close_tabs(&[id], cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    view.open_tab_menu(id, event.position, window, cx);
                }),
            )
            /*
             * 탭 끌어 자리 바꾸기 (결함 beamlink-mac-mxotx99mw9b)
             *
             * 변경 전 정책 - 탭 자리는 탭 메뉴의 "왼쪽·오른쪽으로 옮기기"로만 바꿀 수 있었다(끌기 없음).
             * 변경 후 정책 - 탭을 끌어 다른 탭 위에 놓으면 그 탭 자리로 옮긴다(같은 폴더 탭 사이, 메뉴 이동과 같은 규칙).
             *   끄는 동안 놓을 탭의 왼쪽에 강조선.
             * 변경 이유 - 사용자 2026-12-16 "탭 드래그해서 위치 변경하는거 안된다".
             * 영향 범위 - 탭 줄 끌기·놓기만. 클릭·가운데 클릭·우클릭은 그대로.
             */
            .on_drag(
                DraggedTab {
                    id,
                    title: title_for_drag,
                },
                move |d, _, _, cx| {
                    cx.new(|_| {
                        super::project_sidebar::DragGhost::new(d.title.clone(), ghost_colors.clone())
                    })
                },
            )
            .drag_over::<DraggedTab>(move |style, _, _, _| {
                style.border_l_2().border_color(drop_mark)
            })
            .on_drop(cx.listener(move |view, d: &DraggedTab, _, cx| {
                view.drop_tab_on(d.id, id, cx);
            }))
            .child(label)
            .when(!tab.pinned, |c| c.child(close))
            .when(blocked, |c| {
                c.child(
                    div()
                        .absolute()
                        .inset_0()
                        .border_1()
                        .border_color(colors.danger.opacity(0.65)),
                )
            })
            .when(selected, |c| {
                c.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(px(2.0))
                        .bg(colors.accent),
                )
            })
            .into_any_element()
    }

    fn new_tab_button(
        &self,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id("new-tab")
            .tooltip(super::project_sidebar::text_tip(
                vec![super::keys::hint(
                    cx,
                    tr("New Tab"),
                    super::model::keymap::Shortcut::NewTab,
                )],
                colors,
            ))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .ml(sizes.spacing(2))
            .size(sizes.px(base::CONTROL_MEDIUM))
            .rounded(sizes.px(base::RADIUS_SM))
            .cursor_pointer()
            .hover(|s| s.bg(colors.hover))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|_, _, _, cx| {
                cx.stop_propagation();
                cx.emit(WorkspaceRequest::NewTab);
            }))
            .child(glyph(
                "plus",
                f32::from(sizes.px(base::FONT_BODY)),
                colors.fg_muted,
                window,
            ))
            .into_any_element()
    }

    /// 기존 터미널 단추: 지금 폴더에 탭 없는 세션이 있을 때만.
    /// 누르면 세션 피커.
    fn existing_terminals_button(
        &self,
        count: usize,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tip = super::keys::hint(
            cx,
            crate::l10n::trf("%@ Existing Terminals", &[&count.to_string()]),
            super::model::keymap::Shortcut::ExistingTerminals,
        );
        div()
            .id("existing-terminals")
            .tooltip(super::project_sidebar::text_tip(vec![tip], colors))
            .flex()
            .flex_none()
            .items_center()
            .gap(sizes.px(3.0))
            .h(sizes.px(base::CONTROL_MEDIUM))
            .px(sizes.px(5.0))
            .rounded(sizes.px(base::RADIUS_SM))
            .cursor_pointer()
            .hover(|s| s.bg(colors.hover))
            .text_size(sizes.px(base::FONT_FOOTNOTE))
            .text_color(colors.fg_muted)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|view, _, window, cx| {
                cx.stop_propagation();
                view.open_session_picker(window, cx);
            }))
            .child(glyph(
                "rectangle.stack",
                f32::from(sizes.px(base::FONT_BODY)),
                colors.fg_muted,
                window,
            ))
            .child(count.to_string())
            .into_any_element()
    }

    pub(super) fn tab_strip(
        &self,
        colors: &UiColors,
        sizes: Sizes,
        sidebar: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let leading = (navigation_width(sizes) - sidebar).max(0.0);
        let scope = self.current_scope();
        let tabs: Vec<Tab> = self
            .arrangement
            .tabs_in(scope.as_deref())
            .into_iter()
            .cloned()
            .collect();
        // 설정 탭이 앞에 있으면 보통 탭은 하나도 골라진 것으로 그리지 않는다.
        let selected = if self.settings_active() {
            None
        } else {
            self.arrangement.selected(scope.as_deref()).map(|t| t.id)
        };
        let new_tab_width = f32::from(sizes.px(base::CONTROL_MEDIUM) + sizes.spacing(2) * 2.0);
        let background = self.background_sessions().len();
        let existing = (background > 0)
            .then(|| self.existing_terminals_button(background, colors, sizes, window, cx));
        // 기존 터미널 단추 자리(글리프 + 숫자 + 여백).
        let existing_width = if existing.is_some() {
            f32::from(sizes.px(EXISTING_BUTTON))
        } else {
            0.0
        };
        // 오른쪽 끝 레일 토글(레일 항목이 있을 때만).
        let rail = self.rail_toggle(colors, sizes, window, cx);
        let rail_width = rail.as_ref().map_or(0.0, |(_, w)| *w);
        let available = (f32::from(window.viewport_size().width)
            - sidebar
            - leading
            - new_tab_width
            - existing_width
            - rail_width)
            .max(0.0);
        let count = tabs.len() + usize::from(self.settings_tab.is_some());
        let (ideal, width) = tab_widths(available, count, sizes);
        let mut cells: Vec<AnyElement> = tabs
            .iter()
            .map(|t| self.tab_cell(t, width, Some(t.id) == selected, colors, sizes, window, cx))
            .collect();
        cells.extend(self.settings_chip(width, colors, sizes, window, cx));
        let button = self.new_tab_button(colors, sizes, window, cx);
        let pinned_outside = ideal < f32::from(sizes.px(MIN_TAB));
        let mut row = div().flex().h_full().children(cells);
        let mut outside = None;
        if pinned_outside {
            outside = Some(button);
        } else {
            row = row.child(div().flex().items_center().h_full().child(button));
        }
        drag_area("tab-strip")
            .relative()
            .flex()
            .items_center()
            .h(sizes.px(32.0))
            .flex_none()
            .pl(px(leading))
            .child(
                div()
                    .id("tabs-scroll")
                    .flex()
                    .flex_1()
                    .min_w(px(0.0))
                    .h_full()
                    .overflow_x_scroll()
                    .child(row),
            )
            .children(existing.map(|b| div().flex_none().pr(sizes.spacing(2)).child(b)))
            .children(outside)
            .children(rail.map(|(button, _)| button))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::model::layout::Node;
    use crate::workspace::style::metrics::InterfaceSize;

    #[test]
    fn widths_clamp_between_44_and_200() {
        let sizes = Sizes::of(InterfaceSize::Regular);
        assert_eq!(tab_widths(1000.0, 2, sizes), (500.0, 200.0));
        assert_eq!(tab_widths(1000.0, 10, sizes), (100.0, 100.0));
        assert_eq!(tab_widths(300.0, 10, sizes), (30.0, 44.0));
        assert_eq!(tab_widths(300.0, 0, sizes).1, 200.0);
        assert_eq!(
            tab_widths(1000.0, 2, Sizes::of(InterfaceSize::Huge)).1,
            280.0
        );
    }

    #[test]
    fn titles_prefer_the_name_then_the_focused_pane() {
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        let mut root = Node::leaf(a, PaneContent::Terminal("w5".into()));
        root.split(
            a,
            crate::workspace::model::layout::Direction::Right,
            Node::leaf(
                b,
                PaneContent::Editor {
                    path: "/x/main.rs".into(),
                },
            ),
            Uuid::from_u128(3),
        );
        let mut tab = Tab::new(Uuid::from_u128(9), root, None);
        assert_eq!(tab_title(&tab), "w5");
        tab.focused_pane = Some(b);
        assert_eq!(tab_title(&tab), "main.rs");
        tab.title = Some("Build".into());
        assert_eq!(tab_title(&tab), "Build");
        assert_eq!(MENU.iter().flatten().count(), 9);
    }
}
