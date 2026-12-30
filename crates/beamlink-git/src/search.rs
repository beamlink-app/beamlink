//! 프로젝트 검색.
//!
//! 내용 검색은 한 구현으로 모은다: ripgrep → (저장소면) `git grep` → 시스템 `grep` 순서로 폴백한다.
//! 현행 Swift `ProjectSearch` 의 rg·git grep 인자와 결과 모양(경로·줄·미리보기·일치 범위, 미리보기 300자,
//! 기본 상한 2000)을 따르고, 스펙의 grep 폴백·출력 상한·취소를 더했다.
//!
//! - 출력은 줄 단위로 읽는다. 상한에 닿거나 취소되면 자식을 끝내고 그때까지의 결과를 돌려준다
//!   (`truncated` 로 알린다). 일치 없음(종료 코드 1)과 실패(그 밖)를 구분한다.
//! - 일치 범위는 미리보기 안의 **UTF-8 바이트** 범위다(GPUI 강조가 바이트 범위를 쓴다).
//! - 빠른 열기 목록: 저장소면 `git ls-files --cached --others --exclude-standard -z`, 아니면 무거운 빌드 폴더를
//!   건너뛰며 걷는다(5만 개 상한) — 현행 Swift 와 같다. 퍼지 점수도 현행 `FuzzyMatcher` 와 같은 규칙.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use beamlink_protocol::Json;

use crate::run::{Git, git_path, locate, repository_root};

