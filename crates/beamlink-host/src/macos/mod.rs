//! macOS 시스템 API 연결(W6). 이 crate 에서 unsafe 가 허용되는 곳은 이 모듈뿐이다
//! (`lib.rs` 의 `#[allow(unsafe_code)]`, 다른 모듈은 `#[forbid(unsafe_code)]`).
//!
//! - C API(CoreFoundation·CoreGraphics·ApplicationServices)는 자체 `extern "C"` FFI:
//!   [`cf`]·[`cg`]·[`ax`].
//! - Objective-C(Foundation·AppKit)는 objc2 계열 crate: [`foundation`]·[`appkit`].
//! - 화면 캡처(ScreenCaptureKit)·영상 인코딩(VideoToolbox)은 objc2 계열 crate +
//!   CoreGraphics 폴백 FFI: [`capture`]·[`encoder`].
//! - 오디오(ScreenCaptureKit 오디오 탭·AudioToolbox AAC·CoreAudio HAL mute): [`audio`]
//! - 디스플레이 전원(IOKit IOPMAssertion·`SACLockScreenImmediate`·`pmset`): [`power`], 자원
//!   측정(`task_info`·`hw.activecpu`): [`resources`].
//!
//! 실제 시스템을 바꾸는 구현(이벤트 post·커서 이동·일반 pasteboard·휴지통·권한
//! 프롬프트·화면 캡처)은 seam 의 macOS 구현체([`MacInputBackend`]·[`MacPasteboard::general`]·
//! [`MacVolumes`]·[`ScreenCaptureKitCapture`])에만 있고, 테스트는 부르지 않는다. 인코더는
//! 화면 권한 없이 합성 화소 버퍼로 시험한다.

pub(crate) mod appkit;
pub(crate) mod audio;
pub(crate) mod ax;
pub(crate) mod bundle;
pub(crate) mod capture;
pub(crate) mod cf;
pub(crate) mod cg;
/// 로컬 시각(노트 메모 머리줄).
pub mod clock;
pub(crate) mod dnssd;
pub(crate) mod encoder;
pub(crate) mod foundation;
/// 폴더 감시(FSEvents) — 파일 트리·검색이 쓴다.
pub mod fsevents;
/// 로그인 키체인 일반 암호(Linear API 키).
pub mod keychain;
/// 가리기 세션의 로컬 입력 감지 tap — GUI 가 쓴다.
pub mod local_input;
pub(crate) mod pairing;
pub(crate) mod power;
/// 프라이빗 세션 가리기 — GUI 가 쓴다.
pub mod privacy_shield;
pub(crate) mod resources;
pub(crate) mod security;
pub mod signals;
pub mod spawn;
pub(crate) mod virtual_display;

pub use appkit::MacPasteboard;
pub use audio::{
    AUDIO_NO_DISPLAY_MESSAGE, AUDIO_PERMISSION_DENIED_MESSAGE, AacEncoder,
    AudioStreamBasicDescription, FORMAT_FLAG_IS_FLOAT, FORMAT_FLAG_IS_NON_INTERLEAVED,
    FORMAT_FLAG_IS_PACKED, FORMAT_LINEAR_PCM, FORMAT_MPEG4_AAC, MacAudioBackend, MacMuteDevice,
    ScreenCaptureKitAudio, SystemAudioTap,
};
pub use bundle::bundle_executable;
pub use capture::{DisplaySelectionSource, STOP_WAIT_LIMIT, ScreenCaptureKitCapture};
pub use dnssd::DnsSdRegistrar;
pub use encoder::{
    MacPixelBuffer, VideoToolboxEncoder, VideoToolboxEncoderFactory, encode_pixel_buffer,
    is_hardware_hevc_supported,
};
/// 휴지통으로 옮기기 — 앱의 git 변경 버리기(새 파일)·files 백엔드도 쓴다.
/// 폰 도구와 같은 구현.
pub use foundation::trash_item;
pub use pairing::MacPairingEnvironment;
pub use power::MacPowerBackend;

/// 화면 기록 권한이 이미 있는지(요청 다이얼로그 없음). `--capture-smoke` 가 쓴다.
pub fn screen_capture_preflight() -> bool {
    cg::screen_capture_preflight()
}

/// 손쉬운 사용 권한 여부(`AXIsProcessTrusted`). GUI 의 Start 사전 검사가 쓴다.
pub fn accessibility_trusted() -> bool {
    ax::is_process_trusted()
}

