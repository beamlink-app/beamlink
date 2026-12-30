//! 모달 피커: 창 위쪽 가운데의 검색 + 목록. 오버레이는 한 번에 하나라 창 안
//! 대화상자([`Dialog`])의 한 종류로 연다 — 바깥 클릭·Escape 닫기를 같이 쓴다.
//!
//! 수치(배율 곱): 폭 480(창폭 − 16 이하), 위 48(창폭이 480 보다 좁으면 16), 최대 높이 360(창 아래 16
//! 남김), 검색 줄 32, 행 32, 섹션 머리 22, 목록 위아래 4, 모서리 8, 바탕은 단색(흐림 없음).
//! 키: ↑/⇧Tab·↓/Tab 이동(양 끝에서 돎), Enter 확인, Escape 닫기. 포인터가 올라간 행이 선택된다.
//!
//! 쓰는 곳: 접힌 사이드바의 빠른 프로젝트 전환, 커맨드 팔레트·워크트리·테마 피커(`palette.rs`).

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyWindowHandle, Context, Entity, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _,
    Window, div, px,
};

use super::dialog::Dialog;
use super::model::picker::{PickerItem, PickerOutcome, PickerRow, PickerState};
use super::model::worktrees::branches;
use super::style::colors::UiColors;
use super::style::metrics::{Sizes, base};
use super::view::{WorkspaceView, glyph};
use crate::l10n::tr;
use crate::text_field::TextField;

const WIDTH: f32 = 480.0;
const TOP: f32 = 48.0;
const NARROW_TOP: f32 = 16.0;
const MAX_HEIGHT: f32 = 360.0;
const EDGE: f32 = 16.0;
const HEADER: f32 = 32.0;
const ROW: f32 = 32.0;
const SECTION: f32 = 22.0;
const LIST_PAD: f32 = 4.0;
const RADIUS: f32 = 8.0;

/// 피커가 무엇을 고르는지.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerPurpose {
    /// 프로젝트로 간다(항목 id = 프로젝트 경로).
    SwitchProject,
    /// 커맨드 팔레트(항목 id = 명령 id).
    Commands,
    /// 지금 프로젝트의 폴더(워크트리·내부 저장소)로 간다(항목 id = 폴더 경로).
    SwitchWorktree,
    /// 테마(항목 id = 테마 이름). 고르는 동안 입혀 보고, 취소하면 `original` 로.
    Theme { dark: bool, original: String },
    /// 탭 없는 세션을 탭으로 연다(항목 id = 터미널 id).
    Sessions,
    /// 빠른 열기(⌘P): `root` 아래 파일(항목 id = 상대 경로). 목록은 백그라운드에서 채운다.
    QuickOpen {
        root: String,
        files: std::rc::Rc<std::cell::RefCell<Vec<String>>>,
    },
    /// 폴더 추가: 앱 안 폴더 탐색기. 고른 폴더는 `group` 에 넣는다.
    AddFolder {
        group: Option<beamlink_protocol::Uuid>,
        browse: std::rc::Rc<std::cell::RefCell<super::folder_picker::Browse>>,
    },
}

pub struct PickerOverlay {
    pub purpose: PickerPurpose,
    pub state: PickerState,
    pub field: Entity<TextField>,
    pub scroll: ScrollHandle,
    /// 확인 뒤 창이 필요한 일(다른 피커·폴더 선택 창)을 이 창에서 한다.
    pub window: AnyWindowHandle,
}

/// 피커 자리: (왼쪽, 위, 폭, 최대 높이), 모두 창 좌표 px.
pub fn placement(window_w: f32, window_h: f32, factor: f32) -> (f32, f32, f32, f32) {
    let width = (WIDTH * factor).min(window_w - EDGE * factor).max(0.0);
    let top = if window_w < WIDTH * factor {
        NARROW_TOP * factor
    } else {
        TOP * factor
    }
    .min((window_h - 8.0 * factor).max(0.0));
    let max_height = (MAX_HEIGHT * factor)
        .min(window_h - top - EDGE * factor)
        .max(0.0);
    ((window_w - width) / 2.0, top, width, max_height)
}

fn short_path(path: &str, home: &str) -> String {
    match path.strip_prefix(home) {
        Some("") => "~".into(),
        Some(rest) if rest.starts_with('/') => format!("~{rest}"),
        _ => path.to_string(),
    }
}

