//! 설정 화면 공용 도우미: 섹션 제목·설정 행·토글·선택 칸·버튼·입력 칸.
//!
//! 워크스페이스 설정 탭(`workspace/settings_tab.rs`)의 모든 분류와 연결·기기·호스트 설정·로그 화면이 같은 것을 쓴다.
//! 색은 워크스페이스 테마([`UiColors`]), 치수는 기준값 × 인터페이스 크기 배율([`Sizes`])이다.
//! 누를 때 할 일은 부르는 쪽이 붙인다(화면마다 `Context` 가 다르다).

use gpui::{
    AnyElement, App, Div, ElementId, FontWeight, Hsla, InteractiveElement, IntoElement,
    ParentElement, SharedString, Stateful, Styled, WeakEntity, Window, div, prelude::FluentBuilder,
    px,
};

use crate::workspace::style::colors::UiColors;
use crate::workspace::style::metrics::{Sizes, base};
use crate::workspace::view::{WorkspaceView, glyph};

pub const CONTENT_PAD: f32 = 32.0;
/// 좁은 배치의 좌우 여백.
pub const CONTENT_PAD_COMPACT: f32 = 20.0;
pub const CONTENT_HEADER: f32 = 56.0;
/// 설정 행 위아래 패딩. 행 높이는 고정하지 않고 내용 + 이 패딩으로 정해진다.
pub const ROW_PAD: f32 = 8.0;
const TOGGLE_W: f32 = 30.0;
const TOGGLE_H: f32 = 18.0;
/// 숫자 입력 칸 폭.
const FIELD_W: f32 = 100.0;
/// 못 쓰는 컨트롤 투명도.
pub const DISABLED_OPACITY: f32 = 0.5;
/// 긴 값 글자(실패 사유 등)가 줄바꿈되는 폭.
const VALUE_MAX_W: f32 = 360.0;

/*
 * 옮겨 온 설정 화면의 색·치수 출처
 *
 * 변경 전 정책 - 연결·기기·호스트 설정·로그 화면은 앱 외관으로만 고르는 밝은/어두운 팔레트와 고정 pt 카드 모양을 썼다.
 * 변경 후 정책 - 그릴 때마다 받는 이 값(워크스페이스 테마 색, 인터페이스 크기, 좁은 배치)만 쓴다.
 * 변경 이유 - 워크스페이스 테마를 골라도 이 화면들만 바탕·글자·컨트롤이 달랐다.
 * 영향 범위 - Mac Connection·Connection·Trusted Devices·Host & Screen·Logs.
 */
#[derive(Clone)]
pub struct Look {
    pub colors: UiColors,
    pub sizes: Sizes,
    /// 좁은 배치: 행은 라벨 아래 컨트롤.
    pub compact: bool,
    /// 선택 메뉴를 그릴 워크스페이스 창.
    workspace: WeakEntity<WorkspaceView>,
}

impl Look {
    pub fn workspace(
        colors: UiColors,
        sizes: Sizes,
        compact: bool,
        workspace: WeakEntity<WorkspaceView>,
    ) -> Self {
        Self {
            colors,
            sizes,
            compact,
            workspace,
        }
    }

    /// 라벨·설명 옆(좁으면 아래)에 컨트롤.
    pub fn row(
        &self,
        label: impl IntoElement,
        description: Option<AnyElement>,
        control: impl IntoElement,
    ) -> AnyElement {
        form_row(
            label,
            description,
            control,
            self.compact,
            &self.colors,
            self.sizes,
        )
    }

    pub fn section(&self, title: String) -> AnyElement {
        section_title(title, None, &self.colors, self.sizes)
    }
}

/// 섹션 제목(오른쪽 끝에 링크를 둘 수 있다).
pub fn section_title(
    title: String,
    trailing: Option<AnyElement>,
    colors: &UiColors,
    sizes: Sizes,
) -> AnyElement {
    div()
        .flex()
        .justify_between()
        .pt(sizes.spacing(7))
        .pb(sizes.spacing(4))
        .border_b_1()
        .border_color(colors.border)
        .text_size(sizes.px(base::FONT_BODY))
        .text_color(colors.fg_muted)
        .child(title)
        .children(trailing)
        .into_any_element()
}

/// 폼 행: 라벨·설명 옆(좁으면 아래)에 컨트롤.
pub fn form_row(
    label: impl IntoElement,
    description: Option<AnyElement>,
    control: impl IntoElement,
    compact: bool,
    colors: &UiColors,
    sizes: Sizes,
) -> AnyElement {
    div()
        .flex()
        .when(compact, |r| {
            r.flex_col().items_start().gap(sizes.spacing(6))
        })
        .when(!compact, |r| r.items_center().gap(sizes.spacing(9)))
        .py(sizes.px(ROW_PAD))
        .border_b_1()
        .border_color(colors.border)
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .gap(sizes.px(3.0))
                .child(
                    div()
                        .text_size(sizes.px(base::FONT_HEADLINE))
                        .text_color(colors.fg)
                        .child(label),
                )
                .children(description.map(|d| {
                    div()
                        .text_size(sizes.px(base::FONT_EMPHASIS))
                        .text_color(colors.fg_muted)
                        .child(d)
                })),
        )
        .child(div().flex_none().child(control))
        .into_any_element()
}

