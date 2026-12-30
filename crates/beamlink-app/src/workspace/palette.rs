//! 커맨드 팔레트·워크트리 피커·테마 피커. 모양·키는 모달 피커(`picker.rs`).
//!
//! - 커맨드 팔레트(⇧⌘P): 지금 워크스페이스에서 할 수 있는 일. 지금 할 수 없는 것(탭 없음·폴더 하나뿐)은
//!   보이되 흐리게. 하위 피커(프로젝트·워크트리·테마)를 여는 명령은 팔레트를 닫고 그 피커를 연다.
//! - 워크트리 피커(⌥⌘W): 지금 프로젝트의 폴더(기본·워크트리·내부 저장소), 지금 폴더에 체크. "폴더
//!   없음"은 고를 수 없다.
//! - 테마 피커: 지금 창 외관(다크/라이트)의 테마를 고른다. 고르는
//!   동안 바로 입혀 보고, 확인하면 저장, 닫으면 원래 테마로.
//! - 키 묶음은 `keys.rs`(단축키 표), 오른쪽 배지는 그 표의 지금 키를 보인다. 테마 피커는 기본 키가
//!   없다(⇧⌘K 는 앱의 로그 지우기 — 현행 키 유지).

use gpui::{AnyWindowHandle, Context, Window};

use super::dialog::PromptPurpose;
use super::model::keymap::{Shortcut, glyph};
use super::model::picker::{PickerItem, PickerOutcome};
use super::model::worktrees::{Folder, project_folders};
use super::picker::PickerPurpose;
use super::settings::{DARK_THEME_KEY, LIGHT_THEME_KEY};
use super::view::{WorkspaceRequest, WorkspaceView};
use crate::l10n::tr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteCommand {
    NewTab,
    CloseTab,
    ToggleSidebar,
    SwitchProject,
    SwitchWorktree,
    SelectTheme,
    AddFolder,
    NewGroup,
    /// 설정은 하나다(워크스페이스 창의 설정 탭) — 옛 "워크스페이스 설정" 명령은 합쳤다.
    OpenSettings,
    ExistingTerminals,
    /// 파일 패널·빠른 열기·내용 검색(files 명령).
    ToggleFiles,
    GoToFile,
    FindInFiles,
    /// 노트 열기(명령)·퀵 메모 패널. 이슈·배포·브랜치 청소는 사이드바 프로젝트 메뉴에서 연다.
    OpenNotes,
    QuickMemo,
}

