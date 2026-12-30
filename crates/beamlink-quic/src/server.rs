//! Host QUIC 서버 (Swift `MsQuicServer` + `MsQuicNativeServer`).
//!
//! 상태 판단은 전부 [`SessionState`] 가 하고, 여기서는 msquic 콜백을 받아 그
//! 상태 기계를 부르고 결과대로 msquic API 를 부른다.
//!
//! # 연결 여러 개
//! 연결마다 [`ConnectionId`] 가 붙고 control·파일·터미널·영상 스트림은 연결별이다.
//! `*_to`·`*_on`·`*_from` 메서드는 연결을 직접 고른다. 이름에 연결이 없는 옛 단일 연결
//! 메서드는 **기본 대상**으로 간다: Host 가 [`MsQuicServer::set_primary_connection`] 으로
//! 정한 주 연결(화면·파일·클립보드), Host 가 한 번도 정하지 않았으면 가장 최근 연결.
//!
//! # 핸들 수명 규칙
//! - ConnectionClose·StreamClose 는 해당 SHUTDOWN_COMPLETE 콜백에서만 부른다.
//!   다른 곳은 shutdown 을 **시작만** 한다. 예외는 StreamStart
//!   가 동기 실패한 스트림(시작된 적 없음)뿐이다.
//! - SHUTDOWN_COMPLETE 이벤트에 AppCloseInProgress 가 서 있으면 앱 쪽 Close 가
//!   진행 중이므로 다시 닫지 않는다(이중 Close 방지).
//! - 앱 스레드가 세션에서 핸들을 꺼내 API 를 부르는 동안 [`Native::handles`]
//!   읽기 잠금을 쥐고, SHUTDOWN_COMPLETE 는 쓰기 잠금 아래에서 세션에서 핸들을
//!   지운 뒤 Close 한다. 그래서 "꺼낸 핸들이 그 사이 닫히는" 경합이 없다.
//!   읽기 잠금 아래에서는 대기 없는 API(Send·Shutdown·Open·Start)만 부르고
//!   Close 계열은 부르지 않는다.
//!
//! 잠금 순서: `terminal_send_lock` → `handles` → `session`.

use std::ffi::{CString, c_void};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard};
use std::time::{Duration, Instant};

use beamlink_protocol::{
    AudioDatagram, ControlCodec, ControlMessage, ControlMessageType, DatagramFlags, FileChunk,
    PROTOCOL_VERSION, TERMINAL_CHANNEL_TAG, TerminalStreamFrame, VideoDatagram, VideoStreamFrame,
};

use crate::TransportError;
use crate::api::{MsQuicApi, ensure};
use crate::config::{ALPN, TransportConfiguration, TransportState};
use crate::credential::{CredentialFiles, HostCertificate};
use crate::diag::{DiagnosticSink, Diagnostics, escape_json_string};
use crate::error::unavailable;
use crate::ffi::{
    CONNECTION_SHUTDOWN_COMPLETE_APP_CLOSE_IN_PROGRESS, ConnectionDatagramSendStateChanged,
    ConnectionPeerStreamStarted, HQuic, QUIC_CONNECTION_EVENT_CONNECTED,
    QUIC_CONNECTION_EVENT_DATAGRAM_SEND_STATE_CHANGED, QUIC_CONNECTION_EVENT_PEER_STREAM_STARTED,
    QUIC_CONNECTION_EVENT_SHUTDOWN_COMPLETE, QUIC_CONNECTION_EVENT_SHUTDOWN_INITIATED_BY_PEER,
    QUIC_CONNECTION_EVENT_SHUTDOWN_INITIATED_BY_TRANSPORT, QUIC_CONNECTION_SHUTDOWN_FLAG_SILENT,
    QUIC_DATAGRAM_SEND_LOST_DISCARDED, QUIC_EXECUTION_PROFILE_TYPE_REAL_TIME,
    QUIC_LISTENER_EVENT_NEW_CONNECTION, QUIC_PARAM_LISTENER_LOCAL_ADDRESS,
    QUIC_PARAM_STREAM_PRIORITY, QUIC_SEND_FLAG_NONE, QUIC_STATUS_HANDSHAKE_FAILURE,
    QUIC_STATUS_INTERNAL_ERROR, QUIC_STATUS_INVALID_PARAMETER, QUIC_STATUS_NOT_SUPPORTED,
    QUIC_STATUS_PROTOCOL_ERROR, QUIC_STATUS_SUCCESS, QUIC_STREAM_EVENT_PEER_RECEIVE_ABORTED,
    QUIC_STREAM_EVENT_PEER_SEND_ABORTED, QUIC_STREAM_EVENT_RECEIVE,
    QUIC_STREAM_EVENT_SEND_COMPLETE, QUIC_STREAM_EVENT_SHUTDOWN_COMPLETE,
    QUIC_STREAM_EVENT_START_COMPLETE, QUIC_STREAM_OPEN_FLAG_NONE,
    QUIC_STREAM_OPEN_FLAG_UNIDIRECTIONAL, QUIC_STREAM_SHUTDOWN_FLAG_ABORT,
    QUIC_STREAM_START_FLAG_IMMEDIATE, QuicAddr, QuicBuffer, QuicConnectionEvent, QuicListenerEvent,
    QuicNewConnectionInfo, QuicRegistrationConfig, QuicStatus, QuicStreamEvent,
    STREAM_SHUTDOWN_COMPLETE_APP_CLOSE_IN_PROGRESS, StreamReceive, status_failed, status_hex,
};
use crate::loader::Library;
use crate::peer::is_allowed_peer_address;
use crate::send::{SendContext, SendKind};
use crate::session::{ConnectionId, SessionState};
use crate::settings::host_settings;

/// 영상 스트림 우선순위 — 기본 0x7FFF 보다 낮아 control·terminal·file 이 먼저 나간다.
pub(crate) const VIDEO_STREAM_PRIORITY: u16 = 0x1000;
/// `disconnect_client`: DISCONNECT 가 flush 되도록 연결을 닫기 전 기다리는 시간.
pub(crate) const DISCONNECT_GRACE: Duration = Duration::from_millis(250);
/// 버전 불일치 ERROR 가 flush 되도록 기다리는 시간.
pub(crate) const VERSION_MISMATCH_GRACE: Duration = Duration::from_millis(150);
const FILE_SLOT_POLL: Duration = Duration::from_millis(2);
/// 종료 알림 없이 닫힌 채택 연결을 Host 에 알릴 때의 사유.
const CLOSED_WITHOUT_NOTICE_REASON: &str = "transport_shutdown";

/// TLS 핸드셰이크가 끝난 연결마다 1회, 연결 번호·원격 주소(알면)와 함께 불린다.
/// msquic 워커 스레드에서 불리므로 막히지 않아야 한다.
pub type ConnectionAcceptedHandler = Arc<dyn Fn(ConnectionId, Option<String>) + Send + Sync>;
/// 채택된 연결이 Host 가 놓지 않았는데 끝날 때 연결마다 한 번, 안정된 사유 문자열과
/// 함께 불린다(`transport_shutdown`·`peer_shutdown`·`protocol_version_mismatch`).
pub type ConnectionShutdownHandler = Arc<dyn Fn(ConnectionId, &str) + Send + Sync>;

/// Swift `MsQuicServer.init` 의 선택 인자.
#[derive(Clone, Default)]
pub struct ServerOptions {
    /// 있으면 이 dylib 만 연다.
    pub library_path: Option<PathBuf>,
    pub verbose_transport_logging: bool,
    /// 진단 줄 출력처. 없으면 stderr.
    pub diagnostics_sink: Option<DiagnosticSink>,
}

#[derive(Default)]
struct Handlers {
    accepted: Mutex<Option<ConnectionAcceptedHandler>>,
    shutdown: Mutex<Option<ConnectionShutdownHandler>>,
}

impl Handlers {
    fn connection_accepted(&self, connection: ConnectionId, remote_address: Option<String>) {
        let handler = lock(&self.accepted).clone();
        if let Some(handler) = handler {
            handler(connection, remote_address);
        }
    }

