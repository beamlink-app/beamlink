//! 터미널 호스트 도구 경계 시험: git 실행기 규칙(가짜 실행기·시간 제한), 업로드 id 결함 수정, DELETE
//! 휴지통 seam, 브리지 실제 경로(TOOL_UNAVAILABLE 없음), 실행 조립(`mac_host_tools`), 데몬 spawn
//! 속성 조립(책임 분리 disclaim — 프로세스를 띄우지 않는다).
//!
//! 파일은 시험마다 만든 임시 폴더 안에만, 런타임은 임시 폴더 Unix 소켓의 가짜만 쓴다.

mod host_tools_support;
mod terminal_support;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use beamlink_host::AuthorizedDevice;
use beamlink_host::cli::services::{daemon_launcher_for, mac_host_tools};
use beamlink_host::macos::spawn::{
    DETACHED_SPAWN_FLAGS, DISCLAIM_SYMBOL, SpawnPlan, assemble_attributes,
    can_disclaim_responsibility,
};
use beamlink_host::terminal::tools::{
    GitOutput, GitRunner, HostTools, HostToolsConfig, ProcessGitRunner, PushTarget, PushTargetStore,
};
use beamlink_host::terminal::{
    HostToolError, ProcessDaemonLauncher, RuntimeBinarySearch, TerminalHostTools,
};
use beamlink_protocol::Json;
use host_tools_support::{
    HomeOnlyLocator, RecordingVolumes, TempBase, ToolsRig, b64, int, s, tool_code, write,
};
use terminal_support::{BridgeRig, FakeRuntime, RecordingTransport, error_code, is_ok};

// MARK: - git 실행 규칙(가짜 실행기)

struct ScriptedGit {
    answer: Result<GitOutput, HostToolError>,
    calls: Mutex<Vec<Vec<String>>>,
}

impl GitRunner for ScriptedGit {
    fn run(&self, arguments: &[String]) -> Result<GitOutput, HostToolError> {
        self.calls.lock().unwrap().push(arguments.to_vec());
        self.answer.clone()
    }
}

fn tools_with_git(base: &TempBase, git: Arc<dyn GitRunner>) -> HostTools {
    let home = base.text();
    HostTools::new(HostToolsConfig {
        current_device_id: Arc::new(|| None),
        push_targets_path: base.join("push_targets.json"),
        trust_store_path: base.join("trusted_devices.json"),
        git,
        volumes: Arc::new(RecordingVolumes::default()),
        process_home: home.clone(),
        binaries: Arc::new(HomeOnlyLocator { home }),
        wall_clock: Arc::new(SystemTime::now),
    })
}

fn output(status: i32, stdout: &[u8], stderr: &[u8]) -> Result<GitOutput, HostToolError> {
    Ok(GitOutput {
        status,
        stdout: stdout.to_vec(),
        stderr: stderr.to_vec(),
    })
}

fn git_call(
    base: &TempBase,
    answer: Result<GitOutput, HostToolError>,
    command: &str,
) -> (Result<Json, HostToolError>, Vec<Vec<String>>) {
    let git = Arc::new(ScriptedGit {
        answer,
        calls: Mutex::new(Vec::new()),
    });
    let tools = tools_with_git(base, git.clone());
    let result = tools.handle(command, "w1", &base.text(), &[]);
    let calls = git.calls.lock().unwrap().clone();
    (result, calls)
}

#[test]
fn git_runs_from_the_terminal_root_with_the_swift_arguments() {
    let base = TempBase::new("git-args");
    let (result, calls) = git_call(&base, output(0, b"true\n", b""), "terminal.git.worktrees");
    assert!(result.is_ok());
    let root = base.text();
    assert_eq!(
        calls,
        [
            vec!["-C", &root, "rev-parse", "--is-inside-work-tree"],
            vec!["-C", &root, "worktree", "list", "--porcelain"],
        ]
    );
}

#[test]
fn oversized_git_output_is_refused_even_when_failure_is_allowed() {
    let base = TempBase::new("git-large");
    let big = vec![b'x'; 192 * 1024 + 1];
    // rev-parse 는 실패 허용(allowFailure)인데도 크기 검사가 먼저다(Swift runGit 순서).
    let (result, calls) = git_call(&base, output(1, &big, b""), "terminal.git.status");
    assert_eq!(tool_code(&result).as_deref(), Some("GIT_OUTPUT_TOO_LARGE"));
    assert_eq!(calls.len(), 1);
    let (fits, _) = git_call(
        &base,
        output(1, &vec![b'x'; 192 * 1024], b""),
        "terminal.git.status",
    );
    assert_eq!(
        fits.unwrap().get("isRepository"),
        Some(&Json::Bool(false)),
        "exactly 192 KiB is allowed; a failed rev-parse means not a repository"
    );
}

