//! Host 세션 코어 — Swift `CLIStreamingSession`(Sources/BeamLinkHost/main.swift)
//! 중 W4 범위의 상태 기계.
//!
//! # 구동 방식
//! 모든 상태는 `&mut self` 하나에 있다. Swift 는 폴 큐·msquic 콜백·전역 큐
//! 타이머·stdin 스레드가 `lock`/`statsLock`/`pairingLock` 으로 같은 상태를
//! 나눠 썼는데, 여기서는 드라이버(폴 루프)가 이 객체 하나를 잠그고 부른다:
//! - [`HostSession::poll_once`]: 연결 이벤트 적용 → control 메시지를 하나씩
//!   [`HostSession::handle`] + [`HostSession::run_deferred`] → [`HostSession::tick`].
//! - msquic 콜백은 [`ConnectionEvents`] 큐에 넣기만 한다(워커 스레드에서 세션
//!   잠금을 잡지 않는다).
//! - 시간은 [`Clock`] 으로만 읽는다. 10초 인증 마감·30초 승인·0.4초 지연 정리·
//!   80ms 포커스 검사·화면 깨우기 반복·2초 통계는 [`HostSession::tick`] 이
//!   마감이 지난 것부터 실행한다.
//!
//! # 연결 여러 개
//! 연결마다 세션 번호(serial)를 붙이고 인증·페어링 대기·인증 전 보관·터미널 인수를
//! 연결별로 둔다. 연결 사이에 나누는 것은 둘뿐이다:
//! - **화면 연결**(`screen_owner`): START_VIDEO 를 보낸 연결. 영상·오디오 송출, INPUT_EVENT,
//!   VIDEO_CONFIG·STOP_VIDEO·FRAME_ACK·키프레임 요청, 품질 보고는 이 연결 것만 받는다. 새
//!   START_VIDEO 가 오면 그 연결이 넘겨받고, 이전 화면 연결은 화면 기능만 잃는다(연결 유지).
//! - **주 연결**(`primary`): 화면 연결이 있으면 그것, 없으면 처음 인증된(또는 HELLO·파일·
//!   클립보드·모니터 요청을 보낸) 연결. 클립보드·모니터·FILE_*·HOST_WAKE 와 전송 계층의 단일
//!   연결 메서드(파일 스트림·datagram)가 이 연결로 간다.
//!
//! 다른 인증 연결이 없는 연결(혼자 붙은 폰)의 시작·정리는 옛 단일 연결과 같은 순서·호출이다.
//!
//! 연결 번호 없는 옛 이벤트([`ConnectionEvent::Accepted`]·[`ConnectionEvent::Shutdown`])와
//! 옛 공개 메서드는 "새 연결이 이전 연결을 대체하는" 단일 연결 전송(시험의 기록 전송)용이다.
//! 실제 QUIC 서버는 [`ConnectionEvents::install`] 로 연결 번호가 있는 이벤트를 쓴다.
//!
//! # 승인 대기 중 폴 루프
//! Swift 는 승인 응답을 폴 큐에서 semaphore 로 최대 30초 기다렸다 — 그동안
//! control 메시지는 처리되지 않고 전송 큐에 쌓였다. 여기서는 스레드를 막지
//! 않고 같은 효과를 낸다: 승인을 기다리는 연결의 메시지는 순서대로 쌓았다가 결정 뒤
//! 처리한다(PING 만 바로 답한다). 다른 연결의 메시지·연결 이벤트·타이머는 대기와 무관하게
//! 돈다.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use beamlink_protocol::{
    AUDIO_STREAM_ID, ControlMessage, ControlMessageType as T, InputEventType, Uuid,
};
use beamlink_quic::{
    ConnectionAcceptedHandler, ConnectionId, ConnectionShutdownHandler, MsQuicServer,
    TransportError,
};

use crate::clock::Clock;
use crate::config::{AudioEncoderConfig, HostSessionConfig, VideoCodec, VideoEncoderConfig};
use crate::events::HostEvent;
use crate::latency::InputLatencySample;
use crate::seams::{
    AudioPipeline, CaptureStartError, ClipboardSync, ControlRouter, DisplayPower, HostEventSink,
    HostTransport, InputSink, MonitorDirectory, PairingInbox, QualityChangeOutcome, QualityControl,
    QualityDecision, ResourceSampler, RouterFollowUp, SessionLink, TerminalHooks, TerminalLink,
    VideoPipeline,
};
use crate::stats::{StatsHandle, StatsSnapshot};
use crate::token::{DeviceToken, RandomSource, random_uuid};
use crate::trust::{TrustedDeviceStore, verify_pin};
use crate::video::KeyframeRateLimiter;

/// 인증 전 보관 상한(연결당). 넘치면 그 연결을 거절한다.
pub const MAX_HELD_BEFORE_AUTH: usize = 64;
/// 첫 보관 메시지부터 인증·페어링 요청까지의 마감.
pub const DEVICE_AUTH_DEADLINE: Duration = Duration::from_secs(10);
/// Mac 승인 대기 상한.
pub const PAIRING_RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);
/// peer_shutdown 지연 정리 — 늦게 오는 DISCONNECT 의 잠금 선호를 기다린다.
pub const PEER_SHUTDOWN_CLEANUP_DELAY: Duration = Duration::from_millis(400);
/// 손실 유발 keyframe 의 최소 간격. 스트림 송신 실패 keyframe 과 같은 타이머를
/// 쓴다([`KeyframeRateLimiter`]).
pub const LOSS_KEYFRAME_INTERVAL: Duration = KeyframeRateLimiter::INTERVAL;
/// 이 이상 손실(%)이면 keyframe 을 강제한다.
pub const LOSS_KEYFRAME_PERCENT: f64 = 5.0;
/// mouse_up/key_up 뒤 텍스트 포커스 검사까지.
pub const TEXT_FOCUS_CHECK_DELAY: Duration = Duration::from_millis(80);
/// START_VIDEO 뒤 사용자 활동 선언 반복(Swift `wakeDisplayForSessionStart`).
pub const DISPLAY_WAKE_INTERVAL: Duration = Duration::from_millis(500);
pub const DISPLAY_WAKE_ATTEMPTS: u32 = 6;
/// 통계 주기.
pub const STATS_INTERVAL: Duration = Duration::from_secs(2);

/// PAIRING_REJECT 사유(원문 그대로).
pub mod reject_reason {
    pub const INVALID_REQUEST: &str = "Invalid pairing request";
    pub const PIN_MISMATCH: &str = "PIN mismatch";
    pub const BLOCKED: &str = "Device is blocked";
    pub const REJECTED: &str = "Pairing rejected";
    pub const TIMED_OUT: &str = "Pairing approval timed out";
}

/// 인증 거절 사유(DISCONNECT reason·이벤트).
pub mod auth_reason {
    pub const PAIRING_REQUIRED: &str = "pairing_required";
    pub const DEVICE_BLOCKED: &str = "device_blocked";
    /// 인증 연결 동시 상한을 넘었다.
    pub const TOO_MANY_CONNECTIONS: &str = "too_many_connections";
}

/// msquic 이 보고하는 종료 사유 중 지연 정리를 하는 것.
pub const PEER_SHUTDOWN: &str = "peer_shutdown";

/// 세션 코어가 쓰는 바깥 구현 묶음.
pub struct HostServices {
    pub transport: Arc<dyn HostTransport>,
    pub clock: Arc<dyn Clock>,
    pub random: Box<dyn RandomSource>,
    pub events: Box<dyn HostEventSink>,
    pub pairing: Arc<dyn PairingInbox>,
    pub video: Box<dyn VideoPipeline>,
    pub audio: Box<dyn AudioPipeline>,
    pub quality: Box<dyn QualityControl>,
    pub clipboard: Box<dyn ClipboardSync>,
    pub monitors: Box<dyn MonitorDirectory>,
    pub display: Box<dyn DisplayPower>,
    pub input: Box<dyn InputSink>,
    pub router: Box<dyn ControlRouter>,
    pub terminal: Box<dyn TerminalHooks>,
    pub resources: Box<dyn ResourceSampler>,
}

/// msquic 콜백(워커 스레드)에서 폴 루프로 넘기는 연결 이벤트.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionEvent {
    /// 연결 번호 없는 옛 단일 연결 전송: 새 연결이 이전 연결을 대체한다.
    Accepted { remote_address: Option<String> },
    /// 연결 번호 없는 옛 단일 연결 전송의 종료.
    Shutdown { reason: String },
    /// QUIC 연결 하나가 채택됐다(다른 연결은 그대로).
    Opened {
        connection: ConnectionId,
        remote_address: Option<String>,
    },
    /// QUIC 연결 하나가 끝났다.
    Closed {
        connection: ConnectionId,
        reason: String,
    },
}

/// 연결 이벤트 큐. 복제본끼리 공유한다.
#[derive(Debug, Clone, Default)]
pub struct ConnectionEvents {
    queue: Arc<Mutex<VecDeque<ConnectionEvent>>>,
}

impl ConnectionEvents {
    pub fn new() -> Self {
        Self::default()
    }

