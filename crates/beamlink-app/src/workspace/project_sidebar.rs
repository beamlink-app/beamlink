//! 워크스페이스 사이드바.
//!
//! 펼침: 위(제목 막대 자리) → 헤더(검색·폴더 추가·정렬 메뉴) → Home → 묶음(그룹·미분류) → 아래 설정
//! 단추. 묶음 머리줄 = 접기 토글·개수·메뉴, 프로젝트 행 = 탭 목록 펼침 토글(전환은 탭 행), hover `+` 는
//! 그 프로젝트에 새 탭. 프로젝트를 끌어 다른 행에 놓으면 그 앞(같은 묶음), 머리줄에 놓으면 그 묶음 끝.
//! 접힘(44): 아이콘 열, 누르면 그 프로젝트로 전환. 오른쪽 가장자리를 끌면 폭 180~480(저장).
//!
//! W4: 폴더 추가 뒤 그 안 저장소 스캔 제안, 프로젝트 메뉴(새 탭·그룹 이동·
//! 저장소 다시 읽기·이름·색·아이콘·Finder·경로 복사·제거 확인), 그룹 메뉴(폴더 추가·이름 변경·접기·
//! 삭제 확인), 헤더 새 그룹, 탭 행 메뉴(이름·고정·다른 탭 닫기·닫기), 스캔한 저장소의 계층 행.
//! 관리 항목(이슈·배포·브랜치 청소·노트)과 Open in… 는 내장 기능 쪽이 채운다.

use std::path::PathBuf;

use beamlink_protocol::Uuid;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AnyView, App, AppContext as _, Context, Entity, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, canvas, div, px,
};

use super::agents_section::{activity_color, blinking};
use super::context_menu::MenuBuilder;
use super::dialog::PromptPurpose;
use super::model::agents::AgentGroup;
use super::model::projects::Project;
use super::model::scan::{self, RepoKind};
use super::model::sidebar::{
    Bucket, PALETTE, ProjectOrder, Row, Section, folder_key, project_key, worktree_key,
};
use super::model::state::Tab;
use super::model::worktrees::{
    Folder, FolderIndex, FolderKind, branches, preferred_folder, project_folders, scan_folders,
    shown_folder, shows_folder_rows,
};
use super::settings::SIDEBAR_WIDTH_KEY;
use super::style::colors::UiColors;
use super::style::metrics::{Sizes, base};
use super::tab_strip::tab_title;
use super::view::{WorkspaceRequest, WorkspaceView, glyph};
use crate::l10n::{tr, trf};
use crate::text_field::{TextField, TextFieldEvent};

/// 접힌 아이콘 열의 칸 크기.
const RAIL_ITEM: f32 = 34.0;
/*
 * 사이드바 들여쓰기·간격 ("들여쓰기 좁게, 펼치기 아이콘과 아이콘 사이 좁힘")
 *
 * 변경 전 정책 - 탭 목록 26, 워크트리 아래 탭 12, 펼치기 표시와 프로젝트·폴더 아이콘 사이는 행 간격(7) 그대로.
 * 변경 후 정책 - 탭 목록 18, 워크트리 아래 탭 8, 펼치기 표시와 아이콘 사이 2.
 * 변경 이유 - 깊이가 깊어지면 이름이 너무 일찍 잘렸고, 펼치기 표시가 아이콘과 떨어져 보였다.
 * 영향 범위 - 펼친 사이드바의 왼쪽 여백과 아이콘 배치만. 동작은 그대로.
 */
/// 들여쓴 탭 목록의 왼쪽 여백.
const TAB_INDENT: f32 = 18.0;
/// 워크트리 행 아래 탭 목록의 왼쪽 여백(이미 워크트리 블록만큼 들어가 있다).
const WORKTREE_TAB_INDENT: f32 = 8.0;
/// 펼치기 표시와 그 옆 프로젝트·폴더 아이콘 사이.
pub(super) const CHEVRON_ICON_GAP: f32 = 2.0;

/*
 * 폴더 종류 태그 색 (2026-12-15)
 *
 * 변경 전 정책 - primary·folder·repo·submodule·worktree 태그가 모두 같은 회색(surface 바탕, 흐린 글자)이었다.
 * 변경 후 정책 - 종류마다 테마 색을 쓴다: primary 강조색, worktree 초록(diff_added), repo·submodule 주황(warning),
 *   folder 청록(diff_hunk). 글자는 그 색, 바탕은 같은 색 16%.
 * 변경 이유 - 태그 종류를 한눈에 가리기 위해서다.
 * 영향 범위 - 사이드바 워크트리 행과 프로젝트 행의 종류 태그 색만.
 */
fn kind_tag_color(kind: &str, colors: &UiColors) -> gpui::Hsla {
    match kind {
        "primary" => colors.accent,
        "worktree" => colors.diff_added,
        "repo" | "submodule" => colors.warning,
        "folder" => colors.diff_hunk,
        _ => colors.fg_muted,
    }
}

fn kind_tag(kind: &'static str, colors: &UiColors, sizes: Sizes) -> gpui::Div {
    let color = kind_tag_color(kind, colors);
    div()
        .flex_none()
        .px(sizes.spacing(2))
        .rounded(sizes.px(base::RADIUS_SM))
        .bg(color.opacity(0.16))
        .text_size(sizes.px(base::FONT_CAPTION))
        .text_color(color)
        .child(kind)
}
/// 프로젝트 행과 하위 목록, 하위 행 사이의 세로 간격 — 선택 배경이 이웃 행과 붙지 않게.
const ROW_GAP: f32 = 2.0;

/// 끌고 있는 프로젝트(놓을 곳이 받는 값).
#[derive(Debug, Clone)]
pub struct DraggedProject {
    pub path: String,
    pub name: String,
    /// 원격 머신 프로젝트면 그 머신 id(None = 이 Mac). 다른 머신의 묶음에는 놓을 수 없다.
    pub machine: Option<String>,
}

/// 놓을 곳(그 머신 — None = 이 Mac)이 이 끌기를 받는가.
pub(super) fn accepts_drop(dragged: &dyn std::any::Any, target: Option<&str>) -> bool {
    dragged
        .downcast_ref::<DraggedProject>()
        .is_some_and(|d| super::machine_hub::drop_allowed(d.machine.as_deref(), target))
}

/// 끄는 동안 포인터를 따라다니는 이름표.
pub struct DragGhost {
    name: String,
    colors: UiColors,
}

impl DragGhost {
    /// 다른 목록(파일 패널 끌기)에서도 같은 이름표를 쓴다.
    pub fn new(name: String, colors: UiColors) -> Self {
        Self { name, colors }
    }
}

impl Render for DragGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(6.0))
            .bg(self.colors.raised())
            .border_1()
            .border_color(self.colors.border)
            .text_size(px(12.0))
            .text_color(self.colors.fg)
            .child(self.name.clone())
    }
}

/// 사이드바 폭 끌기: 포인터 x(창 좌표) → 기준 폭(배율 1), 180~480.
pub fn resized_width(pointer_x: f32, factor: f32) -> f32 {
    super::settings::clamp_sidebar_width(pointer_x / factor.max(0.01))
}

/// 활성 행 보이기의 새 스크롤 오프셋 y. 행이 목록 안에 다 보이면 None. 위로 넘치거나 목록보다
/// 크면 위 끝을, 아래로 넘치면 아래 끝을 맞춘다. 오프셋은 gpui 처럼 내려갈수록 음수다(창 좌표).
pub fn reveal_offset(
    row_top: f32,
    row_bottom: f32,
    area_top: f32,
    area_bottom: f32,
    offset_y: f32,
) -> Option<f32> {
    let taller = row_bottom - row_top > area_bottom - area_top;
    if taller {
        // 큰 행은 위 끝만 본다(아래 끝을 맞추면 머리가 가려진다).
        (row_top != area_top).then_some(offset_y + (area_top - row_top))
    } else if row_top < area_top {
        Some(offset_y + (area_top - row_top))
    } else if row_bottom > area_bottom {
        Some(offset_y - (row_bottom - area_bottom))
    } else {
        None
    }
}

pub(super) fn is_under(path: &str, root: &str) -> bool {
    path == root || path.starts_with(&format!("{root}/"))
}

/// "Start Agent" 하위 메뉴: PATH(+보조 경로)에 있는 프리셋만 보이고,
/// 고르면 그 폴더에서 `command` 로 새 세션(라벨 = 프리셋 이름)을 연다. 하나도 없으면 메뉴를 넣지 않는다.
fn add_agent_menu(menu: &mut MenuBuilder, folder: String) {
    let presets = beamlink_git::agents::available_now();
    if presets.is_empty() {
        return;
    }
    menu.submenu(tr("Start Agent"), move |sub| {
        for preset in presets {
            let folder = folder.clone();
            sub.item(preset.title, move |view, _, cx| {
                view.set_active_folder(Some(folder.clone()), cx);
                view.send_create(
                    Some(folder.clone()),
                    Some(folder.clone()),
                    super::session_requests::Placement::End,
                    Some(preset.title.to_string()),
                    Some(preset.command.to_string()),
                    None,
                    cx,
                );
            });
        }
    });
}

/// 행 툴팁: 줄마다 한 줄(이름·경로 등). gpui 내장 지연(500ms)으로 뜬다.
struct TextTip {
    lines: Vec<String>,
    colors: UiColors,
}

impl Render for TextTip {
    /*
     * 메뉴를 덮는 툴팁
     *
     * 변경 전 정책 - 툴팁은 포인터가 그 단추·행을 벗어날 때까지 떠 있었다. 우클릭 메뉴는 포인터 자리에서 열리므로 툴팁이
     *   메뉴의 첫 항목들을 가렸다.
     * 변경 후 정책 - 컨텍스트 메뉴가 열려 있는 동안에는 아무것도 그리지 않는다.
     * 변경 이유 - 우클릭한 사용자가 봐야 하는 것은 메뉴다(노트 단추에서 "퀵 메모…"가 보이지 않았다).
     * 영향 범위 - 워크스페이스의 모든 툴팁(`text_tip`).
     */
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        if super::context_menu::any_open() {
            return div();
        }
        div()
            .px(px(8.0))
            .py(px(4.0))
            .max_w(px(420.0))
            .rounded(px(6.0))
            .bg(self.colors.raised())
            .border_1()
            .border_color(self.colors.border)
            .text_size(px(12.0))
            .text_color(self.colors.fg)
            .children(self.lines.iter().enumerate().map(|(i, line)| {
                div()
                    .when(i > 0, |d| d.text_color(self.colors.fg_muted))
                    .child(line.clone())
            }))
            // 웹 표면(git 패널·에디터) 위에 뜨면 그 자리만 웹뷰를 뚫어 툴팁이 보이게.
            .child(crate::ext::host::cutout())
    }
}

/// 잘린 글자 툴팁: 행의 이름 전체와 경로. 단추의 "이름 (키)" 힌트도 이것으로.
pub(super) fn text_tip(
    lines: Vec<String>,
    colors: &UiColors,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static + use<> {
    let colors = colors.clone();
    move |_, cx| {
        let lines = lines.clone();
        let colors = colors.clone();
        cx.new(|_| TextTip { lines, colors }).into()
    }
}

/// 스캔한 저장소의 들여쓰기 한 단계.
const NEST_INDENT: f32 = 6.0;
/// 팔레트 순서의 색 이름. 회색은 틴트하지 않는다(기본 아이콘 색).
pub(crate) const COLOR_NAMES: [&str; 8] = [
    "Red", "Orange", "Yellow", "Green", "Blue", "Purple", "Pink", "Gray",
];
const NO_TINT: &str = "#808080";

/// 사용자 아이콘 이름을 기호 캐시 키(`&'static str`)로. 서로 다른 이름마다 한 번만 고정한다.
pub(super) fn interned(name: &str) -> &'static str {
    thread_local! {
        static NAMES: std::cell::RefCell<std::collections::HashSet<&'static str>> =
            std::cell::RefCell::new(std::collections::HashSet::new());
    }
    NAMES.with(|names| {
        let mut names = names.borrow_mut();
        if let Some(hit) = names.get(name) {
            return *hit;
        }
        let leaked: &'static str = Box::leak(name.to_owned().into_boxed_str());
        names.insert(leaked);
        leaked
    })
}

