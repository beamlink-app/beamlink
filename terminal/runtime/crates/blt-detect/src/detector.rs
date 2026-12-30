// Derived from herdr v0.9.5 (2ecf19a) src/pane.rs, Apache-2.0.
// Modified by BeamLink: the pane.rs detection loop and its probe/action
// helpers as a synchronous AgentDetector - no tokio, no app events; the
// process probes sit behind the ProcessProbe trait and the terminal accessors
// behind ScreenSource. Lifecycle-hook authority, self-reported agents, the
// codex prompt observation and the host-theme restore side effect are not
// ported.

use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tracing::info;

use crate::agent_detection::{
    decide_detection_screen_read, decide_screen_detection_publish, detection_update_for_publish_with_osc,
    DetectionPublishDecision, DetectionScreenReadDecision, DetectionScreenReadInput,
    DetectionTextCache, PendingIdleConfirmation, ScreenDetectionPublishInput,
    AGENT_PENDING_IDLE_RECHECK, AGENT_STARTUP_GRACE_WINDOW,
};
use crate::background_agent::{AgentJobStatus, AgentJobTracker};
use crate::detect::{
    agent_label, identify_agent_in_job, identify_agent_process_in_job, Agent, AgentState,
};
use crate::platform;

const RELEASE_REACQUIRE_SUPPRESSION: Duration = Duration::from_secs(1);
const AGENT_MISS_CONFIRMATION_ATTEMPTS: u8 = 6;
const PROCESS_RECHECK_IDENTIFIED: Duration = Duration::from_secs(5);
const PROCESS_RECHECK_MISSING_FOREGROUND_GROUP: Duration = Duration::from_secs(30);
const PROCESS_ACQUISITION_WINDOW: Duration = Duration::from_secs(8);
const PROCESS_ACQUISITION_FAST_WINDOW: Duration = Duration::from_millis(1500);
const PROCESS_ACQUISITION_FAST_RECHECK: Duration = Duration::from_millis(500);
const PROCESS_ACQUISITION_SLOW_RECHECK: Duration = Duration::from_secs(2);
const PROCESS_ACQUISITION_IDLE_RESET: Duration = Duration::from_secs(2);

const TICK_UNIDENTIFIED: Duration = Duration::from_millis(500);
const TICK_IDENTIFIED: Duration = Duration::from_millis(300);
const TICK_PENDING_RELEASE: Duration = Duration::from_millis(50);

/// herdr `PendingAgentRelease`: after the runtime releases an agent, its
/// re-acquisition stays suppressed for a short window so the release sticks.
#[derive(Debug, Clone, Copy)]
struct PendingAgentRelease {
    agent: Agent,
    until: Instant,
}

fn active_pending_release(
    pending_release: &mut Option<PendingAgentRelease>,
    now: Instant,
) -> Option<Agent> {
    match *pending_release {
        Some(pending) if now < pending.until => Some(pending.agent),
        Some(_) => {
            *pending_release = None;
            None
        }
        None => None,
    }
}

/// One published detection result (herdr `AppEvent::StateChanged`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DetectionUpdate {
    pub agent: Option<Agent>,
    pub state: AgentState,
    pub visible_blocker: bool,
    pub visible_working: bool,
    pub process_exited: bool,
}

/// The terminal state the detector reads (herdr `PaneTerminal` accessors).
pub trait ScreenSource: Send {
    /// Bottom-rows detection text plus herdr `detection_text_for_cache`'s
    /// reusable flag: the read was consistent, so an unchanged content
    /// sequence may keep reusing it.
    fn detection_text(&mut self) -> (String, bool);
    /// OSC 0/2 title retained for agent detection, sanitized; empty if none.
    fn osc_title(&mut self) -> String;
    /// OSC 9 progress payload retained for agent detection; empty if none.
    fn osc_progress(&mut self) -> String;
    /// Write-bracketed content revision; parity is meaningful (odd means a
    /// write is in progress). Feeds the detection text cache.
    fn content_seq_handle(&self) -> Arc<AtomicU64>;
    /// Content sequence; a read can be skipped when Idle and unchanged.
    fn content_seq(&self) -> u64 {
        self.content_seq_handle().load(std::sync::atomic::Ordering::Acquire)
    }
    /// Agent detection epoch (herdr `detection_content_seq`), bumped on every
    /// raw nonempty PTY read; drives the idle scan skip.
    fn detection_content_seq(&self) -> u64;
    /// Clear the OSC evidence (agent change, except first acquisition). Also
    /// expires the reported state.
    fn clear_agent_osc_state(&mut self);
    /// What the pane program reported with the BeamLink status signal and
    /// that has not expired (`clear`, prompt mark, agent change). None when
    /// nothing reported.
    fn reported_status(&mut self) -> Option<ReportedStatus> {
        None
    }
    /// Expire the reported state alone (agent backgrounded or exited).
    fn clear_reported_state(&mut self) {}
}

/// One unexpired BeamLink status report: the state and the agent it named
/// (`agent=`, when BeamLink knows the name).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReportedStatus {
    pub state: AgentState,
    pub agent: Option<Agent>,
}

/// A reported state stands in for the screen reading with the matching
/// visible signal, so the publish rules (pending idle confirmation, stable
/// refresh) treat it like a clear screen.
fn reported_detection(state: AgentState) -> crate::detect::AgentDetection {
    crate::detect::AgentDetection {
        state,
        skip_state_update: false,
        visible_idle: state == AgentState::Idle,
        visible_blocker: state == AgentState::Blocked,
        visible_working: state == AgentState::Working,
    }
}

/// The process facts the detector needs (herdr `crate::platform` and
/// `crate::detect` probe functions). Tests fake it.
pub trait ProcessProbe: Send {
    /// Foreground process group of the pane shell's terminal
    /// (herdr `foreground_process_group_id(child_pid)`).
    fn foreground_pgid(&mut self, shell_pid: u32) -> Option<u32>;
    /// Full foreground terminal job of the pane shell (herdr
    /// `foreground_job(child_pid)`).
    fn job(&mut self, shell_pid: u32) -> Option<platform::ForegroundJob>;
    /// The foreground process group leader as a one-process job (herdr
    /// `foreground_group_leader_job(process_group_id)`).
    fn leader_job(&mut self, process_group_id: u32) -> Option<platform::ForegroundJob>;
    /// Start token that tells a process apart from a later pid reuse.
    fn start_token(&mut self, pid: u32) -> Option<u64>;
    /// Process group of that exact process while it is alive on the pane
    /// shell's terminal; a stopped or backgrounded job still counts.
    fn live_process_group(
        &mut self,
        shell_pid: u32,
        pid: u32,
        start_token: u64,
    ) -> Option<u32>;
}

/// The real macOS probes.
pub struct PlatformProcessProbe;

impl ProcessProbe for PlatformProcessProbe {
    fn foreground_pgid(&mut self, shell_pid: u32) -> Option<u32> {
        platform::foreground_process_group_id(shell_pid)
    }

    fn job(&mut self, shell_pid: u32) -> Option<platform::ForegroundJob> {
        platform::foreground_job(shell_pid)
    }

    fn leader_job(&mut self, process_group_id: u32) -> Option<platform::ForegroundJob> {
        platform::foreground_group_leader_job(process_group_id)
    }

    fn start_token(&mut self, pid: u32) -> Option<u64> {
        platform::process_start_token(pid)
    }

    fn live_process_group(
        &mut self,
        shell_pid: u32,
        pid: u32,
        start_token: u64,
    ) -> Option<u32> {
        platform::live_pane_process_group(shell_pid, pid, start_token)
    }
}

/// Process facts used to tell a backgrounded agent from an exited one
/// (herdr `AgentProcessLiveness`).
trait AgentProcessLiveness {
    fn start_token(&mut self, pid: u32) -> Option<u64>;
    fn live_process_group(&mut self, shell_pid: u32, pid: u32, start_token: u64) -> Option<u32>;
}

/// Adapts the detector's probe to the liveness interface the observation
/// helpers take (herdr passed its `PlatformAgentProcesses`).
struct ProbeLiveness<'a>(&'a mut dyn ProcessProbe);

impl AgentProcessLiveness for ProbeLiveness<'_> {
    fn start_token(&mut self, pid: u32) -> Option<u64> {
        self.0.start_token(pid)
    }

    fn live_process_group(
        &mut self,
        shell_pid: u32,
        pid: u32,
        start_token: u64,
    ) -> Option<u32> {
        self.0.live_process_group(shell_pid, pid, start_token)
    }
}

#[derive(Debug, Clone, Copy)]
struct AgentDetectionPresence {
    current_agent: Option<Agent>,
    consecutive_misses: u8,
}

impl AgentDetectionPresence {
    fn from_agent(current_agent: Option<Agent>) -> Self {
        Self {
            current_agent,
            consecutive_misses: 0,
        }
    }

    fn current_agent(&self) -> Option<Agent> {
        self.current_agent
    }

    fn clear_current_agent(&mut self) -> bool {
        if self.current_agent.is_none() {
            self.consecutive_misses = 0;
            return false;
        }
        self.current_agent = None;
        self.consecutive_misses = 0;
        true
    }

