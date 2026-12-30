//! CoreGraphics C API 자체 FFI: CGEvent(만들기·필드·post), 커서 이동, 디스플레이 열거.
//!
//! [`CgEvent::build`] 는 이벤트를 만들기만 한다 — post 는 [`CgEvent::post`] 를 따로
//! 불러야 한다. 테스트는 만들고 필드를 읽기만 한다(실제 입력을 만들지 않는다).

use std::ffi::c_void;

use super::cf::{CFRelease, CFTypeRef};
use crate::geometry::{Point, Rect};
use crate::input::{MouseButton, MouseEventType, SyntheticEvent};

type CGEventRef = *mut c_void;
type CGEventSourceRef = *mut c_void;

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct CGPoint {
    pub x: f64,
    pub y: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

/// `kCGEventSourceStateCombinedSessionState`.
const COMBINED_SESSION_STATE: i32 = 0;
/// `kCGHIDEventTap`.
const HID_EVENT_TAP: u32 = 0;
/// `kCGScrollEventUnitPixel`.
const SCROLL_UNIT_PIXEL: u32 = 0;
/// `kCGMouseEventClickState`.
pub(crate) const FIELD_MOUSE_CLICK_STATE: u32 = 1;
/// `kCGMouseEventButtonNumber`.
pub(crate) const FIELD_MOUSE_BUTTON_NUMBER: u32 = 3;
/// `kCGMouseEventDeltaY`.
const FIELD_MOUSE_DELTA_Y: u32 = 5;
/// `kCGKeyboardEventKeycode`.
pub(crate) const FIELD_KEYBOARD_KEYCODE: u32 = 9;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventSourceCreate(state: i32) -> CGEventSourceRef;
    fn CGEventCreate(source: CGEventSourceRef) -> CGEventRef;
    fn CGEventGetLocation(event: CGEventRef) -> CGPoint;
    fn CGEventSetLocation(event: CGEventRef, location: CGPoint);
    fn CGEventCreateMouseEvent(
        source: CGEventSourceRef,
        mouse_type: u32,
        location: CGPoint,
        button: u32,
    ) -> CGEventRef;
    fn CGEventCreateScrollWheelEvent2(
        source: CGEventSourceRef,
        units: u32,
        wheel_count: u32,
        wheel1: i32,
        wheel2: i32,
        wheel3: i32,
    ) -> CGEventRef;
    fn CGEventCreateKeyboardEvent(
        source: CGEventSourceRef,
        virtual_key: u16,
        key_down: bool,
    ) -> CGEventRef;
    fn CGEventSetIntegerValueField(event: CGEventRef, field: u32, value: i64);
    fn CGEventGetIntegerValueField(event: CGEventRef, field: u32) -> i64;
    fn CGEventSetFlags(event: CGEventRef, flags: u64);
    fn CGEventGetFlags(event: CGEventRef) -> u64;
    fn CGEventGetType(event: CGEventRef) -> u32;
    fn CGEventKeyboardSetUnicodeString(event: CGEventRef, length: usize, string: *const u16);
    fn CGEventKeyboardGetUnicodeString(
        event: CGEventRef,
        max_length: usize,
        actual_length: *mut usize,
        string: *mut u16,
    );
    fn CGEventPost(tap: u32, event: CGEventRef);
    fn CGWarpMouseCursorPosition(location: CGPoint) -> i32;
    fn CGAssociateMouseAndMouseCursorPosition(connected: u32) -> i32;
    fn CGGetActiveDisplayList(max: u32, displays: *mut u32, count: *mut u32) -> i32;
    fn CGDisplayBounds(display: u32) -> CGRect;
    fn CGMainDisplayID() -> u32;
    fn CGDisplayVendorNumber(display: u32) -> u32;
}

fn cg_point(point: Point) -> CGPoint {
    CGPoint {
        x: point.x,
        y: point.y,
    }
}

