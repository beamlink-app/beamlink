//! 테스트용 기록 구현. 모든 seam 호출을 한 타임라인([`Recorder::calls`])에
//! 순서대로 남겨, 송신 순서·정리 순서를 문자열로 비교할 수 있다.
//!
//! 실제 시스템(화면·입력·클립보드·잠금)을 건드리지 않는다. 다음 단위(W5~W8)도
//! 세션 코어를 시험할 때 이것을 쓴다.
//!
//! W5 영상 경로용: [`MediaRecorder`](캡처·인코더·영상 스트림·오디오 datagram fake)와
//! [`ManualEncodeExecutor`](테스트가 직접 돌리는 인코드 실행기). 실제 화면 캡처·
//! VideoToolbox 는 쓰지 않는다.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use beamlink_media::{EncodedAccessUnit, MediaError};
use beamlink_protocol::{AudioDatagram, ControlMessage, Uuid, VideoStreamFrame};
use beamlink_quic::{ConnectionId, TransportError};

use crate::clock::{Clock, ManualClock};
use crate::config::{HostSessionConfig, VideoEncoderConfig};
use crate::encode::{EncodeContext, EncodeExecutor, EncodeJob};
use crate::events::HostEvent;
use crate::quality::AdaptiveQualityControl;
use crate::seams::{
    AudioDatagramSink, AudioPipeline, CaptureStartError, CapturedFrame, ClipboardSync,
    ControlRouter, DisplayPower, HostEventSink, HostTransport, InputSink, MonitorDirectory,
    QualityChangeOutcome, QualityControl, QualityDecision, ResourceSampler, RouterFollowUp,
    ScreenCapture, SharedPairingInbox, TerminalHooks, VideoEncoder, VideoEncoderFactory,
    VideoPipeline, VideoStreamSink,
};
use crate::session::HostServices;
use crate::stats::{FlowStats, HostResources};
use crate::token::{RandomError, RandomSource};
use crate::video::{FlowVideoPipeline, FrameSink};

#[derive(Debug)]
struct State {
    calls: Vec<String>,
    sent: Vec<ControlMessage>,
    events: Vec<HostEvent>,
    inbound: VecDeque<(Option<ConnectionId>, Result<ControlMessage, TransportError>)>,
    /// 연결을 골라 보낸 송신(`send_control_to`) — 다중 연결 시험용.
    sent_to: Vec<(ConnectionId, ControlMessage)>,
    /// 인증 표시를 거절할 연결(인증 상한 흉내).
    refuse_authentication: Vec<ConnectionId>,
    control_ready: bool,
    fail_sends: bool,
    text_focused: bool,
    lock_succeeds: bool,
    capture_error: Option<CaptureStartError>,
    quality_change_outcome: QualityChangeOutcome,
    quality_decisions: VecDeque<QualityDecision>,
    quality_samples: Vec<(Option<u32>, Option<f64>)>,
    effective_override: Option<VideoEncoderConfig>,
    smoothed: (Option<f64>, Option<f64>),
    flow: FlowStats,
    dropped_frames: u64,
    outstanding: usize,
    resources: HostResources,
    /// W6: 라우터가 다음 `take_follow_up` 에 돌려줄 후속 처리.
    router_follow_ups: VecDeque<RouterFollowUp>,
    /// W6: 폴 루프가 라우터 `poll`(업로드 청크)을 부른 횟수. 타임라인에는 넣지 않는다.
    router_polls: usize,
    /// W6: 클립보드 `tick` 에 넘어온 시각들. 타임라인에는 넣지 않는다.
    clipboard_ticks: Vec<Duration>,
    /// W6: 가상 디스플레이 변경에 모니터가 고를 대상(`None` 이면 사용자 선택 유지).
    virtual_retarget: Option<u32>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            calls: Vec::new(),
            sent: Vec::new(),
            events: Vec::new(),
            inbound: VecDeque::new(),
            sent_to: Vec::new(),
            refuse_authentication: Vec::new(),
            control_ready: true,
            fail_sends: false,
            text_focused: false,
            lock_succeeds: true,
            capture_error: None,
            quality_change_outcome: QualityChangeOutcome::Retargeted,
            quality_decisions: VecDeque::new(),
            quality_samples: Vec::new(),
            effective_override: None,
            smoothed: (None, None),
            flow: FlowStats::default(),
            dropped_frames: 0,
            outstanding: 0,
            resources: HostResources::default(),
            router_follow_ups: VecDeque::new(),
            router_polls: 0,
            clipboard_ticks: Vec::new(),
            virtual_retarget: None,
        }
    }
}

