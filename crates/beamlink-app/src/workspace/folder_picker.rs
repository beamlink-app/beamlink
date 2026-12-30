//! 앱 안 폴더 탐색기: 사이드바 "폴더 추가"가 시스템 폴더 선택 창 대신 모달 피커
//! ([`super::picker`])로 폴더를 고른다.
//!
//! - 목록: "이 폴더 추가" · 상위 폴더 · 하위 폴더(숨김 제외, 이름 자연 정렬, git·추가됨 배지) · Finder 에서 고르기.
//! - 입력: 하위 폴더 이름 거르기. `/`·`~` 로 시작하면 경로 — 마지막 `/` 까지가 폴더, 그 뒤가 거르기 글자.
//! - 키: Enter = 고른 폴더로 들어가기(맨 위 항목이면 지금 폴더 추가), ⌘Enter = 고른 폴더를 바로 추가, Tab = 들어가기,
//!   ⌘↑ = 상위 폴더, Escape = 닫기.

use std::path::{Path, PathBuf};

use beamlink_protocol::Uuid;
use gpui::{Context, Window};

use super::model::picker::{PickerItem, PickerOutcome};
use super::picker::PickerPurpose;
use super::settings::Store as _;
use super::view::WorkspaceView;
use crate::l10n::{tr, trf};

/// 마지막으로 추가한 폴더(다음에 그 상위에서 연다).
const LAST_KEY: &str = "workspace.addFolder.last";
/// 한 폴더에서 보이는 하위 폴더 상한.
const MAX_ENTRIES: usize = 5_000;

const ADD: &str = "add";
const UP: &str = "up";
const FINDER: &str = "finder";
const DIR: &str = "dir:";

/// 하위 폴더 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Child {
    pub name: String,
    pub path: String,
    pub git: bool,
}

/// 폴더의 하위 폴더(파일 제외, 심볼릭 링크는 폴더를 가리키면 포함). 이름 자연 정렬.
pub fn list_dir(dir: &Path) -> Result<Vec<Child>, String> {
    let entries = std::fs::read_dir(dir).map_err(|e| e.to_string())?;
    let mut children: Vec<Child> = entries
        .filter_map(Result::ok)
        .filter(|e| std::fs::metadata(e.path()).is_ok_and(|m| m.is_dir()))
        .take(MAX_ENTRIES)
        .map(|e| {
            let path = e.path();
            Child {
                name: e.file_name().to_string_lossy().into_owned(),
                git: path.join(".git").exists(),
                path: path.display().to_string(),
            }
        })
        .collect();
    children.sort_by(|a, b| natural_cmp(&a.name, &b.name));
    Ok(children)
}

/// 대소문자 무시 자연 정렬(`app2` < `app10`).
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let take = |it: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut digits = String::new();
                    while let Some(ch) = it.peek().copied().filter(char::is_ascii_digit) {
                        digits.push(ch);
                        it.next();
                    }
                    digits
                };
                let (m, n) = (take(&mut x), take(&mut y));
                let (mt, nt) = (m.trim_start_matches('0'), n.trim_start_matches('0'));
                let order = mt.len().cmp(&nt.len()).then_with(|| mt.cmp(nt));
                if order != std::cmp::Ordering::Equal {
                    return order;
                }
            }
            (Some(c), Some(d)) => {
                let order = c.to_lowercase().cmp(d.to_lowercase());
                if order != std::cmp::Ordering::Equal {
                    return order;
                }
                x.next();
                y.next();
            }
        }
    }
}

/// 입력을 (볼 폴더, 거르기 글자)로. `/`·`~` 로 시작하면 경로, 아니면 지금 폴더의 거르기.
pub fn parse_query(query: &str, current: &str, home: &str) -> (String, String) {
    let trimmed = query.trim();
    let expanded = if trimmed == "~" {
        format!("{home}/")
    } else if let Some(rest) = trimmed.strip_prefix("~/") {
        format!("{}/{rest}", home.trim_end_matches('/'))
    } else {
        trimmed.to_string()
    };
    if !expanded.starts_with('/') {
        return (current.to_string(), trimmed.to_string());
    }
    match expanded.rfind('/') {
        Some(0) => ("/".into(), expanded[1..].to_string()),
        Some(i) => (expanded[..i].to_string(), expanded[i + 1..].to_string()),
        None => (current.to_string(), String::new()),
    }
}

