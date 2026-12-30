//! BeamLink Host QUIC 서버 — Swift `Sources/BeamLinkTransport/MsQuicServer.swift`
//! 의 Rust 포팅.
//!
//! QUIC 스택은 pinned **libmsquic 2.6.4** dylib 이다(2026-12-01 에
//! 2.5.7 에서 보안 수정 때문에 올림). crates.io 바인딩 없이 `dlopen`/`dlsym` 과
//! 헤더를 보고 직접 쓴 `#[repr(C)]` 선언([`ffi`])으로 붙는다 — settings·BBR·
//! 스트림 우선순위·이벤트 번호는 Swift Host(2.5.7)와 같은 msquic 의 것이고 와이어
//! 형식도 같다.
//!
//! 구성:
//! - [`MsQuicServer`]: 리스너·연결 여러 개 수락(주소 필터·상한)·스트림 분류·연결별 송신.
//!   [`BeamLinkTransport`] trait 으로 [`FakeTransport`] 와 바꿔 끼운다.
//! - 와이어 형식은 `beamlink-protocol` 을 그대로 쓴다(control framer, 버전
//!   불일치 ERROR 인코더, 파일·영상·터미널 프레임).
//! - [`credential`]: 호스트 인증서 DER·키 표현 → PEM 임시 파일.
//! - [`ffi`]·[`api`]·[`loader`]: 수제 FFI 표면. 루프백 테스트 클라이언트도
//!   이것을 쓴다.
//!
//! FFI crate 라 루트 lint(`unsafe_code = "deny"`)를 이 crate 에서만 푼다.
//! 모든 unsafe 블록에는 `// SAFETY:` 근거를 단다.
#![allow(unsafe_code)]

pub mod api;
/// 원격 머신 클라이언트(출하 빌드 포함, 서버 인증서 지문 고정).
pub mod client;
mod config;
pub mod credential;
mod diag;
mod error;
mod fake;
pub mod ffi;
pub mod loader;
/*
 * 변경 전 정책 - 루프백 클라이언트(서버 인증서를 검증하지 않는 폰 역할 클라이언트)가 모든
 *   빌드에 들어갔다.
 * 변경 후 정책 - 디버그 빌드(`debug_assertions`)에서만 컴파일한다. 시험·`--real-quic-smoke`
 *   (디버그 전용 플래그)는 그대로 쓴다.
 * 변경 이유 - 배포 바이너리에 검증 없는 클라이언트를
 *   싣지 않는다.
 * 영향 범위 - release 프로필 빌드. `cargo test --release` 처럼 release 로 시험을 돌리면
 *   루프백 시험은 컴파일되지 않는다(시험은 기본 dev·test 프로필로 돌린다).
 */
#[cfg(debug_assertions)]
pub mod loopback;
mod peer;
mod send;
mod server;
mod session;
mod settings;

pub use config::{
    ALPN, DEFAULT_LISTEN_PORT, MSQUIC_PINNED_VERSION, TransportConfiguration, TransportEvent,
    TransportState, VIDEO_STREAM_ID,
};
pub use credential::HostCertificate;
pub use diag::DiagnosticSink;
pub use error::TransportError;
pub use fake::FakeTransport;
pub use peer::is_allowed_peer_address;
pub use server::{
    BeamLinkTransport, ConnectionAcceptedHandler, ConnectionShutdownHandler, MsQuicServer,
    ServerOptions,
};
pub use session::{ConnectionId, MAX_AUTHENTICATED_CONNECTIONS, MAX_UNAUTHENTICATED_CONNECTIONS};

/// Swift `BeamLinkTransportModule.name`.
pub const MODULE_NAME: &str = "BeamLinkTransport";
