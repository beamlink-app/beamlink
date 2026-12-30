//! Swift 시험 1:1 이관:
//! - `Tests/BeamLinkHostTests/TerminalHostToolsTests.swift` 4개
//! - `Tests/BeamLinkHostTests/PushRegistrationToolTests.swift` 5개
//! - `Tests/BeamLinkTerminalTests/TerminalRuntimeHostTests.swift` 의
//!   `testResponsibilityDisclaimIsAvailable` 1개(나머지는 실제 프로세스를 띄워 이관하지 않음 —
//!   README §5.1)
//!
//! 이름은 `<Rust 이름>_test_<Swift 이름>` 꼴. 파일·git 저장소는 시험마다 만든 임시 폴더 안이고, git 은
//! 격리된 환경에서만 돈다.

mod host_tools_support;

use std::path::Path;

use beamlink_host::terminal::tools::PushTarget;
use beamlink_host::terminal::tools::PushTargetStore;
use beamlink_host::terminal::{HOST_GLOBAL_TOOL_COMMANDS, resolve_existing_download_path};
use beamlink_protocol::Json;
use host_tools_support::{TempBase, ToolsRig, b64, git, int, s, tool_code, write};

fn decode(text: &str) -> Vec<u8> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .unwrap()
}

fn field<'a>(value: &'a Json, key: &str) -> Option<&'a Json> {
    value.get(key)
}

fn array<'a>(value: &'a Json, key: &str) -> &'a [Json] {
    match value.get(key) {
        Some(Json::Array(items)) => items,
        _ => &[],
    }
}

fn text<'a>(value: &'a Json, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Json::as_str)
}

// MARK: - TerminalHostToolsTests

struct FileFixture {
    base: TempBase,
    root: std::path::PathBuf,
    outside: std::path::PathBuf,
    rig: ToolsRig,
}

fn file_fixture(label: &str) -> FileFixture {
    let base = TempBase::new(label);
    let root = base.join("root");
    let outside = base.join("outside");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    write(&root.join("note.txt"), "before\n");
    let home = base.join("home");
    let rig = ToolsRig::new(
        &base,
        &home,
        &base.join("state/trusted_devices.json"),
        &base.join("state/push_targets.json"),
    );
    FileFixture {
        base,
        root,
        outside,
        rig,
    }
}

fn p(path: &Path) -> String {
    path.to_str().unwrap().to_string()
}

#[test]
fn file_tools_read_write_and_never_escape_test_file_tools_read_write_and_never_escape_terminal_root()
 {
    let f = file_fixture("files");
    let listed = f
        .rig
        .call(
            "terminal.file.list",
            &f.root,
            vec![("path", s(&p(&f.root)))],
        )
        .unwrap();
    assert!(
        array(&listed, "entries")
            .iter()
            .any(|entry| text(entry, "name") == Some("note.txt"))
    );

    let read = f
        .rig
        .call(
            "terminal.file.read",
            &f.root,
            vec![("path", s(&p(&f.root.join("note.txt"))))],
        )
        .unwrap();
    assert_eq!(decode(text(&read, "contentB64").unwrap()), b"before\n");

    let after = "after 한글\n";
    f.rig
        .call(
            "terminal.file.write",
            &f.root,
            vec![
                ("path", s(&p(&f.root.join("note.txt")))),
                ("contentB64", b64(after)),
            ],
        )
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(f.root.join("note.txt")).unwrap(),
        after
    );

    let escaped = f.rig.call(
        "terminal.file.read",
        &f.root,
        vec![("path", s(&p(&f.outside.join("secret.txt"))))],
    );
    assert_eq!(tool_code(&escaped).as_deref(), Some("ROOT_ESCAPE"));

    write(&f.outside.join("secret.txt"), "outside\n");
    let escape_link = f.root.join("escape");
    std::os::unix::fs::symlink(&f.outside, &escape_link).unwrap();
    let via_link = f.rig.call(
        "terminal.file.read",
        &f.root,
        vec![("path", s(&p(&escape_link.join("secret.txt"))))],
    );
    assert_eq!(tool_code(&via_link).as_deref(), Some("ROOT_ESCAPE"));
    drop(f.base);
}

