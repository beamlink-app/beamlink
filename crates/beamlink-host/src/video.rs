//! 화면 송출 파이프라인 — Swift `CLIStreamingSession` 의
//! `encodeAndSend`·`handleFrameAck`·`claimEncodeDrainLocked`·`updateFlowBitrateLocked`·
//! `drainEncodeQueue`·`encodeAndSendNow`(`main.swift:3518-3714`)와 캡처 시작·정지의
//! 상태 부분(`main.swift:1838-1871, 2014-2095`).
//!
//! - 캡처는 최신 1장만 인코딩을 기다린다. 새 캡처가 덮으면 덮인 프레임은
//!   `dropped_frame_count` 로 센다.
//! - 드레인은 창 열림 + 대기 프레임 + running 일 때만 인코딩하고, 캡처·FRAME_ACK 가
//!   다시 깨운다. FRAME_ACK 를 지원하지 않는 폰은 창 없이 최신 화면 선택만 쓴다.
//! - 인코딩은 [`EncodeExecutor`] 작업 안에서만 한다([`crate::encode`]).
//! - 송출은 프레임당 [`VideoStreamFrame`] 1레코드, 플래그는 keyframe(IDR)·config
//!   (파라미터 셋 포함)·frameStart+frameEnd(항상).
//!
//! 캡처(ScreenCaptureKit)·인코더(VideoToolbox) 자체는 `macos` 모듈에 있다 — 여기서는
//! [`ScreenCapture`]·[`VideoEncoderFactory`] trait 으로만 쓴다.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use beamlink_media::{EncodedAccessUnit, FrameFlowBitrate, FrameFlowWindow, VideoCodec};
use beamlink_protocol::{DatagramFlags, Uuid, VideoStreamFrame};

use crate::clock::Clock;
use crate::config::VideoEncoderConfig;
use crate::encode::{EncodeContext, EncodeExecutor, run_sync_value};
use crate::events::HostEvent;
use crate::seams::{
    CaptureStartError, CapturedFrame, HostEventSink, QualityChangeOutcome, ScreenCapture,
    SessionLink, VideoEncoderFactory, VideoPipeline, VideoStreamSink,
};
use crate::stats::FlowStats;

/// 손실 유발 keyframe 과 스트림 송신 실패 keyframe 의 공유 rate limit(3초).
#[derive(Debug, Clone, Default)]
pub struct KeyframeRateLimiter {
    last: Arc<Mutex<Option<Duration>>>,
}

impl KeyframeRateLimiter {
    pub const INTERVAL: Duration = Duration::from_secs(3);

    pub fn new() -> Self {
        Self::default()
    }

    /// 마지막 강제에서 3초 이상 지났으면(또는 처음이면) `now` 를 기록하고 true.
    pub fn try_claim(&self, now: Duration) -> bool {
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        let due = last.is_none_or(|at| now.saturating_sub(at) >= Self::INTERVAL);
        if due {
            *last = Some(now);
        }
        due
    }
}

/// 인코딩을 기다리는 최신 화면.
struct WaitingFrame {
    frame: CapturedFrame,
    session_id: Uuid,
}

struct FlowState {
    running: bool,
    /// 캡처 시작마다 증가. 옛 캡처의 프레임·창 기록을 가른다.
    capture_epoch: u64,
    /// 프레임을 받는 캡처 세대. 정지하면 `None` — Swift `onFrame = nil` 처럼 정지한
    /// 캡처의 늦은 프레임은 받지 않는다.
    delivering_epoch: Option<u64>,
    /// 지금 캡처의 인코더가 있다(Swift `encoder != nil`).
    has_encoder: bool,
    latest: Option<WaitingFrame>,
    drain_scheduled: bool,
    frame_ack: bool,
    window: FrameFlowWindow,
    flow_bitrate: Option<FrameFlowBitrate>,
    /// 창 크기 계산에 쓰는 지금 캡처의 fps.
    streaming_fps: i64,
    force_next_keyframe: bool,
    dropped_frames: u64,
    start_failure: Option<(u64, Uuid, CaptureStartError)>,
}

