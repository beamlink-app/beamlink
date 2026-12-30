// Derived from herdr v0.9.5 (2ecf19a) src/pane.rs (PaneRuntime::spawn_with_initial_history, spawn_command_builder child watcher, PaneRuntimeIo, Drop, shutdown_pane_processes and the shutdown liveness tests), Apache-2.0.
// Modified by BeamLink: PTY-only pane (no emulator, detection or tokio); the child is waited on a std thread that calls an exit callback; the actor starts before the waiter so a failed spawn never reports an exit.

use std::io;
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};
use std::time::Duration;

use bytes::Bytes;
use tracing::{debug, error, info, warn};

use crate::actor::{InputError, PtyIoActor, PtyIoActorConfig, PtyIoActorHandle, PtyReadResult};
use crate::pane_env::{apply_pane_launch_env, apply_pane_terminal_env, XdgRestore};
use crate::platform::{self, ChildExitReason};
use crate::shell::{pane_shell_command_builder, PaneShellConfig, ShellMode};

/// Smallest terminal grid a pane is resized to (herdr MIN_PANE_ROWS/COLS).
/// herdr clamped in `PaneRuntime::resize`, next to the emulator resize, so the
/// emulator and the PTY always agree; [`PtyHandle::resize`] does not clamp.
pub const MIN_PANE_ROWS: u16 = 2;
pub const MIN_PANE_COLS: u16 = 4;

/// Enter as a terminal sends it; the usual `enter` for [`PtyHandle::submit_text`].
pub const ENTER: &[u8] = b"\r";

/// How to start a pane's shell.
#[derive(Debug, Clone)]
pub struct PaneSpawnConfig {
    /// Only used in logs and the actor's thread name.
    pub pane_id: u32,
    /// Start directory. portable-pty falls back to HOME when it is not a directory.
    pub cwd: PathBuf,
    pub cols: u16,
    pub rows: u16,
    /// TERM_PROGRAM_VERSION advertised to the pane.
    pub program_version: String,
    /// Extra variables, applied after the removal lists (so they can opt back in).
    pub extra_env: Vec<(String, String)>,
    /// The user's XDG layout to hand back to the pane, see [`XdgRestore`].
    pub xdg_restore: Option<XdgRestore>,
    /// Shell program. Empty: $SHELL of this process, then /bin/sh.
    pub shell: String,
    /// `Auto` starts a login shell on macOS (argv[0] = "-<name>").
    pub shell_mode: ShellMode,
    /// `None` (production) inherits this process's environment. `Some` replaces
    /// it before the pane rules are applied (tests).
    pub base_env: Option<Vec<(String, String)>>,
}

impl PaneSpawnConfig {
    pub fn new(
        cwd: impl Into<PathBuf>,
        cols: u16,
        rows: u16,
        program_version: impl Into<String>,
    ) -> Self {
        Self {
            pane_id: 0,
            cwd: cwd.into(),
            cols,
            rows,
            program_version: program_version.into(),
            extra_env: Vec::new(),
            xdg_restore: None,
            shell: String::new(),
            shell_mode: ShellMode::Auto,
            base_env: None,
        }
    }
}

/// How the pane's child ended. Delivered once to the `on_exit` callback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExitInfo {
    pub pid: Option<u32>,
    pub reason: ChildExitReason,
    /// Exit code (portable-pty reports 1 for a signal death). `None` when wait failed.
    pub exit_code: Option<u32>,
    /// Signal description (strsignal), when the child was killed by a signal.
    pub signal: Option<String>,
}

