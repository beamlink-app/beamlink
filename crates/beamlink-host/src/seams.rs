//! 세션 코어가 바깥에 맡기는 일(trait seam). 실제 구현은 뒤 단위가 채운다:
//! 캡처·인코더·흐름 제어·품질, 입력 주입·클립보드·모니터·파일(W6),
//! 터미널 브리지(W7), stdout 직렬화·자원 측정. 테스트용 기록
//! 구현은 [`crate::testing`].
//!
//! 모든 메서드는 세션 코어가 자기 상태를 바꾼 **뒤** 부른다. 구현은 오래 막히면
//! 안 된다(폴 루프 비차단 원칙) — 무거운 일은 자기 큐로 넘긴다.

use std::any::Any;
use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use beamlink_media::{EncodedAccessUnit, MediaError, VideoCodec};
use beamlink_protocol::{
    AudioDatagram, ControlMessage, ErrorCode, FileChunk, Uuid, VideoStreamFrame,
};
use beamlink_quic::{BeamLinkTransport, ConnectionId, MsQuicServer, TransportError};

use crate::clock::Clock;
use crate::config::VideoEncoderConfig;
use crate::events::HostEvent;
use crate::stats::{FlowStats, HostResources, StatsHandle};
use crate::video::{FrameSink, KeyframeRateLimiter};

/// 세션 코어가 쓰는 전송 표면(beamlink-quic [`MsQuicServer`] 의 부분집합).
///
/// 연결을 고르는 메서드(`*_to`·`*_on`·`*_from` 등)의 `None` 은 "연결 번호 없는 옛 단일 연결"이다.
/// 기본 구현은 옛 메서드로 위임하므로 연결이 하나뿐인 시험 전송은 옛 메서드만 구현하면 된다.
pub trait HostTransport: Send + Sync {
    /// 기본 대상(주 연결)으로 보낸다.
    fn send_control(&self, message: &ControlMessage) -> Result<(), TransportError>;
    /// 받은 control 메시지 하나. DISCONNECT 는 전송 계층이 이미 연결을 놓았다
    fn receive_control(&self) -> Result<Option<ControlMessage>, TransportError>;
    /// control 스트림이 실제로 있는지 — PONG·TELEMETRY 에코 생략 판단.
    fn is_control_stream_ready(&self) -> bool;
    /// DISCONNECT(reason) 송신 → 0.25초 뒤 연결 종료, 리스너 유지.
    fn disconnect_client(&self, reason: &str);
    /// 다운로드 스트림 abort — queued 페이로드 즉시 해제.
    fn close_file_stream(&self);
    fn outstanding_datagram_count(&self) -> usize;

    /// 받은 control 메시지와 보낸 연결(`None` = 옛 단일 연결).
    fn receive_control_from(
        &self,
    ) -> Result<Option<(Option<ConnectionId>, ControlMessage)>, TransportError> {
        Ok(self.receive_control()?.map(|message| (None, message)))
    }
    /// 이 연결로 보낸다.
    fn send_control_to(
        &self,
        connection: Option<ConnectionId>,
        message: &ControlMessage,
    ) -> Result<(), TransportError> {
        let _ = connection;
        self.send_control(message)
    }
    fn is_control_stream_ready_on(&self, connection: Option<ConnectionId>) -> bool {
        let _ = connection;
        self.is_control_stream_ready()
    }
    /// 이 연결만 내보낸다(DISCONNECT → 0.25초 뒤 닫기). 다른 연결은 그대로.
    fn disconnect_connection(&self, connection: Option<ConnectionId>, reason: &str) {
        let _ = connection;
        self.disconnect_client(reason);
    }
    /// 알림 없이 바로 닫는다(같은 기기의 새 연결이 인증된 뒤 옛 연결 정리).
    fn close_connection(&self, _connection: ConnectionId) {}
    /// 인증 연결로 표시한다. 인증 연결 상한이면 `false`.
    fn mark_connection_authenticated(&self, _connection: ConnectionId) -> bool {
        true
    }
    /// 단일 연결 메서드(화면·파일·클립보드)의 대상을 정한다.
    fn set_primary_connection(&self, _connection: Option<ConnectionId>) {}
}