impl Default for FlowState {
    fn default() -> Self {
        Self {
            running: false,
            capture_epoch: 0,
            delivering_epoch: None,
            has_encoder: false,
            latest: None,
            drain_scheduled: false,
            frame_ack: false,
            window: FrameFlowWindow::new(),
            flow_bitrate: None,
            // Swift `streamingFPS = 60`(첫 캡처 전 값).
            streaming_fps: 60,
            force_next_keyframe: true,
            dropped_frames: 0,
            start_failure: None,
        }
    }
}

impl FlowState {
    /// 인코더가 대기 프레임을 지금 가져가도 되는지(창 기준).
    fn window_open(&self, now: Duration) -> bool {
        !self.frame_ack || self.window.can_send(self.streaming_fps, now)
    }

    /// 창이 닫힌 채 프레임이 기다리는지 알려 주고, 1초에 한 번 bitrate 를 정하게 한다.
    fn update_flow_bitrate(&mut self, now: Duration) {
        if !self.frame_ack {
            return;
        }
        let blocked =
            self.running && self.latest.is_some() && !self.window.can_send(self.streaming_fps, now);
        let smoothed = self.window.smoothed_rtt();
        let min = self.window.min_rtt(now);
        if let Some(flow) = self.flow_bitrate.as_mut() {
            flow.set_blocked(blocked, now);
            flow.tick(smoothed, min, now);
        }
    }

    /// 드레인을 시작할 수 있으면 예약 표시를 하고 true.
    fn claim_drain(&mut self, now: Duration) -> bool {
        self.update_flow_bitrate(now);
        if !self.running || self.drain_scheduled || self.latest.is_none() || !self.window_open(now)
        {
            return false;
        }
        self.drain_scheduled = true;
        true
    }

    /// 새 연결이면 목표에서 시작, 아니면 목표만 바꾸고 혼잡 감속은 유지.
    fn retarget_flow_bitrate(&mut self, target_bps: i64, now: Duration) {
        match self.flow_bitrate.as_mut() {
            Some(flow) => flow.retarget(target_bps),
            None => self.flow_bitrate = Some(FrameFlowBitrate::new(target_bps, now)),
        }
    }

    fn reset_for_stop(&mut self) {
        self.running = false;
        self.delivering_epoch = None;
        self.has_encoder = false;
        self.force_next_keyframe = true;
        self.latest = None;
        self.window.reset_frames();
    }
}

struct Shared {
    state: Mutex<FlowState>,
    clock: Arc<dyn Clock>,
    stream: Arc<dyn VideoStreamSink>,
    executor: Arc<dyn EncodeExecutor>,
    events: Mutex<Box<dyn HostEventSink>>,
    link: Mutex<SessionLink>,
}

