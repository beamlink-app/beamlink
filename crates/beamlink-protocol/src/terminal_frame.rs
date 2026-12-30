//! A frame on the dedicated terminal stream (v3, channel tag
//! 0x03). Ordered delivery is what a terminal needs, so a reliable stream
//! carries it and the runtime's own frame-drop + resync bounds the
//! head-of-line risk.
//!
//! Layout (big-endian), like FileChunk so both framers read alike:
//!   recordLength(4)   bytes after this field to the end of this record
//!   protocolVersion(2)
//!   kind(1)           0x01 delta, 0x02 full snapshot, 0x03 history chunk,
//!                     0x04 raw runtime stream (remote workspace links only)
//!   terminalIdLen(1)  1...255
//!   terminalId(idLen) utf-8
//!   seq(8)            monotonic per terminal (resync detection)
//!   cols(2) rows(2)   grid size when the frame was rendered
//!   payloadLength(4)
//!   payload           raw ANSI bytes

use crate::be::Reader;
use crate::{PROTOCOL_VERSION, ProtocolError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum TerminalFrameKind {
    Delta = 0x01,
    Snapshot = 0x02,
    HistoryChunk = 0x03,
    /// The runtime's raw stream record (gui.sock 0x04 payload byte for byte:
    /// kind, u16 LE id length, id, u16 LE cols, u16 LE rows, bytes). Sent only
    /// to a connection that turned on remote workspace mode — phones never
    /// ask for it, so their bytes are unchanged. `cols`/`rows` are 0.
    Raw = 0x04,
}

impl TerminalFrameKind {
    /*
     * 변경 전 정책 - kind 0x04 이상은 알 수 없는 레코드로 디코드에 실패했다.
     * 변경 후 정책 - 0x04(`Raw`)를 받아들인다. 0x05 이상은 그대로 실패.
     * 변경 이유 - 원격 워크스페이스 모드(docs/remote-machines 3단계 B): 런타임 원시 스트림을 그대로 싣는다.
     * 영향 범위 - 워크스페이스 모드를 켠 원격 Mac 연결만 이 레코드를 받는다. 폰 경로의 0x01~0x03 바이트는 그대로.
     */
    pub fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            0x01 => Some(Self::Delta),
            0x02 => Some(Self::Snapshot),
            0x03 => Some(Self::HistoryChunk),
            0x04 => Some(Self::Raw),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalStreamFrame {
    terminal_id: String,
    pub kind: TerminalFrameKind,
    pub seq: u64,
    pub cols: u16,
    pub rows: u16,
    pub payload: Vec<u8>,
}

impl TerminalStreamFrame {
    /// Header bytes after recordLength, before payload:
    /// version(2) kind(1) idLen(1) seq(8) cols(2) rows(2) payloadLength(4).
    pub const FIXED_HEADER_SIZE: usize = 2 + 1 + 1 + 8 + 2 + 2 + 4;
    /// Largest ANSI payload allowed on the wire.
    pub const MAX_PAYLOAD_BYTES: usize = 4_000_000;

    /// Validates the id (1...255 UTF-8 bytes) and payload size.
    pub fn new(
        terminal_id: impl Into<String>,
        kind: TerminalFrameKind,
        seq: u64,
        cols: u16,
        rows: u16,
        payload: Vec<u8>,
    ) -> Result<Self, ProtocolError> {
        let terminal_id = terminal_id.into();
        if terminal_id.is_empty() || terminal_id.len() > u8::MAX as usize {
            return Err(ProtocolError::InvalidControlMessage);
        }
        if payload.len() > Self::MAX_PAYLOAD_BYTES {
            return Err(ProtocolError::PayloadLengthMismatch {
                expected: u16::MAX,
                actual: payload.len(),
            });
        }
        Ok(Self {
            terminal_id,
            kind,
            seq,
            cols,
            rows,
            payload,
        })
    }

    pub fn terminal_id(&self) -> &str {
        &self.terminal_id
    }

    pub fn encode(&self) -> Vec<u8> {
        let id = self.terminal_id.as_bytes();
        let body_length = Self::FIXED_HEADER_SIZE + id.len() + self.payload.len();
        let mut out = Vec::with_capacity(4 + body_length);
        out.extend_from_slice(&(body_length as u32).to_be_bytes());
        out.extend_from_slice(&PROTOCOL_VERSION.to_be_bytes());
        out.push(self.kind as u8);
        out.push(id.len() as u8);
        out.extend_from_slice(id);
        out.extend_from_slice(&self.seq.to_be_bytes());
        out.extend_from_slice(&self.cols.to_be_bytes());
        out.extend_from_slice(&self.rows.to_be_bytes());
        out.extend_from_slice(&(self.payload.len() as u32).to_be_bytes());
        out.extend_from_slice(&self.payload);
        out
    }

    pub fn decode(data: &[u8]) -> Result<Self, ProtocolError> {
        if data.len() < 4 + Self::FIXED_HEADER_SIZE {
            return Err(ProtocolError::MessageTooShort);
        }
        let mut reader = Reader::new(data);
        let record_length = reader.u32()?;
        if (record_length as usize) < Self::FIXED_HEADER_SIZE
            || record_length as usize + 4 != data.len()
        {
            return Err(ProtocolError::ControlPayloadLengthMismatch {
                expected: record_length,
                actual: data.len() - 4,
            });
        }
        let version = reader.u16()?;
        if version != PROTOCOL_VERSION {
            return Err(ProtocolError::ProtocolVersionMismatch(version));
        }
        let kind = TerminalFrameKind::from_byte(reader.u8()?)
            .ok_or(ProtocolError::InvalidControlMessage)?;
        let id_length = reader.u8()? as usize;
        if id_length == 0 {
            return Err(ProtocolError::InvalidControlMessage);
        }
        let terminal_id = std::str::from_utf8(reader.bytes(id_length)?)
            .map_err(|_| ProtocolError::InvalidControlMessage)?
            .to_string();
        let seq = reader.u64()?;
        let cols = reader.u16()?;
        let rows = reader.u16()?;
        let payload_length = reader.u32()?;
        let remaining = data.len() - reader.offset;
        if payload_length as usize != remaining || payload_length as usize > Self::MAX_PAYLOAD_BYTES
        {
            return Err(ProtocolError::ControlPayloadLengthMismatch {
                expected: payload_length,
                actual: remaining,
            });
        }
        Self::new(
            terminal_id,
            kind,
            seq,
            cols,
            rows,
            data[reader.offset..].to_vec(),
        )
    }

    /// Bytes needed before the payload for a terminal id of `id_length`
    /// bytes (includes the leading recordLength). For the stream framer.
    pub fn required_prefix_bytes(id_length: usize) -> usize {
        4 + Self::FIXED_HEADER_SIZE + id_length
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The raw record (remote workspace links) has the same layout with kind
    /// 0x04; the phone kinds keep their bytes and unknown kinds still fail.
    #[test]
    fn raw_kind_round_trips_and_phone_kinds_keep_their_bytes() {
        let payload = vec![1, 3, 0, b'w', b'_', b'1', 80, 0, 24, 0, b'x'];
        let frame =
            TerminalStreamFrame::new("w_1", TerminalFrameKind::Raw, 7, 0, 0, payload.clone())
                .unwrap();
        let encoded = frame.encode();
        assert_eq!(encoded[6], 0x04);
        let decoded = TerminalStreamFrame::decode(&encoded).unwrap();
        assert_eq!(decoded.kind, TerminalFrameKind::Raw);
        assert_eq!(decoded.payload, payload);
        for (kind, byte) in [
            (TerminalFrameKind::Delta, 0x01),
            (TerminalFrameKind::Snapshot, 0x02),
            (TerminalFrameKind::HistoryChunk, 0x03),
        ] {
            assert_eq!(kind as u8, byte);
            assert_eq!(TerminalFrameKind::from_byte(byte), Some(kind));
        }
        let mut unknown = encoded;
        unknown[6] = 0x05;
        assert!(TerminalStreamFrame::decode(&unknown).is_err());
    }
}
