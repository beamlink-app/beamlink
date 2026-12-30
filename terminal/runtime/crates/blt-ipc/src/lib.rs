//! BeamLink stdio IPC framing (guide §12.1) and message envelopes.
//!
//! 변경 전 정책 - upstream에는 Host↔runtime stdio 채널이 존재하지 않는다
//! (upstream은 unix socket daemon).
//! 변경 후 정책 - runtime은 parent Swift Host와 framed binary stdio로
//! 대화한다:
//!
//! ```text
//! MAGIC   4 bytes  = b"BLT1"
//! VERSION 1 byte   = 1
//! TYPE    1 byte
//! FLAGS   2 bytes  = 0 (LE)
//! LENGTH  4 bytes  = payload length (LE)
//! PAYLOAD N bytes
//! ```
//!
//! TYPE 0x01 control-json (both directions; Host→runtime requests and
//! runtime→Host responses), 0x02 terminal-ansi-frame (delta/live),
//! 0x03 terminal-full-snapshot, 0x05 event-json.
//! Terminal frame payload (all LE):
//! ```text
//! u16  terminal_id_len
//! []   terminal_id utf8
//! u16  cols
//! u16  rows
//! u64  seq        (per-terminal monotonic, assigned by the dispatcher)
//! u64  herdr_seq  (bridge-side monotonic for debugging)
//! []   raw ANSI bytes (rest of payload)
//! ```
//! 변경 이유 - stdout에 log를 섞지 않고, 대형 ANSI를 base64/JSON으로
//! 재직렬화하는 비용을 제거한다. control 경로만 JSON을 쓴다.
//! 영향 범위 - Swift TerminalRuntimeSupervisor 파서와 1:1로 대응한다.

use std::fmt;
use std::io::{self, Read, Write};

pub const MAGIC: [u8; 4] = *b"BLT1";
pub const VERSION: u8 = 1;

pub const TYPE_CONTROL_JSON: u8 = 0x01;
pub const TYPE_TERMINAL_FRAME: u8 = 0x02;
pub const TYPE_TERMINAL_SNAPSHOT: u8 = 0x03;
/// Raw PTY stream for the native workspace. Only `gui.sock` carries it; the
/// Host link (`runtime.sock` / child stdio) never sends it.
pub const TYPE_TERMINAL_RAW: u8 = 0x04;
pub const TYPE_EVENT_JSON: u8 = 0x05;

/// MAGIC(4) + VERSION(1) + TYPE(1) + FLAGS(2) + LENGTH(4).
pub const HEADER_SIZE: usize = 12;

/// Refuse absurd frames early; ANSI redraw of a 120x40 pane stays far below.
pub const MAX_PAYLOAD_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug)]
pub struct IncomingMessage {
    pub msg_type: u8,
    pub payload: Vec<u8>,
}

/// Writes one framed message and flushes (stdout is the protocol channel).
pub fn write_message<W: Write>(w: &mut W, msg_type: u8, payload: &[u8]) -> io::Result<()> {
    if payload.len() > MAX_PAYLOAD_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "payload exceeds frame cap",
        ));
    }
    let mut header = [0u8; 12];
    header[0..4].copy_from_slice(&MAGIC);
    header[4] = VERSION;
    header[5] = msg_type;
    header[6..8].copy_from_slice(&0u16.to_le_bytes());
    header[8..12].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    w.write_all(&header)?;
    w.write_all(payload)?;
    w.flush()
}

/// Reads one framed message. `Ok(None)` on clean EOF at a message boundary.
// Body kept as moved from blt-runtime. beamlink-host depends on this crate by
// path, so the Host workspace also lints it with `-D warnings`.
#[allow(clippy::single_match)]
pub fn read_message<R: Read>(r: &mut R) -> io::Result<Option<IncomingMessage>> {
    let mut header = [0u8; 12];
    match read_exact_or_eof(r, &mut header)? {
        false => return Ok(None),
        true => {}
    }
    if header[0..4] != MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "bad frame magic (stdout/stdin must carry BLT1 frames only)",
        ));
    }
    if header[4] != VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unsupported frame version {}", header[4]),
        ));
    }
    let msg_type = header[5];
    let len = u32::from_le_bytes([header[8], header[9], header[10], header[11]]) as usize;
    if len > MAX_PAYLOAD_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("frame payload {len} exceeds cap {MAX_PAYLOAD_BYTES}"),
        ));
    }
    let mut payload = vec![0u8; len];
    if !read_exact_or_eof(r, &mut payload)? {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "truncated frame payload",
        ));
    }
    Ok(Some(IncomingMessage { msg_type, payload }))
}