impl PaletteCommand {
    pub const ALL: [Self; 15] = [
        Self::NewTab,
        Self::CloseTab,
        Self::ToggleSidebar,
        Self::SwitchProject,
        Self::SwitchWorktree,
        Self::SelectTheme,
        Self::AddFolder,
        Self::NewGroup,
        Self::OpenSettings,
        Self::ExistingTerminals,
        Self::ToggleFiles,
        Self::GoToFile,
        Self::FindInFiles,
        Self::OpenNotes,
        Self::QuickMemo,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::NewTab => "tab.new",
            Self::CloseTab => "tab.close",
            Self::ToggleSidebar => "sidebar.toggle",
            Self::SwitchProject => "project.switch",
            Self::SwitchWorktree => "worktree.switch",
            Self::SelectTheme => "theme.select",
            Self::AddFolder => "project.add",
            Self::NewGroup => "group.new",
            Self::OpenSettings => "settings.open",
            Self::ExistingTerminals => "terminal.existing",
            Self::ToggleFiles => "files.toggle",
            Self::GoToFile => "files.quickOpen",
            Self::FindInFiles => "files.find",
            Self::OpenNotes => "notes.open",
            Self::QuickMemo => "notes.quick",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.id() == id)
    }

    /// 영어 키(띄울 때 지역화).
    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::NewTab => "New Tab",
            Self::CloseTab => "Close Tab",
            Self::ToggleSidebar => "Toggle Sidebar",
            Self::SwitchProject => "Switch to Project…",
            Self::SwitchWorktree => "Switch Worktree…",
            Self::SelectTheme => "Select Theme…",
            Self::AddFolder => "Add Folder…",
            Self::NewGroup => "New Group…",
            Self::OpenSettings => "BeamLink App Settings…",
            Self::ExistingTerminals => "Open Existing Terminal…",
            Self::ToggleFiles => "Toggle Files",
            Self::GoToFile => "Go to File…",
            Self::FindInFiles => "Find in Files…",
            Self::OpenNotes => "Open Notes",
            Self::QuickMemo => "Quick Memo…",
        }
    }

    /// 검색에만 쓰는 말.
    fn keywords(self) -> &'static [&'static str] {
        match self {
            Self::NewTab => &["terminal", "session"],
            Self::CloseTab => &["terminal"],
            Self::ToggleSidebar => &["projects", "panel", "hide", "show"],
            Self::SwitchProject => &["open", "go"],
            Self::SwitchWorktree => &["branch", "submodule"],
            Self::SelectTheme => &["appearance", "color", "dark", "light"],
            Self::AddFolder => &["project", "repository"],
            Self::NewGroup => &["workspace"],
            Self::OpenSettings => &[
                "preferences",
                "workspace",
                "connection",
                "phone",
                "appearance",
                "tips",
                "size",
            ],
            Self::ExistingTerminals => &["session", "background", "running"],
            Self::ToggleFiles => &["explorer", "tree", "panel"],
            Self::GoToFile => &["open", "quick", "fuzzy"],
            Self::FindInFiles => &["search", "grep", "text"],
            Self::OpenNotes => &["memo", "markdown", "journal"],
            Self::QuickMemo => &["note", "jot", "write", "scratch", "sticky"],
        }
    }

    /// 같은 일을 하는 워크스페이스 단축키(배지). 앱 설정은 앱 메뉴의 ⌘,(고정).
    pub fn shortcut(self) -> Option<Shortcut> {
        match self {
            Self::NewTab => Some(Shortcut::NewTab),
            Self::CloseTab => Some(Shortcut::CloseTab),
            Self::ToggleSidebar => Some(Shortcut::ToggleSidebar),
            Self::SwitchProject => Some(Shortcut::SwitchProject),
            Self::SwitchWorktree => Some(Shortcut::SwitchWorktree),
            Self::SelectTheme => Some(Shortcut::SelectTheme),
            Self::AddFolder => Some(Shortcut::AddProject),
            Self::ExistingTerminals => Some(Shortcut::ExistingTerminals),
            Self::ToggleFiles => Some(Shortcut::ToggleFiles),
            Self::GoToFile => Some(Shortcut::QuickOpen),
            Self::FindInFiles => Some(Shortcut::FindInFiles),
            Self::QuickMemo => Some(Shortcut::QuickNote),
            Self::NewGroup | Self::OpenSettings | Self::OpenNotes => None,
        }
    }
}

/// 팔레트 항목. `enabled` 가 false 인 명령은 흐리게(고를 수 없음). `label` = 단축키의 지금 키 글리프.
pub fn command_items(
    enabled: impl Fn(PaletteCommand) -> bool,
    label: impl Fn(Shortcut) -> Option<String>,
) -> Vec<PickerItem> {
    PaletteCommand::ALL
        .into_iter()
        .map(|command| PickerItem {
            keywords: command
                .keywords()
                .iter()
                .map(|k| (*k).to_string())
                .collect(),
            badge: match command {
                PaletteCommand::OpenSettings => Some(glyph("cmd-,")),
                other => other.shortcut().and_then(&label),
            },
            disabled: !enabled(command),
            ..PickerItem::new(command.id(), tr(command.title()))
        })
        .collect()
}

/// 워크트리 피커 항목: 프로젝트 폴더 다음 다른 폴더. 이름은 브랜치(내부 저장소는 폴더 이름).
pub fn worktree_items(
    project: &str,
    trees: &[Folder],
    active: Option<&str>,
    short: impl Fn(&str) -> String,
) -> Vec<PickerItem> {
    project_folders(project, trees)
        .into_iter()
        .map(|path| {
            let info = trees.iter().find(|f| f.path == path);
            let folder_name = path.rsplit('/').next().unwrap_or_default().to_string();
            let inner = info.is_some_and(Folder::is_inner_repo);
            let branch = info.and_then(|f| f.branch.clone());
            let title = if inner {
                folder_name.clone()
            } else {
                branch.clone().unwrap_or_else(|| folder_name.clone())
            };
            let badge = if path == project {
                "primary"
            } else if inner {
                "repo"
            } else {
                "worktree"
            };
            PickerItem {
                detail: Some(short(&path)),
                keywords: std::iter::once(folder_name).chain(branch).collect(),
                badge: Some(badge.to_string()),
                disabled: info.is_some_and(|f| f.is_prunable),
                checked: active == Some(path.as_str()),
                ..PickerItem::new(path.clone(), title)
            }
        })
        .collect()
}

