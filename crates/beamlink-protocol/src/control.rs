//! Control messages: one tagged JSON shape for
//! all 43 types, validated per type exactly like Swift `ControlMessage`.

use std::time::{SystemTime, UNIX_EPOCH};

use uuid::Uuid;

use crate::json::{self, Json, ObjectWriter};
use crate::{PROTOCOL_VERSION, ProtocolError};

// MARK: - field codec

/// A value that can sit in a control-message field.
trait Wire: Sized {
    fn render(&self, key: &'static str) -> Result<String, ProtocolError>;
    fn parse(value: &Json, key: &'static str) -> Result<Self, ProtocolError>;
}

macro_rules! wire_integer {
    ($($t:ty),*) => {$(
        impl Wire for $t {
            fn render(&self, _key: &'static str) -> Result<String, ProtocolError> {
                Ok(self.to_string())
            }
            fn parse(value: &Json, key: &'static str) -> Result<Self, ProtocolError> {
                let number = value.integer().ok_or(ProtocolError::InvalidField(key))?;
                <$t>::try_from(number).map_err(|_| ProtocolError::InvalidField(key))
            }
        }
    )*};
}
wire_integer!(u16, u32, u64, i32, i64);

impl Wire for f64 {
    fn render(&self, key: &'static str) -> Result<String, ProtocolError> {
        json::format_double(*self).ok_or(ProtocolError::NonFiniteNumber(key))
    }
    fn parse(value: &Json, key: &'static str) -> Result<Self, ProtocolError> {
        value.double().ok_or(ProtocolError::InvalidField(key))
    }
}

impl Wire for bool {
    fn render(&self, _key: &'static str) -> Result<String, ProtocolError> {
        Ok(if *self { "true" } else { "false" }.to_string())
    }
    fn parse(value: &Json, key: &'static str) -> Result<Self, ProtocolError> {
        match value {
            Json::Bool(flag) => Ok(*flag),
            _ => Err(ProtocolError::InvalidField(key)),
        }
    }
}

impl Wire for String {
    fn render(&self, _key: &'static str) -> Result<String, ProtocolError> {
        let mut out = String::new();
        json::write_string(self, &mut out);
        Ok(out)
    }
    fn parse(value: &Json, key: &'static str) -> Result<Self, ProtocolError> {
        match value {
            Json::String(text) => Ok(text.clone()),
            _ => Err(ProtocolError::InvalidField(key)),
        }
    }
}

/// JSON UUIDs: upper-case hyphenated out (Swift `uuidString`), and in only
/// the 36-character hyphenated form in either case (Swift `UUID(uuidString:)`
/// refuses braces and the 32-digit form; Android sends lower case).
impl Wire for Uuid {
    fn render(&self, _key: &'static str) -> Result<String, ProtocolError> {
        let mut buffer = Uuid::encode_buffer();
        Ok(format!(
            "\"{}\"",
            self.hyphenated().encode_upper(&mut buffer)
        ))
    }
    fn parse(value: &Json, key: &'static str) -> Result<Self, ProtocolError> {
        let Json::String(text) = value else {
            return Err(ProtocolError::InvalidField(key));
        };
        parse_uuid_string(text).ok_or(ProtocolError::InvalidField(key))
    }
}

fn parse_uuid_string(text: &str) -> Option<Uuid> {
    let bytes = text.as_bytes();
    let shaped = bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        });
    if !shaped {
        return None;
    }
    Uuid::try_parse(text).ok()
}

impl<T: Wire> Wire for Vec<T> {
    fn render(&self, key: &'static str) -> Result<String, ProtocolError> {
        let mut out = String::from("[");
        for (index, item) in self.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            out.push_str(&item.render(key)?);
        }
        out.push(']');
        Ok(out)
    }
    fn parse(value: &Json, key: &'static str) -> Result<Self, ProtocolError> {
        match value {
            Json::Array(items) => items.iter().map(|item| T::parse(item, key)).collect(),
            _ => Err(ProtocolError::InvalidField(key)),
        }
    }
}

/// Required key: absent or `null` is an error (Swift `decode`).
fn required<T: Wire>(object: &Json, key: &'static str) -> Result<T, ProtocolError> {
    match object.get(key) {
        None | Some(Json::Null) => Err(ProtocolError::MissingField(key)),
        Some(value) => T::parse(value, key),
    }
}

/// Optional key: absent or `null` is `None` (Swift `decodeIfPresent`).
fn optional<T: Wire>(object: &Json, key: &'static str) -> Result<Option<T>, ProtocolError> {
    match object.get(key) {
        None | Some(Json::Null) => Ok(None),
        Some(value) => T::parse(value, key).map(Some),
    }
}

