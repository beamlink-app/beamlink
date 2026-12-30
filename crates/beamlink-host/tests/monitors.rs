//! 모니터 목록·선택과 영상 설정 비율 맞춤 시험.
//!
//! 디스플레이는 고정 fake 다 — 실제 CGGetActiveDisplayList·NSScreen 은 부르지 않는다.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use beamlink_host::{
    DisplayEnumerator, DisplaySelection, HostTransport, MonitorDirectory, Monitors, Rect,
    ScreenInfo, SelectedDisplayFrame, VideoEncoderConfig, expanded_video_config, parse_display_id,
    shared_event_sink, testing::Recorder, video_config_fitted_to,
};
use beamlink_protocol::{ControlMessage, ControlMessageType as T, MonitorInfo};
use beamlink_quic::TransportError;

// ---------------------------------------------------------------- fakes

struct DisplayState {
    active: Vec<u32>,
    bounds: HashMap<u32, Rect>,
    screens: HashMap<u32, ScreenInfo>,
    main: u32,
}

#[derive(Clone)]
struct FakeDisplays(Arc<Mutex<DisplayState>>);

impl FakeDisplays {
    /// 1: 메인 1920×1080(이름 있음, 2x), 2: 왼쪽 1280×1024(NSScreen 없음).
    fn two() -> Self {
        Self(Arc::new(Mutex::new(DisplayState {
            active: vec![1, 2],
            bounds: HashMap::from([
                (1, Rect::new(0.0, 0.0, 1920.0, 1080.0)),
                (2, Rect::new(-1280.0, 0.0, 1280.0, 1024.0)),
                (7, Rect::new(1920.0, 0.0, 1440.0, 900.0)),
                (8, Rect::new(3360.0, 0.0, 1440.0, 900.0)),
            ]),
            screens: HashMap::from([(
                1,
                ScreenInfo {
                    localized_name: "Built-in Retina Display".into(),
                    backing_scale_factor: 2.0,
                },
            )]),
            main: 1,
        })))
    }

    fn set_active(&self, active: Vec<u32>) {
        self.0.lock().unwrap().active = active;
    }
}

impl DisplayEnumerator for FakeDisplays {
    fn active_display_ids(&self) -> Vec<u32> {
        self.0.lock().unwrap().active.clone()
    }

    fn display_bounds(&self, display_id: u32) -> Rect {
        self.0
            .lock()
            .unwrap()
            .bounds
            .get(&display_id)
            .copied()
            .unwrap_or(Rect::NULL)
    }

    fn main_display_id(&self) -> u32 {
        self.0.lock().unwrap().main
    }

    fn screen(&self, display_id: u32) -> Option<ScreenInfo> {
        self.0.lock().unwrap().screens.get(&display_id).cloned()
    }
}

#[derive(Default)]
struct Sent(Mutex<Vec<ControlMessage>>);

impl Sent {
    fn take(&self) -> Vec<ControlMessage> {
        std::mem::take(&mut self.0.lock().unwrap())
    }
}

impl HostTransport for Sent {
    fn send_control(&self, message: &ControlMessage) -> Result<(), TransportError> {
        self.0.lock().unwrap().push(message.clone());
        Ok(())
    }

    fn receive_control(&self) -> Result<Option<ControlMessage>, TransportError> {
        Ok(None)
    }

    fn is_control_stream_ready(&self) -> bool {
        true
    }

    fn disconnect_client(&self, _reason: &str) {}

    fn close_file_stream(&self) {}

    fn outstanding_datagram_count(&self) -> usize {
        0
    }
}

struct Rig {
    displays: FakeDisplays,
    virtual_ids: Arc<Mutex<Vec<u32>>>,
    sent: Arc<Sent>,
    frame: SelectedDisplayFrame,
    monitors: Monitors,
}

impl Rig {
    fn new() -> Self {
        let displays = FakeDisplays::two();
        let virtual_ids = Arc::new(Mutex::new(Vec::new()));
        let provider = Arc::clone(&virtual_ids);
        let sent = Arc::new(Sent::default());
        let frame = SelectedDisplayFrame::new();
        let monitors = Monitors::new(
            Arc::new(displays.clone()),
            Arc::new(move || provider.lock().unwrap().clone()),
            sent.clone(),
            shared_event_sink(Recorder::default().event_sink()),
            frame.clone(),
        );
        Self {
            displays,
            virtual_ids,
            sent,
            frame,
            monitors,
        }
    }