/// Spawn a pane shell on a new PTY.
///
/// `on_read` runs on the PTY actor thread for every read (up to 8 KiB). The
/// bytes it returns are terminal responses (DA, DSR, colour reports...): they
/// go into the same write queue as user input, and the actor holds its
/// response-order lock while the callback runs and its result is queued, so
/// responses keep PTY byte order and precede input queued after the read.
///
/// `on_exit` runs once on a dedicated thread when the child exits, including
/// after [`PtyHandle::terminate`] or drop. It can run before the actor has
/// read the child's last output.
pub fn spawn_pane(
    cfg: PaneSpawnConfig,
    mut on_read: impl FnMut(&[u8]) -> Vec<u8> + Send + 'static,
    on_exit: impl FnOnce(ExitInfo) + Send + 'static,
) -> io::Result<PtyHandle> {
    let pane_id = cfg.pane_id;
    let mut cmd = pane_shell_command_builder(PaneShellConfig::new(&cfg.shell, cfg.shell_mode))?;
    if let Some(base_env) = &cfg.base_env {
        // Login mode put the resolved shell in SHELL; keep it across the reset.
        let login_shell = cmd
            .is_default_prog()
            .then(|| cmd.get_env("SHELL").map(std::ffi::OsStr::to_os_string))
            .flatten();
        cmd.env_clear();
        for (key, value) in base_env {
            cmd.env(key, value);
        }
        if let Some(shell) = login_shell {
            cmd.env("SHELL", shell);
        }
    }
    cmd.cwd(platform::normalize_cwd_for_launch(&cfg.cwd));
    apply_pane_terminal_env(&mut cmd, &cfg.program_version);
    apply_pane_launch_env(&mut cmd, &cfg.extra_env, cfg.xdg_restore.as_ref());

    debug!(
        pane = pane_id,
        rows = cfg.rows,
        cols = cfg.cols,
        "pane spawn started"
    );
    let spawned = crate::backend::spawn_with_portable_pty(cfg.rows, cfg.cols, cmd)
        .inspect_err(|err| error!(pane = pane_id, err = %err, "failed to spawn shell"))?;
    let mut child = spawned.child;
    let child_pid = child.process_id();
    if let Some(pid) = child_pid {
        info!(pane = pane_id, pid, "pane spawned");
    }
    // BeamLink: a second CLOEXEC master fd kept for a runtime upgrade (see `adopt_pane`).
    let handoff_fd = handoff_duplicate(&spawned.master_fd);

    let io = match PtyIoActor::spawn(PtyIoActorConfig {
        pane_id,
        master_fd: spawned.master_fd,
        on_read: Box::new(move |bytes: &[u8]| {
            let responses = on_read(bytes);
            PtyReadResult {
                terminal_responses: if responses.is_empty() {
                    Vec::new()
                } else {
                    vec![Bytes::from(responses)]
                },
            }
        }),
    }) {
        Ok(io) => io,
        Err(err) => {
            error!(pane = pane_id, err = %err, "failed to start PTY actor");
            let _ = child.kill();
            let _ = child.wait();
            return Err(err);
        }
    };

    // --- Child watcher (herdr: spawn_blocking child.wait() -> PaneDied) ---
    let child_wait_completed = Arc::new(AtomicBool::new(false));
    let (child_tx, child_rx) = mpsc::channel::<Box<dyn portable_pty::Child + Send + Sync>>();
    let waiter = {
        let child_wait_completed = child_wait_completed.clone();
        std::thread::Builder::new()
            .name(format!("blt-pty-wait-{pane_id}"))
            .spawn(move || {
                let Ok(mut child) = child_rx.recv() else {
                    return;
                };
                let info = match child.wait() {
                    Ok(status) => {
                        info!(pane = pane_id, status = %format!("{status:?}"), "pane exited");
                        ExitInfo {
                            pid: child_pid,
                            reason: platform::classify_child_exit(&status),
                            exit_code: Some(status.exit_code()),
                            signal: status.signal().map(str::to_owned),
                        }
                    }
                    Err(err) => {
                        warn!(pane = pane_id, err = %err, "pane wait failed");
                        ExitInfo {
                            pid: child_pid,
                            reason: ChildExitReason::WaitFailed,
                            exit_code: None,
                            signal: None,
                        }
                    }
                };
                child_wait_completed.store(true, Ordering::Release);
                on_exit(info);
            })
    };
    if let Err(err) = waiter {
        error!(pane = pane_id, err = %err, "failed to start pane waiter");
        io.shutdown();
        let _ = child.kill();
        let _ = child.wait();
        return Err(err);
    }
    // The waiter owns the child from here; it only starts waiting once the
    // handle exists, so every failure above leaves no exit report behind.
    let _ = child_tx.send(child);

    Ok(PtyHandle {
        pane_id,
        io,
        child_pid,
        child_wait_completed,
        terminated: AtomicBool::new(false),
        handoff_fd,
    })
}

