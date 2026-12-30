//! 오른쪽 파일 패널(files). 네이티브 GPUI 트리(트리 네이티브).
//!
//! - 모델은 [`super::model::file_tree`]. 여기는 그리기·입력·파일 작업·감시·git 상태 연결.
//! - 목록은 `uniform_list` — 보이는 행만 그린다(대형 트리).
//! - 감시: FSEvents 콜백(백그라운드 큐)이 대기열에 쌓고, 패널이 열린 동안 창 작업이 0.25초마다 꺼내
//!   펼친 폴더만 다시 읽는다. git 상태는 필요할 때만 백그라운드에서 다시 읽는다(앱의 허브 펌프와 같은 방식).
//! - 패널을 닫으면 상태(감시기·작업 포함)를 버린다.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use beamlink_git::files::Root;
use beamlink_git::status::FileState;
use beamlink_host::macos::fsevents::{DirectoryWatcher, FolderChanges};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, ClickEvent, Context, DragMoveEvent, Entity, FocusHandle,
    Focusable as _, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, ParentElement as _, ScrollStrategy, StatefulInteractiveElement as _,
    Styled as _, Task, UniformListScrollHandle, Window, div, img, px, uniform_list,
};

use super::context_menu::MenuBuilder;
use super::dialog::PromptPurpose;
use super::model::file_tree::{
    self, FileTree, Node, Row, drop_folder, movable, rename_selection_end,
};
use super::model::icon_theme::IconTheme;
use super::model::layout::{Node as LayoutNode, PaneContent};
use super::model::state::Tab;
use super::project_sidebar::text_tip;
use super::settings::{FILES_FOLLOW_TERMINAL_KEY, FILES_PANEL_OPEN_KEY, GIT_PANEL_OPEN_KEY};
use super::style::colors::UiColors;
use super::style::metrics::{Sizes, base};
use super::view::{WorkspaceView, glyph};
use crate::l10n::tr;
use crate::remote::fs::{ProjectFs, RemoteSource};
use crate::text_field::{TextField, TextFieldEvent};

/// 행 높이.
const ROW_HEIGHT: f32 = 22.0;
/// 스크롤 막대 폭·최소 길이(pt).
const SCROLLBAR_WIDTH: f32 = 6.0;
const SCROLLBAR_MIN: f32 = 24.0;

/// 스크롤 막대 손잡이(위치, 길이). 보이는 높이 `viewport`, 더 내려갈 수 있는 최대 거리 `max`, 지금 내려간
/// 거리 `scrolled`(모두 px). 넘칠 게 없으면 None.
fn scroll_thumb(viewport: f32, max: f32, scrolled: f32, min_len: f32) -> Option<(f32, f32)> {
    if viewport <= 0.0 || max < 1.0 {
        return None;
    }
    let len = (viewport * viewport / (viewport + max))
        .max(min_len)
        .min(viewport);
    let top = (scrolled.clamp(0.0, max) / max) * (viewport - len);
    Some((top, len))
}

/// 깊이 한 단계 들여쓰기.
const INDENT: f32 = 12.0;
/// 감시 대기열을 꺼내는 간격.
const PUMP_INTERVAL: Duration = Duration::from_millis(250);
/// FSEvents 묶기(현행 0.3초).
const WATCH_LATENCY: Duration = Duration::from_millis(300);
/// 원격 트리: 패널이 보일 때 펼친 폴더를 다시 읽는 간격(감시 대신).
const REMOTE_POLL: Duration = Duration::from_secs(3);
/// 타입 점프 글자를 이어 붙이는 시간.
const TYPE_JUMP_WINDOW: Duration = Duration::from_millis(800);

/// 열린 파일 패널의 상태.
pub struct FilesPanel {
    /// 보여 달라고 한 폴더(비교용, 정규화 전).
    pub target: String,
    /// 출처: "terminal" 또는 "folder".
    pub kind: &'static str,
    pub tree: FileTree,
    fs: ProjectFs,
    /// 원격 범위의 트리면 그 출처(원격 머신 6·7단계). None = 이 Mac.
    remote: Option<RemoteSource>,
    /// 원격 트리: 다시 읽을 폴더(백그라운드에서 꺼내 읽는다).
    pending: Vec<String>,
    /// 원격 트리: 목록 읽기가 도는 중(한 번에 한 묶음).
    listing: bool,
    /// 원격 트리: 마지막으로 보이는 폴더를 다시 읽은 때.
    polled: Instant,
    _watcher: Option<DirectoryWatcher>,
    inbox: Arc<Mutex<Vec<FolderChanges>>>,
    _pump: Option<Task<()>>,
    git_task: Option<Task<()>>,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    typed: (String, Option<Instant>),
    /// 마지막 파일 작업 오류(패널 아래에 보인다).
    pub error: Option<String>,
    /// 행 자리 이름 편집 칸(F2·우클릭 이름 바꾸기).
    rename: Option<InlineRename>,
    /// 끄는 동안 놓을 폴더("" = 루트). None = 놓을 수 없는 자리.
    drop_target: Option<String>,
    /// 끄는 동안 닫힌 폴더 위에 머물면 펼친다(폴더, 대기 작업).
    spring: Option<(String, Task<()>)>,
    /// 이번 움직임의 포인터 자리: None = 패널 밖, Some(None) = 빈 곳, Some(Some(행)) = 그 행 위.
    drag_hover: Option<Option<Row>>,
    /// 이번 움직임의 결정을 이미 미뤄 두었다.
    drag_settle: bool,
    /// 끄는 항목들(놓을 수 있는지 가늠용).
    drag_paths: Vec<String>,
    /// 이름 편집 칸을 닫은 뒤 키보드를 되돌릴 곳(되돌릴 곳, 닫은 칸).
    refocus: Option<(FocusHandle, FocusHandle)>,
    /// 스크롤 막대를 끄는 중(누른 포인터 y, 그때 내려간 거리 px).
    scroll_drag: Option<(f32, f32)>,
}

/// 행 자리 이름 편집 칸.
struct InlineRename {
    /// 바꿀 항목(루트 기준 상대).
    path: String,
    field: Entity<TextField>,
    /// 열기 전 키보드 자리(닫으면 되돌린다).
    restore: Option<FocusHandle>,
    /// 이름 바꾸기가 진행 중(두 번 확정 막기).
    busy: bool,
    /// 마지막 확정 오류(칸 아래에 보인다).
    error: Option<String>,
}

/// 트리 행을 끄는 값. 실제로 옮길 항목은 놓을 때 지금 선택에서 정한다(누른 행이 선택 안이면 선택 전체).
#[derive(Debug, Clone)]
pub struct DraggedFiles {
    /// 누른 행(루트 기준 상대).
    pub path: String,
    /// 따라다니는 이름표.
    pub label: String,
}

/// 행 하나를 그리는 데 필요한 표시 상태.
struct RowLook {
    selected: bool,
    /// 끌어 놓을 자리로 강조.
    drop: bool,
    /// 밝은 외관(아이콘 테마의 light 절).
    light: bool,
    font: f32,
}

/// 끄는 동안 닫힌 폴더 위에 머물면 펼치는 시간.
const SPRING_OPEN: Duration = Duration::from_millis(650);

/// 파일을 여는 방식(미리보기 탭).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenMode {
    /// 트리 한 번 누름: 미리보기 탭(손대지 않은 미리보기 탭이 있으면 그 탭을 바꿔 쓴다).
    Preview,
    /// 트리 두 번 누름: 고정 탭.
    Keep,
    /// ⌘P·검색 결과: 늘 새 탭(그 탭이 새 미리보기 탭이 된다 — 다른 탭을 바꿔 쓰지 않는다).
    Fresh,
}

/// git 상태 색(현행 `GitFileState.color`).
fn state_color(state: Option<FileState>, colors: &UiColors) -> gpui::Hsla {
    match state {
        Some(FileState::Conflicted | FileState::Deleted) => colors.danger,
        Some(FileState::Modified | FileState::TypeChanged) => colors.warning,
        Some(FileState::Added | FileState::Untracked) => colors.diff_added,
        Some(FileState::Renamed) => colors.accent,
        Some(FileState::Ignored) => colors.fg_dim,
        None => colors.fg,
    }
}

/// 상태 글자(현행 배지).
fn state_badge(state: Option<FileState>) -> &'static str {
    match state {
        Some(FileState::Conflicted) => "!",
        Some(FileState::Deleted) => "D",
        Some(FileState::Modified) => "M",
        Some(FileState::TypeChanged) => "T",
        Some(FileState::Added) => "A",
        Some(FileState::Untracked) => "U",
        Some(FileState::Renamed) => "R",
        Some(FileState::Ignored) | None => "",
    }
}

/*
 * 파일 이름 → 아이콘(SF Symbol). 흔한 종류만 나누고 나머지는 문서.
 *
 * 변경 전 정책 - 폴더는 이름과 무관하게 모두 폴더 아이콘(펼침이면 채운 폴더)이었다.
 * 변경 후 정책 - 의존성·빌드 산출물 폴더(node_modules·.build·build·dist·target·.gradle·Pods·DerivedData,
 *   대소문자 무관)는 상자 아이콘(`shippingbox`). 나머지 폴더는 전과 같다.
 * 변경 이유 - 현행 Swift `FileIconCatalog` 와 같게(`testFileIconsCoverCommonCases` 의 `node_modules` 특례). 손으로
 *   고칠 일이 없는 폴더를 트리에서 한눈에 가른다.
 * 영향 범위 - 파일 패널 트리의 그 이름 폴더 아이콘만. 펼치기·정렬·숨김 규칙은 그대로다.
 */
pub fn file_symbol(name: &str, is_dir: bool, expanded: bool) -> &'static str {
    if is_dir {
        let lower = name.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "node_modules"
                | ".build"
                | "build"
                | "dist"
                | "target"
                | ".gradle"
                | "pods"
                | "deriveddata"
        ) {
            return "shippingbox";
        }
        return if expanded { "folder.fill" } else { "folder" };
    }
    let lower = name.to_ascii_lowercase();
    let ext = lower.rsplit_once('.').map_or("", |(_, e)| e);
    match ext {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "heic" | "svg" | "ico" | "icns" => "photo",
        "md" | "markdown" | "txt" | "rtf" => "doc.text",
        "pdf" => "doc.richtext",
        "json" | "toml" | "yaml" | "yml" | "plist" | "xml" | "lock" => "curlybraces",
        "sh" | "zsh" | "bash" | "fish" => "terminal",
        "zip" | "gz" | "tar" | "tgz" | "xz" | "dmg" => "doc.zipper",
        "rs" | "swift" | "js" | "mjs" | "ts" | "tsx" | "jsx" | "py" | "go" | "kt" | "java"
        | "c" | "h" | "cc" | "cpp" | "m" | "rb" | "css" | "html" | "vue" | "zig" => {
            "chevron.left.forwardslash.chevron.right"
        }
        _ => "doc",
    }
}

fn join(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.to_string()
    } else {
        format!("{folder}/{name}")
    }
}

fn parent(path: &str) -> &str {
    path.rfind('/').map_or("", |i| &path[..i])
}

/// `folder` 가 `path` 를 품는가(같은 경로 포함, `/a/b` 는 `/a/bc` 를 품지 않는다).
fn folder_contains(folder: &str, path: &str) -> bool {
    let folder = folder.trim_end_matches('/');
    path == folder
        || path
            .strip_prefix(folder)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// 파일 패널이 시작할 폴더와 그 출처("terminal"·"folder"). 따라가기가 켜져 있고 터미널 폴더가 지금 폴더 안에
/// 실제 폴더로 있으면 그 폴더, 아니면 지금 폴더(프로젝트 루트). 정책 설명은 `files_target`.
pub fn files_base(folder: &str, follow: bool, cwd: Option<&str>) -> (String, &'static str) {
    let base = folder.trim_end_matches('/');
    match cwd {
        Some(cwd)
            if follow
                && (cwd == base || cwd.starts_with(&format!("{base}/")))
                && std::path::Path::new(cwd).is_dir() =>
        {
            (cwd.to_string(), "terminal")
        }
        _ => (folder.to_string(), "folder"),
    }
}

/// 파일 하나를 열 때 할 일(순수 결정 — [`plan_open`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenPlan {
    /// 그 파일을 보는 페인이 이미 있다 — 그 탭·페인으로 간다.
    Existing {
        tab: beamlink_protocol::Uuid,
        pane: beamlink_protocol::Uuid,
    },
    /// 손대지 않은 미리보기 탭의 파일만 바꾼다.
    Replace {
        tab: beamlink_protocol::Uuid,
        pane: beamlink_protocol::Uuid,
    },
    /// 새 탭(고정이 아니면 그 탭이 새 미리보기 탭).
    New,
}

