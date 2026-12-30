//! 내장 git 페이지의 포지 요청(`forge.*`·`pr.*`·`runs.*`) → `beamlink-git::forge`.
//!
//! 저장소는 git 패널과 같이 앱이 정한 문맥 폴더에서 찾는다(페이지가 고르지 못한다). 되돌리기 어렵거나 바깥으로
//! 보내는 작업만 확인 시트를 거친다: 머지·닫기·댓글·실행 취소. 목록·상세·만들기·체크아웃·초안 전환·
//! 브랜치 업데이트·다시 돌리기는 단추로 시킨 작업이라 묻지 않는다.

use std::path::Path;

use beamlink_git::forge::{self, ForgeError};
use beamlink_protocol::Json;

use super::bridge::BridgeError;
use super::gate::Action;
use crate::l10n::trf;

/// 이 계층이 받는 verb 인가.
pub fn handles(verb: &str) -> bool {
    verb.starts_with("pr.")
        || verb.starts_with("runs.")
        || verb.starts_with("forge.")
        || verb.starts_with("releases.")
        || verb.starts_with("workflows.")
}

/// 읽기만 하는 요청(다른 표면에 알리지 않는다).
pub fn is_read(verb: &str) -> bool {
    matches!(
        verb,
        "forge.info"
            | "pr.list"
            | "pr.detail"
            | "pr.files"
            | "pr.diff"
            | "runs.list"
            | "runs.jobs"
            | "runs.failedLog"
            | "runs.jobLog"
            | "releases.list"
            | "workflows.list"
    )
}

pub(super) fn error(error: ForgeError) -> BridgeError {
    BridgeError::new(error.code(), error.to_string())
}

pub(super) fn number_arg(args: &Json, key: &str) -> Result<u64, BridgeError> {
    args.get(key)
        .and_then(Json::integer)
        .and_then(|value| u64::try_from(value).ok())
        .filter(|value| *value > 0)
        .ok_or_else(|| BridgeError::bad_args(format!("{key} must be a positive number")))
}

pub(super) fn text_arg<'a>(args: &'a Json, key: &str) -> Result<&'a str, BridgeError> {
    args.get(key)
        .and_then(Json::as_str)
        .ok_or_else(|| BridgeError::bad_args(format!("{key} is required")))
}

fn optional(args: &Json, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Json::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(str::to_string)
}

fn flag(args: &Json, key: &str) -> bool {
    matches!(args.get(key), Some(Json::Bool(true)))
}

pub(super) fn limit(args: &Json, default: usize) -> usize {
    args.get("limit")
        .and_then(Json::integer)
        .map_or(default, |value| value.clamp(1, 100) as usize)
}

/// 연결 정보. 포지가 없으면 오류 대신 `backend: null` 과 이유를 돌려준다(페이지가 안내를 보인다).
pub(super) fn info(root: &Path) -> Result<Json, BridgeError> {
    match forge::detect(root) {
        Ok(backend) => Ok(backend.info()),
        Err(reason) => Ok(Json::Object(vec![
            ("backend".into(), Json::Null),
            ("reason".into(), Json::String(reason.code().into())),
            ("message".into(), Json::String(reason.to_string())),
        ])),
    }
}

/// 확인이 필요한 요청.
pub fn confirmation(root: &Path, verb: &str, args: &Json) -> Option<Action> {
    let repo = root.display().to_string();
    let action = |kind: &str, summary: String| Action {
        owner: super::git_api::OWNER.into(),
        kind: kind.into(),
        target: repo.clone(),
        summary,
    };
    match verb {
        "pr.merge" => {
            let number = args.get("number")?.integer()?.to_string();
            Some(action(
                "pr.merge",
                trf("Merge pull request #%@?", &[&number]),
            ))
        }
        "pr.close" => {
            let number = args.get("number")?.integer()?.to_string();
            Some(action(
                "pr.close",
                trf("Close pull request #%@?", &[&number]),
            ))
        }
        "pr.comment" => {
            let number = args.get("number")?.integer()?.to_string();
            Some(action(
                "pr.comment",
                trf("Post this comment on pull request #%@?", &[&number]),
            ))
        }
        "runs.cancel" => Some(action("runs.cancel", trf("Cancel this workflow run?", &[]))),
        // 배포 화면(2026-12-14): 리뷰 제출은 바깥에 남고, 워크플로 실행은 실제 배포가 일어날 수 있어 묻는다.
        "pr.review" => {
            let number = args.get("number")?.integer()?.to_string();
            let summary = match args.get("event").and_then(Json::as_str)? {
                "approve" => trf("Approve pull request #%@?", &[&number]),
                "request-changes" => trf("Request changes on pull request #%@?", &[&number]),
                _ => trf("Post this review comment on pull request #%@?", &[&number]),
            };
            Some(action("pr.review", summary))
        }
        "workflows.run" => {
            let id = args.get("id")?.integer()?.to_string();
            let name = args
                .get("name")
                .and_then(Json::as_str)
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map_or(id, str::to_string);
            let git_ref = args
                .get("ref")
                .and_then(Json::as_str)
                .map(str::trim)
                .filter(|r| !r.is_empty());
            Some(action(
                "workflows.run",
                match git_ref {
                    Some(git_ref) => trf(
                        "Run workflow %@ on %@? A deploy workflow really deploys.",
                        &[&name, git_ref],
                    ),
                    None => trf(
                        "Run workflow %@ on the default branch? A deploy workflow really deploys.",
                        &[&name],
                    ),
                },
            ))
        }
        _ => None,
    }
}

