//! 포지(GitHub `gh` · Gitea/Forgejo `tea`) 백엔드.
//!
//! 감지: `origin` 주소의 호스트가 github.com 이면 `gh`, 그 밖이면 `tea` + `tea login list` 에서 호스트가 맞는
//! 로그인. 두 CLI 모두 PATH(+보조 경로)에서 찾는다. 출력은 우리 모양 하나로 정규화한다(페이지는 백엔드를
//! 몰라도 된다).
//!
//! 인자·JSON 근거(이번 세션 확인): `gh 2.91` 도움말과 `--json` 필드 목록, tea 저장소의 명령 정의
//! (`cmd/pulls/*`, `cmd/flags/*`, `cmd/detail_json.go`, `modules/print/pull.go`·`table.go`).
//! tea 목록 JSON 은 요청한 필드 이름이 키이고 값은 문자열이다. tea 상세는 `index·title·state·user·body·url·
//! base·head·mergeable·hasMerged·reviews·comments`. 로그인 목록은 Go 필드 이름(`Name`·`URL`)이 키다 —
//! **토큰도 섞여 나오므로 이름·URL 만 읽고 나머지는 버린다**(로그·응답에 남기지 않는다).
//!
//! Runs 는 GitHub 만(스펙 문구 "Runs(GitHub)"). tea 에는 실행 목록은 있으나 re-run·취소 명령이 없다.
//! 초안 전환(ready)·브랜치 업데이트도 gh 만 있다 — tea 에서는 [`ForgeError::Unsupported`].
//!
//! 모든 호출은 막는다(blocking) — 호스트가 백그라운드에서 부른다. 읽기 30초, 쓰기 120초.

use std::path::{Path, PathBuf};
use std::time::Duration;

use beamlink_protocol::Json;

use crate::run::{Git, locate, run_process};

const READ_TIMEOUT: Duration = Duration::from_secs(30);
const WRITE_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_ITEMS: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForgeError {
    /// origin 이 없거나 주소를 읽을 수 없다.
    NoRemote,
    /// 필요한 CLI(gh·tea)가 설치돼 있지 않다.
    NoCli(&'static str),
    /// tea 에 그 호스트의 로그인이 없다.
    NoLogin(String),
    /// 이 백엔드에는 없는 기능.
    Unsupported(&'static str),
    /// 인자가 잘못됐다.
    BadArgs(String),
    /// CLI 가 0 이 아닌 코드로 끝났다.
    Failed {
        command: String,
        status: i32,
        stderr: String,
    },
    TimedOut(String),
    /// 출력이 JSON 이 아니거나 예상한 모양이 아니다.
    BadOutput(String),
}

impl ForgeError {
    /// 브리지 오류 코드.
    pub fn code(&self) -> &'static str {
        match self {
            ForgeError::NoRemote => "no-remote",
            ForgeError::NoCli(_) => "no-cli",
            ForgeError::NoLogin(_) => "no-login",
            ForgeError::Unsupported(_) => "unsupported",
            ForgeError::BadArgs(_) => "bad-args",
            ForgeError::Failed { .. } => "forge-failed",
            ForgeError::TimedOut(_) => "timed-out",
            ForgeError::BadOutput(_) => "bad-output",
        }
    }
}

impl std::fmt::Display for ForgeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ForgeError::NoRemote => write!(f, "origin 원격이 없어요"),
            ForgeError::NoCli(name) => write!(f, "{name} CLI를 찾지 못했어요"),
            ForgeError::NoLogin(host) => write!(f, "tea에 {host} 로그인이 없어요"),
            ForgeError::Unsupported(what) => write!(f, "이 저장소에서는 할 수 없어요: {what}"),
            ForgeError::BadArgs(message) => f.write_str(message),
            ForgeError::Failed {
                stderr, command, ..
            } => {
                if stderr.is_empty() {
                    write!(f, "{command} 실패")
                } else {
                    f.write_str(stderr)
                }
            }
            ForgeError::TimedOut(command) => write!(f, "{command} 시간 초과"),
            ForgeError::BadOutput(message) => write!(f, "CLI 응답을 읽지 못했어요: {message}"),
        }
    }
}

impl std::error::Error for ForgeError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    GitHub,
    Gitea,
}

/// 저장소 하나의 포지 연결.
#[derive(Debug, Clone)]
pub struct Forge {
    pub kind: Kind,
    pub host: String,
    /// `owner/repo`.
    pub slug: String,
    /// tea 로그인 이름(GitHub 은 None).
    pub login: Option<String>,
    cli: PathBuf,
    root: PathBuf,
}

/// 주소에서 (호스트, 경로)를 뽑는다. 경로는 비어도 된다(로그인 주소는 호스트만 있다).
fn authority_and_path(url: &str) -> Option<(String, &str)> {
    let url = url.trim();
    if url.is_empty() || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let (host, path) = if let Some(rest) = url.split_once("://").map(|(_, rest)| rest) {
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let host = authority.rsplit('@').next().unwrap_or(authority);
        (host.split(':').next().unwrap_or(host), path)
    } else if let Some((authority, path)) = url.split_once(':') {
        // scp 모양(`git@host:owner/repo`) — 경로에 `://` 가 없고 ':' 앞이 호스트.
        let host = authority.rsplit('@').next().unwrap_or(authority);
        (host, path)
    } else {
        return None;
    };
    let host = host.to_ascii_lowercase();
    if host.is_empty() || host.contains('/') || !host.contains('.') {
        return None;
    }
    Some((host, path))
}

/// 주소의 호스트만(로그인 주소 비교용).
pub fn url_host(url: &str) -> Option<String> {
    authority_and_path(url).map(|(host, _)| host)
}

/// `https://host/owner/repo.git` · `git@host:owner/repo.git` · `ssh://git@host/owner/repo` → (호스트, slug).
pub fn parse_remote(url: &str) -> Option<(String, String)> {
    let (host, path) = authority_and_path(url)?;
    let path = path.trim_matches('/').trim_end_matches(".git");
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() < 2 {
        return None;
    }
    let tail = &parts[parts.len() - 2..];
    if tail.iter().any(|p| *p == ".." || p.contains('\\')) {
        return None;
    }
    Some((host, format!("{}/{}", tail[0], tail[1])))
}

/// 주소·설치된 CLI·tea 로그인으로 백엔드를 고른다(순수 함수 — 시험이 그대로 쓴다).
pub fn select(
    root: &Path,
    url: &str,
    gh: Option<PathBuf>,
    tea: Option<PathBuf>,
    logins: &[(String, String)],
) -> Result<Forge, ForgeError> {
    let (host, slug) = parse_remote(url).ok_or(ForgeError::NoRemote)?;
    let github = host == "github.com" || host.ends_with(".github.com");
    if github {
        let cli = gh.ok_or(ForgeError::NoCli("gh"))?;
        return Ok(Forge {
            kind: Kind::GitHub,
            host,
            slug,
            login: None,
            cli,
            root: root.to_path_buf(),
        });
    }
    let cli = tea.ok_or(ForgeError::NoCli("tea"))?;
    let login = logins
        .iter()
        .find(|(_, url)| url_host(url).is_some_and(|h| h == host))
        .map(|(name, _)| name.clone())
        .ok_or(ForgeError::NoLogin(host.clone()))?;
    Ok(Forge {
        kind: Kind::Gitea,
        host,
        slug,
        login: Some(login),
        cli,
        root: root.to_path_buf(),
    })
}