fn read_exact_or_eof<R: Read>(r: &mut R, buf: &mut [u8]) -> io::Result<bool> {
    let mut filled = 0usize;
    while filled < buf.len() {
        match r.read(&mut buf[filled..]) {
            Ok(0) => {
                if filled == 0 {
                    return Ok(false);
                }
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "partial frame at end of stream",
                ));
            }
            Ok(n) => filled += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(err) => return Err(err),
        }
    }
    Ok(true)
}

/// Encodes a terminal frame payload for `TYPE_TERMINAL_FRAME` /
/// `TYPE_TERMINAL_SNAPSHOT`.
pub fn encode_frame_payload(
    terminal_id: &str,
    cols: u16,
    rows: u16,
    seq: u64,
    herdr_seq: u64,
    ansi: &[u8],
) -> Vec<u8> {
    let id = terminal_id.as_bytes();
    let mut out = Vec::with_capacity(2 + id.len() + 20 + ansi.len());
    out.extend_from_slice(&(id.len() as u16).to_le_bytes());
    out.extend_from_slice(id);
    out.extend_from_slice(&cols.to_le_bytes());
    out.extend_from_slice(&rows.to_le_bytes());
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(&herdr_seq.to_le_bytes());
    out.extend_from_slice(ansi);
    out
}

/// Decodes a frame payload; exposed for Swift-side parity tests and Rust
/// unit tests.
pub fn decode_frame_payload(payload: &[u8]) -> io::Result<(String, u16, u16, u64, u64, Vec<u8>)> {
    if payload.len() < 22 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "short frame"));
    }
    let id_len = u16::from_le_bytes([payload[0], payload[1]]) as usize;
    if payload.len() < 2 + id_len + 20 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "short frame"));
    }
    let terminal_id = String::from_utf8(payload[2..2 + id_len].to_vec())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "non-utf8 terminal id"))?;
    let mut cursor = 2 + id_len;
    let read_u16 = |cursor: &mut usize| -> u16 {
        let v = u16::from_le_bytes([payload[*cursor], payload[*cursor + 1]]);
        *cursor += 2;
        v
    };
    let read_u64 = |cursor: &mut usize| -> u64 {
        let mut b = [0u8; 8];
        b.copy_from_slice(&payload[*cursor..*cursor + 8]);
        *cursor += 8;
        u64::from_le_bytes(b)
    };
    let cols = read_u16(&mut cursor);
    let rows = read_u16(&mut cursor);
    let seq = read_u64(&mut cursor);
    let herdr_seq = read_u64(&mut cursor);
    let ansi = payload[cursor..].to_vec();
    Ok((terminal_id, cols, rows, seq, herdr_seq, ansi))
}

/// Known BLT1 message types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MessageType {
    ControlJson,
    TerminalFrame,
    TerminalSnapshot,
    TerminalRaw,
    EventJson,
}

impl MessageType {
    pub fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            TYPE_CONTROL_JSON => Some(Self::ControlJson),
            TYPE_TERMINAL_FRAME => Some(Self::TerminalFrame),
            TYPE_TERMINAL_SNAPSHOT => Some(Self::TerminalSnapshot),
            TYPE_TERMINAL_RAW => Some(Self::TerminalRaw),
            TYPE_EVENT_JSON => Some(Self::EventJson),
            _ => None,
        }
    }

    pub fn as_byte(self) -> u8 {
        match self {
            Self::ControlJson => TYPE_CONTROL_JSON,
            Self::TerminalFrame => TYPE_TERMINAL_FRAME,
            Self::TerminalSnapshot => TYPE_TERMINAL_SNAPSHOT,
            Self::TerminalRaw => TYPE_TERMINAL_RAW,
            Self::EventJson => TYPE_EVENT_JSON,
        }
    }
}

