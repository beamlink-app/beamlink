//! 입력 칸(`text_field`) 기본색. 화면에서 잰 값이다. 그 밖의 색은 워크스페이스 테마가 정한다.

use gpui::{App, Global, Rgba, WindowAppearance};

/// 외관별 색.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    /// 강조색(입력 칸 선택 영역).
    pub accent: Rgba,
    /// 입력 칸 자리 글(NSColor.placeholderTextColor).
    pub placeholder_text: Rgba,
}

pub const LIGHT: Palette = Palette {
    accent: hex(0x1F77FF),
    placeholder_text: hex(0xBFBFBF),
};

pub const DARK: Palette = Palette {
    accent: hex(0x1666E0),
    placeholder_text: hex(0x575757),
};

/// 현재 외관 팔레트. gpui Global 로 둔다.
#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub palette: Palette,
}

impl Global for Theme {}

impl Theme {
    pub fn for_appearance(appearance: WindowAppearance) -> Self {
        let palette = match appearance {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => DARK,
            WindowAppearance::Light | WindowAppearance::VibrantLight => LIGHT,
        };
        Self { palette }
    }

    /// 앱 외관으로 Global 을 설정하고, 바뀐 경우 true.
    pub fn sync(cx: &mut App) -> bool {
        let next = Self::for_appearance(cx.window_appearance());
        let changed = cx
            .try_global::<Self>()
            .is_none_or(|current| current.palette != next.palette);
        if changed {
            cx.set_global(next);
        }
        changed
    }
}

pub fn palette(cx: &App) -> Palette {
    cx.global::<Theme>().palette
}

const fn hex(value: u32) -> Rgba {
    Rgba {
        r: ((value >> 16) & 0xFF) as f32 / 255.0,
        g: ((value >> 8) & 0xFF) as f32 / 255.0,
        b: (value & 0xFF) as f32 / 255.0,
        a: 1.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::rgb;

    #[test]
    fn hex_matches_gpui_rgb() {
        assert_eq!(hex(0xF2F1F0), rgb(0xF2F1F0));
        assert_eq!(hex(0x115EAE), rgb(0x115EAE));
    }

    #[test]
    fn appearance_picks_palette() {
        assert_eq!(
            Theme::for_appearance(WindowAppearance::Light).palette,
            LIGHT
        );
        assert_eq!(
            Theme::for_appearance(WindowAppearance::VibrantDark).palette,
            DARK
        );
    }
}
