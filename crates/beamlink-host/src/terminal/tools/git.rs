//! `terminal.git.*` 5개 — 읽기 전용 git 조회(Swift `TerminalHostTools` 의 read-only Git /
//! worktree tools·Git 이력 도구). git 은 [`GitRunner`] seam 뒤에서 실행한다 — 실구현
//! [`ProcessGitRunner`] 는 `/usr/bin/git` 을 5초 제한으로 띄우고, 시험은 가짜 실행기나 환경을
//! 격리한 실행기로 시험이 만든 임시 저장소만 본다.

use std::ffi::OsString;
use std::fs::File;
use std::os::unix::process::ExitStatusExt as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use beamlink_protocol::Json;

use super::{
    HostTools, MAX_GIT_CHANGES, MAX_GIT_OUTPUT_BYTES, int_field, number, object, string,
    string_value,
};
use crate::macos::{foundation, signals};
use crate::terminal::bridge::HostToolError;
use crate::terminal::paths::tool_error;
use crate::token::{SystemRandom, random_uuid};
use crate::trust::is_swift_whitespace;

/// Swift `runGit` 의 실행 파일.
pub const GIT_PATH: &str = "/usr/bin/git";
/// Swift `runGit` 의 시간 제한.
pub const GIT_TIMEOUT: Duration = Duration::from_secs(5);

/// git 한 번의 결과.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitOutput {
    /// Swift `Process.terminationStatus`(신호로 끝나면 신호 번호).
    pub status: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// git 을 실행하는 seam. 시간 초과는 `GIT_TIMEOUT` 도구 오류, 실행 실패는
/// [`HostToolError::Other`](`TOOL_ERROR`)로 돌려준다.
pub trait GitRunner: Send + Sync {
    fn run(&self, arguments: &[String]) -> Result<GitOutput, HostToolError>;
}

/// `/usr/bin/git` 실행기(Swift `runGit`): stdout·stderr 는 임시 파일로 받고(파이프가 차서 막히지
/// 않게), 시간 제한을 넘기면 SIGTERM 을 보내고 기다리지 않는다(끝나면 뒤에서 거둔다).
#[derive(Debug, Clone)]
pub struct ProcessGitRunner {
    pub program: PathBuf,
    pub timeout: Duration,
    /// 부모 환경 위에 덧씌울 값(`None` 이면 지운다). 실제 실행은 비어 있다 — 시험은 HOME·
    /// git 설정 경로를 임시 값으로 바꿔 사용자 설정에 영향받지 않게 한다.
    pub environment: Vec<(OsString, Option<OsString>)>,
    /// 출력 임시 파일을 둘 폴더(Swift `FileManager.default.temporaryDirectory`).
    pub scratch_directory: PathBuf,
}

impl ProcessGitRunner {
    /// 실제 실행 값.
    pub fn system() -> Self {
        Self {
            program: PathBuf::from(GIT_PATH),
            timeout: GIT_TIMEOUT,
            environment: Vec::new(),
            scratch_directory: std::env::temp_dir(),
        }
    }
}

struct ScratchFile(PathBuf);

impl Drop for ScratchFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn launch_error(error: std::io::Error) -> HostToolError {
    HostToolError::Other(error.to_string())
}

impl GitRunner for ProcessGitRunner {
    fn run(&self, arguments: &[String]) -> Result<GitOutput, HostToolError> {
        let token = random_uuid(&mut SystemRandom).to_string().to_uppercase();
        let stdout_path = ScratchFile(
            self.scratch_directory
                .join(format!("beamlink-git-{token}.stdout")),
        );
        let stderr_path = ScratchFile(
            self.scratch_directory
                .join(format!("beamlink-git-{token}.stderr")),
        );
        let stdout = File::create(&stdout_path.0).map_err(launch_error)?;
        let stderr = File::create(&stderr_path.0).map_err(launch_error)?;
        let mut command = Command::new(&self.program);
        command
            .args(arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(stderr));
        for (key, value) in &self.environment {
            match value {
                Some(value) => command.env(key, value),
                None => command.env_remove(key),
            };
        }
        let mut child = command.spawn().map_err(launch_error)?;
        let deadline = Instant::now() + self.timeout;
        let status = loop {
            if let Some(status) = child.try_wait().map_err(launch_error)? {
                break status;
            }
            if Instant::now() >= deadline {
                signals::terminate(&child);
                let _ = thread::Builder::new()
                    .name("beamlink-git-reap".into())
                    .spawn(move || {
                        let _ = child.wait();
                    });
                return Err(tool_error(
                    "GIT_TIMEOUT",
                    "git did not finish within 5 seconds",
                ));
            }
            thread::sleep(Duration::from_millis(5));
        };
        Ok(GitOutput {
            status: status.code().or_else(|| status.signal()).unwrap_or(-1),
            stdout: std::fs::read(&stdout_path.0).map_err(launch_error)?,
            stderr: std::fs::read(&stderr_path.0).map_err(launch_error)?,
        })
    }
}

