//! 내장 deck 페이지의 요청 → 백엔드. 저장소 폴더는 표면 문맥(`root`)에서만 — 페이지는 고르지 못한다.
//!
//! 브랜치 정리(`cleanup.list`·`cleanup.delete`). 지우기는 되돌리기 어렵고(원격은 바깥에도 보인다)
//! 확인 시트를 거친다. 항목마다 고를 때 본 팁이 그대로일 때만 지운다(`delete_if_unchanged`).
//! 노트(`notes.*`, [`super::notes`]). 노트 휴지통은 되돌릴 수 있어 묻지 않는다.
//! GitHub·Gitea 이슈(`issues.*` → `beamlink-git::forge`). PR 과 같은 확인 규칙 — 닫기·댓글만 묻고
//! 목록·상세·폼 제출(만들기)·다시 열기는 묻지 않는다.
//! Linear(`linear.*` → [`super::linear`]). 댓글만 묻는다(바깥에 남고 되돌리기 어렵다). 상태 바꾸기는 원클릭
//! (되돌릴 수 있다). 키는 키체인에만 — 페이지는 키를 받지 못한다.
//! 이슈 지우기(`issues.delete`·`linear.delete`)는 페이지가 번호와 제목을 보여 주며 매번 묻는다. 앱 확인 시트는 "항상
//! 허용"을 기억해 다음부터 묻지 않고 지울 수 있어 쓰지 않는다.

use std::path::Path;

use beamlink_git::Git;
use beamlink_protocol::Json;

use super::bridge::BridgeError;
use super::gate::Action;
use crate::l10n::{tr, trf};

pub const OWNER: &str = "deck";

/// 이 계층이 받는 verb(`storage.*` 등 공통 verb 는 호스트의 범용 처리로 간다).
pub fn handles(verb: &str) -> bool {
    verb.starts_with("cleanup.")
        || verb.starts_with("notes.")
        || verb.starts_with("issues.")
        || verb.starts_with("linear.")
        || verb.starts_with("delegate.")
        || verb.starts_with("helper.")
        || verb == "subagent.read"
        || verb.starts_with("kakao.")
        || matches!(
            verb,
            "deck.openUrl" | "deck.startAgent" | "deck.focusAgent" | "deck.newIssue"
        )
        || matches!(
            verb,
            "deck.agentSend" | "deck.agentKey" | "deck.agentRefresh" | "deck.agentOpen" | "deck.agentEnd"
        )
        // 노트 실시간 전사.
        || verb == "deck.voiceLive"
        // Deploys 탭은 git 패널과 같은 포지 계층을 쓴다.
        || super::forge_api::handles(verb)
}

/// 끝난 뒤 알릴 일(주인, 이벤트) — 브랜치를 지웠으면 git 표면들, 노트를 바꿨으면 다른 deck 표면들.
pub fn event_after(verb: &str) -> Option<(&'static str, &'static str)> {
    match verb {
        "cleanup.delete" => Some((super::git_api::OWNER, "git.changed")),
        "notes.save" | "notes.trash" => Some((OWNER, "notes.changed")),
        "kakao.linearCreate" => Some((OWNER, "issues.changed")),
        "issues.create" | "issues.close" | "issues.reopen" | "issues.comment" | "linear.create"
        | "linear.setState" | "linear.setAssignee" | "linear.comment" | "issues.delete"
        | "linear.delete" => Some((OWNER, "issues.changed")),
        "linear.setKey" | "linear.clearKey" => Some((OWNER, "linear.keyChanged")),
        // 포지(PR·실행)를 바꿨으면 git 패널도 다시 읽게 git 표면들에 알린다.
        v if super::forge_api::handles(v) && !super::forge_api::is_read(v) => {
            Some((super::git_api::OWNER, "git.changed"))
        }
        _ => None,
    }
}

/// 노트 폴더로 받는 값인가: 절대 경로나 `~/…`, 한 줄, `..` 없음(`notes.root`).
pub fn valid_notes_root(value: &str) -> bool {
    let value = value.trim();
    (value.starts_with('/') || value.starts_with("~/"))
        && !value.chars().any(char::is_control)
        && !value.split('/').any(|p| p == "..")
}

