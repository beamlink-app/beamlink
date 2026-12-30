//! 입력 주입 시험.
//!
//! 실제 커서·키 입력은 만들지 않는다. 주입기는 기록 fake 백엔드로만 돌리고, CG 이벤트는
//! [`build_cg_event_without_posting`] 으로 만들어 필드만 읽고 버린다(post 하지 않음).
//! 접근성 권한 프롬프트도 fake 다.

use std::sync::{Arc, Mutex};

use beamlink_host::{
    ANDROID_TO_MAC_KEY_CODES, FocusedElement, HostEvent, HostEventSink, InputBackend,
    InputInjector, InputSink, MouseButton, MouseEventType, Point, Rect, SelectedDisplayFrame,
    SyntheticEvent, build_cg_event_without_posting, cg_event_flags, event_flags,
    is_text_input_element, mac_virtual_key_code, mouse_mapping, screen_point,
};
use beamlink_protocol::{ControlMessage, ControlMessageType as T, InputEventType as E};

// ---------------------------------------------------------------- fakes

#[derive(Debug, Clone, PartialEq)]
enum Call {
    Warp(Point),
    Post(SyntheticEvent),
    Prompt,
    PushDown(Point),
}

struct BackendState {
    trusted: bool,
    prompt_grants: bool,
    cursor: Option<Point>,
    main_frame: Option<Rect>,
    focused: Option<FocusedElement>,
    calls: Vec<Call>,
}

#[derive(Clone)]
struct FakeBackend(Arc<Mutex<BackendState>>);

impl FakeBackend {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(BackendState {
            trusted: true,
            prompt_grants: false,
            cursor: Some(Point::new(100.0, 100.0)),
            main_frame: Some(Rect::new(0.0, 0.0, 1000.0, 500.0)),
            focused: None,
            calls: Vec::new(),
        })))
    }

    fn with<R>(&self, edit: impl FnOnce(&mut BackendState) -> R) -> R {
        edit(&mut self.0.lock().unwrap())
    }

    fn take_calls(&self) -> Vec<Call> {
        self.with(|state| std::mem::take(&mut state.calls))
    }

    fn posts(&self) -> Vec<SyntheticEvent> {
        self.take_calls()
            .into_iter()
            .filter_map(|call| match call {
                Call::Post(event) => Some(event),
                _ => None,
            })
            .collect()
    }
}

impl InputBackend for FakeBackend {
    fn is_process_trusted(&mut self) -> bool {
        self.with(|state| state.trusted)
    }

    fn prompt_for_trust(&mut self) -> bool {
        self.with(|state| {
            state.calls.push(Call::Prompt);
            if state.prompt_grants {
                state.trusted = true;
            }
            state.prompt_grants
        })
    }

    fn cursor_location(&mut self) -> Option<Point> {
        self.with(|state| state.cursor)
    }

    fn main_screen_frame(&mut self) -> Option<Rect> {
        self.with(|state| state.main_frame)
    }

    fn warp_cursor(&mut self, point: Point) {
        self.with(|state| {
            state.cursor = Some(point);
            state.calls.push(Call::Warp(point));
        });
    }

    fn post(&mut self, event: &SyntheticEvent) {
        self.with(|state| state.calls.push(Call::Post(event.clone())));
    }

    fn focused_element(&mut self) -> Option<FocusedElement> {
        self.with(|state| state.focused.clone())
    }

    fn push_down(&mut self, point: Point) {
        self.with(|state| state.calls.push(Call::PushDown(point)));
    }
}

/// 막힘 이벤트의 operation 만 모은다.
#[derive(Clone, Default)]
struct Blocked(Arc<Mutex<Vec<&'static str>>>);

impl Blocked {
    fn take(&self) -> Vec<&'static str> {
        std::mem::take(&mut self.0.lock().unwrap())
    }
}

impl HostEventSink for Blocked {
    fn emit(&mut self, event: HostEvent) {
        if let HostEvent::InputInjectionBlocked { operation } = event {
            self.0.lock().unwrap().push(operation);
        }
    }
}