#[test]
fn stream_download_resolver_never_escapes_test_stream_download_resolver_never_escapes_terminal_root()
 {
    let f = file_fixture("download");
    let note = f.root.join("note.txt");
    assert_eq!(
        resolve_existing_download_path(&p(&note), &p(&f.root)).unwrap(),
        // Swift `resolvingSymlinksInPath` 는 `/private` 를 떼어 낸다 — 임시 폴더 경로 그대로.
        p(&note)
    );
    let outside = resolve_existing_download_path(&p(&f.outside.join("secret.txt")), &p(&f.root));
    assert_eq!(tool_code(&outside).as_deref(), Some("ROOT_ESCAPE"));

    write(&f.outside.join("secret.txt"), "outside\n");
    let escape_link = f.root.join("download-escape");
    std::os::unix::fs::symlink(&f.outside, &escape_link).unwrap();
    let via_link = resolve_existing_download_path(&p(&escape_link.join("secret.txt")), &p(&f.root));
    assert_eq!(tool_code(&via_link).as_deref(), Some("ROOT_ESCAPE"));
}

fn init_repository(f: &FileFixture) {
    let date = "2026-01-01T00:00:00+00:00";
    let root = p(&f.root);
    git(&f.base, &["init", "-q", &root], date);
    git(
        &f.base,
        &["-C", &root, "config", "user.email", "test@example.invalid"],
        date,
    );
    git(
        &f.base,
        &["-C", &root, "config", "user.name", "BeamLink Test"],
        date,
    );
}

#[test]
fn file_create_and_git_inspection_test_file_create_and_git_inspection_are_read_only_and_root_bound()
{
    let f = file_fixture("create-git");
    f.rig
        .call(
            "terminal.file.create",
            &f.root,
            vec![
                ("path", s(&p(&f.root.join("new.txt")))),
                ("contentB64", s("")),
            ],
        )
        .unwrap();
    assert!(f.root.join("new.txt").exists());

    let before = f.rig.call("terminal.git.status", &f.root, vec![]).unwrap();
    assert_eq!(field(&before, "isRepository"), Some(&Json::Bool(false)));
    let before_worktrees = f
        .rig
        .call("terminal.git.worktrees", &f.root, vec![])
        .unwrap();
    assert_eq!(
        field(&before_worktrees, "isRepository"),
        Some(&Json::Bool(false))
    );

    init_repository(&f);
    let root = p(&f.root);
    git(
        &f.base,
        &["-C", &root, "add", "."],
        "2026-01-01T00:00:00+00:00",
    );
    git(
        &f.base,
        &["-C", &root, "commit", "-q", "-m", "initial"],
        "2026-01-01T00:00:00+00:00",
    );
    write(&f.root.join("note.txt"), "dirty\n");

    let status = f.rig.call("terminal.git.status", &f.root, vec![]).unwrap();
    assert_eq!(field(&status, "isRepository"), Some(&Json::Bool(true)));
    assert!(
        array(&status, "changes")
            .iter()
            .any(|change| text(change, "path").is_some_and(|path| path.contains("note.txt")))
    );

    let worktrees = f
        .rig
        .call("terminal.git.worktrees", &f.root, vec![])
        .unwrap();
    assert_eq!(field(&worktrees, "isRepository"), Some(&Json::Bool(true)));
    let canonical_root = std::fs::canonicalize(&f.root).unwrap();
    assert!(array(&worktrees, "worktrees").iter().any(|row| {
        text(row, "path")
            .and_then(|path| std::fs::canonicalize(path).ok())
            .is_some_and(|path| path == canonical_root)
    }));
}

