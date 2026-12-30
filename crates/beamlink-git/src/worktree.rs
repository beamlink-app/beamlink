//! 워크트리·서브모듈·폴더 안 저장소 파서와 워크트리 설정(현행 Swift `GitWorktreeParser`,
//! `GitClient.submodulePaths`·`childRepositories`, `WorktreeConfig`·`WorktreeLocation`).
//!
//! 프로젝트 폴더 구성을 모으는 일(`scan_folders`, 경로 정규화 포함)은 앱 쪽 모델이 한다.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderKind {
    Worktree,
    /// 프로젝트 저장소의 서브모듈 체크아웃(워크트리 아님 — `git worktree remove` 대상이 아니다).
    Submodule,
    /// 저장소가 아닌 프로젝트 폴더 바로 안의 독립 저장소.
    NestedRepo,
}

/// `git worktree list --porcelain` 레코드 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    pub path: String,
    pub head: Option<String>,
    /// `refs/heads/` 를 뗀 브랜치. 분리 HEAD 면 None.
    pub branch: Option<String>,
    pub is_bare: bool,
    pub is_detached: bool,
    pub is_locked: bool,
    pub is_prunable: bool,
    /// 저장소의 기본 체크아웃(첫 레코드).
    pub is_main: bool,
    pub kind: FolderKind,
    /// 워크트리 명령을 돌릴 저장소(서브모듈 폴더면 그 자신). None = 프로젝트 폴더.
    pub repo_root: Option<String>,
}

impl Folder {
    pub fn new(path: &str) -> Self {
        Self {
            path: path.to_string(),
            head: None,
            branch: None,
            is_bare: false,
            is_detached: false,
            is_locked: false,
            is_prunable: false,
            is_main: false,
            kind: FolderKind::Worktree,
            repo_root: None,
        }
    }

    /// 브랜치, 없으면 폴더 이름.
    pub fn name(&self) -> String {
        self.branch
            .clone()
            .unwrap_or_else(|| last_component(&self.path))
    }

    /// 서브모듈·폴더 안 독립 저장소의 체크아웃 또는 그 워크트리.
    pub fn is_inner_repo(&self) -> bool {
        self.kind != FolderKind::Worktree
    }
}

/// 경로의 마지막 조각(없으면 경로 그대로).
pub fn last_component(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned())
}

/// `git worktree list --porcelain`: 빈 줄이나 `worktree` 줄이 레코드 경계, 첫 레코드가 기본 체크아웃.
pub fn parse_worktrees(text: &str) -> Vec<Folder> {
    let mut result = Vec::new();
    let mut current: Option<Folder> = None;
    for line in text.split('\n') {
        if line.is_empty() {
            result.extend(current.take());
            continue;
        }
        let (key, value) = line.split_once(' ').unwrap_or((line, ""));
        if key == "worktree" {
            result.extend(current.take());
            current = Some(Folder::new(value));
            continue;
        }
        let Some(c) = &mut current else {
            continue;
        };
        match key {
            "HEAD" => c.head = Some(value.to_string()),
            "branch" => {
                c.branch = Some(
                    value
                        .strip_prefix("refs/heads/")
                        .unwrap_or(value)
                        .to_string(),
                )
            }
            "bare" => c.is_bare = true,
            "detached" => c.is_detached = true,
            "locked" => c.is_locked = true,
            "prunable" => c.is_prunable = true,
            _ => {}
        }
    }
    result.extend(current);
    if let Some(first) = result.first_mut() {
        first.is_main = true;
    }
    result
}

/// `git submodule status` 줄 `<상태><sha> <경로> (<describe>)`. 상태 `-`(초기화 안 됨, 빈 폴더)는
/// 건너뛴다.
pub fn submodule_paths(text: &str) -> Vec<String> {
    text.split('\n')
        .filter_map(|line| {
            let mut chars = line.chars();
            let status = chars.next()?;
            if status == '-' {
                return None;
            }
            let rest = chars.as_str();
            let (_, raw) = rest.split_once(' ')?;
            let path = raw.split(" (").next().unwrap_or(raw);
            let path = path.trim_matches(|c| c == '"' || c == ' ');
            (!path.is_empty()).then(|| path.to_string())
        })
        .collect()
}