/// Encodes one framed message into a new buffer: the same bytes
/// [`write_message`] writes, for callers that hand frames to a socket writer
/// under their own lock.
pub fn encode_message(msg_type: u8, payload: &[u8]) -> io::Result<Vec<u8>> {
    let mut out = Vec::with_capacity(HEADER_SIZE + payload.len());
    write_message(&mut out, msg_type, payload)?;
    Ok(out)
}

/// Struct view of a `TYPE_TERMINAL_FRAME` / `TYPE_TERMINAL_SNAPSHOT` payload.
/// Encoding and decoding go through [`encode_frame_payload`] and
/// [`decode_frame_payload`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalFramePayload {
    pub terminal_id: String,
    pub cols: u16,
    pub rows: u16,
    /// Per-terminal monotonic sequence assigned by the dispatcher.
    pub seq: u64,
    /// Bridge-side sequence, for debugging only.
    pub herdr_seq: u64,
    pub ansi: Vec<u8>,
}

impl TerminalFramePayload {
    pub fn decode(payload: &[u8]) -> io::Result<Self> {
        let (terminal_id, cols, rows, seq, herdr_seq, ansi) = decode_frame_payload(payload)?;
        Ok(Self {
            terminal_id,
            cols,
            rows,
            seq,
            herdr_seq,
            ansi,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        encode_frame_payload(
            &self.terminal_id,
            self.cols,
            self.rows,
            self.seq,
            self.herdr_seq,
            &self.ansi,
        )
    }
}

/// Header errors from [`FrameDecoder`]. Converts into `io::ErrorKind::InvalidData`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    BadMagic,
    UnsupportedVersion(u8),
    PayloadTooLarge { length: u32, max: u32 },
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadMagic => f.write_str("bad frame magic"),
            Self::UnsupportedVersion(version) => {
                write!(f, "unsupported frame version {version}")
            }
            Self::PayloadTooLarge { length, max } => {
                write!(f, "frame payload {length} exceeds cap {max}")
            }
        }
    }
}

impl std::error::Error for DecodeError {}

impl From<DecodeError> for io::Error {
    fn from(err: DecodeError) -> Self {
        io::Error::new(io::ErrorKind::InvalidData, err)
    }
}

/// One complete frame of a known type from [`FrameDecoder`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedMessage {
    pub message_type: MessageType,
    pub payload: Vec<u8>,
}

/// Incremental decoder for readers that must not block on a partial frame:
/// feed bytes as they arrive and get every complete frame back; the partial
/// tail stays buffered.
///
/// - Bad magic, a wrong version or a LENGTH above the cap fail, like
///   [`read_message`]. The cap applies to every TYPE so a bogus header can
///   never make the buffer grow past it. After an error the frame boundary is
///   lost; drop the decoder.
/// - Frames of an unknown TYPE are skipped whole once they have fully arrived
///   (LENGTH still marks the boundary).
/// - Consumed bytes are released on every call, so a long-lived link does not
///   hold everything it has read.
#[derive(Debug)]
pub struct FrameDecoder {
    buffer: Vec<u8>,
    max_payload_bytes: u32,
}

impl Default for FrameDecoder {
    fn default() -> Self {
        Self::new(MAX_PAYLOAD_BYTES as u32)
    }
}

impl FrameDecoder {
    pub fn new(max_payload_bytes: u32) -> Self {
        Self {
            buffer: Vec::new(),
            max_payload_bytes,
        }
    }

    /// Bytes buffered that do not form a complete frame yet.
    pub fn buffered_len(&self) -> usize {
        self.buffer.len()
    }

