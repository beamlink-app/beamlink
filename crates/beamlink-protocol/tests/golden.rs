//! wire goldens : replays the bytes the Swift
//! codec produced (tests/golden/wire_v3.txt, regenerated only by
//! tools/parity/wire-golden/generate.sh) and requires byte equality.
//!
//! Every `E` record must have a Rust builder below and vice versa, so a case
//! added on one side and forgotten on the other fails the suite.

use std::collections::BTreeSet;

use beamlink_protocol::{
    AudioDatagram, ControlCodec, ControlMessage, ControlMessageType as T, DatagramFlags, ErrorCode,
    FileChunk, FileChunkFlags, FileEntry, FileOperation, InputEventType as I, MonitorInfo,
    TerminalFrameKind, TerminalStreamFrame, Uuid, VideoDatagram, VideoStreamFrame,
};

const GOLDEN: &str = include_str!("golden/wire_v3.txt");

const SESSION: Uuid = Uuid::from_u128(0x00112233_4455_6677_8899_AABBCCDDEEFF);
const REQUEST: Uuid = Uuid::from_u128(0x11112222_3333_4444_5555_666677778888);
const DEVICE: Uuid = Uuid::from_u128(0xAABBCCDD_1122_3344_5566_778899AABBCC);

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex"))
        .collect()
}

/// Human-readable JSON of a control frame, for failure messages.
fn show(hex_bytes: &str) -> String {
    let bytes = unhex(hex_bytes);
    String::from_utf8_lossy(bytes.get(4..).unwrap_or(&[])).into_owned()
}

fn records(kind: &str) -> Vec<Vec<&'static str>> {
    GOLDEN
        .lines()
        .filter(|line| !line.starts_with('#') && !line.is_empty())
        .map(|line| line.split(' ').collect::<Vec<_>>())
        .filter(|fields| fields[0] == kind)
        .collect()
}

fn m(message_type: T) -> ControlMessage {
    ControlMessage::new(message_type)
}

fn control(message: ControlMessage) -> Vec<u8> {
    ControlCodec::encode(&message).expect("golden message must encode")
}

#[allow(clippy::too_many_arguments)]
fn monitor(
    id: &str,
    name: &str,
    width: u32,
    height: u32,
    x: i32,
    y: i32,
    scale: f64,
    primary: bool,
    selected: bool,
) -> MonitorInfo {
    MonitorInfo {
        id: id.into(),
        name: name.into(),
        width,
        height,
        x,
        y,
        scale,
        primary,
        selected,
    }
}

fn entry(
    name: &str,
    is_directory: bool,
    size_bytes: u64,
    modified_at_us: Option<u64>,
    is_readable: bool,
    is_truncated: bool,
) -> FileEntry {
    FileEntry {
        name: name.into(),
        is_directory,
        size_bytes,
        modified_at_us,
        is_readable,
        is_truncated,
    }
}

fn strings(items: &[&str]) -> Option<Vec<String>> {
    Some(items.iter().map(|s| s.to_string()).collect())
}

fn s(text: &str) -> Option<String> {
    Some(text.to_string())
}

const DOUBLE_PROBES: &[f64] = &[
    0.0,
    -0.0,
    1.0,
    -1.0,
    0.5,
    0.1,
    0.30000000000000004,
    6.5,
    59.7,
    1e-4,
    1e-5,
    1.5e-7,
    123456.789,
    1e15,
    1e16,
    1e17,
    1234567890123456.0,
    12345678901234568.0,
    9007199254740992.0,
    9007199254740994.0,
    1e21,
    1e22,
    1.7976931348623157e308,
    5e-324,
    2.2250738585072014e-308,
    -1e-10,
    100.0,
    1e300,
    0.001,
    0.00012,
    9.99e-5,
    -1e16,
    -9007199254740992.0,
    4503599627370496.5,
    1000000000000000.2,
    33.333333333333336,
];