/// 미리보기 탭으로 바꿔 쓸 수 있는 탭의 에디터 페인: 아직 있고, 페인이 에디터 하나뿐이고, 같은 소속 폴더.
pub fn reusable_preview(
    tabs: &[Tab],
    preview_tab: Option<beamlink_protocol::Uuid>,
    scope: Option<&str>,
) -> Option<(beamlink_protocol::Uuid, beamlink_protocol::Uuid)> {
    let id = preview_tab?;
    let tab = tabs.iter().find(|t| t.id == id)?;
    if tab.scope.as_deref() != scope {
        return None;
    }
    match tab.root.leaves().as_slice() {
        [(pane, PaneContent::Editor { .. })] => Some((id, *pane)),
        _ => None,
    }
}

/// 파일 열기 결정(정책은 `open_file_as`): 같은 파일 페인 → 그리로, 미리보기 모드면 손대지 않은 미리보기 탭 바꿔
/// 쓰기, 아니면 새 탭. `active` = 사이드바 지금 폴더(같은 파일 페인을 찾을 때 먼저 본다), `scope` = 파일의 소속 폴더.
pub fn plan_open(
    tabs: &[Tab],
    active: Option<&str>,
    scope: Option<&str>,
    preview_tab: Option<beamlink_protocol::Uuid>,
    content: &PaneContent,
    mode: OpenMode,
) -> OpenPlan {
    if let Some((tab, pane)) = super::git_surfaces::find_diff(tabs, active, content) {
        return OpenPlan::Existing { tab, pane };
    }
    if mode == OpenMode::Preview
        && let Some((tab, pane)) = reusable_preview(tabs, preview_tab, scope)
    {
        return OpenPlan::Replace { tab, pane };
    }
    OpenPlan::New
}

/// 트리에서 여는 방식: "편집하기 전까지 지금 탭에서 열기"(`workspace.filesReuseTab`)가 꺼져 있으면 한 번 누름도 고정.
pub fn tree_open_mode(mode: OpenMode, reuse_tab: bool) -> OpenMode {
    if mode == OpenMode::Preview && !reuse_tab {
        OpenMode::Keep
    } else {
        mode
    }
}

/// 에디터 페인 자리 이름.
pub fn editor_key(pane: beamlink_protocol::Uuid) -> String {
    format!("editor:{pane}")
}

/// 새 이름이 쓸 만한지(경로 구분자·NUL·`.`·`..` 금지).
pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains('/') && !name.contains('\0')
}

impl WorkspaceView {
    /*
     * 파일 패널이 보여 줄 폴더
     *
     * 변경 전 정책 - 현행 Files 화면은 사이드바에서 고른 폴더(프로젝트·워크트리)의 트리만 보였다.
     * 변경 후 정책 - 설정 `workspace.filesFollowTerminal`(기본 켬)이면 포커스 터미널의 작업 폴더가 지금 폴더 안에
     *   있을 때 그 폴더에서 시작한다. 지금 폴더 밖이거나 터미널이 없으면 지금 폴더(프로젝트 루트)로 돌아간다.
     *   끄면 늘 지금 폴더.
     * 변경 이유 - 파일 트리가 터미널 폴더를 따라가게(기본 켬), 프로젝트 밖이면 폴백.
     * 영향 범위 - 파일 패널의 루트. git 패널의 추종은 저장소 꼭대기를 따르는 별도 규칙이다.
     * 에디터처럼 터미널 아닌 페인이 포커스면 마지막 터미널 폴더를 유지한다
     *   (`follow_cwd`). 터미널 폴더가 폴더로 없으면(지워짐 등) 프로젝트 루트로 돌아간다 — 전에는 그 폴더를 열지 못해
     *   패널이 비었다.
     */
    fn files_target(&mut self) -> Option<(String, &'static str)> {
        // 원격 범위(머신·Connection)는 그 범위 폴더가 루트다(터미널 추종은 이 Mac 경로라 쓰지 않는다).
        if let Some((_, folder)) = self.active_remote() {
            return Some((folder, "folder"));
        }
        let folder = self
            .arrangement
            .active_scope
            .clone()
            .filter(|s| !s.is_empty())?;
        let follow = self.settings.files_follow_terminal;
        let cwd = if follow {
            self.focused_terminal_cwd()
        } else {
            None
        };
        Some(files_base(&folder, follow, cwd.as_deref()))
    }

    /*
     * 오른쪽 패널 전환 시 상태 유지 (사용자 요청 2026-12-08)
     *
     * 변경 전 정책 - files 패널을 닫거나 git 패널로 전환하면 `self.files = None` 으로 트리 상태(펼친 폴더·선택·스크롤)와
     *   검색 화면을 모두 버려, 다시 열 때마다 처음부터 펼쳐야 했다.
     * 변경 후 정책 - 패널을 숨겨도 `self.files` 와 `find_open` 을 유지해 files ↔ git 을 오가도 보던 트리·스크롤·검색
     *   상태가 그대로 남는다. 대상 폴더가 바뀔 때만 `ensure_files` 가 새 트리를 만든다.
     * 변경 이유 - files 와 git 패널을 번갈아 보면서 작업할 때 맥락이 끊기지 않게.
     * 영향 범위 - 오른쪽 files/git 패널 전환. 폴더 전환 시 트리 교체 규칙은 그대로.
     */
    pub(super) fn set_files_panel(&mut self, open: bool, cx: &mut Context<Self>) {
        self.settings.files_panel_open = open;
        let defaults = crate::macos::UserDefaults::standard();
        defaults.set_bool(FILES_PANEL_OPEN_KEY, open);
        if open && self.settings.git_panel_open {
            self.settings.git_panel_open = false;
            defaults.set_bool(GIT_PANEL_OPEN_KEY, false);
        }
        cx.notify();
    }

    /// 터미널 폴더 따라가기 켜기·끄기.
    pub(super) fn set_files_follow(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.files_follow_terminal = on;
        crate::macos::UserDefaults::standard().set_bool(FILES_FOLLOW_TERMINAL_KEY, on);
        cx.notify();
    }

    /// 아이콘 테마 저장 폴더(상태 폴더 `icon-themes/`). 상태 폴더가 없으면 None.
    fn icon_theme_store(&self) -> Option<std::path::PathBuf> {
        self.state_dir
            .as_ref()
            .map(|dir| dir.join(super::model::icon_theme::DIR_NAME))
    }

    /// 처음 한 번 테마 목록과 고른 테마를 읽는다.
    pub(super) fn ensure_icon_themes(&mut self, cx: &mut Context<Self>) {
        if !self.icon_themes_loaded {
            self.icon_themes_loaded = true;
            self.reload_icon_themes(cx);
        }
    }

