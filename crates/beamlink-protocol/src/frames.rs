//! Binary records: the video frame and file
//! chunk records carried on QUIC streams, the audio datagram, and the legacy
//! chunked video datagram with its reassembler (smoke harness only).

use std::collections::HashMap;
use std::ops::BitOr;

use uuid::Uuid;

use crate::be::Reader;
use crate::{
    AUDIO_DATAGRAM_HEADER_SIZE, AUDIO_STREAM_ID, DATAGRAM_HEADER_SIZE, ErrorCode,
    INCOMPLETE_FRAME_TIMEOUT_US, MAX_COMPLETE_FRAMES, MAX_INFLIGHT_FRAMES, PROTOCOL_VERSION,
    ProtocolError, VIDEO_STREAM_ID,
};

fn put_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_be_bytes());
}

macro_rules! flags {
    ($(#[$meta:meta])* $name:ident, mask = $mask:literal, { $( $(#[$fmeta:meta])* $flag:ident = $bit:literal, )* }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
        pub struct $name(pub u16);

        impl $name {
            $( $(#[$fmeta])* pub const $flag: $name = $name(1 << $bit); )*
            /// Every bit this protocol version defines.
            pub const KNOWN_MASK: u16 = $mask;

            pub const fn empty() -> Self {
                Self(0)
            }

            pub const fn bits(self) -> u16 {
                self.0
            }

            pub const fn contains(self, other: Self) -> bool {
                self.0 & other.0 == other.0
            }
        }

        impl BitOr for $name {
            type Output = Self;
            fn bitor(self, rhs: Self) -> Self {
                Self(self.0 | rhs.0)
            }
        }
    };
}

flags!(
    /// Flags of a video frame (stream record or legacy datagram).
    DatagramFlags, mask = 0x000f, {
        KEYFRAME = 0,
        FRAME_START = 1,
        FRAME_END = 2,
        /// The payload carries SPS/PPS.
        CONFIG = 3,
    }
);

flags!(
    /// Flags of a [`FileChunk`].
    FileChunkFlags, mask = 0x0003, {
        /// On the chunk holding the last payload byte, or a zero-payload
        /// sentinel when the size is an exact multiple of the chunk size.
        END_OF_FILE = 0,
        /// The sender aborts mid-stream; the receiver must discard.
        ERROR = 1,
    }
);

// MARK: - VideoStreamFrame

/// A whole encoded frame on the reliable video stream (the shipping path).
///
/// Layout, big-endian: payloadLength(4) version(2) sessionID(16) frameID(8)
/// timestampUs(8) flags(2) = 40 bytes, then the payload. The length covers
/// everything after itself. Encode-only, as in Swift (the phone decodes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoStreamFrame {
    pub session_id: Uuid,
    pub frame_id: u64,
    pub timestamp_us: u64,
    pub flags: DatagramFlags,
    pub payload: Vec<u8>,
}

impl VideoStreamFrame {
    pub const HEADER_SIZE: usize = 40;

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::HEADER_SIZE + self.payload.len());
        put_u32(
            &mut out,
            (Self::HEADER_SIZE - 4 + self.payload.len()) as u32,
        );
        put_u16(&mut out, PROTOCOL_VERSION);
        out.extend_from_slice(self.session_id.as_bytes());
        put_u64(&mut out, self.frame_id);
        put_u64(&mut out, self.timestamp_us);
        put_u16(&mut out, self.flags.0);
        out.extend_from_slice(&self.payload);
        out
    }
}

// MARK: - FileChunk

/// A chunk of a file transfer on a dedicated QUIC stream.
///
/// Layout, big-endian: length(4) version(2) transferId(16) offset(8)
/// totalLength(8) flags(2) = 40 bytes, then the payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChunk {
    pub transfer_id: Uuid,
    pub offset: u64,
    pub total_length: u64,
    pub flags: FileChunkFlags,
    pub payload: Vec<u8>,
}

impl FileChunk {
    pub const HEADER_SIZE: usize = 40;
    /// 256 KiB: large enough that per-chunk overhead stops dominating upload
    /// throughput, small enough to keep one chunk's memory bounded.
    pub const MAX_PAYLOAD_BYTES: usize = 262_144;

    /// # Panics
    /// When the payload exceeds [`Self::MAX_PAYLOAD_BYTES`] — a caller bug,
    /// as in Swift (`precondition`).
    pub fn encode(&self) -> Vec<u8> {
        assert!(
            self.payload.len() <= Self::MAX_PAYLOAD_BYTES,
            "file chunk payload exceeds max"
        );
        let mut out = Vec::with_capacity(Self::HEADER_SIZE + self.payload.len());
        put_u32(
            &mut out,
            (Self::HEADER_SIZE - 4 + self.payload.len()) as u32,
        );
        put_u16(&mut out, PROTOCOL_VERSION);
        out.extend_from_slice(self.transfer_id.as_bytes());
        put_u64(&mut out, self.offset);
        put_u64(&mut out, self.total_length);
        put_u16(&mut out, self.flags.0);
        out.extend_from_slice(&self.payload);
        out
    }