    /// 프라이버시 세션: GUI 가 만든 가상 디스플레이 7, 8.
    fn private() -> Self {
        let rig = Self::new();
        *rig.virtual_ids.lock().unwrap() = vec![7, 8];
        rig.displays.set_active(vec![1, 2, 7, 8]);
        rig
    }

    fn select(&self, monitor_id: Option<&str>) -> Option<String> {
        self.monitors.select(&ControlMessage {
            monitor_id: monitor_id.map(String::from),
            ..ControlMessage::new(T::MonitorSelect)
        })
    }

    fn list(&mut self) -> Vec<MonitorInfo> {
        self.monitors.send_monitor_list();
        let sent = self.sent.take();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].message_type, T::MonitorList);
        sent[0].monitors.clone().unwrap()
    }
}

fn info(
    id: &str,
    name: &str,
    frame: (u32, u32, i32, i32),
    scale: f64,
    primary: bool,
    selected: bool,
) -> MonitorInfo {
    MonitorInfo {
        id: id.into(),
        name: name.into(),
        width: frame.0,
        height: frame.1,
        x: frame.2,
        y: frame.3,
        scale,
        primary,
        selected,
    }
}

// ------------------------------------------------------------ 목록

#[test]
fn d1_043_list_names_physical_displays_and_ends_with_all() {
    let mut rig = Rig::new();
    assert_eq!(
        rig.list(),
        [
            info(
                "1",
                "Built-in Retina Display",
                (1920, 1080, 0, 0),
                2.0,
                true,
                false
            ),
            info("2", "Display 2", (1280, 1024, -1280, 0), 1.0, false, false),
            info(
                "ALL",
                "All monitors",
                (3200, 1080, -1280, 0),
                1.0,
                false,
                false
            ),
        ]
    );
    // 보낸 뒤 비어 있던 선택은 기본(메인)으로 채운다.
    assert_eq!(rig.monitors.selected_display_id(), Some(1));
    assert_eq!(rig.monitors.selection(), DisplaySelection::Single(1));
    assert_eq!(rig.frame.get(), Some(Rect::new(0.0, 0.0, 1920.0, 1080.0)));
    let again = rig.list();
    assert!(again[0].selected && !again[1].selected && !again[2].selected);
}

#[test]
fn d1_043_private_session_lists_only_virtual_displays_without_all() {
    let mut rig = Rig::private();
    assert_eq!(
        rig.list(),
        [
            info(
                "7",
                "BeamLink Virtual Display 0",
                (1440, 900, 1920, 0),
                1.0,
                false,
                false
            ),
            info(
                "8",
                "BeamLink Virtual Display 1",
                (1440, 900, 3360, 0),
                1.0,
                false,
                false
            ),
        ]
    );
    assert_eq!(rig.monitors.selected_display_id(), Some(7), "virtual first");
}

#[test]
fn d1_043_unreadable_display_uses_the_video_config_size() {
    let mut rig = Rig::new();
    rig.displays.set_active(vec![1, 99]);
    rig.monitors.video_config_applied(&VideoEncoderConfig {
        width: 1600,
        height: 900,
        ..VideoEncoderConfig::default()
    });
    let list = rig.list();
    assert_eq!((list[1].width, list[1].height, list[1].x), (1600, 900, 0));
}

// ------------------------------------------------------------ 선택

#[test]
fn d1_043_select_accepts_active_ids_and_moves_the_input_frame() {
    let mut rig = Rig::new();
    assert_eq!(rig.select(Some("2")), Some("2".to_string()));
    assert!(rig.monitors.user_selected_monitor());
    assert_eq!(rig.monitors.selection(), DisplaySelection::Single(2));
    assert_eq!(
        rig.frame.get(),
        Some(Rect::new(-1280.0, 0.0, 1280.0, 1024.0))
    );
    assert!(
        rig.sent.take().is_empty(),
        "SELECTED etc. are the session's"
    );
    let list = rig.list();
    assert!(!list[0].selected && list[1].selected);
}

#[test]
fn d1_043_invalid_selection_is_answered_with_display_not_found() {
    let rig = Rig::new();
    for (requested, echoed) in [
        (Some("9"), "9"),
        (Some("abc"), "abc"),
        (Some("-1"), "-1"),
        (None, "missing"),
    ] {
        assert_eq!(rig.select(requested), None);
        let sent = rig.sent.take();
        assert_eq!(sent.len(), 1, "{requested:?}");
        assert_eq!(sent[0].message_type, T::MonitorError);
        assert_eq!(sent[0].monitor_id.as_deref(), Some(echoed));
        assert_eq!(sent[0].error_message.as_deref(), Some("display not found"));
    }
    assert!(!rig.monitors.user_selected_monitor());
}

