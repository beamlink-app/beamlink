//! Swift 원본에서 만든 호스트 도구 골든(`tools/parity/host-tools-golden`)과의 비교.
//!
//! `main.swift` 와 같은 fixture·같은 호출 순서로 Rust 구현을 돌려 같은 줄을 내는지 본다:
//! - T: 17개 명령 결과(정렬 키 JSON 또는 오류 코드·문구). 파일 39·업로드 23·git 25·통합 1·
//!   푸시 11·base64 29 등.
//! - P: `push_targets.json` 바이트, B: base64·항목 해석, N: 제목 다듬기.
//!
//! 파일·git 저장소·bare 원격은 전부 시험이 만든 임시 폴더 안이고, git 은 격리된 환경에서만
//! 돈다. 휴지통·실행 파일 탐색은 가짜(DELETE 성공 경로는 Swift 하네스에도 없다).

mod host_tools_support;

use std::collections::BTreeMap;
use std::path::Path;

use beamlink_host::terminal::HostToolError;
use beamlink_host::terminal::tools::{PushTarget, PushTargetStore, cleaned_title};
use beamlink_protocol::Json;
use host_tools_support::{
    TempBase, ToolsRig, b64, git, git_output, int, s, set_mtime, write, write_bytes,
};

const GOLDEN: &str = include_str!("golden/host_tools_v1.txt");

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&text[index..index + 2], 16).unwrap())
        .collect()
}

fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Swift 하네스 `canonical` 과 같은 규칙(키 정렬, `modifiedAtUs` 숫자는 `"<us>"`).
fn canonical(value: &Json, key: Option<&str>) -> String {
    match value {
        Json::Null => "null".into(),
        Json::Bool(flag) => flag.to_string(),
        Json::Number(_) => {
            if key == Some("modifiedAtUs") {
                return quote("<us>");
            }
            match value.integer() {
                Some(integer) => integer.to_string(),
                None => value.double().unwrap().to_string(),
            }
        }
        Json::String(text) => quote(text),
        Json::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(|item| canonical(item, None))
                .collect::<Vec<_>>()
                .join(",")
        ),
        Json::Object(fields) => {
            let mut sorted: Vec<&(String, Json)> = fields.iter().collect();
            sorted.sort_by(|a, b| a.0.cmp(&b.0));
            format!(
                "{{{}}}",
                sorted
                    .into_iter()
                    .map(|(k, v)| format!("{}:{}", quote(k), canonical(v, Some(k))))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        }
    }
}

struct Recorder {
    base: String,
    home: String,
    lines: Vec<String>,
}

impl Recorder {
    fn normalized(&self, text: &str) -> String {
        text.replace(&self.home, "<HOME>")
            .replace(&self.base, "<BASE>")
    }

    fn record(&mut self, id: &str, text: &str) {
        let line = format!("T {id} {}", hex(self.normalized(text).as_bytes()));
        self.lines.push(line);
    }

    fn result(&mut self, id: &str, result: Result<Json, HostToolError>) {
        let text = match result {
            Ok(value) => canonical(&value, None),
            Err(HostToolError::Tool { code, message }) => format!("ERR {code} {message}"),
            Err(_) => "ERR TOOL_ERROR".to_string(),
        };
        self.record(id, &text);
    }
}

fn paths(items: &[&str]) -> Json {
    Json::Array(items.iter().map(|item| s(item)).collect())
}

