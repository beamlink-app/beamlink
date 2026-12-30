//! 모니터 목록·선택 — Swift `main.swift:2102-2161`(기본 디스플레이·가상 디스플레이
//! 변경·재연결 리셋), `3273-3516`(MONITOR_SELECT/LIST/ERROR, 디스플레이 프레임,
//! `effectiveVideoConfig` 의 비율 맞춤)을 옮긴 것.
//!
//! 디스플레이 열거(CGGetActiveDisplayList·CGDisplayBounds·NSScreen)는
//! [`DisplayEnumerator`] 뒤에 있다(소관 seam). macOS 구현은
//! [`crate::macos::MacDisplays`], 테스트는 고정 디스플레이 fake 다.
//!
//! 선택 상태 하나를 세션(목록 송신·리셋), 라우터(MONITOR_SELECT), 품질(영상 설정
//! 맞춤), 입력(선택 프레임)이 함께 쓴다 — [`Monitors`] 복제본끼리 공유한다. 선택이
//! 바뀌면 입력 주입의 [`SelectedDisplayFrame`] 도 바꾼다(Swift `setSelectedDisplayFrame`).

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use beamlink_protocol::{ControlMessage, ControlMessageType as T, MonitorInfo};

use crate::config::VideoEncoderConfig;
use crate::events::HostEvent;
use crate::geometry::Rect;
use crate::input::SelectedDisplayFrame;
use crate::seams::{HostTransport, MonitorDirectory, SharedEventSink, emit_shared};

/// 디스플레이 열거. 모두 읽기만 한다.
pub trait DisplayEnumerator: Send + Sync {
    /// `CGGetActiveDisplayList`. 실패하거나 0개면 `NSScreen.screens` 의
    /// `NSScreenNumber`(Swift `activeDisplayIDs`).
    fn active_display_ids(&self) -> Vec<u32>;
    /// `CGDisplayBounds` 그대로(null·빈 값도 그대로 — 대체 프레임은 호출자가 고른다).
    fn display_bounds(&self, display_id: u32) -> Rect;
    /// `CGMainDisplayID()`.
    fn main_display_id(&self) -> u32;
    /// `NSScreenNumber` 가 같은 `NSScreen`.
    fn screen(&self, display_id: u32) -> Option<ScreenInfo>;
}

/// `NSScreen` 에서 쓰는 값.
#[derive(Debug, Clone, PartialEq)]
pub struct ScreenInfo {
    /// `localizedName`(nil 이면 빈 문자열로 둔다 — 그러면 목록 검증에서 걸려 송신 실패
    /// 로그가 된다).
    pub localized_name: String,
    pub backing_scale_factor: f64,
}

/// GUI 가 만든 가상 디스플레이 id(프라이버시 세션이면 비어 있지 않다) — Swift
/// `virtualDisplayIDsProvider`.
pub type VirtualDisplayIds = Arc<dyn Fn() -> Vec<u32> + Send + Sync>;

/// Swift `ScreenCaptureDisplaySelection`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplaySelection {
    Main,
    Single(u32),
    All,
}

struct MonitorController {
    displays: Arc<dyn DisplayEnumerator>,
    virtual_ids: VirtualDisplayIds,
    transport: Arc<dyn HostTransport>,
    events: SharedEventSink,
    input_frame: SelectedDisplayFrame,
    /// 디스플레이 프레임을 못 읽을 때 쓰는 크기(세션 영상 설정의 폭·높이).
    fallback_size: (i32, i32),
    selection: DisplaySelection,
    selected_display_id: Option<u32>,
    /// 사용자가 고른 뒤에는 Host 가 스스로 바꾸지 않는다(가상 디스플레이 변경 포함).
    user_selected_monitor: bool,
    last_known_virtual_ids: Vec<u32>,
}

/// 모니터 선택 상태 공유 핸들. [`MonitorDirectory`] 로 세션 코어에 들어간다.
#[derive(Clone)]
pub struct Monitors(Arc<Mutex<MonitorController>>);