/*
 * 노트 폴더 설정 (`notes.root`)
 *
 * 변경 전 정책 - 노트 폴더는 늘 `~/.deck/notes` 였다.
 * 변경 후 정책 - deck 저장소 `notes.root` 에 절대 경로나 `~/…` 가 있으면 그 폴더, 없거나 이상하면 기본 폴더.
 * 변경 이유 - 노트를 다른 폴더(동기화 폴더 등)에 둘 수 있게.
 * 영향 범위 - 노트 목록·읽기·쓰기·빠른 메모·작성 도우미가 넘기는 노트 경로. 옛 폴더의 노트는 옮기지 않는다.
 */
pub(crate) fn notes_root(home: &str) -> std::path::PathBuf {
    let configured = super::storage::Storage::default_location()
        .and_then(|st| st.get(OWNER, "notes.root").ok())
        .and_then(|v| v.as_str().map(str::trim).map(str::to_string))
        .filter(|v| valid_notes_root(v));
    super::notes::resolve_root(
        configured.as_deref().unwrap_or(super::notes::DEFAULT_ROOT),
        home,
    )
}

/// 노트 저장소(설정한 폴더, 빠른 메모 제목은 앱 언어).
pub(crate) fn notes_store() -> super::notes::Store {
    let home = std::env::var("HOME").unwrap_or_default();
    super::notes::Store {
        root: notes_root(&home),
        quick_title: crate::l10n::tr("Quick Memo"),
    }
}

/// GitHub·Gitea 이슈. 인자를 먼저 검사해 잘못된 요청은 CLI 를 부르기 전에 거절한다.
fn issues(root: &Path, verb: &str, args: &Json) -> Result<Json, BridgeError> {
    use super::forge_api::{error, limit, number_arg, text_arg};
    let number = if matches!(verb, "issues.list" | "issues.create") {
        0
    } else {
        number_arg(args, "number")?
    };
    let labels: Vec<String> = match args.get("labels") {
        Some(Json::Array(items)) => items
            .iter()
            .filter_map(Json::as_str)
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect(),
        _ => Vec::new(),
    };
    let title = if verb == "issues.create" {
        text_arg(args, "title")?
    } else {
        ""
    };
    let body = if verb == "issues.comment" {
        text_arg(args, "body")?
    } else {
        ""
    };
    let backend = beamlink_git::forge::detect(root).map_err(error)?;
    match verb {
        "issues.list" => backend
            .issues_matching(
                args.get("state").and_then(Json::as_str).unwrap_or("open"),
                limit(args, 50),
                args.get("search").and_then(Json::as_str),
            )
            .map_err(error),
        "issues.detail" => backend.issue(number).map_err(error),
        "issues.create" => backend
            .issue_create_as(
                title,
                args.get("body").and_then(Json::as_str).unwrap_or(""),
                &labels,
                matches!(args.get("assignMe"), Some(Json::Bool(true))),
            )
            .map_err(error),
        "issues.close" => backend.issue_set_open(number, false).map_err(error),
        "issues.reopen" => backend.issue_set_open(number, true).map_err(error),
        "issues.comment" => backend.issue_comment(number, body).map_err(error),
        "issues.delete" => backend.issue_delete(number).map_err(error),
        other => Err(BridgeError::unknown_verb(other)),
    }
}

/// XITA 하위 작업 하나(과제·상태·보고). id 는 세션 id 형태만 받아 `~/.xita/sessions` 밖을 읽지 못한다.
fn subagent_read(args: &Json) -> Result<Json, BridgeError> {
    use crate::workspace::model::subagents;
    let arg = |key: &str| args.get(key).and_then(Json::as_str).unwrap_or_default();
    let (parent, child) = (arg("parent"), arg("child"));
    if !subagents::is_session_id(parent) || !subagents::is_session_id(child) {
        return Err(BridgeError::bad_args(
            "parent and child must be session ids",
        ));
    }
    let home = std::env::var("HOME").unwrap_or_default();
    let detail = subagents::read(
        &subagents::sessions_dir(&home),
        parent,
        child,
        subagents::now_secs(),
    )
    .ok_or_else(|| BridgeError::new("not-found", "no such subagent"))?;
    let s = |t: &str| Json::String(t.to_string());
    Ok(Json::Object(vec![
        ("description".into(), s(&detail.description)),
        ("kind".into(), s(&detail.kind)),
        ("prompt".into(), s(&detail.prompt)),
        ("working".into(), Json::Bool(detail.working)),
        ("done".into(), Json::Bool(detail.done)),
        ("report".into(), s(&detail.report)),
    ]))
}

