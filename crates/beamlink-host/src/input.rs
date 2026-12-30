//! 입력 주입 — Swift `Sources/BeamLinkTransport/InputInjector.swift` 를 옮긴 것.
//!
//! 와이어 INPUT_EVENT 를 CG 이벤트 설명([`SyntheticEvent`])으로 바꾸는 규칙은 여기 있고,
//! 실제 CG/AX 호출(이벤트 post·커서 이동·권한·포커스 요소)은 [`InputBackend`] 뒤에 있다.
//! macOS 구현은 [`crate::macos::MacInputBackend`] 이고, 테스트는 기록 fake 를 쓴다(실제
//! 커서·키 입력은 만들지 않는다).
//!
//! Swift 와 같게 둔 것:
//! - 좌표·스크롤 delta 는 와이어 Double 을 `Float` 로 바꾼 뒤 계산한다(`Float(x)`).
//! - 권한 검사 위치와 프롬프트 여부(mouse_down·mouse_jog 만 첫 실패 때 프롬프트).
//! - 막힘 이벤트는 권한이 다시 생길 때까지 한 번만.
//!
//! 세션 코어가 이 주입을 인증 게이트 뒤에서만 부른다.

use std::sync::{Arc, Mutex, PoisonError};

use beamlink_protocol::{ControlMessage, ControlMessageType, InputEventType};

use crate::events::HostEvent;
use crate::geometry::{Point, Rect};
use crate::seams::{HostEventSink, InputSink};

/// `CGMouseButton`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left = 0,
    Right = 1,
    Center = 2,
}

/// 마우스 `CGEventType`(값은 CGEventTypes.h 그대로 — 골든으로 SDK 값과 대조한다).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseEventType {
    LeftMouseDown = 1,
    LeftMouseUp = 2,
    RightMouseDown = 3,
    RightMouseUp = 4,
    MouseMoved = 5,
    LeftMouseDragged = 6,
    RightMouseDragged = 7,
    OtherMouseDown = 25,
    OtherMouseUp = 26,
    OtherMouseDragged = 27,
}

/// `CGEventFlags` 비트(CGEventTypes.h).
pub mod event_flags {
    pub const SHIFT: u64 = 0x0002_0000;
    pub const CONTROL: u64 = 0x0004_0000;
    pub const ALTERNATE: u64 = 0x0008_0000;
    pub const COMMAND: u64 = 0x0010_0000;
}

/// 백엔드가 만들어 post 할 CG 이벤트 하나.
#[derive(Debug, Clone, PartialEq)]
pub enum SyntheticEvent {
    /// `CGEvent(mouseEventSource:mouseType:mouseCursorPosition:mouseButton:)`. 값이
    /// 있으면 `mouseEventClickState`·`mouseEventButtonNumber` 필드를 채운다.
    Mouse {
        event_type: MouseEventType,
        location: Point,
        button: MouseButton,
        click_state: Option<i64>,
        button_number: Option<i64>,
    },
    /// `CGEvent(scrollWheelEvent2Source:units: .pixel, wheelCount: 2, …)` 뒤
    /// `location` 설정.
    Scroll {
        location: Point,
        wheel1: i32,
        wheel2: i32,
    },
    /// `CGEvent(keyboardEventSource:virtualKey:keyDown:)` + `flags`.
    Key {
        virtual_key: u16,
        key_down: bool,
        flags: u64,
    },
    /// virtualKey 0 + `keyboardSetUnicodeString`, flags 는 0 으로 명시 초기화.
    Text { key_down: bool, utf16: Vec<u16> },
}

/// AX 포커스 요소의 role·subrole.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FocusedElement {
    pub role: Option<String>,
    pub subrole: Option<String>,
}