/// 드레인 한 번이 꺼낸 일감.
struct NextEncode {
    waiting: WaitingFrame,
    epoch: u64,
    force_keyframe: bool,
    flow_bitrate_bps: Option<i64>,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, FlowState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn link(&self) -> SessionLink {
        self.link
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn warn(&self, event: &'static str, message: String) {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .emit(HostEvent::Warning { event, message });
    }

    fn schedule_drain(self: &Arc<Self>) {
        let shared = Arc::clone(self);
        self.executor
            .submit(Box::new(move |context| shared.drain(context)));
    }

    /// 창이 허락하는 동안 최신 대기 프레임을 인코딩하고 멈춘다. 다음 캡처나 ACK 가
    /// 다음 드레인을 예약한다.
    fn drain(&self, context: &mut EncodeContext) {
        loop {
            let now = self.clock.now();
            let next = {
                let mut state = self.state();
                state.update_flow_bitrate(now);
                let ready = state.running
                    && context.has_encoder_for(state.capture_epoch)
                    && state.latest.is_some()
                    && state.window_open(now);
                if !ready {
                    state.drain_scheduled = false;
                    return;
                }
                let Some(waiting) = state.latest.take() else {
                    state.drain_scheduled = false;
                    return;
                };
                NextEncode {
                    waiting,
                    epoch: state.capture_epoch,
                    force_keyframe: std::mem::take(&mut state.force_next_keyframe),
                    flow_bitrate_bps: if state.frame_ack {
                        state
                            .flow_bitrate
                            .as_ref()
                            .map(FrameFlowBitrate::current_bps)
                    } else {
                        None
                    },
                }
            };
            if let Some(bitrate_bps) = next.flow_bitrate_bps {
                self.apply_flow_bitrate(context, bitrate_bps);
            }
            self.encode_and_send_now(context, next);
        }
    }

    /// 인코더를 flow bitrate 로 맞춘다(인코드 실행 맥락에서만). 같은 값이면 인코더가
    /// 아무것도 하지 않는다(인코더 계약).
    fn apply_flow_bitrate(&self, context: &mut EncodeContext, bitrate_bps: i64) {
        if let Some(Err(error)) = context.update_target_bitrate(bitrate_bps) {
            self.warn(
                "beamlink_real_msquic_flow_bitrate_failed",
                format!("bitrate_bps={bitrate_bps} {error}"),
            );
        }
    }

    fn encode_and_send_now(&self, context: &mut EncodeContext, next: NextEncode) {
        let NextEncode {
            waiting,
            epoch,
            force_keyframe,
            ..
        } = next;
        let unit = match context.encode(epoch, &waiting.frame, force_keyframe) {
            Some(Ok(unit)) => unit,
            Some(Err(error)) => {
                self.frame_send_failed(error.to_string());
                return;
            }
            // 드레인이 세대를 확인했으므로 오지 않는다. 와도 보낼 것이 없다.
            None => return,
        };
        if !self.state().running {
            return;
        }
        let frame = video_stream_frame(waiting.session_id, unit);
        let payload_bytes = frame.payload.len();
        match self.stream.send_video_frame(&frame) {
            Ok(()) => {
                let now = self.clock.now();
                {
                    let mut state = self.state();
                    if state.frame_ack && epoch == state.capture_epoch {
                        state.window.sent(frame.frame_id, now);
                    }
                }
                self.link().stats.record_video_frame_sent(payload_bytes);
            }
            Err(error) => self.frame_send_failed(error.to_string()),
        }
    }

    /// 인코딩·스트림 송신 실패: QUIC 이 재전송하므로 잃은 프레임이 아니라 스트림이 못
    /// 쓰게 된 경우다. 손실 유발 keyframe 과 같은 3초 rate limit 으로 IDR 을 강제한다.
    fn frame_send_failed(&self, message: String) {
        let now = self.clock.now();
        if self.link().keyframes.try_claim(now) {
            self.state().force_next_keyframe = true;
        }
        self.warn("beamlink_real_msquic_video_frame_send_failed", message);
    }
}

/// 인코더 출력 한 프레임을 영상 스트림 레코드로(`main.swift:3666-3678`). 플래그:
/// IDR 이면 keyframe, 파라미터 셋이 있으면 config, frameStart·frameEnd 는 항상.
pub fn video_stream_frame(session_id: Uuid, unit: EncodedAccessUnit) -> VideoStreamFrame {
    let mut flags = DatagramFlags::FRAME_START | DatagramFlags::FRAME_END;
    if unit.is_idr {
        flags = flags | DatagramFlags::KEYFRAME;
    }
    if unit.includes_configuration {
        flags = flags | DatagramFlags::CONFIG;
    }
    VideoStreamFrame {
        session_id,
        frame_id: unit.frame_id,
        timestamp_us: unit.timestamp_us,
        flags,
        payload: unit.data,
    }
}

/// 캡처가 프레임을 넘기는 손잡이. 캡처 시작마다 새로 만든다.
#[derive(Clone)]
pub struct FrameSink {
    shared: Arc<Shared>,
    epoch: u64,
    session_id: Uuid,
}

impl FrameSink {
    /// 이 손잡이를 만든 캡처 세대.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// 새 화면(Swift `encodeAndSend`): 최신 1장 자리에 덮어쓰고, 드레인할 수 있으면
    /// 예약한다. 정지했거나 다른 세대의 캡처면 버린다.
    pub fn deliver(&self, frame: CapturedFrame) {
        let now = self.shared.clock.now();
        let schedule = {
            let mut state = self.shared.state();
            if state.delivering_epoch != Some(self.epoch) {
                return;
            }
            if state.latest.is_some() {
                state.dropped_frames += 1;
            }
            state.latest = Some(WaitingFrame {
                frame,
                session_id: self.session_id,
            });
            state.claim_drain(now)
        };
        if schedule {
            self.shared.schedule_drain();
        }
    }