/*
 * 테마 피커 미리보기 (사용자 요청 2026-12-07)
 *
 * 변경 전 정책 - 하이라이트한 테마를 저장된 설정 값에 직접 써서 입혀 봤고, 닫을 때 원래 값으로 되돌렸다. 외관은 창(시스템)
 *   그대로라 다크 화면에서 라이트 테마를 고르면 아무것도 바뀌지 않았다.
 * 변경 후 정책 - 열린 테마 피커가 (그 피커의 외관, 하이라이트한 테마 — 검색 결과가 없으면 원래 테마)를 돌려주고 판정 지점이
 *   그대로 쓴다. 피커가 열린 동안은 그 외관으로 그려지고, 닫히면(확정·Escape·바깥 클릭) 미리보기도 함께 사라진다.
 *   저장은 Enter·클릭 확정 때만.
 * 변경 이유 - 반대 외관의 테마도 고르면서 보이게, 미리보기가 저장 값에 섞이지 않게.
 * 영향 범위 - 테마 피커(명령 팔레트 Select Theme·설정 탭 테마 칸)가 열린 동안의 워크스페이스 색. 다른 피커는 영향 없음.
 */
pub fn theme_preview<'a>(
    purpose: &'a PickerPurpose,
    selected: Option<&'a str>,
) -> Option<(bool, &'a str)> {
    match purpose {
        PickerPurpose::Theme { dark, original } => {
            Some((*dark, selected.unwrap_or(original.as_str())))
        }
        _ => None,
    }
}

/// 테마 피커 항목: 카탈로그 순서, 지금 테마에 체크.
pub fn theme_items(names: &[String], current: &str) -> Vec<PickerItem> {
    names
        .iter()
        .map(|name| PickerItem {
            checked: name == current,
            ..PickerItem::new(name.clone(), name.clone())
        })
        .collect()
}

fn short_path(path: &str, home: &str) -> String {
    match path.strip_prefix(home) {
        Some("") => "~".into(),
        Some(rest) if rest.starts_with('/') => format!("~{rest}"),
        _ => path.to_string(),
    }
}

impl WorkspaceView {
    /// 지금 보이는 폴더와 그 프로젝트.
    fn current_folder_and_project(&self) -> Option<(String, String)> {
        let index = self.folder_index();
        let scope = self
            .arrangement
            .active_scope
            .as_deref()
            .filter(|s| !s.is_empty())?;
        index
            .owner(scope)
            .map(|(folder, project)| (folder.to_string(), project.to_string()))
    }

    fn selected_tab(&self) -> Option<beamlink_protocol::Uuid> {
        let scope = self
            .arrangement
            .active_scope
            .as_deref()
            .filter(|s| !s.is_empty());
        self.arrangement.selected(scope).map(|t| t.id)
    }

    fn command_enabled(&self, command: PaletteCommand) -> bool {
        match command {
            PaletteCommand::CloseTab => self.selected_tab().is_some(),
            PaletteCommand::ExistingTerminals => !self.background_sessions().is_empty(),
            PaletteCommand::SwitchWorktree => {
                self.current_folder_and_project()
                    .is_some_and(|(_, project)| {
                        let trees = self.worktrees.get(&project).map_or(&[][..], Vec::as_slice);
                        project_folders(&project, trees).len() > 1
                    })
            }
            // 지금 폴더가 있어야 찾을 곳이 있다.
            PaletteCommand::GoToFile | PaletteCommand::FindInFiles | PaletteCommand::OpenNotes => {
                self.arrangement
                    .active_scope
                    .as_deref()
                    .is_some_and(|s| !s.is_empty())
            }
            _ => true,
        }
    }

