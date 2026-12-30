//! 워크스페이스 컨텍스트 메뉴. 창 안에 그린다(워크스페이스 밖 메인 창은 네이티브 메뉴).
//!
//! 동작·수치는 [`super::model::menu`]. 여기는 그리기와 연결: 메뉴는 대화상자보다 위 맨 위 층이고(대화상자
//! 안 단추에서도 연다), 투명한 바탕이 창을 덮어 바깥 좌·우 클릭은 메뉴만 닫는다. 키(↑↓←→·Enter·Escape)는
//! 메뉴가 포커스를 가져가 받고, 닫히면 열기 전 포커스로 돌려준다. 행은 눌렀다 뗄 때 실행한다.
//! 위험 항목은 빨간 글자(스펙 요구). 하위 메뉴로 가는 포인터 경로를 지켜 주는
//! 지연은 없다 — 다른 행을 지나면 바로 바뀐다.

use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Animation, AnimationExt as _, AnyElement, Context, FocusHandle, FontWeight,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Pixels, Point,
    SharedString, StatefulInteractiveElement as _, Styled as _, TextRun, Window, div, px,
};

use super::model::menu::{
    CHECK, CHEVRON, MenuEntry, MenuItem, MenuResult, MenuState, PAD, ROW, ROW_PAD, SEPARATOR,
    panel_height, panel_width, place_root, place_submenu, row_tops,
};
use super::style::UI_FONT_FAMILY;
use super::style::colors::UiColors;
use super::style::elevation::Elevation;
use super::style::metrics::{Sizes, base};
use super::view::{WorkspaceView, glyph};

/// 메뉴 항목이 실행하는 일.
pub type MenuAction = Rc<dyn Fn(&mut WorkspaceView, &mut Window, &mut Context<WorkspaceView>)>;

/// 호출부가 메뉴를 만든다: `item`·`separator`·`heading`·`submenu`.
#[derive(Default)]
pub struct MenuBuilder {
    entries: Vec<MenuEntry<usize>>,
    actions: Vec<MenuAction>,
}

impl MenuBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn item(
        &mut self,
        label: impl Into<String>,
        action: impl Fn(&mut WorkspaceView, &mut Window, &mut Context<WorkspaceView>) + 'static,
    ) -> &mut MenuItem<usize> {
        self.actions.push(Rc::new(action));
        let index = self.actions.len() - 1;
        self.push(MenuItem::new(label, index))
    }

    pub fn separator(&mut self) {
        // 맨 앞·연달은 구분선은 넣지 않는다.
        if self
            .entries
            .last()
            .is_some_and(|e| !matches!(e, MenuEntry::Separator))
        {
            self.entries.push(MenuEntry::Separator);
        }
    }

    pub fn heading(&mut self, title: impl Into<String>) {
        self.entries.push(MenuEntry::Heading(title.into()));
    }

    pub fn submenu(
        &mut self,
        label: impl Into<String>,
        build: impl FnOnce(&mut MenuBuilder),
    ) -> &mut MenuItem<usize> {
        let outer = std::mem::take(&mut self.entries);
        build(self);
        let inner = std::mem::replace(&mut self.entries, outer);
        self.push(MenuItem::submenu(label, inner))
    }

    fn push(&mut self, item: MenuItem<usize>) -> &mut MenuItem<usize> {
        self.entries.push(MenuEntry::Item(item));
        match self.entries.last_mut() {
            Some(MenuEntry::Item(item)) => item,
            _ => unreachable!("just pushed an item"),
        }
    }

    fn finish(mut self) -> (Vec<MenuEntry<usize>>, Vec<MenuAction>) {
        if matches!(self.entries.last(), Some(MenuEntry::Separator)) {
            self.entries.pop();
        }
        (self.entries, self.actions)
    }
}

/// 메뉴를 열 때마다 새 번호 — 늦게 온 결과가 "그 메뉴가 아직 열려 있나"를 가린다.
static NEXT_MENU_ID: AtomicU64 = AtomicU64::new(1);

/// 지금 열려 있는 메뉴 수(창이 닫히며 버려진 메뉴도 빠지게 [`OpenMark`] 가 센다).
static OPEN_MENUS: AtomicU64 = AtomicU64::new(0);

struct OpenMark;

impl OpenMark {
    fn new() -> Self {
        OPEN_MENUS.fetch_add(1, Ordering::Relaxed);
        Self
    }
}

impl Drop for OpenMark {
    fn drop(&mut self) {
        OPEN_MENUS.fetch_sub(1, Ordering::Relaxed);
    }
}

/// 컨텍스트 메뉴가 열려 있는가(툴팁이 메뉴를 덮지 않게 한다).
pub(super) fn any_open() -> bool {
    OPEN_MENUS.load(Ordering::Relaxed) > 0
}

