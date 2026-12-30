//! 포지 백엔드를 가짜 gh·tea 로 확인한다. 실제 네트워크에는 나가지 않는다 —
//! 스크립트가 인자를 적어 두고 정해진 JSON 을 찍는다. 인자·JSON 모양은 이번 세션에 확인한 CLI 근거를 따른다.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use beamlink_git::forge::{self, ForgeError, Kind};
use beamlink_protocol::Json;

struct Sandbox {
    dir: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("bl-forge-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("r")).unwrap();
        let dir = dir.canonicalize().unwrap();
        let sandbox = Self { dir };
        sandbox.git(&["init", "-q", "-b", "main"]);
        sandbox
    }

    fn root(&self) -> PathBuf {
        self.dir.join("r")
    }

    fn git(&self, args: &[&str]) {
        let ok = std::process::Command::new("/usr/bin/git")
            .current_dir(self.root())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(args)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?}");
    }

    fn remote(&self, url: &str) {
        // 같은 시험에서 여러 번 불러도 되게(있으면 주소만 바꾼다).
        let added = std::process::Command::new("/usr/bin/git")
            .current_dir(self.root())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(["remote", "add", "origin", url])
            .output()
            .unwrap()
            .status
            .success();
        if !added {
            self.git(&["remote", "set-url", "origin", url]);
        }
    }

    /// 인자를 NUL 로 적고 `stdout` 을 찍는 가짜 CLI.
    fn cli(&self, name: &str, stdout: &str) -> PathBuf {
        self.cli_script(name, &format!("cat <<'OUT'\n{stdout}\nOUT\n"))
    }

    fn cli_script(&self, name: &str, body: &str) -> PathBuf {
        let path = self.dir.join(name);
        let args = self.dir.join(format!("{name}-args"));
        std::fs::write(
            &path,
            format!(
                "#!/bin/sh\nprintf '%s\\0' \"$@\" > '{}'\n{body}",
                args.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn args(&self, name: &str) -> Vec<String> {
        std::fs::read(self.dir.join(format!("{name}-args")))
            .unwrap()
            .split(|b| *b == 0)
            .filter(|part| !part.is_empty())
            .map(|part| String::from_utf8_lossy(part).into_owned())
            .collect()
    }

    fn github(&self, stdout: &str) -> forge::Forge {
        self.remote("git@github.com:owner/repo.git");
        forge::select(
            &self.root(),
            "git@github.com:owner/repo.git",
            Some(self.cli("gh", stdout)),
            None,
            &[],
        )
        .unwrap()
    }

    fn gitea(&self, stdout: &str) -> forge::Forge {
        self.remote("https://git.example.com/owner/repo.git");
        forge::select(
            &self.root(),
            "https://git.example.com/owner/repo.git",
            None,
            Some(self.cli("tea", stdout)),
            &[("example".to_string(), "https://git.example.com".to_string())],
        )
        .unwrap()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn has_pair(args: &[String], flag: &str, value: &str) -> bool {
    args.windows(2)
        .any(|pair| pair[0] == flag && pair[1] == value)
}

#[test]
fn github_list_and_detail_use_documented_fields() {
    let sandbox = Sandbox::new("gh-list");
    let backend = sandbox.github(
        r#"[{"number":7,"title":"Fix","state":"OPEN","isDraft":false,"author":{"login":"kim"},
            "headRefName":"fix","baseRefName":"main","url":"https://github.com/owner/repo/pull/7",
            "updatedAt":"t","statusCheckRollup":[{"conclusion":"FAILURE","status":"COMPLETED"}]}]"#,
    );
    assert_eq!(backend.kind, Kind::GitHub);
    let list = backend.pulls("open", 25).unwrap();
    let args = sandbox.args("gh");
    assert_eq!(args[0..2], ["pr", "list"]);
    assert!(has_pair(&args, "--state", "open") && has_pair(&args, "--limit", "25"));
    let fields = args[args.iter().position(|a| a == "--json").unwrap() + 1].clone();
    for field in [
        "number",
        "title",
        "state",
        "statusCheckRollup",
        "mergeStateStatus",
    ] {
        assert!(fields.split(',').any(|f| f == field), "{field}");
    }
    let Json::Array(rows) = list else { panic!() };
    assert_eq!(rows[0].get("number").and_then(Json::integer), Some(7));
    assert_eq!(
        rows[0]
            .get("checks")
            .and_then(|c| c.get("state"))
            .and_then(Json::as_str),
        Some("failed")
    );

    // 상세: 번호가 위치 인자, 본문·댓글 필드 포함.
    let detail_backend = sandbox.github(
        r#"{"number":7,"title":"Fix","state":"OPEN","body":"b","comments":[],"latestReviews":[]}"#,
    );
    detail_backend.pull(7).unwrap();
    let args = sandbox.args("gh");
    assert_eq!(args[0..3], ["pr", "view", "7"]);
    let fields = args[args.iter().position(|a| a == "--json").unwrap() + 1].clone();
    assert!(
        fields.contains("body") && fields.contains("comments") && fields.contains("latestReviews")
    );
}

#[test]
fn github_writes_pass_exact_flags_and_keep_body_intact() {
    let sandbox = Sandbox::new("gh-write");
    let backend = sandbox.github("https://github.com/owner/repo/pull/9");
    backend
        .create("Add thing", "line one\nline two", Some("main"), None, true)
        .unwrap();
    let args = sandbox.args("gh");
    assert_eq!(args[0..2], ["pr", "create"]);
    assert!(has_pair(&args, "--title", "Add thing"));
    assert!(
        has_pair(&args, "--body", "line one\nline two"),
        "본문은 한 인자로"
    );
    assert!(has_pair(&args, "--base", "main") && args.contains(&"--draft".to_string()));
    assert!(!args.iter().any(|a| a == "--head"));

    let backend = sandbox.github("");
    backend.merge(9, "squash", true).unwrap();
    let args = sandbox.args("gh");
    assert_eq!(args[0..3], ["pr", "merge", "9"]);
    assert!(
        args.contains(&"--squash".to_string()) && args.contains(&"--delete-branch".to_string())
    );

    backend.ready(9, true).unwrap();
    assert_eq!(sandbox.args("gh"), ["pr", "ready", "9", "--undo"]);
    backend.update_branch(9, true).unwrap();
    assert_eq!(sandbox.args("gh"), ["pr", "update-branch", "9", "--rebase"]);
    backend.checkout(9, true).unwrap();
    assert_eq!(sandbox.args("gh"), ["pr", "checkout", "9", "--force"]);
    backend.close(9).unwrap();
    assert_eq!(sandbox.args("gh"), ["pr", "close", "9"]);
    backend.reopen(9).unwrap();
    assert_eq!(sandbox.args("gh"), ["pr", "reopen", "9"]);
    backend.comment(9, "looks good").unwrap();
    let args = sandbox.args("gh");
    assert_eq!(args[0..3], ["pr", "comment", "9"]);
    assert!(has_pair(&args, "--body", "looks good"));
}

#[test]
fn github_runs_list_rerun_and_cancel() {
    let sandbox = Sandbox::new("gh-runs");
    let backend = sandbox.github(
        r#"[{"databaseId":42,"workflowName":"CI","displayTitle":"Fix","status":"in_progress",
            "conclusion":"","headBranch":"main","event":"push","url":"u","createdAt":"t","updatedAt":"t",
            "number":9,"attempt":1}]"#,
    );
    let runs = backend.runs(20, Some("main")).unwrap();
    let args = sandbox.args("gh");
    assert_eq!(args[0..2], ["run", "list"]);
    assert!(has_pair(&args, "--limit", "20") && has_pair(&args, "--branch", "main"));
    let Json::Array(rows) = runs else { panic!() };
    assert_eq!(rows[0].get("id").and_then(Json::integer), Some(42));
    assert_eq!(
        rows[0].get("status").and_then(Json::as_str),
        Some("in_progress")
    );

    backend.rerun(42, true).unwrap();
    assert_eq!(sandbox.args("gh"), ["run", "rerun", "42", "--failed"]);
    backend.rerun(42, false).unwrap();
    assert_eq!(sandbox.args("gh"), ["run", "rerun", "42"]);
    backend.cancel(42).unwrap();
    assert_eq!(sandbox.args("gh"), ["run", "cancel", "42"]);
}