    fn observe_process_probe(&mut self, identified_agent: Option<Agent>) -> bool {
        match identified_agent {
            Some(agent) => {
                self.consecutive_misses = 0;
                if Some(agent) == self.current_agent {
                    return false;
                }
                self.current_agent = Some(agent);
                true
            }
            None => {
                if self.current_agent.is_none() {
                    self.consecutive_misses = 0;
                    return false;
                }
                self.consecutive_misses = self.consecutive_misses.saturating_add(1);
                if self.consecutive_misses < AGENT_MISS_CONFIRMATION_ATTEMPTS {
                    return false;
                }
                self.current_agent = None;
                self.consecutive_misses = 0;
                true
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ForegroundShellAgentAction {
    ObserveProbe,
    HoldBackgroundAgent,
    ReportProcessExit,
    ReportReplacementProcess,
    ClearAgent,
}

fn foreground_shell_agent_action(
    previous_agent: Option<Agent>,
    new_agent: Option<Agent>,
    foreground_is_pane_shell: bool,
    process_exit_reported: bool,
    agent_job: AgentJobStatus,
) -> ForegroundShellAgentAction {
    let Some(previous_agent) = previous_agent else {
        return ForegroundShellAgentAction::ObserveProbe;
    };
    if process_exit_reported {
        return if new_agent == Some(previous_agent) {
            ForegroundShellAgentAction::ReportReplacementProcess
        } else if new_agent.is_none() {
            ForegroundShellAgentAction::ClearAgent
        } else {
            ForegroundShellAgentAction::ObserveProbe
        };
    }
    if agent_job == AgentJobStatus::ReplacedInFront {
        // The held agent's identity must not pass to the new process.
        return ForegroundShellAgentAction::ReportProcessExit;
    }
    if new_agent.is_some() {
        return ForegroundShellAgentAction::ObserveProbe;
    }
    match agent_job {
        AgentJobStatus::Background => return ForegroundShellAgentAction::HoldBackgroundAgent,
        AgentJobStatus::ExitedInBackground => return ForegroundShellAgentAction::ReportProcessExit,
        AgentJobStatus::Unknown | AgentJobStatus::ReplacedInFront => {}
    }

    if foreground_is_pane_shell {
        // Do not clear identity immediately. First publish an idle process-exit
        // transition for the previous agent so notifications and wait-agent callers
        // observe completion before the pane becomes unknown.
        return ForegroundShellAgentAction::ReportProcessExit;
    }

    ForegroundShellAgentAction::ObserveProbe
}

/// Drops retained OSC evidence when changing away from an identified agent.
/// First acquisition keeps bytes that the newly identified process may have
/// emitted before the process probe recognized it.
fn clear_osc_evidence_for_agent_transition(
    screen: &mut dyn ScreenSource,
    previous_agent: Option<Agent>,
) {
    if previous_agent.is_some() {
        screen.clear_agent_osc_state();
    }
}

fn apply_foreground_shell_agent_action(
    agent_presence: &mut AgentDetectionPresence,
    action: ForegroundShellAgentAction,
    previous_agent: Option<Agent>,
    new_agent: Option<Agent>,
    pending_foreground_shell_clear: &mut bool,
    foreground_shell_exit_reported: &mut bool,
) -> bool {
    match action {
        ForegroundShellAgentAction::ReportReplacementProcess => {
            *pending_foreground_shell_clear = false;
            *foreground_shell_exit_reported = false;
            agent_presence.observe_process_probe(previous_agent);
            // A replacement is always reported as a change: the loop must
            // clear OSC evidence and restart the startup grace for the new
            // process even when the agent kind did not change.
            true
        }
        ForegroundShellAgentAction::HoldBackgroundAgent => {
            *pending_foreground_shell_clear = false;
            *foreground_shell_exit_reported = false;
            agent_presence.observe_process_probe(previous_agent)
        }
        ForegroundShellAgentAction::ReportProcessExit => {
            *pending_foreground_shell_clear = true;
            false
        }
        ForegroundShellAgentAction::ClearAgent => {
            *pending_foreground_shell_clear = false;
            *foreground_shell_exit_reported = false;
            agent_presence.clear_current_agent()
        }
        ForegroundShellAgentAction::ObserveProbe => {
            *pending_foreground_shell_clear = false;
            *foreground_shell_exit_reported = false;
            agent_presence.observe_process_probe(new_agent)
        }
    }
}

/// One foreground probe result, after a suppressed agent has been filtered out.
#[derive(Debug, Clone, Copy)]
struct ForegroundAgentObservation {
    shell_pid: u32,
    agent: Option<Agent>,
    agent_pid: Option<u32>,
    process_group_id: Option<u32>,
    foreground_is_pane_shell: bool,
}

/// Applies one foreground probe to the pane's agent presence. Returns the
/// chosen action and whether the current agent changed.
fn observe_foreground_agent(
    agent_presence: &mut AgentDetectionPresence,
    agent_job: &mut AgentJobTracker,
    pending_foreground_shell_clear: &mut bool,
    foreground_shell_exit_reported: &mut bool,
    observation: ForegroundAgentObservation,
    processes: &mut dyn AgentProcessLiveness,
) -> (ForegroundShellAgentAction, bool) {
    let previous_agent = agent_presence.current_agent();
    let same_agent_in_front = previous_agent.is_some()
        && observation.agent == previous_agent
        && !*foreground_shell_exit_reported;
    let agent_job_status = if same_agent_in_front
        && agent_job.replaced_in_front(observation.agent_pid, |pid| processes.start_token(pid))
    {
        AgentJobStatus::ReplacedInFront
    } else {
        agent_job.status(
            previous_agent.is_some()
                && observation.agent.is_none()
                && !*foreground_shell_exit_reported,
            observation.shell_pid,
            observation.process_group_id,
            |shell_pid, pid, start_token| {
                processes.live_process_group(shell_pid, pid, start_token)
            },
        )
    };
    let action = foreground_shell_agent_action(
        previous_agent,
        observation.agent,
        observation.foreground_is_pane_shell,
        *foreground_shell_exit_reported,
        agent_job_status,
    );
    let changed = apply_foreground_shell_agent_action(
        agent_presence,
        action,
        previous_agent,
        observation.agent,
        pending_foreground_shell_clear,
        foreground_shell_exit_reported,
    );
    let was_in_background = agent_job.in_background();
    agent_job.observe(
        agent_job_status,
        agent_presence.current_agent(),
        observation.agent,
        observation.agent_pid,
        |pid| processes.start_token(pid),
    );
    if was_in_background != agent_job.in_background() {
        info!(
            agent = ?agent_presence.current_agent(),
            in_background = agent_job.in_background(),
            "agent job foreground changed"
        );
    }
    (action, changed)
}

/// Lifecycle-hook authority normally skips steady-state probes, but a held
/// agent is invisible to its hooks once killed, so it keeps the probe cadence.
/// BeamLink never activates hook authority, so the flag stays false.
fn should_check_foreground_process(
    lifecycle_authority_active: bool,
    agent_held_in_background: bool,
    input: ProcessProbeInput,
) -> bool {
    (agent_held_in_background
        || !should_skip_process_probe_for_lifecycle_authority(
            lifecycle_authority_active,
            input,
        ))
        && should_probe_foreground_job(input)
}

#[derive(Debug, Clone, Copy)]
struct ProcessProbeInput {
    current_agent: Option<Agent>,
    suppressed_agent: Option<Agent>,
    foreground_pgid: Option<u32>,
    last_foreground_pgid: Option<u32>,
    has_process_probe: bool,
    acquisition_age: Option<Duration>,
    pending_foreground_shell_clear: bool,
    pending_restore_probe: bool,
    elapsed_since_process_check: Duration,
}

fn foreground_group_changed(
    foreground_pgid: Option<u32>,
    last_foreground_pgid: Option<u32>,
) -> bool {
    foreground_pgid != last_foreground_pgid
        && (foreground_pgid.is_some() || last_foreground_pgid.is_some())
}

// Only kernel-observed foreground groups drive change detection. Remembering an
// inferred group would look like a change on every tick while the kernel stays silent.
fn process_group_for_change_tracking(
    observed_foreground_pgid: Option<u32>,
    probed_process_group_id: Option<u32>,
) -> Option<u32> {
    observed_foreground_pgid?;
    probed_process_group_id.or(observed_foreground_pgid)
}

fn should_skip_process_probe_for_lifecycle_authority(
    full_lifecycle_authority_active: bool,
    input: ProcessProbeInput,
) -> bool {
    full_lifecycle_authority_active
        && input.foreground_pgid.is_some()
        && !input.pending_foreground_shell_clear
        && input.suppressed_agent.is_none()
        && input.has_process_probe
        && !foreground_group_changed(input.foreground_pgid, input.last_foreground_pgid)
}

#[cfg(test)]
fn should_observe_foreground_process_group(
    lifecycle_authority: bool,
    content_changed: bool,
    elapsed: Duration,
    input: ProcessProbeInput,
) -> bool {
    !input.has_process_probe
        || input.current_agent.is_none()
        || input.suppressed_agent.is_some()
        || input.pending_foreground_shell_clear
        || input.pending_restore_probe
        || content_changed
        || (lifecycle_authority && elapsed >= PROCESS_RECHECK_IDENTIFIED)
        || (!lifecycle_authority && input.elapsed_since_process_check >= PROCESS_RECHECK_IDENTIFIED)
}

fn should_probe_foreground_job(input: ProcessProbeInput) -> bool {
    if input.pending_foreground_shell_clear || input.pending_restore_probe {
        return true;
    }

    let foreground_group_changed =
        foreground_group_changed(input.foreground_pgid, input.last_foreground_pgid);

    if input.suppressed_agent.is_some() {
        return !input.has_process_probe || foreground_group_changed;
    }

    if let Some(acquisition_age) = input.acquisition_age {
        let acquisition_interval = if acquisition_age <= PROCESS_ACQUISITION_FAST_WINDOW {
            PROCESS_ACQUISITION_FAST_RECHECK
        } else {
            PROCESS_ACQUISITION_SLOW_RECHECK
        };
        if acquisition_age <= PROCESS_ACQUISITION_WINDOW
            && input.elapsed_since_process_check >= acquisition_interval
        {
            return true;
        }
    }

    if input.current_agent.is_none() {
        return !input.has_process_probe
            || foreground_group_changed
            || (input.foreground_pgid.is_none()
                && input.elapsed_since_process_check >= PROCESS_RECHECK_MISSING_FOREGROUND_GROUP);
    }

    foreground_group_changed || input.elapsed_since_process_check >= PROCESS_RECHECK_IDENTIFIED
}

fn sync_content_change_acquisition(
    current_agent: Option<Agent>,
    suppressed_agent: Option<Agent>,
    process_group_changed: bool,
    content_changed: bool,
    now: Instant,
    acquisition_started_at: &mut Option<Instant>,
    last_content_change_at: &mut Option<Instant>,
) {
    if current_agent.is_some() || suppressed_agent.is_some() || process_group_changed {
        return;
    }

    if content_changed {
        let should_start = acquisition_started_at.is_none_or(|started| {
            now.duration_since(started) > PROCESS_ACQUISITION_WINDOW
                && last_content_change_at.is_none_or(|last_change| {
                    now.duration_since(last_change) >= PROCESS_ACQUISITION_IDLE_RESET
                })
        });
        if should_start {
            *acquisition_started_at = Some(now);
        }
        *last_content_change_at = Some(now);
        return;
    }

    let Some(acquisition_started) = *acquisition_started_at else {
        return;
    };
    let Some(last_content_change) = *last_content_change_at else {
        return;
    };

    if now.duration_since(acquisition_started) > PROCESS_ACQUISITION_WINDOW
        && now.duration_since(last_content_change) >= PROCESS_ACQUISITION_IDLE_RESET
    {
        *acquisition_started_at = None;
        *last_content_change_at = None;
    }
}

#[derive(Debug, Clone)]
struct ProcessProbeResult {
    process_group_id: Option<u32>,
    foreground_is_pane_shell: bool,
    agent: Option<Agent>,
    /// The process that identified as `agent`, which need not lead its job.
    agent_pid: Option<u32>,
    process_name: Option<String>,
}

fn agent_hint_for_foreground_job_members(
    job: &platform::ForegroundJob,
    read_hint: impl Fn(u32) -> Option<Agent>,
) -> Option<(Agent, u32)> {
    read_hint(job.process_group_id)
        .map(|agent| (agent, job.process_group_id))
        .or_else(|| agent_hint_for_non_leader_foreground_job_members(job, read_hint))
}

fn agent_hint_for_non_leader_foreground_job_members(
    job: &platform::ForegroundJob,
    read_hint: impl Fn(u32) -> Option<Agent>,
) -> Option<(Agent, u32)> {
    job.processes
        .iter()
        .filter(|process| process.pid != job.process_group_id)
        .find_map(|process| read_hint(process.pid).map(|agent| (agent, process.pid)))
}

fn identify_process_group_leader_in_job(
    job: &platform::ForegroundJob,
) -> Option<(Agent, String)> {
    let leader = job
        .processes
        .iter()
        .find(|process| process.pid == job.process_group_id)?;
    let leader_job = platform::ForegroundJob {
        process_group_id: job.process_group_id,
        processes: vec![leader.clone()],
    };
    identify_agent_in_job(&leader_job)
}

fn process_probe_result(
    job: &platform::ForegroundJob,
    pid: u32,
    (agent, process_name, agent_pid): (Agent, String, u32),
) -> ProcessProbeResult {
    ProcessProbeResult {
        process_group_id: Some(job.process_group_id),
        foreground_is_pane_shell: job.processes.iter().any(|process| process.pid == pid),
        agent: Some(agent),
        agent_pid: Some(agent_pid),
        process_name: Some(process_name),
    }
}

fn hinted_process_probe_result(
    job: &platform::ForegroundJob,
    pid: u32,
    (agent, agent_pid): (Agent, u32),
) -> ProcessProbeResult {
    process_probe_result(
        job,
        pid,
        (agent, agent_label(agent).to_string(), agent_pid),
    )
}

fn probe_foreground_process_from_jobs(
    pid: u32,
    foreground_pgid: Option<u32>,
    leader_job: Option<platform::ForegroundJob>,
    foreground_job: impl FnOnce() -> Option<platform::ForegroundJob>,
    read_hint: impl Fn(u32) -> Option<Agent> + Copy,
) -> ProcessProbeResult {
    if let Some(job) = leader_job.as_ref() {
        if let Some(hinted) = agent_hint_for_foreground_job_members(job, read_hint) {
            return hinted_process_probe_result(job, pid, hinted);
        }
        if let Some(identified) = identify_agent_process_in_job(job) {
            return process_probe_result(job, pid, identified);
        }
    }

    let foreground_job = foreground_job();
    if let Some(job) = foreground_job.as_ref() {
        if let Some(agent) = read_hint(job.process_group_id) {
            return hinted_process_probe_result(job, pid, (agent, job.process_group_id));
        }
        if let Some((agent, process_name)) = identify_process_group_leader_in_job(job) {
            return process_probe_result(job, pid, (agent, process_name, job.process_group_id));
        }
        if let Some(hinted) = agent_hint_for_non_leader_foreground_job_members(job, read_hint) {
            return hinted_process_probe_result(job, pid, hinted);
        }
        if let Some(identified) = identify_agent_process_in_job(job) {
            return process_probe_result(job, pid, identified);
        }
        return ProcessProbeResult {
            process_group_id: Some(job.process_group_id),
            foreground_is_pane_shell: job.processes.iter().any(|process| process.pid == pid),
            agent: None,
            agent_pid: None,
            process_name: None,
        };
    }

    ProcessProbeResult {
        process_group_id: foreground_pgid,
        foreground_is_pane_shell: false,
        agent: None,
        agent_pid: None,
        process_name: None,
    }
}

fn probe_foreground_process(
    pid: u32,
    foreground_pgid: Option<u32>,
    probe: &mut dyn ProcessProbe,
) -> ProcessProbeResult {
    let leader_job = foreground_pgid.and_then(|process_group_id| probe.leader_job(process_group_id));
    probe_foreground_process_from_jobs(
        pid,
        foreground_pgid,
        leader_job,
        || probe.job(pid),
        // BeamLink: herdr fed the HERDR_AGENT environment hint here; BeamLink
        // drops the env hint, so there is no hint source.
        |_| None,
    )
}

/// Drives agent detection for one pane: the herdr pane detection loop as a
/// synchronous state machine. The runtime sleeps for `next_delay`, calls
/// `tick` and forwards every `DetectionUpdate`.
pub struct AgentDetector {
    shell_pid: u32,
    probe: Box<dyn ProcessProbe>,
    agent_presence: AgentDetectionPresence,
    agent_job: AgentJobTracker,
    state: AgentState,
    last_visible_idle: bool,
    last_visible_blocker: bool,
    last_visible_working: bool,
    last_visible_signal_refresh: Option<Instant>,
    last_process_check: Instant,
    last_foreground_pgid: Option<u32>,
    has_process_probe: bool,
    acquisition_started_at: Option<Instant>,
    last_content_change_at: Option<Instant>,
    pending_foreground_shell_clear: bool,
    foreground_shell_exit_reported: bool,
    pending_release: Option<PendingAgentRelease>,
    release_was_active: bool,
    pending_restore_probe: bool,
    last_detection_text: DetectionTextCache,
    last_screen_scan_detection_content_seq: Option<u64>,
    agent_startup_grace_until: Option<Instant>,
    pending_idle: PendingIdleConfirmation,
    /// The agent a status report named while no local probe identified one
    /// (an ssh tab). Cleared when the report expires or the local foreground
    /// changes.
    reported_agent: Option<Agent>,
}

impl AgentDetector {
    /// `shell_pid` is the pane's interactive shell pid (the caller applies any
    /// wrapper correction first). `restored` starts the detector the way
    /// herdr restored panes: state Idle with a pending restore probe.
    pub fn new(shell_pid: u32, restored: bool) -> Self {
        Self::with_probe(shell_pid, restored, Box::new(PlatformProcessProbe))
    }

    pub fn with_probe(
        shell_pid: u32,
        restored: bool,
        probe: Box<dyn ProcessProbe>,
    ) -> Self {
        Self {
            shell_pid,
            probe,
            agent_presence: AgentDetectionPresence::from_agent(None),
            agent_job: AgentJobTracker::default(),
            state: AgentState::Idle,
            last_visible_idle: restored,
            last_visible_blocker: false,
            last_visible_working: false,
            last_visible_signal_refresh: None,
            last_process_check: Instant::now(),
            last_foreground_pgid: None,
            has_process_probe: false,
            acquisition_started_at: None,
            last_content_change_at: None,
            pending_foreground_shell_clear: false,
            foreground_shell_exit_reported: false,
            pending_release: None,
            release_was_active: false,
            pending_restore_probe: restored,
            last_detection_text: DetectionTextCache::default(),
            last_screen_scan_detection_content_seq: None,
            agent_startup_grace_until: None,
            pending_idle: PendingIdleConfirmation::default(),
            reported_agent: None,
        }
    }

    /// How long the runtime should wait before the next `tick` (herdr's loop
    /// tick selection; pending release 50 ms, pending idle 100 ms,
    /// unidentified 500 ms, identified 300 ms).
    pub fn next_delay(&self) -> Duration {
        if self
            .pending_release
            .is_some_and(|pending| Instant::now() < pending.until)
        {
            TICK_PENDING_RELEASE
        } else if self.pending_idle.active() {
            AGENT_PENDING_IDLE_RECHECK
        } else if self.agent_presence.current_agent().is_none() {
            TICK_UNIDENTIFIED
        } else {
            TICK_IDENTIFIED
        }
    }

    /// The currently identified agent (a local probe first, else the agent a
    /// status report named) and published state.
    pub fn current(&self) -> (Option<Agent>, AgentState) {
        (
            self.agent_presence.current_agent().or(self.reported_agent),
            self.state,
        )
    }

    /// herdr `PendingAgentRelease`: suppress re-acquisition of `agent` for a
    /// short window after the runtime released it.
    pub fn set_pending_release(&mut self, agent: Agent) {
        self.pending_release = Some(PendingAgentRelease {
            agent,
            until: Instant::now() + RELEASE_REACQUIRE_SUPPRESSION,
        });
    }

    /// One iteration of herdr's detection loop. Returns the update when herdr
    /// would have published a state change event.
    /*
     * 변경 전 정책 - 식별된 에이전트의 상태는 화면 글자·OSC 제목·진행률
     *   manifest 판정으로만 정했다.
     * 변경 후 정책 - pane 프로그램이 BeamLink 상태 신호로 알린 상태가 남아
     *   있으면 화면 판정 대신 그 상태를 쓴다(대기 Idle 확인 등 발행 규칙은 같다).
     *   보고는 셸 프롬프트 표시(OSC 133;A), 포그라운드가 셸로 돌아온 프로세스
     *   종료, 에이전트 교체, 백그라운드 전환(^Z), clear 신호에서 만료된다.
     *   프로세스 종료의 Idle 은 보고보다 우선한다.
     *   로컬 탐침이 에이전트를 못 찾은 pane(SSH 탭 등)은 보고가 `agent=` 로 알려진
     *   에이전트를 밝히면 그 에이전트로 판정한다(알림 규칙 그대로). 이 보고는
     *   로컬 포그라운드가 바뀌면(ssh 종료 등) 만료되고, 로컬에서 에이전트가
     *   식별되면 그쪽이 이긴다.
     * 변경 이유 - hook 이 직접 알리면 "끝났는데 작업 중"·끝남 알림 누락이 준다.
     *   셸 통합이 없는 셸에서도 프로세스 탐침으로 프롬프트 복귀를 잡아 낡은
     *   보고가 남지 않게 한다. SSH 탭 안 에이전트도 푸시를 받게 한다.
     * 영향 범위 - 보고를 보낸 pane 만. 보고가 없으면 동작은 그대로다.
     */
    pub fn tick(&mut self, now: Instant, screen: &mut dyn ScreenSource) -> Option<DetectionUpdate> {
        let suppressed_agent = active_pending_release(&mut self.pending_release, now);
        if suppressed_agent.is_none() && self.release_was_active {
            self.has_process_probe = false;
            self.acquisition_started_at = None;
            self.last_content_change_at = None;
        }
        self.release_was_active = suppressed_agent.is_some();
        let pid = self.shell_pid;
        let mut agent = self.agent_presence.current_agent();
        // BeamLink: lifecycle-hook authority is never active; herdr's
        // self-reported-agent shell recheck is a hook feature.
        let lifecycle_authority_active = false;

        let foreground_pgid = (pid > 0)
            .then(|| self.probe.foreground_pgid(pid))
            .flatten();
        let process_group_changed =
            foreground_group_changed(foreground_pgid, self.last_foreground_pgid);
        let should_check_process = pid > 0 && {
            let process_probe_input = ProcessProbeInput {
                current_agent: agent,
                suppressed_agent,
                foreground_pgid,
                last_foreground_pgid: self.last_foreground_pgid,
                has_process_probe: self.has_process_probe,
                acquisition_age: self
                    .acquisition_started_at
                    .map(|started| now.duration_since(started)),
                pending_foreground_shell_clear: self.pending_foreground_shell_clear,
                pending_restore_probe: self.pending_restore_probe,
                elapsed_since_process_check: now.duration_since(self.last_process_check),
            };
            should_check_foreground_process(
                lifecycle_authority_active,
                self.agent_job.in_background(),
                process_probe_input,
            )
        };

        let mut agent_changed = false;
        if should_check_process {
            self.last_process_check = now;
            let had_process_probe = self.has_process_probe;
            self.has_process_probe = true;
            if pid > 0 {
                let probe = probe_foreground_process(pid, foreground_pgid, self.probe.as_mut());
                let process_name = probe.process_name;
                let process_group_id = probe.process_group_id;
                let tracked_process_group_id =
                    process_group_for_change_tracking(foreground_pgid, process_group_id);
                let foreground_is_pane_shell = probe.foreground_is_pane_shell;
                let mut new_agent = probe.agent;

                if let Some(suppressed_agent) = suppressed_agent {
                    if new_agent == Some(suppressed_agent) {
                        new_agent = None;
                    } else {
                        self.pending_release = None;
                    }
                }

                let previous_agent = self.agent_presence.current_agent();
                let (foreground_action, changed) = observe_foreground_agent(
                    &mut self.agent_presence,
                    &mut self.agent_job,
                    &mut self.pending_foreground_shell_clear,
                    &mut self.foreground_shell_exit_reported,
                    ForegroundAgentObservation {
                        shell_pid: pid,
                        agent: new_agent,
                        agent_pid: new_agent.and(probe.agent_pid),
                        process_group_id,
                        foreground_is_pane_shell,
                    },
                    &mut ProbeLiveness(self.probe.as_mut()),
                );
                self.last_foreground_pgid = tracked_process_group_id;
                if new_agent.is_some() {
                    self.acquisition_started_at = None;
                    self.last_content_change_at = None;
                } else if self.agent_presence.current_agent().is_none()
                    && had_process_probe
                    && process_group_changed
                {
                    self.acquisition_started_at = Some(now);
                }
                self.pending_restore_probe = false;
                if changed {
                    agent = self.agent_presence.current_agent();
                    if agent != previous_agent
                        || foreground_action == ForegroundShellAgentAction::ReportReplacementProcess
                    {
                        self.pending_idle.clear();
                        self.last_screen_scan_detection_content_seq = None;
                        // A replacement agent must not inherit OSC evidence
                        // from the previous process; a first acquisition keeps
                        // the evidence its own process already emitted.
                        clear_osc_evidence_for_agent_transition(screen, previous_agent);
                        if agent.is_some() {
                            self.agent_startup_grace_until =
                                Some(now + AGENT_STARTUP_GRACE_WINDOW);
                            self.state = AgentState::Unknown;
                            self.last_visible_idle = false;
                            self.last_visible_blocker = false;
                            self.last_visible_working = false;
                            self.last_visible_signal_refresh = None;
                        } else {
                            self.agent_startup_grace_until = None;
                        }
                    }
                    if let Some(process_name) = process_name {
                        info!(
                            previous_agent = ?previous_agent,
                            ?agent,
                            process = %process_name,
                            "agent changed"
                        );
                    } else {
                        info!(previous_agent = ?previous_agent, ?agent, "agent changed");
                    }
                    agent_changed = true;
                }
            }
        }

        let process_exited = self.pending_foreground_shell_clear
            && agent.is_some()
            && !self.foreground_shell_exit_reported;

        // The visible screen belongs to another job while the agent waits in
        // the background, so it says nothing about its state.
        if self.agent_job.in_background() && !process_exited {
            self.pending_idle.clear();
            // What the agent reported before it was suspended may be stale
            // when it comes back.
            screen.clear_reported_state();
            return None;
        }
        if process_exited {
            screen.clear_reported_state();
        }

        // BeamLink: a pane whose foreground no local probe identifies (an ssh
        // tab) takes the agent a status report names. A local foreground
        // change (ssh ended or started) ends that report.
        if self.agent_presence.current_agent().is_none() {
            if process_group_changed && self.reported_agent.is_some() {
                screen.clear_reported_state();
            }
            let named = screen.reported_status().and_then(|status| status.agent);
            if named != self.reported_agent {
                info!(previous_agent = ?self.reported_agent, agent = ?named, "reported agent changed");
                self.reported_agent = named;
                self.pending_idle.clear();
                self.last_screen_scan_detection_content_seq = None;
                self.state = AgentState::Unknown;
                self.last_visible_idle = false;
                self.last_visible_blocker = false;
                self.last_visible_working = false;
                self.last_visible_signal_refresh = None;
                agent_changed = true;
            }
            agent = self.reported_agent;
        } else {
            // A locally identified agent took the pane.
            self.reported_agent = None;
        }

        if let Some(until) = self.agent_startup_grace_until {
            if process_exited {
                self.agent_startup_grace_until = None;
                self.last_screen_scan_detection_content_seq = None;
                self.pending_idle.clear();
            } else {
                if now < until {
                    self.pending_idle.clear();
                    return None;
                }
                self.agent_startup_grace_until = None;
                self.pending_idle.clear();
                return None;
            }
        }

        let current_detection_content_seq = if agent.is_some() {
            Some(screen.detection_content_seq())
        } else {
            None
        };
        match decide_detection_screen_read(DetectionScreenReadInput {
            state: self.state,
            agent,
            pending_idle_active: self.pending_idle.active(),
            agent_changed,
            process_exited,
            current_detection_content_seq,
            last_screen_scan_detection_content_seq: self.last_screen_scan_detection_content_seq,
        }) {
            DetectionScreenReadDecision::Read => {}
            DetectionScreenReadDecision::Skip => return None,
        }

        let content_seq = screen.content_seq_handle();
        let content_changed =
            self.last_detection_text
                .refresh(agent, &content_seq, || screen.detection_text());
        let content = self.last_detection_text.text.clone();
        self.last_screen_scan_detection_content_seq = current_detection_content_seq;
        let osc_title = screen.osc_title();
        let osc_progress = screen.osc_progress();
        let reported = if agent.is_some() && !process_exited {
            screen.reported_status().map(|status| status.state)
        } else {
            None
        };
        let screen_detection = match reported {
            Some(state) => Some(reported_detection(state)),
            None => detection_update_for_publish_with_osc(
                agent,
                &content,
                &osc_title,
                &osc_progress,
                process_exited,
            ),
        };
        let Some(screen_detection) = screen_detection else {
            self.pending_idle.clear();
            return None;
        };
        sync_content_change_acquisition(
            self.agent_presence.current_agent(),
            suppressed_agent,
            process_group_changed,
            content_changed,
            now,
            &mut self.acquisition_started_at,
            &mut self.last_content_change_at,
        );
        match decide_screen_detection_publish(
            ScreenDetectionPublishInput {
                screen_detection,
                current_state: self.state,
                last_visible_idle: self.last_visible_idle,
                last_visible_blocker: self.last_visible_blocker,
                last_visible_working: self.last_visible_working,
                last_visible_signal_refresh: self.last_visible_signal_refresh,
                process_exited,
                agent_changed,
                now,
            },
            &mut self.pending_idle,
        ) {
            DetectionPublishDecision::NoPublish => None,
            DetectionPublishDecision::Publish {
                state: new_state,
                visible_idle,
                visible_blocker,
                visible_working,
                process_exited: publish_process_exited,
            } => {
                // herdr apply_agent_detection_publish_update, minus the event
                // send: the update is this tick's return value.
                self.state = new_state;
                self.last_visible_idle = visible_idle;
                self.last_visible_blocker = visible_blocker;
                self.last_visible_working = visible_working;
                self.last_visible_signal_refresh = if visible_blocker || visible_working {
                    Some(now)
                } else {
                    None
                };
                if publish_process_exited {
                    self.foreground_shell_exit_reported = true;
                }
                Some(DetectionUpdate {
                    agent,
                    state: new_state,
                    visible_blocker,
                    visible_working,
                    process_exited: publish_process_exited,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detect::manifest::{install_test_manifest, restore_bundled_manifest, TEST_MANIFEST_LOCK};
    use crate::detect::AgentState;
    use std::cell::RefCell;
    use std::collections::HashMap;

    fn foreground_process(pid: u32, name: &str) -> platform::ForegroundProcess {
        platform::ForegroundProcess {
            pid,
            name: name.to_string(),
            argv0: None,
            argv: None,
            cmdline: None,
        }
    }

    fn foreground_process_with_argv(
        pid: u32,
        name: &str,
        argv: &[&str],
    ) -> platform::ForegroundProcess {
        platform::ForegroundProcess {
            pid,
            name: name.to_string(),
            argv0: None,
            argv: Some(argv.iter().map(|arg| (*arg).to_string()).collect()),
            cmdline: Some(argv.join(" ")),
        }
    }

    #[test]
    fn foreground_shell_reports_process_exit_before_clearing_agent() {
        assert_eq!(
            foreground_shell_agent_action(
                Some(Agent::Codex),
                None,
                true,
                false,
                AgentJobStatus::Unknown
            ),
            ForegroundShellAgentAction::ReportProcessExit
        );
        assert_eq!(
            foreground_shell_agent_action(
                Some(Agent::Codex),
                None,
                true,
                true,
                AgentJobStatus::Unknown
            ),
            ForegroundShellAgentAction::ClearAgent
        );
    }

    #[test]
    fn same_agent_after_reported_exit_is_a_replacement_process() {
        assert_eq!(
            foreground_shell_agent_action(
                Some(Agent::Pi),
                Some(Agent::Pi),
                false,
                true,
                AgentJobStatus::Unknown
            ),
            ForegroundShellAgentAction::ReportReplacementProcess
        );
    }

    #[test]
    fn unknown_non_shell_foreground_job_is_not_immediate_clear_signal() {
        assert_eq!(
            foreground_shell_agent_action(
                Some(Agent::Claude),
                None,
                false,
                false,
                AgentJobStatus::Unknown
            ),
            ForegroundShellAgentAction::ObserveProbe
        );
    }

    #[test]
    fn shell_in_front_of_a_live_agent_job_holds_the_agent() {
        for foreground_is_pane_shell in [true, false] {
            assert_eq!(
                foreground_shell_agent_action(
                    Some(Agent::Claude),
                    None,
                    foreground_is_pane_shell,
                    false,
                    AgentJobStatus::Background
                ),
                ForegroundShellAgentAction::HoldBackgroundAgent
            );
        }
    }

    #[test]
    fn held_agent_job_exit_is_reported_behind_any_foreground_job() {
        for foreground_is_pane_shell in [true, false] {
            assert_eq!(
                foreground_shell_agent_action(
                    Some(Agent::Pi),
                    None,
                    foreground_is_pane_shell,
                    false,
                    AgentJobStatus::ExitedInBackground
                ),
                ForegroundShellAgentAction::ReportProcessExit
            );
        }
    }

    /// Drives `observe_foreground_agent` the way the detection loop does,
    /// against a fake process table of `pid -> (start token, process group)`.
    /// (herdr pane.rs `mod held_agent`.)
    mod held_agent {
        use super::*;

        pub(super) const SHELL: u32 = 10;
        pub(super) const WRAPPER_JOB: u32 = 20;
        pub(super) const AGENT_PID: u32 = 21;
        const AGENT_START: u64 = 7_000;

        #[derive(Default)]
        pub(super) struct FakeProcesses(RefCell<HashMap<u32, (u64, u32)>>);

        impl FakeProcesses {
            pub(super) fn spawn(&mut self, pid: u32, start_token: u64, group: u32) {
                self.0.borrow_mut().insert(pid, (start_token, group));
            }

            pub(super) fn exit(&mut self, pid: u32) {
                self.0.borrow_mut().remove(&pid);
            }
        }

        impl AgentProcessLiveness for FakeProcesses {
            fn start_token(&mut self, pid: u32) -> Option<u64> {
                self.0
                    .borrow()
                    .get(&pid)
                    .map(|(start_token, _)| *start_token)
            }

            fn live_process_group(
                &mut self,
                shell_pid: u32,
                pid: u32,
                start_token: u64,
            ) -> Option<u32> {
                assert_eq!(shell_pid, SHELL);
                self.0
                    .borrow()
                    .get(&pid)
                    .filter(|(token, _)| *token == start_token)
                    .map(|(_, group)| *group)
            }
        }

        pub(super) struct Pane {
            pub(super) presence: AgentDetectionPresence,
            pub(super) job: AgentJobTracker,
            pub(super) processes: FakeProcesses,
            pending_clear: bool,
            exit_reported: bool,
        }

        impl Pane {
            /// An agent process `AGENT_PID` under a wrapper that leads its job.
            pub(super) fn with_agent(agent: Agent) -> Self {
                let mut processes = FakeProcesses::default();
                processes.spawn(WRAPPER_JOB, 6_000, WRAPPER_JOB);
                processes.spawn(AGENT_PID, AGENT_START, WRAPPER_JOB);
                let mut pane = Self {
                    presence: AgentDetectionPresence::from_agent(None),
                    job: AgentJobTracker::default(),
                    processes,
                    pending_clear: false,
                    exit_reported: false,
                };
                let (_, acquired) = pane.probe(Some(agent), WRAPPER_JOB);
                assert!(acquired);
                pane
            }

            pub(super) fn probe(
                &mut self,
                agent: Option<Agent>,
                foreground_group: u32,
            ) -> (ForegroundShellAgentAction, bool) {
                self.probe_process(agent, AGENT_PID, foreground_group)
            }

            pub(super) fn probe_process(
                &mut self,
                agent: Option<Agent>,
                agent_pid: u32,
                foreground_group: u32,
            ) -> (ForegroundShellAgentAction, bool) {
                let result = observe_foreground_agent(
                    &mut self.presence,
                    &mut self.job,
                    &mut self.pending_clear,
                    &mut self.exit_reported,
                    ForegroundAgentObservation {
                        shell_pid: SHELL,
                        agent,
                        agent_pid: agent.map(|_| agent_pid),
                        process_group_id: Some(foreground_group),
                        foreground_is_pane_shell: foreground_group == SHELL,
                    },
                    &mut self.processes,
                );
                // The loop publishes the pending exit before the next probe.
                if self.pending_clear {
                    self.exit_reported = true;
                }
                result
            }

            pub(super) fn assert_held_while_shell_in_front(&mut self) {
                for _ in 0..(AGENT_MISS_CONFIRMATION_ATTEMPTS + 2) {
                    assert_eq!(
                        self.probe(None, SHELL),
                        (ForegroundShellAgentAction::HoldBackgroundAgent, false)
                    );
                }
                assert!(self.job.in_background());
            }

            pub(super) fn assert_exit_reported_then_cleared(&mut self) {
                assert_eq!(
                    self.probe(None, SHELL),
                    (ForegroundShellAgentAction::ReportProcessExit, false)
                );
                assert_eq!(
                    self.probe(None, SHELL),
                    (ForegroundShellAgentAction::ClearAgent, true)
                );
                assert_eq!(self.presence.current_agent(), None);
                assert!(!self.job.in_background());
            }
        }
    }

    #[test]
    fn suspend_command_and_resume_publish_no_agent_transition() {
        let mut pane = held_agent::Pane::with_agent(Agent::Claude);

        // ctrl-z: the shell is in front, the stopped agent is alive.
        pane.assert_held_while_shell_in_front();
        // A plain command runs in front of the stopped agent.
        for _ in 0..(AGENT_MISS_CONFIRMATION_ATTEMPTS + 2) {
            assert_eq!(
                pane.probe(None, 30),
                (ForegroundShellAgentAction::HoldBackgroundAgent, false)
            );
        }
        // fg: the same agent is back in front.
        assert_eq!(
            pane.probe(Some(Agent::Claude), held_agent::WRAPPER_JOB),
            (ForegroundShellAgentAction::ObserveProbe, false)
        );
        assert_eq!(pane.presence.current_agent(), Some(Agent::Claude));
        assert!(!pane.job.in_background());

        // A real exit afterwards still reports and clears.
        pane.processes.exit(held_agent::AGENT_PID);
        pane.processes.exit(held_agent::WRAPPER_JOB);
        pane.assert_exit_reported_then_cleared();
    }

    #[test]
    fn agent_killed_while_suspended_reports_its_exit() {
        let mut pane = held_agent::Pane::with_agent(Agent::Pi);
        pane.assert_held_while_shell_in_front();

        // `kill -9 %1`: the whole stopped job is gone.
        pane.processes.exit(held_agent::AGENT_PID);
        pane.processes.exit(held_agent::WRAPPER_JOB);

        pane.assert_exit_reported_then_cleared();
    }

    #[test]
    fn held_agent_exit_is_reported_while_its_wrapper_survives() {
        let mut pane = held_agent::Pane::with_agent(Agent::Pi);
        pane.assert_held_while_shell_in_front();

        // The agent dies; the wrapper that leads its job lives on.
        pane.processes.exit(held_agent::AGENT_PID);

        pane.assert_exit_reported_then_cleared();
    }

    #[test]
    fn held_agent_pid_reused_by_another_process_reports_exit() {
        let mut pane = held_agent::Pane::with_agent(Agent::Claude);
        pane.assert_held_while_shell_in_front();

        // The agent exits and an unrelated process in the same job gets its pid.
        pane.processes.exit(held_agent::AGENT_PID);
        pane.processes
            .spawn(held_agent::AGENT_PID, 9_000, held_agent::WRAPPER_JOB);

        pane.assert_exit_reported_then_cleared();
    }

    #[test]
    fn same_kind_agent_started_in_front_of_a_held_one_replaces_it() {
        let mut pane = held_agent::Pane::with_agent(Agent::Claude);
        pane.assert_held_while_shell_in_front();

        // A second Claude starts in front of the suspended one.
        pane.processes.spawn(31, 9_000, 30);
        assert_eq!(
            pane.probe_process(Some(Agent::Claude), 31, 30),
            (ForegroundShellAgentAction::ReportProcessExit, false)
        );
        assert_eq!(
            pane.probe_process(Some(Agent::Claude), 31, 30),
            (ForegroundShellAgentAction::ReportReplacementProcess, true)
        );
        assert!(!pane.job.in_background());
    }

    #[test]
    fn same_kind_agent_reusing_the_held_pid_replaces_it() {
        let mut pane = held_agent::Pane::with_agent(Agent::Claude);
        pane.assert_held_while_shell_in_front();

        pane.processes.exit(held_agent::AGENT_PID);
        pane.processes.spawn(held_agent::AGENT_PID, 9_000, 30);

        assert_eq!(
            pane.probe(Some(Agent::Claude), 30),
            (ForegroundShellAgentAction::ReportProcessExit, false)
        );
        assert_eq!(
            pane.probe(Some(Agent::Claude), 30),
            (ForegroundShellAgentAction::ReportReplacementProcess, true)
        );
    }

    #[test]
    fn held_agent_under_hook_authority_is_reprobed_on_the_identified_cadence() {
        let mut pane = held_agent::Pane::with_agent(Agent::Pi);
        pane.assert_held_while_shell_in_front();
        pane.processes.exit(held_agent::AGENT_PID);
        pane.processes.exit(held_agent::WRAPPER_JOB);

        // Detection ticks every 300 ms; lifecycle hooks own the pane, and the
        // foreground group stays the shell's, so only the cadence can probe.
        let tick = Duration::from_millis(300);
        let mut since_check = Duration::ZERO;
        loop {
            since_check += tick;
            assert!(
                since_check <= PROCESS_RECHECK_IDENTIFIED + tick,
                "never reprobed"
            );
            let input = ProcessProbeInput {
                current_agent: pane.presence.current_agent(),
                foreground_pgid: Some(held_agent::SHELL),
                last_foreground_pgid: Some(held_agent::SHELL),
                elapsed_since_process_check: since_check,
                ..process_probe_input()
            };
            if should_check_foreground_process(true, pane.job.in_background(), input) {
                break;
            }
        }

        assert!(since_check >= PROCESS_RECHECK_IDENTIFIED);
        pane.assert_exit_reported_then_cleared();
    }

    // BeamLink: herdr's first_agent_acquisition_keeps_osc_evidence_
    // replacement_clears_it ran against a PaneTerminal; the ScreenSource fake
    // below covers the same contract in
    // first_acquisition_keeps_osc_evidence_replacement_clears_it.

    #[test]
    fn reported_process_exit_clears_before_unknown_foreground_probe() {
        assert_eq!(
            foreground_shell_agent_action(
                Some(Agent::Claude),
                None,
                false,
                true,
                AgentJobStatus::Unknown
            ),
            ForegroundShellAgentAction::ClearAgent
        );
    }

    #[test]
    fn foreground_agent_job_is_not_clear_signal() {
        assert_eq!(
            foreground_shell_agent_action(
                Some(Agent::Claude),
                Some(Agent::OpenCode),
                true,
                false,
                AgentJobStatus::Unknown
            ),
            ForegroundShellAgentAction::ObserveProbe
        );
    }

    // BeamLink: the four foreground_agent_hint_* tests and
    // non_leader_agent_hint_wins_when_leader_is_unidentified stay meaningful:
    // the hint plumbing is ported even though BeamLink feeds no hint source.
    #[test]
    fn foreground_agent_hint_accepts_pane_shell_environment() {
        let job = platform::ForegroundJob {
            process_group_id: 42,
            processes: vec![foreground_process(42, "bash")],
        };

        assert_eq!(
            agent_hint_for_foreground_job_members(&job, |pid| {
                (pid == 42).then_some(Agent::Claude)
            }),
            Some((Agent::Claude, 42))
        );
    }

    #[test]
    fn foreground_agent_hint_accepts_non_leader_foreground_process_environment() {
        let job = platform::ForegroundJob {
            process_group_id: 99,
            processes: vec![
                foreground_process(99, "fence"),
                foreground_process(100, "pi"),
            ],
        };

        assert_eq!(
            agent_hint_for_foreground_job_members(&job, |pid| {
                (pid == 100).then_some(Agent::Codex)
            }),
            Some((Agent::Codex, 100))
        );
    }

    #[test]
    fn foreground_agent_hint_wins_over_process_name_detection() {
        let job = platform::ForegroundJob {
            process_group_id: 99,
            processes: vec![foreground_process(99, "codex")],
        };

        let result = probe_foreground_process_from_jobs(
            42,
            Some(99),
            Some(job),
            || None,
            |pid| (pid == 99).then_some(Agent::Claude),
        );

        assert_eq!(result.agent, Some(Agent::Claude));
        assert_eq!(result.process_name.as_deref(), Some("claude"));
    }

    #[test]
    fn foreground_agent_hint_on_inherited_child_environment_is_authoritative() {
        let job = platform::ForegroundJob {
            process_group_id: 99,
            processes: vec![foreground_process(99, "vim")],
        };

        let result = probe_foreground_process_from_jobs(
            42,
            Some(99),
            None,
            || Some(job),
            |pid| (pid == 99).then_some(Agent::Claude),
        );

        assert_eq!(result.agent, Some(Agent::Claude));
        assert_eq!(result.process_name.as_deref(), Some("claude"));
    }

    #[test]
    fn non_leader_agent_hint_does_not_override_identifiable_leader() {
        let job = platform::ForegroundJob {
            process_group_id: 99,
            processes: vec![
                foreground_process(99, "codex"),
                foreground_process(100, "vim"),
            ],
        };

        let result = probe_foreground_process_from_jobs(
            42,
            Some(99),
            None,
            || Some(job),
            |pid| (pid == 100).then_some(Agent::Claude),
        );

        assert_eq!(result.agent, Some(Agent::Codex));
        assert_eq!(result.agent_pid, Some(99));
        assert_eq!(result.process_name.as_deref(), Some("codex"));
    }

    #[test]
    fn probe_reports_the_agent_process_behind_an_unrecognized_job_leader() {
        let job = platform::ForegroundJob {
            process_group_id: 99,
            processes: vec![
                foreground_process_with_argv(99, "some_wrapper", &["some_wrapper"]),
                foreground_process_with_argv(100, "claude", &["claude"]),
            ],
        };

        let result = probe_foreground_process_from_jobs(42, Some(99), None, || Some(job), |_| None);

        assert_eq!(result.agent, Some(Agent::Claude));
        assert_eq!(result.agent_pid, Some(100));
        assert_eq!(result.process_group_id, Some(99));
    }

    #[test]
    fn non_leader_agent_hint_wins_when_leader_is_unidentified() {
        let job = platform::ForegroundJob {
            process_group_id: 99,
            processes: vec![
                foreground_process(99, "some_vm"),
                foreground_process(100, "vim"),
            ],
        };

        let result = probe_foreground_process_from_jobs(
            42,
            Some(99),
            None,
            || Some(job),
            |pid| (pid == 100).then_some(Agent::Claude),
        );

        assert_eq!(result.agent, Some(Agent::Claude));
        assert_eq!(result.process_name.as_deref(), Some("claude"));
    }

    fn process_probe_input() -> ProcessProbeInput {
        ProcessProbeInput {
            current_agent: None,
            suppressed_agent: None,
            foreground_pgid: Some(42),
            last_foreground_pgid: Some(42),
            has_process_probe: true,
            acquisition_age: None,
            pending_foreground_shell_clear: false,
            pending_restore_probe: false,
            elapsed_since_process_check: Duration::from_secs(1),
        }
    }

    // BeamLink: herdr's windows_foreground_observation_schedule_preserves_
    // lifecycle_checks stays (the observation scheduler is test-only here,
    // like herdr's cfg(any(windows, test)) gate).
    #[test]
    fn windows_foreground_observation_schedule_preserves_lifecycle_checks() {
        let quiet = ProcessProbeInput {
            current_agent: Some(Agent::Codex),
            ..process_probe_input()
        };
        let before_safety_bound = PROCESS_RECHECK_IDENTIFIED - Duration::from_millis(1);
        let content_retry = Duration::from_millis(300);
        let observe = |lifecycle, content_changed, elapsed, input| {
            should_observe_foreground_process_group(lifecycle, content_changed, elapsed, input)
        };
        let content_due = |last: Option<u64>, current, elapsed| {
            last != Some(current) && (last.is_some() || elapsed >= content_retry)
        };

        assert!(!observe(false, false, before_safety_bound, quiet));
        assert!(observe(false, true, before_safety_bound, quiet));
        assert!(observe(true, true, before_safety_bound, quiet));
        assert!(content_due(Some(0), 1, Duration::ZERO));
        assert!(!content_due(
            None,
            1,
            content_retry - Duration::from_millis(1)
        ));
        assert!(content_due(None, 1, content_retry));
        assert!(observe(
            false,
            false,
            before_safety_bound,
            ProcessProbeInput {
                elapsed_since_process_check: PROCESS_RECHECK_IDENTIFIED,
                ..quiet
            }
        ));
        assert!(observe(true, false, PROCESS_RECHECK_IDENTIFIED, quiet));

        for immediate in [
            ProcessProbeInput {
                has_process_probe: false,
                ..quiet
            },
            ProcessProbeInput {
                current_agent: None,
                acquisition_age: Some(Duration::ZERO),
                ..quiet
            },
            ProcessProbeInput {
                pending_restore_probe: true,
                ..quiet
            },
            ProcessProbeInput {
                suppressed_agent: Some(Agent::Codex),
                ..quiet
            },
            ProcessProbeInput {
                pending_foreground_shell_clear: true,
                ..quiet
            },
        ] {
            assert!(observe(false, false, Duration::ZERO, immediate));
        }
    }

    #[test]
    fn unchanged_unidentified_foreground_group_skips_full_process_probe() {
        assert!(!should_probe_foreground_job(process_probe_input()));
    }

    #[test]
    fn unidentified_foreground_group_change_runs_full_process_probe() {
        assert!(should_probe_foreground_job(ProcessProbeInput {
            foreground_pgid: Some(43),
            ..process_probe_input()
        }));
    }

    #[test]
    fn unidentified_pane_gets_initial_process_probe() {
        assert!(should_probe_foreground_job(ProcessProbeInput {
            has_process_probe: false,
            ..process_probe_input()
        }));
    }

    #[test]
    fn stable_unidentified_foreground_group_has_no_safety_process_probe() {
        assert!(!should_probe_foreground_job(ProcessProbeInput {
            elapsed_since_process_check: PROCESS_RECHECK_MISSING_FOREGROUND_GROUP,
            ..process_probe_input()
        }));
    }

    #[test]
    fn unidentified_pane_without_foreground_group_uses_safety_process_probe() {
        assert!(!should_probe_foreground_job(ProcessProbeInput {
            foreground_pgid: None,
            last_foreground_pgid: None,
            ..process_probe_input()
        }));
        assert!(should_probe_foreground_job(ProcessProbeInput {
            foreground_pgid: None,
            last_foreground_pgid: None,
            elapsed_since_process_check: PROCESS_RECHECK_MISSING_FOREGROUND_GROUP,
            ..process_probe_input()
        }));
    }

    #[test]
    fn unidentified_pane_probes_when_foreground_group_disappears() {
        assert!(should_probe_foreground_job(ProcessProbeInput {
            foreground_pgid: None,
            last_foreground_pgid: Some(42),
            ..process_probe_input()
        }));
    }

    #[test]
    fn inferred_group_does_not_trigger_a_probe_on_every_tick() {
        let tracked = process_group_for_change_tracking(None, Some(300));
        assert_eq!(tracked, None);
        assert!(!should_probe_foreground_job(ProcessProbeInput {
            current_agent: Some(Agent::Claude),
            foreground_pgid: None,
            last_foreground_pgid: tracked,
            elapsed_since_process_check: Duration::from_millis(300),
            ..process_probe_input()
        }));
    }

    #[test]
    fn pending_shell_clear_and_restore_force_process_probes() {
        assert!(should_probe_foreground_job(ProcessProbeInput {
            current_agent: Some(Agent::Codex),
            pending_foreground_shell_clear: true,
            ..process_probe_input()
        }));
        assert!(should_probe_foreground_job(ProcessProbeInput {
            current_agent: Some(Agent::Codex),
            pending_restore_probe: true,
            ..process_probe_input()
        }));
    }

    #[test]
    fn lifecycle_authority_skips_stable_routine_process_probe() {
        assert!(should_skip_process_probe_for_lifecycle_authority(
            true,
            ProcessProbeInput {
                current_agent: Some(Agent::Pi),
                elapsed_since_process_check: PROCESS_RECHECK_IDENTIFIED,
                ..process_probe_input()
            }
        ));
        assert!(!should_skip_process_probe_for_lifecycle_authority(
            false,
            ProcessProbeInput {
                current_agent: Some(Agent::Pi),
                elapsed_since_process_check: PROCESS_RECHECK_IDENTIFIED,
                ..process_probe_input()
            }
        ));
    }

    #[test]
    fn lifecycle_authority_keeps_periodic_probes_without_an_observed_group() {
        let input = ProcessProbeInput {
            current_agent: Some(Agent::Pi),
            foreground_pgid: None,
            last_foreground_pgid: None,
            elapsed_since_process_check: PROCESS_RECHECK_IDENTIFIED,
            ..process_probe_input()
        };
        assert!(!should_skip_process_probe_for_lifecycle_authority(
            true, input
        ));
        assert!(should_probe_foreground_job(input));
    }

    #[test]
    fn lifecycle_authority_preserves_process_exit_and_release_probes() {
        assert!(!should_skip_process_probe_for_lifecycle_authority(
            true,
            ProcessProbeInput {
                current_agent: Some(Agent::Pi),
                pending_foreground_shell_clear: true,
                ..process_probe_input()
            }
        ));
        assert!(!should_skip_process_probe_for_lifecycle_authority(
            true,
            ProcessProbeInput {
                current_agent: Some(Agent::Pi),
                suppressed_agent: Some(Agent::Pi),
                ..process_probe_input()
            }
        ));
    }

    #[test]
    fn lifecycle_authority_preserves_initial_and_foreground_group_change_probes() {
        assert!(!should_skip_process_probe_for_lifecycle_authority(
            true,
            ProcessProbeInput {
                current_agent: None,
                has_process_probe: false,
                ..process_probe_input()
            }
        ));
        assert!(!should_skip_process_probe_for_lifecycle_authority(
            true,
            ProcessProbeInput {
                current_agent: Some(Agent::Pi),
                foreground_pgid: Some(43),
                ..process_probe_input()
            }
        ));
    }

    #[test]
    fn pending_release_forces_initial_process_probe() {
        assert!(should_probe_foreground_job(ProcessProbeInput {
            current_agent: Some(Agent::Codex),
            suppressed_agent: Some(Agent::Codex),
            has_process_probe: false,
            ..process_probe_input()
        }));
    }

    #[test]
    fn pending_release_forces_process_probe_after_runtime_identity_clears() {
        assert!(should_probe_foreground_job(ProcessProbeInput {
            current_agent: None,
            suppressed_agent: Some(Agent::Codex),
            has_process_probe: false,
            ..process_probe_input()
        }));
    }

    #[test]
    fn pending_release_skips_repeated_probe_when_foreground_group_is_stable() {
        assert!(!should_probe_foreground_job(ProcessProbeInput {
            current_agent: None,
            suppressed_agent: Some(Agent::Codex),
            ..process_probe_input()
        }));
    }

    #[test]
    fn pending_release_probes_when_foreground_group_changes() {
        assert!(should_probe_foreground_job(ProcessProbeInput {
            current_agent: None,
            suppressed_agent: Some(Agent::Codex),
            foreground_pgid: Some(43),
            ..process_probe_input()
        }));
    }

    #[test]
    fn acquisition_window_catches_delayed_same_group_wrapper_startup() {
        assert!(!should_probe_foreground_job(ProcessProbeInput {
            current_agent: None,
            acquisition_age: Some(Duration::from_millis(1250)),
            elapsed_since_process_check: PROCESS_ACQUISITION_FAST_RECHECK
                - Duration::from_millis(1),
            ..process_probe_input()
        }));
        assert!(should_probe_foreground_job(ProcessProbeInput {
            current_agent: None,
            acquisition_age: Some(Duration::from_millis(1250)),
            elapsed_since_process_check: PROCESS_ACQUISITION_FAST_RECHECK,
            ..process_probe_input()
        }));
        assert!(should_probe_foreground_job(ProcessProbeInput {
            current_agent: None,
            acquisition_age: Some(Duration::from_secs(5)),
            elapsed_since_process_check: PROCESS_ACQUISITION_SLOW_RECHECK,
            ..process_probe_input()
        }));
        assert!(!should_probe_foreground_job(ProcessProbeInput {
            current_agent: None,
            acquisition_age: Some(PROCESS_ACQUISITION_WINDOW + Duration::from_millis(1),),
            elapsed_since_process_check: PROCESS_ACQUISITION_SLOW_RECHECK,
            ..process_probe_input()
        }));
    }

    #[test]
    fn content_change_starts_bounded_unidentified_acquisition_window() {
        let now = Instant::now();
        let mut acquisition_started_at = None;
        let mut last_content_change_at = None;

        sync_content_change_acquisition(
            None,
            None,
            false,
            true,
            now,
            &mut acquisition_started_at,
            &mut last_content_change_at,
        );
        assert_eq!(acquisition_started_at, Some(now));
        assert_eq!(last_content_change_at, Some(now));

        let later = now + Duration::from_secs(1);
        sync_content_change_acquisition(
            None,
            None,
            false,
            true,
            later,
            &mut acquisition_started_at,
            &mut last_content_change_at,
        );
        assert_eq!(
            acquisition_started_at,
            Some(now),
            "changed frames should not refresh the acquisition window"
        );
        assert_eq!(last_content_change_at, Some(later));

        let quiet_after_window =
            later + PROCESS_ACQUISITION_WINDOW + PROCESS_ACQUISITION_IDLE_RESET;
        sync_content_change_acquisition(
            None,
            None,
            false,
            false,
            quiet_after_window,
            &mut acquisition_started_at,
            &mut last_content_change_at,
        );
        assert_eq!(acquisition_started_at, None);
        assert_eq!(last_content_change_at, None);

        let next_burst = quiet_after_window + Duration::from_secs(1);
        sync_content_change_acquisition(
            None,
            None,
            false,
            true,
            next_burst,
            &mut acquisition_started_at,
            &mut last_content_change_at,
        );
        assert_eq!(acquisition_started_at, Some(next_burst));
        assert_eq!(last_content_change_at, Some(next_burst));
    }

    #[test]
    fn content_change_does_not_start_acquisition_when_process_probe_has_other_signal() {
        let now = Instant::now();
        let mut acquisition_started_at = None;
        let mut last_content_change_at = None;

        sync_content_change_acquisition(
            Some(Agent::Codex),
            None,
            false,
            true,
            now,
            &mut acquisition_started_at,
            &mut last_content_change_at,
        );
        assert_eq!(acquisition_started_at, None);
        assert_eq!(last_content_change_at, None);

        sync_content_change_acquisition(
            None,
            Some(Agent::Codex),
            false,
            true,
            now,
            &mut acquisition_started_at,
            &mut last_content_change_at,
        );
        assert_eq!(acquisition_started_at, None);
        assert_eq!(last_content_change_at, None);

        sync_content_change_acquisition(
            None,
            None,
            true,
            true,
            now,
            &mut acquisition_started_at,
            &mut last_content_change_at,
        );
        assert_eq!(acquisition_started_at, None);
        assert_eq!(last_content_change_at, None);
    }

    #[test]
    fn content_change_restarts_stale_process_group_acquisition_window() {
        let now = Instant::now();
        let stale_start = now - PROCESS_ACQUISITION_WINDOW - Duration::from_millis(1);
        let mut acquisition_started_at = Some(stale_start);
        let mut last_content_change_at = None;

        sync_content_change_acquisition(
            None,
            None,
            false,
            true,
            now,
            &mut acquisition_started_at,
            &mut last_content_change_at,
        );

        assert_eq!(acquisition_started_at, Some(now));
        assert_eq!(last_content_change_at, Some(now));
    }

    #[test]
    fn release_expiry_can_force_reacquire_probe_by_resetting_probe_state() {
        assert!(should_probe_foreground_job(ProcessProbeInput {
            current_agent: None,
            has_process_probe: false,
            ..process_probe_input()
        }));
    }

    #[test]
    fn identified_agent_uses_shorter_safety_process_probe() {
        assert!(!should_probe_foreground_job(ProcessProbeInput {
            current_agent: Some(Agent::Codex),
            elapsed_since_process_check: PROCESS_RECHECK_IDENTIFIED - Duration::from_millis(1),
            ..process_probe_input()
        }));
        assert!(should_probe_foreground_job(ProcessProbeInput {
            current_agent: Some(Agent::Codex),
            elapsed_since_process_check: PROCESS_RECHECK_IDENTIFIED,
            ..process_probe_input()
        }));
    }

    #[test]
    fn identified_agent_probes_when_foreground_group_disappears() {
        assert!(should_probe_foreground_job(ProcessProbeInput {
            current_agent: Some(Agent::Codex),
            foreground_pgid: None,
            last_foreground_pgid: Some(42),
            elapsed_since_process_check: PROCESS_RECHECK_IDENTIFIED - Duration::from_millis(1),
            ..process_probe_input()
        }));
    }

    #[test]
    fn stable_missing_foreground_group_uses_safety_process_probe() {
        assert!(!should_probe_foreground_job(ProcessProbeInput {
            current_agent: Some(Agent::Codex),
            foreground_pgid: None,
            last_foreground_pgid: None,
            elapsed_since_process_check: PROCESS_RECHECK_IDENTIFIED - Duration::from_millis(1),
            ..process_probe_input()
        }));
        assert!(should_probe_foreground_job(ProcessProbeInput {
            current_agent: Some(Agent::Codex),
            foreground_pgid: None,
            last_foreground_pgid: None,
            elapsed_since_process_check: PROCESS_RECHECK_IDENTIFIED,
            ..process_probe_input()
        }));
    }

    #[test]
    fn transient_process_miss_keeps_current_agent_detected() {
        let mut presence = AgentDetectionPresence::from_agent(Some(Agent::Pi));

        let changed = presence.observe_process_probe(None);

        assert!(!changed, "one miss should not clear the detected agent");
        assert_eq!(presence.current_agent(), Some(Agent::Pi));
    }

    #[test]
    fn agent_only_clears_after_confirmation_misses() {
        let mut presence = AgentDetectionPresence::from_agent(Some(Agent::Pi));

        for attempt in 1..AGENT_MISS_CONFIRMATION_ATTEMPTS {
            let changed = presence.observe_process_probe(None);
            assert!(
                !changed,
                "miss {attempt} should stay in the confirmation window"
            );
            assert_eq!(presence.current_agent(), Some(Agent::Pi));
        }

        let changed = presence.observe_process_probe(None);
        assert!(changed, "last confirmation miss should clear the agent");
        assert_eq!(presence.current_agent(), None);
    }

    // -------------------------------------------------------------------
    // BeamLink: AgentDetector over a fake ScreenSource + fake ProcessProbe
    // -------------------------------------------------------------------

    struct FakeScreen {
        text: String,
        osc_title: String,
        osc_progress: String,
        content_seq: Arc<AtomicU64>,
        detection_content_seq: u64,
        osc_clears: usize,
        reported: Option<AgentState>,
        reported_agent: Option<Agent>,
    }

    impl Default for FakeScreen {
        fn default() -> Self {
            Self {
                text: String::new(),
                osc_title: String::new(),
                osc_progress: String::new(),
                content_seq: Arc::new(AtomicU64::new(0)),
                detection_content_seq: 0,
                osc_clears: 0,
                reported: None,
                reported_agent: None,
            }
        }
    }

    impl FakeScreen {
        fn write(&mut self, text: &str, osc_title: &str) {
            self.text = text.to_string();
            self.osc_title = osc_title.to_string();
            self.detection_content_seq += 1;
            self.content_seq.fetch_add(2, std::sync::atomic::Ordering::Release);
        }

        /// The pane program emitted the status signal: PTY bytes arrived but
        /// the visible text did not change.
        fn report(&mut self, state: Option<AgentState>) {
            self.report_named(state, None);
        }

        /// Same, naming the agent (`agent=`), as a hook behind ssh does.
        fn report_named(&mut self, state: Option<AgentState>, agent: Option<Agent>) {
            self.reported = state;
            self.reported_agent = agent;
            self.detection_content_seq += 1;
            self.content_seq.fetch_add(2, std::sync::atomic::Ordering::Release);
        }
    }

    impl ScreenSource for FakeScreen {
        fn detection_text(&mut self) -> (String, bool) {
            (self.text.clone(), true)
        }

        fn osc_title(&mut self) -> String {
            self.osc_title.clone()
        }

        fn osc_progress(&mut self) -> String {
            self.osc_progress.clone()
        }

        fn content_seq_handle(&self) -> Arc<AtomicU64> {
            self.content_seq.clone()
        }

        fn detection_content_seq(&self) -> u64 {
            self.detection_content_seq
        }

        fn clear_agent_osc_state(&mut self) {
            self.osc_clears += 1;
            self.osc_title.clear();
            self.osc_progress.clear();
            self.reported = None;
            self.reported_agent = None;
        }

        fn reported_status(&mut self) -> Option<ReportedStatus> {
            self.reported.map(|state| ReportedStatus {
                state,
                agent: self.reported_agent,
            })
        }

        fn clear_reported_state(&mut self) {
            self.reported = None;
            self.reported_agent = None;
        }
    }

    #[derive(Default)]
    struct FakeProbeState {
        fg_pgid: Option<u32>,
        leader: Option<platform::ForegroundJob>,
        job: Option<platform::ForegroundJob>,
        processes: HashMap<u32, (u64, u32)>,
    }

    /// Shared fake process table: the detector owns the probe, the test holds
    /// the handle and moves the pane's foreground around between ticks.
    #[derive(Clone, Default)]
    struct FakeProbeHandle(std::sync::Arc<std::sync::Mutex<FakeProbeState>>);

    impl FakeProbeHandle {
        fn with_agent_job(agent_name: &str) -> Self {
            let job = platform::ForegroundJob {
                process_group_id: 20,
                processes: vec![foreground_process_with_argv(
                    20,
                    agent_name,
                    &[agent_name],
                )],
            };
            let state = FakeProbeState {
                fg_pgid: Some(20),
                leader: Some(job.clone()),
                job: Some(job),
                processes: [(20, (6_000, 20))].into_iter().collect(),
            };
            Self(std::sync::Arc::new(std::sync::Mutex::new(state)))
        }

        fn set_job(&self, job: platform::ForegroundJob, pgid: u32) {
            let mut state = self.0.lock().unwrap();
            state.fg_pgid = Some(pgid);
            state.leader = Some(job.clone());
            state.job = Some(job);
            state.processes.insert(pgid, (7_000, pgid));
        }

        /// The pane shell is its own foreground job again (agent exited).
        fn shell_in_front(&self, shell_pid: u32) {
            let job = platform::ForegroundJob {
                process_group_id: shell_pid,
                processes: vec![foreground_process_with_argv(
                    shell_pid,
                    "zsh",
                    &["-zsh"],
                )],
            };
            self.set_job(job, shell_pid);
        }

        /// An unrecognized non-shell program holds the foreground (the agent
        /// process is gone; the kernel just has not shown the shell yet).
        fn unrecognized_job_in_front(&self, agent_pids: &[u32]) {
            let job = platform::ForegroundJob {
                process_group_id: 30,
                processes: vec![foreground_process_with_argv(30, "less", &["less"])],
            };
            let mut state = self.0.lock().unwrap();
            state.fg_pgid = Some(30);
            state.leader = Some(job.clone());
            state.job = Some(job);
            state.processes.retain(|pid, _| !agent_pids.contains(pid));
            state.processes.insert(30, (8_000, 30));
        }

        /// A different agent took the pane.
        fn replace_agent(&self, agent_name: &str) {
            let job = platform::ForegroundJob {
                process_group_id: 30,
                processes: vec![foreground_process_with_argv(
                    30,
                    agent_name,
                    &[agent_name],
                )],
            };
            self.set_job(job, 30);
        }
    }

    struct FakeProbe(FakeProbeHandle);

    impl ProcessProbe for FakeProbe {
        fn foreground_pgid(&mut self, _shell_pid: u32) -> Option<u32> {
            self.0 .0.lock().unwrap().fg_pgid
        }

        fn job(&mut self, _shell_pid: u32) -> Option<platform::ForegroundJob> {
            self.0 .0.lock().unwrap().job.clone()
        }

        fn leader_job(&mut self, _process_group_id: u32) -> Option<platform::ForegroundJob> {
            self.0 .0.lock().unwrap().leader.clone()
        }

        fn start_token(&mut self, pid: u32) -> Option<u64> {
            self.0
                .0
                .lock()
                .unwrap()
                .processes
                .get(&pid)
                .map(|(token, _)| *token)
        }

        fn live_process_group(
            &mut self,
            _shell_pid: u32,
            pid: u32,
            start_token: u64,
        ) -> Option<u32> {
            self.0
                .0
                .lock()
                .unwrap()
                .processes
                .get(&pid)
                .filter(|(token, _)| *token == start_token)
                .map(|(_, group)| *group)
        }
    }

    const SHELL_PID: u32 = 10;
    const XITA_WORKING_SCREEN: &str =
        "● 로그인 화면을 고쳤습니다\n\n╭──────╮\n│ ›    │\n╰──────╯\n gpt · ~/app";

    #[test]
    fn six_consecutive_misses_release_publishes_idle_with_process_exited() {
        let probe = FakeProbeHandle::with_agent_job("xita");
        let mut screen = FakeScreen::default();
        screen.write(XITA_WORKING_SCREEN, "⠋ 로그인 수정");
        let mut detector =
            AgentDetector::with_probe(SHELL_PID, false, Box::new(FakeProbe(probe.clone())));

        let mut now = Instant::now();
        assert_eq!(detector.tick(now, &mut screen), None); // acquisition + grace

        now += AGENT_STARTUP_GRACE_WINDOW + Duration::from_millis(100);
        // The tick that lands after the grace window only ends it; the next
        // tick reads the screen (herdr's loop `continue`s on grace expiry).
        assert_eq!(detector.tick(now, &mut screen), None);
        assert_eq!(
            detector.tick(now, &mut screen).map(|u| (u.state, u.process_exited)),
            Some((AgentState::Working, false))
        );

        // The agent process died while an unrecognized program (not the pane
        // shell) holds the foreground: the probes miss, and the confirmation
        // window keeps the agent for five misses.
        probe.unrecognized_job_in_front(&[20]);
        for miss in 1..AGENT_MISS_CONFIRMATION_ATTEMPTS {
            now += PROCESS_RECHECK_IDENTIFIED;
            assert_eq!(
                detector.tick(now, &mut screen),
                None,
                "miss {miss} must stay inside the confirmation window"
            );
            assert_eq!(detector.current(), (Some(Agent::Xita), AgentState::Working));
        }

        // Back at the shell prompt the release publishes the previous
        // agent's Idle with process_exited=true first (herdr
        // ReportProcessExit), before the next probe clears the pane.
        probe.shell_in_front(SHELL_PID);
        now += PROCESS_RECHECK_IDENTIFIED;
        assert_eq!(
            detector.tick(now, &mut screen),
            Some(DetectionUpdate {
                agent: Some(Agent::Xita),
                state: AgentState::Idle,
                visible_blocker: false,
                visible_working: false,
                process_exited: true,
            })
        );
        assert_eq!(detector.current(), (Some(Agent::Xita), AgentState::Idle));

        now += PROCESS_RECHECK_IDENTIFIED;
        assert_eq!(
            detector.tick(now, &mut screen).map(|u| (u.agent, u.state)),
            Some((None, AgentState::Unknown)),
            "the probe after the reported exit clears the agent"
        );
        assert_eq!(detector.current(), (None, AgentState::Unknown));
    }

    #[test]
    fn agent_startup_grace_holds_publishes_for_three_seconds() {
        let probe = FakeProbeHandle::with_agent_job("xita");
        let mut screen = FakeScreen::default();
        screen.write(XITA_WORKING_SCREEN, "⠋ 로그인 수정");
        let mut detector =
            AgentDetector::with_probe(SHELL_PID, false, Box::new(FakeProbe(probe)));

        let mut now = Instant::now();
        assert_eq!(detector.tick(now, &mut screen), None);
        assert_eq!(detector.next_delay(), TICK_IDENTIFIED);

        now += Duration::from_millis(1500);
        assert_eq!(detector.tick(now, &mut screen), None, "grace holds");

        now += Duration::from_secs(2);
        assert_eq!(
            detector.tick(now, &mut screen),
            None,
            "the grace-expiry tick reads nothing"
        );
        assert_eq!(
            detector.tick(now, &mut screen).map(|u| u.state),
            Some(AgentState::Working),
            "publishes once the grace ran out"
        );
    }

    #[test]
    fn first_acquisition_keeps_osc_evidence_replacement_clears_it() {
        let probe = FakeProbeHandle::with_agent_job("xita");
        let mut screen = FakeScreen::default();
        screen.write(XITA_WORKING_SCREEN, "⠋ 로그인 수정");
        let mut detector =
            AgentDetector::with_probe(SHELL_PID, false, Box::new(FakeProbe(probe.clone())));

        let mut now = Instant::now();
        detector.tick(now, &mut screen); // first acquisition
        assert_eq!(screen.osc_clears, 0, "first acquisition keeps OSC evidence");
        assert_eq!(screen.osc_title, "⠋ 로그인 수정");

        // The agent exits, then a different agent (claude) takes the pane.
        probe.replace_agent("claude");
        now += PROCESS_RECHECK_IDENTIFIED;
        detector.tick(now, &mut screen);
        assert!(screen.osc_clears >= 1, "agent change clears OSC evidence");
        assert_eq!(screen.osc_title, "");
    }

    /// Acquire the xita agent on a working screen and pass the startup grace.
    fn working_xita_detector(
        probe: &FakeProbeHandle,
        screen: &mut FakeScreen,
    ) -> (AgentDetector, Instant) {
        screen.write(XITA_WORKING_SCREEN, "⠋ 로그인 수정");
        let mut detector =
            AgentDetector::with_probe(SHELL_PID, false, Box::new(FakeProbe(probe.clone())));
        let mut now = Instant::now();
        assert_eq!(detector.tick(now, screen), None);
        now += AGENT_STARTUP_GRACE_WINDOW + Duration::from_millis(100);
        assert_eq!(detector.tick(now, screen), None);
        assert_eq!(
            detector.tick(now, screen).map(|u| u.state),
            Some(AgentState::Working)
        );
        (detector, now)
    }

    /// Ticks until a state publishes (pending idle confirmation included).
    fn next_published_state(
        detector: &mut AgentDetector,
        screen: &mut FakeScreen,
        now: &mut Instant,
    ) -> Option<AgentState> {
        for _ in 0..20 {
            *now += AGENT_PENDING_IDLE_RECHECK;
            if let Some(update) = detector.tick(*now, screen) {
                return Some(update.state);
            }
        }
        None
    }

    #[test]
    fn reported_state_wins_over_the_screen_reading() {
        let probe = FakeProbeHandle::with_agent_job("xita");
        let mut screen = FakeScreen::default();
        let (mut detector, mut now) = working_xita_detector(&probe, &mut screen);

        // The screen still reads as working; the hook says it waits for a person.
        screen.report(Some(AgentState::Blocked));
        assert_eq!(
            next_published_state(&mut detector, &mut screen, &mut now),
            Some(AgentState::Blocked)
        );

        // The hook reports the turn finished.
        screen.report(Some(AgentState::Idle));
        assert_eq!(
            next_published_state(&mut detector, &mut screen, &mut now),
            Some(AgentState::Idle)
        );
        assert_eq!(detector.current(), (Some(Agent::Xita), AgentState::Idle));

        // Once the report is cleared the screen reading decides again.
        screen.report(None);
        assert_eq!(
            next_published_state(&mut detector, &mut screen, &mut now),
            Some(AgentState::Working)
        );
    }

    #[test]
    fn process_exit_beats_and_expires_the_report() {
        let probe = FakeProbeHandle::with_agent_job("xita");
        let mut screen = FakeScreen::default();
        let (mut detector, mut now) = working_xita_detector(&probe, &mut screen);
        screen.report(Some(AgentState::Working));

        // The agent process is gone and the shell is back in front, without
        // any shell integration prompt mark.
        probe.unrecognized_job_in_front(&[20]);
        probe.shell_in_front(SHELL_PID);
        now += PROCESS_RECHECK_IDENTIFIED;
        assert_eq!(
            detector.tick(now, &mut screen).map(|u| (u.state, u.process_exited)),
            Some((AgentState::Idle, true))
        );
        assert_eq!(screen.reported, None, "the stale report expired");
    }

    #[test]
    fn suspending_the_agent_expires_the_report() {
        let probe = FakeProbeHandle::with_agent_job("xita");
        let mut screen = FakeScreen::default();
        let (mut detector, mut now) = working_xita_detector(&probe, &mut screen);
        screen.report(Some(AgentState::Blocked));

        // ^Z: the shell is in front while the agent process stays alive.
        probe.shell_in_front(SHELL_PID);
        now += PROCESS_RECHECK_IDENTIFIED;
        assert_eq!(detector.tick(now, &mut screen), None);
        assert_eq!(detector.current(), (Some(Agent::Xita), AgentState::Working));
        assert_eq!(screen.reported, None, "a resumed agent starts unreported");
    }

    /// An ssh tab: the local foreground is `ssh`, which no probe identifies.
    fn ssh_in_front(probe: &FakeProbeHandle) {
        probe.set_job(
            platform::ForegroundJob {
                process_group_id: 40,
                processes: vec![foreground_process_with_argv(40, "ssh", &["ssh", "dev-box"])],
            },
            40,
        );
    }

    #[test]
    fn a_named_report_makes_an_ssh_tab_that_agent_and_alerts_its_finish() {
        let probe = FakeProbeHandle::default();
        probe.shell_in_front(SHELL_PID);
        let mut screen = FakeScreen::default();
        let mut detector =
            AgentDetector::with_probe(SHELL_PID, false, Box::new(FakeProbe(probe.clone())));
        let mut alerts = crate::AlertTracker::new();
        let mut now = Instant::now();
        let mut step = |detector: &mut AgentDetector, screen: &mut FakeScreen, now: &mut Instant| {
            let mut last = None;
            for _ in 0..20 {
                *now += AGENT_PENDING_IDLE_RECHECK;
                if let Some(update) = detector.tick(*now, screen) {
                    let alert = alerts.observe(&update);
                    last = Some((update.agent, update.state, alert));
                }
            }
            last
        };
        step(&mut detector, &mut screen, &mut now);
        ssh_in_front(&probe);
        step(&mut detector, &mut screen, &mut now);

        // The remote hook reports with the agent's name.
        screen.report_named(Some(AgentState::Working), Some(Agent::Claude));
        assert_eq!(
            step(&mut detector, &mut screen, &mut now),
            Some((Some(Agent::Claude), AgentState::Working, None))
        );
        assert_eq!(detector.current(), (Some(Agent::Claude), AgentState::Working));

        screen.report_named(Some(AgentState::Idle), Some(Agent::Claude));
        assert_eq!(
            step(&mut detector, &mut screen, &mut now),
            Some((
                Some(Agent::Claude),
                AgentState::Idle,
                Some(crate::AlertKind::Finished)
            ))
        );

        // ssh ends: the shell is back in front and the remote report expires.
        probe.shell_in_front(SHELL_PID);
        assert_eq!(
            step(&mut detector, &mut screen, &mut now).map(|(agent, state, _)| (agent, state)),
            Some((None, AgentState::Unknown))
        );
        assert_eq!(screen.reported, None);
    }

    #[test]
    fn a_locally_identified_agent_wins_over_the_name_a_report_gives() {
        let probe = FakeProbeHandle::with_agent_job("xita");
        let mut screen = FakeScreen::default();
        let (mut detector, mut now) = working_xita_detector(&probe, &mut screen);
        screen.report_named(Some(AgentState::Blocked), Some(Agent::Codex));
        assert_eq!(
            next_published_state(&mut detector, &mut screen, &mut now),
            Some(AgentState::Blocked)
        );
        assert_eq!(detector.current(), (Some(Agent::Xita), AgentState::Blocked));
    }

    #[test]
    fn report_without_an_identified_agent_is_ignored() {
        let probe = FakeProbeHandle::default();
        probe.shell_in_front(SHELL_PID);
        let mut screen = FakeScreen::default();
        screen.report(Some(AgentState::Working));
        let mut detector =
            AgentDetector::with_probe(SHELL_PID, false, Box::new(FakeProbe(probe)));

        assert_eq!(
            detector.tick(Instant::now(), &mut screen).map(|u| (u.agent, u.state)),
            Some((None, AgentState::Unknown))
        );
    }

    #[test]
    fn restored_detector_starts_idle_with_pending_restore_probe() {
        let probe = FakeProbeHandle::default();
        probe.shell_in_front(SHELL_PID);
        let mut screen = FakeScreen::default();
        let mut detector =
            AgentDetector::with_probe(SHELL_PID, true, Box::new(FakeProbe(probe)));

        assert_eq!(detector.current(), (None, AgentState::Idle));
        assert_eq!(detector.next_delay(), TICK_UNIDENTIFIED);
        // herdr restored panes start Idle; a shell-only screen still reads and
        // publishes Unknown (the app side starts Unknown, so nothing fires).
        assert_eq!(
            detector.tick(Instant::now(), &mut screen),
            Some(DetectionUpdate {
                agent: None,
                state: AgentState::Unknown,
                visible_blocker: false,
                visible_working: false,
                process_exited: false,
            })
        );
        assert_eq!(detector.current(), (None, AgentState::Unknown));
    }

    /// Installs a synthetic codex manifest: working (visible) and a plain
    /// idle without visible evidence, for the pending-idle confirmation.
    fn install_codex_working_plain_idle() {
        install_test_manifest(
            Agent::Codex,
            r#"
id = "codex"

[[rules]]
id = "working"
state = "working"
priority = 10
visible_working = true
contains = ["working-marker"]

[[rules]]
id = "idle"
state = "idle"
priority = 5
contains = ["idle-marker"]
"#,
        );
    }

    fn codex_detector() -> (AgentDetector, FakeScreen) {
        let probe = FakeProbeHandle::with_agent_job("codex");
        let screen = FakeScreen::default();
        (
            AgentDetector::with_probe(SHELL_PID, false, Box::new(FakeProbe(probe))),
            screen,
        )
    }

    #[test]
    fn working_to_plain_idle_publishes_only_after_three_confirmations() {
        let _guard = TEST_MANIFEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        install_codex_working_plain_idle();

        let (mut detector, mut screen) = codex_detector();
        let mut now = Instant::now();

        detector.tick(now, &mut screen); // acquisition + grace
        now += AGENT_STARTUP_GRACE_WINDOW + Duration::from_millis(100);
        detector.tick(now, &mut screen); // grace-expiry tick
        screen.write("working-marker", "");
        assert_eq!(
            detector.tick(now, &mut screen).map(|u| u.state),
            Some(AgentState::Working)
        );

        screen.write("idle-marker", "");
        // 100 ms rechecks; the first three reads hold Working (the first call
        // starts the hold, the next two confirm).
        for hold in 0..3 {
            now += AGENT_PENDING_IDLE_RECHECK;
            assert_eq!(
                detector.tick(now, &mut screen),
                None,
                "plain idle hold {hold}"
            );
            assert_eq!(detector.next_delay(), AGENT_PENDING_IDLE_RECHECK);
        }
        now += AGENT_PENDING_IDLE_RECHECK;
        assert_eq!(
            detector.tick(now, &mut screen).map(|u| u.state),
            Some(AgentState::Idle)
        );

        restore_bundled_manifest(Agent::Codex);
    }

    #[test]
    fn working_to_plain_idle_publishes_at_the_700ms_cap() {
        let _guard = TEST_MANIFEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        install_codex_working_plain_idle();

        let (mut detector, mut screen) = codex_detector();
        let mut now = Instant::now();

        detector.tick(now, &mut screen);
        now += AGENT_STARTUP_GRACE_WINDOW + Duration::from_millis(100);
        detector.tick(now, &mut screen); // grace-expiry tick
        screen.write("working-marker", "");
        assert_eq!(
            detector.tick(now, &mut screen).map(|u| u.state),
            Some(AgentState::Working)
        );

        screen.write("idle-marker", "");
        // The first read starts the hold; a tick 800 ms later passes the cap
        // without the three 100 ms confirmations.
        now += AGENT_PENDING_IDLE_RECHECK;
        assert_eq!(detector.tick(now, &mut screen), None);
        now += Duration::from_millis(800);
        assert_eq!(
            detector.tick(now, &mut screen).map(|u| u.state),
            Some(AgentState::Idle),
            "the 700 ms cap ends the hold without confirmations"
        );

        restore_bundled_manifest(Agent::Codex);
    }

    /// Installs a synthetic codex manifest with a visible blocker, for the
    /// stable blocked refresh.
    fn install_codex_visible_blocker() {
        install_test_manifest(
            Agent::Codex,
            r#"
id = "codex"

[[rules]]
id = "blocked"
state = "blocked"
priority = 10
visible_blocker = true
contains = ["blocked-marker"]
"#,
        );
    }

    #[test]
    fn stable_blocked_state_refreshes_every_800ms() {
        let _guard = TEST_MANIFEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        install_codex_visible_blocker();

        let (mut detector, mut screen) = codex_detector();
        let mut now = Instant::now();

        detector.tick(now, &mut screen);
        now += AGENT_STARTUP_GRACE_WINDOW + Duration::from_millis(100);
        detector.tick(now, &mut screen); // grace-expiry tick
        screen.write("blocked-marker", "");
        let published = detector.tick(now, &mut screen).expect("blocked publishes");
        assert_eq!(published.state, AgentState::Blocked);
        assert!(published.visible_blocker);

        // An unchanged blocked state republishes only after the 800 ms
        // stable-visible-signal refresh window.
        now += Duration::from_millis(300);
        assert_eq!(detector.tick(now, &mut screen), None);

        now += Duration::from_millis(600);
        let refreshed = detector.tick(now, &mut screen).expect("refresh due");
        assert_eq!(refreshed.state, AgentState::Blocked);
        assert!(refreshed.visible_blocker);

        restore_bundled_manifest(Agent::Codex);
    }
}