impl HostTransport for MsQuicServer {
    fn send_control(&self, message: &ControlMessage) -> Result<(), TransportError> {
        BeamLinkTransport::send_control(self, message)
    }

    fn receive_control(&self) -> Result<Option<ControlMessage>, TransportError> {
        BeamLinkTransport::receive_control(self)
    }

    fn is_control_stream_ready(&self) -> bool {
        MsQuicServer::is_control_stream_ready(self)
    }

    fn disconnect_client(&self, reason: &str) {
        MsQuicServer::disconnect_client(self, reason);
    }

    fn close_file_stream(&self) {
        MsQuicServer::close_file_stream(self);
    }

    fn outstanding_datagram_count(&self) -> usize {
        MsQuicServer::outstanding_datagram_count(self)
    }

    fn receive_control_from(
        &self,
    ) -> Result<Option<(Option<ConnectionId>, ControlMessage)>, TransportError> {
        Ok(BeamLinkTransport::receive_control_from(self)?
            .map(|(connection, message)| (Some(connection), message)))
    }

    fn send_control_to(
        &self,
        connection: Option<ConnectionId>,
        message: &ControlMessage,
    ) -> Result<(), TransportError> {
        match connection {
            Some(connection) => BeamLinkTransport::send_control_to(self, connection, message),
            None => BeamLinkTransport::send_control(self, message),
        }
    }

    fn is_control_stream_ready_on(&self, connection: Option<ConnectionId>) -> bool {
        match connection {
            Some(connection) => MsQuicServer::is_control_stream_ready_on(self, connection),
            None => MsQuicServer::is_control_stream_ready(self),
        }
    }

    fn disconnect_connection(&self, connection: Option<ConnectionId>, reason: &str) {
        match connection {
            Some(connection) => MsQuicServer::disconnect_connection(self, connection, reason),
            None => MsQuicServer::disconnect_client(self, reason),
        }
    }

    fn close_connection(&self, connection: ConnectionId) {
        MsQuicServer::close_connection(self, connection);
    }

    fn mark_connection_authenticated(&self, connection: ConnectionId) -> bool {
        MsQuicServer::mark_connection_authenticated(self, connection)
    }

    fn set_primary_connection(&self, connection: Option<ConnectionId>) {
        MsQuicServer::set_primary_connection(self, connection);
    }
}

/// 이벤트 출구. CLI 가 stdout 에 한 줄씩 쓴다.
pub trait HostEventSink: Send {
    fn emit(&mut self, event: HostEvent);
}

/// 여러 스레드(폴 루프·파일 전송 큐·목록 송신)가 함께 쓰는 이벤트 출구(W6).
pub type SharedEventSink = Arc<Mutex<Box<dyn HostEventSink>>>;

/// [`SharedEventSink`] 로 감싼다.
pub fn shared_event_sink(sink: Box<dyn HostEventSink>) -> SharedEventSink {
    Arc::new(Mutex::new(sink))
}

pub(crate) fn emit_shared(sink: &SharedEventSink, event: HostEvent) {
    sink.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .emit(event);
}

/// 공유 출구 복제본을 세션 코어·입력 주입기의 `Box<dyn HostEventSink>` 자리에 넣을 수
/// 있게 한다.
impl HostEventSink for SharedEventSink {
    fn emit(&mut self, event: HostEvent) {
        emit_shared(self, event);
    }
}

