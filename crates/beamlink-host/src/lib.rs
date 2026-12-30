//! BeamLink Host 세션 코어 — Swift `Sources/BeamLinkHost/main.swift` 의
//! `CLIStreamingSession` 중 세션 범위(인증·영상·제어
//! 의 세션 쪽 부수 효과)를 옮긴 것.
//!
//! 구성:
//! - [`HostSession`]: 페어링(PAIRING_REQUEST → 승인 대기 30초 → PAIRING_RESPONSE/
//!   REJECT), 인증 게이트(DEVICE_AUTH·보관 64개·10초 마감), HELLO·VIDEO_CONFIG·
//!   AUDIO_CONFIG·START/STOP_VIDEO·REQUEST_KEYFRAME·FRAME_ACK·TELEMETRY·PING·
//!   DISCONNECT, 연결 수명주기·종료 3경로·잠금/슬립 우선순위, 통계 창.
//! - [`TrustedDeviceStore`]: GUI 소유 신뢰 파일 읽기 전용·관용 파싱.
//! - [`DeviceToken`]: 32B 난수 → base64url 토큰, SHA-256 hex 해시.
//! - [`InputLatencyStats`]: 240 샘플 롤링 avg/p95.
//! - [`FlowVideoPipeline`](W5): 최신 1장 슬롯·인코딩 드레인·FRAME_ACK 창·flow
//!   bitrate·IDR 정책·영상 스트림 송출. 인코더는 [`EncodeExecutor`] 작업
//!   안에서만 만진다.
//! - [`AdaptiveQualityControl`](W5): TELEMETRY → 망 품질 모니터 → 단계.
//! - [`AudioDatagramSender`](W5): 오디오 datagram 송신과 통계.
//! - W6: [`InputInjector`], [`ClipboardBridge`],
//!   [`Monitors`], [`files`], [`HostRouter`](분배·HOST_WAKE).
//!   macOS 시스템 API 연결은 [`macos`] 한 곳에만 있다.
//! - [`capture`] 캡처 규칙, 실제 ScreenCaptureKit 캡처·
//!   VideoToolbox 인코더는 [`macos::ScreenCaptureKitCapture`]·[`macos::VideoToolboxEncoder`].
//! - [`seams`]: 캡처·인코더·오디오, 입력·클립보드·모니터·파일(W6),
//!   터미널(W7), 이벤트 직렬화·자원(W8)을 맡길 trait. [`testing`] 은 기록 fake.
//!
//! 와이어 형식은 `beamlink-protocol`, 전송은 `beamlink-quic`, 미디어 값 타입은
//! `beamlink-media` 를 그대로 쓴다. stdout IPC 직렬화는 하지 않는다 — 이벤트는
//! [`HostEvent`] 로만 낸다.
//!
//! unsafe 는 [`macos`] 모듈에만 허용한다(블록마다 `SAFETY` 주석). 다른 모듈은 모듈마다
//! `forbid(unsafe_code)` 다 — crate 전체 forbid 는 하위 모듈의 allow 를 막는다.

#[forbid(unsafe_code)]
mod audio;
#[forbid(unsafe_code)]
pub mod bonjour;
#[forbid(unsafe_code)]
pub mod capture;
#[forbid(unsafe_code)]
pub mod capture_smoke;
#[forbid(unsafe_code)]
pub mod certificate;
#[forbid(unsafe_code)]
pub mod cli;
#[forbid(unsafe_code)]
mod clipboard;
#[forbid(unsafe_code)]
mod clock;
#[forbid(unsafe_code)]
mod config;
#[forbid(unsafe_code)]
pub mod diag;
#[forbid(unsafe_code)]
mod encode;
#[forbid(unsafe_code)]
mod events;
#[forbid(unsafe_code)]
pub mod files;
#[forbid(unsafe_code)]
mod geometry;
#[forbid(unsafe_code)]
mod input;
#[forbid(unsafe_code)]
mod latency;
#[allow(unsafe_code)]
pub mod macos;
#[forbid(unsafe_code)]
mod monitors;
#[forbid(unsafe_code)]
pub mod pairing_qr;
#[forbid(unsafe_code)]
pub mod power;
#[forbid(unsafe_code)]
mod quality;
#[forbid(unsafe_code)]
pub mod resources;
#[forbid(unsafe_code)]
mod router;
#[forbid(unsafe_code)]
pub mod seams;
#[forbid(unsafe_code)]
mod session;
#[forbid(unsafe_code)]
mod stats;
#[forbid(unsafe_code)]
pub mod terminal;
#[forbid(unsafe_code)]
pub mod testing;
#[forbid(unsafe_code)]
mod token;
#[forbid(unsafe_code)]
mod trust;
#[forbid(unsafe_code)]
mod video;
#[forbid(unsafe_code)]
pub mod virtual_display;

