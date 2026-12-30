//! 떠 있는 것의 그림자. 툴팁·확대 틀은 `Floating`, 섬·모달은 `Modal`.
//! 밝은 배경에서는 같은 그림자가 더 진해 보여 몇 겹을 옅게 한다.

use gpui::{BoxShadow, Hsla};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Elevation {
    Floating,
    Modal,
}

/// (아래로 밀림, 번짐, 불투명도) 한 겹.
fn shade(drop: f32, blur: f32, opacity: f32) -> BoxShadow {
    BoxShadow {
        color: gpui::hsla(0.0, 0.0, 0.0, opacity),
        offset: gpui::point(gpui::px(0.0), gpui::px(drop)),
        blur_radius: gpui::px(blur),
        spread_radius: gpui::px(0.0),
    }
}

impl Elevation {
    pub fn shadows(self, background: Hsla) -> Vec<BoxShadow> {
        let light = background.l >= 0.5;
        let pick = |on_light: f32, on_dark: f32| if light { on_light } else { on_dark };
        match self {
            Self::Floating => vec![shade(2.0, 3.0, 0.12), shade(1.0, 0.0, pick(0.03, 0.06))],
            Self::Modal => vec![
                shade(2.0, 3.0, pick(0.06, 0.12)),
                shade(3.0, 6.0, pick(0.06, 0.08)),
                shade(6.0, 12.0, 0.04),
                shade(1.0, 0.0, pick(0.04, 0.12)),
            ],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layers_and_light_dark_opacity() {
        let dark = gpui::hsla(0.0, 0.0, 0.1, 1.0);
        let light = gpui::hsla(0.0, 0.0, 0.95, 1.0);
        let floating = Elevation::Floating.shadows(dark);
        assert_eq!(floating.len(), 2);
        assert_eq!(floating[1].color.a, 0.06);
        assert_eq!(Elevation::Floating.shadows(light)[1].color.a, 0.03);
        let modal = Elevation::Modal.shadows(light);
        assert_eq!(modal.len(), 4);
        assert_eq!(modal[2].blur_radius, gpui::px(12.0));
        assert_eq!(
            modal.iter().map(|s| s.color.a).collect::<Vec<_>>(),
            [0.06, 0.06, 0.04, 0.04]
        );
    }
}
