//! 오른쪽 레일 골격.
//!
//! - 레일: 내용 오른쪽 세로 열(폭 = 단추 24 + 위아래 여백 4×2 = 32, 바탕 bg, 왼쪽 경계 1px), 패널 단추를
//!   세로로. 설정 `workspace.railEnabled` 가 켜져 있고 펼침(`workspace.railExpanded`)일 때만 보인다.
//! - 토글 단추: 탭 스트립 오른쪽 끝. 레일 항목이 있을 때만.
//! - 항목(내장 확장 패널 단추)이 없으면 레일·토글이 보이지 않는다.

use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Window, div, px,
};

use gpui::prelude::FluentBuilder as _;

use super::project_sidebar::text_tip;
use super::settings::{
    RAIL_EXPANDED_KEY, RIGHT_PANEL_WIDTH_KEY, WorkspaceSettings, clamp_right_panel_width,
};
use super::style::colors::UiColors;
use super::style::metrics::{Sizes, base};
use super::view::{WorkspaceView, glyph};
use crate::l10n::tr;

/// 레일이 보이는지: 켜져 있고, 펼쳐져 있고, 항목이 있을 때.
pub fn rail_shown(settings: &WorkspaceSettings, items: usize) -> bool {
    settings.rail_enabled && settings.rail_expanded && items > 0
}

/// 토글 단추가 보이는지: 켜져 있고 항목이 있을 때.
pub fn toggle_shown(settings: &WorkspaceSettings, items: usize) -> bool {
    settings.rail_enabled && items > 0
}

/// 레일 폭(보이지 않으면 0).
pub fn rail_width(shown: bool, sizes: Sizes) -> f32 {
    if shown {
        f32::from(sizes.px(base::CONTROL_MEDIUM) + sizes.spacing(2) * 2.0)
    } else {
        0.0
    }
}

/// 레일 항목 수: 패널을 가진 내장 기능(git, files).
pub const RAIL_ITEMS: usize = 2;

