//! 워크스페이스 크기 체계. 모든 치수는 기준값 × 인터페이스 크기 배율.
//!
//! 기준 글자 크기 16 을 창의 rem 으로 두므로(배율을 곱해), 창의 rem 만 보면 지금 배율을 안다.

use gpui::{Pixels, Window, px};

/// rem 기준(배율 1 일 때).
pub const ROOT_TEXT_SIZE: f32 = 16.0;

/// 설정 `appearance.interface_size`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum InterfaceSize {
    #[default]
    Regular,
    Large,
    ExtraLarge,
    Huge,
}

impl InterfaceSize {
    pub const fn factor(self) -> f32 {
        match self {
            Self::Regular => 1.0,
            Self::Large => 1.12,
            Self::ExtraLarge => 1.24,
            Self::Huge => 1.40,
        }
    }

    /// 설정 파일 값(snake_case). 모르는 값은 None.
    pub fn from_key(key: &str) -> Option<Self> {
        Some(match key {
            "regular" => Self::Regular,
            "large" => Self::Large,
            "extra_large" => Self::ExtraLarge,
            "huge" => Self::Huge,
            _ => return None,
        })
    }

    pub const fn key(self) -> &'static str {
        match self {
            Self::Regular => "regular",
            Self::Large => "large",
            Self::ExtraLarge => "extra_large",
            Self::Huge => "huge",
        }
    }
}

/// 기준값(배율 1, pt). 이름은 쓰임새.
pub mod base {
    pub const FONT_MICRO: f32 = 8.0;
    pub const FONT_XS: f32 = 9.0;
    pub const FONT_CAPTION: f32 = 10.0;
    pub const FONT_FOOTNOTE: f32 = 11.0;
    pub const FONT_BODY: f32 = 12.0;
    pub const FONT_EMPHASIS: f32 = 13.0;
    pub const FONT_HEADLINE: f32 = 14.0;
    pub const FONT_TITLE: f32 = 15.0;
    pub const FONT_TITLE_LARGE: f32 = 16.0;
    pub const FONT_DISPLAY: f32 = 20.0;
    pub const FONT_HERO: f32 = 24.0;
    pub const FONT_MEGA: f32 = 28.0;

    pub const LINE_FIELD: f32 = 18.0;
    pub const LINE_COMPACT: f32 = 16.0;

    /// 간격 1~10 단계.
    pub const SPACING: [f32; 10] = [2.0, 4.0, 6.0, 8.0, 10.0, 12.0, 16.0, 20.0, 24.0, 32.0];

    pub const ICON_XS: f32 = 10.0;
    pub const ICON_SM: f32 = 12.0;
    pub const ICON_MD: f32 = 14.0;
    pub const ICON_LG: f32 = 16.0;
    pub const ICON_XL: f32 = 20.0;
    pub const ICON_XXL: f32 = 28.0;

    pub const CONTROL_SMALL: f32 = 20.0;
    pub const CONTROL_MEDIUM: f32 = 24.0;
    pub const CONTROL_LARGE: f32 = 32.0;
    pub const RESIZE_HANDLE_HIT: f32 = 10.0;

    pub const RADIUS_SM: f32 = 4.0;
    pub const RADIUS_MD: f32 = 6.0;
    pub const RADIUS_LG: f32 = 8.0;
    pub const RADIUS_XL: f32 = 10.0;

    pub const SIDEBAR_COLLAPSED: f32 = 44.0;
    pub const SIDEBAR_EXPANDED: f32 = 270.0;
    pub const SIDEBAR_MIN: f32 = 180.0;
    pub const SIDEBAR_MAX: f32 = 480.0;

    pub const TAB_BAR: f32 = 28.0;
    pub const HEADER: f32 = 36.0;
    pub const TITLE_BAR: f32 = 32.0;
    pub const STATUS_BAR: f32 = 28.0;

    pub const TRAFFIC_LIGHTS: f32 = 75.0;
    pub const NAVIGATION_ARROWS: f32 = 78.0;
}

/// 배율을 쥔 크기 계산기.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sizes {
    factor: f32,
}

impl Sizes {
    pub const fn new(factor: f32) -> Self {
        Self { factor }
    }

    pub const fn of(size: InterfaceSize) -> Self {
        Self::new(size.factor())
    }

    /// 창의 rem 에서 배율을 읽는다.
    pub fn of_window(window: &Window) -> Self {
        Self::new(f32::from(window.rem_size()) / ROOT_TEXT_SIZE)
    }

    /// 창의 rem 을 이 배율로 맞춘다(`.rem` 단위 글자·여백이 함께 커진다).
    pub fn apply(&self, window: &mut Window) {
        window.set_rem_size(self.px(ROOT_TEXT_SIZE));
    }

    pub const fn factor(&self) -> f32 {
        self.factor
    }

    /// 배율을 한 번 더 곱한다(확대 미리보기 등).
    #[must_use]
    pub const fn scaled_by(&self, extra: f32) -> Self {
        Self::new(self.factor * extra)
    }

    pub fn px(&self, base: f32) -> Pixels {
        px(base * self.factor)
    }

    /// 간격 단계(1~10).
    pub fn spacing(&self, step: usize) -> Pixels {
        self.px(base::SPACING[step.clamp(1, 10) - 1])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regular_keeps_base_values_and_others_multiply() {
        let regular = Sizes::of(InterfaceSize::Regular);
        assert_eq!(regular.px(base::TITLE_BAR), px(32.0));
        assert_eq!(regular.spacing(1), px(2.0));
        assert_eq!(regular.spacing(10), px(32.0));
        assert_eq!(Sizes::new(2.0).px(base::TITLE_BAR), px(64.0));
        assert_eq!(Sizes::new(2.0).scaled_by(1.5), Sizes::new(3.0));
        assert_eq!(
            Sizes::of(InterfaceSize::Huge).factor().to_bits(),
            1.40_f32.to_bits()
        );
    }

    #[test]
    fn interface_size_keys_round_trip() {
        for size in [
            InterfaceSize::Regular,
            InterfaceSize::Large,
            InterfaceSize::ExtraLarge,
            InterfaceSize::Huge,
        ] {
            assert_eq!(InterfaceSize::from_key(size.key()), Some(size));
        }
        assert_eq!(InterfaceSize::from_key("tiny"), None);
        assert_eq!(InterfaceSize::Large.factor(), 1.12);
        assert_eq!(InterfaceSize::ExtraLarge.factor(), 1.24);
    }
}