#[test]
fn git_failure_reports_trimmed_stderr_up_to_512_characters() {
    let base = TempBase::new("git-failed");
    let mut stderr = b"\n  ".to_vec();
    stderr.extend("가".repeat(600).as_bytes());
    let git = Arc::new(ScriptedGit {
        answer: output(128, b"", &stderr),
        calls: Mutex::new(Vec::new()),
    });
    let tools = tools_with_git(&base, git);
    // log 는 실패를 허용하지 않는다(repositoryRoot 를 거치지 않음).
    let result = tools.handle("terminal.git.log", "w1", &base.text(), &[]);
    match result {
        Err(HostToolError::Tool { code, message }) => {
            assert_eq!(code, "GIT_FAILED");
            assert_eq!(message, "가".repeat(512));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn non_utf8_git_output_reads_as_empty_like_swift() {
    let base = TempBase::new("git-utf8");
    let (result, _) = git_call(&base, output(0, b"true\n\xff", b""), "terminal.git.status");
    // rev-parse 출력이 UTF-8 이 아니면 "" — "true" 가 아니므로 저장소가 아니다.
    assert_eq!(
        result.unwrap().get("isRepository"),
        Some(&Json::Bool(false))
    );
}

#[test]
fn git_launch_failure_and_timeout_surface_as_tool_errors() {
    let base = TempBase::new("git-launch");
    let missing = ProcessGitRunner {
        program: base.join("no-such-git"),
        timeout: Duration::from_secs(5),
        environment: Vec::new(),
        scratch_directory: base.join("scratch"),
    };
    std::fs::create_dir_all(base.join("scratch")).unwrap();
    assert!(matches!(
        missing.run(&["status".into()]),
        Err(HostToolError::Other(_))
    ));

    // 시간 제한: git 대신 /bin/sleep 로 seam 의 제한만 본다.
    let slow = ProcessGitRunner {
        program: PathBuf::from("/bin/sleep"),
        timeout: Duration::from_millis(200),
        environment: Vec::new(),
        scratch_directory: base.join("scratch"),
    };
    let started = Instant::now();
    let result = slow.run(&["5".into()]);
    assert!(started.elapsed() < Duration::from_secs(3));
    match result {
        Err(HostToolError::Tool { code, message }) => {
            assert_eq!(code, "GIT_TIMEOUT");
            assert_eq!(message, "git did not finish within 5 seconds");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        std::fs::read_dir(base.join("scratch")).unwrap().count(),
        0,
        "stdout·stderr 임시 파일은 지운다"
    );
}

// MARK: - 파일 도구 seam·결함 수정

fn rig(base: &TempBase) -> (ToolsRig, PathBuf) {
    let root = base.join("root");
    std::fs::create_dir_all(root.join("sub")).unwrap();
    let rig = ToolsRig::new(
        base,
        &base.join("home"),
        &base.join("trusted_devices.json"),
        &base.join("push_targets.json"),
    );
    (rig, root)
}

#[test]
fn upload_id_with_a_slash_is_refused_before_touching_the_disk() {
    let base = TempBase::new("upload-id");
    let (rig, root) = rig(&base);
    let result = rig.call(
        "terminal.file.upload.begin",
        &root,
        vec![
            ("uploadID", s("/../../escaped")),
            ("directory", s("sub")),
            ("name", s("a.bin")),
            ("totalBytes", int(1)),
        ],
    );
    assert_eq!(tool_code(&result).as_deref(), Some("INVALID_REQUEST"));
    assert_eq!(rig.tools.uploads_in_progress(), 0);
    assert!(!base.join("escaped.part").exists());
    assert_eq!(std::fs::read_dir(root.join("sub")).unwrap().count(), 0);
}

#[test]
fn delete_trashes_resolved_paths_through_the_volume_seam() {
    let base = TempBase::new("delete");
    let (rig, root) = rig(&base);
    write(&root.join("a.txt"), "a");
    write(&root.join("sub/b.txt"), "b");
    let result = rig
        .call(
            "terminal.file.operation",
            &root,
            vec![
                ("operation", s("DELETE")),
                (
                    "paths",
                    Json::Array(vec![s("a.txt"), s("sub/../sub/b.txt")]),
                ),
            ],
        )
        .unwrap();
    let a = root.join("a.txt").to_str().unwrap().to_string();
    let b = root.join("sub/b.txt").to_str().unwrap().to_string();
    assert_eq!(
        result,
        Json::Object(vec![("paths".into(), Json::Array(vec![s(&a), s(&b)]))])
    );
    assert_eq!(rig.volumes.trashed.lock().unwrap().clone(), [a, b]);
    // 가짜 휴지통이라 파일은 그대로다.
    assert!(root.join("a.txt").exists());
}

#[test]
fn an_upload_without_a_folder_is_kept_outside_the_project() {
    let base = TempBase::new("upload-kept");
    let (rig, root) = rig(&base);
    std::fs::create_dir_all(base.join("home")).unwrap();
    let begin = |id: &str, name: &str| {
        rig.call(
            "terminal.file.upload.begin",
            &root,
            vec![
                ("uploadID", s(id)),
                ("name", s(name)),
                ("totalBytes", int(3)),
            ],
        )
    };
    let on = |command: &str, id: &str| {
        let fields = vec![("uploadID", s(id)), ("contentB64", b64("abc"))];
        rig.call(command, &root, fields).unwrap()
    };
    // 같은 이름이라도 저마다의 폴더에 둔다.
    let uploads = base.join("home/.beamlink/uploads");
    for (id, folder) in [
        ("3F2A9C1E-77AA-4B", "3F2A9C1E"),
        ("5B1D0000-77AA-4B", "5B1D0000"),
    ] {
        begin(id, "사진 1.jpg").unwrap();
        on("terminal.file.upload.chunk", id);
        let done = on("terminal.file.upload.finish", id);
        let kept = uploads.join(folder).join("사진 1.jpg");
        assert_eq!(done.get("path"), Some(&s(kept.to_str().unwrap())));
        assert_eq!(std::fs::read(kept).unwrap(), b"abc");
    }
    // 그만두면 폴더도 남지 않고, 프로젝트 폴더에는 아무것도 생기지 않는다.
    begin("77770000-1", "b.bin").unwrap();
    on("terminal.file.upload.abort", "77770000-1");
    assert_eq!(std::fs::read_dir(&uploads).unwrap().count(), 2);
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
    for (id, name) in [("..", "a"), ("77770000-2", "../a")] {
        assert!(begin(id, name).is_err());
    }
    assert_eq!(std::fs::read_dir(&uploads).unwrap().count(), 2);
    use std::os::unix::fs::PermissionsExt as _;
    let mode = std::fs::metadata(&uploads).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
}

#[test]
fn upload_round_trip_writes_through_a_hidden_part_file() {
    let base = TempBase::new("upload");
    let (rig, root) = rig(&base);
    let begin = rig
        .call(
            "terminal.file.upload.begin",
            &root,
            vec![
                ("uploadID", s("A1")),
                ("directory", s("sub")),
                ("name", s("x.bin")),
                ("totalBytes", int(3)),
            ],
        )
        .unwrap();
    assert_eq!(begin.get("uploadID"), Some(&s("A1")));
    assert!(root.join("sub/.beamlink-upload-A1.part").exists());
    rig.call(
        "terminal.file.upload.chunk",
        &root,
        vec![("uploadID", s("A1")), ("contentB64", b64("abc"))],
    )
    .unwrap();
    rig.call(
        "terminal.file.upload.finish",
        &root,
        vec![("uploadID", s("A1"))],
    )
    .unwrap();
    assert_eq!(std::fs::read(root.join("sub/x.bin")).unwrap(), b"abc");
    assert!(!root.join("sub/.beamlink-upload-A1.part").exists());
    assert_eq!(rig.tools.uploads_in_progress(), 0);
}

#[test]
fn push_store_file_is_owner_only() {
    use std::os::unix::fs::PermissionsExt as _;
    let base = TempBase::new("push-mode");
    let path = base.join("new-dir/push_targets.json");
    PushTargetStore::default().save(&path).unwrap();
    let file_mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    let dir_mode = std::fs::metadata(base.join("new-dir"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(file_mode, 0o600);
    assert_eq!(dir_mode, 0o700);
    assert_eq!(
        std::fs::read_dir(base.join("new-dir")).unwrap().count(),
        1,
        "no temp left"
    );
}

fn push_target(id: &str, key: u8) -> PushTarget {
    PushTarget {
        device_id: id.into(),
        handle: format!("handle-{id}"),
        key: vec![key; 32],
        updated_at: "2026-10-17T00:00:00Z".into(),
    }
}

/// Swift `PushTargetStoreTests.testSavesOwnerOnlyAndReadsBack`.
#[test]
fn push_store_saves_owner_only_and_reads_back() {
    use std::os::unix::fs::PermissionsExt as _;
    let base = TempBase::new("push-round-trip");
    let dir = base.join("store");
    let path = dir.join(PushTargetStore::FILE_NAME);
    let mut store = PushTargetStore::default();
    store.upsert(push_target("phone-a", 7));
    store.upsert(push_target("phone-b", 9));
    store.save(&path).unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    assert_eq!(PushTargetStore::load(&path), store);
    let names: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(
        names,
        [std::ffi::OsString::from(PushTargetStore::FILE_NAME)]
    );
}

/// Swift `PushTargetStoreTests.testOneEntryPerPhoneAndPruning`.
#[test]
fn push_store_keeps_one_entry_per_phone_and_prunes() {
    let mut store = PushTargetStore {
        targets: vec![push_target("phone-a", 7), push_target("phone-b", 7)],
    };
    store.upsert(push_target("phone-a", 3));
    assert_eq!(store.targets.len(), 2);
    assert_eq!(store.target("phone-a").unwrap().key, vec![3u8; 32]);

    store.retain(&["phone-a".to_string()]);
    assert!(store.target("phone-b").is_none());
    assert!(store.remove("phone-a"));
    assert!(!store.remove("phone-a"));
    assert!(store.targets.is_empty());
}

/// Swift `PushTargetStoreTests.testMissingMalformedAndBadKeysReadAsNothing`.
#[test]
fn push_store_reads_missing_malformed_and_bad_keys_as_nothing() {
    use base64::Engine as _;
    let base = TempBase::new("push-bad");
    assert!(
        PushTargetStore::load(&base.join("missing.json"))
            .targets
            .is_empty()
    );

    let path = base.join("targets.json");
    std::fs::write(&path, "not json").unwrap();
    assert!(PushTargetStore::load(&path).targets.is_empty());

    let encode = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
    let short_key = encode(&[1; 16]);
    let good = encode(&[2; 32]);
    std::fs::write(
        &path,
        format!(
            r#"{{"targets":[{{"deviceId":"a","handle":"h","key":"{short_key}"}},{{"deviceId":"b","handle":"h2","key":"{good}"}}]}}"#
        ),
    )
    .unwrap();
    let ids: Vec<_> = PushTargetStore::load(&path)
        .targets
        .into_iter()
        .map(|target| target.device_id)
        .collect();
    assert_eq!(ids, ["b"]);
}

// MARK: - 브리지 실제 경로

#[test]
fn bridge_answers_all_host_tool_families_instead_of_tool_unavailable() {
    let base = TempBase::new("bridge");
    let (tools_rig, root) = rig(&base);
    write(&root.join("note.txt"), "hello\n");
    let tools: Arc<dyn TerminalHostTools> = Arc::new(tools_rig.tools);
    let bridge = BridgeRig::build(
        "tools-real",
        FakeRuntime::new(),
        RecordingTransport::new(),
        Some(tools),
        true,
    );
    let id = bridge.create(root.to_str().unwrap());

    let read = bridge.command(&format!(
        r#"{{"type":"terminal.file.read","terminalId":"{id}","path":"note.txt"}}"#
    ));
    assert!(is_ok(&read), "{read:?}");
    let data = read.as_ref().unwrap().get("data").unwrap();
    assert_eq!(data.get("byteCount"), Some(&int(6)));
    assert_eq!(data.get("contentB64"), Some(&s("aGVsbG8K")));

    let status = bridge.command(&format!(
        r#"{{"type":"terminal.git.status","terminalId":"{id}"}}"#
    ));
    assert!(is_ok(&status), "{status:?}");

    let escape = bridge.command(&format!(
        r#"{{"type":"terminal.file.read","terminalId":"{id}","path":"/etc/hosts"}}"#
    ));
    assert_eq!(error_code(&escape).as_deref(), Some("ROOT_ESCAPE"));

    let push = bridge.command(r#"{"type":"push.unregister"}"#);
    assert_eq!(error_code(&push).as_deref(), Some("NOT_PAIRED"));

    let integrations = bridge.command(r#"{"type":"terminal.integrations.list"}"#);
    assert_ne!(
        error_code(&integrations).as_deref(),
        Some("TOOL_UNAVAILABLE")
    );
    assert!(
        !bridge
            .fake
            .commands()
            .iter()
            .any(|c| c.starts_with("terminal.file")
                || c.starts_with("terminal.git")
                || c.starts_with("push.")),
        "host tools never reach the runtime"
    );
}

// MARK: - 실행 조립

#[test]
fn mac_host_tools_put_push_targets_beside_the_trust_file() {
    let base = TempBase::new("assembly");
    let trust = base.join("certs/trusted_devices.json");
    let device = AuthorizedDevice::new();
    let tools = mac_host_tools(&base.text(), &trust, device);
    assert_eq!(tools.config().trust_store_path, trust);
    assert_eq!(
        tools.config().push_targets_path,
        base.join("certs").join(PushTargetStore::FILE_NAME)
    );
    assert_eq!(tools.config().process_home, base.text());
    assert_eq!((tools.config().current_device_id)(), None);
    let result = tools.handle("push.register", "", &base.text(), &[]);
    assert_eq!(tool_code(&result).as_deref(), Some("NOT_PAIRED"));
    assert!(!base.join("certs").exists(), "nothing written");
}

// MARK: - 데몬 spawn 속성(책임 분리) — 조립까지만, 프로세스는 띄우지 않는다

#[test]
fn bundle_host_daemon_disclaims_responsibility_and_plain_runtime_does_not() {
    let base = TempBase::new("launcher");
    let runtime = base.join("beamlink-terminal-runtime");
    write(&runtime, "#!/bin/sh\n");
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let search = RuntimeBinarySearch {
        configured: Some(runtime.clone()),
        env_override: None,
        main_executable: None,
        main_resources: None,
        repo_root: None,
    };
    let host = base.join("BeamLink.app/Contents/MacOS/BeamLink");
    let bundled = daemon_launcher_for(Some(host.clone()), &search).unwrap();
    assert_eq!(bundled.program, host);
    assert_eq!(bundled.leading_arguments, ["--terminal-host"]);
    assert!(bundled.disclaim_responsibility);
    let plain = daemon_launcher_for(None, &search).unwrap();
    assert_eq!(plain.program, runtime);
    assert!(plain.leading_arguments.is_empty());
    assert!(!plain.disclaim_responsibility);

    let state = base.join("state");
    let plan = bundled.spawn_plan(&state);
    assert_eq!(
        plan,
        SpawnPlan {
            flags: DETACHED_SPAWN_FLAGS,
            process_group: 0,
            disclaim_responsibility: true,
            log: ProcessDaemonLauncher::log_path(&state),
        }
    );
    assert!(!plain.spawn_plan(&state).disclaim_responsibility);
}

#[test]
fn spawn_attributes_match_the_swift_process_spawner() {
    assert_eq!(DISCLAIM_SYMBOL, "responsibility_spawnattrs_setdisclaim");
    // POSIX_SPAWN_SETPGROUP | SETSIGDEF | SETSIGMASK | CLOEXEC_DEFAULT
    assert_eq!(DETACHED_SPAWN_FLAGS, 0x0002 | 0x0004 | 0x0008 | 0x4000);
    let log = PathBuf::from("/nonexistent/runtime-daemon.log");
    let disclaimed = assemble_attributes(&SpawnPlan::detached_daemon(log.clone(), true)).unwrap();
    assert_eq!(disclaimed.flags, DETACHED_SPAWN_FLAGS);
    assert_eq!(disclaimed.process_group, 0);
    assert!(disclaimed.every_signal_defaulted);
    assert!(disclaimed.signal_mask_empty);
    assert!(can_disclaim_responsibility());
    assert_eq!(disclaimed.disclaim_result, Some(0));

    let plain = assemble_attributes(&SpawnPlan::detached_daemon(log, false)).unwrap();
    assert_eq!(plain.flags, DETACHED_SPAWN_FLAGS);
    assert_eq!(
        plain.disclaim_result, None,
        "no disclaim call without the flag"
    );
}
