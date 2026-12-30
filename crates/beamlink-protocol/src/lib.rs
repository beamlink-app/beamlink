//! BeamLink wire protocol v3 — the Rust port of `Sources/BeamLinkProtocol`
//! (shared by the host, the app and the tests).
//!
//! The phone (AndroidApp) and the wire are frozen byte for byte, so every
//! encoder here reproduces the Swift codec exactly: `tests/golden.rs` replays
//! the bytes the Swift code produced (`tools/parity/wire-golden`).
//!
//! - Control messages: 4-byte big-endian length + UTF-8 JSON, keys sorted,
//!   absent fields omitted ([`ControlCodec`], [`ControlMessage`]).
//! - Binary records on QUIC streams: [`VideoStreamFrame`], [`FileChunk`],
//!   [`TerminalStreamFrame`]; QUIC datagrams: [`AudioDatagram`] and the
//!   legacy [`VideoDatagram`] with its [`FrameReassembler`].
//! - [`NewlineDelimitedBuffer`]: line splitting for the Host stdout IPC.

mod control;
mod error;
mod frames;
mod json;
mod line_buffer;
mod terminal_frame;

pub use control::{
    ControlCodec, ControlMessage, ControlMessageType, ErrorCode, FileEntry, FileOperation,
    InputEventType, MonitorInfo,
};
pub use error::ProtocolError;
pub use frames::{
    AssembledFrame, AudioDatagram, AudioDatagramHeader, DatagramFlags, DatagramHeader,
    DroppedFrame, FileChunk, FileChunkFlags, FrameReassembler, VideoDatagram, VideoStreamFrame,
};
/// Read-only access to the codec's JSON reader (the host session reads the
/// trust file with it).
pub use json::{Json, parse as parse_json};
pub use line_buffer::NewlineDelimitedBuffer;
pub use terminal_frame::{TerminalFrameKind, TerminalStreamFrame};
pub use uuid::Uuid;

/// v3: Terminal Workspace (TERMINAL_* control messages + the 0x03
/// terminal-frame stream). Both peers must be v3; strict-equality checks
/// reject mixed-version sessions by design. Never bumped by the port.
pub const PROTOCOL_VERSION: u16 = 3;
pub const VIDEO_STREAM_ID: u16 = 1;
pub const AUDIO_STREAM_ID: u16 = 2;
pub const DATAGRAM_HEADER_SIZE: usize = 44;
pub const AUDIO_DATAGRAM_HEADER_SIZE: usize = 20;
pub const INCOMPLETE_FRAME_TIMEOUT_US: u64 = 100_000;
pub const MAX_COMPLETE_FRAMES: usize = 3;
pub const MAX_INFLIGHT_FRAMES: usize = 8;
/// First byte written on a file-transfer stream. The receiver peeks it to
/// classify the stream away from the control stream, whose first byte is
/// always the high byte of a 4-byte big-endian length (0x00 under the
/// 1 MiB control cap), so the two never collide.
pub const FILE_CHANNEL_TAG: u8 = 0x02;
/// First byte written on the terminal-frame stream (host→client ANSI
/// frames). Same collision rule as the file tag.
pub const TERMINAL_CHANNEL_TAG: u8 = 0x03;

pub(crate) mod be {
    //! Big-endian helpers shared by the binary records.
    use crate::ProtocolError;
    use uuid::Uuid;

    pub(crate) struct Reader<'a> {
        data: &'a [u8],
        pub(crate) offset: usize,
    }

    impl<'a> Reader<'a> {
        pub(crate) fn new(data: &'a [u8]) -> Self {
            Self { data, offset: 0 }
        }

        pub(crate) fn bytes(&mut self, count: usize) -> Result<&'a [u8], ProtocolError> {
            let end = self
                .offset
                .checked_add(count)
                .ok_or(ProtocolError::MessageTooShort)?;
            let slice = self
                .data
                .get(self.offset..end)
                .ok_or(ProtocolError::MessageTooShort)?;
            self.offset = end;
            Ok(slice)
        }

        pub(crate) fn u8(&mut self) -> Result<u8, ProtocolError> {
            Ok(self.bytes(1)?[0])
        }

        pub(crate) fn u16(&mut self) -> Result<u16, ProtocolError> {
            let b = self.bytes(2)?;
            Ok(u16::from_be_bytes([b[0], b[1]]))
        }

        pub(crate) fn u32(&mut self) -> Result<u32, ProtocolError> {
            let b = self.bytes(4)?;
            Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
        }

        pub(crate) fn u64(&mut self) -> Result<u64, ProtocolError> {
            let mut raw = [0u8; 8];
            raw.copy_from_slice(self.bytes(8)?);
            Ok(u64::from_be_bytes(raw))
        }

        pub(crate) fn uuid(&mut self) -> Result<Uuid, ProtocolError> {
            let mut raw = [0u8; 16];
            raw.copy_from_slice(self.bytes(16)?);
            Ok(Uuid::from_bytes(raw))
        }
    }
}
