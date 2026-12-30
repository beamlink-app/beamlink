//! 워크스페이스 설정 탭: 탭 스트립 끝의 톱니 칩 하나, 내용은 왼쪽 분류 + 오른쪽 폼.
//!
//! - 배치 파일(`workspace-layout.json`, Swift 와 왕복 계약)에는 넣지 않는 임시 탭이다: 탭 내용 종류를
//!   늘리면 기존 Mac 앱이 그 배치를 못 읽는다. 창을 다시 열면 닫혀 있다. 한 개만 열린다.
//! - 분류: General·Appearance·Keyboard·Quick Terminal·Quick Memo·About 과 Mac 화면 연결 쪽 Mac Connection·Connection·Trusted
//!   Devices·Host & Screen·Logs(행은 `pages.rs`·`settings_page.rs`·`logs.rs` 가 만든다). Terminal·Commands(사용자
//!   명령 없음)·설정 검색은 아직 없다. 화면에 효과가 있는 설정만 둔다.
//! - 섹션 제목·행·토글·선택 칸·버튼의 모양과 치수는 모든 분류가 `form.rs` 것을 쓴다.
//! - 수치(배율 곱): 왼쪽 목록 폭 248·위 12·좌우 12·항목 높이 32·모서리 5, 오른쪽 좌우 32·머리 56,
//!   섹션 제목 위 16·아래 8, 행 위아래 8·라벨과 설명 사이 3·라벨과 컨트롤 사이 24(사용자 지적 2026-12-06:
//!   행 위아래가 너무 넓었다 — 22 → 8). 설정 행·단축키 행 모두 높이를 고정하지 않고 패딩으로 정한다(단축키 행은 5).
//! - 메인 창 설정과 같은 키(탭 닫을 때 세션·다른 기기 세션)는 두 화면이 어긋나지 않게 그릴 때마다
//!   UserDefaults 에서 읽고 바로 쓴다.
//! - Keyboard: 워크스페이스 단축키 표 전체(묶음별, 행 = 키 칸 20 + 단축키 행 패딩 5). 키 칸을 누르면 녹화(`keys.rs`), 바꾼
//!   것만 Reset. 앱 전역 키는 읽기 전용으로 아래에.

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, FontWeight, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    Window, div, px,
};

use super::context_menu::MenuBuilder;
use super::dialog::PromptPurpose;
use super::keys::WorkspaceKeymap;
use super::model::icon_theme::BUILTIN_ID;
use super::model::keymap::{self, Shortcut, ShortcutGroup};
use super::settings::{
    APPEARANCE_MODE_KEY, AppearanceMode, CollapsedStyle, DARK_THEME_KEY, FILES_OPEN_IN_SPLIT_KEY,
    FILES_SPLIT_BELOW_KEY, INTERFACE_SIZE_KEY, LIGHT_THEME_KEY, REMOTE_TERMINAL_FRAMES_KEY,
    SIDEBAR_COLLAPSED_STYLE_KEY, STATUS_BAR_KEY, Store as _, TERMINAL_BACKGROUND_KEY,
    TERMINAL_FOREGROUND_KEY, TERMINAL_PALETTE_THEME_KEY, TIPS_VISIBLE_KEY, TerminalColor,
};
use super::style::colors::UiColors;
use super::style::metrics::{InterfaceSize, Sizes, base};
use super::view::{WorkspaceView, glyph};
use crate::form::{self, Look};
use crate::l10n::{tr, trf};
use crate::macos::{HotKeySlot, UserDefaults};
use crate::settings::{CLOSE_TAB_POLICIES, CLOSE_TAB_SESSIONS_KEY, OPEN_OTHER_DEVICE_SESSIONS_KEY};

/// 내장 파일 아이콘 테마(SF Symbol 세트)의 이름.
const BUILTIN_ICON_THEME: &str = "BeamLink Symbols";
const NAV_WIDTH: f32 = 248.0;
const NAV_ITEM: f32 = 32.0;
/// 단축키 표 행 위아래 패딩(같은 방식, 사용자 지시 2026-12-06 "키보드 쪽 살짝 줄여" — 8 → 5).
const SHORTCUT_ROW_PAD: f32 = 5.0;

/*
 * 메뉴바·화면·호스트 설정 전체를 워크스페이스 설정 탭으로 이전
 * - 변경 전 정책: 워크스페이스 설정은 5개 분류(General/Appearance/Keyboard/QuickTerminal/About)만 두고,
 *   Mac 화면 연결·기기·웹 접근·가상 화면·호스트 설정·로그는 별도 메뉴바 메인 창에 분리돼 있었다.
 * - 변경 후 정책: Mac Connection·Connection·Trusted Devices·Host & Screen·Logs 분류를 워크스페이스 설정
 *   탭 안에 통합해 단일 창 안에서 모든 설정·페어링·화면 연결 옵션을 다룬다.
 * - 변경 이유: 터미널 워크스페이스를 앱 메인으로 승격하고 맥 화면 연결을 부가 기능으로 통합하기 위해.
 * - 영향 범위: `SettingsCategory`, `WorkspaceView::settings_view`, `shell::open_settings`, `MainWindowRouter` 연동.
 */
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsCategory {
    General,
    Appearance,
    Keyboard,
    QuickTerminal,
    QuickMemo,
    MacConnection,
    Connection,
    Devices,
    HostSettings,
    Logs,
    About,
}

impl SettingsCategory {
    pub const ALL: [Self; 11] = [
        Self::General,
        Self::Appearance,
        Self::Keyboard,
        Self::QuickTerminal,
        Self::QuickMemo,
        Self::MacConnection,
        Self::Connection,
        Self::Devices,
        Self::HostSettings,
        Self::Logs,
        Self::About,
    ];

    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Appearance => "Appearance",
            Self::Keyboard => "Keyboard",
            Self::QuickTerminal => "Quick Terminal",
            Self::QuickMemo => "Quick Memo",
            Self::MacConnection => "Mac Connection",
            Self::Connection => "Connection",
            Self::Devices => "Trusted Devices",
            Self::HostSettings => "Host & Screen",
            Self::Logs => "Logs",
            Self::About => "About",
        }
    }

    /// 스크롤 자리를 기억하는 분류의 `host_scrolls` 번호. Logs 는 목록이 따로 스크롤한다.
    fn host_scroll(self) -> Option<usize> {
        match self {
            Self::MacConnection => Some(0),
            Self::Connection => Some(1),
            Self::Devices => Some(2),
            Self::HostSettings => Some(3),
            _ => None,
        }
    }
}

/// 열린 설정 탭.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingsTab {
    pub category: SettingsCategory,
    /// 지금 내용 영역이 설정을 보이는지(다른 탭을 고르면 false).
    pub active: bool,
    /// 좁은 배치(목록을 위 가로 줄로, 행은 라벨 아래 컨트롤). 그릴 때마다 폭으로 정한다.
    pub compact: bool,
}

/// 내용 폭이 이보다 좁으면 좁은 배치(배율 1).
pub const COMPACT_BELOW: f32 = 660.0;

/// 설정 탭 내용 폭(창 좌표 px)이 좁은 배치인지.
pub fn is_compact(content_width: f32, factor: f32) -> bool {
    content_width < COMPACT_BELOW * factor
}

/// 접힌 사이드바 모양 이름(영어 키).
pub(crate) fn style_label(style: CollapsedStyle) -> &'static str {
    match style {
        CollapsedStyle::Icons => "Icons",
        CollapsedStyle::Hidden => "Hidden",
    }
}