impl Monitors {
    pub fn new(
        displays: Arc<dyn DisplayEnumerator>,
        virtual_ids: VirtualDisplayIds,
        transport: Arc<dyn HostTransport>,
        events: SharedEventSink,
        input_frame: SelectedDisplayFrame,
    ) -> Self {
        let defaults = VideoEncoderConfig::default();
        Self(Arc::new(Mutex::new(MonitorController {
            displays,
            virtual_ids,
            transport,
            events,
            input_frame,
            fallback_size: (defaults.width, defaults.height),
            selection: DisplaySelection::Main,
            selected_display_id: None,
            user_selected_monitor: false,
            last_known_virtual_ids: Vec::new(),
        })))
    }

    fn controller(&self) -> MutexGuard<'_, MonitorController> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn selection(&self) -> DisplaySelection {
        self.controller().selection
    }

    pub fn selected_display_id(&self) -> Option<u32> {
        self.controller().selected_display_id
    }

    pub fn user_selected_monitor(&self) -> bool {
        self.controller().user_selected_monitor
    }

    /// MONITOR_SELECT(`main.swift:3273-3324`). 받아들였으면 선택한 id(`"ALL"` 포함)를
    /// 돌려준다 — 이어지는 MONITOR_SELECTED·VIDEO_CONFIG·LIST·캡처 재시작은 세션 몫이다.
    /// 무효면 MONITOR_ERROR("display not found")를 보내고 `None`.
    pub fn select(&self, message: &ControlMessage) -> Option<String> {
        self.controller().select(message.monitor_id.as_deref())
    }

    /// `effectiveVideoConfig` 의 디스플레이 부분: 단계 상한을 씌운 `adaptive` 를 선택한
    /// 디스플레이 비율에 맞추거나(단일), 전체 데스크톱 크기로 넓힌다(ALL).
    pub fn fit_video_config(
        &self,
        adaptive: &VideoEncoderConfig,
        base: &VideoEncoderConfig,
    ) -> VideoEncoderConfig {
        self.controller().fit_video_config(adaptive, base)
    }
}

impl MonitorDirectory for Monitors {
    fn send_monitor_list(&mut self) {
        self.controller().send_monitor_list();
    }

    fn reset_display_selection(&mut self) {
        self.controller().reset_display_selection();
    }

    fn video_config_applied(&mut self, config: &VideoEncoderConfig) {
        self.controller().fallback_size = (config.width, config.height);
    }

    fn virtual_displays_changed(&mut self, ids: &[u32]) -> Option<u32> {
        self.controller().virtual_displays_changed(ids)
    }
}

impl MonitorController {
    fn emit(&self, event: HostEvent) {
        emit_shared(&self.events, event);
    }

    fn fallback_frame(&self, size: (i32, i32)) -> Rect {
        Rect::new(0.0, 0.0, f64::from(size.0), f64::from(size.1))
    }

    /// Swift `displayFrame(for:)`: null·빈 프레임이면 영상 설정 크기의 대체 프레임.
    fn display_frame(&self, display_id: u32, size: (i32, i32)) -> Rect {
        let frame = self.displays.display_bounds(display_id);
        if frame.is_null() || frame.is_empty() {
            self.fallback_frame(size)
        } else {
            frame
        }
    }

    fn desktop_frame(&self, size: (i32, i32)) -> Rect {
        self.displays
            .active_display_ids()
            .into_iter()
            .fold(Rect::NULL, |partial, display_id| {
                partial.union(&self.display_frame(display_id, size))
            })
    }

    fn selected_display_frame(&self, size: (i32, i32)) -> Rect {
        match self.selection {
            DisplaySelection::All => self.desktop_frame(size),
            DisplaySelection::Single(display_id) => self.display_frame(display_id, size),
            DisplaySelection::Main => self.display_frame(self.displays.main_display_id(), size),
        }
    }

    /// 프라이버시 세션은 가상 디스플레이가 기본이다(물리 화면은 가려져 있다).
    fn default_display_id(&self) -> u32 {
        (self.virtual_ids)()
            .first()
            .copied()
            .unwrap_or_else(|| self.displays.main_display_id())
    }

    fn set_input_frame(&self, frame: Rect) {
        self.input_frame.set(Some(frame));
    }

    fn reset_display_selection(&mut self) {
        self.selected_display_id = None;
        self.user_selected_monitor = false;
        let default_id = self.default_display_id();
        self.selection = DisplaySelection::Single(default_id);
        self.set_input_frame(self.display_frame(default_id, self.fallback_size));
    }

