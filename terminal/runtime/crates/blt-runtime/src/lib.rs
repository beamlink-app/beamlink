//! BeamLink terminal runtime. See docs/terminal-workspace/ENGINE.md.
//!
//! Derived from herdr v0.9.5 (2ecf19a) src/beamlink/, Apache-2.0: the BLT1
//! protocol, dispatcher shape, GUI socket, scrollback persistence and the
//! parent watchdog are hers; the engine (herdr headless server) is replaced
//! by BeamLink sessions on blt-pane/blt-pty/blt-frame.

pub use ghostty_vt as ghostty;

pub mod beamlink;
