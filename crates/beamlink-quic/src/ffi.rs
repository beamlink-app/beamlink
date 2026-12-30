//! msquic v2.6.4 C API 의 수제 `#[repr(C)]` 선언.
//!
//! 근거는 pinned 헤더 `third_party/msquic/install/include/msquic.h`·
//! `msquic_posix.h` 뿐이다(bindgen 미사용). 레이아웃은
//! `tools/parity/msquic-layout` 이 clang 으로 잰 골든
//! (`tests/golden/msquic_layout.txt`)과 `tests/ffi_layout.rs` 가 비교한다.
//!
//! 이벤트 구조체는 C 의 익명 union 을 같은 정렬(8)의 Rust union 으로 옮기고,
//! 이 crate 가 읽는 변형만 선언한다. C 쪽 union 전체 크기와는 다를 수 있으나
//! 이벤트는 msquic 이 준 포인터로만 읽으므로 상관없다.
//!
//! 코어 dylib 은 `QUIC_API_ENABLE_PREVIEW_FEATURES` 로 빌드되지만 아래 구조체의
//! 바이트 레이아웃은 그 매크로와 무관하다(차이는 bitfield 이름·뒤쪽 API 슬롯뿐).

use std::ffi::{c_char, c_void};

/// `HQUIC` — msquic 객체 핸들(불투명 포인터).
pub type HQuic = *mut c_void;
/// `QUIC_STATUS` — posix 에서는 `unsigned int`, 실패는 `(int)status > 0`.
pub type QuicStatus = u32;

pub const QUIC_API_VERSION_2: u32 = 2;

pub const QUIC_STATUS_SUCCESS: QuicStatus = 0;
pub const QUIC_STATUS_PENDING: QuicStatus = -2i32 as QuicStatus;
pub const QUIC_STATUS_INVALID_PARAMETER: QuicStatus = libc::EINVAL as QuicStatus;
pub const QUIC_STATUS_INTERNAL_ERROR: QuicStatus = libc::EIO as QuicStatus;
pub const QUIC_STATUS_PROTOCOL_ERROR: QuicStatus = libc::EPROTO as QuicStatus;
pub const QUIC_STATUS_NOT_SUPPORTED: QuicStatus = libc::EOPNOTSUPP as QuicStatus;
/// `ECONNABORTED` — Swift 가 핸들 누락에 돌려주던 값.
pub const QUIC_STATUS_HANDSHAKE_FAILURE: QuicStatus = libc::ECONNABORTED as QuicStatus;

/// `QUIC_FAILED(X)`: `((int)(X) > 0)` (msquic_posix.h).
pub fn status_failed(status: QuicStatus) -> bool {
    (status as i32) > 0
}

/// Swift `statusHex`: `"0x" + String(UInt32(bitPattern:), radix: 16)`.
pub fn status_hex(status: QuicStatus) -> String {
    format!("0x{status:x}")
}

pub const QUIC_EXECUTION_PROFILE_TYPE_REAL_TIME: i32 = 3;

pub const QUIC_CREDENTIAL_TYPE_NONE: i32 = 0;
pub const QUIC_CREDENTIAL_TYPE_CERTIFICATE_FILE: i32 = 4;
pub const QUIC_CREDENTIAL_FLAG_NONE: u32 = 0x0000_0000;
pub const QUIC_CREDENTIAL_FLAG_CLIENT: u32 = 0x0000_0001;
pub const QUIC_CREDENTIAL_FLAG_NO_CERTIFICATE_VALIDATION: u32 = 0x0000_0004;
/// 클라이언트가 PEER_CERTIFICATE_RECEIVED 로 서버 인증서를 직접 검사한다.
pub const QUIC_CREDENTIAL_FLAG_INDICATE_CERTIFICATE_RECEIVED: u32 = 0x0000_0010;
/// 그 인증서를 플랫폼 객체 대신 DER `QUIC_BUFFER` 로 받는다.
pub const QUIC_CREDENTIAL_FLAG_USE_PORTABLE_CERTIFICATES: u32 = 0x0000_4000;

pub const QUIC_CONNECTION_SHUTDOWN_FLAG_NONE: u32 = 0x0000;
pub const QUIC_CONNECTION_SHUTDOWN_FLAG_SILENT: u32 = 0x0001;

