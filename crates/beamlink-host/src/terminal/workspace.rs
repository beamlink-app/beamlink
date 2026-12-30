//! 원격 워크스페이스 모드(docs/remote-machines 3단계 B)의 **연결 전용 gui.sock 클라이언트**.
//!
//! 다른 Mac 의 워크스페이스가 이 Mac 의 런타임을 로컬과 같은 의미(원시 PTY 스트림·이벤트·요청)로 쓰도록, Host
//! 가 그 원격 연결 하나마다 런타임 gui.sock 에 클라이언트 하나를 연다. 런타임은 gui.sock 클라이언트마다 스트림·
//! 구독을 따로 두므로 연결끼리, 그리고 이 Mac 의 워크스페이스와 섞이지 않는다.
//!
//! - 요청은 부른 스레드에서 바로 소켓에 쓴다(한 연결 안의 키 입력 순서 유지). 응답은 읽기 스레드가 같은 id 의
//!   콜백으로 넘긴다 — 요청마다 스레드를 띄우지 않는다. 대기 요청은 [`MAX_PENDING_REQUESTS`] 까지.
//! - 원시 스트림(0x04)·이벤트(0x05)는 [`WorkspaceSink`] 로 받은 순서대로 넘긴다.
//! - 시한은 읽기 스레드가 [`REAP_EVERY`] 마다 본다(읽기 시한을 걸어 깨어난다).
//! - 콜백·싱크는 이 클라이언트의 잠금을 놓은 뒤 부른다.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use beamlink_protocol::{Json, parse_json};
use blt_ipc::{FrameDecoder, MAX_PAYLOAD_BYTES, MessageType, TYPE_CONTROL_JSON, encode_message};

use super::json::{JsonObject, number};
use super::runtime::RuntimeError;

/// 한 연결이 동시에 기다릴 수 있는 gui.sock 요청 수(넘으면 바로 `BUSY`).
pub const MAX_PENDING_REQUESTS: usize = 256;
/// 시한 검사 간격.
pub const REAP_EVERY: Duration = Duration::from_millis(250);

/// 요청 하나의 결과 콜백(읽기 스레드 또는 부른 스레드에서 한 번).
pub type WorkspaceReply = Box<dyn FnOnce(Result<Json, RuntimeError>) + Send>;

/// gui.sock 에서 온 것(읽기 스레드에서 순서대로 불린다).
pub trait WorkspaceSink: Send + Sync {
    /// 원시 스트림 메시지 payload 그대로.
    fn raw(&self, payload: Vec<u8>);
    /// 이벤트 JSON 객체.
    fn event(&self, event: Json);
    /// gui.sock 이 끊겼다(일부러 닫은 경우는 부르지 않는다).
    fn closed(&self);
}

struct Waiting {
    deadline: Instant,
    command: String,
    reply: WorkspaceReply,
}

#[derive(Default)]
struct Pending {
    waiting: HashMap<i64, Waiting>,
    /// 끊겼거나 닫혔다 — 새 요청은 받지 않는다.
    closed: bool,
    /// [`WorkspaceGuiLink::close`] 로 닫았다(싱크에 끊김을 알리지 않는다).
    closed_on_purpose: bool,
}

struct Shared {
    writer: Mutex<Option<UnixStream>>,
    pending: Mutex<Pending>,
    next_id: AtomicI64,
    timeout: Duration,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 연결 하나의 gui.sock 클라이언트. 복제본끼리 같은 소켓을 쓴다.
#[derive(Clone)]
pub struct WorkspaceGuiLink {
    shared: Arc<Shared>,
}

impl WorkspaceGuiLink {
    /// `socket` 에 붙고 읽기 스레드를 띄운다. 요청 시한은 `timeout`.
    pub fn connect(
        socket: &Path,
        timeout: Duration,
        sink: Arc<dyn WorkspaceSink>,
    ) -> Result<Self, RuntimeError> {
        let stream = UnixStream::connect(socket)
            .map_err(|error| RuntimeError::Ipc(format!("gui socket unavailable ({error})")))?;
        let reader = stream
            .try_clone()
            .map_err(|error| RuntimeError::Ipc(error.to_string()))?;
        reader
            .set_read_timeout(Some(REAP_EVERY))
            .map_err(|error| RuntimeError::Ipc(error.to_string()))?;
        let shared = Arc::new(Shared {
            writer: Mutex::new(Some(stream)),
            pending: Mutex::new(Pending::default()),
            next_id: AtomicI64::new(1),
            timeout,
        });
        let reading = Arc::clone(&shared);
        thread::Builder::new()
            .name("beamlink-workspace-gui-read".into())
            .spawn(move || read_loop(&reading, reader, sink.as_ref()))
            .map_err(|error| RuntimeError::Ipc(error.to_string()))?;
        Ok(Self { shared })
    }