/// 프로젝트 색(팔레트 값)을 아이콘 틴트로. 회색·모르는 값은 None(기본 색).
fn tint(color: Option<&String>) -> Option<Hsla> {
    let color = color?;
    if color.eq_ignore_ascii_case(NO_TINT) {
        return None;
    }
    super::style::scheme::hex_color(color).map(Hsla::from)
}

impl WorkspaceView {
    /// 검색 입력(처음 그릴 때 만든다 — 창이 있어야 한다).
    fn search_field(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<TextField> {
        if let Some(field) = &self.search {
            return field.clone();
        }
        let field = cx.new(|cx| TextField::new(tr("Search Projects"), window, cx));
        cx.subscribe(&field, |_, _, event: &TextFieldEvent, cx| {
            if *event == TextFieldEvent::Changed {
                cx.notify();
            }
        })
        .detach();
        self.search = Some(field.clone());
        field
    }

    fn query(&self, cx: &Context<Self>) -> String {
        self.search
            .as_ref()
            .map(|f| f.read(cx).text().to_string())
            .unwrap_or_default()
    }

    /// 프로젝트 + 워크트리 폴더 색인(그릴 때마다 만든다 — 프로젝트 수만큼이라 가볍다).
    pub(super) fn folder_index(&self) -> FolderIndex {
        FolderIndex::new(&self.projects, &self.worktrees)
    }

    /// 지금 보이는 폴더("" = 기타 → None).
    fn active_folder(&self) -> Option<&str> {
        self.arrangement
            .active_scope
            .as_deref()
            .filter(|s| !s.is_empty())
    }

    /*
     * SSH 탭을 보는 동안 폴더 행 강조 끄기 ("ssh 탭이 열리면 사이드바에서 로컬 홈 폴더가 선택된다")
     *
     * 변경 전 정책 - 폴더·프로젝트 행 강조는 보이는 폴더(active_scope)만 봤다. ssh 탭은 홈 범위에 만들어지므로
     *   그 탭을 보면 홈 행이 선택된 것처럼 보였다.
     * 변경 후 정책 - 보이는 탭이 Connection 의 ssh 탭이면 폴더·프로젝트 행을 강조하지 않는다(그 탭은 Connection
     *   줄 아래에서 강조된다). 탭을 만드는 범위·클릭 동작은 그대로.
     * 변경 이유 - 원격 접속 탭인데 로컬 홈이 선택된 것처럼 보였다.
     * 영향 범위 - 사이드바 강조 표시만.
     */
    fn showing_connection_tab(&self) -> bool {
        self.arrangement
            .selected(self.active_folder())
            .is_some_and(|tab| self.is_connection_tab(tab))
    }

    /// 지금 보이는 폴더가 이 프로젝트(또는 그 워크트리) 것인지.
    fn is_current(&self, project: &str, index: &FolderIndex) -> bool {
        self.active_folder()
            .and_then(|scope| index.owner(scope))
            .is_some_and(|(_, owner)| owner == project)
    }

    fn is_open(&self, project: &str, index: &FolderIndex) -> bool {
        self.sidebar
            .expanded
            .get(&project_key(project))
            .copied()
            .unwrap_or_else(|| self.is_current(project, index))
    }

    pub(super) fn worktrees_of(&self, project: &str) -> &[Folder] {
        self.worktrees.get(project).map_or(&[], Vec::as_slice)
    }

    /*
     * 보이는 폴더 바꾸기 (Swift WorkspaceStore.activeRoot didSet)
     *
     * 변경 전 정책 - 사이드바가 active_scope 를 곳곳에서 직접 바꿨고, 프로젝트별 마지막 폴더
     *   (recent_scopes)는 읽기만 해서 늘 프로젝트 폴더로 돌아갔다.
     * 변경 후 정책 - 한 곳에서 바꾼다: 그 폴더의 프로젝트가 있으면 recent_scopes 에 기록하고, 워크트리를
     *   보면 그 프로젝트 행을 편다. None = 기타(""). 최근 활동 정렬 기록과 활성 행 보이기도 여기서.
     * 변경 이유 - 기존 앱과 같은 "프로젝트를 고르면 마지막에 본 폴더로" 동작.
     * 영향 범위 - 사이드바의 프로젝트·워크트리·탭·기타 세션 행과 아이콘 열 클릭.
     */
    pub(super) fn set_active_folder(&mut self, folder: Option<String>, cx: &mut Context<Self>) {
        // 폴더(프로젝트·워크트리·기타)로 가면 설정 탭은 뒤로 물러난다.
        self.deactivate_settings(cx);
        let index = self.folder_index();
        if let Some(folder) = folder.as_deref()
            && let Some((_, project)) = index.owner(folder)
        {
            let project = project.to_string();
            self.arrangement
                .recent_scopes
                .get_or_insert_with(Default::default)
                .insert(project.clone(), folder.to_string());
            if folder != project {
                self.sidebar.expanded.insert(project_key(&project), true);
            }
            self.sidebar.touch(&project);
            self.save_sidebar();
        }
        self.arrangement.active_scope = Some(folder.unwrap_or_default());
        self.reveal_active.set(true);
        cx.notify();
    }

    /// 그 프로젝트로 간다: 지난번에 본 폴더(아직 있으면), 없으면 프로젝트 폴더.
    pub(super) fn switch_to_project(&mut self, path: &str, cx: &mut Context<Self>) {
        let folder = preferred_folder(
            path,
            self.worktrees_of(path),
            self.arrangement.recent_scopes.as_ref(),
        );
        self.set_active_folder(Some(folder), cx);
    }

    /// 탭 행: 그 탭의 폴더로 가서 그 탭을 고른다(다른 프로젝트면 먼저 전환).
    pub(super) fn select_tab_from_sidebar(&mut self, tab: Uuid, cx: &mut Context<Self>) {
        let Some(scope) = self
            .arrangement
            .tabs
            .iter()
            .find(|t| t.id == tab)
            .map(|t| t.scope.clone())
        else {
            return;
        };
        self.arrangement.select(tab, scope.as_deref());
        self.set_active_folder(scope, cx);
    }

    fn toggle_project(&mut self, path: &str, cx: &mut Context<Self>) {
        let open = !self.is_open(path, &self.folder_index());
        self.sidebar.expanded.insert(project_key(path), open);
        self.save_sidebar();
        cx.notify();
    }

    /// 워크트리 행: 탭을 보이는 행이고 (지금 그 폴더거나 다른 프로젝트를 보는 중)이면 펼침 토글,
    /// 아니면 그 폴더로 간다. "폴더 없음"은 누를 수 없다.
    fn click_worktree(&mut self, project: &str, folder: &str, cx: &mut Context<Self>) {
        let index = self.folder_index();
        let active = self
            .active_folder()
            .and_then(|a| index.owner(a))
            .map(|(f, _)| f.to_string());
        let shown = shown_folder(
            project,
            self.worktrees_of(project),
            active.as_deref(),
            self.arrangement
                .recent_scopes
                .as_ref()
                .and_then(|r| r.get(project))
                .map(String::as_str),
        );
        let here = active.as_deref() == Some(folder);
        if shown == folder && (here || !self.is_current(project, &index)) {
            let key = worktree_key(folder);
            let open = self.sidebar.expanded.get(&key).copied().unwrap_or(true);
            self.sidebar.expanded.insert(key, !open);
            self.save_sidebar();
            cx.notify();
        } else {
            self.set_active_folder(Some(folder.to_string()), cx);
        }
    }

    /// 프로젝트 폴더 구성을 아직 읽지 않은 프로젝트를 백그라운드에서 읽는다. 창을 열 때와
    /// 프로젝트를 더한 뒤 한 번씩.
    pub(super) fn load_missing_worktrees(&mut self, cx: &mut Context<Self>) {
        let missing: Vec<String> = self
            .projects
            .projects
            .iter()
            .map(|p| p.path.clone())
            .filter(|p| !self.worktrees.contains_key(p) && !self.worktrees_loading.contains(p))
            .collect();
        if missing.is_empty() {
            return;
        }
        self.worktrees_loading.extend(missing.iter().cloned());
        let home = self.home.clone();
        cx.spawn(async move |view, cx| {
            let scanned: Vec<(String, Vec<Folder>)> = cx
                .background_executor()
                .spawn(async move {
                    missing
                        .into_iter()
                        .map(|p| {
                            let folders = scan_folders(&p, &home);
                            (p, folders)
                        })
                        .collect()
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                for (path, folders) in scanned {
                    view.worktrees_loading.remove(&path);
                    view.worktrees.insert(path, folders);
                }
                view.share_with_hub();
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_bucket(&mut self, bucket: Bucket, cx: &mut Context<Self>) {
        self.sidebar.toggle_collapsed(&bucket.collapse_key());
        self.save_sidebar();
        cx.notify();
    }

    fn drop_project(
        &mut self,
        dragged: &DraggedProject,
        to: Bucket,
        before: Option<String>,
        cx: &mut Context<Self>,
    ) {
        // 다른 머신의 프로젝트는 이 Mac 묶음에 놓지 않는다(원격 머신 5단계).
        if dragged.machine.is_some() {
            return;
        }
        let anchor = before.as_deref().map(|a| (a, false));
        self.sidebar
            .move_project(&dragged.path, to, anchor, &mut self.projects, &self.home);
        self.save_sidebar();
        if anchor.is_some() {
            self.save_projects();
        }
        cx.notify();
    }

    fn set_order(&mut self, order: ProjectOrder, cx: &mut Context<Self>) {
        self.sidebar.order = order;
        self.save_sidebar();
        cx.notify();
    }

    /// "폴더 추가": 앱 안 폴더 탐색기를 연다([`super::folder_picker`]).
    /// 고른 폴더는 `group` 에 넣는다.
    pub(super) fn add_folders(
        &mut self,
        group: Option<Uuid>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_folder_picker(None, group, window, cx);
    }

    /// 시스템 폴더 선택 창(여러 개) — 탐색기의 "Finder 에서 고르기…". `_from` 은 탐색기에서 보던 폴더(시작
    /// 폴더는 gpui 선택 창이 정하지 못해 쓰지 않는다).
    pub(super) fn add_folders_with_finder(
        &mut self,
        _from: String,
        group: Option<Uuid>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: true,
            prompt: Some(tr("Add").into()),
        });
        cx.spawn_in(window, async move |view, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let _ = view.update_in(cx, |view, window, cx| {
                view.add_folder_paths(paths, group, window, cx);
            });
        })
        .detach();
    }

    /// 고른 폴더들 → 저장소 루트로 올려 추가하고, `group` 이 있으면 그 그룹에 넣는다.
    /// 그 다음, 처음으로 안에 다른 저장소가 있는 폴더의 저장소들을 추가 대화상자로 제안한다.
    pub(super) fn add_folder_paths(
        &mut self,
        paths: Vec<PathBuf>,
        group: Option<Uuid>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |view, cx| {
            let roots: Vec<PathBuf> = cx
                .background_executor()
                .spawn(async move {
                    paths
                        .into_iter()
                        .map(|p| repository_root(&p).unwrap_or(p))
                        .collect()
                })
                .await;
            let Ok(added) = view.update(cx, |view, cx| {
                let mut added = Vec::new();
                for root in roots {
                    let now = super::model::projects::now_reference_seconds();
                    let project = view
                        .projects
                        .add(&root.display().to_string(), &view.home, now);
                    if let Some(group) = group {
                        view.sidebar.move_project(
                            &project.path,
                            Bucket::Group(group),
                            None,
                            &mut view.projects,
                            &view.home,
                        );
                    }
                    view.repos_refresh(&project.path);
                    added.push(project.path);
                }
                view.save_projects();
                view.save_sidebar();
                if let Some(path) = added.last() {
                    view.switch_to_project(path, cx);
                }
                cx.notify();
                added
            }) else {
                return;
            };
            let offer = cx
                .background_executor()
                .spawn(async move {
                    added.into_iter().find_map(|root| {
                        let found = scan::find_repositories(
                            std::path::Path::new(&root),
                            &scan::git_ignores,
                        );
                        // 고른 폴더 자신은 이미 프로젝트다 — 그 안의 것이 있을 때만 제안한다.
                        found
                            .iter()
                            .any(|f| f.path != root)
                            .then_some((root, found))
                    })
                })
                .await;
            if let Some((root, found)) = offer {
                let bucket = group.map_or(Bucket::Ungrouped, Bucket::Group);
                let _ = view.update_in(cx, |view, window, cx| {
                    view.open_add_repos(root, found, bucket, window, cx);
                });
            }
        })
        .detach();
    }

    /// "저장소 다시 읽기": 그 프로젝트 폴더만 다시 찾아, 목록에 없는 것을 같은 묶음으로 제안한다.
    fn rescan_project(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let bucket = self
            .sidebar
            .group_of(&path)
            .map_or(Bucket::Ungrouped, Bucket::Group);
        cx.spawn_in(window, async move |view, cx| {
            let root = path.clone();
            let found = cx
                .background_executor()
                .spawn(async move {
                    scan::find_repositories(std::path::Path::new(&root), &scan::git_ignores)
                })
                .await;
            let _ = view.update_in(cx, |view, window, cx| {
                if found.iter().all(|f| view.projects.get(&f.path).is_some()) {
                    crate::alerts::no_new_repositories(&path).show(window, |_| {});
                } else {
                    view.open_add_repos(path, found, bucket, window, cx);
                }
            });
        })
        .detach();
    }

    /// 목록에서 뺄지 확인한 뒤 뺀다.
    fn confirm_remove_project(&self, path: String, window: &Window, cx: &mut Context<Self>) {
        let name = self
            .projects
            .get(&path)
            .map_or_else(|| path.clone(), |p| p.name.clone());
        let app = cx.to_async();
        let view = cx.entity().downgrade();
        crate::alerts::remove_project(&name).show(window, move |choice| {
            if choice == 0 {
                let _ = view.update(&mut app.clone(), |view, cx| view.remove_project(&path, cx));
            }
        });
    }

    /// 그룹을 지울지 확인한 뒤 지운다. 안의 프로젝트는 미분류로 빠진다.
    fn confirm_delete_group(&self, id: Uuid, window: &Window, cx: &mut Context<Self>) {
        let Some(group) = self.sidebar.groups.iter().find(|g| g.id == id) else {
            return;
        };
        let alert = crate::alerts::delete_group(&group.name, group.members.len());
        let app = cx.to_async();
        let view = cx.entity().downgrade();
        alert.show(window, move |choice| {
            if choice == 0 {
                let _ = view.update(&mut app.clone(), |view, cx| {
                    view.sidebar.delete_group(id);
                    view.save_sidebar();
                    cx.notify();
                });
            }
        });
    }

    pub(super) fn repos_refresh(&mut self, path: &str) {
        if std::path::Path::new(path).join(".git").exists() {
            self.repos.insert(path.to_string());
        } else {
            self.repos.remove(path);
        }
    }

    /// 폰이 더해 달라고 한 프로젝트: 로컬 추가와 같은 규칙이되 창이 보는 폴더는 그대로 둔다(현행은
    /// 로컬 추가와 같은 경로라 폰에서 누른 것이 Mac 화면을 옮겼다 — 외부 계약이 아니라 재현하지 않는다).
    pub(super) fn add_project_from_phone(&mut self, path: &str, cx: &mut Context<Self>) {
        let root = repository_root(std::path::Path::new(path))
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| path.to_string());
        let before = self.projects.projects.len();
        let now = super::model::projects::now_reference_seconds();
        let project = self.projects.add(&root, &self.home, now);
        if self.projects.projects.len() != before {
            self.repos_refresh(&project.path);
            self.save_projects();
            self.load_missing_worktrees(cx);
            cx.notify();
        }
    }

    pub(super) fn remove_project(&mut self, path: &str, cx: &mut Context<Self>) {
        if !forget_project(
            path,
            &self.home,
            &mut self.projects,
            &mut self.sidebar,
            &mut self.arrangement,
            &mut self.worktrees,
        ) {
            return;
        }
        self.save_projects();
        self.save_sidebar();
        // 창이 안 보이면 다음 그리기가 없으므로 탭 소속도 지금 쓴다.
        self.persist_layout();
        cx.notify();
    }

    /// ⋯ 메뉴: 정렬 5종(지금 것에 체크).
    fn open_order_menu(
        &mut self,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self.sidebar.order;
        let mut menu = MenuBuilder::new();
        menu.heading(tr("Sort Projects"));
        for order in ProjectOrder::ALL {
            let label = tr(match order {
                ProjectOrder::Manual => "Manual",
                ProjectOrder::Name => "Name (A–Z)",
                ProjectOrder::NameDescending => "Name (Z–A)",
                ProjectOrder::RecentlyActive => "Recently Active",
                ProjectOrder::DateAdded => "Date Added",
            });
            menu.item(label, move |view, _, cx| view.set_order(order, cx))
                .set_checked(order == current);
        }
        // 원격 머신·Connection 추가(원격 머신 5단계) — 하나도 없을 때도 여기서 시작한다.
        menu.separator();
        menu.item(tr("Add Machine…"), |view, window, cx| {
            view.open_machine_form(None, window, cx);
        });
        menu.item(tr("Add SSH Connection…"), |view, window, cx| {
            view.open_connection_form(None, window, cx);
        });
        self.open_context_menu(menu, at, window, cx);
    }

    /*
     * 머리줄 '머신·SSH 추가' 단추
     *
     * 변경 전 정책 - 머신·SSH 연결 추가는 ⋯(프로젝트 정렬) 메뉴 맨 아래와, 이미 하나라도 있을 때 보이는 'This Mac'
     *   머리줄 우클릭에만 있었다 — 처음 쓰는 사람은 찾을 수 없었다.
     * 변경 후 정책 - 사이드바 머리줄(폴더 추가·새 그룹 옆)에 서버 단추를 두고, 누르면 '머신 추가…·SSH 연결 추가…'
     *   메뉴를 띄운다. ⋯ 메뉴의 같은 항목은 그대로 둔다.
     * 변경 이유 - 사용자 지적 2026-12-12: 업데이트했는데 추가하는 곳이 안 보인다.
     * 영향 범위 - 사이드바 머리줄 단추 하나. 추가 폼·목록 동작은 그대로.
     */
    fn open_remote_add_menu(
        &mut self,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut menu = MenuBuilder::new();
        menu.item(tr("Add Machine…"), |view, window, cx| {
            view.open_machine_form(None, window, cx);
        });
        menu.item(tr("Add SSH Connection…"), |view, window, cx| {
            view.open_connection_form(None, window, cx);
        });
        self.open_context_menu(menu, at, window, cx);
    }

    /// 머리줄 노트 단추 우클릭 메뉴: 퀵 메모·최근 노트(둘 다 퀵 메모 패널)·전체 노트.
    fn open_notes_menu(
        &mut self,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use super::quick_memo::{self, Page};
        let mut menu = MenuBuilder::new();
        let quick = menu.item(tr("Quick Memo…"), |_, _, cx| {
            cx.defer(|cx| quick_memo::show(cx, Page::Memo));
        });
        if let Some(key) = super::keys::label(cx, super::model::keymap::Shortcut::QuickNote) {
            quick.set_shortcut(key);
        }
        menu.item(tr("Recent Notes"), |_, _, cx| {
            cx.defer(|cx| quick_memo::show(cx, Page::Recent));
        });
        menu.separator();
        menu.item(tr("Open Notes"), |view, _, cx| view.open_notes_header(cx));
        self.open_context_menu(menu, at, window, cx);
    }

    /// 그룹·미분류 머리줄 메뉴. 미분류는 이름 변경·삭제가 없다.
    fn open_bucket_menu(
        &mut self,
        bucket: Bucket,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let open = !self.sidebar.collapsed.contains(&bucket.collapse_key());
        let group = match bucket {
            Bucket::Group(id) => Some(id),
            Bucket::Ungrouped => None,
        };
        let mut menu = MenuBuilder::new();
        menu.item(
            tr("Add Folder to This Group…"),
            move |view, window, cx| {
                view.add_folders(group, window, cx);
            },
        );
        if let Some(id) = group {
            menu.item(tr("Rename…"), move |view, window, cx| {
                let name = view
                    .sidebar
                    .groups
                    .iter()
                    .find(|g| g.id == id)
                    .map(|g| g.name.clone())
                    .unwrap_or_default();
                view.open_prompt(
                    PromptPurpose::RenameGroup(id),
                    tr("Rename Group"),
                    &name,
                    window,
                    cx,
                );
            });
        }
        menu.item(
            tr(if open { "Collapse" } else { "Expand" }),
            move |view, _, cx| view.toggle_bucket(bucket, cx),
        );
        // 그룹 범위 노트: 그룹에는 폴더가 없어 지금 있는 곳에 연다.
        if let Some(id) = group {
            menu.item(tr("Notes…"), move |view, _, cx| {
                view.open_group_notes(id, cx)
            });
        }
        if let Some(id) = group {
            menu.separator();
            menu.item(tr("Delete Group…"), move |view, window, cx| {
                view.confirm_delete_group(id, window, cx);
            })
            .set_destructive();
        }
        self.open_context_menu(menu, at, window, cx);
    }

    fn move_to_bucket(&mut self, path: &str, bucket: Bucket, cx: &mut Context<Self>) {
        self.sidebar
            .move_project(path, bucket, None, &mut self.projects, &self.home);
        self.save_sidebar();
        cx.notify();
    }

    /// 프로젝트 행 메뉴. 그룹 이동·색은 하위 메뉴. Home 은 그룹 이동·다시 읽기·제거가 없다.
    fn open_project_menu(
        &mut self,
        path: String,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let home = self.projects.is_home(&path, &self.home);
        let name = self
            .projects
            .get(&path)
            .map_or_else(String::new, |p| p.name.clone());
        let mut menu = MenuBuilder::new();
        let p = path.clone();
        menu.item(tr("New Tab"), move |view, _, cx| {
            view.switch_to_project(&p, cx);
            cx.emit(WorkspaceRequest::NewTab);
        });
        add_agent_menu(&mut menu, path.clone());
        // 루트가 저장소일 때만 루트 단위 새 워크트리.
        if self.repos.contains(&path) {
            let p = path.clone();
            menu.item(tr("New Worktree…"), move |view, window, cx| {
                view.open_worktree_form(p.clone(), None, window, cx);
            });
        }
        menu.separator();
        // 관리 묶음(사용자 정정 2026-12-05): 그 프로젝트 탭 줄에 종류당 탭 하나.
        menu.heading(tr("Manage"));
        let p = path.clone();
        menu.item(tr("New Issue…"), move |view, _, cx| {
            view.new_issue_for(&p, cx)
        });
        for (title, kind) in [
            ("Issues (GitHub · Linear)…", "issues"),
            ("Deploys (PR Review · Actions)…", "deploys"),
            ("Branch Cleanup (Merged Branches)…", "cleanup"),
            ("Notes…", "notes"),
        ] {
            let p = path.clone();
            menu.item(tr(title), move |view, _, cx| {
                view.open_manager(&p, kind, cx);
            });
        }
        // 홈은 프로젝트가 아니라 사용자 폴더 전체다 — 웹 프로젝트를 찾느라 훑지 않는다.
        if !home {
            let p = path.clone();
            menu.item(tr("Live Canvas…"), move |view, window, cx| {
                view.open_canvas(&p, window, cx);
            });
        }
        menu.separator();
        if !home {
            let current = self.sidebar.group_of(&path);
            let groups: Vec<(Uuid, String)> = self
                .sidebar
                .groups
                .iter()
                .map(|g| (g.id, g.name.clone()))
                .collect();
            menu.submenu(tr("Move to Group"), |sub| {
                for (id, group_name) in groups {
                    let p = path.clone();
                    sub.item(group_name, move |view, _, cx| {
                        view.move_to_bucket(&p, Bucket::Group(id), cx);
                    })
                    .set_checked(current == Some(id));
                }
                sub.separator();
                let p = path.clone();
                sub.item(tr("New Group…"), move |view, window, cx| {
                    view.open_prompt(
                        PromptPurpose::NewGroup {
                            then_move: Some(p.clone()),
                        },
                        tr("New Group"),
                        "",
                        window,
                        cx,
                    );
                });
                let p = path.clone();
                sub.item(tr("Ungrouped"), move |view, _, cx| {
                    view.move_to_bucket(&p, Bucket::Ungrouped, cx);
                })
                .set_checked(current.is_none());
            });
            let p = path.clone();
            menu.item(tr("Rescan Repositories"), move |view, window, cx| {
                view.rescan_project(p.clone(), window, cx);
            });
            menu.separator();
        }
        let p = path.clone();
        menu.item(tr("Rename…"), move |view, window, cx| {
            view.open_prompt(
                PromptPurpose::RenameProject(p.clone()),
                tr("Rename Project"),
                &name,
                window,
                cx,
            );
        });
        let current_color = self.sidebar.colors.get(&path).cloned();
        menu.submenu(tr("Change Color"), |sub| {
            for (color_name, hex) in COLOR_NAMES.iter().zip(PALETTE) {
                let p = path.clone();
                let checked = current_color
                    .as_deref()
                    .is_some_and(|c| c.eq_ignore_ascii_case(hex));
                sub.item(tr(color_name), move |view, _, cx| {
                    view.sidebar.colors.insert(p.clone(), hex.to_string());
                    view.save_sidebar();
                    cx.notify();
                })
                .set_checked(checked);
            }
            sub.separator();
            let p = path.clone();
            sub.item(tr("Default"), move |view, _, cx| {
                view.sidebar.colors.remove(&p);
                view.save_sidebar();
                cx.notify();
            })
            .set_checked(current_color.is_none());
        });
        let p = path.clone();
        menu.item(tr("Change Icon…"), move |view, window, cx| {
            let current = view.sidebar.icons.get(&p).cloned().unwrap_or_default();
            view.open_prompt(
                PromptPurpose::ProjectIcon(p.clone()),
                tr("Project Icon (SF Symbol name, empty for default)"),
                &current,
                window,
                cx,
            );
        });
        menu.separator();
        // 현행 "Git 보기": 그 프로젝트(지난번에 본 폴더)로 가서 git 패널을 연다.
        let p = path.clone();
        menu.item(tr("Show Git"), move |view, _, cx| {
            view.switch_to_project(&p, cx);
            view.set_git_panel(true, cx);
        });
        // 현행 사이드바 Files 화면: 그 프로젝트로 가서 파일 패널을 연다.
        let p = path.clone();
        menu.item(tr("Show Files"), move |view, _, cx| {
            view.switch_to_project(&p, cx);
            view.set_files_panel(true, cx);
        });
        let p = path.clone();
        menu.item(tr("Show in Finder"), move |_, _, _| {
            let _ = std::process::Command::new("/usr/bin/open").arg(&p).spawn();
        });
        let p = path.clone();
        menu.item(tr("Copy Path"), move |_, _, cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(p.clone()));
        });
        if !home {
            menu.separator();
            let p = path.clone();
            menu.item(tr("Remove from List…"), move |view, window, cx| {
                view.confirm_remove_project(p.clone(), window, cx);
            })
            .set_destructive();
        }
        self.open_context_menu(menu, at, window, cx);
    }

    /// 워크트리·내부 저장소 행 메뉴: 새 탭, 에이전트 시작, 내부 저장소면 새 워크트리, Git 보기, Finder,
    /// 경로 복사, 지울 수 있는 워크트리면 삭제. 파일 보기.
    fn open_worktree_menu(
        &mut self,
        project: String,
        folder: String,
        info: Option<Folder>,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut menu = MenuBuilder::new();
        let f = folder.clone();
        menu.item(tr("New Tab"), move |view, _, cx| {
            view.set_active_folder(Some(f.clone()), cx);
            cx.emit(WorkspaceRequest::NewTab);
        });
        add_agent_menu(&mut menu, folder.clone());
        if let Some(repo_root) = info
            .as_ref()
            .and_then(super::worktree_actions::inner_repo_root)
        {
            let p = project.clone();
            menu.item(tr("New Worktree…"), move |view, window, cx| {
                view.open_worktree_form(p.clone(), Some(repo_root.clone()), window, cx);
            });
        }
        menu.separator();
        let f = folder.clone();
        menu.item(tr("Live Canvas…"), move |view, window, cx| {
            view.open_canvas(&f, window, cx);
        });
        let f = folder.clone();
        menu.item(tr("Show Git"), move |view, _, cx| {
            view.show_git(f.clone(), cx)
        });
        let f = folder.clone();
        menu.item(tr("Show Files"), move |view, _, cx| {
            view.set_active_folder(Some(f.clone()), cx);
            view.set_files_panel(true, cx);
        });
        let f = folder.clone();
        menu.item(tr("Show in Finder"), move |_, _, _| {
            let _ = std::process::Command::new("/usr/bin/open").arg(&f).spawn();
        });
        let f = folder.clone();
        menu.item(tr("Copy Path"), move |_, _, cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(f.clone()));
        });
        if let Some(info) = info.filter(|i| super::worktree_actions::removable(&project, i)) {
            menu.separator();
            menu.item(tr("Delete Worktree…"), move |view, window, cx| {
                view.confirm_remove_worktree(project.clone(), info.clone(), window, cx);
            })
            .set_destructive();
        }
        self.open_context_menu(menu, at, window, cx);
    }

    /// 사이드바 탭 행 메뉴: 이름·고정·다른 탭 닫기·닫기.
    fn open_sidebar_tab_menu(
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
        let mut menu = MenuBuilder::new();
        menu.item(tr("Rename Tab…"), move |view, window, cx| {
            let title = view
                .arrangement
                .tabs
                .iter()
                .find(|t| t.id == tab)
                .map(tab_title)
                .unwrap_or_default();
            view.open_prompt(
                PromptPurpose::RenameTab(tab),
                tr("Rename Tab"),
                &title,
                window,
                cx,
            );
        });
        menu.item(
            tr(if pinned { "Unpin Tab" } else { "Pin Tab" }),
            move |view, _, cx| {
                if let Some(t) = view.arrangement.tabs.iter_mut().find(|t| t.id == tab) {
                    t.pinned = !t.pinned;
                }
                cx.notify();
            },
        );
        menu.item(tr("Close Other Tabs"), move |view, _, cx| {
            let tabs = view
                .arrangement
                .tabs_to_close(tab, super::model::state::CloseWhich::Others);
            view.close_tabs(&tabs, cx);
        });
        menu.separator();
        menu.item(tr("Close Tab"), move |view, _, cx| {
            view.close_tabs(&[tab], cx)
        })
        .set_destructive();
        self.open_context_menu(menu, at, window, cx);
    }

    // ── 그리기 ─────────────────────────────────────────────────────────────

    /// `activity` = 그 프로젝트(워크트리 포함)의 에이전트 활동: 있으면 활동 색으로 깜빡인다.
    fn project_icon(
        &self,
        project: &Project,
        activity: Option<AgentGroup>,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
    ) -> AnyElement {
        // 사용자 아이콘(SF Symbol 이름) > Home > 저장소 > 폴더. 없는 기호 이름이면 빈 칸이 된다.
        let symbol = if let Some(custom) = self.sidebar.icons.get(&project.path) {
            interned(custom)
        } else if self.projects.is_home(&project.path, &self.home) {
            "house"
        } else if self.repos.contains(&project.path) {
            "shippingbox"
        } else {
            "folder"
        };
        let color = tint(self.sidebar.colors.get(&project.path)).unwrap_or(colors.fg_muted);
        match activity.and_then(|group| Some((activity_color(group, colors)?, group))) {
            Some((active, group)) => blinking(
                glyph(symbol, f32::from(sizes.px(14.0)), active, window),
                self.blink_opacity(group),
            ),
            None => glyph(symbol, f32::from(sizes.px(14.0)), color, window),
        }
    }

    /// 그 프로젝트(워크트리·하위 폴더 포함)의 에이전트 활동.
    fn project_activity(&self, project: &str, index: &FolderIndex) -> Option<AgentGroup> {
        self.folder_activity(|folder| index.owner(folder).is_some_and(|(_, p)| p == project))
    }

    /// `depth` = 스캔 계층의 들여쓰기 단계.
    #[allow(
        clippy::too_many_arguments,
        reason = "render helper takes the shared style values"
    )]
    fn project_row(
        &self,
        project: &Project,
        bucket: Bucket,
        depth: usize,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let path = project.path.clone();
        let index = self.folder_index();
        let current = self.is_current(&path, &index) && !self.showing_connection_tab();
        let open = self.is_open(&path, &index);
        let home = self.projects.is_home(&path, &self.home);
        let group = SharedString::from(format!("project-{path}"));
        let dragged = DraggedProject {
            path: path.clone(),
            name: project.name.clone(),
            machine: None,
        };
        let ghost_colors = colors.clone();
        let toggle_path = path.clone();
        let menu_path = path.clone();
        let new_tab_path = path.clone();
        let drop_before = path.clone();
        let row = div()
            .id(SharedString::from(format!("project-row-{path}")))
            .group(group.clone())
            .relative()
            .tooltip(text_tip(vec![project.name.clone(), path.clone()], colors))
            .when(current, |r| r.child(self.reveal_marker()))
            .flex()
            .items_center()
            .gap(sizes.px(7.0))
            .pl(sizes.px(2.0))
            .pr(sizes.px(8.0))
            .py(sizes.px(5.0))
            .rounded(sizes.px(base::RADIUS_MD))
            .text_size(sizes.px(base::FONT_BODY))
            .cursor_pointer()
            .when(current, |r| r.bg(colors.accent_soft))
            .when(!current, |r| r.hover(|s| s.bg(colors.hover)))
            .on_click(cx.listener(move |view, _, _, cx| view.toggle_project(&toggle_path, cx)))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    view.open_project_menu(menu_path.clone(), event.position, window, cx);
                }),
            )
            .when(!home, |r| {
                r.on_drag(dragged, move |d, _, _, cx| {
                    cx.new(|_| DragGhost {
                        name: d.name.clone(),
                        colors: ghost_colors.clone(),
                    })
                })
                .can_drop(|d, _, _| accepts_drop(d, None))
                .drag_over::<DraggedProject>(move |style, _, _, _| style.border_t_2())
                .on_drop(cx.listener(move |view, d: &DraggedProject, _, cx| {
                    view.drop_project(d, bucket, Some(drop_before.clone()), cx);
                }))
            })
            // 펼치기 표시와 아이콘은 붙여 둔다(행의 다른 요소 간격보다 좁게, 2026-12-15).
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(sizes.px(CHEVRON_ICON_GAP))
                    .child(div().w(sizes.px(12.0)).flex().justify_center().child(glyph(
                        if open {
                            "chevron.down"
                        } else {
                            "chevron.right"
                        },
                        f32::from(sizes.px(9.0)),
                        colors.fg_dim,
                        window,
                    )))
                    .child(self.project_icon(
                        project,
                        self.project_activity(&path, &index),
                        colors,
                        sizes,
                        window,
                    )),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .font_weight(if current {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .child(project.name.clone()),
            )
            .when(
                self.sidebar
                    .kinds
                    .get(&path)
                    .is_some_and(|k| k.kind == RepoKind::Submodule),
                |r| r.child(kind_tag("submodule", colors, sizes)),
            )
            .child(
                div()
                    .id(SharedString::from(format!("project-new-tab-{path}")))
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(sizes.px(18.0))
                    .rounded(sizes.px(base::RADIUS_SM))
                    .opacity(0.0)
                    .group_hover(group, |s| s.opacity(1.0))
                    .hover(|s| s.bg(colors.hover))
                    .tooltip(text_tip(vec![tr("New Tab")], colors))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        cx.stop_propagation();
                        view.switch_to_project(&new_tab_path, cx);
                        cx.emit(WorkspaceRequest::NewTab);
                    }))
                    .child(glyph(
                        "plus",
                        f32::from(sizes.px(10.0)),
                        colors.fg_muted,
                        window,
                    )),
            );
        /*
         * 사이드바 행 간격 (사용자 요청 2026-12-07 "프로젝트와 하위 요소가 너무 붙어 선택 배경이 어색하다")
         *
         * 변경 전 정책 - 프로젝트 행·워크트리 행·탭 행이 간격 없이 맞붙어, 선택 배경이 이웃 행과 붙어 보였다.
         * 변경 후 정책 - 프로젝트 행과 하위 목록, 하위 목록의 행 사이를 ROW_GAP(2pt)만큼 띄운다.
         * 변경 이유 - 선택·hover 배경이 행마다 떨어져 보여야 어느 행인지 분명하다.
         * 영향 범위 - 펼친 사이드바의 세로 간격만. 들여쓰기·행 높이·동작은 그대로.
         */
        let mut block = div()
            .flex()
            .flex_col()
            .gap(sizes.px(ROW_GAP))
            .ml(sizes.px(NEST_INDENT * depth as f32))
            .child(row);
        if open {
            block =
                block.child(self.project_contents(&path, home, &index, colors, sizes, window, cx));
        }
        block.into_any_element()
    }

    /// 활성 행이 목록 밖이면 그 행이 보이게 스크롤한다. 보이는 폴더가 바뀐 뒤 처음 그릴 때 한 번.
    fn reveal_marker(&self) -> AnyElement {
        let pending = self.reveal_active.clone();
        let scroll = self.sidebar_scroll.clone();
        canvas(
            move |row, window, _| {
                if !pending.replace(false) {
                    return;
                }
                let area = scroll.bounds();
                let mut offset = scroll.offset();
                let Some(y) = reveal_offset(
                    f32::from(row.top()),
                    f32::from(row.bottom()),
                    f32::from(area.top()),
                    f32::from(area.bottom()),
                    f32::from(offset.y),
                ) else {
                    return;
                };
                offset.y = px(y);
                scroll.set_offset(offset);
                // 그리는 중의 refresh 는 gpui 가 버린다(not_drawing 일 때만) — 다음 프레임에 다시 그린다.
                window.on_next_frame(|window, _| window.refresh());
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full()
        .into_any_element()
    }

    /// 펼친 프로젝트 아래: git 저장소거나 폴더가 둘 이상이면 워크트리 블록, 아니면 그 프로젝트의 탭.
    #[allow(
        clippy::too_many_arguments,
        reason = "render helper takes the shared style values"
    )]
    fn project_contents(
        &self,
        project: &str,
        home: bool,
        index: &FolderIndex,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let trees = self.worktrees_of(project);
        let folders = project_folders(project, trees);
        if !shows_folder_rows(project, trees, home) {
            let tabs = self.tabs_where(|scope| {
                index
                    .owner(scope)
                    .is_some_and(|(_, owner)| owner == project)
            });
            return self.tab_list(tabs, TAB_INDENT, colors, sizes, window, cx);
        }
        let active = self
            .active_folder()
            .and_then(|a| index.owner(a))
            .map(|(f, _)| f.to_string());
        let recent = self
            .arrangement
            .recent_scopes
            .as_ref()
            .and_then(|r| r.get(project))
            .map(String::as_str);
        let shown = shown_folder(project, trees, active.as_deref(), recent);
        let on_connection_tab = self.showing_connection_tab();
        let mut block = div()
            .flex()
            .flex_col()
            .gap(sizes.px(ROW_GAP))
            .ml(sizes.px(TAB_INDENT))
            .pl(sizes.px(4.0))
            .border_l_1()
            .border_color(colors.border);
        for folder in folders {
            let info = trees.iter().find(|f| f.path == folder);
            /*
             * 프로젝트 폴더 자신의 행 (결함 folder, 2026-12-15)
             *
             * 변경 전 정책 - 저장소가 아닌 프로젝트 폴더(안에 독립 저장소들)를 펼치면 맨 위에 그 폴더 자신이 "folder"
             *   태그 행으로 한 번 더 나왔다(이름이 프로젝트 행과 같음).
             * 변경 후 정책 - 그 행은 빼고, 그 폴더의 탭만 목록 맨 위에 바로 둔다(탭이 없으면 아무것도). git 저장소인
             *   프로젝트의 기본 행(primary, 브랜치)은 그대로.
             * 변경 이유 - 프로젝트 행과 같은 이름이 한 번 더 보여 불필요했다.
             * 영향 범위 - 저장소가 아닌 프로젝트를 펼친 사이드바. 새 탭은 프로젝트 행의 + 로 만든다.
             */
            if folder == project && info.is_none() {
                let tabs =
                    self.tabs_where(|scope| index.owner(scope).is_some_and(|(f, _)| f == folder));
                if !tabs.is_empty() {
                    block = block.child(self.tab_list(tabs, 0.0, colors, sizes, window, cx));
                }
                continue;
            }
            // ssh 탭을 보는 중이면 폴더 행은 강조하지 않는다(showing_connection_tab).
            let here = active.as_deref() == Some(folder.as_str()) && !on_connection_tab;
            let unfolded = shown == folder
                && self
                    .sidebar
                    .expanded
                    .get(&worktree_key(&folder))
                    .copied()
                    .unwrap_or(true);
            block = block
                .child(self.worktree_row(project, &folder, info, here, colors, sizes, window, cx));
            if unfolded {
                let tabs =
                    self.tabs_where(|scope| index.owner(scope).is_some_and(|(f, _)| f == folder));
                block = block.child(self.tab_list(
                    tabs,
                    WORKTREE_TAB_INDENT,
                    colors,
                    sizes,
                    window,
                    cx,
                ));
            }
        }
        block.into_any_element()
    }

    /// 워크트리·내부 저장소 행.
    #[allow(
        clippy::too_many_arguments,
        reason = "render helper takes the shared style values"
    )]
    fn worktree_row(
        &self,
        project: &str,
        folder: &str,
        info: Option<&Folder>,
        here: bool,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let primary = folder == project;
        let inner = info.is_some_and(Folder::is_inner_repo);
        let folder_name = std::path::Path::new(folder)
            .file_name()
            .map_or_else(|| folder.to_string(), |n| n.to_string_lossy().into_owned());
        let branch = info.and_then(|f| f.branch.clone());
        // 이름: 기본·워크트리는 브랜치(없으면 폴더 이름), 내부 저장소는 폴더 이름 + 브랜치 보조 표시.
        let label = if inner {
            folder_name.clone()
        } else {
            branch.clone().unwrap_or_else(|| folder_name.clone())
        };
        let secondary = branch.filter(|b| inner && *b != label);
        let (symbol, badge) = match info.map(|f| f.kind) {
            // 저장소가 아닌 프로젝트 폴더 자신(안에 독립 저장소들이 있는 경우).
            None if primary => ("folder", "folder"),
            _ if primary => ("house", "primary"),
            Some(FolderKind::Submodule) => ("shippingbox", "submodule"),
            Some(FolderKind::NestedRepo) => ("shippingbox", "repo"),
            _ if inner => ("shippingbox", "repo"),
            _ => ("arrow.triangle.branch", "worktree"),
        };
        let missing = info.is_some_and(|f| f.is_prunable);
        let locked = info.is_some_and(|f| f.is_locked);
        let group = SharedString::from(format!("worktree-{folder}"));
        let project_owned = project.to_string();
        let click_folder = folder.to_string();
        let new_tab_folder = folder.to_string();
        let menu_target = (project.to_string(), folder.to_string(), info.cloned());
        div()
            .id(SharedString::from(format!("worktree-row-{folder}")))
            .group(group.clone())
            .flex()
            .items_center()
            .gap(sizes.px(6.0))
            .px(sizes.px(6.0))
            .py(sizes.px(3.0))
            .rounded(sizes.px(5.0))
            .text_size(sizes.px(base::FONT_BODY))
            .when(missing, |r| r.opacity(0.55))
            .when(!missing, |r| {
                r.cursor_pointer()
                    .when(here, |r| r.bg(colors.accent_soft))
                    .when(!here, |r| r.hover(|s| s.bg(colors.hover)))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.click_worktree(&project_owned, &click_folder, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            let (project, folder, info) = menu_target.clone();
                            view.open_worktree_menu(
                                project,
                                folder,
                                info,
                                event.position,
                                window,
                                cx,
                            );
                        }),
                    )
            })
            .child(
                match self
                    .folder_activity(|f| f == folder)
                    .and_then(|g| Some((g, activity_color(g, colors)?)))
                {
                    // 이 폴더의 에이전트가 작업 중·입력 대기면 깜빡인다.
                    Some((group, active)) => blinking(
                        glyph(symbol, f32::from(sizes.px(11.0)), active, window),
                        self.blink_opacity(group),
                    ),
                    None => glyph(
                        symbol,
                        f32::from(sizes.px(11.0)),
                        if here { colors.accent } else { colors.fg_muted },
                        window,
                    ),
                },
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .items_center()
                    .gap(sizes.px(5.0))
                    /*
                     * 브랜치 이름 툴팁·말줄임 (2026-12-16)
                     *
                     * 변경 전 정책 - 경로 툴팁이 행 전체(종류 태그 포함)에 걸렸고, 이름·보조 글자가 줄어들지 않아
                     *   긴 이름이 잘렸다.
                     * 변경 후 정책 - 툴팁은 브랜치 이름 위에서만. 이름과 보조 글자가 남는 폭을 나눠 끝을 …로 줄인다.
                     * 변경 이유 - 태그·+ 단추 위에서는 툴팁이 거슬렸고, 긴 이름은 … 로 끝나야 읽힌다.
                     * 영향 범위 - 사이드바 워크트리·브랜치 행.
                     */
                    .child(
                        div()
                            .id(SharedString::from(format!("worktree-label-{folder}")))
                            .min_w(px(0.0))
                            .flex_shrink()
                            .truncate()
                            .when(here, |d| d.font_weight(FontWeight::MEDIUM))
                            .tooltip(text_tip(vec![label.clone(), folder.to_string()], colors))
                            .child(label),
                    )
                    .children(secondary.map(|b| {
                        div()
                            .min_w(px(0.0))
                            .flex_shrink()
                            .truncate()
                            .text_size(sizes.px(base::FONT_FOOTNOTE))
                            .text_color(colors.fg_dim)
                            .child(b)
                    })),
            )
            .when(locked, |r| {
                r.child(glyph(
                    "lock.fill",
                    f32::from(sizes.px(9.0)),
                    colors.fg_dim,
                    window,
                ))
            })
            .when(missing, |r| {
                r.child(
                    div()
                        .flex_none()
                        .text_size(sizes.px(base::FONT_CAPTION))
                        .text_color(colors.danger)
                        .child(tr("Folder missing")),
                )
            })
            // 새 탭 단추는 종류 태그 위에 겹쳐, 행에 마우스를 올렸을 때만 태그 대신 보인다(2026-12-16).
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_none()
                    .items_center()
                    .child(
                        div()
                            .when(!missing, |d| d.group_hover(group.clone(), |s| s.opacity(0.0)))
                            .child(kind_tag(badge, colors, sizes)),
                    )
                    .when(!missing, |r| {
                        r.child(
                            div()
                                .id(SharedString::from(format!("worktree-new-tab-{folder}")))
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .right_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .min_w(sizes.px(16.0))
                                .rounded(sizes.px(base::RADIUS_SM))
                                .opacity(0.0)
                                .group_hover(group, |s| s.opacity(1.0))
                                .hover(|s| s.bg(colors.hover))
                                .tooltip(text_tip(vec![tr("New Tab")], colors))
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    cx.stop_propagation();
                                    view.set_active_folder(Some(new_tab_folder.clone()), cx);
                                    cx.emit(WorkspaceRequest::NewTab);
                                }))
                                .child(glyph(
                                    "plus",
                                    f32::from(sizes.px(9.0)),
                                    colors.fg_muted,
                                    window,
                                )),
                        )
                    }),
            )
            .into_any_element()
    }

    fn tabs_where(&self, keep: impl Fn(&str) -> bool) -> Vec<Tab> {
        self.arrangement
            .tabs
            .iter()
            .filter(|t| {
                t.scope
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .is_some_and(&keep)
            })
            // ssh 탭은 그 Connection 줄 아래에 보인다(connection_view::connection_tabs).
            .filter(|t| !self.is_connection_tab(t))
            .cloned()
            .collect()
    }

    /// 탭 행들: 아이콘·제목·고정 표시·hover 닫기(고정 탭은 없음). 누르면 그 폴더·탭으로.
    fn tab_list(
        &self,
        tabs: Vec<Tab>,
        indent: f32,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let active_scope = self.active_folder();
        let selected = self.arrangement.selected(active_scope).map(|t| t.id);
        let list = div()
            .flex()
            .flex_col()
            .gap(sizes.px(ROW_GAP))
            .ml(sizes.px(indent))
            .pl(sizes.px(4.0))
            .border_l_1()
            .border_color(colors.border);
        if tabs.is_empty() {
            return list
                .child(
                    div()
                        .py(sizes.px(3.0))
                        .px(sizes.px(6.0))
                        .text_size(sizes.px(base::FONT_FOOTNOTE))
                        .text_color(colors.fg_dim)
                        .child(tr("No open tabs")),
                )
                .into_any_element();
        }
        list.children(tabs.into_iter().map(|tab| {
            let id = tab.id;
            let title = self.tab_label(&tab);
            let active = selected == Some(id) && tab.scope.as_deref() == active_scope;
            let group = SharedString::from(format!("sidebar-tab-group-{id}"));
            div()
                .id(SharedString::from(format!("sidebar-tab-{id}")))
                .group(group.clone())
                .flex()
                .items_center()
                .gap(sizes.px(6.0))
                .px(sizes.px(6.0))
                .py(sizes.px(3.0))
                .rounded(sizes.px(5.0))
                .text_size(sizes.px(base::FONT_BODY))
                .cursor_pointer()
                .tooltip(text_tip(vec![title.clone()], colors))
                .when(active, |r| r.bg(colors.accent_soft))
                .when(!active, |r| r.hover(|s| s.bg(colors.hover)))
                .on_click(cx.listener(move |view, _, _, cx| view.select_tab_from_sidebar(id, cx)))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        view.open_sidebar_tab_menu(id, event.position, window, cx);
                    }),
                )
                /*
                 * 작업 중 탭 깜빡임
                 *
                 * 변경 전 정책 - 에이전트가 작업 중·입력 대기면 워크트리(폴더) 아이콘만 깜빡였다.
                 * 변경 후 정책 - 그 터미널을 보여 주는 탭 행의 아이콘도 같은 색·주기로 깜빡인다.
                 * 변경 이유 - 어느 탭이 작업 중인지 사이드바에서 바로 보이게.
                 * 영향 범위 - 사이드바 탭 행 아이콘만(이 Mac 세션).
                 */
                .child(
                    match self
                        .tab_activity(&tab)
                        .and_then(|g| Some((g, activity_color(g, colors)?)))
                    {
                        Some((group, active)) => blinking(
                            glyph("terminal", f32::from(sizes.px(11.0)), active, window),
                            self.blink_opacity(group),
                        ),
                        None => glyph(
                            "terminal",
                            f32::from(sizes.px(11.0)),
                            colors.fg_muted,
                            window,
                        ),
                    },
                )
                .child(div().flex_1().min_w(px(0.0)).truncate().child(title))
                .when(tab.pinned, |r| {
                    r.child(glyph(
                        "pin.fill",
                        f32::from(sizes.px(9.0)),
                        colors.fg_dim,
                        window,
                    ))
                })
                .when(!tab.pinned, |r| {
                    r.child(
                        div()
                            .id(SharedString::from(format!("sidebar-tab-close-{id}")))
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size(sizes.px(16.0))
                            .rounded(sizes.px(base::RADIUS_SM))
                            .opacity(0.0)
                            .group_hover(group, |s| s.opacity(1.0))
                            .hover(|s| s.bg(colors.hover))
                            .tooltip(text_tip(vec![tr("Close Tab")], colors))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                cx.stop_propagation();
                                view.close_tabs(&[id], cx);
                            }))
                            .child(glyph(
                                "xmark",
                                f32::from(sizes.px(8.0)),
                                colors.fg_muted,
                                window,
                            )),
                    )
                })
        }))
        .into_any_element()
    }

    /// "기타 세션": 어느 프로젝트에도 속하지 않는 탭이 있을 때 목록 끝에. 누르면 기타를 본다.
    fn other_sessions_row(
        &self,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let count = self
            .arrangement
            .tabs
            .iter()
            .filter(|t| t.scope.as_deref().is_none_or(str::is_empty))
            .count();
        if count == 0 {
            return None;
        }
        let active = self.active_folder().is_none();
        Some(
            div()
                .id("sidebar-other-sessions")
                .flex()
                .items_center()
                .gap(sizes.px(7.0))
                .pl(sizes.px(14.0))
                .pr(sizes.px(8.0))
                .py(sizes.px(5.0))
                .mt(sizes.spacing(2))
                .rounded(sizes.px(base::RADIUS_MD))
                .text_size(sizes.px(base::FONT_BODY))
                .cursor_pointer()
                .tooltip(text_tip(
                    vec![tr("Sessions that belong to no project")],
                    colors,
                ))
                .when(active, |r| r.bg(colors.accent_soft))
                .when(!active, |r| r.hover(|s| s.bg(colors.hover)))
                .on_click(cx.listener(|view, _, _, cx| view.set_active_folder(None, cx)))
                .child(glyph(
                    "terminal",
                    f32::from(sizes.px(14.0)),
                    if active {
                        colors.accent
                    } else {
                        colors.fg_muted
                    },
                    window,
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .when(active, |d| d.font_weight(FontWeight::MEDIUM))
                        .child(tr("Other Sessions")),
                )
                .child(
                    div()
                        .px(sizes.spacing(2))
                        .rounded_full()
                        .bg(colors.surface)
                        .text_size(sizes.px(base::FONT_CAPTION))
                        .text_color(colors.fg_muted)
                        .child(count.to_string()),
                )
                .into_any_element(),
        )
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "render helper takes the shared style values"
    )]
    fn section(
        &self,
        section: &Section,
        searching: bool,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let bucket = section.bucket;
        let hover_group = SharedString::from(format!("bucket-head-{}", bucket.collapse_key()));
        let target = match bucket {
            Bucket::Group(id) => Some(id),
            Bucket::Ungrouped => None,
        };
        let head = div()
            .id(SharedString::from(format!(
                "bucket-{}",
                bucket.collapse_key()
            )))
            .group(hover_group.clone())
            .flex()
            .items_center()
            .gap(sizes.px(6.0))
            .px(sizes.px(8.0))
            .py(sizes.px(5.0))
            .rounded(sizes.px(base::RADIUS_MD))
            .text_size(sizes.px(base::FONT_BODY))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(colors.fg_muted)
            .cursor_pointer()
            .hover(|s| s.bg(colors.hover))
            .on_click(cx.listener(move |view, _, _, cx| view.toggle_bucket(bucket, cx)))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    view.open_bucket_menu(bucket, event.position, window, cx);
                }),
            )
            .can_drop(|d, _, _| accepts_drop(d, None))
            .drag_over::<DraggedProject>(|style, _, _, _| style.border_b_2())
            .on_drop(cx.listener(move |view, d: &DraggedProject, _, cx| {
                view.drop_project(d, bucket, None, cx)
            }))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .child(section.name.clone()),
            )
            /*
             * 묶음 머리의 폴더 추가 단추
             *
             * 변경 전 정책 - 그룹에 폴더를 바로 넣으려면 머리 행 우클릭 메뉴 "이 그룹에 폴더 추가…"만 있었다.
             * 변경 후 정책 - 머리 행에 마우스를 올리면 폴더 추가 단추가 보인다. 누르면 같은 추가 흐름으로 폴더를 고르고,
             *   고른 폴더는 바로 이 묶음(그룹, 미분류면 미분류)에 들어간다. 행의 펼침·접기는 일어나지 않는다.
             * 변경 이유 - 그룹에 추가 단추를 두어 바로 그 그룹으로 넣고 싶다.
             * 영향 범위 - 사이드바 묶음 머리 행. 추가 규칙(저장소 루트로 올림·안쪽 저장소 제안)은 그대로.
             */
            .child(
                div()
                    .id(SharedString::from(format!(
                        "bucket-add-{}",
                        bucket.collapse_key()
                    )))
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(sizes.px(18.0))
                    .rounded(sizes.px(base::RADIUS_SM))
                    .opacity(0.0)
                    .group_hover(hover_group, |s| s.opacity(1.0))
                    .hover(|s| s.bg(colors.hover))
                    .tooltip(text_tip(
                        vec![tr(if target.is_some() {
                            "Add Folder to This Group…"
                        } else {
                            "Add Folder…"
                        })],
                        colors,
                    ))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        cx.stop_propagation();
                        view.add_folders(target, window, cx);
                    }))
                    .child(glyph(
                        "folder.badge.plus",
                        f32::from(sizes.px(11.0)),
                        colors.fg_muted,
                        window,
                    )),
            )
            .child(
                div()
                    .text_size(sizes.px(base::FONT_FOOTNOTE))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(colors.fg_dim)
                    .child(section.total.to_string()),
            )
            .child(glyph(
                if section.open {
                    "chevron.down"
                } else {
                    "chevron.right"
                },
                f32::from(sizes.px(9.0)),
                colors.fg_dim,
                window,
            ));
        let mut block = div().flex().flex_col().child(head);
        if section.open {
            if section.members.is_empty() && section.total == 0 {
                block = block.child(
                    div()
                        .px(sizes.px(10.0))
                        .py(sizes.px(4.0))
                        .text_size(sizes.px(base::FONT_FOOTNOTE))
                        .text_color(colors.fg_dim)
                        .child(tr("Drag projects here or add a folder.")),
                );
            }
            for row in self.sidebar.rows(&section.members, searching) {
                block = match row {
                    Row::Project { path, depth } => match self.projects.get(&path) {
                        Some(project) => block.child(
                            self.project_row(project, bucket, depth, colors, sizes, window, cx),
                        ),
                        None => block,
                    },
                    Row::Folder { root, name, count } => {
                        block.child(self.folder_row(&root, name, count, colors, sizes, window, cx))
                    }
                };
            }
        }
        block.into_any_element()
    }

    /// 스캔할 때 고른 폴더(그 자신은 프로젝트가 아님): 누르면 안을 접고 편다.
    #[allow(
        clippy::too_many_arguments,
        reason = "render helper takes the shared style values"
    )]
    fn folder_row(
        &self,
        root: &str,
        name: String,
        count: usize,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = folder_key(root);
        let open = !self.sidebar.collapsed.contains(&key);
        div()
            .id(SharedString::from(format!("folder-row-{root}")))
            .flex()
            .items_center()
            .gap(sizes.px(7.0))
            .pl(sizes.px(2.0))
            .pr(sizes.px(8.0))
            .py(sizes.px(5.0))
            .rounded(sizes.px(base::RADIUS_MD))
            .text_size(sizes.px(base::FONT_BODY))
            .text_color(colors.fg_muted)
            .cursor_pointer()
            .hover(|s| s.bg(colors.hover))
            .on_click(cx.listener(move |view, _, _, cx| {
                view.sidebar.toggle_collapsed(&key);
                view.save_sidebar();
                cx.notify();
            }))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(sizes.px(CHEVRON_ICON_GAP))
                    .child(div().w(sizes.px(12.0)).flex().justify_center().child(glyph(
                        if open {
                            "chevron.down"
                        } else {
                            "chevron.right"
                        },
                        f32::from(sizes.px(9.0)),
                        colors.fg_dim,
                        window,
                    )))
                    .child(glyph(
                        "folder",
                        f32::from(sizes.px(14.0)),
                        colors.fg_muted,
                        window,
                    )),
            )
            .child(div().flex_1().min_w(px(0.0)).truncate().child(name))
            .child(
                div()
                    .text_size(sizes.px(base::FONT_FOOTNOTE))
                    .text_color(colors.fg_dim)
                    .child(count.to_string()),
            )
            .into_any_element()
    }

    fn header_button(
        &self,
        id: &'static str,
        symbol: &'static str,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(sizes.px(base::CONTROL_SMALL + 2.0))
            .rounded(sizes.px(base::RADIUS_SM))
            .cursor_pointer()
            .hover(|s| s.bg(colors.hover))
            .child(glyph(
                symbol,
                f32::from(sizes.px(base::FONT_BODY)),
                colors.fg_muted,
                window,
            ))
    }

    fn expanded_sidebar(
        &mut self,
        width: f32,
        colors: &UiColors,
        sizes: Sizes,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let field = self.search_field(window, cx);
        let query = self.query(cx);
        let ungrouped = tr("Ungrouped");
        // 검색은 기본 체크아웃과 모든 워크트리의 브랜치도 본다.
        let sections = self.sidebar.sections(
            &self.projects,
            &self.home,
            &query,
            &|p| branches(self.worktrees_of(p)),
            &ungrouped,
        );
        let homes: Vec<Project> = self
            .projects
            .projects
            .iter()
            .filter(|p| self.projects.is_home(&p.path, &self.home))
            .cloned()
            .collect();
        let header = div()
            .flex()
            .items_center()
            .gap(sizes.spacing(1))
            .px(sizes.spacing(3))
            .pb(sizes.spacing(3))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .h(sizes.px(base::CONTROL_MEDIUM))
                    .px(sizes.spacing(3))
                    .flex()
                    .items_center()
                    .rounded(sizes.px(base::RADIUS_MD))
                    .bg(colors.surface)
                    .text_size(sizes.px(base::FONT_BODY))
                    .child(field),
            )
            .child(
                self.header_button("sidebar-notes", "note.text", colors, sizes, window)
                    .tooltip(text_tip(
                        vec![tr("Notes"), tr("Right-click for Quick Memo")],
                        colors,
                    ))
                    .on_click(cx.listener(|view, _, _, cx| view.open_notes_header(cx)))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|view, event: &gpui::MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            view.open_notes_menu(event.position, window, cx);
                        }),
                    ),
            )
            .child(
                self.header_button(
                    "sidebar-issues",
                    "exclamationmark.circle",
                    colors,
                    sizes,
                    window,
                )
                .tooltip(text_tip(vec![tr("Issues")], colors))
                .on_click(cx.listener(|view, _, _, cx| view.open_issues_header(cx))),
            )
            .child(
                self.header_button(
                    "sidebar-add-folder",
                    "folder.badge.plus",
                    colors,
                    sizes,
                    window,
                )
                .tooltip(text_tip(vec![tr("Add Folder…")], colors))
                .on_click(cx.listener(|view, _, window, cx| view.add_folders(None, window, cx))),
            )
            .child(
                self.header_button(
                    "sidebar-new-group",
                    "rectangle.stack.badge.plus",
                    colors,
                    sizes,
                    window,
                )
                .tooltip(text_tip(vec![tr("New Group…")], colors))
                .on_click(cx.listener(|view, _, window, cx| {
                    view.open_prompt(
                        PromptPurpose::NewGroup { then_move: None },
                        tr("New Group"),
                        "",
                        window,
                        cx,
                    );
                })),
            )
            .child(
                self.header_button("sidebar-add-remote", "server.rack", colors, sizes, window)
                    .tooltip(text_tip(vec![tr("Add Machine or SSH Connection…")], colors))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, event: &gpui::MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            view.open_remote_add_menu(event.position, window, cx);
                        }),
                    ),
            )
            .child(
                self.header_button("sidebar-more", "ellipsis", colors, sizes, window)
                    .tooltip(text_tip(vec![tr("Sort Projects")], colors))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, event: &gpui::MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            view.open_order_menu(event.position, window, cx);
                        }),
                    ),
            );
        let mut list = div()
            .id("sidebar-list")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .track_scroll(&self.sidebar_scroll)
            .px(sizes.spacing(2))
            .gap(sizes.spacing(1));
        let searching = !query.trim().is_empty();
        /*
         * 사이드바 맨 위 머신 묶음 (원격 머신 5단계)
         *
         * 변경 전 정책 - 목록은 이 Mac 의 Home·그룹·미분류·기타 세션뿐이었다.
         * 변경 후 정책 - 등록한 머신·Connection 이 있으면 맨 위 묶음 줄(이 Mac → 머신 → Connection) 아래에 각자의
         *   내용을 둔다. 이 Mac 묶음 아래는 지금 그대로, 원격 머신 아래는 그 머신의 그룹·프로젝트·워크트리·세션,
         *   Connection 아래는 등록한 원격 폴더 > 그 폴더의 ssh 세션(7단계). 하나도 없으면 묶음 줄 없이 지금 모습 그대로.
         * 변경 이유 - 어느 머신에 앉든 같은 작업 환경(사용자 확정 2026-12-12).
         * 영향 범위 - 펼친 사이드바 목록. 접힌 아이콘 열은 그대로(이 Mac 만).
         */
        let machine_sections = self.machine_sections(searching);
        let local_open = machine_sections.is_empty()
            || machine_sections
                .iter()
                .any(|s| s.target == crate::remote::sections::Target::Local && s.open);
        let mut local: Vec<AnyElement> = Vec::new();
        if local_open {
            for home in &homes {
                local.push(self.project_row(home, Bucket::Ungrouped, 0, colors, sizes, window, cx));
            }
            if searching && sections.is_empty() {
                local.push(
                    div()
                        .px(sizes.px(10.0))
                        .py(sizes.px(8.0))
                        .text_size(sizes.px(base::FONT_FOOTNOTE))
                        .text_color(colors.fg_dim)
                        .child(trf("No projects match “%@”.", &[query.trim()]))
                        .into_any_element(),
                );
            }
            for section in &sections {
                local.push(self.section(section, searching, colors, sizes, window, cx));
            }
            if !searching {
                local.extend(self.other_sessions_row(colors, sizes, window, cx));
            }
        }
        if machine_sections.is_empty() {
            list = list.children(local);
        } else {
            let mut local = Some(local);
            for section in &machine_sections {
                list = list.child(self.machine_head(section, colors, sizes, window, cx));
                // Connection 은 접고 펴지 않는다: 열린 ssh 탭이 있으면 늘 그 아래에.
                if let crate::remote::sections::Target::Connection(id) = &section.target {
                    let tabs = self.connection_tabs(id);
                    if !tabs.is_empty() {
                        list =
                            list.child(self.tab_list(tabs, TAB_INDENT, colors, sizes, window, cx));
                    }
                    continue;
                }
                if !section.open {
                    continue;
                }
                match &section.target {
                    crate::remote::sections::Target::Local => {
                        list = list.children(local.take().unwrap_or_default());
                    }
                    crate::remote::sections::Target::Machine(id) => {
                        list = list.children(
                            self.remote_machine_rows(id, &query, colors, sizes, window, cx),
                        );
                    }
                    // Connection 은 위에서 그 ssh 탭만 그리고 넘어간다.
                    crate::remote::sections::Target::Connection(_) => {}
                }
            }
            // 머신 묶음 아래 여백 — 마지막 줄이 아래 섹션에 붙지 않게(2026-12-16).
            list = list.child(div().flex_none().h(sizes.px(12.0)));
        }
        // 목록은 남는 높이를 다 갖는다. 아래 Agents 섹션이 있으면 목록이 최소 120 을 지키도록 섹션
        // 몸통이 줄어든다 — 그 계산에 쓰게 목록 높이를 재고, 바뀌면 다음 프레임에 다시 그린다.
        let agents = self.agents_section(colors, sizes, window, cx);
        let measured = self.sidebar_list_height.clone();
        let list = div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .overflow_hidden()
            .child(list)
            .child(
                canvas(
                    move |bounds, window, _| {
                        let next = f32::from(bounds.size.height);
                        if (measured.replace(next) - next).abs() > 0.5 {
                            window.on_next_frame(|window, _| window.refresh());
                        }
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .size_full(),
            );
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(width))
            .h_full()
            .pt(sizes.px(base::TITLE_BAR + 4.0))
            .bg(colors.sunken())
            .child(header)
            .child(list)
            .children(agents)
            .child(self.footer(false, colors, sizes, window, cx))
            .into_any_element()
    }

    fn footer(
        &self,
        vertical: bool,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .flex()
            .flex_none()
            .when(vertical, |f| {
                f.flex_col().items_center().gap(sizes.spacing(3))
            })
            .when(!vertical, |f| f.gap(sizes.spacing(1)))
            .px(sizes.spacing(3))
            .py(sizes.spacing(3))
            .child(
                self.header_button("sidebar-settings", "gearshape", colors, sizes, window)
                    .tooltip(text_tip(
                        vec![super::keys::hint(
                            cx,
                            tr("Workspace Settings"),
                            super::model::keymap::Shortcut::WorkspaceSettings,
                        )],
                        colors,
                    ))
                    // 워크스페이스 설정 탭. 앱 전체 설정은 그 탭의 General 에서 연다.
                    .on_click(cx.listener(|view, _, _, cx| view.open_settings_tab(cx))),
            )
            .into_any_element()
    }

    /// 접힌 사이드바: 프로젝트 아이콘 열. 누르면 그 프로젝트로.
    fn icon_rail(
        &self,
        width: f32,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ungrouped = tr("Ungrouped");
        let sections =
            self.sidebar
                .sections(&self.projects, &self.home, "", &|_| Vec::new(), &ungrouped);
        let mut order: Vec<String> = self
            .projects
            .projects
            .iter()
            .filter(|p| self.projects.is_home(&p.path, &self.home))
            .map(|p| p.path.clone())
            .collect();
        for section in &sections {
            order.extend(section.members.iter().cloned());
        }
        let index = self.folder_index();
        let items = order
            .into_iter()
            .filter_map(|path| self.projects.get(&path).cloned())
            .map(|project| {
                let current =
                    self.is_current(&project.path, &index) && !self.showing_connection_tab();
                let path = project.path.clone();
                div()
                    .id(SharedString::from(format!("rail-{path}")))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(sizes.px(RAIL_ITEM))
                    .rounded(sizes.px(9.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(colors.hover))
                    .when(current, |r| r.border(px(1.5)).border_color(colors.accent))
                    .on_click(cx.listener(move |view, _, _, cx| view.switch_to_project(&path, cx)))
                    .child(self.project_icon(
                        &project,
                        self.project_activity(&project.path, &index),
                        colors,
                        sizes,
                        window,
                    ))
            });
        div()
            .flex()
            .flex_col()
            .items_center()
            .flex_none()
            .w(px(width))
            .h_full()
            .pt(sizes.px(base::TITLE_BAR + 4.0))
            .bg(colors.sunken())
            // 접힌 사이드바에서는 검색 대신 빠른 프로젝트 전환.
            .child(
                self.header_button(
                    "sidebar-quick-switch",
                    "magnifyingglass",
                    colors,
                    sizes,
                    window,
                )
                .mb(sizes.spacing(2))
                .tooltip(text_tip(
                    vec![super::keys::hint(
                        cx,
                        tr("Switch to Project…"),
                        super::model::keymap::Shortcut::SwitchProject,
                    )],
                    colors,
                ))
                .on_click(cx.listener(|view, _, window, cx| {
                    view.open_project_switcher(window, cx);
                })),
            )
            .child(
                div()
                    .id("sidebar-rail")
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(sizes.spacing(1))
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .children(items)
                    // 접힌 열에서는 Agents 섹션이 배지만 남는다.
                    .children(self.agents_rail_items(colors, sizes, cx)),
            )
            .child(self.footer(true, colors, sizes, window, cx))
            .into_any_element()
    }

    pub(super) fn sidebar_panel(
        &mut self,
        width: f32,
        colors: &UiColors,
        sizes: Sizes,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // 처음 그릴 때와 프로젝트를 더한 뒤: 아직 모르는 프로젝트의 폴더 구성을 읽는다.
        self.load_missing_worktrees(cx);
        // Agents 섹션·아이콘 활동 표시가 이번 그리기에 같이 쓴다.
        self.agents_now = self.agent_rows();
        self.remote_agents_now = self.remote_agent_rows();
        self.sync_unseen_agents();
        self.tick_agents(cx);
        // 컨트롤룸·작성 도우미 탭이 열려 있으면 그 세션 화면을 읽는다.
        self.poll_screens(cx);
        // XITA 행이 있으면 그 하위 작업을 읽는다.
        self.poll_subagents(cx);
        if self.settings.sidebar_expanded {
            self.expanded_sidebar(width, colors, sizes, window, cx)
        } else {
            self.icon_rail(width, colors, sizes, window, cx)
        }
    }

    /// 펼친 사이드바 오른쪽 가장자리의 폭 조절 손잡이.
    pub(super) fn sidebar_resize_handle(
        &self,
        width: f32,
        sizes: Sizes,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.settings.sidebar_expanded {
            return None;
        }
        let hit = sizes.px(base::RESIZE_HANDLE_HIT);
        Some(
            div()
                .id("sidebar-resize")
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(width) - hit / 2.0)
                .w(hit)
                .cursor_col_resize()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, _, cx| {
                        cx.stop_propagation();
                        view.sidebar_resizing = true;
                        cx.notify();
                    }),
                )
                .into_any_element(),
        )
    }

    /// 폭을 끄는 동안 창 전체를 덮어 포인터를 받는 층.
    pub(super) fn sidebar_resize_layer(
        &self,
        sizes: Sizes,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.sidebar_resizing {
            return None;
        }
        let factor = sizes.factor();
        let finish = move |view: &mut Self, cx: &mut Context<Self>| {
            view.sidebar_resizing = false;
            crate::macos::UserDefaults::standard()
                .set_double(SIDEBAR_WIDTH_KEY, f64::from(view.settings.sidebar_width));
            cx.notify();
        };
        Some(
            div()
                .id("sidebar-resize-layer")
                .absolute()
                .inset_0()
                .occlude()
                .cursor_col_resize()
                .on_mouse_move(
                    cx.listener(move |view, event: &gpui::MouseMoveEvent, _, cx| {
                        if event.pressed_button != Some(MouseButton::Left) {
                            finish(view, cx);
                            return;
                        }
                        view.settings.sidebar_width =
                            resized_width(f32::from(event.position.x), factor);
                        cx.notify();
                    }),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |view, event: &gpui::MouseUpEvent, _, cx| {
                        view.settings.sidebar_width =
                            resized_width(f32::from(event.position.x), factor);
                        finish(view, cx);
                    }),
                )
                .into_any_element(),
        )
    }
}