/// 미리보기 최대 글자 수(현행 `previewLimit`).
pub const PREVIEW_LIMIT: usize = 300;
/// 기본 결과 상한(현행 `maxResults`).
pub const DEFAULT_MAX_RESULTS: usize = 2000;
/// 검색 한 번의 시간 제한(현행 60초).
pub const SEARCH_TIMEOUT: Duration = Duration::from_secs(60);
/// 걷기로 모으는 파일 수 상한(현행 50,000).
pub const WALK_LIMIT: usize = 50_000;
/// 저장소가 아닐 때 건너뛰는 폴더(현행 목록).
pub const SKIPPED_FOLDERS: &[&str] = &[
    ".git",
    "node_modules",
    ".build",
    "build",
    "dist",
    "target",
    "Pods",
    "DerivedData",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub regex: bool,
    pub max_results: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            case_sensitive: false,
            whole_word: false,
            regex: false,
            max_results: DEFAULT_MAX_RESULTS,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    /// 찾은 폴더 기준 상대 경로.
    pub path: String,
    /// 1부터.
    pub line: u64,
    /// 줄 내용(끝 개행 뺌, 300자에서 자름).
    pub preview: String,
    /// `preview` 안 일치 범위(UTF-8 바이트, 끝 제외).
    pub ranges: Vec<(usize, usize)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Engine {
    Ripgrep,
    GitGrep,
    Grep,
}

impl Engine {
    pub fn name(self) -> &'static str {
        match self {
            Engine::Ripgrep => "rg",
            Engine::GitGrep => "git grep",
            Engine::Grep => "grep",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub engine: Engine,
    pub matches: Vec<Match>,
    /// 상한에 닿아 더 있을 수 있다.
    pub truncated: bool,
    /// 취소돼 중간에 멈췄다.
    pub cancelled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchError {
    LaunchFailed(String),
    TimedOut(&'static str),
    Failed {
        engine: &'static str,
        status: i32,
        stderr: String,
    },
}

impl std::fmt::Display for SearchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SearchError::LaunchFailed(message) => f.write_str(message),
            SearchError::TimedOut(engine) => write!(f, "{engine} 시간 초과"),
            SearchError::Failed { engine, stderr, .. } => {
                if stderr.is_empty() {
                    write!(f, "{engine} 실패")
                } else {
                    f.write_str(stderr)
                }
            }
        }
    }
}

impl std::error::Error for SearchError {}

/// 검색 취소 손잡이(복제해 다른 스레드에서 `cancel`).
#[derive(Debug, Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// 쓸 엔진과 실행 파일(설치·저장소 여부로 고른다 — 순수하게 시험할 수 있게 입력을 받는다).
pub fn choose(
    rg: Option<PathBuf>,
    is_repository: bool,
    git: &Path,
    grep: &Path,
) -> (Engine, PathBuf) {
    if let Some(rg) = rg {
        (Engine::Ripgrep, rg)
    } else if is_repository {
        (Engine::GitGrep, git.to_path_buf())
    } else {
        (Engine::Grep, grep.to_path_buf())
    }
}

/// 엔진별 인자(쿼리는 항상 옵션으로 읽히지 않는 자리에 둔다).
pub fn arguments(engine: Engine, query: &str, options: &Options) -> Vec<String> {
    let mut args: Vec<String> = Vec::new();
    let push =
        |args: &mut Vec<String>, items: &[&str]| args.extend(items.iter().map(|s| s.to_string()));
    match engine {
        Engine::Ripgrep => {
            push(
                &mut args,
                &[
                    "--json",
                    "--line-number",
                    "--max-columns",
                    "1000",
                    "--max-filesize",
                    "4M",
                ],
            );
            push(
                &mut args,
                &[if options.case_sensitive {
                    "--case-sensitive"
                } else {
                    "--ignore-case"
                }],
            );
            if options.whole_word {
                push(&mut args, &["--word-regexp"]);
            }
            if !options.regex {
                push(&mut args, &["--fixed-strings"]);
            }
            push(&mut args, &["--", query, "."]);
        }
        Engine::GitGrep => {
            push(
                &mut args,
                &["grep", "-n", "-z", "-I", "--untracked", "--no-color"],
            );
            if !options.case_sensitive {
                push(&mut args, &["-i"]);
            }
            if options.whole_word {
                push(&mut args, &["-w"]);
            }
            push(
                &mut args,
                &[if options.regex { "-E" } else { "-F" }, "-e", query],
            );
        }
        Engine::Grep => {
            push(&mut args, &["-r", "-n", "-I", "--null"]);
            for folder in SKIPPED_FOLDERS {
                args.push(format!("--exclude-dir={folder}"));
            }
            if !options.case_sensitive {
                push(&mut args, &["-i"]);
            }
            if options.whole_word {
                push(&mut args, &["-w"]);
            }
            push(
                &mut args,
                &[if options.regex { "-E" } else { "-F" }, "-e", query, "."],
            );
        }
    }
    args
}

/// 글자 경계에서 자른 미리보기와 그 길이(바이트).
fn clip(text: &str) -> &str {
    match text.char_indices().nth(PREVIEW_LIMIT) {
        Some((end, _)) => &text[..end],
        None => text,
    }
}

fn strip_dot(path: &str) -> &str {
    path.strip_prefix("./").unwrap_or(path)
}

/// rg `--json` 한 줄 → 일치 하나(일치 줄이 아니면 None).
pub fn parse_ripgrep_line(line: &[u8]) -> Option<Match> {
    let value = beamlink_protocol::parse_json(line).ok()?;
    if value.get("type").and_then(Json::as_str) != Some("match") {
        return None;
    }
    let data = value.get("data")?;
    let path = data.get("path")?.get("text").and_then(Json::as_str)?;
    let number = u64::try_from(data.get("line_number")?.integer()?).ok()?;
    let text = data.get("lines")?.get("text").and_then(Json::as_str)?;
    let trimmed = text.strip_suffix('\n').unwrap_or(text);
    let trimmed = trimmed.strip_suffix('\r').unwrap_or(trimmed);
    let preview = clip(trimmed);
    let mut ranges = Vec::new();
    if let Some(Json::Array(subs)) = data.get("submatches") {
        for sub in subs {
            // rg 오프셋은 줄 안 UTF-8 바이트 — 미리보기 안에 들고 글자 경계인 것만.
            let (Some(start), Some(end)) = (
                sub.get("start").and_then(Json::integer),
                sub.get("end").and_then(Json::integer),
            ) else {
                continue;
            };
            let (Ok(start), Ok(end)) = (usize::try_from(start), usize::try_from(end)) else {
                continue;
            };
            if start <= end
                && end <= preview.len()
                && preview.is_char_boundary(start)
                && preview.is_char_boundary(end)
            {
                ranges.push((start, end));
            }
        }
    }
    Some(Match {
        path: strip_dot(path).to_string(),
        line: number,
        preview: preview.to_string(),
        ranges,
    })
}

/// 고정 문자열 쿼리의 일치 범위(대소문자 무시면 글자별로 소문자 비교). 정규식이면 범위를 내지 않는다(현행).
pub fn literal_ranges(preview: &str, query: &str, case_sensitive: bool) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    if query.is_empty() {
        return ranges;
    }
    let fold = |c: char| -> char {
        if case_sensitive {
            c
        } else {
            c.to_lowercase().next().unwrap_or(c)
        }
    };
    let needle: Vec<char> = query.chars().map(fold).collect();
    let hay: Vec<(usize, char)> = preview.char_indices().map(|(i, c)| (i, fold(c))).collect();
    let mut i = 0;
    while i + needle.len() <= hay.len() {
        if hay[i..i + needle.len()]
            .iter()
            .zip(&needle)
            .all(|((_, a), b)| a == b)
        {
            let start = hay[i].0;
            let end = hay
                .get(i + needle.len())
                .map_or(preview.len(), |(offset, _)| *offset);
            ranges.push((start, end));
            i += needle.len();
        } else {
            i += 1;
        }
    }
    ranges
}

