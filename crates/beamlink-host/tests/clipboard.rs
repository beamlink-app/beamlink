//! 클립보드 시험.
//!
//! 실제 클립보드(general pasteboard)는 읽지도 쓰지도 않는다. Swift 테스트처럼 실제
//! NSPasteboard 가 필요한 2개는 `pasteboardWithUniqueName` 보드를 쓰고 끝나면
//! `releaseGlobally` 한다([`MacPasteboard::with_unique_name`]). 나머지는 메모리 fake.
//!
//! Swift 테스트 1:1 이관:
//! - Tests/BeamLinkTransportTests/ClipboardTextLimitsTests.swift 4개(전부)
//! - Tests/BeamLinkTransportTests/BeamLinkTransportTests.swift 중
//!   testMacClipboardPushSyncSendsInitialAndChangedPasteboardText,
//!   testMacClipboardPushSyncDoesNotEchoAndroidOriginatedClipboardSet

use std::sync::{Arc, Mutex};
use std::time::Duration;

use beamlink_host::testing::ScriptedRandom;
use beamlink_host::{
    CLIPBOARD_POLL_INTERVAL, ClipboardBridge, ClipboardPushReason, ClipboardSync, Clock, HostEvent,
    HostEventSink, HostTransport, MAX_CLIPBOARD_TEXT_BYTES, MacPasteboard, ManualClock, Pasteboard,
    shared_event_sink, truncating_to_limit,
};
use beamlink_protocol::{ControlMessage, ControlMessageType as T, Uuid};
use beamlink_quic::TransportError;

// ---------------------------------------------------------------- fakes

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

/// 로그 이벤트 하나(이름, 필드).
type LogEntry = (String, Vec<(String, String)>);

/// 로그 이벤트(이름, 필드).
#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<LogEntry>>>);

impl Logs {
    fn names(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// `beamlink_real_msquic_clipboard_value_sent` 의 reason 들.
    fn reasons(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|(name, _)| name == "beamlink_real_msquic_clipboard_value_sent")
            .filter_map(|(_, fields)| {
                fields
                    .iter()
                    .find(|(key, _)| key == "reason")
                    .map(|(_, value)| value.clone())
            })
            .collect()
    }
}

impl HostEventSink for Logs {
    fn emit(&mut self, event: HostEvent) {
        if let HostEvent::Log { event, fields, .. } = event {
            self.0.lock().unwrap().push((
                event.to_string(),
                fields
                    .into_iter()
                    .map(|(key, value)| (key.to_string(), value))
                    .collect(),
            ));
        }
    }
}

/// 메모리 pasteboard. 쓰기마다 changeCount 가 오른다(NSPasteboard 와 같게).
#[derive(Clone, Default)]
struct MemoryBoard(Arc<Mutex<(i64, Option<String>)>>);

impl MemoryBoard {
    /// 사용자가 Mac 에서 복사한 것처럼.
    fn copy(&self, text: &str) {
        let mut state = self.0.lock().unwrap();
        state.0 += 1;
        state.1 = Some(text.to_string());
    }

    fn text(&self) -> Option<String> {
        self.0.lock().unwrap().1.clone()
    }
}

impl Pasteboard for MemoryBoard {
    fn change_count(&mut self) -> i64 {
        self.0.lock().unwrap().0
    }

    fn string(&mut self) -> Option<String> {
        self.text()
    }

    fn write_string(&mut self, text: &str) {
        self.copy(text);
    }
}

/// 테스트와 브리지가 같은 unique-name NSPasteboard 를 본다.
#[derive(Clone)]
struct SharedBoard(Arc<Mutex<MacPasteboard>>);

impl SharedBoard {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(MacPasteboard::with_unique_name())))
    }

    fn set(&self, text: &str) {
        self.0.lock().unwrap().write_string(text);
    }
}

impl Pasteboard for SharedBoard {
    fn change_count(&mut self) -> i64 {
        self.0.lock().unwrap().change_count()
    }

    fn string(&mut self) -> Option<String> {
        self.0.lock().unwrap().string()
    }

    fn write_string(&mut self, text: &str) {
        self.set(text);
    }
}

struct Rig {
    sent: Arc<Sent>,
    logs: Logs,
    clock: Arc<ManualClock>,
    bridge: ClipboardBridge,
}

