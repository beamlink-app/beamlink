//! 브랜치 정리를 실제 git 으로 확인한다: bare origin + 복제본, 머지·미머지·워크트리·현재 브랜치,
//! 고른 뒤 팁이 바뀌면 지우지 않는 것까지. gh 는 부르지 않는다(use_pulls = false).

use std::path::{Path, PathBuf};

use beamlink_git::Git;

struct Sandbox {
    dir: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("bl-cleanup-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self {
            dir: dir.canonicalize().unwrap(),
        }
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("/usr/bin/git")
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "T")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "T")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn commit(dir: &Path, file: &str) {
    std::fs::write(dir.join(file), file).unwrap();
    git(dir, &["add", file]);
    git(dir, &["commit", "-q", "-m", file]);
}

/// origin(bare)과 복제본. main 위에 done(머지됨)·wip(미머지)·held(워크트리 체크아웃, 머지됨)·fresh(빈 브랜치).
fn setup(sandbox: &Sandbox) -> PathBuf {
    let origin = sandbox.dir.join("origin.git");
    let work = sandbox.dir.join("work");
    std::fs::create_dir_all(&work).unwrap();
    git(
        &sandbox.dir,
        &[
            "init",
            "-q",
            "--bare",
            "-b",
            "main",
            origin.to_str().unwrap(),
        ],
    );
    git(&work, &["init", "-q", "-b", "main"]);
    git(
        &work,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    commit(&work, "base.txt");
    for (branch, file) in [
        ("done", "done.txt"),
        ("wip", "wip.txt"),
        ("held", "held.txt"),
    ] {
        git(&work, &["switch", "-q", "-c", branch, "main"]);
        commit(&work, file);
        git(&work, &["switch", "-q", "main"]);
    }
    git(
        &work,
        &["merge", "-q", "--no-ff", "-m", "merge done", "done"],
    );
    git(
        &work,
        &["merge", "-q", "--no-ff", "-m", "merge held", "held"],
    );
    git(&work, &["branch", "fresh", "main"]);
    git(&work, &["push", "-q", "origin", "main", "done", "wip"]);
    git(&work, &["fetch", "-q", "origin"]);
    let wt = sandbox.dir.join("wt-held");
    git(
        &work,
        &["worktree", "add", "-q", wt.to_str().unwrap(), "held"],
    );
    work
}

#[test]
fn finds_merged_branches_and_leaves_the_rest() {
    let sandbox = Sandbox::new("find");
    let work = setup(&sandbox);
    let found = Git::new(&work).cleanup_candidates(false).unwrap();
    let names: Vec<(String, bool)> = found.iter().map(|c| (c.name.clone(), c.remote)).collect();
    assert_eq!(
        names,
        vec![("done".to_string(), false), ("done".to_string(), true)],
        "wip(미머지)·held(워크트리)·fresh(빈 브랜치)·main(기준) 은 빠진다"
    );
    assert!(found.iter().all(|c| c.how == "merged"));
}

#[test]
fn deletes_only_when_the_tip_is_unchanged() {
    let sandbox = Sandbox::new("delete");
    let work = setup(&sandbox);
    let repo = Git::new(&work);
    let found = repo.cleanup_candidates(false).unwrap();
    let local = found.iter().find(|c| !c.remote).unwrap().clone();
    let remote = found.iter().find(|c| c.remote).unwrap().clone();

    // 고른 뒤 누군가 로컬 done 에 커밋을 올렸다 → 지우지 않는다.
    git(&work, &["switch", "-q", "done"]);
    commit(&work, "late.txt");
    git(&work, &["switch", "-q", "main"]);
    let error = repo
        .delete_if_unchanged(&local.name, false, &local.sha)
        .unwrap_err();
    assert!(error.to_string().contains("바뀌어"), "{error}");
    assert!(
        !git(&work, &["branch", "--list", "done"]).is_empty(),
        "로컬 done 은 남아 있다"
    );

    // 원격은 그대로라 지워진다(lease 일치).
    repo.delete_if_unchanged(&remote.name, true, &remote.sha)
        .unwrap();
    let origin = sandbox.dir.join("origin.git");
    assert!(
        git(&origin, &["branch", "--list", "done"]).is_empty(),
        "origin 에서 지워졌다"
    );
    assert!(
        git(&work, &["branch", "-r", "--list", "origin/done"]).is_empty(),
        "추적 ref 도 정리"
    );

    // 지금 팁으로 다시 고르면 로컬도 지워진다(그새 늦은 커밋은 머지 안 됐으니 후보가 아니다 — 직접 지정).
    let tip = git(&work, &["rev-parse", "done"]);
    repo.delete_if_unchanged("done", false, &tip).unwrap();
    assert!(git(&work, &["branch", "--list", "done"]).is_empty());

    // 기준 브랜치·이상한 해시·옵션 같은 이름은 거절.
    let main = git(&work, &["rev-parse", "main"]);
    assert!(repo.delete_if_unchanged("main", false, &main).is_err());
    assert!(repo.delete_if_unchanged("wip", false, "zz").is_err());
    assert!(repo.delete_if_unchanged("-rf", false, &main).is_err());
}

#[test]
fn remote_lease_refuses_when_origin_moved() {
    let sandbox = Sandbox::new("lease");
    let work = setup(&sandbox);
    let repo = Git::new(&work);
    let remote = repo
        .cleanup_candidates(false)
        .unwrap()
        .into_iter()
        .find(|c| c.remote)
        .unwrap();
    // 다른 복제본이 origin/done 을 앞으로 옮겼다.
    let other = sandbox.dir.join("other");
    git(
        &sandbox.dir,
        &[
            "clone",
            "-q",
            sandbox.dir.join("origin.git").to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    git(&other, &["switch", "-q", "done"]);
    commit(&other, "moved.txt");
    git(&other, &["push", "-q", "origin", "done"]);
    let error = repo
        .delete_if_unchanged(&remote.name, true, &remote.sha)
        .unwrap_err();
    assert!(
        error.to_string().contains("바뀌어") || error.to_string().contains("rejected"),
        "{error}"
    );
    let origin = sandbox.dir.join("origin.git");
    assert!(
        !git(&origin, &["branch", "--list", "done"]).is_empty(),
        "origin done 은 남아 있다"
    );
}
