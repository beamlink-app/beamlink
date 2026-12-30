// Derived from herdr v0.9.5 (2ecf19a) src/input/mouse.rs, Apache-2.0.
// Modified by BeamLink: only the pane mouse Position (host-terminal pixel geometry mapping is herdr client code).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Position {
    Cell { column: u16, row: u16 },
    Pixels { x: u32, y: u32 },
}
