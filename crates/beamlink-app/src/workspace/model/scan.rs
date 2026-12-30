//! 폴더 안 저장소 찾기.
//!
//! 고른 폴더부터 깊이 5(그 폴더 = 0, `.git` 항목이 깊이 5 까지)를 내려간다. 의존성·빌드 폴더 14종은
//! 건너뛴다. `.git` 이 폴더면 저장소, `gitdir:` 파일이면 서브모듈 — 단 가리키는 곳이 `/worktrees/` 면
//! 워크트리 체크아웃이라 뺀다(본 저장소로 이미 닿는다). 둘러싼 저장소가 git-ignore 하는 것(의존성
//! 체크아웃)도 뺀다. 심볼릭 링크는 따라가지 않는다. 결과는 경로순.

use std::path::{Path, PathBuf};

pub const SCAN_DEPTH: usize = 5;
pub const PRUNE: [&str; 14] = [
    "node_modules",
    ".venv",
    "Pods",
    "vendor",
    ".next",
    "dist",
    "build",
    "target",
    ".build",
    "DerivedData",
    ".gradle",
    ".dart_tool",
    ".terraform",
    "__pycache__",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepoKind {
    Repo,
    Submodule,
}

impl RepoKind {
    pub fn key(self) -> &'static str {
        match self {
            Self::Repo => "repo",
            Self::Submodule => "submodule",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "repo" => Some(Self::Repo),
            "submodule" => Some(Self::Submodule),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub path: String,
    pub kind: RepoKind,
}

/// `root` 아래 저장소들. `ignored(parent, path)` 가 true 면 뺀다.
pub fn find_repositories(root: &Path, ignored: &dyn Fn(&Path, &Path) -> bool) -> Vec<Found> {
    let mut found = Vec::new();
    walk(root, 0, &mut found);
    found.retain(|f| {
        let path = PathBuf::from(&f.path);
        let parent = path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| path.clone());
        !ignored(&parent, &path)
    });
    found.sort_by(|a, b| a.path.cmp(&b.path));
    found
}

/// `dir`(깊이 `depth`)의 항목(깊이 `depth + 1`)을 본다.
fn walk(dir: &Path, depth: usize, found: &mut Vec<Found>) {
    if depth + 1 > SCAN_DEPTH {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut children = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if name == ".git" {
            let path = dir.display().to_string();
            if kind.is_dir() {
                found.push(Found {
                    path,
                    kind: RepoKind::Repo,
                });
            } else if kind.is_file()
                && let Some(target) = gitdir_target(&entry.path())
                && !target.contains("/worktrees/")
            {
                found.push(Found {
                    path,
                    kind: RepoKind::Submodule,
                });
            }
            continue;
        }
        if kind.is_dir() && !PRUNE.contains(&name.as_ref()) {
            children.push(entry.path());
        }
    }
    for child in children {
        walk(&child, depth + 1, found);
    }
}

/// `.git` 파일의 `gitdir: …` 줄.
fn gitdir_target(file: &Path) -> Option<String> {
    let text = std::fs::read_to_string(file).ok()?;
    text.lines()
        .find_map(|line| line.strip_prefix("gitdir:"))
        .map(|t| t.trim().to_string())
}

/// 실제 판정: `git -C <parent> check-ignore -q <path>` 가 0 이면 무시된 것. git 을 못 돌리거나 저장소가
/// 아니면 무시하지 않은 것으로 본다.
pub fn git_ignores(parent: &Path, path: &Path) -> bool {
    beamlink_git::is_ignored(parent, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Tree(PathBuf);

    impl Tree {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("bl-scan-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn dir(&self, rel: &str) -> PathBuf {
            let p = self.0.join(rel);
            std::fs::create_dir_all(&p).unwrap();
            p
        }

        fn file(&self, rel: &str, text: &str) {
            let p = self.0.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }

        fn rel(&self, found: &[Found]) -> Vec<(String, RepoKind)> {
            let root = self.0.display().to_string();
            found
                .iter()
                .map(|f| (f.path.strip_prefix(&root).unwrap_or("").to_string(), f.kind))
                .collect()
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn finds_repos_and_submodules_skipping_pruned_and_worktrees() {
        let t = Tree::new("rules");
        t.dir(".git");
        t.dir("app/.git");
        t.file(
            "app/libs/core/.git",
            "gitdir: ../../.git/modules/libs/core\n",
        );
        t.file("wt/feature/.git", "gitdir: /x/app/.git/worktrees/feature\n");
        t.dir("web/node_modules/pkg/.git");
        t.dir("rust/target/dep/.git");
        // 깊이: a/b/c/d/.git 은 깊이 5 — 찾는다. a/b/c/d/e/.git 은 6 — 못 찾는다.
        t.dir("deep/b/c/d/.git");
        t.dir("deep/b/c/d/e/.git");
        let found = find_repositories(&t.0, &|_, _| false);
        assert_eq!(
            t.rel(&found),
            [
                (String::new(), RepoKind::Repo),
                ("/app".into(), RepoKind::Repo),
                ("/app/libs/core".into(), RepoKind::Submodule),
                ("/deep/b/c/d".into(), RepoKind::Repo),
            ]
        );
    }

    #[test]
    fn ignored_checkouts_are_dropped() {
        let t = Tree::new("ignore");
        t.dir("a/.git");
        t.dir("a/.build/checkouts/dep/.git");
        let found = find_repositories(&t.0, &|_, path| path.ends_with("checkouts/dep"));
        assert_eq!(t.rel(&found), [("/a".into(), RepoKind::Repo)]);
    }

    #[test]
    fn git_check_ignore_marks_dependency_clones() {
        let t = Tree::new("git");
        let repo = t.dir("outer");
        assert!(
            std::process::Command::new("/usr/bin/git")
                .arg("-C")
                .arg(&repo)
                .args(["init", "-q"])
                .status()
                .unwrap()
                .success()
        );
        t.file("outer/.gitignore", "deps/\n");
        let dep = t.dir("outer/deps/lib");
        let kept = t.dir("outer/tools/lib");
        assert!(git_ignores(dep.parent().unwrap(), &dep));
        assert!(!git_ignores(kept.parent().unwrap(), &kept));
        // 저장소 밖이면 무시하지 않는다.
        assert!(!git_ignores(
            &std::env::temp_dir(),
            &std::env::temp_dir().join("nope")
        ));
        assert_eq!(
            RepoKind::from_key(RepoKind::Submodule.key()),
            Some(RepoKind::Submodule)
        );
    }
}
