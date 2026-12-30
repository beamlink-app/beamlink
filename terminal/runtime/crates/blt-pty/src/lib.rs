//! BeamLink terminal PTY layer. See docs/terminal-workspace/ENGINE.md.
//!
//! Derived from herdr v0.9.5 (Apache-2.0): the PTY spawn (portable-pty), the
//! poll-driven I/O actor, and the pane process environment rules. macOS only.
//!
//! - [`spawn_pane`] starts a shell on a new PTY with the pane environment
//!   ([`PaneSpawnConfig`]) and returns a [`PtyHandle`].
//! - Output is delivered to the `on_read` callback on the actor thread; the
//!   bytes it returns (terminal query responses) are written to the PTY in
//!   byte order, ahead of user input queued after that read.
//! - The child's exit is reported once to the `on_exit` callback.

mod actor;
mod backend;
mod fd;
mod pane;
mod pane_env;
mod platform;
mod shell;

pub use actor::InputError;
pub use pane::{
    adopt_pane, set_fd_inheritable, spawn_pane, ExitInfo, PaneSpawnConfig, PtyHandle, ENTER,
    MIN_PANE_COLS, MIN_PANE_ROWS,
};
pub use pane_env::{XdgRestore, PANE_TERM, PANE_TERM_PROGRAM};
pub use platform::ChildExitReason;
pub use shell::ShellMode;

#[cfg(test)]
pub(crate) mod test_support {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    /// A fresh directory under the system temp dir, removed on drop.
    pub(crate) struct TempDir(PathBuf);

    impl TempDir {
        pub(crate) fn new(label: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0);
            let path = std::env::temp_dir().join(format!(
                "blt-pty-{label}-{}-{nanos}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).expect("create test temp dir");
            // Resolve /var -> /private/var so paths match what children report.
            Self(path.canonicalize().unwrap_or(path))
        }

        pub(crate) fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}