/// 파일 전송이 쓰는 전송 표면(beamlink-quic [`MsQuicServer`] 의 부분집합, W6).
/// 다운로드 송신은 파일 전송 큐 스레드에서, 업로드 수신은 폴 루프에서 부른다.
pub trait FileTransport: Send + Sync {
    fn send_control(&self, message: &ControlMessage) -> Result<(), TransportError>;
    /// Host→폰 파일 스트림을 연다(연결마다 한 번, 이후 재사용).
    fn open_file_stream(&self) -> Result<(), TransportError>;
    /// START_COMPLETE 로 송신 게이트가 열렸는지.
    fn is_file_stream_ready(&self) -> bool;
    fn send_channel_tag(&self, tag: u8) -> Result<(), TransportError>;
    /// 미완료 송신 8개 상한에서 막힐 수 있다.
    fn send_file_chunk(&self, chunk: &FileChunk) -> Result<(), TransportError>;
    /// msquic 이 파일 페이로드를 다 돌려줄 때까지(취소되면 즉시 false).
    fn wait_for_file_sends_drained(
        &self,
        timeout: Duration,
        is_cancelled: &dyn Fn() -> bool,
    ) -> bool;
    /// abort(0x6) — queued 바이트를 버린다.
    fn close_file_stream(&self);
    /// 폰이 연 0x02 스트림의 업로드 청크 하나.
    fn receive_file_chunk(&self) -> Option<FileChunk>;
}

impl FileTransport for MsQuicServer {
    fn send_control(&self, message: &ControlMessage) -> Result<(), TransportError> {
        BeamLinkTransport::send_control(self, message)
    }

    fn open_file_stream(&self) -> Result<(), TransportError> {
        MsQuicServer::open_file_stream(self)
    }

    fn is_file_stream_ready(&self) -> bool {
        MsQuicServer::is_file_stream_ready(self)
    }

    fn send_channel_tag(&self, tag: u8) -> Result<(), TransportError> {
        MsQuicServer::send_channel_tag(self, tag)
    }

    fn send_file_chunk(&self, chunk: &FileChunk) -> Result<(), TransportError> {
        MsQuicServer::send_file_chunk(self, chunk)
    }

    fn wait_for_file_sends_drained(
        &self,
        timeout: Duration,
        is_cancelled: &dyn Fn() -> bool,
    ) -> bool {
        MsQuicServer::wait_for_file_sends_drained(self, timeout, is_cancelled)
    }

    fn close_file_stream(&self) {
        MsQuicServer::close_file_stream(self);
    }

    fn receive_file_chunk(&self) -> Option<FileChunk> {
        MsQuicServer::receive_file_chunk(self)
    }
}

/// 페어링 승인 응답 입력(stdin `pairingRespond`). 세션 코어가 대기를
/// 등록하고, 폴 루프의 `tick` 마다 결정을 꺼내 본다.
pub trait PairingInbox: Send + Sync {
    fn register(&self, request_id: &str);
    /// 결정이 왔으면 꺼낸다(한 번만).
    fn take_decision(&self, request_id: &str) -> Option<PairingDecision>;
    fn unregister(&self, request_id: &str);
    /// 폰이 QR 에서 읽어 돌려준 1회용 비밀이 지금 열린 offer 와 맞으면 그 offer 를 태우고 true.
    /// 열린 offer 가 없는 구현(시험용 등)은 늘 false — 지금처럼 승인 알럿으로 간다.
    fn take_offer(&self, _secret: &str) -> bool {
        false
    }
}