/// `CGEventSource(stateID: .combinedSessionState)`. 만들지 못하면 null 소스(CG 가 허용한다).
pub(crate) struct CgEventSource(CGEventSourceRef);

// SAFETY: CGEventSource 는 이벤트를 만들 때 읽기 전용으로만 넘긴다. 입력 주입기는 폴
// 루프 한 스레드에서만 쓴다.
unsafe impl Send for CgEventSource {}

impl CgEventSource {
    pub(crate) fn combined_session_state() -> Self {
        // SAFETY: 인자 없는 생성 함수, 반환은 Create 규칙(+1) 또는 null.
        Self(unsafe { CGEventSourceCreate(COMBINED_SESSION_STATE) })
    }
}

impl Drop for CgEventSource {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: CGEventSourceCreate 의 +1 을 한 번 놓는다.
            unsafe { CFRelease(self.0 as CFTypeRef) };
        }
    }
}

/// 만든 CGEvent 하나(`Drop` 에서 CFRelease).
pub(crate) struct CgEvent(CGEventRef);

impl CgEvent {
    fn from_create(event: CGEventRef) -> Option<Self> {
        // null 이면 Self 를 만들지 않는다(then_some 은 만들고 버려 CFRelease(NULL) 로 죽는다).
        (!event.is_null()).then(|| Self(event))
    }

    /// [`SyntheticEvent`] 를 Swift `InputInjector` 와 같은 호출 순서로 만든다(post 안 함).
    pub(crate) fn build(source: &CgEventSource, event: &SyntheticEvent) -> Option<Self> {
        // SAFETY: source 는 살아 있는(또는 null) 소스, 반환은 Create 규칙(+1). 필드·플래그
        // 설정은 방금 만든 이벤트에만 한다. UTF-16 버퍼는 호출 동안 유효하다.
        unsafe {
            match event {
                SyntheticEvent::Mouse {
                    event_type,
                    location,
                    button,
                    click_state,
                    button_number,
                } => {
                    let created = Self::from_create(CGEventCreateMouseEvent(
                        source.0,
                        *event_type as u32,
                        cg_point(*location),
                        *button as u32,
                    ))?;
                    if let Some(button_number) = button_number {
                        CGEventSetIntegerValueField(
                            created.0,
                            FIELD_MOUSE_BUTTON_NUMBER,
                            *button_number,
                        );
                    }
                    if let Some(click_state) = click_state {
                        CGEventSetIntegerValueField(
                            created.0,
                            FIELD_MOUSE_CLICK_STATE,
                            *click_state,
                        );
                    }
                    Some(created)
                }
                SyntheticEvent::Scroll {
                    location,
                    wheel1,
                    wheel2,
                } => {
                    let created = Self::from_create(CGEventCreateScrollWheelEvent2(
                        source.0,
                        SCROLL_UNIT_PIXEL,
                        2,
                        *wheel1,
                        *wheel2,
                        0,
                    ))?;
                    CGEventSetLocation(created.0, cg_point(*location));
                    Some(created)
                }
                SyntheticEvent::Key {
                    virtual_key,
                    key_down,
                    flags,
                } => {
                    let created = Self::from_create(CGEventCreateKeyboardEvent(
                        source.0,
                        *virtual_key,
                        *key_down,
                    ))?;
                    CGEventSetFlags(created.0, *flags);
                    Some(created)
                }
                SyntheticEvent::Text { key_down, utf16 } => {
                    let created =
                        Self::from_create(CGEventCreateKeyboardEvent(source.0, 0, *key_down))?;
                    // 비워 두면 시스템의 현재 modifier 상태를 따라가, 앞 키의 Ctrl/Shift 가
                    // 일반 텍스트에 섞인다.
                    CGEventSetFlags(created.0, 0);
                    CGEventKeyboardSetUnicodeString(created.0, utf16.len(), utf16.as_ptr());
                    Some(created)
                }
            }
        }
    }

    /// `cghidEventTap` 으로 post — 실제 입력이 생긴다.
    pub(crate) fn post(&self) {
        // SAFETY: 살아 있는 이벤트.
        unsafe { CGEventPost(HID_EVENT_TAP, self.0) };
    }

