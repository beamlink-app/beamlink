//! SF Symbol 파이프라인(렌더 기반).
//!
//! AppKit 으로 심볼을 정한 크기로 비트맵에 그린 뒤 알파만 남겨 마스크로 캐시하고, 쓰는 쪽이
//! 고른 색을 입힌 gpui `RenderImage` 로 돌려준다. 같은 마스크로 흰 타일 글리프와 색 글리프를 모두
//! 그린다. 메인 스레드에서만 동작한다(AppKit 그리기).

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use gpui::{Pixels, RenderImage, Rgba, px};
use image::{Frame, RgbaImage};
use objc2::rc::autoreleasepool;
use objc2::{AnyThread, MainThreadMarker};
use objc2_app_kit::{
    NSBitmapImageRep, NSCompositingOperation, NSDeviceRGBColorSpace, NSGraphicsContext, NSImage,
    NSImageInterpolation, NSImageSymbolConfiguration, NSImageSymbolScale,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

/// `NSFont.Weight.regular`.
const WEIGHT_REGULAR: f64 = 0.0;

/// 색을 입힌 글리프와 논리 크기(pt).
#[derive(Clone, Debug)]
pub struct Glyph {
    pub image: Arc<RenderImage>,
    pub width: Pixels,
    pub height: Pixels,
}

struct Mask {
    width: u32,
    height: u32,
    logical: (f32, f32),
    alpha: Vec<u8>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    symbol: &'static str,
    point_size: u32,
    scale: u32,
}

type MaskCache = HashMap<Key, Option<Arc<Mask>>>;
type TintCache = HashMap<(Key, [u8; 4]), Arc<RenderImage>>;

thread_local! {
    static MASKS: RefCell<MaskCache> = RefCell::new(HashMap::new());
    static TINTED: RefCell<TintCache> = RefCell::new(HashMap::new());
}

/// `symbol` 을 `point_size` 로 그려 `color` 를 입힌다. `scale` 은 창 배율.
/// 심볼이 없거나 메인 스레드가 아니면 None.
pub fn tinted(symbol: &'static str, point_size: f32, color: Rgba, scale: f32) -> Option<Glyph> {
    let key = Key {
        symbol,
        point_size: point_size.to_bits(),
        scale: scale.to_bits(),
    };
    let mask = MASKS.with(|cache| {
        cache
            .borrow_mut()
            .entry(key.clone())
            .or_insert_with(|| rasterize(symbol, point_size, scale).map(Arc::new))
            .clone()
    })?;
    let rgba = channels(color);
    let image = TINTED.with(|cache| {
        cache
            .borrow_mut()
            .entry((key, rgba))
            .or_insert_with(|| Arc::new(compose(&mask, rgba)))
            .clone()
    });
    Some(Glyph {
        image,
        width: px(mask.logical.0),
        height: px(mask.logical.1),
    })
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "AppKit 크기를 검증한 뒤 gpui f32 좌표로 바꾼다"
)]
fn rasterize(symbol: &str, point_size: f32, scale: f32) -> Option<Mask> {
    MainThreadMarker::new()?;
    if !(point_size.is_finite() && point_size > 0.0 && point_size <= 256.0)
        || !(scale.is_finite() && (0.5..=8.0).contains(&scale))
    {
        return None;
    }
    autoreleasepool(|_| {
        let name = NSString::from_str(symbol);
        let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(&name, None)?;
        let config = NSImageSymbolConfiguration::configurationWithPointSize_weight_scale(
            f64::from(point_size),
            WEIGHT_REGULAR,
            NSImageSymbolScale::Medium,
        );
        let image = image.imageWithSymbolConfiguration(&config)?;
        let natural = image.size();
        /* 비트맵 크기·표시 크기
         * 변경 전 정책: 벡터를 반올림한 화소 칸(예 31.6px → 32px)에 늘려 그리고, 화면에는 AppKit 논리 크기로
         *   붙였다(비트맵 32px 를 31.6px 칸에 다시 줄여 그림).
         * 변경 후 정책: 캔버스는 올림한 화소, 벡터는 논리 크기×배율 그대로(늘리지 않고) 왼쪽 위에 그린다. 화면
         *   표시 크기 = 캔버스 화소 ÷ 배율이라 비트맵이 화면 화소에 1:1 로 놓인다.
         * 변경 이유: SwiftUI 는 심볼 벡터를 논리 크기 그대로 그린다. 반올림 칸에 늘려 그리면 글리프 크기가 최대
         *   반 화소 달라지고, 비트맵을 다른 크기 칸에 붙이면 gpui 가 선형 보간해 번졌다(2026-12-06).
         * 영향 범위: 모든 SF 심볼 이미지의 크기가 1 화소 안에서 바뀐다(가운데 정렬 위치도 그만큼). */
        let natural_w = natural.width * f64::from(scale);
        let natural_h = natural.height * f64::from(scale);
        let width = dimension(natural_w.ceil())?;
        let height = dimension(natural_h.ceil())?;
        // 아래가 원점인 좌표에서 왼쪽 위에 맞춘 칸.
        let bottom = f64::from(height) - natural_h;
        let alpha = render_rgba(&image, width, height, (0.0, bottom, natural_w, natural_h))?
            .chunks_exact(4)
            .map(|pixel| pixel[3])
            .collect();
        Some(Mask {
            width,
            height,
            logical: (
                (f64::from(width) / f64::from(scale)) as f32,
                (f64::from(height) / f64::from(scale)) as f32,
            ),
            alpha,
        })
    })
}