/// tea 로그인 목록에서 (이름, URL) 만 뽑는다. 토큰 등 다른 칸은 읽지 않는다.
fn tea_logins(cli: &Path, root: &Path) -> Vec<(String, String)> {
    let Ok(output) = run_process(
        cli,
        &["login", "list", "--output", "json"],
        Some(root),
        None,
        &[],
        READ_TIMEOUT,
    ) else {
        return Vec::new();
    };
    if !output.succeeded() {
        return Vec::new();
    }
    match beamlink_protocol::parse_json(&output.stdout) {
        Ok(Json::Array(items)) => items
            .iter()
            .filter_map(|item| {
                let name = item.get("Name").and_then(Json::as_str)?;
                let url = item.get("URL").and_then(Json::as_str)?;
                Some((name.to_string(), url.to_string()))
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// 이 저장소의 포지 연결을 찾는다.
pub fn detect(root: &Path) -> Result<Forge, ForgeError> {
    let url = Git::new(root)
        .run(&["remote", "get-url", "origin"])
        .map_err(|_| ForgeError::NoRemote)?
        .text();
    let gh = locate("gh");
    let tea = locate("tea");
    let logins = tea
        .as_deref()
        .map(|cli| tea_logins(cli, root))
        .unwrap_or_default();
    select(root, url.trim(), gh, tea, &logins)
}

// ── JSON 손잡이 ──

fn s(text: impl Into<String>) -> Json {
    Json::String(text.into())
}

fn obj(fields: Vec<(&str, Json)>) -> Json {
    Json::Object(
        fields
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    )
}

fn text(value: Option<&Json>) -> String {
    match value {
        Some(Json::String(text)) => text.clone(),
        Some(Json::Number(number)) => number.clone(),
        _ => String::new(),
    }
}

fn number(value: Option<&Json>) -> u64 {
    match value {
        // tea 목록 JSON 은 값이 문자열이다("7").
        Some(Json::Number(number)) => number.parse::<i128>().unwrap_or(0).max(0) as u64,
        Some(Json::String(text)) => text.trim().parse::<u64>().unwrap_or(0),
        _ => 0,
    }
}

fn flag(value: Option<&Json>) -> bool {
    match value {
        Some(Json::Bool(flag)) => *flag,
        Some(Json::String(text)) => text == "true",
        _ => false,
    }
}

fn opt(text: String) -> Json {
    if text.is_empty() { Json::Null } else { s(text) }
}

fn items(value: Option<&Json>) -> &[Json] {
    match value {
        Some(Json::Array(items)) => items,
        _ => &[],
    }
}

/// 상태 이름을 우리 값으로(`open`·`closed`·`merged`).
fn state_name(raw: &str, merged: bool) -> &'static str {
    if merged || raw.eq_ignore_ascii_case("merged") {
        "merged"
    } else if raw.eq_ignore_ascii_case("closed") {
        "closed"
    } else {
        "open"
    }
}

/*
 * gh 체크 요약
 *
 * 변경 전 정책 - 체크 실행(CheckRun)의 `status`·`conclusion` 만 봤다. 커밋 상태(StatusContext)는 `state` 칸만
 *   가져서 FAILURE·ERROR·PENDING 이어도 "통과"로 셌고, 목록에 없는 결론(STALE 등)도 통과였다.
 * 변경 후 정책 - 하나마다: `status` 가 있고 COMPLETED 가 아니면 진행 중. 아니면 결과(`conclusion`, 없으면 `state`)가
 *   SUCCESS·NEUTRAL·SKIPPED 면 통과, PENDING·EXPECTED·QUEUED·IN_PROGRESS·빈 값이면 진행 중, 그 밖은 실패.
 *   요약 상태는 실패 > 진행 중 > 통과, `count` 는 그 상태의 개수(통과면 전체). 개수 넷(total·passing·failing·
 *   pending)도 같이 준다. 체크가 없으면 null.
 * 변경 이유 - 외부 CI(커밋 상태로 보고하는 서비스)의 실패가 PR 줄·카드에서 통과로 보였다.
 * 영향 범위 - PR 목록·상세의 체크 표시, git 패널 현재 브랜치 PR 줄(`git.pr`, 같은 함수를 쓴다).
 */
pub fn checks_summary(value: Option<&Json>) -> Json {
    let checks = items(value);
    if checks.is_empty() {
        return Json::Null;
    }
    let (mut passing, mut failing, mut pending) = (0usize, 0usize, 0usize);
    for check in checks {
        let upper = |key: &str| {
            check
                .get(key)
                .and_then(Json::as_str)
                .unwrap_or_default()
                .to_ascii_uppercase()
        };
        let status = upper("status");
        let outcome = match upper("conclusion") {
            text if !text.is_empty() => text,
            _ => upper("state"),
        };
        if !status.is_empty() && status != "COMPLETED" {
            pending += 1;
        } else if matches!(outcome.as_str(), "SUCCESS" | "NEUTRAL" | "SKIPPED") {
            passing += 1;
        } else if matches!(
            outcome.as_str(),
            "PENDING" | "EXPECTED" | "QUEUED" | "IN_PROGRESS" | ""
        ) {
            pending += 1;
        } else {
            failing += 1;
        }
    }
    let (state, count) = if failing > 0 {
        ("failed", failing)
    } else if pending > 0 {
        ("pending", pending)
    } else {
        ("passed", checks.len())
    };
    let number = |n: usize| Json::Number(n.to_string());
    obj(vec![
        ("state", s(state)),
        ("count", number(count)),
        ("total", number(checks.len())),
        ("passing", number(passing)),
        ("failing", number(failing)),
        ("pending", number(pending)),
    ])
}

/// 체크 하나씩(PR 상세 "체크" 칸): 이름·상태(`ok`·`fail`·`run`·`idle`)·링크. 상태 판정은 [`checks_summary`] 와 같고,
/// NEUTRAL·SKIPPED 는 통과로 세되 표시는 `idle`.
pub fn check_list(value: Option<&Json>) -> Json {
    Json::Array(
        items(value)
            .iter()
            .map(|check| {
                let upper = |key: &str| {
                    check
                        .get(key)
                        .and_then(Json::as_str)
                        .unwrap_or_default()
                        .to_ascii_uppercase()
                };
                let status = upper("status");
                let outcome = match upper("conclusion") {
                    text if !text.is_empty() => text,
                    _ => upper("state"),
                };
                let state = if !status.is_empty() && status != "COMPLETED" {
                    "run"
                } else if outcome == "SUCCESS" {
                    "ok"
                } else if matches!(outcome.as_str(), "NEUTRAL" | "SKIPPED") {
                    "idle"
                } else if matches!(
                    outcome.as_str(),
                    "PENDING" | "EXPECTED" | "QUEUED" | "IN_PROGRESS" | ""
                ) {
                    "run"
                } else {
                    "fail"
                };
                let name = match text(check.get("name")) {
                    n if !n.is_empty() => n,
                    _ => text(check.get("context")),
                };
                let url = match text(check.get("detailsUrl")) {
                    u if !u.is_empty() => u,
                    _ => text(check.get("targetUrl")),
                };
                obj(vec![
                    ("name", s(name)),
                    ("state", s(state)),
                    ("url", s(url)),
                ])
            })
            .collect(),
    )
}

/// gh 작성자(`{login}`) 또는 문자열.
fn gh_author(value: Option<&Json>) -> String {
    match value {
        Some(Json::Object(_)) => text(value.and_then(|v| v.get("login"))),
        other => text(other),
    }
}

fn gh_pull(value: &Json, detail: bool) -> Json {
    let mut fields = vec![
        (
            "number",
            Json::Number(number(value.get("number")).to_string()),
        ),
        ("title", s(text(value.get("title")))),
        ("state", s(state_name(&text(value.get("state")), false))),
        ("draft", Json::Bool(flag(value.get("isDraft")))),
        ("author", s(gh_author(value.get("author")))),
        ("head", s(text(value.get("headRefName")))),
        ("base", s(text(value.get("baseRefName")))),
        ("url", s(text(value.get("url")))),
        ("updated", s(text(value.get("updatedAt")))),
        ("mergeState", opt(text(value.get("mergeStateStatus")))),
        ("review", opt(text(value.get("reviewDecision")))),
        ("checks", checks_summary(value.get("statusCheckRollup"))),
    ];
    if detail {
        fields.push(("body", s(text(value.get("body")))));
        fields.push(("created", s(text(value.get("createdAt")))));
        fields.push((
            "additions",
            Json::Number(number(value.get("additions")).to_string()),
        ));
        fields.push((
            "deletions",
            Json::Number(number(value.get("deletions")).to_string()),
        ));
        fields.push((
            "changedFiles",
            Json::Number(number(value.get("changedFiles")).to_string()),
        ));
        fields.push(("checkList", check_list(value.get("statusCheckRollup"))));
        fields.push((
            "mergeable",
            match value.get("mergeable").and_then(Json::as_str) {
                Some("MERGEABLE") => Json::Bool(true),
                Some("CONFLICTING") => Json::Bool(false),
                _ => Json::Null,
            },
        ));
        fields.push((
            "comments",
            Json::Array(
                items(value.get("comments"))
                    .iter()
                    .map(|c| {
                        obj(vec![
                            ("author", s(gh_author(c.get("author")))),
                            ("body", s(text(c.get("body")))),
                            ("created", s(text(c.get("createdAt")))),
                        ])
                    })
                    .collect(),
            ),
        ));
        fields.push((
            "reviews",
            Json::Array(
                items(value.get("latestReviews"))
                    .iter()
                    .map(|r| {
                        obj(vec![
                            ("author", s(gh_author(r.get("author")))),
                            ("state", s(text(r.get("state")))),
                            ("body", s(text(r.get("body")))),
                            ("created", s(text(r.get("submittedAt")))),
                        ])
                    })
                    .collect(),
            ),
        ));
    }
    obj(fields)
}

fn tea_pull(value: &Json, detail: bool) -> Json {
    let merged = flag(value.get("hasMerged"));
    let mut fields = vec![
        (
            "number",
            Json::Number(number(value.get("index")).to_string()),
        ),
        ("title", s(text(value.get("title")))),
        ("state", s(state_name(&text(value.get("state")), merged))),
        // tea 목록에는 초안 칸이 없다 — 제목의 WIP 표시로 판단한다(Gitea 규칙).
        (
            "draft",
            Json::Bool(text(value.get("title")).starts_with("WIP:")),
        ),
        (
            "author",
            s(if detail {
                text(value.get("user"))
            } else {
                text(value.get("author"))
            }),
        ),
        ("head", s(text(value.get("head")))),
        ("base", s(text(value.get("base")))),
        ("url", s(text(value.get("url")))),
        ("updated", s(text(value.get("updated")))),
        ("mergeState", Json::Null),
        ("review", Json::Null),
        ("checks", Json::Null),
    ];
    if detail {
        fields.push(("body", s(text(value.get("body")))));
        fields.push((
            "mergeable",
            if value.get("mergeable").is_some() {
                Json::Bool(flag(value.get("mergeable")))
            } else {
                Json::Null
            },
        ));
        fields.push((
            "comments",
            Json::Array(
                items(value.get("comments"))
                    .iter()
                    .map(|c| {
                        obj(vec![
                            ("author", s(text(c.get("author")))),
                            ("body", s(text(c.get("body")))),
                            ("created", s(text(c.get("created")))),
                        ])
                    })
                    .collect(),
            ),
        ));
        fields.push((
            "reviews",
            Json::Array(
                items(value.get("reviews"))
                    .iter()
                    .map(|r| {
                        obj(vec![
                            ("author", s(text(r.get("reviewer")))),
                            ("state", s(text(r.get("state")))),
                            ("body", s(text(r.get("body")))),
                            ("created", s(text(r.get("created")))),
                        ])
                    })
                    .collect(),
            ),
        ));
    }
    obj(fields)
}

fn gh_run(value: &Json) -> Json {
    obj(vec![
        (
            "id",
            Json::Number(number(value.get("databaseId")).to_string()),
        ),
        ("name", s(text(value.get("workflowName")))),
        ("title", s(text(value.get("displayTitle")))),
        ("status", s(text(value.get("status")))),
        ("conclusion", s(text(value.get("conclusion")))),
        ("branch", s(text(value.get("headBranch")))),
        ("event", s(text(value.get("event")))),
        ("url", s(text(value.get("url")))),
        ("created", s(text(value.get("createdAt")))),
        ("updated", s(text(value.get("updatedAt")))),
        (
            "number",
            Json::Number(number(value.get("number")).to_string()),
        ),
        (
            "attempt",
            Json::Number(number(value.get("attempt")).to_string()),
        ),
    ])
}

const PULL_LIST_FIELDS: &str = "number,title,state,isDraft,author,headRefName,baseRefName,url,updatedAt,mergeStateStatus,reviewDecision,statusCheckRollup";
const PULL_DETAIL_FIELDS: &str = "number,title,state,isDraft,author,headRefName,baseRefName,url,updatedAt,mergeStateStatus,reviewDecision,statusCheckRollup,body,mergeable,comments,latestReviews,additions,deletions,changedFiles,createdAt";
const RUN_FIELDS: &str = "databaseId,name,displayTitle,status,conclusion,headBranch,event,url,createdAt,updatedAt,number,attempt,workflowName";
const TEA_LIST_FIELDS: &str = "index,title,state,author,url,updated,base,head";

fn check_number(number: u64) -> Result<(), ForgeError> {
    if number == 0 {
        return Err(ForgeError::BadArgs("번호가 필요해요".into()));
    }
    Ok(())
}

/// 로그 끝 `lines` 줄: ANSI 색 코드를 빼고, 줄 수와 바이트(256 KiB)로 자른다.
pub fn log_tail(text: &str, lines: usize) -> String {
    let mut clean = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            for d in chars.by_ref() {
                if d.is_ascii_alphabetic() {
                    break;
                }
            }
            continue;
        }
        if c != '\r' {
            clean.push(c);
        }
    }
    let all: Vec<&str> = clean.trim_end().lines().collect();
    let mut out = all[all.len().saturating_sub(lines)..].join("\n");
    const MAX: usize = 256 * 1024;
    if out.len() > MAX {
        let mut start = out.len() - MAX;
        while !out.is_char_boundary(start) {
            start += 1;
        }
        out = out[start..].to_string();
    }
    out
}

fn check_text(value: &str, what: &str) -> Result<(), ForgeError> {
    if value.trim().is_empty() {
        return Err(ForgeError::BadArgs(format!("{what}이 비었어요")));
    }
    if value.contains('\0') {
        return Err(ForgeError::BadArgs(format!(
            "{what}에 쓸 수 없는 문자가 있어요"
        )));
    }
    Ok(())
}

impl Forge {
    /// 페이지에 보일 연결 정보와 할 수 있는 일.
    pub fn info(&self) -> Json {
        let github = self.kind == Kind::GitHub;
        obj(vec![
            ("backend", s(if github { "github" } else { "gitea" })),
            ("host", s(&self.host)),
            ("slug", s(&self.slug)),
            ("login", self.login.clone().map_or(Json::Null, s)),
            ("runs", Json::Bool(github)),
            ("ready", Json::Bool(github)),
            ("updateBranch", Json::Bool(github)),
            ("rerun", Json::Bool(github)),
            ("cancel", Json::Bool(github)),
        ])
    }

    fn call(&self, args: &[String], timeout: Duration) -> Result<String, ForgeError> {
        let mut full: Vec<String> = vec![self.cli.display().to_string()];
        full.extend(args.iter().cloned());
        let command = full.join(" ");
        let env: Vec<(String, String)> = if self.kind == Kind::GitHub {
            // 현행 Swift 와 같다 — gh 가 묻지 않게.
            vec![("GH_PROMPT_DISABLED".into(), "1".into())]
        } else {
            Vec::new()
        };
        let output = run_process(&self.cli, args, Some(&self.root), None, &env, timeout).map_err(
            |error| match error {
                crate::run::GitError::TimedOut(_) => ForgeError::TimedOut(command.clone()),
                other => ForgeError::Failed {
                    command: command.clone(),
                    status: 0,
                    stderr: other.to_string(),
                },
            },
        )?;
        if output.succeeded() {
            Ok(output.text())
        } else {
            // 명령 줄에 본문·토큰이 섞이지 않게 CLI 이름과 첫 두 마디만 남긴다.
            let short = full.iter().take(3).cloned().collect::<Vec<_>>().join(" ");
            Err(ForgeError::Failed {
                command: short,
                status: output.status,
                stderr: output.stderr.trim().to_string(),
            })
        }
    }

    fn json(&self, args: &[String], timeout: Duration) -> Result<Json, ForgeError> {
        let text = self.call(args, timeout)?;
        beamlink_protocol::parse_json(text.as_bytes())
            .map_err(|error| ForgeError::BadOutput(error.to_string()))
    }

    /// tea 공통 인자(저장소·로그인·JSON 출력).
    fn tea_args(&self, head: &[&str]) -> Vec<String> {
        let mut args: Vec<String> = head.iter().map(|a| a.to_string()).collect();
        args.extend([
            "--repo".into(),
            self.slug.clone(),
            "--login".into(),
            self.login.clone().unwrap_or_default(),
            "--output".into(),
            "json".into(),
        ]);
        args
    }

    fn args(head: &[&str]) -> Vec<String> {
        head.iter().map(|a| a.to_string()).collect()
    }

    /*
     * PR 목록
     *
     * 변경 전 정책 - `state` = open·closed·merged·all. tea 에는 merged 상태 인자가 없어 merged 를 closed 로 물었고,
     *   받은 목록을 그대로 돌려줬다 — Gitea 의 "머지됨"에 머지 없이 닫힌 PR 이, "닫힘"에 머지된 PR 이 섞였다.
     * 변경 후 정책 - tea 는 머지된 PR 의 `state` 칸을 `merged` 로 찍는다(tea modules/print/pull.go formatPRState).
     *   merged 를 물으면 정규화한 상태가 merged 인 것만, closed 를 물으면 closed 인 것만 남긴다. GitHub(gh)은
     *   gh 의 상태 인자 그대로다.
     * 변경 이유 - 탭 이름과 다른 PR 이 보였다.
     * 영향 범위 - Gitea·Forgejo 저장소 PR 목록의 "닫힘"·"머지됨" 걸러 보기.
     */
    pub fn pulls(&self, state: &str, limit: usize) -> Result<Json, ForgeError> {
        let state = match state {
            "open" | "closed" | "merged" | "all" => state,
            other => return Err(ForgeError::BadArgs(format!("모르는 상태 {other}"))),
        };
        let limit = limit.clamp(1, MAX_ITEMS).to_string();
        let value = match self.kind {
            Kind::GitHub => self.json(
                &Self::args(&[
                    "pr",
                    "list",
                    "--state",
                    state,
                    "--limit",
                    &limit,
                    "--json",
                    PULL_LIST_FIELDS,
                ]),
                READ_TIMEOUT,
            )?,
            Kind::Gitea => {
                let state = if state == "merged" { "closed" } else { state };
                let mut args =
                    self.tea_args(&["pulls", "list", "--state", state, "--limit", &limit]);
                args.extend(["--fields".into(), TEA_LIST_FIELDS.into()]);
                self.json(&args, READ_TIMEOUT)?
            }
        };
        let rows = items(Some(&value))
            .iter()
            .map(|row| match self.kind {
                Kind::GitHub => gh_pull(row, false),
                Kind::Gitea => tea_pull(row, false),
            })
            .filter(|row| {
                self.kind == Kind::GitHub
                    || !matches!(state, "closed" | "merged")
                    || row.get("state").and_then(Json::as_str) == Some(state)
            })
            .collect();
        Ok(Json::Array(rows))
    }

    /// PR 하나(본문·댓글·리뷰·체크).
    pub fn pull(&self, number: u64) -> Result<Json, ForgeError> {
        check_number(number)?;
        let value = match self.kind {
            Kind::GitHub => self.json(
                &Self::args(&[
                    "pr",
                    "view",
                    &number.to_string(),
                    "--json",
                    PULL_DETAIL_FIELDS,
                ]),
                READ_TIMEOUT,
            )?,
            Kind::Gitea => self.json(
                &self.tea_args(&["pulls", &number.to_string(), "--comments"]),
                READ_TIMEOUT,
            )?,
        };
        Ok(match self.kind {
            Kind::GitHub => gh_pull(&value, true),
            Kind::Gitea => tea_pull(&value, true),
        })
    }

    /// PR 만들기(인라인 폼). 만들고 난 PR 정보를 돌려준다(gh 는 URL 만 알 수 있어 목록에서 찾는다).
    pub fn create(
        &self,
        title: &str,
        body: &str,
        base: Option<&str>,
        head: Option<&str>,
        draft: bool,
    ) -> Result<Json, ForgeError> {
        check_text(title, "제목")?;
        let mut args: Vec<String> = match self.kind {
            Kind::GitHub => Self::args(&["pr", "create", "--title", title, "--body", body]),
            Kind::Gitea => {
                self.tea_args(&["pulls", "create", "--title", title, "--description", body])
            }
        };
        if let Some(base) = base.filter(|b| !b.trim().is_empty()) {
            args.extend(["--base".into(), base.to_string()]);
        }
        if let Some(head) = head.filter(|h| !h.trim().is_empty()) {
            args.extend(["--head".into(), head.to_string()]);
        }
        if draft {
            args.push("--draft".into());
        }
        let stdout = self.call(&args, WRITE_TIMEOUT)?;
        // gh 는 만든 PR 주소를 한 줄로 찍는다. tea 는 JSON.
        let url = match self.kind {
            Kind::GitHub => stdout
                .lines()
                .rev()
                .map(str::trim)
                .find(|line| line.starts_with("https://"))
                .unwrap_or_default()
                .to_string(),
            Kind::Gitea => beamlink_protocol::parse_json(stdout.as_bytes())
                .ok()
                .map(|value| text(value.get("url")))
                .unwrap_or_default(),
        };
        Ok(obj(vec![("url", s(url))]))
    }

    /// 머지. `method` = merge·squash·rebase.
    pub fn merge(
        &self,
        number: u64,
        method: &str,
        delete_branch: bool,
    ) -> Result<Json, ForgeError> {
        check_number(number)?;
        let args = match self.kind {
            Kind::GitHub => {
                let flag = match method {
                    "merge" => "--merge",
                    "squash" => "--squash",
                    "rebase" => "--rebase",
                    other => return Err(ForgeError::BadArgs(format!("모르는 머지 방법 {other}"))),
                };
                let mut args = Self::args(&["pr", "merge", &number.to_string(), flag]);
                if delete_branch {
                    args.push("--delete-branch".into());
                }
                args
            }
            Kind::Gitea => {
                let style = match method {
                    "merge" | "squash" | "rebase" => method,
                    other => return Err(ForgeError::BadArgs(format!("모르는 머지 방법 {other}"))),
                };
                // tea 에는 브랜치 정리 인자가 없다 — 머지 뒤 로컬·원격 정리는 별도 동작.
                self.tea_args(&["pulls", "merge", &number.to_string(), "--style", style])
            }
        };
        self.call(&args, WRITE_TIMEOUT)?;
        Ok(Json::Null)
    }

    pub fn close(&self, number: u64) -> Result<Json, ForgeError> {
        check_number(number)?;
        let args = match self.kind {
            Kind::GitHub => Self::args(&["pr", "close", &number.to_string()]),
            Kind::Gitea => self.tea_args(&["pulls", "close", &number.to_string()]),
        };
        self.call(&args, WRITE_TIMEOUT)?;
        Ok(Json::Null)
    }

    pub fn reopen(&self, number: u64) -> Result<Json, ForgeError> {
        check_number(number)?;
        let args = match self.kind {
            Kind::GitHub => Self::args(&["pr", "reopen", &number.to_string()]),
            Kind::Gitea => self.tea_args(&["pulls", "reopen", &number.to_string()]),
        };
        self.call(&args, WRITE_TIMEOUT)?;
        Ok(Json::Null)
    }

    /// 초안 ↔ 준비됨(gh 만).
    pub fn ready(&self, number: u64, undo: bool) -> Result<Json, ForgeError> {
        check_number(number)?;
        if self.kind != Kind::GitHub {
            return Err(ForgeError::Unsupported("초안 전환"));
        }
        let mut args = Self::args(&["pr", "ready", &number.to_string()]);
        if undo {
            args.push("--undo".into());
        }
        self.call(&args, WRITE_TIMEOUT)?;
        Ok(Json::Null)
    }

    /// 기반 브랜치를 따라잡기(gh 만).
    pub fn update_branch(&self, number: u64, rebase: bool) -> Result<Json, ForgeError> {
        check_number(number)?;
        if self.kind != Kind::GitHub {
            return Err(ForgeError::Unsupported("브랜치 업데이트"));
        }
        let mut args = Self::args(&["pr", "update-branch", &number.to_string()]);
        if rebase {
            args.push("--rebase".into());
        }
        self.call(&args, WRITE_TIMEOUT)?;
        Ok(Json::Null)
    }

    /// PR 브랜치를 로컬로 체크아웃.
    pub fn checkout(&self, number: u64, force: bool) -> Result<Json, ForgeError> {
        check_number(number)?;
        let args = match self.kind {
            Kind::GitHub => {
                let mut args = Self::args(&["pr", "checkout", &number.to_string()]);
                if force {
                    args.push("--force".into());
                }
                args
            }
            Kind::Gitea => self.tea_args(&["pulls", "checkout", &number.to_string(), "--branch"]),
        };
        self.call(&args, WRITE_TIMEOUT)?;
        Ok(Json::Null)
    }

    /// 댓글 달기.
    pub fn comment(&self, number: u64, body: &str) -> Result<Json, ForgeError> {
        check_number(number)?;
        check_text(body, "댓글")?;
        let args = match self.kind {
            Kind::GitHub => Self::args(&["pr", "comment", &number.to_string(), "--body", body]),
            Kind::Gitea => self.tea_args(&["comment", &number.to_string(), body]),
        };
        self.call(&args, WRITE_TIMEOUT)?;
        Ok(Json::Null)
    }

    /// 워크플로 실행 목록(GitHub 만).
    pub fn runs(&self, limit: usize, branch: Option<&str>) -> Result<Json, ForgeError> {
        if self.kind != Kind::GitHub {
            return Err(ForgeError::Unsupported("워크플로 실행"));
        }
        let limit = limit.clamp(1, MAX_ITEMS).to_string();
        let mut args = Self::args(&["run", "list", "--limit", &limit, "--json", RUN_FIELDS]);
        if let Some(branch) = branch.filter(|b| !b.trim().is_empty()) {
            args.extend(["--branch".into(), branch.to_string()]);
        }
        let value = self.json(&args, READ_TIMEOUT)?;
        Ok(Json::Array(
            items(Some(&value)).iter().map(gh_run).collect(),
        ))
    }

    /// 다시 돌리기(GitHub 만). `failed_only` 면 실패한 잡만.
    pub fn rerun(&self, id: u64, failed_only: bool) -> Result<Json, ForgeError> {
        check_number(id)?;
        if self.kind != Kind::GitHub {
            return Err(ForgeError::Unsupported("다시 돌리기"));
        }
        let mut args = Self::args(&["run", "rerun", &id.to_string()]);
        if failed_only {
            args.push("--failed".into());
        }
        self.call(&args, WRITE_TIMEOUT)?;
        Ok(Json::Null)
    }

    /// 진행 중인 실행 취소(GitHub 만).
    pub fn cancel(&self, id: u64) -> Result<Json, ForgeError> {
        check_number(id)?;
        if self.kind != Kind::GitHub {
            return Err(ForgeError::Unsupported("실행 취소"));
        }
        self.call(
            &Self::args(&["run", "cancel", &id.to_string()]),
            WRITE_TIMEOUT,
        )?;
        Ok(Json::Null)
    }
}

// ── 이슈 ──
//
// gh 2.91 `issue list/view --json` 필드, tea `issues list --fields`(목록 값은 문자열 — 라벨·담당자는 쉼표로 이은
// 이름) · `issues <n> --comments --output json`(user·labels[{name}]·assignees[]·comments) · `issues create --title
// --description --labels --output json`({index,url}) · `issues close|reopen <n>` · `comment <n> <본문>` (tea 저장소
// cmd/issues*.go·cmd/comment.go·modules/print/issue.go, 이번 세션 확인). 출력은 PR 과 같이 우리 모양 하나로.

const ISSUE_LIST_FIELDS: &str = "number,title,state,author,labels,assignees,url,updatedAt,comments";
const ISSUE_DETAIL_FIELDS: &str =
    "number,title,state,author,labels,assignees,url,updatedAt,createdAt,body,comments";
const TEA_ISSUE_FIELDS: &str = "index,title,state,author,labels,assignees,url,updated";

/// 라벨·담당자: 배열(`[{name}]`·`[{login}]`·`["a"]`) 또는 쉼표로 이은 문자열 → 이름 배열.
fn names(value: Option<&Json>) -> Json {
    let list: Vec<String> = match value {
        Some(Json::Array(items)) => items
            .iter()
            .map(|item| match item {
                Json::Object(_) => {
                    let name = text(item.get("name"));
                    if name.is_empty() {
                        text(item.get("login"))
                    } else {
                        name
                    }
                }
                other => text(Some(other)),
            })
            .collect(),
        Some(Json::String(joined)) => joined.split(',').map(|p| p.trim().to_string()).collect(),
        _ => Vec::new(),
    };
    Json::Array(
        list.into_iter()
            .filter(|n| !n.is_empty())
            .map(Json::String)
            .collect(),
    )
}

/// 라벨 이름과 색(`[{name, color}]`, 색은 `#` 없는 hex — 모르면 빈 글자). tea 목록처럼 이름만 있으면 색 없이.
fn label_info(value: Option<&Json>) -> Json {
    let pair = |name: Json, color: String| obj(vec![("name", name), ("color", s(color))]);
    if let Some(Json::Array(list)) = value {
        if list.iter().all(|item| matches!(item, Json::Object(_))) {
            return Json::Array(
                list.iter()
                    .filter(|item| !text(item.get("name")).is_empty())
                    .map(|item| {
                        pair(
                            s(text(item.get("name"))),
                            text(item.get("color")).trim_start_matches('#').to_string(),
                        )
                    })
                    .collect(),
            );
        }
    }
    let Json::Array(list) = names(value) else {
        return Json::Array(Vec::new());
    };
    Json::Array(
        list.into_iter()
            .map(|name| pair(name, String::new()))
            .collect(),
    )
}

/*
 * 이슈 목록 줄 정보 (deck 이슈 화면 재구성 2026-12-14)
 *
 * 변경 전 정책 - 목록 줄에 번호·제목·상태·작성자·라벨 이름·담당자 이름·갱신 시각만 줬다.
 * 변경 후 정책 - 라벨 색(`labelInfo`)과 댓글 수(`commentCount`, GitHub 만 — tea 목록에는 없어 null)를 더 준다.
 * 변경 이유 - 이슈 목록 줄에 색 라벨과 댓글 수를 보인다.
 * 영향 범위 - deck 이슈 탭 목록. GitHub 목록은 `--json` 에 comments 가 더해져 응답이 커진다(목록 한도 50 그대로).
 */
fn gh_issue(value: &Json, detail: bool) -> Json {
    let mut fields = vec![
        (
            "number",
            Json::Number(number(value.get("number")).to_string()),
        ),
        ("title", s(text(value.get("title")))),
        ("state", s(state_name(&text(value.get("state")), false))),
        ("author", s(gh_author(value.get("author")))),
        ("labels", names(value.get("labels"))),
        ("labelInfo", label_info(value.get("labels"))),
        ("assignees", names(value.get("assignees"))),
        ("url", s(text(value.get("url")))),
        ("updated", s(text(value.get("updatedAt")))),
        (
            "commentCount",
            match value.get("comments") {
                Some(Json::Array(list)) => Json::Number(list.len().to_string()),
                _ => Json::Null,
            },
        ),
    ];
    if detail {
        fields.push(("body", s(text(value.get("body")))));
        fields.push(("created", s(text(value.get("createdAt")))));
        fields.push((
            "comments",
            Json::Array(
                items(value.get("comments"))
                    .iter()
                    .map(|c| {
                        obj(vec![
                            ("author", s(gh_author(c.get("author")))),
                            ("body", s(text(c.get("body")))),
                            ("created", s(text(c.get("createdAt")))),
                        ])
                    })
                    .collect(),
            ),
        ));
    }
    obj(fields)
}

fn tea_issue(value: &Json, detail: bool) -> Json {
    let author = if detail {
        text(value.get("user"))
    } else {
        text(value.get("author"))
    };
    let mut fields = vec![
        (
            "number",
            Json::Number(number(value.get("index")).to_string()),
        ),
        ("title", s(text(value.get("title")))),
        ("state", s(state_name(&text(value.get("state")), false))),
        ("author", s(author)),
        ("labels", names(value.get("labels"))),
        ("labelInfo", label_info(value.get("labels"))),
        ("assignees", names(value.get("assignees"))),
        ("commentCount", Json::Null),
        ("url", s(text(value.get("url")))),
        ("updated", s(text(value.get("updated")))),
    ];
    if detail {
        fields.push(("body", s(text(value.get("body")))));
        fields.push(("created", s(text(value.get("created")))));
        fields.push((
            "comments",
            Json::Array(
                items(value.get("comments"))
                    .iter()
                    .map(|c| {
                        obj(vec![
                            ("author", s(text(c.get("author")))),
                            ("body", s(text(c.get("body")))),
                            ("created", s(text(c.get("created")))),
                        ])
                    })
                    .collect(),
            ),
        ));
    }
    obj(fields)
}

/// 이슈 주소 끝의 번호(`…/issues/12`).
fn issue_number_from_url(url: &str) -> u64 {
    url.trim()
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .and_then(|n| n.parse().ok())
        .unwrap_or(0)
}

impl Forge {
    /// 이슈 목록. `state` = open·closed·all.
    pub fn issues(&self, state: &str, limit: usize) -> Result<Json, ForgeError> {
        self.issues_matching(state, limit, None)
    }

    /*
     * 이슈 검색 (deck 이슈 화면 재구성 2026-12-14)
     *
     * 변경 전 정책 - 이슈 목록은 상태로만 걸렀다.
     * 변경 후 정책 - 검색어가 있으면 GitHub 는 `gh issue list --search <검색어>`(GitHub 검색 문법), Gitea 는 tea 목록을
     *   받은 뒤 제목·번호에 검색어가 든 것만 남긴다(tea 검색 인자는 이번 세션에 확인하지 않았다).
     * 변경 이유 - 이슈 목록 위 검색칸(Enter 로 검색).
     * 영향 범위 - deck 이슈 탭 목록. 검색어가 없으면 이전과 같다.
     */
    pub fn issues_matching(
        &self,
        state: &str,
        limit: usize,
        search: Option<&str>,
    ) -> Result<Json, ForgeError> {
        if !matches!(state, "open" | "closed" | "all") {
            return Err(ForgeError::BadArgs(format!("모르는 상태 {state}")));
        }
        let search = search.map(str::trim).filter(|q| !q.is_empty());
        if search.is_some_and(|q| q.contains('\0')) {
            return Err(ForgeError::BadArgs(
                "검색어에 쓸 수 없는 문자가 있어요".into(),
            ));
        }
        let limit = limit.clamp(1, MAX_ITEMS).to_string();
        let value = match self.kind {
            Kind::GitHub => {
                let mut args = Self::args(&[
                    "issue",
                    "list",
                    "--state",
                    state,
                    "--limit",
                    &limit,
                    "--json",
                    ISSUE_LIST_FIELDS,
                ]);
                // `--search=…` 한 마디로 — 검색어가 `-` 로 시작해도(제외 검색) 인자로 읽히지 않는다.
                if let Some(q) = search {
                    args.push(format!("--search={q}"));
                }
                self.json(&args, READ_TIMEOUT)?
            }
            Kind::Gitea => {
                let mut args =
                    self.tea_args(&["issues", "list", "--state", state, "--limit", &limit]);
                args.extend(["--fields".into(), TEA_ISSUE_FIELDS.into()]);
                self.json(&args, READ_TIMEOUT)?
            }
        };
        let needle = search.map(str::to_lowercase);
        Ok(Json::Array(
            items(Some(&value))
                .iter()
                .map(|row| match self.kind {
                    Kind::GitHub => gh_issue(row, false),
                    Kind::Gitea => tea_issue(row, false),
                })
                .filter(|row| match (&needle, self.kind) {
                    (Some(q), Kind::Gitea) => {
                        text(row.get("title")).to_lowercase().contains(q.as_str())
                            || q.trim_start_matches('#') == text(row.get("number"))
                    }
                    _ => true,
                })
                .collect(),
        ))
    }

    /// 이슈 하나(본문·댓글).
    pub fn issue(&self, number: u64) -> Result<Json, ForgeError> {
        check_number(number)?;
        let n = number.to_string();
        Ok(match self.kind {
            Kind::GitHub => gh_issue(
                &self.json(
                    &Self::args(&["issue", "view", &n, "--json", ISSUE_DETAIL_FIELDS]),
                    READ_TIMEOUT,
                )?,
                true,
            ),
            Kind::Gitea => tea_issue(
                &self.json(&self.tea_args(&["issues", &n, "--comments"]), READ_TIMEOUT)?,
                true,
            ),
        })
    }

    /// 이슈 만들기 → `{number, url}`.
    pub fn issue_create(
        &self,
        title: &str,
        body: &str,
        labels: &[String],
    ) -> Result<Json, ForgeError> {
        self.issue_create_as(title, body, labels, false)
    }

    /// `issue_create` + 나에게 할당(GitHub `--assignee @me`). Gitea(tea)는 "나"를 모르니 거절한다.
    pub fn issue_create_as(
        &self,
        title: &str,
        body: &str,
        labels: &[String],
        assign_me: bool,
    ) -> Result<Json, ForgeError> {
        check_text(title, "제목")?;
        if assign_me && self.kind != Kind::GitHub {
            return Err(ForgeError::Unsupported("나에게 할당"));
        }
        if body.contains('\0')
            || labels
                .iter()
                .any(|l| l.contains(',') || l.contains('\0') || l.trim().is_empty())
        {
            return Err(ForgeError::BadArgs(
                "본문이나 라벨에 쓸 수 없는 문자가 있어요".into(),
            ));
        }
        match self.kind {
            Kind::GitHub => {
                let mut args = Self::args(&["issue", "create", "--title", title, "--body", body]);
                for label in labels {
                    args.extend(["--label".into(), label.clone()]);
                }
                if assign_me {
                    args.extend(["--assignee".into(), "@me".into()]);
                }
                let out = self.call(&args, WRITE_TIMEOUT)?;
                let url = out
                    .lines()
                    .rev()
                    .find(|l| l.starts_with("http"))
                    .unwrap_or("")
                    .trim()
                    .to_string();
                Ok(obj(vec![
                    (
                        "number",
                        Json::Number(issue_number_from_url(&url).to_string()),
                    ),
                    ("url", s(url)),
                ]))
            }
            Kind::Gitea => {
                let mut args =
                    self.tea_args(&["issues", "create", "--title", title, "--description", body]);
                if !labels.is_empty() {
                    args.extend(["--labels".into(), labels.join(",")]);
                }
                let value = self.json(&args, WRITE_TIMEOUT)?;
                Ok(obj(vec![
                    (
                        "number",
                        Json::Number(number(value.get("index")).to_string()),
                    ),
                    ("url", s(text(value.get("url")))),
                ]))
            }
        }
    }

    /// 닫기(`open == false`)·다시 열기(`open == true`).
    pub fn issue_set_open(&self, number: u64, open: bool) -> Result<Json, ForgeError> {
        check_number(number)?;
        let verb = if open { "reopen" } else { "close" };
        let n = number.to_string();
        let args = match self.kind {
            Kind::GitHub => Self::args(&["issue", verb, &n]),
            Kind::Gitea => self.tea_args(&["issues", verb, &n]),
        };
        self.call(&args, WRITE_TIMEOUT)?;
        Ok(Json::Null)
    }

    /// 이슈 지우기(되돌릴 수 없다). tea 에는 지우는 명령이 없어 GitHub 만 된다.
    pub fn issue_delete(&self, number: u64) -> Result<Json, ForgeError> {
        check_number(number)?;
        let n = number.to_string();
        let args = match self.kind {
            Kind::GitHub => Self::args(&["issue", "delete", &n, "--yes"]),
            Kind::Gitea => return Err(ForgeError::Unsupported("이슈 삭제")),
        };
        self.call(&args, WRITE_TIMEOUT)?;
        Ok(Json::Null)
    }

    /// 이슈 댓글.
    pub fn issue_comment(&self, number: u64, body: &str) -> Result<Json, ForgeError> {
        check_number(number)?;
        check_text(body, "댓글")?;
        let n = number.to_string();
        let args = match self.kind {
            Kind::GitHub => Self::args(&["issue", "comment", &n, "--body", body]),
            Kind::Gitea => self.tea_args(&["comment", &n, body]),
        };
        self.call(&args, WRITE_TIMEOUT)?;
        Ok(Json::Null)
    }
}

// ── Deploys — GitHub 만 ──
//
// gh 2.91: `pr view --json files`(PullRequestFile{path,additions,deletions,changeType} — cli/cli api/queries_pr.go),
// `pr diff <n> --color never`, `run view <id> --json jobs`(ExportData: databaseId·status·conclusion·name·startedAt·
// completedAt·steps[name·status·conclusion·number] — pkg/cmd/run/shared/shared.go), `release list --json`
// (createdAt·isDraft·isLatest·isPrerelease·name·publishedAt·tagName), `workflow list --all --json`(id·name·path·state).
// 모두 이번 세션에 도움말·소스로 확인. tea 에는 해당 명령을 확인하지 않아 [`ForgeError::Unsupported`].

const RELEASE_FIELDS: &str = "tagName,name,isDraft,isPrerelease,isLatest,publishedAt,createdAt";
/// PR 전체 diff 한도(넘으면 잘라 내고 `truncated`).
pub const MAX_PULL_DIFF: usize = 4 * 1024 * 1024;

impl Forge {
    fn github_only(&self, what: &'static str) -> Result<(), ForgeError> {
        if self.kind == Kind::GitHub {
            Ok(())
        } else {
            Err(ForgeError::Unsupported(what))
        }
    }

    /// PR 이 바꾼 파일 목록.
    pub fn pull_files(&self, pr: u64) -> Result<Json, ForgeError> {
        check_number(pr)?;
        self.github_only("PR 파일 목록")?;
        let value = self.json(
            &Self::args(&["pr", "view", &pr.to_string(), "--json", "files"]),
            READ_TIMEOUT,
        )?;
        Ok(Json::Array(
            items(value.get("files"))
                .iter()
                .map(|f| {
                    obj(vec![
                        ("path", s(text(f.get("path")))),
                        (
                            "additions",
                            Json::Number(number(f.get("additions")).to_string()),
                        ),
                        (
                            "deletions",
                            Json::Number(number(f.get("deletions")).to_string()),
                        ),
                        ("change", s(text(f.get("changeType")).to_ascii_lowercase())),
                    ])
                })
                .collect(),
        ))
    }

    /// 실패한 실행의 실패 로그 끝 `lines` 줄("에이전트로 수정").
    pub fn run_failed_log(&self, id: u64, lines: usize) -> Result<String, ForgeError> {
        check_number(id)?;
        self.github_only("실패 로그")?;
        let text = self.call(
            &Self::args(&["run", "view", &id.to_string(), "--log-failed"]),
            READ_TIMEOUT,
        )?;
        Ok(log_tail(&text, lines))
    }

    /// 잡 하나의 로그 끝 `lines` 줄(실행 라이브 뷰). 진행 중인 잡은 GitHub 가 아직 안 줄 수 있다(오류).
    pub fn job_log(&self, job: u64, lines: usize) -> Result<String, ForgeError> {
        check_number(job)?;
        self.github_only("잡 로그")?;
        let text = self.call(
            &Self::args(&["run", "view", "--job", &job.to_string(), "--log"]),
            READ_TIMEOUT,
        )?;
        Ok(log_tail(&text, lines))
    }

    /// PR 전체 diff 원문(색 없이). 한도를 넘으면 (앞부분, true).
    pub fn pull_diff(&self, number: u64) -> Result<(String, bool), ForgeError> {
        check_number(number)?;
        self.github_only("PR diff")?;
        let mut text = self.call(
            &Self::args(&["pr", "diff", &number.to_string(), "--color", "never"]),
            READ_TIMEOUT,
        )?;
        if text.len() <= MAX_PULL_DIFF {
            return Ok((text, false));
        }
        // 줄 경계에서 자른다(글자 중간을 끊지 않게).
        let cut = text[..MAX_PULL_DIFF].rfind('\n').unwrap_or(0);
        text.truncate(cut);
        Ok((text, true))
    }

    /// 실행 하나의 잡·스텝.
    pub fn run_jobs(&self, id: u64) -> Result<Json, ForgeError> {
        check_number(id)?;
        self.github_only("실행 잡")?;
        let value = self.json(
            &Self::args(&["run", "view", &id.to_string(), "--json", "jobs"]),
            READ_TIMEOUT,
        )?;
        Ok(Json::Array(
            items(value.get("jobs"))
                .iter()
                .map(|job| {
                    let mut steps: Vec<&Json> = items(job.get("steps")).iter().collect();
                    steps.sort_by_key(|st| number(st.get("number")));
                    obj(vec![
                        (
                            "id",
                            Json::Number(number(job.get("databaseId")).to_string()),
                        ),
                        ("name", s(text(job.get("name")))),
                        ("status", s(text(job.get("status")))),
                        ("conclusion", s(text(job.get("conclusion")))),
                        ("started", s(text(job.get("startedAt")))),
                        ("completed", s(text(job.get("completedAt")))),
                        (
                            "steps",
                            Json::Array(
                                steps
                                    .iter()
                                    .map(|st| {
                                        obj(vec![
                                            (
                                                "number",
                                                Json::Number(number(st.get("number")).to_string()),
                                            ),
                                            ("name", s(text(st.get("name")))),
                                            ("status", s(text(st.get("status")))),
                                            ("conclusion", s(text(st.get("conclusion")))),
                                            // 스텝 시각(gh 가 주면 — 실행 라이브 뷰의 걸린 시간).
                                            ("started", s(text(st.get("startedAt")))),
                                            ("completed", s(text(st.get("completedAt")))),
                                        ])
                                    })
                                    .collect(),
                            ),
                        ),
                    ])
                })
                .collect(),
        ))
    }

    /// 릴리스 목록(최근 먼저).
    pub fn releases(&self, limit: usize) -> Result<Json, ForgeError> {
        self.github_only("릴리스")?;
        let limit = limit.clamp(1, MAX_ITEMS).to_string();
        let value = self.json(
            &Self::args(&[
                "release",
                "list",
                "--limit",
                &limit,
                "--json",
                RELEASE_FIELDS,
            ]),
            READ_TIMEOUT,
        )?;
        Ok(Json::Array(
            items(Some(&value))
                .iter()
                .map(|r| {
                    obj(vec![
                        ("tag", s(text(r.get("tagName")))),
                        ("name", s(text(r.get("name")))),
                        ("draft", Json::Bool(flag(r.get("isDraft")))),
                        ("prerelease", Json::Bool(flag(r.get("isPrerelease")))),
                        ("latest", Json::Bool(flag(r.get("isLatest")))),
                        ("published", s(text(r.get("publishedAt")))),
                        ("created", s(text(r.get("createdAt")))),
                    ])
                })
                .collect(),
        ))
    }

    /// 워크플로 목록(꺼진 것 포함).
    pub fn workflows(&self) -> Result<Json, ForgeError> {
        self.github_only("워크플로")?;
        let value = self.json(
            &Self::args(&["workflow", "list", "--all", "--json", "id,name,path,state"]),
            READ_TIMEOUT,
        )?;
        Ok(Json::Array(
            items(Some(&value))
                .iter()
                .map(|w| {
                    obj(vec![
                        ("id", Json::Number(number(w.get("id")).to_string())),
                        ("name", s(text(w.get("name")))),
                        ("path", s(text(w.get("path")))),
                        ("state", s(text(w.get("state")))),
                    ])
                })
                .collect(),
        ))
    }

    /*
     * PR 리뷰 제출 (deck 배포 화면 재구성 2026-12-14)
     *
     * 변경 전 정책 - PR 에는 일반 댓글만 달 수 있었다(리뷰 제출 없음).
     * 변경 후 정책 - `event` = comment·request-changes·approve 로 `gh pr review <n> --<event> [--body …]`. 댓글·변경 요청은
     *   본문이 있어야 한다(gh 가 본문 없는 댓글 리뷰를 거절한다). GitHub 만.
     * 변경 이유 - 배포 화면 PR 상세에서 댓글만/변경 요청/승인을 바로 제출한다.
     * 영향 범위 - deck 배포 탭 PR 상세(앱 확인 시트를 거친다 — 바깥에 남고 되돌리기 어렵다).
     */
    pub fn review(&self, number: u64, event: &str, body: &str) -> Result<Json, ForgeError> {
        check_number(number)?;
        self.github_only("PR 리뷰 제출")?;
        let flag = match event {
            "comment" => "--comment",
            "request-changes" => "--request-changes",
            "approve" => "--approve",
            other => return Err(ForgeError::BadArgs(format!("모르는 리뷰 {other}"))),
        };
        if event != "approve" {
            check_text(body, "리뷰 의견")?;
        } else if body.contains('\0') {
            return Err(ForgeError::BadArgs(
                "리뷰 의견에 쓸 수 없는 문자가 있어요".into(),
            ));
        }
        let mut args = Self::args(&["pr", "review", &number.to_string(), flag]);
        if !body.trim().is_empty() {
            args.extend(["--body".into(), body.to_string()]);
        }
        self.call(&args, WRITE_TIMEOUT)?;
        Ok(Json::Null)
    }

    /*
     * 워크플로 실행 (deck 배포 화면 재구성 2026-12-14)
     *
     * 변경 전 정책 - 워크플로 탭은 목록만 보였다.
     * 변경 후 정책 - `gh workflow run <id> [--ref <브랜치·태그>]`(workflow_dispatch). ref 가 비면 저장소 기본 브랜치.
     *   ref 는 한 줄, `-` 로 시작하지 않고 공백·제어 문자가 없어야 한다. GitHub 만.
     * 변경 이유 - 배포 워크플로를 배포 화면에서 바로 시작한다.
     * 영향 범위 - deck 배포 탭 워크플로(앱 확인 시트를 거친다 — 실제 배포가 일어날 수 있다).
     */
    pub fn workflow_run(&self, id: u64, git_ref: &str) -> Result<Json, ForgeError> {
        check_number(id)?;
        self.github_only("워크플로 실행")?;
        let git_ref = git_ref.trim();
        if git_ref.starts_with('-') || git_ref.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(ForgeError::BadArgs(
                "브랜치·태그 이름이 올바르지 않아요".into(),
            ));
        }
        let mut args = Self::args(&["workflow", "run", &id.to_string()]);
        if !git_ref.is_empty() {
            args.extend(["--ref".into(), git_ref.to_string()]);
        }
        self.call(&args, WRITE_TIMEOUT)?;
        Ok(Json::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_tail_strips_colors_and_keeps_the_end() {
        let text = "a\r\n\u{1b}[31mred\u{1b}[0m\nb\nc\n\n";
        assert_eq!(log_tail(text, 2), "b\nc");
        assert_eq!(log_tail(text, 10), "a\nred\nb\nc");
        let long = "가".repeat(200_000);
        assert!(log_tail(&long, 5).len() <= 256 * 1024);
    }

    fn parse(text: &str) -> Json {
        beamlink_protocol::parse_json(text.as_bytes()).unwrap()
    }

    fn forge(kind: Kind) -> Forge {
        Forge {
            kind,
            host: if kind == Kind::GitHub {
                "github.com".into()
            } else {
                "git.example.com".into()
            },
            slug: "o/r".into(),
            login: (kind == Kind::Gitea).then(|| "example".into()),
            cli: PathBuf::from("/bin/echo"),
            root: PathBuf::from("/tmp"),
        }
    }

    #[test]
    fn remote_addresses_give_host_and_slug() {
        for url in [
            "https://github.com/owner/repo.git",
            "git@github.com:owner/repo.git",
            "ssh://git@github.com/owner/repo.git",
            "https://user@GitHub.com/owner/repo",
            "https://git.example.com:8443/group/sub/repo.git",
        ] {
            let (host, slug) = parse_remote(url).unwrap_or_else(|| panic!("{url}"));
            assert!(
                host == "github.com" || host == "git.example.com",
                "{url} → {host}"
            );
            assert!(slug == "owner/repo" || slug == "sub/repo", "{url} → {slug}");
        }
        for bad in [
            "",
            "/local/path",
            "https://github.com/only",
            "git@host:a/../../b",
            "https://h/o/\nr",
        ] {
            assert!(parse_remote(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn backend_follows_host_and_logins() {
        let gh = Some(PathBuf::from("/bin/gh"));
        let tea = Some(PathBuf::from("/bin/tea"));
        let logins = vec![("example".to_string(), "https://git.example.com".to_string())];
        let github = select(
            Path::new("/r"),
            "git@github.com:o/r.git",
            gh.clone(),
            tea.clone(),
            &logins,
        )
        .unwrap();
        assert_eq!((github.kind, github.login), (Kind::GitHub, None));
        let gitea = select(
            Path::new("/r"),
            "https://git.example.com/o/r.git",
            gh.clone(),
            tea.clone(),
            &logins,
        )
        .unwrap();
        assert_eq!(
            (gitea.kind, gitea.login.as_deref()),
            (Kind::Gitea, Some("example"))
        );
        assert_eq!(
            select(
                Path::new("/r"),
                "https://other.example/o/r",
                gh.clone(),
                tea.clone(),
                &logins
            )
            .unwrap_err(),
            ForgeError::NoLogin("other.example".into())
        );
        assert_eq!(
            select(
                Path::new("/r"),
                "git@github.com:o/r.git",
                None,
                tea.clone(),
                &logins
            )
            .unwrap_err(),
            ForgeError::NoCli("gh")
        );
        assert_eq!(
            select(
                Path::new("/r"),
                "https://git.example.com/o/r",
                gh,
                None,
                &logins
            )
            .unwrap_err(),
            ForgeError::NoCli("tea")
        );
        assert_eq!(
            select(Path::new("/r"), "", None, None, &[]).unwrap_err(),
            ForgeError::NoRemote
        );
    }

    #[test]
    fn github_pulls_normalize_to_one_shape() {
        let value = parse(
            r#"{"number":7,"title":"Fix","state":"OPEN","isDraft":true,
            "author":{"login":"kim"},"headRefName":"fix","baseRefName":"main","url":"https://x/7",
            "updatedAt":"2026-12-04T00:00:00Z","mergeStateStatus":"CLEAN","reviewDecision":"APPROVED",
            "statusCheckRollup":[{"conclusion":"SUCCESS","status":"COMPLETED"},{"status":"IN_PROGRESS"}],
            "body":"hello","mergeable":"MERGEABLE",
            "comments":[{"author":{"login":"lee"},"body":"ok","createdAt":"t1"}],
            "latestReviews":[{"author":{"login":"park"},"state":"APPROVED","body":"","submittedAt":"t2"}]}"#,
        );
        let pull = gh_pull(&value, true);
        assert_eq!(pull.get("number").and_then(Json::integer), Some(7));
        assert_eq!(pull.get("state").and_then(Json::as_str), Some("open"));
        assert_eq!(pull.get("draft"), Some(&Json::Bool(true)));
        assert_eq!(pull.get("author").and_then(Json::as_str), Some("kim"));
        assert_eq!(pull.get("mergeable"), Some(&Json::Bool(true)));
        assert_eq!(
            pull.get("checks")
                .and_then(|c| c.get("state"))
                .and_then(Json::as_str),
            Some("pending")
        );
        let comments = items(pull.get("comments"));
        assert_eq!(
            comments[0].get("author").and_then(Json::as_str),
            Some("lee")
        );
        let reviews = items(pull.get("reviews"));
        assert_eq!(reviews[0].get("created").and_then(Json::as_str), Some("t2"));
        // 목록 모양에는 본문·댓글이 없다.
        assert!(gh_pull(&value, false).get("body").is_none());
    }

    #[test]
    fn gitea_pulls_normalize_to_the_same_shape() {
        let list = parse(
            r#"{"index":"7","title":"WIP: Fix","state":"open","author":"kim",
            "url":"https://x/7","updated":"2026-12-04T00:00:00Z","base":"main","head":"fix"}"#,
        );
        let row = tea_pull(&list, false);
        assert_eq!(
            row.get("number").and_then(Json::integer),
            Some(7),
            "문자열 번호도 받는다"
        );
        assert_eq!(row.get("draft"), Some(&Json::Bool(true)));
        assert_eq!(row.get("state").and_then(Json::as_str), Some("open"));
        let detail = parse(
            r#"{"index":7,"title":"Fix","state":"closed","hasMerged":true,"user":"kim",
            "body":"b","url":"u","base":"main","head":"fix","mergeable":true,
            "comments":[{"author":"lee","body":"ok","created":"t1"}],
            "reviews":[{"reviewer":"park","state":"APPROVED","body":"","created":"t2"}]}"#,
        );
        let pull = tea_pull(&detail, true);
        assert_eq!(pull.get("state").and_then(Json::as_str), Some("merged"));
        assert_eq!(pull.get("author").and_then(Json::as_str), Some("kim"));
        assert_eq!(
            items(pull.get("reviews"))[0]
                .get("author")
                .and_then(Json::as_str),
            Some("park")
        );
        assert_eq!(pull.get("checks"), Some(&Json::Null));
    }

    #[test]
    fn runs_normalize_and_capabilities_differ() {
        let run = gh_run(&parse(
            r#"{"databaseId":42,"workflowName":"CI","displayTitle":"Fix","status":"completed",
            "conclusion":"failure","headBranch":"main","event":"push","url":"u","createdAt":"t","updatedAt":"t2",
            "number":9,"attempt":2}"#,
        ));
        assert_eq!(run.get("id").and_then(Json::integer), Some(42));
        assert_eq!(
            run.get("conclusion").and_then(Json::as_str),
            Some("failure")
        );
        let github = forge(Kind::GitHub).info();
        assert_eq!(github.get("runs"), Some(&Json::Bool(true)));
        let gitea = forge(Kind::Gitea);
        assert_eq!(gitea.info().get("runs"), Some(&Json::Bool(false)));
        for error in [
            gitea.runs(10, None).unwrap_err(),
            gitea.rerun(1, false).unwrap_err(),
            gitea.cancel(1).unwrap_err(),
            gitea.ready(1, false).unwrap_err(),
            gitea.update_branch(1, false).unwrap_err(),
        ] {
            assert_eq!(error.code(), "unsupported");
        }
    }

    #[test]
    fn bad_arguments_are_refused_before_running() {
        let github = forge(Kind::GitHub);
        assert_eq!(github.pull(0).unwrap_err().code(), "bad-args");
        assert_eq!(
            github.merge(1, "nope", false).unwrap_err().code(),
            "bad-args"
        );
        assert_eq!(github.pulls("weird", 10).unwrap_err().code(), "bad-args");
        assert_eq!(
            github
                .create("  ", "b", None, None, false)
                .unwrap_err()
                .code(),
            "bad-args"
        );
        assert_eq!(github.comment(1, " ").unwrap_err().code(), "bad-args");
        assert_eq!(github.rerun(0, false).unwrap_err().code(), "bad-args");
    }

    fn count(summary: &Json, key: &str) -> Option<i128> {
        summary.get(key).and_then(Json::integer)
    }

    /// gh statusCheckRollup 요약: 상태는 failed·pending·passed 로 센다.
    #[test]
    fn check_rollup_counts_runs_and_commit_statuses() {
        let rollup = parse(
            r#"[{"status":"COMPLETED","conclusion":"SUCCESS"},{"status":"IN_PROGRESS"},
            {"status":"COMPLETED","conclusion":"FAILURE"},{"state":"SUCCESS"}]"#,
        );
        let summary = checks_summary(Some(&rollup));
        assert_eq!(summary.get("state").and_then(Json::as_str), Some("failed"));
        assert_eq!(
            ["total", "passing", "failing", "pending", "count"].map(|k| count(&summary, k)),
            [Some(4), Some(2), Some(1), Some(1), Some(1)]
        );
        assert_eq!(checks_summary(Some(&parse("[]"))), Json::Null);
        assert_eq!(checks_summary(None), Json::Null);
        // 커밋 상태(StatusContext)만 있는 PR — 전에는 실패·진행 중도 통과로 셌다.
        let failing = checks_summary(Some(&parse(r#"[{"state":"SUCCESS"},{"state":"ERROR"}]"#)));
        assert_eq!(failing.get("state").and_then(Json::as_str), Some("failed"));
        let waiting = checks_summary(Some(&parse(r#"[{"state":"PENDING"},{"state":"SUCCESS"}]"#)));
        assert_eq!(
            (
                waiting.get("state").and_then(Json::as_str),
                count(&waiting, "count")
            ),
            (Some("pending"), Some(1))
        );
        let fine = checks_summary(Some(&parse(
            r#"[{"status":"COMPLETED","conclusion":"SKIPPED"},{"state":"success"}]"#,
        )));
        assert_eq!(
            (
                fine.get("state").and_then(Json::as_str),
                count(&fine, "count")
            ),
            (Some("passed"), Some(2))
        );
    }

    /// GitHub PR 의 작성자 로그인과 실패한 체크를 읽는다.
    #[test]
    fn github_pull_takes_author_login_and_failing_checks() {
        let pull = gh_pull(
            &parse(
                r#"{"number":3,"title":"T","author":{"login":"ada"},"state":"OPEN","mergeable":"CONFLICTING",
                "statusCheckRollup":[{"status":"COMPLETED","conclusion":"SUCCESS"},{"status":"COMPLETED","conclusion":"SUCCESS"},
                {"status":"COMPLETED","conclusion":"FAILURE"}]}"#,
            ),
            true,
        );
        assert_eq!(pull.get("author").and_then(Json::as_str), Some("ada"));
        assert_eq!(pull.get("state").and_then(Json::as_str), Some("open"));
        assert_eq!(pull.get("mergeable"), Some(&Json::Bool(false)));
        let checks = pull.get("checks").unwrap();
        assert_eq!(checks.get("state").and_then(Json::as_str), Some("failed"));
        assert_eq!(
            ["passing", "failing", "total"].map(|k| count(checks, k)),
            [Some(2), Some(1), Some(3)]
        );
    }
}
