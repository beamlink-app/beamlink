//! 가상 디스플레이 헬퍼 계약 — Swift
//! `Sources/VirtualDisplayHelper/VirtualDisplayHelper.swift` 와
//! `Sources/BeamLinkVirtualDisplay/VirtualDisplayManager.swift` 가 프로세스 사이에 주고받는 것.
//!
//! 이 lib 는 프레임워크를 부르지 않는다. 헬퍼 실행 파일(`VirtualDisplayHelper`, `src/bin/helper`)과
//! Host 매니저(`beamlink-host::virtual_display`)가 같은 인자 형식·state file 형식·stdout 줄·
//! EDID 값을 이 lib 하나로 같이 쓴다.
//!
//! 계약(바이트 단위 Swift 와 같음):
//! - 인자: `--count N`·`--width W`·`--height H`·`--sizes WxH,WxH`·`--state-file PATH`·
//!   `--help`/`-h`([`parse_options`]).
//! - stdout: 만든 디스플레이마다 `VD_DISPLAY_ID:<id>` 한 줄([`display_id_line`]), 클래스가
//!   없으면 `VD_ERROR:CGVirtualDisplay class not available`([`CLASS_MISSING_LINE`]) 뒤 종료 코드 1.
//! - state file: id 를 LF 로 이은 것(끝 LF 없음, 빈 목록이면 빈 파일 — [`state_file_content`]).
//! - stderr: 진단 문구([`log`] 함수들).

use std::time::Duration;

/// 기본 크기(Swift `Options.width`·`height`).
pub const DEFAULT_WIDTH: i64 = 1920;
pub const DEFAULT_HEIGHT: i64 = 1080;
/// 모드 주사율(Swift `initWithWidth:height:refreshRate:` 의 `60.0`).
pub const REFRESH_RATE: f64 = 60.0;
/// EDID vendor id. GUI 가 이 값으로 자기 가상 디스플레이를 알아본다
/// (`PrivacyShield.virtualDisplayVendorID`) — 바꾸지 않는다.
pub const VENDOR_ID: u32 = 0x2653;
/// `CGVirtualDisplaySettings.hiDPI`.
pub const HIDPI: u32 = 0;
/// 디스플레이 이름 접두(0부터 번호).
pub const DISPLAY_NAME_PREFIX: &str = "BeamLink Virtual Display ";
/// 디스플레이 사이 간격(WindowServer 경합 회피, Swift `Thread.sleep(0.3)`).
pub const CREATION_SPACING: Duration = Duration::from_millis(300);
/// 한 디스플레이 생성 실패 뒤 재시도까지(1회, Swift `Thread.sleep(0.5)`).
pub const CREATION_RETRY_DELAY: Duration = Duration::from_millis(500);
/// 부모 사망 확인 주기(Swift `Timer` 1.0초, `getppid() == 1`).
pub const ORPHAN_CHECK_INTERVAL: Duration = Duration::from_secs(1);
/// 헬퍼 실행 파일 이름.
pub const HELPER_EXECUTABLE_NAME: &str = "VirtualDisplayHelper";

/// stdout 줄 접두.
pub const DISPLAY_ID_PREFIX: &str = "VD_DISPLAY_ID:";
/// 비공개 클래스가 없을 때 stdout 한 줄.
pub const CLASS_MISSING_LINE: &str = "VD_ERROR:CGVirtualDisplay class not available";