    fn select(&mut self, monitor_id: Option<&str>) -> Option<String> {
        let size = self.fallback_size;
        if monitor_id == Some(ControlMessage::ALL_MONITORS_ID) {
            self.user_selected_monitor = true;
            self.selected_display_id = None;
            self.selection = DisplaySelection::All;
            self.set_input_frame(self.desktop_frame(size));
            return Some(ControlMessage::ALL_MONITORS_ID.to_string());
        }
        // 프라이버시 세션은 목록이 가상 디스플레이만이라 검증도 가상 id 로 한다.
        let virtual_ids = (self.virtual_ids)();
        let valid_ids = if virtual_ids.is_empty() {
            self.displays.active_display_ids()
        } else {
            virtual_ids
        };
        let display_id = monitor_id
            .and_then(parse_display_id)
            .filter(|display_id| valid_ids.contains(display_id));
        let (Some(monitor_id), Some(display_id)) = (monitor_id, display_id) else {
            self.send_monitor_error(monitor_id.unwrap_or("missing"), "display not found");
            return None;
        };
        self.user_selected_monitor = true;
        self.selected_display_id = Some(display_id);
        self.selection = DisplaySelection::Single(display_id);
        self.set_input_frame(self.display_frame(display_id, size));
        Some(monitor_id.to_string())
    }

    fn send_monitor_error(&self, monitor_id: &str, message: &str) {
        let error = ControlMessage {
            error_message: Some(message.to_string()),
            monitor_id: Some(monitor_id.to_string()),
            ..ControlMessage::new(T::MonitorError)
        };
        if let Ok(error) = error.validated() {
            let _ = self.transport.send_control(&error);
        }
    }

    /// Swift `sendMonitorList`: 프라이버시 세션이면 가상 디스플레이만(이름은 생성 순서),
    /// 아니면 물리 디스플레이 + 끝에 "All monitors". 보낸 뒤 선택이 비어 있으면 기본
    /// 디스플레이로 채운다.
    fn send_monitor_list(&mut self) {
        let size = self.fallback_size;
        let virtual_ids = (self.virtual_ids)();
        let is_private_session = !virtual_ids.is_empty();
        let ids = if is_private_session {
            virtual_ids
        } else {
            self.displays.active_display_ids()
        };
        let main_id = self.displays.main_display_id();
        let mut monitors = Vec::with_capacity(ids.len() + 1);
        for (index, display_id) in ids.into_iter().enumerate() {
            let screen = self.displays.screen(display_id);
            let frame = self.display_frame(display_id, size);
            let name = if is_private_session {
                format!("BeamLink Virtual Display {index}")
            } else {
                match &screen {
                    Some(screen) => screen.localized_name.clone(),
                    None => format!("Display {display_id}"),
                }
            };
            monitors.push(MonitorInfo {
                id: display_id.to_string(),
                name,
                width: monitor_extent(frame.width),
                height: monitor_extent(frame.height),
                x: monitor_origin(frame.x),
                y: monitor_origin(frame.y),
                scale: screen.map_or(1.0, |screen| screen.backing_scale_factor),
                primary: display_id == main_id,
                selected: self.selection != DisplaySelection::All
                    && self.selected_display_id == Some(display_id),
            });
        }
        // "All monitors" 는 물리 화면까지 합성한다 — 프라이버시 세션에서는 대부분 검은
        // 화면이라 넣지 않는다.
        if !is_private_session {
            let desktop = self.desktop_frame(size);
            monitors.push(MonitorInfo {
                id: ControlMessage::ALL_MONITORS_ID.to_string(),
                name: "All monitors".to_string(),
                width: monitor_extent(desktop.width),
                height: monitor_extent(desktop.height),
                x: monitor_origin(desktop.x),
                y: monitor_origin(desktop.y),
                scale: 1.0,
                primary: false,
                selected: self.selection == DisplaySelection::All,
            });
        }
        let list = ControlMessage {
            monitors: Some(monitors),
            ..ControlMessage::new(T::MonitorList)
        };
        let sent = list
            .validated()
            .map_err(|error| error.to_string())
            .and_then(|list| {
                self.transport
                    .send_control(&list)
                    .map_err(|error| error.to_string())
            });
        if let Err(message) = sent {
            self.emit(HostEvent::log(
                "beamlink_real_msquic_monitor_list_send_failed",
                vec![("message", message)],
            ));
        }
        if self.selected_display_id.is_none() {
            let default_id = self.default_display_id();
            self.selected_display_id = Some(default_id);
            if self.selection != DisplaySelection::All {
                self.selection = DisplaySelection::Single(default_id);
                self.set_input_frame(self.display_frame(default_id, size));
            }
        }
    }