    fn connection_shutdown(&self, connection: ConnectionId, reason: &str) {
        let handler = lock(&self.shutdown).clone();
        if let Some(handler) = handler {
            handler(connection, reason);
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Swift `BeamLinkTransport` 프로토콜. 세션 계층(W4)은 이 trait 으로 실제
/// 서버와 [`crate::FakeTransport`] 를 바꿔 끼운다.
pub trait BeamLinkTransport: Send + Sync {
    fn state(&self) -> TransportState;
    fn listen_port(&self) -> u16;
    fn supports_datagram(&self) -> bool;
    fn start_listening(&self) -> Result<(), crate::TransportError>;
    fn stop(&self);
    /// 기본 대상(주 연결, 없으면 가장 최근 연결)으로 보낸다.
    fn send_control(&self, message: &ControlMessage) -> Result<(), crate::TransportError>;
    /// 이 연결로 보낸다.
    fn send_control_to(
        &self,
        connection: ConnectionId,
        message: &ControlMessage,
    ) -> Result<(), crate::TransportError>;
    fn send_video_datagram(&self, datagram: &VideoDatagram) -> Result<(), crate::TransportError>;
    fn send_audio_datagram(&self, datagram: &AudioDatagram) -> Result<(), crate::TransportError>;
    /// 어느 연결이든 다음 control 메시지(연결 번호는 버린다).
    fn receive_control(&self) -> Result<Option<ControlMessage>, crate::TransportError> {
        Ok(self.receive_control_from()?.map(|(_, message)| message))
    }
    /// 다음 control 메시지와 보낸 연결(도착 순서).
    fn receive_control_from(
        &self,
    ) -> Result<Option<(ConnectionId, ControlMessage)>, crate::TransportError>;
    fn receive_video_datagram(&self) -> Result<Option<VideoDatagram>, crate::TransportError>;
    fn reset_input_state(&self);
}

/// Host QUIC 서버. 모든 메서드는 `&self` 라 폴 루프·인코드·파일 스레드가
/// `Arc<MsQuicServer>` 하나를 나눠 쓴다.
///
/// Swift 와 다른 점: `receive_control` 의 INPUT_EVENT 주입·지연 샘플·텍스트
/// 포커스 검사는 InputInjector(W6) 소관이라 여기 없다. 세션 계층이
/// 받은 메시지로 직접 처리한다.
pub struct MsQuicServer {
    configuration: TransportConfiguration,
    certificate: HostCertificate,
    library_path: Option<PathBuf>,
    state: Mutex<TransportState>,
    native: Mutex<Option<Arc<Native>>>,
    handlers: Arc<Handlers>,
    diagnostics: Arc<Diagnostics>,
}

impl MsQuicServer {
    pub fn new(
        configuration: TransportConfiguration,
        certificate: HostCertificate,
        options: ServerOptions,
    ) -> Self {
        Self {
            configuration,
            certificate,
            library_path: options.library_path,
            state: Mutex::new(TransportState::Idle),
            native: Mutex::new(None),
            handlers: Arc::new(Handlers::default()),
            diagnostics: Arc::new(Diagnostics::new(
                options.verbose_transport_logging,
                options.diagnostics_sink,
            )),
        }
    }

    pub fn set_on_connection_accepted(&self, handler: Option<ConnectionAcceptedHandler>) {
        *lock(&self.handlers.accepted) = handler;
    }

    pub fn set_on_connection_shutdown(&self, handler: Option<ConnectionShutdownHandler>) {
        *lock(&self.handlers.shutdown) = handler;
    }

    /// 실제로 바인드된 UDP 포트(포트 0 으로 열었을 때 OS 가 고른 값).
    pub fn bound_port(&self) -> Option<u16> {
        self.current_native()?.bound_port()
    }

    /// `setVerbose` stdin 명령 경로. 리슨 중에도 안전하다.
    pub fn set_verbose_logging(&self, enabled: bool) {
        self.diagnostics.set_verbose(enabled);
    }

    /// 단일 연결 메서드의 대상(주 연결)을 정한다. 한 번 부르면 그 뒤 기본 대상은 주 연결뿐이다 —
    /// `None` 이면 단일 연결 메서드는 보낼 곳이 없다(인증 전 연결로 새지 않는다).
    pub fn set_primary_connection(&self, connection: Option<ConnectionId>) {
        if let Some(native) = self.current_native() {
            lock(&native.session).set_primary(connection);
        }
    }

    /// 인증된 연결로 표시한다. 인증 연결 상한이면 `false` — 호출자가 그 연결을 거절한다.
    pub fn mark_connection_authenticated(&self, connection: ConnectionId) -> bool {
        self.current_native()
            .is_some_and(|native| lock(&native.session).mark_authenticated(connection))
    }

    /// 리스너는 둔 채 기본 대상 클라이언트를 내보낸다: DISCONNECT 를 먼저
    /// 보내고 0.25초 뒤 연결을 닫는다 — 즉시 닫으면 메시지가 flush 전에 잘린다.
    pub fn disconnect_client(&self, reason: &str) {
        let Ok(Some(native)) = self.listening_native() else {
            return;
        };
        let target = lock(&native.session).default_target();
        if let Some(target) = target {
            Native::disconnect_later(&native, target, reason);
        }
    }

    /// 이 연결만 내보낸다(DISCONNECT → 0.25초 뒤 닫기). 다른 연결은 그대로다.
    pub fn disconnect_connection(&self, connection: ConnectionId, reason: &str) {
        if let Ok(Some(native)) = self.listening_native() {
            Native::disconnect_later(&native, connection, reason);
        }
    }

    /// 이 연결을 알림 없이 바로 닫는다(같은 기기의 새 연결이 인증된 뒤 옛 연결 정리).
    pub fn close_connection(&self, connection: ConnectionId) {
        if let Some(native) = self.current_native() {
            native.release_connection(connection);
        }
    }

    /// msquic 이 아직 끝내지 않은 datagram 수 — 세션이 없으면 0.
    pub fn outstanding_datagram_count(&self) -> usize {
        self.current_native().map_or(0, |native| {
            lock(&native.session).sends.outstanding_datagrams()
        })
    }

    /// 화면 송출이 시작될 때만 Host→폰 영상 스트림을 연다. 기본 대상.
    pub fn open_video_stream(&self) -> Result<(), TransportError> {
        match self.listening_native()? {
            Some(native) => native.open_video_stream(),
            None => Ok(()),
        }
    }

    /// 인코딩된 프레임 하나를 영상 스트림으로 보낸다. 기본 대상.
    pub fn send_video_frame(&self, frame: &VideoStreamFrame) -> Result<(), TransportError> {
        match self.listening_native()? {
            Some(native) => native.send_video_frame(frame),
            None => Ok(()),
        }
    }

    pub fn open_file_stream(&self) -> Result<(), TransportError> {
        match self.listening_native()? {
            Some(native) => native.open_file_stream(),
            None => Ok(()),
        }
    }

    /// 새 파일 스트림의 첫 송신(태그 1바이트). 어떤 FileChunk 보다 먼저.
    pub fn send_channel_tag(&self, tag: u8) -> Result<(), TransportError> {
        match self.listening_native()? {
            Some(native) => native.send_channel_tag(tag),
            None => Ok(()),
        }
    }

    /// 미완료 파일 송신이 8개면 슬롯이 날 때까지 2ms 간격으로 기다린다.
    pub fn send_file_chunk(&self, chunk: &FileChunk) -> Result<(), TransportError> {
        match self.listening_native()? {
            Some(native) => native.send_file_chunk(chunk),
            None => Ok(()),
        }
    }

    /// msquic 이 파일 페이로드를 다 돌려줄 때까지 기다린다. `is_cancelled` 가
    /// true 를 내면 즉시 false. 세션이 없으면 false.
    pub fn wait_for_file_sends_drained(
        &self,
        timeout: Duration,
        is_cancelled: impl Fn() -> bool,
    ) -> bool {
        self.current_native()
            .is_some_and(|native| native.wait_for_file_sends_drained(timeout, is_cancelled))
    }

    /// 기본 대상 연결이 올린 업로드 청크 하나.
    pub fn receive_file_chunk(&self) -> Option<FileChunk> {
        let native = self.listening_native().ok()??;
        let mut session = lock(&native.session);
        let target = session.default_target()?;
        session.take_file_chunk(target)
    }

    pub fn is_file_stream_ready(&self) -> bool {
        self.current_native().is_some_and(|native| {
            let session = lock(&native.session);
            session
                .default_target()
                .is_some_and(|target| session.is_file_stream_ready(target))
        })
    }

    /// control 스트림이 실제로 있는지 — 주기 송신(stats·PONG)을 연결 종료 직후
    /// 시도하지 않게 막는다. 기본 대상.
    pub fn is_control_stream_ready(&self) -> bool {
        self.control_stream_ready(None)
    }

    /// 이 연결의 control 스트림이 실제로 있는지.
    pub fn is_control_stream_ready_on(&self, connection: ConnectionId) -> bool {
        self.control_stream_ready(Some(connection))
    }

    fn control_stream_ready(&self, target: Option<ConnectionId>) -> bool {
        self.current_native().is_some_and(|native| {
            let session = lock(&native.session);
            session
                .resolve(target)
                .is_some_and(|target| session.control_stream(target).is_some())
        })
    }

    /// 다운로드 취소: abort(0x6)로 queued 바이트를 버린다. 기본 대상.
    pub fn close_file_stream(&self) {
        if let Some(native) = self.current_native() {
            native.close_file_stream();
        }
    }

    pub fn open_terminal_stream(&self) -> Result<(), TransportError> {
        self.open_terminal_stream_target(None)
    }

    /// 이 연결의 0x03 스트림을 연다(이미 있으면 그대로).
    pub fn open_terminal_stream_on(&self, connection: ConnectionId) -> Result<(), TransportError> {
        self.open_terminal_stream_target(Some(connection))
    }

    fn open_terminal_stream_target(
        &self,
        target: Option<ConnectionId>,
    ) -> Result<(), TransportError> {
        match self.listening_native()? {
            Some(native) => native.open_terminal_stream(target),
            None => Ok(()),
        }
    }

    pub fn send_terminal_channel_tag(&self) -> Result<(), TransportError> {
        self.send_terminal_channel_tag_target(None)
    }

    pub fn send_terminal_channel_tag_on(
        &self,
        connection: ConnectionId,
    ) -> Result<(), TransportError> {
        self.send_terminal_channel_tag_target(Some(connection))
    }

    fn send_terminal_channel_tag_target(
        &self,
        target: Option<ConnectionId>,
    ) -> Result<(), TransportError> {
        match self.listening_native()? {
            Some(native) => native.send_terminal_channel_tag(target),
            None => Ok(()),
        }
    }

    pub fn send_terminal_frame(&self, frame: &TerminalStreamFrame) -> Result<(), TransportError> {
        self.send_terminal_frame_target(None, frame)
    }

    pub fn send_terminal_frame_on(
        &self,
        connection: ConnectionId,
        frame: &TerminalStreamFrame,
    ) -> Result<(), TransportError> {
        self.send_terminal_frame_target(Some(connection), frame)
    }

    fn send_terminal_frame_target(
        &self,
        target: Option<ConnectionId>,
        frame: &TerminalStreamFrame,
    ) -> Result<(), TransportError> {
        match self.listening_native()? {
            Some(native) => native.send_terminal_frame(target, frame),
            None => Ok(()),
        }
    }

    pub fn is_terminal_stream_ready(&self) -> bool {
        self.terminal_stream_ready(None)
    }

    pub fn is_terminal_stream_ready_on(&self, connection: ConnectionId) -> bool {
        self.terminal_stream_ready(Some(connection))
    }

    fn terminal_stream_ready(&self, target: Option<ConnectionId>) -> bool {
        self.current_native().is_some_and(|native| {
            let session = lock(&native.session);
            session
                .resolve(target)
                .is_some_and(|target| session.is_terminal_stream_ready(target))
        })
    }

    /// msquic 이 아직 끝내지 않은 터미널 프레임 바이트(브리지 혼잡 판단용). 기본 대상.
    pub fn terminal_frame_bytes_in_flight(&self) -> usize {
        self.terminal_bytes_in_flight(None)
    }

    pub fn terminal_frame_bytes_in_flight_on(&self, connection: ConnectionId) -> usize {
        self.terminal_bytes_in_flight(Some(connection))
    }

    fn terminal_bytes_in_flight(&self, target: Option<ConnectionId>) -> usize {
        self.current_native().map_or(0, |native| {
            let session = lock(&native.session);
            session
                .resolve(target)
                .map_or(0, |target| session.sends.terminal_bytes_in_flight(target))
        })
    }

    pub fn close_terminal_stream(&self) {
        if let Some(native) = self.current_native() {
            native.close_terminal_stream(None);
        }
    }

    pub fn close_terminal_stream_on(&self, connection: ConnectionId) {
        if let Some(native) = self.current_native() {
            native.close_terminal_stream(Some(connection));
        }
    }

    /// 폴 루프용: framer 가 기록한 상대 버전을 1회 소비한다. 어느 연결이든.
    pub fn poll_protocol_version_mismatch(&self) -> Option<u16> {
        self.poll_protocol_version_mismatch_from()
            .map(|(_, version)| version)
    }

    /// 상대 버전과 그 연결을 1회 소비한다.
    pub fn poll_protocol_version_mismatch_from(&self) -> Option<(ConnectionId, u16)> {
        lock(&self.current_native()?.session).take_version_mismatch()
    }

    /// 기본 대상에 버전 불일치 응답([`Self::reply_protocol_version_mismatch_to`]).
    pub fn reply_protocol_version_mismatch(&self, client_version: u16) {
        if let Some(native) = self.current_native() {
            let target = lock(&native.session).default_target();
            if let Some(target) = target {
                native.reply_protocol_version_mismatch(target, client_version);
            }
        }
    }

    /// 상대 버전으로 인코딩한 fatal ERROR 를 그 연결에 보내고 0.15초 뒤
    /// `protocol_version_mismatch` 사유로 그 연결의 종료를 보고한다. 리스너는 유지.
    pub fn reply_protocol_version_mismatch_to(
        &self,
        connection: ConnectionId,
        client_version: u16,
    ) {
        if let Some(native) = self.current_native() {
            native.reply_protocol_version_mismatch(connection, client_version);
        }
    }

    fn current_native(&self) -> Option<Arc<Native>> {
        lock(&self.native).clone()
    }

    /// Swift 의 `guard case .listening = state else { throw .notListening }` 뒤
    /// `native?.…` — 리슨 중이 아니면 오류, native 가 없으면 `None`(no-op).
    fn listening_native(&self) -> Result<Option<Arc<Native>>, TransportError> {
        if !matches!(*lock(&self.state), TransportState::Listening { .. }) {
            return Err(TransportError::NotListening);
        }
        Ok(self.current_native())
    }
}

impl BeamLinkTransport for MsQuicServer {
    fn state(&self) -> TransportState {
        *lock(&self.state)
    }

    fn listen_port(&self) -> u16 {
        self.configuration.listen_port()
    }

    fn supports_datagram(&self) -> bool {
        true
    }

    /// 라이브러리 로드 → 인증서 확인 → registration·configuration·credential →
    /// IPv4 리스너. 이미 시작했거나 멈췄으면 아무것도 하지 않는다.
    fn start_listening(&self) -> Result<(), TransportError> {
        let mut state = lock(&self.state);
        if *state != TransportState::Idle {
            return Ok(());
        }
        let library = Library::load(self.library_path.as_deref())?;
        if self.certificate.certificate_der.is_empty() {
            return Err(unavailable("host certificate DER is empty"));
        }
        let native = Native::start(
            library,
            &self.configuration,
            &self.certificate,
            Arc::clone(&self.diagnostics),
            Arc::clone(&self.handlers),
        )?;
        let port = native
            .bound_port()
            .unwrap_or_else(|| self.configuration.listen_port());
        *lock(&self.native) = Some(native);
        *state = TransportState::Listening { port };
        Ok(())
    }

    fn stop(&self) {
        let native = lock(&self.native).take();
        if let Some(native) = native {
            native.close();
        }
        *lock(&self.state) = TransportState::Stopped;
    }

    fn send_control(&self, message: &ControlMessage) -> Result<(), TransportError> {
        match self.listening_native()? {
            Some(native) => native.send_control(None, message),
            None => Ok(()),
        }
    }

    fn send_control_to(
        &self,
        connection: ConnectionId,
        message: &ControlMessage,
    ) -> Result<(), TransportError> {
        match self.listening_native()? {
            Some(native) => native.send_control(Some(connection), message),
            None => Ok(()),
        }
    }

    fn send_video_datagram(&self, datagram: &VideoDatagram) -> Result<(), TransportError> {
        match self.listening_native()? {
            Some(native) => native.send_video_datagram(datagram),
            None => Ok(()),
        }
    }

    fn send_audio_datagram(&self, datagram: &AudioDatagram) -> Result<(), TransportError> {
        match self.listening_native()? {
            Some(native) => native.send_audio_datagram(datagram),
            None => Ok(()),
        }
    }

    /// DISCONNECT 를 받으면 그 연결의 세션만 버리고 리스너·다른 연결은 유지한다 —
    /// 네이티브 서버를 닫으면 리스닝 소켓도 사라져 재연결을 못 받았다(Swift 회귀).
    fn receive_control_from(
        &self,
    ) -> Result<Option<(ConnectionId, ControlMessage)>, TransportError> {
        let Some(native) = self.listening_native()? else {
            return Ok(None);
        };
        let received = lock(&native.session).take_control()?;
        if let Some((connection, message)) = &received
            && message.message_type == ControlMessageType::Disconnect
        {
            native.release_connection(*connection);
            self.reset_input_state();
        }
        Ok(received)
    }

    /// 레거시 경로 — 실사용 수신은 없다(Swift 도 항상 nil).
    fn receive_video_datagram(&self) -> Result<Option<VideoDatagram>, TransportError> {
        self.listening_native()?;
        Ok(None)
    }

    /// 전송 계층에서는 할 일이 없다 — 입력 주입기는 인증 게이트 뒤의 host 세션이 들고
    /// 있고, 끊김 정리(`beamlink-host` `HostSession::note_client_disconnected`)가
    /// 눌린 버튼을 놓는다(W4 차이 ③, W6).
    fn reset_input_state(&self) {}
}

impl Drop for MsQuicServer {
    fn drop(&mut self) {
        if let Some(native) = lock(&self.native).take() {
            native.close();
        }
    }
}

/// msquic 핸들 주소. 세션 상태 기계의 키로 쓴다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Handle(usize);

impl Handle {
    fn from_raw(raw: HQuic) -> Self {
        Self(raw as usize)
    }

    fn raw(self) -> HQuic {
        self.0 as HQuic
    }
}

/// Swift `MsQuicNativeServer`. 콜백 컨텍스트는 이 값의 주소이고, [`Native::close`]
/// 가 registration 을 닫아(모든 콜백이 끝남) 반환한 뒤에야 해제될 수 있다.
struct Native {
    api: MsQuicApi,
    registration: Handle,
    configuration: Handle,
    listeners: Mutex<Vec<Handle>>,
    session: Mutex<SessionState<Handle>>,
    handles: RwLock<()>,
    terminal_send_lock: Mutex<()>,
    diagnostics: Arc<Diagnostics>,
    handlers: Arc<Handlers>,
    credentials: CredentialFiles,
    closed: AtomicBool,
}

fn alpn_buffers() -> [QuicBuffer; 1] {
    [QuicBuffer {
        length: ALPN.len() as u32,
        // msquic 은 ALPN 버퍼를 읽기만 한다.
        buffer: ALPN.as_ptr().cast_mut(),
    }]
}

impl Native {
    fn start(
        library: Library,
        configuration: &TransportConfiguration,
        certificate: &HostCertificate,
        diagnostics: Arc<Diagnostics>,
        handlers: Arc<Handlers>,
    ) -> Result<Arc<Self>, TransportError> {
        let api = MsQuicApi::open(library)?;
        let credentials = CredentialFiles::create(certificate)?;

        let app_name = CString::new("BeamLinkHost").expect("static name has no NUL");
        let registration_config = QuicRegistrationConfig {
            app_name: app_name.as_ptr(),
            execution_profile: QUIC_EXECUTION_PROFILE_TYPE_REAL_TIME,
        };
        let mut registration: HQuic = std::ptr::null_mut();
        // SAFETY: config 와 그 app_name 은 호출 동안 살아 있고 out 은 지역 슬롯이다.
        let status = unsafe { api.registration_open(&registration_config, &mut registration) };
        if let Err(error) = ensure(status, "MsQuic->RegistrationOpen") {
            credentials.remove();
            return Err(error);
        }

        let settings = host_settings();
        let alpn = alpn_buffers();
        let mut quic_configuration: HQuic = std::ptr::null_mut();
        // SAFETY: registration 은 방금 연 핸들, alpn·settings 는 호출 동안 유효하다.
        let status = unsafe {
            api.configuration_open(
                registration,
                &alpn,
                Some(&settings),
                &mut quic_configuration,
            )
        };
        let loaded = ensure(status, "MsQuic->ConfigurationOpen").and_then(|()| {
            let status = credentials.with_credential_config(|credential| {
                // SAFETY: configuration 은 방금 연 핸들이고 credential·경로 문자열은
                // 이 클로저 동안 유효하다(동기 로드).
                unsafe { api.configuration_load_credential(quic_configuration, credential) }
            });
            ensure(status, "MsQuic->ConfigurationLoadCredential")
        });
        if let Err(error) = loaded {
            // SAFETY: 여기까지 연 핸들을 역순으로 한 번씩 닫는다(아직 아무 연결도 없다).
            unsafe {
                if !quic_configuration.is_null() {
                    api.configuration_close(quic_configuration);
                }
                api.registration_close(registration);
            }
            credentials.remove();
            return Err(error);
        }

        let native = Arc::new(Self {
            api,
            registration: Handle::from_raw(registration),
            configuration: Handle::from_raw(quic_configuration),
            listeners: Mutex::new(Vec::new()),
            session: Mutex::new(SessionState::default()),
            handles: RwLock::new(()),
            terminal_send_lock: Mutex::new(()),
            diagnostics,
            handlers,
            credentials,
            closed: AtomicBool::new(false),
        });
        if let Err(error) = native.open_listener(configuration) {
            native.close();
            return Err(error);
        }
        Ok(native)
    }

    fn context(&self) -> *mut c_void {
        (self as *const Self).cast_mut().cast()
    }

    fn read_handles(&self) -> RwLockReadGuard<'_, ()> {
        self.handles.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// IPv4 하나만 리슨한다(기본 INADDR_ANY).
    fn open_listener(&self, configuration: &TransportConfiguration) -> Result<(), TransportError> {
        let mut listener: HQuic = std::ptr::null_mut();
        // SAFETY: registration 은 살아 있고, context 는 Arc 안의 self 로 close()
        // 가 ListenerClose 를 마친 뒤에만 해제된다.
        let status = unsafe {
            self.api.listener_open(
                self.registration.raw(),
                listener_callback,
                self.context(),
                &mut listener,
            )
        };
        ensure(status, "MsQuic->ListenerOpen(IPv4)")?;
        if listener.is_null() {
            return Err(unavailable(
                "MsQuic->ListenerOpen(IPv4) returned a nil listener",
            ));
        }
        lock(&self.listeners).push(Handle::from_raw(listener));

        let port = configuration.listen_port();
        let address = ipv4_address(configuration.listen_address(), port);
        let alpn = alpn_buffers();
        // SAFETY: listener 는 방금 연 핸들, alpn·address 는 호출 동안 유효하다.
        let status = unsafe { self.api.listener_start(listener, &alpn, &address) };
        ensure(
            status,
            &format!("MsQuic->ListenerStart(IPv4, port: {port})"),
        )
    }

    fn bound_port(&self) -> Option<u16> {
        let listeners = lock(&self.listeners);
        let listener = listeners.first()?;
        // SAFETY: QuicAddr 는 모든 비트가 0 인 값이 유효한 POD union 이다.
        let mut address: QuicAddr = unsafe { std::mem::zeroed() };
        let mut length = std::mem::size_of::<QuicAddr>() as u32;
        // SAFETY: listener 는 listeners 잠금 아래에서 아직 닫히지 않았고, address 는
        // length 바이트 쓰기 가능한 지역 값이다.
        let status = unsafe {
            self.api.get_param(
                listener.raw(),
                QUIC_PARAM_LISTENER_LOCAL_ADDRESS,
                &mut length,
                (&mut address as *mut QuicAddr).cast(),
            )
        };
        if status_failed(status) {
            return None;
        }
        // SAFETY: IPv4 리스너라 msquic 은 sockaddr_in 을 채운다. sin_port 는 두
        // 변형에서 같은 오프셋(2)이다.
        Some(u16::from_be(unsafe { address.ipv4.sin_port }))
    }

    // MARK: - 리스너·연결 콜백

    fn on_listener_event(&self, event: &QuicListenerEvent) -> QuicStatus {
        if event.event_type != QUIC_LISTENER_EVENT_NEW_CONNECTION {
            return QUIC_STATUS_NOT_SUPPORTED;
        }
        let connection = event.new_connection.connection;
        if connection.is_null() {
            return QUIC_STATUS_HANDSHAKE_FAILURE;
        }
        // SAFETY: NEW_CONNECTION 의 Info 는 콜백 동안 유효하다(null 이면 None).
        let remote = unsafe { remote_address(event.new_connection.info) };
        self.accept(Handle::from_raw(connection), remote)
    }

    fn refuse(&self, reason: &str, remote: Option<&str>) {
        self.diagnostics.always(&format!(
            "{{\"event\":\"beamlink_msquic_connection_refused\",\"reason\":\"{reason}\",\"remote\":\"{}\"}}",
            escape_json_string(remote.unwrap_or("unknown"))
        ));
    }

    /*
     * 변경 전 정책 - NEW_CONNECTION 마다 이전 연결을 shutdown 하고 새 연결로 교체했다. 원격 주소는
     *   보지 않았다.
     * 변경 후 정책 - 원격 주소가 사설망·Tailscale·루프백이 아니거나 모르면 거절한다
     *   ([`is_allowed_peer_address`]). 받은 연결은 새 번호로 기존 연결 옆에 둔다. 미인증·전체
     *   연결 상한을 넘으면 거절한다. 거절은 리스너 콜백의 실패 상태로 알린다(msquic 이 그 연결을
     *   닫는다).
     * 변경 이유 - 사용자 결정: 다중 연결, 미인증 접속이 기존 연결을 대체하지 못함, 공인 주소 차단,
     *   동시 연결 자원 상한.
     * 영향 범위 - 모든 QUIC 수락. 같은 망·Tailscale 의 폰 하나는 전과 같이 받는다.
     */
    fn accept(&self, connection: Handle, remote: Option<(String, IpAddr)>) -> QuicStatus {
        let remote_text = remote.as_ref().map(|(text, _)| text.clone());
        if !is_allowed_peer_address(remote.as_ref().map(|(_, ip)| *ip)) {
            self.refuse("address", remote_text.as_deref());
            return QUIC_STATUS_HANDSHAKE_FAILURE;
        }
        let accepted = {
            let _handles = self.read_handles();
            lock(&self.session).accept(connection, remote_text.clone())
        };
        if let Err(rejection) = accepted {
            self.refuse(rejection.as_str(), remote_text.as_deref());
            return QUIC_STATUS_HANDSHAKE_FAILURE;
        }
        // SAFETY: connection 은 이 콜백이 소유권을 받은 새 핸들이고 context 는 self.
        unsafe {
            self.api.set_callback_handler(
                connection.raw(),
                connection_callback as *mut c_void,
                self.context(),
            );
            self.api
                .connection_set_configuration(connection.raw(), self.configuration.raw())
        }
    }

    fn on_connection_event(&self, connection: Handle, event: &QuicConnectionEvent) -> QuicStatus {
        match event.event_type {
            QUIC_CONNECTION_EVENT_CONNECTED => return self.connection_ready(connection),
            QUIC_CONNECTION_EVENT_PEER_STREAM_STARTED => {
                // SAFETY: 이벤트 종류가 PEER_STREAM_STARTED 이므로 그 변형이 유효하다.
                return self
                    .accept_peer_stream(connection, unsafe { event.payload.peer_stream_started });
            }
            QUIC_CONNECTION_EVENT_DATAGRAM_SEND_STATE_CHANGED => {
                // SAFETY: 이벤트 종류에 맞는 변형.
                self.datagram_send_state_changed(unsafe {
                    event.payload.datagram_send_state_changed
                });
            }
            QUIC_CONNECTION_EVENT_SHUTDOWN_INITIATED_BY_TRANSPORT => {
                self.report_shutdown(connection, "transport_shutdown");
            }
            QUIC_CONNECTION_EVENT_SHUTDOWN_INITIATED_BY_PEER => {
                self.report_shutdown(connection, "peer_shutdown");
            }
            QUIC_CONNECTION_EVENT_SHUTDOWN_COMPLETE => {
                // SAFETY: 이벤트 종류에 맞는 변형.
                let flags = unsafe { event.payload.shutdown_complete.flags };
                self.connection_shutdown_complete(connection, flags);
            }
            _ => {}
        }
        QUIC_STATUS_SUCCESS
    }

    fn connection_ready(&self, connection: Handle) -> QuicStatus {
        let adopted = lock(&self.session).connection_ready(connection);
        let Some((id, remote_address)) = adopted else {
            return QUIC_STATUS_SUCCESS;
        };
        self.handlers.connection_accepted(id, remote_address);
        // 터미널 전용 세션은 START_VIDEO 를 보내지 않으므로 영상 스트림은 여기서
        // 열지 않는다. control 만 연다.
        self.open_control_stream(id, connection)
    }

    /// Host 가 연 bidi control 스트림이 송신 우선.
    fn open_control_stream(&self, id: ConnectionId, connection: Handle) -> QuicStatus {
        let mut stream: HQuic = std::ptr::null_mut();
        // SAFETY: CONNECTED 콜백 안의 자기 연결 핸들. 콜백은 연결 워커에서 직렬이라
        // 그 사이 닫히지 않는다.
        let status = unsafe {
            self.api.stream_open(
                connection.raw(),
                QUIC_STREAM_OPEN_FLAG_NONE,
                stream_callback,
                self.context(),
                &mut stream,
            )
        };
        if status_failed(status) {
            return status;
        }
        if stream.is_null() {
            return QUIC_STATUS_HANDSHAKE_FAILURE;
        }
        // SAFETY: 방금 연 스트림.
        let status = unsafe {
            self.api
                .stream_start(stream, QUIC_STREAM_START_FLAG_IMMEDIATE)
        };
        if status_failed(status) {
            // SAFETY: 시작된 적 없는 스트림을 한 번 닫는다.
            unsafe { self.api.stream_close(stream) };
            return status;
        }
        lock(&self.session).register_control_stream(id, Handle::from_raw(stream), true);
        QUIC_STATUS_SUCCESS
    }

    fn accept_peer_stream(
        &self,
        connection: Handle,
        started: ConnectionPeerStreamStarted,
    ) -> QuicStatus {
        if started.stream.is_null() {
            return QUIC_STATUS_HANDSHAKE_FAILURE;
        }
        // SAFETY: PEER_STREAM_STARTED 로 넘어온 스트림, 콜백 동안 유효하다.
        unsafe {
            self.api.set_callback_handler(
                started.stream,
                stream_callback as *mut c_void,
                self.context(),
            )
        };
        // 바로 control 로 보지 않는다 — 업로드 스트림과는 첫 바이트로만 구분된다.
        lock(&self.session).register_peer_stream(connection, Handle::from_raw(started.stream));
        QUIC_STATUS_SUCCESS
    }

    /// 연결마다 첫 종료 알림만, Host 가 놓지 않은 채택 연결만 보고한다.
    fn report_shutdown(&self, connection: Handle, reason: &str) {
        let reported = lock(&self.session).take_shutdown_report(connection);
        if let Some(id) = reported {
            self.handlers.connection_shutdown(id, reason);
        }
    }

    fn connection_shutdown_complete(&self, connection: Handle, flags: u8) {
        let closed = {
            let _handles = self.handles.write().unwrap_or_else(PoisonError::into_inner);
            lock(&self.session).connection_closed(connection)
        };
        if flags & CONNECTION_SHUTDOWN_COMPLETE_APP_CLOSE_IN_PROGRESS == 0 {
            // SAFETY: msquic 이 이 핸들을 더 참조하지 않는 유일한 시점이고, 세션에서
            // 지운 뒤라 앱 스레드도 더는 꺼낼 수 없다.
            unsafe { self.api.connection_close(connection.raw()) };
        }
        // 종료 알림 없이 끝난 채택 연결도 Host 가 상태를 정리할 수 있게 한 번 알린다.
        if let Some(closed) = closed
            && closed.report
        {
            self.handlers
                .connection_shutdown(closed.id, CLOSED_WITHOUT_NOTICE_REASON);
        }
    }

    fn datagram_send_state_changed(&self, changed: ConnectionDatagramSendStateChanged) {
        if changed.state < QUIC_DATAGRAM_SEND_LOST_DISCARDED || changed.client_context.is_null() {
            return;
        }
        let context = changed.client_context as usize;
        if lock(&self.session).sends.unregister(context, true) {
            // SAFETY: 등록돼 있던 주소는 Box::into_raw 로 넘긴 SendContext 이고,
            // 등록 해제가 성공한 지금 한 번만 되찾는다.
            drop(unsafe { Box::from_raw(changed.client_context.cast::<SendContext>()) });
        }
    }

    // MARK: - 스트림 콜백

    fn on_stream_event(&self, stream: Handle, event: &QuicStreamEvent) -> QuicStatus {
        self.diagnostics.verbose(
            "beamlink_msquic_stream_event",
            &[
                ("type", event.event_type.to_string()),
                ("stream", stream.0.to_string()),
            ],
        );
        match event.event_type {
            QUIC_STREAM_EVENT_START_COMPLETE => {
                // SAFETY: 이벤트 종류에 맞는 변형.
                let status = unsafe { event.payload.start_complete.status };
                self.stream_start_completed(stream, status);
            }
            QUIC_STREAM_EVENT_RECEIVE => {
                // SAFETY: 이벤트 종류에 맞는 변형.
                return self.stream_receive(stream, unsafe { event.payload.receive });
            }
            QUIC_STREAM_EVENT_SEND_COMPLETE => {
                // SAFETY: 이벤트 종류에 맞는 변형.
                let context = unsafe { event.payload.send_complete.client_context };
                self.stream_send_complete(context);
            }
            QUIC_STREAM_EVENT_SHUTDOWN_COMPLETE => {
                // SAFETY: 이벤트 종류에 맞는 변형.
                let flags = unsafe { event.payload.shutdown_complete.flags };
                self.stream_shutdown_complete(stream, flags);
            }
            QUIC_STREAM_EVENT_PEER_SEND_ABORTED | QUIC_STREAM_EVENT_PEER_RECEIVE_ABORTED => {
                // 종료만 요청하고 close 는 SHUTDOWN_COMPLETE 에서.
                // SAFETY: 자기 스트림 콜백 안 — 그 사이 닫히지 않는다.
                unsafe {
                    self.api
                        .stream_shutdown(stream.raw(), QUIC_STREAM_SHUTDOWN_FLAG_ABORT, 0)
                };
            }
            _ => {}
        }
        QUIC_STATUS_SUCCESS
    }

    fn stream_start_completed(&self, stream: Handle, status: QuicStatus) {
        let completed = lock(&self.session).stream_start_completed(stream, !status_failed(status));
        if completed.video {
            self.diagnostics
                .status("beamlink_msquic_video_stream_ready", QUIC_STATUS_SUCCESS);
        }
        if completed.file {
            self.diagnostics
                .status("beamlink_msquic_file_stream_ready", QUIC_STATUS_SUCCESS);
        }
        if completed.terminal {
            self.diagnostics
                .status("beamlink_msquic_terminal_stream_ready", QUIC_STATUS_SUCCESS);
        }
    }

    fn stream_receive(&self, stream: Handle, receive: StreamReceive) -> QuicStatus {
        let mut received = Vec::with_capacity(receive.total_buffer_length as usize);
        if !receive.buffers.is_null() {
            for index in 0..receive.buffer_count as usize {
                // SAFETY: Buffers 는 BufferCount 개의 QUIC_BUFFER 배열이고 각 버퍼는
                // Length 바이트를 콜백 동안 읽을 수 있다.
                let buffer = unsafe { *receive.buffers.add(index) };
                if !buffer.buffer.is_null() && buffer.length > 0 {
                    // SAFETY: 위와 같음.
                    received.extend_from_slice(unsafe {
                        std::slice::from_raw_parts(buffer.buffer, buffer.length as usize)
                    });
                }
            }
        }
        self.diagnostics.verbose(
            "beamlink_msquic_stream_bytes_received",
            &[
                ("bytes", received.len().to_string()),
                (
                    "total_buffer_length",
                    receive.total_buffer_length.to_string(),
                ),
                ("buffer_count", receive.buffer_count.to_string()),
                ("flags", receive.flags.to_string()),
                ("stream", stream.0.to_string()),
            ],
        );
        let result = lock(&self.session).receive(stream, &received, &self.diagnostics);
        match result {
            Ok(()) => QUIC_STATUS_SUCCESS,
            Err(error) => {
                self.diagnostics.verbose(
                    "beamlink_msquic_stream_decode_failed",
                    &[("message", error.to_string())],
                );
                QUIC_STATUS_PROTOCOL_ERROR
            }
        }
    }

    fn stream_send_complete(&self, context: *mut c_void) {
        if context.is_null() {
            return;
        }
        if lock(&self.session)
            .sends
            .unregister(context as usize, false)
        {
            // SAFETY: 등록돼 있던 주소는 Box::into_raw 로 넘긴 SendContext 이고,
            // 등록 해제가 성공한 지금 한 번만 되찾는다.
            drop(unsafe { Box::from_raw(context.cast::<SendContext>()) });
        }
    }

    fn stream_shutdown_complete(&self, stream: Handle, flags: u8) {
        {
            let _handles = self.handles.write().unwrap_or_else(PoisonError::into_inner);
            lock(&self.session).stream_closed(stream);
        }
        if flags & STREAM_SHUTDOWN_COMPLETE_APP_CLOSE_IN_PROGRESS == 0 {
            // SAFETY: SHUTDOWN_COMPLETE 는 msquic 이 핸들을 더 참조하지 않는 시점이고,
            // 세션에서 지운 뒤라 앱 스레드도 더는 꺼낼 수 없다.
            unsafe { self.api.stream_close(stream.raw()) };
        }
    }

    // MARK: - 송신

    /// 페이로드 복사본을 컨텍스트로 넘겨 보낸다. 호출자는 `handles` 읽기 잠금을
    /// 쥐고 있어야 한다(`_held` 로 강제).
    fn send_on_stream(
        &self,
        _held: &RwLockReadGuard<'_, ()>,
        connection: ConnectionId,
        stream: Handle,
        bytes: Vec<u8>,
        kind: SendKind,
        operation: &str,
    ) -> Result<(), TransportError> {
        if bytes.len() > u32::MAX as usize {
            return Err(unavailable(format!(
                "{operation}: payload exceeds QUIC buffer size"
            )));
        }
        let context = SendContext::new(bytes);
        let byte_count = context.len();
        let raw = Box::into_raw(context);
        lock(&self.session)
            .sends
            .register(raw as usize, kind, byte_count, connection);
        // SAFETY: stream 은 읽기 잠금 아래 세션에서 꺼낸 살아 있는 핸들이다. 버퍼와
        // 바이트는 raw 가 가리키는 힙에 있고 SEND_COMPLETE 까지 해제하지 않는다.
        let status = unsafe {
            self.api.stream_send(
                stream.raw(),
                (*raw).buffer(),
                QUIC_SEND_FLAG_NONE,
                raw.cast(),
            )
        };
        self.release_on_failure(status, raw, false);
        ensure(status, operation)
    }

    fn release_on_failure(&self, status: QuicStatus, raw: *mut SendContext, datagram: bool) {
        if status_failed(status) && lock(&self.session).sends.unregister(raw as usize, datagram) {
            // SAFETY: 실패한 송신에는 완료 이벤트가 오지 않으므로 여기서 한 번 되찾는다.
            drop(unsafe { Box::from_raw(raw) });
        }
    }

    /// `target` 이 `None` 이면 기본 대상.
    fn send_control(
        &self,
        target: Option<ConnectionId>,
        message: &ControlMessage,
    ) -> Result<(), TransportError> {
        let data = ControlCodec::encode(message)?;
        let handles = self.read_handles();
        let (connection, stream) = {
            let session = lock(&self.session);
            match session.resolve(target) {
                Some(connection) => (Some(connection), session.control_send_target(connection)?),
                None => (None, None),
            }
        };
        let (Some(connection), Some(stream)) = (connection, stream) else {
            self.diagnostics.always(&format!(
                "{{\"event\":\"beamlink_msquic_control_send_no_stream\",\"type\":\"{}\"}}",
                message.message_type.as_str()
            ));
            return Err(unavailable("control stream is not established yet"));
        };
        self.diagnostics.verbose(
            "beamlink_msquic_control_send_start",
            &[
                ("type", message.message_type.as_str().to_string()),
                ("bytes", data.len().to_string()),
            ],
        );
        self.send_on_stream(
            &handles,
            connection,
            stream,
            data,
            SendKind::Stream,
            "MsQuic->StreamSend(control)",
        )
    }

    /// 화면 datagram 은 기본 대상(화면 연결)으로만 간다.
    fn send_datagram_bytes(&self, data: Vec<u8>, label: &str) -> Result<(), TransportError> {
        if data.len() > u32::MAX as usize {
            return Err(unavailable(format!(
                "{label} datagram exceeds QUIC buffer size"
            )));
        }
        let _handles = self.read_handles();
        let (connection, handle) = {
            let session = lock(&self.session);
            session
                .default_target()
                .and_then(|target| session.handle_of(target).map(|handle| (target, handle)))
                .ok_or_else(|| unavailable("connection is not established yet"))?
        };
        let context = SendContext::new(data);
        let raw = Box::into_raw(context);
        lock(&self.session)
            .sends
            .register(raw as usize, SendKind::Datagram, 0, connection);
        // SAFETY: handle 은 읽기 잠금 아래 세션에서 꺼낸 살아 있는 연결 핸들이다.
        // 버퍼는 datagram 최종 상태 알림까지 해제하지 않는다.
        let status = unsafe {
            self.api.datagram_send(
                handle.raw(),
                (*raw).buffer(),
                QUIC_SEND_FLAG_NONE,
                raw.cast(),
            )
        };
        self.release_on_failure(status, raw, true);
        ensure(status, &format!("MsQuic->DatagramSend({label})"))
    }

    fn send_video_datagram(&self, datagram: &VideoDatagram) -> Result<(), TransportError> {
        let data = datagram.encode();
        let byte_count = data.len();
        self.send_datagram_bytes(data, "video")?;
        let frame_count = {
            let mut session = lock(&self.session);
            let header = &datagram.header;
            if header.flags.contains(DatagramFlags::FRAME_START) || header.chunk_index == 0 {
                session.sent_video_frames += 1;
            }
            session.sent_video_frames
        };
        let header = &datagram.header;
        self.diagnostics.verbose(
            "beamlink_msquic_video_datagram_sent",
            &[
                ("frame_count", frame_count.to_string()),
                ("frame_id", header.frame_id.to_string()),
                ("chunk_index", header.chunk_index.to_string()),
                ("chunk_count", header.chunk_count.to_string()),
                ("bytes", byte_count.to_string()),
            ],
        );
        Ok(())
    }

    /// 20B 헤더 + payload 를 datagram 으로.
    fn send_audio_datagram(&self, datagram: &AudioDatagram) -> Result<(), TransportError> {
        let data = datagram.encode();
        let byte_count = data.len();
        self.send_datagram_bytes(data, "audio")?;
        let packet_count = {
            let mut session = lock(&self.session);
            session.sent_audio_packets += 1;
            session.sent_audio_packets
        };
        self.diagnostics.verbose(
            "beamlink_msquic_audio_datagram_sent",
            &[
                ("packet_count", packet_count.to_string()),
                ("packet_id", datagram.header.packet_id.to_string()),
                ("timestamp_us", datagram.header.timestamp_us.to_string()),
                ("bytes", byte_count.to_string()),
            ],
        );
        Ok(())
    }

    // MARK: - video

    /// 실패해도 연결을 죽이지 않고 진단만 남긴다(Swift 와 같이 Ok 반환). 기본 대상.
    fn open_video_stream(&self) -> Result<(), TransportError> {
        let handles = self.read_handles();
        let (id, connection) = {
            let session = lock(&self.session);
            let id = session
                .default_target()
                .ok_or_else(|| unavailable("connection is not established yet"))?;
            let Some(connection) = session.video_open_target(id)? else {
                return Ok(());
            };
            (id, connection)
        };
        let mut stream: HQuic = std::ptr::null_mut();
        // SAFETY: connection 은 읽기 잠금 아래 세션에서 꺼낸 살아 있는 핸들이다.
        let status = unsafe {
            self.api.stream_open(
                connection.raw(),
                QUIC_STREAM_OPEN_FLAG_UNIDIRECTIONAL,
                stream_callback,
                self.context(),
                &mut stream,
            )
        };
        if status_failed(status) || stream.is_null() {
            self.diagnostics
                .status("beamlink_msquic_video_stream_open_failed", status);
            return Ok(());
        }
        let priority: u16 = VIDEO_STREAM_PRIORITY;
        // SAFETY: 방금 연 스트림, priority 는 2바이트 지역 값.
        let priority_status = unsafe {
            self.api.set_param(
                stream,
                QUIC_PARAM_STREAM_PRIORITY,
                std::mem::size_of::<u16>() as u32,
                (&priority as *const u16).cast(),
            )
        };
        if status_failed(priority_status) {
            self.diagnostics.status(
                "beamlink_msquic_video_stream_priority_failed",
                priority_status,
            );
        }
        let stream = Handle::from_raw(stream);
        lock(&self.session).adopt_video_stream(id, stream, false);
        // SAFETY: 방금 연 스트림.
        let status = unsafe {
            self.api
                .stream_start(stream.raw(), QUIC_STREAM_START_FLAG_IMMEDIATE)
        };
        if status_failed(status) {
            self.diagnostics
                .status("beamlink_msquic_video_stream_start_failed", status);
            lock(&self.session).video_start_failed(id, stream);
            drop(handles);
            // SAFETY: 시작된 적 없는 스트림을 한 번 닫는다(읽기 잠금은 놓은 뒤).
            unsafe { self.api.stream_close(stream.raw()) };
            return Ok(());
        }
        if status == QUIC_STATUS_SUCCESS {
            lock(&self.session).video_started_synchronously(id, stream);
        }
        // 보통은 PENDING — START_COMPLETE 가 와야 쓸 수 있다.
        self.diagnostics
            .status("beamlink_msquic_video_stream_opened", status);
        Ok(())
    }

    fn send_video_frame(&self, frame: &VideoStreamFrame) -> Result<(), TransportError> {
        let handles = self.read_handles();
        let (id, stream) = {
            let session = lock(&self.session);
            let id = session
                .default_target()
                .ok_or_else(|| unavailable("video stream is not ready yet"))?;
            (id, session.video_send_target(id)?)
        };
        self.send_on_stream(
            &handles,
            id,
            stream,
            frame.encode(),
            SendKind::Stream,
            "MsQuic->StreamSend(video)",
        )
    }

    // MARK: - file

    fn open_file_stream(&self) -> Result<(), TransportError> {
        let handles = self.read_handles();
        let (id, connection) = {
            let session = lock(&self.session);
            let id = session
                .default_target()
                .ok_or_else(|| unavailable("connection is not established yet"))?;
            (id, session.file_open_target(id)?)
        };
        let mut stream: HQuic = std::ptr::null_mut();
        // SAFETY: connection 은 읽기 잠금 아래 세션에서 꺼낸 살아 있는 핸들이다.
        let status = unsafe {
            self.api.stream_open(
                connection.raw(),
                QUIC_STREAM_OPEN_FLAG_NONE,
                stream_callback,
                self.context(),
                &mut stream,
            )
        };
        if status_failed(status) {
            return Err(unavailable(format!(
                "MsQuic->StreamOpen(file) failed: {}",
                status_hex(status)
            )));
        }
        if stream.is_null() {
            return Err(unavailable("StreamOpen(file) returned a nil stream"));
        }
        let stream = Handle::from_raw(stream);
        // 시작 전에 채택: START_COMPLETE 가 StreamStart 직후 워커에서 올 수 있다.
        lock(&self.session).adopt_file_stream(id, stream);
        // SAFETY: 방금 연 스트림.
        let status = unsafe {
            self.api
                .stream_start(stream.raw(), QUIC_STREAM_START_FLAG_IMMEDIATE)
        };
        if status_failed(status) {
            lock(&self.session).file_start_failed(id, stream);
            drop(handles);
            // SAFETY: 시작된 적 없는 스트림을 한 번 닫는다(읽기 잠금은 놓은 뒤).
            unsafe { self.api.stream_close(stream.raw()) };
            return Err(unavailable(format!(
                "MsQuic->StreamStart(file) failed: {}",
                status_hex(status)
            )));
        }
        if status == QUIC_STATUS_SUCCESS {
            lock(&self.session).file_started_synchronously(id, stream);
        }
        Ok(())
    }

    fn send_channel_tag(&self, tag: u8) -> Result<(), TransportError> {
        let handles = self.read_handles();
        let (id, stream) = {
            let session = lock(&self.session);
            let id = session
                .default_target()
                .ok_or_else(|| unavailable("file stream is not open"))?;
            (id, session.file_tag_target(id)?)
        };
        self.send_on_stream(
            &handles,
            id,
            stream,
            vec![tag],
            SendKind::Stream,
            "MsQuic->StreamSend(file_tag)",
        )
    }

    /// 미완료 파일 송신을 연결당 8개로 묶는다 — 취소 응답성과 Host 메모리가 파일 크기와
    /// 무관해진다. 대기 중에는 잠금을 쥐지 않아 폴 루프가 취소를 받을 수 있다.
    fn send_file_chunk(&self, chunk: &FileChunk) -> Result<(), TransportError> {
        let mut data = Some(chunk.encode());
        loop {
            {
                let handles = self.read_handles();
                let slot = {
                    let session = lock(&self.session);
                    let id = session
                        .default_target()
                        .ok_or_else(|| unavailable("file stream is not ready yet"))?;
                    session.file_send_slot(id)?.map(|stream| (id, stream))
                };
                if let Some((id, stream)) = slot {
                    let bytes = data.take().expect("sent once");
                    return self.send_on_stream(
                        &handles,
                        id,
                        stream,
                        bytes,
                        SendKind::File,
                        "MsQuic->StreamSend(file)",
                    );
                }
            }
            std::thread::sleep(FILE_SLOT_POLL);
        }
    }

    fn wait_for_file_sends_drained(
        &self,
        timeout: Duration,
        is_cancelled: impl Fn() -> bool,
    ) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if is_cancelled() {
                return false;
            }
            let pending = {
                let session = lock(&self.session);
                session
                    .default_target()
                    .map_or(0, |target| session.sends.pending_file_sends(target))
            };
            if pending == 0 {
                return true;
            }
            std::thread::sleep(FILE_SLOT_POLL);
        }
        false
    }

    fn close_file_stream(&self) {
        let _handles = self.read_handles();
        let stream = {
            let mut session = lock(&self.session);
            session
                .default_target()
                .and_then(|target| session.take_file_stream(target))
        };
        if let Some(stream) = stream {
            // SAFETY: 읽기 잠금 아래 세션에서 꺼낸 살아 있는 핸들. abort 는 queued
            // 바이트를 버리고, close 는 SHUTDOWN_COMPLETE 에서 한다.
            unsafe {
                self.api
                    .stream_shutdown(stream.raw(), QUIC_STREAM_SHUTDOWN_FLAG_ABORT, 0)
            };
        }
    }

    // MARK: - terminal

    fn open_terminal_stream(&self, target: Option<ConnectionId>) -> Result<(), TransportError> {
        let handles = self.read_handles();
        let (id, connection) = {
            let mut session = lock(&self.session);
            let id = session
                .resolve(target)
                .ok_or_else(|| unavailable("connection is not established yet"))?;
            let Some(connection) = session.begin_terminal_open(id)? else {
                return Ok(());
            };
            (id, connection)
        };
        let mut stream: HQuic = std::ptr::null_mut();
        // SAFETY: connection 은 읽기 잠금 아래 세션에서 꺼낸 살아 있는 핸들이다.
        let status = unsafe {
            self.api.stream_open(
                connection.raw(),
                QUIC_STREAM_OPEN_FLAG_NONE,
                stream_callback,
                self.context(),
                &mut stream,
            )
        };
        if status_failed(status) || stream.is_null() {
            lock(&self.session).end_terminal_open(id);
            return Err(if status_failed(status) {
                unavailable(format!(
                    "MsQuic->StreamOpen(terminal) failed: {}",
                    status_hex(status)
                ))
            } else {
                unavailable("StreamOpen(terminal) returned a nil stream")
            });
        }
        let stream = Handle::from_raw(stream);
        lock(&self.session).adopt_terminal_stream(id, stream);
        // SAFETY: 방금 연 스트림.
        let status = unsafe {
            self.api
                .stream_start(stream.raw(), QUIC_STREAM_START_FLAG_IMMEDIATE)
        };
        if status_failed(status) {
            {
                let mut session = lock(&self.session);
                session.terminal_start_failed(id, stream);
                session.end_terminal_open(id);
            }
            drop(handles);
            // SAFETY: 시작된 적 없는 스트림을 한 번 닫는다(읽기 잠금은 놓은 뒤).
            unsafe { self.api.stream_close(stream.raw()) };
            return Err(unavailable(format!(
                "MsQuic->StreamStart(terminal) failed: {}",
                status_hex(status)
            )));
        }
        let mut session = lock(&self.session);
        if status == QUIC_STATUS_SUCCESS {
            session.terminal_started_synchronously(id, stream);
        }
        session.end_terminal_open(id);
        Ok(())
    }

    /// 0x03 태그는 스트림당 1회. 전용 잠금으로 태그·프레임의 호출 순서 =
    /// StreamSend 순서를 보장한다.
    fn send_terminal_channel_tag(
        &self,
        target: Option<ConnectionId>,
    ) -> Result<(), TransportError> {
        let _order = lock(&self.terminal_send_lock);
        let handles = self.read_handles();
        let (id, stream) = {
            let session = lock(&self.session);
            let id = session
                .resolve(target)
                .ok_or_else(|| unavailable("terminal stream is not open"))?;
            let Some(stream) = session.terminal_tag_target(id)? else {
                return Ok(());
            };
            (id, stream)
        };
        self.send_on_stream(
            &handles,
            id,
            stream,
            vec![TERMINAL_CHANNEL_TAG],
            SendKind::Stream,
            "MsQuic->StreamSend(terminal_tag)",
        )?;
        lock(&self.session).mark_terminal_tagged(id, stream);
        Ok(())
    }

    fn send_terminal_frame(
        &self,
        target: Option<ConnectionId>,
        frame: &TerminalStreamFrame,
    ) -> Result<(), TransportError> {
        let _order = lock(&self.terminal_send_lock);
        let handles = self.read_handles();
        let (id, stream) = {
            let session = lock(&self.session);
            let id = session
                .resolve(target)
                .ok_or_else(|| unavailable("terminal stream is not ready yet"))?;
            (id, session.terminal_frame_target(id)?)
        };
        self.send_on_stream(
            &handles,
            id,
            stream,
            frame.encode(),
            SendKind::Terminal,
            "MsQuic->StreamSend(terminal)",
        )
    }

    fn close_terminal_stream(&self, target: Option<ConnectionId>) {
        let _handles = self.read_handles();
        let stream = {
            let mut session = lock(&self.session);
            session
                .resolve(target)
                .and_then(|id| session.take_terminal_stream(id))
        };
        if let Some(stream) = stream {
            // SAFETY: 읽기 잠금 아래 세션에서 꺼낸 살아 있는 핸들. close 는
            // SHUTDOWN_COMPLETE 에서 한다.
            unsafe {
                self.api
                    .stream_shutdown(stream.raw(), QUIC_STREAM_SHUTDOWN_FLAG_ABORT, 0)
            };
        }
    }

    // MARK: - 연결 정리

    /// DISCONNECT 수신·Host 주도 종료: 그 연결의 세션만 버리고 silent shutdown(0x1).
    /// 리스너와 다른 연결은 그대로.
    fn release_connection(&self, connection: ConnectionId) {
        let _handles = self.read_handles();
        let released = lock(&self.session).release_connection(connection);
        if let Some(released) = released {
            // SAFETY: 읽기 잠금 아래 세션에서 꺼낸 살아 있는 핸들. Shutdown 은 시작만.
            unsafe {
                self.api.connection_shutdown(
                    released.raw(),
                    QUIC_CONNECTION_SHUTDOWN_FLAG_SILENT,
                    0,
                )
            };
        }
    }

    /*
     * 변경 전 정책 - DISCONNECT 를 보낼 때 잡은 "연결 번호표"가 grace 뒤에도 현재 연결과 같을 때만
     *   끊었다(현재 연결은 하나였다).
     * 변경 후 정책 - 끊을 연결을 [`ConnectionId`] 로 정한다. 번호는 다시 쓰이지 않으므로 grace 안에
     *   붙은 새 연결(같은 핸들 값 재사용 포함)은 절대 끊기지 않고, 다른 연결도 그대로다.
     * 변경 이유 - 다중 연결: 끊을 대상이 "현재 연결"이 아니라 특정 연결이다.
     * 영향 범위 - Host 주도 끊기(로컬 입력 감지·인증 거절·차단·해제). 연결이 하나면 동작은 같다.
     */
    /// Host 주도 종료: DISCONNECT 를 보내고 grace 뒤 그 연결만 닫는다. Swift 는 여기서
    /// ConnectionClose 를 바로 불렀지만(SHUTDOWN_COMPLETE 의 Close 와 이중 Close 위험), 같은
    /// 효과의 silent shutdown 만 시작하고 close 는 SHUTDOWN_COMPLETE 에 맡긴다.
    fn disconnect_later(native: &Arc<Self>, connection: ConnectionId, reason: &str) {
        let message = ControlMessage {
            reason: Some(reason.to_string()),
            ..ControlMessage::new(ControlMessageType::Disconnect)
        };
        let _ = native.send_control(Some(connection), &message);
        let native = Arc::clone(native);
        std::thread::spawn(move || {
            std::thread::sleep(DISCONNECT_GRACE);
            native.release_connection(connection);
        });
    }

    fn reply_protocol_version_mismatch(&self, connection: ConnectionId, client_version: u16) {
        let sent = {
            let handles = self.read_handles();
            let stream = lock(&self.session).control_stream(connection);
            if let Some(stream) = stream {
                let data =
                    ControlCodec::encode_version_mismatch_error(client_version, PROTOCOL_VERSION);
                let _ = self.send_on_stream(
                    &handles,
                    connection,
                    stream,
                    data,
                    SendKind::Stream,
                    "MsQuic->StreamSend(control)",
                );
            }
            stream.is_some()
        };
        if sent {
            std::thread::sleep(VERSION_MISMATCH_GRACE);
        }
        if lock(&self.session).mark_shutdown_reported(connection) {
            self.handlers
                .connection_shutdown(connection, "protocol_version_mismatch");
        }
    }

    /// 서버 종료. registration close 가 모든 연결의 SHUTDOWN_COMPLETE(=Close)
    /// 까지 기다리므로, 반환 뒤에는 콜백이 오지 않는다.
    fn close(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        {
            let _handles = self.read_handles();
            let connections = lock(&self.session).close_all();
            for connection in connections {
                // SAFETY: 읽기 잠금 아래 세션에서 꺼낸 살아 있는 핸들. 열린 스트림도
                // 함께 닫히고, 각 핸들 close 는 SHUTDOWN_COMPLETE 에서 한다.
                unsafe {
                    self.api.connection_shutdown(
                        connection.raw(),
                        QUIC_CONNECTION_SHUTDOWN_FLAG_SILENT,
                        0,
                    )
                };
            }
        }
        let listeners: Vec<Handle> = lock(&self.listeners).drain(..).collect();
        for listener in listeners {
            // SAFETY: 우리가 연 리스너를 콜백 밖에서 한 번 닫는다.
            unsafe { self.api.listener_close(listener.raw()) };
        }
        // SAFETY: 리스너가 모두 닫혔고 configuration·registration 은 한 번만 닫는다.
        // RegistrationClose 는 남은 연결이 다 닫힐 때까지 기다린다.
        unsafe {
            self.api.configuration_close(self.configuration.raw());
            self.api.registration_close(self.registration.raw());
        }
        self.credentials.remove();
    }
}

impl Drop for Native {
    fn drop(&mut self) {
        self.close();
    }
}

/// 콜백 안의 패닉이 C 경계를 넘지 않게 막는다.
fn guarded(body: impl FnOnce() -> QuicStatus) -> QuicStatus {
    catch_unwind(AssertUnwindSafe(body)).unwrap_or(QUIC_STATUS_INTERNAL_ERROR)
}

unsafe extern "C" fn listener_callback(
    _listener: HQuic,
    context: *mut c_void,
    event: *mut QuicListenerEvent,
) -> QuicStatus {
    if context.is_null() || event.is_null() {
        return QUIC_STATUS_INVALID_PARAMETER;
    }
    // SAFETY: context 는 ListenerOpen 에 넘긴 Native 주소로, close() 가 리스너를
    // 닫기 전까지 살아 있다. event 는 msquic 이 콜백 동안 보장한다.
    let (native, event) = unsafe { (&*context.cast::<Native>(), &*event) };
    guarded(|| native.on_listener_event(event))
}

unsafe extern "C" fn connection_callback(
    connection: HQuic,
    context: *mut c_void,
    event: *mut QuicConnectionEvent,
) -> QuicStatus {
    if context.is_null() || event.is_null() {
        return QUIC_STATUS_INVALID_PARAMETER;
    }
    // SAFETY: context 는 SetCallbackHandler 에 넘긴 Native 주소로, registration 이
    // 닫힐 때(모든 연결 close 뒤)까지 살아 있다. event 는 콜백 동안 유효하다.
    let (native, event) = unsafe { (&*context.cast::<Native>(), &*event) };
    guarded(|| native.on_connection_event(Handle::from_raw(connection), event))
}

unsafe extern "C" fn stream_callback(
    stream: HQuic,
    context: *mut c_void,
    event: *mut QuicStreamEvent,
) -> QuicStatus {
    if context.is_null() || event.is_null() {
        return QUIC_STATUS_INVALID_PARAMETER;
    }
    // SAFETY: 위와 같음 — 스트림은 연결보다 먼저 닫힌다.
    let (native, event) = unsafe { (&*context.cast::<Native>(), &*event) };
    guarded(|| native.on_stream_event(Handle::from_raw(stream), event))
}

fn ipv4_address(address: Ipv4Addr, port: u16) -> QuicAddr {
    // SAFETY: QuicAddr 는 모든 비트가 0 인 값이 유효한 POD union 이다.
    let mut quic_address: QuicAddr = unsafe { std::mem::zeroed() };
    quic_address.ipv4 = libc::sockaddr_in {
        sin_len: std::mem::size_of::<libc::sockaddr_in>() as u8,
        sin_family: libc::AF_INET as libc::sa_family_t,
        sin_port: port.to_be(),
        sin_addr: libc::in_addr {
            s_addr: u32::from(address).to_be(),
        },
        sin_zero: [0; 8],
    };
    quic_address
}

/// Swift `remoteAddressString`(`a.b.c.d:port` 또는 `[v6]:port`)와 그 IP.
///
/// # Safety
/// `info` 는 null 이거나 유효한 `QUIC_NEW_CONNECTION_INFO` 여야 한다.
unsafe fn remote_address(info: *const QuicNewConnectionInfo) -> Option<(String, IpAddr)> {
    if info.is_null() {
        return None;
    }
    // SAFETY: 함수 계약.
    let remote = unsafe { (*info).remote_address };
    if remote.is_null() {
        return None;
    }
    // SAFETY: RemoteAddress 는 콜백 동안 유효한 QUIC_ADDR 이고, sa_family 로 변형을 고른다.
    unsafe {
        match i32::from((*remote).ip.sa_family) {
            libc::AF_INET => {
                let ipv4 = (*remote).ipv4;
                let ip = Ipv4Addr::from(u32::from_be(ipv4.sin_addr.s_addr));
                Some((
                    format!("{ip}:{}", u16::from_be(ipv4.sin_port)),
                    IpAddr::V4(ip),
                ))
            }
            libc::AF_INET6 => {
                let ipv6 = (*remote).ipv6;
                let ip = Ipv6Addr::from(ipv6.sin6_addr.s6_addr);
                Some((
                    format!("[{ip}]:{}", u16::from_be(ipv6.sin6_port)),
                    IpAddr::V6(ip),
                ))
            }
            _ => None,
        }
    }
}
