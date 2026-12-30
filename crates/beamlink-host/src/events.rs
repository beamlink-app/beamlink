//! 세션 코어가 내는 이벤트. Swift 는 같은 시점에 stdout 한 줄(`printRawEvent`·
//! `log`)을 찍었다. 그 줄의 형식(IPC 계약)은 출력 쪽이 정하므로 여기서는 이름과
//! 값만 타입으로 고정하고 직렬화는 하지 않는다. 각 변형 문서의 `beamlink_*` 는
//! Swift 가 같은 시점에 찍던 이벤트 이름이다.

use beamlink_protocol::{ErrorCode, Uuid};

use crate::VideoEncoderConfig;
use crate::stats::StatsSnapshot;

#[derive(Debug, Clone, PartialEq)]
pub enum HostEvent {
    /// `beamlink_connection_peers` (others) — 바로 다음 수락·종료 줄이 가리키는 연결을 뺀, 살아 있는 다른
    /// 연결 수. 그 줄 바로 앞에 낸다. GUI 는 다른 연결이 남아 있으면 세션 정리·비공개 세션 시작을 건너뛴다.
    ConnectionPeers { others: usize },
    /// `beamlink_real_msquic_connection_accepted` (remote_address).
    ConnectionAccepted { remote_address: Option<String> },
    /// `beamlink_quic_shutdown` (reason: `transport_shutdown`·`peer_shutdown`·
    /// `protocol_version_mismatch`).
    QuicShutdown { reason: String },
    /// `beamlink_pairing_request`: GUI 가 승인 알럿을 띄우고 `pairingRespond`
    /// 로 답한다([`crate::PairingInbox`]).
    PairingRequest {
        request_id: String,
        device_name: String,
        fingerprint: String,
    },
    /// `beamlink_pairing_result`. 승인일 때만 device_id·fingerprint·token_hash
    /// 가 있다(거절은 device_name·approved·reason 3개만).
    PairingResult {
        device_name: String,
        approved: bool,
        /// `approved`·`pinMismatch`·`blocked`·`rejected`·`timeout`.
        reason: String,
        device_id: Option<String>,
        fingerprint: Option<String>,
        /// 토큰 원문이 아닌 SHA-256 hex. GUI 가 이것만 신뢰 파일에 저장한다.
        token_hash: Option<String>,
    },
    /// Swift 에 없는 이벤트: 승인 대기 중에 새 연결이 채택돼 결정을 옛 연결에
    /// 돌려줄 수 없어 버렸다. 직렬화(또는 생략)는 출력 쪽이 정한다.
    PairingAbandoned {
        request_id: String,
        device_name: String,
    },
    /// `beamlink_device_authenticated`.
    DeviceAuthenticated {
        device_id: String,
        device_name: String,
    },
    /// `beamlink_device_auth_rejected`(로그) + `beamlink_device_auth_failed`.
    /// reason: `pairing_required`·`device_blocked`.
    DeviceAuthFailed { reason: String },
    /// 폰이 보낸 DISCONNECT — `beamlink_real_msquic_client_disconnected`(로그) +
    /// `beamlink_client_disconnected`(session_id·reason, 없으면 "").
    ClientDisconnected {
        session_id: Option<Uuid>,
        reason: Option<String>,
    },
    /// Host 가 끊음(로컬 입력·인증 거절·revoke) — `beamlink_client_disconnected`
    /// (reason 만).
    HostDisconnectedClient { reason: String },
    /// `beamlink_privacy_mode_requested` — 값이 바뀔 때만.
    PrivacyModeRequested { enabled: bool },
    /// `beamlink_display_fit_requested` — 폰이 가상 화면을 자기 화면 크기(픽셀)에 맞춰 달라고 했다.
    /// 0×0 이면 맞추기 끔. 값이 바뀔 때만.
    DisplayFitRequested { width: u16, height: u16 },
    /// `beamlink_screen_session_ended` — 화면 세션 주인(`screen_owner`)이 끊겼거나 마지막 연결이 끝났다.
    /// 다른 연결(원격 Mac 터미널 등)이 남아 있어도 GUI 가 가상 디스플레이·가리기·로컬 입력 감시를 즉시 내리게 한다.
    ScreenSessionEnded,
    /// `beamlink_real_msquic_audio_preference_changed` — 값이 바뀔 때만.
    AudioPreferenceChanged { enabled: bool },
    /// `beamlink_real_msquic_quality_changed`.
    QualityChanged {
        level: String,
        reason: String,
        config: VideoEncoderConfig,
    },
    /// `beamlink_real_msquic_video_stream_start_failed` — 이어서 fatal ERROR 를
    /// 폰에 보내고 캡처를 멈춘다.
    VideoStreamStartFailed {
        session_id: Uuid,
        message: String,
        code: Option<ErrorCode>,
    },
    /// 2초 주기 `beamlink_stats` 의 값. 세션이 없으면 내지 않는다.
    Stats(Box<StatsSnapshot>),
    /// 보내기 실패 등 경고 한 줄(`event` 는 Swift 로그 이름 그대로).
    Warning {
        event: &'static str,
        message: String,
    },
    /// `beamlink_input_injection_blocked`(reason `accessibility_permission_missing`) —
    /// 손쉬운 사용 권한이 없어 주입을 막았다. 권한이 다시 생길 때까지 한 번만.
    InputInjectionBlocked { operation: &'static str },
    /// W6(파일·클립보드·모니터·HOST_WAKE)의 로그 한 줄. `event` 와 필드 이름·순서는
    /// Swift `log`/`logVerbose` 호출 그대로다. `verbose` 면 Swift 가 `--verbose` 때만
    /// 찍던 줄이다. 직렬화는 출력 쪽이 한다.
    Log {
        event: &'static str,
        verbose: bool,
        fields: Vec<(&'static str, String)>,
    },
}

impl HostEvent {
    /// [`HostEvent::Log`] 를 만든다(verbose 아님).
    pub fn log(event: &'static str, fields: Vec<(&'static str, String)>) -> Self {
        HostEvent::Log {
            event,
            verbose: false,
            fields,
        }
    }

    /// `--verbose` 때만 찍던 [`HostEvent::Log`].
    pub fn verbose_log(event: &'static str, fields: Vec<(&'static str, String)>) -> Self {
        HostEvent::Log {
            event,
            verbose: true,
            fields,
        }
    }
}
