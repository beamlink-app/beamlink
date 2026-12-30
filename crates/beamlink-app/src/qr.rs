//! 페어링 QR — Swift `QRCodeGenerator` 의 Rust 판.
//!
//! - 페이로드: beamlink-host `ConnectionPayload::gui_json`(sortedKeys, `port` 문자열,
//!   `tailscale_host` 없으면 키째 생략, `/` 는 `\/`). 폰이 스캔하는 와이어 계약이라 바이트를 바꾸지 않는다.
//! - 모듈 격자: beamlink-host `MacPairingEnvironment::qr_matrix` — Swift 와 같은 CoreImage
//!   `CIQRCodeGenerator`(오류 정정 M)라 마스크 선택까지 같다. 격자는 CI 출력 범위 그대로(1모듈 여백 포함).
//! - 픽셀: Swift 는 모듈당 12px 로 키우고 4모듈(48px) 흰 여백을 두른 이미지를 240pt 칸에
//!   보간 없이 맞춘다. 여기서는 그 12배 이미지를 기기 화소(240×배율)로 최근접 샘플링해 직접 그린다
//!   (gpui 가 다시 늘이며 번지지 않게). CoreGraphics `.none` 보간의 반올림과 같은지는 [미확인].
//! - Swift 결함은 재현하지 않는다: Swift 는 extent 원점을 -quiet 로 잡고 코드를 +quiet 로
//!   다시 옮겨, 주석의 "4모듈 중앙" 과 달리 실제로는 왼쪽·아래 8모듈, 오른쪽·위 0모듈(CI 여백 1만)에
//!   붙는다. 여기는 의도대로 4모듈 중앙. 2026-12-02 대조(/tmp/bl-qr/compare.swift, 페이로드 3종):
//!   격자는 같고 Rust 를 (+48,-48)px 밀면 Swift 와 불일치 화소 0, Rust 이미지는 CIDetector 로
//!   페이로드 그대로 해독됐다. PAR 픽셀 대조에서 QR 카드는 이 차이를 예외로 둔다.

use std::cell::RefCell;
use std::sync::Arc;

use beamlink_host::macos::MacPairingEnvironment;
use beamlink_host::pairing_qr::{ConnectionPayload, PairingEnvironment, QrMatrix};
use gpui::RenderImage;
use image::{Frame, RgbaImage};

/// 개요 페어링 카드의 QR 한 변(pt, ContentView.swift:337 `.frame(width: 240, height: 240)`).
/// 긴 JSON 페이로드를 폰 카메라가 읽으려면 200pt 아래로 줄이지 않는다.
pub const CARD_SIDE: f32 = 240.0;

/// Swift `QRCodeGenerator(scale: 12)`.
const MODULE_PX: usize = 12;
/// Swift 가 덧두르는 흰 여백(모듈 수).
const QUIET_MODULES: usize = 4;

/// GUI 페어링 QR 페이로드(Swift `connectionPayload`). `pairing_secret` 은 화면 QR 그림에만 넘긴다.
pub fn payload(
    name: &str,
    host: &str,
    tailscale_host: Option<&str>,
    port: u16,
    fingerprint: &str,
    pairing_secret: Option<&str>,
) -> String {
    ConnectionPayload {
        name: name.to_string(),
        host: host.to_string(),
        tailscale_host: tailscale_host.map(str::to_string),
        port: i64::from(port),
        fingerprint: fingerprint.to_string(),
        pairing_secret: pairing_secret.map(str::to_string),
    }
    .gui_json()
}

/// Swift 최종 이미지 한 변(px): (격자 + 여백 4모듈×2) × 12.
fn source_side(matrix: &QrMatrix) -> usize {
    (matrix.width + QUIET_MODULES * 2) * MODULE_PX
}

/// Swift 12배 이미지의 (sx, sy) 화소가 어두운지.
fn source_dark(matrix: &QrMatrix, sx: usize, sy: usize) -> bool {
    let quiet = QUIET_MODULES * MODULE_PX;
    if sx < quiet || sy < quiet {
        return false;
    }
    let (mx, my) = ((sx - quiet) / MODULE_PX, (sy - quiet) / MODULE_PX);
    mx < matrix.width && my < matrix.height && matrix.dark[my * matrix.width + mx]
}

/// 한 변 `side` 화소 BGRA 버퍼(흰 바탕·검은 모듈). 화소 중심을 원본에 최근접으로 대응시킨다.
fn render_bgra(matrix: &QrMatrix, side: usize) -> Vec<u8> {
    let src = source_side(matrix);
    let mut out = vec![255u8; side * side * 4];
    for y in 0..side {
        let sy = ((2 * y + 1) * src / (2 * side)).min(src - 1);
        for x in 0..side {
            let sx = ((2 * x + 1) * src / (2 * side)).min(src - 1);
            if source_dark(matrix, sx, sy) {
                let i = (y * side + x) * 4;
                out[i..i + 3].fill(0);
            }
        }
    }
    out
}

/// (페이로드, 기기 화소 한 변) → 이미지(실패면 None 도 기억).
type Cached = ((String, usize), Option<Arc<RenderImage>>);

thread_local! {
    /// 5초 갱신 타이머가 같은 값을 다시 그리지 않게 한다.
    static CACHE: RefCell<Option<Cached>> = const { RefCell::new(None) };
}

