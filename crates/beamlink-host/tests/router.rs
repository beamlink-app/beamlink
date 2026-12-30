//! W6 메시지 분배([`HostRouter`])와 HOST_WAKE 시험.
//!
//! caffeinate 는 실행하지 않는다 — [`HostWaker`] fake 만 쓴다. 클립보드·디스플레이·파일도
//! 메모리 fake·임시 폴더다.

mod common;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use beamlink_host::files::{
    FileJob, FileRules, FileService, FileTaskExecutor, FileVolumes, NoTerminalRoots,
};
use beamlink_host::testing::ScriptedRandom;
use beamlink_host::{
    CAFFEINATE_ARGS, CAFFEINATE_PATH, ClipboardBridge, ControlRouter, DisplayEnumerator,
    FileTransport, HostEvent, HostEventSink, HostRouter, HostTransport, HostWaker, ManualClock,
    Monitors, Pasteboard, Rect, RouterFollowUp, ScreenInfo, SelectedDisplayFrame,
    shared_event_sink,
};
use beamlink_protocol::{ControlMessage, ControlMessageType as T, FileChunk, Uuid};
use beamlink_quic::TransportError;
use common::TempDir;

#[derive(Default)]
struct Wire {
    sent: Mutex<Vec<ControlMessage>>,
    inbound_chunks: Mutex<VecDeque<FileChunk>>,
}

impl Wire {
    fn types(&self) -> Vec<T> {
        self.sent
            .lock()
            .unwrap()
            .iter()
            .map(|message| message.message_type)
            .collect()
    }
}

impl HostTransport for Wire {
    fn send_control(&self, message: &ControlMessage) -> Result<(), TransportError> {
        self.sent.lock().unwrap().push(message.clone());
        Ok(())
    }

    fn receive_control(&self) -> Result<Option<ControlMessage>, TransportError> {
        Ok(None)
    }

    fn is_control_stream_ready(&self) -> bool {
        true
    }

    fn disconnect_client(&self, _reason: &str) {}

    fn close_file_stream(&self) {}

    fn outstanding_datagram_count(&self) -> usize {
        0
    }
}

impl FileTransport for Wire {
    fn send_control(&self, message: &ControlMessage) -> Result<(), TransportError> {
        HostTransport::send_control(self, message)
    }

    fn open_file_stream(&self) -> Result<(), TransportError> {
        Ok(())
    }

    fn is_file_stream_ready(&self) -> bool {
        true
    }

    fn send_channel_tag(&self, _tag: u8) -> Result<(), TransportError> {
        Ok(())
    }

    fn send_file_chunk(&self, _chunk: &FileChunk) -> Result<(), TransportError> {
        Ok(())
    }

    fn wait_for_file_sends_drained(
        &self,
        _timeout: Duration,
        _is_cancelled: &dyn Fn() -> bool,
    ) -> bool {
        true
    }

    fn close_file_stream(&self) {}

    fn receive_file_chunk(&self) -> Option<FileChunk> {
        self.inbound_chunks.lock().unwrap().pop_front()
    }
}

struct OneDisplay;

impl DisplayEnumerator for OneDisplay {
    fn active_display_ids(&self) -> Vec<u32> {
        vec![1]
    }

    fn display_bounds(&self, _display_id: u32) -> Rect {
        Rect::new(0.0, 0.0, 1920.0, 1080.0)
    }

    fn main_display_id(&self) -> u32 {
        1
    }

    fn screen(&self, _display_id: u32) -> Option<ScreenInfo> {
        None
    }
}

#[derive(Default)]
struct Board(Option<String>);

impl Pasteboard for Board {
    fn change_count(&mut self) -> i64 {
        0
    }

    fn string(&mut self) -> Option<String> {
        self.0.clone()
    }

    fn write_string(&mut self, text: &str) {
        self.0 = Some(text.to_string());
    }
}

struct NoVolumes;

impl FileVolumes for NoVolumes {
    fn available_capacity(&self, _path: &str) -> Option<i64> {
        None
    }

    fn trash_item(&self, _path: &str) -> Result<(), String> {
        Err("no trash in this test".into())
    }
}

#[derive(Default)]
struct Queue(Mutex<VecDeque<FileJob>>);

impl FileTaskExecutor for Queue {
    fn submit(&self, job: FileJob) {
        self.0.lock().unwrap().push_back(job);
    }
}

struct FakeWaker {
    calls: Arc<Mutex<usize>>,
    fails: bool,
}

impl HostWaker for FakeWaker {
    fn wake(&mut self) -> Result<(), String> {
        *self.calls.lock().unwrap() += 1;
        if self.fails {
            Err("The file “caffeinate” doesn’t exist.".into())
        } else {
            Ok(())
        }
    }
}

/// 로그 이벤트 하나(이름, verbose 여부, 필드).
type LogEntry = (String, bool, Vec<(String, String)>);

#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<LogEntry>>>);