/// 크기 단계의 표시 이름.
pub(crate) fn size_label(size: InterfaceSize) -> &'static str {
    match size {
        InterfaceSize::Regular => "Regular",
        InterfaceSize::Large => "Large",
        InterfaceSize::ExtraLarge => "Extra Large",
        InterfaceSize::Huge => "Huge",
    }
}

pub(crate) const SIZES: [InterfaceSize; 4] = [
    InterfaceSize::Regular,
    InterfaceSize::Large,
    InterfaceSize::ExtraLarge,
    InterfaceSize::Huge,
];

/// 터미널 바탕·기본 글자의 자주 쓰는 색(이름, 0xRRGGBB).
const TERMINAL_BACKGROUND_PRESETS: [(&str, u32); 3] = [
    ("Black", 0x000000),
    ("Dark Gray", 0x1E1E1E),
    ("White", 0xFFFFFF),
];
const TERMINAL_TEXT_PRESETS: [(&str, u32); 3] = [
    ("White", 0xFFFFFF),
    ("Light Gray", 0xEBEBEB),
    ("Black", 0x000000),
];

/// `#RRGGBB`.
fn hex_label(hex: u32) -> String {
    format!("#{:06X}", hex & 0xFF_FFFF)
}

/// 터미널 색 칸의 지금 값: 테마 따르기, 자주 쓰는 색이면 그 이름과 값, 아니면 값.
fn terminal_color_label(value: TerminalColor, presets: &[(&str, u32)]) -> String {
    match value {
        TerminalColor::Theme => tr("Follow Theme"),
        TerminalColor::Fixed(hex) => match presets.iter().find(|(_, p)| *p == hex) {
            Some((name, _)) => format!("{}  {}", tr(name), hex_label(hex)),
            None => hex_label(hex),
        },
    }
}

impl WorkspaceView {
    /// 설정 탭을 연다(이미 있으면 그 탭으로).
    pub(super) fn open_settings_tab(&mut self, cx: &mut Context<Self>) {
        self.open_settings_category(None, cx);
    }

    /// 설정 탭을 열고 `category` 가 주어지면 그 분류로 바로 이동한다.
    pub(crate) fn open_settings_category(
        &mut self,
        category: Option<SettingsCategory>,
        cx: &mut Context<Self>,
    ) {
        let category = category
            .or_else(|| self.settings_tab.map(|t| t.category))
            .unwrap_or(SettingsCategory::General);
        self.settings_tab = Some(SettingsTab {
            category,
            active: true,
            compact: self.settings_tab.is_some_and(|t| t.compact),
        });
        cx.notify();
    }

    pub(super) fn close_settings_tab(&mut self, cx: &mut Context<Self>) {
        self.cancel_capture(cx);
        if self.settings_tab.take().is_some() {
            cx.notify();
        }
    }

    /// 다른 탭·폴더로 가면 설정은 뒤로 물러난다(탭은 남는다).
    pub(super) fn deactivate_settings(&mut self, cx: &mut Context<Self>) {
        self.cancel_capture(cx);
        if let Some(tab) = &mut self.settings_tab {
            tab.active = false;
        }
    }

    pub(super) fn settings_active(&self) -> bool {
        self.settings_tab.is_some_and(|t| t.active)
    }

    fn set_category(&mut self, category: SettingsCategory, cx: &mut Context<Self>) {
        self.cancel_capture(cx);
        if let Some(tab) = &mut self.settings_tab {
            tab.category = category;
            tab.active = true;
        }
        cx.notify();
    }

    // ── 바꾸기 ─────────────────────────────────────────────────────────────

    fn save_interface_size(&mut self, size: InterfaceSize, cx: &mut Context<Self>) {
        self.settings.interface_size = size;
        UserDefaults::standard().set_string(INTERFACE_SIZE_KEY, size.key());
        cx.notify();
    }

    /// 외관 모드를 바꾼다. 다음 그리기부터 판정 지점([`WorkspaceView::workspace_look`])이 따른다.
    fn save_appearance_mode(&mut self, mode: AppearanceMode, cx: &mut Context<Self>) {
        self.settings.appearance_mode = mode;
        UserDefaults::standard().set_string(APPEARANCE_MODE_KEY, mode.key());
        cx.notify();
    }

    fn save_theme(&mut self, dark: bool, name: &str, cx: &mut Context<Self>) {
        if dark {
            self.settings.dark_theme = name.to_string();
        } else {
            self.settings.light_theme = name.to_string();
        }
        UserDefaults::standard().set_string(
            if dark {
                DARK_THEME_KEY
            } else {
                LIGHT_THEME_KEY
            },
            name,
        );
        cx.notify();
    }

    fn save_collapsed_style(&mut self, style: CollapsedStyle, cx: &mut Context<Self>) {
        self.settings.sidebar_collapsed_style = style;
        UserDefaults::standard().set_string(
            SIDEBAR_COLLAPSED_STYLE_KEY,
            match style {
                CollapsedStyle::Icons => "icons",
                CollapsedStyle::Hidden => "hidden",
            },
        );
        cx.notify();
    }

    fn save_status_bar(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.status_bar_visible = on;
        UserDefaults::standard().set_bool(STATUS_BAR_KEY, on);
        cx.notify();
    }

    /// 확인하면 이 Mac 터미널 런타임을 멈춘다(앱이 설치된 런타임을 다시 띄운다). 막는 소켓 호출은 작업 스레드에서.
    fn confirm_restart_runtime(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let app = cx.to_async();
        let view = cx.entity().downgrade();
        crate::alerts::restart_runtime().show(window, move |choice| {
            if choice != 0 {
                return;
            }
            let Some(dir) = super::sessions::runtime_dir() else {
                return;
            };
            let _ = std::thread::Builder::new()
                .name("com.getbeamlink.workspace.restart-runtime".into())
                .spawn(move || {
                    let home = std::env::home_dir();
                    let legacy = home.as_deref().and_then(|home| {
                        beamlink_host::terminal::legacy_agent_for(&dir, home, None)
                    });
                    beamlink_host::terminal::stop_runtime(
                        &dir,
                        legacy.as_deref(),
                        beamlink_host::terminal::request_runtime_shutdown,
                    );
                });
            let _ = view.update(&mut app.clone(), |view, cx| {
                view.show_notice(
                    tr("Restarting the terminal runtime…"),
                    Some(tr("Sessions come back with fresh shells in a moment.")),
                    cx,
                );
            });
        });
    }

    pub(super) fn save_tips_visible(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.tips_visible = on;
        UserDefaults::standard().set_bool(TIPS_VISIBLE_KEY, on);
        cx.notify();
    }

    /// 터미널 바탕(`background`) 또는 기본 글자색. 다음 그리기에서 모든 터미널에 들어간다.
    pub(super) fn save_terminal_color(
        &mut self,
        background: bool,
        value: TerminalColor,
        cx: &mut Context<Self>,
    ) {
        let key = if background {
            self.settings.terminal_background = value;
            TERMINAL_BACKGROUND_KEY
        } else {
            self.settings.terminal_foreground = value;
            TERMINAL_FOREGROUND_KEY
        };
        UserDefaults::standard().set_string(key, &value.key());
        cx.notify();
    }

    fn save_terminal_palette(&mut self, follow_theme: bool, cx: &mut Context<Self>) {
        self.settings.terminal_palette_follows_theme = follow_theme;
        UserDefaults::standard().set_bool(TERMINAL_PALETTE_THEME_KEY, follow_theme);
        cx.notify();
    }

    // ── 그리기 ─────────────────────────────────────────────────────────────