pub const QUIC_STREAM_OPEN_FLAG_NONE: u32 = 0x0000;
pub const QUIC_STREAM_OPEN_FLAG_UNIDIRECTIONAL: u32 = 0x0001;
pub const QUIC_STREAM_START_FLAG_IMMEDIATE: u32 = 0x0001;
pub const QUIC_STREAM_SHUTDOWN_FLAG_GRACEFUL: u32 = 0x0001;
/// ABORT_SEND | ABORT_RECEIVE — 양방향을 즉시 끊는다(GRACEFUL 아님).
pub const QUIC_STREAM_SHUTDOWN_FLAG_ABORT: u32 = 0x0006;
pub const QUIC_SEND_FLAG_NONE: u32 = 0x0000;

/// `QUIC_DATAGRAM_SEND_STATE_IS_FINAL(State)`: `State >= LOST_DISCARDED(3)`.
pub const QUIC_DATAGRAM_SEND_LOST_DISCARDED: u32 = 3;
pub const QUIC_CONGESTION_CONTROL_ALGORITHM_BBR: u16 = 1;

pub const QUIC_PARAM_LISTENER_LOCAL_ADDRESS: u32 = 0x0400_0000;
/// uint16_t — 0(낮음) … 0xFFFF(높음), 기본 0x7FFF.
pub const QUIC_PARAM_STREAM_PRIORITY: u32 = 0x0800_0003;

pub const QUIC_LISTENER_EVENT_NEW_CONNECTION: u32 = 0;

pub const QUIC_CONNECTION_EVENT_CONNECTED: u32 = 0;
pub const QUIC_CONNECTION_EVENT_SHUTDOWN_INITIATED_BY_TRANSPORT: u32 = 1;
pub const QUIC_CONNECTION_EVENT_SHUTDOWN_INITIATED_BY_PEER: u32 = 2;
pub const QUIC_CONNECTION_EVENT_SHUTDOWN_COMPLETE: u32 = 3;
pub const QUIC_CONNECTION_EVENT_PEER_STREAM_STARTED: u32 = 6;
pub const QUIC_CONNECTION_EVENT_DATAGRAM_RECEIVED: u32 = 11;
pub const QUIC_CONNECTION_EVENT_DATAGRAM_SEND_STATE_CHANGED: u32 = 12;
/// INDICATE_CERTIFICATE_RECEIVED 일 때만 온다. 콜백이 실패 상태를 돌려주면 핸드셰이크가 끊긴다.
pub const QUIC_CONNECTION_EVENT_PEER_CERTIFICATE_RECEIVED: u32 = 15;

pub const QUIC_STREAM_EVENT_START_COMPLETE: u32 = 0;
pub const QUIC_STREAM_EVENT_RECEIVE: u32 = 1;
pub const QUIC_STREAM_EVENT_SEND_COMPLETE: u32 = 2;
pub const QUIC_STREAM_EVENT_PEER_SEND_ABORTED: u32 = 4;
pub const QUIC_STREAM_EVENT_PEER_RECEIVE_ABORTED: u32 = 5;
/// 핸들을 닫아도 되는 유일한 시점. 8(IDEAL_SEND_BUFFER_SIZE)은 루틴 알림이다.
pub const QUIC_STREAM_EVENT_SHUTDOWN_COMPLETE: u32 = 7;
pub const QUIC_STREAM_EVENT_IDEAL_SEND_BUFFER_SIZE: u32 = 8;

/// `QUIC_CONNECTION_EVENT.SHUTDOWN_COMPLETE` 의 bitfield 바이트(payload+0) 마스크.
pub const CONNECTION_SHUTDOWN_COMPLETE_HANDSHAKE_COMPLETED: u8 = 0x01;
pub const CONNECTION_SHUTDOWN_COMPLETE_APP_CLOSE_IN_PROGRESS: u8 = 0x04;
/// `QUIC_STREAM_EVENT.SHUTDOWN_COMPLETE` 의 bitfield 바이트(payload+1) 마스크.
pub const STREAM_SHUTDOWN_COMPLETE_APP_CLOSE_IN_PROGRESS: u8 = 0x01;