fn file_arg(args: &Json) -> Result<&str, BridgeError> {
    args.get("file")
        .and_then(Json::as_str)
        .ok_or_else(|| BridgeError::bad_args("file is required"))
}

/// 지울 항목 하나(페이지가 목록에서 받은 그대로 돌려준다).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub name: String,
    pub remote: bool,
    pub sha: String,
}

fn targets(args: &Json) -> Result<Vec<Target>, BridgeError> {
    let Some(Json::Array(items)) = args.get("items") else {
        return Err(BridgeError::bad_args("items must be a list"));
    };
    if items.is_empty() || items.len() > 500 {
        return Err(BridgeError::bad_args("items must have 1..=500 entries"));
    }
    items
        .iter()
        .map(|item| {
            Some(Target {
                name: item.get("name")?.as_str()?.to_string(),
                remote: matches!(item.get("remote"), Some(Json::Bool(true))),
                sha: item.get("sha")?.as_str()?.to_string(),
            })
        })
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| BridgeError::bad_args("each item needs name and sha"))
}

/// 확인이 필요한 요청.
pub fn confirmation(root: &Path, verb: &str, args: &Json) -> Option<Action> {
    // Deploys 의 머지·닫기·댓글·실행 취소는 git 패널과 같은 확인(같은 기억)을 쓴다.
    if super::forge_api::handles(verb) {
        return super::forge_api::confirmation(root, verb, args);
    }
    let action = |kind: &str, summary: String| Action {
        owner: OWNER.into(),
        kind: kind.into(),
        target: root.display().to_string(),
        summary,
    };
    match verb {
        "issues.close" => {
            let number = args.get("number")?.integer()?.to_string();
            return Some(action("issue.close", trf("Close issue #%@?", &[&number])));
        }
        "issues.comment" => {
            let number = args.get("number")?.integer()?.to_string();
            return Some(action(
                "issue.comment",
                trf("Post this comment on issue #%@?", &[&number]),
            ));
        }
        "linear.comment" => {
            let id = args.get("id")?.as_str()?.to_string();
            return Some(action(
                "linear.comment",
                trf("Post this comment on %@ in Linear?", &[&id]),
            ));
        }
        // KakaoTalk: 대화를 AI 로 보내기·Linear 에 올리기·CLI 내려받아 설치는 바깥으로 나가는 일이라 묻는다.
        "kakao.compose" => {
            let count = match args.get("messages") {
                Some(Json::Array(items)) => items.len(),
                _ => 0,
            }
            .to_string();
            return Some(action(
                "send.kakao",
                trf(
                    "Send %@ KakaoTalk messages to the AI to draft the issue?",
                    &[&count],
                ),
            ));
        }
        "kakao.linearCreate" => {
            return Some(action("linear.create", tr("Create this issue in Linear?")));
        }
        "kakao.install" => {
            return Some(action(
                "kakao.install",
                tr("Download and install the kakao-linear command-line tool?"),
            ));
        }
        "cleanup.delete" => {}
        _ => return None,
    }
    let items = targets(args).ok()?;
    let total = items.len().to_string();
    let remote = items.iter().filter(|t| t.remote).count();
    let summary = if remote > 0 {
        let remote = remote.to_string();
        trf(
            "Delete %@ merged branches, %@ of them on origin?",
            &[&total, &remote],
        )
    } else {
        trf("Delete %@ merged branches?", &[&total])
    };
    Some(Action {
        owner: OWNER.into(),
        kind: "branch.delete".into(),
        target: root.display().to_string(),
        summary,
    })
}