/// 모든 기록 fake 가 공유하는 상태.
#[derive(Debug, Clone, Default)]
pub struct Recorder {
    state: Arc<Mutex<State>>,
}

impl Recorder {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn call(&self, name: impl Into<String>) {
        self.state().calls.push(name.into());
    }

    /// seam 호출 타임라인. 송신은 `send <TYPE>` 로 남는다.
    pub fn calls(&self) -> Vec<String> {
        self.state().calls.clone()
    }

    pub fn clear_calls(&self) {
        self.state().calls.clear();
    }

    /// 성공한 송신만.
    pub fn sent(&self) -> Vec<ControlMessage> {
        self.state().sent.clone()
    }

    /// 성공한 송신을 꺼내 비운다(연결별 송신 기록도 함께 비운다).
    pub fn take_sent(&self) -> Vec<ControlMessage> {
        let mut state = self.state();
        state.sent_to.clear();
        std::mem::take(&mut state.sent)
    }

    pub fn events(&self) -> Vec<HostEvent> {
        self.state().events.clone()
    }

    pub fn take_events(&self) -> Vec<HostEvent> {
        std::mem::take(&mut self.state().events)
    }

    /// `receive_control` 이 돌려줄 메시지(연결 번호 없는 옛 단일 연결).
    pub fn push_inbound(&self, message: ControlMessage) {
        self.state().inbound.push_back((None, Ok(message)));
    }

    /// QUIC 연결 `connection` 이 보낸 메시지(다중 연결 시험).
    pub fn push_inbound_from(&self, connection: ConnectionId, message: ControlMessage) {
        self.state()
            .inbound
            .push_back((Some(connection), Ok(message)));
    }

    pub fn push_inbound_error(&self, error: TransportError) {
        self.state().inbound.push_back((None, Err(error)));
    }

    /// 연결 `connection` 으로 골라 보낸 메시지(성공한 것만).
    pub fn sent_to(&self, connection: ConnectionId) -> Vec<ControlMessage> {
        self.state()
            .sent_to
            .iter()
            .filter(|(target, _)| *target == connection)
            .map(|(_, message)| message.clone())
            .collect()
    }

    /// 이 연결의 인증 표시를 거절한다(인증 연결 상한 흉내).
    pub fn refuse_authentication(&self, connection: ConnectionId) {
        self.state().refuse_authentication.push(connection);
    }

    pub fn inbound_len(&self) -> usize {
        self.state().inbound.len()
    }

    pub fn set_control_ready(&self, ready: bool) {
        self.state().control_ready = ready;
    }

    pub fn set_fail_sends(&self, fail: bool) {
        self.state().fail_sends = fail;
    }

    pub fn set_text_focused(&self, focused: bool) {
        self.state().text_focused = focused;
    }

    pub fn set_lock_succeeds(&self, succeeds: bool) {
        self.state().lock_succeeds = succeeds;
    }

    pub fn set_capture_error(&self, error: Option<CaptureStartError>) {
        self.state().capture_error = error;
    }

    pub fn push_quality_decision(&self, decision: QualityDecision) {
        self.state().quality_decisions.push_back(decision);
    }

    /// 기록 영상 fake 의 `apply_quality_change` 가 돌려줄 값(기본 `Retargeted`).
    pub fn set_quality_change_outcome(&self, outcome: QualityChangeOutcome) {
        self.state().quality_change_outcome = outcome;
    }

    /// 같은 이벤트 기록으로 가는 sink 하나 더(파이프라인 경고용).
    pub fn event_sink(&self) -> Box<dyn HostEventSink> {
        Box::new(RecordingEvents(self.clone()))
    }

    /// 품질 seam 이 받은 (rtt, loss) 표본.
    pub fn quality_samples(&self) -> Vec<(Option<u32>, Option<f64>)> {
        self.state().quality_samples.clone()
    }

    /// `effective_config` 가 돌려줄 값(없으면 받은 값 그대로).
    pub fn set_effective_config(&self, config: Option<VideoEncoderConfig>) {
        self.state().effective_override = config;
    }

    pub fn set_smoothed(&self, rtt_ms: Option<f64>, loss_percent: Option<f64>) {
        self.state().smoothed = (rtt_ms, loss_percent);
    }

    pub fn set_flow_stats(&self, flow: FlowStats) {
        self.state().flow = flow;
    }