    pub(crate) fn event_type(&self) -> u32 {
        // SAFETY: 살아 있는 이벤트를 읽기만 한다.
        unsafe { CGEventGetType(self.0) }
    }

    pub(crate) fn integer_field(&self, field: u32) -> i64 {
        // SAFETY: 위와 같음.
        unsafe { CGEventGetIntegerValueField(self.0, field) }
    }

    pub(crate) fn flags(&self) -> u64 {
        // SAFETY: 위와 같음.
        unsafe { CGEventGetFlags(self.0) }
    }

    pub(crate) fn location(&self) -> Point {
        // SAFETY: 위와 같음.
        let point = unsafe { CGEventGetLocation(self.0) };
        Point::new(point.x, point.y)
    }

    pub(crate) fn unicode_string(&self) -> Vec<u16> {
        let mut buffer = [0u16; 64];
        let mut length = 0usize;
        // SAFETY: 버퍼 길이를 최대값으로 넘기고, CG 가 쓴 길이만큼만 읽는다.
        unsafe {
            CGEventKeyboardGetUnicodeString(self.0, buffer.len(), &mut length, buffer.as_mut_ptr());
        }
        buffer[..length.min(buffer.len())].to_vec()
    }
}

impl Drop for CgEvent {
    fn drop(&mut self) {
        // SAFETY: Create 규칙(+1)을 한 번 놓는다.
        unsafe { CFRelease(self.0 as CFTypeRef) };
    }
}

/// `CGEvent(source:)?.location` — 현재 커서 위치.
pub(crate) fn cursor_location(source: &CgEventSource) -> Option<Point> {
    // SAFETY: 새 이벤트를 만들어 위치만 읽고 놓는다(post 하지 않는다).
    let event = CgEvent::from_create(unsafe { CGEventCreate(source.0) })?;
    Some(event.location())
}

/// `CGWarpMouseCursorPosition` + `CGAssociateMouseAndMouseCursorPosition(1)`.
pub(crate) fn warp_cursor(point: Point) {
    // SAFETY: 값 인자만 넘긴다. 커서가 실제로 움직인다.
    unsafe {
        CGWarpMouseCursorPosition(cg_point(point));
        CGAssociateMouseAndMouseCursorPosition(1);
    }
}

/// `CGGetActiveDisplayList`. 실패하거나 0개면 `None`.
pub(crate) fn active_display_list() -> Option<Vec<u32>> {
    let mut count: u32 = 0;
    // SAFETY: 첫 호출은 개수만 받는다(배열 null).
    if unsafe { CGGetActiveDisplayList(0, std::ptr::null_mut(), &mut count) } != 0 || count == 0 {
        return None;
    }
    let mut displays = vec![0u32; count as usize];
    // SAFETY: 배열 길이를 최대값으로 넘긴다.
    if unsafe { CGGetActiveDisplayList(count, displays.as_mut_ptr(), &mut count) } != 0 {
        return None;
    }
    displays.truncate(count as usize);
    Some(displays)
}

/// 화면 바닥을 미는 이동 수·간격·한 번의 아래쪽 이동량(합쳐 약 1초).
const PUSH_STEPS: u32 = 60;
const PUSH_INTERVAL: std::time::Duration = std::time::Duration::from_millis(16);
const PUSH_DELTA_Y: i64 = 12;

/// 커서를 `point`(화면 바닥)에 두고, 자리는 그대로인 채 아래로 움직였다는 이벤트를 이어 보낸다 — 사람이 마우스로
/// 바닥을 미는 것과 같아 macOS 가 Dock 을 그 화면으로 옮긴다. 약 1초 막는다.
pub(crate) fn push_down(point: Point) {
    let source = CgEventSource::combined_session_state();
    warp_cursor(point);
    for _ in 0..PUSH_STEPS {
        let event = SyntheticEvent::Mouse {
            event_type: MouseEventType::MouseMoved,
            location: point,
            button: MouseButton::Left,
            click_state: None,
            button_number: None,
        };
        if let Some(event) = CgEvent::build(&source, &event) {
            // SAFETY: 방금 만든 이벤트의 정수 필드.
            unsafe { CGEventSetIntegerValueField(event.0, FIELD_MOUSE_DELTA_Y, PUSH_DELTA_Y) };
            event.post();
        }
        std::thread::sleep(PUSH_INTERVAL);
    }
}