/// 비공개 API 이름 전수. OS 업데이트로 깨지면 첫 점검 지점이다.
pub mod private_api {
    pub const DISPLAY_CLASS: &str = "CGVirtualDisplay";
    pub const DESCRIPTOR_CLASS: &str = "CGVirtualDisplayDescriptor";
    pub const MODE_CLASS: &str = "CGVirtualDisplayMode";
    pub const SETTINGS_CLASS: &str = "CGVirtualDisplaySettings";
    pub const KEY_NAME: &str = "name";
    pub const KEY_VENDOR_ID: &str = "vendorID";
    pub const KEY_PRODUCT_ID: &str = "productID";
    pub const KEY_SERIAL_NUM: &str = "serialNum";
    pub const KEY_MAX_PIXELS_WIDE: &str = "maxPixelsWide";
    pub const KEY_MAX_PIXELS_HIGH: &str = "maxPixelsHigh";
    pub const KEY_SIZE_IN_MILLIMETERS: &str = "sizeInMillimeters";
    pub const KEY_HIDPI: &str = "hiDPI";
    pub const KEY_MODES: &str = "modes";
    pub const KEY_DISPLAY_ID: &str = "displayID";
    pub const SEL_MODE_INIT: &str = "initWithWidth:height:refreshRate:";
    pub const SEL_DISPLAY_INIT: &str = "initWithDescriptor:";
    pub const SEL_APPLY_SETTINGS: &str = "applySettings:";
}

/// 한 디스플레이의 화소 크기(헬퍼 쪽은 Swift `Int` 그대로 — 생성 때 UInt32 로 바꾼다).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelSize {
    pub width: i64,
    pub height: i64,
}

impl PixelSize {
    pub const fn new(width: i64, height: i64) -> Self {
        Self { width, height }
    }

    /// `--sizes` 항목 모양 `WxH`(Swift `VirtualDisplaySize.argument`·로그 요약).
    pub fn argument(&self) -> String {
        format!("{}x{}", self.width, self.height)
    }
}

/// Swift `Options`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    pub count: i64,
    pub width: i64,
    pub height: i64,
    pub sizes: Vec<PixelSize>,
    pub state_file: Option<String>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            count: 1,
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
            sizes: Vec::new(),
            state_file: None,
        }
    }
}

impl Options {
    /// Swift `resolvedSizes`: `--sizes` 가 없으면 기본 크기 `count` 개, 있으면 그 목록
    /// (count 보다 많아도 전부), 모자라면 기본 크기로 채운다.
    pub fn resolved_sizes(&self) -> Vec<PixelSize> {
        let fallback = PixelSize::new(self.width, self.height);
        let count = usize::try_from(self.count).unwrap_or(0);
        if self.sizes.is_empty() {
            return vec![fallback; count];
        }
        if self.sizes.len() >= count {
            return self.sizes.clone();
        }
        let mut sizes = self.sizes.clone();
        sizes.resize(count, fallback);
        sizes
    }
}

/// 인자 해석 결과.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Parsed {
    Run(Options),
    /// `--help`/`-h` 를 만났다 — 도움말을 찍고 종료 코드 0(뒤 인자는 보지 않는다).
    Help,
}

