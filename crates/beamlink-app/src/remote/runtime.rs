//! 원격 머신의 런타임을 워크스페이스 세션 공급([`crate::workspace::sessions::SessionFeed`])에 잇는다(원격 머신 3·5단계).
//!
//! - [`RawStreamAdapter`]: 원격 연결에서 온 것을 로컬 gui.sock 클라이언트와 같은 [`Listener`] 사건으로 바꾼다 —
//!   0x03 레코드 kind Raw 는 [`decode_raw`] 로 풀어 `stream`, TERMINAL_EVENT 는 `event`, 연결 끝(또는 상대 gui.sock 끊김
//!   `workspace.disconnected`)은 `disconnected`. 연결이 끝난 사유는 [`RemoteRuntime`] 에 남긴다.
//! - [`RemoteRuntime`]: [`RuntimeLink`] 구현. 연결·페어링·재연결은 머신 연결 관리자(`workspace::machine_hub`)가 하고
//!   붙은 링크를 [`RemoteRuntime::adopt`] 로 넘긴다. 여기서는 그 링크로 요청을 보내기만 한다.

use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use beamlink_protocol::{Json, TerminalFrameKind, TerminalStreamFrame};

use super::link::{LinkError, LinkListener, MachineLink};
use crate::gui_client::{
    ClientError, Completion, Listener, RuntimeLink, StreamEvent, decode_raw, fail_later,
};

/// 상대 Host 가 자기 gui.sock 이 끊겼다고 알리는 이벤트(다시 `host.workspace.enable` 해야 한다).
pub const WORKSPACE_DISCONNECTED: &str = "workspace.disconnected";

/// 상대 Host 가 보낸 화면이 비었다는 이벤트(프레임 모드) — 공급이 `terminal.resync` 로 새 화면을 받는다.
pub const FRAME_OVERFLOW: &str = "frame.overflow";

/// 원격 연결 사건 → 로컬 런타임 클라이언트 사건.
pub struct RawStreamAdapter {
    listener: Arc<dyn Listener>,
    /// 연결이 끝난 사유를 남길 곳(관리자가 재연결 여부를 정한다).
    runtime: Weak<RemoteRuntime>,
    /// 프레임 모드: 터미널별 마지막으로 적용한 seq(빠지면 재동기). snapshot 을 받기 전 delta 는 버린다.
    frame_seqs: Mutex<std::collections::HashMap<String, u64>>,
}

impl RawStreamAdapter {
    pub fn new(listener: Arc<dyn Listener>, runtime: &Arc<RemoteRuntime>) -> Self {
        Self {
            listener,
            runtime: Arc::downgrade(runtime),
            frame_seqs: Mutex::new(std::collections::HashMap::new()),
        }
    }

    /*
     * 화면 프레임 모드 받기
     *
     * 변경 전 정책 - 렌더된 조각(snapshot·delta)은 버렸다(원시 레코드만 받았다).
     * 변경 후 정책 - snapshot 은 `Sync`(새 에뮬레이터에 화면 전체 다시 그리기), 이어지는 delta 는 `Output` 으로
     *   같은 미러에 넣는다 — 프레임은 그 자체로 VT 다시 그리기다. seq 가 건너뛰었거나 snapshot 전에 delta 가 오면
     *   그 delta 는 버리고 `frame.overflow` 를 올려 공급이 새 화면을 받게 한다(같은 터미널은 한 번만).
     * 변경 이유 - 원격 Mac 이 폰처럼 최신 화면만 받아 밀리지 않게.
     * 영향 범위 - `frames` 를 알린 원격 연결(그 연결만 렌더된 조각을 받는다). 원시 경로는 그대로.
     */
    fn apply_rendered(&self, frame: TerminalStreamFrame) {
        let id = frame.terminal_id().to_string();
        let event = {
            let mut seqs = self.frame_seqs.lock().unwrap_or_else(|e| e.into_inner());
            if frame.kind == TerminalFrameKind::Snapshot {
                seqs.insert(id.clone(), frame.seq);
                StreamEvent::Sync {
                    cols: frame.cols,
                    rows: frame.rows,
                    vt: frame.payload,
                }
            } else {
                match seqs.get(&id).copied() {
                    Some(last) if frame.seq == last + 1 => {
                        seqs.insert(id.clone(), frame.seq);
                        StreamEvent::Output(frame.payload)
                    }
                    // 이미 적용한 것(중복) — 버린다.
                    Some(last) if frame.seq <= last => return,
                    gap => {
                        // 빠졌다: 다음 snapshot 까지 버리고 한 번 알린다(이미 기다리는 중이면 조용히).
                        seqs.remove(&id);
                        drop(seqs);
                        if gap.is_some() {
                            self.listener.event(&overflow_event(&id));
                        }
                        return;
                    }
                }
            }
        };
        self.listener.stream(&id, event);
    }
}

