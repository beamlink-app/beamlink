//! 프로젝트 폴더 구성: 워크트리·서브모듈·폴더 안 독립 저장소.
//!
//! 기존 Mac 앱(`WorkspaceStore.refreshWorktrees`)과 같은 규칙이다.
//! - 프로젝트가 저장소면 `git worktree list --porcelain`(첫 레코드 = 기본 체크아웃)에 직속 서브모듈을
//!   더한다. 저장소가 아니면 직속 독립 저장소를 더한다.
//! - 내부 저장소는 체크아웃(경로는 그 폴더 자체로 덮어씀) + 그 저장소의 추가 워크트리. 기본 아님,
//!   `repo_root` = 그 저장소. 중복 경로는 처음 것만.
//! - 경로는 읽을 때 [`normalize`] 한다(git 은 `/private/tmp/…`, 목록은 `/tmp/…`).

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

// 파서·폴더 타입은 git 백엔드 crate 로 옮겼다. 호출부는 이 경로 그대로 쓴다.
pub use beamlink_git::worktree::{
    Folder, FolderKind, child_repositories, parse_worktrees, submodule_paths,
};

use super::projects::{ProjectList, normalize};

/// `<dir>` 에서 돌린 git 의 표준 출력(실패면 None). 앱 공통 실행기(묻지 않음·잠금 없음·30초)를 쓴다.
fn git(dir: &Path, args: &[&str]) -> Option<String> {
    beamlink_git::Git::new(dir)
        .run(args)
        .ok()
        .map(|output| output.text())
}

/*
 * 사라진 보조 워크트리 정리 (2026-12-08)
 *
 * 변경 전 정책 - `git worktree list --porcelain` 결과를 그대로 반환해, 폴더가 이미 지워진 보조 워크트리도
 *   사이드바에 유령 행으로 남아 있었다.
 * 변경 후 정책 - 기본 체크아웃(`is_main`)은 유지하고, 폴더가 사라졌거나 prunable 인 보조 워크트리는
 *   스캔 결과에서 걸러낸다.
 * 변경 이유 - 외부에서 지운 워크트리가 사이드바에 죽은 항목으로 남지 않게 하기 위함.
 * 영향 범위 - 사이드바 폴더 스캔(`worktrees_of`)만. `parse_worktrees` 순수 파서는 그대로 유지한다.
 */
fn worktrees_of(dir: &Path, home: &str) -> Vec<Folder> {
    let mut list =
        parse_worktrees(&git(dir, &["worktree", "list", "--porcelain"]).unwrap_or_default());
    for folder in &mut list {
        folder.path = normalize(&folder.path, home);
    }
    list.retain(|f| f.is_main || (!f.is_prunable && Path::new(&f.path).exists()));
    list
}

/// 프로젝트 폴더 구성을 git 으로 읽는다(느릴 수 있다 — 백그라운드에서 부른다).
pub fn scan_folders(project: &str, home: &str) -> Vec<Folder> {
    let root = Path::new(project);
    let mut folders = worktrees_of(root, home);
    let mut seen: std::collections::HashSet<String> =
        folders.iter().map(|f| f.path.clone()).collect();
    let (repos, kind) = if folders.is_empty() {
        (child_repositories(root), FolderKind::NestedRepo)
    } else {
        let text = git(root, &["submodule", "status"]).unwrap_or_default();
        let repos = submodule_paths(&text)
            .into_iter()
            .map(|p| root.join(p))
            .collect();
        (repos, FolderKind::Submodule)
    };
    for repo in repos {
        let repo_path = normalize(&repo.display().to_string(), home);
        let mut trees = worktrees_of(&repo, home).into_iter();
        let Some(mut checkout) = trees.next() else {
            continue;
        };
        // 어떤 git 은 내부 저장소의 체크아웃 대신 gitdir(.git/modules/…)을 보고한다 — 폴더 자체로 덮는다.
        checkout.path = repo_path.clone();
        if !seen.insert(checkout.path.clone()) {
            continue;
        }
        checkout.is_main = false;
        checkout.kind = kind;
        checkout.repo_root = Some(repo_path.clone());
        folders.push(checkout);
        for mut extra in trees {
            if !seen.insert(extra.path.clone()) {
                continue;
            }
            extra.is_main = false;
            extra.repo_root = Some(repo_path.clone());
            folders.push(extra);
        }
    }
    folders
}