    /// 끊기지 않았나.
    pub fn is_open(&self) -> bool {
        !lock(&self.shared.pending).closed
    }

    /// 요청 하나를 지금 쓰고 응답 `data` 를 `reply` 로 받는다. 쓰지 못하면 `reply` 를 바로(부른 스레드에서)
    /// 부른다 — 부르는 쪽은 자기 잠금을 쥔 채 부르지 않는다.
    pub fn submit(&self, command: &str, fields: &[(String, Json)], reply: WorkspaceReply) {
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed);
        {
            let mut pending = lock(&self.shared.pending);
            if pending.closed {
                drop(pending);
                return reply(Err(RuntimeError::NotRunning));
            }
            if pending.waiting.len() >= MAX_PENDING_REQUESTS {
                drop(pending);
                return reply(Err(RuntimeError::Rejected {
                    code: "BUSY".into(),
                    message: "too many workspace requests in flight".into(),
                }));
            }
            pending.waiting.insert(
                id,
                Waiting {
                    deadline: Instant::now() + self.shared.timeout,
                    command: command.to_string(),
                    reply,
                },
            );
        }
        if let Err(error) = self.write(command, fields, id) {
            let failed = lock(&self.shared.pending).waiting.remove(&id);
            if let Some(waiting) = failed {
                (waiting.reply)(Err(error));
            }
        }
    }

    /// 답을 기다리지 않는 요청(응답은 읽기 스레드가 버린다). 읽기 스레드 안에서도 부를 수 있다.
    pub fn send_ignoring(&self, command: &str, fields: &[(String, Json)]) {
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed);
        let _ = self.write(command, fields, id);
    }

    fn write(&self, command: &str, fields: &[(String, Json)], id: i64) -> Result<(), RuntimeError> {
        let mut object = JsonObject::new();
        for (key, value) in fields {
            object.set(key, value.clone());
        }
        object.set("id", number(id));
        object.set("type", Json::String(command.to_string()));
        let body = object.into_json().to_compact_string();
        let frame = encode_message(TYPE_CONTROL_JSON, body.as_bytes())
            .map_err(|error| RuntimeError::Ipc(error.to_string()))?;
        let mut writer = lock(&self.shared.writer);
        let stream = writer.as_mut().ok_or(RuntimeError::NotRunning)?;
        stream
            .write_all(&frame)
            .map_err(|error| RuntimeError::Ipc(format!("gui socket write failed: {error}")))
    }

    /// 영구 정지: 소켓을 닫고 대기 요청을 실패시킨다. 싱크에 끊김은 알리지 않는다. 런타임의 터미널은 계속 돈다.
    pub fn close(&self) {
        {
            let mut pending = lock(&self.shared.pending);
            pending.closed = true;
            pending.closed_on_purpose = true;
        }
        if let Some(stream) = lock(&self.shared.writer).take() {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    }
}

fn read_loop(shared: &Shared, mut reader: UnixStream, sink: &dyn WorkspaceSink) {
    let mut decoder = FrameDecoder::new(MAX_PAYLOAD_BYTES as u32);
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => {
                let Ok(messages) = decoder.feed(&buffer[..count]) else {
                    break;
                };
                for message in messages {
                    dispatch(shared, sink, message.message_type, message.payload);
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::Interrupted
                ) => {}
            Err(_) => break,
        }
        reap(shared);
        if lock(&shared.pending).closed_on_purpose {
            break;
        }
    }
    let (failed, on_purpose) = {
        let mut pending = lock(&shared.pending);
        pending.closed = true;
        let failed: Vec<WorkspaceReply> = pending
            .waiting
            .drain()
            .map(|(_, waiting)| waiting.reply)
            .collect();
        (failed, pending.closed_on_purpose)
    };
    if let Some(stream) = lock(&shared.writer).take() {
        let _ = stream.shutdown(std::net::Shutdown::Both);
    }
    for reply in failed {
        reply(Err(RuntimeError::Ipc("gui socket closed".into())));
    }
    if !on_purpose {
        sink.closed();
    }
}

