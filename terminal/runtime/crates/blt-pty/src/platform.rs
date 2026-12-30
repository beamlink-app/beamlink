// Derived from herdr v0.9.5 (2ecf19a) src/platform/macos.rs, src/platform/mod.rs and src/platform/unix_common.rs, Apache-2.0.
// Modified by BeamLink: only the macOS PTY/process pieces a pane needs; session lookup keys on the leader's session id.

use std::os::fd::RawFd;

mod input;
#[cfg(test)]
mod input_tests;
pub(crate) use input::PtyInputGuard;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    Hangup,
    Terminate,
    Kill,
}

/// Why a pane's child ended, before application persistence policy is applied.
///
/// BeamLink: herdr's `Handoff` variant (imported runtimes without a wait
/// handle) is gone with live handoff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildExitReason {
    Exited,
    Interrupted,
    WaitFailed,
}

pub(crate) fn classify_child_exit(status: &portable_pty::ExitStatus) -> ChildExitReason {
    if status.signal().is_some() {
        ChildExitReason::Interrupted
    } else {
        ChildExitReason::Exited
    }
}

pub(crate) fn normalize_cwd_for_launch(path: &std::path::Path) -> std::path::PathBuf {
    path.to_path_buf()
}

pub fn foreground_process_group_id_for_tty_fd(fd: RawFd) -> Option<u32> {
    let pgid = unsafe { libc::tcgetpgrp(fd) };
    (pgid > 0).then_some(pgid as u32)
}

/// Every process whose session id is `session_id`.
///
/// BeamLink: herdr's `session_processes(child_pid)` first resolved the session
/// with `getsid(child_pid)`. A pane child is a session leader (portable-pty
/// calls `setsid` before exec), so its pid is the session id. Matching on that
/// id keeps finding surviving members after the leader is reaped, and a
/// recycled pid no longer resolves to an unrelated process's session (only a
/// process that reuses the pid *and* becomes a session leader would match).
pub fn session_processes(session_id: u32) -> Vec<u32> {
    if session_id == 0 {
        return Vec::new();
    }

    all_pids()
        .into_iter()
        .filter(|pid| unsafe { libc::getsid(*pid as libc::pid_t) } == session_id as libc::pid_t)
        .collect()
}

fn all_pids() -> Vec<u32> {
    let initial_count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    let mut capacity = if initial_count > 0 {
        initial_count as usize + 128
    } else {
        4096
    };

    for _ in 0..8 {
        let mut pids = vec![0 as libc::pid_t; capacity];
        let count = unsafe {
            libc::proc_listallpids(
                pids.as_mut_ptr() as *mut libc::c_void,
                (pids.len() * std::mem::size_of::<libc::pid_t>()) as libc::c_int,
            )
        };
        if count <= 0 {
            return Vec::new();
        }

        let count = count as usize;
        if count < capacity {
            return collect_positive_pids(pids, count);
        }
        capacity = capacity.saturating_mul(2);
    }

    Vec::new()
}

fn collect_positive_pids(pids: Vec<libc::pid_t>, count: usize) -> Vec<u32> {
    pids.into_iter()
        .take(count)
        .filter(|pid| *pid > 0)
        .map(|pid| pid as u32)
        .collect()
}

pub fn signal_processes(pids: &[u32], signal: Signal) {
    let sig = match signal {
        Signal::Hangup => libc::SIGHUP,
        Signal::Terminate => libc::SIGTERM,
        Signal::Kill => libc::SIGKILL,
    };

    for &pid in pids {
        if pid == 0 {
            continue;
        }
        unsafe {
            libc::kill(pid as libc::c_int, sig);
        }
    }
}

pub fn process_exists(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let result = unsafe { libc::kill(pid as libc::c_int, 0) };
    if result == 0 {
        true
    } else {
        std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
}
