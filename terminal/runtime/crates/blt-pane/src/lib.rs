// Derived from herdr v0.9.5 (2ecf19a) src/lib.rs, src/layout.rs (PaneId) and src/config.rs (DEFAULT_SCROLLBACK_LIMIT_BYTES), Apache-2.0.
// Modified by BeamLink: crate root of the pane core only.
//! BeamLink terminal pane core. See docs/terminal-workspace/ENGINE.md.
//!
//! [`PaneTerminal`] owns one libghostty-vt terminal behind one lock. The
//! runtime feeds PTY output with [`PaneTerminal::process_pty_bytes`] and writes
//! the returned `terminal_responses` back to the PTY in order, renders with
//! [`PaneTerminal::render`] / [`PaneTerminal::render_to_buffer`] (DEC 2026
//! render snapshot model), and reads modes, cursor, title and history from
//! the same object. A GUI raw tap is an output observer
//! ([`PaneTerminal::set_output_observer`]) called under the core lock.

// Kept from herdr's crate root: `crate::ghostty::…` paths in the ported files.
use ghostty_vt as ghostty;

// The types in this crate's API (`with_terminal`, `render`, mouse encoding), so
// callers use the same versions.
pub use crossterm;
pub use ghostty_vt;
pub use ratatui;

mod foreground;
pub mod input;
mod kitty_graphics;
pub mod pane;
pub mod protocol;
pub mod terminal_theme;
pub mod title;

pub use foreground::{
    set_foreground_job_probe, ForegroundJob, ForegroundJobProbe, ForegroundProcess,
};
pub use kitty_graphics::{
    is_enabled as kitty_graphics_enabled, set_enabled as set_kitty_graphics_enabled,
};
pub use pane::{
    GhosttyPaneTerminal, InputState, PaneResize, PaneTerminal, ProcessBytesResult,
    ReportedAgentState, ReportedStatus, ScrollMetrics, TerminalCompressionStep, TerminalCursorState,
    TerminalOutputEvent, TerminalOutputObserver, TerminalReadSnapshot, WheelRouting,
    MIN_PANE_COLS, MIN_PANE_ROWS,
};

/// herdr config.rs: default scrollback limit for a pane terminal
/// (`ghostty_vt::Terminal::new(cols, rows, max_scrollback)`).
pub const DEFAULT_SCROLLBACK_LIMIT_BYTES: usize = 10_000_000;

/// Pane identity used in log fields (herdr layout.rs `PaneId`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PaneId(u32);

impl PaneId {
    pub fn raw(self) -> u32 {
        self.0
    }

    pub fn from_raw(id: u32) -> Self {
        Self(id)
    }
}