    pub(super) fn open_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items = command_items(|c| self.command_enabled(c), |s| super::keys::label(cx, s));
        self.open_picker_overlay(
            PickerPurpose::Commands,
            tr("Type a command…"),
            items,
            None,
            window,
            cx,
        );
    }

    /// 지금 프로젝트의 폴더로(⌥⌘W). 프로젝트가 없거나 폴더가 하나뿐이면 열지 않는다.
    pub(super) fn open_worktree_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.command_enabled(PaletteCommand::SwitchWorktree) {
            return;
        }
        let Some((folder, project)) = self.current_folder_and_project() else {
            return;
        };
        let trees = self.worktrees.get(&project).map_or(&[][..], Vec::as_slice);
        let home = self.home.clone();
        let items = worktree_items(&project, trees, Some(&folder), |p| short_path(p, &home));
        self.open_picker_overlay(
            PickerPurpose::SwitchWorktree,
            tr("Switch Worktree…"),
            items,
            Some(&folder),
            window,
            cx,
        );
    }

    /// 지금 워크스페이스 외관(외관 모드 반영)의 테마를 고른다.
    pub(super) fn open_theme_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dark = self.is_dark(window);
        self.open_theme_picker_for(dark, window, cx);
    }

    /// 라이트·다크 중 하나의 테마를 검색 피커로 고른다(설정 탭의 테마 칸도 이것을 연다 — 번들 테마가
    /// 천 개가 넘어 메뉴로는 고를 수 없다).
    pub(super) fn open_theme_picker_for(
        &mut self,
        dark: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = if dark {
            self.settings.dark_theme.clone()
        } else {
            self.settings.light_theme.clone()
        };
        let names: Vec<String> = self
            .catalog
            .entries
            .iter()
            .map(|e| e.name.clone())
            .collect();
        let items = theme_items(&names, &current);
        let placeholder = tr(if dark {
            "Select Dark Theme…"
        } else {
            "Select Light Theme…"
        });
        self.open_picker_overlay(
            PickerPurpose::Theme {
                dark,
                original: current.clone(),
            },
            placeholder,
            items,
            Some(&current),
            window,
            cx,
        );
    }

    fn set_theme(&mut self, dark: bool, name: &str) {
        if dark {
            self.settings.dark_theme = name.to_string();
        } else {
            self.settings.light_theme = name.to_string();
        }
    }

    /// 열린 테마 피커가 입혀 보는 (외관, 테마). 피커가 닫혀 있으면 없음 — 판정이 저장된 값으로 돌아간다.
    pub(super) fn theme_preview(&self) -> Option<(bool, &str)> {
        let Some(super::dialog::Dialog::Picker(picker)) = &self.dialog else {
            return None;
        };
        theme_preview(&picker.purpose, picker.state.selected_id())
    }

    /// 팔레트·워크트리·테마 피커의 결과.
    pub(super) fn apply_palette_picker(
        &mut self,
        purpose: PickerPurpose,
        outcome: PickerOutcome,
        window: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        match (purpose, outcome) {
            (PickerPurpose::Commands, PickerOutcome::Confirmed(id)) => {
                if let Some(command) = PaletteCommand::from_id(&id) {
                    // 다른 피커·창을 여는 명령이 있어 창을 다시 얻어 실행한다(지금은 창이 없다).
                    let view = cx.entity().downgrade();
                    cx.spawn(async move |_, cx| {
                        let _ = window.update(cx, |_, window, cx| {
                            let _ = view.update(cx, |view, cx| {
                                view.run_command(command, window, cx);
                            });
                        });
                    })
                    .detach();
                }
            }
            (PickerPurpose::SwitchWorktree, PickerOutcome::Confirmed(path)) => {
                self.set_active_folder(Some(path), cx);
            }
            (PickerPurpose::Theme { dark, .. }, PickerOutcome::Confirmed(name)) => {
                self.set_theme(dark, &name);
                crate::macos::UserDefaults::standard().set_string(
                    if dark {
                        DARK_THEME_KEY
                    } else {
                        LIGHT_THEME_KEY
                    },
                    &name,
                );
            }
            // 확정 없이 끝났다: 미리보기는 저장하지 않았으니 할 일이 없다(판정이 저장된 테마로 돌아간다).
            (_, PickerOutcome::Submitted(_)) => {}
            (
                PickerPurpose::SwitchProject
                | PickerPurpose::Sessions
                | PickerPurpose::QuickOpen { .. }
                | PickerPurpose::AddFolder { .. },
                PickerOutcome::Confirmed(_),
            ) => {}
        }
        cx.notify();
    }

    fn run_command(
        &mut self,
        command: PaletteCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.command_enabled(command) {
            return;
        }
        match command {
            PaletteCommand::NewTab => cx.emit(WorkspaceRequest::NewTab),
            PaletteCommand::CloseTab => {
                if let Some(tab) = self.selected_tab() {
                    self.close_tabs(&[tab], cx);
                }
            }
            PaletteCommand::ToggleSidebar => self.toggle_sidebar(cx),
            PaletteCommand::SwitchProject => self.open_project_switcher(window, cx),
            PaletteCommand::SwitchWorktree => self.open_worktree_picker(window, cx),
            PaletteCommand::SelectTheme => self.open_theme_picker(window, cx),
            PaletteCommand::AddFolder => self.add_folders(None, window, cx),
            PaletteCommand::NewGroup => self.open_prompt(
                PromptPurpose::NewGroup { then_move: None },
                tr("New Group"),
                "",
                window,
                cx,
            ),
            PaletteCommand::OpenSettings => crate::menus::open_settings(cx),
            PaletteCommand::ExistingTerminals => self.open_session_picker(window, cx),
            PaletteCommand::ToggleFiles => {
                self.set_files_panel(!self.settings.files_panel_open, cx)
            }
            PaletteCommand::GoToFile => self.open_quick_open(window, cx),
            PaletteCommand::FindInFiles => self.open_find_in_files(window, cx),
            PaletteCommand::OpenNotes => {
                self.open_notes_here(cx);
            }
            PaletteCommand::QuickMemo => self.quick_note(cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_ids_round_trip_and_disabled_commands_stay_visible() {
        let ids: std::collections::BTreeSet<_> =
            PaletteCommand::ALL.iter().map(|c| c.id()).collect();
        assert_eq!(ids.len(), PaletteCommand::ALL.len(), "ids are unique");
        for command in PaletteCommand::ALL {
            assert_eq!(PaletteCommand::from_id(command.id()), Some(command));
        }
        assert_eq!(PaletteCommand::from_id("nope"), None);
        // 사이드바 바꾸기 기능은 두지 않는다(기본 사이드바가 그 구성이다) — 사이드바 명령은 보이기/숨기기뿐.
        let sidebar: Vec<_> = PaletteCommand::ALL
            .iter()
            .map(|c| c.id())
            .filter(|id| id.contains("sidebar"))
            .collect();
        assert_eq!(sidebar, ["sidebar.toggle"]);
        let keymap = super::super::model::keymap::Keymap::default();
        let items = command_items(|c| c != PaletteCommand::CloseTab, |s| keymap.label(s));
        // 이슈·배포·브랜치 청소는 팔레트가 아니라 사이드바 프로젝트 메뉴에서 연다.
        assert_eq!(items.len(), 15);
        assert_eq!(items[13].badge, None, "Open Notes has no default key");
        assert_eq!(items[14].badge.as_deref(), Some("⌃⇧N"), "Quick Memo");
        assert_eq!(items[11].badge.as_deref(), Some("⌘P"), "Go to File");
        // 설정 명령은 하나뿐이다.
        let settings: Vec<_> = items
            .iter()
            .filter(|i| i.id.starts_with("settings."))
            .map(|i| i.id.as_str())
            .collect();
        assert_eq!(settings, ["settings.open"]);
        assert!(items[1].disabled && !items[0].disabled);
        assert_eq!(items[4].badge.as_deref(), Some("⌥⌘W"));
        assert_eq!(items[0].badge.as_deref(), Some("⌘T"));
        assert_eq!(items[5].badge, None, "theme picker has no default key");
        assert_eq!(items[8].badge.as_deref(), Some("⌘,"));
        assert!(items[5].keywords.contains(&"dark".to_string()));
    }

    fn folder(path: &str, branch: Option<&str>) -> Folder {
        let mut list =
            super::super::model::worktrees::parse_worktrees(&format!("worktree {path}\n"));
        let mut f = list.remove(0);
        f.is_main = false;
        f.branch = branch.map(str::to_string);
        f
    }

    #[test]
    fn worktree_items_name_rows_by_branch_and_skip_missing_folders() {
        let mut main = folder("/r", Some("main"));
        main.is_main = true;
        let wt = folder("/r.worktrees/x", Some("feature/x"));
        let mut gone = folder("/r.worktrees/gone", Some("old"));
        gone.is_prunable = true;
        let mut sub = folder("/r/libs/core", Some("main"));
        sub.kind = super::super::model::worktrees::FolderKind::Submodule;
        let trees = vec![main, wt, gone, sub];
        let items = worktree_items("/r", &trees, Some("/r.worktrees/x"), |p| p.to_string());
        let rows: Vec<(&str, &str, bool, bool)> = items
            .iter()
            .map(|i| {
                (
                    i.title.as_str(),
                    i.badge.as_deref().unwrap_or(""),
                    i.checked,
                    i.disabled,
                )
            })
            .collect();
        assert_eq!(
            rows,
            [
                ("main", "primary", false, false),
                ("feature/x", "worktree", true, false),
                ("old", "worktree", false, true),
                ("core", "repo", false, false),
            ]
        );
        assert!(items[1].keywords.contains(&"x".to_string()));
    }

    #[test]
    fn theme_items_check_the_current_theme() {
        let names = vec!["BeamLink".to_string(), "BeamLink Light".to_string()];
        let items = theme_items(&names, "BeamLink Light");
        assert!(!items[0].checked && items[1].checked);
        assert_eq!(short_path("/Users/me/a", "/Users/me"), "~/a");
    }
}