impl Rig {
    fn new(board: impl Pasteboard + 'static) -> Self {
        let sent = Arc::new(Sent::default());
        let logs = Logs::default();
        let clock = Arc::new(ManualClock::new(0));
        let bridge = ClipboardBridge::new(
            Box::new(board),
            sent.clone(),
            shared_event_sink(Box::new(logs.clone())),
            clock.clone(),
            Box::new(ScriptedRandom::new([0x11; 64])),
        );
        Self {
            sent,
            logs,
            clock,
            bridge,
        }
    }

    fn now(&self) -> Duration {
        self.clock.now()
    }
}

fn set_message(id: u128, text: &str, byte_count: u32) -> ControlMessage {
    ControlMessage {
        request_id: Some(Uuid::from_u128(id)),
        clipboard_text: Some(text.to_string()),
        clipboard_byte_count: Some(byte_count),
        ..ControlMessage::new(T::ClipboardSet)
    }
}

fn get_message(id: Option<u128>) -> ControlMessage {
    ControlMessage {
        request_id: id.map(Uuid::from_u128),
        ..ControlMessage::new(T::ClipboardGet)
    }
}

// ------------------------------------------------- Swift 테스트 1:1 이관

mod clipboard_text_limits_tests {
    use super::*;

    #[test]
    fn test_short_text_passes_through_untouched() {
        assert_eq!(truncating_to_limit("hello"), ("hello".to_string(), false));
    }

    #[test]
    fn test_exact_limit_text_is_not_truncated() {
        let text = "a".repeat(MAX_CLIPBOARD_TEXT_BYTES);
        assert_eq!(truncating_to_limit(&text), (text.clone(), false));
    }

    #[test]
    fn test_over_limit_ascii_truncates_to_byte_cap() {
        let text = "a".repeat(MAX_CLIPBOARD_TEXT_BYTES + 500);
        let (result, truncated) = truncating_to_limit(&text);
        assert!(truncated);
        assert_eq!(result.len(), MAX_CLIPBOARD_TEXT_BYTES);
    }

    #[test]
    fn test_truncation_never_splits_multi_byte_scalar() {
        // 3바이트 UTF-8 스칼라(한글)가 상한 경계를 걸친다.
        let scalar = "한";
        assert_eq!(scalar.len(), 3);
        let text = scalar.repeat(MAX_CLIPBOARD_TEXT_BYTES / 3 + 10);
        let (result, truncated) = truncating_to_limit(&text);
        assert!(truncated);
        assert!(result.len() <= MAX_CLIPBOARD_TEXT_BYTES);
        assert_eq!(result.len() % 3, 0);
        assert!(result.chars().all(|c| c == '한'));
    }
}

mod beam_link_transport_tests {
    use super::*;

    #[test]
    fn test_mac_clipboard_push_sync_sends_initial_and_changed_pasteboard_text() {
        let board = SharedBoard::new();
        board.set("initial mac text");
        // Swift 의 pollInterval: 60 — 자동 확인이 끼어들지 않게.
        let rig = Rig::new(board.clone());
        let bridge = rig
            .bridge
            .clone()
            .with_poll_interval(Duration::from_secs(60));

        bridge.start_with(true);
        let sent = rig.sent.take();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].message_type, T::ClipboardValue);
        assert_eq!(sent[0].clipboard_text.as_deref(), Some("initial mac text"));
        assert_eq!(
            sent[0].clipboard_byte_count,
            Some("initial mac text".len() as u32)
        );
        assert_eq!(rig.logs.reasons(), [ClipboardPushReason::Initial.as_str()]);

        let changed = "updated mac clipboard 한글";
        board.set(changed);
        assert!(bridge.poll_once());
        let sent = rig.sent.take();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].message_type, T::ClipboardValue);
        assert_eq!(sent[0].clipboard_text.as_deref(), Some(changed));
        assert_eq!(sent[0].clipboard_byte_count, Some(changed.len() as u32));
        assert_eq!(
            rig.logs.reasons()[1],
            ClipboardPushReason::PasteboardChanged.as_str()
        );
        assert!(!bridge.poll_once());
        bridge.stop_sync();
    }

    #[test]
    fn test_mac_clipboard_push_sync_does_not_echo_android_originated_clipboard_set() {
        let board = SharedBoard::new();
        let rig = Rig::new(board.clone());
        let bridge = rig
            .bridge
            .clone()
            .with_poll_interval(Duration::from_secs(60));
        bridge.start_with(false);

        board.set("android originated text");
        bridge.mark_local_write("android originated text");

        assert!(!bridge.poll_once());
        assert!(rig.sent.take().is_empty());
        bridge.stop_sync();
    }
}

