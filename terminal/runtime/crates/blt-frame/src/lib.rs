//! BeamLink terminal frame encoder. See docs/terminal-workspace/ENGINE.md.
//!
//! Turns a pane's rendered cell grid into the TerminalAnsi bytes herdr v0.9.5
//! sent to `terminal attach`/`observe` clients, byte for byte: the Android
//! client parses exactly that stream.
//!
//! Per link and render pass:
//!
//! 1. [`frame_from_buffer`] (or [`render_terminal_virtual`] +
//!    [`FrameData::from_ratatui_buffer_with_hyperlinks`]) builds the frame.
//! 2. [`LinkEncoder::encode`] diffs it against the link's last delivered
//!    frame. `None` means nothing to send.
//! 3. Delivered → [`LinkEncoder::commit`]. Slot still full →
//!    [`LinkEncoder::defer_render`], and [`LinkEncoder::take_deferred_render`]
//!    when the slot drains.

pub mod protocol;
mod render_stream;

pub use protocol::render_ansi::{frame_with_drawn_cursor, BlitEncoder, EncodedBlit};
pub use protocol::{
    color_to_u32, modifier_to_u16, modifier_with_underline_style, underline_style_from_modifier,
    CellData, CursorShapeParam, CursorState, FrameData, MAX_FRAME_SIZE,
};
pub use render_stream::{
    frame_from_buffer, frame_from_buffer_with_hyperlinks, render_terminal_virtual, CursorInput,
    EncodedFrame, LinkEncoder,
};

/// Largest frame herdr delivered (`MAX_FRAME_SIZE`, applied to the framed
/// `TerminalFrame` message); [`LinkEncoder::encode`] skips larger frames.
pub const MAX_FRAME_BYTES: usize = MAX_FRAME_SIZE;
