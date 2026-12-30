//! 터미널 런타임 감독자 — Swift
//! `Sources/BeamLinkTerminal/TerminalRuntimeSupervisor.swift` 의 요청·응답 상관과 이벤트
//! 흐름을 옮겼다. 링크를 여는 방법(데몬 소켓·자식 stdio)은 [`RuntimeConnector`] 로 받는다
//! ([`super::connect`]).
//!
//! - 요청 id 는 1부터 늘린다. 응답 `{"type":"response","id":n,"ok":…}` 가 같은 id 의
//!   대기자를 깨운다. 기다림은 `request_timeout`(기본 30초)까지 — 넘으면 `ResponseTimeout`.
//! - 이벤트(화면 조각·이벤트 JSON·종료)는 프로세스 수명 동안 소비자 하나에게만 간다.
//! - 데몬 링크가 끊기면 진행 중 요청만 실패하고 다음 `start` 가 같은 런타임에 다시 붙는다
//!   (`Exited` 없음). 자식 프로세스가 끝나면 `Exited(status)`.

use std::collections::HashMap;
use std::fmt;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use beamlink_protocol::{Json, parse_json};
use blt_ipc::{FrameDecoder, MessageType, TYPE_CONTROL_JSON, TerminalFramePayload, encode_message};

use super::json::{JsonObject, number};

/// 런타임 요청 응답 기다림 기본값.
pub const RUNTIME_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// 감독자 오류(Swift `TerminalRuntimeError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeError {
    /// 런타임 실행 파일을 찾지 못했다(찾아본 경로).
    BinaryNotFound(String),
    NotRunning,
    AlreadyRunning,
    /// 링크·프로세스 문제.
    Ipc(String),
    /// `command` 가 시간 안에 답하지 않았다.
    ResponseTimeout {
        command: String,
    },
    /// 런타임이 거절했다(코드·문구 그대로).
    Rejected {
        code: String,
        message: String,
    },
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BinaryNotFound(paths) => write!(formatter, "runtimeBinaryNotFound({paths})"),
            Self::NotRunning => formatter.write_str("terminal runtime is not running"),
            Self::AlreadyRunning => formatter.write_str("already running"),
            Self::Ipc(message) => write!(formatter, "ipcFailure({message})"),
            Self::ResponseTimeout { command } => {
                write!(formatter, "runtime did not answer '{command}'")
            }
            Self::Rejected { code, message } => write!(formatter, "{code}: {message}"),
        }
    }
}

impl std::error::Error for RuntimeError {}

/// 런타임이 Host 에 보내는 것(Swift `TerminalRuntimeEvent`).
#[derive(Debug, Clone, PartialEq)]
pub enum RuntimeEvent {
    /// `runtime.ready` 이벤트 객체 전체.
    Ready(Json),
    /// 렌더된 화면 조각. `snapshot` 이면 전체 화면.
    Frame {
        frame: TerminalFramePayload,
        snapshot: bool,
    },
    /// 그 밖의 이벤트(`agent.status`·`bridge.closed`·`terminals.restored` …) — 객체 전체.
    Event { event_type: String, payload: Json },
    /// 자식 런타임이 끝났다(디코드 실패는 -1).
    Exited(i32),
}

/// 링크 종류: 데몬은 Host 보다 오래 살고, 자식은 Host 와 함께 죽는다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkKind {
    Daemon,
    Child,
}

/// 자식 런타임 프로세스 손잡이.
pub trait RuntimeProcess: Send {
    /// 끝났으면 종료 상태(시그널로 끝났으면 128+시그널), 아니면 `None`. 막지 않는다 —
    /// 기다리는 동안 `terminate` 가 같은 손잡이를 잡을 수 있어야 한다.
    fn try_wait(&mut self) -> Option<i32>;
    /// 아직 살아 있으면 종료 신호를 보낸다.
    fn terminate(&mut self);
}

/// 데몬 링크를 끊는다(같은 소켓의 읽기·쓰기 양쪽).
pub trait LinkCloser: Send + Sync {
    fn close(&self);
}

/// 열린 런타임 링크 하나.
pub struct RuntimeConnection {
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
    pub kind: LinkKind,
    /// 데몬 링크면 끊는 손잡이.
    pub closer: Option<Box<dyn LinkCloser>>,
    /// 자식 링크면 프로세스 손잡이.
    pub process: Option<Box<dyn RuntimeProcess>>,
}

