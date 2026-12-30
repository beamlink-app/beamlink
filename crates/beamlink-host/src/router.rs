//! 세션 코어가 직접 처리하지 않는 메시지(W6)의 분배 — Swift `CLIStreamingSession.handle`
//! (`main.swift:775-819`) 중 클립보드·모니터 선택·파일·HOST_WAKE 갈래.
//!
//! - CLIPBOARD_GET/SET → [`ClipboardBridge`]
//! - MONITOR_SELECT → [`Monitors`]. 받아들였으면 [`RouterFollowUp::MonitorSelected`]
//!   를 남긴다. MONITOR_SELECTED·VIDEO_CONFIG·LIST·캡처 재시작은 세션 상태가 필요해 세션이
//!   한다.
//! - FILE_* → [`FileService`]
//! - HOST_WAKE → [`HostWaker`]. 실패는 로그만 남긴다.

use std::process::Command;

use beamlink_protocol::{ControlMessage, ControlMessageType as T, FileChunk};

use crate::clipboard::ClipboardBridge;
use crate::events::HostEvent;
use crate::files::FileService;
use crate::monitors::Monitors;
use crate::seams::{ControlRouter, RouterFollowUp, SharedEventSink, emit_shared};

/// HOST_WAKE 가 실행하는 프로그램과 인자(사용자 활동 선언 5초).
pub const CAFFEINATE_PATH: &str = "/usr/bin/caffeinate";
pub const CAFFEINATE_ARGS: [&str; 3] = ["-u", "-t", "5"];

/// HOST_WAKE 의 화면 깨우기(실제 시스템을 건드린다 — 테스트는 fake).
pub trait HostWaker: Send {
    /// 실행을 시작만 하고 기다리지 않는다(Swift `Process.run`). 시작하지 못하면 오류 문구.
    fn wake(&mut self) -> Result<(), String>;
}

/// [`HostWaker`] 의 기본 구현: `/usr/bin/caffeinate -u -t 5`.
#[derive(Debug, Default, Clone, Copy)]
pub struct CaffeinateWaker;

impl HostWaker for CaffeinateWaker {
    fn wake(&mut self) -> Result<(), String> {
        let mut child = Command::new(CAFFEINATE_PATH)
            .args(CAFFEINATE_ARGS)
            .spawn()
            .map_err(|error| error.to_string())?;
        // 끝나면 거둔다(좀비가 남지 않게). 폴 루프는 기다리지 않는다.
        let _ = std::thread::Builder::new()
            .name("beamlink.host.wake-reaper".into())
            .spawn(move || {
                let _ = child.wait();
            });
        Ok(())
    }
}

/// [`ControlRouter`] 기본 구현.
pub struct HostRouter {
    clipboard: ClipboardBridge,
    monitors: Monitors,
    files: FileService,
    waker: Box<dyn HostWaker>,
    events: SharedEventSink,
    follow_ups: Vec<RouterFollowUp>,
}

impl HostRouter {
    pub fn new(
        clipboard: ClipboardBridge,
        monitors: Monitors,
        files: FileService,
        waker: Box<dyn HostWaker>,
        events: SharedEventSink,
    ) -> Self {
        Self {
            clipboard,
            monitors,
            files,
            waker,
            events,
            follow_ups: Vec::new(),
        }
    }

    pub fn files(&self) -> &FileService {
        &self.files
    }

    pub fn files_mut(&mut self) -> &mut FileService {
        &mut self.files
    }

    /// 업로드 청크 하나(폴 루프 밖에서 직접 넣을 때).
    pub fn handle_upload_chunk(&mut self, chunk: &FileChunk) {
        self.files.handle_upload_chunk(chunk);
    }

    fn host_wake(&mut self) {
        match self.waker.wake() {
            Ok(()) => emit_shared(
                &self.events,
                HostEvent::verbose_log("beamlink_real_msquic_host_wake_succeeded", Vec::new()),
            ),
            Err(message) => emit_shared(
                &self.events,
                HostEvent::log(
                    "beamlink_real_msquic_host_wake_failed",
                    vec![("message", message)],
                ),
            ),
        }
    }
}

impl ControlRouter for HostRouter {
    fn route(&mut self, message: ControlMessage) {
        match message.message_type {
            T::ClipboardSet => self.clipboard.handle_set(&message),
            T::ClipboardGet => self.clipboard.handle_get(&message),
            T::MonitorSelect => {
                if let Some(monitor_id) = self.monitors.select(&message) {
                    self.follow_ups
                        .push(RouterFollowUp::MonitorSelected { monitor_id });
                }
            }
            T::HostWake => self.host_wake(),
            kind if FileService::handles(kind) => self.files.handle(&message),
            _ => {}
        }
    }

    fn cancel_downloads(&mut self) {
        self.files.cancel_downloads();
    }

    fn discard_uploads(&mut self) {
        self.files.discard_uploads();
    }

    fn poll(&mut self) {
        self.files.poll_upload_chunks();
    }

    fn take_follow_up(&mut self) -> Option<RouterFollowUp> {
        if self.follow_ups.is_empty() {
            None
        } else {
            Some(self.follow_ups.remove(0))
        }
    }
}
