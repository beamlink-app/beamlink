//! 에이전트 위임 준비를 실제 git 으로 확인한다: bare origin + 복제본, 새 워크트리(origin 기본 브랜치에서),
//! 다시 쓰기, 메인 체크아웃 브랜치 거절, 남의 폴더 거절, git 이 무시하는 .env 복사, 실행 파일 권한. HOME 은 시험 폴더.

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use beamlink_git::delegate::{self, prepare_worktree, write_run_files};

struct Sandbox {
    dir: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("bl-delegate-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self {
            dir: dir.canonicalize().unwrap(),
        }
    }
    fn home(&self) -> PathBuf {
        self.dir.join("home")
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

/// origin(main 에 base) + 복제본 work(로컬 main 은 origin 보다 한 커밋 뒤, 지금 브랜치 side).
fn setup(s: &Sandbox) -> PathBuf {
    let origin = s.dir.join("origin.git");
    let seed = s.dir.join("seed");
    std::fs::create_dir_all(&seed).unwrap();
    git(
        &s.dir,
        &[
            "init",
            "-q",
            "--bare",
            "-b",
            "main",
            origin.to_str().unwrap(),
        ],
    );
    git(&seed, &["init", "-q", "-b", "main"]);
    std::fs::write(seed.join(".gitignore"), ".env\n.env.*\n.envrc\n").unwrap();
    std::fs::write(seed.join("a.txt"), "a").unwrap();
    git(&seed, &["add", "-A"]);
    git(&seed, &["commit", "-q", "-m", "base"]);
    git(
        &seed,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&seed, &["push", "-q", "origin", "main"]);
    let work = s.dir.join("work");
    git(
        &s.dir,
        &[
            "clone",
            "-q",
            origin.to_str().unwrap(),
            work.to_str().unwrap(),
        ],
    );
    git(&work, &["switch", "-q", "-c", "side"]);
    // origin 이 앞으로 간다(새 브랜치는 이것을 기준으로 해야 한다).
    std::fs::write(seed.join("b.txt"), "b").unwrap();
    git(&seed, &["add", "-A"]);
    git(&seed, &["commit", "-q", "-m", "newer"]);
    git(&seed, &["push", "-q", "origin", "main"]);
    std::fs::write(work.join(".env"), "SECRET=1").unwrap();
    std::fs::create_dir_all(work.join("api")).unwrap();
    std::fs::write(work.join("api/.env.local"), "X=2").unwrap();
    std::fs::write(work.join(".envrc"), "no").unwrap();
    work
}

#[test]
fn creates_from_origin_default_reuses_and_copies_env() {
    let s = Sandbox::new("create");
    let work = setup(&s);
    let (branch, slug) = delegate::branch_for(None, "#12", "Fix login");
    let first = prepare_worktree(&work, &s.home(), &branch, &slug, true).unwrap();
    assert!(!first.reused);
    assert!(
        first
            .worktree
            .starts_with(s.home().join(".local/share/deck/worktrees"))
    );
    assert!(first.worktree.ends_with("issue-12-fix-login"));
    assert_eq!(
        git(&first.worktree, &["branch", "--show-current"]),
        "issue/12-fix-login"
    );
    assert!(
        first.worktree.join("b.txt").exists(),
        "fetch 한 origin/main 에서 시작"
    );
    let mut copied = first.copied.clone();
    copied.sort();
    assert_eq!(
        copied,
        [".env", "api/.env.local"],
        ".envrc 는 .env 가 아니다"
    );
    assert_eq!(
        std::fs::read_to_string(first.worktree.join(".env")).unwrap(),
        "SECRET=1"
    );
    let parent = first.worktree.parent().unwrap();
    assert_eq!(
        std::fs::metadata(parent).unwrap().permissions().mode() & 0o777,
        0o700
    );

    // 두 번째 — 같은 워크트리, 이미 있는 .env 는 덮지 않는다.
    std::fs::write(first.worktree.join(".env"), "MINE").unwrap();
    let again = prepare_worktree(&work, &s.home(), &branch, &slug, true).unwrap();
    assert!(again.reused && again.worktree == first.worktree && again.copied.is_empty());
    assert_eq!(
        std::fs::read_to_string(first.worktree.join(".env")).unwrap(),
        "MINE"
    );

    // 하위 폴더에서 부르면 워크트리의 같은 하위 폴더에서 시작한다.
    let sub = prepare_worktree(&work.join("api"), &s.home(), &branch, &slug, false).unwrap();
    assert_eq!(sub.dir, first.worktree.join("api"));
}

#[test]
fn refuses_main_checkout_branch_and_foreign_folder() {
    let s = Sandbox::new("refuse");
    let work = setup(&s);
    let error = prepare_worktree(&work, &s.home(), "side", "side", false).unwrap_err();
    assert!(error.to_string().contains("메인 체크아웃"), "{error}");
    let top = PathBuf::from(git(&work, &["rev-parse", "--show-toplevel"]));
    let taken = delegate::worktree_folder(&s.home(), &top, "taken");
    std::fs::create_dir_all(&taken).unwrap();
    let error = prepare_worktree(&work, &s.home(), "taken", "taken", false).unwrap_err();
    assert!(error.to_string().contains("이미 있지만"), "{error}");
    assert!(prepare_worktree(&work, &s.home(), "-x", "x", false).is_err());
    assert!(prepare_worktree(&work, &s.home(), "ok", "../x", false).is_err());
}

#[test]
fn remote_only_branch_is_tracked() {
    let s = Sandbox::new("remote");
    let work = setup(&s);
    let seed = s.dir.join("seed");
    git(&seed, &["switch", "-q", "-c", "feature/x"]);
    std::fs::write(seed.join("x.txt"), "x").unwrap();
    git(&seed, &["add", "-A"]);
    git(&seed, &["commit", "-q", "-m", "x"]);
    git(&seed, &["push", "-q", "origin", "feature/x"]);
    let made = prepare_worktree(&work, &s.home(), "feature/x", "feature-x", false).unwrap();
    assert!(made.worktree.join("x.txt").exists());
    assert_eq!(
        git(&made.worktree, &["rev-parse", "--abbrev-ref", "@{u}"]),
        "origin/feature/x"
    );
}

#[test]
fn run_files_are_private_and_per_folder() {
    let s = Sandbox::new("run");
    let a = write_run_files(&s.home(), Path::new("/w/a"), "do it", "opus\nx", " high ").unwrap();
    let b = write_run_files(&s.home(), Path::new("/w/b"), "other", "", "").unwrap();
    assert_ne!(a.task, b.task);
    assert_eq!(std::fs::read_to_string(&a.task).unwrap(), "do it");
    assert_eq!(
        std::fs::read_to_string(&a.opts).unwrap(),
        "opus x\nhigh\n",
        "한 줄로"
    );
    for path in [&a.task, &a.opts] {
        assert_eq!(
            std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let run = a.task.parent().unwrap();
    assert_eq!(
        std::fs::metadata(run).unwrap().permissions().mode() & 0o777,
        0o700
    );
    // 만든 명령을 sh 로 돌리면 옵션이 변수로 읽힌다(에이전트 대신 echo).
    let command = delegate::launch_command(
        r#"printf '%s|%s|%s' "$BL_MODEL" "$BL_EFFORT" "$(cat {file})""#,
        &s.dir,
        &a,
    );
    let out = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(&command)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "opus x|high|do it");
    let zsh = std::process::Command::new("/bin/zsh")
        .arg("-f")
        .arg("-c")
        .arg(delegate::launch_command(
            "printf '[%s]' ${BL_MODEL:+--model} ${BL_MODEL:+\"$BL_MODEL\"} {file}",
            &s.dir,
            &a,
        ))
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&zsh.stdout),
        format!("[--model][opus x][{}]", a.task.display()),
        "zsh 에서도 플래그와 값이 두 인자로"
    );
}
