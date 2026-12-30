// Derived from herdr v0.9.5 (2ecf19a) src/protocol/wire.rs, Apache-2.0.
// Modified by BeamLink: only the underline-style bits `render` packs into ratatui `Modifier`.
//
// `render` stores the SGR 4:n underline style (0 none, 1 single, 2 double,
// 3 curly, 4 dotted, 5 dashed) in the high nibble of the cell's ratatui
// `Modifier` bits, the way herdr's wire format carried it. A frame encoder reads
// it back with `underline_style_from_modifier(cell.modifier.bits())` and the
// plain flags with `modifier_without_underline_style`.

const UNDERLINE_STYLE_SHIFT: u16 = 12;
const UNDERLINE_STYLE_MASK: u16 = 0xF000;

/// Converts a ratatui `Modifier` bitmask to a u16 for wire transport.
pub fn modifier_to_u16(modifier: ratatui::style::Modifier) -> u16 {
    modifier.bits()
}

pub fn underline_style_from_modifier(modifier: u16) -> u8 {
    ((modifier & UNDERLINE_STYLE_MASK) >> UNDERLINE_STYLE_SHIFT) as u8
}

pub fn modifier_with_underline_style(
    modifier: ratatui::style::Modifier,
    underline_style: u8,
) -> ratatui::style::Modifier {
    let bits = modifier.bits() | ((u16::from(underline_style) & 0x0F) << UNDERLINE_STYLE_SHIFT);
    ratatui::style::Modifier::from_bits_retain(bits)
}

/// Converts a u16 back to a ratatui `Modifier` (herdr `u16_to_modifier`): the
/// plain flags without the underline style.
pub fn modifier_without_underline_style(val: u16) -> ratatui::style::Modifier {
    ratatui::style::Modifier::from_bits_truncate(val & !UNDERLINE_STYLE_MASK)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Modifier;

    #[test]
    fn underline_style_round_trips_without_touching_flags() {
        let modifier = modifier_with_underline_style(Modifier::BOLD | Modifier::UNDERLINED, 3);
        let bits = modifier_to_u16(modifier);
        assert_eq!(underline_style_from_modifier(bits), 3);
        assert_eq!(
            modifier_without_underline_style(bits),
            Modifier::BOLD | Modifier::UNDERLINED
        );
    }
}
