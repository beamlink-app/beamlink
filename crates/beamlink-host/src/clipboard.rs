//! 클립보드 — Swift `MacClipboardPushSync.swift`(`ClipboardTextLimits`·push 동기)와
//! `main.swift:3171-3271`(CLIPBOARD_GET/SET 처리)을 옮긴 것.
//!
//! pasteboard 자체는 [`Pasteboard`] 뒤에 있다. macOS 구현은
//! [`crate::macos::MacPasteboard`](일반 pasteboard 또는 고유 이름 pasteboard)이고,
//! 테스트는 메모리 fake 만 쓴다.
//!
//! push 동기와 CLIPBOARD_SET 처리가 같은 상태(마지막 changeCount·텍스트)를 나눠 써야
//! 에코가 막힌다 — [`ClipboardBridge`] 복제본끼리 공유한다. 세션 코어는
//! [`ClipboardSync`] 로, 라우터는 [`ClipboardBridge::handle_get`]·`handle_set` 으로 쓴다.
//! Swift 의 0.25초 `DispatchSourceTimer` 는 세션 `tick` 이 주입 시계로 돌린다.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use beamlink_protocol::{ControlMessage, ControlMessageType as T, Uuid};

use crate::clock::Clock;
use crate::events::HostEvent;
use crate::seams::{ClipboardSync, HostTransport, SharedEventSink, emit_shared};
use crate::token::{RandomSource, random_uuid, uuid_string};

/// 클립보드 텍스트 상한(UTF-8 바이트) — 프로토콜 검증 한도와 같다.
pub const MAX_CLIPBOARD_TEXT_BYTES: usize = 64 * 1024;

/// push 동기의 pasteboard 확인 주기.
pub const CLIPBOARD_POLL_INTERVAL: Duration = Duration::from_millis(250);

/// Swift `ClipboardTextLimits.truncatingToLimit`: UTF-8 64 KiB 를 넘으면 스칼라를 쪼개지
/// 않는 경계에서 자른다. (텍스트, 잘렸는지).
pub fn truncating_to_limit(text: &str) -> (String, bool) {
    let bytes = text.as_bytes();
    if bytes.len() <= MAX_CLIPBOARD_TEXT_BYTES {
        return (text.to_string(), false);
    }
    // 경계 바이트에서 continuation 바이트를 되짚어 그 스칼라의 첫 바이트를 찾는다.
    let mut end = MAX_CLIPBOARD_TEXT_BYTES;
    while end > 0 && bytes[end] & 0xC0 == 0x80 {
        end -= 1;
    }
    let mut cut = bytes.len();
    if end < bytes.len() {
        let lead = bytes[end];
        let scalar_length = if lead & 0x80 == 0 {
            1
        } else if lead & 0xE0 == 0xC0 {
            2
        } else if lead & 0xF0 == 0xE0 {
            3
        } else {
            4
        };
        cut = if end + scalar_length > MAX_CLIPBOARD_TEXT_BYTES {
            end
        } else {
            end + scalar_length
        };
    }
    (String::from_utf8_lossy(&bytes[..cut]).into_owned(), true)
}

/// push 사유(stdout 로그의 `reason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardPushReason {
    Initial,
    PasteboardChanged,
}

impl ClipboardPushReason {
    pub fn as_str(self) -> &'static str {
        match self {
            ClipboardPushReason::Initial => "initial",
            ClipboardPushReason::PasteboardChanged => "pasteboard_changed",
        }
    }
}

/// `NSPasteboard` 의 쓰는 부분.
pub trait Pasteboard: Send {
    fn change_count(&mut self) -> i64;
    /// `string(forType: .string)`.
    fn string(&mut self) -> Option<String>;
    /// `clearContents()` + `setString(_:forType: .string)`.
    fn write_string(&mut self, text: &str);
}

struct State {
    pasteboard: Box<dyn Pasteboard>,
    random: Box<dyn RandomSource>,
    last_change_count: i64,
    last_text: Option<String>,
    running: bool,
    next_poll_at: Duration,
}

/// push 동기 + CLIPBOARD_GET/SET 처리. 복제본은 같은 상태를 쓴다.
#[derive(Clone)]
pub struct ClipboardBridge {
    state: Arc<Mutex<State>>,
    transport: Arc<dyn HostTransport>,
    events: SharedEventSink,
    clock: Arc<dyn Clock>,
    poll_interval: Duration,
}