/// 섹션 아래 설명이나 빈 목록 안내.
pub fn note(text: String, colors: &UiColors, sizes: Sizes) -> AnyElement {
    div()
        .py(sizes.px(ROW_PAD))
        .text_size(sizes.px(base::FONT_EMPHASIS))
        .text_color(colors.fg_muted)
        .child(text)
        .into_any_element()
}

/// 행 오른쪽의 읽기 전용 값.
pub fn value(text: impl Into<SharedString>, colors: &UiColors, sizes: Sizes) -> Div {
    div()
        .max_w(sizes.px(VALUE_MAX_W))
        .text_size(sizes.px(base::FONT_EMPHASIS))
        .text_color(colors.fg_muted)
        .child(text.into())
}

/// 상태 점.
pub fn dot(color: Hsla, sizes: Sizes) -> Div {
    div()
        .size(sizes.px(7.0))
        .flex_none()
        .rounded_full()
        .bg(color)
}

pub fn toggle(
    id: impl Into<ElementId>,
    on: bool,
    colors: &UiColors,
    sizes: Sizes,
) -> Stateful<Div> {
    let knob = sizes.px(TOGGLE_H - 4.0);
    div()
        .id(id)
        .flex()
        .items_center()
        .w(sizes.px(TOGGLE_W))
        .h(sizes.px(TOGGLE_H))
        .px(sizes.px(2.0))
        .rounded_full()
        .cursor_pointer()
        .when(on, |t| t.bg(colors.accent).justify_end())
        .when(!on, |t| t.bg(colors.border).justify_start())
        .child(div().size(knob).rounded_full().bg(gpui::white()))
}

/// 지금 값 + 꺾쇠.
pub fn dropdown(
    id: impl Into<ElementId>,
    value: String,
    colors: &UiColors,
    sizes: Sizes,
    window: &Window,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(sizes.px(6.0))
        .h(sizes.px(base::CONTROL_MEDIUM))
        .px(sizes.px(9.0))
        .rounded(sizes.px(base::RADIUS_SM))
        .border_1()
        .border_color(colors.border)
        .bg(colors.surface)
        .text_size(sizes.px(base::FONT_EMPHASIS))
        .cursor_pointer()
        .hover(|s| s.bg(colors.hover))
        .child(value)
        .child(glyph(
            "chevron.up.chevron.down",
            f32::from(sizes.px(base::FONT_XS)),
            colors.fg_muted,
            window,
        ))
}

fn button_frame(id: impl Into<ElementId>, colors: &UiColors, sizes: Sizes) -> Stateful<Div> {
    div()
        .id(id)
        .px(sizes.px(9.0))
        .py(sizes.px(4.0))
        .rounded(sizes.px(base::RADIUS_SM))
        .border_1()
        .border_color(colors.border)
        .text_size(sizes.px(base::FONT_EMPHASIS))
}

pub fn button(
    id: impl Into<ElementId>,
    label: impl IntoElement,
    colors: &UiColors,
    sizes: Sizes,
) -> Stateful<Div> {
    button_frame(id, colors, sizes)
        .cursor_pointer()
        .hover(|s| s.bg(colors.hover))
        .child(label)
}

/// 그 화면의 주된 동작 하나(강조색 채움).
pub fn primary_button(
    id: impl Into<ElementId>,
    label: impl IntoElement,
    colors: &UiColors,
    sizes: Sizes,
) -> Stateful<Div> {
    button_frame(id, colors, sizes)
        .cursor_pointer()
        .border_color(colors.accent)
        .bg(colors.accent)
        .text_color(colors.on_accent)
        .hover(|s| s.opacity(0.9))
        .child(label)
}

/// 지금 누를 수 없는 버튼.
pub fn disabled_button(
    id: impl Into<ElementId>,
    label: impl IntoElement,
    colors: &UiColors,
    sizes: Sizes,
) -> Stateful<Div> {
    button_frame(id, colors, sizes)
        .text_color(colors.fg_dim)
        .child(label)
}

/// 숫자 입력 칸 테두리(선택 칸과 같은 높이·모서리·면). 글자는 오른쪽 정렬.
pub fn field_box(content: impl IntoElement, colors: &UiColors, sizes: Sizes) -> Div {
    div()
        .flex()
        .items_center()
        .justify_end()
        .w(sizes.px(FIELD_W))
        .h(sizes.px(base::CONTROL_MEDIUM))
        .px(sizes.px(9.0))
        .rounded(sizes.px(base::RADIUS_SM))
        .border_1()
        .border_color(colors.border)
        .bg(colors.surface)
        .text_size(sizes.px(base::FONT_EMPHASIS))
        .text_color(colors.fg)
        .child(content)
}