fn reap(shared: &Shared) {
    let now = Instant::now();
    let expired: Vec<Waiting> = {
        let mut pending = lock(&shared.pending);
        let ids: Vec<i64> = pending
            .waiting
            .iter()
            .filter(|(_, waiting)| waiting.deadline <= now)
            .map(|(id, _)| *id)
            .collect();
        ids.into_iter()
            .filter_map(|id| pending.waiting.remove(&id))
            .collect()
    };
    for waiting in expired {
        (waiting.reply)(Err(RuntimeError::ResponseTimeout {
            command: waiting.command,
        }));
    }
}

fn dispatch(shared: &Shared, sink: &dyn WorkspaceSink, kind: MessageType, payload: Vec<u8>) {
    match kind {
        MessageType::ControlJson => {
            let Ok(body @ Json::Object(_)) = parse_json(&payload) else {
                return;
            };
            let Some(id) = body
                .get("id")
                .and_then(Json::integer)
                .and_then(|id| i64::try_from(id).ok())
            else {
                return;
            };
            let Some(waiting) = lock(&shared.pending).waiting.remove(&id) else {
                return;
            };
            (waiting.reply)(response_result(&body));
        }
        MessageType::TerminalRaw => sink.raw(payload),
        MessageType::EventJson => {
            if let Ok(event @ Json::Object(_)) = parse_json(&payload) {
                sink.event(event);
            }
        }
        // gui.sock 은 렌더된 화면 조각을 보내지 않는다.
        MessageType::TerminalFrame | MessageType::TerminalSnapshot => {}
    }
}

/// `{"ok":true,"data":…}` → data(없으면 null), 아니면 거절(코드·문구 그대로).
fn response_result(body: &Json) -> Result<Json, RuntimeError> {
    if matches!(body.get("ok"), Some(Json::Bool(true))) {
        return Ok(body.get("data").cloned().unwrap_or(Json::Null));
    }
    let error = body.get("error");
    let text = |key: &str, default: &str| {
        error
            .and_then(|error| error.get(key))
            .and_then(Json::as_str)
            .unwrap_or(default)
            .to_string()
    };
    Err(RuntimeError::Rejected {
        code: text("code", "UNKNOWN"),
        message: text("message", "runtime rejected the request"),
    })
}

/// 원시 스트림 payload 의 터미널 id(kind u8, u16 LE id 길이, id …). 형식이 틀리면 `None`.
pub fn raw_terminal_id(payload: &[u8]) -> Option<&str> {
    let length = usize::from(u16::from_le_bytes([*payload.get(1)?, *payload.get(2)?]));
    if payload.len() < 3 + length + 4 {
        return None;
    }
    std::str::from_utf8(&payload[3..3 + length]).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_ids_follow_the_runtime_layout() {
        assert_eq!(
            raw_terminal_id(&[1, 3, 0, b'w', b'_', b'1', 80, 0, 24, 0, b'x']),
            Some("w_1")
        );
        assert_eq!(raw_terminal_id(&[2, 5, 0, b'a']), None);
        assert_eq!(raw_terminal_id(&[2]), None);
    }

    #[test]
    fn responses_keep_runtime_codes() {
        let ok = parse_json(br#"{"id":1,"ok":true,"data":{"a":1}}"#).unwrap();
        assert_eq!(
            response_result(&ok)
                .unwrap()
                .get("a")
                .and_then(Json::integer),
            Some(1)
        );
        let rejected =
            parse_json(br#"{"id":2,"ok":false,"error":{"code":"NOT_FOUND","message":"gone"}}"#)
                .unwrap();
        assert_eq!(
            response_result(&rejected),
            Err(RuntimeError::Rejected {
                code: "NOT_FOUND".into(),
                message: "gone".into()
            })
        );
    }
}