/// Swift `runGit` 의 실행 뒤 규칙: stdout 상한(실패해도 먼저 본다), UTF-8 이 아니면 빈 문자열,
/// 실패 허용이 아니면 0 이 아닌 상태는 stderr 앞 512자로 `GIT_FAILED`.
fn run_git(
    tools: &HostTools,
    arguments: &[&str],
    allow_failure: bool,
) -> Result<(i32, String), HostToolError> {
    let arguments: Vec<String> = arguments.iter().map(|value| value.to_string()).collect();
    let output = tools.config.git.run(&arguments)?;
    if output.stdout.len() > MAX_GIT_OUTPUT_BYTES {
        return Err(tool_error(
            "GIT_OUTPUT_TOO_LARGE",
            "git output is too large",
        ));
    }
    let text = String::from_utf8(output.stdout).unwrap_or_default();
    let error = String::from_utf8(output.stderr).unwrap_or_default();
    if output.status != 0 && !allow_failure {
        return Err(tool_error(
            "GIT_FAILED",
            error
                .trim_matches(is_swift_whitespace)
                .chars()
                .take(512)
                .collect::<String>(),
        ));
    }
    Ok((output.status, text))
}

/// Swift `Collection.split(separator:maxSplits:omittingEmptySubsequences:)` — 빈 조각을 건너뛸
/// 때는 실제로 붙인 조각 수가 `max_splits` 에 닿으면 멈추고, 나머지(앞의 구분자 포함)를 통째로
/// 붙인다.
pub(crate) fn swift_split(
    text: &str,
    separator: char,
    max_splits: usize,
    omitting_empty: bool,
) -> Vec<&str> {
    let mut result = Vec::new();
    if max_splits == 0 || text.is_empty() {
        if !(text.is_empty() && omitting_empty) {
            result.push(text);
        }
        return result;
    }
    let mut start = 0;
    for (index, c) in text.char_indices() {
        if c != separator {
            continue;
        }
        let piece = &text[start..index];
        let appended = !(piece.is_empty() && omitting_empty);
        if appended {
            result.push(piece);
        }
        start = index + c.len_utf8();
        if appended && result.len() == max_splits {
            break;
        }
    }
    if start != text.len() || !omitting_empty {
        result.push(&text[start..]);
    }
    result
}

/// Swift `split(separator: "<문자열>")`(빈 조각 제외).
fn split_on_str<'a>(text: &'a str, separator: &str) -> Vec<&'a str> {
    text.split(separator)
        .filter(|piece| !piece.is_empty())
        .collect()
}

fn trimmed(text: &str) -> &str {
    text.trim_matches(is_swift_whitespace)
}

/// Swift `repositoryRoot(for:)`: `git -C <root>` 가 작업 트리 안이라고 답하면 루트 자체(상위
/// 저장소의 top-level 을 쓰지 않는다 — 루트 경계를 넘지 않게).
fn repository_root(tools: &HostTools, root: &str) -> Result<Option<String>, HostToolError> {
    let (status, output) = run_git(
        tools,
        &["-C", root, "rev-parse", "--is-inside-work-tree"],
        true,
    )?;
    Ok((status == 0 && trimmed(&output) == "true").then(|| root.to_string()))
}

/// Swift `gitPath(from:)`.
pub(crate) fn git_path(status_line: &str) -> String {
    if let Some(rest) = status_line
        .strip_prefix("? ")
        .or_else(|| status_line.strip_prefix("! "))
    {
        return rest.to_string();
    }
    swift_split(status_line, ' ', 8, true)
        .last()
        .map_or_else(|| status_line.to_string(), |last| last.to_string())
}

fn null_or_string(value: Option<String>) -> Json {
    value.map_or(Json::Null, Json::String)
}

