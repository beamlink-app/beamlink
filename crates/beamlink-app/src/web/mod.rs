//! 웹 접근(Swift `BeamLinkWeb`). 폰 QUIC 경로와 무관한 별도 http 서버다.
//!
//! 접속 정책·HTTP·WebSocket 코덱·승인/브라우저 저장소(순수 로직), 서버 I/O, 인증된 소켓마다
//! gui.sock 으로 잇는 터미널 브리지. 앱 쪽은 `crate::web_access`.

pub mod bridge;
pub mod http;
pub mod pairing;
pub mod policy;
pub mod rtc;
pub mod screen;
pub mod server;
pub mod websocket;

#[cfg(test)]
mod parity_tests;