/// verb 하나를 처리한다(막는다 — 호스트가 백그라운드에서 부른다).
pub fn dispatch(root: &Path, verb: &str, args: &Json) -> Result<Json, BridgeError> {
    if verb == "forge.info" {
        return info(root);
    }
    // 모르는 verb 는 저장소를 건드리기 전에 거절한다.
    const VERBS: &[&str] = &[
        "pr.list",
        "pr.detail",
        "pr.create",
        "pr.merge",
        "pr.close",
        "pr.reopen",
        "pr.ready",
        "pr.updateBranch",
        "pr.checkout",
        "pr.comment",
        "runs.list",
        "runs.rerun",
        "runs.cancel",
        // Deploys — GitHub 만.
        "pr.files",
        "pr.diff",
        "runs.jobs",
        "releases.list",
        "workflows.list",
        // 실행 라이브 뷰·"에이전트로 수정".
        "runs.failedLog",
        "runs.jobLog",
        // 배포 화면 리뷰 제출·워크플로 실행(2026-12-14).
        "pr.review",
        "workflows.run",
    ];
    if !VERBS.contains(&verb) {
        return Err(BridgeError::unknown_verb(verb));
    }
    // 인자를 먼저 검사한다 — 잘못된 요청은 CLI·저장소를 건드리기 전에 거절한다.
    let needs_number = verb.starts_with("pr.") && !matches!(verb, "pr.list" | "pr.create");
    let number = if needs_number {
        number_arg(args, "number")?
    } else {
        0
    };
    let run_id = if matches!(
        verb,
        "runs.rerun"
            | "runs.cancel"
            | "runs.jobs"
            | "runs.failedLog"
            | "runs.jobLog"
            | "workflows.run"
    ) {
        number_arg(args, "id")?
    } else {
        0
    };
    let title = if verb == "pr.create" {
        text_arg(args, "title")?.to_string()
    } else {
        String::new()
    };
    let comment = if verb == "pr.comment" {
        text_arg(args, "body")?.to_string()
    } else {
        String::new()
    };
    let backend = forge::detect(root).map_err(error)?;
    match verb {
        "pr.list" => backend
            .pulls(
                args.get("state").and_then(Json::as_str).unwrap_or("open"),
                limit(args, 30),
            )
            .map_err(error),
        "pr.detail" => backend.pull(number).map_err(error),
        "pr.create" => backend
            .create(
                &title,
                args.get("body").and_then(Json::as_str).unwrap_or(""),
                optional(args, "base").as_deref(),
                optional(args, "head").as_deref(),
                flag(args, "draft"),
            )
            .map_err(error),
        "pr.merge" => backend
            .merge(
                number,
                args.get("method").and_then(Json::as_str).unwrap_or("merge"),
                flag(args, "deleteBranch"),
            )
            .map_err(error),
        "pr.close" => backend.close(number).map_err(error),
        "pr.reopen" => backend.reopen(number).map_err(error),
        "pr.ready" => backend.ready(number, flag(args, "undo")).map_err(error),
        "pr.updateBranch" => backend
            .update_branch(number, flag(args, "rebase"))
            .map_err(error),
        "pr.checkout" => backend.checkout(number, flag(args, "force")).map_err(error),
        "pr.comment" => backend.comment(number, &comment).map_err(error),
        "runs.list" => backend
            .runs(limit(args, 20), optional(args, "branch").as_deref())
            .map_err(error),
        "runs.rerun" => backend
            .rerun(run_id, flag(args, "failedOnly"))
            .map_err(error),
        "runs.cancel" => backend.cancel(run_id).map_err(error),
        "pr.files" => backend.pull_files(number).map_err(error),
        // diff 는 git 패널·diff 탭과 같은 모양(files[hunks…])으로 바꿔 BL.renderDiff 가 그대로 그린다.
        "pr.diff" => {
            let (text, truncated) = backend.pull_diff(number).map_err(error)?;
            let files = beamlink_git::diff::parse_diff(&text);
            Ok(Json::Object(vec![
                ("truncated".into(), Json::Bool(truncated)),
                (
                    "files".into(),
                    Json::Array(files.iter().map(super::git_api::file_diff_json).collect()),
                ),
            ]))
        }
        "runs.jobs" => backend.run_jobs(run_id).map_err(error),
        // runs.jobLog 의 id 는 잡 id.
        "runs.failedLog" => backend
            .run_failed_log(run_id, 150)
            .map(Json::String)
            .map_err(error),
        "runs.jobLog" => backend
            .job_log(run_id, 4000)
            .map(Json::String)
            .map_err(error),
        "releases.list" => backend.releases(limit(args, 20)).map_err(error),
        "workflows.list" => backend.workflows().map_err(error),
        "pr.review" => backend
            .review(
                number,
                text_arg(args, "event")?,
                args.get("body").and_then(Json::as_str).unwrap_or(""),
            )
            .map_err(error),
        "workflows.run" => backend
            .workflow_run(run_id, args.get("ref").and_then(Json::as_str).unwrap_or(""))
            .map_err(error),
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
    fn verbs_and_reads_are_recognised() {
        for verb in [
            "forge.info",
            "pr.list",
            "pr.detail",
            "runs.list",
            "pr.merge",
            "runs.cancel",
        ] {
            assert!(handles(verb), "{verb}");
        }
        assert!(!handles("git.status") && !handles("storage.get"));
        assert!(is_read("pr.list") && is_read("runs.list"));
        assert!(!is_read("pr.merge") && !is_read("runs.cancel"));
    }

    #[test]
    fn outward_and_hard_to_undo_actions_ask_first() {
        let root = Path::new("/r");
        for (verb, text, kind) in [
            ("pr.merge", r#"{"number":7,"method":"squash"}"#, "pr.merge"),
            ("pr.close", r#"{"number":7}"#, "pr.close"),
            ("pr.comment", r#"{"number":7,"body":"hi"}"#, "pr.comment"),
        ] {
            let action = confirmation(root, verb, &args(text)).unwrap();
            assert_eq!((action.kind.as_str(), action.target.as_str()), (kind, "/r"));
            assert!(action.summary.contains('7'), "{}", action.summary);
        }
        assert!(confirmation(root, "runs.cancel", &args(r#"{"id":3}"#)).is_some());
        let review = confirmation(
            root,
            "pr.review",
            &args(r#"{"number":7,"event":"approve"}"#),
        )
        .unwrap();
        assert_eq!(review.kind, "pr.review");
        assert!(review.summary.contains('7'));
        let run = confirmation(
            root,
            "workflows.run",
            &args(r#"{"id":9,"name":"Deploy","ref":"main"}"#),
        )
        .unwrap();
        assert!(
            run.summary.contains("Deploy") && run.summary.contains("main"),
            "{}",
            run.summary
        );
        for verb in [
            "pr.list",
            "pr.create",
            "pr.checkout",
            "pr.ready",
            "runs.rerun",
            "pr.reopen",
        ] {
            assert!(
                confirmation(root, verb, &args(r#"{"number":7,"id":3}"#)).is_none(),
                "{verb}"
            );
        }
    }

    #[test]
    fn bad_numbers_are_refused_before_touching_a_cli() {
        let root = Path::new("/tmp");
        for text in [
            r#"{}"#,
            r#"{"number":0}"#,
            r#"{"number":"7"}"#,
            r#"{"number":-1}"#,
        ] {
            assert_eq!(
                dispatch(root, "pr.detail", &args(text)).unwrap_err().code,
                "bad-args"
            );
        }
        assert_eq!(
            dispatch(root, "pr.nope", &args(r#"{"number":1}"#))
                .unwrap_err()
                .code,
            "unknown-verb"
        );
    }

    #[test]
    fn no_remote_reports_a_reason_instead_of_failing() {
        let dir = std::env::temp_dir().join(format!("bl-forge-api-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let info = dispatch(&dir, "forge.info", &Json::Null).unwrap();
        assert_eq!(info.get("backend"), Some(&Json::Null));
        assert!(info.get("reason").and_then(Json::as_str).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