pub(super) fn status(tools: &HostTools, root: &str) -> Result<Json, HostToolError> {
    let Some(repository) = repository_root(tools, root)? else {
        return Ok(object(vec![
            ("isRepository", Json::Bool(false)),
            ("root", string(root)),
        ]));
    };
    let (_, output) = run_git(
        tools,
        &["-C", &repository, "status", "--porcelain=v2", "--branch"],
        false,
    )?;
    let mut branch = None;
    let mut upstream = None;
    let mut ahead = 0i64;
    let mut behind = 0i64;
    let mut changes = Vec::new();
    for line in swift_split(&output, '\n', usize::MAX, true) {
        if let Some(head) = line.strip_prefix("# branch.head ") {
            branch = (head != "(detached)" && !head.is_empty()).then(|| head.to_string());
        } else if let Some(value) = line.strip_prefix("# branch.upstream ") {
            upstream = Some(value.to_string());
        } else if line.starts_with("# branch.ab ") {
            let parts = swift_split(line, ' ', usize::MAX, true);
            if parts.len() >= 4 {
                let count = |part: &str| {
                    part.chars()
                        .skip(1)
                        .collect::<String>()
                        .parse()
                        .unwrap_or(0)
                };
                ahead = count(parts[2]);
                behind = count(parts[3]);
            }
        } else if changes.len() < MAX_GIT_CHANGES {
            let kind = line.chars().next().map_or("?".to_string(), String::from);
            changes.push(object(vec![
                ("kind", string(kind)),
                ("path", string(git_path(line))),
            ]));
        }
    }
    let truncated = changes.len() >= MAX_GIT_CHANGES;
    Ok(object(vec![
        ("isRepository", Json::Bool(true)),
        ("root", string(repository)),
        ("branch", null_or_string(branch)),
        ("upstream", null_or_string(upstream)),
        ("ahead", number(ahead)),
        ("behind", number(behind)),
        ("changes", Json::Array(changes)),
        ("isTruncated", Json::Bool(truncated)),
    ]))
}

