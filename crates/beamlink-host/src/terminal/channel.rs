//! Host 쪽 터미널 배선 — Swift `Sources/BeamLinkHost/
//! TerminalSessionState.swift` 와 `main.swift` 의 `handleTerminalControl`(직렬 큐)을 옮겼다.
//!
//! - 첫 TERMINAL_* 에서 런타임을 lazy 기동한다(감독자 + 브리지는 Host 수명 동안 하나).
//! - 메시지는 자기 직렬 스레드에서 처리한다 — 런타임 기동(최대 20초)·fence 대기가 폴 루프를
//!   막지 않고, 명령 순서는 그대로다.
//! - 메시지마다 전송을 현재 세션으로 다시 잇고, 데몬 링크가 끊겼으면 그때 다시 붙는다
//!   (`runtime_link_restarted` 로 attach 캐시를 비운다).
//! - 터미널 범위 다운로드 루트는 같은 브리지가 런타임 cwd 로 푼다.

use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant};

use beamlink_protocol::{ControlMessage, Json, TerminalStreamFrame};
use beamlink_quic::{ConnectionId, MsQuicServer, TransportError};

use super::bridge::{
    AppCallHandler, BridgeConfig, HostToolError, TerminalBridge, TerminalHostTools,
    TerminalSessionTransport, WebUrls, terminal_response,
};
use super::connect::{
    ChildProcessConnector, DaemonLauncher, DaemonSocketConnector, LegacyLaunchAgent,
    RuntimeBinarySearch,
};
use super::json::JsonObject;
use super::paths::resolve_existing_download_path;
use super::runtime::{RuntimeConnector, RuntimeDiagnostics, RuntimeSupervisor};
use crate::clock::Clock;
use crate::events::HostEvent;
use crate::files::{TerminalRootError, TerminalRootResolver, TerminalRootResult};
use crate::seams::{SharedEventSink, TerminalHooks, TerminalLink, emit_shared};

/// 0x03 스트림이 열리기를 기다리는 최대 시간.
pub const TERMINAL_STREAM_READY_TIMEOUT: Duration = Duration::from_secs(5);

/// QUIC 서버의 터미널 표면(beamlink-quic [`MsQuicServer`] 의 부분집합).
///
/// `*_on` 메서드는 연결을 고른다(`None` = 연결 번호 없는 옛 단일 연결). 기본 구현은 옛
/// 메서드로 위임한다(연결 하나를 가정한 시험 서버용).
pub trait TerminalStreamTransport: Send + Sync {
    fn send_control(&self, message: &ControlMessage) -> Result<(), TransportError>;
    fn open_terminal_stream(&self) -> Result<(), TransportError>;
    fn is_terminal_stream_ready(&self) -> bool;
    /// 0x03 태그(스트림당 한 번은 서버가 보장한다).
    fn send_terminal_channel_tag(&self) -> Result<(), TransportError>;
    fn send_terminal_frame(&self, frame: &TerminalStreamFrame) -> Result<(), TransportError>;
    fn terminal_frame_bytes_in_flight(&self) -> usize;

    fn send_control_on(
        &self,
        connection: Option<ConnectionId>,
        message: &ControlMessage,
    ) -> Result<(), TransportError> {
        let _ = connection;
        self.send_control(message)
    }
    fn open_terminal_stream_on(
        &self,
        connection: Option<ConnectionId>,
    ) -> Result<(), TransportError> {
        let _ = connection;
        self.open_terminal_stream()
    }
    fn is_terminal_stream_ready_on(&self, connection: Option<ConnectionId>) -> bool {
        let _ = connection;
        self.is_terminal_stream_ready()
    }
    fn send_terminal_channel_tag_on(
        &self,
        connection: Option<ConnectionId>,
    ) -> Result<(), TransportError> {
        let _ = connection;
        self.send_terminal_channel_tag()
    }
    fn send_terminal_frame_on(
        &self,
        connection: Option<ConnectionId>,
        frame: &TerminalStreamFrame,
    ) -> Result<(), TransportError> {
        let _ = connection;
        self.send_terminal_frame(frame)
    }
    fn terminal_frame_bytes_in_flight_on(&self, connection: Option<ConnectionId>) -> usize {
        let _ = connection;
        self.terminal_frame_bytes_in_flight()
    }
}

impl TerminalStreamTransport for MsQuicServer {
    fn send_control(&self, message: &ControlMessage) -> Result<(), TransportError> {
        beamlink_quic::BeamLinkTransport::send_control(self, message)
    }

    fn open_terminal_stream(&self) -> Result<(), TransportError> {
        MsQuicServer::open_terminal_stream(self)
    }