struct Rig {
    backend: FakeBackend,
    blocked: Blocked,
    frame: SelectedDisplayFrame,
    injector: InputInjector<FakeBackend>,
}

impl Rig {
    fn new() -> Self {
        let backend = FakeBackend::new();
        let blocked = Blocked::default();
        let frame = SelectedDisplayFrame::new();
        let injector =
            InputInjector::new(backend.clone(), Box::new(blocked.clone()), frame.clone());
        Self {
            backend,
            blocked,
            frame,
            injector,
        }
    }

    fn feed(&mut self, message: ControlMessage) {
        self.injector.inject(&message);
    }
}

fn input(event_type: E, edit: impl FnOnce(&mut ControlMessage)) -> ControlMessage {
    let mut message = ControlMessage {
        event_type: Some(event_type),
        timestamp_us: Some(1),
        ..ControlMessage::new(T::InputEvent)
    };
    edit(&mut message);
    message
}

fn at(x: f64, y: f64) -> impl FnOnce(&mut ControlMessage) {
    move |message| {
        message.x = Some(x);
        message.y = Some(y);
    }
}

fn mouse(event_type: MouseEventType, location: Point, button: MouseButton) -> SyntheticEvent {
    SyntheticEvent::Mouse {
        event_type,
        location,
        button,
        click_state: None,
        button_number: None,
    }
}

fn moved(location: Point) -> SyntheticEvent {
    mouse(MouseEventType::MouseMoved, location, MouseButton::Left)
}

// ------------------------------------------------------- 키 표·플래그

/// 폰이 보내는 키 코드의 고정 표(`golden/android_key_codes_v1.txt`)를 적힌 순서대로 읽는다.
fn golden_key_table() -> Vec<(i64, u16)> {
    include_str!("golden/android_key_codes_v1.txt")
        .lines()
        .filter(|line| !line.starts_with('#'))
        .flat_map(|line| line.split(','))
        .map(str::trim)
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (key, value) = pair.split_once(':').expect("key: value");
            let value = value.trim().trim_start_matches("0x");
            (
                key.trim().parse::<i64>().unwrap(),
                u16::from_str_radix(value, 16).unwrap(),
            )
        })
        .collect()
}

#[test]
fn par_1_656_key_table_matches_the_golden_entry_for_entry() {
    let golden = golden_key_table();
    assert_eq!(golden.len(), 90);
    assert_eq!(ANDROID_TO_MAC_KEY_CODES.to_vec(), golden);
    let mut keys: Vec<i64> = golden.iter().map(|(key, _)| *key).collect();
    keys.sort_unstable();
    keys.dedup();
    assert_eq!(keys.len(), 90, "golden keys are unique");
}

#[test]
fn par_1_656_every_key_code_follows_the_swift_rule() {
    for key_code in -2i64..=65_537 {
        let expected = ANDROID_TO_MAC_KEY_CODES
            .iter()
            .find(|(android, _)| *android == key_code)
            .map(|(_, mac)| *mac)
            .or_else(|| u16::try_from(key_code).ok());
        assert_eq!(mac_virtual_key_code(key_code), expected, "{key_code}");
    }
    // 표에 없는 0..65535 는 그대로, 범위 밖은 주입하지 않는다.
    assert_eq!(mac_virtual_key_code(0), Some(0));
    assert_eq!(mac_virtual_key_code(65_535), Some(65_535));
    assert_eq!(mac_virtual_key_code(-1), None);
    assert_eq!(mac_virtual_key_code(65_536), None);
    // 대표 값: A, Enter, Del, 방향키.
    assert_eq!(mac_virtual_key_code(29), Some(0x00));
    assert_eq!(mac_virtual_key_code(66), Some(0x24));
    assert_eq!(mac_virtual_key_code(67), Some(0x33));
    assert_eq!(mac_virtual_key_code(19), Some(0x7E));
}