#[test]
fn host_tools_match_the_swift_golden() {
    let base = TempBase::new("golden");
    let home = base.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let trust = base.join("state/trusted_devices.json");
    let push = base.join("state/push_targets.json");
    let rig = ToolsRig::new(&base, &home, &trust, &push);
    let mut out = Recorder {
        base: base.text().trim_end_matches('/').to_string(),
        home: home.to_str().unwrap().to_string(),
        lines: Vec::new(),
    };
    macro_rules! call {
        ($id:expr, $command:expr, $root:expr) => {
            call!($id, $command, $root, vec![])
        };
        ($id:expr, $command:expr, $root:expr, $fields:expr) => {{
            let result = rig.call($command, &$root, $fields);
            out.result($id, result);
        }};
    }

    // MARK: 파일 도구
    let root = base.join("root");
    let outside = base.join("outside");
    write(&root.join("note.txt"), "before\n");
    write(&root.join("b 10.txt"), "ten");
    write(&root.join("b 9.txt"), "nine");
    write(&root.join("Zeta.md"), "z");
    write(&root.join(".hidden"), "h");
    write(&root.join("sub/inner.txt"), "inner");
    write_bytes(&root.join("bin.dat"), &[0x61, 0x00, 0x62]);
    write_bytes(&root.join("latin1.txt"), &[0x61, 0xe9]);
    write_bytes(&root.join("big.txt"), &vec![0x61; 128 * 1024 + 1]);
    write(&outside.join("secret.txt"), "outside\n");
    // 링크 크기가 임시 폴더 이름에 좌우되지 않게 상대 경로로 둔다(Swift 하네스와 같다).
    std::os::unix::fs::symlink("../outside", root.join("escape")).unwrap();
    std::os::unix::fs::symlink("note.txt", root.join("link.txt")).unwrap();
    let root_text = |relative: &str| root.join(relative).to_str().unwrap().to_string();

    call!("list_root", "terminal.file.list", root);
    call!(
        "list_sub_relative",
        "terminal.file.list",
        root,
        vec![("path", s("sub"))]
    );
    call!(
        "list_file",
        "terminal.file.list",
        root,
        vec![("path", s("note.txt"))]
    );
    call!(
        "list_escape",
        "terminal.file.list",
        root,
        vec![("path", s("escape"))]
    );
    call!(
        "list_dotdot",
        "terminal.file.list",
        root,
        vec![("path", s("sub/../.."))]
    );
    call!(
        "read_note",
        "terminal.file.read",
        root,
        vec![("path", s(&root_text("note.txt")))]
    );
    call!(
        "read_link",
        "terminal.file.read",
        root,
        vec![("path", s("link.txt"))]
    );
    call!(
        "read_binary",
        "terminal.file.read",
        root,
        vec![("path", s("bin.dat"))]
    );
    call!(
        "read_latin1",
        "terminal.file.read",
        root,
        vec![("path", s("latin1.txt"))]
    );
    call!(
        "read_big",
        "terminal.file.read",
        root,
        vec![("path", s("big.txt"))]
    );
    call!(
        "read_outside",
        "terminal.file.read",
        root,
        vec![("path", s(outside.join("secret.txt").to_str().unwrap()))]
    );
    call!(
        "read_symlink_escape",
        "terminal.file.read",
        root,
        vec![("path", s("escape/secret.txt"))]
    );
    call!(
        "read_directory",
        "terminal.file.read",
        root,
        vec![("path", s("sub"))]
    );
    call!(
        "read_missing",
        "terminal.file.read",
        root,
        vec![("path", s("missing.txt"))]
    );
    call!("read_no_path", "terminal.file.read", root);
    call!(
        "read_empty_path",
        "terminal.file.read",
        root,
        vec![("path", s(""))]
    );
    call!(
        "read_number_path",
        "terminal.file.read",
        root,
        vec![("path", int(3))]
    );
    call!(
        "write_note",
        "terminal.file.write",
        root,
        vec![("path", s("note.txt")), ("contentB64", b64("after 한글\n"))]
    );
    call!(
        "read_after_write",
        "terminal.file.read",
        root,
        vec![("path", s("note.txt"))]
    );
    call!(
        "write_bad_base64",
        "terminal.file.write",
        root,
        vec![("path", s("x.txt")), ("contentB64", s("@@@"))]
    );
    call!(
        "write_not_utf8",
        "terminal.file.write",
        root,
        vec![("path", s("x.txt")), ("contentB64", s("/w=="))]
    );
    call!(
        "write_no_content",
        "terminal.file.write",
        root,
        vec![("path", s("x.txt"))]
    );
    for (id, path) in [
        ("write_parent_missing", "nope/x.txt"),
        ("write_escape", "../x.txt"),
        ("write_into_symlink", "escape/x.txt"),
    ] {
        call!(
            id,
            "terminal.file.write",
            root,
            vec![("path", s(path)), ("contentB64", b64("x"))]
        );
    }
    for (id, path) in [
        ("write_trimmed_name", "sub/  spaced.txt "),
        ("write_dot_name", "sub/ . "),
    ] {
        call!(
            id,
            "terminal.file.write",
            root,
            vec![("path", s(path)), ("contentB64", b64("s"))]
        );
    }
    let base64_writes = [
        "",
        "YWJj",
        "YWJj=",
        "YWJj==",
        "YWI=",
        "YWI",
        "YWI==",
        "YWI===",
        "YQ==",
        "YQ=",
        "YQ",
        "YQ===",
        "YR==",
        "YWJ=",
        "Y",
        "Y===",
        "YW=I",
        "=YWI",
        "YWJj\n",
        " YWJj",
        "YW Jj",
        "YWJj YWJj",
        "YWJjYWJj=",
        "YQ==YQ==",
        "YQ==YWJj",
        "YWJj===",
        "YWJj====",
        "-_-_",
        "YQ=\n",
    ];
    for (index, text) in base64_writes.iter().enumerate() {
        call!(
            &format!("b64_{index}"),
            "terminal.file.write",
            root,
            vec![("path", s("b64.txt")), ("contentB64", s(text))]
        );
    }
    call!(
        "create_existing",
        "terminal.file.create",
        root,
        vec![("path", s("note.txt")), ("contentB64", s(""))]
    );
    call!(
        "create_empty",
        "terminal.file.create",
        root,
        vec![("path", s("new.txt")), ("contentB64", s(""))]
    );

    let op = |operation: &str, mut rest: Vec<(&'static str, Json)>| {
        let mut fields = vec![("operation", s(operation))];
        fields.append(&mut rest);
        fields
    };
    call!("op_missing", "terminal.file.operation", root);
    call!(
        "op_unknown",
        "terminal.file.operation",
        root,
        op("CHMOD", vec![])
    );
    call!(
        "op_rename",
        "terminal.file.operation",
        root,
        op(
            "RENAME",
            vec![("path", s("new.txt")), ("newName", s("renamed.txt"))]
        )
    );
    call!(
        "op_rename_existing",
        "terminal.file.operation",
        root,
        op(
            "RENAME",
            vec![("path", s("renamed.txt")), ("newName", s("note.txt"))]
        )
    );
    call!(
        "op_rename_bad",
        "terminal.file.operation",
        root,
        op(
            "RENAME",
            vec![("path", s("renamed.txt")), ("newName", s(".."))]
        )
    );
    call!(
        "op_mkdir",
        "terminal.file.operation",
        root,
        op("CREATE_DIRECTORY", vec![("path", s("made"))])
    );
    call!(
        "op_mkdir_again",
        "terminal.file.operation",
        root,
        op("CREATE_DIRECTORY", vec![("path", s("made"))])
    );
    call!(
        "op_copy",
        "terminal.file.operation",
        root,
        op(
            "COPY",
            vec![
                ("paths", paths(&["renamed.txt", "sub/inner.txt"])),
                ("destination", s("made"))
            ]
        )
    );
    call!(
        "op_copy_again",
        "terminal.file.operation",
        root,
        op(
            "COPY",
            vec![
                ("paths", paths(&["renamed.txt"])),
                ("destination", s("made"))
            ]
        )
    );
    call!(
        "op_move",
        "terminal.file.operation",
        root,
        op(
            "MOVE",
            vec![
                ("paths", paths(&["renamed.txt"])),
                ("destination", s("sub"))
            ]
        )
    );
    call!(
        "op_move_to_file",
        "terminal.file.operation",
        root,
        op(
            "MOVE",
            vec![
                ("paths", paths(&["Zeta.md"])),
                ("destination", s("note.txt"))
            ]
        )
    );
    call!(
        "op_copy_escape",
        "terminal.file.operation",
        root,
        op(
            "COPY",
            vec![("paths", paths(&["Zeta.md"])), ("destination", s("escape"))]
        )
    );
    call!(
        "op_paths_empty",
        "terminal.file.operation",
        root,
        op(
            "COPY",
            vec![("paths", paths(&[])), ("destination", s("made"))]
        )
    );
    call!(
        "op_paths_mixed",
        "terminal.file.operation",
        root,
        op("DELETE", vec![("paths", Json::Array(vec![s("a"), int(1)]))])
    );
    call!(
        "op_paths_not_array",
        "terminal.file.operation",
        root,
        op("DELETE", vec![("paths", s("a"))])
    );
    call!(
        "op_paths_101",
        "terminal.file.operation",
        root,
        op("DELETE", vec![("paths", Json::Array(vec![s("a"); 101]))])
    );
    call!(
        "op_delete_escape",
        "terminal.file.operation",
        root,
        op(
            "DELETE",
            vec![("paths", paths(&["Zeta.md", "escape/secret.txt"]))]
        )
    );
    call!(
        "list_after_ops",
        "terminal.file.list",
        root,
        vec![("path", s("made"))]
    );

    let begin = |id: &str, directory: &str, name: &str, total: Option<Json>| {
        let mut fields = vec![
            ("uploadID", s(id)),
            ("directory", s(directory)),
            ("name", s(name)),
        ];
        if let Some(total) = total {
            fields.push(("totalBytes", total));
        }
        fields
    };
    let chunk = |id: &str, content: Json| vec![("uploadID", s(id)), ("contentB64", content)];
    let only = |id: &str| vec![("uploadID", s(id))];
    call!(
        "up_begin",
        "terminal.file.upload.begin",
        root,
        begin("U1", "sub", "up.bin", Some(int(5)))
    );
    call!(
        "up_chunk1",
        "terminal.file.upload.chunk",
        root,
        chunk("U1", b64("abc"))
    );
    call!(
        "up_chunk_overflow_probe",
        "terminal.file.upload.chunk",
        root,
        chunk("U9", b64("x"))
    );
    call!(
        "up_chunk2",
        "terminal.file.upload.chunk",
        root,
        chunk("U1", b64("de"))
    );
    call!("up_finish", "terminal.file.upload.finish", root, only("U1"));
    call!(
        "up_read",
        "terminal.file.read",
        root,
        vec![("path", s("sub/up.bin"))]
    );
    call!(
        "up_finish_again",
        "terminal.file.upload.finish",
        root,
        only("U1")
    );
    call!(
        "up_begin_existing",
        "terminal.file.upload.begin",
        root,
        begin("U2", "sub", "up.bin", Some(int(1)))
    );
    call!(
        "up_begin_too_large",
        "terminal.file.upload.begin",
        root,
        begin("U3", "sub", "huge.bin", Some(int(64 * 1024 * 1024 + 1)))
    );
    call!(
        "up_begin_negative",
        "terminal.file.upload.begin",
        root,
        begin("U3", "sub", "neg.bin", Some(int(-1)))
    );
    call!(
        "up_begin_double_total",
        "terminal.file.upload.begin",
        root,
        begin("U4", "sub", "d.bin", Some(Json::Number("2.9".into())))
    );
    call!(
        "up_overflow",
        "terminal.file.upload.chunk",
        root,
        chunk("U4", b64("xyz"))
    );
    call!(
        "up_after_overflow",
        "terminal.file.upload.finish",
        root,
        only("U4")
    );
    call!(
        "up_begin_file_dir",
        "terminal.file.upload.begin",
        root,
        begin("U5", "note.txt", "a", Some(int(1)))
    );
    call!(
        "up_begin_bad_name",
        "terminal.file.upload.begin",
        root,
        begin("U5", "sub", "a/b", Some(int(1)))
    );
    call!(
        "up_begin_no_total",
        "terminal.file.upload.begin",
        root,
        begin("U5", "sub", "a", None)
    );
    call!(
        "up_begin_incomplete",
        "terminal.file.upload.begin",
        root,
        begin("U6", "sub", "short.bin", Some(int(4)))
    );
    call!(
        "up_incomplete",
        "terminal.file.upload.finish",
        root,
        only("U6")
    );
    call!(
        "up_begin_abort",
        "terminal.file.upload.begin",
        root,
        begin("U7", "sub", "gone.bin", Some(int(4)))
    );
    call!("up_abort", "terminal.file.upload.abort", root, only("U7"));
    call!(
        "up_abort_unknown",
        "terminal.file.upload.abort",
        root,
        only("U8")
    );
    call!(
        "up_chunk_bad",
        "terminal.file.upload.chunk",
        root,
        chunk("U1", s("!!"))
    );
    call!(
        "list_sub_after_uploads",
        "terminal.file.list",
        root,
        vec![("path", s("sub"))]
    );

    call!("unknown_tool", "terminal.file.chmod", root);
    call!("no_cwd", "terminal.file.list", base.join("missing-root"));
    call!("cwd_is_file", "terminal.git.status", root.join("note.txt"));

    // MARK: git 도구
    call!("git_status_plain", "terminal.git.status", root);
    call!("git_worktrees_plain", "terminal.git.worktrees", root);
    call!("git_repos_plain", "terminal.git.repos", root);

    let repo = base.join("repo");
    let remote = base.join("remote.git");
    let p = |path: &Path| path.to_str().unwrap().to_string();
    let (repo_s, remote_s) = (p(&repo), p(&remote));
    let default_date = "2026-01-01T00:00:00+00:00";
    write(&repo.join("note.txt"), "one\n");
    write(&repo.join("old.txt"), "old\n");
    write(&repo.join("sub/keep.txt"), "keep\n");
    git(&base, &["init", "-q", "-b", "main", &repo_s], default_date);
    git(&base, &["-C", &repo_s, "add", "-A"], default_date);
    git(
        &base,
        &["-C", &repo_s, "commit", "-q", "-m", "initial"],
        "2026-01-02T03:04:05+00:00",
    );
    write(&repo.join("note.txt"), "dirty\n");
    std::fs::remove_file(repo.join("old.txt")).unwrap();
    write(&repo.join("new.txt"), "new\n");
    git(&base, &["-C", &repo_s, "add", "-A"], default_date);
    git(
        &base,
        &["-C", &repo_s, "commit", "-q", "-m", "second"],
        "2026-01-03T04:05:06+09:00",
    );
    git(
        &base,
        &["init", "-q", "--bare", "-b", "main", &remote_s],
        default_date,
    );
    git(
        &base,
        &["-C", &repo_s, "remote", "add", "origin", &remote_s],
        default_date,
    );
    git(
        &base,
        &["-C", &repo_s, "push", "-q", "-u", "origin", "main"],
        default_date,
    );
    write(&repo.join("note.txt"), "third\n");
    git(
        &base,
        &["-C", &repo_s, "commit", "-q", "-am", "third: 한글 제목"],
        "2026-01-04T05:06:07-05:00",
    );
    git(
        &base,
        &[
            "-C",
            &repo_s,
            "worktree",
            "add",
            "-q",
            "-b",
            "feature",
            &p(&base.join("wt")),
        ],
        default_date,
    );
    git(
        &base,
        &[
            "-C",
            &repo_s,
            "worktree",
            "add",
            "-q",
            "--detach",
            &p(&base.join("wt-detached")),
        ],
        default_date,
    );
    write(&repo.join("note.txt"), "work\n");
    write(&repo.join("untracked file.txt"), "u\n");
    let head = git_output(&base, &["-C", &repo_s, "rev-parse", "HEAD"]);
    let second = git_output(&base, &["-C", &repo_s, "rev-parse", "HEAD~1"]);

    call!("git_status", "terminal.git.status", repo);
    call!("git_status_sub", "terminal.git.status", repo.join("sub"));
    call!("git_worktrees", "terminal.git.worktrees", repo);
    call!("git_repos", "terminal.git.repos", repo);
    call!("git_log_default", "terminal.git.log", repo);
    call!(
        "git_log_limit1",
        "terminal.git.log",
        repo,
        vec![("limit", int(1))]
    );
    call!(
        "git_log_skip1",
        "terminal.git.log",
        repo,
        vec![("skip", int(1)), ("limit", int(1))]
    );
    call!(
        "git_log_skip_negative",
        "terminal.git.log",
        repo,
        vec![("skip", int(-5)), ("limit", int(0))]
    );
    call!(
        "git_log_limit_double",
        "terminal.git.log",
        repo,
        vec![("limit", Json::Number("2.7".into()))]
    );
    call!(
        "git_log_repo_escape",
        "terminal.git.log",
        repo,
        vec![("repo", s("../outside"))]
    );
    call!(
        "git_log_repo_absolute",
        "terminal.git.log",
        repo,
        vec![("repo", s("/tmp"))]
    );
    call!(
        "git_log_repo_sub",
        "terminal.git.log",
        repo,
        vec![("repo", s(" sub "))]
    );
    call!(
        "git_log_repo_missing",
        "terminal.git.log",
        repo,
        vec![("repo", s("nope"))]
    );
    call!(
        "git_diff_head",
        "terminal.git.diff",
        repo,
        vec![("commit", s(&head))]
    );
    call!(
        "git_diff_second",
        "terminal.git.diff",
        repo,
        vec![("commit", s(&second.to_uppercase()))]
    );
    call!("git_diff_worktree", "terminal.git.diff", repo);
    call!(
        "git_diff_bad_commit",
        "terminal.git.diff",
        repo,
        vec![("commit", s("abc--"))]
    );
    call!(
        "git_diff_long_commit",
        "terminal.git.diff",
        repo,
        vec![("commit", s(&"a".repeat(65)))]
    );
    call!(
        "git_diff_unknown_commit",
        "terminal.git.diff",
        repo,
        vec![("commit", s("abcdef"))]
    );
    call!("git_diff_plain", "terminal.git.diff", root);

    let empty_repo = base.join("empty-repo");
    git(
        &base,
        &["init", "-q", "-b", "main", &p(&empty_repo)],
        default_date,
    );
    call!("git_status_empty", "terminal.git.status", empty_repo);
    call!("git_diff_empty", "terminal.git.diff", empty_repo);
    call!("git_log_empty", "terminal.git.log", empty_repo);

    // MARK: 통합 목록
    let session = |relative: &str, text: &str, mtime: f64| {
        let path = home.join(relative);
        write(&path, text);
        set_mtime(&path, mtime);
    };
    session(
        ".claude/projects/-Users-me-app/a.jsonl",
        "{\"type\":\"user\",\"message\":{\"content\":\"<command>x</command>\"}}\n{\"sessionId\":\"c-1\",\"cwd\":\"/Users/me/app\",\"type\":\"user\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"#  고쳐 줘\\n두 줄\"}]}}",
        1_800_000_000.25,
    );
    session(
        ".claude/projects/-Users-me-other/b.jsonl",
        &format!(
            "not json\n{{\"sessionId\":\"c-2\",\"type\":\"summary\",\"summary\":\"{}\"}}",
            "가".repeat(85)
        ),
        1_800_000_100.0,
    );
    session(
        ".claude/projects/-Users-me-other/no-id.jsonl",
        "{\"cwd\":\"/x\"}\n",
        1_800_000_200.0,
    );
    session(
        ".claude/projects/-Users-me-other/empty.jsonl",
        "",
        1_800_000_300.0,
    );
    session(
        ".codex/sessions/2026/01/01/rollout-1.jsonl",
        "{\"type\":\"session_meta\",\"payload\":{\"id\":\"x-1\",\"cwd\":\"/w\",\"timestamp\":\"2026-01-01T00:00:00.123Z\"}}\n{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"<env>\"},{\"type\":\"input_text\",\"text\":\"codex 제목\"}]}}",
        1_700_000_000.0,
    );
    session(
        ".codex/sessions/2026/01/02/rollout-2.jsonl",
        "{\"type\":\"session_meta\",\"payload\":{\"session_id\":\"x-2\",\"timestamp\":\"2026-01-02T09:00:00+09:00\"}}",
        1_700_000_001.0,
    );
    session(
        ".codex/sessions/2026/01/03/rollout-3.jsonl",
        "{\"type\":\"session_meta\",\"payload\":{\"id\":\"x-3\",\"timestamp\":\"yesterday\"}}",
        1_700_000_002.0,
    );
    session(
        ".xal/sessions/-w/s.jsonl",
        "{\"type\":\"meta\",\"meta\":{\"id\":\"l-1\",\"cwd\":\"/l\",\"startedAt\":1700000000}}\n{\"event\":{\"type\":\"session_title_changed\",\"title\":\"xal 제목\"}}",
        1_600_000_000.0,
    );
    session(
        ".xal/sessions/-w/t.jsonl",
        "{\"type\":\"meta\",\"meta\":{\"id\":\"l-2\",\"startedAt\":\"2026-01-05T00:00:00Z\"}}",
        1_600_000_001.0,
    );
    session(
        ".local/share/opencode/storage/session/p/ses_1.json",
        "{\"id\":\"o-1\",\"title\":\"opencode\",\"directory\":\"/o\",\"time\":{\"created\":1700000000000,\"updated\":1700000005000}}",
        1_500_000_000.0,
    );
    session(
        ".local/share/opencode/storage/session/p/ses_2.json",
        "{\"id\":\"o-2\",\"time\":{\"created\":true}}",
        1_500_000_001.0,
    );
    let bad = home.join(".claude/projects/-bad/c.jsonl");
    let mut bad_bytes = b"{\"sessionId\":\"bad\"}\n".to_vec();
    bad_bytes.push(0xff);
    write_bytes(&bad, &bad_bytes);
    set_mtime(&bad, 1_800_000_400.0);
    let xal = home.join(".local/bin/xal");
    write(&xal, "#!/bin/sh\n");
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&xal, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    call!("integrations", "terminal.integrations.list", home);

    let mut extra: Vec<String> = Vec::new();
    for (id, text) in [
        ("plain", "hello".to_string()),
        ("trim", " \t hello \n".to_string()),
        ("newline", "a\nb".to_string()),
        ("hash", "#  title".to_string()),
        ("angle", "<\u{3000}x".to_string()),
        ("hash_nl", "#\nx".to_string()),
        ("double_hash", "## x".to_string()),
        ("cap80", "a".repeat(80)),
        ("cap81", "a".repeat(81)),
        ("zwsp", "\u{200b}x\u{200b}".to_string()),
        ("nbsp", "#\u{a0}x".to_string()),
        ("crlf", "a\r\nb".to_string()),
    ] {
        extra.push(format!(
            "N {id} {} {}",
            hex(text.as_bytes()),
            hex(cleaned_title(&text).as_bytes())
        ));
    }

    // MARK: 푸시 등록
    write(
        &trust,
        "{\"devices\":[\n  {\"id\":\"phone-1\",\"name\":\"Pixel\",\"fingerprint\":\"AA\",\"blocked\":false,\"tokenHash\":\"x\"},\n  {\"id\":\"phone-2\",\"name\":\"Galaxy\",\"fingerprint\":\"BB\",\"blocked\":true,\"tokenHash\":\"y\"},\n  {\"id\":\"\",\"name\":\"NoId\",\"fingerprint\":\"CC\",\"blocked\":false,\"tokenHash\":\"z\"}\n]}",
    );
    let key = "BQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQU=";
    let register = |handle: &str| vec![("handle", s(handle)), ("key", s(key))];
    call!("push_unpaired", "push.register", home, register("h"));
    rig.set_device(Some("phone-2"));
    call!("push_blocked", "push.register", home, register("h"));
    rig.set_device(Some("phone-9"));
    call!("push_unknown", "push.unregister", home);
    rig.set_device(Some("phone-1"));
    call!(
        "push_bad_handle",
        "push.register",
        home,
        register("has spaces")
    );
    call!(
        "push_unicode_handle",
        "push.register",
        home,
        register("한글")
    );
    call!(
        "push_no_handle",
        "push.register",
        home,
        vec![("key", s(key))]
    );
    call!(
        "push_short_key",
        "push.register",
        home,
        vec![("handle", s("ok")), ("key", s("c2hvcnQ="))]
    );
    call!(
        "push_root_ignored",
        "push.register",
        base.join("missing-root"),
        register("abc_DEF-123")
    );
    let stored = PushTargetStore::load(&push)
        .targets
        .iter()
        .map(|target| {
            use base64::Engine as _;
            format!(
                "{}|{}|{}",
                target.device_id,
                target.handle,
                base64::engine::general_purpose::STANDARD.encode(&target.key)
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    out.record("push_stored", &stored);
    call!("push_unregister", "push.unregister", home);
    out.record(
        "push_after_unregister",
        &PushTargetStore::load(&push).targets.len().to_string(),
    );

    let saved = |id: &str, store: &PushTargetStore| {
        let path = base.join(&format!("store-{id}/{}", PushTargetStore::FILE_NAME));
        store.save(&path).unwrap();
        format!("P {id} {}", hex(&std::fs::read(&path).unwrap()))
    };
    extra.push(saved("empty", &PushTargetStore::default()));
    let mut two = PushTargetStore::default();
    two.upsert(PushTarget {
        device_id: "phone-b".into(),
        handle: "h/b".into(),
        key: (0..32u32).map(|i| ((i * 7) & 0xff) as u8).collect(),
        updated_at: "2026-12-01T00:00:00Z".into(),
    });
    two.upsert(PushTarget {
        device_id: "phone-a".into(),
        handle: "한\"\\".into(),
        key: vec![0xff; 32],
        updated_at: String::new(),
    });
    extra.push(saved("two", &two));

    let key_head = &key[..8];
    let key_tail = &key[8..];
    let base64_cases = [
        ("canonical", key.to_string()),
        ("no_padding", key[..key.len() - 1].to_string()),
        ("extra_padding", format!("{key}=")),
        ("trailing_bits", format!("{}V=", &key[..key.len() - 2])),
        ("inner_space", format!("{key_head} {key_tail}")),
        ("newline", format!("{key_head}\n{key_tail}")),
        (
            "url_safe",
            "-_v7-_v7-_v7-_v7-_v7-_v7-_v7-_v7-_v7-_v7-_s=".to_string(),
        ),
        ("short", "c2hvcnQ=".to_string()),
    ];
    for (id, key_text) in base64_cases {
        let entry = Json::Object(vec![(
            "targets".into(),
            Json::Array(vec![Json::Object(vec![
                ("deviceId".into(), s("d")),
                ("handle".into(), s("h")),
                ("key".into(), s(&key_text)),
            ])]),
        )]);
        let count = PushTargetStore::parse(entry.to_compact_string().as_bytes())
            .targets
            .len();
        extra.push(format!("B {id} {count}"));
    }
    for (id, text) in [
        (
            "mixed_entries",
            format!(
                "{{\"targets\":[{{\"deviceId\":\"d\",\"handle\":\"h\",\"key\":\"{key}\"}},1]}}"
            ),
        ),
        (
            "missing_fields",
            format!(
                "{{\"targets\":[{{\"deviceId\":\"\",\"handle\":\"h\",\"key\":\"{key}\"}},{{\"deviceId\":\"d\",\"key\":\"{key}\"}},{{\"deviceId\":\"e\",\"handle\":\"h\",\"key\":\"{key}\",\"updatedAt\":5}}]}}"
            ),
        ),
        ("not_object", "[]".to_string()),
    ] {
        let count = PushTargetStore::parse(text.as_bytes()).targets.len();
        extra.push(format!("B {id} {count}"));
    }

    assert!(
        rig.volumes.trashed.lock().unwrap().is_empty(),
        "DELETE 성공 경로는 골든에 없다 — 휴지통에 아무것도 가지 않아야 한다"
    );
    // 바깥 폴더는 손대지 않았다.
    assert_eq!(
        std::fs::read_to_string(outside.join("secret.txt")).unwrap(),
        "outside\n"
    );
    assert!(!outside.join("x.txt").exists());

    let mut actual = out.lines;
    actual.extend(extra);
    compare(&actual);
}

fn compare(actual: &[String]) {
    let expected: Vec<&str> = GOLDEN
        .lines()
        .filter(|line| !line.starts_with('#'))
        .collect();
    let key = |line: &str| {
        let mut parts = line.splitn(3, ' ');
        (
            parts.next().unwrap().to_string(),
            parts.next().unwrap().to_string(),
        )
    };
    let golden: BTreeMap<(String, String), &str> =
        expected.iter().map(|line| (key(line), *line)).collect();
    assert_eq!(golden.len(), expected.len(), "duplicate golden ids");
    let mut mismatches = Vec::new();
    for line in actual {
        match golden.get(&key(line)) {
            Some(want) if *want == line => {}
            Some(want) => mismatches.push(format!(
                "{:?}\n  swift: {}\n  rust:  {}",
                key(line),
                describe(want),
                describe(line)
            )),
            None => mismatches.push(format!("{:?} missing in golden", key(line))),
        }
    }
    assert_eq!(actual.len(), expected.len(), "record count");
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

fn describe(line: &str) -> String {
    let parts: Vec<&str> = line.split(' ').collect();
    match parts[0] {
        "T" | "P" => String::from_utf8_lossy(&unhex(parts[2])).into_owned(),
        "N" => String::from_utf8_lossy(&unhex(parts[3])).into_owned(),
        _ => line.to_string(),
    }
}