// ------------------------------------------------------ push 동기

#[test]
fn d1_042_initial_push_needs_non_empty_text_and_happens_once() {
    let board = MemoryBoard::default();
    let mut rig = Rig::new(board.clone());
    rig.bridge.start();
    assert!(
        rig.sent.take().is_empty(),
        "empty pasteboard pushes nothing"
    );
    board.copy("x");
    rig.bridge.stop();
    rig.bridge.start();
    rig.bridge.start();
    assert_eq!(rig.sent.take().len(), 1, "second start is a no-op");
}

#[test]
fn d1_042_poll_runs_every_250ms_only_while_running() {
    let board = MemoryBoard::default();
    let mut rig = Rig::new(board.clone());
    assert_eq!(CLIPBOARD_POLL_INTERVAL, Duration::from_millis(250));
    let start = rig.now();
    board.copy("before start");
    rig.bridge.tick(start + Duration::from_secs(5));
    assert!(rig.sent.take().is_empty(), "not running");

    rig.bridge.start();
    rig.sent.take();
    board.copy("copied on mac");
    rig.bridge.tick(start + Duration::from_millis(249));
    assert!(rig.sent.take().is_empty());
    rig.bridge.tick(start + Duration::from_millis(250));
    let sent = rig.sent.take();
    assert_eq!(sent[0].clipboard_text.as_deref(), Some("copied on mac"));
    assert_eq!(rig.logs.reasons().last().unwrap(), "pasteboard_changed");

    // 같은 글자를 다시 복사하면 changeCount 만 바뀐다 — 보내지 않는다.
    board.copy("copied on mac");
    rig.bridge.tick(start + Duration::from_millis(500));
    assert!(rig.sent.take().is_empty());

    rig.bridge.stop();
    board.copy("after stop");
    rig.bridge.tick(start + Duration::from_secs(10));
    assert!(rig.sent.take().is_empty());
}

#[test]
fn d1_042_oversized_push_is_truncated_on_a_scalar_boundary() {
    let board = MemoryBoard::default();
    let rig = Rig::new(board.clone());
    rig.bridge.start_with(false);
    let text = "가".repeat(MAX_CLIPBOARD_TEXT_BYTES / 3 + 1);
    board.copy(&text);
    assert!(rig.bridge.poll_once());
    let sent = rig.sent.take();
    let pushed = sent[0].clipboard_text.clone().unwrap();
    assert!(pushed.len() <= MAX_CLIPBOARD_TEXT_BYTES);
    assert_eq!(pushed.len() % 3, 0);
    assert_eq!(sent[0].clipboard_byte_count, Some(pushed.len() as u32));
    assert!(
        rig.logs
            .names()
            .contains(&"beamlink_real_msquic_clipboard_truncated".to_string())
    );
}

// ------------------------------------------------------ GET / SET

#[test]
fn d1_042_get_answers_current_text_or_empty() {
    let board = MemoryBoard::default();
    let rig = Rig::new(board.clone());
    rig.bridge.handle_get(&get_message(Some(1)));
    board.copy("한글 text");
    rig.bridge.handle_get(&get_message(Some(2)));
    let sent = rig.sent.take();
    assert_eq!(sent[0].message_type, T::ClipboardValue);
    assert_eq!(sent[0].request_id, Some(Uuid::from_u128(1)));
    assert_eq!(
        (
            sent[0].clipboard_text.as_deref(),
            sent[0].clipboard_byte_count
        ),
        (Some(""), Some(0))
    );
    assert_eq!(sent[1].clipboard_text.as_deref(), Some("한글 text"));
    assert_eq!(sent[1].clipboard_byte_count, Some("한글 text".len() as u32));
    assert_eq!(rig.logs.reasons(), ["clipboard_get", "clipboard_get"]);
}