fn overflow_event(terminal_id: &str) -> Json {
    Json::Object(vec![
        ("type".into(), Json::String(FRAME_OVERFLOW.into())),
        ("terminalId".into(), Json::String(terminal_id.into())),
        ("hint".into(), Json::String("resync".into())),
    ])
}

impl LinkListener for RawStreamAdapter {
    fn terminal_frame(&self, frame: TerminalStreamFrame) {
        if frame.kind != TerminalFrameKind::Raw {
            // 렌더된 조각: 프레임 모드 연결만 attach 해서 받는다.
            self.apply_rendered(frame);
            return;
        }
        if let Some((id, event)) = decode_raw(&frame.payload) {
            self.listener.stream(&id, event);
        }
    }

    fn event(&self, event: &Json) {
        if event.get("type").and_then(Json::as_str) == Some(WORKSPACE_DISCONNECTED) {
            self.listener.disconnected();
        } else {
            self.listener.event(event);
        }
    }

    fn closed(&self, error: Option<LinkError>) {
        // 사유를 먼저 남겨야 끊김을 받은 관리자가 읽을 수 있다.
        if let Some(runtime) = self.runtime.upgrade() {
            runtime.note_closed(error);
        }
        self.listener.disconnected();
    }
}

struct Slot {
    link: Option<Arc<MachineLink>>,
    /// 마지막 연결이 끝난 사유(관리자가 한 번 읽는다).
    closed_by: Option<LinkError>,
    closed: bool,
}

/*
 * 원격 런타임 연결 표면 (원격 머신 3단계 D → 5단계)
 *
 * 변경 전 정책 - `connect` 가 저장된 토큰으로 직접 원격 Mac 에 붙었고, 끊기면 세션 공급의 3초 재연결이 다시 붙었다.
 *   사용자가 무언가 해야 끝나는 실패는 여기서 기억했다.
 * 변경 후 정책 - 연결·페어링·재연결(지수 대기·사용자 조치 필요 판정)은 머신 연결 관리자가 한다. 여기서는 관리자가
 *   넘긴 링크([`Self::adopt`])로 요청을 보내고, `connect` 는 그 링크가 열려 있을 때 워크스페이스 모드만 다시 켠다
 *   (상대의 gui.sock 이 끊긴 뒤). 링크가 없거나 닫혔으면 `Disconnected`. 상대가 원격 워크스페이스를 모르면(옛 Host)
 *   `WORKSPACE_UNSUPPORTED`.
 * 변경 이유 - 머신마다 연결 시도 스레드를 하나로 묶고(자원), 페어링 대기·재연결 대기를 사이드바 상태로 보이기 위해.
 * 영향 범위 - 원격 머신 세션 공급만. 로컬 gui.sock 경로는 그대로.
 */
pub struct RemoteRuntime {
    slot: Mutex<Slot>,
}

impl Default for RemoteRuntime {
    fn default() -> Self {
        Self {
            slot: Mutex::new(Slot {
                link: None,
                closed_by: None,
                closed: false,
            }),
        }
    }
}

