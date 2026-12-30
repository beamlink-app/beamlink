//! git 상태·변경 목록·패치·파서·대상 폴더 시험.
//!
//! 같은 입력 → 같은 기대값을 원칙으로 하되, 우리 구현이 다르게 정한 곳은 우리 동작을 기대값으로 두고 그 차이를
//! 시험마다 적는다.
//! - 상태는 porcelain **v2** `-z` 로 읽는다.
//! - git 이 준 순서(실제 git 은 경로순)를 그대로 쓰므로, 순서를
//!   임의로 준 입력은 정렬해서 비교한다.
//! - 실제 git 이 필요한 것은 HOME·전역 설정을 격리한 임시 저장소로 확인한다(사용자 데이터·네트워크 없음).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use beamlink_git::{
    EntryKind, FileState, Git, parse_diff, parse_status, parse_worktrees, repository_root,
};

static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Sandbox {
    dir: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "bl-refgit-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("home")).unwrap();
        let dir = dir.canonicalize().unwrap();
        std::fs::write(
            dir.join("gitconfig"),
            "[user]\n\tname = T\n\temail = t@example.com\n[init]\n\tdefaultBranch = main\n\
             [commit]\n\tgpgsign = false\n",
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

    fn init(&self, name: &str) -> (PathBuf, Git) {
        let root = self.dir.join(name);
        std::fs::create_dir_all(&root).unwrap();
        let git = self.git(&root);
        git.run(&["init", "-q"]).unwrap();
        (root, git)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn write(root: &Path, rel: &str, bytes: &[u8]) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

fn records(lines: &[&str]) -> Vec<u8> {
    let mut data = lines.join("\0").into_bytes();
    data.push(0);
    data
}

fn sorted(mut items: Vec<(String, &'static str)>) -> Vec<(String, &'static str)> {
    items.sort();
    items
}

// ── 상태 ──

/// 한 글자 배지: `?`·`??` = 추적 안 됨 U, `UU`·`AA` = 충돌 !,
/// staged 쪽은 index 글자, 작업 트리 쪽은 worktree 글자, 빈 값은 M.
#[test]
fn badges_follow_the_porcelain_letters() {
    let status = parse_status(&records(&[
        "? new.txt",
        "u UU N... 100644 100644 100644 100644 a b c both.txt",
        "u AA N... 000000 100644 100644 100644 a b c added.txt",
        "1 M. N... 100644 100644 100644 a b staged.txt",
        "1 MD N... 100644 100644 000000 a b gone.txt",
        "1 .. N... 100644 100644 100644 a b quiet.txt",
    ]));
    let e = &status.entries;
    assert_eq!(e[0].state().badge(), "U");
    assert_eq!(e[0].unstaged_state().badge(), "U");
    assert_eq!(e[1].state().badge(), "!");
    assert_eq!(e[2].state().badge(), "!");
    assert_eq!(e[3].staged_state().badge(), "M");
    assert_eq!(e[4].staged_state().badge(), "M");
    assert_eq!(e[4].unstaged_state().badge(), "D");
    assert_eq!(e[5].unstaged_state().badge(), "M", "빈 글자는 M");
}

/// 충돌은 staged·unstaged 와 따로 나뉜다(v2 레코드).
/// 패널은 충돌을 따로 모으고 변경 목록에서 뺀다(`assets/git/panel.js` changesView 의 거르기와 같은 조건).
/// 추가·삭제 줄 수와 dir·name 나누기는 상태에 없다(패널이 그릴 때 경로를 나눈다).
#[test]
fn conflicts_are_kept_out_of_staged_and_unstaged() {
    let status = parse_status(&records(&[
        "# branch.head main",
        "# branch.ab +2 -1",
        "1 M. N... 100644 100644 100644 a b b.js",
        "u UU N... 100644 100644 100644 100644 a b c c.js",
        "? a/x.js",
        "1 .D N... 100644 100644 000000 a b d.js",
    ]));
    let conflicts: Vec<&str> = status
        .conflicted()
        .iter()
        .map(|e| e.path.as_str())
        .collect();
    assert_eq!(conflicts, ["c.js"]);
    let staged: Vec<(&str, &str)> = status
        .staged()
        .iter()
        .map(|e| (e.path.as_str(), e.staged_state().badge()))
        .collect();
    assert_eq!(staged, [("b.js", "M")]);
    let changes: Vec<(&str, &str)> = status
        .unstaged()
        .iter()
        .filter(|e| e.kind != EntryKind::Unmerged)
        .map(|e| (e.path.as_str(), e.unstaged_state().badge()))
        .collect();
    assert_eq!(changes, [("a/x.js", "U"), ("d.js", "D")]);
    assert_eq!(status.entries[3].original_path, None);
    assert_eq!(status.branch.ahead, 2);
    // changeCount = 4: 무시되지 않은 항목 수.
    assert_eq!(
        status
            .entries
            .iter()
            .filter(|e| e.kind != EntryKind::Ignored)
            .count(),
        4
    );
}

/// 브랜치·이름 바꿈·충돌·추적 안 된 파일을 v2 로 읽는다. 앞섬·뒤처짐은 `upstream` 이 있을 때만 믿는다.
#[test]
fn branch_renames_conflicts_and_untracked() {
    let status = parse_status(&records(&[
        "# branch.oid 1234",
        "# branch.head feature",
        "# branch.upstream origin/feature",
        "# branch.ab +3 -2",
        "2 R. N... 100644 100644 100644 a b R100 new.js",
        "old.js",
        "1 .M N... 100644 100644 100644 a b mod.js",
        "1 MM N... 100644 100644 100644 a b both.js",
        "u UU N... 100644 100644 100644 100644 a b c conflict.js",
        "? dir/new.txt",
        "! ignored",
    ]));
    assert_eq!(status.branch.head.as_deref(), Some("feature"));
    assert_eq!((status.branch.ahead, status.branch.behind), (3, 2));
    assert!(status.branch.upstream.is_some());
    let staged: Vec<(String, &str, Option<String>)> = {
        let mut v: Vec<_> = status
            .staged()
            .iter()
            .map(|e| {
                (
                    e.path.clone(),
                    e.staged_state().badge(),
                    e.original_path.clone(),
                )
            })
            .collect();
        v.sort();
        v
    };
    assert_eq!(
        staged,
        [
            ("both.js".to_string(), "M", None),
            ("new.js".to_string(), "R", Some("old.js".to_string()))
        ]
    );
    let changes = sorted(
        status
            .unstaged()
            .iter()
            .filter(|e| e.kind != EntryKind::Unmerged)
            .map(|e| (e.path.clone(), e.unstaged_state().badge()))
            .collect(),
    );
    assert_eq!(
        changes,
        [
            ("both.js".to_string(), "M"),
            ("dir/new.txt".to_string(), "U"),
            ("mod.js".to_string(), "M")
        ]
    );
    let conflicts: Vec<&str> = status
        .conflicted()
        .iter()
        .map(|e| e.path.as_str())
        .collect();
    assert_eq!(conflicts, ["conflict.js"]);
}

/// 첫 커밋 전·분리 HEAD: v2 는 첫 커밋 전에도 `branch.head` 에 이름을 준다.
/// 분리 HEAD 는 `(detached)` 표시와 `is_detached`(패널은 브랜치 이름 대신 해시).
#[test]
fn unborn_and_detached_heads() {
    let unborn = parse_status(&records(&[
        "# branch.oid (initial)",
        "# branch.head main",
        "? a",
    ]));
    assert_eq!(unborn.branch.head.as_deref(), Some("main"));
    assert!(!unborn.branch.is_detached());
    let detached = parse_status(&records(&["# branch.oid abc", "# branch.head (detached)"]));
    assert!(detached.branch.is_detached());
}

/// 오류 문구를 읽지 않고 저장소 꼭대기를 직접
/// 찾는다. 저장소가 아닌 폴더·없는 폴더 = None(패널은 "저장소가 아님" 화면), 저장소면 꼭대기.
#[test]
fn folders_without_a_repository_have_no_root() {
    let sb = Sandbox::new("missing");
    let plain = sb.dir.join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    // 임시 폴더 위로 저장소가 없어야 의미가 있다(있으면 이 검사만 건너뛴다).
    if repository_root(&sb.dir).is_none() {
        assert_eq!(repository_root(&plain), None);
    }
    assert_eq!(repository_root(&sb.dir.join("nope")), None);
    let (root, _git) = sb.init("r");
    std::fs::create_dir_all(root.join("sub")).unwrap();
    assert_eq!(repository_root(&root.join("sub")), Some(root));
}

// ── 변경 목록 ──

/// 같은 파일 상태를 실제 저장소로 만든다. 패널은 Staged
/// 다음 변경 순서로 그리고, 파일은 git 순서(경로순)다. 트리 보기·접기·걸러 보기는 우리 변경 목록에 없다
/// (현행 Mac 앱 Git 화면처럼 목록만).
#[test]
fn staged_then_changes_in_path_order() {
    let sb = Sandbox::new("rows");
    let (root, git) = sb.init("r");
    for rel in ["src/a.js", "src/lib/deep/x.js", "README.md"] {
        write(&root, rel, b"one\n");
    }
    git.stage(&[
        "src/a.js".into(),
        "src/lib/deep/x.js".into(),
        "README.md".into(),
    ])
    .unwrap();
    git.commit("init").unwrap();
    write(&root, "src/a.js", b"two\n");
    git.stage(&["src/a.js".into()]).unwrap();
    write(&root, "src/lib/deep/x.js", b"two\n");
    write(&root, "src/lib/deep/y.js", b"new\n");
    write(&root, "README.md", b"two\n");
    let status = git.status(false).unwrap();
    let staged: Vec<&str> = status.staged().iter().map(|e| e.path.as_str()).collect();
    assert_eq!(staged, ["src/a.js"]);
    let changes: Vec<&str> = status
        .unstaged()
        .iter()
        .filter(|e| e.kind != EntryKind::Unmerged)
        .map(|e| e.path.as_str())
        .collect();
    assert_eq!(
        changes,
        ["README.md", "src/lib/deep/x.js", "src/lib/deep/y.js"]
    );
    assert_eq!(status.entries.len(), 4);
}

// ── 패치 ──

/// 추적 안 된 새 파일의 diff: git 에 `/dev/null` 과 비교시켜 같은 모양을 받는다: 두 줄이면 `@@ -0,0 +1,2 @@`, 끝 개행 없으면 표시 줄, 빈 파일은
/// hunk 없음.
#[test]
fn untracked_files_diff_against_dev_null() {
    let sb = Sandbox::new("untracked");
    let (root, git) = sb.init("r");
    write(&root, "a.txt", b"x\ny\n");
    write(&root, "b", b"z");
    write(&root, "e", b"");
    let a = parse_diff(&git.diff("a.txt", false, true).unwrap());
    assert_eq!(a.len(), 1);
    assert_eq!(a[0].old_path, None);
    assert_eq!(a[0].new_path.as_deref(), Some("a.txt"));
    assert!(
        a[0].header_lines
            .iter()
            .any(|l| l == "new file mode 100644")
    );
    assert_eq!(a[0].hunks[0].header, "@@ -0,0 +1,2 @@");
    let texts: Vec<&str> = a[0].hunks[0]
        .lines
        .iter()
        .map(|l| l.text.as_str())
        .collect();
    assert_eq!(texts, ["x", "y"]);
    let b = &parse_diff(&git.diff("b", false, true).unwrap())[0];
    let last = b.hunks[0].lines.last().unwrap();
    assert_eq!(last.kind, beamlink_git::LineKind::NoNewline);
    assert!(
        b.patch_for_hunk(0)
            .unwrap()
            .ends_with("+z\n\\ No newline at end of file\n")
    );
    let e = parse_diff(&git.diff("e", false, true).unwrap());
    assert!(e.len() <= 1 && e.iter().all(|f| f.hunks.is_empty()));
}

/// 이진 판정은 git 의 판단(`Binary files …`)을
/// 그대로 쓴다: NUL 이 든 파일은 이진, 아니면 글자.
#[test]
fn binary_detection_comes_from_git() {
    let sb = Sandbox::new("binary");
    let (root, git) = sb.init("r");
    write(&root, "bin", b"ab\0c");
    write(&root, "text", b"abc\n");
    let bin = &parse_diff(&git.diff("bin", false, true).unwrap())[0];
    assert!(bin.is_binary && bin.hunks.is_empty());
    let text = &parse_diff(&git.diff("text", false, true).unwrap())[0];
    assert!(!text.is_binary);
}

/// 결합 diff(충돌 중 파일) — splitCombined 가 떼어 내는 것을 실제 git 으로 만든다. diff 탭은 이 파일에 hunk
/// 단추를 내지 않는다(`is_combined`).
#[test]
fn conflicted_file_diff_is_combined_without_hunks() {
    let sb = Sandbox::new("combined");
    let (root, git) = sb.init("r");
    write(&root, "f.txt", b"base\n");
    git.stage(&["f.txt".into()]).unwrap();
    git.commit("base").unwrap();
    git.run(&["checkout", "-q", "-b", "side"]).unwrap();
    write(&root, "f.txt", b"theirs\n");
    git.stage(&["f.txt".into()]).unwrap();
    git.commit("side").unwrap();
    git.run(&["checkout", "-q", "main"]).unwrap();
    write(&root, "f.txt", b"ours\n");
    git.stage(&["f.txt".into()]).unwrap();
    git.commit("ours").unwrap();
    let merged = git.run(&["merge", "side"]);
    assert!(merged.is_err(), "충돌이 나야 한다");
    let files = parse_diff(&git.diff("f.txt", false, false).unwrap());
    assert_eq!(files.len(), 1);
    assert!(files[0].is_combined, "{:?}", files[0].header_lines);
    assert!(files[0].hunks.is_empty());
}

// ── 파서 ──

/// 커밋 제목은 로그 레코드, 본문은 `%b`. 머리 빈 줄은 본문에 없다.
#[test]
fn commit_detail_splits_subject_and_body() {
    let sb = Sandbox::new("detail");
    let (root, git) = sb.init("r");
    write(&root, "a", b"1\n");
    git.stage(&["a".into()]).unwrap();
    git.commit("Subject line\n\nBody text\n").unwrap();
    let hash = git.log(1, false).unwrap()[0].hash.clone();
    let detail = git.commit_detail(&hash).unwrap();
    assert_eq!(detail.commit.subject, "Subject line");
    assert_eq!(detail.body, "Body text");
    assert!(detail.commit.parents.is_empty(), "첫 커밋은 부모 없음");
}

/// stash 줄은 번호·메시지만.
#[test]
fn stash_list_reads_index_and_message() {
    let sb = Sandbox::new("stash");
    let (root, git) = sb.init("r");
    write(&root, "a", b"1\n");
    git.stage(&["a".into()]).unwrap();
    git.commit("init").unwrap();
    write(&root, "a", b"2\n");
    git.stash_push(None).unwrap();
    let stashes = git.stashes().unwrap();
    assert_eq!(stashes.len(), 1);
    assert_eq!(stashes[0].index, 0);
    assert!(
        stashes[0].message.starts_with("WIP on main"),
        "{}",
        stashes[0].message
    );
}

/// 웹 주소를 만들지 않고 (호스트, owner/repo)로 포지를 고른다. 같은 입력이
/// 같은 호스트·저장소로 읽히는지 본다. commitWebUrl(커밋을 웹에서 열기)은 우리 이력 메뉴에 없다.
#[test]
fn remote_addresses_give_the_same_host_and_repository() {
    use beamlink_git::forge::{parse_remote, url_host};
    let pair = |url: &str| parse_remote(url).unwrap_or_else(|| panic!("{url}"));
    assert_eq!(
        pair("git@github.com:me/repo.git"),
        ("github.com".into(), "me/repo".into())
    );
    assert_eq!(
        pair("ssh://git@code.example.com:2222/me/repo.git"),
        ("code.example.com".into(), "me/repo".into())
    );
    assert_eq!(
        pair("https://user@github.com/me/repo.git"),
        ("github.com".into(), "me/repo".into())
    );
    assert_eq!(
        url_host("git@GitHub.com:me/repo.git").as_deref(),
        Some("github.com")
    );
}

// ── 대상 폴더 ──

/// `rev-parse --show-toplevel` 하나로 꼭대기를 찾는다. 연결된
/// 워크트리 안이면 그 워크트리 폴더가 꼭대기다.
#[test]
fn probe_finds_the_top_of_repositories_and_worktrees() {
    let sb = Sandbox::new("probe");
    let (root, git) = sb.init("r");
    write(&root, "a", b"1\n");
    git.stage(&["a".into()]).unwrap();
    git.commit("init").unwrap();
    let wt = sb.dir.join("r-wt");
    git.add_worktree(&wt, "feature", true, None).unwrap();
    assert_eq!(repository_root(&root).as_deref(), Some(root.as_path()));
    assert_eq!(repository_root(&wt).as_deref(), Some(wt.as_path()));
    let folders = git.worktrees().unwrap();
    assert!(folders[0].is_main && !folders[1].is_main);
    assert_eq!(folders[1].path, wt.display().to_string());
}

/// 워크트리 porcelain 출력. 분리 HEAD 는 브랜치 없음.
#[test]
fn worktree_porcelain_records() {
    let out =
        "worktree /r\nHEAD abc\nbranch refs/heads/main\n\nworktree /r-wt\nHEAD def\ndetached\n";
    let folders = parse_worktrees(out);
    let pairs: Vec<(&str, Option<&str>)> = folders
        .iter()
        .map(|f| (f.path.as_str(), f.branch.as_deref()))
        .collect();
    assert_eq!(pairs, [("/r", Some("main")), ("/r-wt", None)]);
    assert!(folders[1].is_detached);
}

/// 폴더 색 — 같은 파일이 staged A + 작업 트리 M 이면 추가가 수정보다 앞이라 A 다. 충돌은 충돌(!) 그대로 올린다.
#[test]
fn folder_decorations_follow_our_priority() {
    let status = parse_status(&records(&[
        "1 AM N... 000000 100644 100644 a b src/a.js",
        "? src/new/b.js",
        "1 .D N... 100644 100644 000000 a b docs/x.md",
        "u UU N... 100644 100644 100644 100644 a b c conflict.txt",
    ]));
    let d = status.decorations();
    assert_eq!(d["src/a.js"], FileState::Added);
    assert_eq!(d["src/new/b.js"], FileState::Untracked);
    assert_eq!(d["conflict.txt"], FileState::Conflicted);
    assert_eq!(d["src"], FileState::Added);
    assert_eq!(d["src/new"], FileState::Untracked);
    assert_eq!(d["docs"], FileState::Deleted);
    assert!(!d.contains_key(""), "루트는 칠하지 않는다");
    assert!(parse_status(b"").decorations().is_empty());
}