/// `git grep -z`(`경로\0줄\0내용`) 또는 `grep --null`(`경로\0줄:내용`) 한 줄.
pub fn parse_null_line(line: &[u8], query: &str, options: &Options) -> Option<Match> {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    let nul = line.iter().position(|b| *b == 0)?;
    let path = String::from_utf8_lossy(&line[..nul]).into_owned();
    let rest = &line[nul + 1..];
    let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 || digits >= rest.len() || !matches!(rest[digits], b':' | 0) {
        return None;
    }
    let number = std::str::from_utf8(&rest[..digits]).ok()?.parse().ok()?;
    let text = String::from_utf8_lossy(&rest[digits + 1..]);
    let text = text.strip_suffix('\r').unwrap_or(&text);
    let preview = clip(text).to_string();
    let ranges = if options.regex {
        Vec::new()
    } else {
        literal_ranges(&preview, query, options.case_sensitive)
    };
    Some(Match {
        path: strip_dot(&path).to_string(),
        line: number,
        preview,
        ranges,
    })
}

/*
 * 실행 파일 하나로 검색(엔진은 이미 골랐다). 시험이 가짜 실행 파일로 부른다.
 *
 * 변경 전 정책 - 시간 제한(60초)에 닿으면 그때까지 읽은 일치를 버리고 늘 시간 초과 오류를 냈다.
 * 변경 후 정책 - 시간 제한에 닿았을 때 일치가 하나라도 있으면 그 결과를 `truncated`(더 있을 수 있음)로 돌려주고,
 *   하나도 없을 때만 시간 초과 오류다. 상한·취소·종료 코드 규칙은 그대로다.
 * 변경 이유 - 아주 큰 폴더에서 오래 걸린 검색의 앞부분 결과가 보이지 않았다.
 * 영향 범위 - ⌘⇧F 검색 화면(결과 + "N개 이상" 표시). 일치 없는 시간 초과는 전과 같이 오류.
 */
