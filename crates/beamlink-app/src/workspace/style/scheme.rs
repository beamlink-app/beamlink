//! 터미널 색 구성 — Ghostty 설정 형식의 `key = value` 줄.
//!
//! 워크스페이스 UI 색은 이 구성 하나에서 유도한다([`super::colors`]). 읽는 키는 배경·전경·커서·
//! 선택 색과 `palette = N=#rrggbb` 뿐이고, 모르는 키·잘못된 값은 건너뛴다.

use std::collections::HashMap;

use gpui::Rgba;

/// 커서·선택 색: 직접 지정하거나 셀의 전경/배경을 따른다.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CellTint {
    Color(Rgba),
    CellForeground,
    CellBackground,
}

impl CellTint {
    fn read(value: &str) -> Option<Self> {
        match value {
            "cell-foreground" => Some(Self::CellForeground),
            "cell-background" => Some(Self::CellBackground),
            other => hex_color(other).map(Self::Color),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct TerminalScheme {
    pub background: Option<Rgba>,
    pub foreground: Option<Rgba>,
    pub cursor: Option<CellTint>,
    pub cursor_text: Option<CellTint>,
    pub selection_foreground: Option<CellTint>,
    pub selection_background: Option<CellTint>,
    /// ANSI·확장 색 번호 → 색.
    pub palette: HashMap<usize, Rgba>,
}

impl TerminalScheme {
    pub fn parse(text: &str) -> Self {
        let mut scheme = Self::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            match key.trim() {
                "background" => scheme.background = hex_color(value),
                "foreground" => scheme.foreground = hex_color(value),
                "cursor-color" => scheme.cursor = CellTint::read(value),
                "cursor-text" => scheme.cursor_text = CellTint::read(value),
                "selection-foreground" => scheme.selection_foreground = CellTint::read(value),
                "selection-background" => scheme.selection_background = CellTint::read(value),
                // `palette = 4=#7aa2f7`: 값 안에 또 `=` 가 있다.
                "palette" => {
                    if let Some((index, color)) = value.split_once('=')
                        && let Ok(index) = index.trim().parse::<usize>()
                        && let Some(color) = hex_color(color)
                    {
                        scheme.palette.insert(index, color);
                    }
                }
                _ => {}
            }
        }
        scheme
    }

    pub fn color(&self, index: usize) -> Option<Rgba> {
        self.palette.get(&index).copied()
    }
}

/// `#rrggbb` 또는 `rrggbb`(여섯 자리만).
pub fn hex_color(text: &str) -> Option<Rgba> {
    let digits = text.trim().trim_start_matches('#');
    if digits.len() != 6 {
        return None;
    }
    u32::from_str_radix(digits, 16).ok().map(gpui::rgb)
}

/// 사람 눈 기준 밝기(Rec. 709 가중치, 감마 보정 없음).
pub fn luminance(color: Rgba) -> f32 {
    0.2126 * color.r + 0.7152 * color.g + 0.0722 * color.b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_colors_tints_and_palette_lines() {
        let scheme = TerminalScheme::parse(
            "# comment\nbackground = #1a1b26\nforeground=c0caf5\ncursor-color = cell-foreground\n\
             selection-background = #283457\npalette = 4=#7aa2f7\npalette = 300=#zzzzzz\nfont-size = 13\n",
        );
        assert_eq!(scheme.background, Some(gpui::rgb(0x1a1b26)));
        assert_eq!(scheme.foreground, Some(gpui::rgb(0xc0caf5)));
        assert_eq!(scheme.cursor, Some(CellTint::CellForeground));
        assert_eq!(
            scheme.selection_background,
            Some(CellTint::Color(gpui::rgb(0x283457)))
        );
        assert_eq!(scheme.color(4), Some(gpui::rgb(0x7aa2f7)));
        assert_eq!(scheme.color(300), None);
        assert_eq!(scheme.palette.len(), 1);
    }

    #[test]
    fn only_six_digit_hex_is_a_color() {
        assert_eq!(hex_color(" #FFFFFF "), Some(gpui::rgb(0xffffff)));
        assert_eq!(hex_color("fff"), None);
        assert_eq!(hex_color("#12345678"), None);
        assert_eq!(hex_color("gggggg"), None);
    }
}
