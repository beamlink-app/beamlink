//! 내용 검색·파일 목록을 실제 git·grep(·rg 가 있으면)으로 확인한다.

use std::path::{Path, PathBuf};
use std::time::Duration;

use beamlink_git::search::{self, Cancel, Engine, Options};

struct Sandbox {
    dir: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("bl-search-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        let sandbox = Self { dir };
        sandbox.write("a b.txt", "Alpha one\nbeta alpha\n");
        sandbox.write("d/c.txt", "x:alpha\n");
        sandbox.write("d/\u{d55c}.txt", "\u{d55c}\u{ae00} ALPHA\n");
        sandbox.write("node_modules/m.js", "alpha\n");
        sandbox.write("-rf.txt", "--alpha--\n");
        sandbox
    }

    fn write(&self, rel: &str, text: &str) {
        let path = self.dir.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn git(&self, args: &[&str]) {
        let ok = std::process::Command::new("/usr/bin/git")
            .current_dir(&self.dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(args)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?}");
    }

    fn repository(&self) {
        self.git(&["init", "-q", "-b", "main"]);
        self.write(".gitignore", "node_modules/\n");
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn run(engine: Engine, exe: &Path, root: &Path, query: &str, options: &Options) -> search::Found {
    search::search_with(
        engine,
        exe,
        root,
        query,
        options,
        &Cancel::new(),
        Duration::from_secs(30),
    )
    .unwrap_or_else(|e| panic!("{engine:?}: {e}"))
}

fn paths(found: &search::Found) -> Vec<(String, u64)> {
    let mut out: Vec<_> = found
        .matches
        .iter()
        .map(|m| (m.path.clone(), m.line))
        .collect();
    out.sort();
    out
}

#[test]
fn git_grep_and_grep_agree_and_skip_ignored_folders() {
    let sandbox = Sandbox::new("agree");
    sandbox.repository();
    let options = Options::default();
    let git = run(
        Engine::GitGrep,
        Path::new("/usr/bin/git"),
        &sandbox.dir,
        "alpha",
        &options,
    );
    let grep = run(
        Engine::Grep,
        Path::new("/usr/bin/grep"),
        &sandbox.dir,
        "alpha",
        &options,
    );
    let expected = vec![
        ("-rf.txt".to_string(), 1),
        ("a b.txt".to_string(), 1),
        ("a b.txt".to_string(), 2),
        ("d/c.txt".to_string(), 1),
        ("d/\u{d55c}.txt".to_string(), 1),
    ];
    assert_eq!(
        paths(&git),
        expected,
        "git grep(무시 폴더 제외, 공백·한글 경로)"
    );
    assert_eq!(paths(&grep), expected, "grep --null(건너뛸 폴더 제외)");
    let hangul = grep
        .matches
        .iter()
        .find(|m| m.path.ends_with(".txt") && m.preview.contains("ALPHA"))
        .unwrap();
    let (start, end) = hangul.ranges[0];
    assert_eq!(&hangul.preview[start..end], "ALPHA", "대소문자 무시 범위");
}

#[test]
fn options_change_what_matches() {
    let sandbox = Sandbox::new("options");
    sandbox.repository();
    let git = Path::new("/usr/bin/git");
    let exact = Options {
        case_sensitive: true,
        ..Options::default()
    };
    let found = run(Engine::GitGrep, git, &sandbox.dir, "Alpha", &exact);
    assert_eq!(paths(&found), vec![("a b.txt".to_string(), 1)]);
    let regex = Options {
        regex: true,
        ..Options::default()
    };
    let found = run(Engine::GitGrep, git, &sandbox.dir, "^x:al", &regex);
    assert_eq!(paths(&found), vec![("d/c.txt".to_string(), 1)]);
    // 옵션처럼 생긴 쿼리도 쿼리로 찾는다.
    let found = run(
        Engine::GitGrep,
        git,
        &sandbox.dir,
        "--alpha",
        &Options::default(),
    );
    assert_eq!(paths(&found), vec![("-rf.txt".to_string(), 1)]);
    // 일치 없음은 오류가 아니다.
    let none = run(
        Engine::Grep,
        Path::new("/usr/bin/grep"),
        &sandbox.dir,
        "zzzz-nothing",
        &Options::default(),
    );
    assert!(none.matches.is_empty() && !none.truncated);
}

#[test]
fn limit_stops_early_and_says_so() {
    let sandbox = Sandbox::new("limit");
    sandbox.write("big.txt", &"alpha\n".repeat(5000));
    let options = Options {
        max_results: 10,
        ..Options::default()
    };
    let found = run(
        Engine::Grep,
        Path::new("/usr/bin/grep"),
        &sandbox.dir,
        "alpha",
        &options,
    );
    assert_eq!(found.matches.len(), 10);
    assert!(found.truncated);
}

#[test]
fn cancel_returns_what_was_found() {
    let sandbox = Sandbox::new("cancel");
    // 끝나지 않는 가짜 엔진: 한 줄 찍고 오래 잔다.
    let fake = sandbox.dir.join("slow");
    std::fs::write(
        &fake,
        "#!/bin/sh\nprintf './a.txt\\0001:alpha\\n'\nexec sleep 30\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let cancel = Cancel::new();
    let trigger = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        trigger.cancel();
    });
    let started = std::time::Instant::now();
    let found = search::search_with(
        Engine::Grep,
        &fake,
        &sandbox.dir,
        "alpha",
        &Options::default(),
        &cancel,
        Duration::from_secs(30),
    )
    .unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "취소가 바로 먹어야 한다"
    );
    assert!(found.cancelled);
    assert_eq!(paths(&found), vec![("a.txt".to_string(), 1)]);
    // 시간 초과: 그때까지 찾은 것이 있으면 부분 결과(더 있을 수 있음), 하나도 없으면 오류.
    let partial = search::search_with(
        Engine::Grep,
        &fake,
        &sandbox.dir,
        "alpha",
        &Options::default(),
        &Cancel::new(),
        Duration::from_millis(300),
    )
    .unwrap();
    assert!(partial.truncated && !partial.cancelled);
    assert_eq!(paths(&partial), vec![("a.txt".to_string(), 1)]);
    let silent = sandbox.dir.join("silent");
    std::fs::write(&silent, "#!/bin/sh\nexec sleep 30\n").unwrap();
    std::fs::set_permissions(&silent, std::fs::Permissions::from_mode(0o755)).unwrap();
    let error = search::search_with(
        Engine::Grep,
        &silent,
        &sandbox.dir,
        "alpha",
        &Options::default(),
        &Cancel::new(),
        Duration::from_millis(300),
    )
    .unwrap_err();
    assert_eq!(error, search::SearchError::TimedOut("grep"));
}

#[test]
fn ripgrep_when_installed() {
    let Some(rg) = beamlink_git::run::locate("rg") else {
        eprintln!("rg 없음 — 건너뜀");
        return;
    };
    let sandbox = Sandbox::new("rg");
    sandbox.repository();
    let found = run(
        Engine::Ripgrep,
        &rg,
        &sandbox.dir,
        "alpha",
        &Options::default(),
    );
    assert!(paths(&found).contains(&("a b.txt".to_string(), 2)));
    assert!(
        !found
            .matches
            .iter()
            .any(|m| m.path.starts_with("node_modules"))
    );
    for m in &found.matches {
        for (s, e) in &m.ranges {
            assert!(m.preview[*s..*e].eq_ignore_ascii_case("alpha"), "{m:?}");
        }
    }
}

#[test]
fn file_lists_use_git_or_walk() {
    let sandbox = Sandbox::new("files");
    let mut walked = search::list_files(&sandbox.dir);
    walked.sort();
    assert!(walked.contains(&"d/c.txt".to_string()));
    assert!(
        !walked.iter().any(|p| p.starts_with("node_modules")),
        "걷기는 무거운 폴더를 건너뛴다"
    );
    sandbox.repository();
    let listed = search::list_files(&sandbox.dir);
    assert!(listed.contains(&".gitignore".to_string()) && listed.contains(&"a b.txt".to_string()));
    assert!(
        !listed.iter().any(|p| p.starts_with("node_modules")),
        "git 목록은 ignore 를 따른다"
    );
    assert_eq!(search::walk(&sandbox.dir, 2).len(), 2, "상한");
}
