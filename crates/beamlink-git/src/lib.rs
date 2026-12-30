//! BeamLink 워크스페이스의 git 백엔드.
//!
//! 현행 Mac 앱(Swift `GitClient`·`GitStatus`·`UnifiedDiff`·`WorktreeConfig`)과 같은 동작을 시스템 git
//! 으로 새로 구현한다. 앱 안에서는 절대 묻지 않는다(`GIT_TERMINAL_PROMPT=0`·`GIT_EDITOR=true`), 읽기
//! 명령이 인덱스 잠금을 잡지 않게 한다(`GIT_OPTIONAL_LOCKS=0`).
//!
//! 호출은 모두 막는다(blocking) — 화면 쪽은 백그라운드에서 부른다.

pub mod agents;
pub mod ai;
pub mod cleanup;
pub mod delegate;
pub mod diff;
pub mod files;
pub mod flow;
pub mod forge;
pub mod log;
pub mod ops;
pub mod run;
pub mod search;
pub mod status;
pub mod worktree;

pub use diff::{DiffLine, FileDiff, Hunk, LineKind, parse_diff};
pub use flow::{NewWorktree, TEARDOWN_TIMEOUT, WorktreeRequest};
pub use log::{Commit, GraphRow, graph, parse_log};
pub use ops::{Branch, CommitDetail, Operation, PullMode, STAGED_DIFF_LIMIT, Side, Stash};
pub use run::{
    DEFAULT_TIMEOUT, Git, GitError, Output, REMOTE_TIMEOUT, git_path, is_ignored, locate,
    repository_root,
};
pub use status::{BranchInfo, EntryKind, FileState, Status, StatusEntry, parse_status};
pub use worktree::{
    Folder, FolderKind, HookCommand, WorktreeConfig, child_repositories, default_location,
    parse_worktrees, submodule_paths,
};