/// 링크를 여는 방법 하나(데몬 소켓·자식 프로세스·시험용 가짜).
pub trait RuntimeConnector: Send + Sync {
    /// 진단 로그에 쓰는 이름.
    fn name(&self) -> &'static str;
    fn connect(&self) -> Result<RuntimeConnection, RuntimeError>;
}

/// 진단 한 줄(Swift `NSLog`). Host 가 로그 출구에 잇는다.
pub type RuntimeDiagnostics = Arc<dyn Fn(String) + Send + Sync>;

type Pending = HashMap<i64, SyncSender<Result<Json, RuntimeError>>>;

struct LinkState {
    running: bool,
    /// 링크마다 늘린다 — 옛 링크의 읽기 스레드가 새 링크를 끊지 못하게.
    epoch: u64,
    kind: Option<LinkKind>,
    writer: Option<Box<dyn Write + Send>>,
    closer: Option<Box<dyn LinkCloser>>,
    process: Option<Arc<Mutex<Box<dyn RuntimeProcess>>>>,
}

struct Shared {
    link: Mutex<LinkState>,
    pending: Mutex<Pending>,
    events: Sender<RuntimeEvent>,
    diagnostics: RuntimeDiagnostics,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn fail_all_pending(&self, error: RuntimeError) {
        let waiting: Vec<_> = lock(&self.pending)
            .drain()
            .map(|(_, waiter)| waiter)
            .collect();
        for waiter in waiting {
            let _ = waiter.try_send(Err(error.clone()));
        }
    }

    /// 데몬 링크 끊김: 이 링크가 아직 현재 것일 때만 정리한다.
    fn link_lost(&self, epoch: u64) {
        {
            let mut link = lock(&self.link);
            if link.epoch != epoch || !link.running {
                return;
            }
            link.running = false;
            link.writer = None;
            if let Some(closer) = link.closer.take() {
                closer.close();
            }
        }
        self.fail_all_pending(RuntimeError::Ipc(
            "runtime link closed; reattaches on next use".to_string(),
        ));
    }
}

/// 런타임 링크 하나를 감독한다. 링크는 `start` 로 열고, 끊긴 뒤 다시 `start` 할 수 있다.
pub struct RuntimeSupervisor {
    connectors: Vec<Box<dyn RuntimeConnector>>,
    request_timeout: Duration,
    next_request_id: AtomicU64,
    shared: Arc<Shared>,
    receiver: Mutex<Option<Receiver<RuntimeEvent>>>,
    /// `start` 끼리 겹치지 않게(Swift 직렬 큐).
    start_lock: Mutex<()>,
}

impl RuntimeSupervisor {
    /// `connectors` 를 순서대로 시도한다(데몬 → 자식 폴백). 앞의 것이 실패하면 진단 로그를
    /// 남기고 다음 것으로 간다.
    pub fn new(
        connectors: Vec<Box<dyn RuntimeConnector>>,
        request_timeout: Duration,
        diagnostics: RuntimeDiagnostics,
    ) -> Self {
        let (events, receiver) = mpsc::channel();
        Self {
            connectors,
            request_timeout,
            next_request_id: AtomicU64::new(1),
            shared: Arc::new(Shared {
                link: Mutex::new(LinkState {
                    running: false,
                    epoch: 0,
                    kind: None,
                    writer: None,
                    closer: None,
                    process: None,
                }),
                pending: Mutex::new(HashMap::new()),
                events,
                diagnostics,
            }),
            receiver: Mutex::new(Some(receiver)),
            start_lock: Mutex::new(()),
        }
    }

    /// 이벤트 수신자. 프로세스 수명 동안 한 번만 꺼낼 수 있다(소비자 하나).
    pub fn take_events(&self) -> Option<Receiver<RuntimeEvent>> {
        lock(&self.receiver).take()
    }

    pub fn is_running(&self) -> bool {
        lock(&self.shared.link).running
    }

    /// 링크를 연다. 이미 열려 있으면 `AlreadyRunning`.
    pub fn start(&self) -> Result<(), RuntimeError> {
        let _guard = lock(&self.start_lock);
        if self.is_running() {
            return Err(RuntimeError::AlreadyRunning);
        }
        let mut last_error = RuntimeError::NotRunning;
        for (index, connector) in self.connectors.iter().enumerate() {
            match connector.connect() {
                Ok(connection) => {
                    self.install(connection);
                    return Ok(());
                }
                Err(error) => {
                    if index + 1 < self.connectors.len() {
                        (self.shared.diagnostics)(format!(
                            "beamlink terminal {} unavailable ({error}); falling back to {}",
                            connector.name(),
                            self.connectors[index + 1].name()
                        ));
                    }
                    last_error = error;
                }
            }
        }
        Err(last_error)
    }