pub(super) fn worktrees(tools: &HostTools, root: &str) -> Result<Json, HostToolError> {
    let Some(repository) = repository_root(tools, root)? else {
        return Ok(object(vec![
            ("isRepository", Json::Bool(false)),
            ("root", string(root)),
            ("worktrees", Json::Array(Vec::new())),
        ]));
    };
    let (_, output) = run_git(
        tools,
        &["-C", &repository, "worktree", "list", "--porcelain"],
        false,
    )?;
    let mut worktrees = Vec::new();
    let mut current: Vec<(&str, Json)> = Vec::new();
    let mut finish = |current: &mut Vec<(&str, Json)>| {
        if !current.is_empty() {
            worktrees.push(object(std::mem::take(current)));
        }
    };
    let set =
        |current: &mut Vec<(&'static str, Json)>, key: &'static str, value: Json| match current
            .iter_mut()
            .find(|(k, _)| *k == key)
        {
            Some(slot) => slot.1 = value,
            None => current.push((key, value)),
        };
    for line in swift_split(&output, '\n', usize::MAX, false) {
        if line.is_empty() {
            finish(&mut current);
            continue;
        }
        if let Some(path) = line.strip_prefix("worktree ") {
            finish(&mut current);
            set(&mut current, "path", string(path));
        } else if let Some(head) = line.strip_prefix("HEAD ") {
            set(&mut current, "head", string(head));
        } else if line.starts_with("branch ") {
            // Swift: `dropFirst("branch refs/heads/".count)` — 접두가 무엇이든 18자를 버린다.
            let branch: String = line.chars().skip("branch refs/heads/".len()).collect();
            set(&mut current, "branch", string(branch));
        } else if line == "detached" {
            set(&mut current, "detached", Json::Bool(true));
        } else if line == "bare" {
            set(&mut current, "bare", Json::Bool(true));
        } else if line.starts_with("locked") {
            set(&mut current, "locked", Json::Bool(true));
        }
    }
    finish(&mut current);
    Ok(object(vec![
        ("isRepository", Json::Bool(true)),
        ("root", string(repository)),
        ("worktrees", Json::Array(worktrees)),
    ]))
}

/// Swift `resolvedRepo`: 루트 기준 상대 repo 경로(빈 값 = 루트). 절대 경로·`..`·루트 밖은 거절.
fn resolved_repo(fields: &[(String, Json)], root: &str) -> Result<String, HostToolError> {
    let raw = trimmed(string_value(fields, "repo").unwrap_or(""));
    if raw.starts_with('/') || raw.contains("..") {
        return Err(tool_error("INVALID_REQUEST", "invalid repo path"));
    }
    if raw.is_empty() {
        return Ok(root.to_string());
    }
    let candidate = foundation::appending_path_component(root, raw);
    let standardized = foundation::standardizing_path(&candidate);
    if standardized != root && !standardized.starts_with(&format!("{root}/")) {
        return Err(tool_error(
            "INVALID_REQUEST",
            "repo escapes the terminal root",
        ));
    }
    Ok(candidate)
}

pub(super) fn repos(tools: &HostTools, root: &str) -> Result<Json, HostToolError> {
    let Some(repository) = repository_root(tools, root)? else {
        return Ok(object(vec![
            ("isRepository", Json::Bool(false)),
            ("root", string(root)),
            ("repos", Json::Array(Vec::new())),
        ]));
    };
    let repo = |path: &str, name: String, main: bool| {
        object(vec![
            ("path", string(path)),
            ("name", string(name)),
            ("isMain", Json::Bool(main)),
        ])
    };
    let mut repos = vec![repo("", foundation::last_path_component(&repository), true)];
    // submodule status: "<sha> <path> (<describe>)" — 경로만 쓴다. 실패는 무시(Swift `try?`).
    if let Ok((_, output)) = run_git(tools, &["-C", &repository, "submodule", "status"], false)
        && !output.is_empty()
    {
        for line in swift_split(&output, '\n', usize::MAX, true) {
            let tokens = swift_split(line, ' ', usize::MAX, true);
            if tokens.len() < 2 || tokens[1].is_empty() {
                continue;
            }
            repos.push(repo(
                tokens[1],
                foundation::last_path_component(tokens[1]),
                false,
            ));
        }
    }
    Ok(object(vec![
        ("isRepository", Json::Bool(true)),
        ("root", string(repository)),
        ("repos", Json::Array(repos)),
    ]))
}

const LOG_FORMAT: &str = "--pretty=format:%H\u{1f}%h\u{1f}%an\u{1f}%aI\u{1f}%s\u{1f}%D\u{1e}";
const SHOW_FORMAT: &str = "--pretty=format:%H\u{1f}%h\u{1f}%an\u{1f}%aI\u{1f}%s";

fn commit_fields(parts: &[&str]) -> Vec<(&'static str, Json)> {
    vec![
        ("hash", string(parts[0])),
        ("short", string(parts[1])),
        ("author", string(parts[2])),
        ("date", string(parts[3])),
        ("subject", string(parts[4])),
    ]
}

pub(super) fn log(
    tools: &HostTools,
    fields: &[(String, Json)],
    root: &str,
) -> Result<Json, HostToolError> {
    let repo = resolved_repo(fields, root)?;
    let limit = int_field(fields, "limit").unwrap_or(50).clamp(1, 100);
    let skip = int_field(fields, "skip").unwrap_or(0).max(0);
    let skip_argument = format!("--skip={skip}");
    let count_argument = format!("--max-count={}", limit + 1);
    let (_, output) = run_git(
        tools,
        &[
            "-C",
            &repo,
            "log",
            &skip_argument,
            &count_argument,
            "--date=iso-strict",
            LOG_FORMAT,
        ],
        false,
    )?;
    let mut commits = Vec::new();
    for record in swift_split(&output, '\u{1e}', usize::MAX, true) {
        let parts = swift_split(record, '\u{1f}', usize::MAX, false);
        if parts.len() < 5 {
            continue;
        }
        let mut entry = commit_fields(&parts);
        entry.push(("refs", string(parts.get(5).copied().unwrap_or(""))));
        commits.push(object(entry));
    }
    let has_more = commits.len() as i64 > limit;
    if has_more {
        commits.truncate(limit as usize);
    }
    Ok(object(vec![
        ("root", string(repo)),
        ("commits", Json::Array(commits)),
        ("hasMore", Json::Bool(has_more)),
    ]))
}

pub(super) fn diff(
    tools: &HostTools,
    fields: &[(String, Json)],
    root: &str,
) -> Result<Json, HostToolError> {
    let repo = resolved_repo(fields, root)?;
    let commit = trimmed(string_value(fields, "commit").unwrap_or(""));
    if !commit.is_empty()
        && !(commit.chars().count() <= 64 && commit.chars().all(|c| c.is_ascii_hexdigit()))
    {
        return Err(tool_error("INVALID_REQUEST", "invalid commit id"));
    }
    let mut meta = None;
    let patch = if commit.is_empty() {
        // 작업 트리(스테이지+미스테이지)를 HEAD 와 비교한다. 커밋이 없는 빈 저장소면 빈 diff.
        let (status, output) = run_git(
            tools,
            &["-C", &repo, "diff", "HEAD", "--no-color", "--unified=3"],
            true,
        )?;
        if status == 0 { output } else { String::new() }
    } else {
        let (_, show) = run_git(
            tools,
            &[
                "-C",
                &repo,
                "show",
                "-s",
                "--date=iso-strict",
                SHOW_FORMAT,
                commit,
            ],
            false,
        )?;
        let parts = swift_split(&show, '\u{1f}', usize::MAX, false);
        if parts.len() >= 5 {
            meta = Some(object(commit_fields(&parts)));
        }
        run_git(
            tools,
            &[
                "-C",
                &repo,
                "show",
                "--format=",
                "--no-color",
                "--unified=3",
                commit,
            ],
            false,
        )?
        .1
    };
    let mut files = Vec::new();
    let mut used = 0usize;
    let mut truncated = false;
    for block in split_on_str(&patch, "diff --git ") {
        let text = format!("diff --git {block}");
        let status = if text.contains("\nnew file mode") {
            "A"
        } else if text.contains("\ndeleted file mode") {
            "D"
        } else if text.contains("\nrename from") || text.contains("\nrename to") {
            "R"
        } else {
            "M"
        };
        // 파일 경로는 `+++ b/<path>` 줄에서 얻는다(바이너리 등 없으면 헤더의 b/).
        let mut path = swift_split(&text, '\n', usize::MAX, true)
            .into_iter()
            .find_map(|line| line.strip_prefix("+++ b/"))
            .unwrap_or("")
            .to_string();
        if path.is_empty() {
            let head = swift_split(&text, '\n', 1, true)
                .first()
                .copied()
                .unwrap_or("");
            if let Some(index) = head.find(" b/") {
                path = head[index + " b/".len()..].to_string();
            }
        }
        let byte_count = text.len();
        if used + byte_count > MAX_GIT_OUTPUT_BYTES || files.len() >= 60 {
            truncated = true;
            break;
        }
        used += byte_count;
        files.push(object(vec![
            (
                "path",
                string(if path.is_empty() {
                    "(unknown)".to_string()
                } else {
                    path
                }),
            ),
            ("status", string(status)),
            ("patch", string(text)),
        ]));
    }
    if patch.len() > MAX_GIT_OUTPUT_BYTES {
        truncated = true;
    }
    let mut payload = vec![
        ("root", string(repo)),
        ("files", Json::Array(files)),
        ("isTruncated", Json::Bool(truncated)),
    ];
    if let Some(meta) = meta {
        payload.push(("commit", meta));
    }
    Ok(object(payload))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swift_split_matches_collection_split() {
        assert_eq!(
            swift_split("a  b c", ' ', usize::MAX, true),
            ["a", "b", "c"]
        );
        assert_eq!(swift_split("a  b", ' ', usize::MAX, false), ["a", "", "b"]);
        assert_eq!(swift_split("a b c d", ' ', 2, true), ["a", "b", "c d"]);
        // 빈 조각은 세지 않고, 남은 부분은 앞의 구분자를 지운 위치부터 통째로 붙는다.
        assert_eq!(swift_split("  a  b  c", ' ', 1, true), ["a", " b  c"]);
        assert_eq!(swift_split("", ' ', usize::MAX, true), Vec::<&str>::new());
        assert_eq!(swift_split("", '\n', usize::MAX, false), [""]);
        assert_eq!(swift_split("a\n", '\n', usize::MAX, false), ["a", ""]);
    }

    #[test]
    fn git_path_takes_the_ninth_field_or_untracked_suffix() {
        assert_eq!(git_path("? new file.txt"), "new file.txt");
        assert_eq!(
            git_path("1 .M N... 100644 100644 100644 abc def note.txt"),
            "note.txt"
        );
        assert_eq!(
            git_path("1 .M N... 100644 100644 100644 abc def has space.txt"),
            "has space.txt"
        );
        assert_eq!(git_path("u"), "u");
    }
}