/// Swift `Int(String)`: 앞 `+`/`-` 하나와 10진 숫자만, 공백·빈 문자열 거절, 넘치면 거절.
fn swift_int(text: &str) -> Option<i64> {
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// Swift `parseOptions`(`VirtualDisplayHelper.swift:197-226`). `arguments[0]` 은 실행 파일
/// 경로라 건너뛴다. 값 자리의 인자는 해석에 실패해도 소비한다.
pub fn parse_options<S: AsRef<str>>(arguments: &[S]) -> Parsed {
    let mut options = Options::default();
    let mut index = 1;
    while index < arguments.len() {
        let value = |index: usize| arguments.get(index).map(AsRef::as_ref);
        match arguments[index].as_ref() {
            "--count" => {
                index += 1;
                if let Some(count) = value(index).and_then(swift_int) {
                    options.count = count.max(1);
                }
            }
            "--width" => {
                index += 1;
                if let Some(width) = value(index).and_then(swift_int) {
                    options.width = width.max(1);
                }
            }
            "--height" => {
                index += 1;
                if let Some(height) = value(index).and_then(swift_int) {
                    options.height = height.max(1);
                }
            }
            "--sizes" => {
                index += 1;
                if let Some(raw) = value(index) {
                    options.sizes = parse_sizes(raw);
                }
            }
            "--state-file" => {
                index += 1;
                if let Some(path) = value(index) {
                    options.state_file = Some(path.to_string());
                }
            }
            "--help" | "-h" => return Parsed::Help,
            _ => {}
        }
        index += 1;
    }
    Parsed::Run(options)
}

/// Swift `CharacterSet.whitespaces`(줄바꿈은 아니다). 2026-12-01 이 Mac 에서 swiftc 로
/// U+0000~U+10FFFF 를 돌려 뽑은 19개: 탭·Zs 17개·U+200B.
pub fn is_swift_horizontal_whitespace(character: char) -> bool {
    matches!(
        character,
        '\t' | ' ' | '\u{00A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200B}' | '\u{202F}' | '\u{205F}' | '\u{3000}'
    )
}

/// Swift `parseSizes`(`:231-243`): `,` 로 자르고(빈 조각은 Swift `split` 처럼 버린다), 앞뒤
/// 가로 공백을 자르고, 소문자로 바꿔 `x` 로 잘라(빈 조각 버림) 정확히 두 조각이 양수일 때만.
pub fn parse_sizes(raw: &str) -> Vec<PixelSize> {
    raw.split(',')
        .filter(|component| !component.is_empty())
        .filter_map(|component| {
            let lowered = component
                .trim_matches(is_swift_horizontal_whitespace)
                .to_lowercase();
            let parts: Vec<&str> = lowered.split('x').filter(|part| !part.is_empty()).collect();
            let [width, height] = parts.as_slice() else {
                return None;
            };
            let width = swift_int(width).filter(|value| *value > 0)?;
            let height = swift_int(height).filter(|value| *value > 0)?;
            Some(PixelSize::new(width, height))
        })
        .collect()
}

/// `--help` 출력(Swift `printHelp` 의 `print` — 끝 LF 포함).
pub fn help_text() -> &'static str {
    concat!(
        "Usage: VirtualDisplayHelper --count N [--width W --height H | --sizes WxH,WxH] [--state-file <path>]\n",
        "\n",
        "Options:\n",
        "  --count N          Number of virtual displays to create (default: 1)\n",
        "  --width W          Display width in pixels (default: 1920)\n",
        "  --height H         Display height in pixels (default: 1080)\n",
        "  --sizes WxH,WxH    Per-display sizes; overrides --width/--height and\n",
        "                     --count so each display can match a real monitor\n",
        "  --state-file PATH  Write display IDs (one per line) to this file\n",
        "  --help             Show this help message\n",
        "\n",
        "Output:\n",
        "  Prints \"VD_DISPLAY_ID:<id>\" to stdout for each created display and\n",
        "  writes the IDs (one per line) to the state file.\n",
        "  Exits when terminated (SIGTERM/SIGINT).\n",
    )
}

/// 디스플레이 이름(0부터, 늘 번호를 붙인다).
pub fn display_name(index: usize) -> String {
    format!("{DISPLAY_NAME_PREFIX}{index}")
}

/// descriptor 에 넣는 값. productID·serialNum 을 디스플레이마다 다르게 해야
/// WindowServer 가 두 번째부터를 같은 패널로 보고 거절하지 않는다.
#[derive(Debug, Clone, PartialEq)]
pub struct DescriptorValues {
    pub name: String,
    pub vendor_id: u32,
    pub product_id: u32,
    pub serial_num: u32,
    pub max_pixels_wide: u32,
    pub max_pixels_high: u32,
    /// `sizeInMillimeters`(CGSize) — `max(1, 25.4 × px / 100)`.
    pub size_in_millimeters: (f64, f64),
    /// 모드 하나(가로·세로·주사율).
    pub mode: (u32, u32, f64),
    pub hidpi: u32,
}