#[test]
fn d1_043_all_selects_the_whole_desktop() {
    let mut rig = Rig::new();
    assert_eq!(rig.select(Some("ALL")), Some("ALL".to_string()));
    assert_eq!(rig.monitors.selection(), DisplaySelection::All);
    assert_eq!(rig.monitors.selected_display_id(), None);
    assert_eq!(
        rig.frame.get(),
        Some(Rect::new(-1280.0, 0.0, 3200.0, 1080.0))
    );
    let list = rig.list();
    assert_eq!(
        list.iter().map(|m| m.selected).collect::<Vec<_>>(),
        [false, false, true]
    );
    // 목록 뒤에 id 는 채우지만 ALL 선택은 그대로 둔다.
    assert_eq!(rig.monitors.selection(), DisplaySelection::All);
}

#[test]
fn d1_043_private_session_validates_against_virtual_ids() {
    let rig = Rig::private();
    assert_eq!(rig.select(Some("1")), None, "physical display is hidden");
    assert_eq!(rig.sent.take()[0].message_type, T::MonitorError);
    assert_eq!(rig.select(Some("8")), Some("8".to_string()));
}

#[test]
fn d1_043_display_id_parsing_matches_swift_uint32() {
    // swiftc 로 `UInt32(String)` 을 실측한 표.
    for (text, expected) in [
        ("5", Some(5)),
        ("+5", Some(5)),
        ("-0", Some(0)),
        ("-1", None),
        ("", None),
        ("+", None),
        ("-", None),
        (" 5", None),
        ("5 ", None),
        ("007", Some(7)),
        ("4294967295", Some(u32::MAX)),
        ("4294967296", None),
        ("0x10", None),
        ("١٢", None),
    ] {
        assert_eq!(parse_display_id(text), expected, "[{text}]");
    }
}

// ------------------------------------------- 리셋·가상 디스플레이 변경

#[test]
fn d1_043_reset_returns_to_the_default_display() {
    let mut rig = Rig::new();
    rig.select(Some("2"));
    rig.monitors.reset_display_selection();
    assert!(!rig.monitors.user_selected_monitor());
    assert_eq!(rig.monitors.selected_display_id(), None);
    assert_eq!(rig.monitors.selection(), DisplaySelection::Single(1));
    assert_eq!(rig.frame.get(), Some(Rect::new(0.0, 0.0, 1920.0, 1080.0)));
}

#[test]
fn d1_043_host_keeps_the_users_choice_while_it_is_valid() {
    let mut rig = Rig::private();
    rig.monitors.virtual_displays_changed(&[7, 8]);
    assert_eq!(rig.select(Some("8")), Some("8".to_string()));
    // 7 이 사라져도 사용자가 고른 8 은 살아 있다.
    rig.displays.set_active(vec![1, 2, 8]);
    assert_eq!(rig.monitors.virtual_displays_changed(&[8]), None);
    assert_eq!(rig.monitors.selection(), DisplaySelection::Single(8));

    // 고른 디스플레이가 사라지면(활성 목록에 잠깐 남아 있어도) 첫 가상 디스플레이로.
    rig.displays.set_active(vec![1, 2, 8, 9]);
    assert_eq!(rig.monitors.virtual_displays_changed(&[9]), Some(9));
    assert!(!rig.monitors.user_selected_monitor());
    assert_eq!(rig.monitors.selection(), DisplaySelection::Single(9));

    // 가상 디스플레이가 모두 없어지면 메인으로.
    assert_eq!(rig.monitors.virtual_displays_changed(&[]), Some(1));
}

#[test]
fn d1_043_host_choice_follows_virtual_display_changes() {
    let mut rig = Rig::new();
    rig.monitors.send_monitor_list();
    rig.displays.set_active(vec![1, 2, 7]);
    assert_eq!(rig.monitors.virtual_displays_changed(&[7]), Some(7));
    assert_eq!(rig.frame.get(), Some(Rect::new(1920.0, 0.0, 1440.0, 900.0)));
}

// ------------------------------------------------ 영상 설정 맞춤

fn config(width: i32, height: i32) -> VideoEncoderConfig {
    VideoEncoderConfig {
        width,
        height,
        target_bitrate_bps: 4_000_000,
        ..VideoEncoderConfig::default()
    }
}

