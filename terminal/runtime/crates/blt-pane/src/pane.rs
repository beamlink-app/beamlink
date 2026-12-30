// Derived from herdr v0.9.5 (2ecf19a) src/pane.rs, Apache-2.0.
// Modified by BeamLink: only the pane terminal modules, their re-exports, MIN_PANE_* and WheelRouting (no PaneRuntime/PTY/detection).
mod cursor;
mod input;
mod kitty_keyboard;
mod osc;
mod terminal;
mod xtgettcap;

#[cfg(test)]
pub(crate) use self::terminal::test_encode_key_for_app;
pub use self::terminal::{
    GhosttyPaneTerminal, InputState, PaneResize, PaneTerminal, ProcessBytesResult, ScrollMetrics,
    TerminalCompressionStep, TerminalCursorState, TerminalOutputEvent, TerminalOutputObserver,
    TerminalReadSnapshot,
};

/// Smallest pane herdr resizes to (`PaneRuntime::resize`, `PaneTerminal::resize_pane`).
pub const MIN_PANE_ROWS: u16 = 2;
pub const MIN_PANE_COLS: u16 = 4;

/// Agent state a program in the pane reported itself with the BeamLink status
/// signal (`ESC ] 7373 ; working|blocked|idle [; token=… ; agent=…] ST`).
/// Detection prefers it over the screen reading; see
/// docs/terminal-workspace/ENGINE.md "Reported agent state".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportedAgentState {
    Working,
    Blocked,
    Idle,
}

/// One unexpired BeamLink status signal: the state and, when the signal named
/// it (`agent=`), the agent. The name lets a pane with no locally identified
/// agent (an ssh tab) be treated as that agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportedStatus {
    pub state: ReportedAgentState,
    pub agent: Option<String>,
}

impl ReportedStatus {
    /// The agent name rule of the in-band signal (letters, digits, `-_.`, up to
    /// 64), for reports that arrive another way.
    pub fn checked_agent(name: &str) -> Option<String> {
        osc::valid_status_agent(name.as_bytes())
    }
}

/// Where a wheel event goes (herdr `PaneTerminal::wheel_routing`): reported to
/// the program as mouse buttons, sent as arrow keys on the alternate screen
/// (DECSET 1007), or scrolled in the host's scrollback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WheelRouting {
    HostScroll,
    MouseReport,
    AlternateScroll,
}
