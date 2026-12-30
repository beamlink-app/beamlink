//! 진행 중인 Host→폰 다운로드의 취소 상태 — Swift `FileDownloadCancellationRegistry`
//! (`main.swift:14-77`). 폰이 취소하면 파일 읽기 자체가 멈추게 한다(QUIC 을 건넌 뒤
//! 버리기만 하지 않는다).

use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard, PoisonError};

use beamlink_protocol::Uuid;

/// [`DownloadCancellations::cancel`] 의 결과.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadCancelState {
    /// 등록된 전송이 아니다.
    Missing,
    /// 대기 중(아직 파일 스트림을 쓰지 않는다).
    Queued,
    /// 지금 공유 파일 스트림을 쓰는 전송이다 — 스트림 abort 대상.
    Streaming,
}

#[derive(Debug, Default)]
struct State {
    active: HashSet<Uuid>,
    cancelled: HashSet<Uuid>,
    /// 파일 전송 큐는 직렬이지만 터미널 루트 해석이 그 송신과 겹칠 수 있다. 공유 파일
    /// 스트림을 abort 해도 되는 것은 지금 보내는 전송뿐이다.
    streaming: Option<Uuid>,
}

/// 스레드 사이에서 공유하는 취소 레지스트리.
#[derive(Debug, Default)]
pub struct DownloadCancellations {
    state: Mutex<State>,
}

impl DownloadCancellations {
    pub fn new() -> Self {
        Self::default()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn begin(&self, transfer_id: Uuid) {
        let mut state = self.state();
        state.active.insert(transfer_id);
        state.cancelled.remove(&transfer_id);
    }

    /// 취소로 표시하고, 그 전송이 지금 공유 스트림을 쓰는지 돌려준다.
    pub fn cancel(&self, transfer_id: Uuid) -> DownloadCancelState {
        let mut state = self.state();
        if !state.active.contains(&transfer_id) {
            return DownloadCancelState::Missing;
        }
        state.cancelled.insert(transfer_id);
        if state.streaming == Some(transfer_id) {
            DownloadCancelState::Streaming
        } else {
            DownloadCancelState::Queued
        }
    }

    /// 직렬 송신자를 차지한다. 대기 중에 취소된 전송은 나중에도 스트림을 열지 못한다.
    pub fn begin_streaming(&self, transfer_id: Uuid) -> bool {
        let mut state = self.state();
        if !state.active.contains(&transfer_id) || state.cancelled.contains(&transfer_id) {
            return false;
        }
        state.streaming = Some(transfer_id);
        true
    }

    pub fn is_cancelled(&self, transfer_id: Uuid) -> bool {
        self.state().cancelled.contains(&transfer_id)
    }

    pub fn finish(&self, transfer_id: Uuid) {
        let mut state = self.state();
        state.active.remove(&transfer_id);
        state.cancelled.remove(&transfer_id);
        if state.streaming == Some(transfer_id) {
            state.streaming = None;
        }
    }

    /// 연결 끊김: 진행 중인 전송 전부를 취소로.
    pub fn cancel_all(&self) {
        let mut state = self.state();
        let active: Vec<Uuid> = state.active.iter().copied().collect();
        state.cancelled.extend(active);
    }
}