fn short(path: &str, home: &str) -> String {
    match path.strip_prefix(home) {
        Some("") => "~".into(),
        Some(rest) if rest.starts_with('/') => format!("~{rest}"),
        _ => path.to_string(),
    }
}

/// 목록 항목(거르기·배지 포함). `added` = 이미 프로젝트인 폴더인가.
/// 거르기 글자가 있으면 맞는 하위 폴더가 맨 위(Enter 가 그 폴더로 들어간다), "이 폴더 추가"는 아래 "기타"로.
pub fn items(
    dir: &str,
    listing: &Result<Vec<Child>, String>,
    filter: &str,
    home: &str,
    added: &dyn Fn(&str) -> bool,
) -> Vec<PickerItem> {
    let needle = filter.to_lowercase();
    let filtering = !needle.is_empty();
    let add_here = PickerItem {
        detail: Some(short(dir, home)),
        badge: added(dir).then(|| tr("Added")),
        section: filtering.then(|| tr("Other")),
        ..PickerItem::new(ADD, tr("Add This Folder"))
    };
    let mut out = Vec::new();
    if !filtering {
        out.push(add_here.clone());
        if let Some(parent) = Path::new(dir).parent() {
            out.push(PickerItem {
                detail: Some(short(&parent.display().to_string(), home)),
                ..PickerItem::new(UP, tr("Parent Folder"))
            });
        }
    }
    let section = Some(tr("Folders"));
    match listing {
        Ok(children) => {
            let shown: Vec<&Child> = children
                .iter()
                .filter(|c| !c.name.starts_with('.') || needle.starts_with('.'))
                .filter(|c| c.name.to_lowercase().contains(&needle))
                .collect();
            if shown.is_empty() {
                out.push(PickerItem {
                    section: section.clone(),
                    disabled: true,
                    ..PickerItem::new(
                        "empty",
                        tr(if needle.is_empty() {
                            "No folders here"
                        } else {
                            "No matching folders"
                        }),
                    )
                });
            }
            for child in shown {
                let badge = if added(&child.path) {
                    Some(tr("Added"))
                } else {
                    child.git.then(|| "git".to_string())
                };
                out.push(PickerItem {
                    section: section.clone(),
                    badge,
                    ..PickerItem::new(format!("{DIR}{}", child.path), child.name.clone())
                });
            }
        }
        Err(error) => out.push(PickerItem {
            section,
            disabled: true,
            detail: Some(error.clone()),
            ..PickerItem::new("error", tr("Couldn't read this folder"))
        }),
    }
    if filtering {
        out.push(add_here);
    }
    out.push(PickerItem {
        section: Some(tr("Other")),
        ..PickerItem::new(FINDER, tr("Choose in Finder…"))
    });
    out
}

/// 지금 보는 폴더와 그 목록(입력이 바뀔 때마다 디스크를 다시 읽지 않게).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Browse {
    pub dir: String,
    pub listing: Result<Vec<Child>, String>,
}

impl WorkspaceView {
    /*
     * 앱 안 폴더 탐색기
     *
     * 변경 전 정책 - 사이드바·⌘O·팔레트의 "폴더 추가"는 시스템 폴더 선택 창(Finder)을 열었다.
     * 변경 후 정책 - 창 안 모달 피커로 폴더를 찾아 추가한다. 마지막으로 추가한 폴더의 상위(없으면 홈)에서 시작하고,
     *   이름 거르기·경로 입력·들어가기(Enter·Tab·클릭)·상위(⌘↑)·바로 추가(⌘Enter)를 지원한다. "Finder 에서
     *   고르기…"로 예전 창도 연다. 추가 뒤 흐름(저장소 루트로 올림·그룹 넣기·안쪽 저장소 제안)은 같다.
     * 변경 이유 - Finder 로 찾으면 너무 느리다.
     * 영향 범위 - 폴더 추가의 모든 진입점(사이드바 단추·그룹 단추·메뉴·⌘O·팔레트).
     */
    pub(super) fn open_folder_picker(
        &mut self,
        dir: Option<String>,
        group: Option<Uuid>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dir = dir.unwrap_or_else(|| self.folder_picker_start());
        let browse = Browse {
            listing: list_dir(Path::new(&dir)),
            dir,
        };
        let items = self.folder_items(&browse, "");
        self.open_picker_overlay(
            PickerPurpose::AddFolder {
                group,
                browse: std::rc::Rc::new(std::cell::RefCell::new(browse)),
            },
            tr("Folder name or path (~/…) · Return opens · ⌘Return adds · ⌘↑ up"),
            items,
            None,
            window,
            cx,
        );
    }