    fn install(&self, connection: RuntimeConnection) {
        let RuntimeConnection {
            reader,
            writer,
            kind,
            closer,
            process,
        } = connection;
        let process = process.map(|process| Arc::new(Mutex::new(process)));
        let epoch = {
            let mut link = lock(&self.shared.link);
            link.epoch += 1;
            link.running = true;
            link.kind = Some(kind);
            link.writer = Some(writer);
            link.closer = closer;
            link.process = process.clone();
            link.epoch
        };
        let shared = Arc::clone(&self.shared);
        let spawned = thread::Builder::new()
            .name("beamlink-terminal-runtime-read".into())
            .spawn(move || read_loop(&shared, reader, kind, epoch, process));
        if spawned.is_err() {
            self.shared.link_lost(epoch);
        }
    }

    /// 데몬: 이 링크만 끊는다(데몬은 계속 산다). 자식: `runtime.shutdown` 을 보내고 2초 뒤에도
    /// 살아 있으면 종료 신호.
    pub fn stop(&self) {
        let (kind, epoch, process) = {
            let link = lock(&self.shared.link);
            (link.kind, link.epoch, link.process.clone())
        };
        match kind {
            Some(LinkKind::Daemon) => self.shared.link_lost(epoch),
            Some(LinkKind::Child) => {
                if !self.is_running() {
                    return;
                }
                let id = self.allocate_id();
                let _ = self.write_request("runtime.shutdown", &[], id);
                if let Some(process) = process {
                    let _ = thread::Builder::new()
                        .name("beamlink-terminal-runtime-stop".into())
                        .spawn(move || {
                            thread::sleep(Duration::from_secs(2));
                            lock(&process).terminate();
                        });
                }
            }
            None => {}
        }
    }

    fn allocate_id(&self) -> i64 {
        self.next_request_id.fetch_add(1, Ordering::Relaxed) as i64
    }

    fn write_request(
        &self,
        command: &str,
        fields: &[(String, Json)],
        id: i64,
    ) -> Result<(), RuntimeError> {
        let mut object = JsonObject::new();
        object.set("id", number(id));
        object.set("type", Json::String(command.to_string()));
        for (key, value) in fields {
            object.set(key, value.clone());
        }
        let body = object.into_json().to_compact_string();
        let frame = encode_message(TYPE_CONTROL_JSON, body.as_bytes())
            .map_err(|error| RuntimeError::Ipc(error.to_string()))?;
        let mut link = lock(&self.shared.link);
        let writer = link.writer.as_mut().ok_or(RuntimeError::NotRunning)?;
        writer
            .write_all(&frame)
            .and_then(|()| writer.flush())
            .map_err(|error| RuntimeError::Ipc(format!("runtime link write failed: {error}")))
    }

    /// 명령 하나를 보내고 같은 id 의 응답 `data` 를 기다린다. 거절은
    /// `Rejected { code, message }`.
    pub fn request(&self, command: &str, fields: &[(String, Json)]) -> Result<Json, RuntimeError> {
        let id = self.allocate_id();
        let (sender, receiver) = mpsc::sync_channel(1);
        {
            if !self.is_running() {
                return Err(RuntimeError::NotRunning);
            }
            lock(&self.shared.pending).insert(id, sender);
        }
        if let Err(error) = self.write_request(command, fields, id) {
            lock(&self.shared.pending).remove(&id);
            return Err(match error {
                RuntimeError::NotRunning => RuntimeError::NotRunning,
                other => RuntimeError::Ipc(other.to_string()),
            });
        }
        match receiver.recv_timeout(self.request_timeout) {
            Ok(result) => result,
            Err(RecvTimeoutError::Timeout) => {
                // 응답이 막 도착했으면 그 응답이 이긴다.
                let still_pending = lock(&self.shared.pending).remove(&id).is_some();
                if still_pending {
                    Err(RuntimeError::ResponseTimeout {
                        command: command.to_string(),
                    })
                } else {
                    receiver
                        .recv()
                        .unwrap_or(Err(RuntimeError::ResponseTimeout {
                            command: command.to_string(),
                        }))
                }
            }
            Err(RecvTimeoutError::Disconnected) => Err(RuntimeError::Ipc(
                "runtime link closed; reattaches on next use".to_string(),
            )),
        }
    }
}