/// 손쉬운 사용 시스템 프롬프트를 띄운다.
pub fn prompt_accessibility() -> bool {
    ax::prompt_for_trust()
}
pub use resources::{MachTaskUsage, active_processor_count};
pub use security::{certificate_is_parseable, gregorian_add_days};
pub use virtual_display::{MacPhysicalDisplays, send_sigterm};

use crate::files::FileVolumes;
use crate::geometry::{Point, Rect};
use crate::input::{FocusedElement, InputBackend, SyntheticEvent};
use crate::monitors::{DisplayEnumerator, ScreenInfo};

/// [`InputBackend`] 의 macOS 구현 — CGEvent post·커서 이동·AX 권한·포커스 요소.
pub struct MacInputBackend {
    source: cg::CgEventSource,
}

impl MacInputBackend {
    pub fn new() -> Self {
        Self {
            source: cg::CgEventSource::combined_session_state(),
        }
    }
}

impl Default for MacInputBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl InputBackend for MacInputBackend {
    fn is_process_trusted(&mut self) -> bool {
        ax::is_process_trusted()
    }

    fn prompt_for_trust(&mut self) -> bool {
        ax::prompt_for_trust()
    }

    fn cursor_location(&mut self) -> Option<Point> {
        cg::cursor_location(&self.source)
    }

    fn main_screen_frame(&mut self) -> Option<Rect> {
        appkit::main_screen_frame()
    }

    fn warp_cursor(&mut self, point: Point) {
        cg::warp_cursor(point);
    }

    fn post(&mut self, event: &SyntheticEvent) {
        if let Some(event) = cg::CgEvent::build(&self.source, event) {
            event.post();
        }
    }

    fn focused_element(&mut self) -> Option<FocusedElement> {
        ax::focused_element()
    }

    fn push_down(&mut self, point: Point) {
        let _ = std::thread::Builder::new()
            .name("beamlink-dock-push".into())
            .spawn(move || cg::push_down(point));
    }
}

/// [`SyntheticEvent`] 로 만든 CGEvent 의 필드(만들기만 하고 post 하지 않는다 — 매핑 시험용).
#[derive(Debug, Clone, PartialEq)]
pub struct CgEventFields {
    pub event_type: u32,
    pub click_state: i64,
    pub button_number: i64,
    pub keycode: i64,
    pub flags: u64,
    pub location: Point,
    pub unicode: Vec<u16>,
}

/// 이벤트를 만들어 필드만 읽고 버린다. 실제 입력은 생기지 않는다.
pub fn build_cg_event_without_posting(event: &SyntheticEvent) -> Option<CgEventFields> {
    let source = cg::CgEventSource::combined_session_state();
    let built = cg::CgEvent::build(&source, event)?;
    Some(CgEventFields {
        event_type: built.event_type(),
        click_state: built.integer_field(cg::FIELD_MOUSE_CLICK_STATE),
        button_number: built.integer_field(cg::FIELD_MOUSE_BUTTON_NUMBER),
        keycode: built.integer_field(cg::FIELD_KEYBOARD_KEYCODE),
        flags: built.flags(),
        location: built.location(),
        unicode: built.unicode_string(),
    })
}

/// [`DisplayEnumerator`] 의 macOS 구현(읽기 전용).
#[derive(Debug, Default, Clone, Copy)]
pub struct MacDisplays;

impl DisplayEnumerator for MacDisplays {
    fn active_display_ids(&self) -> Vec<u32> {
        cg::active_display_list().unwrap_or_else(|| {
            appkit::screens()
                .into_iter()
                .filter_map(|screen| screen.display_id)
                .collect()
        })
    }

    fn display_bounds(&self, display_id: u32) -> Rect {
        cg::display_bounds(display_id)
    }

    fn main_display_id(&self) -> u32 {
        cg::main_display_id()
    }

    fn screen(&self, display_id: u32) -> Option<ScreenInfo> {
        appkit::screens()
            .into_iter()
            .find(|screen| screen.display_id == Some(display_id))
            .map(|screen| ScreenInfo {
                localized_name: screen.localized_name,
                backing_scale_factor: screen.backing_scale_factor,
            })
    }
}

/// [`FileVolumes`] 의 macOS 구현: 볼륨 여유 공간 조회, 사용자 휴지통으로 이동.
#[derive(Debug, Default, Clone, Copy)]
pub struct MacVolumes;

impl FileVolumes for MacVolumes {
    fn available_capacity(&self, path: &str) -> Option<i64> {
        foundation::available_capacity(path)
    }

    fn trash_item(&self, path: &str) -> Result<(), String> {
        foundation::trash_item(path)
    }
}