/// `CGDisplayBounds`.
pub(crate) fn display_bounds(display_id: u32) -> Rect {
    // SAFETY: 값 인자만 넘기고 구조체를 값으로 받는다.
    let rect = unsafe { CGDisplayBounds(display_id) };
    Rect::new(
        rect.origin.x,
        rect.origin.y,
        rect.size.width,
        rect.size.height,
    )
}

/// `CGMainDisplayID()`.
pub(crate) fn main_display_id() -> u32 {
    // SAFETY: 인자 없는 조회.
    unsafe { CGMainDisplayID() }
}

/// `CGDisplayVendorNumber` — EDID vendor(가상 디스플레이는 0x2653).
pub(crate) fn display_vendor_number(display_id: u32) -> u32 {
    // SAFETY: 값 인자만 넘기는 조회.
    unsafe { CGDisplayVendorNumber(display_id) }
}

// ── 화면 캡처 폴백(`ScreenCaptureEngine.swift`) ──

type CGImageRef = *mut c_void;
type CGContextRef = *mut c_void;
type CGColorSpaceRef = *mut c_void;

/// `CGImageAlphaInfo.premultipliedFirst | CGBitmapInfo.byteOrder32Little`
/// (`ScreenCaptureEngine.swift:304,347`).
const BITMAP_INFO_BGRA_PREMULTIPLIED: u32 = 2 | (2 << 12);
/// `CGInterpolationQuality.low`(`ScreenCaptureEngine.swift:350`).
const INTERPOLATION_LOW: i32 = 2;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
    fn CGDisplayCreateImage(display: u32) -> CGImageRef;
    fn CGColorSpaceCreateDeviceRGB() -> CGColorSpaceRef;
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits_per_component: usize,
        bytes_per_row: usize,
        space: CGColorSpaceRef,
        bitmap_info: u32,
    ) -> CGContextRef;
    fn CGBitmapContextCreateImage(context: CGContextRef) -> CGImageRef;
    fn CGContextSetInterpolationQuality(context: CGContextRef, quality: i32);
    fn CGContextDrawImage(context: CGContextRef, rect: CGRect, image: CGImageRef);
}

/// 화면 기록 권한(`ScreenCaptureEngine.swift:255-258`): preflight 가 거짓이면 요청한다 —
/// 요청은 시스템 권한 다이얼로그를 띄울 수 있다. 실제 캡처 시작에서만 부른다.
pub(crate) fn ensure_screen_capture_access() -> bool {
    // SAFETY: 인자 없는 TCC 질의·요청.
    unsafe { CGPreflightScreenCaptureAccess() || CGRequestScreenCaptureAccess() }
}

/// 화면 기록 권한 preflight 만(`CaptureSmokeTest.swift:45` — 다이얼로그를 띄우지 않는다).
pub(crate) fn screen_capture_preflight() -> bool {
    // SAFETY: 인자 없는 TCC 질의.
    unsafe { CGPreflightScreenCaptureAccess() }
}

/// CGImage 하나(`Drop` 에서 CFRelease).
pub(crate) struct CgImage(CGImageRef);

impl CgImage {
    fn from_create(image: CGImageRef) -> Option<Self> {
        // 디스플레이가 막 사라졌으면 null 이 온다. null 이면 Self 를 만들지 않는다(then_some 은 만들고 버려
        // CFRelease(NULL) 로 죽는다).
        (!image.is_null()).then(|| Self(image))
    }
}

