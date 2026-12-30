// Derived from herdr v0.9.5 (2ecf19a) src/app/actions.rs (the state-change
// notification rule), src/server/headless/notifications.rs and
// src/beamlink/alerts.rs, Apache-2.0.
// Modified by BeamLink: the pure transition rule as a tracker over
// DetectionUpdate; herdr's app-level toast/sound/workspace plumbing is not
// ported, and the BeamLink alert channel lives in blt-runtime.

use crate::detect::{agent_label, Agent, AgentState};
use crate::detector::DetectionUpdate;

/// herdr `ToastKind` for agent transitions, on the wire as
/// `agent.alert` kinds `finished` / `needs_attention`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertKind {
    /// An agent went from working (or blocked) to idle.
    Finished,
    /// An agent is waiting for the person (approval, question).
    NeedsAttention,
}

/// herdr `is_background_completion_transition` + `notification_toast_for_
/// state_change` with the active tab never suppressing (BeamLink forwards
/// every alert to the host, which decides by app focus).
fn alert_kind_for_state_change(
    prev_state: AgentState,
    new_state: AgentState,
) -> Option<AlertKind> {
    if new_state == prev_state {
        return None;
    }

    match new_state {
        AgentState::Blocked => Some(AlertKind::NeedsAttention),
        AgentState::Idle
            if matches!(prev_state, AgentState::Working | AgentState::Blocked) =>
        {
            Some(AlertKind::Finished)
        }
        _ => None,
    }
}

/// Pure transition rule over the detector's updates (herdr
/// `PaneStateUpdate::suppress_completion` + `notification_toast_for_pane_
/// state_update`). Call `observe` on every `DetectionUpdate`.
#[derive(Debug)]
pub struct AlertTracker {
    previous_state: AgentState,
    agent: Option<Agent>,
    /// herdr `agent_process_acquisition_pending`: the first Idle right after
    /// an agent process is acquired is not a completion the person awaits.
    acquisition_pending: bool,
}

impl AlertTracker {
    pub fn new() -> Self {
        Self {
            previous_state: AgentState::Unknown,
            agent: None,
            acquisition_pending: false,
        }
    }

    /// herdr `AppEvent::AgentProcessDetected`: an agent process was acquired.
    /// The first Idle after this is suppressed unless it reports the exit.
    /// The runtime calls this when it can see a process re-acquisition the
    /// updates alone cannot (same-kind replacement).
    pub fn note_agent_process_detected(&mut self, agent: Agent) {
        self.agent = Some(agent);
        self.acquisition_pending = true;
    }

    pub fn observe(&mut self, update: &DetectionUpdate) -> Option<AlertKind> {
        if update.agent.is_some_and(|agent| Some(agent) != self.agent) {
            // AgentProcessDetected: a new agent process starts an acquisition.
            self.agent = update.agent;
            self.acquisition_pending = true;
        }
        if update.agent.is_none() && self.agent.is_some() {
            // The agent left the pane; herdr dropped pending notifications on
            // the agent label change.
            self.agent = None;
            self.acquisition_pending = false;
        }
        // herdr set_detected_state_with_screen_signals_at: a confirmed Working
        // report ends the acquisition window, so the agent's real finish still
        // alerts.
        if update.state == AgentState::Working {
            self.acquisition_pending = false;
        }
        // herdr finish_agent_process_acquisition: reaching Idle while the
        // acquisition is pending suppresses the completion toast, unless the
        // Idle reports the process exit.
        let reached_idle = self.acquisition_pending && update.state == AgentState::Idle;
        let suppress_completion = reached_idle && !update.process_exited;
        if reached_idle {
            self.acquisition_pending = false;
        }

        let kind = update
            .agent
            .and_then(|_| alert_kind_for_state_change(self.previous_state, update.state));
        self.previous_state = update.state;
        if suppress_completion {
            return None;
        }
        kind
    }
}

impl Default for AlertTracker {
    fn default() -> Self {
        Self::new()
    }
}

/// herdr `pane_agent_status`: the API status string for `agent.status`
/// (Idle+seen=false → "done", Idle+seen=true → "idle").
pub fn api_status(state: AgentState, seen: bool) -> &'static str {
    match (state, seen) {
        (AgentState::Idle, false) => "done",
        (AgentState::Idle, true) => "idle",
        (AgentState::Working, _) => "working",
        (AgentState::Blocked, _) => "blocked",
        (AgentState::Unknown, _) => "unknown",
    }
}