impl RemoteRuntime {
    fn slot(&self) -> MutexGuard<'_, Slot> {
        self.slot.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn current(&self) -> Option<Arc<MachineLink>> {
        self.slot().link.clone()
    }

    /// 관리자가 붙인 링크를 쓴다(앞 링크는 닫는다). 이미 닫힌 런타임이면 링크를 닫고 false.
    pub fn adopt(&self, link: MachineLink) -> bool {
        let link = Arc::new(link);
        let previous = {
            let mut slot = self.slot();
            if slot.closed {
                drop(slot);
                link.close();
                return false;
            }
            slot.closed_by = None;
            slot.link.replace(link)
        };
        if let Some(previous) = previous {
            previous.close();
        }
        true
    }

    /// 지금 링크가 화면 프레임 모드인가(설정 + 상대 지원, [`MachineLink::wants_frames`]).
    pub fn uses_frames(&self) -> bool {
        self.current().is_some_and(|link| link.wants_frames())
    }

    /// 지금 링크가 열려 있나(상대 gui.sock 만 끊긴 경우 = 모드만 다시 켜면 된다).
    pub fn is_link_open(&self) -> bool {
        self.current().is_some_and(|link| link.is_open())
    }

    /// 링크를 끊는다(런타임은 계속 쓸 수 있다 — 다음 `adopt` 로 다시).
    pub fn drop_link(&self) {
        if let Some(link) = self.slot().link.take() {
            link.close();
        }
    }

    fn note_closed(&self, error: Option<LinkError>) {
        self.slot().closed_by = error;
    }

    /// 마지막 연결이 끝난 사유(읽으면 지운다).
    pub fn take_closed_by(&self) -> Option<LinkError> {
        self.slot().closed_by.take()
    }

    /// 앱 소유 기능 호출(`sidebar.get`·`sidebar.update`·`ext.dispatch`). 끊겨 있으면 바로 `Disconnected`.
    pub fn app_call(&self, method: &str, params: Json, completion: Completion) {
        match self.current() {
            Some(link) => link.app_call(method, params, completion),
            None => fail_later(completion, ClientError::Disconnected),
        }
    }

    /// 상대 Mac 에 파일 올리기([`MachineLink::upload_file`]) — 막는다. 끊겨 있으면 `disconnected`.
    pub fn upload_file(
        &self,
        directory: &str,
        name: &str,
        bytes: &[u8],
    ) -> Result<String, super::link::UploadError> {
        match self.current().filter(|link| link.is_open()) {
            Some(link) => link.upload_file(directory, name, bytes),
            None => Err(("disconnected".into(), "the connection closed".into())),
        }
    }
}

impl RuntimeLink for Arc<RemoteRuntime> {
    /// 막는 호출이다(관리자의 연결 시도 스레드에서만).
    fn connect(&self) -> Result<(), ClientError> {
        let link = {
            let slot = self.slot();
            if slot.closed {
                return Err(ClientError::Disconnected);
            }
            slot.link.clone()
        };
        let Some(link) = link.filter(|link| link.is_open()) else {
            return Err(ClientError::Disconnected);
        };
        if !link.supports("workspace") {
            return Err(ClientError::Runtime {
                code: "WORKSPACE_UNSUPPORTED".into(),
                message: "the other Mac runs a BeamLink without remote workspaces".into(),
            });
        }
        // 상대의 gui.sock 이 끊긴 뒤(`workspace.disconnected`)면 같은 연결에서 모드만 다시 켠다(이미 켜졌으면 그대로).
        link.enable_workspace()
    }

    fn send_with_timeout(
        &self,
        kind: &str,
        fields: Vec<(String, Json)>,
        timeout: Duration,
        completion: Completion,
    ) {
        match self.current() {
            Some(link) => link.send_with_timeout(kind, fields, timeout, completion),
            None => fail_later(completion, ClientError::Disconnected),
        }
    }