impl Drop for CgImage {
    fn drop(&mut self) {
        // SAFETY: Create 규칙의 +1 을 한 번 놓는다.
        unsafe { CFRelease(self.0 as CFTypeRef) };
    }
}

/// `CGDisplayCreateImage(displayID)`.
pub(crate) fn display_image(display_id: u32) -> Option<CgImage> {
    // SAFETY: 값 인자, 반환은 Create 규칙 또는 null.
    CgImage::from_create(unsafe { CGDisplayCreateImage(display_id) })
}

/// BGRA(premultipliedFirst + byteOrder32Little) 비트맵 컨텍스트에 그린다. `data` 가 null 이면
/// CG 가 메모리를 잡는다.
fn with_bitmap_context<R>(
    data: *mut c_void,
    width: usize,
    height: usize,
    bytes_per_row: usize,
    body: impl FnOnce(CGContextRef) -> R,
) -> Option<R> {
    // SAFETY: Create 규칙 색 공간, 아래에서 놓는다.
    let space = unsafe { CGColorSpaceCreateDeviceRGB() };
    if space.is_null() {
        return None;
    }
    // SAFETY: `data` 는 null 이거나 `bytes_per_row × height` 바이트의 잠근 버퍼다.
    let context = unsafe {
        CGBitmapContextCreate(
            data,
            width,
            height,
            8,
            bytes_per_row,
            space,
            BITMAP_INFO_BGRA_PREMULTIPLIED,
        )
    };
    // SAFETY: 위 Create 의 +1.
    unsafe { CFRelease(space as CFTypeRef) };
    if context.is_null() {
        return None;
    }
    let result = body(context);
    // SAFETY: Create 의 +1.
    unsafe { CFRelease(context as CFTypeRef) };
    Some(result)
}

fn cg_rect(rect: Rect) -> CGRect {
    CGRect {
        origin: CGPoint {
            x: rect.x,
            y: rect.y,
        },
        size: CGSize {
            width: rect.width,
            height: rect.height,
        },
    }
}

/// 전체 모니터 합성 이미지(`ScreenCaptureEngine.swift:285-319`). 배치는
/// [`crate::capture::composite_layout`].
pub(crate) fn desktop_composite_image() -> Option<CgImage> {
    let snapshots: Vec<(Rect, CgImage)> = active_display_list()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|id| display_image(id).map(|image| (display_bounds(id), image)))
        .collect();
    let bounds: Vec<Rect> = snapshots.iter().map(|(bounds, _)| *bounds).collect();
    let layout = crate::capture::composite_layout(&bounds)?;
    with_bitmap_context(
        std::ptr::null_mut(),
        layout.width,
        layout.height,
        0,
        |context| {
            for ((_, image), rect) in snapshots.iter().zip(&layout.draw_rects) {
                // SAFETY: 유효한 컨텍스트·이미지.
                unsafe { CGContextDrawImage(context, cg_rect(*rect), image.0) };
            }
            // SAFETY: 유효한 컨텍스트, 반환은 Create 규칙 또는 null.
            CgImage::from_create(unsafe { CGBitmapContextCreateImage(context) })
        },
    )
    .flatten()
}

/// 이미지를 잠근 BGRA 화소 버퍼에 목표 크기로 늘려 그린다(보간 low,
/// `ScreenCaptureEngine.swift:337-352`). `base` 는 `bytes_per_row × height` 바이트여야 한다.
pub(crate) fn draw_image_stretched(
    image: &CgImage,
    base: *mut c_void,
    width: usize,
    height: usize,
    bytes_per_row: usize,
) -> bool {
    with_bitmap_context(base, width, height, bytes_per_row, |context| {
        // SAFETY: 유효한 컨텍스트·이미지.
        unsafe {
            CGContextSetInterpolationQuality(context, INTERPOLATION_LOW);
            CGContextDrawImage(
                context,
                cg_rect(Rect::new(0.0, 0.0, width as f64, height as f64)),
                image.0,
            );
        }
    })
    .is_some()
}