#[test]
fn gitea_uses_repo_login_and_json_output() {
    let sandbox = Sandbox::new("tea");
    let backend = sandbox.gitea(
        r#"[{"index":"7","title":"WIP: Fix","state":"merged","author":"kim","url":"https://git.example.com/owner/repo/pulls/7",
            "updated":"t","base":"main","head":"fix"}]"#,
    );
    assert_eq!(backend.kind, Kind::Gitea);
    let list = backend.pulls("merged", 10).unwrap();
    let args = sandbox.args("tea");
    assert_eq!(args[0..2], ["pulls", "list"]);
    // tea 는 merged 상태가 없다 — closed 로 묻는다.
    assert!(has_pair(&args, "--state", "closed"));
    assert!(has_pair(&args, "--repo", "owner/repo") && has_pair(&args, "--login", "example"));
    assert!(has_pair(&args, "--output", "json") && has_pair(&args, "--limit", "10"));
    let Json::Array(rows) = list else { panic!() };
    assert_eq!(rows[0].get("number").and_then(Json::integer), Some(7));
    assert_eq!(rows[0].get("draft"), Some(&Json::Bool(true)));

    let backend = sandbox.gitea(r#"{"index":7,"title":"Fix","state":"closed","hasMerged":true,"user":"kim","comments":[],"reviews":[]}"#);
    let detail = backend.pull(7).unwrap();
    let args = sandbox.args("tea");
    assert_eq!(args[0..2], ["pulls", "7"]);
    assert!(args.contains(&"--comments".to_string()));
    assert_eq!(detail.get("state").and_then(Json::as_str), Some("merged"));

    backend.merge(7, "rebase", true).unwrap();
    let args = sandbox.args("tea");
    assert_eq!(args[0..2], ["pulls", "merge"]);
    assert!(has_pair(&args, "--style", "rebase"));
    backend.comment(7, "hi there").unwrap();
    let args = sandbox.args("tea");
    assert_eq!(args[0], "comment");
    assert!(args.contains(&"7".to_string()) && args.contains(&"hi there".to_string()));
    backend.checkout(7, false).unwrap();
    assert!(sandbox.args("tea").contains(&"checkout".to_string()));
    // 없는 기능은 CLI 를 부르지 않는다.
    assert_eq!(backend.runs(10, None).unwrap_err().code(), "unsupported");
    assert_eq!(backend.ready(7, false).unwrap_err().code(), "unsupported");
}

