//! Parent-process lifecycle binding for the BeamLink terminal runtime.
//!
//! 변경 전 정책 - Herdr upstream은 사용자 login 세션에 종속된 detached
//! daemon으로 살아남도록 설계되어, 부모 프로세스 종료와 무관하다.
//! 변경 후 정책 - BeamLink runtime은 `--parent-pid <pid>`로 지정된 Swift
//! Host 프로세스가 종료되면 즉시 exit한다. PTY child 프로세스도 함께
//! 정리한다(process group kill).
//! 변경 이유 - 제품 요구사항: "Mac Host alive -> terminal alive / Mac Host
//! dead -> terminal runtime ends". Runtime이 orphan daemon으로 남으면
//! socket/PTY가 외부에 지속 노출된다.
//! 영향 범위 - beamlink runtime 프로세스 전체 수명주기. macOS에서는
//! kqueue EVFILT_PROC/NOTE_EXIT(use), 그 외 유닉스는 prctl/signal
//! fallback 대신 polling을 사용한다.
//!
//! 현재: watchdog은 `--parent-pid`를 받은 자식 모드(테스트·개발 override)에서만
//! 켜진다. 프로덕션 소켓 모드 daemon은 BeamLink.app host가 분리 실행하고
//! `--parent-pid` 없이 떠서 앱·CLI 종료를 넘어 살아남는다(Swift TerminalAgent 참고).

use std::time::Duration;

#[cfg(target_os = "macos")]
fn watch_with_kqueue(parent_pid: u32) -> ! {
    use std::ffi::c_void;

    // kqueue/EVFILT_PROC/NOTE_EXIT: the kernel signals parent death with no
    // polling and no race (if the parent is already gone, kevent returns the
    // event immediately or registration fails with ESRCH).
    unsafe {
        let kq = libc::kqueue();
        if kq < 0 {
            eprintln!("beamlink-runtime: kqueue() failed, falling back to polling");
            poll_parent(parent_pid);
        }
        let mut change = libc::kevent {
            ident: usize::try_from(parent_pid).unwrap_or(usize::MAX),
            filter: libc::EVFILT_PROC,
            flags: libc::EV_ADD | libc::EV_ENABLE | libc::EV_ONESHOT,
            fflags: libc::NOTE_EXIT,
            data: 0,
            udata: std::ptr::null_mut::<c_void>(),
        };
        let rc = libc::kevent(
            kq,
            &mut change,
            1,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
        );
        if rc < 0 {
            // ESRCH: parent already exited. Treat as "parent died now".
            eprintln!(
                "beamlink-runtime: cannot register parent exit watch (errno {}), exiting",
                std::io::Error::last_os_error().raw_os_error().unwrap_or(-1)
            );
            crate::beamlink::shutdown_and_exit();
        }
        let mut event = libc::kevent {
            ident: 0,
            filter: 0,
            flags: 0,
            fflags: 0,
            data: 0,
            udata: std::ptr::null_mut::<c_void>(),
        };
        loop {
            let rc = libc::kevent(kq, std::ptr::null(), 0, &mut event, 1, std::ptr::null());
            if rc > 0 && (event.fflags & libc::NOTE_EXIT) != 0 {
                eprintln!("beamlink-runtime: parent pid {parent_pid} exited; shutting down");
                crate::beamlink::shutdown_and_exit();
            }
            if rc < 0 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                eprintln!("beamlink-runtime: kevent loop failed: {err}; shutting down");
                crate::beamlink::shutdown_and_exit();
            }
        }
    }
}

/// Fallback used on non-macOS unix and when kqueue registration fails.
fn poll_parent(parent_pid: u32) -> ! {
    loop {
        let alive = unsafe { libc::kill(parent_pid as libc::pid_t, 0) } == 0;
        if !alive {
            eprintln!("beamlink-runtime: parent pid {parent_pid} is gone; shutting down");
            crate::beamlink::shutdown_and_exit();
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Spawns a detached watchdog thread that exits the process when `parent_pid`
/// dies. If the parent is *already* dead at call time, exits immediately.
pub fn spawn_watchdog(parent_pid: u32) {
    if parent_pid == 0 {
        return;
    }
    #[cfg(target_os = "macos")]
    std::thread::spawn(move || watch_with_kqueue(parent_pid));
    #[cfg(not(target_os = "macos"))]
    std::thread::spawn(move || poll_parent(parent_pid));
}
