// Derived from herdr v0.9.5 (2ecf19a) src/terminal/state.rs, Apache-2.0.
// Modified by BeamLink: only stabilize_agent_detection and its test are kept -
// herdr's TerminalState (hook authority, sessions, managed agents) is not
// ported, and the detector owns the arbitration it used to feed.

use crate::detect::{AgentDetection, AgentState};

/// Screen detection currently maps straight onto the published state; kept as
/// herdr's seam so a stabilization policy can be added without touching the
/// detection loop.
pub(crate) fn stabilize_agent_detection(detection: AgentDetection) -> AgentState {
    detection.state
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stabilization_uses_raw_policy_state() {
        let detection = AgentDetection {
            state: AgentState::Idle,
            skip_state_update: false,
            visible_idle: false,
            visible_blocker: false,
            visible_working: false,
        };

        assert_eq!(stabilize_agent_detection(detection), AgentState::Idle);
    }
}