/// 세션·탭을 묶을 수 있는 폴더들(프로젝트 + 그 워크트리), 깊은 것부터. 어느 프로젝트 것인지도 안다.
#[derive(Debug, Clone, Default)]
pub struct FolderIndex {
    /// (폴더, 프로젝트), 경로가 긴 것부터.
    entries: Vec<(String, String)>,
}

impl FolderIndex {
    pub fn new(projects: &ProjectList, worktrees: &HashMap<String, Vec<Folder>>) -> Self {
        let mut entries = Vec::new();
        for project in &projects.projects {
            entries.push((project.path.clone(), project.path.clone()));
            for folder in worktrees.get(&project.path).into_iter().flatten() {
                if folder.path != project.path {
                    entries.push((folder.path.clone(), project.path.clone()));
                }
            }
        }
        // 안정 정렬: 같은 길이면 등록 순서.
        entries.sort_by_key(|(folder, _)| std::cmp::Reverse(folder.len()));
        Self { entries }
    }

    /// `path` 를 품은 가장 깊은 폴더와 그 프로젝트.
    pub fn owner(&self, path: &str) -> Option<(&str, &str)> {
        self.entries
            .iter()
            .find(|(folder, _)| path == folder || path.starts_with(&format!("{folder}/")))
            .map(|(folder, project)| (folder.as_str(), project.as_str()))
    }
}

/// 프로젝트의 폴더 줄: 프로젝트 폴더(기본) 다음 기본이 아닌 것들(Swift `folders(of:)`).
pub fn project_folders(project: &str, worktrees: &[Folder]) -> Vec<String> {
    std::iter::once(project.to_string())
        .chain(
            worktrees
                .iter()
                .filter(|f| !f.is_main && f.path != project)
                .map(|f| f.path.clone()),
        )
        .collect()
}

/*
 * 펼친 프로젝트 아래에 폴더 행을 둘지 (2026-12-31)
 *
 * 변경 전 정책 - 폴더가 둘 이상일 때만 행을 뒀다. 워크트리가 1개인 저장소는 탭만 나와 브랜치가 보이지 않았다.
 * 변경 후 정책 - 프로젝트 폴더가 git 저장소면 워크트리가 1개여도 기본 행(primary, 브랜치)을 둔다. 저장소가 아닌
 *   폴더와 저장소의 하위 폴더를 추가한 프로젝트는 폴더가 둘 이상일 때만, 홈은 언제나 두지 않는다(그대로).
 * 변경 이유 - 어느 브랜치인지 바로 보이고, 프로젝트마다 모양이 달라지지 않게.
 * 영향 범위 - 이 Mac 과 원격 머신의 펼친 사이드바. 탭·세션을 묶는 규칙은 그대로.
 */
pub fn shows_folder_rows(project: &str, worktrees: &[Folder], home: bool) -> bool {
    !home
        && (worktrees.iter().any(|f| f.path == project)
            || project_folders(project, worktrees).len() > 1)
}

/// 다른 Mac 이 보낸 폴더들에서 저장소가 아닌 프로젝트의 기본 행을 뺀다. 보내는 쪽(`meta::build`)은 저장소가
/// 아니어도 기본 행을 만들어 보낸다. 브랜치가 없고, 혼자이거나 안에 독립 저장소가 있으면 저장소가 아니다
/// (브랜치 없이 커밋을 꺼내 둔 저장소도 워크트리·서브모듈이 있으면 남는다).
pub fn without_plain_folder(mut folders: Vec<Folder>) -> Vec<Folder> {
    let plain = folders.len() == 1 || folders.iter().any(|f| f.kind == FolderKind::NestedRepo);
    folders.retain(|f| !(plain && f.is_main && f.branch.is_none()));
    folders
}