/// Swift `createVirtualDisplay` 가 쓰는 값. 크기가 UInt32 를 넘거나 index+1 이 넘치면 None —
/// Swift 는 `UInt32(...)` 에서 trap 했다(외부 계약 아님, 그 디스플레이 생성 실패로 둔다).
pub fn descriptor_values(index: usize, size: PixelSize) -> Option<DescriptorValues> {
    let width = u32::try_from(size.width).ok()?;
    let height = u32::try_from(size.height).ok()?;
    let ordinal = u32::try_from(index).ok()?.checked_add(1)?;
    Some(DescriptorValues {
        name: display_name(index),
        vendor_id: VENDOR_ID,
        product_id: ordinal,
        serial_num: ordinal,
        max_pixels_wide: width,
        max_pixels_high: height,
        size_in_millimeters: physical_size_mm(size),
        mode: (width, height, REFRESH_RATE),
        hidpi: HIDPI,
    })
}

/// `max(1, 25.4 * Double(px) / 100.0)` 가로·세로.
pub fn physical_size_mm(size: PixelSize) -> (f64, f64) {
    let millimeters = |pixels: i64| (25.4 * pixels as f64 / 100.0).max(1.0);
    (millimeters(size.width), millimeters(size.height))
}

/// stdout `VD_DISPLAY_ID:<id>`(LF 제외).
pub fn display_id_line(id: u32) -> String {
    format!("{DISPLAY_ID_PREFIX}{id}")
}

/// state file 내용(Swift `ids.map(String.init).joined(separator: "\n")`).
pub fn state_file_content(ids: &[u32]) -> String {
    ids.iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

/// 매니저의 state file 해석(Swift `VirtualDisplayManager.swift:144-151`): LF 로 자르고(빈 줄
/// 버림) 앞뒤 가로 공백을 잘라 0 보다 큰 UInt32 만.
pub fn parse_state_file(content: &str) -> Vec<u32> {
    content
        .split('\n')
        .filter(|line| !line.is_empty())
        .filter_map(|line| {
            let trimmed = line.trim_matches(is_swift_horizontal_whitespace);
            // Swift `UInt32(String)` 은 `+9` 를 받고 `-1` 은 거절한다(`-0` 은 0 이라 어차피
            // 아래 0 거절에 걸린다 — 2026-12-01 swiftc 실측).
            let digits = trimmed.strip_prefix('+').unwrap_or(trimmed);
            if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            digits.parse::<u32>().ok().filter(|value| *value > 0)
        })
        .collect()
}

/// stderr 진단 문구(Swift `logStderr` 인자, LF 제외).
pub mod log {
    use super::PixelSize;

    pub fn creating(sizes: &[PixelSize]) -> String {
        let summary = sizes
            .iter()
            .map(PixelSize::argument)
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "VirtualDisplayHelper: creating {} display(s) at {summary}@60Hz",
            sizes.len()
        )
    }

    pub const CLASS_MISSING: &str =
        "VirtualDisplayHelper: ERROR — CGVirtualDisplay private class not available";
    pub const CLASSES_NOT_LOADED: &str =
        "VirtualDisplayHelper: CGVirtualDisplay classes not loaded";
    pub const RETRYING: &str = "VirtualDisplayHelper: retrying display creation after 500ms";
    pub const PARENT_GONE: &str = "VirtualDisplayHelper: parent gone, exiting";

    /// `index` 는 0부터 — 문구는 Swift 처럼 1부터 센다.
    pub fn created(index: usize, id: u32) -> String {
        format!(
            "VirtualDisplayHelper: display {} created with ID {id}",
            index + 1
        )
    }

    pub fn failed(index: usize) -> String {
        format!(
            "VirtualDisplayHelper: display {} — creation failed",
            index + 1
        )
    }

    /// 분모는 Swift 처럼 `--count` 값(`resolvedSizes` 개수가 아니다).
    pub fn ready(created: usize, requested_count: i64) -> String {
        format!(
            "VirtualDisplayHelper: {created}/{requested_count} display(s) ready, entering keep-alive loop"
        )
    }

    pub fn state_file_failed(error: &str) -> String {
        format!("VirtualDisplayHelper: failed to write state file: {error}")
    }
}