/// GUI 가 연 페어링 offer: QR 에 실은 비밀의 해시와 만료 시각(단조).
#[derive(Debug, Clone, PartialEq, Eq)]
struct PairingOffer {
    secret_hash: String,
    expires_at: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PairingDecision {
    pub approve: bool,
    /// 결정이 도착한 단조 시각 — 30초 마감 안에 왔는지 판정한다(Swift
    /// semaphore `wait(timeout:)` 의 성공 조건).
    pub received_at: Duration,
}

/// 기본 [`PairingInbox`]. stdin 스레드가 [`SharedPairingInbox::respond`] 를
/// 부르고, 세션 코어는 같은 값의 복제본을 쓴다.
#[derive(Clone)]
pub struct SharedPairingInbox {
    clock: Arc<dyn Clock>,
    waiters: Arc<Mutex<HashMap<String, Option<PairingDecision>>>>,
    offer: Arc<Mutex<Option<PairingOffer>>>,
}

impl SharedPairingInbox {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            waiters: Arc::new(Mutex::new(HashMap::new())),
            offer: Arc::new(Mutex::new(None)),
        }
    }

    fn offer(&self) -> MutexGuard<'_, Option<PairingOffer>> {
        self.offer.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /*
     * 페어링 offer (stdin `pairingOffer`)
     *
     * 변경 전 정책 - 페어링 요청은 모두 GUI 승인 알럿(30초)을 거쳤다. QR 에는 증명할 비밀이 없었다.
     * 변경 후 정책 - GUI 가 QR 에 실은 1회용 비밀의 SHA-256(소문자 hex)과 수명을 넘기면 offer 하나로 보관한다.
     *   새 offer 는 옛 것을 대체한다(한 번에 하나). 원문 비밀은 이 프로세스에 오지 않는다.
     * 변경 이유 - 화면의 QR 을 스캔한 폰은 Mac 앞에 있었다는 증거라 알럿 없이 페어링하게(2026-12-24).
     * 영향 범위 - offer 를 연 GUI Host 만. 시험·CLI(`--terminal-qr`)는 offer 가 없어 지금과 같다.
     */
    /// offer 를 연다(옛 것은 버린다). `secret_hash` 는 [`crate::DeviceToken::hash`] 형식.
    pub fn set_offer(&self, secret_hash: &str, lifetime: Duration) {
        *self.offer() = Some(PairingOffer {
            secret_hash: secret_hash.to_ascii_lowercase(),
            expires_at: self.clock.now() + lifetime,
        });
    }

    /// 열린 offer 가 있는지(만료 전) — 시험·진단용.
    pub fn has_offer(&self) -> bool {
        let now = self.clock.now();
        self.offer()
            .as_ref()
            .is_some_and(|offer| now < offer.expires_at)
    }

    fn waiters(&self) -> MutexGuard<'_, HashMap<String, Option<PairingDecision>>> {
        self.waiters.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Swift `respondToPairing`: 대기 중인 요청이면 결정을 기록하고 true.
    /// 아니면 false — 호출자가 `beamlink_pairing_response_ignored` 경고를 낸다.
    pub fn respond(&self, request_id: &str, approve: bool) -> bool {
        let received_at = self.clock.now();
        match self.waiters().get_mut(request_id) {
            Some(slot) => {
                *slot = Some(PairingDecision {
                    approve,
                    received_at,
                });
                true
            }
            None => false,
        }
    }
}

impl PairingInbox for SharedPairingInbox {
    fn register(&self, request_id: &str) {
        self.waiters().insert(request_id.to_string(), None);
    }

    fn take_decision(&self, request_id: &str) -> Option<PairingDecision> {
        self.waiters().get_mut(request_id)?.take()
    }

    fn unregister(&self, request_id: &str) {
        self.waiters().remove(request_id);
    }

    /// 맞으면 offer 를 먼저 태운다(기기 저장보다 앞 — 저장이 실패해도 같은 비밀은 다시 못 쓴다).
    /// 틀린 비밀은 offer 를 그대로 둔다(화면 앞의 진짜 폰이 이어서 쓸 수 있게). 만료된 offer 는
    /// 이때 치운다. 비교는 해시끼리 상수 시간.
    fn take_offer(&self, secret: &str) -> bool {
        if secret.is_empty() || secret.len() > ControlMessage::MAX_AUTH_TOKEN_BYTES {
            return false;
        }
        let now = self.clock.now();
        let mut offer = self.offer();
        let Some(open) = offer.as_ref() else {
            return false;
        };
        if now >= open.expires_at {
            *offer = None;
            return false;
        }
        let presented = crate::token::DeviceToken::hash(secret);
        if !crate::token::constant_time_eq(presented.as_bytes(), open.secret_hash.as_bytes()) {
            return false;
        }
        *offer = None;
        true
    }
}

/// 캡처 시작 실패(Swift `handleStartFailure` 에 넘기던 값).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureStartError {
    /// 폰에 fatal ERROR 로 보낼 문구.
    pub message: String,
    /// 화면 기록 권한 거부면 `SCREEN_RECORDING_PERMISSION_DENIED`.
    pub code: Option<ErrorCode>,
}