fn expect_object<'a>(value: &'a Json, key: &'static str) -> Result<&'a Json, ProtocolError> {
    match value {
        Json::Object(_) => Ok(value),
        _ => Err(ProtocolError::InvalidField(key)),
    }
}

// MARK: - enums

macro_rules! wire_enum {
    (
        $(#[$meta:meta])*
        pub enum $name:ident { $( $(#[$vmeta:meta])* $variant:ident = $wire:literal, )* }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $name { $( $(#[$vmeta])* $variant, )* }

        impl $name {
            /// Every case, in the Swift declaration order.
            pub const ALL: &'static [$name] = &[$($name::$variant),*];

            /// The exact string on the wire.
            pub fn as_str(self) -> &'static str {
                match self { $($name::$variant => $wire,)* }
            }

            /// Inverse of [`Self::as_str`]; case-sensitive like Swift.
            pub fn from_wire(value: &str) -> Option<Self> {
                match value { $($wire => Some($name::$variant),)* _ => None }
            }
        }

        impl Wire for $name {
            fn render(&self, key: &'static str) -> Result<String, ProtocolError> {
                self.as_str().to_string().render(key)
            }
            fn parse(value: &Json, key: &'static str) -> Result<Self, ProtocolError> {
                let Json::String(text) = value else { return Err(ProtocolError::InvalidField(key)) };
                $name::from_wire(text).ok_or(ProtocolError::InvalidField(key))
            }
        }
    };
}

wire_enum! {
    pub enum ErrorCode {
        PinMismatch = "PIN_MISMATCH",
        ProtocolVersionMismatch = "PROTOCOL_VERSION_MISMATCH",
        IncompleteFrameDropped = "INCOMPLETE_FRAME_DROPPED",
        RequestKeyframe = "REQUEST_KEYFRAME",
        ScreenRecordingPermissionDenied = "SCREEN_RECORDING_PERMISSION_DENIED",
        MsquicUnavailable = "MSQUIC_UNAVAILABLE",
    }
}

wire_enum! {
    pub enum ControlMessageType {
        Hello = "HELLO",
        PairingRequest = "PAIRING_REQUEST",
        PairingResponse = "PAIRING_RESPONSE",
        PairingReject = "PAIRING_REJECT",
        /// Android→Mac, first message of every connection after pairing:
        /// proves the phone holds the token the Mac issued on approval.
        DeviceAuth = "DEVICE_AUTH",
        VideoConfig = "VIDEO_CONFIG",
        AudioConfig = "AUDIO_CONFIG",
        StartVideo = "START_VIDEO",
        StopVideo = "STOP_VIDEO",
        RequestKeyframe = "REQUEST_KEYFRAME",
        /// Android→Mac: every video frame up to `frame_id` has left the
        /// phone's receive path. Cumulative. Sent only after the Mac's
        /// VIDEO_CONFIG carried `frame_ack: true`.
        FrameAck = "FRAME_ACK",
        TelemetryReport = "TELEMETRY_REPORT",
        Ping = "PING",
        Pong = "PONG",
        InputEvent = "INPUT_EVENT",
        TextFocusChanged = "TEXT_FOCUS_CHANGED",
        ClipboardGet = "CLIPBOARD_GET",
        ClipboardSet = "CLIPBOARD_SET",
        ClipboardValue = "CLIPBOARD_VALUE",
        ClipboardError = "CLIPBOARD_ERROR",
        MonitorList = "MONITOR_LIST",
        MonitorSelect = "MONITOR_SELECT",
        MonitorSelected = "MONITOR_SELECTED",
        MonitorError = "MONITOR_ERROR",
        HostWake = "HOST_WAKE",
        Error = "ERROR",
        Disconnect = "DISCONNECT",
        FileListRequest = "FILE_LIST_REQUEST",
        FileListResponse = "FILE_LIST_RESPONSE",
        FileListError = "FILE_LIST_ERROR",
        FileDownloadRequest = "FILE_DOWNLOAD_REQUEST",
        FileDownloadBegin = "FILE_DOWNLOAD_BEGIN",
        FileUploadRequest = "FILE_UPLOAD_REQUEST",
        FileUploadBegin = "FILE_UPLOAD_BEGIN",
        FileTransferComplete = "FILE_TRANSFER_COMPLETE",
        FileTransferError = "FILE_TRANSFER_ERROR",
        /// Rename, delete, copy, move, mkdir, create and write share one
        /// request/result pair.
        FileOperationRequest = "FILE_OPERATION_REQUEST",
        FileOperationResult = "FILE_OPERATION_RESULT",
        /// Android→Mac: one runtime control-json command (`terminal_payload`),
        /// correlated by `request_id`.
        TerminalRequest = "TERMINAL_REQUEST",
        /// Mac→Android: ok/error envelope JSON for a `request_id`.
        TerminalResponse = "TERMINAL_RESPONSE",
        /// Mac→Android: asynchronous runtime event JSON. Frame bytes never go
        /// through control; they ride the 0x03 stream.
        TerminalEvent = "TERMINAL_EVENT",
        /// Android→Mac: start streaming terminal frames (opens the 0x03 stream).
        TerminalStreamStart = "TERMINAL_STREAM_START",
        /// Android→Mac: stop frame streaming (terminals keep running).
        TerminalStreamStop = "TERMINAL_STREAM_STOP",
    }
}

wire_enum! {
    /// What a FILE_OPERATION_REQUEST asks the host to do.
    pub enum FileOperation {
        Rename = "RENAME",
        Delete = "DELETE",
        Copy = "COPY",
        Move = "MOVE",
        CreateDirectory = "CREATE_DIRECTORY",
        CreateFile = "CREATE_FILE",
        WriteFile = "WRITE_FILE",
    }
}

wire_enum! {
    pub enum InputEventType {
        MouseMove = "mouse_move",
        MouseDown = "mouse_down",
        MouseUp = "mouse_up",
        MouseScroll = "mouse_scroll",
        MouseJog = "mouse_jog",
        KeyDown = "key_down",
        KeyUp = "key_up",
        TextInput = "text_input",
    }
}

// MARK: - nested records

#[derive(Debug, Clone, PartialEq)]
pub struct MonitorInfo {
    pub id: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub x: i32,
    pub y: i32,
    pub scale: f64,
    pub primary: bool,
    pub selected: bool,
}

impl Wire for MonitorInfo {
    fn render(&self, _key: &'static str) -> Result<String, ProtocolError> {
        let mut out = ObjectWriter::new();
        out.push("id", self.id.render("id")?);
        out.push("name", self.name.render("name")?);
        out.push("width", self.width.render("width")?);
        out.push("height", self.height.render("height")?);
        out.push("x", self.x.render("x")?);
        out.push("y", self.y.render("y")?);
        out.push("scale", self.scale.render("scale")?);
        out.push("primary", self.primary.render("primary")?);
        out.push("selected", self.selected.render("selected")?);
        Ok(out.finish())
    }
    fn parse(value: &Json, key: &'static str) -> Result<Self, ProtocolError> {
        let object = expect_object(value, key)?;
        Ok(Self {
            id: required(object, "id")?,
            name: required(object, "name")?,
            width: required(object, "width")?,
            height: required(object, "height")?,
            x: required(object, "x")?,
            y: required(object, "y")?,
            scale: required(object, "scale")?,
            primary: required(object, "primary")?,
            selected: required(object, "selected")?,
        })
    }
}

/// One entry in a directory listing.
#[derive(Debug, Clone, PartialEq)]
pub struct FileEntry {
    pub name: String,
    pub is_directory: bool,
    pub size_bytes: u64,
    /// Last-modified time in microseconds since epoch, when available.
    pub modified_at_us: Option<u64>,
    pub is_readable: bool,
    /// The host capped the entry count for this directory. Always written,
    /// and required on decode (non-optional in Swift).
    pub is_truncated: bool,
}

impl Wire for FileEntry {
    fn render(&self, _key: &'static str) -> Result<String, ProtocolError> {
        let mut out = ObjectWriter::new();
        out.push("name", self.name.render("name")?);
        out.push("is_directory", self.is_directory.render("is_directory")?);
        out.push("size_bytes", self.size_bytes.render("size_bytes")?);
        if let Some(modified) = self.modified_at_us {
            out.push("modified_at_us", modified.render("modified_at_us")?);
        }
        out.push("is_readable", self.is_readable.render("is_readable")?);
        out.push("is_truncated", self.is_truncated.render("is_truncated")?);
        Ok(out.finish())
    }
    fn parse(value: &Json, key: &'static str) -> Result<Self, ProtocolError> {
        let object = expect_object(value, key)?;
        Ok(Self {
            name: required(object, "name")?,
            is_directory: required(object, "is_directory")?,
            size_bytes: required(object, "size_bytes")?,
            modified_at_us: optional(object, "modified_at_us")?,
            is_readable: required(object, "is_readable")?,
            is_truncated: required(object, "is_truncated")?,
        })
    }
}

// MARK: - ControlMessage

macro_rules! control_message {
    ($( $(#[$doc:meta])* $field:ident : $ty:ty = $key:literal, )*) => {
        /// One control message. Every field but the type and version is
        /// optional; [`ControlMessage::validate`] holds the per-type rules.
        ///
        /// Build one with struct-update syntax:
        /// `ControlMessage { sequence: Some(1), ..ControlMessage::new(ControlMessageType::Ping) }`.
        #[derive(Debug, Clone, PartialEq)]
        pub struct ControlMessage {
            pub message_type: ControlMessageType,
            pub protocol_version: u16,
            $( $(#[$doc])* pub $field: Option<$ty>, )*
        }

        impl ControlMessage {
            /// A message of `message_type` at the current protocol version
            /// with every optional field absent. Not validated.
            pub fn new(message_type: ControlMessageType) -> Self {
                Self { message_type, protocol_version: PROTOCOL_VERSION, $( $field: None, )* }
            }

            fn render_json(&self) -> Result<String, ProtocolError> {
                let mut out = ObjectWriter::new();
                out.push("type", self.message_type.render("type")?);
                out.push("protocol_version", self.protocol_version.render("protocol_version")?);
                $(
                    if let Some(value) = &self.$field {
                        out.push($key, value.render($key)?);
                    }
                )*
                Ok(out.finish())
            }

            fn from_json(object: &Json) -> Result<Self, ProtocolError> {
                let message_type = match object.get("type") {
                    None | Some(Json::Null) => return Err(ProtocolError::MissingField("type")),
                    Some(Json::String(text)) => ControlMessageType::from_wire(text)
                        .ok_or_else(|| ProtocolError::UnknownMessageType(text.clone()))?,
                    Some(_) => return Err(ProtocolError::InvalidField("type")),
                };
                Ok(Self {
                    message_type,
                    protocol_version: required(object, "protocol_version")?,
                    $( $field: optional(object, $key)?, )*
                })
            }
        }
    };
}

control_message! {
    session_id: Uuid = "session_id",
    timestamp_us: u64 = "timestamp_us",
    client_name: String = "client_name",
    supports_datagram: bool = "supports_datagram",
    requested_video_stream_id: u16 = "requested_video_stream_id",
    video_stream_id: u16 = "video_stream_id",
    default_width: u16 = "default_width",
    default_height: u16 = "default_height",
    default_fps: u16 = "default_fps",
    target_bitrate_bps: u32 = "target_bitrate_bps",
    sample_rate: u32 = "sample_rate",
    /// Wire key `channels` (Swift `channelCount`).
    channel_count: u16 = "channels",
    /// VIDEO_CONFIG: whether this client wants host audio at all.
    audio_enabled: bool = "audio_enabled",
    /// VIDEO_CONFIG: whether this client wants the private session.
    privacy_enabled: bool = "privacy_enabled",
    /// DISCONNECT: lock the host screen when the session ends on purpose.
    lock_screen: bool = "lock_screen",
    /// DISCONNECT: put the host displays to sleep when the session ends.
    sleep_display: bool = "sleep_display",
    stream_id: u16 = "stream_id",
    reason: String = "reason",
    last_complete_frame_id: u64 = "last_complete_frame_id",
    complete_queue_depth: u16 = "complete_queue_depth",
    inflight_frame_count: u16 = "inflight_frame_count",
    dropped_incomplete_count: u64 = "dropped_incomplete_count",
    rendered_frame_count: u64 = "rendered_frame_count",
    decoder_ready: bool = "decoder_ready",
    rtt_ms: u32 = "rtt_ms",
    jitter_ms: u32 = "jitter_ms",
    packet_loss_percent: f64 = "packet_loss_percent",
    decode_time_ms: f64 = "decode_time_ms",
    render_time_ms: f64 = "render_time_ms",
    decode_latency_ms: u64 = "decode_latency_ms",
    render_latency_ms: u64 = "render_latency_ms",
    rendered_fps: f64 = "rendered_fps",
    received_fps: f64 = "received_fps",
    code: ErrorCode = "code",
    message: String = "message",
    fatal: bool = "fatal",
    frame_id: u64 = "frame_id",
    sequence: u64 = "sequence",
    event_type: InputEventType = "event_type",
    x: f64 = "x",
    y: f64 = "y",
    button: i64 = "button",
    click_count: i64 = "click_count",
    key_code: i64 = "key_code",
    modifier_flags: i64 = "modifier_flags",
    scroll_delta_x: f64 = "scroll_delta_x",
    scroll_delta_y: f64 = "scroll_delta_y",
    text: String = "text",
    device_name: String = "device_name",
    device_id: Uuid = "device_id",
    public_key_fingerprint: String = "public_key_fingerprint",
    accepted: bool = "accepted",
    text_focused: bool = "text_focused",
    codec: String = "codec",
    request_id: Uuid = "request_id",
    clipboard_text: String = "clipboard_text",
    clipboard_byte_count: u32 = "clipboard_byte_count",
    error_message: String = "error_message",
    monitor_id: String = "monitor_id",
    monitor_name: String = "monitor_name",
    monitor_width: u32 = "monitor_width",
    monitor_height: u32 = "monitor_height",
    monitor_x: i32 = "monitor_x",
    monitor_y: i32 = "monitor_y",
    monitor_scale: f64 = "monitor_scale",
    monitor_primary: bool = "monitor_primary",
    monitor_selected: bool = "monitor_selected",
    monitors: Vec<MonitorInfo> = "monitors",
    directory_path: String = "directory_path",
    file_entries: Vec<FileEntry> = "file_entries",
    file_path: String = "file_path",
    file_name: String = "file_name",
    total_bytes: u64 = "total_bytes",
    bytes_transferred: u64 = "bytes_transferred",
    direction: String = "direction",
    transfer_status: String = "transfer_status",
    transfer_code: String = "transfer_code",
    file_operation: FileOperation = "file_operation",
    /// Sources the operation acts on (a multi-selection is one request).
    source_paths: Vec<String> = "source_paths",
    /// Destination directory for copy and move.
    destination_path: String = "destination_path",
    /// New name for rename, or the name for mkdir/create.
    new_name: String = "new_name",
    /// Paths the host ended up writing, after collision renaming.
    result_paths: Vec<String> = "result_paths",
    /// Optional terminal scope for FILE_DOWNLOAD_REQUEST.
    terminal_id: String = "terminal_id",
    /// The runtime's tagged control JSON, verbatim (opaque string).
    terminal_payload: String = "terminal_payload",
    /// Per-device secret: issued in PAIRING_RESPONSE, presented in DEVICE_AUTH.
    auth_token: String = "auth_token",
    /// Phone → Mac PAIRING_REQUEST: the single-use secret read from the Mac's pairing QR.
    /// A match pairs without the approval prompt. Absent from old phones and manual entry.
    pairing_secret: String = "pairing_secret",
    /// VIDEO_CONFIG (both ways) and START_VIDEO: the sender speaks FRAME_ACK.
    frame_ack: bool = "frame_ack",
    /// Mac → phone VIDEO_CONFIG and PAIRING_RESPONSE: hardware addresses
    /// (`aa:bb:cc:dd:ee:ff`) a Wake-on-LAN magic packet can wake. Absent when unknown.
    wake_mac: Vec<String> = "wake_mac",
    /// Phone → Mac VIDEO_CONFIG: size the virtual display to the phone screen.
    /// Absent means the phone does not ask (old phones).
    fit_display: bool = "fit_display",
    /// With `fit_display: true`: the virtual screen size the phone asks for
    /// (its screen's shape in the current orientation, scaled for readable text).
    fit_width: u16 = "fit_width",
    fit_height: u16 = "fit_height",
}

fn non_empty(value: &Option<String>) -> bool {
    value.as_deref().is_some_and(|text| !text.is_empty())
}

impl ControlMessage {
    /// `monitor_id` of the synthetic "all monitors" entry.
    pub const ALL_MONITORS_ID: &'static str = "ALL";
    /// Cap on a terminal control JSON payload (UTF-8 bytes).
    pub const MAX_TERMINAL_PAYLOAD_BYTES: usize = 256 * 1024;
    /// Cap on clipboard text (UTF-8 bytes).
    pub const MAX_CLIPBOARD_TEXT_BYTES: u32 = 64 * 1024;
    /// Text editor writes stay on the control stream up to this size.
    pub const MAX_INLINE_FILE_TEXT_BYTES: usize = 128 * 1024;
    /// Upper bound on paths in a single file operation.
    pub const MAX_FILE_OPERATION_PATHS: usize = 1_000;
    /// Upper bound on an auth token (UTF-8 bytes).
    pub const MAX_AUTH_TOKEN_BYTES: usize = 256;

    /// Swift `init(...) throws`: the message if it validates.
    pub fn validated(self) -> Result<Self, ProtocolError> {
        self.validate()?;
        Ok(self)
    }

    /// The per-type rules of Swift `ControlMessage.validate()`, unchanged.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        use ControlMessageType as T;
        const INVALID: Result<(), ProtocolError> = Err(ProtocolError::InvalidControlMessage);

        if self.protocol_version != PROTOCOL_VERSION {
            return Err(ProtocolError::ProtocolVersionMismatch(
                self.protocol_version,
            ));
        }

        match self.message_type {
            T::InputEvent => {
                let (Some(_), Some(_), Some(event_type)) =
                    (self.session_id, self.timestamp_us, self.event_type)
                else {
                    return INVALID;
                };
                match event_type {
                    InputEventType::MouseMove => self.validate_normalized_coordinates()?,
                    InputEventType::MouseDown | InputEventType::MouseUp => {
                        self.validate_normalized_coordinates()?;
                        if !self.button.is_some_and(|button| (0..=2).contains(&button)) {
                            return INVALID;
                        }
                        if self
                            .click_count
                            .is_some_and(|count| !(1..=2).contains(&count))
                        {
                            return INVALID;
                        }
                    }
                    InputEventType::MouseScroll => {
                        self.validate_normalized_coordinates()?;
                        if self.scroll_delta_x.is_none() || self.scroll_delta_y.is_none() {
                            return INVALID;
                        }
                    }
                    InputEventType::MouseJog => {
                        if self.scroll_delta_x.is_none() || self.scroll_delta_y.is_none() {
                            return INVALID;
                        }
                    }
                    InputEventType::KeyDown | InputEventType::KeyUp => {
                        if self.key_code.is_none() || self.modifier_flags.is_none() {
                            return INVALID;
                        }
                    }
                    InputEventType::TextInput => {
                        if !non_empty(&self.text) {
                            return INVALID;
                        }
                    }
                }
            }
            T::TextFocusChanged => {
                if self.session_id.is_none() || self.text_focused.is_none() {
                    return INVALID;
                }
            }
            T::PairingRequest => {
                if !non_empty(&self.device_name)
                    || self.device_id.is_none()
                    || !non_empty(&self.public_key_fingerprint)
                {
                    return INVALID;
                }
            }
            T::PairingResponse => {
                if !non_empty(&self.device_name) || !non_empty(&self.message) {
                    return INVALID;
                }
            }
            T::PairingReject => {
                if !non_empty(&self.reason) {
                    return INVALID;
                }
            }
            T::DeviceAuth => {
                let fits = self.auth_token.as_deref().is_some_and(|token| {
                    !token.is_empty() && token.len() <= Self::MAX_AUTH_TOKEN_BYTES
                });
                if !fits {
                    return INVALID;
                }
            }
            T::VideoConfig => {
                let positive = self.default_width.is_some_and(|v| v > 0)
                    && self.default_height.is_some_and(|v| v > 0)
                    && self.default_fps.is_some_and(|v| v > 0)
                    && self.target_bitrate_bps.is_some_and(|v| v > 0);
                if !positive {
                    return INVALID;
                }
            }
            T::AudioConfig => {
                let complete = self.stream_id == Some(crate::AUDIO_STREAM_ID)
                    && self.sample_rate.is_some_and(|v| v > 0)
                    && self.channel_count.is_some_and(|v| v > 0)
                    && non_empty(&self.codec);
                if !complete {
                    return INVALID;
                }
            }
            T::ClipboardGet => {
                if self.request_id.is_none() {
                    return INVALID;
                }
            }
            T::ClipboardSet | T::ClipboardValue => {
                let (Some(_), Some(text), Some(count)) = (
                    self.request_id,
                    &self.clipboard_text,
                    self.clipboard_byte_count,
                ) else {
                    return INVALID;
                };
                if count as usize != text.len() || count > Self::MAX_CLIPBOARD_TEXT_BYTES {
                    return INVALID;
                }
            }
            T::ClipboardError => {
                if self.request_id.is_none() || !non_empty(&self.error_message) {
                    return INVALID;
                }
            }
            T::MonitorList => match &self.monitors {
                Some(monitors) if !monitors.is_empty() => {
                    let all_valid = monitors.iter().all(|monitor| {
                        !monitor.id.is_empty()
                            && !monitor.name.is_empty()
                            && monitor.width > 0
                            && monitor.height > 0
                            && monitor.scale > 0.0
                    });
                    if !all_valid {
                        return INVALID;
                    }
                }
                _ => {
                    let complete = non_empty(&self.monitor_id)
                        && non_empty(&self.monitor_name)
                        && self.monitor_width.is_some_and(|v| v > 0)
                        && self.monitor_height.is_some_and(|v| v > 0)
                        && self.monitor_x.is_some()
                        && self.monitor_y.is_some()
                        && self.monitor_scale.is_some_and(|v| v > 0.0)
                        && self.monitor_primary.is_some()
                        && self.monitor_selected.is_some();
                    if !complete {
                        return INVALID;
                    }
                }
            },
            T::MonitorSelect | T::MonitorSelected => {
                if !non_empty(&self.monitor_id) {
                    return INVALID;
                }
            }
            T::MonitorError => {
                if !non_empty(&self.monitor_id) || !non_empty(&self.error_message) {
                    return INVALID;
                }
            }
            T::FileListRequest => {
                if self.request_id.is_none() || !non_empty(&self.directory_path) {
                    return INVALID;
                }
            }
            T::FileListResponse => {
                let (Some(_), Some(entries)) = (self.request_id, &self.file_entries) else {
                    return INVALID;
                };
                if entries.iter().any(|entry| entry.name.is_empty()) {
                    return INVALID;
                }
            }
            T::FileListError | T::FileTransferError => {
                if self.request_id.is_none() || !non_empty(&self.error_message) {
                    return INVALID;
                }
            }
            T::FileDownloadRequest => {
                if self.request_id.is_none() || !non_empty(&self.file_path) {
                    return INVALID;
                }
            }
            T::FileDownloadBegin | T::FileUploadBegin => {
                if self.request_id.is_none() || self.total_bytes.is_none() {
                    return INVALID;
                }
            }
            T::FileUploadRequest => {
                if self.request_id.is_none()
                    || !non_empty(&self.directory_path)
                    || !non_empty(&self.file_name)
                    || self.total_bytes.is_none()
                {
                    return INVALID;
                }
            }
            T::FileTransferComplete | T::FileOperationResult => {
                if self.request_id.is_none() || !non_empty(&self.transfer_status) {
                    return INVALID;
                }
            }
            T::FileOperationRequest => {
                let (Some(_), Some(operation)) = (self.request_id, self.file_operation) else {
                    return INVALID;
                };
                // The 1 MiB control cap still allows tens of thousands of
                // paths, which would tie the host up for minutes.
                if self
                    .source_paths
                    .as_ref()
                    .is_some_and(|paths| paths.len() > Self::MAX_FILE_OPERATION_PATHS)
                {
                    return INVALID;
                }
                let single_source = || {
                    self.source_paths
                        .as_ref()
                        .is_some_and(|paths| paths.len() == 1 && !paths[0].is_empty())
                };
                let all_sources = || {
                    self.source_paths.as_ref().is_some_and(|paths| {
                        !paths.is_empty() && paths.iter().all(|p| !p.is_empty())
                    })
                };
                let ok = match operation {
                    FileOperation::Rename => single_source() && non_empty(&self.new_name),
                    FileOperation::Delete => all_sources(),
                    FileOperation::Copy | FileOperation::Move => {
                        all_sources() && non_empty(&self.destination_path)
                    }
                    FileOperation::CreateDirectory | FileOperation::CreateFile => {
                        non_empty(&self.destination_path) && non_empty(&self.new_name)
                    }
                    FileOperation::WriteFile => {
                        single_source()
                            && self
                                .text
                                .as_ref()
                                .is_some_and(|text| text.len() <= Self::MAX_INLINE_FILE_TEXT_BYTES)
                    }
                };
                if !ok {
                    return INVALID;
                }
            }
            T::TerminalRequest | T::TerminalResponse => {
                if self.request_id.is_none() || !self.terminal_payload_fits() {
                    return INVALID;
                }
            }
            T::TerminalEvent => {
                // Events are host→Android only and correlation-free.
                if !self.terminal_payload_fits() {
                    return INVALID;
                }
            }
            T::TerminalStreamStart | T::TerminalStreamStop => {}
            T::FrameAck => {
                if self.frame_id.is_none() {
                    return INVALID;
                }
            }
            T::Hello
            | T::StartVideo
            | T::StopVideo
            | T::RequestKeyframe
            | T::TelemetryReport
            | T::Ping
            | T::Pong
            | T::HostWake
            | T::Error
            | T::Disconnect => {}
        }
        Ok(())
    }

    fn terminal_payload_fits(&self) -> bool {
        self.terminal_payload.as_deref().is_some_and(|payload| {
            !payload.is_empty() && payload.len() <= Self::MAX_TERMINAL_PAYLOAD_BYTES
        })
    }

    fn validate_normalized_coordinates(&self) -> Result<(), ProtocolError> {
        match (self.x, self.y) {
            (Some(x), Some(y)) if (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y) => Ok(()),
            _ => Err(ProtocolError::InvalidControlMessage),
        }
    }
}

// MARK: - codec

/// Length-prefixed JSON framing for control messages (Swift `ControlCodec`).
pub struct ControlCodec;

impl ControlCodec {
    /// Validates, then writes 4-byte big-endian length + sorted-key JSON.
    pub fn encode(message: &ControlMessage) -> Result<Vec<u8>, ProtocolError> {
        message.validate()?;
        Ok(frame(message.render_json()?.into_bytes()))
    }

    /// Checks the length prefix, decodes the JSON and validates.
    pub fn decode(data: &[u8]) -> Result<ControlMessage, ProtocolError> {
        if data.len() < 4 {
            return Err(ProtocolError::MessageTooShort);
        }
        let expected = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
        let payload = &data[4..];
        if payload.len() != expected as usize {
            return Err(ProtocolError::ControlPayloadLengthMismatch {
                expected,
                actual: payload.len(),
            });
        }
        let document = json::parse(payload)?;
        if !matches!(document, Json::Object(_)) {
            return Err(ProtocolError::Json {
                offset: 0,
                reason: "expected an object",
            });
        }
        let message = ControlMessage::from_json(&document)?;
        message.validate()?;
        Ok(message)
    }

    /// Reads `protocol_version` from a length-prefixed control frame without
    /// validating anything else. Version-mismatch detection must run BEFORE
    /// strict decoding so the host can answer a foreign-version peer with an
    /// explicit ERROR instead of poisoning the control stream.
    ///
    /// Mirrors Swift's `NSNumber.uint64Value` truncated to 16 bits: `2.9`
    /// reads as 2, `-1` as 65535, `true` as 1, strings as `None`.
    pub fn peek_protocol_version(data: &[u8]) -> Option<u16> {
        if data.len() < 4 {
            return None;
        }
        let expected = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
        if expected as usize != data.len() - 4 {
            return None;
        }
        let document = json::parse(&data[4..]).ok()?;
        let raw: u64 = match document.get("protocol_version")? {
            Json::Bool(flag) => u64::from(*flag),
            number @ Json::Number(_) => match number.integer() {
                Some(value) if value >= 0 => u64::try_from(value).unwrap_or(u64::MAX),
                Some(value) => i64::try_from(value).unwrap_or(i64::MIN) as u64,
                None => {
                    let value = number.double()?;
                    if value >= 0.0 {
                        value as u64
                    } else {
                        (value as i64) as u64
                    }
                }
            },
            _ => return None,
        };
        Some(raw as u16)
    }

    /// A fatal PROTOCOL_VERSION_MISMATCH ERROR addressed to a client that
    /// speaks another version. Written with the PEER's version number on
    /// purpose: our own validation would reject it, but the peer's decoder
    /// accepts it and shows the message.
    pub fn encode_version_mismatch_error(client_version: u16, host_version: u16) -> Vec<u8> {
        let timestamp_us = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_micros() as u64)
            .unwrap_or(0);
        Self::encode_version_mismatch_error_at(client_version, host_version, timestamp_us)
    }

    /// [`Self::encode_version_mismatch_error`] with a fixed timestamp.
    pub fn encode_version_mismatch_error_at(
        client_version: u16,
        host_version: u16,
        timestamp_us: u64,
    ) -> Vec<u8> {
        let message = format!(
            "BeamLink version mismatch: this Mac host speaks protocol v{host_version}, \
             the connecting client speaks v{client_version}. Update both apps to the same release."
        );
        let mut out = ObjectWriter::new();
        out.push(
            "type",
            format!("\"{}\"", ControlMessageType::Error.as_str()),
        );
        out.push("protocol_version", client_version.to_string());
        out.push("timestamp_us", timestamp_us.to_string());
        out.push(
            "code",
            format!("\"{}\"", ErrorCode::ProtocolVersionMismatch.as_str()),
        );
        let mut rendered = String::new();
        json::write_string(&message, &mut rendered);
        out.push("message", rendered);
        out.push("fatal", "true".to_string());
        frame(out.finish().into_bytes())
    }
}

fn frame(payload: Vec<u8>) -> Vec<u8> {
    let mut data = Vec::with_capacity(4 + payload.len());
    data.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    data.extend_from_slice(&payload);
    data
}