/// `QUIC_SETTINGS.IsSetFlags` 비트(헤더의 bitfield 선언 순서, MaxBytesPerKey=0).
pub mod is_set {
    pub const HANDSHAKE_IDLE_TIMEOUT_MS: u64 = 1 << 1;
    pub const IDLE_TIMEOUT_MS: u64 = 1 << 2;
    pub const STREAM_RECV_WINDOW_DEFAULT: u64 = 1 << 6;
    pub const CONN_FLOW_CONTROL_WINDOW: u64 = 1 << 8;
    pub const KEEP_ALIVE_INTERVAL_MS: u64 = 1 << 16;
    pub const CONGESTION_CONTROL_ALGORITHM: u64 = 1 << 17;
    pub const PEER_BIDI_STREAM_COUNT: u64 = 1 << 18;
    pub const PEER_UNIDI_STREAM_COUNT: u64 = 1 << 19;
    pub const MAXIMUM_MTU: u64 = 1 << 23;
    pub const DATAGRAM_RECEIVE_ENABLED: u64 = 1 << 27;
}

/// `QUIC_SETTINGS` 오프셋 106 의 bitfield 바이트에서 DatagramReceiveEnabled.
pub const SETTINGS_FEATURE_DATAGRAM_RECEIVE_ENABLED: u8 = 1 << 3;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QuicBuffer {
    pub length: u32,
    pub buffer: *mut u8,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QuicRegistrationConfig {
    pub app_name: *const c_char,
    pub execution_profile: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QuicCertificateFile {
    pub private_key_file: *const c_char,
    pub certificate_file: *const c_char,
}

/// `QUIC_CREDENTIAL_CONFIG`. `certificate` 는 C 의 포인터 union
/// (CertificateHash … CertificatePkcs12) 자리다.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QuicCredentialConfig {
    pub credential_type: i32,
    pub flags: u32,
    pub certificate: *mut c_void,
    pub principal: *const c_char,
    pub reserved: *mut c_void,
    pub async_handler: *const c_void,
    pub allowed_cipher_suites: u32,
    pub ca_certificate_file: *const c_char,
}

/// `QUIC_SETTINGS` (144 B). `feature_flags` 는 오프셋 106 의 bitfield 바이트
/// (SendBufferingEnabled … EcnEnabled), `flags` 는 HyStartEnabled 등의 union.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct QuicSettings {
    pub is_set_flags: u64,
    pub max_bytes_per_key: u64,
    pub handshake_idle_timeout_ms: u64,
    pub idle_timeout_ms: u64,
    pub mtu_discovery_search_complete_timeout_us: u64,
    pub tls_client_max_send_buffer: u32,
    pub tls_server_max_send_buffer: u32,
    pub stream_recv_window_default: u32,
    pub stream_recv_buffer_default: u32,
    pub conn_flow_control_window: u32,
    pub max_worker_queue_delay_us: u32,
    pub max_stateless_operations: u32,
    pub initial_window_packets: u32,
    pub send_idle_timeout_ms: u32,
    pub initial_rtt_ms: u32,
    pub max_ack_delay_ms: u32,
    pub disconnect_timeout_ms: u32,
    pub keep_alive_interval_ms: u32,
    pub congestion_control_algorithm: u16,
    pub peer_bidi_stream_count: u16,
    pub peer_unidi_stream_count: u16,
    pub max_binding_stateless_operations: u16,
    pub stateless_operation_expiration_ms: u16,
    pub minimum_mtu: u16,
    pub maximum_mtu: u16,
    pub feature_flags: u8,
    pub max_operations_per_drain: u8,
    pub mtu_discovery_missing_probe_count: u8,
    pub dest_cid_update_idle_timeout_ms: u32,
    pub flags: u64,
    pub stream_recv_window_bidi_local_default: u32,
    pub stream_recv_window_bidi_remote_default: u32,
    pub stream_recv_window_unidi_default: u32,
}

/// `QUIC_ADDR` (posix): sockaddr / sockaddr_in / sockaddr_in6 union, 28 B.
#[repr(C)]
#[derive(Clone, Copy)]
pub union QuicAddr {
    pub ip: libc::sockaddr,
    pub ipv4: libc::sockaddr_in,
    pub ipv6: libc::sockaddr_in6,
}