    fn is_terminal_stream_ready(&self) -> bool {
        MsQuicServer::is_terminal_stream_ready(self)
    }

    fn send_terminal_channel_tag(&self) -> Result<(), TransportError> {
        MsQuicServer::send_terminal_channel_tag(self)
    }

    fn send_terminal_frame(&self, frame: &TerminalStreamFrame) -> Result<(), TransportError> {
        MsQuicServer::send_terminal_frame(self, frame)
    }

    fn terminal_frame_bytes_in_flight(&self) -> usize {
        MsQuicServer::terminal_frame_bytes_in_flight(self)
    }

    fn send_control_on(
        &self,
        connection: Option<ConnectionId>,
        message: &ControlMessage,
    ) -> Result<(), TransportError> {
        match connection {
            Some(connection) => {
                beamlink_quic::BeamLinkTransport::send_control_to(self, connection, message)
            }
            None => beamlink_quic::BeamLinkTransport::send_control(self, message),
        }
    }

    fn open_terminal_stream_on(
        &self,
        connection: Option<ConnectionId>,
    ) -> Result<(), TransportError> {
        match connection {
            Some(connection) => MsQuicServer::open_terminal_stream_on(self, connection),
            None => MsQuicServer::open_terminal_stream(self),
        }
    }

    fn is_terminal_stream_ready_on(&self, connection: Option<ConnectionId>) -> bool {
        match connection {
            Some(connection) => MsQuicServer::is_terminal_stream_ready_on(self, connection),
            None => MsQuicServer::is_terminal_stream_ready(self),
        }
    }

    fn send_terminal_channel_tag_on(
        &self,
        connection: Option<ConnectionId>,
    ) -> Result<(), TransportError> {
        match connection {
            Some(connection) => MsQuicServer::send_terminal_channel_tag_on(self, connection),
            None => MsQuicServer::send_terminal_channel_tag(self),
        }
    }

    fn send_terminal_frame_on(
        &self,
        connection: Option<ConnectionId>,
        frame: &TerminalStreamFrame,
    ) -> Result<(), TransportError> {
        match connection {
            Some(connection) => MsQuicServer::send_terminal_frame_on(self, connection, frame),
            None => MsQuicServer::send_terminal_frame(self, frame),
        }
    }

    fn terminal_frame_bytes_in_flight_on(&self, connection: Option<ConnectionId>) -> usize {
        match connection {
            Some(connection) => MsQuicServer::terminal_frame_bytes_in_flight_on(self, connection),
            None => MsQuicServer::terminal_frame_bytes_in_flight(self),
        }
    }
}

/// 브리지용 QUIC 어댑터(Swift `MsQuicTerminalTransport`). 연결마다 새로 만든다 — 끝난 세션
/// 판정은 이 어댑터의 정체성으로 한다. `connection` 이 있으면 그 연결로만 보낸다.
pub struct QuicTerminalTransport {
    server: Arc<dyn TerminalStreamTransport>,
    connection: Option<ConnectionId>,
}

impl QuicTerminalTransport {
    /// 연결 번호 없는 옛 단일 연결 어댑터.
    pub fn new(server: Arc<dyn TerminalStreamTransport>) -> Self {
        Self {
            server,
            connection: None,
        }
    }

    /// 연결 `connection` 하나의 어댑터.
    pub fn for_connection(
        server: Arc<dyn TerminalStreamTransport>,
        connection: Option<ConnectionId>,
    ) -> Self {
        Self { server, connection }
    }
}

impl TerminalSessionTransport for QuicTerminalTransport {
    fn send_control(&self, message: &ControlMessage) -> Result<(), String> {
        self.server
            .send_control_on(self.connection, message)
            .map_err(|error| error.to_string())
    }

    /// 열기와 태그는 서버가 스트림당 한 번으로 보장한다. 여기서는 ready 를 실제로 5초까지
    /// 기다린 뒤 태그를 확인한다.
    fn open_terminal_frame_stream(&self) -> Result<(), String> {
        let connection = self.connection;
        if !self.server.is_terminal_stream_ready_on(connection) {
            self.server
                .open_terminal_stream_on(connection)
                .map_err(|error| error.to_string())?;
            let deadline = Instant::now() + TERMINAL_STREAM_READY_TIMEOUT;
            while !self.server.is_terminal_stream_ready_on(connection) && Instant::now() < deadline
            {
                thread::sleep(Duration::from_millis(5));
            }
            if !self.server.is_terminal_stream_ready_on(connection) {
                return Err(TransportError::MsquicUnavailable(
                    "terminal stream did not become ready".into(),
                )
                .to_string());
            }
        }
        self.server
            .send_terminal_channel_tag_on(connection)
            .map_err(|error| error.to_string())
    }