    /*
     * 가상 디스플레이 생성 시 물리 모니터 선택에서 가상 디스플레이로 전환
     *
     * 변경 전 정책 - `user_selected_monitor` 가 켜져 있고 선택한 물리 모니터가 아직 살아 있으면
     *   새 가상 디스플레이가 생겨도 전환하지 않았다(폰 맞춤 단독 모드 등에서 물리 모니터에 고정됨).
     * 변경 후 정책 - 가상 디스플레이 목록(`ids`)이 비어 있지 않은데 현재 선택이 그 목록에 없으면
     *   (물리 모니터를 보고 있던 상태) 첫 가상 디스플레이로 전환한다. 이미 가상 디스플레이 중 하나를
     *   사용자가 골랐고 그 디스플레이가 살아 있으면 그대로 유지한다.
     * 변경 이유 - 폰 맞춤 가상 화면을 켰을 때 이전 모니터 선택 때문에 물리 모니터에 묶여 있던 결함 수정.
     * 영향 범위 - 가상 디스플레이 집합이 바뀌는 시점의 캡처 대상 선택.
     */
    fn virtual_displays_changed(&mut self, ids: &[u32]) -> Option<u32> {
        let vanished: Vec<u32> = self
            .last_known_virtual_ids
            .iter()
            .copied()
            .filter(|display_id| !ids.contains(display_id))
            .collect();
        self.last_known_virtual_ids = ids.to_vec();
        // 방금 사라진 가상 디스플레이는 WindowServer 가 잠깐 계속 보고하므로 활성 목록만
        // 보고는 알 수 없다.
        let selected_vanished = self
            .selected_display_id
            .is_some_and(|selected| vanished.contains(&selected));
        let selection_invalid = self
            .selected_display_id
            .is_some_and(|selected| !self.displays.active_display_ids().contains(&selected));
        let selected_not_in_virtual = !ids.is_empty()
            && self
                .selected_display_id
                .is_none_or(|selected| !ids.contains(&selected));
        if self.user_selected_monitor
            && !selection_invalid
            && !selected_vanished
            && !selected_not_in_virtual
        {
            return None;
        }
        self.user_selected_monitor = false;
        let target = ids
            .first()
            .copied()
            .unwrap_or_else(|| self.displays.main_display_id());
        self.selected_display_id = Some(target);
        self.selection = DisplaySelection::Single(target);
        self.set_input_frame(self.display_frame(target, self.fallback_size));
        Some(target)
    }

    fn fit_video_config(
        &self,
        adaptive: &VideoEncoderConfig,
        base: &VideoEncoderConfig,
    ) -> VideoEncoderConfig {
        let size = (base.width, base.height);
        match self.selection {
            DisplaySelection::All => expanded_video_config(
                adaptive,
                self.selected_display_frame(size),
                self.displays.active_display_ids().len(),
            ),
            DisplaySelection::Single(_) | DisplaySelection::Main => {
                video_config_fitted_to(adaptive, self.selected_display_frame(size))
            }
        }
    }
}

/// Swift `UInt32(String)`: 부호(+/-) 하나와 10진 숫자 하나 이상. 음수는 0 만 된다.
pub fn parse_display_id(text: &str) -> Option<u32> {
    let (negative, digits) = match text.as_bytes().first() {
        Some(b'+') => (false, &text[1..]),
        Some(b'-') => (true, &text[1..]),
        _ => (false, text),
    };
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let mut value: u32 = 0;
    for byte in digits.bytes() {
        value = value.checked_mul(10)?.checked_add(u32::from(byte - b'0'))?;
    }
    if negative && value != 0 {
        return None;
    }
    Some(value)
}

/// `UInt32(max(1, Int(width)))` — Int 는 0 쪽으로 버린다.
fn monitor_extent(value: f64) -> u32 {
    let truncated = value as i64;
    truncated.max(1).clamp(1, i64::from(u32::MAX)) as u32
}

