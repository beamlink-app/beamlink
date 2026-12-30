//! 실제 프로세스를 띄우는 분리 스폰 시험(Swift `TerminalRuntimeHostTests` 의
//! `testDetachedSpawnRunsInItsOwnProcessGroupAndLogsOutput`·`testDisclaimedChildIsResponsibleForItself`).
//!
//! 안전: `/bin/sh`·`/bin/sleep` 만 띄우고, 로그는 시험이 만든 임시 폴더에만 쓴다. 띄운 자식은
//! 실패해도 자기 pid 만 SIGKILL 로 거둔다.
#![allow(unsafe_code)]

mod common;

use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::time::{Duration, Instant};

use beamlink_host::macos::spawn::{SpawnPlan, exit_code_if_exited, spawn, wait_for_exit};
use common::TempDir;

/// 시험이 띄운 자식 하나. 거두지 못하고 끝나면 SIGKILL 로 정리한다.
struct Child {
    pid: libc::pid_t,
    reaped: bool,
}

impl Child {
    fn spawn(program: &str, arguments: &[&str], plan: &SpawnPlan) -> Self {
        let arguments: Vec<String> = arguments.iter().map(|value| value.to_string()).collect();
        let pid = spawn(Path::new(program), &arguments, plan).expect("spawn");
        Self { pid, reaped: false }
    }

    fn terminate(&mut self) -> i32 {
        // SAFETY: 이 시험이 띄운 자식 pid 에만 신호를 보낸다.
        unsafe { libc::kill(self.pid, libc::SIGTERM) };
        self.reaped = true;
        wait_for_exit(self.pid)
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        if !self.reaped {
            // SAFETY: 이 시험이 띄운 자식 pid 에만 신호를 보낸다.
            unsafe { libc::kill(self.pid, libc::SIGKILL) };
            wait_for_exit(self.pid);
        }
    }
}

#[test]
fn detached_spawn_runs_in_its_own_process_group_and_logs_output() {
    let dir = TempDir::new("spawn-detached");
    let log = dir.file("daemon.log");
    let plan = SpawnPlan::detached_daemon(log.clone(), true);
    let mut child = Child::spawn("/bin/sh", &["-c", "echo started; exec sleep 30"], &plan);

    // SAFETY: 살아 있는 자식 pid 를 묻는다.
    let group = unsafe { libc::getpgid(child.pid) };
    assert_eq!(
        group, child.pid,
        "detached child must lead its own process group"
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut text = String::new();
    while Instant::now() < deadline {
        text = std::fs::read_to_string(&log).unwrap_or_default();
        if text.contains("started") {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(text.contains("started"), "log: {text:?}");
    let mode = std::fs::metadata(&log).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    assert_eq!(exit_code_if_exited(child.pid), None, "still running");
    assert_eq!(child.terminate(), 128 + libc::SIGTERM);
}

/// 책임 분리한 자식은 스스로 책임 프로세스가 되고, 분리하지 않은 자식은 부모 책임으로 남는다.
/// 조회 심볼이 없는 macOS 면 Swift 처럼 건너뛴다. 시험 프로세스가 스스로 책임자인 환경(launchd 아래에서
/// 돈 셸 등, 2026-12-06 확인)에서는 분리하지 않은 자식도 스스로 책임자가 돼 둘째 비교가 뜻이 없다 — 그때는
/// 둘째 비교만 건너뛰고 알린다. 첫째(분리) 단정은 언제나 본다.
#[test]
fn disclaimed_child_is_responsible_for_itself() {
    type Responsible = unsafe extern "C" fn(libc::pid_t) -> libc::pid_t;
    // SAFETY: 이름은 NUL 로 끝나고, RTLD_DEFAULT 조회는 아무것도 적재하지 않는다.
    let symbol = unsafe {
        libc::dlsym(
            libc::RTLD_DEFAULT,
            c"responsibility_get_pid_responsible_for_pid".as_ptr(),
        )
    };
    if symbol.is_null() {
        eprintln!("SKIP responsibility query not exported on this macOS");
        return;
    }
    // SAFETY: libsystem 이 내보내는 `pid_t (pid_t)` 함수 주소다.
    let responsible = unsafe { std::mem::transmute::<*mut libc::c_void, Responsible>(symbol) };
    let dir = TempDir::new("spawn-disclaim");
    let disclaimed = Child::spawn(
        "/bin/sleep",
        &["30"],
        &SpawnPlan::detached_daemon(dir.file("disclaimed.log"), true),
    );
    let plain = Child::spawn(
        "/bin/sleep",
        &["30"],
        &SpawnPlan::detached_daemon(dir.file("plain.log"), false),
    );
    // SAFETY: 살아 있는 pid 들을 묻는다.
    let (of_disclaimed, of_plain, of_self) = unsafe {
        (
            responsible(disclaimed.pid),
            responsible(plain.pid),
            responsible(libc::getpid()),
        )
    };
    let me = std::process::id() as libc::pid_t;
    let pids = format!(
        "self {me} (responsible {of_self}), disclaimed {} (responsible {of_disclaimed}), plain {} (responsible {of_plain})",
        disclaimed.pid, plain.pid
    );
    assert_eq!(of_disclaimed, disclaimed.pid, "{pids}");
    if of_self == me {
        eprintln!(
            "SKIP plain-child comparison: this test process is responsible for itself ({pids})"
        );
        return;
    }
    assert_eq!(of_plain, of_self, "{pids}");
}
