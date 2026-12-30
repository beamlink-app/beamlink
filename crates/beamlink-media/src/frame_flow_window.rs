//! FRAME_ACK 동시 전송 창 — Swift `Sources/BeamLinkMedia/FrameFlowWindow.swift`.
//!
//! FRAME_ACK 를 지원하는 폰에만 쓴다. 확인받지 못한 프레임을 창 크기까지만 보낸다.
//! 창 = ⌈최소 RTT × fps⌉ + 2 를 2~8 로 자른 값, RTT 표본이 없으면 3. 최소 RTT 는
//! 송신→ACK 시간의 최근 10초 최솟값(단조 deque)이다. ACK 가 아무리 늦어도 시간 초과로
//! 창을 비우지 않는다 — 영상은 신뢰성 있는 QUIC 스트림이라 보낸 프레임은 반드시
//! 도착하고, Swift 원본 주석에 따르면 1초 해제를 둔 판은 500 Kbit/s 시험에서 지연이
//! 계속 늘었다. 그래서 폰은 받은 프레임을 하나도 빠짐없이 ACK 해야 한다.

use std::collections::VecDeque;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq)]
struct SentFrame {
    frame_id: u64,
    sent_at: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct RttSample {
    at: Duration,
    /// 초.
    rtt: f64,
}

/// 폰의 누적 FRAME_ACK 로 움직이는 동시 전송 창. 시간은 주입한다.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FrameFlowWindow {
    outstanding: VecDeque<SentFrame>,
    /// 슬라이딩 최솟값 deque: 앞에서 뒤로 RTT 가 커진다.
    rtt_samples: VecDeque<RttSample>,
    last_sent_frame_id: u64,
    /// 모든 ACK 표본의 EWMA(7/8 old + 1/8 new), 초.
    smoothed_rtt: Option<f64>,
}

impl FrameFlowWindow {
    pub const MINIMUM_WINDOW: i64 = 2;
    pub const MAXIMUM_WINDOW: i64 = 8;
    /// 첫 RTT 표본 전의 창.
    pub const INITIAL_WINDOW: i64 = 3;
    /// 최소 RTT 를 고르는 기간.
    pub const MIN_RTT_PERIOD: Duration = Duration::from_secs(10);

    pub fn new() -> Self {
        Self::default()
    }

    pub fn frames_in_flight(&self) -> i64 {
        self.outstanding.len() as i64
    }

    pub fn last_sent_frame_id(&self) -> u64 {
        self.last_sent_frame_id
    }

    /// 초.
    pub fn smoothed_rtt(&self) -> Option<f64> {
        self.smoothed_rtt
    }

    /// `now` 기준 최근 10초 안 표본 중 최솟값(초).
    pub fn min_rtt(&self, now: Duration) -> Option<f64> {
        self.rtt_samples
            .iter()
            .find(|sample| now.saturating_sub(sample.at) <= Self::MIN_RTT_PERIOD)
            .map(|sample| sample.rtt)
    }

    /// ⌈최소 RTT × fps⌉ + 2 를 2~8 로, 표본이 없으면 3. fps 는 1 미만이면 1.
    pub fn window(&self, fps: i64, now: Duration) -> i64 {
        let Some(rtt) = self.min_rtt(now) else {
            return Self::INITIAL_WINDOW;
        };
        let frames = (rtt * fps.max(1) as f64).ceil() as i64 + 2;
        frames.clamp(Self::MINIMUM_WINDOW, Self::MAXIMUM_WINDOW)
    }

    pub fn can_send(&self, fps: i64, now: Duration) -> bool {
        self.frames_in_flight() < self.window(fps, now)
    }

    pub fn sent(&mut self, frame_id: u64, at: Duration) {
        self.outstanding.push_back(SentFrame {
            frame_id,
            sent_at: at,
        });
        self.last_sent_frame_id = self.last_sent_frame_id.max(frame_id);
    }

    /// 누적: `frame_id` 이하는 전부 폰 수신 경로를 떠났다. 마지막
    /// [`FrameFlowWindow::reset_frames`] 뒤 보낸 어떤 프레임보다 새로운 ACK(캡처 재시작
    /// 전의 늦은 ACK)는 무시한다. 가장 최근에 지운 프레임의 송신 시각으로 RTT 를 잰다.
    pub fn acked(&mut self, frame_id: u64, at: Duration) {
        if frame_id > self.last_sent_frame_id {
            return;
        }
        let mut newest = None;
        while let Some(first) = self.outstanding.front().copied() {
            if first.frame_id > frame_id {
                break;
            }
            newest = Some(first);
            self.outstanding.pop_front();
        }
        let Some(newest) = newest else {
            return;
        };
        self.record(at.saturating_sub(newest.sent_at).as_secs_f64(), at);
    }

    /// 새 캡처는 프레임 번호를 1 부터 다시 센다. RTT 표본은 캡처가 아니라 연결 소속이라
    /// 그대로 둔다.
    pub fn reset_frames(&mut self) {
        self.outstanding.clear();
        self.last_sent_frame_id = 0;
    }

    fn record(&mut self, rtt: f64, at: Duration) {
        self.smoothed_rtt = Some(match self.smoothed_rtt {
            Some(previous) => previous * 0.875 + rtt * 0.125,
            None => rtt,
        });
        while self.rtt_samples.back().is_some_and(|last| last.rtt >= rtt) {
            self.rtt_samples.pop_back();
        }
        self.rtt_samples.push_back(RttSample { at, rtt });
        while self
            .rtt_samples
            .front()
            .is_some_and(|first| at.saturating_sub(first.at) > Self::MIN_RTT_PERIOD)
        {
            self.rtt_samples.pop_front();
        }
    }
}