#[test]
fn d1_039_modifier_bits_map_to_cg_flags() {
    for bits in 0..16i64 {
        let mut expected = 0;
        if bits & 1 != 0 {
            expected |= event_flags::SHIFT;
        }
        if bits & 2 != 0 {
            expected |= event_flags::CONTROL;
        }
        if bits & 4 != 0 {
            expected |= event_flags::ALTERNATE;
        }
        if bits & 8 != 0 {
            expected |= event_flags::COMMAND;
        }
        assert_eq!(cg_event_flags(bits), expected, "{bits}");
    }
    assert_eq!(cg_event_flags(16), 0, "unknown bits are ignored");
}

#[test]
fn d1_070_buttons_map_like_swift() {
    assert_eq!(
        mouse_mapping(0),
        (
            MouseButton::Left,
            MouseEventType::LeftMouseDown,
            MouseEventType::LeftMouseUp
        )
    );
    assert_eq!(
        mouse_mapping(1),
        (
            MouseButton::Right,
            MouseEventType::RightMouseDown,
            MouseEventType::RightMouseUp
        )
    );
    assert_eq!(
        mouse_mapping(2),
        (
            MouseButton::Center,
            MouseEventType::OtherMouseDown,
            MouseEventType::OtherMouseUp
        )
    );
    assert_eq!(mouse_mapping(3).0, MouseButton::Left);
    assert_eq!(mouse_mapping(-1).0, MouseButton::Left);
}

// ------------------------------------------- CG 이벤트(만들기만, post 없음)

#[test]
fn par_1_656_every_mapped_key_builds_a_cg_event_with_that_keycode() {
    for (android, mac) in ANDROID_TO_MAC_KEY_CODES {
        for key_down in [true, false] {
            let fields = build_cg_event_without_posting(&SyntheticEvent::Key {
                virtual_key: mac,
                key_down,
                flags: cg_event_flags(15),
            })
            .expect("keyboard event");
            assert_eq!(fields.keycode, i64::from(mac), "android {android}");
            // kCGEventKeyDown 10, kCGEventKeyUp 11. modifier 키(0x36~0x3F)는 CG 가
            // kCGEventFlagsChanged 12 로 만든다 — Swift 의 같은 생성자를 swiftc 로 실측한 값.
            let expected = if (0x36..=0x3F).contains(&mac) {
                12
            } else if key_down {
                10
            } else {
                11
            };
            assert_eq!(fields.event_type, expected, "android {android}");
            assert_eq!(fields.flags, cg_event_flags(15));
        }
    }
}

#[test]
fn d1_070_mouse_events_carry_type_click_state_and_button_number() {
    let location = Point::new(12.0, 34.0);
    let all = [
        MouseEventType::LeftMouseDown,
        MouseEventType::LeftMouseUp,
        MouseEventType::RightMouseDown,
        MouseEventType::RightMouseUp,
        MouseEventType::MouseMoved,
        MouseEventType::LeftMouseDragged,
        MouseEventType::RightMouseDragged,
        MouseEventType::OtherMouseDown,
        MouseEventType::OtherMouseUp,
        MouseEventType::OtherMouseDragged,
    ];
    for event_type in all {
        let fields = build_cg_event_without_posting(&SyntheticEvent::Mouse {
            event_type,
            location,
            button: MouseButton::Left,
            click_state: Some(2),
            button_number: None,
        })
        .expect("mouse event");
        assert_eq!(fields.event_type, event_type as u32);
        assert_eq!(fields.click_state, 2);
        assert_eq!(fields.location, location);
    }
    let dragged = build_cg_event_without_posting(&SyntheticEvent::Mouse {
        event_type: MouseEventType::OtherMouseDragged,
        location,
        button: MouseButton::Center,
        click_state: Some(1),
        button_number: Some(2),
    })
    .unwrap();
    assert_eq!((dragged.click_state, dragged.button_number), (1, 2));
}