/// `Int32(origin)` — Swift 는 범위 밖(null 프레임의 무한대 포함)에서 trap 하지만 여기서는
/// 포화한다(외부 계약 아님).
fn monitor_origin(value: f64) -> i32 {
    value as i32
}

fn even_video_dimension(value: i64) -> i64 {
    (value - value % 2).max(2)
}

/*
 * 세로(portrait) 디스플레이의 영상 인코딩 크기 계산
 *
 * 변경 전 정책 - 가로 기준 상한(base.width × base.height, 예 1920×1080)을 그대로 써서 세로 가상 화면
 *   (예 720×1560)의 높이가 base.height(1080)로 잘려 폭이 498px 이하로 뭉개졌다.
 * 변경 후 정책 - 디스플레이가 세로(height > width)면 상한 박스도 세로 방향(min(w,h) × max(w,h), 예
 *   1080×1920)으로 회전해 비율을 맞춘다. 가로·정사각 디스플레이는 기존과 같다.
 * 변경 이유 - 폰 맞춤 세로 가상 화면이 저해상도로 뭉개지던 결함 수정.
 * 영향 범위 - 세로 비율 디스플레이의 인코딩 해상도 계산. 가로 모니터는 변화 없다.
 */
/// 비율 차이가 0.01 을 넘으면 기준 크기 안에서 프레임 비율로 줄인다(짝수, 최소 2).
pub fn video_config_fitted_to(base: &VideoEncoderConfig, frame: Rect) -> VideoEncoderConfig {
    if !(frame.width > 0.0 && frame.height > 0.0) {
        return *base;
    }
    let frame_aspect = frame.width / frame.height;
    if !(frame_aspect.is_finite() && frame_aspect > 0.0) {
        return *base;
    }
    let raw_width = i64::from(base.width).max(2);
    let raw_height = i64::from(base.height).max(2);
    let (base_width, base_height) = if frame.height > frame.width {
        (raw_width.min(raw_height), raw_width.max(raw_height))
    } else {
        (raw_width, raw_height)
    };
    let base_aspect = base_width as f64 / base_height as f64;
    if (frame_aspect - base_aspect).abs() <= 0.01 {
        return VideoEncoderConfig {
            width: even_video_dimension(base_width) as i32,
            height: even_video_dimension(base_height) as i32,
            ..*base
        };
    }
    let (fitted_width, fitted_height) = if frame_aspect > base_aspect {
        (
            base_width,
            (base_width as f64 / frame_aspect).round() as i64,
        )
    } else {
        (
            (base_height as f64 * frame_aspect).round() as i64,
            base_height,
        )
    };
    VideoEncoderConfig {
        width: even_video_dimension(fitted_width) as i32,
        height: even_video_dimension(fitted_height) as i32,
        ..*base
    }
}

/// Swift `expandedVideoConfig(_:covering:displayCount:)`: 기준 화소 수 × 디스플레이 수를
/// 데스크톱 비율로 펼치고 bitrate 를 화소 비율만큼 올린다(내리지는 않는다).
pub fn expanded_video_config(
    base: &VideoEncoderConfig,
    frame: Rect,
    display_count: usize,
) -> VideoEncoderConfig {
    if !(frame.width > 0.0 && frame.height > 0.0) {
        return *base;
    }
    let frame_aspect = frame.width / frame.height;
    if !(frame_aspect.is_finite() && frame_aspect > 0.0) {
        return *base;
    }
    let base_width = i64::from(base.width).max(2);
    let base_height = i64::from(base.height).max(2);
    let display_scale = display_count.max(1) as i64;
    let target_area = (base_width * base_height * display_scale) as f64;
    let expanded_width = even_video_dimension((target_area * frame_aspect).sqrt().round() as i64);
    let expanded_height =
        even_video_dimension((expanded_width as f64 / frame_aspect).round() as i64);
    let bitrate_scale =
        (expanded_width * expanded_height) as f64 / (base_width * base_height) as f64;
    VideoEncoderConfig {
        width: expanded_width as i32,
        height: expanded_height as i32,
        target_bitrate_bps: scaled_bitrate(base.target_bitrate_bps, bitrate_scale),
        ..*base
    }
}

fn scaled_bitrate(bitrate: i64, scale: f64) -> i64 {
    if !(scale.is_finite() && scale > 1.0) {
        return bitrate;
    }
    (bitrate as f64 * scale).round() as i64
}