/// 숨김 아닌 직속 폴더 중 `.git`(폴더든 파일이든)이 있는 것, 이름순(대소문자 무시). git 은 돌리지
/// 않는다. 심볼릭 링크 폴더는 넘긴다(현행 앱도 폴더로 보지 않는다).
pub fn child_repositories(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .filter(|p| p.join(".git").exists())
        .collect();
    found.sort_by_key(|p| last_component(&p.display().to_string()).to_lowercase());
    found
}

/// 새 워크트리 기본 위치: `<프로젝트 부모>/<프로젝트 이름>.worktrees/<브랜치, "/"→"-">`.
pub fn default_location(project_root: &Path, branch: &str) -> PathBuf {
    let name = project_root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    project_root
        .parent()
        .unwrap_or(project_root)
        .join(format!("{name}.worktrees"))
        .join(branch.replace('/', "-"))
}

/// 설정 파일 위치: 원본 저장소 안 `.beamlink/worktree.json`.
pub const CONFIG_FILE: &str = ".beamlink/worktree.json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookCommand {
    pub name: String,
    pub command: String,
}

/// 워크트리를 만든 뒤(setup)·지우기 전(teardown) 돌릴 명령들.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorktreeConfig {
    pub setup: Vec<HookCommand>,
    pub teardown: Vec<HookCommand>,
}

impl WorktreeConfig {
    /// 저장소 꼭대기의 설정 파일을 읽는다. 없거나 읽지 못하면 빈 설정.
    pub fn load(repo_root: &Path) -> Self {
        std::fs::read(repo_root.join(CONFIG_FILE))
            .map(|data| Self::parse(&data))
            .unwrap_or_default()
    }

    /// `{"setup": [...], "teardown": [...]}` — 항목은 문자열 또는 `{"name"?, "command"}`.
    /// 빈 명령은 버리고, 이름이 없으면 명령을 이름으로 쓴다. 최상위가 객체가 아니면 빈 설정.
    pub fn parse(data: &[u8]) -> Self {
        use beamlink_protocol::Json;
        let Ok(object @ Json::Object(_)) = beamlink_protocol::parse_json(data) else {
            return Self::default();
        };
        let commands = |key: &str| -> Vec<HookCommand> {
            let Some(Json::Array(items)) = object.get(key) else {
                return Vec::new();
            };
            items
                .iter()
                .filter_map(|item| match item {
                    Json::String(text) if !text.is_empty() => Some(HookCommand {
                        name: text.clone(),
                        command: text.clone(),
                    }),
                    Json::Object(_) => {
                        let command = item.get("command")?.as_str()?;
                        (!command.is_empty()).then(|| HookCommand {
                            name: item
                                .get("name")
                                .and_then(Json::as_str)
                                .unwrap_or(command)
                                .to_string(),
                            command: command.to_string(),
                        })
                    }
                    _ => None,
                })
                .collect()
        };
        Self {
            setup: commands("setup"),
            teardown: commands("teardown"),
        }
    }