#[test]
fn d1_070_text_event_carries_utf16_and_clears_flags() {
    let utf16: Vec<u16> = "가😀a".encode_utf16().collect();
    assert_eq!(utf16.len(), 4);
    let fields = build_cg_event_without_posting(&SyntheticEvent::Text {
        key_down: true,
        utf16: utf16.clone(),
    })
    .unwrap();
    assert_eq!(fields.unicode, utf16);
    assert_eq!(fields.flags, 0);
    assert_eq!(fields.keycode, 0);
}

// ------------------------------------------------------- 좌표

#[test]
fn d1_070_screen_point_clamps_in_float_and_maps_into_the_frame() {
    let frame = Rect::new(-1920.0, 100.0, 1920.0, 1080.0);
    assert_eq!(screen_point(frame, 0.0, 0.0), Point::new(-1920.0, 100.0));
    assert_eq!(screen_point(frame, 1.0, 1.0), Point::new(0.0, 1180.0));
    assert_eq!(screen_point(frame, -0.5, 2.0), Point::new(-1920.0, 1180.0));
    // Float 반올림이 그대로 남는다(0.1f32 ≠ 0.1).
    let point = screen_point(Rect::new(0.0, 0.0, 1000.0, 1000.0), 0.1, 0.1);
    assert_eq!(point.x, f64::from(0.1f32) * 1000.0);
    assert_ne!(point.x, 100.0);
    // Swift max(0, min(1, nan)) = 1(swiftc 실측).
    assert_eq!(
        screen_point(Rect::new(0.0, 0.0, 10.0, 10.0), f32::NAN, 0.5),
        Point::new(10.0, 5.0)
    );
}

// ------------------------------------------------------- 주입기

#[test]
fn d1_039_mouse_move_warps_then_posts_moved_in_the_main_frame() {
    let mut rig = Rig::new();
    rig.feed(input(E::MouseMove, at(0.5, 0.25)));
    let point = Point::new(500.0, 125.0);
    assert_eq!(
        rig.backend.take_calls(),
        [Call::Warp(point), Call::Post(moved(point))]
    );
}

#[test]
fn d1_043_selected_display_frame_wins_over_the_main_screen() {
    let mut rig = Rig::new();
    rig.frame.set(Some(Rect::new(1000.0, 0.0, 200.0, 100.0)));
    rig.feed(input(E::MouseMove, at(1.0, 1.0)));
    assert_eq!(
        rig.backend.take_calls()[0],
        Call::Warp(Point::new(1200.0, 100.0))
    );
    rig.frame.set(None);
    rig.feed(input(E::MouseMove, at(1.0, 1.0)));
    assert_eq!(
        rig.backend.take_calls()[0],
        Call::Warp(Point::new(1000.0, 500.0))
    );
}

#[test]
fn d1_070_press_drag_release_and_click_count() {
    let mut rig = Rig::new();
    rig.feed(input(E::MouseDown, |m| {
        at(0.1, 0.2)(m);
        m.button = Some(1);
        m.click_count = Some(2);
    }));
    let down_at = Point::new(f64::from(0.1f32) * 1000.0, f64::from(0.2f32) * 500.0);
    assert_eq!(
        rig.backend.take_calls(),
        [
            Call::Warp(down_at),
            Call::Post(moved(down_at)),
            Call::Post(SyntheticEvent::Mouse {
                event_type: MouseEventType::RightMouseDown,
                location: down_at,
                button: MouseButton::Right,
                click_state: Some(2),
                button_number: None,
            }),
        ]
    );

    rig.feed(input(E::MouseMove, at(0.5, 0.5)));
    let drag_at = Point::new(500.0, 250.0);
    assert_eq!(
        rig.backend.posts(),
        [SyntheticEvent::Mouse {
            event_type: MouseEventType::RightMouseDragged,
            location: drag_at,
            button: MouseButton::Right,
            click_state: Some(1),
            button_number: Some(1),
        }]
    );

    // click_count 가 없으면 1.
    rig.feed(input(E::MouseUp, |m| {
        at(0.5, 0.5)(m);
        m.button = Some(1);
    }));
    let posts = rig.backend.posts();
    assert_eq!(
        posts.last(),
        Some(&SyntheticEvent::Mouse {
            event_type: MouseEventType::RightMouseUp,
            location: drag_at,
            button: MouseButton::Right,
            click_state: Some(1),
            button_number: None,
        })
    );
    rig.feed(input(E::MouseMove, at(0.0, 0.0)));
    assert_eq!(rig.backend.posts(), [moved(Point::new(0.0, 0.0))]);
}