/// CG/AX 호출 표면. 구현은 오래 막히면 안 된다(폴 루프에서 부른다).
pub trait InputBackend: Send {
    /// `AXIsProcessTrusted()`.
    fn is_process_trusted(&mut self) -> bool;
    /// `AXIsProcessTrustedWithOptions([kAXTrustedCheckOptionPrompt: true])` — 시스템
    /// 권한 프롬프트를 띄운다.
    fn prompt_for_trust(&mut self) -> bool;
    /// 현재 커서 위치(`CGEvent(source:)?.location`).
    fn cursor_location(&mut self) -> Option<Point>;
    /// `NSScreen.main?.frame`.
    fn main_screen_frame(&mut self) -> Option<Rect>;
    /// `CGWarpMouseCursorPosition` + `CGAssociateMouseAndMouseCursorPosition(1)`.
    fn warp_cursor(&mut self, point: Point);
    /// 이벤트를 만들어 `cghidEventTap` 으로 post.
    fn post(&mut self, event: &SyntheticEvent);
    /// 시스템 전체 포커스 요소. 읽지 못하면(또는 AXUIElement 가 아니면) `None`.
    fn focused_element(&mut self) -> Option<FocusedElement>;
    /// 커서를 `point` 에 두고 잠시 아래로 민다(막지 않는다).
    fn push_down(&mut self, point: Point);
}

/// 선택된 디스플레이 프레임(모니터 선택이 쓰고 입력 주입이 읽는다 — Swift
/// `setSelectedDisplayFrame`). 없으면 `NSScreen.main` 프레임.
#[derive(Debug, Clone, Default)]
pub struct SelectedDisplayFrame(Arc<Mutex<Option<Rect>>>);