    /*
     * 변경 전 정책 - Swift 는 캡처 시작 Task 가 늦게 실패하면 그 자리에서
     *   handleStartFailure → stop() 을 불렀다. 그사이 다른 캡처가 시작됐어도 새 캡처를
     *   멈췄다.
     * 변경 후 정책 - 늦은 실패를 기록만 하고, 세션 코어가 tick 에서 꺼낼 때 지금 프레임을
     *   받는 캡처의 것일 때만 fatal ERROR·정지로 처리한다. 옛 캡처의 실패는 버린다.
     * 변경 이유 - 세션 상태는 폴 루프 한 곳이 소유한다(W4 구조). 옛 캡처의 늦은 실패가
     *   새 캡처를 끊는 경합은 외부 계약이 아닌 결함이라 재현하지 않는다.
     * 영향 범위 - 캡처 시작이 비동기로 실패한 경우만. 동기 실패는 start_capture 의
     *   Err 로 바로 처리된다.
     */
    /// 캡처 시작이 나중에 실패했다.
    pub fn start_failed(&self, error: CaptureStartError) {
        self.shared.state().start_failure = Some((self.epoch, self.session_id, error));
    }
}

/// [`VideoPipeline`] 기본 구현.
pub struct FlowVideoPipeline {
    shared: Arc<Shared>,
    capture: Box<dyn ScreenCapture>,
    encoders: Box<dyn VideoEncoderFactory>,
}

impl FlowVideoPipeline {
    /// `events` 는 파이프라인 경고(송신 실패 등)의 출구다. 세션 코어와 같은 출구를
    /// 쓰려면 같은 곳으로 보내는 sink 를 하나 더 만든다.
    pub fn new(
        clock: Arc<dyn Clock>,
        stream: Arc<dyn VideoStreamSink>,
        executor: Arc<dyn EncodeExecutor>,
        capture: Box<dyn ScreenCapture>,
        encoders: Box<dyn VideoEncoderFactory>,
        events: Box<dyn HostEventSink>,
    ) -> Self {
        Self {
            shared: Arc::new(Shared {
                state: Mutex::new(FlowState::default()),
                clock,
                stream,
                executor,
                events: Mutex::new(events),
                link: Mutex::new(SessionLink::default()),
            }),
            capture,
            encoders,
        }
    }

    /// 지금 캡처 세대(시작마다 1씩).
    pub fn capture_epoch(&self) -> u64 {
        self.shared.state().capture_epoch
    }

    /// 인코딩을 기다리는 프레임 id.
    pub fn waiting_frame_id(&self) -> Option<u64> {
        self.shared
            .state()
            .latest
            .as_ref()
            .map(|waiting| waiting.frame.frame_id)
    }

    pub fn flow_bitrate(&self) -> Option<FrameFlowBitrate> {
        self.shared.state().flow_bitrate.clone()
    }

    pub fn frame_window(&self) -> FrameFlowWindow {
        self.shared.state().window.clone()
    }

    fn stop_state(&mut self) {
        self.shared.state().reset_for_stop();
    }
}

impl VideoPipeline for FlowVideoPipeline {
    fn attach_session(&mut self, link: SessionLink) {
        *self
            .shared
            .link
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = link;
    }