impl WorkspaceView {
    /// 피커를 연다(이미 열린 대화상자·피커는 닫힌다). `select` 가 있으면 그 항목을 처음 선택으로.
    pub(super) fn open_picker_overlay(
        &mut self,
        purpose: PickerPurpose,
        placeholder: String,
        items: Vec<PickerItem>,
        select: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_dialog(cx);
        let field = self.new_field(placeholder, "", window, cx);
        window.focus(&gpui::Focusable::focus_handle(field.read(cx), cx));
        let mut state = PickerState::new(items);
        if let Some(id) = select {
            state.select(id);
        }
        let scroll = ScrollHandle::new();
        if let Some(row) = state.selected_row() {
            scroll.scroll_to_item(row);
        }
        self.dialog = Some(Dialog::Picker(PickerOverlay {
            purpose,
            state,
            field,
            scroll,
            window: window.window_handle(),
        }));
        cx.notify();
    }

    /// 프로젝트 순서: Home, 그다음 사이드바 묶음 순서(섹션 이름 = 그룹 이름). 빠른 전환과 프로젝트
    /// 이동 단축키(⌥⌘[ / ⌥⌘] / ⌃1~9)가 같이 쓴다.
    pub(super) fn project_order(&self) -> Vec<(String, Option<String>)> {
        let ungrouped = tr("Ungrouped");
        let sections = self.sidebar.sections(
            &self.projects,
            &self.home,
            "",
            &|p| branches(self.worktrees.get(p).map_or(&[], Vec::as_slice)),
            &ungrouped,
        );
        let mut entries: Vec<(String, Option<String>)> = self
            .projects
            .projects
            .iter()
            .filter(|p| self.projects.is_home(&p.path, &self.home))
            .map(|p| (p.path.clone(), None))
            .collect();
        for section in &sections {
            for path in &section.members {
                entries.push((path.clone(), Some(section.name.clone())));
            }
        }
        entries
    }

    /// 지금 보이는 폴더가 속한 프로젝트.
    pub(super) fn current_project(&self) -> Option<String> {
        let index = self.folder_index();
        self.arrangement
            .active_scope
            .as_deref()
            .filter(|s| !s.is_empty())
            .and_then(|s| index.owner(s))
            .map(|(_, project)| project.to_string())
    }

