//! Find in Files 검색(`search.rs`) 시험.
//!
//! 엔진은 셸 없이 직접 띄우고 rg 는 `--json`, git grep 은 `-z`, grep 은 `--null` 로 읽는다. 같은 출력 → 같은 결과,
//! 같은 실패 → 같은 처리(폴백 여부)를 본다. 엔진은 가짜 실행 파일로 대신한다(사용자 데이터·네트워크 없음).

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use beamlink_git::search::{
    self, Cancel, Engine, Options, SearchError, arguments, parse_null_line, parse_ripgrep_line,
};

struct Sandbox {
    dir: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("bl-refsearch-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("tree")).unwrap();
        let dir = dir.canonicalize().unwrap();
        std::fs::write(dir.join("tree/a.txt"), "needle fallback\n").unwrap();
        Self { dir }
    }

    fn tree(&self) -> PathBuf {
        self.dir.join("tree")
    }

    fn repository(&self) {
        let ok = std::process::Command::new("/usr/bin/git")
            .current_dir(self.tree())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(["init", "-q", "-b", "main"])
            .status()
            .unwrap()
            .success();
        assert!(ok);
    }

    /// 부르면 표지 파일을 남기고 `body` 를 실행하는 가짜 엔진.
    fn engine(&self, name: &str, body: &str) -> PathBuf {
        let path = self.dir.join(name);
        let marker = self.dir.join(format!("{name}.ran"));
        std::fs::write(
            &path,
            format!("#!/bin/sh\n: > '{}'\n{body}", marker.display()),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn ran(&self, name: &str) -> bool {
        self.dir.join(format!("{name}.ran")).exists()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn from(
    rg: Option<PathBuf>,
    git: &Path,
    grep: &Path,
    root: &Path,
    cancel: &Cancel,
    timeout: Duration,
) -> Result<search::Found, SearchError> {
    search::search_from(
        rg,
        git,
        grep,
        root,
        "needle",
        &Options::default(),
        cancel,
        timeout,
    )
}

// ── 엔진 폴백 ──

/// rg 를 띄우지 못하면 저장소에서는 git grep 으로 한 번 더.
#[test]
fn rg_launch_failure_falls_back_to_git_grep_then_grep() {
    let sb = Sandbox::new("launch");
    let missing_rg = sb.dir.join("no-such-rg");
    let grep = Path::new("/usr/bin/grep");
    // 저장소가 아닌 폴더 → grep.
    if beamlink_git::repository_root(&sb.tree()).is_none() {
        let found = from(
            Some(missing_rg.clone()),
            beamlink_git::git_path(),
            grep,
            &sb.tree(),
            &Cancel::new(),
            Duration::from_secs(30),
        )
        .unwrap();
        assert_eq!(found.engine, Engine::Grep);
        assert_eq!(found.matches[0].preview, "needle fallback");
    }
    sb.repository();
    let found = from(
        Some(missing_rg),
        beamlink_git::git_path(),
        grep,
        &sb.tree(),
        &Cancel::new(),
        Duration::from_secs(30),
    )
    .unwrap();
    assert_eq!(found.engine, Engine::GitGrep);
    assert_eq!(found.matches[0].preview, "needle fallback");
}

/// 돌다가
/// 시간이 다 된 엔진은 다른 엔진으로 넘기지 않는다.
#[test]
fn a_timed_out_engine_does_not_start_another() {
    let sb = Sandbox::new("timeout");
    sb.repository();
    let rg = sb.engine("rg", "exec sleep 30\n");
    let git = sb.engine("git", "exec sleep 30\n");
    let grep = sb.engine("grep", "exit 1\n");
    let error = from(
        Some(rg),
        &git,
        &grep,
        &sb.tree(),
        &Cancel::new(),
        Duration::from_millis(300),
    )
    .unwrap_err();
    assert_eq!(error, SearchError::TimedOut("rg"));
    assert!(sb.ran("rg") && !sb.ran("git") && !sb.ran("grep"));
    let error = from(
        None,
        &git,
        &grep,
        &sb.tree(),
        &Cancel::new(),
        Duration::from_millis(300),
    )
    .unwrap_err();
    assert_eq!(error, SearchError::TimedOut("git grep"));
    assert!(!sb.ran("grep"));
}

/// 취소된 검색은 빈 결과로 끝나고 다른 엔진을 띄우지 않는다.
#[test]
fn a_cancelled_search_does_not_fall_back() {
    let sb = Sandbox::new("cancel");
    let rg = sb.engine("rg", "exec sleep 30\n");
    let grep = sb.engine("grep", "exit 1\n");
    let cancel = Cancel::new();
    cancel.cancel();
    let found = from(
        Some(rg),
        beamlink_git::git_path(),
        &grep,
        &sb.tree(),
        &cancel,
        Duration::from_secs(30),
    )
    .unwrap();
    assert!(found.cancelled && found.matches.is_empty());
    assert!(!sb.ran("grep"));
}

/// 잘못된 정규식은 엔진의 실패(종료 코드·stderr)를 그대로 돌려주고 검색 화면이 그 글을 보인다.
#[test]
fn an_invalid_regex_is_a_failure_with_the_engine_message() {
    let sb = Sandbox::new("regex");
    let error = search::search_with(
        Engine::Grep,
        Path::new("/usr/bin/grep"),
        &sb.tree(),
        "(",
        &Options {
            regex: true,
            ..Options::default()
        },
        &Cancel::new(),
        Duration::from_secs(30),
    )
    .unwrap_err();
    match error {
        SearchError::Failed { engine, status, .. } => {
            assert_eq!(engine, "grep");
            assert!(status > 1, "{status}");
        }
        other => panic!("{other:?}"),
    }
}

/// 일치 없이 실패 코드로 끝나면 실패, stderr 를 담는다.
#[test]
fn a_failing_engine_reports_its_stderr() {
    let sb = Sandbox::new("fail");
    let broken = sb.engine("broken", "echo boom >&2\nexit 2\n");
    let error = search::search_with(
        Engine::Grep,
        &broken,
        &sb.tree(),
        "needle",
        &Options::default(),
        &Cancel::new(),
        Duration::from_secs(30),
    )
    .unwrap_err();
    assert_eq!(
        error,
        SearchError::Failed {
            engine: "grep",
            status: 2,
            stderr: "boom".into()
        }
    );
}

// ── 결과 경로 ──

/// 같은 일치가 rg(JSON)·grep(NUL) 어느 쪽에서 와도
/// 같은 경로·줄·미리보기·범위(`./` 접두어는 뗀다).
#[test]
fn rg_and_grep_hits_have_the_same_identity() {
    let options = Options::default();
    let rg = parse_ripgrep_line(
        br#"{"type":"match","data":{"path":{"text":"./src/main.js"},"lines":{"text":"const needle = 1;\n"},"line_number":12,"absolute_offset":0,"submatches":[{"match":{"text":"needle"},"start":6,"end":12}]}}"#,
    )
    .unwrap();
    let grep =
        parse_null_line(b"src/main.js\x0012:const needle = 1;\n", "needle", &options).unwrap();
    let dotted = parse_null_line(
        b"./src/main.js\x0012:const needle = 1;\n",
        "needle",
        &options,
    )
    .unwrap();
    assert_eq!(rg, grep);
    assert_eq!(grep, dotted);
    assert_eq!((rg.path.as_str(), rg.line), ("src/main.js", 12));
}

/// 경로의
/// `:` 는 경로에 남는다(우리 rg 는 JSON 이라 처음부터 나뉘어 온다).
#[test]
fn colons_stay_in_paths() {
    let options = Options::default();
    let git_grep = parse_null_line(b"a:b/f.js\x004\x00needle: here\n", "needle", &options).unwrap();
    assert_eq!(
        (
            git_grep.path.as_str(),
            git_grep.line,
            git_grep.preview.as_str()
        ),
        ("a:b/f.js", 4, "needle: here")
    );
    let grep = parse_null_line(b"./a:b/f.js\x001:needle here\n", "needle", &options).unwrap();
    assert_eq!(
        (grep.path.as_str(), grep.line, grep.preview.as_str()),
        ("a:b/f.js", 1, "needle here")
    );
}

/// 줄 번호 뒤 첫 `:` 까지만 번호다.
#[test]
fn content_starting_with_digits_and_a_colon_is_kept() {
    let m = parse_null_line(
        b"./src/main.js\x003:42: needle answer\n",
        "needle",
        &Options::default(),
    )
    .unwrap();
    assert_eq!(
        (m.path.as_str(), m.line, m.preview.as_str()),
        ("src/main.js", 3, "42: needle answer")
    );
    assert_eq!(m.ranges, vec![(4, 10)]);
}

// ── 검색 옵션 ──

/// 옵션 전달: 대소문자 구분·단어·정규식을
/// 켜면 grep 계열은 `-w` 가 있고 `-i`·`-F` 가 없다. rg 는 같은 뜻의 긴 인자. 결과 줄 상한은 우리 결과 상한
/// (`max_results`)이 대신한다.
#[test]
fn options_become_engine_flags() {
    let options = Options {
        case_sensitive: true,
        whole_word: true,
        regex: true,
        ..Options::default()
    };
    for engine in [Engine::GitGrep, Engine::Grep] {
        let args = arguments(engine, "needle", &options);
        assert!(args.contains(&"-w".to_string()), "{engine:?}");
        assert!(!args.contains(&"-i".to_string()) && !args.contains(&"-F".to_string()));
        assert!(args.contains(&"-E".to_string()));
    }
    let rg = arguments(Engine::Ripgrep, "needle", &options);
    assert!(
        rg.contains(&"--word-regexp".to_string()) && rg.contains(&"--case-sensitive".to_string())
    );
    assert!(
        !rg.contains(&"--fixed-strings".to_string()) && !rg.contains(&"--ignore-case".to_string())
    );
    // rg 는 `--json`(경로가 따로 온다).
    assert!(rg.contains(&"--json".to_string()));
}

// ── ⌘P 순위 ──

/// ⌘P 순위(`fuzzy_rank`): 파일 이름 일치가 먼저이고 퍼지로 찾는다. 매번 전체 목록을 다시 매긴다(좁힐 때 이전 결과만 보는 최적화는 없다). 결과
/// 순서만 같으면 된다.
#[test]
fn quick_open_ranks_name_hits_first_and_is_fuzzy() {
    use beamlink_git::search::fuzzy_rank;
    let files: Vec<String> = [
        "docs/domain.md",
        "src/lib/main.js",
        "main.go",
        "src/models/user_account.rb",
    ]
    .map(String::from)
    .to_vec();
    assert_eq!(
        fuzzy_rank("main", &files, 200),
        ["main.go", "src/lib/main.js", "docs/domain.md"]
    );
    assert_eq!(
        fuzzy_rank("usracc", &files, 200),
        ["src/models/user_account.rb"]
    );
    let index: Vec<String> = ["a/alpha.js", "b/beta.js", "c/alphabet.txt"]
        .map(String::from)
        .to_vec();
    assert_eq!(
        fuzzy_rank("alp", &index, 200),
        ["a/alpha.js", "c/alphabet.txt"]
    );
    assert_eq!(
        fuzzy_rank("alpha.", &index, 200),
        ["a/alpha.js", "c/alphabet.txt"]
    );
    assert_eq!(
        fuzzy_rank("be", &index, 200),
        ["b/beta.js", "c/alphabet.txt"]
    );
    assert!(fuzzy_rank("zz", &["src/x.js".to_string()], 200).is_empty());
}