    /// 테마 목록과 고른 테마를 백그라운드에서 다시 읽는다.
    fn reload_icon_themes(&mut self, cx: &mut Context<Self>) {
        let Some(store) = self.icon_theme_store() else {
            self.icon_theme = None;
            return;
        };
        let id = self.settings.files_icon_theme.clone();
        let work = cx.background_executor().spawn(async move {
            use super::model::icon_theme;
            let list = icon_theme::list_saved(&store);
            let theme = (id != icon_theme::BUILTIN_ID)
                .then(|| icon_theme::load(&store, &id))
                .flatten();
            (id, list, theme)
        });
        cx.spawn(async move |view, cx| {
            let (id, list, theme) = work.await;
            let _ = view.update(cx, |view, cx| {
                view.icon_themes = list;
                // 읽는 사이 다른 테마를 골랐으면 버린다.
                if view.settings.files_icon_theme == id {
                    view.icon_theme = theme.map(std::sync::Arc::new);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 아이콘 테마를 고른다(빈 id = 내장 SF Symbol 세트).
    pub(super) fn select_icon_theme(&mut self, id: &str, cx: &mut Context<Self>) {
        self.settings.files_icon_theme = id.to_string();
        crate::macos::UserDefaults::standard()
            .set_string(super::settings::FILES_ICON_THEME_KEY, id);
        if id == super::model::icon_theme::BUILTIN_ID {
            self.icon_theme = None;
        }
        self.reload_icon_themes(cx);
        cx.notify();
    }

    /// `.vsix` 를 골라 가져온다(검사·저장은 백그라운드). 가져온 첫 테마를 고른다.
    pub(super) fn import_icon_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(store) = self.icon_theme_store() else {
            self.show_notice(tr("Couldn't save the icon theme."), None, cx);
            return;
        };
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr("Import").into()),
        });
        cx.spawn_in(window, async move |view, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let result = cx
                .background_executor()
                .spawn(async move { super::model::icon_theme::import_vsix(&path, &store) })
                .await;
            let _ = view.update(cx, |view, cx| match result {
                Ok(themes) => {
                    let icons: usize = themes.iter().map(|t| t.icons).sum();
                    let dropped: usize = themes.iter().map(|t| t.dropped).sum();
                    let names: Vec<&str> = themes.iter().map(|t| t.label.as_str()).collect();
                    let names = names.join(", ");
                    let body = crate::l10n::trf(
                        "%@ icons, %@ skipped",
                        &[&icons.to_string(), &dropped.to_string()],
                    );
                    view.show_notice(crate::l10n::trf("Imported %@", &[&names]), Some(body), cx);
                    if let Some(first) = themes.first() {
                        view.select_icon_theme(&first.id, cx);
                    }
                }
                Err(e) => {
                    let detail = (!e.detail.is_empty()).then_some(e.detail);
                    view.show_notice(tr(e.reason), detail, cx);
                }
            });
        })
        .detach();
    }

    /// 가져온 테마를 지운다(그 테마를 쓰고 있었으면 내장 세트로).
    pub(super) fn remove_icon_theme(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(store) = self.icon_theme_store() else {
            return;
        };
        if self.settings.files_icon_theme == id {
            self.select_icon_theme(super::model::icon_theme::BUILTIN_ID, cx);
        }
        let work = cx.background_executor().spawn({
            let id = id.clone();
            async move { super::model::icon_theme::remove(&store, &id) }
        });
        cx.spawn(async move |view, cx| {
            let result = work.await;
            let _ = view.update(cx, |view, cx| {
                if let Err(e) = result {
                    view.show_notice(
                        tr("Couldn't remove the icon theme"),
                        Some(e.to_string()),
                        cx,
                    );
                }
                view.reload_icon_themes(cx);
            });
        })
        .detach();
    }

    /// 보여 줄 폴더가 바뀌었으면 패널 상태를 새로 만든다(그리기 전에 부른다).
    /*
     * 원격 파일 트리 (원격 머신 6·7단계)
     *
     * 변경 전 정책 - 파일 패널은 이 Mac 폴더만 열었다(원격 범위에서는 패널이 비었다).
     * 변경 후 정책 - 원격 범위면 그 출처의 트리 공급(`Machines::backend` → 원격 머신 `files.*` 트리 verb 또는 ssh)으로
     *   연다. 목록은 UI 스레드 밖에서 읽는다: 다시 읽을 폴더를 대기열에 넣고 0.25초 일감이 한 묶음씩 백그라운드로
     *   읽어 채운다. 감시(FSEvents)는 없고, 패널이 보이는 동안만 3초마다 펼친 폴더를 다시 읽는다(보이지 않으면
     *   멈춘다 — 자원 최소). 머신·Connection 을 지웠거나 원격 머신이 붙어 있지 않으면 오류 줄을 보인다.
     * 변경 이유 - 원격에서도 파일 트리가 로컬과 같게(사용자 확정), 원격 호출은 UI 스레드 밖.
     * 영향 범위 - 원격 범위의 파일 패널. 이 Mac 폴더는 전과 같다(바로 읽기·감시).
     */
    fn ensure_files(&mut self, cx: &mut Context<Self>) {
        let Some((target, kind)) = self.files_target() else {
            self.files = None;
            return;
        };
        let remote = self.active_remote();
        let source = remote.as_ref().map(|(s, _)| s.clone());
        if let Some(panel) = &mut self.files
            && panel.target == target
            && panel.remote == source
        {
            panel.kind = kind;
            return;
        }
        if let Some((source, folder)) = remote {
            let backend = self
                .machines()
                .and_then(|machines| machines.backend(&source, &folder));
            let Some(backend) = backend else {
                self.files = None;
                return;
            };
            let fs = crate::remote::fs::remote_tree(&backend);
            let tree = FileTree::new(folder.trim_end_matches('/').to_string());
            let pump = cx.spawn(async move |view, cx| {
                loop {
                    cx.background_executor().timer(PUMP_INTERVAL).await;
                    if view
                        .update(cx, |view, cx| view.pump_remote_files(cx))
                        .is_err()
                    {
                        return;
                    }
                }
            });
            self.files = Some(self.new_files_panel(
                target,
                kind,
                tree,
                fs,
                Some(source),
                None,
                Some(pump),
                cx,
            ));
            if let Some(panel) = &mut self.files {
                panel.pending.push(String::new());
            }
            self.refresh_file_git(cx);
            self.ensure_icon_themes(cx);
            return;
        }
        let Ok(root_fs) = Root::open(&target) else {
            self.files = None;
            return;
        };
        let root = root_fs.path().display().to_string();
        let fs = ProjectFs::Local(root_fs);
        let mut tree = FileTree::new(root.clone());
        let error = match fs.list("") {
            Ok(entries) => {
                tree.set_children("", Some(entries.iter().map(Node::from).collect()));
                None
            }
            Err(e) => Some(e.to_string()),
        };
        let inbox: Arc<Mutex<Vec<FolderChanges>>> = Arc::default();
        let sink = inbox.clone();
        let watcher = DirectoryWatcher::start(&root, WATCH_LATENCY, move |changes| {
            sink.lock().unwrap_or_else(|e| e.into_inner()).push(changes);
        });
        let pump_inbox = inbox.clone();
        let pump = cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor().timer(PUMP_INTERVAL).await;
                let batch: Vec<FolderChanges> =
                    std::mem::take(&mut *pump_inbox.lock().unwrap_or_else(|e| e.into_inner()));
                if batch.is_empty() {
                    continue;
                }
                if view
                    .update(cx, |view, cx| view.apply_file_changes(batch, cx))
                    .is_err()
                {
                    return;
                }
            }
        });
        let mut panel = self.new_files_panel(target, kind, tree, fs, None, watcher, Some(pump), cx);
        panel.inbox = inbox;
        panel.error = error;
        self.files = Some(panel);
        self.refresh_file_git(cx);
        self.ensure_icon_themes(cx);
    }

    #[allow(clippy::too_many_arguments, reason = "one panel state")]
    fn new_files_panel(
        &self,
        target: String,
        kind: &'static str,
        tree: FileTree,
        fs: ProjectFs,
        remote: Option<RemoteSource>,
        watcher: Option<DirectoryWatcher>,
        pump: Option<Task<()>>,
        cx: &mut Context<Self>,
    ) -> FilesPanel {
        FilesPanel {
            target,
            kind,
            tree,
            fs,
            remote,
            pending: Vec::new(),
            listing: false,
            polled: Instant::now(),
            _watcher: watcher,
            inbox: Arc::default(),
            _pump: pump,
            git_task: None,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            typed: (String::new(), None),
            error: None,
            rename: None,
            drop_target: None,
            spring: None,
            drag_hover: None,
            drag_settle: false,
            drag_paths: Vec::new(),
            refocus: None,
            scroll_drag: None,
        }
    }

    /*
     * 원격 트리 읽기 일감 (원격 머신 6·7단계)
     *
     * 변경 전 정책 - (새 기능) 원격 트리가 없었다.
     * 변경 후 정책 - 0.25초마다: 도는 읽기가 없고 대기열이 있으면 그 폴더들을 백그라운드에서 한 묶음 읽어 채운다.
     *   대기열이 비었고 패널이 보이며(파일 패널 열림·검색 화면 아님) 3초가 지났으면 읽어 둔 폴더를 모두 대기열에 넣고
     *   git 색도 다시 읽는다. 패널이 보이지 않으면 아무것도 부르지 않는다.
     * 변경 이유 - 원격은 감시가 없으므로 보이는 동안만 짧게 다시 읽는다(자원 최소).
     * 영향 범위 - 원격 범위 파일 패널.
     */
    fn pump_remote_files(&mut self, cx: &mut Context<Self>) {
        let visible = self.settings.files_panel_open && !self.find_open && !self.settings_active();
        let Some(panel) = &mut self.files else { return };
        if panel.remote.is_none() || panel.listing {
            return;
        }
        if panel.pending.is_empty() {
            if !visible || panel.polled.elapsed() < REMOTE_POLL {
                return;
            }
            panel.polled = Instant::now();
            panel.pending = panel.tree.loaded_folders();
            if panel.pending.is_empty() {
                panel.pending.push(String::new());
            }
            self.refresh_file_git(cx);
            let Some(panel) = &mut self.files else { return };
            return Self::start_remote_listing(panel, cx);
        }
        Self::start_remote_listing(panel, cx);
    }

    fn start_remote_listing(panel: &mut FilesPanel, cx: &mut Context<Self>) {
        let folders = std::mem::take(&mut panel.pending);
        if folders.is_empty() {
            return;
        }
        panel.listing = true;
        let (fs, base) = (panel.fs.clone(), panel.target.clone());
        let work = cx.background_executor().spawn(async move {
            folders
                .into_iter()
                .map(|folder| {
                    let listed = fs.list(&folder);
                    (folder, listed)
                })
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |view, cx| {
            let listed = work.await;
            let _ = view.update(cx, |view, cx| {
                let Some(panel) = &mut view.files else { return };
                if panel.target != base {
                    return;
                }
                panel.listing = false;
                let mut error = None;
                for (folder, result) in listed {
                    match result {
                        Ok(entries) => panel
                            .tree
                            .set_children(&folder, Some(entries.iter().map(Node::from).collect())),
                        Err(e) => {
                            // 지워진 하위 폴더는 비우고, 루트를 못 읽으면 오류 줄로 보인다.
                            if folder.is_empty() {
                                error = Some(e.to_string());
                            } else {
                                panel.tree.set_children(&folder, None);
                            }
                        }
                    }
                }
                if error.is_some() || panel.error.is_none() {
                    panel.error = error;
                }
                // 펼쳐 두었는데 아직 안 읽은 폴더(옮긴 폴더 등)를 이어서 읽는다.
                for folder in panel.tree.unloaded_expanded() {
                    if !panel.pending.contains(&folder) {
                        panel.pending.push(folder);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 감시 변경 반영: 읽어 둔 폴더만 다시 읽고, 필요하면 git 상태도.
    fn apply_file_changes(&mut self, batch: Vec<FolderChanges>, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.files else { return };
        let rescan = batch.iter().any(|c| c.rescan);
        let paths: Vec<String> = batch.into_iter().flat_map(|c| c.paths).collect();
        let refresh = panel.tree.refresh_for(&paths, rescan);
        for folder in &refresh.folders {
            Self::reload_folder(panel, folder);
        }
        if refresh.git {
            self.refresh_file_git(cx);
        }
        cx.notify();
    }

    /// 그 폴더를 다시 읽는다. 원격 트리는 대기열에 넣고 일감이 백그라운드에서 읽는다(UI 스레드에서 원격을 부르지 않게).
    fn reload_folder(panel: &mut FilesPanel, folder: &str) {
        if panel.fs.is_remote() {
            if !panel.pending.iter().any(|f| f == folder) {
                panel.pending.push(folder.to_string());
            }
            return;
        }
        let nodes = panel
            .fs
            .list(folder)
            .ok()
            .map(|entries| entries.iter().map(Node::from).collect());
        panel.tree.set_children(folder, nodes);
    }

    /// git 상태를 백그라운드에서 다시 읽는다. 트리 루트가 저장소 안 하위 폴더면 그 아래 경로만, 접두어를 떼서 넣는다.
    fn refresh_file_git(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.files else { return };
        let root = panel.tree.root.clone();
        // 이 Mac 은 로컬 git, 원격은 그 출처의 git(원격 머신 `files.gitStatus`·Connection ssh git) — 같은 규칙.
        let fs = panel.fs.clone();
        let work = cx
            .background_executor()
            .spawn(async move { fs.decorations().map(|decorations| (root, decorations)) });
        panel.git_task = Some(cx.spawn(async move |view, cx| {
            let result = work.await;
            let _ = view.update(cx, |view, cx| {
                let Some(panel) = &mut view.files else { return };
                match result {
                    Some((root, decorations)) if root == panel.tree.root => {
                        panel.tree.set_decorations(decorations)
                    }
                    Some(_) => {}
                    None => panel.tree.set_decorations(Default::default()),
                }
                cx.notify();
            });
        }));
    }

    /// 에디터 페인 본문(웹 표면 `editor.html`). 문맥 = 파일 경로·테마·갈 줄({line, n} — n 이 바뀔 때만 페이지가 옮긴다).
    pub(super) fn editor_surface(
        &self,
        pane: beamlink_protocol::Uuid,
        path: &str,
        remote: Option<&(crate::remote::fs::RemoteSource, String)>,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
    ) -> AnyElement {
        use beamlink_protocol::Json;
        let goto = self
            .editor_jumps
            .get(&pane)
            .map_or(Json::Null, |(line, n)| {
                Json::Object(vec![
                    ("line".into(), Json::Number(line.to_string())),
                    ("n".into(), Json::Number(n.to_string())),
                ])
            });
        let mut fields = vec![
            ("path".into(), Json::String(path.to_string())),
            ("goto".into(), goto),
            ("theme".into(), self.ext_theme(colors, window, sizes)),
            // 에디터 설정 시트 값 — 바뀌면 모든 에디터 탭 문맥이 같이 바뀌어 바로 반영된다.
            ("config".into(), self.settings.editor_json()),
        ];
        // 원격 범위 탭의 에디터: 읽기·쓰기는 그 출처로(원격 머신 6·7단계).
        fields.extend(
            super::git_surfaces::remote_fields(remote)
                .into_iter()
                .map(|(k, v)| (k.to_string(), v)),
        );
        let ctx = Json::Object(fields);
        div()
            .size_full()
            .bg(colors.bg)
            .child(crate::ext::host::slot(
                &self.ext_slots,
                &editor_key(pane),
                crate::ext::files_api::OWNER,
                "editor.html",
                ctx,
            ))
            .into_any_element()
    }

    /// 검색 결과 등이 적어 둔 "갈 줄"을 그 페인에 건넨다.
    fn take_goto(&mut self, path: &str, pane: beamlink_protocol::Uuid) {
        if let Some(line) = self.editor_goto.remove(path) {
            self.editor_seq += 1;
            self.editor_jumps.insert(pane, (line, self.editor_seq));
        }
    }

    /// ⌘P·검색 결과·메뉴에서 파일을 연다(새 탭, 미리보기 탭을 바꿔 쓰지 않는다 — [`OpenMode::Fresh`]).
    pub(super) fn open_file(&mut self, path: String, cx: &mut Context<Self>) {
        self.open_file_as(path, OpenMode::Fresh, cx);
    }

    /*
     * 파일 열기와 미리보기 탭
     *
     * 변경 전 정책 - 파일당 탭 하나: 같은 파일을 보는 페인이 있으면 그리로, 없으면 늘 새 탭(트리는 두 번 눌러 열기).
     * 변경 후 정책 - 같은 파일 탭이 있으면 그리로 가는 것은 같다. 없을 때 트리 한 번 누름(Preview)은 손대지 않은
     *   미리보기 탭(창에 하나, 제목 기울임)이 있으면 그 탭의 파일만 바꾸고, 없으면 새 탭을 미리보기 탭으로 연다.
     *   두 번 누름(Keep)은 그 파일 탭을 고정한다(새로 열면 고정 탭). ⌘P·검색 결과(Fresh)는 늘 새 탭이고 그 탭이
     *   새 미리보기 탭이 된다. 편집하거나 탭을 두 번 누르면 고정(`keep_tab`).
     * 변경 이유 - IDE 식 미리보기 탭(손대지 않은 탭 재사용, 기울임 제목, 두 번 누름·편집으로 고정).
     * 영향 범위 - 에디터 탭. 미리보기 표시는 저장하지 않아 앱을 다시 열면 모든 탭이 고정이다.
     */
    pub(super) fn open_file_as(&mut self, path: String, mode: OpenMode, cx: &mut Context<Self>) {
        let goto_path = path.clone();
        let content = PaneContent::Editor { path };
        let active = self
            .arrangement
            .active_scope
            .clone()
            .filter(|s| !s.is_empty());
        /*
         * 새 에디터 탭의 소속 폴더 (사용자 보고 2026-12-07 "files 에서 파일이 안 열리는 경우가 있다")
         *
         * 변경 전 정책 - 파일을 품은 가장 깊은 폴더(워크트리·서브모듈·중첩 저장소)를 소속으로 삼았다. 부모
         *   폴더(폴더 프로젝트)를 고른 채 그 안 하위 저장소 파일을 열면 탭이 하위 폴더 소속으로 생겨, 지금 보는
         *   탭 줄에 나타나지 않았다 — 열리지 않은 것처럼 보였다.
         * 변경 후 정책 - 지금 고른 폴더가 그 파일을 품고 있으면 그 폴더 소속으로 연다. 아닐 때만 가장 깊은 폴더.
         * 변경 이유 - 파일 트리에서 연 파일은 지금 보는 탭 줄에 나타나야 한다.
         * 영향 범위 - 새로 여는 에디터 탭의 소속(scope)만. 이미 열린 같은 파일 탭으로 가는 동작은 그대로.
         *
         * 원격 범위 (원격 머신 6단계)
         * 변경 전 정책 - 지금 폴더 값을 그대로 파일 경로와 비교했다(원격 범위 값 `machine:` 은 맞지 않았다).
         * 변경 후 정책 - 원격 범위면 그 범위의 원격 폴더로 비교해, 품으면 그 원격 범위 탭으로 연다(에디터가 그 출처로
         *   읽고 쓴다).
         * 변경 이유 - 원격 파일 트리에서 연 파일이 그 원격 탭 줄에 열려야 한다.
         * 영향 범위 - 원격 범위에서 여는 에디터 탭의 소속.
         */
        let scope = active
            .as_deref()
            .filter(|a| {
                let folder = crate::remote::fs::RemoteSource::from_scope(a)
                    .map_or_else(|| a.to_string(), |(_, folder)| folder);
                folder_contains(&folder, &goto_path)
            })
            .map(str::to_string)
            .or_else(|| {
                self.folder_index()
                    .owner(&goto_path)
                    .map(|(folder, _)| folder.to_string())
            });
        match plan_open(
            &self.arrangement.tabs,
            active.as_deref(),
            scope.as_deref(),
            self.preview_tab,
            &content,
            mode,
        ) {
            OpenPlan::Existing { tab, pane } => {
                if mode == OpenMode::Keep {
                    self.keep_tab(tab, cx);
                }
                self.take_goto(&goto_path, pane);
                self.select_tab(tab, cx);
                self.focus_pane(tab, pane, cx);
                return;
            }
            OpenPlan::Replace { tab: tab_id, pane } => {
                // 앞 파일의 갈 줄이 새 파일에 남지 않게 지운다.
                self.editor_jumps.remove(&pane);
                if let Some(tab) = self.arrangement.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.root.set_content(pane, content);
                    tab.focused_pane = Some(pane);
                }
                self.take_goto(&goto_path, pane);
                self.select_tab(tab_id, cx);
                return;
            }
            OpenPlan::New => {}
        }
        let mut random = beamlink_host::SystemRandom;
        let tab_id = beamlink_host::random_uuid(&mut random);
        let pane = beamlink_host::random_uuid(&mut random);
        let mut tab = Tab::new(tab_id, LayoutNode::leaf(pane, content), scope);
        tab.focused_pane = Some(pane);
        self.arrangement.tabs.push(tab);
        if mode != OpenMode::Keep {
            self.preview_tab = Some(tab_id);
        }
        self.take_goto(&goto_path, pane);
        self.select_tab(tab_id, cx);
    }

    /// 미리보기 탭을 고정 탭으로(편집·두 번 누름).
    pub(super) fn keep_tab(&mut self, tab: beamlink_protocol::Uuid, cx: &mut Context<Self>) {
        if self.preview_tab == Some(tab) {
            self.preview_tab = None;
            cx.notify();
        }
    }

    /// 에디터 페인이 편집됐다(페이지가 알린다) — 그 탭을 고정한다.
    pub(super) fn editor_edited(&mut self, key: &str, cx: &mut Context<Self>) {
        let tab = self
            .arrangement
            .tabs
            .iter()
            .find(|t| {
                t.root
                    .leaves()
                    .iter()
                    .any(|(pane, _)| editor_key(*pane) == key)
            })
            .map(|t| t.id);
        if let Some(tab) = tab {
            self.keep_tab(tab, cx);
        }
    }

    /// 옮기거나 이름을 바꾼 파일·폴더를 보던 에디터 페인이 새 경로를 따라가게 한다(절대 경로).
    fn retarget_editors(&mut self, from: &str, to: &str) {
        for tab in &mut self.arrangement.tabs {
            let panes: Vec<(beamlink_protocol::Uuid, String)> = tab
                .root
                .leaves()
                .into_iter()
                .filter_map(|(pane, c)| match c {
                    PaneContent::Editor { path } if path == from => Some((pane, to.to_string())),
                    PaneContent::Editor { path } => path
                        .strip_prefix(&format!("{from}/"))
                        .map(|rest| (pane, format!("{to}/{rest}"))),
                    _ => None,
                })
                .collect();
            for (pane, path) in panes {
                tab.root.set_content(pane, PaneContent::Editor { path });
            }
        }
    }

    /// 앱 나머지(탭 소속·경로 복사·Finder·터미널)에 넘기는 절대 경로. 트리 루트는 감시 경로와 맞추려고 실제
    /// 경로(`/private/tmp/…`)지만, 프로젝트·폴더 목록은 사용자가 고른 경로(`/tmp/…`)라 그 기준으로 만든다.
    fn files_absolute(&self, rel: &str) -> Option<String> {
        let panel = self.files.as_ref()?;
        Some(Self::absolute_in(&panel.target, rel))
    }

    fn absolute_in(base: &str, rel: &str) -> String {
        let base = base.trim_end_matches('/');
        if rel.is_empty() {
            base.to_string()
        } else {
            format!("{base}/{rel}")
        }
    }

    /// 행 활성화: 폴더면 펼침 토글, 파일이면 연다(`mode` — 한 번 누름·↩ 은 미리보기, 두 번 누름은 고정).
    fn activate_row(&mut self, row: &Row, mode: OpenMode, cx: &mut Context<Self>) {
        if row.is_dir {
            self.toggle_file_folder(&row.path);
        } else if let Some(path) = self.files_absolute(&row.path) {
            self.open_from_tree(path, mode, cx);
        }
        cx.notify();
    }

    /*
     * 트리에서 파일 열기 — 분할·탭 재사용 설정
     *
     * 변경 전 정책 - 트리(누름·↩·우클릭 열기)는 늘 미리보기 탭 규칙으로 열었다.
     * 변경 후 정책 - `workspace.filesOpenInSplit` 이 켜져 있으면 지금 페인 옆(기본 오른쪽, `filesSplitBelow` 면 아래)에
     *   새 페인으로 연다 — 같은 파일이 이미 열려 있어도 새 페인이고 미리보기 탭 규칙은 쓰지 않는다. 꺼져 있고
     *   `workspace.filesReuseTab` 이 꺼져 있으면 한 번 누름도 고정 새 탭(바꿔 쓰지 않음). 둘 다 기본이면 전과 같다.
     * 변경 이유 - 분할 열기 설정(openInSplit·splitBelow)과 에디터 설정 "편집 전까지 지금 탭에서 열기".
     * 영향 범위 - 트리에서 여는 파일만. ⌘P·검색 결과·터미널 링크는 그대로.
     */
    pub(super) fn open_from_tree(&mut self, path: String, mode: OpenMode, cx: &mut Context<Self>) {
        if self.settings.files_open_in_split {
            let below = self.settings.files_split_below;
            return self.open_file_in_split(path, below, cx);
        }
        let mode = tree_open_mode(mode, self.settings.files_reuse_tab);
        self.open_file_as(path, mode, cx);
    }

    /// 지금 탭의 포커스 페인 옆(오른쪽 또는 아래)에 새 에디터 페인. 고른 탭이 없으면 새 탭으로.
    pub(super) fn open_file_in_split(&mut self, path: String, below: bool, cx: &mut Context<Self>) {
        use super::model::layout::Direction;
        let Some((tab_id, anchor)) = self.focused_pane() else {
            return self.open_file_as(path, OpenMode::Keep, cx);
        };
        let mut random = beamlink_host::SystemRandom;
        let pane = beamlink_host::random_uuid(&mut random);
        let split_id = beamlink_host::random_uuid(&mut random);
        let edge = if below {
            Direction::Down
        } else {
            Direction::Right
        };
        let goto_path = path.clone();
        let leaf = LayoutNode::leaf(pane, PaneContent::Editor { path });
        let Some(tab) = self.arrangement.tabs.iter_mut().find(|t| t.id == tab_id) else {
            return;
        };
        if !tab.root.split(anchor, edge, leaf, split_id) {
            return self.open_file_as(goto_path, OpenMode::Keep, cx);
        }
        tab.focused_pane = Some(pane);
        tab.zoomed_pane = None;
        // 미리보기 탭에 페인이 늘면 더는 바꿔 쓸 수 없다(고정).
        if self.preview_tab == Some(tab_id) {
            self.preview_tab = None;
        }
        self.take_goto(&goto_path, pane);
        cx.emit(super::view::WorkspaceRequest::LayoutChanged(tab_id));
        self.focus_pane(tab_id, pane, cx);
        cx.notify();
    }

    fn toggle_file_folder(&mut self, path: &str) {
        let Some(panel) = &mut self.files else { return };
        if let Some(load) = panel.tree.toggle(path) {
            Self::reload_folder(panel, &load);
        }
    }

    /// 프롬프트 제출(새 파일·새 폴더). 오류는 패널에 보인다. 이름 바꾸기는 행 자리 편집 칸(`start_rename`).
    pub(super) fn apply_file_prompt(
        &mut self,
        purpose: PromptPurpose,
        text: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(panel) = &mut self.files else { return };
        let name = text.trim();
        if !valid_name(name) {
            if !name.is_empty() {
                panel.error = Some(crate::l10n::trf("Invalid name: %@", &[name]));
            }
            return;
        }
        let (folder, made, directory) = match &purpose {
            PromptPurpose::NewFile(folder) => (folder.clone(), join(folder, name), false),
            PromptPurpose::NewFolder(folder) => (folder.clone(), join(folder, name), true),
            _ => return,
        };
        let make = move |fs: &ProjectFs, rel: &str| {
            if directory {
                fs.create_dir(rel)
            } else {
                fs.create_file(rel)
            }
        };
        // 원격은 백그라운드에서 만들고 끝나면 같은 뒷정리(UI 스레드에서 원격을 부르지 않는다).
        if panel.fs.is_remote() {
            let (fs, base) = (panel.fs.clone(), panel.target.clone());
            let rel = made.clone();
            let work = cx
                .background_executor()
                .spawn(async move { make(&fs, &rel) });
            cx.spawn(async move |view, cx| {
                let result = work.await;
                let _ = view.update(cx, |view, cx| {
                    let Some(panel) = &mut view.files else { return };
                    if panel.target == base {
                        Self::finish_file_prompt(panel, &folder, &made, result);
                        cx.notify();
                    }
                });
            })
            .detach();
            return;
        }
        let result = make(&panel.fs, &made);
        Self::finish_file_prompt(panel, &folder, &made, result);
    }

    fn finish_file_prompt(
        panel: &mut FilesPanel,
        folder: &str,
        made: &str,
        result: Result<(), beamlink_git::files::FileError>,
    ) {
        let (folder, made) = (folder.to_string(), made.to_string());
        match result {
            Ok(()) => {
                panel.error = None;
                if !folder.is_empty() {
                    panel.tree.expanded.insert(folder.clone());
                }
                Self::reload_folder(panel, &folder);
                panel.tree.click(&made, false, false);
            }
            Err(e) => panel.error = Some(e.to_string()),
        }
    }

    /// 고른 항목(없으면 누른 항목)을 휴지통으로. 되돌릴 수 있어 묻지 않는다.
    /*
     * 원격 지우기 (원격 머신 6단계)
     *
     * 변경 전 정책 - 지우기는 늘 이 Mac 휴지통(되돌릴 수 있어 묻지 않음).
     * 변경 후 정책 - 원격 머신은 그 Mac 의 휴지통(되돌릴 수 있어 묻지 않음, 백그라운드).
     * 변경 이유 - 원격에서도 지우기가 로컬과 같게.
     * 영향 범위 - 원격 범위 파일 패널의 지우기(메뉴·⌘⌫).
     */
    fn trash_selected(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.files else { return };
        if panel.fs.is_remote() {
            let targets = panel.tree.selection.clone();
            if targets.is_empty() {
                return;
            }
            return self.remove_remote_files(targets, cx);
        }
        let targets = panel.tree.selection.clone();
        let mut folders: Vec<String> = Vec::new();
        for rel in &targets {
            let mover = |path: &std::path::Path| {
                beamlink_host::macos::trash_item(&path.display().to_string())
            };
            if let Err(e) = panel.fs.remove(rel, mover) {
                panel.error = Some(e.to_string());
            }
            let folder = parent(rel).to_string();
            if !folders.contains(&folder) {
                folders.push(folder);
            }
        }
        for folder in folders {
            Self::reload_folder(panel, &folder);
        }
        self.refresh_file_git(cx);
        cx.notify();
    }

    /// 원격 항목 지우기(확인은 이미 했다) — 백그라운드에서, 끝나면 그 폴더들을 다시 읽는다.
    fn remove_remote_files(&mut self, targets: Vec<String>, cx: &mut Context<Self>) {
        let Some(panel) = &self.files else { return };
        let (fs, base) = (panel.fs.clone(), panel.target.clone());
        let work = cx.background_executor().spawn(async move {
            let mut error = None;
            let mut folders: Vec<String> = Vec::new();
            for rel in &targets {
                if let Err(e) = fs.remove(rel, |_| Ok(())) {
                    error = Some(e.to_string());
                }
                let folder = parent(rel).to_string();
                if !folders.contains(&folder) {
                    folders.push(folder);
                }
            }
            (folders, error)
        });
        cx.spawn(async move |view, cx| {
            let (folders, error) = work.await;
            let _ = view.update(cx, |view, cx| {
                let Some(panel) = &mut view.files else { return };
                if panel.target != base {
                    return;
                }
                if error.is_some() {
                    panel.error = error;
                }
                for folder in folders {
                    Self::reload_folder(panel, &folder);
                }
                view.refresh_file_git(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /*
     * 행 자리 이름 편집
     *
     * 변경 전 정책 - F2·우클릭 "이름 바꾸기"는 창 가운데 대화 상자로 새 이름을 받았다.
     * 변경 후 정책 - 그 행의 이름 자리에 편집 칸을 띄운다(파일은 확장자 앞까지 골라 둔다). Enter 확정, Esc 취소,
     *   바깥을 눌러 키보드가 떠나면 확정. 이름 바꾸기는 백그라운드에서 하고 같은 이름이 있으면 거절한다(덮어쓰기
     *   없음). Enter 로 확정했다가 실패하면 칸을 그대로 두고 오류를 칸 아래에, 바깥 클릭이면 칸을 닫고 알린다.
     *   닫히면 키보드를 열기 전 자리로 되돌린다(다른 칸이 이미 가져갔으면 빼앗지 않는다).
     * 변경 이유 - 트리 안에서 바로 이름을 바꾸게.
     * 영향 범위 - 파일 패널 이름 바꾸기. 바꾼 파일을 보던 에디터 탭은 새 경로를 따라간다.
     */
    fn start_rename(&mut self, row: &Row, window: &mut Window, cx: &mut Context<Self>) {
        // 키보드는 트리로 되돌린다(우클릭 메뉴에서 열면 그 순간의 키보드 자리는 닫힐 메뉴다).
        let Some(restore) = self.files.as_ref().map(|p| p.focus.clone()) else {
            return;
        };
        let restore = Some(restore);
        if self
            .files
            .as_ref()
            .and_then(|p| p.rename.as_ref())
            .is_some_and(|r| r.path == row.path)
        {
            return;
        }
        let (name, end) = (
            row.name.clone(),
            rename_selection_end(&row.name, row.is_dir),
        );
        let field = cx.new(|cx| {
            let mut field = TextField::new(tr("Name"), window, cx);
            field.set_text(name, cx);
            field.select_range(0..end, cx);
            field
        });
        cx.subscribe(&field, |view, _, event: &TextFieldEvent, cx| match event {
            TextFieldEvent::Submitted => view.commit_rename(false, cx),
            TextFieldEvent::Blurred => view.commit_rename(true, cx),
            TextFieldEvent::Changed => {
                if let Some(rename) = view.files.as_mut().and_then(|p| p.rename.as_mut()) {
                    rename.error = None;
                }
            }
        })
        .detach();
        window.focus(&field.focus_handle(cx));
        let Some(panel) = &mut self.files else { return };
        panel.rename = Some(InlineRename {
            path: row.path.clone(),
            field,
            restore,
            busy: false,
            error: None,
        });
        cx.notify();
    }

    /// 이름 편집 칸을 닫는다(취소·완료). 키보드는 다음 그리기에서 되돌린다.
    fn close_rename(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.files else { return };
        if let Some(rename) = panel.rename.take()
            && let Some(restore) = rename.restore
        {
            panel.refocus = Some((restore, rename.field.focus_handle(cx)));
        }
        cx.notify();
    }

    /// 이름 편집 확정(Enter 또는 바깥 클릭 — `from_blur`).
    fn commit_rename(&mut self, from_blur: bool, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.files else { return };
        let Some(rename) = &mut panel.rename else {
            return;
        };
        if rename.busy {
            return;
        }
        let name = rename.field.read(cx).text().trim().to_string();
        let from = rename.path.clone();
        let old = from.rsplit('/').next().unwrap_or_default();
        if name.is_empty() || name == old {
            self.close_rename(cx);
            return;
        }
        if !valid_name(&name) {
            let message = crate::l10n::trf("Invalid name: %@", &[&name]);
            if from_blur {
                self.close_rename(cx);
                self.show_notice(message, None, cx);
            } else {
                rename.error = Some(message);
                cx.notify();
            }
            return;
        }
        rename.busy = true;
        let to = join(parent(&from), &name);
        let (fs, base) = (panel.fs.clone(), panel.target.clone());
        let work = cx.background_executor().spawn({
            let (from, to) = (from.clone(), to.clone());
            async move { fs.rename(&from, &to) }
        });
        cx.spawn(async move |view, cx| {
            let result = work.await;
            let _ = view.update(cx, |view, cx| {
                view.finish_rename(&base, &from, &to, result, from_blur, cx)
            });
        })
        .detach();
    }

    fn finish_rename(
        &mut self,
        base: &str,
        from: &str,
        to: &str,
        result: Result<(), beamlink_git::files::FileError>,
        from_blur: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(panel) = &mut self.files else { return };
        if panel.target != base {
            return;
        }
        match result {
            Ok(()) => {
                panel.tree.move_expanded(from, to);
                Self::reload_folder(panel, parent(from));
                Self::reload_loose(panel);
                panel.tree.click(to, false, false);
                self.retarget_editors(&Self::absolute_in(base, from), &Self::absolute_in(base, to));
                self.close_rename(cx);
                self.refresh_file_git(cx);
            }
            Err(e) => {
                if from_blur || panel.rename.is_none() {
                    self.close_rename(cx);
                    self.show_notice(tr("Couldn't rename the item"), Some(e.to_string()), cx);
                } else if let Some(rename) = &mut panel.rename {
                    rename.busy = false;
                    rename.error = Some(e.to_string());
                }
            }
        }
        cx.notify();
    }

    /// 펼쳐 두었는데 안 읽은 폴더를 읽는다(옮긴 폴더의 펼침을 이어 가려고).
    fn reload_loose(panel: &mut FilesPanel) {
        for folder in panel.tree.unloaded_expanded() {
            Self::reload_folder(panel, &folder);
        }
    }

    /// 우클릭 "Duplicate": 같은 폴더에 `이름 copy` 로 복사한다(백그라운드, 덮어쓰기 없음).
    fn duplicate_file(&mut self, rel: String, cx: &mut Context<Self>) {
        let Some(panel) = &self.files else { return };
        let (fs, base) = (panel.fs.clone(), panel.target.clone());
        let work = cx.background_executor().spawn({
            let rel = rel.clone();
            async move { fs.duplicate(&rel) }
        });
        cx.spawn(async move |view, cx| {
            let result = work.await;
            let _ = view.update(cx, |view, cx| {
                let Some(panel) = &mut view.files else { return };
                if panel.target != base {
                    return;
                }
                match result {
                    Ok(copy) => {
                        Self::reload_folder(panel, parent(&rel));
                        panel.tree.click(&copy, false, false);
                        view.refresh_file_git(cx);
                    }
                    Err(e) => {
                        view.show_notice(tr("Couldn't duplicate the item"), Some(e.to_string()), cx)
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 끈 항목들(누른 행이 선택 안이면 선택 전체, 아니면 그 행 하나 — 루트 기준 상대).
    pub(super) fn dragged_paths(&self, dragged: &DraggedFiles) -> Vec<String> {
        let Some(panel) = &self.files else {
            return Vec::new();
        };
        if panel.tree.selection.contains(&dragged.path) {
            panel.tree.selection.clone()
        } else {
            vec![dragged.path.clone()]
        }
    }

    /*
     * 끌어 놓아 옮기기
     *
     * 변경 전 정책 - (없음) 트리에서 항목을 옮길 수 없었다.
     * 변경 후 정책 - 폴더 행에 놓으면 그 폴더로, 파일 행이면 그 부모로, 빈 곳이면 루트로 옮긴다. 누른 행이 선택 안이면
     *   선택 전체를 같이 옮긴다. 자기 안으로 넣기·이미 그 폴더인 것은 빼고, 남은 것 가운데 하나라도 같은 이름이
     *   있거나 이름이 서로 겹치면 아무것도 옮기지 않고 알린다(덮어쓰기 없음). 옮기기는 백그라운드, 중간에 실패하면
     *   거기서 멈추고 알린다. 옮긴 폴더의 펼침과 그 파일을 보던 에디터 탭은 새 경로를 따라간다.
     * 변경 이유 - 트리에서 끌어 옮기기.
     * 영향 범위 - 파일 패널 안 끌어 놓기.
     */
    fn move_files(&mut self, paths: Vec<String>, folder: String, cx: &mut Context<Self>) {
        let sources = movable(&paths, &folder);
        let Some(panel) = &self.files else { return };
        if sources.is_empty() {
            return;
        }
        let (fs, base) = (panel.fs.clone(), panel.target.clone());
        let work = cx.background_executor().spawn({
            let folder = folder.clone();
            async move {
                let mut names = std::collections::HashSet::new();
                for source in &sources {
                    let name = source.rsplit('/').next().unwrap_or_default().to_string();
                    let target = join(&folder, &name);
                    if !names.insert(name) || fs.exists(&target) {
                        return (
                            Vec::new(),
                            Some(beamlink_git::files::FileError::Exists(target)),
                        );
                    }
                }
                let mut moved = Vec::new();
                for source in sources {
                    match fs.move_into(&source, &folder) {
                        Ok(to) => moved.push((source, to)),
                        Err(e) => return (moved, Some(e)),
                    }
                }
                (moved, None)
            }
        });
        cx.spawn(async move |view, cx| {
            let (moved, error) = work.await;
            let _ = view.update(cx, |view, cx| {
                let Some(panel) = &mut view.files else { return };
                if panel.target != base {
                    return;
                }
                let mut folders = vec![folder.clone()];
                for (from, to) in &moved {
                    panel.tree.move_expanded(from, to);
                    let up = parent(from).to_string();
                    if !folders.contains(&up) {
                        folders.push(up);
                    }
                }
                if !folder.is_empty() && !moved.is_empty() {
                    panel.tree.expanded.insert(folder.clone());
                }
                for f in &folders {
                    if f.is_empty() || panel.tree.is_loaded(f) || panel.tree.expanded.contains(f) {
                        Self::reload_folder(panel, f);
                    }
                }
                Self::reload_loose(panel);
                if !moved.is_empty() {
                    panel.tree.selection = moved.iter().map(|(_, to)| to.clone()).collect();
                    panel.tree.anchor = panel.tree.selection.last().cloned();
                }
                for (from, to) in &moved {
                    view.retarget_editors(
                        &Self::absolute_in(&base, from),
                        &Self::absolute_in(&base, to),
                    );
                }
                if let Some(e) = error {
                    view.show_notice(tr("Couldn't move the items"), Some(e.to_string()), cx);
                }
                view.refresh_file_git(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// 끄는 중 포인터가 패널 안(`over` = 그 아래 행, None = 빈 곳) 또는 밖(`inside` 거짓)에 있다.
    /// 같은 움직임에서 패널 처리기가 먼저, 그 아래 행 처리기가 나중에 불린다(바깥에서 안으로) — 그래서 그냥
    /// 덮어쓰고, 실제 결정은 미뤄 한 번만 한다.
    fn drag_hover(
        &mut self,
        inside: bool,
        over: Option<Row>,
        dragged: &DraggedFiles,
        cx: &mut Context<Self>,
    ) {
        let paths = self.dragged_paths(dragged);
        let Some(panel) = &mut self.files else { return };
        panel.drag_paths = paths;
        panel.drag_hover = inside.then_some(over);
        if !panel.drag_settle {
            panel.drag_settle = true;
            let this = cx.entity().downgrade();
            cx.defer(move |cx| {
                let _ = this.update(cx, |view, cx| view.settle_drop(cx));
            });
        }
    }

    /// 끄는 동안의 놓을 자리를 정하고, 닫힌 폴더 위에 머물면 잠시 뒤 펼친다.
    fn settle_drop(&mut self, cx: &mut Context<Self>) {
        let dragging = cx.has_active_drag();
        let Some(panel) = &mut self.files else { return };
        panel.drag_settle = false;
        let hover = if dragging {
            panel.drag_hover.take()
        } else {
            None
        };
        let target = match &hover {
            Some(row) => {
                let folder = drop_folder(row.as_ref());
                let dragged = panel.drag_paths.clone();
                (!movable(&dragged, &folder).is_empty()).then_some(folder)
            }
            None => None,
        };
        if target != panel.drop_target {
            panel.drop_target = target.clone();
            panel.spring = None;
            if let (Some(target), Some(Some(row))) = (&target, &hover)
                && row.is_dir
                && !row.expanded
                && row.path == *target
            {
                let path = target.clone();
                let wait = cx.spawn(async move |view, cx| {
                    cx.background_executor().timer(SPRING_OPEN).await;
                    let _ = view.update(cx, |view, cx| {
                        let open = view.files.as_ref().is_some_and(|p| {
                            p.drop_target.as_deref() == Some(&path)
                                && !p.tree.expanded.contains(&path)
                        });
                        if open {
                            view.toggle_file_folder(&path);
                            cx.notify();
                        }
                    });
                });
                panel.spring = Some((target.clone(), wait));
            }
            cx.notify();
        }
    }

    /// 트리 안에 놓았다.
    fn drop_in_tree(&mut self, dragged: &DraggedFiles, cx: &mut Context<Self>) {
        let paths = self.dragged_paths(dragged);
        let Some(panel) = &mut self.files else { return };
        let target = panel.drop_target.take();
        panel.spring = None;
        panel.drag_hover = None;
        if let Some(folder) = target {
            self.move_files(paths, folder, cx);
        }
        cx.notify();
    }

    /*
     * 터미널에 끌어 놓기
     *
     * 변경 전 정책 - (없음) 트리 항목을 터미널로 끌어 놓을 수 없었다.
     * 변경 후 정책 - 터미널 페인에 놓으면 끈 항목들(선택 전체 또는 그 행)의 절대 경로를 셸 안전하게 따옴표 처리해
     *   공백으로 이어 그 터미널에 붙여 넣는다(붙여 넣기와 같은 길 — 괄호 붙여넣기면 감싼다, 줄바꿈 없음 = 실행하지
     *   않음). 그 페인으로 키보드를 옮긴다.
     * 변경 이유 - 파일을 터미널로 끌어 놓으면 경로를 붙여 넣는다.
     * 영향 범위 - 터미널 페인의 놓기 처리.
     */
    pub(super) fn drop_files_on_terminal(
        &mut self,
        tab: beamlink_protocol::Uuid,
        pane: beamlink_protocol::Uuid,
        dragged: &DraggedFiles,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let paths: Vec<String> = self
            .dragged_paths(dragged)
            .iter()
            .filter_map(|rel| self.files_absolute(rel))
            .collect();
        if let Some(panel) = &mut self.files {
            panel.drop_target = None;
            panel.drag_hover = None;
            panel.spring = None;
        }
        let Some(terminal) = self.terminal_panes.get(&pane).cloned() else {
            return;
        };
        if paths.is_empty() {
            return;
        }
        let text = file_tree::terminal_drop_text(&paths);
        terminal.update(cx, |terminal, cx| terminal.paste(&text, cx));
        self.focus_pane(tab, pane, cx);
        window.focus(&terminal.read(cx).focus_handle());
        cx.notify();
    }

    /// 우클릭 메뉴. `row` 가 None 이면 빈 곳(루트 대상).
    fn file_menu(
        &mut self,
        row: Option<Row>,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(panel) = &mut self.files else { return };
        if let Some(row) = &row
            && !panel.tree.selection.contains(&row.path)
        {
            panel.tree.click(&row.path, false, false);
        }
        let root = panel.target.clone();
        let remote = self.active_remote();
        let folder = match &row {
            Some(r) if r.is_dir => r.path.clone(),
            Some(r) => parent(&r.path).to_string(),
            None => String::new(),
        };
        let abs = |rel: &str| Self::absolute_in(&root, rel);
        let mut menu = MenuBuilder::new();
        let f = folder.clone();
        menu.item(tr("New File…"), move |view, window, cx| {
            view.open_prompt(
                PromptPurpose::NewFile(f.clone()),
                tr("New File"),
                "",
                window,
                cx,
            );
        });
        let f = folder.clone();
        menu.item(tr("New Folder…"), move |view, window, cx| {
            view.open_prompt(
                PromptPurpose::NewFolder(f.clone()),
                tr("New Folder"),
                "",
                window,
                cx,
            );
        });
        if let Some(row) = &row {
            menu.separator();
            if !row.is_dir {
                let p = abs(&row.path);
                // 분할 열기는 설정과 상관없이 늘 나눈다.
                let right = p.clone();
                let below = p.clone();
                menu.item(tr("Open"), move |view, _, cx| {
                    view.open_from_tree(p.clone(), OpenMode::Preview, cx)
                });
                menu.item(tr("Open in Split Right"), move |view, _, cx| {
                    view.open_file_in_split(right.clone(), false, cx)
                });
                menu.item(tr("Open in Split Below"), move |view, _, cx| {
                    view.open_file_in_split(below.clone(), true, cx)
                });
            }
            let target = row.clone();
            menu.item(tr("Rename…"), move |view, window, cx| {
                view.start_rename(&target, window, cx);
            });
            let path = row.path.clone();
            menu.item(tr("Duplicate"), move |view, _, cx| {
                view.duplicate_file(path.clone(), cx);
            });
            let p = abs(&row.path);
            menu.item(tr("Copy Path"), move |_, _, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(p.clone()));
            });
            let rel = row.path.clone();
            menu.item(tr("Copy Relative Path"), move |_, _, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(rel.clone()));
            });
            // Finder 는 이 Mac 파일만(원격 트리에는 없다).
            if remote.is_none() {
                let p = abs(&row.path);
                menu.item(tr("Show in Finder"), move |_, _, _| {
                    let _ = std::process::Command::new("/usr/bin/open")
                        .arg("-R")
                        .arg(&p)
                        .spawn();
                });
            }
        }
        let dir = abs(&folder);
        match remote.clone() {
            // 원격 머신: 그 머신에 그 폴더의 새 세션.
            Some((RemoteSource::Machine(machine), scope_folder)) => {
                menu.item(tr("Open in Terminal"), move |view, _, cx| {
                    let scope = super::machine_hub::remote_scope(&machine, &scope_folder);
                    view.send_remote_create(
                        &machine,
                        dir.clone(),
                        Some(scope),
                        super::session_requests::Placement::End,
                        cx,
                    );
                });
            }
            None => {
                menu.item(tr("Open in Terminal"), move |view, _, cx| {
                    let scope = view
                        .folder_index()
                        .owner(&dir)
                        .map(|(folder, _)| folder.to_string());
                    view.send_create(
                        Some(dir.clone()),
                        scope,
                        super::session_requests::Placement::End,
                        None,
                        None,
                        None,
                        cx,
                    );
                });
            }
        }
        if row.is_some() {
            menu.separator();
            menu.item(tr("Move to Trash"), move |view, _, cx| {
                view.trash_selected(cx)
            });
        }
        self.open_context_menu(menu, at, window, cx);
    }

    /// 키보드: ↑↓ 이동, ←→ 접기·펼치기, ↩ 열기, F2 이름 바꾸기, ⌘⌫ 휴지통, 글자는 타입 점프.
    fn files_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.files else { return };
        let key = event.keystroke.key.as_str();
        // 이름 편집 칸이 떠 있으면 키는 칸 몫이다. Esc 만 여기서 받아 취소한다.
        if panel.rename.is_some() {
            if key == "escape" {
                self.close_rename(cx);
                cx.stop_propagation();
            }
            return;
        }
        let mods = event.keystroke.modifiers;
        let focused_row = || -> Option<Row> {
            let rows = panel.tree.rows();
            let focus = panel.tree.focused()?;
            rows.into_iter().find(|r| r.path == focus)
        };
        let mut moved = None;
        match key {
            "up" => moved = panel.tree.step(-1),
            "down" => moved = panel.tree.step(1),
            "left" | "right" => {
                if let Some(row) = focused_row()
                    && row.is_dir
                    && row.expanded == (key == "left")
                {
                    self.toggle_file_folder(&row.path);
                }
            }
            "enter" => {
                if let Some(row) = focused_row() {
                    self.activate_row(&row, OpenMode::Preview, cx);
                }
            }
            "f2" => {
                if let Some(row) = focused_row() {
                    self.start_rename(&row, window, cx);
                }
            }
            "backspace" | "delete" if mods.platform => self.trash_selected(cx),
            _ => {
                let typed = event.keystroke.key_char.clone().unwrap_or_default();
                if mods.platform
                    || mods.control
                    || typed.chars().count() != 1
                    || typed.trim().is_empty()
                {
                    return;
                }
                let now = Instant::now();
                if panel
                    .typed
                    .1
                    .is_none_or(|t| now.duration_since(t) > TYPE_JUMP_WINDOW)
                {
                    panel.typed.0.clear();
                }
                panel.typed.0.push_str(&typed);
                panel.typed.1 = Some(now);
                let prefix = panel.typed.0.clone();
                moved = panel.tree.jump(&prefix);
            }
        }
        if let (Some(index), Some(panel)) = (moved, &self.files) {
            panel.scroll.scroll_to_item(index, ScrollStrategy::Center);
        }
        cx.stop_propagation();
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn files_header_button(
        &self,
        id: &'static str,
        symbol: &'static str,
        tip: String,
        on: bool,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .size(sizes.px(22.0))
            .rounded(sizes.px(base::RADIUS_SM))
            .cursor_pointer()
            .when(on, |b| b.bg(colors.accent_soft))
            .hover(|s| s.bg(colors.hover))
            .tooltip(text_tip(vec![tip], colors))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |view, _, window, cx| {
                cx.stop_propagation();
                action(view, window, cx);
                cx.notify();
            }))
            .child(glyph(
                symbol,
                f32::from(sizes.px(base::FONT_BODY)),
                if on { colors.accent } else { colors.fg_muted },
                window,
            ))
            .into_any_element()
    }

    /// 오른쪽 파일 패널(열려 있을 때).
    pub(super) fn files_panel(
        &mut self,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.settings.files_panel_open || self.settings_active() {
            return None;
        }
        // ⌘⇧F 검색 화면이 떠 있으면 같은 자리에 그것을.
        if self.find_open
            && let Some(find) = self.find_view(colors, sizes, window, cx)
        {
            return Some(
                div()
                    .flex_none()
                    .w(sizes.px(self.settings.right_panel_width))
                    .h_full()
                    .border_l_1()
                    .border_color(colors.border)
                    .bg(colors.bg)
                    .text_size(sizes.px(base::FONT_BODY))
                    .child(find)
                    .into_any_element(),
            );
        }
        self.ensure_files(cx);
        if let Some(panel) = &mut self.files {
            // 이름 편집 칸을 닫았으면 키보드를 트리로 — 다른 칸이 이미 가져갔으면 빼앗지 않는다.
            if let Some((restore, closed)) = panel.refocus.take() {
                cx.defer_in(window, move |_, window, cx| {
                    if window.focused(cx).is_none_or(|now| now == closed) {
                        window.focus(&restore);
                    }
                });
            }
            // 끌기가 끝났는데 놓을 자리가 남아 있으면 지운다(창 밖에서 놓은 경우).
            if !cx.has_active_drag() && (panel.drop_target.is_some() || panel.spring.is_some()) {
                panel.drop_target = None;
                panel.spring = None;
            }
        }
        let follow = self.settings.files_follow_terminal;
        let Some(panel) = &self.files else {
            return Some(
                div()
                    .flex_none()
                    .w(sizes.px(self.settings.right_panel_width))
                    .h_full()
                    .border_l_1()
                    .border_color(colors.border)
                    .bg(colors.bg)
                    .p(sizes.spacing(4))
                    .text_color(colors.fg_muted)
                    .text_size(sizes.px(base::FONT_BODY))
                    .child(tr("Open a project or worktree to see its files."))
                    .into_any_element(),
            );
        };
        let rows = panel.tree.rows();
        let name = panel
            .tree
            .root
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_string();
        let kind = if panel.kind == "terminal" {
            tr("Terminal Folder")
        } else {
            tr("Project Root")
        };
        let (show_ignored, dirty_only) = (panel.tree.show_ignored, panel.tree.dirty_only);
        // 이름 편집 칸의 오류가 있으면 그것을 먼저 보인다.
        let error = panel
            .rename
            .as_ref()
            .and_then(|r| r.error.clone())
            .or_else(|| panel.error.clone());
        let focus = panel.focus.clone();
        let scroll = panel.scroll.clone();
        let selection: std::collections::HashSet<String> =
            panel.tree.selection.iter().cloned().collect();
        let drop_target = panel.drop_target.clone();
        let row_drop = drop_target.clone();
        let font = f32::from(sizes.px(base::FONT_BODY));
        let row_colors = colors.clone();
        let light = !self.is_dark(window);
        let buttons = vec![
            self.files_header_button(
                "files-new-file",
                "doc.badge.plus",
                tr("New File…"),
                false,
                colors,
                sizes,
                window,
                cx,
                |view, window, cx| {
                    view.open_prompt(
                        PromptPurpose::NewFile(String::new()),
                        tr("New File"),
                        "",
                        window,
                        cx,
                    );
                },
            ),
            self.files_header_button(
                "files-new-folder",
                "folder.badge.plus",
                tr("New Folder…"),
                false,
                colors,
                sizes,
                window,
                cx,
                |view, window, cx| {
                    view.open_prompt(
                        PromptPurpose::NewFolder(String::new()),
                        tr("New Folder"),
                        "",
                        window,
                        cx,
                    );
                },
            ),
            self.files_header_button(
                "files-dirty",
                "line.3.horizontal.decrease",
                tr("Show Changed Files Only"),
                dirty_only,
                colors,
                sizes,
                window,
                cx,
                |view, _, _| {
                    if let Some(panel) = &mut view.files {
                        panel.tree.dirty_only = !panel.tree.dirty_only;
                    }
                },
            ),
            self.files_header_button(
                "files-ignored",
                if show_ignored { "eye" } else { "eye.slash" },
                tr("Show Ignored Files"),
                !show_ignored,
                colors,
                sizes,
                window,
                cx,
                |view, _, _| {
                    if let Some(panel) = &mut view.files {
                        panel.tree.show_ignored = !panel.tree.show_ignored;
                    }
                },
            ),
            self.files_header_button(
                "files-collapse",
                "rectangle.compress.vertical",
                tr("Collapse All"),
                false,
                colors,
                sizes,
                window,
                cx,
                |view, _, _| {
                    if let Some(panel) = &mut view.files {
                        panel.tree.collapse_all();
                    }
                },
            ),
            self.files_header_button(
                "files-search",
                "magnifyingglass",
                tr("Find in Files…"),
                false,
                colors,
                sizes,
                window,
                cx,
                |view, window, cx| view.open_find_in_files(window, cx),
            ),
        ];
        let follow_button = self.files_header_button(
            "files-follow",
            "terminal",
            tr("Follow Terminal Folder"),
            follow,
            colors,
            sizes,
            window,
            cx,
            move |view, _, cx| {
                view.set_files_follow(!follow, cx);
            },
        );
        let list = uniform_list(
            "files-list",
            rows.len(),
            cx.processor(
                move |view: &mut Self, range: std::ops::Range<usize>, window, cx| {
                    let colors = &row_colors;
                    range
                        .filter_map(|i| rows.get(i).cloned())
                        .map(|row| {
                            let look = RowLook {
                                selected: selection.contains(&row.path),
                                drop: row_drop.as_deref() == Some(row.path.as_str()),
                                light,
                                font,
                            };
                            view.file_row(row, look, colors, sizes, window, cx)
                        })
                        .collect::<Vec<_>>()
                },
            ),
        )
        .track_scroll(scroll.clone())
        .w_full()
        .flex_1()
        .min_h(px(0.0));
        let thumb = self.files_scroll_thumb(&scroll, colors, sizes, cx);
        // 놓기 영역: 빈 곳에 놓으면 루트로. 행 위 판정은 행이 한다(`file_row`).
        let root_drop = drop_target.as_deref() == Some("");
        let list = div()
            .id("files-drop")
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .when(root_drop, |d| d.bg(colors.accent_soft))
            .on_drag_move(
                cx.listener(|view, event: &DragMoveEvent<DraggedFiles>, _, cx| {
                    let inside = event.bounds.contains(&event.event.position);
                    let dragged = event.drag(cx).clone();
                    view.drag_hover(inside, None, &dragged, cx);
                }),
            )
            .on_drop(cx.listener(|view, dragged: &DraggedFiles, _, cx| {
                view.drop_in_tree(dragged, cx);
            }))
            .child(list)
            .children(thumb);
        Some(
            div()
                .id("files-panel")
                .track_focus(&focus)
                .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                    view.files_key(event, window, cx)
                }))
                .on_mouse_down(MouseButton::Left, move |_, window, _| window.focus(&focus))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|view, event: &MouseDownEvent, window, cx| {
                        view.file_menu(None, event.position, window, cx);
                    }),
                )
                .flex()
                .flex_col()
                .flex_none()
                .w(sizes.px(self.settings.right_panel_width))
                .h_full()
                .border_l_1()
                .border_color(colors.border)
                .bg(colors.bg)
                .text_size(sizes.px(base::FONT_BODY))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(sizes.spacing(1))
                        .px(sizes.spacing(3))
                        .h(sizes.px(32.0))
                        .flex_none()
                        .border_b_1()
                        .border_color(colors.border)
                        .child(glyph("folder.fill", font, colors.accent, window))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(colors.fg)
                                .child(name),
                        )
                        .children(buttons),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(sizes.spacing(2))
                        .px(sizes.spacing(3))
                        .h(sizes.px(22.0))
                        .flex_none()
                        .text_color(colors.fg_muted)
                        .child(div().flex_1().child(kind))
                        .child(follow_button),
                )
                .child(list)
                .children(error.map(|message| {
                    div()
                        .flex_none()
                        .px(sizes.spacing(3))
                        .py(sizes.spacing(2))
                        .border_t_1()
                        .border_color(colors.border)
                        .text_color(colors.danger)
                        .child(message)
                }))
                .into_any_element(),
        )
    }

    /*
     * 파일 트리 스크롤 막대 (사용자 보고 2026-12-08 "우측 files 열면 스크롤이 따로 안 되는 것 같다")
     *
     * 변경 전 정책 - 트리(`uniform_list`)는 휠·트랙패드로는 스크롤됐지만 gpui 가 막대를 그리지 않아 넘치는지,
     *   어디쯤인지 보이지 않았다. 끌어서 옮길 수도 없었다.
     * 변경 후 정책 - 내용이 넘치면 목록 오른쪽 끝에 얇은 손잡이를 늘 보인다(길이 = 보이는 비율, 최소 24pt).
     *   손잡이를 누르고 끌면 그만큼 스크롤한다(끄는 동안 창 전체 층이 포인터를 받는다 — 패널 폭 조절과 같은 방식).
     * 변경 이유 - 스크롤 가능 여부가 보이지 않아 스크롤이 안 되는 것으로 보였다.
     * 영향 범위 - 파일 패널 목록 표시와 마우스 끌기만. 휠 스크롤·행 선택·끌어 놓기는 그대로.
     */
    fn files_scroll_thumb(
        &self,
        scroll: &UniformListScrollHandle,
        colors: &UiColors,
        sizes: Sizes,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let handle = scroll.0.borrow().base_handle.clone();
        let viewport = f32::from(handle.bounds().size.height);
        let max = f32::from(handle.max_offset().height);
        let scrolled = -f32::from(handle.offset().y);
        let (top, len) = scroll_thumb(viewport, max, scrolled, f32::from(sizes.px(SCROLLBAR_MIN)))?;
        let dragging = self.files.as_ref().is_some_and(|p| p.scroll_drag.is_some());
        let width = sizes.px(SCROLLBAR_WIDTH);
        Some(
            div()
                .id("files-scrollbar")
                .absolute()
                .top(px(top))
                .right(px(2.0))
                .w(width)
                .h(px(len))
                .rounded(width / 2.0)
                .bg(colors.fg_muted.opacity(if dragging { 0.7 } else { 0.4 }))
                .hover(|s| s.bg(colors.fg_muted.opacity(0.7)))
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        if let Some(panel) = &mut view.files {
                            panel.scroll_drag = Some((f32::from(event.position.y), scrolled));
                        }
                        cx.notify();
                    }),
                )
                .into_any_element(),
        )
    }

    /// 파일 트리 스크롤 막대를 끄는 동안 창 전체를 덮어 포인터를 받는 층.
    pub(super) fn files_scroll_drag_layer(
        &self,
        sizes: Sizes,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let panel = self.files.as_ref()?;
        let (start_y, start_scrolled) = panel.scroll_drag?;
        let handle = panel.scroll.0.borrow().base_handle.clone();
        let min_len = f32::from(sizes.px(SCROLLBAR_MIN));
        let move_to = move |pointer_y: f32| {
            let viewport = f32::from(handle.bounds().size.height);
            let max = f32::from(handle.max_offset().height);
            let Some((_, len)) = scroll_thumb(viewport, max, start_scrolled, min_len) else {
                return;
            };
            let track = (viewport - len).max(1.0);
            let scrolled = (start_scrolled + (pointer_y - start_y) * max / track).clamp(0.0, max);
            let offset = handle.offset();
            handle.set_offset(gpui::point(offset.x, px(-scrolled)));
        };
        let finish = |view: &mut Self, cx: &mut Context<Self>| {
            if let Some(panel) = &mut view.files {
                panel.scroll_drag = None;
            }
            cx.notify();
        };
        let moving = move_to.clone();
        Some(
            div()
                .id("files-scroll-drag-layer")
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_move(
                    cx.listener(move |view, event: &gpui::MouseMoveEvent, _, cx| {
                        if event.pressed_button != Some(MouseButton::Left) {
                            finish(view, cx);
                            return;
                        }
                        moving(f32::from(event.position.y));
                        cx.notify();
                    }),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |view, event: &gpui::MouseUpEvent, _, cx| {
                        move_to(f32::from(event.position.y));
                        finish(view, cx);
                    }),
                )
                .into_any_element(),
        )
    }

    /// 행 아이콘: 고른 아이콘 테마가 그 항목을 그리면 그 그림, 아니면 SF Symbol.
    fn row_icon(
        &self,
        row: &Row,
        look: &RowLook,
        colors: &UiColors,
        window: &Window,
    ) -> AnyElement {
        if let Some(path) = self.icon_theme.as_deref().and_then(|theme: &IconTheme| {
            theme.icon(&row.name, &row.path, row.is_dir, row.expanded, look.light)
        }) {
            return img(path.to_path_buf())
                .flex_none()
                .size(px(look.font))
                .into_any_element();
        }
        glyph(
            file_symbol(&row.name, row.is_dir, row.expanded),
            look.font,
            if row.is_dir {
                colors.accent
            } else {
                colors.fg_muted
            },
            window,
        )
        .into_any_element()
    }

    /*
     * 트리 행 누르기
     *
     * 변경 전 정책 - 누르는 순간(mouse down) 고르고 폴더는 펼침 토글, 파일은 두 번 눌러야 열렸다.
     * 변경 후 정책 - 누르는 순간에는 고르기만 한다(⌘ 토글·⇧ 범위). 여러 개 고른 행을 그냥 누르면 끌 수 있게 선택을
     *   그대로 두고, 떼면(click) 그 행 하나로 줄인다. 떼면 폴더는 펼침 토글, 파일은 미리보기 탭으로 열고, 두 번
     *   누르면 고정 탭. 끌기를 시작하면 떼기(click)는 일어나지 않는다.
     * 변경 이유 - 한 번 눌러 열기(미리보기 탭)·두 번 눌러 고정·선택째 끌기.
     * 영향 범위 - 파일 패널 행의 왼쪽 단추.
     */
    fn file_row(
        &mut self,
        row: Row,
        look: RowLook,
        colors: &UiColors,
        sizes: Sizes,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let color = state_color(row.state, colors);
        let badge = state_badge(row.state);
        let indent = INDENT * row.depth as f32 + 6.0;
        let font = look.font;
        let (down, click, right, hover) = (row.clone(), row.clone(), row.clone(), row.clone());
        let editing = self
            .files
            .as_ref()
            .and_then(|p| p.rename.as_ref())
            .filter(|r| r.path == row.path)
            .map(|r| r.field.clone());
        let icon = self.row_icon(&row, &look, colors, window);
        let ghost_colors = colors.clone();
        let label = match self.files.as_ref() {
            Some(p) if look.selected && p.tree.selection.len() > 1 => {
                crate::l10n::trf("%@ items", &[&p.tree.selection.len().to_string()])
            }
            _ => row.name.clone(),
        };
        let name: AnyElement = match editing {
            Some(field) => div()
                .id("files-rename")
                .flex()
                .flex_1()
                .min_w(px(0.0))
                .h(sizes.px(ROW_HEIGHT - 4.0))
                .px(sizes.px(3.0))
                .items_center()
                .rounded(sizes.px(base::RADIUS_SM))
                .border_1()
                .border_color(colors.accent)
                .bg(colors.bg)
                .text_color(colors.fg)
                // 칸 안을 눌러도 행 처리(트리로 키보드 옮기기·고르기)가 돌지 않게 한다.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .child(field)
                .into_any_element(),
            None => div()
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_color(color)
                .child(row.name.clone())
                .into_any_element(),
        };
        let renaming = self
            .files
            .as_ref()
            .and_then(|p| p.rename.as_ref())
            .is_some_and(|r| r.path == row.path);
        div()
            .id(gpui::SharedString::from(format!("file:{}", row.path)))
            .w_full()
            .flex()
            .items_center()
            .gap(sizes.spacing(1))
            .h(sizes.px(ROW_HEIGHT))
            .pl(sizes.px(indent))
            .pr(sizes.spacing(3))
            .when(look.selected, |b| b.bg(colors.accent_soft))
            .when(!look.selected, |b| b.hover(|s| s.bg(colors.hover)))
            .when(look.drop, |b| {
                b.bg(colors.accent_soft)
                    .border_1()
                    .border_color(colors.accent)
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                    if let Some(panel) = &mut view.files {
                        window.focus(&panel.focus);
                        let mods = event.modifiers;
                        let keep_group = !mods.platform
                            && !mods.shift
                            && panel.tree.selection.len() > 1
                            && panel.tree.selection.contains(&down.path);
                        if !keep_group {
                            panel.tree.click(&down.path, mods.platform, mods.shift);
                        }
                    }
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .on_click(cx.listener(move |view, event: &ClickEvent, _, cx| {
                let mods = event.modifiers();
                if mods.platform || mods.shift {
                    return;
                }
                if let Some(panel) = &mut view.files {
                    panel.tree.click(&click.path, false, false);
                }
                let mode = if event.click_count() >= 2 {
                    OpenMode::Keep
                } else {
                    OpenMode::Preview
                };
                view.activate_row(&click, mode, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    view.file_menu(Some(right.clone()), event.position, window, cx);
                }),
            )
            .when(!renaming, |b| {
                b.on_drag(
                    DraggedFiles {
                        path: row.path.clone(),
                        label,
                    },
                    move |d, _, _, cx| {
                        cx.new(|_| {
                            super::project_sidebar::DragGhost::new(
                                d.label.clone(),
                                ghost_colors.clone(),
                            )
                        })
                    },
                )
            })
            .on_drag_move(
                cx.listener(move |view, event: &DragMoveEvent<DraggedFiles>, _, cx| {
                    if event.bounds.contains(&event.event.position) {
                        let dragged = event.drag(cx).clone();
                        view.drag_hover(true, Some(hover.clone()), &dragged, cx);
                    }
                }),
            )
            .child(div().w(sizes.px(12.0)).flex_none().when(row.is_dir, |b| {
                b.child(glyph(
                    if row.expanded {
                        "chevron.down"
                    } else {
                        "chevron.right"
                    },
                    font * 0.7,
                    colors.fg_dim,
                    window,
                ))
            }))
            .child(icon)
            .child(name)
            .when(!badge.is_empty(), |b| {
                b.child(
                    div()
                        .flex_none()
                        .text_color(color)
                        .text_size(sizes.px(base::FONT_FOOTNOTE))
                        .child(badge),
                )
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_icons() {
        assert!(valid_name("a.txt") && valid_name(".env"));
        for bad in ["", ".", "..", "a/b", "a\0b"] {
            assert!(!valid_name(bad), "{bad:?}");
        }
        assert_eq!(file_symbol("src", true, true), "folder.fill");
        assert_eq!(
            file_symbol("Main.RS", false, false),
            "chevron.left.forwardslash.chevron.right"
        );
        assert_eq!(file_symbol("logo.PNG", false, false), "photo");
        assert_eq!(file_symbol("Makefile", false, false), "doc");
        // Swift testFileIconsCoverCommonCases 의 폴더 특례: 의존성·빌드 산출물 폴더는 상자.
        assert_eq!(file_symbol("node_modules", true, false), "shippingbox");
        assert_eq!(file_symbol("DerivedData", true, true), "shippingbox");
        assert_eq!(file_symbol("target", true, false), "shippingbox");
        assert_eq!(
            file_symbol("node_modules", false, false),
            "doc",
            "같은 이름 파일은 특례 아님"
        );
        assert_eq!(file_symbol("sources", true, false), "folder");
        assert_eq!(
            (join("", "a"), join("d", "a")),
            ("a".to_string(), "d/a".to_string())
        );
        assert_eq!(state_badge(Some(FileState::Untracked)), "U");
    }

    // ── 파일 열기·터미널 폴더 따라가기 시험 ──
    //
    // 앱이 탭 모델을 직접
    // 가지므로 같은 상황 → 같은 결정(그 탭으로 가기·미리보기 탭 바꿔 쓰기·새 탭)을 [`plan_open`] 으로 본다. 죽은 탭
    // 정리·오래된 등록 정리·바꿔 쓰기 요청 응답(거절·무응답)은 핸드셰이크가 없어 대응이 없다.

    use beamlink_protocol::Uuid;

    fn id(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    fn editor(path: &str) -> PaneContent {
        PaneContent::Editor { path: path.into() }
    }

    fn tab(n: u128, pane: u128, path: &str, scope: &str) -> Tab {
        Tab::new(
            id(n),
            LayoutNode::leaf(id(pane), editor(path)),
            Some(scope.into()),
        )
    }

    /// 경로가 절대라 루트가 다르면 다른 파일이다.
    #[test]
    fn the_tab_already_showing_the_file_is_reused() {
        let tabs = vec![
            tab(1, 11, "/p/README.md", "/p"),
            tab(2, 21, "/other/README.md", "/other"),
            tab(3, 31, "/p/docs/README.md", "/p"),
        ];
        for mode in [OpenMode::Preview, OpenMode::Keep, OpenMode::Fresh] {
            assert_eq!(
                plan_open(
                    &tabs,
                    Some("/p"),
                    Some("/p"),
                    None,
                    &editor("/p/README.md"),
                    mode
                ),
                OpenPlan::Existing {
                    tab: id(1),
                    pane: id(11)
                }
            );
        }
        assert_eq!(
            plan_open(
                &tabs,
                Some("/p"),
                Some("/p"),
                None,
                &editor("/p/src/x.js"),
                OpenMode::Fresh
            ),
            OpenPlan::New
        );
    }

    /// 새 탭을 만든 뒤 같은 파일을 다시 열면 그 탭.
    #[test]
    fn a_second_open_goes_to_the_tab_the_first_made() {
        let mut tabs = Vec::new();
        let content = editor("/p/src/new.js");
        assert_eq!(
            plan_open(
                &tabs,
                Some("/p"),
                Some("/p"),
                None,
                &content,
                OpenMode::Fresh
            ),
            OpenPlan::New
        );
        tabs.push(tab(7, 71, "/p/src/new.js", "/p"));
        assert_eq!(
            plan_open(
                &tabs,
                Some("/p"),
                Some("/p"),
                Some(id(7)),
                &content,
                OpenMode::Fresh
            ),
            OpenPlan::Existing {
                tab: id(7),
                pane: id(71)
            }
        );
    }

    /// 손대지 않은 미리보기 탭만 바꿔 쓰고, 고정한 탭은 바꾸지 않으며, 탭 재사용을 끄면 늘 새 탭. 앱이 미리보기 표시를
    /// 직접 안다 — 편집하면 표시가 지워진다(`keep_tab`).
    #[test]
    fn the_preview_tab_is_replaced_only_while_untouched_and_reuse_is_on() {
        let tabs = vec![tab(1, 11, "/p/a.js", "/p")];
        let b = editor("/p/b.js");
        assert_eq!(
            plan_open(
                &tabs,
                Some("/p"),
                Some("/p"),
                Some(id(1)),
                &b,
                OpenMode::Preview
            ),
            OpenPlan::Replace {
                tab: id(1),
                pane: id(11)
            }
        );
        // 편집해 고정된 탭(미리보기 표시 없음)은 바꿔 쓰지 않는다.
        assert_eq!(
            plan_open(&tabs, Some("/p"), Some("/p"), None, &b, OpenMode::Preview),
            OpenPlan::New
        );
        // 재사용 끔: 트리 한 번 누름도 고정 → 새 탭.
        let mode = tree_open_mode(OpenMode::Preview, false);
        assert_eq!(mode, OpenMode::Keep);
        assert_eq!(
            plan_open(&tabs, Some("/p"), Some("/p"), Some(id(1)), &b, mode),
            OpenPlan::New
        );
        assert_eq!(tree_open_mode(OpenMode::Preview, true), OpenMode::Preview);
        // 다른 프로젝트의 미리보기 탭, 나뉜 탭은 바꿔 쓰지 않는다.
        assert_eq!(reusable_preview(&tabs, Some(id(1)), Some("/other")), None);
        let mut split = tab(2, 21, "/p/a.js", "/p");
        assert!(split.root.split(
            id(21),
            super::super::model::layout::Direction::Right,
            LayoutNode::leaf(id(22), editor("/p/c.js")),
            id(23)
        ));
        assert_eq!(reusable_preview(&[split], Some(id(2)), Some("/p")), None);
    }

    /// ⌘P·검색 결과(Fresh)는 미리보기 탭이 있어도 새 탭, 같은 파일이 열려
    /// 있으면 그 탭(갈 줄은 `take_goto` 가 그 페인에 넘긴다).
    #[test]
    fn quick_open_and_search_results_open_fresh_or_existing() {
        let tabs = vec![tab(1, 11, "/p/a.js", "/p")];
        assert_eq!(
            plan_open(
                &tabs,
                Some("/p"),
                Some("/p"),
                Some(id(1)),
                &editor("/p/src/main.js"),
                OpenMode::Fresh
            ),
            OpenPlan::New
        );
        assert_eq!(
            plan_open(
                &tabs,
                Some("/p"),
                Some("/p"),
                Some(id(1)),
                &editor("/p/a.js"),
                OpenMode::Fresh
            ),
            OpenPlan::Existing {
                tab: id(1),
                pane: id(11)
            }
        );
    }

    /// 시험용 프로젝트 폴더(`app/src/lib`). 추종 폴더는 실제로 있어야 한다.
    struct Project(std::path::PathBuf);

    impl Project {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("bl-follow-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("app/src/lib")).unwrap();
            std::fs::create_dir_all(dir.join("app-old/src")).unwrap();
            Self(dir.canonicalize().unwrap())
        }

        fn path(&self, rel: &str) -> String {
            self.0.join(rel).display().to_string()
        }
    }

    impl Drop for Project {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// 트리는 포커스된 터미널 폴더에서 시작해 cd 를 따라간다. 프로젝트 밖 터미널·설정을 끈 경우·읽을 수 없거나 지워진
    /// 폴더는 프로젝트 루트. 폴더는 절대 경로와 출처("terminal")로 주고, 터미널이 루트에 있으면 루트 + 출처 "terminal".
    #[test]
    fn the_panel_starts_at_the_terminal_folder_inside_the_project() {
        let p = Project::new("base");
        let app = p.path("app");
        let at = |cwd: &str, follow: bool| files_base(&app, follow, Some(cwd));
        assert_eq!(
            at(&p.path("app/src"), true),
            (p.path("app/src"), "terminal")
        );
        assert_eq!(
            at(&p.path("app/src/lib"), true),
            (p.path("app/src/lib"), "terminal")
        );
        assert_eq!(at(&app, true), (app.clone(), "terminal"));
        assert_eq!(
            at(&format!("{app}/"), true).1,
            "terminal",
            "끝 / 도 프로젝트 루트"
        );
        assert_eq!(
            at(&p.path("app-old/src"), true),
            (app.clone(), "folder"),
            "이름 앞부분만 같은 옆 폴더"
        );
        assert_eq!(
            at(&p.0.display().to_string(), true),
            (app.clone(), "folder"),
            "프로젝트 위"
        );
        assert_eq!(at("/home/me", true), (app.clone(), "folder"));
        assert_eq!(
            at(&p.path("app/src"), false),
            (app.clone(), "folder"),
            "따라가기 끔"
        );
        assert_eq!(files_base(&app, true, None), (app.clone(), "folder"));
        // 없는(목록을 못 읽는) 터미널 폴더, 지운 터미널 폴더 → 프로젝트 루트.
        assert_eq!(at(&p.path("app/build"), true), (app.clone(), "folder"));
        std::fs::remove_dir_all(p.0.join("app/src/lib")).unwrap();
        assert_eq!(at(&p.path("app/src/lib"), true), (app.clone(), "folder"));
    }

    /// 터미널이 아닌 페인이 포커스면 같은 소속 폴더에서 마지막 터미널 폴더를 그대로.
    /// 포커스가 아예 없거나(빈 창) 다른 프로젝트로 가면 따를 폴더가 없다.
    #[test]
    fn focusing_a_non_terminal_pane_keeps_the_terminal_folder() {
        use super::super::git_surfaces::{FocusedPane, follow_cwd};
        let mut kept = None;
        let src = || FocusedPane::Terminal(Some("/work/app/src".into()));
        assert_eq!(
            follow_cwd(src(), Some("/work/app"), &mut kept).as_deref(),
            Some("/work/app/src")
        );
        assert_eq!(
            follow_cwd(FocusedPane::Other, Some("/work/app"), &mut kept).as_deref(),
            Some("/work/app/src")
        );
        assert_eq!(
            follow_cwd(FocusedPane::Other, Some("/elsewhere"), &mut kept),
            None
        );
        assert_eq!(
            follow_cwd(FocusedPane::Nothing, Some("/work/app"), &mut kept),
            None
        );
        assert_eq!(
            follow_cwd(FocusedPane::Terminal(None), Some("/work/app"), &mut kept),
            None
        );
        let lib = FocusedPane::Terminal(Some("/work/app/src/lib".into()));
        follow_cwd(lib, Some("/work/app"), &mut kept);
        assert_eq!(
            follow_cwd(FocusedPane::Other, Some("/work/app"), &mut kept).as_deref(),
            Some("/work/app/src/lib"),
            "cd 를 따라간 마지막 폴더"
        );
        let mut empty = None;
        assert_eq!(
            follow_cwd(FocusedPane::Other, Some("/work/app"), &mut empty),
            None
        );
    }
}