    /// 모든 명령을 차례로, 첫 실패에서 멈추는 셸 한 줄. 명령이 없으면 None.
    pub fn script(commands: &[HookCommand]) -> Option<String> {
        (!commands.is_empty()).then(|| {
            commands
                .iter()
                .map(|c| c.command.as_str())
                .collect::<Vec<_>>()
                .join(" && ")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Swift `testWorktreeListPorcelain` 이 확인하던 것.
    #[test]
    fn worktree_list_porcelain() {
        let text = "worktree /repo\nHEAD 111\nbranch refs/heads/main\n\nworktree /repo.worktrees/feature-x\nHEAD 222\nbranch refs/heads/feature/x\nlocked\n\nworktree /tmp/detached\nHEAD 333\ndetached\n\n";
        let worktrees = parse_worktrees(text);
        assert_eq!(worktrees.len(), 3);
        assert!(worktrees[0].is_main);
        assert_eq!(worktrees[0].head.as_deref(), Some("111"));
        assert_eq!(worktrees[1].branch.as_deref(), Some("feature/x"));
        assert!(worktrees[1].is_locked && !worktrees[1].is_main);
        assert!(worktrees[2].is_detached);
        assert_eq!(worktrees[2].branch, None);
        // 이름은 브랜치, 없으면 폴더 이름. 빈 입력은 빈 목록.
        assert_eq!(worktrees[1].name(), "feature/x");
        assert_eq!(worktrees[2].name(), "detached");
        assert!(parse_worktrees("").is_empty());
        let bare = parse_worktrees(
            "worktree /b.git\nbare\n\nworktree /w\nHEAD 1\nprunable gitdir file points to non-existent location\n",
        );
        assert!(bare[0].is_bare && bare[1].is_prunable);
    }

    /// Swift `testSubmoduleStatusParsingSkipsUninitialized` 가 확인하던 것.
    #[test]
    fn submodule_status_parsing_skips_uninitialized() {
        let lines = [
            " d1d2206726240e85b697c46368565452d3872e97 AndroidApp (v0.10.0-beta.11-191-gd1d2206)",
            "+11f71f239e601e86683c3ebd15f85d37441d10f1 HomebrewTap (heads/main)",
            "-a8f7919b069e2adf3ca45b4a17152bf89b45d02b Homepage (heads/main)",
            " fd30cefb11817e82f2d1715a25b71743bb54bfaf MacApp (v0.10.0-beta.11-120-gfd30cef)",
        ];
        assert_eq!(
            submodule_paths(&lines.join("\n")),
            ["AndroidApp", "HomebrewTap", "MacApp"]
        );
    }

    /// Swift `testChildRepositoriesFindsDirectRepoChildrenOnly` 가 확인하던 것.
    #[test]
    fn child_repositories_finds_direct_repo_children_only() {
        let root = std::env::temp_dir().join(format!("bl-git-children-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for name in ["zeta/.git", "alpha", "plain", ".hiddenrepo/.git"] {
            std::fs::create_dir_all(root.join(name)).unwrap();
        }
        std::fs::write(root.join("alpha/.git"), "gitdir: ../.git/modules/alpha").unwrap();
        std::fs::write(root.join("notes.txt"), "readme").unwrap();
        let names: Vec<String> = child_repositories(&root)
            .iter()
            .map(|p| last_component(&p.display().to_string()))
            .collect();
        assert_eq!(names, ["alpha", "zeta"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn default_location_is_a_sibling_folder() {
        assert_eq!(
            default_location(Path::new("/w/app"), "feature/login"),
            PathBuf::from("/w/app.worktrees/feature-login")
        );
    }

    /// Swift `testWorktreeConfigAcceptsStringsAndObjects` 가 확인하던 것.
    #[test]
    fn worktree_config_accepts_strings_and_objects() {
        let json = br#"{"setup": ["npm ci", {"name": "Services", "command": "docker compose up -d"}, "", {"command": ""}, {"command": "make"}, 3], "teardown": ["docker compose down"]}"#;
        let config = WorktreeConfig::parse(json);
        let commands: Vec<&str> = config.setup.iter().map(|c| c.command.as_str()).collect();
        assert_eq!(commands, ["npm ci", "docker compose up -d", "make"]);
        assert_eq!(config.setup[1].name, "Services");
        assert_eq!(config.setup[2].name, "make", "이름 없으면 명령");
        assert_eq!(
            WorktreeConfig::script(&config.setup).as_deref(),
            Some("npm ci && docker compose up -d && make")
        );
        assert_eq!(config.teardown.len(), 1);
        assert_eq!(WorktreeConfig::script(&[]), None);
        assert_eq!(WorktreeConfig::parse(b"[1]"), WorktreeConfig::default());
        assert_eq!(
            WorktreeConfig::parse(b"not json"),
            WorktreeConfig::default()
        );
        assert_eq!(
            WorktreeConfig::load(Path::new("/nonexistent-bl")),
            WorktreeConfig::default()
        );
    }
}
