//! 내장 git 페이지의 요청(`git.*` verb) → `beamlink-git`.
//!
//! 계약: 저장소는 페이지가 고르지 않는다 — 앱이 표면 문맥으로 정한 폴더(`root`)에서 저장소 꼭대기를 찾아 쓴다.
//! 경로 인자는 저장소 꼭대기 기준 상대 경로이고 git 에는 항상 `--` 뒤로 넘긴다(새 파일 휴지통은 루트에 묶인
//! files 백엔드로). hunk 는 페이지가 보낸 패치를 쓰지 않고 앱이 diff 를 다시 읽어 번호·머리줄이 맞을 때만 쓴다.
//!
//! 모든 함수는 막는다(blocking) — 호스트가 백그라운드에서 부른다. 파괴적 작업은 [`confirmation`] 이 확인 시트에
//! 보일 작업을 알려 준다(버튼으로 시킨 git·gh 작업은 확인 없이, 되돌리기 어려운 것만 묻는다).

use std::path::{Path, PathBuf};

use beamlink_git::{
    Branch, Commit, EntryKind, FileDiff, Git, GitError, GraphRow, LineKind, Operation, PullMode,
    Side, Status, StatusEntry, parse_diff,
};
use beamlink_protocol::Json;

use super::bridge::BridgeError;
use super::gate::Action;
use crate::l10n::trf;

/// 주인 이름.
pub const OWNER: &str = "git";
/// 로그 한 번에 읽는 최대 커밋 수.
const MAX_LOG: usize = 500;

fn s(text: impl Into<String>) -> Json {
    Json::String(text.into())
}

fn n(value: impl ToString) -> Json {
    Json::Number(value.to_string())
}

fn obj(fields: Vec<(&str, Json)>) -> Json {
    Json::Object(
        fields
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    )
}

fn opt(value: Option<&str>) -> Json {
    value.map_or(Json::Null, s)
}

fn git_error(error: GitError) -> BridgeError {
    let code = match &error {
        GitError::Rejected(_) => "rejected",
        GitError::TimedOut(_) => "timed-out",
        GitError::LaunchFailed(_) => "launch-failed",
        GitError::Failed { .. } => "git-failed",
    };
    BridgeError::new(code, error.to_string())
}

fn text_arg<'a>(args: &'a Json, key: &str) -> Result<&'a str, BridgeError> {
    args.get(key)
        .and_then(Json::as_str)
        .ok_or_else(|| BridgeError::bad_args(format!("{key} is required")))
}

fn bool_arg(args: &Json, key: &str) -> bool {
    matches!(args.get(key), Some(Json::Bool(true)))
}

fn index_arg(args: &Json, key: &str) -> Result<usize, BridgeError> {
    args.get(key)
        .and_then(Json::integer)
        .and_then(|v| usize::try_from(v).ok())
        .ok_or_else(|| BridgeError::bad_args(format!("{key} must be a number")))
}

/// 저장소 안 상대 경로(빈 값·절대·`..`·NUL 거절).
fn rel_path(path: &str) -> Result<String, BridgeError> {
    let bad = path.is_empty()
        || path.starts_with('/')
        || path.contains('\0')
        || path.split('/').any(|part| part == "..");
    if bad {
        Err(BridgeError::bad_args(format!(
            "not a repository path: {path}"
        )))
    } else {
        Ok(path.to_string())
    }
}

fn paths_arg(args: &Json) -> Result<Vec<String>, BridgeError> {
    let Some(Json::Array(items)) = args.get("paths") else {
        return Err(BridgeError::bad_args("paths is required"));
    };
    items
        .iter()
        .map(|item| {
            item.as_str()
                .ok_or_else(|| BridgeError::bad_args("paths must be strings"))
                .and_then(rel_path)
        })
        .collect()
}

/// 문맥 폴더를 품은 저장소의 꼭대기. 저장소가 아니면 None.
pub fn repository(root: &Path) -> Option<Git> {
    beamlink_git::repository_root(root).map(Git::new)
}

fn kind_name(kind: EntryKind) -> &'static str {
    match kind {
        EntryKind::Ordinary => "ordinary",
        EntryKind::Renamed => "renamed",
        EntryKind::Unmerged => "unmerged",
        EntryKind::Untracked => "untracked",
        EntryKind::Ignored => "ignored",
    }
}

fn entry_json(entry: &StatusEntry) -> Json {
    obj(vec![
        ("path", s(&entry.path)),
        ("originalPath", opt(entry.original_path.as_deref())),
        ("kind", s(kind_name(entry.kind))),
        ("staged", Json::Bool(entry.is_staged())),
        ("unstaged", Json::Bool(entry.has_unstaged_changes())),
        ("stagedBadge", s(entry.staged_state().badge())),
        ("unstagedBadge", s(entry.unstaged_state().badge())),
        ("badge", s(entry.state().badge())),
    ])
}