    pub fn decode(data: &[u8]) -> Result<Self, ProtocolError> {
        if data.len() < Self::HEADER_SIZE {
            return Err(ProtocolError::MessageTooShort);
        }
        let mut reader = Reader::new(data);
        let payload_length = reader.u32()?;
        let version = reader.u16()?;
        if version != PROTOCOL_VERSION {
            return Err(ProtocolError::ProtocolVersionMismatch(version));
        }
        let transfer_id = reader.uuid()?;
        let offset = reader.u64()?;
        let total_length = reader.u64()?;
        let flags = reader.u16()?;
        if flags & !FileChunkFlags::KNOWN_MASK != 0 {
            return Err(ProtocolError::UnsupportedFlags(flags));
        }
        let payload_byte_count = data.len() - Self::HEADER_SIZE;
        if payload_length as usize != Self::HEADER_SIZE - 4 + payload_byte_count {
            return Err(ProtocolError::ControlPayloadLengthMismatch {
                expected: payload_length,
                actual: payload_byte_count,
            });
        }
        Ok(Self {
            transfer_id,
            offset,
            total_length,
            flags: FileChunkFlags(flags),
            payload: data[Self::HEADER_SIZE..].to_vec(),
        })
    }
}

// MARK: - legacy video datagram

/// 44-byte header of the legacy chunked video datagram:
/// version(2) sessionID(16) streamID(2) frameID(8) chunkIndex(2)
/// chunkCount(2) timestampUs(8) flags(2) payloadLength(2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DatagramHeader {
    pub protocol_version: u16,
    pub session_id: Uuid,
    pub stream_id: u16,
    pub frame_id: u64,
    pub chunk_index: u16,
    pub chunk_count: u16,
    pub timestamp_us: u64,
    pub flags: DatagramFlags,
    pub payload_length: u16,
}

impl DatagramHeader {
    /// A validated header at the current protocol version.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        session_id: Uuid,
        stream_id: u16,
        frame_id: u64,
        chunk_index: u16,
        chunk_count: u16,
        timestamp_us: u64,
        flags: DatagramFlags,
        payload_length: u16,
    ) -> Result<Self, ProtocolError> {
        let header = Self {
            protocol_version: PROTOCOL_VERSION,
            session_id,
            stream_id,
            frame_id,
            chunk_index,
            chunk_count,
            timestamp_us,
            flags,
            payload_length,
        };
        header.validate(payload_length as usize)?;
        Ok(header)
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(DATAGRAM_HEADER_SIZE);
        put_u16(&mut out, self.protocol_version);
        out.extend_from_slice(self.session_id.as_bytes());
        put_u16(&mut out, self.stream_id);
        put_u64(&mut out, self.frame_id);
        put_u16(&mut out, self.chunk_index);
        put_u16(&mut out, self.chunk_count);
        put_u64(&mut out, self.timestamp_us);
        put_u16(&mut out, self.flags.0);
        put_u16(&mut out, self.payload_length);
        out
    }

    /// Decodes the first 44 bytes; `payload_byte_count` defaults to the
    /// header's own `payload_length`.
    pub fn decode(data: &[u8], payload_byte_count: Option<usize>) -> Result<Self, ProtocolError> {
        if data.len() < DATAGRAM_HEADER_SIZE {
            return Err(ProtocolError::MessageTooShort);
        }
        let mut reader = Reader::new(data);
        let header = Self {
            protocol_version: reader.u16()?,
            session_id: reader.uuid()?,
            stream_id: reader.u16()?,
            frame_id: reader.u64()?,
            chunk_index: reader.u16()?,
            chunk_count: reader.u16()?,
            timestamp_us: reader.u64()?,
            flags: DatagramFlags(reader.u16()?),
            payload_length: reader.u16()?,
        };
        header.validate(payload_byte_count.unwrap_or(header.payload_length as usize))?;
        Ok(header)
    }

    fn validate(&self, payload_byte_count: usize) -> Result<(), ProtocolError> {
        if self.protocol_version != PROTOCOL_VERSION {
            return Err(ProtocolError::ProtocolVersionMismatch(
                self.protocol_version,
            ));
        }
        if self.chunk_count == 0 {
            return Err(ProtocolError::ChunkCountZero);
        }
        if self.chunk_index >= self.chunk_count {
            return Err(ProtocolError::ChunkIndexOutOfRange {
                index: self.chunk_index,
                count: self.chunk_count,
            });
        }
        if self.flags.0 & !DatagramFlags::KNOWN_MASK != 0 {
            return Err(ProtocolError::UnsupportedFlags(self.flags.0));
        }
        if self.payload_length as usize != payload_byte_count {
            return Err(ProtocolError::PayloadLengthMismatch {
                expected: self.payload_length,
                actual: payload_byte_count,
            });
        }
        Ok(())
    }
}

