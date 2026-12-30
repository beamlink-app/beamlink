//! 워크스페이스 UI 색 — 터미널 색 구성에서 유도한다(단일 출처).
//!
//! 전경을 투명도만 바꿔 흐린 글자·면·hover 를 만들고, 경계선만 배경 위에 미리 섞어 불투명으로
//! 둔다. 강조색은 palette 4, 경고 3, 위험 1, 추가 2, hunk 6. 없으면 정해 둔 기본값.

use gpui::{Hsla, Rgba};

use super::scheme::{TerminalScheme, luminance};

const DEFAULT_BACKGROUND: u32 = 0x19171f;
const DEFAULT_FOREGROUND: u32 = 0xc9c2d9;
const DEFAULT_ACCENT: u32 = 0xc370d3;
const DEFAULT_WARNING: u32 = 0xe0af68;
const DEFAULT_DANGER: u32 = 0xec4899;
const DEFAULT_ADDED: u32 = 0x22c55e;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Appearance {
    Light,
    Dark,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UiColors {
    pub bg: Hsla,
    pub fg: Hsla,
    /// 보조 글자(전경 65%).
    pub fg_muted: Hsla,
    /// 더 흐린 글자(40%).
    pub fg_dim: Hsla,
    /// 살짝 뜬 면(8%).
    pub surface: Hsla,
    /// 불투명 경계선(전경 12% 를 배경에 섞음).
    pub border: Hsla,
    pub hover: Hsla,
    pub accent: Hsla,
    pub accent_soft: Hsla,
    /// 강조색 위 글자(밝으면 검정, 아니면 흰색).
    pub on_accent: Hsla,
    pub warning: Hsla,
    pub danger: Hsla,
    /// 모달 뒤 가림막.
    pub backdrop: Hsla,
    pub diff_added: Hsla,
    pub diff_removed: Hsla,
    pub diff_hunk: Hsla,
}

fn alpha(color: Rgba, a: f32) -> Rgba {
    Rgba { a, ..color }
}

/// `top` 을 그 투명도대로 `bottom` 위에 얹은 불투명 색.
pub fn over(top: Hsla, bottom: Hsla) -> Hsla {
    let (t, b): (Rgba, Rgba) = (top.into(), bottom.into());
    let channel = |x: f32, y: f32| x * t.a + y * (1.0 - t.a);
    Rgba {
        r: channel(t.r, b.r),
        g: channel(t.g, b.g),
        b: channel(t.b, b.b),
        a: 1.0,
    }
    .into()
}

/// 그 색 위에서 읽히는 글자색.
pub fn readable_on(color: Rgba) -> Rgba {
    gpui::rgb(if luminance(color) > 0.6 {
        0x000000
    } else {
        0xffffff
    })
}

impl UiColors {
    pub fn from_scheme(scheme: &TerminalScheme) -> Self {
        let bg = scheme.background.unwrap_or(gpui::rgb(DEFAULT_BACKGROUND));
        let fg = scheme.foreground.unwrap_or(gpui::rgb(DEFAULT_FOREGROUND));
        let accent = scheme.color(4).unwrap_or(gpui::rgb(DEFAULT_ACCENT));
        let danger = scheme.color(1).unwrap_or(gpui::rgb(DEFAULT_DANGER));
        Self {
            bg: bg.into(),
            fg: fg.into(),
            fg_muted: alpha(fg, 0.65).into(),
            fg_dim: alpha(fg, 0.4).into(),
            surface: alpha(fg, 0.08).into(),
            border: over(alpha(fg, 0.12).into(), bg.into()),
            hover: alpha(fg, 0.06).into(),
            accent: accent.into(),
            accent_soft: alpha(accent, 0.1).into(),
            on_accent: readable_on(accent).into(),
            warning: scheme.color(3).unwrap_or(gpui::rgb(DEFAULT_WARNING)).into(),
            danger: danger.into(),
            backdrop: gpui::hsla(0.0, 0.0, 0.0, 0.3),
            diff_added: scheme.color(2).unwrap_or(gpui::rgb(DEFAULT_ADDED)).into(),
            diff_removed: danger.into(),
            diff_hunk: scheme.color(6).unwrap_or(accent).into(),
        }
    }

    pub fn appearance(&self) -> Appearance {
        if self.bg.l >= 0.5 {
            Appearance::Light
        } else {
            Appearance::Dark
        }
    }

    /// 활성 탭처럼 배경에서 떠 보이는 면(불투명).
    pub fn raised(&self) -> Hsla {
        over(self.surface, self.bg)
    }

    /// 사이드바처럼 배경보다 가라앉은 면: 밝은 테마는 3%, 어두운 테마는 10% 검정.
    pub fn sunken(&self) -> Hsla {
        let shade = if self.bg.l > 0.5 { 0.03 } else { 0.1 };
        over(gpui::hsla(0.0, 0.0, 0.0, shade), self.bg)
    }

    pub fn fg_with_alpha(&self, a: f32) -> Hsla {
        Hsla { a, ..self.fg }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_themes() -> Vec<UiColors> {
        [
            (0x19171f, 0xc9c2d9),
            (0xffffff, 0x1a1a1a),
            (0xfaf9f5, 0x3d3929),
        ]
        .into_iter()
        .map(|(bg, fg)| {
            UiColors::from_scheme(&TerminalScheme {
                background: Some(gpui::rgb(bg)),
                foreground: Some(gpui::rgb(fg)),
                ..TerminalScheme::default()
            })
        })
        .collect()
    }

    #[test]
    fn sunken_panels_read_darker_and_apart_from_tabs_and_borders() {
        for colors in sample_themes() {
            let sunken = colors.sunken().l;
            assert!(sunken < colors.bg.l);
            assert!((sunken - colors.raised().l).abs() > 0.02);
            assert!((sunken - colors.border.l).abs() > 0.04);
        }
    }

    #[test]
    fn defaults_and_palette_slots() {
        let plain = UiColors::from_scheme(&TerminalScheme::default());
        assert_eq!(plain.bg, Hsla::from(gpui::rgb(DEFAULT_BACKGROUND)));
        assert_eq!(plain.accent, Hsla::from(gpui::rgb(DEFAULT_ACCENT)));
        assert_eq!(plain.diff_hunk, plain.accent);
        assert_eq!(plain.diff_removed, plain.danger);
        assert_eq!(plain.appearance(), Appearance::Dark);
        assert_eq!(plain.fg_muted.a, 0.65);
        assert_eq!(plain.border.a, 1.0);
        let scheme = TerminalScheme::parse("palette = 4=#ffffff\npalette = 6=#00ff00\n");
        let colors = UiColors::from_scheme(&scheme);
        assert_eq!(colors.on_accent, Hsla::from(gpui::rgb(0x000000)));
        assert_eq!(colors.diff_hunk, Hsla::from(gpui::rgb(0x00ff00)));
    }

    #[test]
    fn mixing_is_plain_source_over() {
        let mixed: Rgba = over(gpui::hsla(0.0, 0.0, 1.0, 0.5), gpui::rgb(0x000000).into()).into();
        assert!((mixed.r - 0.5).abs() < 1e-3 && mixed.a == 1.0);
        assert_eq!(readable_on(gpui::rgb(0x202020)), gpui::rgb(0xffffff));
    }
}
