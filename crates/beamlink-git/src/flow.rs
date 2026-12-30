//! 일반 워크트리 만들기·지우기 흐름의 git 쪽.
//!
//! 현행 `WorkspaceStore.createWorktree`·`removeWorktree` 와 같은 순서다. 세션을 열고 닫는 일은 화면 쪽이
//! 한다: 만들기 = [`Git::create_worktree`] → 새 워크트리 안 새 세션에서 setup, 지우기 =
//! [`Git::run_teardown`](실패하면 멈춤) → 그 안 세션 종료 → [`Git::remove_worktree`].

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::run::{Git, GitError, run_process};
use crate::worktree::{WorktreeConfig, default_location};

/// teardown 시간 제한(현행 300초).
pub const TEARDOWN_TIMEOUT: Duration = Duration::from_secs(300);

/// 워크트리 만들기 요청 — 폼의 필드 그대로.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeRequest {
    pub branch: String,
    /// 새 브랜치를 만드는지(아니면 있던 브랜치를 그대로 체크아웃).
    pub create_branch: bool,
    /// 새 브랜치의 기준(비었으면 지금 HEAD). 기존 브랜치 쪽에서는 쓰지 않는다.
    pub base: Option<String>,
    /// 놓을 위치(없으면 기본 위치).
    pub location: Option<PathBuf>,
    pub run_setup: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewWorktree {
    pub path: PathBuf,
    pub branch: String,
    /// 새 브랜치를 만들었는지(아니면 있던 브랜치를 체크아웃).
    pub created_branch: bool,
    /// 새 세션에서 돌릴 setup 한 줄(설정이 없거나 끄면 None).
    pub setup: Option<String>,
}

impl Git {
    /*
     * 워크트리 만들기(이 저장소 = 프로젝트 루트, 서브모듈이면 그 저장소)
     *
     * 변경 전 정책 - 입구는 이름 하나만 받아 "다른 워크트리가 안 쓰는 로컬 브랜치면 재사용, 아니면
     *   지금 HEAD 에서 새 브랜치"로 추론했다.
     * 변경 후 정책 - 폼이 고른 값 그대로 만든다: 새 브랜치면 `worktree add -b <브랜치> <경로> [<기준>]`,
     *   기존 브랜치면 `worktree add <경로> <브랜치>`. 위치가 없으면 기본 위치(`<저장소>.worktrees/<"/"→"-">`),
     *   부모 폴더를 먼저 만든다. setup 은 요청이 켰을 때만 한 줄로 넘긴다.
     * 변경 이유 - 전체 폼이 들어와 사용자가 기준·위치·setup 을 직접 고른다.
     * 영향 범위 - 워크트리 만들기 입구 하나. git 인자·시간 제한(120s)은 현행과 같다.
     */
    pub fn create_worktree_at(&self, request: &WorktreeRequest) -> Result<NewWorktree, GitError> {
        let branch = request.branch.trim();
        self.check_branch_name(branch)?;
        if !request.create_branch
            && request
                .base
                .as_deref()
                .is_some_and(|b| !b.trim().is_empty())
        {
            return Err(GitError::Rejected(
                "기존 브랜치는 기준을 쓰지 않아요".into(),
            ));
        }
        let path = request
            .location
            .clone()
            .unwrap_or_else(|| default_location(self.root(), branch));
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| GitError::Rejected(format!("{}: {e}", parent.display())))?;
        }
        let base = request
            .base
            .as_deref()
            .map(str::trim)
            .filter(|b| !b.is_empty());
        self.add_worktree(&path, branch, request.create_branch, base)?;
        let setup = request
            .run_setup
            .then(|| WorktreeConfig::script(&WorktreeConfig::load(self.root()).setup))
            .flatten();
        Ok(NewWorktree {
            path,
            branch: branch.to_string(),
            created_branch: request.create_branch,
            setup,
        })
    }

    /// 이름 하나로: 다른 워크트리가 안 쓰는 로컬 브랜치면 그 브랜치, 아니면 지금 HEAD 에서 새 브랜치
    /// (빈 이름은 "new"). 폼 없이 부르는 자리와 시험이 쓴다 — 화면은 [`Git::create_worktree_at`] 을 쓴다.
    pub fn create_worktree(
        &self,
        branch_input: &str,
        location: Option<&Path>,
        run_setup: bool,
    ) -> Result<NewWorktree, GitError> {
        let branch = match branch_input.trim() {
            "" => "new".to_string(),
            name => name.to_string(),
        };
        let checked_out: HashSet<String> = self
            .worktrees()?
            .into_iter()
            .filter_map(|w| w.branch)
            .collect();
        let reusable = self
            .branches()?
            .iter()
            .any(|b| !b.is_remote && b.name == branch && !checked_out.contains(&b.name));
        self.create_worktree_at(&WorktreeRequest {
            branch,
            create_branch: !reusable,
            base: None,
            location: location.map(Path::to_path_buf),
            run_setup,
        })
    }

    /// 이 저장소 설정의 teardown 을 워크트리 안에서 `/bin/zsh -lc` 로 돌린다(300초). 설정이 없으면 바로
    /// 성공. 0 이 아니면 [`GitError::Failed`](명령 이름 `teardown`) — 호출자는 지우기를 멈춘다.
    pub fn run_teardown(&self, worktree: &Path) -> Result<(), GitError> {
        let config = WorktreeConfig::load(self.root());
        let Some(script) = WorktreeConfig::script(&config.teardown) else {
            return Ok(());
        };
        let output = run_process(
            Path::new("/bin/zsh"),
            &["-lc", script.as_str()],
            Some(worktree),
            None,
            self.env(),
            TEARDOWN_TIMEOUT,
        )?;
        if output.succeeded() {
            Ok(())
        } else {
            Err(GitError::Failed {
                command: "teardown".into(),
                status: output.status,
                stderr: output.stderr.trim().to_string(),
            })
        }
    }
}