    fn send_terminal_frame(&self, frame: &TerminalStreamFrame) -> Result<(), String> {
        self.server
            .send_terminal_frame_on(self.connection, frame)
            .map_err(|error| error.to_string())
    }

    fn terminal_frame_bytes_in_flight(&self) -> usize {
        self.server
            .terminal_frame_bytes_in_flight_on(self.connection)
    }
}

/// 감독자를 만들 때마다 새로 받는 링크 방법들.
pub type ConnectorFactory = Arc<dyn Fn() -> Vec<Box<dyn RuntimeConnector>> + Send + Sync>;

/// 실사용 링크 방법(Swift `start()`): 명시 바이너리면 자식 모드만, 아니면 데몬 소켓 → 자식
/// 폴백.
/// `legacy_agent` 는 실사용 상태 폴더일 때만 넣는다(`connect::legacy_agent_for`).
pub fn standard_connectors(
    state_directory: PathBuf,
    socket_path: PathBuf,
    binary: RuntimeBinarySearch,
    launcher: Arc<dyn DaemonLauncher>,
    legacy_agent: Option<Arc<dyn LegacyLaunchAgent>>,
) -> ConnectorFactory {
    Arc::new(move || {
        let child: Box<dyn RuntimeConnector> = Box::new(ChildProcessConnector {
            state_directory: state_directory.clone(),
            binary: binary.clone(),
        });
        if binary.uses_explicit_binary() {
            return vec![child];
        }
        let daemon: Box<dyn RuntimeConnector> = Box::new(DaemonSocketConnector {
            state_directory: state_directory.clone(),
            socket_path: socket_path.clone(),
            socket_timeout: super::connect::DAEMON_SOCKET_TIMEOUT,
            launcher: Box::new(SharedLauncher(Arc::clone(&launcher))),
            legacy_agent: legacy_agent.clone(),
        });
        vec![daemon, child]
    })
}

struct SharedLauncher(Arc<dyn DaemonLauncher>);

impl DaemonLauncher for SharedLauncher {
    fn launch(
        &self,
        state_directory: &std::path::Path,
        socket_path: &std::path::Path,
    ) -> Result<Box<dyn super::connect::LaunchedDaemon>, super::runtime::RuntimeError> {
        self.0.launch(state_directory, socket_path)
    }
}

/// [`TerminalChannel`] 설정.
#[derive(Clone)]
pub struct TerminalChannelConfig {
    pub connectors: ConnectorFactory,
    pub request_timeout: Duration,
    pub home_directory: String,
    pub clock: Arc<dyn Clock>,
    pub tools: Option<Arc<dyn TerminalHostTools>>,
    /// `beamlink_terminal_runtime_start_failed` 로그 출구.
    pub events: Option<SharedEventSink>,
    pub diagnostics: RuntimeDiagnostics,
    pub drain_poll_interval: Duration,
    /// 원격 워크스페이스 모드가 붙을 런타임 gui.sock([`BridgeConfig::gui_socket`]).
    pub gui_socket: Option<PathBuf>,
    /// `app.call` 을 넘길 부모 앱([`BridgeConfig::app_calls`]).
    pub app_calls: Option<Arc<dyn AppCallHandler>>,
    /// 이 Mac 의 웹 접속 주소([`BridgeConfig::web_urls`]).
    pub web_urls: WebUrls,
}

/// 직렬 큐의 일. 링크가 `None` 이면 연결 번호 없는 옛 단일 연결.
enum Job {
    TookOver(Option<TerminalLink>),
    Handle(Option<TerminalLink>, Box<ControlMessage>),
    /// 연결 하나가 끝났다(같은 연결의 앞선 일 뒤에 처리한다).
    Ended(TerminalLink),
    Flush(Sender<()>),
}

struct ChannelState {
    supervisor: Option<Arc<RuntimeSupervisor>>,
    bridge: Option<TerminalBridge>,
    current: Option<Arc<dyn TerminalSessionTransport>>,
}