pub fn search_with(
    engine: Engine,
    executable: &Path,
    root: &Path,
    query: &str,
    options: &Options,
    cancel: &Cancel,
    timeout: Duration,
) -> Result<Found, SearchError> {
    let mut found = Found {
        engine,
        matches: Vec::new(),
        truncated: false,
        cancelled: false,
    };
    if query.is_empty() {
        return Ok(found);
    }
    let limit = options.max_results.max(1);
    let mut child = Command::new(executable)
        .args(arguments(engine, query, options))
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| SearchError::LaunchFailed(format!("{}: {e}", executable.display())))?;
    let mut stderr_pipe = child.stderr.take();
    let stderr_reader = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(pipe) = stderr_pipe.as_mut() {
            let _ = pipe.take(64 * 1024).read_to_string(&mut text);
        }
        text
    });
    // 줄은 별도 스레드가 읽어 보내고, 이쪽은 시간·취소를 보며 받는다.
    let stdout = child.stdout.take();
    let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(256);
    let reader = std::thread::spawn(move || {
        let Some(stdout) = stdout else { return };
        let mut reader = BufReader::new(stdout);
        loop {
            let mut line = Vec::new();
            match reader.read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            }
        }
    });
    let deadline = Instant::now() + timeout;
    let mut stopped_early = false;
    let mut timed_out = false;
    loop {
        if cancel.is_cancelled() {
            found.cancelled = true;
            stopped_early = true;
            break;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            timed_out = true;
            stopped_early = true;
            break;
        }
        match rx.recv_timeout(left.min(Duration::from_millis(50))) {
            Ok(line) => {
                let parsed = match engine {
                    Engine::Ripgrep => parse_ripgrep_line(&line),
                    Engine::GitGrep | Engine::Grep => parse_null_line(&line, query, options),
                };
                if let Some(item) = parsed {
                    if found.matches.len() >= limit {
                        found.truncated = true;
                        stopped_early = true;
                        break;
                    }
                    found.matches.push(item);
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    if stopped_early {
        let _ = child.kill();
    }
    drop(rx);
    let status = child.wait().ok();
    let _ = reader.join();
    let stderr = stderr_reader.join().unwrap_or_default();
    // 시간이 다 됐어도 그때까지 찾은 것이 있으면 결과로 준다(더 있을 수 있음 = truncated). 하나도 없으면 시간 초과.
    if timed_out && found.matches.is_empty() {
        return Err(SearchError::TimedOut(engine.name()));
    }
    if timed_out {
        found.truncated = true;
    }
    if stopped_early {
        return Ok(found);
    }
    use std::os::unix::process::ExitStatusExt;
    let code = status
        .map(|s| s.code().or(s.signal()).unwrap_or(-1))
        .unwrap_or(-1);
    // 0 = 찾음, 1 = 없음. 그 밖이라도 결과가 있으면(읽기 권한 없는 파일 등) 결과를 쓴다.
    if code == 0 || code == 1 || !found.matches.is_empty() {
        Ok(found)
    } else {
        Err(SearchError::Failed {
            engine: engine.name(),
            status: code,
            stderr: stderr.trim().to_string(),
        })
    }
}

/// 폴더 하나에서 내용 검색(엔진 자동 선택).
pub fn search(
    root: &Path,
    query: &str,
    options: &Options,
    cancel: &Cancel,
) -> Result<Found, SearchError> {
    search_from(
        locate("rg"),
        git_path(),
        Path::new("/usr/bin/grep"),
        root,
        query,
        options,
        cancel,
        SEARCH_TIMEOUT,
    )
}

/*
 * 엔진 고르기와 폴백
 *
 * 변경 전 정책 - rg 가 설치돼 있으면(찾아지면) rg 만 실행했다. rg 를 띄우지 못해도 그 오류로 끝났다.
 * 변경 후 정책 - rg 를 띄우지 못한 경우(실행 파일 오류)에만 rg 없이 고른 엔진(저장소면 git grep, 아니면 grep)으로
 *   한 번 더 한다. rg 가 돌다가 시간 초과·실패하거나 취소된 결과는 그대로 돌려준다(다른 엔진을 띄우지 않는다).
 * 변경 이유 - 깨진 rg(지워진 링크·권한 없음) 때문에 검색이 아예 안 되던 것을 막는다.
 * 영향 범위 - ⌘⇧F 검색. rg 가 정상이면 전과 같다.
 */
#[allow(clippy::too_many_arguments)]
pub fn search_from(
    rg: Option<PathBuf>,
    git: &Path,
    grep: &Path,
    root: &Path,
    query: &str,
    options: &Options,
    cancel: &Cancel,
    timeout: Duration,
) -> Result<Found, SearchError> {
    let repository = repository_root(root).is_some();
    let (engine, executable) = choose(rg, repository, git, grep);
    let result = search_with(engine, &executable, root, query, options, cancel, timeout);
    match result {
        Err(SearchError::LaunchFailed(_)) if engine == Engine::Ripgrep => {
            let (engine, executable) = choose(None, repository, git, grep);
            search_with(engine, &executable, root, query, options, cancel, timeout)
        }
        other => other,
    }
}

/// 빠른 열기 후보(상대 경로). 저장소면 git 목록, 아니면 걷기.
pub fn list_files(root: &Path) -> Vec<String> {
    if repository_root(root).is_some()
        && let Ok(output) = Git::new(root).run(&[
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
        ])
    {
        let files: Vec<String> = output
            .stdout
            .split(|b| *b == 0)
            .filter(|part| !part.is_empty())
            .map(|part| String::from_utf8_lossy(part).into_owned())
            .collect();
        if !files.is_empty() {
            return files;
        }
    }
    walk(root, WALK_LIMIT)
}

/// 무거운 폴더를 건너뛰며 파일을 모은다(심볼릭 링크 폴더는 따라가지 않는다).
pub fn walk(root: &Path, limit: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let name = entry.file_name();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if !SKIPPED_FOLDERS.contains(&name.to_string_lossy().as_ref()) {
                    stack.push(entry.path());
                }
            } else if let Ok(rel) = entry.path().strip_prefix(root) {
                out.push(rel.to_string_lossy().into_owned());
                if out.len() >= limit {
                    return out;
                }
            }
        }
    }
    out
}