fn operation_name(operation: Operation) -> &'static str {
    match operation {
        Operation::Merge => "merge",
        Operation::Rebase => "rebase",
        Operation::CherryPick => "cherry-pick",
        Operation::Revert => "revert",
    }
}

fn operation_arg(args: &Json) -> Result<Operation, BridgeError> {
    match text_arg(args, "operation")? {
        "merge" => Ok(Operation::Merge),
        "rebase" => Ok(Operation::Rebase),
        "cherry-pick" => Ok(Operation::CherryPick),
        "revert" => Ok(Operation::Revert),
        other => Err(BridgeError::bad_args(format!("unknown operation {other}"))),
    }
}

fn status_json(git: &Git, status: &Status) -> Json {
    let branch = &status.branch;
    obj(vec![
        ("repository", Json::Bool(true)),
        ("root", s(git.root().display().to_string())),
        (
            "branch",
            obj(vec![
                ("head", opt(branch.head.as_deref())),
                ("upstream", opt(branch.upstream.as_deref())),
                ("ahead", n(branch.ahead)),
                ("behind", n(branch.behind)),
                ("detached", Json::Bool(branch.is_detached())),
            ]),
        ),
        (
            "operation",
            git.operation()
                .ok()
                .flatten()
                .map_or(Json::Null, |o| s(operation_name(o))),
        ),
        (
            "entries",
            Json::Array(status.entries.iter().map(entry_json).collect()),
        ),
    ])
}

fn line_json(kind: LineKind, text: &str, old: Option<u32>, new: Option<u32>) -> Json {
    let k = match kind {
        LineKind::Context => " ",
        LineKind::Added => "+",
        LineKind::Removed => "-",
        LineKind::NoNewline => "\\",
    };
    obj(vec![
        ("k", s(k)),
        ("t", s(text)),
        ("o", old.map_or(Json::Null, n)),
        ("n", new.map_or(Json::Null, n)),
    ])
}

pub(super) fn file_diff_json(file: &FileDiff) -> Json {
    obj(vec![
        ("oldPath", opt(file.old_path.as_deref())),
        ("newPath", opt(file.new_path.as_deref())),
        ("binary", Json::Bool(file.is_binary)),
        ("combined", Json::Bool(file.is_combined)),
        ("added", n(file.added())),
        ("removed", n(file.removed())),
        (
            "hunks",
            Json::Array(
                file.hunks
                    .iter()
                    .map(|h| {
                        obj(vec![
                            ("header", s(&h.header)),
                            (
                                "lines",
                                Json::Array(
                                    h.lines
                                        .iter()
                                        .map(|l| line_json(l.kind, &l.text, l.old_line, l.new_line))
                                        .collect(),
                                ),
                            ),
                        ])
                    })
                    .collect(),
            ),
        ),
    ])
}

/// 파일 하나의 diff(현행 DiffPane.load): 작업 트리 쪽이 비었고 추적 안 된 파일이면 `/dev/null` 과 비교한다.
fn file_diff(git: &Git, path: &str, staged: bool) -> Result<(Vec<FileDiff>, bool), GitError> {
    let text = git.diff(path, staged, false)?;
    if text.is_empty() && !staged {
        let untracked = git
            .status(false)?
            .entries
            .iter()
            .any(|e| e.path == path && e.kind == EntryKind::Untracked);
        if untracked {
            return Ok((parse_diff(&git.diff(path, false, true)?), true));
        }
    }
    Ok((parse_diff(&text), false))
}

fn branch_json(branch: &Branch) -> Json {
    obj(vec![
        ("name", s(&branch.name)),
        ("remote", Json::Bool(branch.is_remote)),
        ("current", Json::Bool(branch.is_current)),
        ("upstream", opt(branch.upstream.as_deref())),
    ])
}

fn commit_json(commit: &Commit) -> Json {
    obj(vec![
        ("hash", s(&commit.hash)),
        (
            "parents",
            Json::Array(commit.parents.iter().map(s).collect()),
        ),
        ("author", s(&commit.author)),
        ("email", s(&commit.email)),
        ("time", n(commit.time)),
        ("refs", Json::Array(commit.refs.iter().map(s).collect())),
        ("subject", s(&commit.subject)),
    ])
}

fn graph_json(row: &GraphRow) -> Json {
    obj(vec![
        ("column", n(row.column)),
        (
            "incoming",
            Json::Array(row.incoming.iter().map(n).collect()),
        ),
        (
            "outgoing",
            Json::Array(
                row.outgoing
                    .iter()
                    .map(|(a, b)| Json::Array(vec![n(a), n(b)]))
                    .collect(),
            ),
        ),
        ("width", n(row.width)),
    ])
}