    pub fn set_dropped_frames(&self, count: u64) {
        self.state().dropped_frames = count;
    }

    pub fn set_outstanding_datagrams(&self, count: usize) {
        self.state().outstanding = count;
    }

    pub fn set_resources(&self, resources: HostResources) {
        self.state().resources = resources;
    }

    /// 라우터가 다음 `route` 뒤에 돌려줄 후속 처리를 넣는다.
    pub fn push_router_follow_up(&self, follow_up: RouterFollowUp) {
        self.state().router_follow_ups.push_back(follow_up);
    }

    pub fn router_polls(&self) -> usize {
        self.state().router_polls
    }

    pub fn clipboard_ticks(&self) -> Vec<Duration> {
        self.state().clipboard_ticks.clone()
    }

    pub fn set_virtual_retarget(&self, target: Option<u32>) {
        self.state().virtual_retarget = target;
    }
}

struct RecordingTransport(Recorder);

impl HostTransport for RecordingTransport {
    fn send_control(&self, message: &ControlMessage) -> Result<(), TransportError> {
        let mut state = self.0.state();
        state
            .calls
            .push(format!("send {}", message.message_type.as_str()));
        if state.fail_sends {
            return Err(TransportError::NotListening);
        }
        state.sent.push(message.clone());
        Ok(())
    }

    fn receive_control(&self) -> Result<Option<ControlMessage>, TransportError> {
        Ok(self.receive_control_from()?.map(|(_, message)| message))
    }

    fn receive_control_from(
        &self,
    ) -> Result<Option<(Option<ConnectionId>, ControlMessage)>, TransportError> {
        match self.0.state().inbound.pop_front() {
            Some((connection, result)) => result.map(|message| Some((connection, message))),
            None => Ok(None),
        }
    }

    fn send_control_to(
        &self,
        connection: Option<ConnectionId>,
        message: &ControlMessage,
    ) -> Result<(), TransportError> {
        let Some(connection) = connection else {
            return self.send_control(message);
        };
        let mut state = self.0.state();
        state.calls.push(format!(
            "send {} to {connection}",
            message.message_type.as_str()
        ));
        if state.fail_sends {
            return Err(TransportError::NotListening);
        }
        state.sent.push(message.clone());
        state.sent_to.push((connection, message.clone()));
        Ok(())
    }

    fn is_control_stream_ready_on(&self, _connection: Option<ConnectionId>) -> bool {
        self.0.state().control_ready
    }

    fn disconnect_connection(&self, connection: Option<ConnectionId>, reason: &str) {
        match connection {
            Some(connection) => self.0.call(format!(
                "transport.disconnect_connection {connection} {reason}"
            )),
            None => self.disconnect_client(reason),
        }
    }

    fn close_connection(&self, connection: ConnectionId) {
        self.0
            .call(format!("transport.close_connection {connection}"));
    }

    fn mark_connection_authenticated(&self, connection: ConnectionId) -> bool {
        !self.0.state().refuse_authentication.contains(&connection)
    }

    fn set_primary_connection(&self, connection: Option<ConnectionId>) {
        let target = connection.map_or_else(|| "none".to_string(), |id| id.to_string());
        self.0.call(format!("transport.set_primary {target}"));
    }

    fn is_control_stream_ready(&self) -> bool {
        self.0.state().control_ready
    }

    fn disconnect_client(&self, reason: &str) {
        self.0.call(format!("transport.disconnect_client {reason}"));
    }

    fn close_file_stream(&self) {
        self.0.call("transport.close_file_stream");
    }

    fn outstanding_datagram_count(&self) -> usize {
        self.0.state().outstanding
    }
}

struct RecordingEvents(Recorder);

impl HostEventSink for RecordingEvents {
    fn emit(&mut self, event: HostEvent) {
        self.0.state().events.push(event);
    }
}

struct RecordingVideo(Recorder);