    /// 탭 스트립의 설정 칩.
    pub(super) fn settings_chip(
        &self,
        width: f32,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let tab = self.settings_tab?;
        let selected = tab.active;
        let foreground = if selected { colors.fg } else { colors.fg_muted };
        Some(
            div()
                .id("settings-chip")
                .group("settings-chip")
                .relative()
                .flex()
                .flex_none()
                .items_center()
                .gap(sizes.px(6.0))
                .w(px(width))
                .h_full()
                .pl(sizes.px(12.0))
                .pr(sizes.px(28.0))
                .overflow_hidden()
                .border_r(px(1.0))
                .border_color(colors.border)
                .cursor_pointer()
                .text_size(sizes.px(base::FONT_BODY))
                .text_color(foreground)
                .when(selected, |c| c.bg(colors.surface))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, _, cx| {
                        cx.stop_propagation();
                        view.open_settings_tab(cx);
                    }),
                )
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(|view, _, _, cx| {
                        cx.stop_propagation();
                        view.close_settings_tab(cx);
                    }),
                )
                .child(glyph(
                    "gearshape",
                    f32::from(sizes.px(14.0)),
                    foreground,
                    window,
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .when(selected, |d| d.font_weight(FontWeight::MEDIUM))
                        .child(tr("Settings")),
                )
                .child(
                    div()
                        .id("settings-chip-close")
                        .absolute()
                        .top_0()
                        .right(sizes.px(10.0))
                        .h_full()
                        .w(sizes.px(14.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .opacity(if selected { 1.0 } else { 0.0 })
                        .group_hover("settings-chip", |s| s.opacity(1.0))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|view, _, _, cx| {
                            cx.stop_propagation();
                            view.close_settings_tab(cx);
                        }))
                        .child(glyph(
                            "xmark",
                            f32::from(sizes.px(10.0)),
                            colors.fg_muted,
                            window,
                        )),
                )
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
                .into_any_element(),
        )
    }

    fn section_title(title: String, colors: &UiColors, sizes: Sizes) -> AnyElement {
        form::section_title(title, None, colors, sizes)
    }

    /// 연결·기기·호스트 설정·로그 화면의 메뉴를 이 창의 컨텍스트 메뉴로 연다. 고르면 `on_choose(행 번호)`.
    pub(crate) fn open_host_menu(
        &mut self,
        rows: Vec<form::MenuRow>,
        at: gpui::Point<gpui::Pixels>,
        on_choose: impl Fn(usize, &mut gpui::App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let on_choose = std::rc::Rc::new(on_choose);
        let has_checks = rows.iter().flatten().any(|row| row.checked);
        let mut menu = MenuBuilder::new();
        for (index, row) in rows.into_iter().enumerate() {
            let Some(row) = row else {
                menu.separator();
                continue;
            };
            let on_choose = on_choose.clone();
            // 고른 뒤의 일은 이 창을 다시 빌릴 수 있어(라우터 관찰 등) 창 갱신이 끝난 다음에 부른다.
            let item = menu.item(row.title, move |_, _, cx| {
                let on_choose = on_choose.clone();
                cx.defer(move |cx| on_choose(index, cx));
            });
            item.set_disabled(!row.enabled);
            if has_checks {
                item.set_checked(row.checked);
            }
        }
        self.open_context_menu(menu, at, window, cx);
    }

    /// 폼 행: 라벨·설명 옆(좁으면 아래)에 컨트롤.
    fn form_row(
        &self,
        label: String,
        description: Option<String>,
        control: AnyElement,
        colors: &UiColors,
        sizes: Sizes,
    ) -> AnyElement {
        form::form_row(
            label,
            description.map(IntoElement::into_any_element),
            control,
            self.settings_tab.is_some_and(|t| t.compact),
            colors,
            sizes,
        )
    }

    fn toggle(
        id: &'static str,
        on: bool,
        colors: &UiColors,
        sizes: Sizes,
        cx: &mut Context<Self>,
        set: impl Fn(&mut Self, bool, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        form::toggle(id, on, colors, sizes)
            .on_click(cx.listener(move |view, _, _, cx| set(view, !on, cx)))
            .into_any_element()
    }

    /// 지금 값 + 꺾쇠. 누르면 체크된 선택지 메뉴.
    fn dropdown(
        id: impl Into<gpui::ElementId>,
        value: String,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
        build: impl Fn(&Self) -> MenuBuilder + 'static,
    ) -> AnyElement {
        form::dropdown(id, value, colors, sizes, window)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    let menu = build(view);
                    view.open_context_menu(menu, event.position, window, cx);
                }),
            )
            .into_any_element()
    }

    /*
     * 터미널 색 칸 (사용자 요청 2026-12-14)
     *
     * 변경 전 정책 - (새 설정) 터미널 색은 고를 수 없었다.
     * 변경 후 정책 - 지금 값 + 꺾쇠. 누르면 "테마 따르기", 자주 쓰는 색(체크), "직접 입력…"(#RRGGBB 입력 창).
     * 변경 이유 - 터미널 바탕·기본 글자를 테마와 따로 고정하거나 테마를 따르게.
     * 영향 범위 - 설정 탭 모양 ▸ 터미널 색의 바탕·기본 글자 칸.
     */
    #[allow(clippy::too_many_arguments)]
    fn terminal_color_dropdown(
        id: &'static str,
        background: bool,
        value: TerminalColor,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let presets = if background {
            &TERMINAL_BACKGROUND_PRESETS
        } else {
            &TERMINAL_TEXT_PRESETS
        };
        Self::dropdown(
            id,
            terminal_color_label(value, presets),
            colors,
            sizes,
            window,
            cx,
            move |_| {
                let mut menu = MenuBuilder::new();
                menu.item(tr("Follow Theme"), move |view, _, cx| {
                    view.save_terminal_color(background, TerminalColor::Theme, cx);
                })
                .set_checked(value == TerminalColor::Theme);
                menu.separator();
                for (name, hex) in presets.iter().copied() {
                    menu.item(
                        format!("{}  {}", tr(name), hex_label(hex)),
                        move |view, _, cx| {
                            view.save_terminal_color(background, TerminalColor::Fixed(hex), cx);
                        },
                    )
                    .set_checked(value == TerminalColor::Fixed(hex));
                }
                let custom = match value {
                    TerminalColor::Fixed(hex) if !presets.iter().any(|(_, p)| *p == hex) => {
                        Some(hex)
                    }
                    _ => None,
                };
                if let Some(hex) = custom {
                    menu.item(hex_label(hex), |_, _, _| {}).set_checked(true);
                }
                menu.separator();
                let initial = match value {
                    TerminalColor::Fixed(hex) => hex_label(hex),
                    TerminalColor::Theme => String::new(),
                };
                menu.item(tr("Custom Color…"), move |view, window, cx| {
                    view.open_prompt(
                        PromptPurpose::TerminalColor { background },
                        tr(if background {
                            "Terminal Background"
                        } else {
                            "Terminal Text"
                        }),
                        &initial,
                        window,
                        cx,
                    );
                });
                menu
            },
        )
    }

    /*
     * 테마 칸 (2026-12-07 번들 테마 모음 추가)
     *
     * 변경 전 정책 - 드롭다운 메뉴에 테마 이름을 모두 나열했다(내장 2종 + 사용자 폴더).
     * 변경 후 정책 - 지금 값 + 꺾쇠 모양은 같고, 누르면 명령 팔레트의 테마 피커(검색·고르는 동안 미리 입혀
     *   보기)를 그 외관(라이트/다크)으로 연다.
     * 변경 이유 - 번들 테마가 천 개가 넘어 메뉴로는 찾을 수 없다.
     * 영향 범위 - 설정 탭 모양 ▸ 라이트·다크 테마 칸. 저장 키·값은 그대로.
     */
    #[allow(clippy::too_many_arguments)]
    fn theme_button(
        id: &'static str,
        value: String,
        dark: bool,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        form::dropdown(id, value, colors, sizes, window)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _, window, cx| {
                    cx.stop_propagation();
                    view.open_theme_picker_for(dark, window, cx);
                }),
            )
            .into_any_element()
    }

    fn settings_button(
        id: &'static str,
        label: String,
        colors: &UiColors,
        sizes: Sizes,
        cx: &mut Context<Self>,
        on_press: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        form::button(id, label, colors, sizes)
            .on_click(cx.listener(move |view, _, window, cx| on_press(view, window, cx)))
            .into_any_element()
    }

    fn general_page(
        &self,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let defaults = UserDefaults::standard();
        let close_key = defaults
            .string(CLOSE_TAB_SESSIONS_KEY)
            .filter(|k| CLOSE_TAB_POLICIES.iter().any(|(key, _)| key == k))
            .unwrap_or_else(|| "ask".into());
        let close_label = CLOSE_TAB_POLICIES
            .iter()
            .find(|(key, _)| *key == close_key)
            .map_or("", |(_, label)| label);
        let other = defaults
            .bool(OPEN_OTHER_DEVICE_SESSIONS_KEY)
            .unwrap_or(true);
        let frames = super::settings::remote_terminal_frames();
        let mut rows = vec![
            Self::section_title(tr("Terminal Sessions"), colors, sizes),
            self.form_row(
                tr("When closing a workspace tab"),
                None,
                Self::dropdown(
                    "settings-close-tab",
                    tr(close_label),
                    colors,
                    sizes,
                    window,
                    cx,
                    move |_| {
                        let mut menu = MenuBuilder::new();
                        for (key, label) in CLOSE_TAB_POLICIES {
                            menu.item(tr(label), move |view, _, cx| {
                                UserDefaults::standard().set_string(CLOSE_TAB_SESSIONS_KEY, key);
                                view.settings.close_tab_sessions = match key {
                                    "keep" => super::settings::CloseTabSessions::Keep,
                                    "end" => super::settings::CloseTabSessions::End,
                                    _ => super::settings::CloseTabSessions::Ask,
                                };
                                cx.notify();
                            })
                            .set_checked(key == close_key);
                        }
                        menu
                    },
                ),
                colors,
                sizes,
            ),
            /*
             * 터미널 런타임 재시작 (2026-12-16)
             *
             * 변경 전 정책 - (없음) 런타임은 앱을 껐다 켜도 계속 돌아, 새 판 런타임으로 바꾸려면 스크립트·재부팅이 필요했다.
             * 변경 후 정책 - "다시 시작…" 을 누르면 확인 창을 띄우고, 확인하면 이 Mac 런타임을 멈춘다(앱 종료 때와 같은
             *   `stop_runtime` — 옛 launchd 에이전트도 정리). 앱이 설치된 런타임을 곧바로 다시 띄우고 세션 구조를
             *   복원한다. 설명에 모든 세션이 끊긴다고 적는다.
             * 변경 이유 - 앱 업데이트로 바뀌지 않는 옛 런타임을 사용자가 직접 바꿀 수 있게.
             * 영향 범위 - 이 Mac 의 모든 터미널 세션(셸·에이전트·서버·ssh 가 끝난다). 원격 머신은 건드리지 않는다.
             */
            self.form_row(
                tr("Restart terminal runtime"),
                Some(tr(
                    "Ends every terminal session on this Mac — shells, agents, dev servers and SSH — and starts the installed runtime again. Use it when an update can't swap the runtime in place.",
                )),
                Self::settings_button(
                    "settings-restart-runtime",
                    tr("Restart…"),
                    colors,
                    sizes,
                    cx,
                    |view, window, cx| view.confirm_restart_runtime(window, cx),
                ),
                colors,
                sizes,
            ),
            self.form_row(
                tr("Open sessions started on the phone as workspace tabs"),
                None,
                Self::toggle(
                    "settings-other-device",
                    other,
                    colors,
                    sizes,
                    cx,
                    |view, on, cx| {
                        UserDefaults::standard().set_bool(OPEN_OTHER_DEVICE_SESSIONS_KEY, on);
                        view.settings.open_other_device_sessions = on;
                        cx.notify();
                    },
                ),
                colors,
                sizes,
            ),
            /*
             * 원격 머신 터미널 화면 방식 (2026-12-16)
             *
             * 변경 전 정책 - (없음) 원격 머신 터미널은 늘 원본 바이트로 받았다.
             * 변경 후 정책 - "원본 바이트"(기본, 스크롤백·검색 전체) / "화면 프레임"(폰 방식, 최신 화면만 받아 밀리지
             *   않음 — 스크롤은 원격에서, 선택·검색은 보이는 화면 안) 중 고른다. 바꾸면 붙어 있는 머신을 다시 붙인다
             *   (방식은 연결마다 정한다). 상대가 화면 프레임을 모르는 옛 판이면 원본 바이트로 붙는다.
             * 변경 이유 - 원격 반응성을 두 방식으로 바꿔 가며 비교한다.
             * 영향 범위 - 원격 머신 터미널 페인. 이 Mac 터미널은 그대로.
             */
            Self::section_title(tr("Remote Machines"), colors, sizes),
            self.form_row(
                tr("Terminal screen"),
                Some(tr(
                    "Screen frames send only the latest screen, like the phone app, so a slow link never falls behind. Scroll happens on the other Mac; selection and search cover the visible screen.",
                )),
                Self::dropdown(
                    "settings-remote-terminal-mode",
                    if frames {
                        tr("Screen frames")
                    } else {
                        tr("Raw output")
                    },
                    colors,
                    sizes,
                    window,
                    cx,
                    move |_| {
                        let mut menu = MenuBuilder::new();
                        for (on, label) in [(false, "Raw output"), (true, "Screen frames")] {
                            menu.item(tr(label), move |view, _, cx| {
                                if on == super::settings::remote_terminal_frames() {
                                    return;
                                }
                                UserDefaults::standard().set_bool(REMOTE_TERMINAL_FRAMES_KEY, on);
                                if let Some(machines) = view.machines() {
                                    machines.reconnect_connected();
                                }
                                cx.notify();
                            })
                            .set_checked(on == frames);
                        }
                        menu
                    },
                ),
                colors,
                sizes,
            ),
        ];
        /*
         * 원격 머신별 버퍼 상한 ("버퍼 상한만 설정으로, 여유 있게")
         *
         * 변경 전 정책 - (없음) 상대 Host 의 원시 스트림 평소 상한은 늘 1 MiB 였다.
         * 변경 후 정책 - 등록한 머신마다 "출력 버퍼" 1·2·4·8·16 MB 중 고른다(기본 4 MB). 바꾸면 그 머신만 다시 붙여
         *   새 값을 보낸다. 옛 Host 는 1 MB 그대로.
         * 변경 이유 - 회선마다 알맞은 여유가 다르다. 크면 재동기가 드물고, 작으면 밀릴 때 더 빨리 최신 화면으로 건너뛴다.
         * 영향 범위 - 원격 머신 원본 출력 연결.
         */
        if let Some(machines) = self.machines() {
            for machine in machines.book().machines {
                let id = machine.id.clone();
                let current = super::settings::remote_buffer_mib(&id);
                rows.push(self.form_row(
                    trf("Output buffer — %@", &[&machine.name]),
                    Some(tr(
                        "How much output may wait on the network before the other Mac skips ahead to the latest screen. Larger rarely skips; smaller catches up sooner on a slow link.",
                    )),
                    Self::dropdown(
                        SharedString::from(format!("settings-remote-buffer-{id}")),
                        format!("{current} MB"),
                        colors,
                        sizes,
                        window,
                        cx,
                        move |_| {
                            let mut menu = MenuBuilder::new();
                            for mib in super::settings::REMOTE_BUFFER_CHOICES_MIB {
                                let id = id.clone();
                                menu.item(format!("{mib} MB"), move |view, _, cx| {
                                    if mib == super::settings::remote_buffer_mib(&id) {
                                        return;
                                    }
                                    super::settings::set_remote_buffer_mib(&id, mib);
                                    if let Some(machines) = view.machines() {
                                        machines.reconnect_if_connected(&id);
                                    }
                                    cx.notify();
                                })
                                .set_checked(mib == current);
                            }
                            menu
                        },
                    ),
                    colors,
                    sizes,
                ));
            }
        }
        rows
    }

    fn appearance_page(
        &self,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let size = self.settings.interface_size;
        let mode = self.settings.appearance_mode;
        let style = self.settings.sidebar_collapsed_style;
        let palette_follows = self.settings.terminal_palette_follows_theme;
        // 파일 아이콘 테마: 지금 것의 이름(목록에 없으면 내장 세트로 보인다 — 트리도 내장으로 그린다).
        let current_icons = &self.settings.files_icon_theme;
        let imported_label = self
            .icon_themes
            .iter()
            .find(|(id, _)| id == current_icons)
            .map(|(_, label)| label.clone());
        let imported = imported_label.is_some();
        let icon_label = imported_label.unwrap_or_else(|| tr(BUILTIN_ICON_THEME));
        vec![
            Self::section_title(tr("Themes"), colors, sizes),
            self.form_row(
                tr("Appearance"),
                None,
                Self::dropdown(
                    "settings-appearance-mode",
                    tr(mode.label()),
                    colors,
                    sizes,
                    window,
                    cx,
                    move |_| {
                        let mut menu = MenuBuilder::new();
                        for option in AppearanceMode::ALL {
                            menu.item(tr(option.label()), move |view, _, cx| {
                                view.save_appearance_mode(option, cx);
                            })
                            .set_checked(option == mode);
                        }
                        menu
                    },
                ),
                colors,
                sizes,
            ),
            self.form_row(
                tr("Light theme"),
                None,
                Self::theme_button(
                    "settings-light-theme",
                    self.settings.light_theme.clone(),
                    false,
                    colors,
                    sizes,
                    window,
                    cx,
                ),
                colors,
                sizes,
            ),
            self.form_row(
                tr("Dark theme"),
                None,
                Self::theme_button(
                    "settings-dark-theme",
                    self.settings.dark_theme.clone(),
                    true,
                    colors,
                    sizes,
                    window,
                    cx,
                ),
                colors,
                sizes,
            ),
            Self::section_title(tr("Terminal Colors"), colors, sizes),
            self.form_row(
                tr("Terminal background"),
                Some(tr("A fixed color, or the background of the theme.")),
                Self::terminal_color_dropdown(
                    "settings-terminal-background",
                    true,
                    self.settings.terminal_background,
                    colors,
                    sizes,
                    window,
                    cx,
                ),
                colors,
                sizes,
            ),
            self.form_row(
                tr("Terminal text"),
                Some(tr("Text color when a program doesn't pick one.")),
                Self::terminal_color_dropdown(
                    "settings-terminal-foreground",
                    false,
                    self.settings.terminal_foreground,
                    colors,
                    sizes,
                    window,
                    cx,
                ),
                colors,
                sizes,
            ),
            self.form_row(
                tr("Terminal colors"),
                Some(tr("The 16 colors programs use, like ls, git and prompts.")),
                Self::dropdown(
                    "settings-terminal-palette",
                    tr(if palette_follows {
                        "Follow Theme"
                    } else {
                        "Built-in Colors"
                    }),
                    colors,
                    sizes,
                    window,
                    cx,
                    move |_| {
                        let mut menu = MenuBuilder::new();
                        menu.item(tr("Follow Theme"), |view, _, cx| {
                            view.save_terminal_palette(true, cx);
                        })
                        .set_checked(palette_follows);
                        menu.item(tr("Built-in Colors"), |view, _, cx| {
                            view.save_terminal_palette(false, cx);
                        })
                        .set_checked(!palette_follows);
                        menu
                    },
                ),
                colors,
                sizes,
            ),
            Self::section_title(tr("Interface"), colors, sizes),
            self.form_row(
                tr("Size"),
                Some(tr("Scales the workspace text and controls.")),
                Self::dropdown(
                    "settings-size",
                    tr(size_label(size)),
                    colors,
                    sizes,
                    window,
                    cx,
                    move |_| {
                        let mut menu = MenuBuilder::new();
                        for option in SIZES {
                            menu.item(tr(size_label(option)), move |view, _, cx| {
                                view.save_interface_size(option, cx);
                            })
                            .set_checked(option == size);
                        }
                        menu
                    },
                ),
                colors,
                sizes,
            ),
            self.form_row(
                tr("Expand sidebar"),
                None,
                Self::toggle(
                    "settings-sidebar-expanded",
                    self.settings.sidebar_expanded,
                    colors,
                    sizes,
                    cx,
                    |view, on, cx| {
                        if view.settings.sidebar_expanded != on {
                            view.toggle_sidebar(cx);
                        }
                    },
                ),
                colors,
                sizes,
            ),
            self.form_row(
                tr("Collapsed sidebar style"),
                Some(tr(
                    "Show project icons or hide the sidebar completely when it is collapsed.",
                )),
                Self::dropdown(
                    "settings-collapsed-style",
                    tr(style_label(style)),
                    colors,
                    sizes,
                    window,
                    cx,
                    move |_| {
                        let mut menu = MenuBuilder::new();
                        for option in [CollapsedStyle::Icons, CollapsedStyle::Hidden] {
                            menu.item(tr(style_label(option)), move |view, _, cx| {
                                view.save_collapsed_style(option, cx);
                            })
                            .set_checked(option == style);
                        }
                        menu
                    },
                ),
                colors,
                sizes,
            ),
            self.form_row(
                tr("Show status bar"),
                None,
                Self::toggle(
                    "settings-status-bar",
                    self.settings.status_bar_visible,
                    colors,
                    sizes,
                    cx,
                    |view, on, cx| view.save_status_bar(on, cx),
                ),
                colors,
                sizes,
            ),
            self.form_row(
                tr("Show tips"),
                Some(tr("Show a tip in the bottom right now and then.")),
                Self::toggle(
                    "settings-tips",
                    self.settings.tips_visible,
                    colors,
                    sizes,
                    cx,
                    |view, on, cx| view.save_tips_visible(on, cx),
                ),
                colors,
                sizes,
            ),
            Self::section_title(tr("Files"), colors, sizes),
            // 분할 열기 2종 — 트리에서 여는 파일에만, 다음에 여는 파일부터.
            self.form_row(
                tr("Open files in a split pane"),
                Some(tr(
                    "Open files from the file tree in a new pane next to the active pane instead of a tab in it.",
                )),
                Self::toggle(
                    "settings-files-split",
                    self.settings.files_open_in_split,
                    colors,
                    sizes,
                    cx,
                    |view, on, cx| {
                        UserDefaults::standard().set_bool(FILES_OPEN_IN_SPLIT_KEY, on);
                        view.settings.files_open_in_split = on;
                        cx.notify();
                    },
                ),
                colors,
                sizes,
            ),
            self.form_row(
                tr("Split below instead of right"),
                Some(tr(
                    "Only applies when opening files in a split pane. Off opens to the right of the active pane, on opens below it.",
                )),
                Self::toggle(
                    "settings-files-split-below",
                    self.settings.files_split_below,
                    colors,
                    sizes,
                    cx,
                    |view, on, cx| {
                        UserDefaults::standard().set_bool(FILES_SPLIT_BELOW_KEY, on);
                        view.settings.files_split_below = on;
                        cx.notify();
                    },
                ),
                colors,
                sizes,
            ),
            self.form_row(
                tr("File icon theme"),
                Some(tr("Icons in the file tree.")),
                Self::dropdown(
                    "settings-icon-theme",
                    icon_label,
                    colors,
                    sizes,
                    window,
                    cx,
                    move |view: &Self| {
                        let current = view.settings.files_icon_theme.clone();
                        let mut menu = MenuBuilder::new();
                        menu.item(tr(BUILTIN_ICON_THEME), |view, _, cx| {
                            view.select_icon_theme(BUILTIN_ID, cx)
                        })
                        .set_checked(current == BUILTIN_ID);
                        for (id, label) in &view.icon_themes {
                            let picked = id.clone();
                            menu.item(label.clone(), move |view, _, cx| {
                                view.select_icon_theme(&picked, cx)
                            })
                            .set_checked(*id == current);
                        }
                        menu
                    },
                ),
                colors,
                sizes,
            ),
            self.form_row(
                tr("Import VS Code icon theme"),
                Some(tr(
                    "Choose a .vsix file. Only its SVG and PNG icons are used; extension code never runs.",
                )),
                div()
                    .flex()
                    .gap(sizes.px(6.0))
                    .child(Self::settings_button(
                        "settings-icon-import",
                        tr("Import…"),
                        colors,
                        sizes,
                        cx,
                        |view, window, cx| view.import_icon_theme(window, cx),
                    ))
                    .when(imported, |row| {
                        row.child(Self::settings_button(
                            "settings-icon-remove",
                            tr("Remove"),
                            colors,
                            sizes,
                            cx,
                            |view, _, cx| {
                                let id = view.settings.files_icon_theme.clone();
                                view.remove_icon_theme(id, cx);
                            },
                        ))
                    })
                    .into_any_element(),
                colors,
                sizes,
            ),
        ]
    }

    /// 키 칩 하나.
    fn key_chip(text: String, colors: &UiColors, sizes: Sizes) -> gpui::Div {
        div()
            .px(sizes.px(6.0))
            .py(sizes.px(2.0))
            .rounded(sizes.px(base::RADIUS_SM))
            .bg(colors.surface)
            .border_1()
            .border_color(colors.border)
            .text_size(sizes.px(base::FONT_BODY))
            .text_color(colors.fg)
            .child(text)
    }

    /// 단축키 목록 행(패딩 `SHORTCUT_ROW_PAD`): 이름 | 키 칸(누르면 녹화) | 바꾼 것만 Reset.
    fn shortcut_row(
        &self,
        shortcut: Shortcut,
        colors: &UiColors,
        sizes: Sizes,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let keymap = cx.global::<WorkspaceKeymap>().0.clone();
        let capturing = self.capturing(cx) == Some(shortcut);
        let keys = keymap.keys(shortcut);
        let id = shortcut.id();
        let cell: AnyElement = if capturing {
            div()
                .text_size(sizes.px(base::FONT_BODY))
                .text_color(colors.accent)
                .child(tr("Press a shortcut… (⎋ cancel, ⌫ none)"))
                .into_any_element()
        } else if keys.is_empty() {
            div()
                .text_size(sizes.px(base::FONT_BODY))
                .text_color(colors.fg_dim)
                .child(tr("None"))
                .into_any_element()
        } else {
            div()
                .flex()
                .gap(sizes.px(4.0))
                .children(
                    keys.iter()
                        .map(|k| Self::key_chip(keymap::glyph(k), colors, sizes)),
                )
                .into_any_element()
        };
        div()
            .flex()
            .items_center()
            .gap(sizes.spacing(5))
            .py(sizes.px(SHORTCUT_ROW_PAD))
            .border_b_1()
            .border_color(colors.border)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(sizes.px(base::FONT_EMPHASIS))
                    .child(super::keys::shortcut_title(shortcut)),
            )
            .when(keymap.is_overridden(shortcut) && !capturing, |row| {
                row.child(
                    div()
                        .id(SharedString::from(format!("shortcut-reset-{id}")))
                        .px(sizes.px(6.0))
                        .rounded(sizes.px(base::RADIUS_SM))
                        .text_size(sizes.px(base::FONT_FOOTNOTE))
                        .text_color(colors.fg_muted)
                        .cursor_pointer()
                        .hover(|s| s.bg(colors.hover))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.reset_shortcut(shortcut, cx);
                        }))
                        .child(tr("Reset")),
                )
            })
            .child(
                div()
                    .id(SharedString::from(format!("shortcut-keys-{id}")))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_end()
                    .min_w(sizes.px(120.0))
                    .h(sizes.px(base::CONTROL_SMALL))
                    .px(sizes.px(4.0))
                    .rounded(sizes.px(base::RADIUS_SM))
                    .cursor_pointer()
                    .when(capturing, |c| c.border_1().border_color(colors.accent))
                    .hover(|s| s.bg(colors.hover))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        if view.capturing(cx) == Some(shortcut) {
                            view.cancel_capture(cx);
                        } else {
                            view.start_capture(shortcut, window, cx);
                        }
                    }))
                    .child(cell),
            )
            .into_any_element()
    }

    fn keyboard_page(
        &self,
        colors: &UiColors,
        sizes: Sizes,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out = vec![
            div()
                .pb(sizes.spacing(4))
                .text_size(sizes.px(base::FONT_EMPHASIS))
                .text_color(colors.fg_muted)
                .child(tr(
                    "Click a shortcut to record a new key. Shortcuts work in the workspace window.",
                ))
                .into_any_element(),
        ];
        for group in ShortcutGroup::ALL {
            out.push(Self::section_title(tr(group.title()), colors, sizes));
            for shortcut in Shortcut::all().into_iter().filter(|s| s.group() == group) {
                out.push(self.shortcut_row(shortcut, colors, sizes, cx));
            }
        }
        // 앱 전역 키(메뉴) — 바꿀 수 없고, 워크스페이스 키와 겹치게 둘 수 없다.
        out.push(Self::section_title(tr("BeamLink App"), colors, sizes));
        for (key, name) in keymap::APP_KEYS {
            out.push(
                div()
                    .flex()
                    .items_center()
                    .gap(sizes.spacing(5))
                    .py(sizes.px(SHORTCUT_ROW_PAD))
                    .border_b_1()
                    .border_color(colors.border)
                    .child(
                        div()
                            .flex_1()
                            .text_size(sizes.px(base::FONT_EMPHASIS))
                            .text_color(colors.fg_muted)
                            .child(tr(name)),
                    )
                    .child(
                        Self::key_chip(keymap::glyph(key), colors, sizes)
                            .text_color(colors.fg_muted),
                    )
                    .into_any_element(),
            );
        }
        out
    }

    /// 전역 단축키 칸(눌러 녹화, 지우기) — 퀵 터미널·퀵 메모.
    fn hot_key_control(
        slot: HotKeySlot,
        shortcut: Option<&str>,
        colors: &UiColors,
        sizes: Sizes,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use super::quick_terminal as quick;
        let (field_id, clear_id) = match slot {
            HotKeySlot::Terminal => ("settings-quick-shortcut", "settings-quick-clear"),
            HotKeySlot::Memo => ("settings-memo-shortcut", "settings-memo-clear"),
        };
        let recording = quick::capturing(&cx.entity().downgrade(), cx) == Some(slot);
        let cell: AnyElement = if recording {
            div()
                .text_size(sizes.px(base::FONT_BODY))
                .text_color(colors.accent)
                .child(tr("Press a shortcut… (⎋ cancel, ⌫ none)"))
                .into_any_element()
        } else if let Some(key) = shortcut {
            Self::key_chip(keymap::glyph(key), colors, sizes).into_any_element()
        } else {
            div()
                .text_size(sizes.px(base::FONT_BODY))
                .text_color(colors.fg_dim)
                .child(tr("None"))
                .into_any_element()
        };
        div()
            .flex()
            .items_center()
            .gap(sizes.px(6.0))
            .child(
                div()
                    .id(field_id)
                    .flex()
                    .items_center()
                    .justify_end()
                    .min_w(sizes.px(120.0))
                    .h(sizes.px(base::CONTROL_MEDIUM))
                    .px(sizes.px(4.0))
                    .rounded(sizes.px(base::RADIUS_SM))
                    .cursor_pointer()
                    .when(recording, |c| c.border_1().border_color(colors.accent))
                    .hover(|s| s.bg(colors.hover))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        if quick::capturing(&cx.entity().downgrade(), cx) == Some(slot) {
                            quick::cancel_capture(cx);
                            cx.notify();
                        } else {
                            view.start_quick_capture(slot, window, cx);
                        }
                    }))
                    .child(cell),
            )
            .when(shortcut.is_some() && !recording, |row| {
                row.child(Self::settings_button(
                    clear_id,
                    tr("Clear"),
                    colors,
                    sizes,
                    cx,
                    move |_, _, cx| {
                        match slot {
                            HotKeySlot::Terminal => {
                                quick::update_settings(cx, |s| s.shortcut = None);
                            }
                            HotKeySlot::Memo => super::quick_memo::set_shortcut(cx, None),
                        }
                        cx.notify();
                    },
                ))
            })
            .into_any_element()
    }

    /// 퀵 메모: 다른 앱에서도 여는 전역 단축키.
    fn quick_memo_page(
        &self,
        colors: &UiColors,
        sizes: Sizes,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        use super::quick_memo;
        let shortcut = quick_memo::shortcut(cx);
        let note = if quick_memo::registration_failed(cx) {
            tr("Another app may already use this shortcut. Choose a different one.")
        } else {
            tr("Opens and hides the quick memo from any app.")
        };
        let control =
            Self::hot_key_control(HotKeySlot::Memo, shortcut.as_deref(), colors, sizes, cx);
        vec![self.form_row(tr("Global shortcut"), Some(note), control, colors, sizes)]
    }

    /// 퀵 터미널: 사용·전역 단축키(눌러 녹화, 지우기)·폭·높이·포커스 잃으면 숨김.
    fn quick_terminal_page(
        &self,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        use super::model::quick_terminal::{HEIGHTS, OPACITIES, WIDTHS};
        use super::quick_terminal as quick;
        let settings = quick::settings(cx);
        let shortcut_control = Self::hot_key_control(
            HotKeySlot::Terminal,
            settings.shortcut.as_deref(),
            colors,
            sizes,
            cx,
        );
        let shortcut_note = if quick::registration_failed(cx) {
            tr("Another app may already use this shortcut. Choose a different one.")
        } else {
            tr("Opens and hides the quick terminal from any app.")
        };
        let size_menu = |values: [u16; 7], current: u16, width: bool| {
            move |_: &Self| {
                let mut menu = MenuBuilder::new();
                for value in values {
                    menu.item(quick::size_label(value), move |_, _, cx| {
                        quick::update_settings(cx, |s| {
                            if width {
                                s.width = value;
                            } else {
                                s.height = value;
                            }
                        });
                        cx.notify();
                    })
                    .set_checked(value == current);
                }
                menu
            }
        };
        vec![
            self.form_row(
                tr("Enable Quick Terminal"),
                None,
                Self::toggle(
                    "settings-quick-enabled",
                    settings.enabled,
                    colors,
                    sizes,
                    cx,
                    |_, on, cx| {
                        quick::update_settings(cx, |s| s.enabled = on);
                        cx.notify();
                    },
                ),
                colors,
                sizes,
            ),
            self.form_row(
                tr("Global shortcut"),
                Some(shortcut_note),
                shortcut_control,
                colors,
                sizes,
            ),
            Self::section_title(tr("Panel"), colors, sizes),
            self.form_row(
                tr("Width"),
                None,
                Self::dropdown(
                    "settings-quick-width",
                    quick::size_label(settings.width),
                    colors,
                    sizes,
                    window,
                    cx,
                    size_menu(WIDTHS, settings.width, true),
                ),
                colors,
                sizes,
            ),
            self.form_row(
                tr("Height"),
                None,
                Self::dropdown(
                    "settings-quick-height",
                    quick::size_label(settings.height),
                    colors,
                    sizes,
                    window,
                    cx,
                    size_menu(HEIGHTS, settings.height, false),
                ),
                colors,
                sizes,
            ),
            self.form_row(
                tr("Opacity"),
                Some(tr(
                    "Lower values let the windows behind the panel show through.",
                )),
                Self::dropdown(
                    "settings-quick-opacity",
                    format!("{}%", settings.opacity),
                    colors,
                    sizes,
                    window,
                    cx,
                    move |_: &Self| {
                        let mut menu = MenuBuilder::new();
                        for value in OPACITIES {
                            menu.item(format!("{value}%"), move |_, _, cx| {
                                quick::update_settings(cx, |s| s.opacity = value);
                                cx.notify();
                            })
                            .set_checked(value == settings.opacity);
                        }
                        menu
                    },
                ),
                colors,
                sizes,
            ),
            self.form_row(
                tr("Hide when focus moves away"),
                Some(tr(
                    "Hide the quick terminal when you switch to another app or window.",
                )),
                Self::toggle(
                    "settings-quick-hide",
                    settings.hide_on_focus_loss,
                    colors,
                    sizes,
                    cx,
                    |_, on, cx| {
                        quick::update_settings(cx, |s| s.hide_on_focus_loss = on);
                        cx.notify();
                    },
                ),
                colors,
                sizes,
            ),
        ]
    }

    fn about_page(
        &self,
        colors: &UiColors,
        sizes: Sizes,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        vec![
            self.form_row(
                tr("Version"),
                None,
                div()
                    .text_size(sizes.px(base::FONT_EMPHASIS))
                    .text_color(colors.fg_muted)
                    .child(crate::macos::bundle_version())
                    .into_any_element(),
                colors,
                sizes,
            ),
            self.form_row(
                tr("Updates"),
                None,
                // 메뉴의 "Check for Updates…" 와 같이, 업데이트 기능이 없는 빌드(시험 번들 등)에서는 흐리게.
                if crate::macos::can_check_for_updates() {
                    Self::settings_button(
                        "settings-check-updates",
                        tr("Check for Updates…"),
                        colors,
                        sizes,
                        cx,
                        |_, _, _| crate::macos::check_for_updates(),
                    )
                } else {
                    form::disabled_button(
                        "settings-check-updates",
                        tr("Check for Updates…"),
                        colors,
                        sizes,
                    )
                    .into_any_element()
                },
                colors,
                sizes,
            ),
        ]
    }

    fn ensure_host_observers(&mut self, cx: &mut Context<Self>) {
        if self.host_router_bound {
            return;
        }
        self.host_router_bound = true;
        cx.observe_global::<crate::host_state::HostState>(|_, cx| cx.notify())
            .detach();
        cx.observe_global::<crate::router::MainWindowRouter>(|view, cx| {
            if !view.settings_active() {
                return;
            }
            let target = match cx.global::<crate::router::MainWindowRouter>().section {
                crate::router::MainSection::Overview => SettingsCategory::MacConnection,
                crate::router::MainSection::Devices => SettingsCategory::Devices,
                crate::router::MainSection::Logs => SettingsCategory::Logs,
                crate::router::MainSection::Settings => SettingsCategory::HostSettings,
            };
            if view.settings_tab.is_some_and(|t| t.category != target) {
                view.set_category(target, cx);
            }
        })
        .detach();
    }

    /// 설정 탭 내용(내용 영역 전체).
    pub(super) fn settings_view(
        &mut self,
        colors: &UiColors,
        sizes: Sizes,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.ensure_host_observers(cx);
        // 내용 폭 = 창 − 사이드바. 좁으면 목록을 위로.
        let content_width = f32::from(window.viewport_size().width)
            - super::view::sidebar_width(&self.settings, sizes);
        let compact = is_compact(content_width, sizes.factor());
        if let Some(tab) = &mut self.settings_tab {
            tab.compact = compact;
        }
        // 외관 쪽 파일 아이콘 테마 목록.
        self.ensure_icon_themes(cx);
        let current = self
            .settings_tab
            .map_or(SettingsCategory::General, |t| t.category);
        let mut nav_items: Vec<AnyElement> = Vec::with_capacity(SettingsCategory::ALL.len() + 2);
        for category in SettingsCategory::ALL {
            if !compact
                && matches!(
                    category,
                    SettingsCategory::MacConnection | SettingsCategory::About
                )
            {
                nav_items.push(
                    div()
                        .h(px(1.0))
                        .my(sizes.px(6.0))
                        .mx(sizes.px(4.0))
                        .bg(colors.border)
                        .into_any_element(),
                );
            }
            let selected = category == current;
            nav_items.push(
                div()
                    .id(SharedString::from(format!(
                        "settings-nav-{}",
                        category.title()
                    )))
                    .flex()
                    .items_center()
                    .h(sizes.px(NAV_ITEM))
                    .px(sizes.px(10.0))
                    .rounded(sizes.px(5.0))
                    .text_size(sizes.px(base::FONT_HEADLINE))
                    .cursor_pointer()
                    .when(selected, |r| r.bg(colors.surface).text_color(colors.fg))
                    .when(!selected, |r| {
                        r.text_color(colors.fg_muted).hover(|s| s.bg(colors.hover))
                    })
                    .on_click(cx.listener(move |view, _, _, cx| view.set_category(category, cx)))
                    .child(tr(category.title()))
                    .into_any_element(),
            );
        }
        let nav = div()
            .id("settings-nav")
            .flex()
            .flex_none()
            .when(compact, |n| {
                n.flex_wrap().w_full().py(sizes.px(8.0)).border_b_1()
            })
            .when(!compact, |n| {
                n.flex_col()
                    .w(sizes.px(NAV_WIDTH))
                    .h_full()
                    .pt(sizes.px(12.0))
                    .border_r_1()
                    .overflow_y_scroll()
            })
            .px(sizes.px(12.0))
            .gap(sizes.px(2.0))
            .bg(colors.sunken())
            .border_color(colors.border)
            .children(nav_items);
        /*
         * 옮겨 온 다섯 분류를 담는 틀
         *
         * 변경 전 정책 - 앱 외관 팔레트의 바탕·글자색·13pt 를 칠한 별도 칸에 옛 메인 창 페이지를 제목 없이 넣었다.
         * 변경 후 정책 - 다른 분류와 같은 머리 제목·좌우 여백·스크롤 칸에 행만 넣는다. 색·크기는 그릴 때마다 지금 테마
         *   (미리 보기 포함)로 만든 `Look` 으로 넘긴다. Logs 만 목록이 따로 스크롤해 바깥 칸은 스크롤하지 않는다.
         * 변경 이유 - 워크스페이스 테마를 골라도 이 분류들만 바탕이 흰색으로 남고 모양이 달랐다.
         * 영향 범위 - Mac Connection·Connection·Trusted Devices·Host & Screen·Logs 의 모양. 저장 키·동작은 그대로.
         */
        let pad = sizes.px(if compact {
            form::CONTENT_PAD_COMPACT
        } else {
            form::CONTENT_PAD
        });
        let look = Look::workspace(colors.clone(), sizes, compact, cx.entity().downgrade());
        let content: AnyElement = if current == SettingsCategory::Logs {
            let page = self
                .host_logs_page
                .get_or_insert_with(|| {
                    cx.new(|cx| crate::logs::LogsPage::new(look.clone(), window, cx))
                })
                .clone();
            page.update(cx, |page, _| page.set_look(look));
            div()
                .id("settings-logs")
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .px(pad)
                .child(form::page_header(tr(current.title()), sizes))
                .child(div().flex().flex_col().flex_1().min_h(px(0.0)).child(page))
                .into_any_element()
        } else {
            let rows = match current {
                SettingsCategory::MacConnection => crate::pages::overview_rows(window, cx, &look),
                SettingsCategory::Connection => crate::pages::connection_rows(cx, &look),
                SettingsCategory::Devices => crate::pages::devices_rows(window, cx, &look),
                SettingsCategory::HostSettings => {
                    let page = self
                        .host_settings_page
                        .get_or_insert_with(|| {
                            cx.new(|cx| {
                                crate::settings_page::SettingsPage::new(look.clone(), window, cx)
                            })
                        })
                        .clone();
                    page.update(cx, |page, _| page.set_look(look));
                    vec![page.into_any_element()]
                }
                SettingsCategory::General => self.general_page(colors, sizes, window, cx),
                SettingsCategory::Appearance => self.appearance_page(colors, sizes, window, cx),
                SettingsCategory::Keyboard => self.keyboard_page(colors, sizes, cx),
                SettingsCategory::QuickTerminal => {
                    self.quick_terminal_page(colors, sizes, window, cx)
                }
                SettingsCategory::QuickMemo => self.quick_memo_page(colors, sizes, cx),
                SettingsCategory::About => self.about_page(colors, sizes, cx),
                SettingsCategory::Logs => Vec::new(),
            };
            let scroll = current.host_scroll();
            div()
                .id(match scroll {
                    Some(index) => ("settings-host-content", index).into(),
                    None => gpui::ElementId::from("settings-content"),
                })
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .px(pad)
                .overflow_y_scroll()
                .when_some(scroll, |d, index| d.track_scroll(&self.host_scrolls[index]))
                .child(form::page_header(tr(current.title()), sizes))
                // 행은 줄어들지 않는다: 스크롤 열(세로 flex)에 행이 넘치면 기본 flex-shrink 로 눌려, 높이 32 를
                // 준 단축키 행이 25pt 로 그려졌다(VM 2026-12-06). 넘치는 만큼은 스크롤한다.
                .children(rows.into_iter().map(|row| div().flex_none().child(row)))
                .into_any_element()
        };
        div()
            .flex()
            .when(compact, |d| d.flex_col())
            .size_full()
            .text_color(colors.fg)
            .child(nav)
            .child(content)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_options_cover_every_interface_size_and_round_trip_their_keys() {
        for size in SIZES {
            assert_eq!(InterfaceSize::from_key(size.key()), Some(size));
            assert!(!size_label(size).is_empty());
        }
        assert_eq!(SettingsCategory::ALL.len(), 11);
        // 좁은 배치: 내용 폭 660 미만(배율 곱).
        assert!(is_compact(420.0, 1.0));
        assert!(!is_compact(660.0, 1.0));
        assert!(is_compact(700.0, 1.12));
    }
}
