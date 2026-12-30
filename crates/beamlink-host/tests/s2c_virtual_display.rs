//! 가상 디스플레이 매니저·컨트롤러.
//!
//! 실제 가상 디스플레이는 만들지 않는다(이 Mac 의 화면 배치가 바뀐다). 헬퍼 자리에는 임시
//! 폴더의 가짜 헬퍼(셸 스크립트)를 띄워 인자·state file·종료·SIGTERM 계약을 본다. 문구·크기
//! 값은 Swift 골든(`beamlink-virtual-display/tests/golden/virtual_display_v1.txt` Z·E 줄)과 대조.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use beamlink_host::HostEvent;
use beamlink_host::diag::LogOutput;
use beamlink_host::virtual_display::{
    FALLBACK_SIZE, ManagerConfig, ManagerTiming, NoPhysicalDisplays, PhysicalDisplay,
    PhysicalDisplays, ProcessHelperLauncher, VirtualDisplayController, VirtualDisplayError,
    VirtualDisplayEvent, VirtualDisplayManager, VirtualDisplaySize, helper_arguments,
    resolve_helper, sizes_matching_physical_displays, state_file_name,
};
use beamlink_protocol::{ControlMessageType as T, Uuid};
use common::{Rig, SESSION, TempDir};

const GOLDEN: &str =
    include_str!("../../beamlink-virtual-display/tests/golden/virtual_display_v1.txt");

fn golden(kind: &str) -> Vec<Vec<&'static str>> {
    GOLDEN
        .lines()
        .filter(|line| !line.starts_with('#'))
        .map(|line| line.split('\t').collect::<Vec<_>>())
        .filter(|fields| fields[0] == kind)
        .collect()
}

const FAST: ManagerTiming = ManagerTiming {
    poll_interval: Duration::from_millis(10),
    timeout_base: Duration::from_secs(5),
    timeout_per_display: Duration::ZERO,
    retry_delay: Duration::from_millis(10),
};

