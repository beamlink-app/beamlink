//! 통계 측정 규칙 — Swift `CLIStreamingSession` 의 `statsLock` 아래 값과
//! `emitStats` 의 계산. 직렬화(`beamlink_stats` 한 줄)는 출력 쪽이 한다.
//!
//! - 입력 지연: 240 샘플 롤링 avg/p95, count 는 누적.
//! - fps·bitrate: 2초 창. 창 계수기는 매 집계 때(세션이 없어도) 0 으로 돌린다.
//! - 클라이언트 재생 통계: 마지막 TELEMETRY_REPORT 값. 보고한 적 없으면 `None`.
//! - 세션이 없으면 스냅샷을 만들지 않는다(미송신).
//!
//! [`StatsHandle`] 은 복제해 인코드·오디오 스레드(W5)에 넘길 수 있다 —
//! Swift 의 `statsLock` 처럼 세션 잠금과 따로 잠근다.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use beamlink_protocol::{AUDIO_DATAGRAM_HEADER_SIZE, ControlMessage};

use crate::VideoEncoderConfig;
use crate::latency::{InputLatencySample, InputLatencyStats};

/// 집계 주기(초). fps·bitrate 를 이 값으로 나눈다.
pub const STATS_INTERVAL_SECONDS: f64 = 2.0;
/// `VideoStreamFrame` 헤더 크기 — 영상 bitrate 는 payload + 헤더로 센다.
pub const VIDEO_STREAM_FRAME_HEADER_SIZE: usize = 40;

/// 마지막으로 보고된 폰 재생 통계.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ClientPlaybackStats {
    pub jitter_ms: Option<u32>,
    pub dropped_frames: Option<u64>,
    pub decode_latency_ms: Option<u64>,
    pub render_latency_ms: Option<u64>,
    pub rendered_fps: Option<f64>,
    pub received_fps: Option<f64>,
}

impl ClientPlaybackStats {
    /// 보고에 있는 필드만 덮어쓴다(옛 폰이 안 보내는 필드는 그대로).
    pub fn update(&mut self, report: &ControlMessage) {
        if let Some(value) = report.jitter_ms {
            self.jitter_ms = Some(value);
        }
        if let Some(value) = report.dropped_incomplete_count {
            self.dropped_frames = Some(value);
        }
        if let Some(value) = report.decode_latency_ms {
            self.decode_latency_ms = Some(value);
        }
        if let Some(value) = report.render_latency_ms {
            self.render_latency_ms = Some(value);
        }
        if let Some(value) = report.rendered_fps {
            self.rendered_fps = Some(value);
        }
        if let Some(value) = report.received_fps {
            self.received_fps = Some(value);
        }
    }
}

/// FRAME_ACK 흐름 제어 상태(W5 가 채운다).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FlowStats {
    pub frame_window: i64,
    pub frames_in_flight: i64,
    pub min_rtt_ms: Option<f64>,
    pub smoothed_rtt_ms: Option<f64>,
    pub flow_bitrate_bps: Option<i64>,
}

/// Host 자원 사용량(W8 이 채운다).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct HostResources {
    pub cpu_percent: f64,
    pub memory_mb: f64,
}

/// `beamlink_stats` 한 번 분량의 값. 필드 순서·이름은 Swift `emitStats` 를 따른다.
#[derive(Debug, Clone, PartialEq)]
pub struct StatsSnapshot {
    pub fps: f64,
    pub video_bitrate_bps: i64,
    pub audio_bitrate_bps: i64,
    pub datagrams_sent: u64,
    pub datagrams_outstanding: usize,
    pub dropped_frames: u64,
    pub frame_ack: bool,
    pub frame_window: i64,
    pub frames_in_flight: i64,
    pub frame_ack_min_rtt_ms: Option<f64>,
    pub frame_ack_srtt_ms: Option<f64>,
    /// FRAME_ACK 폰일 때만 값이 있다.
    pub flow_bitrate_bps: Option<i64>,
    pub control_messages: u64,
    pub input_latency_avg_ms: f64,
    pub input_latency_p95_ms: f64,
    pub input_latency_count: usize,
    /// 품질 모니터 평활값, 표본이 없으면 0.
    pub rtt_ms: f64,
    pub loss_pct: f64,
    pub client: ClientPlaybackStats,
    pub host: HostResources,
    pub quality: VideoEncoderConfig,
}