#[test]
fn d1_070_reset_state_releases_the_pressed_button_once() {
    let mut rig = Rig::new();
    rig.feed(input(E::MouseDown, |m| {
        at(0.5, 0.5)(m);
        m.button = Some(0);
    }));
    rig.backend.take_calls();
    rig.backend
        .with(|state| state.cursor = Some(Point::new(7.0, 8.0)));
    rig.injector.reset_state();
    assert_eq!(
        rig.backend.posts(),
        [mouse(
            MouseEventType::LeftMouseUp,
            Point::new(7.0, 8.0),
            MouseButton::Left
        )]
    );
    rig.injector.reset_state();
    assert!(rig.backend.posts().is_empty());
}

#[test]
fn d1_070_scroll_rounds_float_deltas_and_swaps_axes() {
    let mut rig = Rig::new();
    for (dx, dy, wheel2, wheel1) in [
        (2.5, -2.5, 3, -3),
        (0.4, 0.6, 0, 1),
        (-0.5, 1.49, -1, 1),
        (0.0, 120.0, 0, 120),
    ] {
        rig.feed(input(E::MouseScroll, |m| {
            at(0.0, 1.0)(m);
            m.scroll_delta_x = Some(dx);
            m.scroll_delta_y = Some(dy);
        }));
        assert_eq!(
            rig.backend.take_calls(),
            [Call::Post(SyntheticEvent::Scroll {
                location: Point::new(0.0, 500.0),
                wheel1,
                wheel2,
            })],
            "{dx} {dy}"
        );
    }
}

#[test]
fn d1_070_jog_moves_relative_to_the_cursor_and_clamps_to_the_main_frame() {
    let mut rig = Rig::new();
    rig.feed(input(E::MouseJog, |m| {
        m.scroll_delta_x = Some(-25.0);
        m.scroll_delta_y = Some(10.0);
    }));
    let next = Point::new(75.0, 110.0);
    assert_eq!(
        rig.backend.take_calls(),
        [
            Call::Warp(next),
            Call::Post(moved(next)),
            Call::Post(moved(next))
        ]
    );
    rig.feed(input(E::MouseJog, |m| {
        m.scroll_delta_x = Some(-10_000.0);
        m.scroll_delta_y = Some(10_000.0);
    }));
    assert_eq!(
        rig.backend.take_calls()[0],
        Call::Warp(Point::new(0.0, 500.0))
    );
}

/// Swift `testMouseJogRequestsAccessibilityBeforeCursorWarp`: jog 는 접근성 권한을 먼저
/// 확인(필요하면 프롬프트)하고, 권한이 없으면 커서를 옮기지 않는다.
#[test]
fn d1_070_jog_asks_for_accessibility_before_warping_and_never_warps_without_it() {
    // 거부: 프롬프트 한 번만 남고 워프·이벤트가 없다. 막힘은 한 번 보고된다.
    let mut rig = Rig::new();
    rig.backend.with(|state| state.trusted = false);
    for _ in 0..2 {
        rig.feed(input(E::MouseJog, |m| {
            m.scroll_delta_x = Some(5.0);
            m.scroll_delta_y = Some(5.0);
        }));
    }
    assert_eq!(rig.backend.take_calls(), [Call::Prompt]);
    assert_eq!(rig.blocked.take(), ["mouse_jog"]);
    assert_eq!(
        rig.backend.with(|state| state.cursor),
        Some(Point::new(100.0, 100.0))
    );

    // 프롬프트가 권한을 주면 그 뒤에 워프한다(순서: 프롬프트 → 워프 → 이동 이벤트).
    let mut rig = Rig::new();
    rig.backend.with(|state| {
        state.trusted = false;
        state.prompt_grants = true;
    });
    rig.feed(input(E::MouseJog, |m| {
        m.scroll_delta_x = Some(5.0);
        m.scroll_delta_y = Some(5.0);
    }));
    let next = Point::new(105.0, 105.0);
    assert_eq!(
        rig.backend.take_calls(),
        [
            Call::Prompt,
            Call::Warp(next),
            Call::Post(moved(next)),
            Call::Post(moved(next))
        ]
    );
    assert!(rig.blocked.take().is_empty());
}