#[test]
fn git_history_log_diff_and_repos_test_git_history_log_diff_and_repos_stay_read_only_and_root_bound()
 {
    let f = file_fixture("history");
    init_repository(&f);
    let root = p(&f.root);
    write(&f.root.join("note.txt"), "one\n");
    git(
        &f.base,
        &["-C", &root, "add", "."],
        "2026-01-01T00:00:00+00:00",
    );
    git(
        &f.base,
        &["-C", &root, "commit", "-q", "-m", "initial"],
        "2026-01-01T00:00:00+00:00",
    );
    write(&f.root.join("note.txt"), "dirty\n");
    git(
        &f.base,
        &["-C", &root, "add", "."],
        "2026-01-02T00:00:00+00:00",
    );
    git(
        &f.base,
        &["-C", &root, "commit", "-q", "-m", "second"],
        "2026-01-02T00:00:00+00:00",
    );

    let repos = f.rig.call("terminal.git.repos", &f.root, vec![]).unwrap();
    assert_eq!(field(&repos, "isRepository"), Some(&Json::Bool(true)));
    let first = &array(&repos, "repos")[0];
    assert_eq!(field(first, "isMain"), Some(&Json::Bool(true)));
    assert_eq!(text(first, "path"), Some(""));

    let log = f
        .rig
        .call("terminal.git.log", &f.root, vec![("limit", int(1))])
        .unwrap();
    let commits = array(&log, "commits");
    assert_eq!(commits.len(), 1);
    assert_eq!(text(&commits[0], "subject"), Some("second"));
    assert_eq!(text(&commits[0], "author"), Some("BeamLink Test"));
    assert!(!text(&commits[0], "short").unwrap_or("").is_empty());
    assert!(text(&commits[0], "date").unwrap_or("").starts_with("20"));
    assert_eq!(field(&log, "hasMore"), Some(&Json::Bool(true)));

    let older = f
        .rig
        .call(
            "terminal.git.log",
            &f.root,
            vec![("skip", int(1)), ("limit", int(1))],
        )
        .unwrap();
    assert_eq!(
        text(&array(&older, "commits")[0], "subject"),
        Some("initial")
    );
    assert_eq!(field(&older, "hasMore"), Some(&Json::Bool(false)));

    let hash = text(&commits[0], "hash").unwrap().to_string();
    let diff = f
        .rig
        .call("terminal.git.diff", &f.root, vec![("commit", s(&hash))])
        .unwrap();
    assert!(array(&diff, "files").iter().any(|file| {
        text(file, "path").is_some_and(|path| path.contains("note.txt"))
            && text(file, "patch").is_some_and(|patch| patch.contains("+dirty"))
    }));
    assert_eq!(
        diff.get("commit")
            .and_then(|commit| text(commit, "subject")),
        Some("second")
    );

    // 작업 트리 diff(커밋 없음) — 전부 커밋했으므로 빈 파일 목록.
    let worktree = f.rig.call("terminal.git.diff", &f.root, vec![]).unwrap();
    assert!(array(&worktree, "files").is_empty());

    // root 탈출·잘못된 커밋 id 는 거부된다.
    assert!(
        f.rig
            .call("terminal.git.log", &f.root, vec![("repo", s("../outside"))])
            .is_err()
    );
    assert!(
        f.rig
            .call("terminal.git.diff", &f.root, vec![("commit", s("abc--"))])
            .is_err()
    );
}

// MARK: - PushRegistrationToolTests

const KEY: &str = "BQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQU=";

struct PushFixture {
    base: TempBase,
    targets: std::path::PathBuf,
    rig: ToolsRig,
}

fn push_fixture(label: &str) -> PushFixture {
    let base = TempBase::new(label);
    let targets = base.join(PushTargetStore::FILE_NAME);
    let trust = base.join("trusted_devices.json");
    write(
        &trust,
        r#"{"devices":[
          {"id":"phone-1","name":"Pixel","fingerprint":"AA","blocked":false,"tokenHash":"x"},
          {"id":"phone-2","name":"Galaxy","fingerprint":"BB","blocked":true,"tokenHash":"y"}
        ]}"#,
    );
    let rig = ToolsRig::new(&base, &base.join("home"), &trust, &targets);
    rig.set_device(Some("phone-1"));
    PushFixture { base, targets, rig }
}