/// A legacy chunked video datagram: [`DatagramHeader`] + payload. Still
/// used by the loopback smoke harness; real video rides [`VideoStreamFrame`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoDatagram {
    pub header: DatagramHeader,
    pub payload: Vec<u8>,
}

impl VideoDatagram {
    pub fn from_parts(header: DatagramHeader, payload: Vec<u8>) -> Result<Self, ProtocolError> {
        if payload.len() > u16::MAX as usize {
            return Err(ProtocolError::PayloadLengthMismatch {
                expected: u16::MAX,
                actual: payload.len(),
            });
        }
        if header.payload_length as usize != payload.len() {
            return Err(ProtocolError::PayloadLengthMismatch {
                expected: header.payload_length,
                actual: payload.len(),
            });
        }
        Ok(Self { header, payload })
    }

    /// A validated single chunk on the video stream id.
    pub fn new(
        session_id: Uuid,
        frame_id: u64,
        chunk_index: u16,
        chunk_count: u16,
        timestamp_us: u64,
        flags: DatagramFlags,
        payload: Vec<u8>,
    ) -> Result<Self, ProtocolError> {
        if payload.len() > u16::MAX as usize {
            return Err(ProtocolError::PayloadLengthMismatch {
                expected: u16::MAX,
                actual: payload.len(),
            });
        }
        let header = DatagramHeader::new(
            session_id,
            VIDEO_STREAM_ID,
            frame_id,
            chunk_index,
            chunk_count,
            timestamp_us,
            flags,
            payload.len() as u16,
        )?;
        Self::from_parts(header, payload)
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = self.header.encode();
        out.extend_from_slice(&self.payload);
        out
    }

    pub fn decode(data: &[u8]) -> Result<Self, ProtocolError> {
        if data.len() < DATAGRAM_HEADER_SIZE {
            return Err(ProtocolError::MessageTooShort);
        }
        let payload = &data[DATAGRAM_HEADER_SIZE..];
        let header = DatagramHeader::decode(data, Some(payload.len()))?;
        Self::from_parts(header, payload.to_vec())
    }
}

// MARK: - audio datagram

/// 20-byte audio datagram header: version(2) streamID(2)=2 packetID(8)
/// timestampUs(8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioDatagramHeader {
    pub protocol_version: u16,
    pub stream_id: u16,
    pub packet_id: u64,
    pub timestamp_us: u64,
}