    fn queue(&self) -> MutexGuard<'_, VecDeque<ConnectionEvent>> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn push(&self, event: ConnectionEvent) {
        self.queue().push_back(event);
    }

    pub fn pop(&self) -> Option<ConnectionEvent> {
        self.queue().pop_front()
    }

    /// [`MsQuicServer`] 의 수락·종료 콜백을 이 큐에 잇는다(연결 번호가 있는 이벤트).
    pub fn install(&self, server: &MsQuicServer) {
        let accepted = self.clone();
        let on_accepted: ConnectionAcceptedHandler =
            Arc::new(move |connection: ConnectionId, remote_address| {
                accepted.push(ConnectionEvent::Opened {
                    connection,
                    remote_address,
                });
            });
        let shutdown = self.clone();
        let on_shutdown: ConnectionShutdownHandler =
            Arc::new(move |connection: ConnectionId, reason: &str| {
                shutdown.push(ConnectionEvent::Closed {
                    connection,
                    reason: reason.to_string(),
                });
            });
        server.set_on_connection_accepted(Some(on_accepted));
        server.set_on_connection_shutdown(Some(on_shutdown));
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TimerAction {
    /// 첫 보관 메시지 10초 뒤: 그 연결이 아직 인증·페어링 요청 없이 남았으면 거절.
    DeviceAuthDeadline { serial: u64 },
    /// peer_shutdown 0.4초 뒤: 그 연결이 아직 남았으면 폰 주도 종료.
    PeerShutdownCleanup { serial: u64 },
    /// mouse_up/key_up 80ms 뒤 텍스트 포커스 검사.
    TextFocusCheck { session_id: Uuid },
    /// START_VIDEO 뒤 0.5초 간격 6회 사용자 활동 선언(세션이 살아 있을 때만).
    DisplayWake,
}

#[derive(Debug)]
struct Timer {
    due: Duration,
    sequence: u64,
    action: TimerAction,
}

#[derive(Debug)]
enum Deferred {
    /// HELLO 의 비동기 구간(Swift `Task { resetSessionForReconnect … }`).
    HelloReset {
        nonce: u64,
        session_id: Option<Uuid>,
        serial: u64,
    },
}

#[derive(Debug)]
struct PendingPairing {
    request_id: String,
    request: ControlMessage,
    device_name: String,
    /// 요청이 온 연결. 결정 때 그 연결이 없으면 결정을 버린다.
    serial: u64,
    deadline: Duration,
}

/// 연결 하나의 세션 상태.
#[derive(Debug, Default)]
struct Client {
    /// QUIC 연결. `None` 이면 연결 번호 없는 옛 단일 연결 전송.
    transport: Option<ConnectionId>,
    /// 이 연결이 증명한 신뢰 기기 id(인증 게이트를 통과했다).
    authorized_device_id: Option<String>,
    held_before_auth: Vec<ControlMessage>,
    held_started: bool,
    pairing_requested: bool,
    terminal_armed: bool,
    terminal_ended: bool,
    handled_client_disconnect: bool,
    /// 전송 계층이 종료를 알렸다(지연 정리 대기 중).
    shutting_down: bool,
    blocked_while_pairing: VecDeque<ControlMessage>,
}

impl Client {
    fn new(transport: Option<ConnectionId>) -> Self {
        Self {
            transport,
            ..Self::default()
        }
    }
}

/// 현재 연결이 증명한 신뢰 기기 id 를 폴 스레드 밖(터미널 호스트 도구의 `push.*`)에서 읽는
/// 공유 칸. Swift 는 `TerminalSessionState.setDeviceIDProvider` 에 세션의
/// `currentAuthorizedDeviceID`(락 안에서 인증 연결 번호가 현재 연결일 때만 id)를 넘겼다.
/// 여기서는 세션이 그 값이 바뀌는 자리(인증·철회·새 연결 채택)마다 이 칸에 써 둔다. 연결이
/// 여럿이면 터미널 브리지는 요청한 연결의 기기 id 를 직접 넘기고, 이 칸은 그것을 모를 때의
/// 대체 값이다.
#[derive(Debug, Clone, Default)]
pub struct AuthorizedDevice(Arc<Mutex<Option<String>>>);

impl AuthorizedDevice {
    pub fn new() -> Self {
        Self::default()
    }

    /// 지금 인증된 기기 id. 인증 전·다른 연결로 바뀐 뒤에는 `None`.
    pub fn current(&self) -> Option<String> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn set(&self, value: Option<String>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = value;
    }
}

/// W4 세션 코어. 생성 후 [`HostSession::poll_once`] 를 5ms 주기로 부른다.
pub struct HostSession {
    config: HostSessionConfig,
    s: HostServices,
    stats: StatsHandle,
    /// [`HostSession::publish_authorized_device`] 로 받은 칸(없으면 발행하지 않는다).
    authorized_device_cell: Option<AuthorizedDevice>,

    // 연결. 번호는 수락 순서대로 오르고, 0 은 연결 전 자리다.
    connection_serial: u64,
    connections: BTreeMap<u64, Client>,
    by_transport: HashMap<ConnectionId, u64>,
    /// 지금 처리 중인 메시지가 온 연결.
    current: u64,
    /// START_VIDEO 를 보낸 화면 연결.
    screen_owner: Option<u64>,
    /// 화면·파일·클립보드 대상 연결.
    primary: Option<u64>,

    // 캡처 수명주기.
    lifecycle_generation: u64,
    running: bool,
    running_connection_serial: u64,
    active_session_id: Option<Uuid>,
    video_config: VideoEncoderConfig,
    client_supports_frame_ack: bool,
    /// FRAME_ACK 선언과 송신 창·RTT 이력을 만든 연결([`Self::adopt_flow_connection`]).
    flow_connection: Option<u64>,
    audio_requested: bool,
    privacy_requested: Option<bool>,
    /// 폰이 맞춰 달라고 한 가상 화면 크기(0×0 = 끔). 바뀐 때만 이벤트를 낸다.
    fit_requested: Option<(u16, u16)>,
    video_config_lock_screen: Option<bool>,
    video_config_sleep_display: Option<bool>,
    /// 영상 파이프라인의 송신 실패 경로와 공유한다.
    keyframes: KeyframeRateLimiter,
    last_text_input_focused: Option<bool>,

    // 인증 게이트.
    pending_pairings: Vec<PendingPairing>,

    timers: Vec<Timer>,
    timer_sequence: u64,
    deferred: VecDeque<Deferred>,
    next_stats_at: Duration,
}

impl HostSession {
    pub fn new(config: HostSessionConfig, mut services: HostServices) -> Self {
        let next_stats_at = services.clock.now() + STATS_INTERVAL;
        let stats = StatsHandle::new();
        let keyframes = KeyframeRateLimiter::new();
        // 인코드 경로가 같은 통계·keyframe rate limit 을 쓴다.
        services.video.attach_session(SessionLink {
            stats: stats.clone(),
            keyframes: keyframes.clone(),
        });
        services.audio.attach_stats(stats.clone());
        let mut connections = BTreeMap::new();
        // 연결 전 자리(옛 단일 연결 시험은 연결 없이도 메시지를 넣는다).
        connections.insert(0, Client::new(None));
        Self {
            config,
            s: services,
            stats,
            authorized_device_cell: None,
            connection_serial: 0,
            connections,
            by_transport: HashMap::new(),
            current: 0,
            screen_owner: None,
            primary: None,
            lifecycle_generation: 0,
            running: false,
            running_connection_serial: 0,
            active_session_id: None,
            video_config: VideoEncoderConfig::default(),
            client_supports_frame_ack: false,
            flow_connection: None,
            audio_requested: false,
            privacy_requested: None,
            fit_requested: None,
            video_config_lock_screen: None,
            video_config_sleep_display: None,
            keyframes,
            last_text_input_focused: None,
            pending_pairings: Vec::new(),
            timers: Vec::new(),
            timer_sequence: 0,
            deferred: VecDeque::new(),
            next_stats_at,
        }
    }

    // MARK: - 상태 조회

    /// 인코드·오디오 경로(W5)가 송신 수를 기록할 핸들.
    pub fn stats_handle(&self) -> StatsHandle {
        self.stats.clone()
    }

    /// 가장 최근에 채택한 연결의 번호.
    pub fn connection_serial(&self) -> u64 {
        self.connection_serial
    }

    pub fn lifecycle_generation(&self) -> u64 {
        self.lifecycle_generation
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    pub fn active_session_id(&self) -> Option<Uuid> {
        self.active_session_id
    }

    pub fn client_supports_frame_ack(&self) -> bool {
        self.client_supports_frame_ack
    }

    pub fn video_config(&self) -> VideoEncoderConfig {
        self.video_config
    }

    /// 승인을 기다리는 페어링이 하나라도 있는지.
    pub fn is_pairing_pending(&self) -> bool {
        !self.pending_pairings.is_empty()
    }

    /// 가장 최근 연결이 인증됐는지.
    pub fn is_current_connection_authorized(&self) -> bool {
        self.is_authorized(self.connection_serial)
    }

    /// 가장 최근 연결이 증명한 신뢰 기기 id(터미널 브리지의 기기 식별에 쓴다).
    pub fn current_authorized_device_id(&self) -> Option<&str> {
        self.connections
            .get(&self.connection_serial)?
            .authorized_device_id
            .as_deref()
    }

    /// 살아 있는 연결 수(연결 전 자리 제외).
    pub fn connection_count(&self) -> usize {
        self.connections
            .keys()
            .filter(|serial| **serial != 0)
            .count()
    }

    /// `serial` 을 뺀, 끝나는 중이 아닌 다른 연결 수(0 이면 전부).
    fn other_live_connections(&self, serial: u64) -> usize {
        self.connections
            .iter()
            .filter(|(other, client)| {
                **other != 0
                    && **other != serial
                    && !client.shutting_down
                    && !client.handled_client_disconnect
            })
            .count()
    }

    /*
     * 다른 연결 수 알림
     *
     * 변경 전 정책 - (연결이 하나뿐이라) 수락·종료 줄만 냈고, GUI 는 종료 줄마다 세션을 정리했다.
     * 변경 후 정책 - 수락·DISCONNECT·전송 종료·Host 가 끊음 줄 바로 앞에 `beamlink_connection_peers {others}` 를
     *   낸다. 기존 줄의 형식은 그대로다.
     * 변경 이유 - 다중 연결(사용자 결정 2026-12-12): 다른 Mac 하나가 끊겨도 폰의 화면 세션을 정리하지 않게.
     * 영향 범위 - Host stdout 줄 하나 추가(옛 GUI 는 모르는 이벤트로 무시).
     */
    fn emit_peers(&mut self, serial: u64) {
        let others = self.other_live_connections(serial);
        self.emit(HostEvent::ConnectionPeers { others });
    }

    /// 화면 연결의 QUIC 연결(시험·진단).
    pub fn screen_connection(&self) -> Option<ConnectionId> {
        self.screen_owner
            .and_then(|serial| self.transport_of(serial))
    }

    /// 주 연결의 QUIC 연결(시험·진단).
    pub fn primary_connection(&self) -> Option<ConnectionId> {
        self.primary.and_then(|serial| self.transport_of(serial))
    }

    /// 이 QUIC 연결이 인증됐는지(시험·진단).
    pub fn is_connection_authorized(&self, connection: ConnectionId) -> bool {
        self.by_transport
            .get(&connection)
            .is_some_and(|serial| self.is_authorized(*serial))
    }

    /// [`Self::current_authorized_device_id`] 를 `cell` 에 계속 써 둔다(지금 값부터).
    pub fn publish_authorized_device(&mut self, cell: AuthorizedDevice) {
        self.authorized_device_cell = Some(cell);
        self.sync_authorized_device();
    }

    fn sync_authorized_device(&self) {
        if let Some(cell) = &self.authorized_device_cell {
            cell.set(self.current_authorized_device_id().map(str::to_string));
        }
    }

    fn transport_of(&self, serial: u64) -> Option<ConnectionId> {
        self.connections.get(&serial)?.transport
    }

    fn is_authorized(&self, serial: u64) -> bool {
        self.connections
            .get(&serial)
            .is_some_and(|client| client.authorized_device_id.is_some())
    }

    /// 인증 게이트를 통과한 연결로 보는지(게이트가 꺼져 있으면 모든 연결).
    fn counts_as_authorized(&self, serial: u64) -> bool {
        !self.config.require_pairing_approval || self.is_authorized(serial)
    }

    /// `serial` 말고 인증된 연결이 없다(혼자 붙은 연결) — 옛 단일 연결과 같은 정리를 한다.
    fn is_sole_connection(&self, serial: u64) -> bool {
        !self.connections.iter().any(|(other, client)| {
            *other != serial
                && *other != 0
                && !client.shutting_down
                && self.counts_as_authorized(*other)
        })
    }

    fn terminal_link(&self, serial: u64) -> TerminalLink {
        let client = self.connections.get(&serial);
        TerminalLink {
            id: serial,
            connection: client.and_then(|client| client.transport),
            device_id: client.and_then(|client| client.authorized_device_id.clone()),
        }
    }

    // MARK: - 송신 대상

    /// 이 연결로 보낸다(옛 단일 연결이면 기본 대상).
    fn send_to(&self, serial: u64, message: &ControlMessage) -> Result<(), TransportError> {
        self.s
            .transport
            .send_control_to(self.transport_of(serial), message)
    }

    /// 화면 쪽 메시지(VIDEO_CONFIG·MONITOR_SELECTED·화면 오류 등)의 대상: 화면 연결, 없으면 주
    /// 연결, 둘 다 없으면 전송 계층의 기본 대상.
    fn screen_target(&self) -> Option<u64> {
        self.screen_owner.or(self.primary)
    }

    fn send_screen(&self, message: &ControlMessage) -> Result<(), TransportError> {
        match self.screen_target() {
            Some(serial) => self.send_to(serial, message),
            None => self.s.transport.send_control(message),
        }
    }

    fn is_screen_control_ready(&self) -> bool {
        match self.screen_target() {
            Some(serial) => self
                .s
                .transport
                .is_control_stream_ready_on(self.transport_of(serial)),
            None => self.s.transport.is_control_stream_ready(),
        }
    }

    /// 화면 기능 메시지(INPUT_EVENT·VIDEO_CONFIG·STOP_VIDEO·FRAME_ACK·키프레임 요청·품질 보고)를
    /// 이 연결에서 받는지: 화면 연결이거나, 화면 연결이 없고 주 연결이 없거나 이 연결일 때.
    fn screen_allowed(&self, serial: u64) -> bool {
        match self.screen_owner {
            Some(owner) => owner == serial,
            None => self.primary.is_none_or(|primary| primary == serial),
        }
    }

    /*
     * 변경 전 정책 - 연결이 하나라 클립보드·모니터·파일(FILE_*)·영상 datagram 은 늘 그 연결로
     *   갔다.
     * 변경 후 정책 - 이런 "주 연결" 기능은 한 연결만 쓴다. 화면 연결이 없을 때 다른 인증 연결이
     *   HELLO·클립보드·모니터·FILE_*·HOST_WAKE 를 보내면 그 연결이 주 연결이 되고, 이전 주
     *   연결의 진행 중 다운로드는 취소·업로드 부분 파일은 삭제된다(다른 연결로 청크가 새지 않게).
     *   화면 연결이 있으면 주 연결은 화면 연결이고 바뀌지 않는다(START_VIDEO 만 넘겨받는다).
     * 변경 이유 - Host 다중 연결(사용자 결정): 파일·클립보드 서비스는 연결 하나를 가정한다.
     * 영향 범위 - 연결이 둘 이상일 때만. 혼자 붙은 폰은 처음 인증 때 주 연결이 되고 그대로다.
     */
    fn claim_primary(&mut self, serial: u64) {
        if self.primary == Some(serial) {
            return;
        }
        if self.primary.is_some() {
            // 이전 주 연결의 파일 스트림·전송 큐를 먼저 정리한다(전송 계층 기본 대상이 아직
            // 이전 주 연결일 때).
            self.s.router.cancel_downloads();
            self.s.transport.close_file_stream();
            self.s.router.discard_uploads();
        }
        self.primary = Some(serial);
        if let Some(connection) = self.transport_of(serial) {
            self.s.transport.set_primary_connection(Some(connection));
        }
    }

    fn clear_primary(&mut self) {
        self.primary = None;
        if self
            .connections
            .values()
            .any(|client| client.transport.is_some())
        {
            self.s.transport.set_primary_connection(None);
        }
    }

    // MARK: - 구동

    /// 폴 루프 한 번: 연결 이벤트 → control 메시지 전부 → 타이머. 처리한 control
    /// 수를 돌려준다. 수신 오류는 타이머를 돌린 뒤 그대로 돌려준다(내용이 바뀔
    /// 때만 로그하는 것은 호출자 몫).
    /*
     * 변경 전 정책 - 페어링 승인을 기다리는 동안 control 메시지를 전송 계층에서
     *   꺼내지 않았다(Swift 의 세마포어로 막힌 폴 루프와 같음). 그동안 PING 에도
     *   PONG 이 나가지 않았다.
     * 변경 후 정책 - 승인 대기 중에도 control 메시지를 꺼낸다. PING 은 즉시 PONG
     *   으로 답하고, 나머지는 [`Self::handle`] 이 보관했다가 결정 뒤 순서대로
     *   처리한다(보관·재생 순서는 그대로). 메시지는 보낸 연결의 상태로 처리하고, 모르는
     *   연결(이미 정리됨)의 메시지는 버린다.
     * 변경 이유 - 폰은 인바운드 control 이 8초 없으면 링크 stall 로 연결을 끊는다
     *   (AndroidApp `MsQuicClient.kt` LINK_STALL_TIMEOUT_MS). Mac 승인이 8초를
     *   넘기면 첫 페어링이 승인 전에 끊겼다(2026-12-01 Android 실기기 E2E 재현).
     *   다중 연결: 한 연결의 승인 대기가 다른 연결을 막지 않는다.
     * 영향 범위 - `require_pairing_approval` 이고 승인 대기 중인 연결의 PING 만.
     *   업로드 청크는 주 연결이 없고 승인 대기 중이면 처리하지 않는다. 와이어 형식은 불변.
     */
    pub fn poll_once(&mut self, events: &ConnectionEvents) -> Result<usize, TransportError> {
        let mut handled = 0;
        loop {
            self.apply_pending_events(events);
            // 승인 결정이 왔으면 먼저 반영해야 막혀 있던 control 을 이번 회차에 꺼낸다.
            self.poll_pairing(self.s.clock.now());
            match self.s.transport.receive_control_from() {
                Ok(Some((connection, message))) => {
                    let mut serial = self.serial_for(connection);
                    if serial.is_none() {
                        // 수락 이벤트가 메시지보다 늦게 큐에서 보였을 수 있다.
                        self.apply_pending_events(events);
                        serial = self.serial_for(connection);
                    }
                    if let Some(serial) = serial {
                        self.dispatch(serial, message);
                        self.run_deferred();
                    }
                    handled += 1;
                }
                Ok(None) => break,
                Err(error) => {
                    self.tick();
                    return Err(error);
                }
            }
        }
        // control 을 다 꺼낸 뒤 업로드 청크(회당 64개 상한). 주 연결이 없고 승인 대기 중이면
        // Swift 폴 루프처럼 처리하지 않는다.
        if self.pending_pairings.is_empty() || self.primary.is_some() {
            self.s.router.poll();
        }
        self.tick();
        Ok(handled)
    }

    fn apply_pending_events(&mut self, events: &ConnectionEvents) {
        while let Some(event) = events.pop() {
            self.apply_connection_event(event);
        }
    }

    fn serial_for(&self, connection: Option<ConnectionId>) -> Option<u64> {
        match connection {
            Some(connection) => self.by_transport.get(&connection).copied(),
            None => Some(self.connection_serial),
        }
    }

    pub fn apply_connection_event(&mut self, event: ConnectionEvent) {
        match event {
            ConnectionEvent::Accepted { remote_address } => {
                self.note_client_connected(remote_address)
            }
            ConnectionEvent::Shutdown { reason } => self.connection_shutdown(&reason),
            ConnectionEvent::Opened {
                connection,
                remote_address,
            } => self.connection_opened(connection, remote_address),
            ConnectionEvent::Closed { connection, reason } => {
                if let Some(serial) = self.by_transport.get(&connection).copied() {
                    self.shutdown_connection(serial, &reason);
                }
            }
        }
    }

    /// HELLO 의 비동기 구간처럼 "곧" 실행할 일을 지금 실행한다. 드라이버는
    /// 메시지 하나를 처리할 때마다 부른다. 테스트는 이 사이에 다른 메시지를
    /// 끼워 리셋 경합을 재현한다.
    pub fn run_deferred(&mut self) {
        while let Some(job) = self.deferred.pop_front() {
            match job {
                Deferred::HelloReset {
                    nonce,
                    session_id,
                    serial,
                } => {
                    if !self.connections.contains_key(&serial) {
                        continue;
                    }
                    let previous = std::mem::replace(&mut self.current, serial);
                    self.reset_session_for_reconnect(nonce);
                    self.send_video_config(session_id);
                    self.send_audio_config(session_id);
                    self.s.clipboard.start();
                    self.s.monitors.send_monitor_list();
                    self.current = previous;
                }
            }
        }
    }

    /// 마감이 지난 일을 실행한다: 승인 결정·타임아웃, 늦은 캡처 시작 실패, 타이머
    /// (마감 순), 통계.
    pub fn tick(&mut self) {
        let now = self.s.clock.now();
        self.poll_pairing(now);
        self.s.clipboard.tick(now);
        if let Some((session_id, error)) = self.s.video.take_start_failure() {
            self.capture_start_failed(session_id, error);
        }
        while let Some(index) = self.next_due_timer(now) {
            let timer = self.timers.swap_remove(index);
            self.run_timer(timer.action);
        }
        if now >= self.next_stats_at {
            self.emit_stats();
            while self.next_stats_at <= now {
                self.next_stats_at += STATS_INTERVAL;
            }
        }
    }

    fn next_due_timer(&self, now: Duration) -> Option<usize> {
        self.timers
            .iter()
            .enumerate()
            .filter(|(_, timer)| timer.due <= now)
            .min_by_key(|(_, timer)| (timer.due, timer.sequence))
            .map(|(index, _)| index)
    }

    fn schedule(&mut self, delay: Duration, action: TimerAction) {
        self.timer_sequence += 1;
        self.timers.push(Timer {
            due: self.s.clock.now() + delay,
            sequence: self.timer_sequence,
            action,
        });
    }

    fn run_timer(&mut self, action: TimerAction) {
        match action {
            TimerAction::DeviceAuthDeadline { serial } => {
                let still_waiting = self.connections.get(&serial).is_some_and(|client| {
                    client.authorized_device_id.is_none() && !client.pairing_requested
                });
                if still_waiting {
                    let previous = std::mem::replace(&mut self.current, serial);
                    self.reject_unauthorized_connection(auth_reason::PAIRING_REQUIRED);
                    self.current = previous;
                }
            }
            TimerAction::PeerShutdownCleanup { serial } => {
                if self.connections.contains_key(&serial) {
                    // 그 사이 다른 연결이 새로 채택됐으면(폰 재접속) 잠그지 않고 정리만 한다.
                    let quiet = self.connection_serial > serial
                        && self
                            .connections
                            .get(&serial)
                            .is_some_and(|client| client.transport.is_some());
                    self.client_disconnect(serial, None, None, quiet);
                    self.forget_connection(serial);
                }
            }
            TimerAction::TextFocusCheck { session_id } => {
                let focused = self.s.input.is_text_input_focused();
                if self.last_text_input_focused != Some(focused) {
                    self.last_text_input_focused = Some(focused);
                    let message = ControlMessage {
                        session_id: Some(session_id),
                        text_focused: Some(focused),
                        ..ControlMessage::new(T::TextFocusChanged)
                    };
                    let _ = self.send_screen(&message);
                }
            }
            TimerAction::DisplayWake => {
                if self.stats.is_session_active() {
                    self.s.display.declare_user_activity();
                }
            }
        }
    }

    fn emit(&mut self, event: HostEvent) {
        self.s.events.emit(event);
    }

    fn warn(&mut self, event: &'static str, message: impl Into<String>) {
        self.emit(HostEvent::Warning {
            event,
            message: message.into(),
        });
    }

    // MARK: - 메시지 처리

    /// 가장 최근 연결에서 온 control 메시지 하나(옛 단일 연결 진입점).
    pub fn handle(&mut self, message: ControlMessage) {
        self.dispatch(self.connection_serial, message);
    }

    /// QUIC 연결 `connection` 에서 온 control 메시지 하나. 모르는 연결이면 버린다.
    pub fn handle_from(&mut self, connection: ConnectionId, message: ControlMessage) {
        if let Some(serial) = self.by_transport.get(&connection).copied() {
            self.dispatch(serial, message);
        }
    }

    fn dispatch(&mut self, serial: u64, message: ControlMessage) {
        if !self.connections.contains_key(&serial) {
            return;
        }
        let previous = std::mem::replace(&mut self.current, serial);
        self.handle_current(message);
        self.current = previous;
    }

    fn is_pairing_pending_for(&self, serial: u64) -> bool {
        self.pending_pairings
            .iter()
            .any(|pending| pending.serial == serial)
    }

    /// control 메시지 하나(Swift `handle(_:)`). 인증 게이트가 켜져 있으면
    /// DEVICE_AUTH·PAIRING_REQUEST·PING·DISCONNECT 외에는 그 연결이 인증될 때까지 보관한다.
    fn handle_current(&mut self, message: ControlMessage) {
        let serial = self.current;
        if self.is_pairing_pending_for(serial) {
            // 승인 대기 중에도 PING 은 바로 답한다(폰 링크 stall 방지, poll_once 주석).
            if message.message_type == T::Ping {
                self.stats.control_message_handled();
                self.handle_ping(&message);
                return;
            }
            if let Some(client) = self.connections.get_mut(&serial) {
                client.blocked_while_pairing.push_back(message);
            }
            return;
        }
        self.stats.control_message_handled();
        if self.config.require_pairing_approval {
            match message.message_type {
                T::DeviceAuth => {
                    self.handle_device_auth(&message);
                    return;
                }
                T::PairingRequest | T::Ping | T::Disconnect => {}
                _ => {
                    if !self.is_authorized(serial) {
                        self.hold_until_authorized(message);
                        return;
                    }
                }
            }
        }
        match message.message_type {
            T::Hello => self.handle_hello(&message),
            T::VideoConfig => {
                if self.screen_allowed(serial) {
                    self.apply_client_video_config(&message);
                }
            }
            T::StartVideo => self.handle_start_video(&message),
            T::PairingRequest => self.handle_pairing_request(message),
            T::RequestKeyframe => {
                if self.screen_allowed(serial) {
                    self.s.video.force_next_keyframe();
                }
            }
            T::FrameAck => {
                if let Some(frame_id) = message.frame_id
                    && self.client_supports_frame_ack
                    && self.screen_allowed(serial)
                {
                    self.s.video.frame_acked(frame_id);
                }
            }
            T::Ping => self.handle_ping(&message),
            T::TelemetryReport => self.handle_telemetry_report(&message),
            T::StopVideo => {
                if self.screen_allowed(serial) {
                    self.stop(false);
                }
            }
            T::Disconnect => {
                self.emit_peers(serial);
                self.emit(HostEvent::ClientDisconnected {
                    session_id: message.session_id,
                    reason: message.reason.clone(),
                });
                self.client_disconnect(serial, message.lock_screen, message.sleep_display, false);
                self.forget_connection(serial);
            }
            T::InputEvent => {
                if self.screen_allowed(serial) {
                    self.handle_input_event(&message);
                }
            }
            T::ClipboardSet
            | T::ClipboardGet
            | T::MonitorSelect
            | T::FileListRequest
            | T::FileDownloadRequest
            | T::FileUploadRequest
            | T::FileTransferError
            | T::FileOperationRequest
            | T::HostWake => {
                // 화면 연결이 따로 있으면 그 연결의 것만 받는다(클립보드·모니터·파일은 연결 하나).
                if self.screen_owner.is_some_and(|owner| owner != serial) {
                    return;
                }
                self.claim_primary(serial);
                self.s.router.route(message);
                self.run_router_follow_ups();
            }
            T::TerminalRequest | T::TerminalStreamStart | T::TerminalStreamStop => {
                self.handle_terminal_control(message)
            }
            _ => {}
        }
    }

    /*
     * 변경 전 정책 - HELLO 는 늘 세션을 리셋했다(캡처 정지 대기 → 디스플레이 선택 리셋 →
     *   VIDEO_CONFIG·AUDIO_CONFIG·클립보드·MONITOR_LIST).
     * 변경 후 정책 - 주 연결이 없거나 이 연결일 때만 그대로 한다(이 연결이 주 연결이 된다).
     *   다른 연결이 주 연결(화면 포함)이면 이 연결에는 VIDEO_CONFIG·AUDIO_CONFIG 만 보내고
     *   화면·클립보드는 건드리지 않는다.
     * 변경 이유 - Host 다중 연결(사용자 결정): 다른 기기의 접속이 화면 연결의 캡처를 멈추면 안
     *   된다.
     * 영향 범위 - 연결이 둘 이상일 때의 HELLO. 혼자 붙은 폰은 전과 같다.
     */
    /// HELLO: Host 는 HELLO 로 답하지 않는다. 동기 구간에서 FRAME_ACK
    /// 상태를 지우고 세대를 고정한 뒤, 비동기 구간(리셋 → VIDEO_CONFIG →
    /// AUDIO_CONFIG → 클립보드 → MONITOR_LIST)을 미룬다.
    fn handle_hello(&mut self, message: &ControlMessage) {
        let serial = self.current;
        if self.primary.is_some_and(|primary| primary != serial) {
            let config = self.effective_video_config();
            if let Ok(video) = video_config_message(message.session_id, &config) {
                let _ = self.send_to(serial, &video);
            }
            let _ = self.send_to(serial, &audio_config_message(message.session_id));
            return;
        }
        self.claim_primary(serial);
        self.client_supports_frame_ack = false;
        self.flow_connection = Some(serial);
        self.s.video.reset_flow_for_new_connection();
        let nonce = self.lifecycle_generation;
        self.deferred.push_back(Deferred::HelloReset {
            nonce,
            session_id: message.session_id,
            serial,
        });
    }

    /// Swift `resetSessionForReconnect(ifStill:)`: 캡처는 항상 멈추고 기다린다.
    /// 그 사이 STOP(세대 증가)이 처리됐으면 디스플레이 선택 리셋만 건너뛴다.
    fn reset_session_for_reconnect(&mut self, nonce: u64) {
        self.stop_and_wait(true);
        if self.lifecycle_generation != nonce {
            return;
        }
        self.s.monitors.reset_display_selection();
    }

    /*
     * 변경 전 정책 - START_VIDEO 는 늘 지금 연결의 화면 세션을 시작했다(연결은 하나).
     * 변경 후 정책 - START_VIDEO 를 보낸 연결이 화면 연결이자 주 연결이 된다. 다른 연결이 화면을
     *   갖고 있었으면 그 연결은 화면 기능만 잃는다(눌린 입력을 놓고, 캡처는 새 연결 소속으로 재시작
     *   체인을 탄다). 그 연결 자체와 터미널·control 은 그대로다.
     * 변경 이유 - 사용자 결정: 화면 연결은 한 연결만 소유, 새 START_VIDEO 가 넘겨받는다.
     * 영향 범위 - 연결이 둘 이상일 때의 START_VIDEO. 혼자 붙은 폰은 전과 같다.
     */
    /// START_VIDEO: 화면 깨우기는 이 시점뿐이다(터미널 전용 연결은 안
    /// 깨운다).
    fn handle_start_video(&mut self, message: &ControlMessage) {
        let serial = self.current;
        if let Some(previous) = self.screen_owner
            && previous != serial
        {
            // 이전 화면 연결은 화면 기능만 잃는다: 그 연결이 누르고 있던 입력을 놓는다.
            self.s.input.reset_state();
        }
        self.claim_primary(serial);
        self.screen_owner = Some(serial);
        let session_id = match message.session_id {
            Some(session_id) => session_id,
            None => random_uuid(self.s.random.as_mut()),
        };
        self.begin_interactive_display_session();
        self.apply_client_video_config(message);
        self.send_video_config(Some(session_id));
        self.send_audio_config(Some(session_id));
        self.s.clipboard.start();
        self.s.monitors.send_monitor_list();
        self.start_video_streaming(session_id);
    }

    fn begin_interactive_display_session(&mut self) {
        self.s.display.begin_assertion();
        for attempt in 0..DISPLAY_WAKE_ATTEMPTS {
            self.schedule(DISPLAY_WAKE_INTERVAL * attempt, TimerAction::DisplayWake);
        }
    }

    /*
     * 화면 연결이 바뀌면 FRAME_ACK 선언을 새로 받기
     *
     * 변경 전 정책 - FRAME_ACK 선언과 송신 창은 HELLO 를 받을 때만 지웠다. HELLO 를 보내지 않는 연결(브라우저 화면
     *   보기)은 앞서 화면을 본 폰의 선언을 물려받았다.
     * 변경 후 정책 - 선언을 만든 연결을 기억한다. 다른 연결이 VIDEO_CONFIG·START_VIDEO 로 화면을 설정하면 선언·송신
     *   창·키프레임 간격을 처음 값으로 되돌린 뒤 그 연결의 설정을 적용한다.
     * 변경 이유 - 폰으로 화면을 본 뒤 브라우저로 열면, 브라우저가 보내지 않는 FRAME_ACK 를 기다리느라 처음 몇 장 뒤로
     *   영상이 멈춰 화면이 나오지 않았다. 앱을 다시 켜야 풀렸다.
     * 영향 범위 - HELLO 없이 화면을 시작하는 연결, 다른 연결의 화면을 넘겨받는 연결. 같은 연결의 설정 변경은 그대로다.
     */
    fn adopt_flow_connection(&mut self) {
        let current = self.current;
        let previous = self.flow_connection.replace(current);
        if previous.is_none_or(|previous| previous == current) {
            return;
        }
        self.client_supports_frame_ack = false;
        self.video_config.keyframe_interval_seconds =
            VideoEncoderConfig::default().keyframe_interval_seconds;
        self.s.video.reset_flow_for_new_connection();
    }

    /// VIDEO_CONFIG·START_VIDEO 의 폰 설정 적용.
    fn apply_client_video_config(&mut self, message: &ControlMessage) {
        self.adopt_flow_connection();
        // 맞춤 크기를 먼저 — GUI 가 화면 숨기기 요청을 받을 때 이미 크기를 안다.
        if let Some(fit) = message.fit_display {
            self.apply_fit_preference(fit_size(fit, message.fit_width, message.fit_height));
        }
        if let Some(wants_audio) = message.audio_enabled {
            self.apply_audio_preference(wants_audio);
        }
        if let Some(wants_privacy) = message.privacy_enabled {
            self.apply_privacy_preference(wants_privacy);
        }
        if let Some(lock_screen) = message.lock_screen {
            self.video_config_lock_screen = Some(lock_screen);
        }
        if let Some(sleep_display) = message.sleep_display {
            self.video_config_sleep_display = Some(sleep_display);
        }
        if let Some(frame_ack) = message.frame_ack {
            self.client_supports_frame_ack = frame_ack;
            self.s.video.set_frame_ack_support(frame_ack);
        }
        let (Some(width), Some(height), Some(fps), Some(bitrate)) = (
            message.default_width,
            message.default_height,
            message.default_fps,
            message.target_bitrate_bps,
        ) else {
            return;
        };
        let requested_codec = message
            .codec
            .as_deref()
            .and_then(VideoCodec::from_wire)
            .unwrap_or(self.video_config.codec);
        /*
         * 변경 전 정책 - Swift 는 요청 코덱을 그대로 설정에 두고 VIDEO_CONFIG 로 알렸다. 하드웨어
         *   HEVC 가 없는 Mac 에서 인코더는 H.264 로 fallback 했지만 폰은 HEVC 라고 들었다(Swift
         *   `main.swift:2256-2268`).
         * 변경 후 정책 - 영상 파이프라인이 실제로 쓸 코덱으로 바꿔 둔다 — VIDEO_CONFIG 와 인코더가
         *   같은 코덱이다.
         * 변경 이유 - 외부 계약이 아닌 결함은 재현하지 않는다. 와이어 형식은 같고, 값만
         *   실제 스트림과 맞는다.
         * 영향 범위 - 폰이 hevc 를 요청했고 이 Mac 에 하드웨어 HEVC 인코더가 없을 때. 시험 fake·
         *   빈 파이프라인은 요청 값을 그대로 돌려준다.
         */
        let codec = self.s.video.resolve_codec(requested_codec);
        // FRAME_ACK 가 없는 폰은 2초 IDR 을 유지한다: 디코더 입력 버퍼가 없으면
        // 프레임을 조용히 버리고, 다음 IDR 만 화면을 고친다.
        let keyframe_interval_seconds = if self.client_supports_frame_ack {
            VideoEncoderConfig::FRAME_ACK_KEYFRAME_INTERVAL_SECONDS
        } else {
            VideoEncoderConfig::default().keyframe_interval_seconds
        };
        self.video_config = VideoEncoderConfig {
            width: i32::from(width),
            height: i32::from(height),
            frames_per_second: i32::from(fps),
            target_bitrate_bps: i64::from(bitrate),
            keyframe_interval_seconds,
            codec,
        };
        self.s.monitors.video_config_applied(&self.video_config);
        self.s.quality.reset();
    }

    /*
     * GUI 의 화질 프리셋 변경 `setVideoConfig` (Swift `applyVideoConfigCommand`, `main.swift:2706-2746`)
     *
     * 변경 전 정책 - Rust Host 는 stdin `setVideoConfig` 를 읽기만 하고 버렸다. 연결 중에 GUI 에서 화질을
     *   바꿔도 스트림이 그대로였고 `beamlink_video_config_changed` 도 나가지 않았다(W-T1 매핑에서 발견).
     * 변경 후 정책 - Swift 와 같다: 폭 2~7680·높이 2~4320·fps 1~120·비트레이트 > 0·코덱 h264/hevc 가 아니면
     *   거절. 맞으면 프리셋을 바꾸고(IDR 간격은 지금 값 유지) 적응 품질을 처음 단계로 되돌린 뒤 VIDEO_CONFIG 를
     *   보내고, 캡처 중이면 스트림을 다시 시작한다. 코덱은 START_VIDEO 와 같이 실제 인코더가 쓸 코덱으로 바꿔
     *   둔다(하드웨어 HEVC 가 없으면 h264). Swift 는 폰이 없어도 VIDEO_CONFIG 를 보내려다 실패 경고를
     *   남겼다(앱 시작마다 GUI 가 보내는 설정에서) — 따라 하지 않고 control 스트림이 있을 때만 보낸다
     *   (폰이 나중에 붙으면 START_VIDEO 가 VIDEO_CONFIG 를 보낸다). 다중 연결에서는 화면(없으면 주) 연결로
     *   보낸다.
     * 변경 이유 - GUI↔CLI 계약(stdin 명령·이벤트) 불변 원칙. Swift 에서 되던 기능이 빠져 있었다.
     * 영향 범위 - GUI 설정 화면의 화질 변경. 와이어 형식은 그대로(VIDEO_CONFIG).
     */
    pub fn apply_video_config_command(
        &mut self,
        codec: &str,
        width: i64,
        height: i64,
        fps: i64,
        bitrate_bps: i64,
    ) -> Result<VideoEncoderConfig, &'static str> {
        let valid = (2..=7_680).contains(&width)
            && (2..=4_320).contains(&height)
            && (1..=120).contains(&fps)
            && bitrate_bps > 0;
        let Some(requested) = VideoCodec::from_wire(codec).filter(|_| valid) else {
            return Err("invalid setVideoConfig fields");
        };
        let codec = self.s.video.resolve_codec(requested);
        self.video_config = VideoEncoderConfig {
            width: width as i32,
            height: height as i32,
            frames_per_second: fps as i32,
            target_bitrate_bps: bitrate_bps,
            keyframe_interval_seconds: self.video_config.keyframe_interval_seconds,
            codec,
        };
        self.s.quality.reset();
        let session_id = if self.running {
            self.active_session_id
        } else {
            None
        };
        if self.is_screen_control_ready() {
            self.send_video_config(session_id);
        }
        if let Some(session_id) = session_id {
            self.restart_video_streaming(session_id);
        }
        Ok(self.video_config)
    }

    /// 라우터가 남긴 후속 처리(MONITOR_SELECT 성공).
    fn run_router_follow_ups(&mut self) {
        while let Some(follow_up) = self.s.router.take_follow_up() {
            match follow_up {
                RouterFollowUp::MonitorSelected { monitor_id } => self.monitor_selected(monitor_id),
            }
        }
    }

    /// Swift `handleMonitorSelect` 의 선택 뒤(`main.swift:3279-3290, 3313-3323`):
    /// MONITOR_SELECTED → VIDEO_CONFIG(새 비율) → MONITOR_LIST, 캡처 중이면 정지 대기 뒤
    /// 새 디스플레이로 다시 시작한다.
    fn monitor_selected(&mut self, monitor_id: String) {
        let session_id = if self.running {
            self.active_session_id
        } else {
            None
        };
        let _ = self.send_screen(&monitor_selected_message(&monitor_id));
        self.send_video_config(session_id);
        self.s.monitors.send_monitor_list();
        if let Some(session_id) = session_id {
            self.stop_and_wait(false);
            self.start_video_streaming(session_id);
        }
    }

    /*
     * 가상 화면으로 캡처 대상이 바뀔 때 새 크기 알리기
     *
     * 변경 전 정책 - 캡처 대상을 새 가상 화면으로 바꾸고 캡처만 다시 시작했다(MONITOR_SELECTED·목록은 그 뒤).
     *   VIDEO_CONFIG 는 보내지 않았다. 가상 화면이 모니터와 같은 가로 비율일 때는 드러나지 않았다.
     * 변경 후 정책 - 사용자가 모니터를 고를 때와 같은 순서로 MONITOR_SELECTED → VIDEO_CONFIG(새 화면 비율) →
     *   모니터 목록 → 캡처 다시 시작. VIDEO_CONFIG 는 화면 조종 연결이 준비됐을 때만 보낸다.
     * 변경 이유 - 폰 맞춤(세로) 가상 화면이 연결 도중 생기면 폰은 옛 가로 크기 그대로 새 영상을 받아 검은
     *   화면만 보였다(시험 2026-12-15, 로그상 맞춤 화면 생성 뒤 크기 알림 없음).
     * 영향 범위 - GUI 가 가상 화면 집합을 바꿔 캡처 대상이 바뀌는 경우(맞춤·가리기 켜고 끄기). 사용자가 고른
     *   모니터가 살아 있으면 지금처럼 아무것도 하지 않는다.
     */
    /// GUI 의 가상 디스플레이 집합이 바뀌었다(Swift `handleVirtualDisplaysChanged`,
    /// `main.swift:2112-2145`). 사용자 선택이 살아 있으면 아무것도 하지 않는다.
    pub fn virtual_displays_changed(&mut self, ids: &[u32]) {
        let Some(target) = self.s.monitors.virtual_displays_changed(ids) else {
            return;
        };
        let session_id = if self.running {
            self.active_session_id
        } else {
            None
        };
        let _ = self.send_screen(&monitor_selected_message(&target.to_string()));
        if self.is_screen_control_ready() {
            self.send_video_config(session_id);
        }
        self.s.monitors.send_monitor_list();
        if let Some(session_id) = session_id {
            self.restart_video_streaming(session_id);
        }
        self.emit(HostEvent::log(
            "beamlink_real_msquic_capture_retargeted",
            vec![
                ("display_id", target.to_string()),
                ("reason", "virtual_displays_changed".to_string()),
            ],
        ));
    }

    /// 가상 디스플레이를 만들지 못했다(Swift `reportPrivacyUnavailable`, `main.swift:3021-3033`):
    /// 프라이버시 모드는 비공개 API 에 기대므로 OS 업데이트 뒤 실제로 일어날 수 있고, 요청한
    /// 사람에게 알리지 않으면 보이지 않는다. 비 fatal ERROR 를 지금 세션 id 로 보내고 로그.
    pub fn report_privacy_unavailable(&mut self, requested: i64, message: &str) {
        let error = ControlMessage {
            session_id: self.active_session_id,
            message: Some(format!(
                "화면 가리기를 켜지 못했습니다. Mac 화면이 그대로 보이는 상태입니다. ({message})"
            )),
            fatal: Some(false),
            ..ControlMessage::new(T::Error)
        };
        let _ = self.send_screen(&error);
        self.emit(HostEvent::log(
            "beamlink_privacy_mode_unavailable",
            vec![
                ("requested", requested.to_string()),
                ("message", message.to_string()),
            ],
        ));
    }

    /// 세션 중에도 바로 적용한다(재연결 없이 토글).
    fn apply_audio_preference(&mut self, wants_audio: bool) {
        if self.audio_requested == wants_audio {
            return;
        }
        self.audio_requested = wants_audio;
        self.emit(HostEvent::AudioPreferenceChanged {
            enabled: wants_audio,
        });
        let session_id = if self.running {
            self.active_session_id
        } else {
            None
        };
        let Some(session_id) = session_id else {
            return;
        };
        if wants_audio {
            self.s.audio.start(session_id);
        } else {
            self.s.audio.stop();
        }
    }

    /// 프라이버시 선호는 GUI 가 가상 디스플레이로 처리한다 — 바뀔 때만 알린다.
    fn apply_privacy_preference(&mut self, wants_privacy: bool) {
        if self.privacy_requested == Some(wants_privacy) {
            return;
        }
        self.privacy_requested = Some(wants_privacy);
        self.emit(HostEvent::PrivacyModeRequested {
            enabled: wants_privacy,
        });
    }

    /*
     * 폰 맞춤 가상 화면 (화면 숨기기 가상 디스플레이의 확장)
     *
     * 변경 전 정책 - 가상 디스플레이 크기는 늘 물리 모니터와 같았다. 폰 화면 크기는 Mac 이 몰랐다.
     * 변경 후 정책 - 폰이 VIDEO_CONFIG 에 `fit_display: true` 와 자기 화면 크기를 실으면 그 크기를 GUI 에
     *   `beamlink_display_fit_requested` 로 알린다(바뀐 때만, `false` 면 0×0). 가상 화면을 만들고 창을 옮기는
     *   일은 GUI 가 기존 화면 숨기기 경로로 한다. 키가 없으면(옛 폰) 아무것도 바뀌지 않는다.
     * 변경 이유 - 폰과 비율이 다른 모니터를 보내면 글자가 작고 여백이 생긴다(사용자 요청 2026-12-14).
     * 영향 범위 - fit 키를 보내는 폰의 화면 연결만.
     */
    fn apply_fit_preference(&mut self, size: (u16, u16)) {
        if self.fit_requested == Some(size) {
            return;
        }
        self.fit_requested = Some(size);
        self.emit(HostEvent::DisplayFitRequested {
            width: size.0,
            height: size.1,
        });
    }

    fn effective_video_config(&self) -> VideoEncoderConfig {
        self.s.quality.effective_config(&self.video_config)
    }

    /// VIDEO_CONFIG(Mac→폰): 적용 중인 설정 + `frame_ack: true` 항상. 화면 연결로.
    fn send_video_config(&mut self, session_id: Option<Uuid>) {
        let config = self.effective_video_config();
        let message =
            video_config_message(session_id, &config).map(|message| self.with_wake_macs(message));
        let sent = message.and_then(|message| {
            self.send_screen(&message)
                .map_err(|error| error.to_string())
        });
        if let Err(error) = sent {
            self.warn("beamlink_real_msquic_video_config_send_failed", error);
        }
    }

    /*
     * 잠든 Mac 깨우기 주소 알리기
     *
     * 변경 전 정책 - VIDEO_CONFIG·PAIRING_RESPONSE 에 Mac 하드웨어 주소가 없어 폰이 잠든 Mac 을 깨울 방법이 없었다.
     * 변경 후 정책 - 켜져 있는 `en*` 인터페이스의 하드웨어 주소(최대 4개)를 `wake_mac` 으로 싣는다. 주소를 모르면
     *   키를 싣지 않는다(지금 바이트 그대로). 옛 폰은 모르는 키를 무시한다.
     * 변경 이유 - 폰이 주소를 저장해 두었다가 연결이 안 될 때 같은 네트워크에서 Wake-on-LAN 으로 깨우게(사용자 요청 2026-12-14).
     * 영향 범위 - Mac→폰 VIDEO_CONFIG·PAIRING_RESPONSE 메시지에 선택 키 하나.
     */
    fn with_wake_macs(&self, mut message: ControlMessage) -> ControlMessage {
        if !self.config.wake_macs.is_empty() {
            message.wake_mac = Some(self.config.wake_macs.clone());
        }
        message
    }

    /// AUDIO_CONFIG: aac·48000·2·96000. 화면 연결로.
    fn send_audio_config(&mut self, session_id: Option<Uuid>) {
        let message = audio_config_message(session_id);
        if let Err(error) = self.send_screen(&message) {
            self.warn(
                "beamlink_real_msquic_audio_config_send_failed",
                error.to_string(),
            );
        }
    }

    /// Swift `startVideoStreaming`: 다른 연결 소속 캡처가 남아 있으면(조용한 재연결이
    /// 0.4초 정리보다 먼저 채택됨, 또는 화면을 넘겨받음) 재시작 체인으로 돌리고, 이 연결이
    /// 이미 돌리고 있으면 그대로 둔다.
    fn start_video_streaming(&mut self, session_id: Uuid) {
        if self.running && self.running_connection_serial != self.current {
            self.restart_video_streaming(session_id);
            return;
        }
        if self.running {
            return;
        }
        let config = self.effective_video_config();
        match self.s.video.start_capture(session_id, &config) {
            Ok(()) => self.capture_started(session_id),
            Err(error) => self.capture_start_failed(session_id, error),
        }
    }

    /// 캡처가 시작됐다: 이 연결 소속으로 기록하고(다음 연결의 START_VIDEO 가 옛 캡처를
    /// 가려낸다) 오디오 선호가 켜져 있으면 오디오도 시작한다.
    fn capture_started(&mut self, session_id: Uuid) {
        self.running = true;
        self.running_connection_serial = self.screen_owner.unwrap_or(self.current);
        self.active_session_id = Some(session_id);
        if self.audio_requested {
            self.s.audio.start(session_id);
        }
    }

    /// Swift `restartVideoStreaming`: 오디오·캡처를 멈추고 캡처가 완전히 멈추기를
    /// 기다린 뒤, 그때의 적용 설정으로 다시 시작한다(옛 연결 캡처, 해상도가 바뀌는
    /// 품질 단계). 동기로 끝나므로 그 사이 STOP 이 끼어들지 않는다.
    fn restart_video_streaming(&mut self, session_id: Uuid) {
        let generation = self.lifecycle_generation;
        self.s.audio.stop();
        self.running = false;
        self.active_session_id = None;
        let config = self.effective_video_config();
        match self
            .s
            .video
            .restart_capture(session_id, generation, &config)
        {
            Ok(()) => self.capture_started(session_id),
            Err(error) => self.capture_start_failed(session_id, error),
        }
    }

    /// 캡처 시작 실패(동기·비동기 모두): fatal ERROR 를 화면 연결에 보내고 멈춘다.
    pub fn capture_start_failed(&mut self, session_id: Uuid, error: CaptureStartError) {
        self.emit(HostEvent::VideoStreamStartFailed {
            session_id,
            message: error.message.clone(),
            code: error.code,
        });
        let message = ControlMessage {
            session_id: Some(session_id),
            code: error.code,
            message: Some(error.message),
            fatal: Some(true),
            ..ControlMessage::new(T::Error)
        };
        let _ = self.send_screen(&message);
        self.stop(false);
    }

    /// Swift `stop(includeClipboard:)`: 캡처·인코딩·오디오 정지, 세대 증가.
    /// 연결·리스너는 그대로.
    pub fn stop(&mut self, include_clipboard: bool) {
        if include_clipboard {
            self.s.clipboard.stop();
        }
        self.s.audio.stop();
        self.running = false;
        self.lifecycle_generation = self.lifecycle_generation.wrapping_add(1);
        self.active_session_id = None;
        self.s.video.stop_capture();
    }

    /// Swift `stopAndWaitForCaptureAsync`: 세대는 그대로 둔다.
    fn stop_and_wait(&mut self, include_clipboard: bool) {
        if include_clipboard {
            self.s.clipboard.stop();
        }
        self.s.audio.stop();
        self.running = false;
        self.active_session_id = None;
        self.s.video.stop_capture_and_wait();
    }

    /// PING: 보낸 연결의 control 스트림이 없으면(종료 직후 잔여 PING) PONG 생략.
    fn handle_ping(&mut self, message: &ControlMessage) {
        let serial = self.current;
        if !self
            .s
            .transport
            .is_control_stream_ready_on(self.transport_of(serial))
        {
            return;
        }
        let pong = pong_message(message);
        if let Err(error) = self.send_to(serial, &pong) {
            self.warn("beamlink_real_msquic_pong_send_failed", error.to_string());
        }
    }

    /// TELEMETRY_REPORT. 에코는 보낸 연결로, 품질·통계 반영은 화면 연결 것만.
    fn handle_telemetry_report(&mut self, message: &ControlMessage) {
        let serial = self.current;
        if let Some(echo) = telemetry_echo_message(message)
            && self
                .s
                .transport
                .is_control_stream_ready_on(self.transport_of(serial))
        {
            let _ = self.send_to(serial, &echo);
        }
        if !self.screen_allowed(serial) {
            return;
        }
        // 손실 유발 IDR 은 3초에 한 번: 보고마다 강제하면 손실을 만든 혼잡을
        // 더 키운다.
        if let Some(loss) = message.packet_loss_percent
            && loss >= LOSS_KEYFRAME_PERCENT
        {
            let now = self.s.clock.now();
            if self.keyframes.try_claim(now) {
                self.s.video.force_next_keyframe();
            }
        }
        self.stats.record_client_report(message);
        // 폰은 손실을 모를 때 -1 을 보낸다. 그대로 넘기면 평활 손실이 음수로
        // 오염된다.
        let reported_loss = message.packet_loss_percent.filter(|loss| *loss >= 0.0);
        let decision = self.s.quality.record(message.rtt_ms, reported_loss);
        if let Some(decision) = decision {
            self.apply_adaptive_quality(decision);
        }
    }

    fn apply_adaptive_quality(&mut self, decision: QualityDecision) {
        let previous = self.effective_video_config();
        self.s.quality.set_level(&decision);
        let applied = self.effective_video_config();
        self.emit(HostEvent::QualityChanged {
            level: decision.level.clone(),
            reason: decision.reason.clone(),
            config: applied,
        });
        let session_id = if self.running {
            self.active_session_id
        } else {
            None
        };
        self.send_video_config(session_id);
        let Some(session_id) = session_id else {
            return;
        };
        // 같은 해상도·fps·코덱이면 캡처를 다시 세우지 않고 bitrate 만 바꾼다(재시작은
        // 화면을 1초 넘게 멈춘다).
        let outcome = self.s.video.apply_quality_change(
            session_id,
            &previous,
            &applied,
            self.client_supports_frame_ack,
        );
        if outcome == QualityChangeOutcome::RestartCapture {
            self.restart_video_streaming(session_id);
        }
    }

    /// INPUT_EVENT: 주입 → (mouse_up/key_up 이면) 80ms 뒤 포커스 검사
    /// → 지연 표본(음수·60초 이상은 버림).
    /*
     * 변경 전 정책 - 지연 표본을 통계에만 넣고 줄은 내지 않았다. 버린 표본은 흔적이 없었다.
     * 변경 후 정책 - Swift `MsQuicServer.recordInputLatency` 처럼 `--verbose` 때만
     *   `input_latency`(latency_ms 소수 셋째 자리) 또는 버린 표본의
     *   `input_latency_unavailable`(reason=clock_domain_mismatch) 한 줄을 같은 필드 순서로 낸다.
     * 변경 이유 - Host CLI 출력 줄 계약을 Swift 와 같게 맞춘다.
     * 영향 범위 - timestamp_us·event_type 이 있는 INPUT_EVENT 의 verbose 로그 줄만. 통계·주입은 그대로.
     */
    fn handle_input_event(&mut self, message: &ControlMessage) {
        let receive_time_us = self.s.clock.wall_time_us();
        self.s.input.inject(message);
        if let (Some(InputEventType::MouseUp | InputEventType::KeyUp), Some(session_id)) =
            (message.event_type, message.session_id)
        {
            self.schedule(
                TEXT_FOCUS_CHECK_DELAY,
                TimerAction::TextFocusCheck { session_id },
            );
        }
        let (Some(send_time_us), Some(event_type)) = (message.timestamp_us, message.event_type)
        else {
            return;
        };
        let inject_time_us = self.s.clock.wall_time_us();
        let times = [
            ("send_time", send_time_us.to_string()),
            ("receive_time", receive_time_us.to_string()),
        ];
        match InputLatencySample::measure(
            event_type.as_str(),
            send_time_us,
            receive_time_us,
            inject_time_us,
        ) {
            Some(sample) => {
                let mut fields = vec![
                    ("latency_ms", format!("{:.3}", sample.latency_ms)),
                    ("type", event_type.as_str().to_string()),
                ];
                fields.extend(times);
                self.emit(HostEvent::verbose_log("input_latency", fields));
                self.stats.record_input_latency(&sample);
            }
            None => {
                let mut fields = vec![
                    ("reason", "clock_domain_mismatch".to_string()),
                    ("type", event_type.as_str().to_string()),
                ];
                fields.extend(times);
                self.emit(HostEvent::verbose_log("input_latency_unavailable", fields));
            }
        }
    }

    /// 연결의 첫 TERMINAL_* 에서만 채널 인수 — 미페어링 기기가
    /// handshake 만으로 활성 세션의 컨트롤러를 떨어뜨리지 못하게.
    fn handle_terminal_control(&mut self, message: ControlMessage) {
        let serial = self.current;
        let link = self.terminal_link(serial);
        let armed = self
            .connections
            .get_mut(&serial)
            .map(|client| std::mem::replace(&mut client.terminal_armed, true));
        if armed == Some(false) {
            self.s.terminal.link_took_over(&link);
        }
        self.s.terminal.handle_on(&link, message);
    }

    /// 이 연결의 터미널 fan-out 을 멈춘다. QUIC 연결은 한 번만 알리고, 옛 단일 연결은 정리할
    /// 때마다 알린다(옛 동작).
    fn end_terminal_link(&mut self, serial: u64) {
        let link = self.terminal_link(serial);
        let Some(client) = self.connections.get_mut(&serial) else {
            return;
        };
        if client.transport.is_some() {
            if client.terminal_ended {
                return;
            }
            client.terminal_ended = true;
        }
        self.s.terminal.link_ended(&link);
    }

    // MARK: - 인증 게이트

    /*
     * 변경 전 정책 - 인증 상태는 Host 하나에 "인증된 연결 번호" 하나로 있었다. 새 연결이 채택되면
     *   이전 연결의 인증은 무의미해졌다.
     * 변경 후 정책 - 인증은 연결별이다. 인증될 때 같은 기기의 이전 QUIC 연결(폰 재접속으로 남은
     *   연결)은 화면·주 연결 역할을 새 연결에 넘기고 조용히 닫는다. 인증 연결 상한을 넘으면
     *   `too_many_connections` 로 이 연결을 거절한다. 주 연결이 없으면 이 연결이 주 연결이 된다.
     * 변경 이유 - Host 다중 연결 + 보안 보강(사용자 결정): 이전 연결은 인증된 같은 기기만 대체할 수
     *   있다. 미인증 접속은 아무 연결도 대체하지 못한다.
     * 영향 범위 - DEVICE_AUTH 성공·페어링 승인. 혼자 붙은 폰은 전과 같다(재접속 때 옛 연결이
     *   남아 있었다면 그 연결이 닫힌다 — 옛 정책에서는 수락 때 닫혔다).
     */
    /// 인증 받아들이기. 상한으로 거절되면 `false`(이미 연결을 내보냈다).
    fn admit_connection(&mut self, serial: u64, device_id: &str) -> bool {
        self.supersede_same_device(serial, device_id);
        if let Some(connection) = self.transport_of(serial)
            && !self.s.transport.mark_connection_authenticated(connection)
        {
            self.reject_unauthorized_connection(auth_reason::TOO_MANY_CONNECTIONS);
            return false;
        }
        if let Some(client) = self.connections.get_mut(&serial) {
            client.authorized_device_id = Some(device_id.to_string());
        }
        if self.primary.is_none() && self.screen_owner.is_none() {
            self.claim_primary(serial);
        }
        self.sync_authorized_device();
        true
    }

    /// 같은 기기가 이전에 인증한 QUIC 연결을 정리한다(역할은 `serial` 이 넘겨받는다).
    fn supersede_same_device(&mut self, serial: u64, device_id: &str) {
        let previous: Vec<u64> = self
            .connections
            .iter()
            .filter(|(other, client)| {
                **other != serial
                    && client.transport.is_some()
                    && client.authorized_device_id.as_deref() == Some(device_id)
            })
            .map(|(other, _)| *other)
            .collect();
        for old in previous {
            if self.screen_owner == Some(old) {
                self.screen_owner = Some(serial);
            }
            if self.primary == Some(old) {
                self.primary = Some(serial);
                if let Some(connection) = self.transport_of(serial) {
                    self.s.transport.set_primary_connection(Some(connection));
                }
            }
            self.end_terminal_link(old);
            if let Some(connection) = self.transport_of(old) {
                self.s.transport.close_connection(connection);
            }
            self.forget_connection(old);
        }
    }

    fn handle_device_auth(&mut self, message: &ControlMessage) {
        let token = message.auth_token.as_deref().filter(|token| {
            !token.is_empty() && token.len() <= ControlMessage::MAX_AUTH_TOKEN_BYTES
        });
        let Some(token) = token else {
            self.reject_unauthorized_connection(auth_reason::PAIRING_REQUIRED);
            return;
        };
        let store = TrustedDeviceStore::load(&self.config.trust_store_path);
        let Some(device) = store.device_presenting(token) else {
            self.reject_unauthorized_connection(auth_reason::PAIRING_REQUIRED);
            return;
        };
        if device.blocked {
            self.reject_unauthorized_connection(auth_reason::DEVICE_BLOCKED);
            return;
        }
        let (device_id, device_name) = (device.id.clone(), device.name.clone());
        let serial = self.current;
        if !self.admit_connection(serial, &device_id) {
            return;
        }
        self.emit(HostEvent::DeviceAuthenticated {
            device_id,
            device_name,
        });
        self.replay_held_messages(serial);
    }

    fn hold_until_authorized(&mut self, message: ControlMessage) {
        let serial = self.current;
        let Some(client) = self.connections.get_mut(&serial) else {
            return;
        };
        let first_for_connection = !client.held_started;
        client.held_started = true;
        if client.held_before_auth.len() >= MAX_HELD_BEFORE_AUTH {
            self.reject_unauthorized_connection(auth_reason::PAIRING_REQUIRED);
            return;
        }
        client.held_before_auth.push(message);
        if first_for_connection {
            // 마감은 첫 보관 메시지부터 센다(승인 대기 중인 연결은 면제).
            self.schedule(
                DEVICE_AUTH_DEADLINE,
                TimerAction::DeviceAuthDeadline { serial },
            );
        }
    }

    fn replay_held_messages(&mut self, serial: u64) {
        let held = match self.connections.get_mut(&serial) {
            Some(client) => std::mem::take(&mut client.held_before_auth),
            None => return,
        };
        for message in held {
            self.dispatch(serial, message);
            self.run_deferred();
        }
    }

    fn reject_unauthorized_connection(&mut self, reason: &str) {
        let serial = self.current;
        if let Some(client) = self.connections.get_mut(&serial) {
            client.held_before_auth.clear();
        }
        self.emit(HostEvent::DeviceAuthFailed {
            reason: reason.to_string(),
        });
        self.host_disconnect(serial, reason);
    }

    /// Mac 이 기기를 철회·차단했다: 그 기기로 인증된 연결을 모두 끊는다.
    pub fn revoke_device(&mut self, device_id: &str, reason: &str) {
        let targets: Vec<u64> = self
            .connections
            .iter()
            .filter(|(_, client)| client.authorized_device_id.as_deref() == Some(device_id))
            .map(|(serial, _)| *serial)
            .collect();
        for serial in targets {
            if let Some(client) = self.connections.get_mut(&serial) {
                client.authorized_device_id = None;
            }
            self.sync_authorized_device();
            self.host_disconnect(serial, reason);
        }
    }

    // MARK: - 페어링

    fn handle_pairing_request(&mut self, message: ControlMessage) {
        let (Some(device_name), Some(fingerprint)) = (
            message.device_name.clone(),
            message.public_key_fingerprint.clone(),
        ) else {
            self.send_pairing_reject(reject_reason::INVALID_REQUEST);
            return;
        };
        let serial = self.current;
        if let Some(client) = self.connections.get_mut(&serial) {
            client.pairing_requested = true;
        }

        if let Some(expected_pin) = self.config.expected_pin.clone()
            && !expected_pin.is_empty()
            && verify_pin(&expected_pin, &fingerprint).is_err()
        {
            self.pairing_rejected(&device_name, "pinMismatch", reject_reason::PIN_MISMATCH);
            return;
        }

        if !self.config.require_pairing_approval {
            self.approve_pairing(&message, "approved");
            return;
        }

        // 신뢰 파일은 요청마다 다시 읽는다 — GUI 의 차단 변경이 실행 중인
        // 리스너에 바로 반영된다.
        let store = TrustedDeviceStore::load(&self.config.trust_store_path);
        if store.is_blocked(&fingerprint) {
            self.pairing_rejected(&device_name, "blocked", reject_reason::BLOCKED);
            return;
        }
        /*
         * QR 1회용 비밀로 승인
         *
         * 변경 전 정책 - 차단되지 않은 페어링 요청은 모두 GUI 승인 알럿(30초)을 거쳤다.
         * 변경 후 정책 - 요청의 `pairing_secret` 이 GUI 가 연 offer 와 맞으면 offer 를 먼저 태우고 알럿 없이
         *   승인한다(결과 사유 "offer"). 비밀이 없거나 틀리거나 만료됐으면 지금처럼 알럿으로 간다. 차단 기기는
         *   비밀이 맞아도 위에서 이미 거절된다.
         * 변경 이유 - 화면의 QR 을 스캔한 폰은 이 Mac 앞에 있었다는 증거다(2026-12-24, QR 한 번으로 끝).
         * 영향 범위 - 새 폰의 QR 페어링만. 수동 입력·옛 폰·Mac 클라이언트는 비밀이 없어 그대로다.
         */
        if let Some(secret) = message.pairing_secret.as_deref()
            && self.s.pairing.take_offer(secret)
        {
            self.approve_pairing(&message, "offer");
            return;
        }
        // 비밀 없이는 전에 본 폰이라도 자동 승인하지 않는다: 지문은 자기 신고라
        // Mac 알럿을 거친다.
        let request_id = random_uuid(self.s.random.as_mut())
            .hyphenated()
            .encode_upper(&mut Uuid::encode_buffer())
            .to_string();
        self.emit(HostEvent::PairingRequest {
            request_id: request_id.clone(),
            device_name: device_name.clone(),
            fingerprint,
        });
        self.s.pairing.register(&request_id);
        self.pending_pairings.push(PendingPairing {
            request_id,
            request: message,
            device_name,
            serial,
            deadline: self.s.clock.now() + PAIRING_RESPONSE_TIMEOUT,
        });
    }

    fn poll_pairing(&mut self, now: Duration) {
        let mut index = 0;
        while index < self.pending_pairings.len() {
            let pending = &self.pending_pairings[index];
            let outcome = match self.s.pairing.take_decision(&pending.request_id) {
                Some(decision) if decision.received_at < pending.deadline => Some(decision.approve),
                Some(_) => None,
                None if now >= pending.deadline => None,
                None => {
                    index += 1;
                    continue;
                }
            };
            let pending = self.pending_pairings.remove(index);
            self.decide_pairing(pending, outcome);
            // 결정이 목록을 바꿀 수 있어 처음부터 다시 본다(이미 본 항목은 결정이 없다).
            index = 0;
        }
    }

    fn decide_pairing(&mut self, pending: PendingPairing, outcome: Option<bool>) {
        self.s.pairing.unregister(&pending.request_id);
        let serial = pending.serial;
        if !self.connections.contains_key(&serial) {
            self.emit(HostEvent::PairingAbandoned {
                request_id: pending.request_id,
                device_name: pending.device_name,
            });
            return;
        }
        let previous = std::mem::replace(&mut self.current, serial);
        match outcome {
            Some(true) => self.approve_pairing(&pending.request, "approved"),
            Some(false) => {
                self.pairing_rejected(&pending.device_name, "rejected", reject_reason::REJECTED)
            }
            None => {
                self.pairing_rejected(&pending.device_name, "timeout", reject_reason::TIMED_OUT)
            }
        }
        self.current = previous;
        // 대기 동안 이 연결에서 들어온 메시지는 Swift 의 막혀 있던 폴 루프처럼 이제 순서대로.
        while !self.is_pairing_pending_for(serial) {
            let Some(message) = self
                .connections
                .get_mut(&serial)
                .and_then(|client| client.blocked_while_pairing.pop_front())
            else {
                break;
            };
            self.dispatch(serial, message);
            self.run_deferred();
        }
    }

    /// 승인: 토큰을 발급해 폰에 한 번 보내고 해시만 이벤트로 넘긴다. 이어서
    /// 이 연결 인증 + MONITOR_LIST(주 연결이면) + 보관 메시지 재생.
    fn approve_pairing(&mut self, request: &ControlMessage, reason: &str) {
        let serial = self.current;
        let device_name = request
            .device_name
            .clone()
            .unwrap_or_else(|| "Phone".to_string());
        let device_id = match request.device_id {
            Some(device_id) => upper_uuid(device_id),
            None => upper_uuid(random_uuid(self.s.random.as_mut())),
        };
        let issued = match DeviceToken::issue(self.s.random.as_mut()) {
            Ok(issued) => issued,
            Err(error) => {
                self.warn(
                    "beamlink_real_msquic_pairing_response_send_failed",
                    error.to_string(),
                );
                return;
            }
        };
        let response = pairing_response_message(self.config.host_name.as_deref(), &issued.token)
            .map(|response| self.with_wake_macs(response));
        let sent = response.and_then(|response| {
            self.send_to(serial, &response)
                .map_err(|error| error.to_string())
        });
        if let Err(error) = sent {
            self.warn("beamlink_real_msquic_pairing_response_send_failed", error);
            return;
        }
        if !self.admit_connection(serial, &device_id) {
            return;
        }
        self.emit(HostEvent::PairingResult {
            device_name,
            approved: true,
            reason: reason.to_string(),
            device_id: Some(device_id),
            fingerprint: Some(request.public_key_fingerprint.clone().unwrap_or_default()),
            token_hash: Some(issued.hash),
        });
        if self.primary == Some(serial) {
            self.s.monitors.send_monitor_list();
        }
        self.replay_held_messages(serial);
    }

    fn pairing_rejected(&mut self, device_name: &str, result_reason: &str, wire_reason: &str) {
        self.emit(HostEvent::PairingResult {
            device_name: device_name.to_string(),
            approved: false,
            reason: result_reason.to_string(),
            device_id: None,
            fingerprint: None,
            token_hash: None,
        });
        self.send_pairing_reject(wire_reason);
    }

    fn send_pairing_reject(&mut self, reason: &str) {
        let message = pairing_reject_message(reason);
        if let Err(error) = self.send_to(self.current, &message) {
            self.warn(
                "beamlink_real_msquic_pairing_reject_send_failed",
                error.to_string(),
            );
        }
    }

    // MARK: - 수명주기

    /// 옛 단일 연결 전송의 수락: 새 연결이 이전 연결을 대체한다(이전 연결의 상태는
    /// 정리 없이 버린다 — 옛 정책 그대로). 화면 assertion·깨우기 반복은 여기서 하지 않는다
    /// (START_VIDEO 에서만). Swift 수락 콜백이 부르던 사용자 활동 선언 한 번은 그대로 둔다.
    pub fn note_client_connected(&mut self, remote_address: Option<String>) {
        let replaced: Vec<u64> = self
            .connections
            .iter()
            .filter(|(_, client)| client.transport.is_none())
            .map(|(serial, _)| *serial)
            .collect();
        for serial in replaced {
            self.drop_connection_state(serial);
        }
        self.open_connection(None, remote_address);
    }

    /*
     * 변경 전 정책 - QUIC 수락은 이전 연결을 대체했다(연결은 하나).
     * 변경 후 정책 - 새 연결을 따로 등록하고 다른 연결은 그대로 둔다. 인증 게이트가 꺼져 있으면
     *   바로 인증 연결로 표시하고, 상한이면 거절한다.
     * 변경 이유 - Host 다중 연결(사용자 결정).
     * 영향 범위 - 실제 QUIC 서버의 수락 이벤트. 혼자 붙은 폰은 전과 같은 이벤트·호출이다.
     */
    fn connection_opened(&mut self, connection: ConnectionId, remote_address: Option<String>) {
        // 연결 번호 없는 옛 자리(연결 전 자리 포함)는 실제 연결과 섞지 않는다.
        let legacy: Vec<u64> = self
            .connections
            .iter()
            .filter(|(_, client)| client.transport.is_none())
            .map(|(serial, _)| *serial)
            .collect();
        for serial in legacy {
            self.drop_connection_state(serial);
        }
        let serial = self.open_connection(Some(connection), remote_address);
        if !self.config.require_pairing_approval
            && !self.s.transport.mark_connection_authenticated(connection)
        {
            let previous = std::mem::replace(&mut self.current, serial);
            self.reject_unauthorized_connection(auth_reason::TOO_MANY_CONNECTIONS);
            self.current = previous;
        }
    }

    fn open_connection(
        &mut self,
        transport: Option<ConnectionId>,
        remote_address: Option<String>,
    ) -> u64 {
        // 새 연결은 아직 표에 없다 — 0(연결 전 자리)을 빼면 살아 있는 전부.
        self.emit_peers(0);
        self.emit(HostEvent::ConnectionAccepted { remote_address });
        self.s.display.declare_user_activity();
        // 이전 세션의 프라이버시 선택을 잊는다 — 남겨 두면 다음 폰의 같은 요청이
        // "변화 없음"으로 묻혀 실드가 다시 안 올라간다. 화면 연결이 살아 있으면 그대로.
        if self.screen_owner.is_none() {
            self.privacy_requested = None;
            self.fit_requested = None;
        }
        self.stats.connection_accepted();
        self.s.resources.reset();
        self.connection_serial = self.connection_serial.wrapping_add(1);
        let serial = self.connection_serial;
        self.connections.insert(serial, Client::new(transport));
        if let Some(connection) = transport {
            self.by_transport.insert(connection, serial);
        }
        self.sync_authorized_device();
        serial
    }

    /// 연결 상태를 정리 없이 버린다(대체·정리 끝).
    fn drop_connection_state(&mut self, serial: u64) {
        if let Some(client) = self.connections.remove(&serial)
            && let Some(connection) = client.transport
        {
            self.by_transport.remove(&connection);
        }
        if self.screen_owner == Some(serial) {
            self.screen_owner = None;
        }
        if self.primary == Some(serial) {
            self.primary = None;
        }
    }

    /// 정리가 끝난 QUIC 연결의 상태를 지운다. 옛 단일 연결은 다음 수락이 대체할 때까지 둔다.
    fn forget_connection(&mut self, serial: u64) {
        if self.transport_of(serial).is_some() {
            self.drop_connection_state(serial);
        }
    }

    /// 옛 단일 연결 전송이 보고한 현재 연결 종료.
    pub fn connection_shutdown(&mut self, reason: &str) {
        self.shutdown_connection(self.connection_serial, reason);
    }

    /// 전송 계층이 보고한 연결 종료.
    fn shutdown_connection(&mut self, serial: u64, reason: &str) {
        self.emit_peers(serial);
        self.emit(HostEvent::QuicShutdown {
            reason: reason.to_string(),
        });
        if reason == PEER_SHUTDOWN {
            // 폰이 직접 닫음: DISCONNECT 가 shutdown 콜백보다 늦게 올 수 있어
            // 0.4초 기다린다. 그 사이 연결이 정리되면(DISCONNECT·대체) 이 정리는 폐기.
            if let Some(client) = self.connections.get_mut(&serial) {
                client.shutting_down = true;
            }
            if self.transport_of(serial).is_some() {
                // 닫히는 QUIC 연결의 터미널 fan-out 은 바로 멈춘다 — 그 사이 붙은 새 연결이
                // 이 연결을 살아 있는 다른 연결로 보지 않게.
                self.end_terminal_link(serial);
            }
            self.schedule(
                PEER_SHUTDOWN_CLEANUP_DELAY,
                TimerAction::PeerShutdownCleanup { serial },
            );
        } else {
            // 링크 끊김: 잠그지 않고 정리만.
            if self.release_connection_resources(serial) {
                self.stop(true);
            }
            self.forget_connection(serial);
        }
    }

    /// 연결 끊김 정리. 터미널·PTY 는 살려 둔다. 가장 최근 연결(옛 단일 연결) 기준.
    pub fn note_client_disconnected(&mut self) {
        self.release_connection_resources(self.connection_serial);
    }

    /*
     * 변경 전 정책 - 연결 끊김 정리는 늘 Host 전체였다: 다운로드 취소·파일 스트림 abort·업로드
     *   삭제·입력 리셋·화면 assertion 해제·통계 세션 종료·터미널 fan-out 중지, 이어서 캡처 정지.
     * 변경 후 정책 - 다른 인증 연결이 없으면(혼자 붙은 연결) 전과 같다. 다른 인증 연결이 있으면
     *   끝난 연결이 맡던 것만 정리한다: 주 연결이었으면 파일, 화면 연결이었으면 입력·assertion·
     *   통계·캡처, 그리고 그 연결의 터미널 fan-out. 반환값이 true 면 호출자가 캡처를 멈춘다.
     * 변경 이유 - Host 다중 연결(사용자 결정): 미인증 접속 거절·다른 기기의 종료가 화면 연결을
     *   멈추면 안 된다.
     * 영향 범위 - 모든 연결 종료 경로(링크 끊김·DISCONNECT·Host 주도 끊기·인증 거절).
     */
    /*
     * 화면 세션 종료 시 프라이버시·맞춤 상태 초기화 및 GUI 통지
     *
     * 변경 전 정책 - 다른 인증 연결(원격 Mac 터미널 등)이 남아 있으면 GUI 에 `others > 0` 만 알려져
     *   화면 세션이 끝나도 가상 디스플레이·가리기·로컬 입력 감시가 해제되지 않았다. `privacy_requested`·
     *   `fit_requested` 도 다음 연결 수락 전까지 남아 있었다.
     * 변경 후 정책 - 화면 세션 주인(`was_screen`) 또는 마지막 연결(`sole`)이 끝날 때 `privacy_requested`·
     *   `fit_requested` 를 즉시 비우고 `ScreenSessionEnded` 이벤트를 낸다.
     * 변경 이유 - 다른 Mac 연결이 붙어 있는 상태에서 폰이 끊기면 가상화면이 영구 미해제되고 로컬 입력 감지가
     *   남아 오작동하던 결함 수정.
     * 영향 범위 - 화면 세션 주인 또는 단독 연결의 모든 종료 경로. 원격 Mac 터미널 연결만 끊길 때는 발행하지 않는다.
     */
    fn release_connection_resources(&mut self, serial: u64) -> bool {
        let sole = self.is_sole_connection(serial);
        let was_primary = self.primary == Some(serial);
        let was_screen = self.screen_owner == Some(serial);
        if sole || was_primary {
            self.s.router.cancel_downloads();
            self.s.transport.close_file_stream();
            self.s.router.discard_uploads();
        }
        if sole || was_screen {
            self.s.input.reset_state();
            self.s.display.end_assertion();
            self.stats.connection_ended();
            self.privacy_requested = None;
            self.fit_requested = None;
            // 단독 연결(sole)은 ConnectionPeers { others: 0 } + 종료 줄로 GUI 가 이미 정리한다.
            // 다른 연결(원격 Mac 등)이 남아 있을 때 화면 세션 주인이 끝난 경우에만 별도 이벤트를 낸다.
            if was_screen && !sole {
                self.emit(HostEvent::ScreenSessionEnded);
            }
        }
        self.end_terminal_link(serial);
        if was_screen {
            self.screen_owner = None;
        }
        if was_primary {
            self.clear_primary();
        }
        sole || was_screen
    }

    /// 폰이 일부러 끝낸 세션(DISCONNECT 또는 peer_shutdown 지연 정리). 잠금·
    /// 슬립: DISCONNECT 명시값 → VIDEO_CONFIG 기억값 → 기본 true/true. 같은 종료를
    /// 두 경로가 보고하므로 잠금은 처음 한 번만. 가장 최근 연결(옛 단일 연결) 기준.
    pub fn handle_client_initiated_disconnect(
        &mut self,
        lock_screen: Option<bool>,
        sleep_display: Option<bool>,
    ) {
        self.client_disconnect(self.connection_serial, lock_screen, sleep_display, false);
    }

    /// 연결 `serial` 이 일부러 끝냈다. 잠금·슬립은 화면 연결(또는 혼자 붙은 연결)일 때만,
    /// `quiet` 면 하지 않는다.
    fn client_disconnect(
        &mut self,
        serial: u64,
        lock_screen: Option<bool>,
        sleep_display: Option<bool>,
        quiet: bool,
    ) {
        let already_handled = self
            .connections
            .get_mut(&serial)
            .map(|client| std::mem::replace(&mut client.handled_client_disconnect, true))
            .unwrap_or(true);
        let screen_affected = self.release_connection_resources(serial);
        if screen_affected {
            self.stop(true);
        }
        if already_handled || quiet || !screen_affected {
            return;
        }
        let should_lock = lock_screen
            .or(self.video_config_lock_screen)
            .unwrap_or(true);
        let should_sleep = sleep_display
            .or(self.video_config_sleep_display)
            .unwrap_or(true);
        if !should_lock && !should_sleep {
            return;
        }
        // wake assertion 을 먼저 놓아야 슬립 직후 화면이 다시 켜지지 않는다.
        self.s.display.end_assertion();
        let locked = should_lock && self.s.display.lock_screen();
        if should_sleep {
            self.s.display.sleep_displays(locked);
        }
    }

    /// Host 가 끊는다(로컬 입력·GUI 요청): 잠그지 않고 리스너 유지. 대상은 화면 연결, 없으면
    /// 주 연결, 없으면 가장 최근 연결.
    pub fn handle_host_initiated_disconnect(&mut self, reason: &str) {
        let serial = self
            .screen_owner
            .or(self.primary)
            .unwrap_or(self.connection_serial);
        self.host_disconnect(serial, reason);
    }

    /// Host 가 연결 `serial` 만 끊는다(다른 연결은 그대로).
    fn host_disconnect(&mut self, serial: u64, reason: &str) {
        if self.release_connection_resources(serial) {
            self.stop(true);
        }
        self.s
            .transport
            .disconnect_connection(self.transport_of(serial), reason);
        self.emit_peers(serial);
        self.emit(HostEvent::HostDisconnectedClient {
            reason: reason.to_string(),
        });
        self.forget_connection(serial);
    }

    // MARK: - 통계

    /// 2초 창을 닫고, 세션이 있으면 스냅샷을 이벤트로 내고 돌려준다.
    pub fn emit_stats(&mut self) -> Option<StatsSnapshot> {
        let window = self.stats.take_window();
        if !window.session_active {
            return None;
        }
        let host = self.s.resources.sample();
        let flow = self.s.video.flow_stats();
        let frame_ack = self.client_supports_frame_ack;
        let snapshot = StatsSnapshot {
            fps: window.fps(),
            video_bitrate_bps: window.video_bitrate_bps(),
            audio_bitrate_bps: window.audio_bitrate_bps(),
            datagrams_sent: window.datagrams_sent,
            datagrams_outstanding: self.s.transport.outstanding_datagram_count(),
            dropped_frames: self.s.video.dropped_frame_count(),
            frame_ack,
            frame_window: flow.frame_window,
            frames_in_flight: flow.frames_in_flight,
            frame_ack_min_rtt_ms: flow.min_rtt_ms,
            frame_ack_srtt_ms: flow.smoothed_rtt_ms,
            flow_bitrate_bps: if frame_ack {
                flow.flow_bitrate_bps
            } else {
                None
            },
            control_messages: window.control_messages,
            input_latency_avg_ms: window.input_latency_avg_ms,
            input_latency_p95_ms: window.input_latency_p95_ms,
            input_latency_count: window.input_latency_count,
            rtt_ms: self.s.quality.smoothed_rtt_ms().unwrap_or(0.0),
            loss_pct: self.s.quality.smoothed_loss_percent().unwrap_or(0.0),
            client: window.client,
            host,
            quality: self.effective_video_config(),
        };
        self.emit(HostEvent::Stats(Box::new(snapshot.clone())));
        Some(snapshot)
    }
}

// MARK: - 송신 메시지(와이어 골든 대상)

fn upper_uuid(uuid: Uuid) -> String {
    uuid.hyphenated()
        .encode_upper(&mut Uuid::encode_buffer())
        .to_string()
}

/// Swift `sendVideoConfig` 가 만드는 VIDEO_CONFIG. 값이 와이어 폭을 넘거나
/// 검증에 걸리면 오류(Swift 는 생성자 throw → 송신 실패 로그).
pub fn video_config_message(
    session_id: Option<Uuid>,
    config: &VideoEncoderConfig,
) -> Result<ControlMessage, String> {
    let narrow = |value: i32, field: &str| {
        u16::try_from(value).map_err(|_| format!("{field} {value} does not fit UInt16"))
    };
    let message =
        ControlMessage {
            session_id,
            default_width: Some(narrow(config.width, "width")?),
            default_height: Some(narrow(config.height, "height")?),
            default_fps: Some(narrow(config.frames_per_second, "fps")?),
            target_bitrate_bps: Some(u32::try_from(config.target_bitrate_bps).map_err(|_| {
                format!("bitrate {} does not fit UInt32", config.target_bitrate_bps)
            })?),
            codec: Some(config.codec.as_str().to_string()),
            // 이 Host 는 FRAME_ACK 를 안다. 옛 폰은 키를 무시한다.
            frame_ack: Some(true),
            ..ControlMessage::new(T::VideoConfig)
        };
    message.validated().map_err(|error| error.to_string())
}

/// Swift `sendAudioConfig` 가 만드는 AUDIO_CONFIG.
pub fn audio_config_message(session_id: Option<Uuid>) -> ControlMessage {
    let audio = AudioEncoderConfig::DEFAULT;
    ControlMessage {
        session_id,
        target_bitrate_bps: Some(audio.bitrate_bps as u32),
        sample_rate: Some(audio.sample_rate as u32),
        channel_count: Some(audio.channels as u16),
        stream_id: Some(AUDIO_STREAM_ID),
        codec: Some(audio.codec.as_str().to_string()),
        ..ControlMessage::new(T::AudioConfig)
    }
}

/// PING 의 session_id·timestamp_us·sequence 를 그대로 돌려주는 PONG.
pub fn pong_message(ping: &ControlMessage) -> ControlMessage {
    ControlMessage {
        session_id: ping.session_id,
        timestamp_us: ping.timestamp_us,
        sequence: ping.sequence,
        ..ControlMessage::new(T::Pong)
    }
}

/// TELEMETRY_REPORT 에코: 같은 type 으로 session_id·timestamp_us 만.
/// timestamp_us 가 없으면 에코하지 않는다.
pub fn telemetry_echo_message(report: &ControlMessage) -> Option<ControlMessage> {
    let timestamp_us = report.timestamp_us?;
    Some(ControlMessage {
        session_id: report.session_id,
        timestamp_us: Some(timestamp_us),
        ..ControlMessage::new(T::TelemetryReport)
    })
}

/// 폰이 보낸 맞춤 요청을 크기로(끔·크기 없음은 0×0). 너무 작은 값은 맞추지 않는다.
pub fn fit_size(enabled: bool, width: Option<u16>, height: Option<u16>) -> (u16, u16) {
    match (enabled, width, height) {
        (true, Some(w), Some(h)) if w >= 320 && h >= 320 => (w, h),
        _ => (0, 0),
    }
}

/// PAIRING_RESPONSE: `message` "Pairing accepted", Mac 이름, accepted, 토큰.
pub fn pairing_response_message(
    host_name: Option<&str>,
    auth_token: &str,
) -> Result<ControlMessage, String> {
    ControlMessage {
        message: Some("Pairing accepted".to_string()),
        device_name: host_name.map(str::to_string),
        accepted: Some(true),
        auth_token: Some(auth_token.to_string()),
        ..ControlMessage::new(T::PairingResponse)
    }
    .validated()
    .map_err(|error| error.to_string())
}

/// MONITOR_SELECTED(`monitor_id` 만).
pub fn monitor_selected_message(monitor_id: &str) -> ControlMessage {
    ControlMessage {
        monitor_id: Some(monitor_id.to_string()),
        ..ControlMessage::new(T::MonitorSelected)
    }
}

pub fn pairing_reject_message(reason: &str) -> ControlMessage {
    ControlMessage {
        reason: Some(reason.to_string()),
        ..ControlMessage::new(T::PairingReject)
    }
}
