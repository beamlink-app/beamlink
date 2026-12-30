//! 실제 git 임시 저장소로 작업 API 를 확인한다.
//!
//! 사용자 git 설정에 흔들리지 않게 HOME·전역 설정·시스템 설정을 모두 임시 폴더로 돌린다.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use beamlink_git::{
    EntryKind, Git, GitError, LineKind, Operation, PullMode, Side, graph, parse_diff,
    repository_root,
};

static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Sandbox {
    dir: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "bl-gitops-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("home")).unwrap();
        // macOS 임시 폴더는 /var → /private/var 링크라 git 이 보고하는 경로와 맞춘다.
        let dir = dir.canonicalize().unwrap();
        std::fs::write(
            dir.join("gitconfig"),
            "[user]\n\tname = T\n\temail = t@example.com\n[init]\n\tdefaultBranch = main\n\
             [protocol \"file\"]\n\tallow = always\n[commit]\n\tgpgsign = false\n[tag]\n\tgpgsign = false\n",
        )
        .unwrap();
        Self { dir }
    }

    fn git(&self, root: &Path) -> Git {
        Git::new(root)
            .with_env("HOME", self.dir.join("home").to_str().unwrap())
            .with_env("XDG_CONFIG_HOME", self.dir.join("home").to_str().unwrap())
            .with_env(
                "GIT_CONFIG_GLOBAL",
                self.dir.join("gitconfig").to_str().unwrap(),
            )
            .with_env("GIT_CONFIG_NOSYSTEM", "1")
    }

    fn raw(&self, root: &Path, args: &[&str]) {
        if let Err(e) = self.git(root).run(args) {
            panic!("git {args:?}: {e}");
        }
    }

    fn init(&self, name: &str) -> (PathBuf, Git) {
        let root = self.dir.join(name);
        std::fs::create_dir_all(&root).unwrap();
        self.raw(&root, &["init", "-q"]);
        (root.clone(), self.git(&root))
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, text).unwrap();
}

fn read(root: &Path, rel: &str) -> String {
    std::fs::read_to_string(root.join(rel)).unwrap()
}

fn commit_file(git: &Git, rel: &str, text: &str, message: &str) {
    write(git.root(), rel, text);
    git.stage(&[rel.to_string()]).unwrap();
    git.commit(message).unwrap();
}

fn head(git: &Git) -> String {
    git.log(1, false).unwrap()[0].hash.clone()
}