#[derive(Debug, Default)]
struct State {
    session_active: bool,
    control_messages_handled: u64,
    video_frames_in_window: u64,
    video_bytes_in_window: u64,
    audio_bytes_in_window: u64,
    datagrams_sent: u64,
    input_latency: InputLatencyStats,
    client: ClientPlaybackStats,
}

/// 2초 창 하나를 닫으며 꺼낸 값.
#[derive(Debug, Clone, PartialEq)]
pub struct StatsWindow {
    pub session_active: bool,
    pub control_messages: u64,
    pub video_frames: u64,
    pub video_bytes: u64,
    pub audio_bytes: u64,
    pub datagrams_sent: u64,
    pub input_latency_avg_ms: f64,
    pub input_latency_p95_ms: f64,
    pub input_latency_count: usize,
    pub client: ClientPlaybackStats,
}

impl StatsWindow {
    /// Swift `Double(frames) / 2`.
    pub fn fps(&self) -> f64 {
        self.video_frames as f64 / STATS_INTERVAL_SECONDS
    }

    /// Swift `Int(Double(bytes) * 8 / 2)` — 0 쪽으로 자른다.
    pub fn video_bitrate_bps(&self) -> i64 {
        (self.video_bytes as f64 * 8.0 / STATS_INTERVAL_SECONDS) as i64
    }

    pub fn audio_bitrate_bps(&self) -> i64 {
        (self.audio_bytes as f64 * 8.0 / STATS_INTERVAL_SECONDS) as i64
    }
}

/// 통계 상태의 공유 핸들.
#[derive(Debug, Clone, Default)]
pub struct StatsHandle {
    state: Arc<Mutex<State>>,
}

impl StatsHandle {
    pub fn new() -> Self {
        Self::default()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn is_session_active(&self) -> bool {
        self.state().session_active
    }

    /// 새 연결 수락: 세션 켬 + 메시지 수·지연·클라이언트 통계 초기화. 창
    /// 계수기와 누적 송신 수는 그대로다(Swift `noteClientConnected`).
    pub fn connection_accepted(&self) {
        let mut state = self.state();
        state.session_active = true;
        state.control_messages_handled = 0;
        state.input_latency.reset();
        state.client = ClientPlaybackStats::default();
    }

    pub fn connection_ended(&self) {
        self.state().session_active = false;
    }

    pub fn control_message_handled(&self) {
        self.state().control_messages_handled += 1;
    }

    pub fn record_input_latency(&self, sample: &InputLatencySample) {
        self.state().input_latency.record(sample);
    }

    pub fn record_client_report(&self, report: &ControlMessage) {
        self.state().client.update(report);
    }

    /// 영상 프레임 하나를 보냄(W5 인코드 경로): payload + 40B 헤더.
    pub fn record_video_frame_sent(&self, payload_bytes: usize) {
        let mut state = self.state();
        state.datagrams_sent += 1;
        state.video_bytes_in_window += (payload_bytes + VIDEO_STREAM_FRAME_HEADER_SIZE) as u64;
        state.video_frames_in_window += 1;
    }

    /// 오디오 datagram 하나를 보냄(W5 오디오 경로): payload + 20B 헤더.
    pub fn record_audio_datagram_sent(&self, payload_bytes: usize) {
        let mut state = self.state();
        state.datagrams_sent += 1;
        state.audio_bytes_in_window += (payload_bytes + AUDIO_DATAGRAM_HEADER_SIZE) as u64;
    }

    pub fn datagrams_sent(&self) -> u64 {
        self.state().datagrams_sent
    }

    pub fn input_latency(&self) -> InputLatencyStats {
        self.state().input_latency.clone()
    }

    pub fn client_stats(&self) -> ClientPlaybackStats {
        self.state().client
    }

    /// 창을 닫는다: 값을 꺼내고 창 계수기를 0 으로. 세션이 없어도 0 으로 돌린다.
    pub fn take_window(&self) -> StatsWindow {
        let mut state = self.state();
        let window = StatsWindow {
            session_active: state.session_active,
            control_messages: state.control_messages_handled,
            video_frames: state.video_frames_in_window,
            video_bytes: state.video_bytes_in_window,
            audio_bytes: state.audio_bytes_in_window,
            datagrams_sent: state.datagrams_sent,
            input_latency_avg_ms: state.input_latency.average_ms(),
            input_latency_p95_ms: state.input_latency.p95_ms(),
            input_latency_count: state.input_latency.count(),
            client: state.client,
        };
        state.video_frames_in_window = 0;
        state.video_bytes_in_window = 0;
        state.audio_bytes_in_window = 0;
        window
    }
}