impl WorkspaceView {
    /// 레일 단추들(내장 기능 패널). git·files: 오른쪽 패널 열기·닫기(한 번에 하나).
    fn rail_buttons(
        &self,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let files_open = self.settings.files_panel_open;
        let files = div()
            .id("rail-files")
            .flex()
            .items_center()
            .justify_center()
            .size(sizes.px(base::CONTROL_MEDIUM))
            .rounded(sizes.px(base::RADIUS_SM))
            .cursor_pointer()
            .when(files_open, |b| b.bg(colors.accent_soft))
            .when(!files_open, |b| b.hover(|s| s.bg(colors.hover)))
            .tooltip(text_tip(vec![tr("Files")], colors))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |view, _, _, cx| {
                cx.stop_propagation();
                view.set_files_panel(!files_open, cx);
            }))
            .child(glyph(
                "folder",
                f32::from(sizes.px(base::FONT_BODY)),
                if files_open {
                    colors.accent
                } else {
                    colors.fg_muted
                },
                window,
            ))
            .into_any_element();
        let open = self.settings.git_panel_open;
        vec![
            files,
            div()
                .id("rail-git")
                .flex()
                .items_center()
                .justify_center()
                .size(sizes.px(base::CONTROL_MEDIUM))
                .rounded(sizes.px(base::RADIUS_SM))
                .cursor_pointer()
                .when(open, |b| b.bg(colors.accent_soft))
                .when(!open, |b| b.hover(|s| s.bg(colors.hover)))
                .tooltip(text_tip(vec![tr("Source Control")], colors))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |view, _, _, cx| {
                    cx.stop_propagation();
                    view.set_git_panel(!open, cx);
                }))
                .child(glyph(
                    "arrow.triangle.branch",
                    f32::from(sizes.px(base::FONT_BODY)),
                    if open { colors.accent } else { colors.fg_muted },
                    window,
                ))
                .into_any_element(),
        ]
    }

    pub(super) fn toggle_rail(&mut self, cx: &mut Context<Self>) {
        self.settings.rail_expanded = !self.settings.rail_expanded;
        crate::macos::UserDefaults::standard()
            .set_bool(RAIL_EXPANDED_KEY, self.settings.rail_expanded);
        cx.notify();
    }

    /// 탭 스트립 오른쪽 끝의 레일 토글 단추와 그 폭.
    pub(super) fn rail_toggle(
        &self,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<(AnyElement, f32)> {
        if !toggle_shown(&self.settings, RAIL_ITEMS) {
            return None;
        }
        let expanded = self.settings.rail_expanded;
        let width = f32::from(sizes.px(base::CONTROL_MEDIUM) + sizes.spacing(2));
        /*
         * 레일 토글 자리 (사용자 보고 2026-12-07 "우측 사이드바 버튼을 빠르게 누르면 창이 최대화된다")
         *
         * 변경 전 정책 - 누름을 막는 것은 안쪽 22 단추뿐이었다. 바깥 칸 테두리와 오른쪽 여백의 누름은 탭 스트립
         *   (빈 곳 두 번 누름 = 창 확대)으로 올라갔다.
         * 변경 후 정책 - 단추에 할당한 자리 전체(칸 + 오른쪽 여백)가 누름을 막고, 단추도 칸을 꽉 채운다.
         * 변경 이유 - 단추 근처를 연달아 눌러도 앱이 창을 확대하지 않게(새 탭 단추와 같은 방식). 단추 위 두 번
         *   누름 확대 자체는 macOS 27.0.x AppKit 이 제목 막대 높이 안에서 스스로 하는 것으로, 앱 확대 함수가 불리지
         *   않는 것을 계측으로 확인했다(27.2 에서 고쳐짐 — 외부 보고). 앱에서 되돌리는 우회는 넣지 않는다.
         * 영향 범위 - 탭 스트립 오른쪽 끝 레일 토글 자리만. 나머지 빈 곳의 끌기·두 번 누르기는 그대로.
         */
        let button = div()
            .id("toggle-rail-slot")
            .flex()
            .flex_none()
            .items_center()
            .justify_start()
            .w(px(width))
            .h(sizes.px(base::CONTROL_MEDIUM))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .id("toggle-rail")
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(sizes.px(base::CONTROL_MEDIUM))
                    .rounded(sizes.px(base::RADIUS_SM))
                    .cursor_pointer()
                    .hover(|s| s.bg(colors.hover))
                    .tooltip(text_tip(vec![tr("Toggle Rail")], colors))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|view, _, _, cx| {
                        cx.stop_propagation();
                        view.toggle_rail(cx);
                    }))
                    .child(glyph(
                        "sidebar.right",
                        f32::from(sizes.px(base::FONT_BODY)),
                        if expanded { colors.fg } else { colors.fg_muted },
                        window,
                    )),
            )
            .into_any_element();
        Some((button, width))
    }

    /*
     * 내용 + 오른쪽 패널 + 레일
     *
     * 변경 전 정책 - 레일 항목이 없어 레일·토글이 늘 숨겨졌다.
     * 변경 후 정책 - 레일 항목은 git 하나. 레일(펼쳤을 때)의 git 단추가 오른쪽 git 패널을 열고 닫는다. 패널은
     *   레일과 따로 보인다(레일을 접어도 열린 패널은 남고, 사이드바 "Show Git"으로도 연다). 배치는 내용 | 패널 | 레일.
     * 변경 이유 - 현행 사이드바 Git 화면을 내장 git 패널(웹 표면)로 옮긴다.
     * 영향 범위 - 워크스페이스 창 오른쪽. 설정 화면이 열려 있으면 패널은 보이지 않는다.
     */
    pub(super) fn with_rail(
        &mut self,
        content: AnyElement,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let shown = rail_shown(&self.settings, RAIL_ITEMS);
        // 오른쪽 패널은 하나: 파일 패널이 열려 있으면 그것, 아니면 git 패널.
        let panel = match self.files_panel(colors, sizes, window, cx) {
            Some(files) => Some(files),
            None => self.git_panel(colors, sizes, window),
        };
        if !shown && panel.is_none() {
            return content;
        }
        let buttons = if shown {
            self.rail_buttons(colors, sizes, window, cx)
        } else {
            Vec::new()
        };
        // 패널 왼쪽 가장자리의 폭 조절 손잡이(사용자 보고 2026-12-07: 오른쪽 패널도 드래그로 폭 조절).
        let handle = panel.is_some().then(|| {
            let hit = sizes.px(base::RESIZE_HANDLE_HIT);
            let edge =
                rail_width(shown, sizes) + f32::from(sizes.px(self.settings.right_panel_width));
            div()
                .id("right-panel-resize")
                .absolute()
                .top_0()
                .bottom_0()
                .right(px(edge) - hit / 2.0)
                .w(hit)
                .cursor_col_resize()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, _, cx| {
                        cx.stop_propagation();
                        view.right_panel_resizing = true;
                        cx.notify();
                    }),
                )
        });
        div()
            .relative()
            .flex()
            .size_full()
            .child(div().flex_1().min_w(px(0.0)).h_full().child(content))
            .children(panel)
            .children(handle)
            .when(shown, |row| {
                row.child(
                    div()
                        .id("rail")
                        .flex()
                        .flex_col()
                        .flex_none()
                        .items_center()
                        .gap(sizes.spacing(2))
                        .w(px(rail_width(shown, sizes)))
                        .h_full()
                        .py(sizes.spacing(2))
                        .overflow_y_scroll()
                        .bg(colors.bg)
                        .border_l_1()
                        .border_color(colors.border)
                        .children(buttons),
                )
            })
            .into_any_element()
    }

    /*
     * 오른쪽 패널 폭 조절 (사용자 보고 2026-12-07 "우측 files·git 패널도 너비 드래그로 조정돼야 한다")
     *
     * 변경 전 정책 - files·git 패널 폭은 320 고정이었다.
     * 변경 후 정책 - 패널 왼쪽 가장자리를 끌어 240~720 사이로 바꾼다. 끄는 동안 창 전체를 덮는 층이 포인터를
     *   받고(사이드바와 같은 방식), 놓으면 `workspace.rightPanelWidth` 에 저장한다. files·git 이 같은 폭을 쓴다.
     * 변경 이유 - 넓은 diff·긴 파일 이름을 보려면 패널을 넓힐 수 있어야 한다.
     * 영향 범위 - 오른쪽 패널 폭과 새 설정 키 하나. 저장값이 없으면 지금처럼 320.
     */
    pub(super) fn right_panel_resize_layer(
        &self,
        sizes: Sizes,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.right_panel_resizing {
            return None;
        }
        let factor = sizes.factor().max(0.01);
        let width_at = move |view: &Self, pointer_x: f32, window: &Window| {
            let rail = rail_width(rail_shown(&view.settings, RAIL_ITEMS), sizes);
            let right = f32::from(window.viewport_size().width) - pointer_x - rail;
            clamp_right_panel_width(right / factor)
        };
        let finish = |view: &mut Self, cx: &mut Context<Self>| {
            view.right_panel_resizing = false;
            crate::macos::UserDefaults::standard().set_double(
                RIGHT_PANEL_WIDTH_KEY,
                f64::from(view.settings.right_panel_width),
            );
            cx.notify();
        };
        Some(
            div()
                .id("right-panel-resize-layer")
                .absolute()
                .inset_0()
                .occlude()
                .cursor_col_resize()
                .on_mouse_move(cx.listener(
                    move |view, event: &gpui::MouseMoveEvent, window, cx| {
                        if event.pressed_button != Some(MouseButton::Left) {
                            finish(view, cx);
                            return;
                        }
                        view.settings.right_panel_width =
                            width_at(view, f32::from(event.position.x), window);
                        cx.notify();
                    },
                ))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |view, event: &gpui::MouseUpEvent, window, cx| {
                        view.settings.right_panel_width =
                            width_at(view, f32::from(event.position.x), window);
                        finish(view, cx);
                    }),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::style::metrics::InterfaceSize;

    #[test]
    fn rail_needs_items_enabled_and_expanded() {
        let mut settings = WorkspaceSettings::default();
        assert!(settings.rail_enabled && settings.rail_expanded, "defaults");
        assert!(rail_shown(&settings, 3), "expanded by default");
        assert!(toggle_shown(&settings, 3));
        settings.rail_expanded = false;
        assert!(!rail_shown(&settings, 3), "collapsed");
        assert!(toggle_shown(&settings, 3));
        settings.rail_expanded = true;
        assert!(rail_shown(&settings, 3));
        assert!(
            !rail_shown(&settings, 0) && !toggle_shown(&settings, 0),
            "no items yet"
        );
        settings.rail_enabled = false;
        assert!(!rail_shown(&settings, 3) && !toggle_shown(&settings, 3));
        let sizes = Sizes::of(InterfaceSize::Regular);
        assert_eq!(rail_width(true, sizes), 32.0);
        assert_eq!(rail_width(false, sizes), 0.0);
    }
}