struct ChannelInner {
    config: TerminalChannelConfig,
    server: Arc<dyn TerminalStreamTransport>,
    state: Mutex<ChannelState>,
    jobs: Mutex<Sender<Job>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 한 Host 의 터미널 채널. [`TerminalHooks`](세션 코어)와 [`TerminalRootResolver`](파일
/// 다운로드)를 함께 맡는다. 복제본끼리 같은 런타임·브리지를 쓴다.
#[derive(Clone)]
pub struct TerminalChannel {
    inner: Arc<ChannelInner>,
}

impl TerminalChannel {
    pub fn new(server: Arc<dyn TerminalStreamTransport>, config: TerminalChannelConfig) -> Self {
        let (sender, receiver) = mpsc::channel::<Job>();
        let inner = Arc::new(ChannelInner {
            config,
            server,
            state: Mutex::new(ChannelState {
                supervisor: None,
                bridge: None,
                current: None,
            }),
            jobs: Mutex::new(sender),
        });
        let weak: Weak<ChannelInner> = Arc::downgrade(&inner);
        let _ = thread::Builder::new()
            .name("beamlink-terminal-control".into())
            .spawn(move || {
                while let Ok(job) = receiver.recv() {
                    let Some(inner) = weak.upgrade() else {
                        return;
                    };
                    inner.run(job);
                }
            });
        Self { inner }
    }

    /// 만든 브리지(시험·진단). 첫 TERMINAL_* 전에는 `None`.
    pub fn bridge(&self) -> Option<TerminalBridge> {
        lock(&self.inner.state).bridge.clone()
    }

    /// 직렬 큐에 먼저 넣은 일이 다 끝날 때까지 기다린다(시험용). 최대 `timeout`.
    pub fn flush(&self, timeout: Duration) -> bool {
        let (done, wait) = mpsc::channel();
        self.enqueue(Job::Flush(done));
        wait.recv_timeout(timeout).is_ok()
    }

    fn enqueue(&self, job: Job) {
        let _ = lock(&self.inner.jobs).send(job);
    }

    /// 이 채널을 세션 코어의 터미널 seam 으로.
    pub fn hooks(&self) -> Box<dyn TerminalHooks> {
        Box::new(self.clone())
    }

    /// 이 채널을 파일 다운로드의 터미널 루트 해석기로.
    pub fn root_resolver(&self) -> Arc<dyn TerminalRootResolver> {
        Arc::new(self.clone())
    }
}

impl ChannelInner {
    fn run(&self, job: Job) {
        match job {
            Job::Flush(done) => {
                let _ = done.send(());
            }
            Job::TookOver(link) => {
                let bridge = lock(&self.state).bridge.clone();
                if let Some(bridge) = bridge {
                    match link {
                        Some(link) => bridge.link_took_over(link.id, link.device_id),
                        None => bridge.connection_took_over(),
                    }
                }
            }
            Job::Handle(link, message) => {
                if !matches!(
                    message.message_type,
                    beamlink_protocol::ControlMessageType::TerminalRequest
                        | beamlink_protocol::ControlMessageType::TerminalStreamStart
                        | beamlink_protocol::ControlMessageType::TerminalStreamStop
                ) {
                    return;
                }
                match (self.ensure_running(link.as_ref()), link) {
                    (Ok(bridge), Some(link)) => bridge.handle_on(link.id, *message),
                    (Ok(bridge), None) => bridge.handle(*message),
                    (Err(detail), link) => self.reply_start_failed(
                        link.and_then(|link| link.connection),
                        &message,
                        &detail,
                    ),
                }
            }
            Job::Ended(link) => {
                let bridge = lock(&self.state).bridge.clone();
                if let Some(bridge) = bridge {
                    bridge.link_ended(link.id);
                }
            }
        }
    }

    /// 첫 호출에서 감독자를 띄우고 브리지를 만든다. 이후에는 전송만 다시 잇는다.
    fn ensure_running(&self, link: Option<&TerminalLink>) -> Result<TerminalBridge, String> {
        let existing = {
            let state = lock(&self.state);
            state.supervisor.clone().zip(state.bridge.clone())
        };
        if let Some((supervisor, bridge)) = existing {
            self.bind(&supervisor, &bridge, link);
            return Ok(bridge);
        }
        let supervisor = Arc::new(RuntimeSupervisor::new(
            (self.config.connectors)(),
            self.config.request_timeout,
            Arc::clone(&self.config.diagnostics),
        ));
        supervisor
            .start()
            .map_err(|error| format!("terminal runtime failed to start: {error}"))?;
        let bridge = TerminalBridge::new(
            Arc::clone(&supervisor),
            self.config.tools.clone(),
            BridgeConfig {
                home_directory: self.config.home_directory.clone(),
                clock: Arc::clone(&self.config.clock),
                drain_poll_interval: self.config.drain_poll_interval,
                diagnostics: Arc::clone(&self.config.diagnostics),
                gui_socket: self.config.gui_socket.clone(),
                app_calls: self.config.app_calls.clone(),
                web_urls: self.config.web_urls.clone(),
            },
        );
        (self.config.diagnostics)("beamlink terminal runtime started".to_string());
        {
            let mut state = lock(&self.state);
            state.supervisor = Some(Arc::clone(&supervisor));
            state.bridge = Some(bridge.clone());
        }
        self.bind(&supervisor, &bridge, link);
        Ok(bridge)
    }

    /// 브리지를 지금 연결에 다시 잇는다. 데몬 링크가 끊겼으면 다시 붙는다(실패해도 이어서
    /// 처리 — 요청이 `RUNTIME_NOT_RUNNING` 으로 답한다).
    fn bind(
        &self,
        supervisor: &RuntimeSupervisor,
        bridge: &TerminalBridge,
        link: Option<&TerminalLink>,
    ) {
        let relinked = !supervisor.is_running();
        if relinked {
            let _ = supervisor.start();
        }
        if relinked {
            bridge.runtime_link_restarted();
        }
        match link {
            Some(link) => {
                let transport: Arc<dyn TerminalSessionTransport> =
                    Arc::new(QuicTerminalTransport::for_connection(
                        Arc::clone(&self.server),
                        link.connection,
                    ));
                bridge.link_started(link.id, transport, link.device_id.clone());
            }
            None => {
                let transport: Arc<dyn TerminalSessionTransport> =
                    Arc::new(QuicTerminalTransport::new(Arc::clone(&self.server)));
                lock(&self.state).current = Some(Arc::clone(&transport));
                bridge.session_started(transport);
            }
        }
    }

    fn reply_start_failed(
        &self,
        connection: Option<ConnectionId>,
        message: &ControlMessage,
        detail: &str,
    ) {
        if let Some(request_id) = message.request_id {
            let mut error = JsonObject::new();
            error.set("code", Json::String("RUNTIME_START_FAILED".into()));
            error.set("message", Json::String(detail.to_string()));
            let mut body = JsonObject::new();
            body.set("ok", Json::Bool(false));
            body.set("error", error.into_json());
            if let Some(reply) = terminal_response(request_id, body.into_json().to_compact_string())
            {
                let _ = self.server.send_control_on(connection, &reply);
            }
        }
        if let Some(events) = &self.config.events {
            emit_shared(
                events,
                HostEvent::log(
                    "beamlink_terminal_runtime_start_failed",
                    vec![("message", detail.to_string())],
                ),
            );
        }
    }
}

impl TerminalHooks for TerminalChannel {
    fn connection_took_over(&mut self) {
        self.enqueue(Job::TookOver(None));
    }

    fn handle(&mut self, message: ControlMessage) {
        self.enqueue(Job::Handle(None, Box::new(message)));
    }

    fn link_took_over(&mut self, link: &TerminalLink) {
        self.enqueue(Job::TookOver(Some(link.clone())));
    }

    fn handle_on(&mut self, link: &TerminalLink, message: ControlMessage) {
        self.enqueue(Job::Handle(Some(link.clone()), Box::new(message)));
    }

    /// 연결 하나의 끝: 그 연결의 fan-out 만 멈추고 그 연결이 쥔 컨트롤러만 놓는다(다른 연결이
    /// 없으면 다음 연결 인수 때 정리). 터미널·PTY 는 산다.
    fn link_ended(&mut self, link: &TerminalLink) {
        self.enqueue(Job::Ended(link.clone()));
    }

    /// 세션 끝: fan-out 만 멈춘다. 터미널·PTY 는 산다. 유령 컨트롤러 정리는 다음 연결 인수 때.
    fn session_ended(&mut self) {
        let (bridge, current) = {
            let state = lock(&self.inner.state);
            (state.bridge.clone(), state.current.clone())
        };
        if let (Some(bridge), Some(current)) = (bridge, current) {
            bridge.session_ended(&current);
        }
    }
}

impl TerminalRootResolver for TerminalChannel {
    fn resolve_download_path(&self, terminal_id: &str, requested_path: &str) -> TerminalRootResult {
        let Some(bridge) = self.bridge() else {
            return Err(TerminalRootError::Tool {
                code: "RUNTIME_NOT_RUNNING".into(),
                message: "terminal runtime is not running".into(),
            });
        };
        bridge
            .root_directory(terminal_id)
            .and_then(|root| resolve_existing_download_path(requested_path, &root))
            .map_err(|error| match error {
                HostToolError::Tool { code, message } => TerminalRootError::Tool { code, message },
                HostToolError::Runtime(error) => TerminalRootError::Other(error.to_string()),
                HostToolError::Other(message) => TerminalRootError::Other(message),
            })
    }
}