impl SelectedDisplayFrame {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&self, frame: Option<Rect>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = frame;
    }

    pub fn get(&self) -> Option<Rect> {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Android `KeyEvent` keyCode → macOS `CGKeyCode` (`InputInjector.swift:329-349` 의 표를
/// 항목·순서 그대로 옮긴 90개). 줄 배치도 Swift 원본과 같게 둔다.
#[rustfmt::skip]
pub const ANDROID_TO_MAC_KEY_CODES: [(i64, u16); 90] = [
    (7, 0x1D), (8, 0x12), (9, 0x13), (10, 0x14), (11, 0x15),
    (12, 0x17), (13, 0x16), (14, 0x1A), (15, 0x1C), (16, 0x19),
    (19, 0x7E), (20, 0x7D), (21, 0x7B), (22, 0x7C),
    (29, 0x00), (30, 0x0B), (31, 0x08), (32, 0x02), (33, 0x0E),
    (34, 0x03), (35, 0x05), (36, 0x04), (37, 0x22), (38, 0x26),
    (39, 0x28), (40, 0x25), (41, 0x2E), (42, 0x2D), (43, 0x1F),
    (44, 0x23), (45, 0x0C), (46, 0x0F), (47, 0x01), (48, 0x11),
    (49, 0x20), (50, 0x09), (51, 0x0D), (52, 0x07), (53, 0x10),
    (54, 0x06),
    (55, 0x2B), (56, 0x2F), (57, 0x3A), (58, 0x3A), (59, 0x38),
    (60, 0x38), (61, 0x30), (62, 0x31), (66, 0x24), (67, 0x33),
    (68, 0x32), (69, 0x1B), (70, 0x18), (71, 0x21), (72, 0x1E),
    (73, 0x2A), (74, 0x29), (75, 0x27), (76, 0x2C), (92, 0x74), (93, 0x79),
    (111, 0x35), (112, 0x75),
    (113, 0x3B), (114, 0x3B), (115, 0x39), (116, 0x74), (117, 0x77),
    (118, 0x73), (119, 0x77), (120, 0x79), (121, 0x74), (122, 0x73),
    (123, 0x77), (124, 0x7B), (125, 0x7C), (126, 0x7E), (127, 0x7D),
    (131, 0x7A), (132, 0x78), (133, 0x63), (134, 0x76), (135, 0x60),
    (136, 0x61), (137, 0x62), (138, 0x64), (139, 0x65), (140, 0x6D),
    (141, 0x67), (142, 0x6F),
];

/// 폰 Dock 버튼이 보내는 키: Android `KEYCODE_D` + ⌥⌘.
const DOCK_KEY: (i64, i64) = (32, 4 | 8);

/// Swift `macVirtualKeyCode(from:)`: 표에 있으면 그 값, 없으면 0...65535 는 그대로,
/// 범위 밖은 `None`(주입하지 않음).
pub fn mac_virtual_key_code(key_code: i64) -> Option<u16> {
    if let Some((_, mapped)) = ANDROID_TO_MAC_KEY_CODES
        .iter()
        .find(|(android, _)| *android == key_code)
    {
        return Some(*mapped);
    }
    u16::try_from(key_code).ok()
}

/// Swift `cgEventFlags(from:)`: 1 shift, 2 control, 4 alternate, 8 command.
pub fn cg_event_flags(modifier_flags: i64) -> u64 {
    let mut flags = 0;
    if modifier_flags & 1 != 0 {
        flags |= event_flags::SHIFT;
    }
    if modifier_flags & 2 != 0 {
        flags |= event_flags::CONTROL;
    }
    if modifier_flags & 4 != 0 {
        flags |= event_flags::ALTERNATE;
    }
    if modifier_flags & 8 != 0 {
        flags |= event_flags::COMMAND;
    }
    flags
}

/// Swift `mouseMapping(for:)`: 1 right, 2 center, 그 밖은 left.
pub fn mouse_mapping(button: i64) -> (MouseButton, MouseEventType, MouseEventType) {
    match button {
        1 => (
            MouseButton::Right,
            MouseEventType::RightMouseDown,
            MouseEventType::RightMouseUp,
        ),
        2 => (
            MouseButton::Center,
            MouseEventType::OtherMouseDown,
            MouseEventType::OtherMouseUp,
        ),
        _ => (
            MouseButton::Left,
            MouseEventType::LeftMouseDown,
            MouseEventType::LeftMouseUp,
        ),
    }
}

fn dragged_mouse_type(button: MouseButton) -> MouseEventType {
    match button {
        MouseButton::Right => MouseEventType::RightMouseDragged,
        MouseButton::Center => MouseEventType::OtherMouseDragged,
        MouseButton::Left => MouseEventType::LeftMouseDragged,
    }
}

/// AX role 이 TextField·TextArea·ComboBox 이거나 subrole 이 AXSearchField 면 텍스트 입력
/// (Swift `isTextInputElement`, 상수 값은 골든으로 SDK 와 대조).
pub fn is_text_input_element(element: &FocusedElement) -> bool {
    matches!(
        element.role.as_deref(),
        Some("AXTextField" | "AXTextArea" | "AXComboBox")
    ) || element.subrole.as_deref() == Some("AXSearchField")
}

/// Swift `screenPoint(normalizedX:normalizedY:)`: Float 로 0...1 클램프 뒤 프레임에 매핑.
///
/// `clamp` 를 쓰지 않는다: Swift `max(0, min(1, v))` 는 NaN 을 1 로 만들고(swiftc 실측
/// `min(1, nan) = 1`), `f32::min` 도 NaN 을 버려 1 이 된다. `f32::clamp` 는 NaN 을 그대로
/// 돌려준다. 와이어 입력은 프로토콜 검증이 0...1 밖·NaN 을 막지만 이 함수는 공개다.
#[allow(clippy::manual_clamp)]
pub fn screen_point(frame: Rect, normalized_x: f32, normalized_y: f32) -> Point {
    let clamped_x = f64::from(normalized_x.min(1.0).max(0.0));
    let clamped_y = f64::from(normalized_y.min(1.0).max(0.0));
    Point::new(
        frame.x + clamped_x * frame.width,
        frame.y + clamped_y * frame.height,
    )
}

/// Swift `Int32(Float(delta).rounded())` — 반올림은 0 에서 먼 쪽. Swift 는 Int32 범위를
/// 넘으면 trap 하지만 여기서는 포화한다(외부 계약 아님).
fn wheel_delta(delta: f64) -> i32 {
    (delta as f32).round() as i32
}

/// 입력 주입기(Swift `InputInjector`). [`InputSink`] 로 세션 코어에 들어간다.
pub struct InputInjector<B: InputBackend> {
    backend: B,
    events: Box<dyn HostEventSink>,
    selected_frame: SelectedDisplayFrame,
    did_request_permission: bool,
    did_log_permission_missing: bool,
    pressed_mouse_button: Option<i64>,
}

impl<B: InputBackend> InputInjector<B> {
    pub fn new(
        backend: B,
        events: Box<dyn HostEventSink>,
        selected_frame: SelectedDisplayFrame,
    ) -> Self {
        Self {
            backend,
            events,
            selected_frame,
            did_request_permission: false,
            did_log_permission_missing: false,
            pressed_mouse_button: None,
        }
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    /// Swift `requestAccessibilityPermissionIfNeeded` — 시작 시 한 번 프롬프트.
    pub fn request_accessibility_permission_if_needed(&mut self) {
        let _ = self.ensure_accessibility_permission("host_start", true);
    }

    /// Swift `checkAccessibilityPermission` — 프롬프트 없이 현재 상태.
    pub fn check_accessibility_permission(&mut self) -> bool {
        self.backend.is_process_trusted()
    }

    /// Swift `ensureAccessibilityPermission(operation:prompt:)`.
    fn ensure_accessibility_permission(&mut self, operation: &'static str, prompt: bool) -> bool {
        if self.backend.is_process_trusted() {
            self.did_log_permission_missing = false;
            return true;
        }
        if prompt && !self.did_request_permission {
            self.did_request_permission = true;
            if self.backend.prompt_for_trust() {
                self.did_log_permission_missing = false;
                return true;
            }
        }
        if !self.did_log_permission_missing {
            self.did_log_permission_missing = true;
            self.events
                .emit(HostEvent::InputInjectionBlocked { operation });
        }
        false
    }

    fn current_frame(&mut self) -> Rect {
        match self.selected_frame.get() {
            Some(frame) => frame,
            None => self
                .backend
                .main_screen_frame()
                .unwrap_or(Rect::new(0.0, 0.0, 1.0, 1.0)),
        }
    }

    fn screen_point(&mut self, x: f32, y: f32) -> Point {
        let frame = self.current_frame();
        screen_point(frame, x, y)
    }

    /// Swift `postMouseMove(to:)`: 커서를 옮기고, 버튼이 눌려 있으면 dragged, 아니면
    /// moved 이벤트.
    fn post_mouse_move(&mut self, point: Point) {
        self.backend.warp_cursor(point);
        if let Some(pressed) = self.pressed_mouse_button {
            let (button, _, _) = mouse_mapping(pressed);
            self.backend.post(&SyntheticEvent::Mouse {
                event_type: dragged_mouse_type(button),
                location: point,
                button,
                click_state: Some(1),
                button_number: Some(button as i64),
            });
            return;
        }
        self.backend.post(&SyntheticEvent::Mouse {
            event_type: MouseEventType::MouseMoved,
            location: point,
            button: MouseButton::Left,
            click_state: None,
            button_number: None,
        });
    }

    pub fn inject_mouse_move(&mut self, x: f32, y: f32) {
        let point = self.screen_point(x, y);
        if !self.ensure_accessibility_permission("mouse_move", false) {
            return;
        }
        self.post_mouse_move(point);
    }

    pub fn inject_mouse_down(&mut self, x: f32, y: f32, button: i64, click_count: i64) {
        let point = self.screen_point(x, y);
        if !self.ensure_accessibility_permission("mouse_down", true) {
            return;
        }
        self.post_mouse_move(point);
        let (mapped, down, _) = mouse_mapping(button);
        self.backend.post(&SyntheticEvent::Mouse {
            event_type: down,
            location: point,
            button: mapped,
            click_state: Some(click_count),
            button_number: None,
        });
        self.pressed_mouse_button = Some(button);
    }

    pub fn inject_mouse_up(&mut self, x: f32, y: f32, button: i64, click_count: i64) {
        let point = self.screen_point(x, y);
        if !self.ensure_accessibility_permission("mouse_up", false) {
            return;
        }
        self.post_mouse_move(point);
        let (mapped, _, up) = mouse_mapping(button);
        self.backend.post(&SyntheticEvent::Mouse {
            event_type: up,
            location: point,
            button: mapped,
            click_state: Some(click_count),
            button_number: None,
        });
        if self.pressed_mouse_button == Some(button) {
            self.pressed_mouse_button = None;
        }
    }

    pub fn inject_scroll(&mut self, x: f32, y: f32, delta_x: f64, delta_y: f64) {
        if !self.ensure_accessibility_permission("mouse_scroll", false) {
            return;
        }
        let point = self.screen_point(x, y);
        self.backend.post(&SyntheticEvent::Scroll {
            location: point,
            wheel1: wheel_delta(delta_y),
            wheel2: wheel_delta(delta_x),
        });
    }

    /// 현재 커서 + delta 를 `NSScreen.main` 프레임 안으로 클램프한 상대 이동.
    pub fn inject_mouse_jog(&mut self, delta_x: f64, delta_y: f64) {
        let current = self.backend.cursor_location().unwrap_or(Point::ZERO);
        let frame = self
            .backend
            .main_screen_frame()
            .unwrap_or(Rect::new(0.0, 0.0, 1.0, 1.0));
        let next = Point::new(
            (current.x + f64::from(delta_x as f32))
                .max(frame.min_x())
                .min(frame.max_x()),
            (current.y + f64::from(delta_y as f32))
                .max(frame.min_y())
                .min(frame.max_y()),
        );
        if !self.ensure_accessibility_permission("mouse_jog", true) {
            return;
        }
        self.post_mouse_move(next);
        self.backend.post(&SyntheticEvent::Mouse {
            event_type: MouseEventType::MouseMoved,
            location: next,
            button: MouseButton::Left,
            click_state: None,
            button_number: None,
        });
    }

    /*
     * 폰의 Dock 버튼(⌥⌘D)
     *
     * 변경 전 정책 - 늘 ⌥⌘D 를 눌러 Dock 자동 숨기기를 켜고 껐다. 폰 맞춤·화면 가리기에서는 Dock 이 실제 모니터에 남아
     *   폰에 보이지 않았다.
     * 변경 후 정책 - 보고 있는 화면이 주 모니터가 아니면, 그 화면 바닥 가운데에서 커서를 아래로 밀어 Dock 을 그 화면으로
     *   부른다. 주 모니터를 보고 있으면 전처럼 ⌥⌘D 를 누른다.
     * 변경 이유 - Dock 버튼을 눌러도 폰에 Dock 이 안 보였다.
     * 영향 범위 - 원격에서 보낸 ⌥⌘D. "디스플레이마다 별도 Spaces" 를 끈 Mac 은 Dock 이 옮겨 다니지 않는다.
     */
    /// Dock 을 불렀으면 그 밀 자리. 주 모니터를 보고 있거나 고른 화면이 없으면 None.
    fn dock_push_point(&mut self) -> Option<Point> {
        let frame = self.selected_frame.get()?;
        let main = self.backend.main_screen_frame()?;
        (frame != main)
            .then(|| Point::new(frame.x + frame.width / 2.0, frame.y + frame.height - 1.0))
    }

    fn inject_key(&mut self, key_code: i64, modifier_flags: i64, key_down: bool) {
        let operation = if key_down { "key_down" } else { "key_up" };
        if !self.ensure_accessibility_permission(operation, false) {
            return;
        }
        if (key_code, modifier_flags) == DOCK_KEY
            && let Some(point) = self.dock_push_point()
        {
            if key_down {
                self.backend.push_down(point);
            }
            return;
        }
        let Some(virtual_key) = mac_virtual_key_code(key_code) else {
            return;
        };
        self.backend.post(&SyntheticEvent::Key {
            virtual_key,
            key_down,
            flags: cg_event_flags(modifier_flags),
        });
    }

    /// UTF-16 전체를 keyDown·keyUp 두 이벤트에 싣는다(flags 0).
    pub fn inject_text(&mut self, text: &str) {
        if !self.ensure_accessibility_permission("text_input", false) || text.is_empty() {
            return;
        }
        let utf16: Vec<u16> = text.encode_utf16().collect();
        for key_down in [true, false] {
            self.backend.post(&SyntheticEvent::Text {
                key_down,
                utf16: utf16.clone(),
            });
        }
    }
}

impl<B: InputBackend> InputSink for InputInjector<B> {
    /// Swift `inject(_:)`: 필요한 필드가 없으면 조용히 무시한다.
    fn inject(&mut self, message: &ControlMessage) {
        if message.message_type != ControlMessageType::InputEvent {
            return;
        }
        let Some(event_type) = message.event_type else {
            return;
        };
        let coordinates = || Some((message.x? as f32, message.y? as f32));
        let deltas = || Some((message.scroll_delta_x?, message.scroll_delta_y?));
        match event_type {
            InputEventType::MouseMove => {
                if let Some((x, y)) = coordinates() {
                    self.inject_mouse_move(x, y);
                }
            }
            InputEventType::MouseDown | InputEventType::MouseUp => {
                let (Some((x, y)), Some(button)) = (coordinates(), message.button) else {
                    return;
                };
                let click_count = message.click_count.unwrap_or(1);
                if event_type == InputEventType::MouseDown {
                    self.inject_mouse_down(x, y, button, click_count);
                } else {
                    self.inject_mouse_up(x, y, button, click_count);
                }
            }
            InputEventType::MouseScroll => {
                if let (Some((x, y)), Some((delta_x, delta_y))) = (coordinates(), deltas()) {
                    self.inject_scroll(x, y, delta_x, delta_y);
                }
            }
            InputEventType::MouseJog => {
                if let Some((delta_x, delta_y)) = deltas() {
                    self.inject_mouse_jog(delta_x, delta_y);
                }
            }
            InputEventType::KeyDown | InputEventType::KeyUp => {
                if let (Some(key_code), Some(modifier_flags)) =
                    (message.key_code, message.modifier_flags)
                {
                    self.inject_key(
                        key_code,
                        modifier_flags,
                        event_type == InputEventType::KeyDown,
                    );
                }
            }
            InputEventType::TextInput => {
                if let Some(text) = &message.text {
                    self.inject_text(text);
                }
            }
        }
    }

    /// 눌린 마우스 버튼의 up 을 현재 커서 위치에 보낸다(권한 검사 없음 — Swift 그대로).
    fn reset_state(&mut self) {
        if let Some(pressed) = self.pressed_mouse_button {
            let point = self.backend.cursor_location().unwrap_or(Point::ZERO);
            let (button, _, up) = mouse_mapping(pressed);
            self.backend.post(&SyntheticEvent::Mouse {
                event_type: up,
                location: point,
                button,
                click_state: None,
                button_number: None,
            });
        }
        self.pressed_mouse_button = None;
    }

    fn is_text_input_focused(&mut self) -> bool {
        if !self.ensure_accessibility_permission("text_focus_check", false) {
            return false;
        }
        self.backend
            .focused_element()
            .is_some_and(|element| is_text_input_element(&element))
    }
}
