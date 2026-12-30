//! BeamLink agent detection. See docs/terminal-workspace/ENGINE.md.
//!
//! Derived from herdr v0.9.5 (2ecf19a), Apache-2.0: screen manifests, the
//! detection state machine and the macOS process probes. Lifecycle hooks are
//! not ported (none installed on this machine; BeamLink never installed them).

pub mod platform;

mod agent_detection;
mod alerts;
mod background_agent;
pub mod detect;
mod detector;
mod state;

pub use alerts::{alert_text, api_status, AlertKind, AlertTracker};
pub use detect::{
    agent_label, detect_agent_with_osc, identify_agent, identify_agent_in_job, parse_agent_label,
    Agent, AgentDetection, AgentState,
};
pub use detector::{
    AgentDetector, DetectionUpdate, PlatformProcessProbe, ProcessProbe, ReportedStatus,
    ScreenSource,
};