impl PushFixture {
    /// 전역 도구는 홈을 루트로 받는다 — push 는 루트를 보지 않는다.
    fn call(
        &self,
        command: &str,
        fields: Vec<(&str, Json)>,
    ) -> Result<Json, beamlink_host::terminal::HostToolError> {
        self.rig.call(command, self.base.path(), fields)
    }

    fn rejected(&self, command: &str, fields: Vec<(&str, Json)>, code: &str) {
        let result = self.call(command, fields);
        assert_eq!(tool_code(&result).as_deref(), Some(code), "{result:?}");
    }
}

#[test]
fn authenticated_phone_registers_test_the_authenticated_phone_registers_and_unregisters() {
    let f = push_fixture("push-register");
    let result = f
        .call(
            "push.register",
            vec![("handle", s("abc_DEF-123")), ("key", s(KEY))],
        )
        .unwrap();
    assert_eq!(
        result,
        Json::Object(vec![("registered".into(), Json::Bool(true))])
    );
    let store = PushTargetStore::load(&f.targets);
    let stored = store.target("phone-1").unwrap();
    assert_eq!(stored.handle, "abc_DEF-123");
    assert_eq!(stored.key, vec![5u8; 32]);

    f.call("push.unregister", vec![]).unwrap();
    assert!(
        PushTargetStore::load(&f.targets)
            .target("phone-1")
            .is_none()
    );
}

#[test]
fn only_paired_unblocked_phone_test_only_a_paired_unblocked_phone_may_register() {
    let f = push_fixture("push-paired");
    let fields = || vec![("handle", s("h")), ("key", s(KEY))];
    f.rig.set_device(None);
    f.rejected("push.register", fields(), "NOT_PAIRED");
    f.rig.set_device(Some("phone-2")); // 차단됨
    f.rejected("push.register", fields(), "NOT_PAIRED");
    f.rig.set_device(Some("phone-9")); // 신뢰 목록에서 빠짐
    f.rejected("push.register", fields(), "NOT_PAIRED");
    assert!(!f.targets.exists());
}

#[test]
fn malformed_values_refused_test_malformed_values_are_refused() {
    let f = push_fixture("push-malformed");
    f.rejected(
        "push.register",
        vec![("handle", s("has spaces")), ("key", s(KEY))],
        "INVALID_REQUEST",
    );
    f.rejected(
        "push.register",
        vec![("handle", s("ok")), ("key", s("c2hvcnQ="))],
        "INVALID_REQUEST",
    );
    f.rejected("push.register", vec![("key", s(KEY))], "INVALID_REQUEST");
}

#[test]
fn registering_drops_unpaired_phones_test_registering_drops_phones_that_are_no_longer_paired() {
    let f = push_fixture("push-retain");
    let mut leftover = PushTargetStore::default();
    for (device, handle) in [("phone-gone", "old"), ("phone-2", "blocked")] {
        leftover.upsert(PushTarget {
            device_id: device.into(),
            handle: handle.into(),
            key: vec![1; 32],
            updated_at: String::new(),
        });
    }
    leftover.save(&f.targets).unwrap();

    f.call(
        "push.register",
        vec![("handle", s("fresh")), ("key", s(KEY))],
    )
    .unwrap();
    let ids: Vec<String> = PushTargetStore::load(&f.targets)
        .targets
        .into_iter()
        .map(|target| target.device_id)
        .collect();
    assert_eq!(ids, ["phone-1"]);
}

#[test]
fn bridge_answers_push_without_runtime_test_the_bridge_answers_push_without_the_runtime() {
    assert!(HOST_GLOBAL_TOOL_COMMANDS.contains(&"push.register"));
    assert!(HOST_GLOBAL_TOOL_COMMANDS.contains(&"push.unregister"));
}

// MARK: - TerminalRuntimeHostTests

#[test]
fn responsibility_disclaim_available_test_responsibility_disclaim_is_available() {
    assert!(beamlink_host::macos::spawn::can_disclaim_responsibility());
}