/// 프로젝트를 목록에서만 뺀다(폴더·세션은 그대로, Home 은 빼지 않는다). 그 프로젝트와
/// 워크트리 폴더의 탭은 "기타"로 풀리고, 보던 폴더였으면 첫 프로젝트로 간다. 사이드바 기억도 지운다.
/// 창(사이드바 "목록에서 제거"·폰 요청)과 창이 없을 때의 허브(폰 요청)가 같이 쓴다. 뺐으면 true.
pub(super) fn forget_project(
    path: &str,
    home: &str,
    projects: &mut super::model::projects::ProjectList,
    sidebar: &mut super::model::sidebar::SidebarState,
    arrangement: &mut super::model::state::Arrangement,
    worktrees: &mut std::collections::HashMap<String, Vec<Folder>>,
) -> bool {
    let folders = project_folders(path, worktrees.get(path).map_or(&[], Vec::as_slice));
    if !projects.remove(path, home) {
        return false;
    }
    sidebar.forget(path);
    for folder in &folders {
        sidebar.expanded.remove(&worktree_key(folder));
    }
    worktrees.remove(path);
    let inside = |s: &str| folders.iter().any(|f| is_under(s, f));
    for tab in &mut arrangement.tabs {
        if tab.scope.as_deref().is_some_and(inside) {
            tab.scope = None;
        }
    }
    if arrangement.active_scope.as_deref().is_some_and(inside) {
        arrangement.active_scope = projects.projects.first().map(|p| p.path.clone());
    }
    true
}

