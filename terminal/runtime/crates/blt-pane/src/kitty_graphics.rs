// Derived from herdr v0.9.5 (2ecf19a) src/kitty_graphics.rs, Apache-2.0.
// Modified by BeamLink: only the process-wide enable flag (no image transfer to clients).
use std::sync::atomic::{AtomicBool, Ordering};

/// herdr's `config.kitty_graphics_enabled()`: when on, `render` blanks Kitty
/// Unicode placeholder cells and Kitty graphics writes get a short redraw
/// settle. Off by default, like herdr.
static KITTY_GRAPHICS_ENABLED: AtomicBool = AtomicBool::new(false);

pub fn set_enabled(enabled: bool) {
    KITTY_GRAPHICS_ENABLED.store(enabled, Ordering::Release);
}

pub fn is_enabled() -> bool {
    KITTY_GRAPHICS_ENABLED.load(Ordering::Acquire)
}