impl HostEventSink for Logs {
    fn emit(&mut self, event: HostEvent) {
        if let HostEvent::Log {
            event,
            verbose,
            fields,
        } = event
        {
            self.0.lock().unwrap().push((
                event.to_string(),
                verbose,
                fields
                    .into_iter()
                    .map(|(key, value)| (key.to_string(), value))
                    .collect(),
            ));
        }
    }
}

struct Rig {
    _dir: TempDir,
    wire: Arc<Wire>,
    logs: Logs,
    wakes: Arc<Mutex<usize>>,
    router: HostRouter,
}

impl Rig {
    fn new(waker_fails: bool) -> Self {
        let dir = TempDir::new("router");
        let wire = Arc::new(Wire::default());
        let logs = Logs::default();
        let events = shared_event_sink(Box::new(logs.clone()));
        let clipboard = ClipboardBridge::new(
            Box::new(Board(Some("mac text".into()))),
            wire.clone(),
            events.clone(),
            Arc::new(ManualClock::new(0)),
            Box::new(ScriptedRandom::new([1; 16])),
        );
        let monitors = Monitors::new(
            Arc::new(OneDisplay),
            Arc::new(Vec::new),
            wire.clone(),
            events.clone(),
            SelectedDisplayFrame::new(),
        );
        let files = FileService::new(
            FileRules::with_home(dir.path().to_str().unwrap()),
            Arc::new(NoVolumes),
            wire.clone(),
            events.clone(),
            Box::new(ScriptedRandom::new([2; 16])),
            Arc::new(Queue::default()),
            Arc::new(Queue::default()),
            Arc::new(NoTerminalRoots),
        );
        let wakes = Arc::new(Mutex::new(0));
        let router = HostRouter::new(
            clipboard,
            monitors,
            files,
            Box::new(FakeWaker {
                calls: Arc::clone(&wakes),
                fails: waker_fails,
            }),
            events,
        );
        Self {
            _dir: dir,
            wire,
            logs,
            wakes,
            router,
        }
    }
}

#[test]
fn d1_041_caffeinate_command_is_the_swift_one() {
    assert_eq!(CAFFEINATE_PATH, "/usr/bin/caffeinate");
    assert_eq!(CAFFEINATE_ARGS, ["-u", "-t", "5"]);
}

#[test]
fn d1_041_host_wake_logs_verbose_success_and_nothing_is_sent() {
    let mut rig = Rig::new(false);
    rig.router.route(ControlMessage::new(T::HostWake));
    assert_eq!(*rig.wakes.lock().unwrap(), 1);
    assert_eq!(
        rig.logs.0.lock().unwrap().clone(),
        [(
            "beamlink_real_msquic_host_wake_succeeded".to_string(),
            true,
            Vec::new()
        )]
    );
    assert!(rig.wire.types().is_empty());
}

#[test]
fn d1_041_host_wake_failure_is_only_logged() {
    let mut rig = Rig::new(true);
    rig.router.route(ControlMessage::new(T::HostWake));
    let logs = rig.logs.0.lock().unwrap().clone();
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0].0, "beamlink_real_msquic_host_wake_failed");
    assert!(!logs[0].1);
    assert_eq!(
        logs[0].2,
        [(
            "message".to_string(),
            "The file “caffeinate” doesn’t exist.".to_string()
        )]
    );
    assert!(rig.wire.types().is_empty());
}

#[test]
fn w6_router_dispatches_and_reports_monitor_follow_ups() {
    let mut rig = Rig::new(false);
    rig.router.route(ControlMessage {
        request_id: Some(Uuid::from_u128(1)),
        ..ControlMessage::new(T::ClipboardGet)
    });
    assert_eq!(rig.wire.types(), [T::ClipboardValue]);

    rig.router.route(ControlMessage {
        monitor_id: Some("1".into()),
        ..ControlMessage::new(T::MonitorSelect)
    });
    assert_eq!(
        rig.router.take_follow_up(),
        Some(RouterFollowUp::MonitorSelected {
            monitor_id: "1".into()
        })
    );
    assert_eq!(rig.router.take_follow_up(), None);

    rig.router.route(ControlMessage {
        monitor_id: Some("5".into()),
        ..ControlMessage::new(T::MonitorSelect)
    });
    assert_eq!(rig.router.take_follow_up(), None, "refused selection");
    assert_eq!(
        rig.wire.types(),
        [T::ClipboardValue, T::MonitorError],
        "no follow-up, only the error"
    );

    rig.router.route(ControlMessage {
        request_id: Some(Uuid::from_u128(2)),
        directory_path: Some("/".into()),
        ..ControlMessage::new(T::FileListRequest)
    });
    assert_eq!(rig.wire.types().last(), Some(&T::FileListError));

    // 업로드 청크는 라우터 poll 이 파일 처리기로 넘긴다(모르는 전송은 버린다).
    rig.wire
        .inbound_chunks
        .lock()
        .unwrap()
        .push_back(FileChunk {
            transfer_id: Uuid::from_u128(9),
            offset: 0,
            total_length: 1,
            flags: beamlink_protocol::FileChunkFlags::END_OF_FILE,
            payload: vec![1],
        });
    rig.router.poll();
    assert!(rig.wire.inbound_chunks.lock().unwrap().is_empty());
}