impl ClipboardBridge {
    /// Swift `MacClipboardPushSync.init`: 지금의 changeCount·텍스트를 기억한다.
    pub fn new(
        mut pasteboard: Box<dyn Pasteboard>,
        transport: Arc<dyn HostTransport>,
        events: SharedEventSink,
        clock: Arc<dyn Clock>,
        random: Box<dyn RandomSource>,
    ) -> Self {
        let last_change_count = pasteboard.change_count();
        let last_text = pasteboard.string();
        Self {
            state: Arc::new(Mutex::new(State {
                pasteboard,
                random,
                last_change_count,
                last_text,
                running: false,
                next_poll_at: Duration::ZERO,
            })),
            transport,
            events,
            clock,
            poll_interval: CLIPBOARD_POLL_INTERVAL,
        }
    }

    /// 확인 주기를 바꾼다(Swift 테스트의 `pollInterval: 60` 처럼 자동 확인을 끄는 용도).
    pub fn with_poll_interval(mut self, interval: Duration) -> Self {
        self.poll_interval = interval;
        self
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn emit(&self, event: HostEvent) {
        emit_shared(&self.events, event);
    }

    pub fn is_running(&self) -> bool {
        self.state().running
    }

    /// Swift `start(pushInitialValue:)`: 이미 돌고 있으면 아무것도 안 한다. 처음이면
    /// 기준 값을 다시 읽고, 텍스트가 비어 있지 않으면 `initial` 로 한 번 보낸다.
    pub fn start_with(&self, push_initial_value: bool) {
        let initial = {
            let mut state = self.state();
            if state.running {
                return;
            }
            let text = state.pasteboard.string();
            state.last_change_count = state.pasteboard.change_count();
            state.last_text = text.clone();
            state.running = true;
            state.next_poll_at = self.clock.now() + self.poll_interval;
            text
        };
        if push_initial_value
            && let Some(text) = initial
            && !text.is_empty()
        {
            self.push(&text, ClipboardPushReason::Initial);
        }
    }

    pub fn stop_sync(&self) {
        self.state().running = false;
    }

    /// Swift `markLocalWrite(text:)`: 폰이 보낸 값을 쓴 직후 — 다음 확인이 그 값을 다시
    /// 폰으로 보내지 않게 기준을 옮긴다.
    pub fn mark_local_write(&self, text: &str) {
        let mut state = self.state();
        state.last_change_count = state.pasteboard.change_count();
        state.last_text = Some(text.to_string());
    }

    /// Swift `pollOnce()`: changeCount 가 바뀌고 텍스트도 다르면 `pasteboard_changed`
    /// 로 보낸다. 보냈으면 true.
    pub fn poll_once(&self) -> bool {
        let text = {
            let mut state = self.state();
            let change_count = state.pasteboard.change_count();
            let text = state.pasteboard.string().unwrap_or_default();
            if change_count == state.last_change_count {
                return false;
            }
            state.last_change_count = change_count;
            if state.last_text.as_deref() == Some(text.as_str()) {
                return false;
            }
            state.last_text = Some(text.clone());
            text
        };
        self.push(&text, ClipboardPushReason::PasteboardChanged);
        true
    }

    /// 주기가 지났으면 한 번 확인한다.
    pub fn tick_at(&self, now: Duration) {
        {
            let mut state = self.state();
            if !state.running || now < state.next_poll_at {
                return;
            }
            state.next_poll_at = now + self.poll_interval;
        }
        self.poll_once();
    }

    /// Swift `makeClipboardValueMessage` + `sendClipboardValue(_:reason:)`.
    fn push(&self, text: &str, reason: ClipboardPushReason) {
        let (limited, truncated) = truncating_to_limit(text);
        if truncated {
            self.emit(HostEvent::log(
                "beamlink_real_msquic_clipboard_truncated",
                vec![
                    ("level", "warning".into()),
                    ("original_byte_count", text.len().to_string()),
                    ("applied_byte_count", MAX_CLIPBOARD_TEXT_BYTES.to_string()),
                ],
            ));
        }
        let request_id = random_uuid(self.state().random.as_mut());
        let message = clipboard_value_message(request_id, &limited);
        self.send_value(&message, reason.as_str());
    }

    fn send_value(&self, message: &ControlMessage, reason: &str) {
        let request_id = message.request_id.map(uuid_string).unwrap_or_default();
        match self.transport.send_control(message) {
            Ok(()) => self.emit(HostEvent::log(
                "beamlink_real_msquic_clipboard_value_sent",
                vec![
                    ("request_id", request_id),
                    (
                        "byte_count",
                        message.clipboard_byte_count.unwrap_or(0).to_string(),
                    ),
                    ("reason", reason.to_string()),
                ],
            )),
            Err(error) => self.emit(HostEvent::log(
                "beamlink_real_msquic_clipboard_value_send_failed",
                vec![("request_id", request_id), ("message", error.to_string())],
            )),
        }
    }

    /// CLIPBOARD_GET(`main.swift:3199-3207`): 지금 텍스트(없으면 "")를 VALUE 로.
    pub fn handle_get(&self, message: &ControlMessage) {
        let Some(request_id) = message.request_id else {
            self.send_error(None, "Missing clipboard request id");
            return;
        };
        let text = self.state().pasteboard.string().unwrap_or_default();
        let (limited, truncated) = truncating_to_limit(&text);
        if truncated {
            self.emit(HostEvent::log(
                "beamlink_real_msquic_clipboard_truncated",
                vec![
                    ("level", "warning".into()),
                    ("request_id", uuid_string(request_id)),
                    ("original_byte_count", text.len().to_string()),
                    ("applied_byte_count", MAX_CLIPBOARD_TEXT_BYTES.to_string()),
                ],
            ));
        }
        let reply = clipboard_value_message(request_id, &limited);
        self.send_value(&reply, "clipboard_get");
    }

    /// CLIPBOARD_SET(`main.swift:3171-3197`): byte_count 가 UTF-8 실측과 같고 64 KiB
    /// 이하일 때만 pasteboard 에 쓰고, 쓴 값을 에코 방지 기준으로 삼는다.
    pub fn handle_set(&self, message: &ControlMessage) {
        let request = message.request_id;
        let (Some(text), Some(byte_count)) =
            (&message.clipboard_text, message.clipboard_byte_count)
        else {
            self.send_error(request, "Invalid clipboard payload");
            return;
        };
        if byte_count as usize != text.len() {
            self.send_error(request, "Invalid clipboard payload");
            return;
        }
        let request_id = request.map(uuid_string).unwrap_or_default();
        if byte_count as usize > MAX_CLIPBOARD_TEXT_BYTES {
            self.emit(HostEvent::log(
                "beamlink_real_msquic_clipboard_set_rejected",
                vec![
                    ("level", "warning".into()),
                    ("request_id", request_id),
                    ("byte_count", byte_count.to_string()),
                    (
                        "message",
                        format!("clipboard text exceeds {MAX_CLIPBOARD_TEXT_BYTES} bytes"),
                    ),
                ],
            ));
            self.send_error(request, "Clipboard text too large");
            return;
        }
        {
            let mut state = self.state();
            state.pasteboard.write_string(text);
            state.last_change_count = state.pasteboard.change_count();
            state.last_text = Some(text.clone());
        }
        self.emit(HostEvent::log(
            "beamlink_real_msquic_clipboard_set",
            vec![
                ("request_id", request_id),
                ("byte_count", byte_count.to_string()),
            ],
        ));
    }

    /// Swift `sendClipboardError`: request_id 가 없으면 생성자가 throw 해 보내지 않는다.
    fn send_error(&self, request_id: Option<Uuid>, message: &str) {
        let error = ControlMessage {
            request_id,
            error_message: Some(message.to_string()),
            ..ControlMessage::new(T::ClipboardError)
        };
        if let Ok(error) = error.validated() {
            let _ = self.transport.send_control(&error);
        }
    }
}

impl ClipboardSync for ClipboardBridge {
    fn start(&mut self) {
        self.start_with(true);
    }

    fn stop(&mut self) {
        self.stop_sync();
    }

    fn tick(&mut self, now: Duration) {
        self.tick_at(now);
    }
}

/// CLIPBOARD_VALUE: request_id + 텍스트 + UTF-8 바이트 수.
pub fn clipboard_value_message(request_id: Uuid, text: &str) -> ControlMessage {
    ControlMessage {
        request_id: Some(request_id),
        clipboard_text: Some(text.to_string()),
        clipboard_byte_count: Some(text.len() as u32),
        ..ControlMessage::new(T::ClipboardValue)
    }
}