impl VideoPipeline for RecordingVideo {
    fn start_capture(
        &mut self,
        session_id: Uuid,
        config: &VideoEncoderConfig,
    ) -> Result<(), CaptureStartError> {
        self.0.call(format!(
            "video.start_capture {} {}x{}@{} {}",
            session_id,
            config.width,
            config.height,
            config.frames_per_second,
            config.codec.as_str()
        ));
        match self.0.state().capture_error.clone() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn stop_capture(&mut self) {
        self.0.call("video.stop_capture");
    }

    fn stop_capture_and_wait(&mut self) {
        self.0.call("video.stop_capture_and_wait");
    }

    fn restart_capture(
        &mut self,
        session_id: Uuid,
        generation: u64,
        _config: &VideoEncoderConfig,
    ) -> Result<(), CaptureStartError> {
        self.0
            .call(format!("video.restart_capture {session_id} {generation}"));
        match self.0.state().capture_error.clone() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn force_next_keyframe(&mut self) {
        self.0.call("video.force_next_keyframe");
    }

    fn reset_flow_for_new_connection(&mut self) {
        self.0.call("video.reset_flow");
    }

    fn frame_acked(&mut self, frame_id: u64) {
        self.0.call(format!("video.frame_acked {frame_id}"));
    }

    fn apply_quality_change(
        &mut self,
        session_id: Uuid,
        _previous: &VideoEncoderConfig,
        applied: &VideoEncoderConfig,
        frame_ack: bool,
    ) -> QualityChangeOutcome {
        self.0.call(format!(
            "video.apply_quality_change {session_id} {}x{} ack={frame_ack}",
            applied.width, applied.height
        ));
        self.0.state().quality_change_outcome
    }

    fn flow_stats(&self) -> FlowStats {
        self.0.state().flow
    }

    fn dropped_frame_count(&self) -> u64 {
        self.0.state().dropped_frames
    }
}

struct RecordingAudio(Recorder);

impl AudioPipeline for RecordingAudio {
    fn start(&mut self, session_id: Uuid) {
        self.0.call(format!("audio.start {session_id}"));
    }

    fn stop(&mut self) {
        self.0.call("audio.stop");
    }
}

struct RecordingQuality(Recorder);

impl QualityControl for RecordingQuality {
    fn reset(&mut self) {
        self.0.call("quality.reset");
    }

    fn record(
        &mut self,
        rtt_ms: Option<u32>,
        packet_loss_percent: Option<f64>,
    ) -> Option<QualityDecision> {
        let mut state = self.0.state();
        state.quality_samples.push((rtt_ms, packet_loss_percent));
        state.quality_decisions.pop_front()
    }

    fn set_level(&mut self, decision: &QualityDecision) {
        self.0.call(format!("quality.set_level {}", decision.level));
    }

    fn effective_config(&self, base: &VideoEncoderConfig) -> VideoEncoderConfig {
        self.0.state().effective_override.unwrap_or(*base)
    }

    fn smoothed_rtt_ms(&self) -> Option<f64> {
        self.0.state().smoothed.0
    }

    fn smoothed_loss_percent(&self) -> Option<f64> {
        self.0.state().smoothed.1
    }
}

struct RecordingClipboard(Recorder);

impl ClipboardSync for RecordingClipboard {
    fn start(&mut self) {
        self.0.call("clipboard.start");
    }

    fn stop(&mut self) {
        self.0.call("clipboard.stop");
    }

    fn tick(&mut self, now: Duration) {
        self.0.state().clipboard_ticks.push(now);
    }
}

struct RecordingMonitors(Recorder);

impl MonitorDirectory for RecordingMonitors {
    fn send_monitor_list(&mut self) {
        self.0.call("monitors.send_list");
    }

    fn reset_display_selection(&mut self) {
        self.0.call("monitors.reset_selection");
    }

    fn virtual_displays_changed(&mut self, ids: &[u32]) -> Option<u32> {
        self.0
            .call(format!("monitors.virtual_displays_changed {ids:?}"));
        self.0.state().virtual_retarget
    }
}

struct RecordingDisplay(Recorder);

impl DisplayPower for RecordingDisplay {
    fn declare_user_activity(&mut self) {
        self.0.call("display.declare_user_activity");
    }

    fn begin_assertion(&mut self) {
        self.0.call("display.begin_assertion");
    }

    fn end_assertion(&mut self) {
        self.0.call("display.end_assertion");
    }

    fn lock_screen(&mut self) -> bool {
        self.0.call("display.lock_screen");
        self.0.state().lock_succeeds
    }

    fn sleep_displays(&mut self, already_locked: bool) {
        self.0
            .call(format!("display.sleep_displays locked={already_locked}"));
    }
}

struct RecordingInput(Recorder);

impl InputSink for RecordingInput {
    fn inject(&mut self, event: &ControlMessage) {
        let kind = event.event_type.map_or("?", |kind| kind.as_str());
        self.0.call(format!("input.inject {kind}"));
    }

    fn reset_state(&mut self) {
        self.0.call("input.reset_state");
    }

    fn is_text_input_focused(&mut self) -> bool {
        self.0.call("input.is_text_input_focused");
        self.0.state().text_focused
    }
}

struct RecordingRouter(Recorder);

impl ControlRouter for RecordingRouter {
    fn route(&mut self, message: ControlMessage) {
        self.0
            .call(format!("router.route {}", message.message_type.as_str()));
    }

    fn cancel_downloads(&mut self) {
        self.0.call("router.cancel_downloads");
    }

    fn discard_uploads(&mut self) {
        self.0.call("router.discard_uploads");
    }

    fn poll(&mut self) {
        self.0.state().router_polls += 1;
    }

    fn take_follow_up(&mut self) -> Option<RouterFollowUp> {
        self.0.state().router_follow_ups.pop_front()
    }
}

struct RecordingTerminal(Recorder);

impl TerminalHooks for RecordingTerminal {
    fn connection_took_over(&mut self) {
        self.0.call("terminal.took_over");
    }

    fn handle(&mut self, message: ControlMessage) {
        self.0
            .call(format!("terminal.handle {}", message.message_type.as_str()));
    }

    fn session_ended(&mut self) {
        self.0.call("terminal.session_ended");
    }

    /// QUIC 연결 링크는 연결 번호를 붙여 남긴다(옛 단일 연결은 위 이름 그대로).
    fn link_took_over(&mut self, link: &crate::seams::TerminalLink) {
        match link.connection {
            Some(connection) => self.0.call(format!("terminal.took_over {connection}")),
            None => self.connection_took_over(),
        }
    }

    fn handle_on(&mut self, link: &crate::seams::TerminalLink, message: ControlMessage) {
        match link.connection {
            Some(connection) => self.0.call(format!(
                "terminal.handle {} from {connection}",
                message.message_type.as_str()
            )),
            None => self.handle(message),
        }
    }

    fn link_ended(&mut self, link: &crate::seams::TerminalLink) {
        match link.connection {
            Some(connection) => self.0.call(format!("terminal.session_ended {connection}")),
            None => self.session_ended(),
        }
    }
}

struct RecordingResources(Recorder);

impl ResourceSampler for RecordingResources {
    fn reset(&mut self) {
        self.0.call("resources.reset");
    }

    fn sample(&mut self) -> HostResources {
        self.0.state().resources
    }
}

/// 정해진 바이트를 순서대로 돌려주는 난수(바닥나면 0x5A 반복).
#[derive(Debug, Clone, Default)]
pub struct ScriptedRandom {
    bytes: VecDeque<u8>,
    fail: bool,
}

impl ScriptedRandom {
    pub fn new(bytes: impl IntoIterator<Item = u8>) -> Self {
        Self {
            bytes: bytes.into_iter().collect(),
            fail: false,
        }
    }

    /// 항상 실패하는 난수.
    pub fn failing() -> Self {
        Self {
            bytes: VecDeque::new(),
            fail: true,
        }
    }
}

impl RandomSource for ScriptedRandom {
    fn fill(&mut self, bytes: &mut [u8]) -> Result<(), RandomError> {
        if self.fail {
            return Err(RandomError("scripted failure".into()));
        }
        for byte in bytes.iter_mut() {
            *byte = self.bytes.pop_front().unwrap_or(0x5A);
        }
        Ok(())
    }
}

/// 기록 fake 로 채운 [`HostServices`] 와 조작 손잡이.
pub struct RecordingHost {
    pub services: HostServices,
    pub recorder: Recorder,
    pub clock: ManualClock,
    pub inbox: SharedPairingInbox,
}

impl RecordingHost {
    /// 벽시계 `wall_time_us` 에서 시작하는 수동 시계와 기록 fake.
    pub fn new(wall_time_us: u64, random: ScriptedRandom) -> Self {
        let recorder = Recorder::default();
        let clock = ManualClock::new(wall_time_us);
        let shared_clock: Arc<dyn Clock> = Arc::new(clock.clone());
        let inbox = SharedPairingInbox::new(Arc::clone(&shared_clock));
        let services = HostServices {
            transport: Arc::new(RecordingTransport(recorder.clone())),
            clock: shared_clock,
            random: Box::new(random),
            events: Box::new(RecordingEvents(recorder.clone())),
            pairing: Arc::new(inbox.clone()),
            video: Box::new(RecordingVideo(recorder.clone())),
            audio: Box::new(RecordingAudio(recorder.clone())),
            quality: Box::new(RecordingQuality(recorder.clone())),
            clipboard: Box::new(RecordingClipboard(recorder.clone())),
            monitors: Box::new(RecordingMonitors(recorder.clone())),
            display: Box::new(RecordingDisplay(recorder.clone())),
            input: Box::new(RecordingInput(recorder.clone())),
            router: Box::new(RecordingRouter(recorder.clone())),
            terminal: Box::new(RecordingTerminal(recorder.clone())),
            resources: Box::new(RecordingResources(recorder.clone())),
        };
        Self {
            services,
            recorder,
            clock,
            inbox,
        }
    }

    /// 영상 seam 을 실제 [`FlowVideoPipeline`](캡처·인코더·스트림은 fake, 인코드는 수동
    /// 실행기)으로, 품질 seam 을 실제 [`AdaptiveQualityControl`] 로 바꾼다. 파이프라인
    /// 경고는 같은 이벤트 기록으로 간다.
    pub fn use_flow_video(&mut self) -> (MediaRecorder, Arc<ManualEncodeExecutor>) {
        let media = MediaRecorder::default();
        let executor = ManualEncodeExecutor::new();
        let executor_handle: Arc<dyn EncodeExecutor> = executor.clone();
        self.services.video = Box::new(FlowVideoPipeline::new(
            Arc::clone(&self.services.clock),
            media.stream(),
            executor_handle,
            media.capture(),
            media.encoders(),
            self.recorder.event_sink(),
        ));
        self.services.quality = Box::new(AdaptiveQualityControl::new(Arc::clone(
            &self.services.clock,
        )));
        (media, executor)
    }
}

// MARK: - W5 영상 경로 fake

/// 테스트가 직접 돌리는 [`EncodeExecutor`]. `submit` 은 쌓기만 하고
/// [`ManualEncodeExecutor::run_pending`] 이 순서대로 실행한다. `run_sync` 는 쌓인 작업을
/// 먼저 다 돌린 뒤 실행한다.
#[derive(Default)]
pub struct ManualEncodeExecutor {
    jobs: Mutex<VecDeque<EncodeJob>>,
    context: Mutex<EncodeContext>,
}

impl ManualEncodeExecutor {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn pending(&self) -> usize {
        self.jobs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// 쌓인 작업을 다 돌리고 돌린 수를 돌려준다.
    pub fn run_pending(&self) -> usize {
        let mut ran = 0;
        loop {
            let job = self
                .jobs
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pop_front();
            let Some(job) = job else {
                return ran;
            };
            job(&mut self.context.lock().unwrap_or_else(PoisonError::into_inner));
            ran += 1;
        }
    }
}

impl EncodeExecutor for ManualEncodeExecutor {
    fn submit(&self, job: EncodeJob) {
        self.jobs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(job);
    }

    fn run_sync(&self, job: EncodeJob) {
        self.run_pending();
        job(&mut self.context.lock().unwrap_or_else(PoisonError::into_inner));
    }
}

/// fake 인코더가 한 번 인코딩한 기록.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodeRecord {
    pub frame_id: u64,
    pub timestamp_us: u64,
    pub forced: bool,
    pub idr: bool,
    /// 인코딩 시점의 인코더 bitrate.
    pub bitrate_bps: i64,
}

#[derive(Default)]
struct MediaState {
    calls: Vec<String>,
    /// 캡처 시작마다 받은 손잡이(마지막이 지금 캡처).
    sinks: Vec<FrameSink>,
    /// 지금 캡처의 다음 frame_id(시작마다 1).
    next_frame_id: u64,
    sent_frames: Vec<VideoStreamFrame>,
    audio_datagrams: Vec<AudioDatagram>,
    encodes: Vec<EncodeRecord>,
    encoder_configs: Vec<VideoEncoderConfig>,
    bitrate_updates: Vec<i64>,
    fail_open: bool,
    fail_send: bool,
    fail_audio_send: bool,
    fail_encode: bool,
    fail_bitrate: bool,
    create_error: Option<CaptureStartError>,
    capture_error: Option<CaptureStartError>,
}

/// 캡처·인코더·영상 스트림·오디오 datagram fake 의 공유 기록.
///
/// fake 인코더는 강제 요청, 첫 프레임, 또는 마지막 IDR 뒤 `keyframe_interval_seconds`
/// 이상 지난 타임스탬프에서 IDR 을 낸다(주기 IDR 흉내). IDR 은 파라미터 셋을 함께 낸다.
#[derive(Clone, Default)]
pub struct MediaRecorder {
    state: Arc<Mutex<MediaState>>,
}

impl MediaRecorder {
    fn state(&self) -> MutexGuard<'_, MediaState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn call(&self, name: impl Into<String>) {
        self.state().calls.push(name.into());
    }

    pub fn capture(&self) -> Box<dyn ScreenCapture> {
        Box::new(FakeCapture(self.clone()))
    }

    pub fn encoders(&self) -> Box<dyn VideoEncoderFactory> {
        Box::new(FakeEncoderFactory(self.clone()))
    }

    pub fn stream(&self) -> Arc<dyn VideoStreamSink> {
        Arc::new(FakeStream(self.clone()))
    }

    pub fn audio_sink(&self) -> Arc<dyn AudioDatagramSink> {
        Arc::new(FakeStream(self.clone()))
    }

    /// 캡처·인코더·스트림 호출 타임라인.
    pub fn calls(&self) -> Vec<String> {
        self.state().calls.clone()
    }

    pub fn clear_calls(&self) {
        self.state().calls.clear();
    }

    /// 지금 캡처가 새 화면 한 장을 낸다(frame_id 는 캡처마다 1부터). 캡처가 없으면 `None`.
    pub fn deliver(&self, timestamp_us: u64) -> Option<u64> {
        let (sink, frame_id) = {
            let mut state = self.state();
            let sink = state.sinks.last()?.clone();
            let frame_id = state.next_frame_id;
            state.next_frame_id += 1;
            (sink, frame_id)
        };
        sink.deliver(fake_frame(frame_id, timestamp_us));
        Some(frame_id)
    }

    /// `capture_index` 번째(0부터) 캡처의 손잡이로 프레임을 낸다(옛 캡처의 늦은 프레임).
    pub fn deliver_from(&self, capture_index: usize, frame_id: u64, timestamp_us: u64) {
        let sink = self.state().sinks.get(capture_index).cloned();
        if let Some(sink) = sink {
            sink.deliver(fake_frame(frame_id, timestamp_us));
        }
    }

    /// 지금 캡처의 손잡이.
    pub fn current_sink(&self) -> Option<FrameSink> {
        self.state().sinks.last().cloned()
    }

    pub fn capture_starts(&self) -> usize {
        self.state().sinks.len()
    }

    /// 영상 스트림으로 실제 나간 레코드.
    pub fn sent_frames(&self) -> Vec<VideoStreamFrame> {
        self.state().sent_frames.clone()
    }

    pub fn take_sent_frames(&self) -> Vec<VideoStreamFrame> {
        std::mem::take(&mut self.state().sent_frames)
    }

    pub fn audio_datagrams(&self) -> Vec<AudioDatagram> {
        self.state().audio_datagrams.clone()
    }

    pub fn encodes(&self) -> Vec<EncodeRecord> {
        self.state().encodes.clone()
    }

    /// 인코더를 만들 때 받은 설정(캡처 시작 순).
    pub fn encoder_configs(&self) -> Vec<VideoEncoderConfig> {
        self.state().encoder_configs.clone()
    }

    /// `update_target_bitrate` 로 받은 값.
    pub fn bitrate_updates(&self) -> Vec<i64> {
        self.state().bitrate_updates.clone()
    }

    pub fn set_fail_open(&self, fail: bool) {
        self.state().fail_open = fail;
    }

    pub fn set_fail_send(&self, fail: bool) {
        self.state().fail_send = fail;
    }

    pub fn set_fail_audio_send(&self, fail: bool) {
        self.state().fail_audio_send = fail;
    }

    pub fn set_fail_encode(&self, fail: bool) {
        self.state().fail_encode = fail;
    }

    pub fn set_fail_bitrate(&self, fail: bool) {
        self.state().fail_bitrate = fail;
    }

    pub fn set_create_error(&self, error: Option<CaptureStartError>) {
        self.state().create_error = error;
    }

    pub fn set_capture_error(&self, error: Option<CaptureStartError>) {
        self.state().capture_error = error;
    }
}

fn fake_frame(frame_id: u64, timestamp_us: u64) -> CapturedFrame {
    CapturedFrame {
        frame_id,
        timestamp_us,
        image: Arc::new(frame_id),
    }
}

struct FakeCapture(MediaRecorder);

impl ScreenCapture for FakeCapture {
    fn start(
        &mut self,
        config: &VideoEncoderConfig,
        frames: FrameSink,
    ) -> Result<(), CaptureStartError> {
        self.0.call(format!(
            "capture.start {}x{}@{}",
            config.width, config.height, config.frames_per_second
        ));
        let mut state = self.0.state();
        state.sinks.push(frames);
        state.next_frame_id = 1;
        match state.capture_error.clone() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn stop(&mut self) {
        self.0.call("capture.stop");
    }

    fn stop_and_wait(&mut self) {
        self.0.call("capture.stop_and_wait");
    }
}

struct FakeEncoderFactory(MediaRecorder);

impl VideoEncoderFactory for FakeEncoderFactory {
    fn create(
        &mut self,
        config: &VideoEncoderConfig,
    ) -> Result<Box<dyn VideoEncoder>, CaptureStartError> {
        self.0.call(format!(
            "encoder.create {}x{}@{} {} kf={}",
            config.width,
            config.height,
            config.frames_per_second,
            config.target_bitrate_bps,
            config.keyframe_interval_seconds
        ));
        let mut state = self.0.state();
        if let Some(error) = state.create_error.clone() {
            return Err(error);
        }
        state.encoder_configs.push(*config);
        Ok(Box::new(FakeEncoder {
            recorder: self.0.clone(),
            config: *config,
            bitrate_bps: config.target_bitrate_bps,
            last_idr_us: None,
        }))
    }
}

struct FakeEncoder {
    recorder: MediaRecorder,
    config: VideoEncoderConfig,
    bitrate_bps: i64,
    last_idr_us: Option<u64>,
}

impl VideoEncoder for FakeEncoder {
    fn encode(
        &mut self,
        frame: &CapturedFrame,
        force_keyframe: bool,
    ) -> Result<EncodedAccessUnit, MediaError> {
        if self.recorder.state().fail_encode {
            return Err(MediaError::EncodeFailed(-1));
        }
        let interval_us = (self.config.keyframe_interval_seconds.max(0) as u64) * 1_000_000;
        let idr = force_keyframe
            || self
                .last_idr_us
                .is_none_or(|last| frame.timestamp_us.saturating_sub(last) >= interval_us);
        if idr {
            self.last_idr_us = Some(frame.timestamp_us);
        }
        self.recorder.state().encodes.push(EncodeRecord {
            frame_id: frame.frame_id,
            timestamp_us: frame.timestamp_us,
            forced: force_keyframe,
            idr,
            bitrate_bps: self.bitrate_bps,
        });
        let nal = if idr { 0x65 } else { 0x41 };
        Ok(EncodedAccessUnit {
            frame_id: frame.frame_id,
            timestamp_us: frame.timestamp_us,
            data: vec![0, 0, 0, 1, nal, frame.frame_id as u8],
            is_idr: idr,
            includes_configuration: idr,
            codec: self.config.codec,
        })
    }