/// The alert title/body herdr built (herdr `forward_semantic_agent_transition`:
/// title `"{agent_label} {event_text}"`, body the notification context - for
/// BeamLink the caller-supplied pane label; empty means no body).
pub fn alert_text(kind: AlertKind, agent: Option<&Agent>, label: &str) -> (String, String) {
    let event_text = match kind {
        AlertKind::NeedsAttention => "needs attention",
        AlertKind::Finished => "finished",
    };
    let agent_label = agent.map(|agent| agent_label(*agent)).unwrap_or("agent");
    (format!("{agent_label} {event_text}"), label.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn update(agent: Option<Agent>, state: AgentState) -> DetectionUpdate {
        DetectionUpdate {
            agent,
            state,
            visible_blocker: false,
            visible_working: false,
            process_exited: false,
        }
    }

    #[test]
    fn same_state_transitions_do_not_alert() {
        let mut tracker = AlertTracker::new();
        assert_eq!(tracker.observe(&update(Some(Agent::Pi), AgentState::Working)), None);
        assert_eq!(tracker.observe(&update(Some(Agent::Pi), AgentState::Working)), None);
    }

    #[test]
    fn blocked_alerts_needs_attention() {
        let mut tracker = AlertTracker::new();
        assert_eq!(tracker.observe(&update(Some(Agent::Pi), AgentState::Working)), None);
        assert_eq!(
            tracker.observe(&update(Some(Agent::Pi), AgentState::Blocked)),
            Some(AlertKind::NeedsAttention)
        );
        // Unknown → Blocked also asks for attention.
        let mut tracker = AlertTracker::new();
        assert_eq!(
            tracker.observe(&update(Some(Agent::Pi), AgentState::Blocked)),
            Some(AlertKind::NeedsAttention)
        );
    }

    #[test]
    fn working_or_blocked_to_idle_alerts_finished() {
        let mut tracker = AlertTracker::new();
        tracker.observe(&update(Some(Agent::Pi), AgentState::Working));
        assert_eq!(
            tracker.observe(&update(Some(Agent::Pi), AgentState::Idle)),
            Some(AlertKind::Finished)
        );

        // A confirmed Working ends the acquisition window, so the finish
        // after a Blocked stretch still alerts.
        let mut tracker = AlertTracker::new();
        tracker.observe(&update(Some(Agent::Pi), AgentState::Working));
        tracker.observe(&update(Some(Agent::Pi), AgentState::Blocked));
        assert_eq!(
            tracker.observe(&update(Some(Agent::Pi), AgentState::Idle)),
            Some(AlertKind::Finished)
        );
    }

    #[test]
    fn first_idle_after_acquisition_is_suppressed() {
        // herdr first_idle_after_process_detection_is_not_completion: the
        // Idle that arrives while the acquisition is pending is suppressed.
        let mut tracker = AlertTracker::new();
        tracker.note_agent_process_detected(Agent::Pi);
        assert_eq!(tracker.observe(&update(Some(Agent::Pi), AgentState::Idle)), None);

        // A later normal turn still finishes (herdr
        // completion_guard_normal_turn_still_finishes): acquisition again,
        // confirmed Working clears the pending flag, the finish alerts.
        tracker.note_agent_process_detected(Agent::Pi);
        tracker.observe(&update(Some(Agent::Pi), AgentState::Working));
        tracker.observe(&update(Some(Agent::Pi), AgentState::Blocked));
        assert_eq!(
            tracker.observe(&update(Some(Agent::Pi), AgentState::Idle)),
            Some(AlertKind::Finished)
        );
    }

    #[test]
    fn process_exit_idle_alerts_finished_despite_pending_acquisition() {
        // Acquisition is still pending (no confirmed Working), the agent
        // blocked, and then the process exited: the Idle that reports the
        // exit is a completion herdr does not suppress.
        let mut tracker = AlertTracker::new();
        tracker.note_agent_process_detected(Agent::Pi);
        assert_eq!(
            tracker.observe(&update(Some(Agent::Pi), AgentState::Blocked)),
            Some(AlertKind::NeedsAttention)
        );
        let mut exit_idle = update(Some(Agent::Pi), AgentState::Idle);
        exit_idle.process_exited = true;
        assert_eq!(tracker.observe(&exit_idle), Some(AlertKind::Finished));

        // Without the exit flag the same transition stays suppressed (herdr
        // finish_agent_process_acquisition: no recent process exit).
        let mut tracker = AlertTracker::new();
        tracker.note_agent_process_detected(Agent::Pi);
        tracker.observe(&update(Some(Agent::Pi), AgentState::Blocked));
        assert_eq!(
            tracker.observe(&update(Some(Agent::Pi), AgentState::Idle)),
            None
        );
    }

    #[test]
    fn unknown_to_idle_is_not_a_completion() {
        let mut tracker = AlertTracker::new();
        assert_eq!(tracker.observe(&update(Some(Agent::Pi), AgentState::Idle)), None);
    }

    #[test]
    fn api_status_maps_the_herdr_states() {
        assert_eq!(api_status(AgentState::Idle, false), "done");
        assert_eq!(api_status(AgentState::Idle, true), "idle");
        assert_eq!(api_status(AgentState::Working, false), "working");
        assert_eq!(api_status(AgentState::Working, true), "working");
        assert_eq!(api_status(AgentState::Blocked, false), "blocked");
        assert_eq!(api_status(AgentState::Blocked, true), "blocked");
        assert_eq!(api_status(AgentState::Unknown, false), "unknown");
        assert_eq!(api_status(AgentState::Unknown, true), "unknown");
    }

    #[test]
    fn alert_text_uses_the_herdr_title_shape() {
        assert_eq!(
            alert_text(AlertKind::Finished, Some(&Agent::Xita), "project"),
            ("xita finished".to_string(), "project".to_string())
        );
        assert_eq!(
            alert_text(AlertKind::NeedsAttention, Some(&Agent::Claude), ""),
            ("claude needs attention".to_string(), String::new())
        );
    }
}
