use beamlink_protocol::ProtocolError;
use thiserror::Error;

/// Swift `TransportError`. 문구는 Swift `errorDescription` 과 같다.
///
/// Swift 는 수신 경로의 `ProtocolError` 를 그대로 `Error` 로 던졌다. Rust 에서는
/// [`TransportError::Protocol`] 로 감싸 한 타입으로 전파한다.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TransportError {
    #[error("Invalid transport port: {0}")]
    InvalidPort(i64),
    #[error("Transport is not listening")]
    NotListening,
    #[error("msquic unavailable: {0}")]
    MsquicUnavailable(String),
    #[error("QUIC datagrams are disabled")]
    DatagramDisabled,
    /// control·file 수신 프레임의 디코드 실패.
    #[error(transparent)]
    Protocol(#[from] ProtocolError),
}

pub(crate) fn unavailable(message: impl Into<String>) -> TransportError {
    TransportError::MsquicUnavailable(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Swift testTransportErrorsHaveActionableDescriptions: 사용자에게 보이는 문구.
    #[test]
    fn transport_errors_read_like_swift() {
        assert_eq!(
            TransportError::NotListening.to_string(),
            "Transport is not listening"
        );
        assert_eq!(
            TransportError::DatagramDisabled.to_string(),
            "QUIC datagrams are disabled"
        );
        assert_eq!(
            TransportError::InvalidPort(70000).to_string(),
            "Invalid transport port: 70000"
        );
        assert!(
            unavailable("libmsquic.dylib not found")
                .to_string()
                .starts_with("msquic unavailable: ")
        );
    }
}