/// 세션 코어가 영상 파이프라인에 넘기는 공유 핸들([`VideoPipeline::attach_session`]).
#[derive(Debug, Clone, Default)]
pub struct SessionLink {
    /// 인코드 경로가 송신 수·바이트를 기록한다.
    pub stats: StatsHandle,
    /// 손실 유발 keyframe 과 스트림 송신 실패 keyframe 이 함께 쓰는 3초 rate limit
    /// (두 경로가 번갈아 스트림을 다시 세우지 못하게).
    pub keyframes: KeyframeRateLimiter,
}

/// 같은 해상도 단계 변경을 파이프라인이 어떻게 처리했는지.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QualityChangeOutcome {
    /// 캡처를 그대로 두고 bitrate 만 바꿨다(ACK 폰은 flow bitrate 목표, 다음 인코딩
    /// 직전 적용).
    Retargeted,
    /// 해상도·fps·코덱이 다르거나 bitrate 변경이 실패했다 — 세션 코어가 캡처 재시작
    /// 체인을 돌린다.
    RestartCapture,
}

/// 화면 캡처·인코딩·FRAME_ACK 흐름 제어. 기본 구현은
/// [`crate::FlowVideoPipeline`].
pub trait VideoPipeline: Send {
    /// [`crate::HostSession::new`] 가 한 번 부른다: 통계 핸들과 공유 keyframe rate
    /// limit 을 넘긴다.
    fn attach_session(&mut self, _link: SessionLink) {}
    /// 영상 스트림을 열고 인코더·캡처를 시작한다(lazy 개설 포함).
    /// 성공이면 세션 코어가 running 으로 기록한다. 캡처가 늦게 실패하면 구현이
    /// [`VideoPipeline::take_start_failure`] 로 내놓고, 세션 코어가 `tick` 에서
    /// [`crate::HostSession::capture_start_failed`] 경로로 처리한다.
    fn start_capture(
        &mut self,
        session_id: Uuid,
        config: &VideoEncoderConfig,
    ) -> Result<(), CaptureStartError>;
    /// 정리를 기다리지 않는 정지(Swift `stop()` 의 캡처·인코더 부분).
    fn stop_capture(&mut self);
    /// 캡처가 완전히 멈출 때까지 기다리는 정지(Swift
    /// `stopAndWaitForCaptureAsync` 의 캡처 부분).
    fn stop_capture_and_wait(&mut self);
    /// 재시작 체인의 캡처 부분: 완전히 멈춘 뒤 `config` 로 다시 시작한다.
    /// `generation` 은 세션 코어가 체인을 시작한 시점의 수명주기 세대다. 세션 코어는
    /// 이 호출을 동기로 끝내므로 그 사이 STOP 이 끼어들 수 없다.
    fn restart_capture(
        &mut self,
        session_id: Uuid,
        generation: u64,
        config: &VideoEncoderConfig,
    ) -> Result<(), CaptureStartError>;
    /// 다음 인코딩 프레임을 IDR 로.
    fn force_next_keyframe(&mut self);
    /// 새 연결의 HELLO: FRAME_ACK 지원 해제·창·RTT 이력·flow bitrate 초기화.
    fn reset_flow_for_new_connection(&mut self);
    /// VIDEO_CONFIG·START_VIDEO 의 `frame_ack` 선언이 세션 코어에 반영됐다.
    fn set_frame_ack_support(&mut self, _supported: bool) {}
    /// 누적 FRAME_ACK(지원 선언한 연결에서만 불린다).
    fn frame_acked(&mut self, frame_id: u64);
    /// 품질 단계가 바뀌었다. 같은 해상도·fps·코덱이면 bitrate 만 바꾸고
    /// [`QualityChangeOutcome::Retargeted`], 아니면 재시작이 필요하다고 알린다.
    fn apply_quality_change(
        &mut self,
        session_id: Uuid,
        previous: &VideoEncoderConfig,
        applied: &VideoEncoderConfig,
        frame_ack: bool,
    ) -> QualityChangeOutcome;
    /// 시작 뒤 늦게 실패한 캡처(지금 돌고 있는 캡처의 것만).
    fn take_start_failure(&mut self) -> Option<(Uuid, CaptureStartError)> {
        None
    }
    fn flow_stats(&self) -> FlowStats;
    /// 요청 코덱 대신 실제로 인코딩할 코덱([`VideoEncoderFactory::resolve_codec`]).
    fn resolve_codec(&self, requested: VideoCodec) -> VideoCodec {
        requested
    }
    /// 인코딩 전에 새 캡처로 교체된 프레임 수.
    fn dropped_frame_count(&self) -> u64;
}

