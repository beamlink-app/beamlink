// Derived from herdr v0.9.5 (2ecf19a) src/protocol/mod.rs, Apache-2.0.
// Modified by BeamLink: only the frame types and the TerminalAnsi encoder are kept.
//! Shared wire protocol and presentation encoding code.

pub mod render_ansi;
mod wire;

pub use wire::*;