/*
 * 퍼지 점수
 *
 * 변경 전 정책 - 현행 `FuzzyMatcher.score` 그대로: 경로 맨 앞부터 탐욕으로 부분열을 맞춘다. 붙어 있으면 +8, 파일 이름
 *   안 +3, 단어 시작 +5, 긴 경로는 감점. 폴더 이름의 글자에 먼저 걸리면 이름 안 점수를 못 받아, `be` 로
 *   `c/alphabet.txt` 가 `b/beta.js` 보다 앞섰다.
 * 변경 후 정책 - 같은 규칙으로 경로 전체에서 맞춘 점수와 파일 이름 안에서만 맞춘 점수 중 큰 쪽을 쓴다. 이름에서 다
 *   맞지 않으면 전과 같다.
 * 변경 이유 - 워크스페이스 ⌘P 는 파일 이름 일치를 먼저 보인다. 페이지 시험이 이 순위 결함을 드러냈다.
 * 영향 범위 - ⌘P·파일 고르기 순위(`fuzzy_rank`). 일치 여부(어떤 파일이 나오는지)는 그대로다.
 */
pub fn fuzzy_score(query: &str, candidate: &str) -> Option<i64> {
    let needle: Vec<char> = query.to_lowercase().chars().collect();
    if needle.is_empty() {
        return Some(0);
    }
    let hay: Vec<char> = candidate.to_lowercase().chars().collect();
    let name_len = candidate
        .rsplit('/')
        .next()
        .unwrap_or(candidate)
        .chars()
        .count();
    let name_offset = hay.len().saturating_sub(name_len);
    let whole = greedy_score(&needle, &hay, name_offset, 0)?;
    let in_name = greedy_score(&needle, &hay, name_offset, name_offset).unwrap_or(i64::MIN);
    Some(whole.max(in_name) - (candidate.chars().count() / 20) as i64)
}

/// `start` 부터 왼쪽 탐욕으로 부분열을 맞춘 점수(길이 감점 전). 다 못 맞추면 None.
fn greedy_score(needle: &[char], hay: &[char], name_offset: usize, start: usize) -> Option<i64> {
    let mut score: i64 = 0;
    let mut position = start;
    let mut previous: Option<usize> = None;
    for &ch in needle {
        let found = position + hay.get(position..)?.iter().position(|c| *c == ch)?;
        score += if previous.is_some_and(|p| p + 1 == found) {
            8
        } else {
            1
        };
        if found >= name_offset {
            score += 3;
        }
        if found == name_offset || (found > 0 && "/_-. ".contains(hay[found - 1])) {
            score += 5;
        }
        previous = Some(found);
        position = found + 1;
    }
    Some(score)
}