pub use audio::{
    AudioBackend, AudioCaptureSession, AudioDatagramSender, AudioEncoder, AudioMuteDevice,
    AudioSampleSink, AudioStreamingPipeline, CapturedAudioSample, mute_output, restore_output,
};
pub use clipboard::{
    CLIPBOARD_POLL_INTERVAL, ClipboardBridge, ClipboardPushReason, MAX_CLIPBOARD_TEXT_BYTES,
    Pasteboard, clipboard_value_message, truncating_to_limit,
};
pub use clock::{Clock, ManualClock, SystemClock};
pub use config::{
    AudioCodec, AudioEncoderConfig, HostSessionConfig, VideoCodec, VideoEncoderConfig,
};
pub use encode::{EncodeContext, EncodeExecutor, EncodeJob, EncodeThread};
pub use events::HostEvent;
pub use geometry::{Point, Rect};
pub use input::{
    ANDROID_TO_MAC_KEY_CODES, FocusedElement, InputBackend, InputInjector, MouseButton,
    MouseEventType, SelectedDisplayFrame, SyntheticEvent, cg_event_flags, event_flags,
    is_text_input_element, mac_virtual_key_code, mouse_mapping, screen_point,
};
pub use latency::{
    INPUT_LATENCY_WINDOW, InputLatencySample, InputLatencyStats, MAX_INPUT_LATENCY_US,
};
pub use macos::{
    CgEventFields, MacDisplays, MacInputBackend, MacPasteboard, MacPowerBackend, MacVolumes,
    MachTaskUsage, active_processor_count, build_cg_event_without_posting,
};
pub use monitors::{
    DisplayEnumerator, DisplaySelection, Monitors, ScreenInfo, VirtualDisplayIds,
    expanded_video_config, parse_display_id, video_config_fitted_to,
};
pub use quality::AdaptiveQualityControl;
pub use router::{CAFFEINATE_ARGS, CAFFEINATE_PATH, CaffeinateWaker, HostRouter, HostWaker};
pub use seams::{
    AudioDatagramSink, AudioPipeline, CaptureStartError, CapturedFrame, ClipboardSync,
    ControlRouter, DisplayPower, FileTransport, FrameImage, HostEventSink, HostTransport,
    InputSink, MonitorDirectory, PairingDecision, PairingInbox, QualityChangeOutcome,
    QualityControl, QualityDecision, ResourceSampler, RouterFollowUp, ScreenCapture, SessionLink,
    SharedEventSink, SharedPairingInbox, TerminalHooks, TerminalLink, VideoEncoder,
    VideoEncoderFactory, VideoPipeline, VideoStreamSink, shared_event_sink,
};
pub use session::{
    AuthorizedDevice, ConnectionEvent, ConnectionEvents, DEVICE_AUTH_DEADLINE,
    DISPLAY_WAKE_ATTEMPTS, DISPLAY_WAKE_INTERVAL, HostServices, HostSession,
    LOSS_KEYFRAME_INTERVAL, LOSS_KEYFRAME_PERCENT, MAX_HELD_BEFORE_AUTH, PAIRING_RESPONSE_TIMEOUT,
    PEER_SHUTDOWN, PEER_SHUTDOWN_CLEANUP_DELAY, STATS_INTERVAL, TEXT_FOCUS_CHECK_DELAY,
    audio_config_message, auth_reason, monitor_selected_message, pairing_reject_message,
    pairing_response_message, pong_message, reject_reason, telemetry_echo_message,
    video_config_message,
};
pub use stats::{
    ClientPlaybackStats, FlowStats, HostResources, STATS_INTERVAL_SECONDS, StatsHandle,
    StatsSnapshot, StatsWindow, VIDEO_STREAM_FRAME_HEADER_SIZE,
};
pub use token::{
    DeviceToken, IssuedToken, RandomError, RandomSource, SystemRandom, TOKEN_RANDOM_BYTES,
    constant_time_eq, random_uuid,
};
pub use trust::{
    FingerprintError, TrustedDevice, TrustedDeviceStore, normalized_fingerprint, verify_pin,
};
pub use video::{FlowVideoPipeline, FrameSink, KeyframeRateLimiter, video_stream_frame};

/// Swift 모듈 이름(`BeamLinkHost`).
pub const MODULE_NAME: &str = "BeamLinkHost";