fn git_error(error: beamlink_git::GitError) -> BridgeError {
    BridgeError::new("git-failed", error.to_string())
}

/// verb 하나(막는다 — 호스트가 백그라운드에서 부른다).
pub fn dispatch(root: &Path, verb: &str, args: &Json) -> Result<Json, BridgeError> {
    match verb {
        "cleanup.list" => {
            let git = Git::new(root);
            let use_pulls = !matches!(args.get("pulls"), Some(Json::Bool(false)));
            let found = git.cleanup_candidates(use_pulls).map_err(git_error)?;
            Ok(Json::Array(found.iter().map(|c| c.to_json()).collect()))
        }
        "cleanup.delete" => {
            let items = targets(args)?;
            let git = Git::new(root);
            let results = items
                .iter()
                .map(|t| {
                    let outcome = git.delete_if_unchanged(&t.name, t.remote, &t.sha);
                    let mut fields = vec![
                        ("name".to_string(), Json::String(t.name.clone())),
                        ("remote".to_string(), Json::Bool(t.remote)),
                        ("ok".to_string(), Json::Bool(outcome.is_ok())),
                    ];
                    if let Err(e) = outcome {
                        fields.push(("error".to_string(), Json::String(e.to_string())));
                    }
                    Json::Object(fields)
                })
                .collect();
            Ok(Json::Array(results))
        }
        "issues.info" => super::forge_api::info(root),
        v if v.starts_with("linear.") => super::linear::dispatch(v, args),
        v if super::forge_api::handles(v) => super::forge_api::dispatch(root, v, args),
        v if v.starts_with("delegate.") => super::delegate_api::dispatch(root, v, args),
        v if v.starts_with("helper.") => super::helper::dispatch(root, v, args),
        "subagent.read" => subagent_read(args),
        v if v.starts_with("kakao.") => super::kakao::dispatch(v, args),
        "issues.list" | "issues.detail" | "issues.create" | "issues.close" | "issues.reopen"
        | "issues.comment" | "issues.delete" => issues(root, verb, args),
        "notes.list" => Ok(Json::Array(notes_store().list())),
        "notes.load" => notes_store()
            .load(file_arg(args)?)
            .map(|note| super::notes::note_json(&note)),
        "notes.save" => {
            let note = super::notes::note_from(args.get("note").unwrap_or(&Json::Null))?;
            notes_store()
                .save(note)
                .map(|note| super::notes::note_json(&note))
        }
        "notes.trash" => {
            let mover = |path: &Path| beamlink_host::macos::trash_item(&path.display().to_string());
            notes_store()
                .trash(file_arg(args)?, mover)
                .map(|_| Json::Null)
        }
        other => Err(BridgeError::unknown_verb(other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(text: &str) -> Json {
        beamlink_protocol::parse_json(text.as_bytes()).unwrap()
    }

    #[test]
    fn delete_asks_first_and_counts_remote_branches() {
        let root = Path::new("/r");
        let local = confirmation(
            root,
            "cleanup.delete",
            &args(r#"{"items":[{"name":"a","sha":"abcdef1"}]}"#),
        )
        .unwrap();
        assert_eq!(
            (
                local.owner.as_str(),
                local.kind.as_str(),
                local.target.as_str()
            ),
            ("deck", "branch.delete", "/r")
        );
        assert!(local.summary.contains('1'));
        let both = confirmation(
            root,
            "cleanup.delete",
            &args(r#"{"items":[{"name":"a","sha":"abcdef1"},{"name":"a","remote":true,"sha":"abcdef1"}]}"#),
        )
        .unwrap();
        assert!(
            both.summary.contains('2') && both.summary.contains('1'),
            "{}",
            both.summary
        );
        assert!(confirmation(root, "cleanup.list", &Json::Null).is_none());
        assert!(
            confirmation(root, "cleanup.delete", &args(r#"{"items":[]}"#)).is_none(),
            "잘못된 요청은 묻지 않고 dispatch 가 거절"
        );
    }

    #[test]
    fn issue_writes_ask_like_pull_requests_and_bad_args_stop_early() {
        let root = Path::new("/r");
        let close = confirmation(root, "issues.close", &args(r#"{"number":3}"#)).unwrap();
        assert_eq!(
            (close.owner.as_str(), close.kind.as_str()),
            ("deck", "issue.close")
        );
        assert!(close.summary.contains('3'));
        let comment =
            confirmation(root, "issues.comment", &args(r#"{"number":3,"body":"x"}"#)).unwrap();
        assert_eq!(comment.kind, "issue.comment");
        for verb in [
            "issues.list",
            "issues.detail",
            "issues.create",
            "issues.reopen",
        ] {
            assert!(
                confirmation(root, verb, &args(r#"{"number":3}"#)).is_none(),
                "{verb}"
            );
        }
        assert_eq!(
            event_after("issues.close"),
            Some(("deck", "issues.changed"))
        );
        assert_eq!(event_after("issues.list"), None);
        assert!(handles("issues.list") && handles("deck.openUrl"));
        // 저장소·CLI 를 건드리기 전에 거절한다(/tmp 에는 origin 이 없지만 인자 오류가 먼저).
        let tmp = Path::new("/tmp");
        assert_eq!(
            dispatch(tmp, "issues.detail", &args("{}"))
                .unwrap_err()
                .code,
            "bad-args"
        );
        assert_eq!(
            dispatch(tmp, "issues.create", &args("{}"))
                .unwrap_err()
                .code,
            "bad-args"
        );
        assert_eq!(
            dispatch(tmp, "issues.comment", &args(r#"{"number":1}"#))
                .unwrap_err()
                .code,
            "bad-args"
        );
    }

    #[test]
    fn deploys_reuse_the_forge_layer_and_its_confirmations() {
        let root = Path::new("/r");
        assert!(
            handles("pr.diff")
                && handles("runs.jobs")
                && handles("releases.list")
                && handles("workflows.list")
        );
        let merge = confirmation(root, "pr.merge", &args(r#"{"number":7}"#)).unwrap();
        assert_eq!(
            (merge.owner.as_str(), merge.kind.as_str()),
            ("git", "pr.merge"),
            "git 패널과 같은 확인·기억"
        );
        assert!(confirmation(root, "pr.diff", &args(r#"{"number":7}"#)).is_none());
        assert!(confirmation(root, "runs.rerun", &args(r#"{"id":7}"#)).is_none());
        assert_eq!(event_after("pr.merge"), Some(("git", "git.changed")));
        assert_eq!(event_after("pr.files"), None);
        let tmp = Path::new("/tmp");
        assert_eq!(
            dispatch(tmp, "pr.files", &args("{}")).unwrap_err().code,
            "bad-args"
        );
        assert_eq!(
            dispatch(tmp, "runs.jobs", &args("{}")).unwrap_err().code,
            "bad-args"
        );
    }

    #[test]
    fn bad_items_are_refused() {
        let root = Path::new("/tmp");
        for text in [r#"{}"#, r#"{"items":[]}"#, r#"{"items":[{"name":"a"}]}"#] {
            assert_eq!(
                dispatch(root, "cleanup.delete", &args(text))
                    .unwrap_err()
                    .code,
                "bad-args",
                "{text}"
            );
        }
        assert_eq!(
            dispatch(root, "cleanup.nope", &Json::Null)
                .unwrap_err()
                .code,
            "unknown-verb"
        );
        assert_eq!(event_after("cleanup.delete"), Some(("git", "git.changed")));
        assert_eq!(event_after("notes.save"), Some(("deck", "notes.changed")));
        assert_eq!(event_after("cleanup.list"), None);
        assert!(handles("notes.list") && handles("cleanup.list") && !handles("storage.get"));
        assert_eq!(
            dispatch(root, "notes.load", &Json::Null).unwrap_err().code,
            "bad-args"
        );
        assert_eq!(
            dispatch(root, "notes.load", &args(r#"{"file":"../x.md"}"#))
                .unwrap_err()
                .code,
            "bad-path"
        );
    }
}