/// 점수 높은 순(같으면 짧은 경로 먼저), 최대 `limit` 개. 쿼리가 비면 앞에서 `limit` 개.
pub fn fuzzy_rank(query: &str, candidates: &[String], limit: usize) -> Vec<String> {
    if query.is_empty() {
        return candidates.iter().take(limit).cloned().collect();
    }
    let mut scored: Vec<(&String, i64)> = candidates
        .iter()
        .filter_map(|c| fuzzy_score(query, c).map(|s| (c, s)))
        .collect();
    scored.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.len().cmp(&b.0.len())));
    scored
        .into_iter()
        .take(limit)
        .map(|(c, _)| c.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_falls_back_in_order() {
        let git = Path::new("/usr/bin/git");
        let grep = Path::new("/usr/bin/grep");
        assert_eq!(
            choose(Some("/x/rg".into()), false, git, grep).0,
            Engine::Ripgrep
        );
        assert_eq!(choose(None, true, git, grep).0, Engine::GitGrep);
        assert_eq!(choose(None, false, git, grep).0, Engine::Grep);
    }

    #[test]
    fn arguments_keep_the_query_out_of_option_position() {
        let options = Options {
            whole_word: true,
            ..Options::default()
        };
        let rg = arguments(Engine::Ripgrep, "-rf", &options);
        let dash = rg.iter().position(|a| a == "--").unwrap();
        assert_eq!(rg[dash + 1], "-rf");
        assert!(rg.contains(&"--ignore-case".into()) && rg.contains(&"--fixed-strings".into()));
        assert!(rg.contains(&"--word-regexp".into()));
        let gg = arguments(
            Engine::GitGrep,
            "-rf",
            &Options {
                regex: true,
                case_sensitive: true,
                ..Options::default()
            },
        );
        let e = gg.iter().position(|a| a == "-e").unwrap();
        assert_eq!((gg[e - 1].as_str(), gg[e + 1].as_str()), ("-E", "-rf"));
        assert!(!gg.contains(&"-i".into()));
        let grep = arguments(Engine::Grep, "q", &Options::default());
        assert!(
            grep.contains(&"--exclude-dir=node_modules".into()) && grep.contains(&"--null".into())
        );
    }

    #[test]
    fn ripgrep_lines_give_byte_ranges_inside_the_preview() {
        let line = br#"{"type":"match","data":{"path":{"text":"./src/a.rs"},"lines":{"text":"let \ud55c = alpha;\n"},"line_number":3,"absolute_offset":0,"submatches":[{"match":{"text":"alpha"},"start":10,"end":15}]}}"#;
        let m = parse_ripgrep_line(line).unwrap();
        assert_eq!((m.path.as_str(), m.line), ("src/a.rs", 3));
        assert_eq!(m.preview, "let \u{d55c} = alpha;");
        assert_eq!(m.ranges, vec![(10, 15)]);
        assert_eq!(&m.preview[10..15], "alpha");
        assert!(parse_ripgrep_line(br#"{"type":"begin","data":{}}"#).is_none());
    }

    #[test]
    fn long_lines_are_clipped_on_a_char_boundary() {
        let text = "\u{d55c}".repeat(PREVIEW_LIMIT + 50);
        assert_eq!(clip(&text).chars().count(), PREVIEW_LIMIT);
    }

    #[test]
    fn null_separated_lines_from_git_grep_and_grep() {
        let options = Options::default();
        let gg = parse_null_line(b"a b.txt\x001\x00Alpha one alpha\n", "alpha", &options).unwrap();
        assert_eq!((gg.path.as_str(), gg.line), ("a b.txt", 1));
        assert_eq!(gg.ranges, vec![(0, 5), (10, 15)]);
        let grep = parse_null_line(b"./d/c.txt\x0012:x:alpha\n", "alpha", &options).unwrap();
        assert_eq!(
            (grep.path.as_str(), grep.line, grep.preview.as_str()),
            ("d/c.txt", 12, "x:alpha")
        );
        assert!(parse_null_line(b"no separator here\n", "a", &options).is_none());
        let regex = Options {
            regex: true,
            ..Options::default()
        };
        assert!(
            parse_null_line(b"f\x001\x00alpha\n", "al.*", &regex)
                .unwrap()
                .ranges
                .is_empty()
        );
    }

    #[test]
    fn literal_ranges_fold_case_per_char() {
        assert_eq!(
            literal_ranges("\u{d55c}ABC abc", "abc", false),
            vec![(3, 6), (7, 10)]
        );
        assert_eq!(literal_ranges("ABC abc", "abc", true), vec![(4, 7)]);
        assert!(literal_ranges("abc", "", false).is_empty());
    }

    #[test]
    fn fuzzy_prefers_compact_name_hits() {
        let files: Vec<String> = [
            "src/view.rs",
            "docs/overview/very/long/path/v_i_e_w.md",
            "src/workspace/view.rs",
            "README.md",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let ranked = fuzzy_rank("view", &files, 10);
        assert_eq!(ranked[0], "src/view.rs");
        assert!(!ranked.contains(&"README.md".to_string()));
        assert_eq!(fuzzy_rank("", &files, 2).len(), 2);
        assert!(fuzzy_score("zz", "abc").is_none());
    }

    /// Swift `testFuzzyRankingPrefersFileNameHits` 사례 그대로: 약어 `wsstore` 는 파일 이름에 모여
    /// 맞는 `WorkspaceStore.swift` 가 경로 곳곳에 흩어져 맞는 후보보다 앞서고, 맞지 않는 `README.md` 는
    /// 빠진다. 나오는 파일 집합도 Swift 와 같다(순위 규칙은 바꿨지만 일치 여부는 그대로).
    #[test]
    fn fuzzy_abbreviation_ranks_the_file_name_hit_first_like_swift() {
        let files: Vec<String> = [
            "Sources/BeamLinkApp/Workspace/WorkspaceStore.swift",
            "Sources/Some/Wide/Settings/Store/things.swift",
            "README.md",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let ranked = fuzzy_rank("wsstore", &files, 10);
        assert_eq!(
            ranked,
            [
                "Sources/BeamLinkApp/Workspace/WorkspaceStore.swift",
                "Sources/Some/Wide/Settings/Store/things.swift",
            ]
        );
    }
}