/// 탭을 펼쳐 보일 폴더: 지금 보는 폴더, 아니면 마지막에 본 폴더(아직 있고 "폴더 없음"이 아닐
/// 때), 아니면 프로젝트 폴더.
pub fn shown_folder(
    project: &str,
    worktrees: &[Folder],
    active: Option<&str>,
    recent: Option<&str>,
) -> String {
    let usable = |path: &str| {
        path == project
            || worktrees
                .iter()
                .any(|f| f.path == path && !f.is_main && !f.is_prunable)
    };
    active
        .filter(|a| usable(a))
        .or(recent.filter(|r| usable(r)))
        .unwrap_or(project)
        .to_string()
}

/// 지난번에 본 폴더로 간다(`preferredFolder`): 그 프로젝트 자신이거나 "폴더 없음"이 아닌 워크트리일
/// 때만, 아니면 프로젝트 폴더.
pub fn preferred_folder(
    project: &str,
    worktrees: &[Folder],
    recent_scopes: Option<&BTreeMap<String, String>>,
) -> String {
    let recent = recent_scopes
        .and_then(|r| r.get(project))
        .map(String::as_str);
    shown_folder(project, worktrees, None, recent)
}

/// 검색에 쓰는 브랜치들: 기본 체크아웃과 모든 워크트리.
pub fn branches(worktrees: &[Folder]) -> Vec<String> {
    worktrees.iter().filter_map(|f| f.branch.clone()).collect()
}

