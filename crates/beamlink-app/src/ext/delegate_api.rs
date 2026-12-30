//! 이슈·PR 을 에이전트에게 맡기기 — 앱 계층. 백엔드는 `beamlink_git::delegate`.
//!
//! 흐름: 페이지가 `delegate.prepare` 로 이슈 글·에이전트 id·모델·effort·덧붙일 지시를 보낸다 → 앱이 백그라운드에서 워크트리를
//! 만들고(리뷰는 그 폴더 그대로) 프롬프트를 조립해 실행 파일에 쓴 뒤, 새 세션에 넣을 명령을 **앱 안에만** 두고 일회용 토큰을
//! 돌려준다 → 페이지가 화면 동작 `deck.startAgent{token}` 으로 세션을 연다. 명령 틀은 페이지가 보낸 글이 아니라 에이전트 id 로
//! deck 저장소(`agents`)·내장 목록에서 다시 찾고 검사한다. 토큰은 한 번 쓰면 없어지고 5분이 지나면 버린다.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use beamlink_git::delegate::{self, IssueText, Prepared};
use beamlink_protocol::Json;

use super::bridge::BridgeError;

/// 세션 하나를 열 준비가 끝난 것.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub command: String,
    /// 세션을 시작할 폴더.
    pub dir: String,
    /// 사이드바 소속 폴더(워크트리 꼭대기 또는 그 폴더).
    pub folder: String,
    /// 문맥 root(그 프로젝트).
    pub root: String,
    /// 세션 이름(에이전트 이름).
    pub label: String,
    /// 만든 세션을 기억할 꼬리표(작성 도우미 실행 id — 노트 페이지가 그 세션 화면을 보고 답장한다).
    pub tag: Option<String>,
    /// 이슈 실행이면 `#번호 제목`(Agents 행 이름 — 별칭 다음, 에이전트 제목보다 앞).
    pub issue: Option<String>,
}

const TOKEN_LIFE: Duration = Duration::from_secs(300);
static LAUNCHES: Mutex<Option<HashMap<String, (Instant, Launch)>>> = Mutex::new(None);