    /// 빠른 프로젝트 전환: [`Self::project_order`] 순서. 지금 프로젝트에 체크.
    pub(super) fn open_project_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.current_project();
        let entries = self.project_order();
        let items = entries
            .into_iter()
            .filter_map(|(path, section)| {
                let project = self.projects.get(&path)?;
                Some(PickerItem {
                    detail: Some(short_path(&path, &self.home)),
                    // 폴더 이름과 브랜치로도 찾는다.
                    keywords: std::iter::once(
                        path.rsplit('/').next().unwrap_or_default().to_string(),
                    )
                    .chain(branches(
                        self.worktrees.get(&path).map_or(&[], Vec::as_slice),
                    ))
                    .collect(),
                    section,
                    checked: current.as_deref() == Some(path.as_str()),
                    ..PickerItem::new(path.clone(), project.name.clone())
                })
            })
            .collect();
        self.open_picker_overlay(
            PickerPurpose::SwitchProject,
            tr("Switch to Project…"),
            items,
            None,
            window,
            cx,
        );
    }

    /// 피커 결과를 적용한다(대화상자는 이미 닫힘).
    pub(super) fn apply_picker(
        &mut self,
        purpose: PickerPurpose,
        outcome: PickerOutcome,
        window: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        match (purpose, outcome) {
            (PickerPurpose::SwitchProject, PickerOutcome::Confirmed(path)) => {
                self.switch_to_project(&path, cx);
            }
            (
                PickerPurpose::SwitchProject | PickerPurpose::Sessions,
                PickerOutcome::Submitted(_),
            ) => {}
            (PickerPurpose::Sessions, PickerOutcome::Confirmed(terminal)) => {
                self.open_session_tab(&terminal, cx);
            }
            (PickerPurpose::QuickOpen { root, .. }, PickerOutcome::Confirmed(rel)) => {
                self.open_file(format!("{}/{rel}", root.trim_end_matches('/')), cx);
            }
            (PickerPurpose::QuickOpen { .. }, PickerOutcome::Submitted(_)) => {}
            (PickerPurpose::AddFolder { group, browse }, outcome) => {
                let browse = browse.borrow().clone();
                self.apply_folder_picker(&browse, group, outcome, window, cx);
            }
            (purpose, outcome) => self.apply_palette_picker(purpose, outcome, window, cx),
        }
    }

    /// 검색어가 바뀌었다.
    pub(super) fn picker_query_changed(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::Picker(picker)) = &mut self.dialog else {
            return;
        };
        let query = picker.field.read(cx).text().to_string();
        if let PickerPurpose::QuickOpen { files, .. } = &picker.purpose {
            let items = super::quick_open::ranked_items(&query, &files.borrow());
            picker.state.set_ranked(&query, items);
        } else if let PickerPurpose::AddFolder { browse, .. } = &picker.purpose {
            // 폴더 탐색기는 경로 입력·거르기를 스스로 한다(제목 글자 거르기를 하지 않는다).
            let browse = browse.clone();
            let items = self.folder_picker_query(&browse, &query);
            let Some(Dialog::Picker(picker)) = &mut self.dialog else {
                return;
            };
            picker.state.set_ranked(&query, items);
        } else {
            picker.state.set_query(&query);
        }
        let Some(Dialog::Picker(picker)) = &mut self.dialog else {
            return;
        };
        if let Some(row) = picker.state.selected_row() {
            picker.scroll.scroll_to_item(row);
        }
        // 테마 피커면 다음 그리기가 새 하이라이트를 입혀 본다([`WorkspaceView::theme_preview`]).
        cx.notify();
    }

    /// ↑↓·Tab. 처리했으면 true.
    pub(super) fn picker_key(&mut self, key: &gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        // 폴더 탐색기: ⌘Enter·Tab·⌘↑ 는 탐색기가 먼저 받는다.
        if let Some(Dialog::Picker(PickerOverlay {
            purpose: PickerPurpose::AddFolder { group, browse },
            state,
            window,
            ..
        })) = &self.dialog
        {
            let (group, browse, window) = (*group, browse.borrow().clone(), *window);
            let selected = state.selected_id().map(str::to_string);
            if self.folder_picker_key(key, selected, &browse, group, window, cx) {
                return true;
            }
        }
        let Some(Dialog::Picker(picker)) = &mut self.dialog else {
            return false;
        };
        let step = match key.key.as_str() {
            "down" => 1,
            "up" => -1,
            "tab" if key.modifiers.shift => -1,
            "tab" => 1,
            _ => return false,
        };
        picker.state.move_selection(step);
        if let Some(row) = picker.state.selected_row() {
            picker.scroll.scroll_to_item(row);
        }
        cx.notify();
        true
    }

    fn picker_hover(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(Dialog::Picker(picker)) = &mut self.dialog
            && picker.state.hover(id)
        {
            cx.notify();
        }
    }

    /// 피커 카드(바탕·자리는 대화상자 층이 잡는다).
    pub(super) fn picker_card(
        &self,
        picker: &PickerOverlay,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let viewport = window.viewport_size();
        let (_, _, width, max_height) = placement(
            f32::from(viewport.width),
            f32::from(viewport.height),
            sizes.factor(),
        );
        let state = &picker.state;
        let selected = state.selected_id();
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(sizes.px(6.0))
            .h(sizes.px(HEADER))
            .px(sizes.px(8.0))
            .border_b_1()
            .border_color(colors.border)
            .text_size(sizes.px(base::FONT_BODY))
            .child(glyph(
                "magnifyingglass",
                f32::from(sizes.px(12.0)),
                colors.fg_muted,
                window,
            ))
            .child(div().flex_1().min_w(px(0.0)).child(picker.field.clone()));
        let rows = state.rows().iter().enumerate().map(|(n, row)| match row {
            PickerRow::Section(name) => div()
                .id(SharedString::from(format!("picker-section-{n}")))
                .flex()
                .flex_none()
                .items_end()
                .h(sizes.px(SECTION))
                .px(sizes.px(12.0))
                .pb(sizes.px(3.0))
                .text_size(sizes.px(base::FONT_CAPTION))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(colors.fg_dim)
                .child(name.clone())
                .into_any_element(),
            PickerRow::Item(i) => {
                let item = &state.items()[*i];
                let id = item.id.clone();
                let hover_id = id.clone();
                let click_id = id.clone();
                let active = selected == Some(id.as_str());
                div()
                    .id(SharedString::from(format!("picker-row-{n}")))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(sizes.px(6.0))
                    .h(sizes.px(ROW))
                    .mx(sizes.px(LIST_PAD))
                    .px(sizes.px(8.0))
                    .rounded(sizes.px(4.0))
                    .text_size(sizes.px(base::FONT_BODY))
                    .when(active, |r| r.bg(colors.accent_soft))
                    .when(item.disabled, |r| r.opacity(0.5))
                    .when(!item.disabled, |r| {
                        r.cursor_pointer()
                            .on_mouse_move(cx.listener(
                                move |view, _: &gpui::MouseMoveEvent, _, cx| {
                                    view.picker_hover(&hover_id, cx);
                                },
                            ))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.picker_hover(&click_id, cx);
                                view.confirm_dialog(cx);
                            }))
                    })
                    .child(div().w(sizes.px(12.0)).flex_none().when(item.checked, |d| {
                        d.child(glyph(
                            "checkmark",
                            f32::from(sizes.px(10.0)),
                            colors.accent,
                            window,
                        ))
                    }))
                    .child(
                        div()
                            .flex_none()
                            .max_w(relative_half())
                            .truncate()
                            .child(item.title.clone()),
                    )
                    .children(item.badge.clone().map(|b| {
                        div()
                            .flex_none()
                            .px(sizes.spacing(2))
                            .rounded(sizes.px(base::RADIUS_SM))
                            .bg(colors.surface)
                            .text_size(sizes.px(base::FONT_CAPTION))
                            .text_color(colors.fg_muted)
                            .child(b)
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(sizes.px(base::FONT_FOOTNOTE))
                            .text_color(colors.fg_dim)
                            .children(item.detail.clone()),
                    )
                    .into_any_element()
            }
        });
        let body = if state.is_empty() {
            div()
                .flex()
                .items_center()
                .justify_center()
                .h(sizes.px(48.0))
                .text_size(sizes.px(base::FONT_BODY))
                .text_color(colors.fg_dim)
                .child(tr("No matches"))
                .into_any_element()
        } else {
            div()
                .id("picker-list")
                .flex()
                .flex_col()
                .min_h(px(0.0))
                .py(sizes.px(LIST_PAD))
                .overflow_y_scroll()
                .track_scroll(&picker.scroll)
                .children(rows)
                .into_any_element()
        };
        div()
            .flex()
            .flex_col()
            .w(px(width))
            .max_h(px(max_height))
            .overflow_hidden()
            .rounded(sizes.px(RADIUS))
            .child(header)
            .child(body)
    }
}