    fn folder_picker_start(&self) -> String {
        crate::macos::UserDefaults::standard()
            .string(LAST_KEY)
            .and_then(|last| Path::new(&last).parent().map(|p| p.display().to_string()))
            .filter(|p| Path::new(p).is_dir())
            .unwrap_or_else(|| self.home.clone())
    }

    fn folder_items(&self, browse: &Browse, filter: &str) -> Vec<PickerItem> {
        items(&browse.dir, &browse.listing, filter, &self.home, &|p| {
            self.projects.get(p).is_some()
        })
    }

    /// 입력이 바뀌었다: 경로면 그 폴더를 읽고(바뀐 때만), 거르기 글자로 목록을 만든다.
    pub(super) fn folder_picker_query(
        &self,
        browse: &std::cell::RefCell<Browse>,
        query: &str,
    ) -> Vec<PickerItem> {
        let current = browse.borrow().dir.clone();
        let (dir, filter) = parse_query(query, &current, &self.home);
        if dir != current && Path::new(&dir).is_dir() {
            *browse.borrow_mut() = Browse {
                listing: list_dir(Path::new(&dir)),
                dir,
            };
        }
        self.folder_items(&browse.borrow(), &filter)
    }

    /// 확인(대화상자는 이미 닫힘). 들어가기면 그 폴더로 다시 연다.
    pub(super) fn apply_folder_picker(
        &mut self,
        browse: &Browse,
        group: Option<Uuid>,
        outcome: PickerOutcome,
        window: gpui::AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        let target = match outcome {
            PickerOutcome::Confirmed(id) if id == ADD => FolderStep::Add(browse.dir.clone()),
            PickerOutcome::Confirmed(id) if id == UP => Path::new(&browse.dir)
                .parent()
                .map_or(FolderStep::Stay, |p| {
                    FolderStep::Enter(p.display().to_string())
                }),
            PickerOutcome::Confirmed(id) if id == FINDER => FolderStep::Finder,
            PickerOutcome::Confirmed(id) => match id.strip_prefix(DIR) {
                Some(path) => FolderStep::Enter(path.to_string()),
                None => FolderStep::Stay,
            },
            // 고른 줄 없이 Enter: 입력한 경로가 폴더면 그것을 추가한다.
            PickerOutcome::Submitted(text) => {
                let (dir, name) = parse_query(&text, &browse.dir, &self.home);
                let path = PathBuf::from(&dir).join(name);
                if path.is_dir() {
                    FolderStep::Add(path.display().to_string())
                } else {
                    self.show_notice(trf("No folder at %@", &[&text]), None, cx);
                    FolderStep::Stay
                }
            }
        };
        self.folder_step(target, browse.dir.clone(), group, window, cx);
    }

    /// ⌘Enter(고른 폴더 바로 추가)·Tab(들어가기)·⌘↑(상위). 처리했으면 true.
    pub(super) fn folder_picker_key(
        &mut self,
        key: &gpui::Keystroke,
        selected: Option<String>,
        browse: &Browse,
        group: Option<Uuid>,
        window: gpui::AnyWindowHandle,
        cx: &mut Context<Self>,
    ) -> bool {
        let child = selected
            .as_deref()
            .and_then(|id| id.strip_prefix(DIR))
            .map(str::to_string);
        let step = match (key.key.as_str(), key.modifiers.platform) {
            ("enter", true) => match child {
                Some(path) => FolderStep::Add(path),
                None if selected.as_deref() == Some(ADD) => FolderStep::Add(browse.dir.clone()),
                None => return false,
            },
            ("tab", false) if !key.modifiers.shift => match child {
                Some(path) => FolderStep::Enter(path),
                None => return false,
            },
            ("up", true) => match Path::new(&browse.dir).parent() {
                Some(parent) => FolderStep::Enter(parent.display().to_string()),
                None => return true,
            },
            _ => return false,
        };
        self.close_dialog(cx);
        self.folder_step(step, browse.dir.clone(), group, window, cx);
        true
    }

