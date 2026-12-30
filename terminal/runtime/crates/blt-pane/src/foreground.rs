// Derived from herdr v0.9.5 (2ecf19a) src/platform/mod.rs (ForegroundJob, ForegroundProcess), Apache-2.0.
// Modified by BeamLink: the process probe (herdr `detect::foreground_job`) is installed by the owner.
//
// The pane core asks for the pane shell's foreground job in one place: when a
// child changes the default colours (OSC 10/11) it records the job's process
// group, so the host theme can be restored once the shell is back in front
// (`PaneTerminal::maybe_restore_host_terminal_theme`). herdr's probe lives in
// its detect/platform modules; here the runtime installs one (e.g. from
// blt-detect). Without a probe the lookup returns None, which is exactly
// herdr's behaviour when a probe fails: no owner is tracked, nothing restores.
use std::sync::RwLock;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForegroundProcess {
    pub pid: u32,
    pub name: String,
    pub argv0: Option<String>,
    pub argv: Option<Vec<String>>,
    pub cmdline: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForegroundJob {
    pub process_group_id: u32,
    pub processes: Vec<ForegroundProcess>,
}

/// Foreground job of the terminal whose shell has this pid.
pub type ForegroundJobProbe = fn(shell_pid: u32) -> Option<ForegroundJob>;

static PROBE: RwLock<Option<ForegroundJobProbe>> = RwLock::new(None);

/// Install (or clear) the process-wide foreground job probe.
pub fn set_foreground_job_probe(probe: Option<ForegroundJobProbe>) {
    *PROBE.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = probe;
}

pub(crate) fn foreground_job(shell_pid: u32) -> Option<ForegroundJob> {
    let probe = *PROBE.read().unwrap_or_else(|poisoned| poisoned.into_inner());
    probe.and_then(|probe| probe(shell_pid))
}