pub struct ContextMenu {
    _open: OpenMark,
    /// 이 열림의 번호([`WorkspaceView::open_context_menu`] 가 돌려준다).
    id: u64,
    state: MenuState<usize>,
    actions: Vec<MenuAction>,
    /// 연 지점(창 좌표).
    at: Point<Pixels>,
    focus: FocusHandle,
    /// 닫으면 돌려줄 포커스.
    restore: Option<FocusHandle>,
}

/// 한 단계 패널의 자리와 크기(창 좌표 px).
struct Panel {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

impl WorkspaceView {
    /// 지점 `at`(보통 우클릭 위치)에 메뉴를 연다. 이미 열린 메뉴는 닫힌다. 연 메뉴의 번호를 돌려준다(항목이
    /// 없어 열지 않았으면 0).
    pub(super) fn open_context_menu(
        &mut self,
        menu: MenuBuilder,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> u64 {
        let (entries, actions) = menu.finish();
        if entries.is_empty() {
            return 0;
        }
        let id = NEXT_MENU_ID.fetch_add(1, Ordering::Relaxed);
        let restore = self
            .context_menu
            .take()
            .and_then(|m| m.restore)
            .or_else(|| window.focused(cx));
        let focus = cx.focus_handle();
        window.focus(&focus);
        self.context_menu = Some(ContextMenu {
            _open: OpenMark::new(),
            id,
            state: MenuState::new(entries),
            actions,
            at,
            focus,
            restore,
        });
        cx.notify();
        id
    }

    /// 번호 `id` 의 메뉴가 아직 열려 있는가.
    pub(super) fn context_menu_is_open(&self, id: u64) -> bool {
        self.context_menu.as_ref().is_some_and(|m| m.id == id)
    }

    pub(super) fn close_context_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(menu) = self.context_menu.take() {
            if let Some(restore) = menu.restore {
                window.focus(&restore);
            }
            cx.notify();
        }
    }

    fn menu_result(
        &mut self,
        result: MenuResult<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            MenuResult::None => cx.notify(),
            MenuResult::Close => self.close_context_menu(window, cx),
            MenuResult::Run(index) => {
                let action = self
                    .context_menu
                    .as_ref()
                    .and_then(|m| m.actions.get(index).cloned());
                // 먼저 닫고 실행한다(동작이 새 메뉴·대화상자를 열 수 있다).
                self.close_context_menu(window, cx);
                if let Some(action) = action {
                    action(self, window, cx);
                }
            }
        }
    }

