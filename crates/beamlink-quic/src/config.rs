//! 전송 설정·상태 (Swift `TransportProtocol.swift`, `BeamLinkTransport.swift`).

use std::net::Ipv4Addr;

use beamlink_protocol::{ControlMessage, VideoDatagram};

use crate::TransportError;

/// 폰이 접속하는 기본 포트.
pub const DEFAULT_LISTEN_PORT: u16 = 8484;
/// pin 한 libmsquic 버전.
pub const MSQUIC_PINNED_VERSION: &str = "2.6.4";
/// ALPN 은 이것 하나.
pub const ALPN: &[u8] = b"beamlink";
/// 레거시 datagram 의 영상 stream id (`BeamLinkProtocol.videoStreamID`).
pub const VIDEO_STREAM_ID: u16 = beamlink_protocol::VIDEO_STREAM_ID;

/// Swift `TransportState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportState {
    Idle,
    Listening { port: u16 },
    Stopped,
}

/// Swift `TransportEvent`. 서버 계층은 아직 이 이벤트를 내지 않는다(Swift 와
/// 같음) — 세션 계층(W4)이 쓸 수 있게 표면만 옮긴다.
#[derive(Debug, Clone, PartialEq)]
pub enum TransportEvent {
    Started {
        port: u16,
    },
    Stopped,
    /// `ControlMessage` 는 필드가 많아(수백 B) 다른 변형과 크기를 맞추려 Box 로 둔다.
    ControlReceived(Box<ControlMessage>),
    DatagramReceived(VideoDatagram),
    Error(String),
}

/// Swift `TransportConfiguration`: 포트 1...65535 검증.
///
/// `listen_address` 는 Swift 에 없는 항목이다. 기본값 `0.0.0.0`(INADDR_ANY,
/// 그대로)이고, 테스트만 `127.0.0.1` 로 좁혀 연다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransportConfiguration {
    listen_port: u16,
    enable_datagram: bool,
    listen_address: Ipv4Addr,
}

impl TransportConfiguration {
    pub fn new(listen_port: i64, enable_datagram: bool) -> Result<Self, TransportError> {
        if !(1..=65_535).contains(&listen_port) {
            return Err(TransportError::InvalidPort(listen_port));
        }
        Ok(Self {
            listen_port: listen_port as u16,
            enable_datagram,
            listen_address: Ipv4Addr::UNSPECIFIED,
        })
    }

    /// `127.0.0.1` 의 OS 가 고르는 포트(0). 루프백 테스트 전용 — 실제 포트는
    /// 시작 뒤 [`crate::MsQuicServer::bound_port`] 로 읽는다.
    pub fn loopback_ephemeral() -> Self {
        Self {
            listen_port: 0,
            enable_datagram: true,
            listen_address: Ipv4Addr::LOCALHOST,
        }
    }

    /// 리슨 IPv4 주소를 바꾼다(IPv6 리슨은 범위 밖).
    pub fn with_listen_address(mut self, address: Ipv4Addr) -> Self {
        self.listen_address = address;
        self
    }

    pub fn listen_port(&self) -> u16 {
        self.listen_port
    }

    pub fn enable_datagram(&self) -> bool {
        self.enable_datagram
    }

    pub fn listen_address(&self) -> Ipv4Addr {
        self.listen_address
    }
}

impl Default for TransportConfiguration {
    fn default() -> Self {
        Self {
            listen_port: DEFAULT_LISTEN_PORT,
            enable_datagram: true,
            listen_address: Ipv4Addr::UNSPECIFIED,
        }
    }
}