fn done() -> Result<Json, BridgeError> {
    Ok(Json::Null)
}

/*
 * 새 파일까지 포함한 변경 버리기(현행 GitPanelModel.discard)
 *
 * 변경 전 정책 - (Rust 에 없음) 현행은 추적 파일은 git restore, 새 파일은 NSWorkspace 휴지통.
 * 변경 후 정책 - 지금 상태를 다시 읽어 페이지가 보낸 경로를 나눈다: 추적 안 된 것은 루트에 묶인 files 백엔드로
 *   휴지통(영구 삭제 없음), 나머지는 `restore --worktree`. 상태에 없는 경로는 무시한다.
 * 변경 이유 - 페이지가 말한 종류를 믿지 않고, 저장소 밖을 휴지통에 보내지 않게.
 * 영향 범위 - git 패널의 "변경 버리기"(확인 시트를 거친 뒤).
 */
fn discard(
    git: &Git,
    paths: &[String],
    trash: &dyn Fn(&Path) -> Result<(), String>,
) -> Result<Json, BridgeError> {
    let status = git.status(false).map_err(git_error)?;
    let mut tracked = Vec::new();
    let mut untracked = Vec::new();
    for path in paths {
        match status.entries.iter().find(|e| &e.path == path) {
            Some(e) if e.kind == EntryKind::Untracked => untracked.push(path.clone()),
            Some(_) => tracked.push(path.clone()),
            None => {}
        }
    }
    git.discard(&tracked).map_err(git_error)?;
    if !untracked.is_empty() {
        let root = beamlink_git::files::Root::open(git.root())
            .map_err(|e| BridgeError::new("files-failed", e.to_string()))?;
        for path in &untracked {
            root.trash(path, trash)
                .map_err(|e| BridgeError::new("trash-failed", e.to_string()))?;
        }
    }
    done()
}

/// hunk 하나를 stage·unstage·버린다. 앱이 diff 를 다시 읽고, 번호의 머리줄이 페이지가 본 것과 같을 때만.
fn hunk(git: &Git, args: &Json) -> Result<Json, BridgeError> {
    let path = rel_path(text_arg(args, "path")?)?;
    let index = index_arg(args, "index")?;
    let header = text_arg(args, "header")?;
    let (staged, cached, reverse) = match text_arg(args, "mode")? {
        "stage" => (false, true, false),
        "unstage" => (true, true, true),
        "discard" => (false, false, true),
        other => return Err(BridgeError::bad_args(format!("unknown mode {other}"))),
    };
    let (files, untracked) = file_diff(git, &path, staged).map_err(git_error)?;
    if untracked {
        return Err(BridgeError::new(
            "untracked",
            "hunks of a new file cannot be applied one by one",
        ));
    }
    let file = files
        .first()
        .filter(|f| f.hunks.get(index).is_some_and(|h| h.header == header))
        .ok_or_else(|| BridgeError::new("stale", "the diff changed; reload it"))?;
    let patch = file
        .patch_for_hunk(index)
        .ok_or_else(|| BridgeError::new("stale", "the diff changed; reload it"))?;
    git.apply(&patch, cached, reverse).map_err(git_error)?;
    done()
}

fn gh_path() -> Option<PathBuf> {
    beamlink_git::locate("gh")
}

fn gh(git: &Git, args: &[&str], timeout_secs: u64) -> Result<beamlink_git::Output, BridgeError> {
    let gh = gh_path().ok_or_else(|| BridgeError::new("no-gh", "gh CLI is not installed"))?;
    beamlink_git::run::run_process(
        &gh,
        args,
        Some(git.root()),
        None,
        &[("GH_PROMPT_DISABLED".into(), "1".into())],
        std::time::Duration::from_secs(timeout_secs),
    )
    .map_err(git_error)
}

/// 현행 loadPullRequest: `gh pr view --json number,title,state,url,statusCheckRollup` → 요약. 없으면 null.
fn pull_request(git: &Git) -> Result<Json, BridgeError> {
    if gh_path().is_none() {
        return Ok(obj(vec![("gh", Json::Bool(false)), ("pr", Json::Null)]));
    }
    let output = gh(
        git,
        &[
            "pr",
            "view",
            "--json",
            "number,title,state,url,statusCheckRollup",
        ],
        30,
    )?;
    let pr = if output.succeeded() {
        beamlink_protocol::parse_json(&output.stdout)
            .ok()
            .map_or(Json::Null, |o| pr_summary(&o))
    } else {
        Json::Null
    };
    Ok(obj(vec![("gh", Json::Bool(true)), ("pr", pr)]))
}