#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn dimension(value: f64) -> Option<u32> {
    (value.is_finite() && value > 0.0 && value <= 4096.0).then(|| value.round().max(1.0) as u32)
}

/// `image` 를 width×height 화소 캔버스의 칸(x, 아래에서 y, 폭, 높이, 모두 화소)에 그린다.
fn render_rgba(
    image: &NSImage,
    width: u32,
    height: u32,
    (draw_x, draw_y, draw_w, draw_h): (f64, f64, f64, f64),
) -> Option<Vec<u8>> {
    let bytes_per_row = usize::try_from(width).ok()?.checked_mul(4)?;
    let mut pixels = vec![0_u8; bytes_per_row.checked_mul(usize::try_from(height).ok()?)?];
    let mut planes = [
        pixels.as_mut_ptr(),
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        std::ptr::null_mut(),
    ];
    autoreleasepool(|_| {
        // SAFETY: planes[0] 은 width×height×4 바이트를 가리키고 rep 는 이 클로저 안에서만 쓴다.
        let rep = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(),
                planes.as_mut_ptr(),
                isize::try_from(width).ok()?,
                isize::try_from(height).ok()?,
                8,
                4,
                true,
                false,
                NSDeviceRGBColorSpace,
                isize::try_from(bytes_per_row).ok()?,
                32,
            )
        }?;
        let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
        NSGraphicsContext::saveGraphicsState_class();
        NSGraphicsContext::setCurrentContext(Some(&context));
        context.setImageInterpolation(NSImageInterpolation::None);
        // AppKit 비트맵 좌표는 아래가 원점이다.
        image.drawInRect_fromRect_operation_fraction(
            NSRect::new(NSPoint::new(draw_x, draw_y), NSSize::new(draw_w, draw_h)),
            NSRect::ZERO,
            NSCompositingOperation::SourceOver,
            1.0,
        );
        NSGraphicsContext::restoreGraphicsState_class();
        Some(())
    })?;
    Some(pixels)
}

/// gpui `RenderImage` 는 BGRA 순서를 받는다.
fn compose(mask: &Mask, [r, g, b, a]: [u8; 4]) -> RenderImage {
    let mut buffer = RgbaImage::new(mask.width, mask.height);
    for (pixel, coverage) in buffer.pixels_mut().zip(&mask.alpha) {
        pixel.0 = [b, g, r, mul(*coverage, a)];
    }
    RenderImage::new([Frame::new(buffer)])
}

#[expect(clippy::cast_possible_truncation)]
fn mul(x: u8, y: u8) -> u8 {
    ((u16::from(x) * u16::from(y) + 127) / 255) as u8
}

#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn channels(color: Rgba) -> [u8; 4] {
    [color.r, color.g, color.b, color.a].map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alpha_multiply_bounds() {
        assert_eq!(mul(255, 255), 255);
        assert_eq!(mul(0, 255), 0);
        assert_eq!(mul(255, 128), 128);
    }

    #[test]
    fn compose_writes_bgra_with_coverage() {
        let mask = Mask {
            width: 2,
            height: 1,
            logical: (1.0, 0.5),
            alpha: vec![255, 0],
        };
        let image = compose(&mask, [10, 20, 30, 255]);
        let bytes = image.as_bytes(0).expect("frame 0");
        assert_eq!(&bytes[..8], &[30, 20, 10, 255, 30, 20, 10, 0]);
    }
}