/// 캡처한 화면의 화소 버퍼. 캡처·인코더 구현끼리만 내용을 안다.
pub type FrameImage = Arc<dyn Any + Send + Sync>;

/// 캡처한 화면 한 장(Swift `CapturedScreenFrame`). `frame_id` 는 캡처 하나 안에서
/// 1부터 센다 — 새 캡처는 다시 1부터다.
#[derive(Clone)]
pub struct CapturedFrame {
    pub frame_id: u64,
    pub timestamp_us: u64,
    pub image: FrameImage,
}

impl fmt::Debug for CapturedFrame {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CapturedFrame")
            .field("frame_id", &self.frame_id)
            .field("timestamp_us", &self.timestamp_us)
            .finish_non_exhaustive()
    }
}

/// 화면 캡처(ScreenCaptureKit). 시작마다 새 캡처를 만든다.
pub trait ScreenCapture: Send {
    /// 캡처를 시작한다. 프레임은 어느 스레드에서든 `frames` 로 넘긴다. 시작이 나중에
    /// 실패하면 [`FrameSink::start_failed`].
    fn start(
        &mut self,
        config: &VideoEncoderConfig,
        frames: FrameSink,
    ) -> Result<(), CaptureStartError>;
    /// 정지를 맡기고 바로 돌아온다.
    fn stop(&mut self);
    /// 캡처가 완전히 멈출 때까지 기다린다(같은 화면에 캡처 두 개가 겹치지 않게).
    fn stop_and_wait(&mut self);
}

/// 영상 인코더(VideoToolbox). [`crate::EncodeExecutor`] 의 작업 안에서만
/// 불린다(Swift encodeQueue 규칙).
pub trait VideoEncoder: Send {
    /// 프레임 하나. `force_keyframe` 이면 IDR(파라미터 셋 포함). 주기 IDR 은 생성 때
    /// 받은 `keyframe_interval_seconds` 로 인코더가 낸다.
    fn encode(
        &mut self,
        frame: &CapturedFrame,
        force_keyframe: bool,
    ) -> Result<EncodedAccessUnit, MediaError>;
    fn update_target_bitrate(&mut self, bitrate_bps: i64) -> Result<(), MediaError>;
    fn finish(&mut self);
}

/// 캡처 시작마다 인코더를 만든다. 실패 문구는 폰에 fatal ERROR 로 나간다.
pub trait VideoEncoderFactory: Send {
    fn create(
        &mut self,
        config: &VideoEncoderConfig,
    ) -> Result<Box<dyn VideoEncoder>, CaptureStartError>;
    /// 요청 코덱 대신 실제로 쓸 코덱(하드웨어 HEVC 가 없으면 H.264). VIDEO_CONFIG 가 인코더와
    /// 같은 코덱을 알리게 세션 코어가 설정을 정할 때 묻는다(비재현).
    fn resolve_codec(&self, requested: VideoCodec) -> VideoCodec {
        requested
    }
}

/// Host→폰 영상 스트림(beamlink-quic).
pub trait VideoStreamSink: Send + Sync {
    fn open_video_stream(&self) -> Result<(), TransportError>;
    fn send_video_frame(&self, frame: &VideoStreamFrame) -> Result<(), TransportError>;
}

impl VideoStreamSink for MsQuicServer {
    fn open_video_stream(&self) -> Result<(), TransportError> {
        MsQuicServer::open_video_stream(self)
    }

    fn send_video_frame(&self, frame: &VideoStreamFrame) -> Result<(), TransportError> {
        MsQuicServer::send_video_frame(self, frame)
    }
}