#[test]
fn cli_failure_keeps_stderr_and_hides_the_body() {
    let sandbox = Sandbox::new("fail");
    sandbox.remote("git@github.com:owner/repo.git");
    let cli = sandbox.cli_script("gh", "echo 'pull request not found' >&2\nexit 4\n");
    let backend = forge::select(
        &sandbox.root(),
        "git@github.com:owner/repo.git",
        Some(cli),
        None,
        &[],
    )
    .unwrap();
    let error = backend.comment(9, "secret body text").unwrap_err();
    match error {
        ForgeError::Failed {
            command,
            status,
            stderr,
        } => {
            assert_eq!(status, 4);
            assert_eq!(stderr, "pull request not found");
            assert!(!command.contains("secret body text"), "{command}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        ForgeError::NoCli("gh").to_string(),
        "gh CLI를 찾지 못했어요"
    );
}

#[test]
fn broken_json_is_reported_not_guessed() {
    let sandbox = Sandbox::new("badjson");
    let backend = sandbox.github("not json at all");
    assert_eq!(backend.pulls("open", 5).unwrap_err().code(), "bad-output");
}

#[test]
fn detect_without_origin_says_so() {
    let sandbox = Sandbox::new("noremote");
    assert_eq!(
        forge::detect(&sandbox.root()).unwrap_err(),
        ForgeError::NoRemote
    );
    assert_eq!(
        forge::url_host("https://git.example.com").as_deref(),
        Some("git.example.com")
    );
    assert!(Path::new("/bin/sh").exists());
}

#[test]
fn github_issues_list_detail_and_writes() {
    let sandbox = Sandbox::new("gh-issues");
    let backend = sandbox.github(
        r#"[{"number":3,"title":"Crash","state":"OPEN","author":{"login":"kim"},
            "labels":[{"name":"bug","color":"f00"}],"assignees":[{"login":"lee"}],"url":"u","updatedAt":"t"}]"#,
    );
    let list = backend.issues("open", 30).unwrap();
    let args = sandbox.args("gh");
    assert_eq!(args[0..2], ["issue", "list"]);
    assert!(has_pair(&args, "--state", "open") && has_pair(&args, "--limit", "30"));
    let Json::Array(rows) = list else { panic!() };
    assert_eq!(
        rows[0].get("labels"),
        Some(&Json::Array(vec![Json::String("bug".into())]))
    );
    assert_eq!(
        rows[0].get("assignees"),
        Some(&Json::Array(vec![Json::String("lee".into())]))
    );
    assert_eq!(rows[0].get("author").and_then(Json::as_str), Some("kim"));
    assert_eq!(backend.issues("merged", 5).unwrap_err().code(), "bad-args");

    let detail = sandbox
        .github(r#"{"number":3,"title":"Crash","state":"CLOSED","body":"b","comments":[{"author":{"login":"a"},"body":"c","createdAt":"t"}]}"#)
        .issue(3)
        .unwrap();
    assert_eq!(sandbox.args("gh")[0..3], ["issue", "view", "3"]);
    assert_eq!(detail.get("state").and_then(Json::as_str), Some("closed"));
    assert!(matches!(detail.get("comments"), Some(Json::Array(c)) if c.len() == 1));

    let made = sandbox
        .github("Creating issue in owner/repo\n\nhttps://github.com/owner/repo/issues/12")
        .issue_create(
            "New bug",
            "line one\nline two",
            &["bug".into(), "p1".into()],
        )
        .unwrap();
    let args = sandbox.args("gh");
    assert_eq!(args[0..2], ["issue", "create"]);
    assert!(has_pair(&args, "--body", "line one\nline two"));
    assert!(has_pair(&args, "--label", "bug") && has_pair(&args, "--label", "p1"));
    assert_eq!(made.get("number").and_then(Json::integer), Some(12));
    let backend = sandbox.github("");
    assert_eq!(
        backend.issue_create(" ", "", &[]).unwrap_err().code(),
        "bad-args"
    );
    assert_eq!(
        backend
            .issue_create("t", "", &["a,b".into()])
            .unwrap_err()
            .code(),
        "bad-args"
    );
    backend.issue_set_open(12, false).unwrap();
    assert_eq!(sandbox.args("gh"), ["issue", "close", "12"]);
    backend.issue_set_open(12, true).unwrap();
    assert_eq!(sandbox.args("gh"), ["issue", "reopen", "12"]);
    backend.issue_comment(12, "on it").unwrap();
    assert_eq!(
        sandbox.args("gh"),
        ["issue", "comment", "12", "--body", "on it"]
    );
}

#[test]
fn github_deploys_files_diff_jobs_releases_workflows() {
    let sandbox = Sandbox::new("gh-deploys");
    let files = sandbox
        .github(r#"{"files":[{"path":"src/a.rs","additions":3,"deletions":1,"changeType":"MODIFIED"}]}"#)
        .pull_files(7)
        .unwrap();
    assert_eq!(sandbox.args("gh"), ["pr", "view", "7", "--json", "files"]);
    let Json::Array(files) = files else { panic!() };
    assert_eq!(
        files[0].get("change").and_then(Json::as_str),
        Some("modified")
    );
    assert_eq!(files[0].get("additions").and_then(Json::integer), Some(3));

    let (diff, cut) = sandbox
        .github("diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b")
        .pull_diff(7)
        .unwrap();
    assert_eq!(sandbox.args("gh"), ["pr", "diff", "7", "--color", "never"]);
    assert!(diff.starts_with("diff --git") && !cut);

    let jobs = sandbox
        .github(r#"{"jobs":[{"databaseId":5,"name":"build","status":"completed","conclusion":"failure",
            "startedAt":"t","completedAt":"t","steps":[{"name":"test","status":"completed","conclusion":"failure","number":2},
            {"name":"checkout","status":"completed","conclusion":"success","number":1}]}]}"#)
        .run_jobs(42)
        .unwrap();
    assert_eq!(sandbox.args("gh"), ["run", "view", "42", "--json", "jobs"]);
    let Json::Array(jobs) = jobs else { panic!() };
    let Some(Json::Array(steps)) = jobs[0].get("steps") else {
        panic!()
    };
    assert_eq!(
        steps[0].get("name").and_then(Json::as_str),
        Some("checkout"),
        "스텝 번호 순"
    );

    let releases = sandbox
        .github(r#"[{"tagName":"v1.2.0","name":"1.2","isDraft":false,"isPrerelease":true,"isLatest":false,"publishedAt":"t","createdAt":"t"}]"#)
        .releases(10)
        .unwrap();
    let args = sandbox.args("gh");
    assert_eq!(args[0..2], ["release", "list"]);
    assert!(has_pair(&args, "--limit", "10"));
    let Json::Array(releases) = releases else {
        panic!()
    };
    assert_eq!(releases[0].get("prerelease"), Some(&Json::Bool(true)));

    let flows = sandbox
        .github(r#"[{"id":9,"name":"CI","path":".github/workflows/ci.yml","state":"active"}]"#)
        .workflows()
        .unwrap();
    assert_eq!(sandbox.args("gh")[0..3], ["workflow", "list", "--all"]);
    assert!(matches!(flows, Json::Array(v) if v.len() == 1));

    // tea 는 부르지 않고 거절한다.
    let tea = sandbox.gitea("[]");
    assert_eq!(tea.releases(5).unwrap_err().code(), "unsupported");
    assert_eq!(tea.pull_files(1).unwrap_err().code(), "unsupported");
}

#[test]
fn gitea_issues_use_documented_commands() {
    let sandbox = Sandbox::new("tea-issues");
    let list = sandbox
        .gitea(r#"[{"index":"4","title":"Leak","state":"open","author":"kim","labels":"bug, ui","assignees":"","url":"u","updated":"t"}]"#)
        .issues("closed", 10)
        .unwrap();
    let args = sandbox.args("tea");
    assert_eq!(args[0..2], ["issues", "list"]);
    assert!(has_pair(&args, "--state", "closed") && has_pair(&args, "--repo", "owner/repo"));
    assert!(has_pair(&args, "--output", "json") && args.contains(&"--fields".to_string()));
    let Json::Array(rows) = list else { panic!() };
    assert_eq!(rows[0].get("number").and_then(Json::integer), Some(4));
    assert_eq!(
        rows[0].get("labels"),
        Some(&Json::Array(vec![
            Json::String("bug".into()),
            Json::String("ui".into())
        ]))
    );
    assert_eq!(rows[0].get("assignees"), Some(&Json::Array(vec![])));

    let detail = sandbox
        .gitea(r#"{"index":4,"title":"Leak","state":"open","user":"kim","labels":[{"name":"bug"}],"assignees":["lee"],"comments":[{"author":"a","body":"c","created":"t"}]}"#)
        .issue(4)
        .unwrap();
    let args = sandbox.args("tea");
    assert_eq!(args[0..2], ["issues", "4"]);
    assert!(args.contains(&"--comments".to_string()));
    assert_eq!(detail.get("author").and_then(Json::as_str), Some("kim"));

    let made = sandbox
        .gitea(r#"{"index":9,"title":"x","url":"https://git.example.com/owner/repo/issues/9","state":"open"}"#)
        .issue_create("x", "body", &["bug".into(), "ui".into()])
        .unwrap();
    let args = sandbox.args("tea");
    assert_eq!(args[0..2], ["issues", "create"]);
    assert!(has_pair(&args, "--description", "body") && has_pair(&args, "--labels", "bug,ui"));
    assert_eq!(made.get("number").and_then(Json::integer), Some(9));
    let backend = sandbox.gitea("");
    backend.issue_set_open(9, false).unwrap();
    assert_eq!(sandbox.args("tea")[0..3], ["issues", "close", "9"]);
    backend.issue_comment(9, "ok").unwrap();
    assert_eq!(sandbox.args("tea")[0..3], ["comment", "9", "ok"]);
}

/// 머지된 PR 하나, 그냥 닫힌 PR 하나. tea 는 merged 를 따로 묻지 못해 closed 로 묻고, 받은 목록에서 상태로 거른다. WIP 제목 = 초안.
#[test]
fn gitea_closed_and_merged_lists_keep_only_that_state() {
    let sandbox = Sandbox::new("tea-state");
    let listed = r#"[{"index":"1","title":"WIP: a","state":"merged"},{"index":"2","title":"b","state":"closed"}]"#;
    let backend = sandbox.gitea(listed);
    let numbers = |state: &str| -> Vec<i128> {
        let Json::Array(rows) = backend.pulls(state, 10).unwrap() else {
            panic!("배열이 아님");
        };
        rows.iter()
            .filter_map(|row| row.get("number").and_then(Json::integer))
            .collect()
    };
    assert_eq!(numbers("merged"), [1]);
    assert!(has_pair(&sandbox.args("tea"), "--state", "closed"));
    assert_eq!(numbers("closed"), [2]);
    assert_eq!(numbers("all"), [1, 2]);
    let Json::Array(all) = backend.pulls("all", 10).unwrap() else {
        panic!("배열이 아님");
    };
    assert_eq!(all[0].get("draft"), Some(&Json::Bool(true)));
}

#[test]
fn github_review_workflow_run_search_and_label_colors() {
    let sandbox = Sandbox::new("gh-deck-ui");
    let backend = sandbox.github("");
    backend.review(7, "approve", "").unwrap();
    assert_eq!(sandbox.args("gh"), ["pr", "review", "7", "--approve"]);
    backend.review(7, "request-changes", "fix it").unwrap();
    assert_eq!(
        sandbox.args("gh"),
        ["pr", "review", "7", "--request-changes", "--body", "fix it"]
    );
    assert_eq!(
        backend.review(7, "comment", " ").unwrap_err().code(),
        "bad-args"
    );
    assert_eq!(
        backend.review(7, "merge", "x").unwrap_err().code(),
        "bad-args"
    );
    backend.workflow_run(9, "release/1.2").unwrap();
    assert_eq!(
        sandbox.args("gh"),
        ["workflow", "run", "9", "--ref", "release/1.2"]
    );
    backend.workflow_run(9, "").unwrap();
    assert_eq!(sandbox.args("gh"), ["workflow", "run", "9"]);
    assert_eq!(
        backend.workflow_run(9, "--force").unwrap_err().code(),
        "bad-args"
    );
    let list = sandbox
        .github(r#"[{"number":3,"title":"Crash","state":"OPEN","labels":[{"name":"bug","color":"d73a4a"}],
            "assignees":[],"comments":[{"body":"a"},{"body":"b"}],"url":"u","updatedAt":"t"}]"#)
        .issues_matching("open", 30, Some("-label:wontfix crash"))
        .unwrap();
    assert!(
        sandbox
            .args("gh")
            .contains(&"--search=-label:wontfix crash".to_string())
    );
    let Json::Array(rows) = list else { panic!() };
    assert_eq!(rows[0].get("commentCount").and_then(Json::integer), Some(2));
    let Some(Json::Array(info)) = rows[0].get("labelInfo") else {
        panic!()
    };
    assert_eq!(info[0].get("color").and_then(Json::as_str), Some("d73a4a"));
    // tea 는 거절한다.
    assert_eq!(
        sandbox
            .gitea("[]")
            .review(1, "approve", "")
            .unwrap_err()
            .code(),
        "unsupported"
    );
}