    fn update_target_bitrate(&mut self, bitrate_bps: i64) -> Result<(), MediaError> {
        let mut state = self.recorder.state();
        state.bitrate_updates.push(bitrate_bps);
        if state.fail_bitrate {
            return Err(MediaError::EncoderPropertyFailed("bitrate".into(), -1));
        }
        self.bitrate_bps = bitrate_bps;
        Ok(())
    }

    fn finish(&mut self) {
        self.recorder.call("encoder.finish");
    }
}

struct FakeStream(MediaRecorder);

impl VideoStreamSink for FakeStream {
    fn open_video_stream(&self) -> Result<(), TransportError> {
        self.0.call("stream.open");
        if self.0.state().fail_open {
            return Err(TransportError::NotListening);
        }
        Ok(())
    }

    fn send_video_frame(&self, frame: &VideoStreamFrame) -> Result<(), TransportError> {
        let mut state = self.0.state();
        if state.fail_send {
            return Err(TransportError::NotListening);
        }
        state.sent_frames.push(frame.clone());
        Ok(())
    }
}

impl AudioDatagramSink for FakeStream {
    fn send_audio_datagram(&self, datagram: &AudioDatagram) -> Result<(), TransportError> {
        let mut state = self.0.state();
        if state.fail_audio_send {
            return Err(TransportError::NotListening);
        }
        state.audio_datagrams.push(datagram.clone());
        Ok(())
    }
}

/// 게이트를 끈 기본 설정(신뢰 파일 경로는 호출자가 임시 폴더로 준다).
pub fn open_config(trust_store_path: PathBuf) -> HostSessionConfig {
    HostSessionConfig {
        require_pairing_approval: false,
        expected_pin: None,
        trust_store_path,
        host_name: Some("BeamLink Test Mac".to_string()),
        wake_macs: Vec::new(),
    }
}