#[test]
fn d1_039_keys_carry_mapped_code_and_flags_and_unknown_range_is_dropped() {
    let mut rig = Rig::new();
    rig.feed(input(E::KeyDown, |m| {
        m.key_code = Some(29);
        m.modifier_flags = Some(1 | 8);
    }));
    rig.feed(input(E::KeyUp, |m| {
        m.key_code = Some(29);
        m.modifier_flags = Some(0);
    }));
    rig.feed(input(E::KeyDown, |m| {
        m.key_code = Some(70_000);
        m.modifier_flags = Some(0);
    }));
    assert_eq!(
        rig.backend.posts(),
        [
            SyntheticEvent::Key {
                virtual_key: 0x00,
                key_down: true,
                flags: event_flags::SHIFT | event_flags::COMMAND,
            },
            SyntheticEvent::Key {
                virtual_key: 0x00,
                key_down: false,
                flags: 0,
            },
        ]
    );
}

/// 폰 Dock 버튼(⌥⌘D): 주 모니터가 아닌 화면을 보면 그 화면 바닥을 밀고, 주 모니터면 키를 그대로 누른다.
#[test]
fn the_dock_key_pulls_the_dock_to_the_screen_being_viewed() {
    let press = |rig: &mut Rig, modifiers: i64| {
        for event in [E::KeyDown, E::KeyUp] {
            rig.feed(input(event, |m| {
                m.key_code = Some(32);
                m.modifier_flags = Some(modifiers);
            }));
        }
    };
    let mut rig = Rig::new();
    rig.frame.set(Some(Rect::new(1000.0, 0.0, 400.0, 800.0)));
    press(&mut rig, 4 | 8);
    assert_eq!(
        rig.backend.take_calls(),
        [Call::PushDown(Point::new(1200.0, 799.0))]
    );
    // 다른 조합의 D 는 그대로.
    press(&mut rig, 8);
    assert_eq!(rig.backend.posts().len(), 2);
    for frame in [None, Some(Rect::new(0.0, 0.0, 1000.0, 500.0))] {
        rig.frame.set(frame);
        press(&mut rig, 4 | 8);
        assert_eq!(rig.backend.posts().len(), 2, "{frame:?}");
    }
}

#[test]
fn d1_039_text_input_posts_utf16_down_and_up() {
    let mut rig = Rig::new();
    rig.feed(input(E::TextInput, |m| m.text = Some("한😀".to_string())));
    let utf16: Vec<u16> = "한😀".encode_utf16().collect();
    assert_eq!(
        rig.backend.posts(),
        [
            SyntheticEvent::Text {
                key_down: true,
                utf16: utf16.clone()
            },
            SyntheticEvent::Text {
                key_down: false,
                utf16
            },
        ]
    );
    rig.feed(input(E::TextInput, |m| m.text = Some(String::new())));
    assert!(rig.backend.posts().is_empty());
}

