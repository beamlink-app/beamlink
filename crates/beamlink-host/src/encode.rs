//! 인코드 실행 맥락 — Swift `CLIStreamingSession.encodeQueue`(직렬 큐) 규칙을 타입으로
//! 지킨다.
//!
//! 인코더([`VideoEncoder`])는 [`EncodeContext`] 안에만 있고, 그 필드는 이 crate 밖에서
//! 보이지 않는다. 그래서 인코딩·bitrate 적용·종료는 [`EncodeExecutor`] 에 넣은 작업
//! ([`EncodeJob`]) 안에서만 일어난다 — Swift 주석(`main.swift:2634-2644`)이 막으려던
//! "두 스레드가 인코더 상태를 함께 건드리는" 경합이 구조상 생기지 않는다.
//!
//! - [`EncodeThread`]: 실제 구동용. 작업을 받은 순서대로 한 스레드에서 실행한다.
//! - [`crate::testing::ManualEncodeExecutor`]: 시험용. 테스트가 직접 돌린다.

use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use beamlink_media::{EncodedAccessUnit, MediaError};

use crate::seams::{CapturedFrame, VideoEncoder};

struct InstalledEncoder {
    /// 이 인코더를 만든 캡처 세대.
    epoch: u64,
    encoder: Box<dyn VideoEncoder>,
}

/// 인코드 실행 맥락이 소유하는 상태. 내용은 이 crate 의 작업만 만진다.
#[derive(Default)]
pub struct EncodeContext {
    encoder: Option<InstalledEncoder>,
}

impl EncodeContext {
    pub fn new() -> Self {
        Self::default()
    }

    /// 새 캡처의 인코더를 단다. 남아 있던 인코더는 먼저 끝낸다.
    pub(crate) fn install(&mut self, epoch: u64, encoder: Box<dyn VideoEncoder>) {
        self.finish();
        self.encoder = Some(InstalledEncoder { epoch, encoder });
    }

    /// 인코더를 끝내고 뗀다(Swift `encoder.finish()`).
    pub(crate) fn finish(&mut self) {
        if let Some(mut installed) = self.encoder.take() {
            installed.encoder.finish();
        }
    }

    pub(crate) fn has_encoder_for(&self, epoch: u64) -> bool {
        self.encoder
            .as_ref()
            .is_some_and(|installed| installed.epoch == epoch)
    }

    pub(crate) fn encode(
        &mut self,
        epoch: u64,
        frame: &CapturedFrame,
        force_keyframe: bool,
    ) -> Option<Result<EncodedAccessUnit, MediaError>> {
        let installed = self
            .encoder
            .as_mut()
            .filter(|installed| installed.epoch == epoch)?;
        Some(installed.encoder.encode(frame, force_keyframe))
    }

    /// 지금 달린 인코더(세대 무관)의 bitrate. 인코더가 없으면 `None`.
    pub(crate) fn update_target_bitrate(
        &mut self,
        bitrate_bps: i64,
    ) -> Option<Result<(), MediaError>> {
        let installed = self.encoder.as_mut()?;
        Some(installed.encoder.update_target_bitrate(bitrate_bps))
    }
}

/// 인코드 실행 맥락에서 돌 작업.
pub type EncodeJob = Box<dyn FnOnce(&mut EncodeContext) + Send>;

/// 작업을 받은 순서대로 하나씩 실행하는 직렬 실행기.
pub trait EncodeExecutor: Send + Sync {
    /// 넣고 바로 돌아온다.
    fn submit(&self, job: EncodeJob);
    /// 앞서 넣은 작업이 다 끝난 뒤 `job` 을 실행하고, 끝날 때까지 기다린다. 작업 안에서
    /// 부르면 안 된다(자기 자신을 기다린다).
    fn run_sync(&self, job: EncodeJob);
}

/// `run_sync` 로 값을 돌려받는다. 실행기가 이미 멈췄으면 `None`.
pub(crate) fn run_sync_value<R: Send + 'static>(
    executor: &dyn EncodeExecutor,
    body: impl FnOnce(&mut EncodeContext) -> R + Send + 'static,
) -> Option<R> {
    let slot = Arc::new(Mutex::new(None));
    let writer = Arc::clone(&slot);
    executor.run_sync(Box::new(move |context| {
        let value = body(context);
        *writer.lock().unwrap_or_else(PoisonError::into_inner) = Some(value);
    }));
    slot.lock().unwrap_or_else(PoisonError::into_inner).take()
}

/// 전용 스레드 하나에서 작업을 실행한다. 마지막 핸들이 사라지면 스레드도 끝난다.
pub struct EncodeThread {
    sender: mpsc::Sender<EncodeJob>,
}

impl EncodeThread {
    pub fn spawn() -> std::io::Result<Arc<Self>> {
        let (sender, receiver) = mpsc::channel::<EncodeJob>();
        thread::Builder::new()
            .name("beamlink-encode".to_string())
            .spawn(move || {
                let mut context = EncodeContext::new();
                while let Ok(job) = receiver.recv() {
                    job(&mut context);
                }
                context.finish();
            })?;
        Ok(Arc::new(Self { sender }))
    }
}

impl EncodeExecutor for EncodeThread {
    fn submit(&self, job: EncodeJob) {
        let _ = self.sender.send(job);
    }

    fn run_sync(&self, job: EncodeJob) {
        let (done, wait) = mpsc::sync_channel::<()>(1);
        let wrapped: EncodeJob = Box::new(move |context| {
            job(context);
            let _ = done.send(());
        });
        if self.sender.send(wrapped).is_ok() {
            // 스레드가 작업 중 멈추면 `done` 이 떨어져 recv 가 오류로 돌아온다.
            let _ = wait.recv();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thread_runs_jobs_in_order_and_run_sync_waits() {
        let executor = EncodeThread::spawn().expect("spawn encode thread");
        let log = Arc::new(Mutex::new(Vec::new()));
        for index in 0..5 {
            let log = Arc::clone(&log);
            executor.submit(Box::new(move |_| log.lock().unwrap().push(index)));
        }
        let value = run_sync_value(executor.as_ref(), |context| context.has_encoder_for(1));
        assert_eq!(value, Some(false));
        assert_eq!(*log.lock().unwrap(), [0, 1, 2, 3, 4]);
    }
}