/// Host→폰 오디오 datagram.
pub trait AudioDatagramSink: Send + Sync {
    fn send_audio_datagram(&self, datagram: &AudioDatagram) -> Result<(), TransportError>;
}

impl AudioDatagramSink for MsQuicServer {
    fn send_audio_datagram(&self, datagram: &AudioDatagram) -> Result<(), TransportError> {
        BeamLinkTransport::send_audio_datagram(self, datagram)
    }
}

/// 오디오 캡처·인코딩. 실패는 비치명(영상은 계속). 인코딩한 패킷의
/// 송신·통계는 [`crate::AudioDatagramSender`].
pub trait AudioPipeline: Send {
    fn start(&mut self, session_id: Uuid);
    fn stop(&mut self);
    /// 세션 통계(오디오 datagram 수·바이트, Swift `audioBytesInWindow`). 세션 생성 때 한 번.
    fn attach_stats(&mut self, _stats: crate::stats::StatsHandle) {}
}

/// 품질 단계 결정(Swift `NetworkQualityDecision`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QualityDecision {
    pub level: String,
    pub reason: String,
}

/// 적응형 품질. 세션 코어는 표본을 넘기고 결과로 VIDEO_CONFIG 를
/// 다시 보낸다.
pub trait QualityControl: Send {
    /// VIDEO_CONFIG 적용 시: 평활값 초기화 + 단계 high.
    fn reset(&mut self);
    /// TELEMETRY 한 번. 음수 loss 는 세션 코어가 이미 걸렀다.
    fn record(
        &mut self,
        rtt_ms: Option<u32>,
        packet_loss_percent: Option<f64>,
    ) -> Option<QualityDecision>;
    fn set_level(&mut self, decision: &QualityDecision);
    /// 단계·디스플레이 비율을 반영한 실제 인코더 설정.
    fn effective_config(&self, base: &VideoEncoderConfig) -> VideoEncoderConfig;
    fn smoothed_rtt_ms(&self) -> Option<f64>;
    fn smoothed_loss_percent(&self) -> Option<f64>;
}

/// Mac 클립보드 push 동기. `start` 는 초기 값 push 를 포함한다.
pub trait ClipboardSync: Send {
    fn start(&mut self);
    fn stop(&mut self);
    /// 폴 루프의 `tick` 마다: 동기가 켜져 있고 0.25초 주기가 지났으면 pasteboard 를
    /// 한 번 본다(Swift 의 `DispatchSourceTimer`).
    fn tick(&mut self, _now: Duration) {}
}

/// 모니터 목록·선택.
pub trait MonitorDirectory: Send {
    /// MONITOR_LIST 송신.
    fn send_monitor_list(&mut self);
    /// 재연결 리셋: 사용자 선택 해제, 기본 디스플레이(가상 우선)로.
    fn reset_display_selection(&mut self);
    /// 세션의 영상 설정이 바뀌었다 — 디스플레이 프레임을 못 읽을 때의 대체 크기가
    /// 이 설정의 폭·높이다(Swift `fallbackDisplayFrame`).
    fn video_config_applied(&mut self, _config: &VideoEncoderConfig) {}
    /// 가상 디스플레이 집합이 바뀌었다(GUI 의 디스플레이 모드 전환). 선택을 옮겼으면
    /// 새 디스플레이 id 를 돌려준다 — 세션이 캡처 재시작·MONITOR_SELECTED·목록을
    /// 보낸다. 사용자가 고른 디스플레이가 살아 있으면 옮기지 않는다.
    fn virtual_displays_changed(&mut self, _ids: &[u32]) -> Option<u32> {
        None
    }
}

/// 디스플레이 전원·잠금. Swift IOPM assertion·SACLockScreenImmediate·
/// `pmset displaysleepnow`.
pub trait DisplayPower: Send {
    /// `IOPMAssertionDeclareUserActivity` 한 번.
    fn declare_user_activity(&mut self);
    /// display-sleep 방지 assertion(이미 있으면 그대로).
    fn begin_assertion(&mut self);
    fn end_assertion(&mut self);
    /// 화면 잠금. 성공 여부를 돌려준다.
    fn lock_screen(&mut self) -> bool;
    fn sleep_displays(&mut self, already_locked: bool);
}