fn numbered(lines: usize, changed: &[(usize, &str)]) -> String {
    (1..=lines)
        .map(|n| {
            changed
                .iter()
                .find(|(at, _)| *at == n)
                .map_or(format!("line {n}"), |(_, t)| t.to_string())
        })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

/// Swift `testGitClientAgainstTemporaryRepository` 가 확인하던 것 + hunk 내리기·버리기.
#[test]
fn hunk_stage_unstage_and_discard_round_trip() {
    let sb = Sandbox::new("hunk");
    let (root, git) = sb.init("r");
    commit_file(&git, "f.txt", &numbered(20, &[]), "init");
    write(
        &root,
        "f.txt",
        &numbered(20, &[(2, "TWO"), (19, "NINETEEN")]),
    );
    write(&root, "g.txt", "new");

    let status = git.status(false).unwrap();
    assert_eq!(status.branch.head.as_deref(), Some("main"));
    let mut paths: Vec<&str> = status.entries.iter().map(|e| e.path.as_str()).collect();
    paths.sort();
    assert_eq!(paths, ["f.txt", "g.txt"]);

    // 첫 hunk 만 스테이지.
    let file = parse_diff(&git.diff("f.txt", false, false).unwrap()).remove(0);
    assert_eq!(file.hunks.len(), 2);
    git.apply(&file.patch_for_hunk(0).unwrap(), true, false)
        .unwrap();
    let f = |git: &Git| {
        git.status(false)
            .unwrap()
            .entries
            .into_iter()
            .find(|e| e.path == "f.txt")
    };
    let entry = f(&git).unwrap();
    assert!(entry.is_staged() && entry.has_unstaged_changes());
    let staged = git.staged_diff().unwrap();
    assert!(staged.contains("+TWO") && !staged.contains("NINETEEN"));

    // 스테이지된 hunk 를 거꾸로 내린다.
    let staged_file = parse_diff(&git.diff("f.txt", true, false).unwrap()).remove(0);
    git.apply(&staged_file.patch_for_hunk(0).unwrap(), true, true)
        .unwrap();
    assert!(!f(&git).unwrap().is_staged());

    // 작업 트리에서 둘째 hunk 만 버린다.
    let file = parse_diff(&git.diff("f.txt", false, false).unwrap()).remove(0);
    git.apply(&file.patch_for_hunk(1).unwrap(), false, true)
        .unwrap();
    assert_eq!(read(&root, "f.txt"), numbered(20, &[(2, "TWO")]));

    // 추적 안 된 파일은 /dev/null 과 비교.
    let untracked = parse_diff(&git.diff("g.txt", false, true).unwrap()).remove(0);
    assert_eq!(untracked.old_path, None);
    assert_eq!(untracked.hunks[0].lines[0].kind, LineKind::Added);

    // 버리기는 추적 파일만 되돌린다(새 파일은 남는다 — 휴지통은 호출자 몫).
    git.discard(&["f.txt".into()]).unwrap();
    let status = git.status(false).unwrap();
    assert_eq!(status.entries.len(), 1);
    assert_eq!(status.entries[0].kind, EntryKind::Untracked);

    std::fs::create_dir_all(root.join("sub/deeper")).unwrap();
    assert_eq!(
        repository_root(&root.join("sub/deeper")),
        Some(root.clone())
    );
    assert_eq!(repository_root(&sb.dir), None);
}

#[test]
fn unstage_before_and_after_the_first_commit() {
    let sb = Sandbox::new("unstage");
    let (root, git) = sb.init("r");
    write(&root, "a.txt", "a\n");
    git.stage(&["a.txt".into()]).unwrap();
    assert_eq!(git.status(false).unwrap().staged().len(), 1);
    // HEAD 가 없으면 restore --staged 대신 인덱스에서 뺀다(파일은 남음).
    git.unstage(&["a.txt".into()]).unwrap();
    let status = git.status(false).unwrap();
    assert_eq!(status.entries[0].kind, EntryKind::Untracked);
    assert!(root.join("a.txt").exists());

    commit_file(&git, "a.txt", "a\n", "init");
    write(&root, "a.txt", "b\n");
    git.stage(&["a.txt".into()]).unwrap();
    git.unstage(&["a.txt".into()]).unwrap();
    let entry = git.status(false).unwrap().entries.remove(0);
    assert_eq!(
        (entry.index, entry.worktree),
        ('.', 'M'),
        "삭제가 스테이지되지 않음"
    );
    // 빈 목록은 아무것도 안 한다.
    git.stage(&[]).unwrap();
    git.unstage(&[]).unwrap();
    git.discard(&[]).unwrap();
}

#[test]
fn commit_amend_undo_and_staged_diff_limit() {
    let sb = Sandbox::new("commit");
    let (root, git) = sb.init("r");
    commit_file(&git, "a.txt", "1\n", "first");
    commit_file(&git, "a.txt", "2\n", "second");
    git.amend(Some("second, fixed")).unwrap();
    assert_eq!(git.log(5, false).unwrap()[0].subject, "second, fixed");
    write(&root, "b.txt", "b\n");
    git.stage(&["b.txt".into()]).unwrap();
    git.amend(None).unwrap();
    let log = git.log(5, false).unwrap();
    assert_eq!(log.len(), 2);
    assert_eq!(log[0].subject, "second, fixed", "메시지 없이 고치면 그대로");

    git.undo_last_commit().unwrap();
    assert_eq!(git.log(5, false).unwrap().len(), 1);
    assert_eq!(
        git.status(false).unwrap().staged().len(),
        2,
        "되돌린 변경은 스테이지된 채"
    );

    // 첫 커밋을 되돌리면 브랜치가 비고 파일은 스테이지된 채.
    let (_, fresh) = sb.init("fresh");
    commit_file(&fresh, "x.txt", "x\n", "only");
    fresh.undo_last_commit().unwrap();
    assert!(fresh.log(5, false).unwrap().is_empty());
    assert_eq!(fresh.status(false).unwrap().staged()[0].index, 'A');

    // 스테이지 diff 상한.
    let big = "x".repeat(100) + "\n";
    write(&root, "big.txt", &big.repeat(700));
    git.stage(&["big.txt".into()]).unwrap();
    let diff = git.staged_diff().unwrap();
    assert!(diff.ends_with("\n… (truncated)"));
    assert_eq!(
        diff.chars().count(),
        beamlink_git::STAGED_DIFF_LIMIT + "\n… (truncated)".chars().count()
    );
}

#[test]
fn remote_push_fetch_pull_force_and_branch_cleanup() {
    let sb = Sandbox::new("remote");
    sb.raw(&sb.dir, &["init", "--bare", "-q", "origin.git"]);
    let origin = sb.dir.join("origin.git");
    let (_, a) = sb.init("a");
    a.run(&["remote", "add", "origin", origin.to_str().unwrap()])
        .unwrap();
    commit_file(&a, "f.txt", "1\n", "one");
    assert!(
        a.unpushed(10).unwrap().is_empty(),
        "upstream 없으면 빈 목록"
    );
    a.push(false).unwrap();
    assert_eq!(
        a.status(false).unwrap().branch.upstream.as_deref(),
        Some("origin/main"),
        "첫 push 가 upstream 을 정함"
    );

    sb.raw(&sb.dir, &["clone", "-q", origin.to_str().unwrap(), "b"]);
    let b = sb.git(&sb.dir.join("b"));
    assert_eq!(b.default_branch(), "main", "origin/HEAD 를 따름");
    commit_file(&b, "g.txt", "g\n", "from b");
    b.push(false).unwrap();

    assert!(a.incoming(10).unwrap().is_empty(), "받기 전");
    a.fetch().unwrap();
    assert_eq!(a.incoming(10).unwrap()[0].subject, "from b");
    a.pull(PullMode::FfOnly).unwrap();
    assert_eq!(a.log(10, false).unwrap().len(), 2);
    assert!(a.incoming(10).unwrap().is_empty());

    commit_file(&a, "f.txt", "2\n", "local");
    assert_eq!(a.unpushed(10).unwrap()[0].subject, "local");
    a.push(false).unwrap();
    // 올린 커밋을 고치면 일반 push 는 거절, force-with-lease 는 통과.
    a.amend(Some("local, rewritten")).unwrap();
    assert!(matches!(a.push(false), Err(GitError::Failed { .. })));
    a.push(true).unwrap();

    // b 는 갈라졌다: 빨리 감기 실패, rebase 로 받기.
    commit_file(&b, "h.txt", "h\n", "b side");
    b.fetch().unwrap();
    assert!(b.pull(PullMode::FfOnly).is_err());
    b.pull(PullMode::Rebase).unwrap();
    assert_eq!(b.log(1, false).unwrap()[0].subject, "b side");

    // 브랜치 만들기·올리기·원격 삭제·로컬 삭제.
    a.create_branch("feature/x", None).unwrap();
    a.push(false).unwrap();
    assert!(
        a.branches()
            .unwrap()
            .iter()
            .any(|br| br.is_remote && br.name == "origin/feature/x")
    );
    let current: Vec<String> = a
        .branches()
        .unwrap()
        .into_iter()
        .filter(|br| br.is_current)
        .map(|br| br.id())
        .collect();
    assert_eq!(current, ["feature/x"]);
    a.switch_branch("main").unwrap();
    a.delete_remote_branch("origin/feature/x").unwrap();
    a.fetch().unwrap();
    assert!(
        !a.branches()
            .unwrap()
            .iter()
            .any(|br| br.name.contains("feature") && br.is_remote)
    );
    a.delete_branch("feature/x", false).unwrap();
    assert!(
        !a.branches()
            .unwrap()
            .iter()
            .any(|br| br.name == "feature/x")
    );

    // 옵션으로 읽힐 입력은 git 에 넘기지 않는다.
    for err in [
        a.switch_branch("-x").unwrap_err(),
        a.create_branch("a..b", None).unwrap_err(),
        a.create_branch("ok", Some("--orphan")).unwrap_err(),
        a.delete_branch("--all", true).unwrap_err(),
        a.delete_remote_branch("nobranch").unwrap_err(),
        a.delete_remote_branch("--mirror/x").unwrap_err(),
        a.checkout_commit("HEAD").unwrap_err(),
        a.create_tag("-f", &head(&a)).unwrap_err(),
    ] {
        assert!(matches!(err, GitError::Rejected(_)), "{err:?}");
    }
}

#[test]
fn default_branch_falls_back_and_is_cached() {
    let sb = Sandbox::new("default");
    let (_, git) = sb.init("r");
    git.run(&["switch", "-q", "-c", "trunk"]).unwrap();
    commit_file(&git, "a", "a", "a");
    assert_eq!(
        git.default_branch(),
        "trunk",
        "main·master 가 없으면 지금 브랜치"
    );
    git.create_branch("master", None).unwrap();
    assert_eq!(git.default_branch(), "trunk", "기억한 값");
    git.forget_default_branch();
    assert_eq!(git.default_branch(), "master");
}

#[test]
fn stash_push_list_apply_drop_pop() {
    let sb = Sandbox::new("stash");
    let (root, git) = sb.init("r");
    commit_file(&git, "a.txt", "a\n", "init");
    write(&root, "a.txt", "changed\n");
    write(&root, "new.txt", "untracked\n");
    git.stash_push(Some("wip")).unwrap();
    assert!(!git.is_dirty().unwrap(), "추적 안 된 파일까지 들어감");
    let stashes = git.stashes().unwrap();
    assert_eq!(stashes.len(), 1);
    assert_eq!(stashes[0].index, 0);
    assert!(stashes[0].message.ends_with("wip"));

    git.stash_apply(0).unwrap();
    assert_eq!(read(&root, "a.txt"), "changed\n");
    assert_eq!(read(&root, "new.txt"), "untracked\n");
    assert_eq!(git.stashes().unwrap().len(), 1, "apply 는 남김");
    git.stash_drop(0).unwrap();
    assert!(git.stashes().unwrap().is_empty());

    git.stash_push(None).unwrap();
    git.stash_pop(0).unwrap();
    assert!(git.stashes().unwrap().is_empty());
    assert_eq!(read(&root, "a.txt"), "changed\n");
    assert!(git.stash_pop(3).is_err());
}

#[test]
fn merge_detail_graph_conflicts_and_history_actions() {
    let sb = Sandbox::new("merge");
    let (root, git) = sb.init("r");
    commit_file(&git, "f.txt", "a\n", "base");
    git.create_branch("side", None).unwrap();
    commit_file(&git, "f.txt", "side\n", "side change");
    git.switch_branch("main").unwrap();
    commit_file(&git, "g.txt", "g\n", "main change");
    git.run(&["merge", "--no-ff", "-m", "merge side", "side"])
        .unwrap();

    let log = git.log(10, false).unwrap();
    assert_eq!(log.len(), 4);
    assert!(log[0].is_merge());
    assert!(log[0].refs.iter().any(|r| r == "HEAD -> main"));
    let rows = graph(&log);
    assert_eq!(rows[0].outgoing.len(), 2, "머지는 두 갈래로 내려감");
    assert!(rows.iter().any(|r| r.column == 1), "옆 가지가 다른 칸");
    assert_eq!(rows[3].width, 1);

    let detail = git.commit_detail(&log[0].hash).unwrap();
    assert!(detail.patch.contains("+side"), "첫 부모와의 차이");
    assert!(!detail.patch.contains("g.txt"));
    let plain = git.commit_detail(&log.last().unwrap().hash).unwrap();
    assert!(plain.patch.contains("+a") && plain.body.is_empty());
    assert!(git.commit_detail("--all").is_err());

    // 충돌: 진행 중 작업 감지 → 지금 쪽 받기 → 이어 가기.
    assert_eq!(git.operation().unwrap(), None);
    git.create_branch("x", None).unwrap();
    commit_file(&git, "f.txt", "x\n", "x");
    git.switch_branch("main").unwrap();
    commit_file(&git, "f.txt", "y\n", "y");
    assert!(git.run(&["merge", "x"]).is_err());
    assert_eq!(git.operation().unwrap(), Some(Operation::Merge));
    assert_eq!(git.status(false).unwrap().conflicted().len(), 1);
    git.resolve_conflict("f.txt", Side::Current).unwrap();
    assert_eq!(read(&root, "f.txt"), "y\n");
    assert!(git.status(false).unwrap().conflicted().is_empty());
    git.continue_operation(Operation::Merge).unwrap();
    assert_eq!(git.operation().unwrap(), None);
    assert!(git.log(1, false).unwrap()[0].is_merge());

    // cherry-pick 충돌 → 중단.
    git.create_branch("z", None).unwrap();
    commit_file(&git, "f.txt", "z\n", "z");
    let z = head(&git);
    git.switch_branch("main").unwrap();
    commit_file(&git, "f.txt", "w\n", "w");
    assert!(git.cherry_pick(&z).is_err());
    assert_eq!(git.operation().unwrap(), Some(Operation::CherryPick));
    git.resolve_conflict("f.txt", Side::Incoming).unwrap();
    assert_eq!(read(&root, "f.txt"), "z\n");
    git.abort_operation(Operation::CherryPick).unwrap();
    assert_eq!(git.operation().unwrap(), None);
    assert_eq!(read(&root, "f.txt"), "w\n");

    // revert·태그·해시 체크아웃.
    let w = head(&git);
    git.revert(&w).unwrap();
    assert!(git.log(1, false).unwrap()[0].subject.starts_with("Revert"));
    git.create_tag("v1", &w).unwrap();
    assert!(
        git.log(10, true)
            .unwrap()
            .iter()
            .any(|c| c.refs.iter().any(|r| r == "tag: v1"))
    );
    git.checkout_commit(&w[..10]).unwrap();
    assert!(git.status(false).unwrap().branch.is_detached());
}

#[test]
fn ignore_path_listing_and_worktrees() {
    let sb = Sandbox::new("misc");
    let (root, git) = sb.init("r");
    commit_file(&git, "src/a.rs", "a", "init");
    write(&root, "build/out.o", "o");
    write(&root, ".gitignore", "*.tmp");
    git.ignore_path("build").unwrap();
    git.ignore_path("build/").unwrap();
    assert_eq!(
        read(&root, ".gitignore"),
        "*.tmp\n/build/\n",
        "한 번만, 폴더는 끝에 /"
    );
    assert!(matches!(
        git.ignore_path("../x"),
        Err(GitError::Rejected(_))
    ));
    let mut files = git.list_files().unwrap();
    files.sort();
    assert_eq!(files, [".gitignore", "src/a.rs"]);
    let ignored = git.status(true).unwrap();
    assert!(ignored.entries.iter().any(|e| e.kind == EntryKind::Ignored));

    let place = beamlink_git::default_location(&root, "feature/y");
    assert!(place.ends_with("r.worktrees/feature-y"));
    git.add_worktree(&place, "feature/y", true, None).unwrap();
    let trees = git.worktrees().unwrap();
    assert_eq!(trees.len(), 2);
    assert_eq!(trees[1].branch.as_deref(), Some("feature/y"));
    let tree = sb.git(&place);
    assert!(!tree.is_dirty().unwrap());
    write(&place, "dirty.txt", "d");
    assert!(tree.is_dirty().unwrap());
    assert!(
        git.remove_worktree(&place, false).is_err(),
        "더러우면 force 필요"
    );
    git.remove_worktree(&place, true).unwrap();
    assert_eq!(git.worktrees().unwrap().len(), 1);
    assert!(!place.exists());
    // 기존 브랜치로 만들기, 상대 경로 거절.
    git.add_worktree(&place, "feature/y", false, None).unwrap();
    assert!(matches!(
        git.add_worktree(Path::new("rel/path"), "x", true, None),
        Err(GitError::Rejected(_))
    ));
    assert!(git.submodules().is_empty());
}

/// 새 브랜치·기본 위치·setup 한 줄.
#[test]
fn create_worktree_with_new_branch_default_place_and_setup() {
    let sb = Sandbox::new("wt-new");
    let (root, git) = sb.init("app");
    commit_file(&git, "a.txt", "a", "init");
    write(
        &root,
        ".beamlink/worktree.json",
        r#"{"setup": ["echo hi", {"name": "S", "command": "touch made"}], "teardown": []}"#,
    );
    let made = git.create_worktree("  feature/z  ", None, true).unwrap();
    assert_eq!(made.branch, "feature/z");
    assert!(made.created_branch);
    assert_eq!(made.path, sb.dir.join("app.worktrees/feature-z"));
    assert_eq!(made.setup.as_deref(), Some("echo hi && touch made"));
    assert!(made.path.join("a.txt").exists());

    let quiet = git.create_worktree("", None, false).unwrap();
    assert_eq!(quiet.branch, "new", "빈 이름은 new");
    assert_eq!(quiet.setup, None, "setup 끔");
    assert!(matches!(
        git.create_worktree("-bad", None, true),
        Err(GitError::Rejected(_))
    ));
}

#[test]
fn create_worktree_reuses_a_free_branch_and_refuses_a_checked_out_one() {
    let sb = Sandbox::new("wt-reuse");
    let (_, git) = sb.init("app");
    commit_file(&git, "a.txt", "a", "init");
    git.run(&["branch", "old"]).unwrap();
    let made = git.create_worktree("old", None, true).unwrap();
    assert!(
        !made.created_branch,
        "다른 워크트리가 안 쓰는 브랜치는 그대로 체크아웃"
    );
    assert_eq!(made.setup, None, "설정 파일 없음");
    // 이미 체크아웃된 이름(old·main)은 새 브랜치로 만들려다 git 이 거절한다.
    let other = sb.dir.join("elsewhere");
    assert!(matches!(
        git.create_worktree("old", Some(&other), true),
        Err(GitError::Failed { .. })
    ));
    assert!(git.create_worktree("main", Some(&other), true).is_err());
    assert_eq!(git.worktrees().unwrap().len(), 2);
}

/// teardown 이 실패하면 폴더를 지우지 않는다. 성공하면 지운다.
#[test]
fn teardown_failure_stops_removal_and_success_lets_it_through() {
    let sb = Sandbox::new("wt-teardown");
    let (root, git) = sb.init("app");
    commit_file(&git, "a.txt", "a", "init");
    write(
        &root,
        ".beamlink/worktree.json",
        r#"{"teardown": ["printf ran > teardown-ran", "echo boom >&2; exit 3"]}"#,
    );
    let made = git.create_worktree("doomed", None, false).unwrap();
    let err = git.run_teardown(&made.path).unwrap_err();
    assert_eq!(
        err,
        GitError::Failed {
            command: "teardown".into(),
            status: 3,
            stderr: "boom".into()
        }
    );
    assert_eq!(err.to_string(), "boom");
    assert_eq!(
        read(&made.path, "teardown-ran"),
        "ran",
        "워크트리 안에서 돈다"
    );
    assert!(made.path.exists(), "실패하면 지우기 전 단계에서 멈춤");

    write(
        &root,
        ".beamlink/worktree.json",
        r#"{"teardown": [{"name": "clean", "command": "rm -f teardown-ran"}]}"#,
    );
    git.run_teardown(&made.path).unwrap();
    assert!(!made.path.join("teardown-ran").exists());
    git.remove_worktree(&made.path, false).unwrap();
    assert!(!made.path.exists());

    // 설정이 없으면 teardown 은 바로 성공.
    let (_, bare) = sb.init("plain");
    commit_file(&bare, "b", "b", "b");
    bare.run_teardown(&sb.dir).unwrap();
}

/// 서브모듈 저장소의 워크트리는 그 저장소 옆에 놓인다(현행 규칙: repoRoot 기준 기본 위치).
#[test]
fn submodule_worktree_lands_next_to_the_submodule() {
    let sb = Sandbox::new("wt-sub");
    let (_, lib) = sb.init("lib-src");
    commit_file(&lib, "l.txt", "l", "lib");
    let (app_root, app) = sb.init("app");
    commit_file(&app, "a.txt", "a", "app");
    app.run(&[
        "submodule",
        "add",
        "-q",
        sb.dir.join("lib-src").to_str().unwrap(),
        "libs/core",
    ])
    .unwrap();
    let sub = app.submodules();
    assert_eq!(sub, [app_root.join("libs/core")]);
    let inner = sb.git(&sub[0]);
    let made = inner.create_worktree("fix", None, false).unwrap();
    assert_eq!(made.path, app_root.join("libs/core.worktrees/fix"));
    assert_eq!(inner.worktrees().unwrap().len(), 2);
}

/// 폼이 고른 값 그대로: 기준 브랜치·지정 위치·setup 끔.
#[test]
fn create_worktree_at_uses_the_form_values() {
    use beamlink_git::WorktreeRequest;

    let sb = Sandbox::new("wt-form");
    let (root, git) = sb.init("app");
    commit_file(&git, "a.txt", "a", "init");
    git.run(&["switch", "-q", "-c", "release"]).unwrap();
    commit_file(&git, "r.txt", "r", "release only");
    git.run(&["switch", "-q", "main"]).unwrap();
    write(&root, ".beamlink/worktree.json", r#"{"setup": ["echo x"]}"#);

    let place = sb.dir.join("custom/lane");
    let made = git
        .create_worktree_at(&WorktreeRequest {
            branch: "feature/from-release".into(),
            create_branch: true,
            base: Some("release".into()),
            location: Some(place.clone()),
            run_setup: false,
        })
        .unwrap();
    assert_eq!(made.path, place);
    assert!(made.created_branch);
    assert_eq!(made.setup, None, "setup 끔");
    assert!(
        place.join("r.txt").exists(),
        "기준 브랜치(release)에서 갈라짐"
    );

    // 기존 브랜치를 그대로 체크아웃: 기준을 주면 거절, 빈 기준은 그대로 통과.
    assert!(matches!(
        git.create_worktree_at(&WorktreeRequest {
            branch: "release".into(),
            create_branch: false,
            base: Some("main".into()),
            location: Some(sb.dir.join("x")),
            run_setup: false,
        }),
        Err(GitError::Rejected(_))
    ));
    let reused = git
        .create_worktree_at(&WorktreeRequest {
            branch: "release".into(),
            create_branch: false,
            base: Some("  ".into()),
            location: Some(sb.dir.join("second")),
            run_setup: true,
        })
        .unwrap();
    assert_eq!(reused.setup.as_deref(), Some("echo x"));
    assert!(!reused.created_branch);
    assert!(sb.dir.join("second/r.txt").exists());
}