/// 페어링 QR 이미지(`side` pt × `scale`). 생성 실패면 None(Swift: 카드 대신 안내문).
pub fn image(payload: &str, side: f32, scale: f32) -> Option<Arc<RenderImage>> {
    let px = (side * scale).round().max(1.0) as usize;
    let key = (payload.to_string(), px);
    CACHE.with(|cache| {
        if let Some((cached_key, image)) = cache.borrow().as_ref()
            && *cached_key == key
        {
            return image.clone();
        }
        let image = MacPairingEnvironment.qr_matrix(payload).and_then(|matrix| {
            let buffer = RgbaImage::from_raw(px as u32, px as u32, render_bgra(&matrix, px))?;
            Some(Arc::new(RenderImage::new([Frame::new(buffer)])))
        });
        *cache.borrow_mut() = Some((key, image.clone()));
        image
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Swift JSONEncoder(.sortedKeys) 출력 바이트(필드·순서는 QRCodeGenerator.swift:51-88).
    #[test]
    fn payload_matches_swift_bytes_without_tailscale() {
        assert_eq!(
            payload("Mac", "192.168.0.2", None, 8484, "AA:BB", None),
            r#"{"fingerprint":"AA:BB","host":"192.168.0.2","name":"Mac","port":"8484","protocol":"beamlink","version":1}"#
        );
    }

    /// 1회용 비밀은 정렬 자리(`name` 과 `port` 사이)에 들어가고, 나머지 바이트는 비밀 없는 QR 과 같다.
    #[test]
    fn payload_puts_the_pairing_secret_in_sorted_place() {
        assert_eq!(
            payload(
                "Mac",
                "192.168.0.2",
                Some("100.90.0.5"),
                8484,
                "AA:BB",
                Some("s3cr-t_")
            ),
            r#"{"fingerprint":"AA:BB","host":"192.168.0.2","name":"Mac","pairing_secret":"s3cr-t_","port":"8484","protocol":"beamlink","tailscale_host":"100.90.0.5","version":1}"#
        );
    }

    #[test]
    fn payload_keeps_tailscale_in_sorted_place_and_escapes_slash() {
        assert_eq!(
            payload(
                "A/B \"Mac\"",
                "10.0.0.2",
                Some("100.90.0.5"),
                18484,
                "F",
                None
            ),
            r#"{"fingerprint":"F","host":"10.0.0.2","name":"A\/B \"Mac\"","port":"18484","protocol":"beamlink","tailscale_host":"100.90.0.5","version":1}"#
        );
    }

    fn matrix_2x2() -> QrMatrix {
        QrMatrix {
            width: 2,
            height: 2,
            dark: vec![true, false, false, true],
        }
    }

    #[test]
    fn source_side_is_twelve_times_matrix_plus_four_module_margin() {
        assert_eq!(source_side(&matrix_2x2()), (2 + 8) * 12);
    }

    #[test]
    fn render_at_source_size_keeps_modules_and_white_margin() {
        let m = matrix_2x2();
        let side = source_side(&m);
        let buf = render_bgra(&m, side);
        let at = |x: usize, y: usize| buf[(y * side + x) * 4];
        assert_eq!(at(0, 0), 255); // 여백
        assert_eq!(at(47, 47), 255); // 여백 끝
        assert_eq!(at(48, 48), 0); // 첫 모듈(어두움)
        assert_eq!(at(59, 59), 0);
        assert_eq!(at(60, 48), 255); // 둘째 모듈(밝음)
        assert_eq!(at(60, 60), 0); // (1,1) 어두움
        assert!(buf.chunks_exact(4).all(|p| p[3] == 255));
    }

    /// Swift 대조용 덤프: `QR_DUMP=<경로> cargo test -p beamlink-app -- --ignored dump_` 로
    /// 12배 원본 크기 이미지를 PPM(P6)으로 쓴다. 페이로드는 `QR_PAYLOAD`(없으면 고정 예시).
    #[test]
    #[ignore = "writes a file for the Swift pixel comparison"]
    fn dump_source_size_ppm() {
        let path = std::env::var("QR_DUMP").expect("QR_DUMP");
        let text = std::env::var("QR_PAYLOAD").unwrap_or_else(|_| {
            payload(
                "Mac",
                "192.168.0.2",
                Some("100.90.0.5"),
                8484,
                "AA:BB",
                None,
            )
        });
        let matrix = MacPairingEnvironment.qr_matrix(&text).expect("matrix");
        let side = source_side(&matrix);
        let bgra = render_bgra(&matrix, side);
        let mut out = format!("P6\n{side} {side}\n255\n").into_bytes();
        for p in bgra.chunks_exact(4) {
            out.extend_from_slice(&[p[2], p[1], p[0]]);
        }
        std::fs::write(path, out).expect("write");
    }

    #[test]
    fn render_downscaled_stays_binary() {
        let buf = render_bgra(&matrix_2x2(), 50);
        assert!(buf.chunks_exact(4).all(|p| p[0] == 0 || p[0] == 255));
    }

    /// testPairingQRCodeIsLargeAndNotOvercorrectedForPhoneScanning: 오류 정정 M, 240pt.
    /// 200바이트는 용량표상 L=v9(53), M=v10(57), Q=v12(65) 모듈 — CoreImage 출력은 1모듈 여백 포함.
    #[test]
    fn pairing_qr_uses_medium_correction_and_a_large_card() {
        let matrix = MacPairingEnvironment
            .qr_matrix(&"a".repeat(200))
            .expect("CoreImage QR generator");
        assert_eq!(matrix.width, 57 + 2);
        assert_eq!(CARD_SIDE, 240.0);
        const { assert!(CARD_SIDE >= 200.0) };
    }
}