    fn start_capture(
        &mut self,
        session_id: Uuid,
        config: &VideoEncoderConfig,
    ) -> Result<(), CaptureStartError> {
        self.shared
            .stream
            .open_video_stream()
            .map_err(|error| CaptureStartError {
                message: error.to_string(),
                code: None,
            })?;
        let encoder = self.encoders.create(config)?;
        let now = self.shared.clock.now();
        let epoch = {
            let mut state = self.shared.state();
            state.capture_epoch = state.capture_epoch.wrapping_add(1);
            let epoch = state.capture_epoch;
            state.running = true;
            state.delivering_epoch = Some(epoch);
            state.has_encoder = true;
            state.force_next_keyframe = true;
            state.start_failure = None;
            // 새 캡처는 프레임 번호를 1부터 다시 센다.
            state.latest = None;
            state.window.reset_frames();
            state.streaming_fps = i64::from(config.frames_per_second);
            // 같은 망에서의 캡처 재시작은 낮춘 bitrate 를 유지한다. 새 목표는 상한만.
            state.retarget_flow_bitrate(config.target_bitrate_bps, now);
            epoch
        };
        // 실행기는 받은 순서대로 돌므로, 이 캡처의 프레임으로 예약된 드레인보다 인코더
        // 설치가 먼저다.
        self.shared
            .executor
            .submit(Box::new(move |context| context.install(epoch, encoder)));
        self.capture.start(
            config,
            FrameSink {
                shared: Arc::clone(&self.shared),
                epoch,
                session_id,
            },
        )
    }

    fn stop_capture(&mut self) {
        self.stop_state();
        self.capture.stop();
        self.shared.executor.submit(Box::new(EncodeContext::finish));
    }

    fn stop_capture_and_wait(&mut self) {
        self.stop_state();
        self.capture.stop_and_wait();
        self.shared
            .executor
            .run_sync(Box::new(EncodeContext::finish));
    }

    /*
     * 변경 전 정책 - Swift restartVideoStreaming 은 재시작을 Task 체인으로 이어 붙였다:
     *   앞 재시작을 기다리고 → 캡처 정지를 기다리고 → 큐에 넣을 때의 세대가 그대로이고
     *   running 이 아니면 시작. 그사이 STOP·다른 시작이 끼어들 수 있어 세대 검사가 있었다.
     * 변경 후 정책 - 세션 코어가 이 호출을 폴 루프에서 동기로 끝낸다: 정지를 기다린 뒤
     *   바로 시작한다. 끼어들 틈이 없어 세대 검사는 항상 통과한다(값은 기록용으로 받는다).
     * 변경 이유 - 세션 상태를 폴 루프 한 곳이 소유하는 W4 구조에서는 재시작끼리, 또는
     *   재시작과 STOP 이 섞이지 않는다. Swift 가 막으려던 "정지와 시작이 엇갈려 캡처가
     *   하나도 안 남는" 경합 자체가 없다.
     * 영향 범위 - 옛 연결 캡처 재시작과 해상도가 바뀌는 품질 단계.
     *   캡처 정지 대기만큼 폴 루프가 멈춘다(ScreenCaptureKit 정지 대기).
     */
    fn restart_capture(
        &mut self,
        session_id: Uuid,
        _generation: u64,
        config: &VideoEncoderConfig,
    ) -> Result<(), CaptureStartError> {
        self.stop_capture_and_wait();
        self.start_capture(session_id, config)
    }

    fn force_next_keyframe(&mut self) {
        self.shared.state().force_next_keyframe = true;
    }

    fn reset_flow_for_new_connection(&mut self) {
        let mut state = self.shared.state();
        // 지원 여부와 RTT 이력은 이전 폰 것이다 — 새 폰이 말할 때까지.
        state.frame_ack = false;
        state.window = FrameFlowWindow::new();
        state.flow_bitrate = None;
    }

    fn set_frame_ack_support(&mut self, supported: bool) {
        self.shared.state().frame_ack = supported;
    }