    pub fn feed(&mut self, data: &[u8]) -> Result<Vec<DecodedMessage>, DecodeError> {
        self.buffer.extend_from_slice(data);
        let mut messages = Vec::new();
        let mut consumed = 0usize;
        let result = loop {
            let rest = &self.buffer[consumed..];
            if rest.len() < HEADER_SIZE {
                break Ok(());
            }
            if rest[0..4] != MAGIC {
                break Err(DecodeError::BadMagic);
            }
            if rest[4] != VERSION {
                break Err(DecodeError::UnsupportedVersion(rest[4]));
            }
            let length = u32::from_le_bytes([rest[8], rest[9], rest[10], rest[11]]);
            if length > self.max_payload_bytes {
                break Err(DecodeError::PayloadTooLarge {
                    length,
                    max: self.max_payload_bytes,
                });
            }
            let total = HEADER_SIZE + length as usize;
            if rest.len() < total {
                break Ok(());
            }
            if let Some(message_type) = MessageType::from_byte(rest[5]) {
                messages.push(DecodedMessage {
                    message_type,
                    payload: rest[HEADER_SIZE..total].to_vec(),
                });
            }
            consumed += total;
        };
        self.buffer.drain(..consumed);
        if self.buffer.is_empty() {
            self.buffer = Vec::new();
        }
        result.map(|()| messages)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_roundtrip() {
        let mut buf = Vec::new();
        write_message(&mut buf, TYPE_CONTROL_JSON, b"{\"ok\":true}").unwrap();
        // One reader across both calls: the EOF check must see the advanced
        // cursor, not a fresh slice.
        let mut reader = buf.as_slice();
        let msg = read_message(&mut reader).unwrap().unwrap();
        assert_eq!(msg.msg_type, TYPE_CONTROL_JSON);
        assert_eq!(msg.payload, b"{\"ok\":true}");
        assert!(read_message(&mut reader).unwrap().is_none());
    }

    #[test]
    fn frame_payload_roundtrip() {
        let encoded = encode_frame_payload("ws_7", 80, 24, 9, 3, b"\x1b[2J");
        let (id, cols, rows, seq, herdr_seq, ansi) = decode_frame_payload(&encoded).unwrap();
        assert_eq!(id, "ws_7");
        assert_eq!((cols, rows), (80, 24));
        assert_eq!((seq, herdr_seq), (9, 3));
        assert_eq!(ansi, b"\x1b[2J");
    }

    #[test]
    fn bad_magic_is_rejected() {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"XXXX");
        buf.extend_from_slice(&[1, 1, 0, 0, 0, 0, 0, 0]);
        let err = read_message(&mut buf.as_slice()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn header_layout_is_little_endian_with_zero_flags() {
        let frame = encode_message(TYPE_EVENT_JSON, b"abc").unwrap();
        assert_eq!(
            frame,
            [b'B', b'L', b'T', b'1', 1, 5, 0, 0, 3, 0, 0, 0, b'a', b'b', b'c']
        );
        let mut written = Vec::new();
        write_message(&mut written, TYPE_EVENT_JSON, b"abc").unwrap();
        assert_eq!(frame, written);
    }

    #[test]
    fn encode_message_rejects_payload_above_cap() {
        let payload = vec![0u8; MAX_PAYLOAD_BYTES + 1];
        let err = encode_message(TYPE_CONTROL_JSON, &payload).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn message_type_bytes_round_trip() {
        for byte in 0u8..=0xff {
            if let Some(message_type) = MessageType::from_byte(byte) {
                assert_eq!(message_type.as_byte(), byte);
            }
        }
        assert_eq!(
            MessageType::from_byte(TYPE_TERMINAL_RAW),
            Some(MessageType::TerminalRaw)
        );
        assert_eq!(MessageType::from_byte(0x06), None);
    }

    #[test]
    fn frame_payload_struct_matches_tuple_codec() {
        let frame = TerminalFramePayload {
            terminal_id: "w1".into(),
            cols: 80,
            rows: 24,
            seq: 9,
            herdr_seq: 3,
            ansi: b"\x1b[2Jhi".to_vec(),
        };
        let encoded = frame.encode();
        assert_eq!(
            encoded,
            encode_frame_payload("w1", 80, 24, 9, 3, b"\x1b[2Jhi")
        );
        assert_eq!(TerminalFramePayload::decode(&encoded).unwrap(), frame);
    }

    #[test]
    fn frame_payload_rejects_short_truncated_id_and_non_utf8() {
        assert!(TerminalFramePayload::decode(&[0u8; 21]).is_err());
        // id length 5 but only 1 id byte + 20 header bytes.
        let mut truncated = vec![5, 0, b'a'];
        truncated.extend_from_slice(&[0u8; 20]);
        assert!(TerminalFramePayload::decode(&truncated).is_err());
        let mut non_utf8 = vec![1, 0, 0xff];
        non_utf8.extend_from_slice(&[0u8; 20]);
        assert!(TerminalFramePayload::decode(&non_utf8).is_err());
    }

    #[test]
    fn decoder_handles_byte_splitting() {
        let encoded = encode_message(TYPE_EVENT_JSON, b"hello").unwrap();
        let mut decoder = FrameDecoder::default();
        let mut emitted = Vec::new();
        for byte in encoded {
            emitted.extend(decoder.feed(&[byte]).unwrap());
        }
        assert_eq!(emitted.len(), 1);
        assert_eq!(emitted[0].message_type, MessageType::EventJson);
        assert_eq!(emitted[0].payload, b"hello");
        assert_eq!(decoder.buffered_len(), 0);
    }

    #[test]
    fn decoder_returns_several_frames_from_one_read() {
        let mut stream = encode_message(TYPE_CONTROL_JSON, b"{}").unwrap();
        stream.extend(encode_message(TYPE_EVENT_JSON, b"[]").unwrap());
        stream.extend_from_slice(&MAGIC);
        let mut decoder = FrameDecoder::default();
        let messages = decoder.feed(&stream).unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1].message_type, MessageType::EventJson);
        assert_eq!(decoder.buffered_len(), MAGIC.len());
    }

    #[test]
    fn decoder_does_not_keep_frames_it_has_read() {
        let frame = encode_message(TYPE_EVENT_JSON, &[0x41; 4_000]).unwrap();
        let mut decoder = FrameDecoder::default();
        let mut decoded = 0;
        for _ in 0..2_000 {
            decoded += decoder.feed(&frame[..1_500]).unwrap().len();
            decoded += decoder.feed(&frame[1_500..]).unwrap().len();
        }
        assert_eq!(decoded, 2_000);
        assert_eq!(decoder.buffered_len(), 0);
    }

    #[test]
    fn decoder_rejects_bad_magic_and_version() {
        let bytes: Vec<u8> = (0..12).collect();
        assert_eq!(
            FrameDecoder::default().feed(&bytes),
            Err(DecodeError::BadMagic)
        );
        let bytes = [0x42, 0x4c, 0x54, 0x31, 0x99, 0x01, 0, 0, 0, 0, 0, 0];
        assert_eq!(
            FrameDecoder::default().feed(&bytes),
            Err(DecodeError::UnsupportedVersion(0x99))
        );
        let err: io::Error = DecodeError::BadMagic.into();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn decoder_skips_unknown_type_without_desync() {
        let mut stream = vec![
            0x42, 0x4c, 0x54, 0x31, 0x01, 0x09, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00,
        ];
        stream.extend([0xff, 0xfe, 0xfd]);
        stream.extend(encode_message(TYPE_CONTROL_JSON, b"{}").unwrap());
        let mut decoder = FrameDecoder::default();
        // A partial unknown frame waits for the rest instead of failing.
        assert!(decoder.feed(&stream[..13]).unwrap().is_empty());
        let messages = decoder.feed(&stream[13..]).unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].message_type, MessageType::ControlJson);
    }

    #[test]
    fn decoder_caps_every_type() {
        let known = [
            0x42, 0x4c, 0x54, 0x31, 0x01, 0x01, 0x00, 0x00, 0x64, 0x00, 0x00, 0x00,
        ];
        assert_eq!(
            FrameDecoder::new(8).feed(&known),
            Err(DecodeError::PayloadTooLarge {
                length: 100,
                max: 8
            })
        );
        let unknown = [
            0x42, 0x4c, 0x54, 0x31, 0x01, 0x09, 0x00, 0x00, 0x64, 0x00, 0x00, 0x00,
        ];
        assert_eq!(
            FrameDecoder::new(8).feed(&unknown),
            Err(DecodeError::PayloadTooLarge {
                length: 100,
                max: 8
            })
        );
    }
}