/// 설정 화면 머리: 분류 제목 한 줄.
pub fn page_header(title: String, sizes: Sizes) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .h(sizes.px(CONTENT_HEADER))
        .text_size(sizes.px(base::FONT_TITLE))
        .font_weight(FontWeight::SEMIBOLD)
        .child(title)
}

/// 메뉴 항목 하나. `None` 은 구분선.
pub type MenuRow = Option<crate::macos::PopupItem>;

/// 선택지 메뉴(체크 표시). `options` 의 `None` 은 구분선.
pub fn open_picker(
    look: &Look,
    window: &mut Window,
    cx: &mut App,
    options: Vec<Option<(String, bool)>>,
    at: gpui::Point<gpui::Pixels>,
    on_choose: impl Fn(usize, &mut App) + 'static,
) {
    let items = options
        .into_iter()
        .map(|option| {
            option.map(|(title, checked)| crate::macos::PopupItem {
                title,
                checked,
                enabled: true,
            })
        })
        .collect();
    open_menu(look, window, cx, items, at, on_choose);
}

/*
 * 선택 메뉴를 그리는 곳
 *
 * 변경 전 정책 - 옮겨 온 화면의 선택 칸·… 메뉴는 늘 네이티브 메뉴로 열었다.
 * 변경 후 정책 - 다른 분류와 같은 창 안 컨텍스트 메뉴(테마 색·키보드 조작)로 연다. 고르면 `on_choose(행 번호)` 를
 *   부르는 것은 같다.
 * 변경 이유 - 같은 설정 탭 안에서 메뉴 모양이 분류마다 달랐다.
 * 영향 범위 - 언어·웹 범위·탭 닫을 때·로그 레벨 선택 칸, 폰의 … 메뉴.
 */
pub fn open_menu(
    look: &Look,
    window: &mut Window,
    cx: &mut App,
    items: Vec<MenuRow>,
    at: gpui::Point<gpui::Pixels>,
    on_choose: impl Fn(usize, &mut App) + 'static,
) {
    if let Some(view) = look.workspace.upgrade() {
        view.update(cx, |view, cx| {
            view.open_host_menu(items, at, on_choose, window, cx);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host_state::LogLevel;
    use crate::workspace::style::metrics::InterfaceSize;
    use crate::workspace::style::scheme::TerminalScheme;

    /// 시험 블록과 주석 줄을 뺀 소스.
    fn code(source: &str) -> String {
        source
            .split("#[cfg(test)]\nmod tests")
            .next()
            .unwrap_or(source)
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .filter(|line| !line.trim_start().starts_with('*'))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// 옮겨 온 다섯 화면은 색을 `Look`(워크스페이스 테마)에서만 얻는다: 고정 색도, 앱 외관 팔레트도 쓰지 않는다.
    #[test]
    fn embedded_pages_take_every_color_from_the_look() {
        for (name, source) in [
            ("pages.rs", include_str!("pages.rs")),
            ("settings_page.rs", include_str!("settings_page.rs")),
            ("logs.rs", include_str!("logs.rs")),
        ] {
            let code = code(source);
            // 자르기가 어긋나 빈 글을 검사하고 통과하는 일이 없게.
            assert!(code.contains("look.row("), "{name}");
            for banned in [
                "theme::palette",
                "palette.",
                "theme::LIGHT",
                "theme::DARK",
                "gpui::rgb",
                "gpui::hsla",
                "gpui::white",
                "gpui::black",
            ] {
                assert!(!code.contains(banned), "{name} 가 {banned} 를 쓴다");
            }
            assert!(
                !code.contains("ExportDiagnostics") && !code.contains("Export Diagnostics"),
                "{name} 에 진단 내보내기 버튼이 남아 있다"
            );
        }
        // 설정 탭도 옛 팔레트를 거치지 않는다.
        let tab = code(include_str!("workspace/settings_tab.rs"));
        assert!(tab.contains("Look::workspace("));
        assert!(!tab.contains("theme::palette"));
    }

    /// 테마가 바뀌면 바탕·상태 색이 함께 바뀌고, 크기 배율·좁은 배치가 그대로 전해진다.
    #[test]
    fn the_look_carries_the_given_theme_size_and_layout() {
        let look = |theme: &str| {
            Look::workspace(
                UiColors::from_scheme(&TerminalScheme::parse(theme)),
                Sizes::of(InterfaceSize::Huge),
                true,
                WeakEntity::new_invalid(),
            )
        };
        let dark = look("background = #101010\nforeground = #eeeeee\npalette = 1=#aa0000\n");
        let paper = look("background = #fbf1c7\nforeground = #3c3836\npalette = 1=#cc241d\n");
        assert_eq!(dark.colors.bg, Hsla::from(gpui::rgb(0x101010)));
        assert_eq!(paper.colors.bg, Hsla::from(gpui::rgb(0xfbf1c7)));
        for level in [LogLevel::Info, LogLevel::Error] {
            assert_ne!(
                crate::pages::level_color(level, &dark.colors),
                crate::pages::level_color(level, &paper.colors)
            );
        }
        assert_eq!(dark.sizes, Sizes::of(InterfaceSize::Huge));
        assert!(dark.compact);
    }
}