/// 폴더를 품은 저장소의 루트(`git rev-parse --show-toplevel`). 저장소가 아니면 None.
pub(super) fn repository_root(folder: &std::path::Path) -> Option<PathBuf> {
    beamlink_git::repository_root(folder)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reveal_scrolls_only_as_far_as_needed() {
        // 목록 100~400, 지금 오프셋 -50.
        assert_eq!(reveal_offset(150.0, 180.0, 100.0, 400.0, -50.0), None);
        // 위로 20 가려짐 → 20 내린다(오프셋이 0 쪽으로).
        assert_eq!(reveal_offset(80.0, 110.0, 100.0, 400.0, -50.0), Some(-30.0));
        // 아래로 30 넘침 → 30 올린다.
        assert_eq!(
            reveal_offset(400.0, 430.0, 100.0, 400.0, -50.0),
            Some(-80.0)
        );
        // 목록보다 큰 행은 위 끝을 맞춘다.
        assert_eq!(
            reveal_offset(150.0, 600.0, 100.0, 400.0, -50.0),
            Some(-100.0)
        );
        assert_eq!(reveal_offset(100.0, 600.0, 100.0, 400.0, -50.0), None);
        // 경계에 딱 붙은 행은 그대로.
        assert_eq!(reveal_offset(370.0, 400.0, 100.0, 400.0, 0.0), None);
    }

    #[test]
    fn resize_clamps_and_divides_by_the_interface_size() {
        assert_eq!(resized_width(300.0, 1.0), 300.0);
        assert_eq!(resized_width(100.0, 1.0), 180.0);
        assert_eq!(resized_width(900.0, 1.0), 480.0);
        assert_eq!(resized_width(560.0, 1.4), 400.0);
    }

    /// 사이드바 놓을 곳은 다른 머신의 프로젝트 끌기를 받지 않는다(원격 머신 5단계).
    #[test]
    fn drop_targets_refuse_projects_from_another_machine() {
        let dragged = |machine: Option<&str>| DraggedProject {
            path: "/p".into(),
            name: "p".into(),
            machine: machine.map(str::to_string),
        };
        assert!(accepts_drop(&dragged(None), None));
        assert!(!accepts_drop(&dragged(Some("M1")), None));
        assert!(!accepts_drop(&dragged(None), Some("M1")));
        assert!(accepts_drop(&dragged(Some("M1")), Some("M1")));
        assert!(!accepts_drop(&dragged(Some("M1")), Some("M2")));
        // 다른 종류의 끌기(파일 등)는 받지 않는다.
        assert!(!accepts_drop(&"file".to_string(), None));
    }

    #[test]
    fn folder_containment_needs_a_separator() {
        assert!(is_under("/r/app", "/r/app"));
        assert!(is_under("/r/app/src", "/r/app"));
        assert!(!is_under("/r/apple", "/r/app"));
    }

    #[test]
    fn a_folder_inside_a_repository_resolves_to_its_root() {
        let dir = std::env::temp_dir().join(format!("bl-repo-root-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub/deeper")).unwrap();
        let init = std::process::Command::new("/usr/bin/git")
            .arg("-C")
            .arg(&dir)
            .args(["init", "-q"])
            .status()
            .unwrap();
        assert!(init.success());
        let root = repository_root(&dir.join("sub/deeper")).unwrap();
        assert_eq!(
            std::fs::canonicalize(root).unwrap(),
            std::fs::canonicalize(&dir).unwrap()
        );
        assert!(repository_root(&std::env::temp_dir().join("bl-not-a-repo-xyz")).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