    fn folder_step(
        &mut self,
        step: FolderStep,
        current: String,
        group: Option<Uuid>,
        window: gpui::AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        if matches!(step, FolderStep::Stay) {
            return;
        }
        if let FolderStep::Add(path) = &step {
            crate::macos::UserDefaults::standard().set_string(LAST_KEY, path);
        }
        // 피커가 닫혀 창 참조가 없다 — 창을 다시 얻어 실행한다(팔레트 명령과 같은 방식).
        let view = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let _ = window.update(cx, |_, window, cx| {
                let _ = view.update(cx, |view, cx| match step {
                    FolderStep::Stay => {}
                    FolderStep::Add(path) => {
                        view.add_folder_paths(vec![PathBuf::from(path)], group, window, cx);
                    }
                    FolderStep::Enter(dir) => view.open_folder_picker(Some(dir), group, window, cx),
                    FolderStep::Finder => view.add_folders_with_finder(current, group, window, cx),
                });
            });
        })
        .detach();
    }
}

/// 확인·키의 결과.
enum FolderStep {
    Stay,
    Add(String),
    Enter(String),
    Finder,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_order_ignores_case_and_reads_numbers() {
        let mut names = vec!["app10", "App2", "beta", "app1", "Alpha"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(names, ["Alpha", "app1", "App2", "app10", "beta"]);
    }

    #[test]
    fn queries_are_filters_or_paths() {
        let home = "/Users/me";
        assert_eq!(
            parse_query("bea", "/Users/me/work", home),
            ("/Users/me/work".into(), "bea".into())
        );
        assert_eq!(
            parse_query("~/work/be", "/x", home),
            ("/Users/me/work".into(), "be".into())
        );
        assert_eq!(
            parse_query("~", "/x", home),
            ("/Users/me".into(), String::new())
        );
        assert_eq!(parse_query("/tm", "/x", home), ("/".into(), "tm".into()));
        assert_eq!(
            parse_query("/tmp/", "/x", home),
            ("/tmp".into(), String::new())
        );
    }

    #[test]
    fn rows_mark_repos_and_added_folders_and_hide_dot_folders() {
        let listing = Ok(vec![
            Child {
                name: ".cache".into(),
                path: "/w/.cache".into(),
                git: false,
            },
            Child {
                name: "app".into(),
                path: "/w/app".into(),
                git: true,
            },
            Child {
                name: "done".into(),
                path: "/w/done".into(),
                git: true,
            },
            Child {
                name: "notes".into(),
                path: "/w/notes".into(),
                git: false,
            },
        ]);
        let added = |p: &str| p == "/w/done";
        let rows = items("/w", &listing, "", "/home", &added);
        let ids: Vec<&str> = rows.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(
            ids,
            [ADD, UP, "dir:/w/app", "dir:/w/done", "dir:/w/notes", FINDER]
        );
        assert_eq!(rows[2].badge.as_deref(), Some("git"));
        assert!(rows[3].badge.is_some() && rows[3].badge.as_deref() != Some("git"));
        // 거르기: 이름 일부, 점으로 시작하면 숨김 폴더도.
        let rows = items("/w", &listing, "NO", "/home", &added);
        assert!(
            rows.iter().any(|r| r.id == "dir:/w/notes")
                && !rows.iter().any(|r| r.id == "dir:/w/app")
        );
        // 거르는 중에는 맞는 폴더가 맨 위(Enter 가 그리로 들어간다), 이 폴더 추가는 기타로 내려간다.
        let ids: Vec<&str> = rows.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["dir:/w/notes", ADD, FINDER]);
        let rows = items("/w", &listing, ".ca", "/home", &added);
        assert!(rows.iter().any(|r| r.id == "dir:/w/.cache"));
        // 맞는 게 없거나 읽지 못하면 고를 수 없는 줄.
        let rows = items("/w", &listing, "zzz", "/home", &added);
        assert!(rows.iter().any(|r| r.id == "empty" && r.disabled));
        let rows = items("/", &Err("denied".into()), "", "/home", &added);
        assert!(rows.iter().any(|r| r.id == "error" && r.disabled));
        assert!(!rows.iter().any(|r| r.id == UP), "no parent above the root");
    }

    #[test]
    fn listing_reads_only_folders() {
        let dir =
            std::env::temp_dir().join(format!("beamlink-folder-picker-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("b10/.git")).unwrap();
        std::fs::create_dir_all(dir.join("b2")).unwrap();
        std::fs::write(dir.join("file.txt"), "x").unwrap();
        let children = list_dir(&dir).unwrap();
        let names: Vec<&str> = children.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["b2", "b10"]);
        assert!(children[1].git && !children[0].git);
        assert!(list_dir(&dir.join("missing")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