/*
 * 현재 브랜치 PR 줄의 체크 요약
 *
 * 변경 전 정책 - 현행 Swift loadPullRequest 처럼 결론이 FAILURE 인 것만 실패, `status` 가 COMPLETED 가 아닌 것만
 *   진행 중으로 셌다(CANCELLED·TIMED_OUT·커밋 상태 ERROR/FAILURE·PENDING 은 통과).
 * 변경 후 정책 - PR 목록·상세와 같은 `forge::checks_summary`(실패 > 진행 중 > 통과, 커밋 상태 포함)를 쓴다.
 *   모양(`state`·`count`)은 그대로이고 개수 칸이 더 붙는다.
 * 변경 이유 - 같은 PR 이 패널 줄과 PR 탭에서 다른 체크 상태로 보였고, 실패한 외부 CI 가 통과로 보였다.
 * 영향 범위 - git 패널 변경 탭의 PR 줄.
 */
fn pr_summary(object: &Json) -> Json {
    let summary = beamlink_git::forge::checks_summary(object.get("statusCheckRollup"));
    obj(vec![
        ("number", object.get("number").cloned().unwrap_or(n(0))),
        ("title", opt(object.get("title").and_then(Json::as_str))),
        ("state", opt(object.get("state").and_then(Json::as_str))),
        ("url", opt(object.get("url").and_then(Json::as_str))),
        ("checks", summary),
    ])
}

/// 상태바 PR 칩이 보일 것: 지금 브랜치의 열린 PR.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchPull {
    /// 열린 PR 이 없다(origin 이 없을 때도).
    None,
    Open {
        number: u64,
        url: String,
        failing: u64,
        pending: u64,
        passing: u64,
    },
    /// gh·tea 가 없거나 로그인·네트워크 문제로 읽지 못했다.
    Unavailable,
}

/// PR 요약(`pr_summary`·포지 목록 줄 모양)에서 열린 PR 만 칩으로. 닫힘·머지됨은 칩이 없다.
pub fn open_pull(summary: &Json) -> BranchPull {
    let open = summary
        .get("state")
        .and_then(Json::as_str)
        .is_some_and(|s| s.eq_ignore_ascii_case("open"));
    let number = summary
        .get("number")
        .and_then(Json::integer)
        .and_then(|n| u64::try_from(n).ok())
        .unwrap_or(0);
    if !open || number == 0 {
        return BranchPull::None;
    }
    let count = |key: &str| {
        summary
            .get("checks")
            .and_then(|c| c.get(key))
            .and_then(Json::integer)
            .and_then(|n| u64::try_from(n).ok())
            .unwrap_or(0)
    };
    BranchPull::Open {
        number,
        url: summary
            .get("url")
            .and_then(Json::as_str)
            .unwrap_or_default()
            .to_string(),
        failing: count("failing"),
        pending: count("pending"),
        passing: count("passing"),
    }
}

/// 폴더 `root` 저장소에서 브랜치 `branch` 의 열린 PR(막는다 — 백그라운드에서 부른다). GitHub 은 git 패널 PR 줄과
/// 같은 `gh pr view`, Gitea·Forgejo 는 포지 PR 목록에서 그 브랜치를 찾는다.
pub fn branch_pull(root: &Path, branch: &str) -> BranchPull {
    let Some(git) = repository(root) else {
        return BranchPull::None;
    };
    let backend = match beamlink_git::forge::detect(git.root()) {
        Ok(backend) => backend,
        Err(beamlink_git::forge::ForgeError::NoRemote) => return BranchPull::None,
        Err(_) => return BranchPull::Unavailable,
    };
    match backend.kind {
        beamlink_git::forge::Kind::GitHub => {
            let Ok(output) = gh(
                &git,
                &[
                    "pr",
                    "view",
                    "--json",
                    "number,title,state,url,statusCheckRollup",
                ],
                30,
            ) else {
                return BranchPull::Unavailable;
            };
            if !output.succeeded() {
                // 그 브랜치에 PR 이 없을 때 gh 가 내는 말. 그 밖(로그인·네트워크)은 못 읽은 것.
                return if output.stderr.contains("no pull requests found") {
                    BranchPull::None
                } else {
                    BranchPull::Unavailable
                };
            }
            beamlink_protocol::parse_json(&output.stdout)
                .map_or(BranchPull::Unavailable, |o| open_pull(&pr_summary(&o)))
        }
        beamlink_git::forge::Kind::Gitea => match backend.pulls("open", 100) {
            Ok(Json::Array(rows)) => rows
                .iter()
                .find(|row| row.get("head").and_then(Json::as_str) == Some(branch))
                .map_or(BranchPull::None, open_pull),
            _ => BranchPull::Unavailable,
        },
    }
}