/// `QUIC_NEW_CONNECTION_INFO` 의 앞부분(RemoteAddress 까지)만.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QuicNewConnectionInfo {
    pub quic_version: u32,
    pub local_address: *const QuicAddr,
    pub remote_address: *const QuicAddr,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ListenerNewConnection {
    pub info: *const QuicNewConnectionInfo,
    pub connection: HQuic,
}

/// `QUIC_LISTENER_EVENT` — 이 crate 는 NEW_CONNECTION 변형만 읽는다.
#[repr(C)]
pub struct QuicListenerEvent {
    pub event_type: u32,
    pub new_connection: ListenerNewConnection,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ConnectionShutdownByTransport {
    pub status: QuicStatus,
    pub error_code: u64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ConnectionShutdownByPeer {
    pub error_code: u64,
}

/// bitfield 바이트 하나: HandshakeCompleted(0x01) · PeerAcknowledgedShutdown(0x02)
/// · AppCloseInProgress(0x04).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ConnectionShutdownComplete {
    pub flags: u8,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ConnectionPeerStreamStarted {
    pub stream: HQuic,
    pub flags: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ConnectionDatagramReceived {
    pub buffer: *const QuicBuffer,
    pub flags: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ConnectionDatagramSendStateChanged {
    pub client_context: *mut c_void,
    pub state: u32,
}

/// `PEER_CERTIFICATE_RECEIVED`. USE_PORTABLE_CERTIFICATES 면 `certificate`·`chain` 은
/// DER 을 담은 `QUIC_BUFFER*` 이고, 콜백 동안만 유효하다.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ConnectionPeerCertificateReceived {
    pub certificate: *const QuicBuffer,
    pub deferred_error_flags: u32,
    pub deferred_status: QuicStatus,
    pub chain: *const QuicBuffer,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union ConnectionEventPayload {
    pub shutdown_initiated_by_transport: ConnectionShutdownByTransport,
    pub shutdown_initiated_by_peer: ConnectionShutdownByPeer,
    pub shutdown_complete: ConnectionShutdownComplete,
    pub peer_stream_started: ConnectionPeerStreamStarted,
    pub datagram_received: ConnectionDatagramReceived,
    pub datagram_send_state_changed: ConnectionDatagramSendStateChanged,
    pub peer_certificate_received: ConnectionPeerCertificateReceived,
}

#[repr(C)]
pub struct QuicConnectionEvent {
    pub event_type: u32,
    pub payload: ConnectionEventPayload,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct StreamStartComplete {
    pub status: QuicStatus,
    pub id: u64,
    pub flags: u8,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct StreamReceive {
    pub absolute_offset: u64,
    pub total_buffer_length: u64,
    pub buffers: *const QuicBuffer,
    pub buffer_count: u32,
    pub flags: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct StreamSendComplete {
    pub canceled: u8,
    pub client_context: *mut c_void,
}

/// `flags` 는 AppCloseInProgress(0x01) · ConnectionShutdownByApp(0x02) ·
/// ConnectionClosedRemotely(0x04) bitfield 바이트.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct StreamShutdownComplete {
    pub connection_shutdown: u8,
    pub flags: u8,
    pub connection_error_code: u64,
    pub connection_close_status: QuicStatus,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union StreamEventPayload {
    pub start_complete: StreamStartComplete,
    pub receive: StreamReceive,
    pub send_complete: StreamSendComplete,
    pub shutdown_complete: StreamShutdownComplete,
}

#[repr(C)]
pub struct QuicStreamEvent {
    pub event_type: u32,
    pub payload: StreamEventPayload,
}

pub type ListenerCallback =
    unsafe extern "C" fn(HQuic, *mut c_void, *mut QuicListenerEvent) -> QuicStatus;
pub type ConnectionCallback =
    unsafe extern "C" fn(HQuic, *mut c_void, *mut QuicConnectionEvent) -> QuicStatus;
pub type StreamCallback =
    unsafe extern "C" fn(HQuic, *mut c_void, *mut QuicStreamEvent) -> QuicStatus;

pub type MsQuicOpenVersionFn = unsafe extern "C" fn(u32, *mut *const c_void) -> QuicStatus;
pub type MsQuicCloseFn = unsafe extern "C" fn(*const c_void);

/// `QUIC_API_TABLE`(v2) 앞 29 슬롯 — DatagramSend 까지. 뒤쪽 v2.2+·preview
/// 슬롯은 쓰지 않으므로 선언하지 않는다(테이블은 msquic 이 소유, 읽기만 함).
#[repr(C)]
pub struct QuicApiTable {
    pub set_context: Option<unsafe extern "C" fn(HQuic, *mut c_void)>,
    pub get_context: Option<unsafe extern "C" fn(HQuic) -> *mut c_void>,
    pub set_callback_handler: Option<unsafe extern "C" fn(HQuic, *mut c_void, *mut c_void)>,
    pub set_param: Option<unsafe extern "C" fn(HQuic, u32, u32, *const c_void) -> QuicStatus>,
    pub get_param: Option<unsafe extern "C" fn(HQuic, u32, *mut u32, *mut c_void) -> QuicStatus>,
    pub registration_open:
        Option<unsafe extern "C" fn(*const QuicRegistrationConfig, *mut HQuic) -> QuicStatus>,
    pub registration_close: Option<unsafe extern "C" fn(HQuic)>,
    pub registration_shutdown: Option<unsafe extern "C" fn(HQuic, u32, u64)>,
    pub configuration_open: Option<
        unsafe extern "C" fn(
            HQuic,
            *const QuicBuffer,
            u32,
            *const QuicSettings,
            u32,
            *mut c_void,
            *mut HQuic,
        ) -> QuicStatus,
    >,
    pub configuration_close: Option<unsafe extern "C" fn(HQuic)>,
    pub configuration_load_credential:
        Option<unsafe extern "C" fn(HQuic, *const QuicCredentialConfig) -> QuicStatus>,
    pub listener_open: Option<
        unsafe extern "C" fn(
            HQuic,
            Option<ListenerCallback>,
            *mut c_void,
            *mut HQuic,
        ) -> QuicStatus,
    >,
    pub listener_close: Option<unsafe extern "C" fn(HQuic)>,
    pub listener_start:
        Option<unsafe extern "C" fn(HQuic, *const QuicBuffer, u32, *const QuicAddr) -> QuicStatus>,
    pub listener_stop: Option<unsafe extern "C" fn(HQuic)>,
    pub connection_open: Option<
        unsafe extern "C" fn(
            HQuic,
            Option<ConnectionCallback>,
            *mut c_void,
            *mut HQuic,
        ) -> QuicStatus,
    >,
    pub connection_close: Option<unsafe extern "C" fn(HQuic)>,
    pub connection_shutdown: Option<unsafe extern "C" fn(HQuic, u32, u64)>,
    pub connection_start: Option<
        unsafe extern "C" fn(HQuic, HQuic, libc::sa_family_t, *const c_char, u16) -> QuicStatus,
    >,
    pub connection_set_configuration: Option<unsafe extern "C" fn(HQuic, HQuic) -> QuicStatus>,
    pub connection_send_resumption_ticket:
        Option<unsafe extern "C" fn(HQuic, u32, u16, *const u8) -> QuicStatus>,
    pub stream_open: Option<
        unsafe extern "C" fn(
            HQuic,
            u32,
            Option<StreamCallback>,
            *mut c_void,
            *mut HQuic,
        ) -> QuicStatus,
    >,
    pub stream_close: Option<unsafe extern "C" fn(HQuic)>,
    pub stream_start: Option<unsafe extern "C" fn(HQuic, u32) -> QuicStatus>,
    pub stream_shutdown: Option<unsafe extern "C" fn(HQuic, u32, u64) -> QuicStatus>,
    pub stream_send:
        Option<unsafe extern "C" fn(HQuic, *const QuicBuffer, u32, u32, *mut c_void) -> QuicStatus>,
    pub stream_receive_complete: Option<unsafe extern "C" fn(HQuic, u64)>,
    pub stream_receive_set_enabled: Option<unsafe extern "C" fn(HQuic, u8) -> QuicStatus>,
    pub datagram_send:
        Option<unsafe extern "C" fn(HQuic, *const QuicBuffer, u32, u32, *mut c_void) -> QuicStatus>,
}