/*
 * BeamLink: runtime upgrade without ending the panes
 *
 * Before: a pane only existed as something this process spawned; replacing the runtime binary meant
 *   ending every child (restore then started fresh shells).
 * After: the runtime can `exec` its new binary in place (same pid, so its children stay its children).
 *   Each pane keeps a second master fd (`handoff_fd`, CLOEXEC except during the exec) that the new
 *   process adopts here: a new PTY actor on that fd and a waiter that reaps the child by pid.
 * Why: owner 2026-12-16 — updates must keep the running programs.
 * Scope: panes adopted after an upgrade. Spawned panes only gain the extra fd.
 */
/// Take over a pane whose child and PTY master were inherited across `exec` (runtime upgrade).
/// `master_fd` is the inherited master; `child_pid` is still this process's child.
pub fn adopt_pane(
    pane_id: u32,
    master_fd: std::os::fd::OwnedFd,
    child_pid: u32,
    mut on_read: impl FnMut(&[u8]) -> Vec<u8> + Send + 'static,
    on_exit: impl FnOnce(ExitInfo) + Send + 'static,
) -> io::Result<PtyHandle> {
    use std::os::fd::AsRawFd;
    crate::fd::set_cloexec(master_fd.as_raw_fd())?;
    let handoff_fd = handoff_duplicate(&master_fd);
    let io = PtyIoActor::spawn(PtyIoActorConfig {
        pane_id,
        master_fd,
        on_read: Box::new(move |bytes: &[u8]| {
            let responses = on_read(bytes);
            PtyReadResult {
                terminal_responses: if responses.is_empty() {
                    Vec::new()
                } else {
                    vec![Bytes::from(responses)]
                },
            }
        }),
    })?;
    let child_wait_completed = Arc::new(AtomicBool::new(false));
    let waiter = {
        let child_wait_completed = child_wait_completed.clone();
        std::thread::Builder::new()
            .name(format!("blt-pty-wait-{pane_id}"))
            .spawn(move || {
                let info = match wait_for_pid(child_pid) {
                    Ok(status) => {
                        info!(pane = pane_id, status = %format!("{status:?}"), "adopted pane exited");
                        ExitInfo {
                            pid: Some(child_pid),
                            reason: platform::classify_child_exit(&status),
                            exit_code: Some(status.exit_code()),
                            signal: status.signal().map(str::to_owned),
                        }
                    }
                    Err(err) => {
                        warn!(pane = pane_id, err = %err, "adopted pane wait failed");
                        ExitInfo {
                            pid: Some(child_pid),
                            reason: ChildExitReason::WaitFailed,
                            exit_code: None,
                            signal: None,
                        }
                    }
                };
                child_wait_completed.store(true, Ordering::Release);
                on_exit(info);
            })
    };
    if let Err(err) = waiter {
        io.shutdown();
        return Err(err);
    }
    info!(pane = pane_id, pid = child_pid, "pane adopted");
    Ok(PtyHandle {
        pane_id,
        io,
        child_pid: Some(child_pid),
        child_wait_completed,
        terminated: AtomicBool::new(false),
        handoff_fd,
    })
}

/// A CLOEXEC duplicate of the master, kept for a later upgrade (`None` if dup failed — that pane
/// then cannot be handed over and is restored like after a restart).
fn handoff_duplicate(master: &std::os::fd::OwnedFd) -> Option<std::os::fd::OwnedFd> {
    use std::os::fd::{AsRawFd, FromRawFd};
    crate::fd::duplicate_cloexec_fd(master.as_raw_fd())
        .ok()
        .map(|fd| unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) })
}