/// 가짜 헬퍼. 받은 인자는 `args`(한 줄에 하나, 실행마다 `--` 구분)에, 실행 횟수는 `launches`,
/// pid 는 `pids` 에 남긴다. `$state` 는 `--state-file` 값, `$n` 은 몇 번째 실행인지.
fn fake_helper(dir: &TempDir, body: &str) -> PathBuf {
    let script = format!(
        "#!/bin/sh\nDIR='{dir}'\nprintf '%s\\n' \"$@\" -- >> \"$DIR/args\"\necho x >> \"$DIR/launches\"\nn=$(wc -l < \"$DIR/launches\" | tr -d ' ')\necho $$ >> \"$DIR/pids\"\nstate=''\nwhile [ $# -gt 0 ]; do\n  case \"$1\" in --state-file) state=\"$2\"; shift;; esac\n  shift\ndone\nwrite_state() {{ printf \"$1\" > \"$state.tmp\" && mv \"$state.tmp\" \"$state\"; }}\n{body}\n",
        dir = dir.path().display()
    );
    let path = dir.write("VirtualDisplayHelper", &script);
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn config(dir: &TempDir, helper: Option<PathBuf>, timing: ManagerTiming) -> ManagerConfig {
    let states = dir.file("states");
    std::fs::create_dir_all(&states).unwrap();
    ManagerConfig {
        locate_helper: Arc::new(move || helper.clone()),
        launcher: Arc::new(ProcessHelperLauncher),
        temporary_directory: states,
        timing,
    }
}

fn launches(dir: &TempDir) -> usize {
    std::fs::read_to_string(dir.file("launches"))
        .map(|text| text.lines().count())
        .unwrap_or(0)
}

fn pids(dir: &TempDir) -> Vec<String> {
    std::fs::read_to_string(dir.file("pids"))
        .map(|text| text.lines().map(str::to_string).collect())
        .unwrap_or_default()
}

fn recorded_arguments(dir: &TempDir) -> Vec<Vec<String>> {
    let text = std::fs::read_to_string(dir.file("args")).unwrap_or_default();
    text.split("--\n")
        .filter(|run| !run.is_empty())
        .map(|run| run.lines().map(str::to_string).collect())
        .collect()
}

fn is_alive(pid: &str) -> bool {
    std::process::Command::new("/bin/kill")
        .args(["-0", pid])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn wait_until_gone(pid: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while is_alive(pid) {
        assert!(Instant::now() < deadline, "helper {pid} still alive");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn state_dir_is_empty(dir: &TempDir) -> bool {
    std::fs::read_dir(dir.file("states"))
        .unwrap()
        .next()
        .is_none()
}

fn sizes(list: &[(i64, i64)]) -> Vec<VirtualDisplaySize> {
    list.iter()
        .map(|(width, height)| VirtualDisplaySize::new(*width, *height))
        .collect()
}

// MARK: - Swift 골든 대조(문구·크기 값)

#[test]
fn error_descriptions_match_swift_golden() {
    let rows = golden("E");
    assert_eq!(rows.len(), 7);
    for row in rows {
        let error = match row[1] {
            "helperNotFound" => VirtualDisplayError::HelperNotFound,
            "creationFailed_4_2" => VirtualDisplayError::CreationFailed {
                expected: 4,
                actual: 2,
            },
            "creationFailed_1_0" => VirtualDisplayError::CreationFailed {
                expected: 1,
                actual: 0,
            },
            "helperTerminated_1" => VirtualDisplayError::HelperTerminated { status: 1 },
            "helperTerminated_15" => VirtualDisplayError::HelperTerminated { status: 15 },
            "helperTerminated_-1" => VirtualDisplayError::HelperTerminated { status: -1 },
            "timeout" => VirtualDisplayError::Timeout,
            other => panic!("unknown case {other}"),
        };
        assert_eq!(error.to_string(), row[2], "{}", row[1]);
    }
}

#[test]
fn size_clamp_and_argument_match_swift_golden() {
    let rows = golden("Z");
    assert_eq!(rows.len(), 4);
    for row in rows {
        let size = VirtualDisplaySize::new(row[1].parse().unwrap(), row[2].parse().unwrap());
        assert_eq!(size.argument(), row[3]);
    }
}

// MARK: - 계약 상수·인자

#[test]
fn manager_constants_are_pinned() {
    assert_eq!(
        ManagerTiming::SWIFT.poll_interval,
        Duration::from_millis(100)
    );
    assert_eq!(ManagerTiming::SWIFT.retry_delay, Duration::from_millis(500));
    assert_eq!(ManagerTiming::SWIFT.timeout(1), Duration::from_secs(15));
    assert_eq!(ManagerTiming::SWIFT.timeout(4), Duration::from_secs(30));
    assert_eq!(FALLBACK_SIZE, VirtualDisplaySize::new(1920, 1080));
}

/// Swift `process.arguments`(`VirtualDisplayManager.swift:120-124`)와 state file 이름(`:115-116`).
#[test]
fn helper_arguments_and_state_file_name_match_swift() {
    assert_eq!(
        helper_arguments(
            &sizes(&[(1800, 1169), (1920, 1080)]),
            Path::new("/tmp/beamlink_vd_X.txt")
        ),
        [
            "--count",
            "2",
            "--sizes",
            "1800x1169,1920x1080",
            "--state-file",
            "/tmp/beamlink_vd_X.txt"
        ]
    );
    assert_eq!(
        state_file_name(&Uuid::from_u128(0x00112233_4455_6677_8899_aabbccddeeff)),
        "beamlink_vd_00112233-4455-6677-8899-AABBCCDDEEFF.txt"
    );
}

/// 실행 파일 옆 → `../MacOS/` → `../Helpers/` → 작업 폴더 `target/release|debug`.
#[test]
fn helper_resolution_order_matches_swift_candidates() {
    let dir = TempDir::new("vd-resolve");
    let contents = dir.file("BeamLink.app/Contents");
    for folder in ["MacOS", "Helpers"] {
        std::fs::create_dir_all(contents.join(folder)).unwrap();
    }
    let host = contents.join("Helpers/BeamLinkHost");
    let work = dir.file("work");
    std::fs::create_dir_all(work.join("target/release")).unwrap();
    std::fs::create_dir_all(work.join("target/debug")).unwrap();
    let make = |path: &Path| {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    };

    assert_eq!(resolve_helper(Some(&host), &work), None);
    make(&work.join("target/debug/VirtualDisplayHelper"));
    assert_eq!(
        resolve_helper(Some(&host), &work),
        Some(work.join("target/debug/VirtualDisplayHelper"))
    );
    make(&work.join("target/release/VirtualDisplayHelper"));
    assert_eq!(
        resolve_helper(None, &work),
        Some(work.join("target/release/VirtualDisplayHelper"))
    );
    // 번들 배치(assemble-app.sh: Contents/MacOS/VirtualDisplayHelper)는 개발 빌드보다 먼저.
    make(&contents.join("MacOS/VirtualDisplayHelper"));
    assert_eq!(
        resolve_helper(Some(&host), &work),
        Some(contents.join("MacOS/VirtualDisplayHelper"))
    );
    make(&contents.join("Helpers/VirtualDisplayHelper"));
    assert_eq!(
        resolve_helper(Some(&host), &work),
        Some(contents.join("Helpers/VirtualDisplayHelper"))
    );
    // 실행 권한이 없는 파일은 건너뛴다.
    let plain = dir.file("plain");
    std::fs::create_dir_all(&plain).unwrap();
    std::fs::write(plain.join("VirtualDisplayHelper"), "").unwrap();
    assert_eq!(
        resolve_helper(Some(&plain.join("BeamLinkHost")), &dir.file("none")),
        None
    );
}

// MARK: - 매니저(가짜 헬퍼 프로세스)

#[test]
fn creates_from_state_file_then_terminates_helper_on_destroy() {
    let dir = TempDir::new("vd-ok");
    let helper = fake_helper(&dir, "write_state '101\\n102'\nexec sleep 30");
    let mut manager = VirtualDisplayManager::new(config(&dir, Some(helper), FAST));

    let ids = manager.create(&sizes(&[(1800, 1169), (0, -4)])).unwrap();
    assert_eq!(ids, [101, 102]);
    assert_eq!(manager.active_ids(), [101, 102]);
    let arguments = recorded_arguments(&dir);
    assert_eq!(arguments.len(), 1);
    assert_eq!(
        arguments[0][..4],
        ["--count", "2", "--sizes", "1800x1169,1x1"]
    );
    assert_eq!(arguments[0][4], "--state-file");
    let state = PathBuf::from(&arguments[0][5]);
    assert!(
        state
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("beamlink_vd_")
    );
    // state file 은 읽은 뒤 지운다.
    assert!(state_dir_is_empty(&dir));

    // 돌고 있는 헬퍼가 있으면 새로 띄우지 않고 지금 id 를 돌려준다.
    assert_eq!(manager.create(&sizes(&[(800, 600)])).unwrap(), [101, 102]);
    assert_eq!(launches(&dir), 1);

    let pid = pids(&dir)[0].clone();
    assert!(is_alive(&pid));
    manager.destroy();
    assert!(manager.active_ids().is_empty());
    wait_until_gone(&pid);
}

#[test]
fn extra_ids_are_cut_to_the_requested_count() {
    let dir = TempDir::new("vd-extra");
    let helper = fake_helper(&dir, "write_state '5\\n0\\n6\\n7'\nexec sleep 30");
    let mut manager = VirtualDisplayManager::new(config(&dir, Some(helper), FAST));
    assert_eq!(manager.create(&sizes(&[(1, 1), (1, 1)])).unwrap(), [5, 6]);
    manager.destroy();
}

/// 클래스가 없을 때의 헬퍼(빈 state file + `VD_ERROR` + 종료 코드 1) → `helperTerminated(1)`.
#[test]
fn helper_exiting_early_reports_its_status() {
    let dir = TempDir::new("vd-exit");
    let helper = fake_helper(
        &dir,
        "write_state ''\necho 'VD_ERROR:CGVirtualDisplay class not available'\nexit 1",
    );
    let mut manager = VirtualDisplayManager::new(config(&dir, Some(helper), FAST));
    let error = manager.create(&sizes(&[(1920, 1080)])).unwrap_err();
    assert_eq!(error, VirtualDisplayError::HelperTerminated { status: 1 });
    assert_eq!(
        error.to_string(),
        "VirtualDisplayHelper terminated unexpectedly (status 1)"
    );
    assert!(state_dir_is_empty(&dir));
    assert!(manager.active_ids().is_empty());
    // 죽은 헬퍼는 남지 않는다 — 다음 요청은 새로 띄운다.
    let _ = manager.create(&sizes(&[(1920, 1080)]));
    assert_eq!(launches(&dir), 2);
}

#[test]
fn helper_killed_by_signal_reports_the_signal_number() {
    let dir = TempDir::new("vd-signal");
    let helper = fake_helper(&dir, "kill -TERM $$\nsleep 5");
    let mut manager = VirtualDisplayManager::new(config(&dir, Some(helper), FAST));
    assert_eq!(
        manager.create(&sizes(&[(1920, 1080)])),
        Err(VirtualDisplayError::HelperTerminated { status: 15 })
    );
}

/// 부분 생성은 정리 → 재시도 1회 → 그래도 모자라면 `creationFailed`(기한까지 기다리지 않는다).
#[test]
fn partial_creation_retries_once_then_fails() {
    let dir = TempDir::new("vd-partial");
    let helper = fake_helper(&dir, "write_state '9'\nexec sleep 30");
    let mut manager = VirtualDisplayManager::new(config(&dir, Some(helper), FAST));
    let started = Instant::now();
    let error = manager.create(&sizes(&[(1, 1), (1, 1)])).unwrap_err();
    assert_eq!(
        error,
        VirtualDisplayError::CreationFailed {
            expected: 2,
            actual: 1
        }
    );
    assert!(
        started.elapsed() < FAST.timeout_base,
        "{:?}",
        started.elapsed()
    );
    assert_eq!(launches(&dir), 2);
    assert!(manager.active_ids().is_empty());
    for pid in pids(&dir) {
        wait_until_gone(&pid);
    }
    assert!(state_dir_is_empty(&dir));
}

#[test]
fn partial_creation_succeeds_on_retry() {
    let dir = TempDir::new("vd-retry");
    let helper = fake_helper(
        &dir,
        "if [ \"$n\" = 1 ]; then write_state '3'; else write_state '3\\n4'; fi\nexec sleep 30",
    );
    let mut manager = VirtualDisplayManager::new(config(&dir, Some(helper), FAST));
    assert_eq!(manager.create(&sizes(&[(1, 1), (1, 1)])).unwrap(), [3, 4]);
    let pids = pids(&dir);
    assert_eq!(pids.len(), 2);
    wait_until_gone(&pids[0]);
    assert!(is_alive(&pids[1]));
    manager.destroy();
    wait_until_gone(&pids[1]);
}

#[test]
fn no_state_file_before_the_deadline_is_a_timeout() {
    let dir = TempDir::new("vd-timeout");
    let helper = fake_helper(&dir, "exec sleep 30");
    let timing = ManagerTiming {
        timeout_base: Duration::from_millis(300),
        ..FAST
    };
    let mut manager = VirtualDisplayManager::new(config(&dir, Some(helper), timing));
    assert_eq!(
        manager.create(&sizes(&[(1, 1)])),
        Err(VirtualDisplayError::Timeout)
    );
    // 부하가 크면 헬퍼 셸이 pid·실행 기록을 남기기 전에 timeout 으로 끝날 수 있다 —
    // 남긴 것은 모두 사라졌고, 재시도로 두 번째 실행이 없었는지만 본다.
    for pid in pids(&dir) {
        wait_until_gone(&pid);
    }
    assert!(launches(&dir) <= 1);
}

#[test]
fn missing_helper_and_empty_request() {
    let dir = TempDir::new("vd-missing");
    let mut manager = VirtualDisplayManager::new(config(&dir, None, FAST));
    assert_eq!(manager.create(&[]), Ok(Vec::new()));
    assert_eq!(
        manager.create(&sizes(&[(1, 1)])),
        Err(VirtualDisplayError::HelperNotFound)
    );
    let mut disabled = VirtualDisplayManager::new(ManagerConfig::disabled());
    assert_eq!(
        disabled.create(&sizes(&[(1, 1)])),
        Err(VirtualDisplayError::HelperNotFound)
    );
}

// MARK: - 크기 맞추기

fn display(id: u32, x: f64, width: f64, height: f64, vendor: u32) -> PhysicalDisplay {
    PhysicalDisplay {
        id,
        origin_x: x,
        width,
        height,
        vendor,
    }
}

#[test]
fn sizes_follow_physical_monitors_left_to_right_with_1080p_fallback() {
    let displays = [
        display(2, 1800.0, 2560.0, 1440.0, 0x10AC),
        display(1, 0.0, 1800.0, 1169.5, 0x0610),
        display(3, -1280.0, 0.5, 1024.0, 0x0610),
    ];
    assert_eq!(
        sizes_matching_physical_displays(4, &displays, &[]),
        sizes(&[(1920, 1080), (1800, 1169), (2560, 1440), (1920, 1080)])
    );
    assert_eq!(sizes_matching_physical_displays(0, &displays, &[]), []);
}

#[test]
fn own_virtual_displays_never_size_a_new_one() {
    let displays = [
        display(1, 0.0, 1800.0, 1169.0, 0x0610),
        display(7, 1800.0, 3000.0, 2000.0, 0x0610),
        // 매니저가 이미 잊은(정리 중인) 옛 가상 디스플레이 — EDID vendor 로 뺀다.
        display(8, 4800.0, 1024.0, 768.0, 0x2653),
    ];
    assert_eq!(
        sizes_matching_physical_displays(3, &displays, &[7]),
        sizes(&[(1800, 1169), (1920, 1080), (1920, 1080)])
    );
}

// MARK: - 컨트롤러

struct FixedDisplays(Vec<PhysicalDisplay>);

impl PhysicalDisplays for FixedDisplays {
    fn active_displays(&self) -> Vec<PhysicalDisplay> {
        self.0.clone()
    }
}

fn next_event(events: &std::sync::mpsc::Receiver<VirtualDisplayEvent>) -> VirtualDisplayEvent {
    events
        .recv_timeout(Duration::from_secs(10))
        .expect("controller event")
}

fn wait_for_lines(lines: &std::sync::Mutex<Vec<String>>, count: usize) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let current = lines.lock().unwrap().clone();
        if current.len() >= count {
            return current;
        }
        assert!(Instant::now() < deadline, "{current:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn controller_reconciles_requests_in_order_and_reports_on_stdout() {
    let dir = TempDir::new("vd-controller");
    let helper = fake_helper(
        &dir,
        "case \"$n\" in 1) write_state '11\\n12';; *) write_state '21';; esac\nexec sleep 30",
    );
    let (output, lines) = LogOutput::memory();
    let (controller, events) = VirtualDisplayController::start(
        config(&dir, Some(helper), FAST),
        Arc::new(FixedDisplays(vec![display(1, 0.0, 1512.0, 982.0, 0x0610)])),
        output,
    )
    .unwrap();
    let ids = controller.ids_provider();

    // 0 → 0: 바뀐 것이 없어도 지금 상태를 한 줄 알린다(Swift 시작 때의 `apply(count: 0)`).
    controller.apply(0);
    controller.apply(2);
    assert_eq!(
        next_event(&events),
        VirtualDisplayEvent::Changed(vec![11, 12])
    );
    assert_eq!(ids(), [11, 12]);
    controller.apply(2);
    controller.apply(1);
    assert_eq!(next_event(&events), VirtualDisplayEvent::Changed(vec![21]));
    controller.apply(0);
    assert_eq!(
        next_event(&events),
        VirtualDisplayEvent::Changed(Vec::new())
    );
    assert!(ids().is_empty());

    let lines = wait_for_lines(&lines, 5);
    assert_eq!(
        lines,
        [
            r#"{"event":"beamlink_virtual_displays_changed","count":"0","display_ids":""}"#,
            r#"{"event":"beamlink_virtual_displays_changed","count":"2","display_ids":"11,12"}"#,
            r#"{"event":"beamlink_virtual_displays_changed","count":"2","display_ids":"11,12"}"#,
            r#"{"event":"beamlink_virtual_displays_changed","count":"1","display_ids":"21"}"#,
            r#"{"event":"beamlink_virtual_displays_removed","count":"0"}"#,
        ]
    );
    // 첫 생성은 물리 모니터 크기 + 1080p, 두 번째는 1개.
    let arguments = recorded_arguments(&dir);
    assert_eq!(arguments[0][3], "1512x982,1920x1080");
    assert_eq!(arguments[1][3], "1512x982");
    for pid in pids(&dir) {
        wait_until_gone(&pid);
    }
    assert!(events.try_recv().is_err());
    controller.shutdown();
}

/// 폰 맞춤: 크기를 주면 그 크기로 만들고, 개수가 같아도 크기(회전)가 바뀌면 다시 만든다. 같은 크기면 그대로,
/// 크기 없이 오면 모니터 크기로 다시 만든다.
#[test]
fn controller_sizes_the_display_to_the_phone_and_rebuilds_on_rotation() {
    let dir = TempDir::new("vd-fit");
    let helper = fake_helper(
        &dir,
        "case \"$n\" in 1) write_state '31';; 2) write_state '32';; *) write_state '33';; esac\nexec sleep 30",
    );
    let (output, _lines) = LogOutput::memory();
    let (controller, events) = VirtualDisplayController::start(
        config(&dir, Some(helper), FAST),
        Arc::new(FixedDisplays(vec![display(1, 0.0, 1512.0, 982.0, 0x0610)])),
        output,
    )
    .unwrap();
    let portrait = Some(VirtualDisplaySize::new(1080, 2340));
    controller.apply_sized(1, portrait);
    assert_eq!(next_event(&events), VirtualDisplayEvent::Changed(vec![31]));
    // 같은 크기: 다시 만들지 않는다.
    controller.apply_sized(1, portrait);
    // 회전: 다시 만든다.
    controller.apply_sized(1, Some(VirtualDisplaySize::new(2340, 1080)));
    assert_eq!(next_event(&events), VirtualDisplayEvent::Changed(vec![32]));
    // 맞춤 끔(크기 없음): 모니터 크기로 다시.
    controller.apply(1);
    assert_eq!(next_event(&events), VirtualDisplayEvent::Changed(vec![33]));
    let arguments = recorded_arguments(&dir);
    assert_eq!(arguments.len(), 3);
    assert_eq!(arguments[0][3], "1080x2340");
    assert_eq!(arguments[1][3], "2340x1080");
    assert_eq!(arguments[2][3], "1512x982");
    controller.apply(0);
    assert_eq!(
        next_event(&events),
        VirtualDisplayEvent::Changed(Vec::new())
    );
    for pid in pids(&dir) {
        wait_until_gone(&pid);
    }
    controller.shutdown();
}

#[test]
fn controller_failure_goes_to_stdout_and_the_session() {
    let dir = TempDir::new("vd-controller-fail");
    let (output, lines) = LogOutput::memory();
    let (controller, events) = VirtualDisplayController::start(
        config(&dir, None, FAST),
        Arc::new(NoPhysicalDisplays),
        output,
    )
    .unwrap();
    controller.apply(3);
    assert_eq!(
        next_event(&events),
        VirtualDisplayEvent::Failed {
            requested: 3,
            message: "VirtualDisplayHelper executable not found".into()
        }
    );
    assert_eq!(
        wait_for_lines(&lines, 1),
        [
            r#"{"event":"beamlink_virtual_displays_failed","requested":"3","message":"VirtualDisplayHelper executable not found"}"#
        ]
    );
    controller.shutdown();
}

#[test]
fn controller_shutdown_terminates_the_helper() {
    let dir = TempDir::new("vd-controller-stop");
    let helper = fake_helper(&dir, "write_state '5'\nexec sleep 30");
    let (output, _lines) = LogOutput::memory();
    let (controller, events) = VirtualDisplayController::start(
        config(&dir, Some(helper), FAST),
        Arc::new(NoPhysicalDisplays),
        output,
    )
    .unwrap();
    controller.apply(1);
    assert_eq!(next_event(&events), VirtualDisplayEvent::Changed(vec![5]));
    let pid = pids(&dir)[0].clone();
    controller.shutdown();
    wait_until_gone(&pid);
}

// MARK: - 세션: 프라이버시 실패 통지

/// Swift `reportPrivacyUnavailable`(`main.swift:3021-3033`).
#[test]
fn privacy_failure_sends_a_non_fatal_error_and_logs() {
    let mut rig = Rig::open();
    rig.connect();
    rig.feed(common::hello());
    rig.recorder.take_sent();
    rig.session
        .report_privacy_unavailable(2, "VirtualDisplayHelper executable not found");
    let sent = rig.recorder.take_sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].message_type, T::Error);
    assert_eq!(sent[0].fatal, Some(false));
    assert_eq!(sent[0].code, None);
    assert_eq!(
        sent[0].message.as_deref(),
        Some(
            "화면 가리기를 켜지 못했습니다. Mac 화면이 그대로 보이는 상태입니다. (VirtualDisplayHelper executable not found)"
        )
    );
    let _ = SESSION;
    assert!(rig.events().iter().any(|event| matches!(
        event,
        HostEvent::Log { event: "beamlink_privacy_mode_unavailable", fields, .. }
            if fields == &[
                ("requested", "2".to_string()),
                ("message", "VirtualDisplayHelper executable not found".to_string()),
            ]
    )));
}