#[cfg(test)]
mod tests {
    // 파서 시험(워크트리 목록·서브모듈·직속 저장소·기본 위치)은 beamlink-git 으로 옮겼다.
    use super::*;
    use beamlink_git::worktree::last_component;
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bl-wt-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn run(dir: &Path, args: &[&str]) {
        let ok = std::process::Command::new("/usr/bin/git")
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "protocol.file.allow=always",
            ])
            .args(args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }

    fn repo(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        run(dir, &["init", "-q", "-b", "main"]);
        run(dir, &["commit", "-q", "--allow-empty", "-m", "x"]);
    }

    #[test]
    fn scans_worktrees_submodules_and_nested_repositories() {
        let base = temp_dir("scan");
        let home = "/nonexistent-home";
        // 저장소 + 워크트리 + 서브모듈.
        let app = base.join("app");
        repo(&app);
        let lib = base.join("lib-src");
        repo(&lib);
        run(
            &app,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feature/x",
                "../app.worktrees/feature-x",
            ],
        );
        run(
            &app,
            &["submodule", "add", "-q", lib.to_str().unwrap(), "libs/core"],
        );
        let app_path = normalize(&app.display().to_string(), home);
        let folders = scan_folders(&app_path, home);
        let summary: Vec<(String, FolderKind, bool, Option<String>)> = folders
            .iter()
            .map(|f| {
                let rel = f
                    .path
                    .strip_prefix(&normalize(&base.display().to_string(), home))
                    .unwrap_or(&f.path)
                    .to_string();
                (rel, f.kind, f.is_main, f.branch.clone())
            })
            .collect();
        assert_eq!(
            summary,
            [
                (
                    "/app".to_string(),
                    FolderKind::Worktree,
                    true,
                    Some("main".to_string())
                ),
                (
                    "/app.worktrees/feature-x".to_string(),
                    FolderKind::Worktree,
                    false,
                    Some("feature/x".to_string())
                ),
                (
                    "/app/libs/core".to_string(),
                    FolderKind::Submodule,
                    false,
                    Some("main".to_string())
                ),
            ]
        );
        assert_eq!(
            folders[2].repo_root.as_deref(),
            Some(folders[2].path.as_str())
        );
        // 저장소가 아닌 폴더: 바로 안의 저장소들.
        let ws = base.join("ws");
        repo(&ws.join("one"));
        repo(&ws.join("two"));
        let nested = scan_folders(&normalize(&ws.display().to_string(), home), home);
        assert_eq!(nested.len(), 2);
        assert!(
            nested
                .iter()
                .all(|f| f.kind == FolderKind::NestedRepo && !f.is_main)
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    fn wt(path: &str, main: bool, prunable: bool) -> Folder {
        Folder {
            is_main: main,
            is_prunable: prunable,
            branch: Some(last_component(path)),
            ..Folder::new(path)
        }
    }

    #[test]
    fn folder_index_prefers_the_deepest_folder() {
        let mut projects = ProjectList::default();
        projects.add("/w", "/h", 1.0);
        projects.add("/w/app", "/h", 2.0);
        let mut map = HashMap::new();
        map.insert(
            "/w/app".to_string(),
            vec![
                wt("/w/app", true, false),
                wt("/w/app.worktrees/x", false, false),
            ],
        );
        let index = FolderIndex::new(&projects, &map);
        assert_eq!(index.owner("/w/app/src"), Some(("/w/app", "/w/app")));
        assert_eq!(
            index.owner("/w/app.worktrees/x/src"),
            Some(("/w/app.worktrees/x", "/w/app"))
        );
        assert_eq!(index.owner("/w/other"), Some(("/w", "/w")));
        assert_eq!(index.owner("/elsewhere"), None);
    }

    #[test]
    fn a_repository_shows_its_primary_row_even_with_one_worktree() {
        // 워크트리가 1개인 저장소.
        assert!(shows_folder_rows("/r", &[wt("/r", true, false)], false));
        // 다른 저장소의 보조 워크트리를 프로젝트로 추가한 경우.
        let linked = [wt("/main", true, false), wt("/r", false, false)];
        assert!(shows_folder_rows("/r", &linked, false));
        // 저장소가 아닌 폴더: 안에 독립 저장소가 있을 때만.
        assert!(!shows_folder_rows("/r", &[], false));
        assert!(shows_folder_rows(
            "/r",
            &[wt("/r/one", false, false)],
            false
        ));
        // 저장소의 하위 폴더는 그 저장소의 기본 행이 없다.
        assert!(!shows_folder_rows(
            "/r/sub",
            &[wt("/r", true, false)],
            false
        ));
        // 홈은 저장소여도 행을 두지 않는다.
        assert!(!shows_folder_rows("/r", &[wt("/r", true, false)], true));
    }

    #[test]
    fn a_plain_folder_from_another_mac_has_no_primary_row() {
        let no_branch = |path: &str| Folder {
            is_main: true,
            ..Folder::new(path)
        };
        let nested = Folder {
            kind: FolderKind::NestedRepo,
            ..wt("/r/one", false, false)
        };
        let rows = |folders: Vec<Folder>| -> Vec<String> {
            without_plain_folder(folders)
                .into_iter()
                .map(|f| f.path)
                .collect()
        };
        // 저장소가 아닌 폴더, 안에 독립 저장소가 있는 폴더.
        assert!(rows(vec![no_branch("/r")]).is_empty());
        assert_eq!(rows(vec![no_branch("/r"), nested]), ["/r/one"]);
        // 워크트리가 1개인 저장소, 브랜치 없이 커밋을 꺼내 둔 저장소.
        assert_eq!(rows(vec![wt("/r", true, false)]), ["/r"]);
        assert_eq!(
            rows(vec![no_branch("/r"), wt("/r.worktrees/a", false, false)]),
            ["/r", "/r.worktrees/a"]
        );
    }

    #[test]
    fn shown_and_preferred_folders_skip_missing_worktrees() {
        let trees = vec![
            wt("/r", true, false),
            wt("/r.worktrees/a", false, false),
            wt("/r.worktrees/gone", false, true),
        ];
        assert_eq!(
            project_folders("/r", &trees),
            ["/r", "/r.worktrees/a", "/r.worktrees/gone"]
        );
        assert_eq!(
            shown_folder("/r", &trees, Some("/r.worktrees/a"), None),
            "/r.worktrees/a"
        );
        assert_eq!(
            shown_folder("/r", &trees, None, Some("/r.worktrees/a")),
            "/r.worktrees/a"
        );
        assert_eq!(
            shown_folder("/r", &trees, None, Some("/r.worktrees/gone")),
            "/r"
        );
        assert_eq!(shown_folder("/r", &trees, Some("/other"), None), "/r");
        let mut recent = BTreeMap::new();
        recent.insert("/r".to_string(), "/r.worktrees/gone".to_string());
        assert_eq!(preferred_folder("/r", &trees, Some(&recent)), "/r");
        recent.insert("/r".to_string(), "/r.worktrees/a".to_string());
        assert_eq!(
            preferred_folder("/r", &trees, Some(&recent)),
            "/r.worktrees/a"
        );
        assert_eq!(branches(&trees), ["r", "a", "gone"]);
    }
}