    fn frame_acked(&mut self, frame_id: u64) {
        let now = self.shared.clock.now();
        let schedule = {
            let mut state = self.shared.state();
            if !state.frame_ack {
                return;
            }
            state.window.acked(frame_id, now);
            state.claim_drain(now)
        };
        if schedule {
            self.shared.schedule_drain();
        }
    }

    /*
     * 변경 전 정책 - Swift 는 FRAME_ACK 를 지원하지 않는 폰의 같은 해상도 단계 변경에서
     *   텔레메트리 처리 스레드가 인코더 bitrate 를 직접 바꿨다(encodeQueue 밖).
     * 변경 후 정책 - 그 bitrate 변경도 인코드 실행 맥락에서 한다(run_sync 로 끝날 때까지
     *   기다린다). 실패하면 Swift 처럼 경고 후 캡처 재시작으로 넘어간다. FRAME_ACK 폰은
     *   Swift 그대로 flow bitrate 목표만 바꾸고 다음 드레인이 적용한다.
     * 변경 이유 - 인코더는 EncodeContext 안에만 있어 인코드 실행 맥락 밖에서 만질 수
     *   없다("인코더 상태는 단일 스레드 소유"). 결과(적용 여부)는 같다.
     * 영향 범위 - 미지원 폰의 같은 해상도 단계 변경. 진행 중인 인코딩 한 프레임만큼 폴
     *   루프가 기다릴 수 있다.
     */
    fn apply_quality_change(
        &mut self,
        _session_id: Uuid,
        previous: &VideoEncoderConfig,
        applied: &VideoEncoderConfig,
        frame_ack: bool,
    ) -> QualityChangeOutcome {
        let same_shape = applied.width == previous.width
            && applied.height == previous.height
            && applied.frames_per_second == previous.frames_per_second
            && applied.codec == previous.codec;
        if !same_shape {
            return QualityChangeOutcome::RestartCapture;
        }
        let now = self.shared.clock.now();
        {
            let mut state = self.shared.state();
            if !state.has_encoder {
                return QualityChangeOutcome::RestartCapture;
            }
            if frame_ack {
                // 다음 드레인이 인코드 실행 맥락에서 flow bitrate 로 인코더를 맞춘다.
                state.retarget_flow_bitrate(applied.target_bitrate_bps, now);
                return QualityChangeOutcome::Retargeted;
            }
        }
        let bitrate_bps = applied.target_bitrate_bps;
        let result = run_sync_value(self.shared.executor.as_ref(), move |context| {
            context.update_target_bitrate(bitrate_bps)
        })
        .flatten();
        match result {
            Some(Ok(())) => QualityChangeOutcome::Retargeted,
            Some(Err(error)) => {
                self.shared.warn(
                    "beamlink_real_msquic_bitrate_retarget_failed",
                    error.to_string(),
                );
                QualityChangeOutcome::RestartCapture
            }
            None => QualityChangeOutcome::RestartCapture,
        }
    }

    fn take_start_failure(&mut self) -> Option<(Uuid, CaptureStartError)> {
        let mut state = self.shared.state();
        let (epoch, session_id, error) = state.start_failure.take()?;
        (state.delivering_epoch == Some(epoch)).then_some((session_id, error))
    }

    fn flow_stats(&self) -> FlowStats {
        let now = self.shared.clock.now();
        let state = self.shared.state();
        FlowStats {
            frame_window: state.window.window(state.streaming_fps, now),
            frames_in_flight: state.window.frames_in_flight(),
            min_rtt_ms: state.window.min_rtt(now).map(|rtt| rtt * 1_000.0),
            smoothed_rtt_ms: state.window.smoothed_rtt().map(|rtt| rtt * 1_000.0),
            flow_bitrate_bps: if state.frame_ack {
                state
                    .flow_bitrate
                    .as_ref()
                    .map(FrameFlowBitrate::current_bps)
            } else {
                None
            },
        }
    }

    fn resolve_codec(&self, requested: VideoCodec) -> VideoCodec {
        self.encoders.resolve_codec(requested)
    }

    fn dropped_frame_count(&self) -> u64 {
        self.shared.state().dropped_frames
    }
}