fn read_loop(
    shared: &Shared,
    mut reader: Box<dyn Read + Send>,
    kind: LinkKind,
    epoch: u64,
    process: Option<Arc<Mutex<Box<dyn RuntimeProcess>>>>,
) {
    let mut decoder = FrameDecoder::default();
    let mut buffer = vec![0u8; 64 * 1024];
    let mut decode_failed = false;
    loop {
        let count = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        match decoder.feed(&buffer[..count]) {
            Ok(messages) => {
                for message in messages {
                    dispatch(shared, message.message_type, &message.payload);
                }
            }
            Err(error) => {
                // Swift 는 진행 중 요청을 실패시키고 Exited(-1) 를 냈지만 링크는 그대로 두어
                // 깨진 경계 뒤의 바이트를 계속 읽었다. 경계를 잃은 링크는 끊는다.
                shared.fail_all_pending(RuntimeError::Ipc(format!("frame decode: {error}")));
                let _ = shared.events.send(RuntimeEvent::Exited(-1));
                decode_failed = true;
                break;
            }
        }
    }
    match kind {
        LinkKind::Daemon => shared.link_lost(epoch),
        LinkKind::Child => {
            let status = process.map_or(-1, |process| {
                loop {
                    if let Some(status) = lock(&process).try_wait() {
                        break status;
                    }
                    thread::sleep(Duration::from_millis(20));
                }
            });
            {
                let mut link = lock(&shared.link);
                if link.epoch == epoch {
                    link.running = false;
                    link.writer = None;
                    link.process = None;
                }
            }
            shared.fail_all_pending(RuntimeError::Ipc("runtime exited".to_string()));
            if !decode_failed {
                let _ = shared.events.send(RuntimeEvent::Exited(status));
            }
        }
    }
}

fn dispatch(shared: &Shared, message_type: MessageType, payload: &[u8]) {
    match message_type {
        MessageType::ControlJson => handle_control_json(shared, payload),
        MessageType::TerminalFrame | MessageType::TerminalSnapshot => {
            if let Ok(frame) = TerminalFramePayload::decode(payload) {
                let _ = shared.events.send(RuntimeEvent::Frame {
                    frame,
                    snapshot: message_type == MessageType::TerminalSnapshot,
                });
            }
        }
        MessageType::EventJson => {
            let Ok(object @ Json::Object(_)) = parse_json(payload) else {
                return;
            };
            let Some(event_type) = object
                .get("type")
                .and_then(Json::as_str)
                .map(str::to_string)
            else {
                return;
            };
            let event = if event_type == "runtime.ready" {
                RuntimeEvent::Ready(object)
            } else {
                RuntimeEvent::Event {
                    event_type,
                    payload: object,
                }
            };
            let _ = shared.events.send(event);
        }
        // 원시 스트림은 gui.sock 전용 — Host 에 오면 버린다.
        MessageType::TerminalRaw => {}
    }
}

fn handle_control_json(shared: &Shared, payload: &[u8]) {
    let Ok(object @ Json::Object(_)) = parse_json(payload) else {
        return;
    };
    if object.get("type").and_then(Json::as_str) != Some("response") {
        return;
    }
    let Some(id) = object.get("id").and_then(Json::integer) else {
        return;
    };
    let Ok(id) = i64::try_from(id) else {
        return;
    };
    let Some(waiter) = lock(&shared.pending).remove(&id) else {
        return;
    };
    let ok = matches!(object.get("ok"), Some(Json::Bool(true)));
    let result = if ok {
        Ok(object.get("data").cloned().unwrap_or(Json::Null))
    } else {
        let error = object.get("error");
        Err(RuntimeError::Rejected {
            code: error
                .and_then(|error| error.get("code"))
                .and_then(Json::as_str)
                .unwrap_or("UNKNOWN")
                .to_string(),
            message: error
                .and_then(|error| error.get("message"))
                .and_then(Json::as_str)
                .unwrap_or("runtime rejected the request")
                .to_string(),
        })
    };
    let _ = waiter.try_send(result);
}