pub(crate) fn new_token() -> String {
    use beamlink_host::RandomSource as _;
    let mut bytes = [0u8; 16];
    let _ = beamlink_host::SystemRandom.fill(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn keep(launch: Launch) -> String {
    let token = new_token();
    let mut guard = LAUNCHES.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    map.retain(|_, (at, _)| at.elapsed() < TOKEN_LIFE);
    map.insert(token.clone(), (Instant::now(), launch));
    token
}

/// 토큰의 준비물을 꺼낸다(한 번만).
pub fn take(token: &str) -> Option<Launch> {
    let mut guard = LAUNCHES.lock().unwrap_or_else(|e| e.into_inner());
    let (at, launch) = guard.as_mut()?.remove(token)?;
    (at.elapsed() < TOKEN_LIFE).then_some(launch)
}

fn s(text: &str) -> Json {
    Json::String(text.to_string())
}

fn text_of(value: &Json, key: &str) -> String {
    value
        .get(key)
        .and_then(Json::as_str)
        .unwrap_or_default()
        .to_string()
}

pub(crate) fn stored_agents() -> Json {
    super::storage::Storage::default_location()
        .and_then(|st| st.get(super::deck_api::OWNER, "agents").ok())
        .unwrap_or(Json::Null)
}

/// 에이전트 id → (이름, 명령 틀). 내장은 덮어쓴 명령이 있으면 그것, 사용자 에이전트는 `custom` 목록에서.
pub fn resolve(config: &Json, id: &str) -> Option<(String, String)> {
    if let Some(builtin) = delegate::agent(id) {
        let over = config
            .get("overrides")
            .and_then(|o| o.get(id))
            .and_then(Json::as_str)
            .filter(|c| delegate::check_template(c).is_ok());
        return Some((
            builtin.name.into(),
            over.unwrap_or(builtin.command).to_string(),
        ));
    }
    let Some(Json::Array(custom)) = config.get("custom") else {
        return None;
    };
    custom
        .iter()
        .find(|a| text_of(a, "id") == id)
        .map(|a| (text_of(a, "name"), text_of(a, "command")))
        .filter(|(name, _)| !name.trim().is_empty())
}

fn agents() -> Json {
    let list = delegate::AGENTS
        .iter()
        .map(|a| {
            let program = a.command.split_whitespace().next().unwrap_or_default();
            Json::Object(vec![
                ("id".into(), s(a.id)),
                ("name".into(), s(a.name)),
                ("command".into(), s(a.command)),
                (
                    "models".into(),
                    Json::Array(a.models.iter().map(|m| s(m)).collect()),
                ),
                (
                    "efforts".into(),
                    Json::Array(a.efforts.iter().map(|m| s(m)).collect()),
                ),
                (
                    "installed".into(),
                    Json::Bool(beamlink_git::run::locate(program).is_some()),
                ),
            ])
        })
        .collect();
    Json::Object(vec![
        ("builtin".into(), Json::Array(list)),
        ("defaultGuide".into(), s(delegate::DEFAULT_ISSUE_GUIDE)),
    ])
}

/// 이 Mac 에 설치된 내장 에이전트(id, 이름) — 라이브 캔버스가 새로 띄울 수 있는 것. 디스크를 보므로 백그라운드에서.
pub fn installed() -> Vec<(String, String)> {
    delegate::AGENTS
        .iter()
        .filter(|a| {
            let program = a.command.split_whitespace().next().unwrap_or_default();
            beamlink_git::run::locate(program).is_some()
        })
        .map(|a| (a.id.to_string(), a.name.to_string()))
        .collect()
}

/// `root` 폴더에서 그대로(워크트리 없이) `prompt` 로 시작하는 에이전트의 (이름, 명령). 라이브 캔버스가 쓴다.
pub fn launch_here(root: &str, agent: &str, prompt: &str) -> Result<(String, String), String> {
    let home = home().map_err(|e| e.message)?;
    let (name, template) = resolve(&stored_agents(), agent)
        .ok_or_else(|| crate::l10n::tr("No coding agent was found on this Mac."))?;
    delegate::check_template(&template)?;
    let dir = Path::new(root);
    let files = delegate::write_run_files(&home, dir, prompt, "", "").map_err(|e| e.to_string())?;
    Ok((name, delegate::launch_command(&template, dir, &files)))
}

fn issue_text(value: &Json) -> IssueText {
    let comments = match value.get("comments") {
        Some(Json::Array(items)) => items
            .iter()
            .take(200)
            .map(|c| (text_of(c, "author"), text_of(c, "body")))
            .collect(),
        _ => Vec::new(),
    };
    IssueText {
        source: text_of(value, "source"),
        title: text_of(value, "title"),
        url: text_of(value, "url"),
        body: text_of(value, "body"),
        comments,
        update_hint: text_of(value, "updateHint"),
    }
}

fn home() -> Result<PathBuf, BridgeError> {
    std::env::var("HOME")
        .ok()
        .filter(|h| h.starts_with('/'))
        .map(PathBuf::from)
        .ok_or_else(|| BridgeError::new("no-home", "HOME is not set"))
}

fn prepared_json(token: &str, prepared: &Prepared, branch: &str) -> Json {
    Json::Object(vec![
        ("token".into(), s(token)),
        ("dir".into(), s(&prepared.dir.display().to_string())),
        (
            "worktree".into(),
            s(&prepared.worktree.display().to_string()),
        ),
        ("branch".into(), s(branch)),
        ("reused".into(), Json::Bool(prepared.reused)),
        (
            "copied".into(),
            Json::Array(prepared.copied.iter().map(|c| s(c)).collect()),
        ),
    ])
}

/// `config` = deck 저장소 `agents`(시험에서는 직접 넘긴다).
pub fn prepare(root: &Path, home: &Path, config: &Json, args: &Json) -> Result<Json, BridgeError> {
    let id = text_of(args, "agent");
    let (label, template) =
        resolve(config, &id).ok_or_else(|| BridgeError::bad_args("unknown agent"))?;
    delegate::check_template(&template).map_err(|e| BridgeError::new("bad-agent", e))?;
    let model = text_of(args, "model");
    let effort = text_of(args, "effort");
    let extra = text_of(args, "extra");
    let git_error = |e: beamlink_git::GitError| BridgeError::new("git-failed", e.to_string());
    let (prepared, branch, prompt) = match text_of(args, "mode").as_str() {
        "issue" => {
            let issue = args
                .get("issue")
                .ok_or_else(|| BridgeError::bad_args("issue is required"))?;
            let mut text = issue_text(issue);
            // Linear 이슈면 outbox 를 등록하고 진행 알림을 그 파일로 받는다(키는 에이전트에 주지 않는다).
            if let Some(ident) = issue
                .get("linear")
                .and_then(Json::as_str)
                .map(str::trim)
                .filter(|i| !i.is_empty())
            {
                let relayed =
                    super::linear::with_client(|c| c.relay_target(ident)).and_then(|target| {
                        let storage = super::storage::Storage::default_location()
                            .ok_or_else(|| BridgeError::new("outbox-failed", "no state folder"))?;
                        let path = super::outbox::register(home, &storage, ident, &target)?;
                        Ok(super::outbox::instructions(&path, &target))
                    });
                if let Ok(hint) = relayed {
                    text.update_hint = hint;
                    super::outbox::ensure_relay();
                }
            }
            if text.title.trim().is_empty() {
                return Err(BridgeError::bad_args("issue.title is required"));
            }
            let tracker_branch = issue.get("trackerBranch").and_then(Json::as_str);
            let (branch, slug) =
                delegate::branch_for(tracker_branch, &text_of(issue, "number"), &text.title);
            let copy_env = !matches!(args.get("copyEnv"), Some(Json::Bool(false)));
            let prepared = delegate::prepare_worktree(root, home, &branch, &slug, copy_env)
                .map_err(git_error)?;
            let guide = text_of(args, "guide");
            let prompt = delegate::issue_prompt(&text, &prepared, &branch, root, &guide, &extra);
            (prepared, branch, prompt)
        }
        // PR 리뷰·수정(배포 화면 "에이전트에게 지시" — 수정은 2026-12-14): 둘 다 그 폴더에서.
        mode @ ("review" | "prfix") => {
            let pr = args
                .get("review")
                .ok_or_else(|| BridgeError::bad_args("review is required"))?;
            let number = pr
                .get("number")
                .and_then(Json::integer)
                .filter(|n| *n > 0)
                .ok_or_else(|| BridgeError::bad_args("review.number is required"))?;
            let prompt = if mode == "prfix" {
                delegate::pr_fix_prompt(
                    &text_of(pr, "source"),
                    &text_of(pr, "title"),
                    &text_of(pr, "url"),
                    number as u64,
                    &text_of(pr, "head"),
                    &text_of(pr, "base"),
                    &extra,
                )
            } else {
                delegate::review_prompt(
                    &text_of(pr, "source"),
                    &text_of(pr, "title"),
                    &text_of(pr, "url"),
                    number as u64,
                    &extra,
                )
            };
            let here = Prepared {
                dir: root.to_path_buf(),
                worktree: root.to_path_buf(),
                reused: true,
                copied: Vec::new(),
            };
            (here, String::new(), prompt)
        }
        // 실패한 Actions 실행 고치기("에이전트로 수정"): 그 폴더에서, 실패 로그는 앱이 gh 로 다시 읽는다.
        "fix" => {
            let run = args
                .get("fix")
                .ok_or_else(|| BridgeError::bad_args("fix is required"))?;
            let id = super::forge_api::number_arg(run, "id")?;
            let backend = beamlink_git::forge::detect(root).map_err(super::forge_api::error)?;
            let log = backend
                .run_failed_log(id, 150)
                .map_err(super::forge_api::error)?;
            let prompt = delegate::fix_prompt(
                &text_of(run, "source"),
                &text_of(run, "workflow"),
                &text_of(run, "branch"),
                &text_of(run, "url"),
                &log,
                &extra,
            );
            let here = Prepared {
                dir: root.to_path_buf(),
                worktree: root.to_path_buf(),
                reused: true,
                copied: Vec::new(),
            };
            (here, String::new(), prompt)
        }
        _ => {
            return Err(BridgeError::bad_args(
                "mode must be issue, review, prfix or fix",
            ));
        }
    };
    let files =
        delegate::write_run_files(home, &prepared.dir, &prompt, &model, &effort).map_err(|e| {
            BridgeError::new("io-failed", format!("could not write the agent files: {e}"))
        })?;
    let command = delegate::launch_command(&template, &prepared.dir, &files);
    let issue = args
        .get("issue")
        .filter(|_| text_of(args, "mode") == "issue")
        .map(|i| issue_row_name(&text_of(i, "number"), &text_of(i, "title")))
        .filter(|n| !n.is_empty());
    let token = keep(Launch {
        command,
        dir: prepared.dir.display().to_string(),
        folder: prepared.worktree.display().to_string(),
        root: root.display().to_string(),
        label,
        tag: None,
        issue,
    });
    Ok(prepared_json(&token, &prepared, &branch))
}

/// Agents 행 이름: 번호(숫자면 `#` 붙임)와 제목, 한 줄 80자까지.
pub fn issue_row_name(number: &str, title: &str) -> String {
    let number = number.trim().trim_start_matches('#');
    let number = if !number.is_empty() && number.chars().all(|c| c.is_ascii_digit()) {
        format!("#{number}")
    } else {
        number.to_string()
    };
    let title: String = title.split_whitespace().collect::<Vec<_>>().join(" ");
    [number, title]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(80)
        .collect()
}

/// verb 하나(막는다 — 호스트가 백그라운드에서 부른다).
pub fn dispatch(root: &Path, verb: &str, args: &Json) -> Result<Json, BridgeError> {
    match verb {
        "delegate.agents" => Ok(agents()),
        "delegate.prepare" => prepare(root, &home()?, &stored_agents(), args),
        other => Err(BridgeError::unknown_verb(other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json(text: &str) -> Json {
        beamlink_protocol::parse_json(text.as_bytes()).unwrap()
    }

    #[test]
    fn issue_rows_are_named_by_number_and_title() {
        assert_eq!(
            issue_row_name("3", "App  crashes\non launch"),
            "#3 App crashes on launch"
        );
        assert_eq!(issue_row_name("#12", "x"), "#12 x");
        assert_eq!(issue_row_name("ACM-7", "Crash"), "ACM-7 Crash");
        assert_eq!(issue_row_name("", ""), "");
        assert_eq!(issue_row_name("1", &"a".repeat(200)).chars().count(), 80);
    }

    #[test]
    fn agents_resolve_from_builtin_overrides_and_custom() {
        let config = json(
            r#"{"overrides":{"codex":"codex2 \"$(cat {file})\"","gemini":"no file"},
                "custom":[{"id":"c-1","name":"Mine","command":"mine {file}"}]}"#,
        );
        assert_eq!(
            resolve(&config, "codex").unwrap().1,
            r#"codex2 "$(cat {file})""#
        );
        assert_eq!(
            resolve(&config, "gemini").unwrap().1,
            delegate::agent("gemini").unwrap().command,
            "{{file}} 이 없는 덮어쓰기는 무시"
        );
        assert_eq!(
            resolve(&config, "c-1").unwrap(),
            ("Mine".into(), "mine {file}".into())
        );
        assert!(resolve(&config, "nope").is_none());
        assert!(resolve(&Json::Null, "claude").is_some());
    }

    #[test]
    fn review_prepares_a_token_once_and_bad_input_stops_early() {
        let dir = std::env::temp_dir().join(format!("bl-delegate-api-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let root = Path::new("/w/proj");
        let args = json(
            r#"{"mode":"review","agent":"claude","model":"opus","review":{"number":7,"title":"Fix","url":"u","source":"o/r"}}"#,
        );
        let answer = prepare(root, &dir, &Json::Null, &args).unwrap();
        let token = answer
            .get("token")
            .and_then(Json::as_str)
            .unwrap()
            .to_string();
        assert_eq!(token.len(), 32);
        let launch = take(&token).unwrap();
        assert!(
            launch.command.starts_with("cd '/w/proj' && ") && launch.command.contains("claude ")
        );
        assert_eq!(
            (launch.dir.as_str(), launch.label.as_str()),
            ("/w/proj", "Claude Code")
        );
        assert!(take(&token).is_none(), "한 번만");
        let task = std::fs::read_dir(dir.join(".local/share/deck/run"))
            .unwrap()
            .count();
        assert_eq!(task, 2);
        for bad in [
            r#"{"mode":"review","agent":"nope","review":{"number":1}}"#,
            r#"{"mode":"review","agent":"claude","review":{"number":0}}"#,
            r#"{"mode":"other","agent":"claude"}"#,
            r#"{"mode":"issue","agent":"claude","issue":{"title":" "}}"#,
        ] {
            assert_eq!(
                prepare(root, &dir, &Json::Null, &json(bad))
                    .unwrap_err()
                    .code,
                "bad-args",
                "{bad}"
            );
        }
        let config =
            json(r#"{"custom":[{"id":"c-1","name":"Bad","command":"two\nlines {file}"}]}"#);
        let bad = json(r#"{"mode":"review","agent":"c-1","review":{"number":1}}"#);
        assert_eq!(
            prepare(root, &dir, &config, &bad).unwrap_err().code,
            "bad-agent"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
