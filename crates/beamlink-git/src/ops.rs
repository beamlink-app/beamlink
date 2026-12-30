//! 저장소 작업.
//!
//! 현행 Swift `GitClient` 의 동작(인자·시간 제한)을 그대로 두고, 스펙이 더한 것(amend·undo·stash·로그·
//! 그래프·진행 중 작업·pull 모드·브랜치 삭제·force-with-lease)을 git 표준 동작으로 새로 설계했다.
//!
//! 입력 방어: 브랜치·태그 이름은 `-` 로 시작하면 거절하고 `check-ref-format` 을 통과해야 한다. 커밋은
//! 16진 해시만, stash 는 번호만 받는다. 파일 경로는 항상 `--` 뒤에 둔다.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use crate::log::{Commit, LOG_FORMAT, parse_log};
use crate::run::{DEFAULT_TIMEOUT, Git, GitError, Output, REMOTE_TIMEOUT};
use crate::status::{Status, parse_status};
use crate::worktree::{Folder, parse_worktrees, submodule_paths};

/// 커밋 메시지용 스테이지 diff 상한(글자 수, Swift `stagedDiff(maxBytes:)`).
pub const STAGED_DIFF_LIMIT: usize = 60_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Branch {
    pub name: String,
    pub is_remote: bool,
    pub is_current: bool,
    pub upstream: Option<String>,
}

impl Branch {
    pub fn id(&self) -> String {
        if self.is_remote {
            format!("remote/{}", self.name)
        } else {
            self.name.clone()
        }
    }
}

/// 멈춰 있는 여러 단계 작업(충돌 해결을 기다림).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Merge,
    Rebase,
    CherryPick,
    Revert,
}