    fn menu_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.context_menu.as_mut() else {
            return;
        };
        let result = match key {
            "down" => {
                menu.state.move_highlight(1);
                MenuResult::None
            }
            "up" => {
                menu.state.move_highlight(-1);
                MenuResult::None
            }
            "right" => {
                menu.state.right();
                MenuResult::None
            }
            "left" => {
                menu.state.left();
                MenuResult::None
            }
            "enter" => menu.state.activate(),
            "escape" => menu.state.escape(),
            _ => return,
        };
        self.menu_result(result, window, cx);
    }

    /// 단계마다 패널 자리·크기. 글자 폭은 재서 정한다.
    fn menu_panels(menu: &ContextMenu, sizes: Sizes, window: &Window) -> Vec<Panel> {
        let factor = sizes.factor();
        let viewport = window.viewport_size();
        let win = (f32::from(viewport.width), f32::from(viewport.height));
        let measure = |text: &str, size: f32| -> f32 {
            if text.is_empty() {
                return 0.0;
            }
            let run = TextRun {
                len: text.len(),
                font: gpui::font(UI_FONT_FAMILY),
                color: gpui::black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let line = window.text_system().shape_line(
                SharedString::from(text.to_string()),
                px(size * factor),
                &[run],
                None,
            );
            f32::from(line.width) / factor
        };
        let mut panels: Vec<Panel> = Vec::new();
        for level in 0..menu.state.depth() {
            let entries = menu.state.entries(level);
            let mut label = 0.0f32;
            let mut shortcut = 0.0f32;
            let (mut has_check, mut has_submenu) = (false, false);
            for entry in entries {
                match entry {
                    MenuEntry::Item(item) => {
                        label = label.max(measure(&item.label, base::FONT_BODY));
                        if let Some(s) = &item.shortcut {
                            shortcut = shortcut.max(measure(s, base::FONT_FOOTNOTE));
                        }
                        has_check |= item.checked.is_some();
                        has_submenu |= item.submenu.is_some();
                    }
                    MenuEntry::Heading(title) => {
                        label = label.max(measure(title, base::FONT_FOOTNOTE));
                    }
                    MenuEntry::Separator => {}
                }
            }
            let width = (panel_width(label, shortcut, has_check, has_submenu) * factor)
                .min(win.0 - 16.0 * factor);
            let height = (panel_height(entries) * factor).min(win.1 - 16.0 * factor);
            let size = (width, height);
            let (x, y) = match (level.checked_sub(1), panels.last()) {
                (Some(parent_level), Some(parent)) => {
                    let opener = menu.state.opener(parent_level).unwrap_or(0);
                    let tops = row_tops(menu.state.entries(parent_level));
                    let top = tops.get(opener).copied().unwrap_or(0.0) * factor;
                    place_submenu((parent.x, parent.y, parent.width), top, size, win, factor)
                }
                _ => place_root(
                    (f32::from(menu.at.x), f32::from(menu.at.y)),
                    size,
                    win,
                    factor,
                ),
            };
            panels.push(Panel {
                x,
                y,
                width,
                height,
            });
        }
        panels
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "render helper takes the shared style values"
    )]
    fn menu_row(
        &self,
        level: usize,
        index: usize,
        entry: &MenuEntry<usize>,
        highlighted: bool,
        has_check: bool,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = SharedString::from(format!("menu-{level}-{index}"));
        match entry {
            MenuEntry::Separator => div()
                .id(id)
                .h(sizes.px(SEPARATOR))
                .flex()
                .items_center()
                .child(div().h(px(1.0)).w_full().bg(colors.border))
                .into_any_element(),
            MenuEntry::Heading(title) => div()
                .id(id)
                .h(sizes.px(ROW))
                .px(sizes.px(ROW_PAD))
                .pb(sizes.spacing(1))
                .flex()
                .items_end()
                .text_size(sizes.px(base::FONT_FOOTNOTE))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(colors.fg_muted)
                .on_mouse_move(cx.listener(move |view, _: &gpui::MouseMoveEvent, _, cx| {
                    view.menu_hover(level, index, cx);
                }))
                .child(title.clone())
                .into_any_element(),
            MenuEntry::Item(item) => {
                let enabled = !item.disabled;
                let text = if !enabled {
                    colors.fg_dim
                } else if item.destructive {
                    colors.danger
                } else {
                    colors.fg
                };
                div()
                    .id(id)
                    .flex()
                    .items_center()
                    .gap(sizes.px(ROW_PAD))
                    .h(sizes.px(ROW))
                    .px(sizes.px(ROW_PAD))
                    .rounded(sizes.px(base::RADIUS_SM))
                    .text_size(sizes.px(base::FONT_BODY))
                    .text_color(text)
                    .when(highlighted && enabled, |r| r.bg(colors.hover))
                    .on_mouse_move(cx.listener(move |view, _: &gpui::MouseMoveEvent, _, cx| {
                        view.menu_hover(level, index, cx);
                    }))
                    .on_hover(cx.listener(move |view, hovered: &bool, _, cx| {
                        if !*hovered && let Some(menu) = view.context_menu.as_mut() {
                            menu.state.unhover(level, index);
                            cx.notify();
                        }
                    }))
                    .when(enabled, |r| {
                        r.cursor_pointer()
                            .on_click(cx.listener(move |view, _, window, cx| {
                                let Some(menu) = view.context_menu.as_mut() else {
                                    return;
                                };
                                let result = menu.state.click(level, index);
                                view.menu_result(result, window, cx);
                            }))
                    })
                    .when(has_check, |r| {
                        r.child(div().flex_none().w(sizes.px(CHECK)).when(
                            item.checked == Some(true),
                            |d| {
                                d.child(glyph(
                                    "checkmark",
                                    f32::from(sizes.px(base::FONT_CAPTION)),
                                    text,
                                    window,
                                ))
                            },
                        ))
                    })
                    // 불러오는 중 행: 상태 막대 진행 표시와 같은 도는 글자.
                    .when(item.loading, |r| {
                        let spinner = super::status_bar::SPINNER;
                        r.child(
                            div()
                                .flex_none()
                                .text_size(sizes.px(base::FONT_CAPTION))
                                .text_color(colors.fg_muted)
                                .with_animation(
                                    SharedString::from(format!("menu-spinner-{level}-{index}")),
                                    Animation::new(Duration::from_millis(800)).repeat(),
                                    move |el, delta| {
                                        let i = ((delta * spinner.len() as f32) as usize)
                                            .min(spinner.len() - 1);
                                        el.child(spinner[i])
                                    },
                                ),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .child(item.label.clone()),
                    )
                    .children(item.shortcut.clone().map(|s| {
                        div()
                            .flex_none()
                            .text_size(sizes.px(base::FONT_FOOTNOTE))
                            .text_color(if enabled {
                                colors.fg_muted
                            } else {
                                colors.fg_dim
                            })
                            .child(s)
                    }))
                    .when(item.submenu.is_some(), |r| {
                        r.child(
                            div()
                                .flex_none()
                                .w(sizes.px(CHEVRON))
                                .flex()
                                .justify_end()
                                .child(glyph(
                                    "chevron.right",
                                    f32::from(sizes.px(base::FONT_XS)),
                                    if !enabled {
                                        colors.fg_dim
                                    } else if highlighted {
                                        colors.fg
                                    } else {
                                        colors.fg_muted
                                    },
                                    window,
                                )),
                        )
                    })
                    .into_any_element()
            }
        }
    }

    fn menu_hover(&mut self, level: usize, index: usize, cx: &mut Context<Self>) {
        let Some(menu) = self.context_menu.as_mut() else {
            return;
        };
        let before = (menu.state.depth(), menu.state.highlight(level));
        menu.state.hover(level, index);
        if before != (menu.state.depth(), menu.state.highlight(level)) {
            cx.notify();
        }
    }

    /// 메뉴 층(맨 위). 투명 바탕이 창을 덮는다.
    pub(super) fn context_menu_layer(
        &self,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let menu = self.context_menu.as_ref()?;
        let panels = Self::menu_panels(menu, sizes, window);
        let mut layer = div()
            .id("context-menu-layer")
            .absolute()
            .inset_0()
            .occlude()
            .track_focus(&menu.focus)
            .on_key_down(cx.listener(|view, e: &gpui::KeyDownEvent, window, cx| {
                cx.stop_propagation();
                view.menu_key(&e.keystroke.key, window, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, window, cx| {
                    cx.stop_propagation();
                    view.close_context_menu(window, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|view, _, window, cx| {
                    cx.stop_propagation();
                    view.close_context_menu(window, cx);
                }),
            );
        for (level, panel) in panels.iter().enumerate() {
            let entries = menu.state.entries(level);
            let highlighted = menu.state.highlight(level);
            let has_check = entries
                .iter()
                .any(|e| matches!(e, MenuEntry::Item(i) if i.checked.is_some()));
            let rows: Vec<AnyElement> = entries
                .iter()
                .enumerate()
                .map(|(index, entry)| {
                    self.menu_row(
                        level,
                        index,
                        entry,
                        highlighted == Some(index),
                        has_check,
                        colors,
                        sizes,
                        window,
                        cx,
                    )
                })
                .collect();
            layer = layer.child(
                div()
                    .id(SharedString::from(format!("context-menu-panel-{level}")))
                    .absolute()
                    .left(px(panel.x))
                    .top(px(panel.y))
                    .w(px(panel.width))
                    .max_h(px(panel.height))
                    .flex()
                    .flex_col()
                    .gap(sizes.px(super::model::menu::ROW_GAP))
                    .p(sizes.px(PAD))
                    .overflow_y_scroll()
                    .rounded(sizes.px(base::RADIUS_LG))
                    .bg(colors.bg)
                    .border_1()
                    .border_color(colors.border)
                    .shadow(Elevation::Floating.shadows(colors.bg))
                    .text_color(colors.fg)
                    // 패널 안 빈 곳 클릭은 아무 일도 하지 않는다.
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                    .children(rows)
                    // 이 판이 내장 웹 표면 위에 오면 그 표면을 잠시 숨긴다.
                    .child(crate::ext::host::occluder(&self.ext_slots)),
            );
        }
        Some(layer.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builder_nests_submenus_and_drops_stray_separators() {
        let mut menu = MenuBuilder::new();
        menu.separator();
        menu.item("New Tab", |_, _, _| {});
        menu.separator();
        menu.separator();
        menu.submenu("Move to Group", |sub| {
            sub.item("Work", |_, _, _| {}).set_checked(true);
            sub.item("Ungrouped", |_, _, _| {}).set_disabled(true);
        });
        menu.item("Remove", |_, _, _| {})
            .set_destructive()
            .set_shortcut("⌘⌫");
        menu.separator();
        let (entries, actions) = menu.finish();
        assert_eq!(
            entries.len(),
            4,
            "leading, doubled and trailing separators dropped"
        );
        assert_eq!(actions.len(), 4, "submenu items keep their own actions");
        let MenuEntry::Item(sub) = &entries[2] else {
            panic!("submenu row");
        };
        let inner = sub.submenu.as_ref().unwrap();
        assert_eq!(inner.len(), 2);
        assert!(
            matches!(&inner[0], MenuEntry::Item(i) if i.checked == Some(true) && i.action == Some(1))
        );
        assert!(matches!(&inner[1], MenuEntry::Item(i) if i.disabled));
        assert!(matches!(
            &entries[3],
            MenuEntry::Item(i) if i.destructive && i.action == Some(3) && i.shortcut.as_deref() == Some("⌘⌫")
        ));
    }
}