/// Rebuilds the bytes of one `E` record from its id, mirroring main.swift.
fn build(id: &str) -> Option<Vec<u8>> {
    let (group, index) = match id.rsplit_once('.') {
        Some((group, tail)) if tail.parse::<usize>().is_ok() => (group, tail.parse::<usize>().ok()),
        _ => (id, None),
    };
    let bytes = match (group, index) {
        ("G01.hello.host", None) => control(ControlMessage {
            session_id: Some(SESSION),
            supports_datagram: Some(true),
            video_stream_id: Some(1),
            ..m(T::Hello)
        }),
        ("G01.hello.phone", None) => control(ControlMessage {
            timestamp_us: Some(1_700_000_000_000_000),
            client_name: s("Galaxy S25"),
            supports_datagram: Some(true),
            requested_video_stream_id: Some(1),
            ..m(T::Hello)
        }),
        ("G02.pairing_request", None) => control(ControlMessage {
            device_name: s("Pixel 8"),
            device_id: Some(DEVICE),
            public_key_fingerprint: s("AB:CD:EF:12:34:56"),
            ..m(T::PairingRequest)
        }),
        ("G03.pairing_response", None) => control(ControlMessage {
            message: s("Pairing accepted"),
            device_name: s("MacBook Pro"),
            accepted: Some(true),
            auth_token: s("issued-token_AZ09"),
            ..m(T::PairingResponse)
        }),
        ("G04.pairing_reject", Some(i)) => {
            let reason = [
                "User declined",
                "timeout",
                "busy",
                "denied by policy",
                "이미 연결된 기기",
            ][i];
            control(ControlMessage {
                reason: s(reason),
                ..m(T::PairingReject)
            })
        }
        ("G05.device_auth", None) => control(ControlMessage {
            device_id: Some(DEVICE),
            auth_token: s("abc_DEF-123"),
            ..m(T::DeviceAuth)
        }),
        ("G06.video_config.phone.ack", None) => control(ControlMessage {
            default_width: Some(1280),
            default_height: Some(720),
            default_fps: Some(60),
            target_bitrate_bps: Some(1_000_000),
            audio_enabled: Some(false),
            privacy_enabled: Some(true),
            codec: s("h264"),
            frame_ack: Some(true),
            ..m(T::VideoConfig)
        }),
        ("G06.video_config.phone.noack", None) => control(ControlMessage {
            default_width: Some(1280),
            default_height: Some(720),
            default_fps: Some(60),
            target_bitrate_bps: Some(1_000_000),
            ..m(T::VideoConfig)
        }),
        ("G07.video_config.host", None) => control(ControlMessage {
            session_id: Some(SESSION),
            video_stream_id: Some(1),
            default_width: Some(1920),
            default_height: Some(1080),
            default_fps: Some(60),
            target_bitrate_bps: Some(8_000_000),
            codec: s("hevc"),
            frame_ack: Some(true),
            ..m(T::VideoConfig)
        }),
        ("G08.audio_config", None) => control(ControlMessage {
            session_id: Some(SESSION),
            target_bitrate_bps: Some(96_000),
            sample_rate: Some(48_000),
            channel_count: Some(2),
            stream_id: Some(2),
            codec: s("aac"),
            ..m(T::AudioConfig)
        }),
        ("G09.start_video.ack", None) => control(ControlMessage {
            session_id: Some(SESSION),
            requested_video_stream_id: Some(1),
            default_width: Some(64),
            default_height: Some(64),
            default_fps: Some(30),
            target_bitrate_bps: Some(1_000_000),
            frame_ack: Some(true),
            ..m(T::StartVideo)
        }),
        ("G09.start_video.noack", None) => control(ControlMessage {
            session_id: Some(SESSION),
            requested_video_stream_id: Some(1),
            default_width: Some(64),
            default_height: Some(64),
            default_fps: Some(30),
            target_bitrate_bps: Some(1_000_000),
            ..m(T::StartVideo)
        }),
        ("G10.stop_video", None) => control(ControlMessage {
            session_id: Some(SESSION),
            ..m(T::StopVideo)
        }),
        ("G11.request_keyframe", Some(i)) => {
            let reason = [
                "incomplete_frame",
                "decoder_reset",
                "surface_changed",
                "input_buffer_unavailable",
            ][i];
            control(ControlMessage {
                session_id: Some(SESSION),
                timestamp_us: Some(9_000),
                reason: s(reason),
                last_complete_frame_id: Some(3),
                ..m(T::RequestKeyframe)
            })
        }
        ("G12.frame_ack", None) => control(ControlMessage {
            session_id: Some(SESSION),
            frame_id: Some(4242),
            ..m(T::FrameAck)
        }),
        ("G13.telemetry.full", None) => control(ControlMessage {
            session_id: Some(SESSION),
            timestamp_us: Some(2_000),
            last_complete_frame_id: Some(77),
            complete_queue_depth: Some(1),
            inflight_frame_count: Some(2),
            dropped_incomplete_count: Some(7),
            rendered_frame_count: Some(900),
            decoder_ready: Some(true),
            rtt_ms: Some(32),
            jitter_ms: Some(4),
            packet_loss_percent: Some(1.5),
            decode_time_ms: Some(2.25),
            render_time_ms: Some(0.75),
            decode_latency_ms: Some(9),
            render_latency_ms: Some(3),
            rendered_fps: Some(59.7),
            received_fps: Some(58.2),
            ..m(T::TelemetryReport)
        }),
        ("G14.telemetry.echo", None) => control(ControlMessage {
            session_id: Some(SESSION),
            timestamp_us: Some(555_000),
            ..m(T::TelemetryReport)
        }),
        ("G15.ping", None) => control(ControlMessage {
            session_id: Some(SESSION),
            timestamp_us: Some(1_234_567),
            sequence: Some(42),
            ..m(T::Ping)
        }),
        ("G15.pong", None) => control(ControlMessage {
            session_id: Some(SESSION),
            timestamp_us: Some(1_234_567),
            sequence: Some(42),
            ..m(T::Pong)
        }),
        ("G16.input.mouse_move", None) => control(ControlMessage {
            session_id: Some(SESSION),
            timestamp_us: Some(1),
            event_type: Some(I::MouseMove),
            x: Some(0.5),
            y: Some(0.125),
            ..m(T::InputEvent)
        }),
        ("G16.input.mouse_down", None) => control(ControlMessage {
            session_id: Some(SESSION),
            timestamp_us: Some(123_456_789),
            event_type: Some(I::MouseDown),
            x: Some(0.25),
            y: Some(0.75),
            button: Some(1),
            click_count: Some(2),
            ..m(T::InputEvent)
        }),
        ("G16.input.mouse_up", None) => control(ControlMessage {
            session_id: Some(SESSION),
            timestamp_us: Some(3),
            event_type: Some(I::MouseUp),
            x: Some(1.0),
            y: Some(0.0),
            button: Some(0),
            ..m(T::InputEvent)
        }),
        ("G16.input.mouse_scroll", None) => control(ControlMessage {
            session_id: Some(SESSION),
            timestamp_us: Some(4),
            event_type: Some(I::MouseScroll),
            x: Some(0.3),
            y: Some(0.7),
            scroll_delta_x: Some(-3.25),
            scroll_delta_y: Some(12.0),
            ..m(T::InputEvent)
        }),
        ("G16.input.mouse_jog", None) => control(ControlMessage {
            session_id: Some(SESSION),
            timestamp_us: Some(5),
            event_type: Some(I::MouseJog),
            scroll_delta_x: Some(0.1),
            scroll_delta_y: Some(-0.2),
            ..m(T::InputEvent)
        }),
        ("G16.input.key_down", None) => control(ControlMessage {
            session_id: Some(SESSION),
            timestamp_us: Some(6),
            event_type: Some(I::KeyDown),
            key_code: Some(36),
            modifier_flags: Some(1_048_576),
            ..m(T::InputEvent)
        }),
        ("G16.input.key_up", None) => control(ControlMessage {
            session_id: Some(SESSION),
            timestamp_us: Some(7),
            event_type: Some(I::KeyUp),
            key_code: Some(0),
            modifier_flags: Some(0),
            ..m(T::InputEvent)
        }),
        ("G16.input.text_input", None) => control(ControlMessage {
            session_id: Some(SESSION),
            timestamp_us: Some(8),
            event_type: Some(I::TextInput),
            text: s("안녕 hi"),
            ..m(T::InputEvent)
        }),
        ("G17.text_focus.true", None) => control(ControlMessage {
            session_id: Some(SESSION),
            text_focused: Some(true),
            ..m(T::TextFocusChanged)
        }),
        ("G17.text_focus.false", None) => control(ControlMessage {
            session_id: Some(SESSION),
            text_focused: Some(false),
            ..m(T::TextFocusChanged)
        }),
        ("G18.clipboard_get", None) => control(ControlMessage {
            request_id: Some(REQUEST),
            ..m(T::ClipboardGet)
        }),
        ("G18.clipboard_set", None) => control(ControlMessage {
            request_id: Some(REQUEST),
            clipboard_text: s("hello clipboard"),
            clipboard_byte_count: Some(15),
            ..m(T::ClipboardSet)
        }),
        ("G18.clipboard_value", None) => control(ControlMessage {
            request_id: Some(REQUEST),
            clipboard_text: s("맥 클립보드"),
            clipboard_byte_count: Some(16),
            ..m(T::ClipboardValue)
        }),
        ("G18.clipboard_value.empty", None) => control(ControlMessage {
            request_id: Some(REQUEST),
            clipboard_text: s(""),
            clipboard_byte_count: Some(0),
            ..m(T::ClipboardValue)
        }),
        ("G18.clipboard_error", None) => control(ControlMessage {
            request_id: Some(REQUEST),
            error_message: s("clipboard too large"),
            ..m(T::ClipboardError)
        }),
        ("G19.monitor_list.single", None) => control(ControlMessage {
            monitor_id: s("69733251"),
            monitor_name: s("Built-in Display"),
            monitor_width: Some(3024),
            monitor_height: Some(1964),
            monitor_x: Some(0),
            monitor_y: Some(0),
            monitor_scale: Some(2.0),
            monitor_primary: Some(true),
            monitor_selected: Some(true),
            ..m(T::MonitorList)
        }),
        ("G19.monitor_list.snapshot", None) => control(ControlMessage {
            monitors: Some(vec![
                monitor(
                    "69733251",
                    "Built-in Display",
                    3024,
                    1964,
                    0,
                    0,
                    2.0,
                    true,
                    true,
                ),
                monitor("5", "LG HDR 4K", 3840, 2160, -3840, -196, 1.5, false, false),
                monitor(
                    ControlMessage::ALL_MONITORS_ID,
                    "All monitors",
                    6864,
                    2160,
                    -3840,
                    -196,
                    1.0,
                    false,
                    false,
                ),
            ]),
            ..m(T::MonitorList)
        }),
        ("G19.monitor_select", None) => control(ControlMessage {
            monitor_id: s("69733251"),
            ..m(T::MonitorSelect)
        }),
        ("G19.monitor_selected", None) => control(ControlMessage {
            monitor_id: s("ALL"),
            ..m(T::MonitorSelected)
        }),
        ("G19.monitor_error", None) => control(ControlMessage {
            error_message: s("display not found"),
            monitor_id: s("missing"),
            ..m(T::MonitorError)
        }),
        ("G20.host_wake", None) => control(ControlMessage {
            session_id: Some(SESSION),
            timestamp_us: Some(10),
            ..m(T::HostWake)
        }),
        ("G21.error.code", None) => control(ControlMessage {
            session_id: Some(SESSION),
            code: Some(ErrorCode::ScreenRecordingPermissionDenied),
            message: s("Screen Recording permission is required"),
            fatal: Some(true),
            ..m(T::Error)
        }),
        ("G21.error.keyframe", None) => control(ControlMessage {
            code: Some(ErrorCode::RequestKeyframe),
            message: s("keyframe"),
            fatal: Some(false),
            frame_id: Some(12),
            ..m(T::Error)
        }),
        ("G21.error.nocode", None) => control(ControlMessage {
            message: s("Private session could not start"),
            fatal: Some(false),
            ..m(T::Error)
        }),
        ("G23.disconnect", Some(i)) => {
            let flags = [
                (None, None),
                (Some(true), Some(true)),
                (Some(true), Some(false)),
                (Some(false), Some(true)),
                (Some(false), Some(false)),
            ][i];
            control(ControlMessage {
                session_id: Some(SESSION),
                lock_screen: flags.0,
                sleep_display: flags.1,
                reason: if i == 0 { None } else { s("user_requested") },
                ..m(T::Disconnect)
            })
        }
        ("G24.file_list_request", None) => control(ControlMessage {
            request_id: Some(REQUEST),
            directory_path: s("/Users/demo/Downloads"),
            ..m(T::FileListRequest)
        }),
        ("G24.file_list_response", None) => control(ControlMessage {
            request_id: Some(REQUEST),
            directory_path: s("/Users/demo"),
            file_entries: Some(vec![
                entry("Docs", true, 0, None, true, false),
                entry(
                    "notes.txt",
                    false,
                    12,
                    Some(1_700_000_000_000_000),
                    true,
                    false,
                ),
                entry("비밀.key", false, u64::MAX, Some(123), false, true),
            ]),
            ..m(T::FileListResponse)
        }),
        ("G24.file_list_response.empty", None) => control(ControlMessage {
            request_id: Some(REQUEST),
            file_entries: Some(vec![]),
            ..m(T::FileListResponse)
        }),
        ("G24.file_list_error", None) => control(ControlMessage {
            request_id: Some(REQUEST),
            error_message: s("Permission denied"),
            ..m(T::FileListError)
        }),
        ("G25.file_download_request", None) => control(ControlMessage {
            request_id: Some(REQUEST),
            file_path: s("/Users/demo/file.bin"),
            ..m(T::FileDownloadRequest)
        }),
        ("G25.file_download_request.terminal", None) => control(ControlMessage {
            request_id: Some(REQUEST),
            file_path: s("project/archive.tar"),
            terminal_id: s("w-terminal"),
            ..m(T::FileDownloadRequest)
        }),
        ("G25.file_download_begin", None) => control(ControlMessage {
            request_id: Some(REQUEST),
            file_path: s("/Users/demo/file.bin"),
            file_name: s("file.bin"),
            total_bytes: Some(1_000_000),
            direction: s("download"),
            ..m(T::FileDownloadBegin)
        }),
        ("G26.file_upload_request", None) => control(ControlMessage {
            request_id: Some(REQUEST),
            directory_path: s("/Users/demo/Pictures"),
            file_name: s("photo.jpg"),
            total_bytes: Some(55_000),
            ..m(T::FileUploadRequest)
        }),
        ("G26.file_upload_begin", None) => control(ControlMessage {
            request_id: Some(REQUEST),
            file_path: s("/Users/demo/Pictures/photo 2.jpg"),
            total_bytes: Some(55_000),
            direction: s("upload"),
            ..m(T::FileUploadBegin)
        }),
        ("G27.file_transfer_complete", None) => control(ControlMessage {
            request_id: Some(REQUEST),
            bytes_transferred: Some(1_000_000),
            direction: s("download"),
            transfer_status: s("ok"),
            ..m(T::FileTransferComplete)
        }),
        ("G27.file_transfer_error", None) => control(ControlMessage {
            request_id: Some(REQUEST),
            error_message: s("disk full"),
            direction: s("upload"),
            transfer_code: s("NO_SPACE"),
            ..m(T::FileTransferError)
        }),
        ("G27.file_transfer_error.cancelled", None) => control(ControlMessage {
            request_id: Some(REQUEST),
            error_message: s("cancelled by client"),
            direction: s("download"),
            transfer_code: s("CANCELLED"),
            ..m(T::FileTransferError)
        }),
        ("G28.file_op.rename", None) => control(ControlMessage {
            request_id: Some(REQUEST),
            file_operation: Some(FileOperation::Rename),
            source_paths: strings(&["/Users/demo/a.txt"]),
            new_name: s("b.txt"),
            ..m(T::FileOperationRequest)
        }),
        ("G28.file_op.delete", None) => control(ControlMessage {
            request_id: Some(REQUEST),
            file_operation: Some(FileOperation::Delete),
            source_paths: strings(&["/Users/demo/a.txt", "/Users/demo/b dir"]),
            ..m(T::FileOperationRequest)
        }),
        ("G28.file_op.copy", None) => control(ControlMessage {
            request_id: Some(REQUEST),
            file_operation: Some(FileOperation::Copy),
            source_paths: strings(&["/Users/demo/a.txt", "/Users/demo/b.txt"]),
            destination_path: s("/Users/demo/Archive"),
            ..m(T::FileOperationRequest)
        }),
        ("G28.file_op.move", None) => control(ControlMessage {
            request_id: Some(REQUEST),
            file_operation: Some(FileOperation::Move),
            source_paths: strings(&["/Users/demo/a.txt"]),
            destination_path: s("/Users/demo/Archive"),
            ..m(T::FileOperationRequest)
        }),
        ("G28.file_op.create_directory", None) => control(ControlMessage {
            request_id: Some(REQUEST),
            file_operation: Some(FileOperation::CreateDirectory),
            destination_path: s("/Users/demo"),
            new_name: s("New Folder"),
            ..m(T::FileOperationRequest)
        }),
        ("G28.file_op.create_file", None) => control(ControlMessage {
            request_id: Some(REQUEST),
            file_operation: Some(FileOperation::CreateFile),
            destination_path: s("/Users/demo/project"),
            new_name: s("new.txt"),
            ..m(T::FileOperationRequest)
        }),
        ("G28.file_op.write_file", None) => control(ControlMessage {
            text: s("한글 편집\n\tline \"2\"\n"),
            request_id: Some(REQUEST),
            file_operation: Some(FileOperation::WriteFile),
            source_paths: strings(&["/Users/demo/project/notes.txt"]),
            ..m(T::FileOperationRequest)
        }),
        ("G28.file_op.result", None) => control(ControlMessage {
            request_id: Some(REQUEST),
            transfer_status: s("ok"),
            file_operation: Some(FileOperation::Move),
            result_paths: strings(&["/Users/demo/Archive/a.txt"]),
            ..m(T::FileOperationResult)
        }),
        ("G28.file_op.result.failed", None) => control(ControlMessage {
            request_id: Some(REQUEST),
            error_message: s("File exists"),
            transfer_status: s("failed"),
            file_operation: Some(FileOperation::Rename),
            ..m(T::FileOperationResult)
        }),
        ("G29.terminal_request", None) => control(ControlMessage {
            request_id: Some(REQUEST),
            terminal_payload: s(
                r#"{"id":"11112222-3333-4444-5555-666677778888","type":"terminal.create","cols":80,"cwd":"/Users/demo"}"#,
            ),
            ..m(T::TerminalRequest)
        }),
        ("G30.terminal_response.ok", None) => control(ControlMessage {
            request_id: Some(REQUEST),
            terminal_payload: s(r#"{"ok":true,"data":{"terminal_id":"w1"}}"#),
            ..m(T::TerminalResponse)
        }),
        ("G30.terminal_response.error", None) => control(ControlMessage {
            request_id: Some(REQUEST),
            terminal_payload: s(
                r#"{"ok":false,"error":{"code":"not_found","message":"no such terminal"}}"#,
            ),
            ..m(T::TerminalResponse)
        }),
        ("G31.terminal_event.agent_status", None) => control(ControlMessage {
            terminal_payload: s(r#"{"type":"agent.status","terminal_id":"w1","state":"WORKING"}"#),
            ..m(T::TerminalEvent)
        }),
        ("G31.terminal_event.frame_overflow", None) => control(ControlMessage {
            terminal_payload: s(r#"{"type":"frame.overflow","terminal_id":"w1"}"#),
            ..m(T::TerminalEvent)
        }),
        ("G32.terminal_stream_start", None) => control(ControlMessage {
            session_id: Some(SESSION),
            ..m(T::TerminalStreamStart)
        }),
        ("G32.terminal_stream_stop", None) => control(m(T::TerminalStreamStop)),

        ("X01.escape", None) => control(ControlMessage {
            session_id: Some(SESSION),
            timestamp_us: Some(0),
            event_type: Some(I::TextInput),
            text: s(
                "\"\\/</script>\n\r\t\u{8}\u{c}\u{0}\u{1}\u{1f}\u{7f}가😀\u{2028}\u{2029}\u{feff}é",
            ),
            ..m(T::InputEvent)
        }),
        ("X02.double", Some(i)) => control(ControlMessage {
            packet_loss_percent: Some(DOUBLE_PROBES[i]),
            ..m(T::TelemetryReport)
        }),
        ("X03.int.max", None) => control(ControlMessage {
            timestamp_us: Some(u64::MAX),
            frame_id: Some(u64::MAX),
            sequence: Some(0),
            ..m(T::FrameAck)
        }),
        ("X03.int.signed", None) => control(ControlMessage {
            session_id: Some(SESSION),
            timestamp_us: Some(0),
            event_type: Some(I::KeyDown),
            button: Some(i64::MIN),
            click_count: Some(i64::MAX),
            key_code: Some(-1),
            modifier_flags: Some(i64::from(i32::MAX)),
            ..m(T::InputEvent)
        }),
        ("X03.int.monitor", None) => control(ControlMessage {
            monitor_id: s("m"),
            monitor_name: s("n"),
            monitor_width: Some(u32::MAX),
            monitor_height: Some(1),
            monitor_x: Some(i32::MIN),
            monitor_y: Some(i32::MAX),
            monitor_scale: Some(0.5),
            monitor_primary: Some(false),
            monitor_selected: Some(false),
            ..m(T::MonitorList)
        }),
        ("X04.all_keys", None) => control(ControlMessage {
            session_id: Some(SESSION),
            timestamp_us: Some(1),
            client_name: s("c"),
            supports_datagram: Some(true),
            requested_video_stream_id: Some(1),
            video_stream_id: Some(1),
            default_width: Some(2),
            default_height: Some(3),
            default_fps: Some(4),
            target_bitrate_bps: Some(5),
            sample_rate: Some(6),
            channel_count: Some(7),
            audio_enabled: Some(true),
            privacy_enabled: Some(false),
            lock_screen: Some(true),
            sleep_display: Some(false),
            stream_id: Some(8),
            reason: s("r"),
            last_complete_frame_id: Some(9),
            complete_queue_depth: Some(10),
            inflight_frame_count: Some(11),
            dropped_incomplete_count: Some(12),
            rendered_frame_count: Some(13),
            decoder_ready: Some(true),
            rtt_ms: Some(14),
            jitter_ms: Some(15),
            packet_loss_percent: Some(16.5),
            decode_time_ms: Some(17.5),
            render_time_ms: Some(18.5),
            decode_latency_ms: Some(19),
            render_latency_ms: Some(20),
            rendered_fps: Some(21.5),
            received_fps: Some(22.5),
            code: Some(ErrorCode::PinMismatch),
            message: s("m"),
            fatal: Some(true),
            frame_id: Some(23),
            sequence: Some(24),
            event_type: Some(I::MouseJog),
            x: Some(0.25),
            y: Some(0.5),
            button: Some(2),
            click_count: Some(1),
            key_code: Some(25),
            modifier_flags: Some(26),
            scroll_delta_x: Some(27.5),
            scroll_delta_y: Some(28.5),
            text: s("t"),
            device_name: s("dn"),
            device_id: Some(DEVICE),
            public_key_fingerprint: s("fp"),
            accepted: Some(false),
            text_focused: Some(true),
            codec: s("h264"),
            request_id: Some(REQUEST),
            clipboard_text: s("ct"),
            clipboard_byte_count: Some(2),
            error_message: s("em"),
            monitor_id: s("mi"),
            monitor_name: s("mn"),
            monitor_width: Some(29),
            monitor_height: Some(30),
            monitor_x: Some(-31),
            monitor_y: Some(32),
            monitor_scale: Some(2.0),
            monitor_primary: Some(true),
            monitor_selected: Some(false),
            monitors: Some(vec![monitor("a", "b", 1, 1, 0, 0, 1.0, true, true)]),
            directory_path: s("/d"),
            file_entries: Some(vec![entry("f", false, 1, Some(2), true, false)]),
            file_path: s("/f"),
            file_name: s("fn"),
            total_bytes: Some(33),
            bytes_transferred: Some(34),
            direction: s("download"),
            transfer_status: s("ok"),
            transfer_code: s("tc"),
            file_operation: Some(FileOperation::WriteFile),
            source_paths: strings(&["/s"]),
            destination_path: s("/dp"),
            new_name: s("nn"),
            result_paths: strings(&["/rp"]),
            terminal_id: s("ti"),
            terminal_payload: s("{}"),
            auth_token: s("at"),
            frame_ack: Some(true),
            ..m(T::Error)
        }),
        (group, None) if group.starts_with("X05.file_operation.") => {
            let operation = FileOperation::from_wire(&group["X05.file_operation.".len()..])?;
            control(ControlMessage {
                file_operation: Some(operation),
                ..m(T::Error)
            })
        }
        (group, None) if group.starts_with("X06.error_code.") => {
            let code = ErrorCode::from_wire(&group["X06.error_code.".len()..])?;
            control(ControlMessage {
                code: Some(code),
                ..m(T::Error)
            })
        }
        (group, None) if group.starts_with("X07.bare.") => {
            let message_type = T::from_wire(&group["X07.bare.".len()..])?;
            control(m(message_type))
        }

        ("G33.video_stream_frame", Some(i)) => {
            let flags = [
                DatagramFlags::empty(),
                DatagramFlags::KEYFRAME
                    | DatagramFlags::FRAME_START
                    | DatagramFlags::FRAME_END
                    | DatagramFlags::CONFIG,
                DatagramFlags::FRAME_START | DatagramFlags::FRAME_END,
                DatagramFlags::KEYFRAME,
            ][i];
            VideoStreamFrame {
                session_id: SESSION,
                frame_id: 0x0102030405060708,
                timestamp_us: 1_234_567,
                flags,
                payload: vec![0x00, 0x00, 0x00, 0x01, 0x65, 0xab],
            }
            .encode()
        }
        ("G33.video_stream_frame.empty", None) => VideoStreamFrame {
            session_id: SESSION,
            frame_id: 1,
            timestamp_us: 0,
            flags: DatagramFlags::empty(),
            payload: vec![],
        }
        .encode(),
        ("G34.file_chunk.plain", None) => FileChunk {
            transfer_id: SESSION,
            offset: 0x0102030405060708,
            total_length: 0x1112131415161718,
            flags: FileChunkFlags::empty(),
            payload: vec![0xde, 0xad, 0xbe, 0xef, 0x00, 0x01],
        }
        .encode(),
        ("G34.file_chunk.eof", None) => FileChunk {
            transfer_id: SESSION,
            offset: 96,
            total_length: 100,
            flags: FileChunkFlags::END_OF_FILE,
            payload: vec![1, 2, 3, 4],
        }
        .encode(),
        ("G34.file_chunk.error", None) => FileChunk {
            transfer_id: SESSION,
            offset: 0,
            total_length: 0,
            flags: FileChunkFlags::ERROR,
            payload: vec![],
        }
        .encode(),
        ("G34.file_chunk.sentinel", None) => FileChunk {
            transfer_id: SESSION,
            offset: 262_144,
            total_length: 262_144,
            flags: FileChunkFlags::END_OF_FILE,
            payload: vec![],
        }
        .encode(),
        ("G35.terminal_frame.delta", None) => TerminalStreamFrame::new(
            "w1",
            TerminalFrameKind::Delta,
            9,
            80,
            24,
            vec![0x1b, 0x5b, 0x32, 0x4a, 0x68, 0x69],
        )
        .ok()?
        .encode(),
        ("G35.terminal_frame.snapshot", None) => TerminalStreamFrame::new(
            "term_7",
            TerminalFrameKind::Snapshot,
            1,
            72,
            32,
            b"x".to_vec(),
        )
        .ok()?
        .encode(),
        ("G35.terminal_frame.history", None) => TerminalStreamFrame::new(
            "터미널-1",
            TerminalFrameKind::HistoryChunk,
            u64::MAX,
            65535,
            0,
            vec![],
        )
        .ok()?
        .encode(),
        ("G36.audio_datagram", None) => {
            AudioDatagram::new(77, 20_000, vec![0x21, 0x10, 0x05]).encode()
        }
        ("G37.video_datagram", None) => VideoDatagram::new(
            SESSION,
            42,
            1,
            2,
            1_234_567,
            DatagramFlags::KEYFRAME | DatagramFlags::FRAME_END,
            vec![0xde, 0xad, 0xbe, 0xef],
        )
        .ok()?
        .encode(),
        ("G37.video_datagram.smoke", None) => {
            let mut payload = vec![0x00, 0x00, 0x00, 0x01, 0x65];
            payload.extend(std::iter::repeat_n(0xAB, 32));
            let flags = DatagramFlags::KEYFRAME
                | DatagramFlags::FRAME_START
                | DatagramFlags::FRAME_END
                | DatagramFlags::CONFIG;
            VideoDatagram::new(SESSION, 1, 0, 1, 0, flags, payload)
                .ok()?
                .encode()
        }
        _ => return None,
    };
    Some(bytes)
}

#[test]
fn golden_file_is_present_and_complete() {
    // 43 message types are covered: every type appears in an E record.
    let covered: BTreeSet<&str> = records("E")
        .iter()
        .filter_map(|fields| ControlCodec::decode(&unhex(fields[2])).ok())
        .map(|message| message.message_type.as_str())
        .collect();
    let all: BTreeSet<&str> = T::ALL.iter().map(|t| t.as_str()).collect();
    assert_eq!(
        covered, all,
        "every control message type must have a golden"
    );
    assert_eq!(T::ALL.len(), 43);
}

#[test]
fn encoders_match_swift_bytes() {
    let mut failures = Vec::new();
    for fields in records("E") {
        let (id, expected) = (fields[1], fields[2]);
        match build(id) {
            None => failures.push(format!("{id}: no Rust builder for this golden")),
            Some(actual) if hex(&actual) != expected => failures.push(format!(
                "{id}:\n  swift: {}\n  rust:  {}",
                show(expected),
                show(&hex(&actual))
            )),
            Some(_) => {}
        }
    }
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn bare_messages_validate_like_swift() {
    // Swift emitted X07.bare.<TYPE> exactly for the types whose validate()
    // accepts an empty message; Rust must agree on the whole set.
    let swift: BTreeSet<String> = records("E")
        .iter()
        .filter_map(|fields| fields[1].strip_prefix("X07.bare.").map(str::to_string))
        .collect();
    let rust: BTreeSet<String> = T::ALL
        .iter()
        .filter(|t| ControlMessage::new(**t).validate().is_ok())
        .map(|t| t.as_str().to_string())
        .collect();
    assert_eq!(rust, swift);
}

#[test]
fn swift_goldens_decode_and_reencode_identically() {
    for fields in records("E") {
        let bytes = unhex(fields[2]);
        // Binary records are not control frames.
        if fields[1].starts_with("G3") && fields[1][1..3].parse::<u32>().is_ok_and(|n| n >= 33) {
            continue;
        }
        let decoded = ControlCodec::decode(&bytes).unwrap_or_else(|e| panic!("{}: {e}", fields[1]));
        assert_eq!(
            hex(&ControlCodec::encode(&decoded).unwrap()),
            fields[2],
            "{}",
            fields[1]
        );
    }
}

#[test]
fn decoder_accepts_and_rejects_like_swift() {
    let mut failures = Vec::new();
    for fields in records("D") {
        let (id, input) = (fields[1], unhex(fields[2]));
        let result = ControlCodec::decode(&input);
        match (fields[3], result) {
            ("OK", Ok(message)) => {
                let reencoded = hex(&ControlCodec::encode(&message).unwrap());
                if reencoded != fields[4] {
                    failures.push(format!(
                        "{id}: re-encode differs\n  swift: {}\n  rust:  {}",
                        show(fields[4]),
                        show(&reencoded)
                    ));
                }
            }
            ("OK", Err(error)) => {
                failures.push(format!("{id}: Swift accepted, Rust rejected ({error})"))
            }
            ("ERR", Ok(message)) => {
                failures.push(format!("{id}: Swift rejected, Rust accepted {message:?}"))
            }
            ("ERR", Err(_)) => {}
            (other, _) => panic!("bad record {other}"),
        }
    }
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn peek_protocol_version_matches_swift() {
    for fields in records("P") {
        let expected = match fields[3] {
            "nil" => None,
            number => Some(number.parse::<u16>().unwrap()),
        };
        assert_eq!(
            ControlCodec::peek_protocol_version(&unhex(fields[2])),
            expected,
            "{}",
            fields[1]
        );
    }
}

#[test]
fn version_mismatch_error_matches_swift() {
    let cases = records("V");
    assert!(!cases.is_empty());
    for fields in cases {
        let client: u16 = fields[2].parse().unwrap();
        let host: u16 = fields[3].parse().unwrap();
        let timestamp: u64 = fields[4].parse().unwrap();
        let actual = ControlCodec::encode_version_mismatch_error_at(client, host, timestamp);
        assert_eq!(
            hex(&actual),
            fields[5],
            "{}\n  swift: {}\n  rust:  {}",
            fields[1],
            show(fields[5]),
            show(&hex(&actual))
        );
    }
}

/// Swift 골든 중 kind 0x04 를 "모르는 kind"로 거절하던 벡터. 원격 머신 3단계 B 에서 0x04 가 원시 스트림
/// 레코드(`TerminalFrameKind::Raw`, 워크스페이스 모드 Mac 연결 전용)가 되어 이제 받아들인다. 폰이 받는 0x01~0x03
/// 바이트는 그대로이고, 0x05 이상 거절은 `terminal_frame.rs` 단위 시험이 고정한다. 골든 파일(Swift 산출)은 그대로 둔다.
const RAW_KIND_VECTOR: &str = "B07.terminal.bad_kind";

#[test]
fn binary_decoders_accept_and_reject_like_swift() {
    for fields in records("B") {
        let (id, input) = (fields[1], unhex(fields[2]));
        if id == RAW_KIND_VECTOR {
            // 옛 정책(거절)을 고정한 벡터 — 새 정책: Raw 로 받아들인다.
            assert_eq!(fields[3], "ERR", "the Swift vector itself is unchanged");
            assert_eq!(
                TerminalStreamFrame::decode(&input).map(|frame| frame.kind),
                Ok(TerminalFrameKind::Raw),
                "{id}"
            );
            continue;
        }
        let accepted = if id.contains(".file_chunk.") {
            FileChunk::decode(&input).is_ok()
        } else if id.contains(".terminal.") {
            TerminalStreamFrame::decode(&input).is_ok()
        } else if id.contains(".datagram.") {
            VideoDatagram::decode(&input).is_ok()
        } else if id.contains(".audio.") {
            AudioDatagram::decode(&input).is_ok()
        } else {
            panic!("{id}: unknown binary record");
        };
        assert_eq!(accepted, fields[3] == "OK", "{id}");
    }
}

#[test]
fn doubles_are_written_like_swift() {
    let samples = records("F");
    assert!(samples.len() >= 3_000, "expected the bulk number sample");
    let mut failures = Vec::new();
    for fields in samples {
        let value = f64::from_bits(u64::from_str_radix(fields[1], 16).unwrap());
        let message = ControlMessage {
            packet_loss_percent: Some(value),
            ..m(T::TelemetryReport)
        };
        let json =
            String::from_utf8(ControlCodec::encode(&message).unwrap()[4..].to_vec()).unwrap();
        let number = json[r#"{"packet_loss_percent":"#.len()..]
            .split(',')
            .next()
            .unwrap()
            .to_string();
        if number != fields[2] {
            failures.push(format!("{value:e}: swift {} rust {number}", fields[2]));
        }
        // And the decoder reads Swift's text back to the same bits.
        let decoded = ControlCodec::decode(&ControlCodec::encode(&message).unwrap()).unwrap();
        assert_eq!(
            decoded.packet_loss_percent.map(f64::to_bits),
            Some(value.to_bits())
        );
    }
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn binary_goldens_round_trip() {
    for fields in records("E") {
        let id = fields[1];
        let bytes = unhex(fields[2]);
        if id.starts_with("G34.") {
            assert_eq!(FileChunk::decode(&bytes).unwrap().encode(), bytes, "{id}");
        } else if id.starts_with("G35.") {
            assert_eq!(
                TerminalStreamFrame::decode(&bytes).unwrap().encode(),
                bytes,
                "{id}"
            );
        } else if id.starts_with("G36.") {
            assert_eq!(
                AudioDatagram::decode(&bytes).unwrap().encode(),
                bytes,
                "{id}"
            );
        } else if id.starts_with("G37.") {
            assert_eq!(
                VideoDatagram::decode(&bytes).unwrap().encode(),
                bytes,
                "{id}"
            );
        }
    }
}