/// 확인 시트가 필요한 요청이면 그 작업(되돌리기 어려운 것만). 인자가 틀리면 None(실행 단계가 거절).
pub fn confirmation(root: &Path, verb: &str, args: &Json) -> Option<Action> {
    let repo = root.display().to_string();
    let action = |kind: &str, summary: String| Action {
        owner: OWNER.into(),
        kind: kind.into(),
        target: repo.clone(),
        summary,
    };
    match verb {
        "git.discard" => {
            let count = match args.get("paths") {
                Some(Json::Array(items)) => items.len(),
                _ => return None,
            };
            Some(action(
                "discard",
                trf(
                    "Discard changes in %@ files? Edits go back to the last commit and new files move to the Trash.",
                    &[&count.to_string()],
                ),
            ))
        }
        "git.branch.delete" => {
            let name = args.get("name").and_then(Json::as_str)?;
            Some(action(
                if bool_arg(args, "remote") {
                    "branch.delete.remote"
                } else {
                    "branch.delete"
                },
                trf("Delete the branch %@?", &[name]),
            ))
        }
        "git.push" if bool_arg(args, "force") => Some(action(
            "push.force",
            trf("Force push (with lease) from %@?", &[&repo]),
        )),
        "git.stash.drop" => {
            let index = args.get("index")?.integer()?.to_string();
            Some(action("stash.drop", trf("Drop stash %@?", &[&index])))
        }
        _ => None,
    }
}