/// `waitpid` for one child, as a portable-pty exit status (signal = strsignal text).
fn wait_for_pid(pid: u32) -> io::Result<portable_pty::ExitStatus> {
    let mut status: libc::c_int = 0;
    loop {
        let r = unsafe { libc::waitpid(pid as libc::pid_t, &mut status, 0) };
        if r == pid as libc::pid_t {
            break;
        }
        let err = io::Error::last_os_error();
        if r < 0 && err.kind() != io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
    if libc::WIFSIGNALED(status) {
        let name = unsafe { std::ffi::CStr::from_ptr(libc::strsignal(libc::WTERMSIG(status))) };
        return Ok(portable_pty::ExitStatus::with_signal(&name.to_string_lossy()));
    }
    Ok(portable_pty::ExitStatus::with_exit_code(
        libc::WEXITSTATUS(status) as u32,
    ))
}

/// Let `fd` survive (`inheritable`) or close on the next `exec`.
pub fn set_fd_inheritable(fd: std::os::fd::RawFd, inheritable: bool) -> io::Result<()> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    let flags = if inheritable {
        flags & !libc::FD_CLOEXEC
    } else {
        flags | libc::FD_CLOEXEC
    };
    if unsafe { libc::fcntl(fd, libc::F_SETFD, flags) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// A running pane: its PTY actor and child process. Dropping it terminates
/// the child's session like [`PtyHandle::terminate`].
pub struct PtyHandle {
    pane_id: u32,
    io: PtyIoActorHandle,
    child_pid: Option<u32>,
    child_wait_completed: Arc<AtomicBool>,
    terminated: AtomicBool,
    /// BeamLink: master duplicate for a runtime upgrade ([`adopt_pane`]).
    handoff_fd: Option<std::os::fd::OwnedFd>,
}

impl PtyHandle {
    /// Queue user input (keys, paste). Never blocks; `Full` means the 1024-write
    /// queue is backed up, `Closed` that the PTY is gone.
    pub fn try_write_user_input(&self, bytes: Bytes) -> Result<(), InputError> {
        self.io.try_write_user_input(bytes)
    }

    /// Preflight for one submission: rejects a line longer than the canonical
    /// line buffer (macOS MAX_CANON) while the PTY is in canonical mode,
    /// because the kernel would silently drop the excess.
    pub fn validate_input(&self, bytes: &[u8]) -> io::Result<()> {
        self.io.validate_input_submission(bytes)
    }

    /// Type `text`, wait `delay` after it was written, then send `enter`
    /// (usually [`ENTER`]). Later user input waits behind the whole submission;
    /// terminal responses do not. The receiver reports when Enter was written.
    pub fn submit_text(
        &self,
        text: Bytes,
        enter: Bytes,
        delay: Duration,
    ) -> io::Result<mpsc::Receiver<io::Result<()>>> {
        self.io.queue_user_input_submission(text, enter, delay)
    }

    /// Queue a terminal response produced outside `on_read` (e.g. a colour
    /// scheme report). `response` runs under the response-order lock.
    pub fn write_terminal_response(&self, response: impl FnOnce() -> Option<Bytes>) {
        self.io.write_terminal_response(response)
    }

    /// Resize the PTY (TIOCSWINSZ). Latest wins if several arrive before the
    /// actor runs.
    pub fn resize(&self, cols: u16, rows: u16) {
        self.resize_with_responses(cols, rows, 0, 0, Vec::new());
    }

    /// Resize with cell pixel sizes, then queue `terminal_responses` (e.g. an
    /// in-band size report) after the resize is applied.
    pub fn resize_with_responses(
        &self,
        cols: u16,
        rows: u16,
        cell_width_px: u32,
        cell_height_px: u32,
        terminal_responses: Vec<Bytes>,
    ) {
        self.io.resize(
            rows,
            cols,
            cell_width_px,
            cell_height_px,
            terminal_responses,
        );
    }

    pub fn child_pid(&self) -> Option<u32> {
        self.child_pid
    }

    /// The master duplicate a runtime upgrade passes on (`None` once the child is gone or the
    /// duplicate could not be made). Still CLOEXEC; see [`set_fd_inheritable`].
    pub fn handoff_fd(&self) -> Option<std::os::fd::RawFd> {
        use std::os::fd::AsRawFd;
        if self.has_exited() || self.terminated.load(Ordering::Acquire) {
            return None;
        }
        self.handoff_fd.as_ref().map(AsRawFd::as_raw_fd)
    }

    /// Foreground process group of the PTY (tcgetpgrp on the master), `None`
    /// once the PTY is closed.
    pub fn foreground_process_group_id(&self) -> Option<u32> {
        self.io.foreground_process_group_id()
    }

    /// The child has exited and been reaped.
    pub fn has_exited(&self) -> bool {
        self.child_wait_completed.load(Ordering::Acquire)
    }

    /// Close the PTY and end the child's session: SIGHUP, then SIGTERM, then
    /// SIGKILL to every session member, 250 ms apart. Blocks until they are
    /// gone or the last grace ran out (at most ~750 ms). Idempotent.
    pub fn terminate(&self) {
        if self.terminated.swap(true, Ordering::AcqRel) {
            return;
        }
        self.io.shutdown();
        shutdown_pane_processes(
            self.pane_id,
            self.child_pid.unwrap_or(0),
            Some(&self.child_wait_completed),
        );
    }
}

impl Drop for PtyHandle {
    fn drop(&mut self) {
        // The PTY actor shuts down before the process/session policy runs.
        self.terminate();
    }
}

fn process_alive_for_shutdown(
    pid: u32,
    child_pid: u32,
    child_wait_completed: bool,
    process_exists: impl FnOnce(u32) -> bool,
) -> bool {
    if pid == child_pid && child_wait_completed {
        return false;
    }
    process_exists(pid)
}

fn wait_for_processes_to_exit(
    pids: &[u32],
    child_pid: u32,
    child_wait_completed: Option<&AtomicBool>,
    timeout: Duration,
) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let child_wait_completed =
            child_wait_completed.is_some_and(|flag| flag.load(Ordering::Acquire));
        if pids.iter().all(|pid| {
            !process_alive_for_shutdown(
                *pid,
                child_pid,
                child_wait_completed,
                platform::process_exists,
            )
        }) {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn shutdown_pane_processes(
    pane_id: u32,
    child_pid: u32,
    child_wait_completed: Option<&AtomicBool>,
) {
    if child_pid == 0 {
        return;
    }

    // The child is a session leader, so its pid is the session id.
    let mut pids = platform::session_processes(child_pid);
    // BeamLink: herdr always fell back to the child pid. Once the child is
    // reaped that pid may belong to an unrelated process, so only fall back
    // while it is still ours.
    if pids.is_empty() && !child_wait_completed.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        pids.push(child_pid);
    }
    if pids.is_empty() {
        return;
    }
    pids.sort_unstable();
    pids.dedup();

    for (signal, grace) in [
        (platform::Signal::Hangup, Duration::from_millis(250)),
        (platform::Signal::Terminate, Duration::from_millis(250)),
        (platform::Signal::Kill, Duration::from_millis(250)),
    ] {
        platform::signal_processes(&pids, signal);
        if wait_for_processes_to_exit(&pids, child_pid, child_wait_completed, grace) {
            info!(
                pane = pane_id,
                pid = child_pid,
                ?signal,
                "pane session terminated"
            );
            return;
        }
    }

    warn!(
        pane = pane_id,
        pid = child_pid,
        pids = ?pids,
        "pane session still alive after forced shutdown"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::time::Instant;

    use crate::test_support::TempDir;

    #[test]
    fn pty_handle_can_be_shared_across_threads() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<PtyHandle>();
    }

    #[test]
    fn shutdown_liveness_treats_reaped_direct_child_as_gone() {
        assert!(!process_alive_for_shutdown(42, 42, true, |_| true));
    }

    #[test]
    fn shutdown_liveness_keeps_unreaped_direct_child_alive() {
        assert!(process_alive_for_shutdown(42, 42, false, |_| true));
    }

    #[test]
    fn shutdown_liveness_keeps_other_session_processes_alive() {
        assert!(process_alive_for_shutdown(43, 42, true, |_| true));
    }

    #[test]
    fn shutdown_liveness_treats_missing_process_as_gone() {
        assert!(!process_alive_for_shutdown(43, 42, false, |_| false));
    }

    const WAIT: Duration = Duration::from_secs(10);

    /// A /bin/sh pane with an explicit environment and a temp HOME, so the
    /// user's shell startup files never run.
    struct TestPane {
        handle: Option<PtyHandle>,
        output: Arc<Mutex<Vec<u8>>>,
        exit_rx: mpsc::Receiver<ExitInfo>,
        home: TempDir,
    }

    fn test_config(home: &TempDir) -> PaneSpawnConfig {
        let mut cfg = PaneSpawnConfig::new(home.path(), 80, 24, "9.9.9-test");
        cfg.shell = "/bin/sh".into();
        cfg.shell_mode = ShellMode::NonLogin;
        cfg.base_env = Some(vec![
            ("HOME".into(), home.path().display().to_string()),
            ("PATH".into(), "/usr/bin:/bin:/usr/sbin:/sbin".into()),
            ("PS1".into(), "$ ".into()),
            ("BASH_SILENCE_DEPRECATION_WARNING".into(), "1".into()),
        ]);
        cfg
    }

    fn spawn_test_pane_with(
        home: TempDir,
        cfg: PaneSpawnConfig,
        on_read: impl FnMut(&[u8]) -> Vec<u8> + Send + 'static,
    ) -> TestPane {
        let (exit_tx, exit_rx) = mpsc::channel();
        let handle = spawn_pane(cfg, on_read, move |info| {
            let _ = exit_tx.send(info);
        })
        .expect("spawn pane");
        TestPane {
            handle: Some(handle),
            output: Arc::new(Mutex::new(Vec::new())),
            exit_rx,
            home,
        }
    }

    fn spawn_test_pane(configure: impl FnOnce(&mut PaneSpawnConfig)) -> TestPane {
        let home = TempDir::new("pane");
        let mut cfg = test_config(&home);
        configure(&mut cfg);
        let output = Arc::new(Mutex::new(Vec::new()));
        let sink = output.clone();
        let mut pane = spawn_test_pane_with(home, cfg, move |bytes| {
            sink.lock().unwrap().extend_from_slice(bytes);
            Vec::new()
        });
        pane.output = output;
        pane
    }

    impl TestPane {
        fn handle(&self) -> &PtyHandle {
            self.handle.as_ref().expect("pane handle")
        }

        fn write(&self, text: &str) {
            self.handle()
                .try_write_user_input(Bytes::copy_from_slice(text.as_bytes()))
                .expect("input queued");
        }

        fn output(&self) -> String {
            String::from_utf8_lossy(&self.output.lock().unwrap()).into_owned()
        }

        fn wait_for(&self, needle: &str) -> String {
            let deadline = Instant::now() + WAIT;
            loop {
                let output = self.output();
                if output.contains(needle) {
                    return output;
                }
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for {needle:?}; output so far: {output:?}"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        fn wait_exit(&self) -> ExitInfo {
            self.exit_rx
                .recv_timeout(WAIT)
                .expect("exit callback fires")
        }
    }

    #[test]
    fn shell_output_reaches_on_read() {
        let pane = spawn_test_pane(|_| {});
        pane.write("echo hi\n");
        // The command echo is "echo hi\r\n"; the output is its own line.
        pane.wait_for("\r\nhi\r\n");
    }

    #[test]
    fn resize_is_reflected_by_stty_size() {
        let pane = spawn_test_pane(|_| {});
        pane.write("stty size\n");
        pane.wait_for("\r\n24 80\r\n");
        pane.handle().resize(100, 30);
        pane.handle().resize(132, 43);
        pane.write("stty size\n");
        pane.wait_for("\r\n43 132\r\n");
    }

    #[test]
    fn terminal_responses_precede_input_queued_during_the_read() {
        // The shell prints a query, then reads two lines. on_read answers the
        // query and, before returning, lets the test queue user input. The
        // response must still reach the PTY first.
        let home = TempDir::new("pane-order");
        let cfg = test_config(&home);
        let output = Arc::new(Mutex::new(Vec::new()));
        let sink = output.clone();
        let (queried_tx, queried_rx) = mpsc::channel::<()>();
        let (queued_tx, queued_rx) = mpsc::channel::<()>();
        let mut answered = false;
        let mut pane = spawn_test_pane_with(home, cfg, move |bytes| {
            let mut seen = sink.lock().unwrap();
            seen.extend_from_slice(bytes);
            if answered || !String::from_utf8_lossy(&seen).contains("QY@") {
                return Vec::new();
            }
            answered = true;
            drop(seen);
            queried_tx.send(()).unwrap();
            queued_rx.recv_timeout(WAIT).unwrap();
            b"first\n".to_vec()
        });
        pane.output = output;

        pane.write("printf 'Q''Y@'; read a; read b; echo \"got=$a,$b.\"\n");
        queried_rx
            .recv_timeout(WAIT)
            .expect("query reached on_read");
        pane.write("second\n");
        queued_tx.send(()).unwrap();
        pane.wait_for("got=first,second.");
    }

    #[test]
    fn exit_callback_reports_the_status() {
        let pane = spawn_test_pane(|_| {});
        let pid = pane.handle().child_pid().expect("child pid");
        pane.write("exit 7\n");
        let info = pane.wait_exit();
        assert_eq!(
            info,
            ExitInfo {
                pid: Some(pid),
                reason: ChildExitReason::Exited,
                exit_code: Some(7),
                signal: None,
            }
        );
        assert!(pane.handle().has_exited());
        // The actor sees the hang-up and closes the input queue.
        let deadline = Instant::now() + WAIT;
        while !matches!(
            pane.handle().try_write_user_input(Bytes::new()),
            Err(InputError::Closed(_))
        ) {
            assert!(
                Instant::now() < deadline,
                "input queue stays open after exit"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn submit_text_types_the_command_then_enter() {
        let pane = spawn_test_pane(|_| {});
        let completion = pane
            .handle()
            .submit_text(
                Bytes::from_static(b"echo sub''mitted"),
                Bytes::from_static(ENTER),
                Duration::from_millis(50),
            )
            .expect("submission queued");
        completion
            .recv_timeout(WAIT)
            .expect("submission reported")
            .expect("submission written");
        pane.wait_for("\r\nsubmitted\r\n");
    }

    #[test]
    fn login_mode_uses_the_dash_argv0_convention() {
        let pane = spawn_test_pane(|cfg| cfg.shell_mode = ShellMode::Login);
        pane.write("echo \"argv0=$0 shell=$SHELL\"\n");
        pane.wait_for("argv0=-sh shell=/bin/sh");
    }

    #[test]
    fn foreground_process_group_follows_the_foreground_job() {
        let pane = spawn_test_pane(|_| {});
        let pid = pane.handle().child_pid().expect("child pid");
        pane.write("echo rea''dy\n");
        pane.wait_for("\r\nready\r\n");
        assert_eq!(pane.handle().foreground_process_group_id(), Some(pid));
        pane.write("sleep 30\n");
        let deadline = Instant::now() + WAIT;
        loop {
            match pane.handle().foreground_process_group_id() {
                Some(group) if group != pid => break,
                _ => {
                    assert!(
                        Instant::now() < deadline,
                        "sleep never became the foreground job"
                    );
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
    }

    #[test]
    fn terminate_ends_the_whole_session() {
        let mut pane = spawn_test_pane(|_| {});
        // Interactive bash would history-expand the `!` in `$!.`.
        pane.write("set +H\n");
        pane.write("sleep 300 & echo \"bg=$!.\"\n");
        let output = pane.wait_for(".\r\n");
        // The command line can be echoed more than once; take the expanded line.
        let background: u32 = output
            .split("bg=")
            .skip(1)
            .find_map(|rest| rest.split_once('.').and_then(|(pid, _)| pid.parse().ok()))
            .unwrap_or_else(|| panic!("background pid in {output:?}"));
        assert!(platform::process_exists(background));

        let handle = pane.handle.take().unwrap();
        let started = Instant::now();
        handle.terminate();
        assert!(started.elapsed() < Duration::from_secs(2));
        pane.wait_exit();
        let deadline = Instant::now() + WAIT;
        while platform::process_exists(background) {
            assert!(
                Instant::now() < deadline,
                "background job survived terminate"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(matches!(
            handle.try_write_user_input(Bytes::from_static(b"late")),
            Err(InputError::Closed(_))
        ));
        handle.terminate();
    }

    #[test]
    fn drop_terminates_the_child() {
        let mut pane = spawn_test_pane(|_| {});
        let pid = pane.handle().child_pid().expect("child pid");
        drop(pane.handle.take());
        let info = pane.wait_exit();
        assert_eq!(info.pid, Some(pid));
        assert!(!platform::process_exists(pid));
    }

    #[test]
    fn spawned_pane_env_follows_the_pane_rules() {
        let user_home = TempDir::new("pane-user-home");
        let user_home_path = user_home.path().display().to_string();
        let xdg = XdgRestore::capture_from(|var| match var {
            "HOME" => Some(user_home_path.clone().into()),
            "XDG_DATA_HOME" => Some("/custom/data".into()),
            _ => None,
        });
        let pane = spawn_test_pane(|cfg| {
            let base = cfg.base_env.as_mut().unwrap();
            for (key, value) in [
                ("TERM", "xterm-ghostty"),
                ("COLORTERM", "falsecolor"),
                ("TERM_PROGRAM", "iTerm.app"),
                ("ITERM_SESSION_ID", "outer"),
                ("LC_TERMINAL", "iTerm2"),
                ("TMUX", "/tmp/tmux,1,0"),
                ("ZELLIJ", "0"),
                ("CLAUDECODE", "1"),
                ("CLAUDE_CODE_SESSION_ID", "outer"),
                ("HERDR_ENV", "1"),
                ("HERDR_PANE_ID", "w1:p1"),
                ("XDG_CONFIG_HOME", "/isolated"),
                ("XDG_DATA_HOME", "/isolated"),
            ] {
                base.push((key.into(), value.into()));
            }
            cfg.extra_env = vec![("BEAMLINK_TEST_EXTRA".into(), "yes".into())];
            cfg.xdg_restore = xdg;
        });
        pane.write("env > env.txt; echo do''ne\n");
        pane.wait_for("\r\ndone\r\n");
        let env: HashMap<String, String> =
            std::fs::read_to_string(pane.home.path().join("env.txt"))
                .expect("env dump")
                .lines()
                .filter_map(|line| line.split_once('='))
                .map(|(key, value)| (key.to_owned(), value.to_owned()))
                .collect();

        let get = |key: &str| env.get(key).map(String::as_str);
        assert_eq!(get("TERM"), Some("xterm-256color"));
        assert_eq!(get("COLORTERM"), Some("truecolor"));
        assert_eq!(get("TERM_PROGRAM"), Some("BeamLink"));
        assert_eq!(get("TERM_PROGRAM_VERSION"), Some("9.9.9-test"));
        assert_eq!(get("fish_handle_reflow"), Some("0"));
        assert_eq!(get("BEAMLINK_TEST_EXTRA"), Some("yes"));
        for key in [
            "ITERM_SESSION_ID",
            "LC_TERMINAL",
            "TMUX",
            "ZELLIJ",
            "CLAUDECODE",
            "CLAUDE_CODE_SESSION_ID",
        ] {
            assert_eq!(get(key), None, "{key} leaked into the pane");
        }
        let herdr: Vec<_> = env.keys().filter(|key| key.starts_with("HERDR")).collect();
        assert!(
            herdr.is_empty(),
            "herdr variables reached the pane: {herdr:?}"
        );
        let user_home = user_home.path().display().to_string();
        assert_eq!(
            get("XDG_CONFIG_HOME"),
            Some(format!("{user_home}/.config").as_str())
        );
        assert_eq!(get("XDG_DATA_HOME"), Some("/custom/data"));
        assert_eq!(
            get("XDG_STATE_HOME"),
            Some(format!("{user_home}/.local/state").as_str())
        );
        assert_eq!(
            get("XDG_CACHE_HOME"),
            Some(format!("{user_home}/.cache").as_str())
        );
    }

    /// A runtime upgrade adopts a live child and its master: input still reaches it, output comes
    /// back through the new actor, and its exit is reported by the pid waiter.
    #[test]
    fn an_adopted_pane_keeps_talking_to_the_same_child() {
        let mut cmd = portable_pty::CommandBuilder::new("/bin/cat");
        cmd.env_clear();
        let spawned = crate::backend::spawn_with_portable_pty(24, 80, cmd).expect("spawn cat");
        let pid = spawned.child.process_id().expect("cat pid");
        // The old process's Child object is gone after exec; only the pid is left.
        std::mem::forget(spawned.child);

        let output = Arc::new(Mutex::new(Vec::new()));
        let sink = output.clone();
        let (exit_tx, exit_rx) = mpsc::channel();
        let handle = adopt_pane(
            7,
            spawned.master_fd,
            pid,
            move |bytes| {
                sink.lock().unwrap().extend_from_slice(bytes);
                Vec::new()
            },
            move |info| {
                let _ = exit_tx.send(info);
            },
        )
        .expect("adopt pane");
        assert_eq!(handle.child_pid(), Some(pid));
        let handoff = handle.handoff_fd().expect("handoff duplicate");
        assert_ne!(
            unsafe { libc::fcntl(handoff, libc::F_GETFD) } & libc::FD_CLOEXEC,
            0,
            "the handoff duplicate stays CLOEXEC until an upgrade"
        );

        handle
            .try_write_user_input(Bytes::from_static(b"adopted-ping\n"))
            .expect("input queued");
        let deadline = Instant::now() + WAIT;
        while !String::from_utf8_lossy(&output.lock().unwrap()).contains("adopted-ping") {
            assert!(Instant::now() < deadline, "no echo from the adopted child");
            std::thread::sleep(Duration::from_millis(20));
        }

        handle.terminate();
        let info = exit_rx.recv_timeout(WAIT).expect("exit reported");
        assert_eq!(info.pid, Some(pid));
        assert!(handle.has_exited());
        assert_eq!(handle.handoff_fd(), None, "nothing to hand over once the child is gone");
    }
}