#[test]
fn d1_039_messages_missing_required_fields_are_ignored() {
    let mut rig = Rig::new();
    rig.feed(input(E::MouseMove, |m| m.x = Some(0.5)));
    rig.feed(input(E::MouseDown, at(0.5, 0.5)));
    rig.feed(input(E::MouseScroll, at(0.5, 0.5)));
    rig.feed(input(E::MouseJog, |m| m.scroll_delta_x = Some(1.0)));
    rig.feed(input(E::KeyDown, |m| m.key_code = Some(29)));
    rig.feed(input(E::TextInput, |_| {}));
    rig.feed(ControlMessage {
        x: Some(0.5),
        y: Some(0.5),
        ..ControlMessage::new(T::InputEvent)
    });
    let mut not_input = input(E::MouseMove, at(0.5, 0.5));
    not_input.message_type = T::Ping;
    rig.feed(not_input);
    assert!(rig.backend.take_calls().is_empty());
}

#[test]
fn d1_039_bursts_are_not_capped() {
    let mut rig = Rig::new();
    for index in 0..1_000 {
        rig.feed(input(E::MouseMove, at(f64::from(index) / 1_000.0, 0.5)));
    }
    assert_eq!(rig.backend.posts().len(), 1_000);
}

#[test]
fn d1_070_missing_permission_blocks_and_reports_once() {
    let mut rig = Rig::new();
    rig.backend.with(|state| state.trusted = false);
    rig.feed(input(E::MouseMove, at(0.5, 0.5)));
    rig.feed(input(E::KeyDown, |m| {
        m.key_code = Some(29);
        m.modifier_flags = Some(0);
    }));
    assert!(rig.backend.take_calls().is_empty(), "no prompt, no post");
    assert_eq!(rig.blocked.take(), ["mouse_move"]);

    // mouse_down 은 첫 실패 때 한 번만 프롬프트한다.
    for _ in 0..2 {
        rig.feed(input(E::MouseDown, |m| {
            at(0.5, 0.5)(m);
            m.button = Some(0);
        }));
    }
    assert_eq!(rig.backend.take_calls(), [Call::Prompt]);
    assert!(rig.blocked.take().is_empty(), "already reported");

    // 권한이 생기면 다시 보고할 수 있는 상태로 돌아간다.
    rig.backend.with(|state| state.trusted = true);
    rig.feed(input(E::MouseMove, at(0.5, 0.5)));
    assert_eq!(rig.backend.posts().len(), 1);
    rig.backend.with(|state| state.trusted = false);
    rig.feed(input(E::TextInput, |m| m.text = Some("x".into())));
    assert_eq!(rig.blocked.take(), ["text_input"]);
    assert!(!rig.injector.is_text_input_focused());
}

#[test]
fn d1_070_start_prompt_that_grants_lets_injection_through() {
    let mut rig = Rig::new();
    rig.backend.with(|state| {
        state.trusted = false;
        state.prompt_grants = true;
    });
    rig.injector.request_accessibility_permission_if_needed();
    assert_eq!(rig.backend.take_calls(), [Call::Prompt]);
    assert!(rig.blocked.take().is_empty());
    rig.feed(input(E::MouseMove, at(0.0, 0.0)));
    assert_eq!(rig.backend.posts().len(), 1);
}

#[test]
fn d1_040_text_focus_roles() {
    let element = |role: Option<&str>, subrole: Option<&str>| FocusedElement {
        role: role.map(String::from),
        subrole: subrole.map(String::from),
    };
    for role in ["AXTextField", "AXTextArea", "AXComboBox"] {
        assert!(is_text_input_element(&element(Some(role), None)), "{role}");
    }
    assert!(is_text_input_element(&element(
        Some("AXGroup"),
        Some("AXSearchField")
    )));
    assert!(!is_text_input_element(&element(Some("AXButton"), None)));
    assert!(!is_text_input_element(&element(None, None)));

    let mut rig = Rig::new();
    assert!(!rig.injector.is_text_input_focused(), "no focused element");
    rig.backend
        .with(|state| state.focused = Some(element(Some("AXTextArea"), None)));
    assert!(rig.injector.is_text_input_focused());
}