/// verb 하나를 처리한다(막는다). `root` = 표면 문맥의 폴더, `trash` = 휴지통으로 옮기기.
pub fn dispatch(
    root: &Path,
    verb: &str,
    args: &Json,
    trash: &dyn Fn(&Path) -> Result<(), String>,
) -> Result<Json, BridgeError> {
    let Some(git) = repository(root) else {
        return if verb == "git.status" {
            Ok(obj(vec![("repository", Json::Bool(false))]))
        } else {
            Err(BridgeError::new("not-a-repository", "not a git repository"))
        };
    };
    let g = &git;
    match verb {
        "git.status" => {
            let status = g.status(false).map_err(git_error)?;
            Ok(status_json(g, &status))
        }
        "git.diff" => {
            let path = rel_path(text_arg(args, "path")?)?;
            let staged = bool_arg(args, "staged");
            let (files, untracked) = file_diff(g, &path, staged).map_err(git_error)?;
            Ok(obj(vec![
                ("untracked", Json::Bool(untracked)),
                (
                    "files",
                    Json::Array(files.iter().map(file_diff_json).collect()),
                ),
            ]))
        }
        "git.stage" => g
            .stage(&paths_arg(args)?)
            .map_err(git_error)
            .and_then(|()| done()),
        "git.stageAll" => g.stage_all().map_err(git_error).and_then(|()| done()),
        "git.unstage" => g
            .unstage(&paths_arg(args)?)
            .map_err(git_error)
            .and_then(|()| done()),
        "git.discard" => discard(g, &paths_arg(args)?, trash),
        "git.hunk" => hunk(g, args),
        "git.commit" => {
            let message = text_arg(args, "message")?.trim();
            let amend = bool_arg(args, "amend");
            if message.is_empty() && !amend {
                return Err(BridgeError::bad_args("message is empty"));
            }
            if amend {
                g.amend((!message.is_empty()).then_some(message))
                    .map_err(git_error)?;
            } else {
                // 현행: 스테이지된 것이 없으면 전부 올린 뒤 커밋.
                if g.status(false).map_err(git_error)?.staged().is_empty() {
                    g.stage_all().map_err(git_error)?;
                }
                g.commit(message).map_err(git_error)?;
            }
            done()
        }
        "git.undo" => g
            .undo_last_commit()
            .map_err(git_error)
            .and_then(|()| done()),
        "git.message" => g.generate_commit_message().map(s).map_err(git_error),
        "git.push" => g
            .push(bool_arg(args, "force"))
            .map_err(git_error)
            .and_then(|()| done()),
        "git.pull" => {
            let mode = match args.get("mode").and_then(Json::as_str).unwrap_or("ff-only") {
                "ff-only" => PullMode::FfOnly,
                "merge" => PullMode::Merge,
                "rebase" => PullMode::Rebase,
                other => return Err(BridgeError::bad_args(format!("unknown mode {other}"))),
            };
            g.pull(mode).map_err(git_error).and_then(|()| done())
        }
        "git.fetch" => g.fetch().map_err(git_error).and_then(|()| done()),
        "git.branches" => Ok(Json::Array(
            g.branches()
                .map_err(git_error)?
                .iter()
                .map(branch_json)
                .collect(),
        )),
        "git.switch" => g
            .switch_branch(text_arg(args, "name")?)
            .map_err(git_error)
            .and_then(|()| done()),
        "git.branch.create" => {
            let base = args
                .get("base")
                .and_then(Json::as_str)
                .filter(|b| !b.is_empty());
            g.create_branch(text_arg(args, "name")?, base)
                .map_err(git_error)
                .and_then(|()| done())
        }
        "git.branch.delete" => {
            let name = text_arg(args, "name")?;
            if bool_arg(args, "remote") {
                g.delete_remote_branch(name).map_err(git_error)?;
            } else {
                g.delete_branch(name, bool_arg(args, "force"))
                    .map_err(git_error)?;
            }
            done()
        }
        "git.stash.list" => Ok(Json::Array(
            g.stashes()
                .map_err(git_error)?
                .iter()
                .map(|st| obj(vec![("index", n(st.index)), ("message", s(&st.message))]))
                .collect(),
        )),
        "git.stash.push" => g
            .stash_push(args.get("message").and_then(Json::as_str))
            .map_err(git_error)
            .and_then(|()| done()),
        "git.stash.apply" => g
            .stash_apply(index_arg(args, "index")?)
            .map_err(git_error)
            .and_then(|()| done()),
        "git.stash.pop" => g
            .stash_pop(index_arg(args, "index")?)
            .map_err(git_error)
            .and_then(|()| done()),
        "git.stash.drop" => g
            .stash_drop(index_arg(args, "index")?)
            .map_err(git_error)
            .and_then(|()| done()),
        "git.log" => {
            let limit = args
                .get("limit")
                .and_then(Json::integer)
                .map_or(200, |l| l.clamp(1, MAX_LOG as i128) as usize);
            let commits = g.log(limit, bool_arg(args, "all")).map_err(git_error)?;
            let rows = beamlink_git::graph(&commits);
            let unpushed: Vec<Json> = g
                .unpushed(limit)
                .map_err(git_error)?
                .iter()
                .map(|c| s(&c.hash))
                .collect();
            let incoming: Vec<Json> = g
                .incoming(limit)
                .map_err(git_error)?
                .iter()
                .map(commit_json)
                .collect();
            Ok(obj(vec![
                (
                    "commits",
                    Json::Array(commits.iter().map(commit_json).collect()),
                ),
                ("graph", Json::Array(rows.iter().map(graph_json).collect())),
                ("unpushed", Json::Array(unpushed)),
                ("incoming", Json::Array(incoming)),
            ]))
        }
        "git.commit.detail" => {
            let detail = g
                .commit_detail(text_arg(args, "hash")?)
                .map_err(git_error)?;
            Ok(obj(vec![
                ("commit", commit_json(&detail.commit)),
                ("body", s(&detail.body)),
                (
                    "files",
                    Json::Array(
                        parse_diff(&detail.patch)
                            .iter()
                            .map(file_diff_json)
                            .collect(),
                    ),
                ),
            ]))
        }
        "git.checkout" => g
            .checkout_commit(text_arg(args, "hash")?)
            .map_err(git_error)
            .and_then(|()| done()),
        "git.tag" => g
            .create_tag(text_arg(args, "name")?, text_arg(args, "hash")?)
            .map_err(git_error)
            .and_then(|()| done()),
        "git.cherryPick" => g
            .cherry_pick(text_arg(args, "hash")?)
            .map_err(git_error)
            .and_then(|()| done()),
        "git.revert" => g
            .revert(text_arg(args, "hash")?)
            .map_err(git_error)
            .and_then(|()| done()),
        "git.operation.continue" => g
            .continue_operation(operation_arg(args)?)
            .map_err(git_error)
            .and_then(|()| done()),
        "git.operation.abort" => g
            .abort_operation(operation_arg(args)?)
            .map_err(git_error)
            .and_then(|()| done()),
        "git.resolve" => {
            let side = match text_arg(args, "side")? {
                "current" => Side::Current,
                "incoming" => Side::Incoming,
                other => return Err(BridgeError::bad_args(format!("unknown side {other}"))),
            };
            g.resolve_conflict(&rel_path(text_arg(args, "path")?)?, side)
                .map_err(git_error)
                .and_then(|()| done())
        }
        "git.ignore" => g
            .ignore_path(&rel_path(text_arg(args, "path")?)?)
            .map_err(git_error)
            .and_then(|()| done()),
        "git.pr" => pull_request(g),
        "git.pr.create" => {
            // 현행 createPullRequest: push 뒤 gh pr create --fill(120초).
            g.push(false).map_err(git_error)?;
            let output = gh(g, &["pr", "create", "--fill"], 120)?;
            if !output.succeeded() {
                return Err(git_error(GitError::Failed {
                    command: "gh pr create".into(),
                    status: output.status,
                    stderr: output.stderr.trim().to_string(),
                }));
            }
            pull_request(g)
        }
        other => Err(BridgeError::unknown_verb(other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn args(text: &str) -> Json {
        beamlink_protocol::parse_json(text.as_bytes()).unwrap()
    }

    struct Repo(PathBuf);

    impl Repo {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("bl-gitapi-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("home")).unwrap();
            let dir = dir.canonicalize().unwrap();
            std::fs::create_dir_all(dir.join("r/sub")).unwrap();
            let repo = Self(dir);
            repo.git(&["init", "-q", "-b", "main"]);
            repo
        }

        fn root(&self) -> PathBuf {
            self.0.join("r")
        }

        fn git(&self, args: &[&str]) {
            let ok = std::process::Command::new("/usr/bin/git")
                .current_dir(self.root())
                .env("HOME", self.0.join("home"))
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .args([
                    "-c",
                    "user.name=T",
                    "-c",
                    "user.email=t@t",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "git {args:?}");
        }

        fn write(&self, rel: &str, text: &str) {
            std::fs::write(self.root().join(rel), text).unwrap();
        }
    }

    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn no_trash(_: &Path) -> Result<(), String> {
        panic!("trash not expected")
    }

    #[test]
    fn outside_a_repository_status_says_so_and_others_fail() {
        let dir = std::env::temp_dir().join(format!("bl-gitapi-none-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let status = dispatch(&dir, "git.status", &Json::Null, &no_trash).unwrap();
        assert_eq!(status.get("repository"), Some(&Json::Bool(false)));
        assert_eq!(
            dispatch(&dir, "git.fetch", &Json::Null, &no_trash)
                .unwrap_err()
                .code,
            "not-a-repository"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn status_diff_hunk_commit_and_discard_through_verbs() {
        let repo = Repo::new("flow");
        let lines: String = (1..=20).map(|i| format!("l{i}\n")).collect();
        repo.write("f.txt", &lines);
        repo.git(&["add", "f.txt"]);
        repo.git(&["commit", "-q", "-m", "init"]);
        repo.write(
            "f.txt",
            &lines
                .replace("l2\n", "TWO\n")
                .replace("l19\n", "NINETEEN\n"),
        );
        repo.write("new.txt", "n\n");

        // 문맥 폴더가 하위 폴더여도 저장소 꼭대기에서 돈다.
        let sub = repo.root().join("sub");
        let status = dispatch(&sub, "git.status", &Json::Null, &no_trash).unwrap();
        assert_eq!(status.get("repository"), Some(&Json::Bool(true)));
        let Some(Json::Array(entries)) = status.get("entries") else {
            panic!()
        };
        assert_eq!(entries.len(), 2);
        assert_eq!(
            status
                .get("branch")
                .and_then(|b| b.get("head"))
                .and_then(Json::as_str),
            Some("main")
        );

        let diff = dispatch(
            &sub,
            "git.diff",
            &args(r#"{"path":"f.txt","staged":false}"#),
            &no_trash,
        )
        .unwrap();
        let Some(Json::Array(files)) = diff.get("files") else {
            panic!()
        };
        let Some(Json::Array(hunks)) = files[0].get("hunks") else {
            panic!()
        };
        assert_eq!(hunks.len(), 2);
        let header = hunks[0]
            .get("header")
            .and_then(Json::as_str)
            .unwrap()
            .to_string();

        // 오래된 머리줄은 거절.
        let stale = r#"{"path":"f.txt","index":0,"header":"@@ x @@","mode":"stage"}"#;
        assert_eq!(
            dispatch(&sub, "git.hunk", &args(stale), &no_trash)
                .unwrap_err()
                .code,
            "stale"
        );
        let stage = format!(
            r#"{{"path":"f.txt","index":0,"header":{},"mode":"stage"}}"#,
            s(&header).to_compact_string()
        );
        dispatch(&sub, "git.hunk", &args(&stage), &no_trash).unwrap();
        let staged = dispatch(
            &sub,
            "git.diff",
            &args(r#"{"path":"f.txt","staged":true}"#),
            &no_trash,
        )
        .unwrap();
        assert!(staged.to_compact_string().contains("TWO"));
        assert!(!staged.to_compact_string().contains("NINETEEN"));

        // 새 파일 diff 는 /dev/null 과 비교, hunk 단위 적용은 거절.
        let untracked = dispatch(
            &sub,
            "git.diff",
            &args(r#"{"path":"new.txt","staged":false}"#),
            &no_trash,
        )
        .unwrap();
        assert_eq!(untracked.get("untracked"), Some(&Json::Bool(true)));

        // 커밋(스테이지된 것만), 나머지 버리기 — 새 파일은 휴지통으로.
        dispatch(&sub, "git.commit", &args(r#"{"message":"two"}"#), &no_trash).unwrap();
        let moved = RefCell::new(Vec::new());
        let trash = |p: &Path| {
            moved.borrow_mut().push(p.to_path_buf());
            Ok(())
        };
        dispatch(
            &sub,
            "git.discard",
            &args(r#"{"paths":["f.txt","new.txt","gone.txt"]}"#),
            &trash,
        )
        .unwrap();
        assert_eq!(*moved.borrow(), [repo.root().join("new.txt")]);
        assert!(
            !std::fs::read_to_string(repo.root().join("f.txt"))
                .unwrap()
                .contains("NINETEEN")
        );

        // 바깥 경로는 거절.
        for bad in [
            r#"{"paths":["../x"]}"#,
            r#"{"paths":["/etc/hosts"]}"#,
            r#"{"paths":"x"}"#,
        ] {
            assert_eq!(
                dispatch(&sub, "git.stage", &args(bad), &no_trash)
                    .unwrap_err()
                    .code,
                "bad-args"
            );
        }
        let log = dispatch(&sub, "git.log", &args(r#"{"limit":10}"#), &no_trash).unwrap();
        let Some(Json::Array(commits)) = log.get("commits") else {
            panic!()
        };
        assert_eq!(commits.len(), 2);
        assert_eq!(
            commits[0].get("subject").and_then(Json::as_str),
            Some("two")
        );
        assert_eq!(
            dispatch(&sub, "git.nope", &Json::Null, &no_trash)
                .unwrap_err()
                .code,
            "unknown-verb"
        );
    }

    #[test]
    fn destructive_verbs_ask_first() {
        let root = Path::new("/r");
        assert!(confirmation(root, "git.discard", &args(r#"{"paths":["a","b"]}"#)).is_some());
        let delete = confirmation(
            root,
            "git.branch.delete",
            &args(r#"{"name":"x","remote":true}"#),
        )
        .unwrap();
        assert_eq!(
            (delete.kind.as_str(), delete.target.as_str()),
            ("branch.delete.remote", "/r")
        );
        assert!(confirmation(root, "git.push", &args(r#"{"force":true}"#)).is_some());
        assert!(confirmation(root, "git.push", &args(r#"{}"#)).is_none());
        assert!(confirmation(root, "git.stash.drop", &args(r#"{"index":0}"#)).is_some());
        assert!(confirmation(root, "git.commit", &args(r#"{"message":"x"}"#)).is_none());
    }

    #[test]
    fn pull_request_summary_counts_checks() {
        let pr = |checks: &str| {
            pr_summary(&args(&format!(
                r#"{{"number":7,"title":"T","state":"OPEN","url":"u","statusCheckRollup":{checks}}}"#
            )))
        };
        assert_eq!(pr("[]").get("checks"), Some(&Json::Null));
        let failed =
            pr(r#"[{"conclusion":"FAILURE","status":"COMPLETED"},{"status":"IN_PROGRESS"}]"#);
        assert_eq!(
            failed
                .get("checks")
                .and_then(|c| c.get("state"))
                .and_then(Json::as_str),
            Some("failed")
        );
        let pending = pr(r#"[{"conclusion":"SUCCESS","status":"COMPLETED"},{"status":"QUEUED"}]"#);
        assert_eq!(
            pending
                .get("checks")
                .and_then(|c| c.get("state"))
                .and_then(Json::as_str),
            Some("pending")
        );
        let passed = pr(r#"[{"conclusion":"SUCCESS","status":"COMPLETED"}]"#);
        assert_eq!(
            passed
                .get("checks")
                .and_then(|c| c.get("state"))
                .and_then(Json::as_str),
            Some("passed")
        );
        assert_eq!(passed.get("number").and_then(Json::integer), Some(7));
        // 상태바 PR 칩: 열린 PR 만, 체크 개수 그대로.
        assert_eq!(
            open_pull(&failed),
            BranchPull::Open {
                number: 7,
                url: "u".into(),
                failing: 1,
                pending: 1,
                passing: 0,
            }
        );
        let closed = pr_summary(&args(
            r#"{"number":7,"state":"MERGED","url":"u","statusCheckRollup":[]}"#,
        ));
        assert_eq!(open_pull(&closed), BranchPull::None);
        // 포지 목록 줄(Gitea 정규화 상태 open, 체크 없음).
        assert_eq!(
            open_pull(&args(
                r#"{"number":3,"state":"open","url":"https://g/p/3","checks":null}"#
            )),
            BranchPull::Open {
                number: 3,
                url: "https://g/p/3".into(),
                failing: 0,
                pending: 0,
                passing: 0,
            }
        );
        // 커밋 상태(StatusContext)의 실패도 실패다(PR 목록과 같은 요약).
        let status = pr(r#"[{"conclusion":"SUCCESS","status":"COMPLETED"},{"state":"ERROR"}]"#);
        assert_eq!(
            status
                .get("checks")
                .and_then(|c| c.get("state"))
                .and_then(Json::as_str),
            Some("failed")
        );
    }
}