    fn close(&self) {
        let link = {
            let mut slot = self.slot();
            slot.closed = true;
            slot.link.take()
        };
        if let Some(link) = link {
            link.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui_client::StreamEvent;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Record(Mutex<Vec<String>>);

    impl Listener for Record {
        fn stream(&self, terminal_id: &str, event: StreamEvent) {
            self.0
                .lock()
                .unwrap()
                .push(format!("stream {terminal_id} {event:?}"));
        }
        fn event(&self, event: &Json) {
            self.0
                .lock()
                .unwrap()
                .push(format!("event {}", event.to_compact_string()));
        }
        fn disconnected(&self) {
            self.0.lock().unwrap().push("disconnected".into());
        }
    }

    /// 원시 레코드는 로컬 gui.sock 과 같은 StreamEvent 로, 렌더된 조각은 버린다. gui 끊김·연결 끝은 끊김으로,
    /// 연결 끝 사유는 런타임에 한 번 남는다.
    #[test]
    fn adapter_restores_local_stream_events() {
        let record = Arc::new(Record::default());
        let runtime = Arc::new(RemoteRuntime::default());
        let adapter = RawStreamAdapter::new(record.clone(), &runtime);
        let payload = vec![1, 3, 0, b'w', b'_', b'1', 80, 0, 24, 0, b'x', b'y'];
        adapter.terminal_frame(
            TerminalStreamFrame::new("w_1", TerminalFrameKind::Raw, 1, 0, 0, payload.clone())
                .unwrap(),
        );
        adapter.terminal_frame(
            TerminalStreamFrame::new("w_1", TerminalFrameKind::Delta, 2, 80, 24, b"ansi".to_vec())
                .unwrap(),
        );
        adapter.event(
            &beamlink_protocol::parse_json(br#"{"type":"agent.status","terminalId":"w_1"}"#)
                .unwrap(),
        );
        adapter.event(
            &beamlink_protocol::parse_json(br#"{"type":"workspace.disconnected"}"#).unwrap(),
        );
        adapter.closed(Some(LinkError::Blocked));
        let expected_stream = format!("stream w_1 {:?}", decode_raw(&payload).unwrap().1);
        assert_eq!(
            *record.0.lock().unwrap(),
            vec![
                expected_stream,
                r#"event {"type":"agent.status","terminalId":"w_1"}"#.to_string(),
                "disconnected".to_string(),
                "disconnected".to_string(),
            ]
        );
        assert_eq!(runtime.take_closed_by(), Some(LinkError::Blocked));
        assert_eq!(runtime.take_closed_by(), None);
    }

    /// 원격 머신에서 프로그램이 보낸 복사(OSC 52, xita 가 고른 글을 보내는 모양)가 원시 레코드 → 어댑터 →
    /// 이 Mac 미러까지 와서 클립보드 쓰기로 잡힌다. 레코드 둘로 쪼개져 와도 같다.
    #[test]
    fn remote_osc52_reaches_this_macs_clipboard_writes() {
        use crate::workspace::terminal::TerminalStream;

        /// 어댑터가 넘긴 사건을 미러에 그대로 넣는다(원격 공급의 `stream_event` 와 같은 일).
        struct Apply(Arc<TerminalStream>);
        impl Listener for Apply {
            fn stream(&self, _: &str, event: StreamEvent) {
                self.0.apply(&event);
            }
            fn event(&self, _: &Json) {}
            fn disconnected(&self) {}
        }
        fn raw(kind: u8, cols: u16, rows: u16, body: &[u8]) -> TerminalStreamFrame {
            let id = b"w_1";
            let mut payload = vec![kind, id.len() as u8, 0];
            payload.extend_from_slice(id);
            payload.extend_from_slice(&cols.to_le_bytes());
            payload.extend_from_slice(&rows.to_le_bytes());
            payload.extend_from_slice(body);
            TerminalStreamFrame::new("w_1", TerminalFrameKind::Raw, 1, 0, 0, payload).unwrap()
        }

        let stream = TerminalStream::new().expect("mirror");
        let runtime = Arc::new(RemoteRuntime::default());
        let adapter = RawStreamAdapter::new(Arc::new(Apply(stream.clone())), &runtime);
        adapter.terminal_frame(raw(1, 80, 24, b"$ "));
        // "한글 copy" 의 base64, BEL 로 끝남 — 가운데서 끊어 두 레코드로.
        let osc = b"\x1b]52;c;7ZWc6riAIGNvcHk=\x07";
        adapter.terminal_frame(raw(2, 0, 0, &osc[..10]));
        adapter.terminal_frame(raw(2, 0, 0, &osc[10..]));
        assert_eq!(
            stream.take_clipboard_writes(),
            vec!["한글 copy".as_bytes().to_vec()]
        );
        assert!(stream.take_clipboard_writes().is_empty());
    }

    /// 화면 프레임 모드: snapshot 은 Sync, 이어지는 delta 는 Output. seq 가 빠지면 그
    /// delta 는 버리고 `frame.overflow` 를 한 번 올리며, 다음 snapshot 까지 delta 를 조용히 버린다.
    #[test]
    fn rendered_frames_become_sync_and_output_and_gaps_ask_for_a_resync() {
        let record = Arc::new(Record::default());
        let runtime = Arc::new(RemoteRuntime::default());
        let adapter = RawStreamAdapter::new(record.clone(), &runtime);
        let frame = |kind, seq, body: &[u8]| {
            TerminalStreamFrame::new("w_1", kind, seq, 80, 24, body.to_vec()).unwrap()
        };
        adapter.terminal_frame(frame(TerminalFrameKind::Snapshot, 5, b"S"));
        adapter.terminal_frame(frame(TerminalFrameKind::Delta, 6, b"a"));
        adapter.terminal_frame(frame(TerminalFrameKind::Delta, 6, b"dup"));
        adapter.terminal_frame(frame(TerminalFrameKind::Delta, 8, b"gap"));
        adapter.terminal_frame(frame(TerminalFrameKind::Delta, 9, b"still waiting"));
        adapter.terminal_frame(frame(TerminalFrameKind::Snapshot, 10, b"T"));
        adapter.terminal_frame(frame(TerminalFrameKind::Delta, 11, b"b"));
        let sync = |vt: &[u8]| {
            format!(
                "stream w_1 {:?}",
                StreamEvent::Sync {
                    cols: 80,
                    rows: 24,
                    vt: vt.to_vec()
                }
            )
        };
        let output = |bytes: &[u8]| format!("stream w_1 {:?}", StreamEvent::Output(bytes.to_vec()));
        assert_eq!(
            *record.0.lock().unwrap(),
            vec![
                sync(b"S"),
                output(b"a"),
                r#"event {"type":"frame.overflow","terminalId":"w_1","hint":"resync"}"#.to_string(),
                sync(b"T"),
                output(b"b"),
            ]
        );
    }

    /// 관리자가 링크를 넘기기 전에는 요청이 끊김으로 끝나고, 닫힌 런타임은 다시 붙지 않는다.
    #[test]
    fn without_an_adopted_link_requests_fail_as_disconnected() {
        let runtime = Arc::new(RemoteRuntime::default());
        assert_eq!(runtime.connect(), Err(ClientError::Disconnected));
        assert!(!runtime.is_link_open());
        let (tx, rx) = std::sync::mpsc::channel();
        runtime.send(
            "terminal.list",
            Vec::new(),
            Box::new(move |result| {
                let _ = tx.send(result);
            }),
        );
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            Err(ClientError::Disconnected)
        );
        RuntimeLink::close(&runtime);
        assert_eq!(runtime.connect(), Err(ClientError::Disconnected));
    }
}