impl Operation {
    fn verb(self) -> &'static str {
        match self {
            Operation::Merge => "merge",
            Operation::Rebase => "rebase",
            Operation::CherryPick => "cherry-pick",
            Operation::Revert => "revert",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullMode {
    /// 빨리 감기만(현행 기본).
    FfOnly,
    Merge,
    Rebase,
}

/// 충돌 파일에서 받을 쪽.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// 지금 체크아웃(HEAD) 쪽.
    Current,
    /// 들어오는 쪽.
    Incoming,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stash {
    /// `stash@{N}` 의 N.
    pub index: usize,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitDetail {
    pub commit: Commit,
    /// 제목 다음 본문(없으면 빈 문자열).
    pub body: String,
    /// 패치. 머지 커밋은 첫 부모와의 차이.
    pub patch: String,
}

fn rejected(message: impl Into<String>) -> GitError {
    GitError::Rejected(message.into())
}

fn check_hash(hash: &str) -> Result<(), GitError> {
    let ok = (4..=64).contains(&hash.len()) && hash.bytes().all(|b| b.is_ascii_hexdigit());
    ok.then_some(())
        .ok_or_else(|| rejected(format!("커밋 해시가 아니에요: {hash}")))
}

fn default_branch_cache() -> &'static Mutex<HashMap<PathBuf, String>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, String>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

impl Git {
    fn args_with<'a>(base: &[&'a str], paths: &'a [String]) -> Vec<&'a str> {
        let mut args = base.to_vec();
        args.push("--");
        args.extend(paths.iter().map(String::as_str));
        args
    }

    /// 이름이 브랜치로 쓸 수 있는지(`-` 로 시작하면 옵션으로 읽히므로 git 에 넘기지 않는다).
    pub fn check_branch_name(&self, name: &str) -> Result<(), GitError> {
        if name.is_empty() || name.starts_with('-') {
            return Err(rejected(format!("브랜치 이름으로 쓸 수 없어요: {name}")));
        }
        self.run(&["check-ref-format", "--branch", name])
            .map(|_| ())
            .map_err(|_| rejected(format!("브랜치 이름으로 쓸 수 없어요: {name}")))
    }

    fn has_head(&self) -> bool {
        self.run(&["rev-parse", "--verify", "--quiet", "HEAD"])
            .is_ok()
    }

    fn upstream(&self) -> Option<String> {
        self.run(&[
            "rev-parse",
            "--abbrev-ref",
            "--symbolic-full-name",
            "@{upstream}",
        ])
        .ok()
        .map(|o| o.text().trim().to_string())
        .filter(|u| !u.is_empty())
    }

    // MARK: 상태

    pub fn status(&self, include_ignored: bool) -> Result<Status, GitError> {
        let mut args = vec![
            "status",
            "--porcelain=v2",
            "-z",
            "--branch",
            "--untracked-files=all",
        ];
        if include_ignored {
            args.push("--ignored=matching");
        }
        Ok(parse_status(&self.run(&args)?.stdout))
    }

    /// 무시된 것을 뺀 바뀐 항목이 있는지(워크트리 삭제 전 확인).
    pub fn is_dirty(&self) -> Result<bool, GitError> {
        Ok(self.status(false)?.is_dirty())
    }

    /// 멈춰 있는 merge·rebase·cherry-pick·revert. 저장소의 git 폴더 표지 파일로 판단한다.
    pub fn operation(&self) -> Result<Option<Operation>, GitError> {
        let dir = PathBuf::from(
            self.run(&["rev-parse", "--absolute-git-dir"])?
                .text()
                .trim(),
        );
        Ok(
            if dir.join("rebase-merge").is_dir() || dir.join("rebase-apply").is_dir() {
                Some(Operation::Rebase)
            } else if dir.join("MERGE_HEAD").is_file() {
                Some(Operation::Merge)
            } else if dir.join("CHERRY_PICK_HEAD").is_file() {
                Some(Operation::CherryPick)
            } else if dir.join("REVERT_HEAD").is_file() {
                Some(Operation::Revert)
            } else {
                None
            },
        )
    }

    /// 충돌을 해결한 뒤 이어 간다(메시지 편집기는 열지 않는다 — `GIT_EDITOR=true`).
    pub fn continue_operation(&self, operation: Operation) -> Result<(), GitError> {
        self.run(&[operation.verb(), "--continue"]).map(|_| ())
    }

    pub fn abort_operation(&self, operation: Operation) -> Result<(), GitError> {
        self.run(&[operation.verb(), "--abort"]).map(|_| ())
    }

    /// 기본 브랜치: `origin/HEAD` 가 가리키는 것, 없으면 로컬 `main`·`master`, 그것도 없으면 지금 브랜치.
    /// 저장소마다 한 번 계산해 기억한다([`Git::forget_default_branch`] 로 지운다).
    pub fn default_branch(&self) -> String {
        let key = self.root().to_path_buf();
        if let Some(name) = default_branch_cache()
            .lock()
            .ok()
            .and_then(|c| c.get(&key).cloned())
        {
            return name;
        }
        let from_origin = self
            .run(&[
                "symbolic-ref",
                "--quiet",
                "--short",
                "refs/remotes/origin/HEAD",
            ])
            .ok()
            .map(|o| o.text().trim().to_string())
            .and_then(|r| r.strip_prefix("origin/").map(str::to_string))
            .filter(|n| !n.is_empty());
        let name = from_origin
            .or_else(|| {
                ["main", "master"].into_iter().find_map(|n| {
                    self.run(&[
                        "rev-parse",
                        "--verify",
                        "--quiet",
                        &format!("refs/heads/{n}"),
                    ])
                    .ok()
                    .map(|_| n.to_string())
                })
            })
            .or_else(|| {
                self.status(false)
                    .ok()
                    .and_then(|s| s.branch.head.filter(|h| h != "(detached)"))
            })
            .unwrap_or_else(|| "main".to_string());
        if let Ok(mut cache) = default_branch_cache().lock() {
            cache.insert(key, name.clone());
        }
        name
    }

    pub fn forget_default_branch(&self) {
        if let Ok(mut cache) = default_branch_cache().lock() {
            cache.remove(self.root());
        }
    }

    // MARK: diff·스테이지

    /// 파일 하나의 통합 diff. 추적 안 된 파일은 `/dev/null` 과 비교한다(`--no-index` 는 다르면 1 로
    /// 끝나는 게 정상이라 종료 코드를 보지 않는다).
    pub fn diff(&self, path: &str, staged: bool, untracked: bool) -> Result<String, GitError> {
        if untracked {
            let out = self.run_unchecked(
                &["diff", "--no-color", "--no-index", "--", "/dev/null", path],
                None,
                DEFAULT_TIMEOUT,
            )?;
            return Ok(out.text());
        }
        let mut args = vec!["diff", "--no-color", "--no-ext-diff"];
        if staged {
            args.push("--cached");
        }
        args.extend(["--", path]);
        Ok(self.run(&args)?.text())
    }

    pub fn stage(&self, paths: &[String]) -> Result<(), GitError> {
        if paths.is_empty() {
            return Ok(());
        }
        self.run(&Self::args_with(&["add"], paths)).map(|_| ())
    }

    pub fn stage_all(&self) -> Result<(), GitError> {
        self.run(&["add", "--all"]).map(|_| ())
    }

    /*
     * 스테이지 내리기
     *
     * 변경 전 정책 - 현행 앱은 `restore --staged` 만 썼다. 첫 커밋 전 저장소(HEAD 없음)에서는 이 명령이
     *   실패해 스테이지를 내릴 수 없었다.
     * 변경 후 정책 - `restore --staged` 가 실패하고 HEAD 가 없을 때만 `rm --cached -r --quiet` 로 인덱스에서
     *   뺀다(파일은 그대로). HEAD 가 있으면 실패를 그대로 돌려준다.
     * 변경 이유 - 오래된 git 을 위한 폴백. 다만 HEAD 가 있는 저장소에서 `rm --cached` 를 쓰면 \"삭제\"를
     *   스테이지하게 되므로 HEAD 없는 경우로 좁혔다.
     * 영향 범위 - 첫 커밋 전 저장소의 스테이지 내리기만 달라진다.
     */
    pub fn unstage(&self, paths: &[String]) -> Result<(), GitError> {
        if paths.is_empty() {
            return Ok(());
        }
        match self.run(&Self::args_with(&["restore", "--staged"], paths)) {
            Ok(_) => Ok(()),
            Err(err) if !self.has_head() => self
                .run(&Self::args_with(
                    &["rm", "--cached", "-r", "--quiet"],
                    paths,
                ))
                .map(|_| ())
                .map_err(|_| err),
            Err(err) => Err(err),
        }
    }

    /// 추적되는 파일의 작업 트리 변경을 버린다. 추적 안 된 새 파일은 호출자가 휴지통으로 보낸다
    /// (영구 삭제 금지).
    pub fn discard(&self, paths: &[String]) -> Result<(), GitError> {
        if paths.is_empty() {
            return Ok(());
        }
        self.run(&Self::args_with(&["restore", "--worktree"], paths))
            .map(|_| ())
    }

    /// hunk 하나짜리 패치를 인덱스에(stage), 인덱스에서 거꾸로(unstage), 작업 트리에서 거꾸로(버리기).
    pub fn apply(&self, patch: &str, cached: bool, reverse: bool) -> Result<(), GitError> {
        let mut args = vec!["apply", "--whitespace=nowarn"];
        if cached {
            args.push("--cached");
        }
        if reverse {
            args.push("--reverse");
        }
        args.push("-");
        self.run_with(&args, Some(patch.as_bytes()), DEFAULT_TIMEOUT)
            .map(|_| ())
    }

    /// 충돌 파일을 한쪽으로 정하고 스테이지한다.
    pub fn resolve_conflict(&self, path: &str, side: Side) -> Result<(), GitError> {
        let flag = match side {
            Side::Current => "--ours",
            Side::Incoming => "--theirs",
        };
        self.run(&["checkout", flag, "--", path])?;
        self.run(&["add", "--", path]).map(|_| ())
    }

    /// 저장소 꼭대기 `.gitignore` 에 `/<경로>` 줄을 더한다(이미 있으면 그대로). 폴더면 끝에 `/`.
    pub fn ignore_path(&self, path: &str) -> Result<(), GitError> {
        let trimmed = path.trim_matches('/');
        if trimmed.is_empty() || trimmed.split('/').any(|p| p == "..") {
            return Err(rejected(format!(
                "무시 목록에 넣을 수 없는 경로예요: {path}"
            )));
        }
        let mut line = format!("/{trimmed}");
        if self.root().join(trimmed).is_dir() {
            line.push('/');
        }
        let file = self.root().join(".gitignore");
        let current = std::fs::read_to_string(&file).unwrap_or_default();
        if current.lines().any(|l| l.trim() == line) {
            return Ok(());
        }
        let mut next = current;
        if !next.is_empty() && !next.ends_with('\n') {
            next.push('\n');
        }
        next.push_str(&line);
        next.push('\n');
        std::fs::write(&file, next).map_err(|e| rejected(format!("{}: {e}", file.display())))
    }

    // MARK: 커밋

    pub fn commit(&self, message: &str) -> Result<(), GitError> {
        self.run_with(
            &["commit", "--file", "-"],
            Some(message.as_bytes()),
            DEFAULT_TIMEOUT,
        )
        .map(|_| ())
    }

    /// 마지막 커밋을 고친다. 메시지가 없으면 그대로 둔다.
    pub fn amend(&self, message: Option<&str>) -> Result<(), GitError> {
        match message {
            Some(text) => self
                .run_with(
                    &["commit", "--amend", "--file", "-"],
                    Some(text.as_bytes()),
                    DEFAULT_TIMEOUT,
                )
                .map(|_| ()),
            None => self.run(&["commit", "--amend", "--no-edit"]).map(|_| ()),
        }
    }

    /// 마지막 커밋을 되돌린다(변경은 스테이지된 채 남는다). 첫 커밋이면 브랜치를 비운다.
    pub fn undo_last_commit(&self) -> Result<(), GitError> {
        if self
            .run(&["rev-parse", "--verify", "--quiet", "HEAD~1"])
            .is_ok()
        {
            self.run(&["reset", "--soft", "HEAD~1"]).map(|_| ())
        } else {
            self.run(&["update-ref", "-d", "HEAD"]).map(|_| ())
        }
    }

    /// 스테이지된 diff(커밋 메시지 작성용). 상한을 넘으면 잘라 표시를 붙인다.
    pub fn staged_diff(&self) -> Result<String, GitError> {
        let text = self
            .run(&["diff", "--cached", "--no-color", "--no-ext-diff"])?
            .text();
        Ok(match text.char_indices().nth(STAGED_DIFF_LIMIT) {
            Some((cut, _)) => format!("{}\n… (truncated)", &text[..cut]),
            None => text,
        })
    }

    // MARK: 원격

    /// upstream 이 없고 분리 HEAD 가 아니면 `origin` 에 같은 이름으로 올리며 upstream 을 정한다.
    pub fn push(&self, force_with_lease: bool) -> Result<(), GitError> {
        let status = self.status(false)?;
        let mut args = vec!["push".to_string()];
        if force_with_lease {
            args.push("--force-with-lease".into());
        }
        match (&status.branch.upstream, &status.branch.head) {
            (None, Some(head)) if !status.branch.is_detached() => {
                self.check_branch_name(head)?;
                args.extend(["--set-upstream".into(), "origin".into(), head.clone()]);
            }
            _ => {}
        }
        self.run_with(&args, None, REMOTE_TIMEOUT).map(|_| ())
    }

    pub fn fetch(&self) -> Result<(), GitError> {
        self.run_with(&["fetch", "--prune", "--quiet"], None, REMOTE_TIMEOUT)
            .map(|_| ())
    }

    pub fn pull(&self, mode: PullMode) -> Result<(), GitError> {
        let flag = match mode {
            PullMode::FfOnly => "--ff-only",
            PullMode::Merge => "--no-rebase",
            PullMode::Rebase => "--rebase",
        };
        self.run_with(&["pull", flag], None, REMOTE_TIMEOUT)
            .map(|_| ())
    }

    // MARK: 브랜치·태그

    pub fn branches(&self) -> Result<Vec<Branch>, GitError> {
        let text = self
            .run(&[
                "for-each-ref",
                "--format=%(refname)%09%(HEAD)%09%(upstream:short)",
                "refs/heads",
                "refs/remotes",
            ])?
            .text();
        Ok(text
            .split('\n')
            .filter_map(|line| {
                let fields: Vec<&str> = line.split('\t').collect();
                if fields.len() < 2 || fields[0].ends_with("/HEAD") {
                    return None;
                }
                let (name, is_remote) = if let Some(n) = fields[0].strip_prefix("refs/remotes/") {
                    (n, true)
                } else {
                    (fields[0].strip_prefix("refs/heads/")?, false)
                };
                Some(Branch {
                    name: name.to_string(),
                    is_remote,
                    is_current: fields[1] == "*",
                    upstream: fields
                        .get(2)
                        .filter(|u| !u.is_empty())
                        .map(|u| u.to_string()),
                })
            })
            .collect())
    }

    pub fn switch_branch(&self, name: &str) -> Result<(), GitError> {
        self.check_branch_name(name)?;
        self.run(&["switch", name]).map(|_| ())
    }

    pub fn create_branch(&self, name: &str, base: Option<&str>) -> Result<(), GitError> {
        self.check_branch_name(name)?;
        let mut args = vec!["switch", "-c", name];
        if let Some(base) = base {
            if base.starts_with('-') {
                return Err(rejected(format!("기준으로 쓸 수 없어요: {base}")));
            }
            args.push(base);
        }
        self.run(&args).map(|_| ())
    }

    /// 로컬 브랜치 삭제. `force` 면 머지 안 된 것도 지운다.
    pub fn delete_branch(&self, name: &str, force: bool) -> Result<(), GitError> {
        self.check_branch_name(name)?;
        self.run(&["branch", if force { "-D" } else { "-d" }, name])
            .map(|_| ())
    }

    /// 원격 브랜치 삭제(`origin/feature` → `git push origin --delete feature`).
    pub fn delete_remote_branch(&self, remote_branch: &str) -> Result<(), GitError> {
        let Some((remote, name)) = remote_branch.split_once('/') else {
            return Err(rejected(format!("원격 브랜치가 아니에요: {remote_branch}")));
        };
        if remote.is_empty() || remote.starts_with('-') {
            return Err(rejected(format!("원격 브랜치가 아니에요: {remote_branch}")));
        }
        self.check_branch_name(name)?;
        self.run_with(&["push", remote, "--delete", name], None, REMOTE_TIMEOUT)
            .map(|_| ())
    }

    /// 커밋 하나를 분리 HEAD 로 체크아웃.
    pub fn checkout_commit(&self, hash: &str) -> Result<(), GitError> {
        check_hash(hash)?;
        self.run(&["switch", "--detach", hash]).map(|_| ())
    }

    pub fn create_tag(&self, name: &str, hash: &str) -> Result<(), GitError> {
        check_hash(hash)?;
        let refname = format!("refs/tags/{name}");
        if name.is_empty()
            || name.starts_with('-')
            || self.run(&["check-ref-format", &refname]).is_err()
        {
            return Err(rejected(format!("태그 이름으로 쓸 수 없어요: {name}")));
        }
        self.run(&["tag", name, hash]).map(|_| ())
    }

    pub fn cherry_pick(&self, hash: &str) -> Result<(), GitError> {
        check_hash(hash)?;
        self.run(&["cherry-pick", hash]).map(|_| ())
    }

    pub fn revert(&self, hash: &str) -> Result<(), GitError> {
        check_hash(hash)?;
        self.run(&["revert", "--no-edit", hash]).map(|_| ())
    }

    // MARK: stash

    /// 추적 안 된 파일까지 넣는다.
    pub fn stash_push(&self, message: Option<&str>) -> Result<(), GitError> {
        let mut args = vec![
            "stash".to_string(),
            "push".into(),
            "--include-untracked".into(),
        ];
        if let Some(text) = message.filter(|m| !m.trim().is_empty()) {
            args.push(format!("--message={text}"));
        }
        self.run(&args).map(|_| ())
    }

    pub fn stashes(&self) -> Result<Vec<Stash>, GitError> {
        let text = self.run(&["stash", "list", "--format=%gd%x1f%s"])?.text();
        Ok(text
            .split('\n')
            .filter_map(|line| {
                let (reference, message) = line.split_once('\u{1f}')?;
                let index = reference
                    .strip_prefix("stash@{")?
                    .strip_suffix('}')?
                    .parse()
                    .ok()?;
                Some(Stash {
                    index,
                    message: message.to_string(),
                })
            })
            .collect())
    }

    fn stash_verb(&self, verb: &str, index: usize) -> Result<(), GitError> {
        self.run(&["stash", verb, &format!("stash@{{{index}}}")])
            .map(|_| ())
    }

    pub fn stash_apply(&self, index: usize) -> Result<(), GitError> {
        self.stash_verb("apply", index)
    }

    pub fn stash_pop(&self, index: usize) -> Result<(), GitError> {
        self.stash_verb("pop", index)
    }

    pub fn stash_drop(&self, index: usize) -> Result<(), GitError> {
        self.stash_verb("drop", index)
    }

    // MARK: 이력

    fn log_of(&self, limit: usize, range: &[&str]) -> Result<Vec<Commit>, GitError> {
        if !self.has_head() {
            return Ok(Vec::new());
        }
        let count = format!("--max-count={limit}");
        let mut args = vec!["log", "--topo-order", count.as_str(), LOG_FORMAT];
        args.extend_from_slice(range);
        Ok(parse_log(&self.run(&args)?.text()))
    }

    /// 지금 브랜치(또는 `all` 이면 모든 ref)의 최근 커밋, 자식이 먼저. 커밋이 없으면 빈 목록.
    pub fn log(&self, limit: usize, all: bool) -> Result<Vec<Commit>, GitError> {
        self.log_of(limit, if all { &["--all"] } else { &["HEAD"] })
    }

    /// 아직 올리지 않은 커밋(upstream 이 없으면 빈 목록).
    pub fn unpushed(&self, limit: usize) -> Result<Vec<Commit>, GitError> {
        match self.upstream() {
            Some(_) => self.log_of(limit, &["@{upstream}..HEAD"]),
            None => Ok(Vec::new()),
        }
    }

    /// 받아 왔지만 아직 합치지 않은 커밋(Incoming, upstream 이 없으면 빈 목록).
    pub fn incoming(&self, limit: usize) -> Result<Vec<Commit>, GitError> {
        match self.upstream() {
            Some(_) => self.log_of(limit, &["HEAD..@{upstream}"]),
            None => Ok(Vec::new()),
        }
    }

    /// 커밋 하나의 정보·본문·패치. 머지 커밋은 첫 부모와의 차이를 보인다.
    pub fn commit_detail(&self, hash: &str) -> Result<CommitDetail, GitError> {
        check_hash(hash)?;
        let commit = parse_log(
            &self
                .run(&["log", "--max-count=1", LOG_FORMAT, hash])?
                .text(),
        )
        .into_iter()
        .next()
        .ok_or_else(|| rejected(format!("커밋을 찾지 못했어요: {hash}")))?;
        let body = self
            .run(&["show", "--no-patch", "--format=%b", hash])?
            .text()
            .trim_end()
            .to_string();
        let patch = if commit.is_merge() {
            let first = format!("{hash}^1");
            self.run(&["diff", "--no-color", "--no-ext-diff", &first, hash])?
        } else {
            self.run(&["show", "--no-color", "--no-ext-diff", "--format=", hash])?
        }
        .text();
        Ok(CommitDetail {
            commit,
            body,
            patch,
        })
    }

    // MARK: 워크트리·서브모듈·파일 목록

    pub fn worktrees(&self) -> Result<Vec<Folder>, GitError> {
        Ok(parse_worktrees(
            &self.run(&["worktree", "list", "--porcelain"])?.text(),
        ))
    }

    /// 초기화된 직속 서브모듈의 경로(실패하면 빈 목록).
    pub fn submodules(&self) -> Vec<PathBuf> {
        self.run(&["submodule", "status"])
            .map(|o| submodule_paths(&o.text()))
            .unwrap_or_default()
            .into_iter()
            .map(|p| self.root().join(p))
            .collect()
    }

    /// `createBranch` 면 `-b <branch> <path> [base]`, 아니면 `<path> <branch>`(120초).
    pub fn add_worktree(
        &self,
        path: &Path,
        branch: &str,
        create_branch: bool,
        base: Option<&str>,
    ) -> Result<(), GitError> {
        self.check_branch_name(branch)?;
        let path = path_arg(path)?;
        let mut args = vec!["worktree", "add"];
        if create_branch {
            args.extend(["-b", branch, path]);
            if let Some(base) = base {
                if base.starts_with('-') {
                    return Err(rejected(format!("기준으로 쓸 수 없어요: {base}")));
                }
                args.push(base);
            }
        } else {
            args.extend([path, branch]);
        }
        self.run_with(&args, None, REMOTE_TIMEOUT).map(|_| ())
    }

    pub fn remove_worktree(&self, path: &Path, force: bool) -> Result<(), GitError> {
        let path = path_arg(path)?;
        let mut args = vec!["worktree", "remove"];
        if force {
            args.push("--force");
        }
        args.push(path);
        self.run_with(&args, None, REMOTE_TIMEOUT).map(|_| ())
    }

    /// 추적되거나 무시되지 않은 파일(빠른 열기용).
    pub fn list_files(&self) -> Result<Vec<String>, GitError> {
        let out: Output = self.run(&[
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
        ])?;
        Ok(out
            .stdout
            .split(|&b| b == 0)
            .filter(|p| !p.is_empty())
            .map(|p| String::from_utf8_lossy(p).into_owned())
            .collect())
    }
}

/// 워크트리 경로는 절대 경로만(옵션으로 읽히지 않게).
fn path_arg(path: &Path) -> Result<&str, GitError> {
    path.to_str()
        .filter(|p| path.is_absolute() && !p.is_empty())
        .ok_or_else(|| rejected(format!("절대 경로가 아니에요: {}", path.display())))
}