/// Swift testCLIClipboardGetReadsPasteboardAndSendsValueWithoutLoggingContent:
/// 값과 바이트 수는 폰에 가지만, CLI 로그 줄에는 클립보드 내용이 한 글자도 남지 않는다.
#[test]
fn clipboard_contents_never_reach_the_log() {
    let secret = "s3cr3t-토큰";
    let board = MemoryBoard::default();
    board.copy(secret);
    let rig = Rig::new(board.clone());
    rig.bridge.handle_get(&get_message(Some(7)));
    rig.bridge
        .handle_set(&set_message(8, secret, secret.len() as u32));
    // 잘리는 길이도(잘림 경고 줄에 내용이 섞이지 않게).
    let long = format!("{secret}{}", "x".repeat(70 * 1024));
    board.copy(&long);
    rig.bridge.handle_get(&get_message(Some(9)));
    let sent = rig.sent.take();
    assert_eq!(sent[0].clipboard_text.as_deref(), Some(secret));
    assert_eq!(sent[0].clipboard_byte_count, Some(secret.len() as u32));
    let entries = rig.logs.0.lock().unwrap().clone();
    assert!(!entries.is_empty());
    for (name, fields) in entries {
        for (key, value) in fields {
            assert!(
                !value.contains("s3cr3t"),
                "{name}.{key} carries clipboard text"
            );
        }
    }
}

#[test]
fn d1_042_get_without_request_id_sends_nothing() {
    // CLIPBOARD_ERROR 도 request_id 가 필수라 Swift 는 만들지 못해 보내지 않는다.
    let rig = Rig::new(MemoryBoard::default());
    rig.bridge.handle_get(&get_message(None));
    assert!(rig.sent.take().is_empty());
}

#[test]
fn d1_042_set_writes_the_pasteboard_and_is_not_echoed() {
    let board = MemoryBoard::default();
    let rig = Rig::new(board.clone());
    rig.bridge.start_with(false);
    let text = "폰에서 복사";
    rig.bridge
        .handle_set(&set_message(3, text, text.len() as u32));
    assert_eq!(board.text().as_deref(), Some(text));
    assert!(rig.sent.take().is_empty(), "SET has no reply");
    assert!(!rig.bridge.poll_once(), "no echo back to the phone");
    assert!(
        rig.logs
            .names()
            .contains(&"beamlink_real_msquic_clipboard_set".to_string())
    );
}

#[test]
fn d1_042_set_checks_the_byte_count_and_the_64k_limit() {
    let board = MemoryBoard::default();
    let rig = Rig::new(board.clone());

    rig.bridge.handle_set(&set_message(4, "한", 1));
    let at_limit = "a".repeat(MAX_CLIPBOARD_TEXT_BYTES);
    rig.bridge
        .handle_set(&set_message(5, &at_limit, at_limit.len() as u32));
    assert_eq!(
        board.text().map(|text| text.len()),
        Some(MAX_CLIPBOARD_TEXT_BYTES)
    );
    let over = "a".repeat(MAX_CLIPBOARD_TEXT_BYTES + 1);
    rig.bridge
        .handle_set(&set_message(6, &over, over.len() as u32));
    assert_eq!(
        board.text().map(|text| text.len()),
        Some(MAX_CLIPBOARD_TEXT_BYTES),
        "oversized SET leaves the pasteboard alone"
    );

    let errors: Vec<(Option<Uuid>, Option<String>)> = rig
        .sent
        .take()
        .into_iter()
        .map(|message| {
            assert_eq!(message.message_type, T::ClipboardError);
            (message.request_id, message.error_message)
        })
        .collect();
    assert_eq!(
        errors,
        [
            (
                Some(Uuid::from_u128(4)),
                Some("Invalid clipboard payload".to_string())
            ),
            (
                Some(Uuid::from_u128(6)),
                Some("Clipboard text too large".to_string())
            ),
        ]
    );
    assert!(
        rig.logs
            .names()
            .contains(&"beamlink_real_msquic_clipboard_set_rejected".to_string())
    );
}

#[test]
fn d1_042_set_with_missing_fields_is_an_invalid_payload() {
    let rig = Rig::new(MemoryBoard::default());
    let mut message = set_message(7, "x", 1);
    message.clipboard_byte_count = None;
    rig.bridge.handle_set(&message);
    let sent = rig.sent.take();
    assert_eq!(sent.len(), 1);
    assert_eq!(
        sent[0].error_message.as_deref(),
        Some("Invalid clipboard payload")
    );
}