impl AudioDatagramHeader {
    pub fn new(packet_id: u64, timestamp_us: u64) -> Self {
        Self {
            protocol_version: PROTOCOL_VERSION,
            stream_id: AUDIO_STREAM_ID,
            packet_id,
            timestamp_us,
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(AUDIO_DATAGRAM_HEADER_SIZE);
        put_u16(&mut out, self.protocol_version);
        put_u16(&mut out, self.stream_id);
        put_u64(&mut out, self.packet_id);
        put_u64(&mut out, self.timestamp_us);
        out
    }

    pub fn decode(data: &[u8]) -> Result<Self, ProtocolError> {
        if data.len() < AUDIO_DATAGRAM_HEADER_SIZE {
            return Err(ProtocolError::MessageTooShort);
        }
        let mut reader = Reader::new(data);
        let header = Self {
            protocol_version: reader.u16()?,
            stream_id: reader.u16()?,
            packet_id: reader.u64()?,
            timestamp_us: reader.u64()?,
        };
        if header.protocol_version != PROTOCOL_VERSION {
            return Err(ProtocolError::ProtocolVersionMismatch(
                header.protocol_version,
            ));
        }
        if header.stream_id != AUDIO_STREAM_ID {
            return Err(ProtocolError::InvalidControlMessage);
        }
        Ok(header)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDatagram {
    pub header: AudioDatagramHeader,
    pub payload: Vec<u8>,
}

impl AudioDatagram {
    pub fn new(packet_id: u64, timestamp_us: u64, payload: Vec<u8>) -> Self {
        Self {
            header: AudioDatagramHeader::new(packet_id, timestamp_us),
            payload,
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = self.header.encode();
        out.extend_from_slice(&self.payload);
        out
    }

    pub fn decode(data: &[u8]) -> Result<Self, ProtocolError> {
        let header = AudioDatagramHeader::decode(data)?;
        Ok(Self {
            header,
            payload: data[AUDIO_DATAGRAM_HEADER_SIZE..].to_vec(),
        })
    }
}

// MARK: - legacy reassembler

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssembledFrame {
    pub session_id: Uuid,
    pub stream_id: u16,
    pub frame_id: u64,
    pub timestamp_us: u64,
    pub flags: DatagramFlags,
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DroppedFrame {
    pub frame_id: u64,
    pub code: ErrorCode,
}

struct PendingFrame {
    first_arrival_us: u64,
    chunk_count: u16,
    session_id: Uuid,
    stream_id: u16,
    timestamp_us: u64,
    flags: DatagramFlags,
    chunks: HashMap<u16, Vec<u8>>,
}

/// Rebuilds frames from legacy datagram chunks: 100 ms timeout, at most 8
/// frames in flight (oldest evicted), the last 3 complete frames kept.
#[derive(Default)]
pub struct FrameReassembler {
    pending: HashMap<u64, PendingFrame>,
    pending_order: Vec<u64>,
    complete: Vec<AssembledFrame>,
    dropped_incomplete_count: u64,
}

impl FrameReassembler {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn dropped_incomplete_count(&self) -> u64 {
        self.dropped_incomplete_count
    }

    /// The most recent complete frames, oldest first.
    pub fn complete_frames(&self) -> &[AssembledFrame] {
        &self.complete
    }

    pub fn inflight_frame_count(&self) -> usize {
        self.pending.len()
    }

    pub fn accept_bytes(
        &mut self,
        data: &[u8],
        arrival_us: u64,
    ) -> Result<Vec<AssembledFrame>, ProtocolError> {
        let datagram = VideoDatagram::decode(data)?;
        Ok(self.accept(&datagram, arrival_us))
    }

    pub fn accept(&mut self, datagram: &VideoDatagram, arrival_us: u64) -> Vec<AssembledFrame> {
        let header = &datagram.header;
        let frame_id = header.frame_id;
        let frame = self.pending.entry(frame_id).or_insert_with(|| {
            self.pending_order.push(frame_id);
            PendingFrame {
                first_arrival_us: arrival_us,
                chunk_count: header.chunk_count,
                session_id: header.session_id,
                stream_id: header.stream_id,
                timestamp_us: header.timestamp_us,
                flags: header.flags,
                chunks: HashMap::new(),
            }
        });
        frame.flags = frame.flags | header.flags;
        frame
            .chunks
            .entry(header.chunk_index)
            .or_insert_with(|| datagram.payload.clone());

        self.evict_oldest_inflight_if_needed();

        let complete = self
            .pending
            .get(&frame_id)
            .is_some_and(|frame| frame.chunks.len() == frame.chunk_count as usize);
        if !complete {
            return Vec::new();
        }
        let frame = self.pending.remove(&frame_id).expect("checked above");
        self.pending_order.retain(|id| *id != frame_id);
        let mut payload = Vec::new();
        for index in 0..frame.chunk_count {
            if let Some(chunk) = frame.chunks.get(&index) {
                payload.extend_from_slice(chunk);
            }
        }
        let assembled = AssembledFrame {
            session_id: frame.session_id,
            stream_id: frame.stream_id,
            frame_id,
            timestamp_us: frame.timestamp_us,
            flags: frame.flags,
            payload,
        };
        self.complete.push(assembled.clone());
        while self.complete.len() > MAX_COMPLETE_FRAMES {
            self.complete.remove(0);
        }
        vec![assembled]
    }

    /// Drops every pending frame whose first chunk is at least 100 ms old.
    pub fn drop_expired(&mut self, now_us: u64) -> Vec<DroppedFrame> {
        let expired: Vec<u64> = self
            .pending_order
            .iter()
            .copied()
            .filter(|id| {
                self.pending.get(id).is_some_and(|frame| {
                    now_us >= frame.first_arrival_us
                        && now_us - frame.first_arrival_us >= INCOMPLETE_FRAME_TIMEOUT_US
                })
            })
            .collect();
        expired
            .into_iter()
            .filter_map(|id| self.drop_incomplete(id))
            .collect()
    }

    fn evict_oldest_inflight_if_needed(&mut self) {
        while self.pending.len() > MAX_INFLIGHT_FRAMES {
            let Some(&oldest) = self.pending_order.first() else {
                break;
            };
            self.drop_incomplete(oldest);
        }
    }

    fn drop_incomplete(&mut self, frame_id: u64) -> Option<DroppedFrame> {
        self.pending.remove(&frame_id)?;
        self.pending_order.retain(|id| *id != frame_id);
        self.dropped_incomplete_count += 1;
        Some(DroppedFrame {
            frame_id,
            code: ErrorCode::IncompleteFrameDropped,
        })
    }
}