/// 제목은 줄의 절반까지만(나머지는 흐린 경로).
fn relative_half() -> gpui::DefiniteLength {
    gpui::relative(0.5)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placement_follows_the_window() {
        // 넉넉한 창: 폭 480, 위 48, 최대 360, 가운데.
        assert_eq!(placement(1000.0, 800.0, 1.0), (260.0, 48.0, 480.0, 360.0));
        // 좁은 창: 폭은 창 − 16, 위 16.
        assert_eq!(placement(400.0, 800.0, 1.0), (8.0, 16.0, 384.0, 360.0));
        // 낮은 창: 최대 높이 = 창 − 위 − 16.
        assert_eq!(placement(1000.0, 300.0, 1.0).3, 236.0);
        // 배율 1.24.
        let (_, top, width, _) = placement(2000.0, 1200.0, 1.24);
        assert!((top - 59.52).abs() < 1e-3 && (width - 595.2).abs() < 1e-3);
    }

    #[test]
    fn paths_under_home_are_shortened() {
        assert_eq!(short_path("/Users/me", "/Users/me"), "~");
        assert_eq!(short_path("/Users/me/code/app", "/Users/me"), "~/code/app");
        assert_eq!(short_path("/Users/meow", "/Users/me"), "/Users/meow");
        assert_eq!(short_path("/tmp/x", "/Users/me"), "/tmp/x");
    }
}