#[test]
fn w5_carryover_video_config_follows_the_display_aspect() {
    let base = config(1920, 1080);
    // 같은 비율(차이 0.01 이하)이면 그대로.
    assert_eq!(
        video_config_fitted_to(&base, Rect::new(0.0, 0.0, 3840.0, 2160.0)),
        base
    );
    // 더 좁으면 높이를 두고 폭을 줄인다: 1080 × 1.6 = 1728.
    let narrow = video_config_fitted_to(&base, Rect::new(0.0, 0.0, 1440.0, 900.0));
    assert_eq!((narrow.width, narrow.height), (1728, 1080));
    assert_eq!(narrow.target_bitrate_bps, base.target_bitrate_bps);
    // 더 넓으면 폭을 두고 높이를 줄인다: 1920 / (2560/1080) = 810.
    let wide = video_config_fitted_to(&base, Rect::new(0.0, 0.0, 2560.0, 1080.0));
    assert_eq!((wide.width, wide.height), (1920, 810));
    // 홀수는 짝수로 내린다: 1080 × (1000/999) = 1081.08 → 1081 → 1080.
    let odd = video_config_fitted_to(&base, Rect::new(0.0, 0.0, 1000.0, 999.0));
    assert_eq!((odd.width, odd.height), (1080, 1080));
    // 쓸 수 없는 프레임이면 그대로.
    assert_eq!(video_config_fitted_to(&base, Rect::NULL), base);
    assert_eq!(
        video_config_fitted_to(&base, Rect::new(0.0, 0.0, 0.0, 10.0)),
        base
    );
}

#[test]
fn w5_carryover_all_monitors_expands_area_and_raises_bitrate() {
    let base = config(1280, 720);
    let expanded = expanded_video_config(&base, Rect::new(0.0, 0.0, 3840.0, 1080.0), 2);
    assert_eq!((expanded.width, expanded.height), (2560, 720));
    assert_eq!(expanded.target_bitrate_bps, 8_000_000);
    // 한 대면 넓이는 같고 bitrate 는 내리지 않는다.
    let single = expanded_video_config(&base, Rect::new(0.0, 0.0, 1280.0, 720.0), 1);
    assert_eq!((single.width, single.height), (1280, 720));
    assert_eq!(single.target_bitrate_bps, 4_000_000);
    assert_eq!(expanded_video_config(&base, Rect::NULL, 2), base);
}

#[test]
fn w5_carryover_monitors_fit_the_capped_config_to_the_selection() {
    let rig = Rig::new();
    let base = config(1920, 1080);
    let capped = config(1280, 720);
    assert_eq!(rig.select(Some("2")), Some("2".to_string()));
    // 1280×1024 = 1.25 → 720 × 1.25 = 900.
    let fitted = rig.monitors.fit_video_config(&capped, &base);
    assert_eq!((fitted.width, fitted.height), (900, 720));
    rig.select(Some("ALL"));
    let all = rig.monitors.fit_video_config(&capped, &base);
    assert_eq!(
        all,
        expanded_video_config(&capped, Rect::new(-1280.0, 0.0, 3200.0, 1080.0), 2)
    );
}

#[test]
fn portrait_virtual_display_keeps_portrait_resolution_and_switches_from_physical() {
    // 세로 가상 화면(720×1560)에 1080p(1920×1080) 기준을 적용하면 세로 상한(1080×1920) 안에서 비율을 맞춘다.
    let base = config(1920, 1080);
    let portrait = video_config_fitted_to(&base, Rect::new(0.0, 0.0, 720.0, 1560.0));
    assert_eq!((portrait.width, portrait.height), (886, 1920));
    // 9:16 세로 화면은 1080×1920 그대로.
    let exact = video_config_fitted_to(&base, Rect::new(0.0, 0.0, 1080.0, 1920.0));
    assert_eq!((exact.width, exact.height), (1080, 1920));

    // 사용자가 물리 모니터(2)를 고른 상태에서 새 가상 디스플레이(7)가 생기면 가상 디스플레이로 전환한다.
    let mut rig = Rig::new();
    assert_eq!(rig.select(Some("2")), Some("2".to_string()));
    assert!(rig.monitors.user_selected_monitor());
    rig.displays.set_active(vec![1, 2, 7]);
    assert_eq!(rig.monitors.virtual_displays_changed(&[7]), Some(7));
    assert_eq!(rig.monitors.selection(), DisplaySelection::Single(7));
}