/// 입력 주입.
pub trait InputSink: Send {
    fn inject(&mut self, event: &ControlMessage);
    /// 연결 해제: 눌린 마우스 버튼 up.
    fn reset_state(&mut self);
    /// AX 포커스 요소가 텍스트 입력인지.
    fn is_text_input_focused(&mut self) -> bool;
}

/// 세션 코어가 직접 처리하지 않는 메시지(W6): 클립보드·모니터 선택·파일·
/// HOST_WAKE. 인증 게이트는 이미 통과했다.
pub trait ControlRouter: Send {
    fn route(&mut self, message: ControlMessage);
    /// 연결 끊김: 진행 중 다운로드 취소 전체.
    fn cancel_downloads(&mut self);
    /// 연결 끊김: 진행 중 업로드 부분 파일 삭제.
    fn discard_uploads(&mut self);
    /// 폴 루프 한 번(control 을 다 꺼낸 뒤): 업로드 청크를 한 회에 최대 64개 처리한다
    /// (Swift `maxUploadChunksPerPoll`).
    fn poll(&mut self) {}
    /// `route` 뒤 세션이 이어서 할 일(모니터 선택 성공 등). 없으면 `None`.
    fn take_follow_up(&mut self) -> Option<RouterFollowUp> {
        None
    }
}

/// [`ControlRouter::take_follow_up`] — 세션 상태(캡처·영상 설정)가 필요한 후속 처리.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouterFollowUp {
    /// MONITOR_SELECT 가 받아들여졌다. 세션이 MONITOR_SELECTED(`monitor_id`) →
    /// VIDEO_CONFIG → MONITOR_LIST 를 보내고, 캡처 중이면 정지 대기 뒤 다시 시작한다.
    MonitorSelected { monitor_id: String },
}

/// 터미널 브리지에 넘기는 연결 하나(세션이 붙인 번호·QUIC 연결·증명한 기기).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalLink {
    /// 세션의 연결 번호(브리지 소유자 표시).
    pub id: u64,
    /// QUIC 연결. `None` 이면 연결 번호 없는 옛 단일 연결 전송.
    pub connection: Option<ConnectionId>,
    /// 이 연결이 증명한 신뢰 기기 id(`push.*`).
    pub device_id: Option<String>,
}

/// 터미널 브리지. 호출 순서대로 직렬 처리해야 한다 —
/// 구현은 자기 직렬 큐에 넣어 폴 루프를 막지 않는다.
///
/// `link_*`·`handle_on` 은 연결을 구분하는 메서드다. 기본 구현은 옛 단일 연결 메서드로
/// 위임한다(연결 하나를 가정한 시험 구현용).
pub trait TerminalHooks: Send {
    /// 새 연결의 **첫** TERMINAL_* 메시지 직전 한 번: 이 연결이 터미널 채널을
    /// 인수한다(브리지 generation 증가 + release_all 선제 송신).
    fn connection_took_over(&mut self);
    fn handle(&mut self, message: ControlMessage);
    /// 연결 끊김: fan-out 중지. 터미널·PTY·워크스페이스는 생존.
    fn session_ended(&mut self);

    /// 연결 `link` 의 첫 TERMINAL_* 직전 한 번.
    fn link_took_over(&mut self, link: &TerminalLink) {
        let _ = link;
        self.connection_took_over();
    }
    /// 연결 `link` 에서 받은 TERMINAL_*.
    fn handle_on(&mut self, link: &TerminalLink, message: ControlMessage) {
        let _ = link;
        self.handle(message);
    }
    /// 연결 `link` 가 끝났다: 그 연결의 fan-out 만 멈춘다.
    fn link_ended(&mut self, link: &TerminalLink) {
        let _ = link;
        self.session_ended();
    }
}

/// Host CPU·메모리(W8).
pub trait ResourceSampler: Send {
    fn reset(&mut self);
    fn sample(&mut self) -> HostResources;
}
