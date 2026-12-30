use thiserror::Error;

/// Mirrors Swift `ProtocolError`; the last five cases stand in for the
/// `DecodingError`/`EncodingError` that Swift's JSON coders throw.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ProtocolError {
    #[error("message too short")]
    MessageTooShort,
    #[error("protocol version mismatch: {0}")]
    ProtocolVersionMismatch(u16),
    #[error("chunk count is zero")]
    ChunkCountZero,
    #[error("chunk index {index} out of range for {count} chunks")]
    ChunkIndexOutOfRange { index: u16, count: u16 },
    #[error("payload length mismatch: expected {expected}, actual {actual}")]
    PayloadLengthMismatch { expected: u16, actual: usize },
    #[error("unsupported flags: {0:#06x}")]
    UnsupportedFlags(u16),
    #[error("invalid control message")]
    InvalidControlMessage,
    #[error("control payload length mismatch: expected {expected}, actual {actual}")]
    ControlPayloadLengthMismatch { expected: u32, actual: usize },
    /// The control payload is not well-formed JSON.
    #[error("malformed JSON at byte {offset}: {reason}")]
    Json { offset: usize, reason: &'static str },
    /// A required key is absent or null.
    #[error("missing field `{0}`")]
    MissingField(&'static str),
    /// A key holds the wrong JSON type or a number out of range.
    #[error("invalid value for `{0}`")]
    InvalidField(&'static str),
    /// `type` names no known control message.
    #[error("unknown control message type `{0}`")]
    UnknownMessageType(String),
    /// NaN or infinity: Swift's JSONEncoder refuses them too.
    #[error("non-finite number for `{0}`")]
    NonFiniteNumber(&'static str),
}
