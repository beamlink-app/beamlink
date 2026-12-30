//! 터미널 브리지 시험 지원(W7): 임시 폴더의 Unix 소켓에서 도는 **가짜 런타임**과 기록 전송.
//!
//! 실제 런타임 소켓(`~/Library/Application Support/BeamLink/terminal/runtime.sock`)에는
//! 절대 붙지 않는다 — 소켓은 시험이 만든 임시 폴더에만 있다.
//!
//! 가짜 런타임은 BLT1 control JSON 을 받아 실제 런타임의 계약 중 브리지가 의존하는 부분만
//! 흉내 낸다: 터미널 생성·목록·cwd, control slot 하나(takeover 없으면 `CONTROLLER_BUSY`, 없을
//! 때 쓰기는 `NO_CONTROLLER`), attach·resync 의 snapshot(응답보다 먼저), 입력의 delta, 모르는
//! 명령은 `INVALID_REQUEST`. 연결마다 `runtime.ready`·`terminals.restored` 를 먼저 보낸다.
#![allow(dead_code)]

use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use beamlink_host::terminal::{
    BridgeConfig, DaemonSocketConnector, LaunchedDaemon, LinkKind, RuntimeConnection,
    RuntimeConnector, RuntimeDiagnostics, RuntimeError, RuntimeProcess, RuntimeSupervisor,
    TerminalBridge, TerminalHostTools, TerminalSessionTransport,
};
use beamlink_host::{Clock, SystemClock};
use beamlink_protocol::{
    ControlMessage, ControlMessageType, Json, TerminalStreamFrame, Uuid, parse_json,
};
use blt_ipc::{FrameDecoder, MessageType, TerminalFramePayload, encode_message};

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn wait_for(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if condition() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

/// 짧은 임시 폴더(소켓 경로 103바이트 상한).
pub struct ShortTempDir(PathBuf);

impl ShortTempDir {
    pub fn new(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let unique = format!(
            "blt-{label}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let path = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&path).expect("create temp dir");
        let path = path.canonicalize().expect("canonical temp dir");
        assert!(
            path.join("runtime.sock").as_os_str().len() <= 103,
            "temp socket path too long: {}",
            path.display()
        );
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn socket(&self) -> PathBuf {
        self.0.join("runtime.sock")
    }
}

impl Drop for ShortTempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// MARK: - 가짜 런타임

#[derive(Debug, Clone)]
pub struct FakeTerminal {
    pub cwd: String,
    pub controller: bool,
    pub seq: u64,
    pub engine_seq: u64,
}

#[derive(Default)]
struct FakeState {
    terminals: BTreeMap<String, FakeTerminal>,
    next_terminal: u64,
    /// 받은 요청(연결 순서대로).
    requests: Vec<Json>,
    delays: HashMap<String, Duration>,
    /// 지금 연결의 쓰기 쪽(서버가 미는 프레임·이벤트용).
    writer: Option<Arc<Mutex<Box<dyn Write + Send>>>>,
    connections: u64,
    /// 지금 소켓 연결(끊기 흉내용).
    socket: Option<UnixStream>,
    /// 연결마다 보낼 시작 이벤트를 끈다.
    quiet: bool,
}

/// 가짜 런타임. 복제본끼리 같은 상태.
#[derive(Clone, Default)]
pub struct FakeRuntime {
    state: Arc<Mutex<FakeState>>,
}

fn write_frame(
    writer: &Arc<Mutex<Box<dyn Write + Send>>>,
    message_type: MessageType,
    payload: &[u8],
) {
    let frame = encode_message(message_type.as_byte(), payload).expect("frame");
    let mut writer = lock(writer);
    let _ = writer.write_all(&frame);
    let _ = writer.flush();
}

fn text(value: &str) -> Json {
    Json::String(value.to_string())
}

impl FakeRuntime {
    pub fn new() -> Self {
        Self::default()
    }

    /// 시작 이벤트 없이 답만 하는 런타임.
    pub fn quiet() -> Self {
        let fake = Self::default();
        lock(&fake.state).quiet = true;
        fake
    }

    /// `socket` 에서 데몬처럼 연결을 받는다. 리스너 스레드는 시험 프로세스가 끝날 때 사라진다.
    pub fn listen(&self, socket: &Path) {
        let listener = UnixListener::bind(socket).expect("bind fake runtime socket");
        let fake = self.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { return };
                lock(&fake.state).socket = Some(stream.try_clone().expect("clone"));
                let reader = stream.try_clone().expect("clone");
                fake.serve(Box::new(reader), Box::new(stream));
            }
        });
    }

    /// 연결 하나를 스레드에서 서비스한다(자식 stdio 흉내에도 쓴다).
    pub fn serve(&self, reader: Box<dyn Read + Send>, writer: Box<dyn Write + Send>) {
        let writer: Arc<Mutex<Box<dyn Write + Send>>> = Arc::new(Mutex::new(writer));
        let quiet = {
            let mut state = lock(&self.state);
            state.writer = Some(Arc::clone(&writer));
            state.connections += 1;
            state.quiet
        };
        if !quiet {
            write_frame(
                &writer,
                MessageType::EventJson,
                br#"{"type":"runtime.ready","version":"fake"}"#,
            );
            write_frame(
                &writer,
                MessageType::EventJson,
                br#"{"type":"terminals.restored","restored":0}"#,
            );
        }
        let fake = self.clone();
        thread::spawn(move || fake.read_loop(reader, &writer));
    }

    fn read_loop(
        &self,
        mut reader: Box<dyn Read + Send>,
        writer: &Arc<Mutex<Box<dyn Write + Send>>>,
    ) {
        let mut decoder = FrameDecoder::default();
        let mut buffer = vec![0u8; 16 * 1024];
        loop {
            let count = match reader.read(&mut buffer) {
                Ok(0) | Err(_) => return,
                Ok(count) => count,
            };
            let Ok(messages) = decoder.feed(&buffer[..count]) else {
                return;
            };
            for message in messages {
                if message.message_type != MessageType::ControlJson {
                    continue;
                }
                let request = parse_json(&message.payload).expect("request json");
                if !self.answer(&request, writer) {
                    return;
                }
            }
        }
    }

    /// 요청 하나에 답한다. 연결을 닫아야 하면 false.
    fn answer(&self, request: &Json, writer: &Arc<Mutex<Box<dyn Write + Send>>>) -> bool {
        let id = request.get("id").and_then(Json::integer).unwrap_or(-1);
        let command = request
            .get("type")
            .and_then(Json::as_str)
            .unwrap_or_default()
            .to_string();
        let delay = {
            let mut state = lock(&self.state);
            state.requests.push(request.clone());
            state.delays.get(&command).copied()
        };
        if let Some(delay) = delay {
            thread::sleep(delay);
        }
        let result = self.execute(&command, request, writer);
        let body = match result {
            Ok(data) => format!(
                "{{\"type\":\"response\",\"id\":{id},\"ok\":true,\"data\":{}}}",
                data.to_compact_string()
            ),
            Err((code, message)) => format!(
                "{{\"type\":\"response\",\"id\":{id},\"ok\":false,\"error\":{{\"code\":\"{code}\",\"message\":\"{message}\"}}}}"
            ),
        };
        write_frame(writer, MessageType::ControlJson, body.as_bytes());
        command != "runtime.shutdown"
    }

    fn snapshot_to(&self, writer: &Arc<Mutex<Box<dyn Write + Send>>>, terminal_id: &str) {
        self.push_frame(writer, terminal_id, true, b"\x1b[2Jscreen");
    }

    fn push_frame(
        &self,
        writer: &Arc<Mutex<Box<dyn Write + Send>>>,
        terminal_id: &str,
        snapshot: bool,
        ansi: &[u8],
    ) {
        let frame = {
            let mut state = lock(&self.state);
            let Some(terminal) = state.terminals.get_mut(terminal_id) else {
                return;
            };
            terminal.seq += 1;
            terminal.engine_seq += 1;
            TerminalFramePayload {
                terminal_id: terminal_id.to_string(),
                cols: 80,
                rows: 24,
                seq: terminal.seq,
                herdr_seq: terminal.engine_seq,
                ansi: ansi.to_vec(),
            }
        };
        write_frame(
            writer,
            if snapshot {
                MessageType::TerminalSnapshot
            } else {
                MessageType::TerminalFrame
            },
            &frame.encode(),
        );
    }

    fn execute(
        &self,
        command: &str,
        request: &Json,
        writer: &Arc<Mutex<Box<dyn Write + Send>>>,
    ) -> Result<Json, (String, String)> {
        let terminal_id = request
            .get("terminalId")
            .and_then(Json::as_str)
            .map(str::to_string);
        let missing = || {
            (
                "NO_SUCH_TERMINAL".to_string(),
                "unknown terminal".to_string(),
            )
        };
        let mut state = lock(&self.state);
        match command {
            "terminal.create" => {
                state.next_terminal += 1;
                let id = format!("t{}", state.next_terminal);
                let cwd = request
                    .get("cwd")
                    .and_then(Json::as_str)
                    .unwrap_or("/")
                    .to_string();
                state.terminals.insert(
                    id.clone(),
                    FakeTerminal {
                        cwd: cwd.clone(),
                        controller: false,
                        seq: 0,
                        engine_seq: 0,
                    },
                );
                Ok(Json::Object(vec![(
                    "terminal".into(),
                    Json::Object(vec![
                        ("terminalId".into(), text(&id)),
                        ("cwd".into(), text(&cwd)),
                    ]),
                )]))
            }
            "terminal.list" => Ok(Json::Object(vec![(
                "terminals".into(),
                Json::Array(
                    state
                        .terminals
                        .iter()
                        .map(|(id, terminal)| {
                            Json::Object(vec![
                                ("terminalId".into(), text(id)),
                                ("controllerAttached".into(), Json::Bool(terminal.controller)),
                            ])
                        })
                        .collect(),
                ),
            )])),
            "terminal.attach" => {
                let id = terminal_id.ok_or_else(missing)?;
                let control = request
                    .get("mode")
                    .and_then(Json::as_str)
                    .unwrap_or("control")
                    == "control";
                let takeover = request.get("takeover") == Some(&Json::Bool(true));
                let terminal = state.terminals.get_mut(&id).ok_or_else(missing)?;
                if control {
                    if terminal.controller && !takeover {
                        return Err((
                            "CONTROLLER_BUSY".into(),
                            "another client is controlling".into(),
                        ));
                    }
                    terminal.controller = true;
                }
                drop(state);
                // 첫 snapshot 이 응답보다 먼저 간다.
                self.snapshot_to(writer, &id);
                Ok(Json::Object(vec![
                    ("terminalId".into(), text(&id)),
                    (
                        "mode".into(),
                        text(if control { "control" } else { "observe" }),
                    ),
                ]))
            }
            "terminal.resync" => {
                let id = terminal_id.ok_or_else(missing)?;
                if !state.terminals.contains_key(&id) {
                    return Err(missing());
                }
                drop(state);
                self.snapshot_to(writer, &id);
                Ok(Json::Object(vec![("resynced".into(), Json::Bool(true))]))
            }
            "terminal.input" | "terminal.paste" => {
                let id = terminal_id.ok_or_else(missing)?;
                let terminal = state.terminals.get(&id).ok_or_else(missing)?;
                if !terminal.controller {
                    return Err(("NO_CONTROLLER".into(), "no controller attached".into()));
                }
                drop(state);
                self.push_frame(writer, &id, false, b"typed");
                Ok(Json::Object(vec![("delivered".into(), Json::Bool(true))]))
            }
            "terminal.resize" | "terminal.scroll" => {
                let id = terminal_id.ok_or_else(missing)?;
                let terminal = state.terminals.get(&id).ok_or_else(missing)?;
                if !terminal.controller {
                    return Err(("NO_CONTROLLER".into(), "no controller attached".into()));
                }
                Ok(Json::Object(vec![]))
            }
            "terminal.release_all" => {
                let mut released = 0;
                for terminal in state.terminals.values_mut() {
                    if terminal.controller {
                        released += 1;
                    }
                    terminal.controller = false;
                }
                Ok(Json::Object(vec![(
                    "released".into(),
                    Json::Number(released.to_string()),
                )]))
            }
            "terminal.detach" | "terminal.release" => {
                let id = terminal_id.ok_or_else(missing)?;
                state.terminals.get_mut(&id).ok_or_else(missing)?.controller = false;
                Ok(Json::Object(vec![]))
            }
            "terminal.close" => {
                let id = terminal_id.ok_or_else(missing)?;
                state.terminals.remove(&id).ok_or_else(missing)?;
                Ok(Json::Object(vec![("closed".into(), Json::Bool(true))]))
            }
            "terminal.context" => {
                let id = terminal_id.ok_or_else(missing)?;
                let terminal = state.terminals.get(&id).ok_or_else(missing)?;
                Ok(Json::Object(vec![
                    ("terminalId".into(), text(&id)),
                    ("cwd".into(), text(&terminal.cwd)),
                ]))
            }
            // 응답 상한 시험용 큰 답. 원격 허용 목록 안의 명령이어야 브리지를 지나간다.
            "terminal.agent_read" => Ok(Json::Object(vec![(
                "blob".into(),
                text(&"x".repeat(300_000)),
            )])),
            "runtime.shutdown" => Ok(Json::Object(vec![])),
            other => Err((
                "INVALID_REQUEST".into(),
                format!("unknown command: {other}"),
            )),
        }
    }

    /// 명령 하나의 답을 늦춘다.
    pub fn delay(&self, command: &str, by: Duration) {
        lock(&self.state).delays.insert(command.to_string(), by);
    }

    pub fn requests(&self) -> Vec<Json> {
        lock(&self.state).requests.clone()
    }

    pub fn commands(&self) -> Vec<String> {
        self.requests()
            .iter()
            .filter_map(|request| {
                request
                    .get("type")
                    .and_then(Json::as_str)
                    .map(str::to_string)
            })
            .collect()
    }

    pub fn connections(&self) -> u64 {
        lock(&self.state).connections
    }

    pub fn terminal(&self, id: &str) -> Option<FakeTerminal> {
        lock(&self.state).terminals.get(id).cloned()
    }

    /// 런타임 몰래 control slot 을 비운다.
    pub fn drop_controllers(&self) {
        for terminal in lock(&self.state).terminals.values_mut() {
            terminal.controller = false;
        }
    }

    /// 터미널 출력(delta) 하나를 지금 연결로 민다.
    pub fn emit_delta(&self, terminal_id: &str, ansi: &[u8]) {
        let writer = lock(&self.state).writer.clone();
        if let Some(writer) = writer {
            self.push_frame(&writer, terminal_id, false, ansi);
        }
    }

    /// 이벤트 JSON 하나를 지금 연결로 민다.
    pub fn emit_event(&self, json: &str) {
        let writer = lock(&self.state).writer.clone();
        if let Some(writer) = writer {
            write_frame(&writer, MessageType::EventJson, json.as_bytes());
        }
    }

    /// 지금 소켓 연결을 끊는다(데몬은 계속 받는다 — 링크 끊김 흉내).
    pub fn drop_link(&self) {
        let socket = {
            let mut state = lock(&self.state);
            state.writer = None;
            state.socket.take()
        };
        if let Some(socket) = socket {
            let _ = socket.shutdown(std::net::Shutdown::Both);
        }
    }
}

// MARK: - 자식 프로세스 흉내

/// 같은 프로세스 안의 가짜 런타임을 "자식"으로 잇는다(UnixStream 쌍). 종료 상태는 시험이 정한다.
pub struct InProcessChildConnector {
    pub fake: FakeRuntime,
    pub exit_status: Arc<Mutex<Option<i32>>>,
    pub host_side: Arc<Mutex<Option<UnixStream>>>,
}

struct InProcessChild {
    exit_status: Arc<Mutex<Option<i32>>>,
}

impl RuntimeProcess for InProcessChild {
    fn try_wait(&mut self) -> Option<i32> {
        *lock(&self.exit_status)
    }

    fn terminate(&mut self) {
        lock(&self.exit_status).get_or_insert(143);
    }
}

impl RuntimeConnector for InProcessChildConnector {
    fn name(&self) -> &'static str {
        "child process"
    }

    fn connect(&self) -> Result<RuntimeConnection, RuntimeError> {
        let (host, runtime) =
            UnixStream::pair().map_err(|error| RuntimeError::Ipc(error.to_string()))?;
        let runtime_reader = runtime.try_clone().expect("clone");
        self.fake.serve(Box::new(runtime_reader), Box::new(runtime));
        *lock(&self.host_side) = Some(host.try_clone().expect("clone"));
        Ok(RuntimeConnection {
            reader: Box::new(host.try_clone().expect("clone")),
            writer: Box::new(host),
            kind: LinkKind::Child,
            closer: None,
            process: Some(Box::new(InProcessChild {
                exit_status: Arc::clone(&self.exit_status),
            })),
        })
    }
}

/// 늘 실패하는 링크 방법(폴백 순서 확인용).
pub struct FailingConnector(pub &'static str);

impl RuntimeConnector for FailingConnector {
    fn name(&self) -> &'static str {
        self.0
    }

    fn connect(&self) -> Result<RuntimeConnection, RuntimeError> {
        Err(RuntimeError::Ipc(format!("{} refused", self.0)))
    }
}

// MARK: - 가짜 데몬 기동

/// "데몬을 띄우면" 같은 프로세스에서 가짜 런타임이 그 소켓을 연다.
#[derive(Clone, Default)]
pub struct FakeLauncher {
    pub fake: FakeRuntime,
    pub launches: Arc<Mutex<Vec<(PathBuf, PathBuf)>>>,
    pub bind_delay: Duration,
    /// 띄우자마자 죽는 데몬(종료 상태).
    pub dies_with: Option<i32>,
}

struct FakeDaemon(Option<i32>);

impl LaunchedDaemon for FakeDaemon {
    fn exit_code_if_exited(&mut self) -> Option<i32> {
        self.0
    }

    fn reap_in_background(self: Box<Self>) {}
}

impl beamlink_host::terminal::DaemonLauncher for FakeLauncher {
    fn launch(
        &self,
        state_directory: &Path,
        socket_path: &Path,
    ) -> Result<Box<dyn LaunchedDaemon>, RuntimeError> {
        lock(&self.launches).push((state_directory.to_path_buf(), socket_path.to_path_buf()));
        if let Some(status) = self.dies_with {
            return Ok(Box::new(FakeDaemon(Some(status))));
        }
        let fake = self.fake.clone();
        let socket = socket_path.to_path_buf();
        let delay = self.bind_delay;
        thread::spawn(move || {
            thread::sleep(delay);
            fake.listen(&socket);
        });
        Ok(Box::new(FakeDaemon(None)))
    }
}

/// 런처 없이 이미 떠 있는 소켓에만 붙는 데몬 링크.
pub fn socket_connector(dir: &ShortTempDir) -> DaemonSocketConnector {
    DaemonSocketConnector {
        state_directory: dir.path().to_path_buf(),
        socket_path: dir.socket(),
        socket_timeout: Duration::from_secs(2),
        legacy_agent: None,
        launcher: Box::new(FakeLauncher {
            dies_with: Some(1),
            ..FakeLauncher::default()
        }),
    }
}

// MARK: - 기록 전송

#[derive(Default)]
struct TransportState {
    control: Vec<ControlMessage>,
    frames: Vec<TerminalStreamFrame>,
    opened: usize,
    in_flight: usize,
    /// 원시 sync 를 보낸 순간 미송신이 이만큼 된다(뒤따르는 그림이 상한을 넘는 상황).
    fill_after_sync: Option<usize>,
    open: bool,
    frames_before_open: usize,
}

/// 브리지 전송 기록. `open_delay` 가 있으면 열기가 그만큼 걸리고, 열리기 전 프레임은 실패한다
/// (QUIC 스트림처럼).
pub struct RecordingTransport {
    state: Mutex<TransportState>,
    open_delay: Option<Duration>,
    fail_open: Option<String>,
}

impl RecordingTransport {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(TransportState {
                open: true,
                ..TransportState::default()
            }),
            open_delay: None,
            fail_open: None,
        })
    }

    pub fn slow_opening(delay: Duration) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(TransportState::default()),
            open_delay: Some(delay),
            fail_open: None,
        })
    }

    pub fn failing_open(message: &str) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(TransportState::default()),
            open_delay: None,
            fail_open: Some(message.to_string()),
        })
    }

    pub fn control(&self) -> Vec<ControlMessage> {
        lock(&self.state).control.clone()
    }

    pub fn frames(&self) -> Vec<TerminalStreamFrame> {
        lock(&self.state).frames.clone()
    }

    pub fn frames_for(&self, terminal_id: &str) -> Vec<TerminalStreamFrame> {
        self.frames()
            .into_iter()
            .filter(|frame| frame.terminal_id() == terminal_id)
            .collect()
    }

    pub fn opened(&self) -> usize {
        lock(&self.state).opened
    }

    pub fn frames_before_open(&self) -> usize {
        lock(&self.state).frames_before_open
    }

    pub fn set_in_flight(&self, bytes: usize) {
        lock(&self.state).in_flight = bytes;
    }

    pub fn fill_after_sync(&self, bytes: usize) {
        lock(&self.state).fill_after_sync = Some(bytes);
    }

    /// TERMINAL_EVENT 본문 중 `type` 이 `event_type` 인 것.
    pub fn events_of(&self, event_type: &str) -> Vec<Json> {
        self.control()
            .iter()
            .filter(|message| message.message_type == ControlMessageType::TerminalEvent)
            .filter_map(|message| parse_json(message.terminal_payload.as_deref()?.as_bytes()).ok())
            .filter(|json| json.get("type").and_then(Json::as_str) == Some(event_type))
            .collect()
    }

    /// `request_id` 의 응답 봉투(원문).
    pub fn response_text(&self, request_id: Uuid) -> Option<String> {
        self.control()
            .into_iter()
            .find(|message| {
                message.message_type == ControlMessageType::TerminalResponse
                    && message.request_id == Some(request_id)
            })
            .and_then(|message| message.terminal_payload)
    }
}

impl TerminalSessionTransport for RecordingTransport {
    fn send_control(&self, message: &ControlMessage) -> Result<(), String> {
        lock(&self.state).control.push(message.clone());
        Ok(())
    }

    fn open_terminal_frame_stream(&self) -> Result<(), String> {
        if let Some(message) = &self.fail_open {
            return Err(message.clone());
        }
        if let Some(delay) = self.open_delay {
            thread::sleep(delay);
        }
        let mut state = lock(&self.state);
        state.open = true;
        state.opened += 1;
        Ok(())
    }

    fn send_terminal_frame(&self, frame: &TerminalStreamFrame) -> Result<(), String> {
        let mut state = lock(&self.state);
        if !state.open {
            state.frames_before_open += 1;
            return Err("terminal stream is not open".into());
        }
        state.frames.push(frame.clone());
        if let (Some(bytes), Some(1 | 4)) = (state.fill_after_sync, frame.payload.first()) {
            state.in_flight = bytes;
        }
        Ok(())
    }

    fn terminal_frame_bytes_in_flight(&self) -> usize {
        lock(&self.state).in_flight
    }
}

// MARK: - QUIC 서버 대역(채널 시험)

#[derive(Default)]
struct ServerState {
    control: Vec<ControlMessage>,
    frames: Vec<TerminalStreamFrame>,
    ready: bool,
    opens: usize,
    tags: usize,
}

/// [`beamlink_host::terminal::TerminalStreamTransport`] 기록 구현.
#[derive(Default)]
pub struct RecordingStreamServer {
    state: Mutex<ServerState>,
}

impl RecordingStreamServer {
    pub fn control(&self) -> Vec<ControlMessage> {
        lock(&self.state).control.clone()
    }

    pub fn frames(&self) -> Vec<TerminalStreamFrame> {
        lock(&self.state).frames.clone()
    }

    pub fn opens_and_tags(&self) -> (usize, usize) {
        let state = lock(&self.state);
        (state.opens, state.tags)
    }

    pub fn response_text(&self, request_id: Uuid) -> Option<String> {
        self.control()
            .into_iter()
            .find(|message| {
                message.message_type == ControlMessageType::TerminalResponse
                    && message.request_id == Some(request_id)
            })
            .and_then(|message| message.terminal_payload)
    }

    pub fn reply(&self, request_id: Uuid) -> Option<Json> {
        let mut reply = None;
        wait_for(Duration::from_secs(10), || {
            reply = self.response_text(request_id);
            reply.is_some()
        });
        reply.map(|text| parse_json(text.as_bytes()).expect("envelope json"))
    }
}

impl beamlink_host::terminal::TerminalStreamTransport for RecordingStreamServer {
    fn send_control(&self, message: &ControlMessage) -> Result<(), beamlink_quic::TransportError> {
        lock(&self.state).control.push(message.clone());
        Ok(())
    }

    fn open_terminal_stream(&self) -> Result<(), beamlink_quic::TransportError> {
        let mut state = lock(&self.state);
        state.opens += 1;
        state.ready = true;
        Ok(())
    }

    fn is_terminal_stream_ready(&self) -> bool {
        lock(&self.state).ready
    }

    fn send_terminal_channel_tag(&self) -> Result<(), beamlink_quic::TransportError> {
        lock(&self.state).tags += 1;
        Ok(())
    }

    fn send_terminal_frame(
        &self,
        frame: &TerminalStreamFrame,
    ) -> Result<(), beamlink_quic::TransportError> {
        lock(&self.state).frames.push(frame.clone());
        Ok(())
    }

    fn terminal_frame_bytes_in_flight(&self) -> usize {
        0
    }
}

// MARK: - 리그

pub fn quiet_diagnostics() -> RuntimeDiagnostics {
    Arc::new(|_| {})
}

pub fn bridge_config(home: &str) -> BridgeConfig {
    BridgeConfig {
        home_directory: home.to_string(),
        clock: Arc::new(SystemClock::new()) as Arc<dyn Clock>,
        drain_poll_interval: Duration::from_millis(20),
        diagnostics: quiet_diagnostics(),
        gui_socket: None,
        app_calls: None,
        web_urls: Default::default(),
    }
}

/// 임시 소켓의 가짜 런타임 + 감독자(데몬 모드) + 브리지 + 기록 전송.
pub struct BridgeRig {
    pub dir: ShortTempDir,
    pub fake: FakeRuntime,
    pub supervisor: Arc<RuntimeSupervisor>,
    pub bridge: TerminalBridge,
    pub transport: Arc<RecordingTransport>,
}

impl BridgeRig {
    pub fn new(label: &str) -> Self {
        Self::build(
            label,
            FakeRuntime::new(),
            RecordingTransport::new(),
            None,
            true,
        )
    }

    pub fn build(
        label: &str,
        fake: FakeRuntime,
        transport: Arc<RecordingTransport>,
        tools: Option<Arc<dyn TerminalHostTools>>,
        bind: bool,
    ) -> Self {
        let dir = ShortTempDir::new(label);
        fake.listen(&dir.socket());
        let supervisor = Arc::new(RuntimeSupervisor::new(
            vec![Box::new(socket_connector(&dir))],
            Duration::from_secs(5),
            quiet_diagnostics(),
        ));
        let bridge =
            TerminalBridge::new(Arc::clone(&supervisor), tools, bridge_config("/Users/demo"));
        let connections_before = fake.connections();
        supervisor
            .start()
            .expect("supervisor connects to the fake runtime");
        // connect 는 accept 보다 먼저 끝난다 — 가짜 런타임이 이 연결을 받을 때까지 기다려야
        // `emit_event`·`emit_delta` 가 이 연결로 간다.
        assert!(
            wait_for(Duration::from_secs(5), || fake.connections()
                > connections_before),
            "fake runtime never accepted the supervisor link"
        );
        if bind {
            bridge.session_started(transport.clone());
        }
        Self {
            dir,
            fake,
            supervisor,
            bridge,
            transport,
        }
    }

    /// TERMINAL_REQUEST 하나를 보내고 같은 id 의 봉투를 기다린다.
    pub fn command(&self, payload: &str) -> Option<Json> {
        self.command_on(payload, None)
    }

    pub fn command_on(&self, payload: &str, generation: Option<u64>) -> Option<Json> {
        let request_id = self.send(payload, generation);
        self.reply(request_id)
    }

    pub fn send(&self, payload: &str, generation: Option<u64>) -> Uuid {
        let request_id = next_request_id();
        let message = terminal_request(request_id, payload);
        match generation {
            Some(generation) => self.bridge.handle_arrived_on(message, generation),
            None => self.bridge.handle(message),
        }
        request_id
    }

    pub fn reply(&self, request_id: Uuid) -> Option<Json> {
        let mut reply = None;
        wait_for(Duration::from_secs(10), || {
            reply = self.transport.response_text(request_id);
            reply.is_some()
        });
        reply.map(|text| parse_json(text.as_bytes()).expect("envelope json"))
    }

    /// `terminal.create` → 새 터미널 id.
    pub fn create(&self, cwd: &str) -> String {
        let created = self
            .command(&format!(r#"{{"type":"terminal.create","cwd":"{cwd}"}}"#))
            .expect("create answered");
        assert_eq!(created.get("ok"), Some(&Json::Bool(true)), "{created:?}");
        created
            .get("data")
            .and_then(|data| data.get("terminal"))
            .and_then(|terminal| terminal.get("terminalId"))
            .and_then(Json::as_str)
            .expect("terminal id")
            .to_string()
    }

    pub fn stream_start(&self) {
        self.bridge
            .handle(ControlMessage::new(ControlMessageType::TerminalStreamStart));
    }
}

// MARK: - 가짜 gui.sock(원격 워크스페이스 모드)

/// 런타임 `encode_raw_payload` 와 같은 레이아웃: kind, u16 LE id 길이, id, u16 LE cols, u16 LE rows, 바이트.
pub fn raw_payload(kind: u8, id: &str, cols: u16, rows: u16, bytes: &[u8]) -> Vec<u8> {
    let mut out = vec![kind];
    out.extend_from_slice(&(id.len() as u16).to_le_bytes());
    out.extend_from_slice(id.as_bytes());
    out.extend_from_slice(&cols.to_le_bytes());
    out.extend_from_slice(&rows.to_le_bytes());
    out.extend_from_slice(bytes);
    out
}

/// 가짜 gui.sock: 받은 요청을 기록하고, `terminal.stream.open` 이면 원시 sync·출력과 이벤트를 먼저 보낸 뒤 답한다.
/// 다른 요청은 `{"via":"gui","command":…}` 로 답한다.
#[derive(Clone, Default)]
pub struct FakeGui {
    pub requests: Arc<Mutex<Vec<Json>>>,
    pub accepted: Arc<std::sync::atomic::AtomicUsize>,
    pub closed: Arc<std::sync::atomic::AtomicUsize>,
    /// 마지막으로 붙은 클라이언트에 보내는 쪽(`emit_raw`).
    pub latest: Arc<Mutex<Option<UnixStream>>>,
}

impl FakeGui {
    pub fn listen(&self, socket: &Path) {
        let listener = UnixListener::bind(socket).expect("bind fake gui socket");
        let gui = self.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { return };
                gui.accepted.fetch_add(1, Ordering::SeqCst);
                let serving = gui.clone();
                thread::spawn(move || serving.serve(stream));
            }
        });
    }

    /// 런타임이 원시 레코드 하나를 보낸 것처럼(마지막 클라이언트로).
    pub fn emit_raw(&self, kind: u8, terminal: &str, bytes: &[u8]) {
        if let Some(writer) = lock(&self.latest).as_mut() {
            let frame = encode_message(
                MessageType::TerminalRaw.as_byte(),
                &raw_payload(kind, terminal, 0, 0, bytes),
            )
            .expect("frame");
            let _ = writer.write_all(&frame);
        }
    }

    fn serve(&self, stream: UnixStream) {
        let mut reader = stream.try_clone().expect("clone");
        *lock(&self.latest) = stream.try_clone().ok();
        let mut writer = stream;
        let mut decoder = FrameDecoder::default();
        let mut buffer = vec![0u8; 16 * 1024];
        loop {
            let count = match reader.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(count) => count,
            };
            let Ok(messages) = decoder.feed(&buffer[..count]) else {
                break;
            };
            for message in messages {
                let request = parse_json(&message.payload).expect("request json");
                lock(&self.requests).push(request.clone());
                self.answer(&request, &mut writer);
            }
        }
        self.closed.fetch_add(1, Ordering::SeqCst);
    }

    fn answer(&self, request: &Json, writer: &mut UnixStream) {
        let id = request.get("id").and_then(Json::integer).unwrap_or(-1);
        let kind = request
            .get("type")
            .and_then(Json::as_str)
            .unwrap_or_default();
        let terminal = request
            .get("terminalId")
            .and_then(Json::as_str)
            .unwrap_or_default()
            .to_string();
        let mut send = |message_type: MessageType, payload: &[u8]| {
            let frame = encode_message(message_type.as_byte(), payload).expect("frame");
            let _ = writer.write_all(&frame);
        };
        if kind == "terminal.stream.open" {
            send(
                MessageType::TerminalRaw,
                &raw_payload(1, &terminal, 80, 24, b"\x1b[2Jhello"),
            );
            send(
                MessageType::TerminalRaw,
                &raw_payload(2, &terminal, 0, 0, b" world"),
            );
            send(
                MessageType::EventJson,
                format!(r#"{{"type":"agent.status","terminalId":"{terminal}","from":"gui"}}"#)
                    .as_bytes(),
            );
        }
        // 스트림 열기 답에는 런타임처럼 그림 세대를 싣는다(재동기 시험의 keepImages).
        let extra = if kind == "terminal.stream.open" {
            r#","imageGeneration":7"#
        } else {
            ""
        };
        let body = format!(
            r#"{{"type":"response","id":{id},"ok":true,"data":{{"via":"gui","command":"{kind}"{extra}}}}}"#
        );
        send(MessageType::ControlJson, body.as_bytes());
    }

    pub fn commands(&self) -> Vec<String> {
        lock(&self.requests)
            .iter()
            .filter_map(|request| {
                request
                    .get("type")
                    .and_then(Json::as_str)
                    .map(str::to_string)
            })
            .collect()
    }
}

/// 시험마다 다른 상관 id.
pub fn next_request_id() -> Uuid {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    Uuid::from_u128(
        0x5EED_0000_0000_0000_0000_0000_0000_0000
            | u128::from(NEXT.fetch_add(1, Ordering::Relaxed)),
    )
}

pub fn terminal_request(request_id: Uuid, payload: &str) -> ControlMessage {
    let mut message = ControlMessage::new(ControlMessageType::TerminalRequest);
    message.request_id = Some(request_id);
    message.terminal_payload = Some(payload.to_string());
    message.validated().expect("valid terminal request")
}

pub fn is_ok(envelope: &Option<Json>) -> bool {
    envelope.as_ref().and_then(|json| json.get("ok")) == Some(&Json::Bool(true))
}

pub fn error_code(envelope: &Option<Json>) -> Option<String> {
    envelope
        .as_ref()?
        .get("error")?
        .get("code")?
        .as_str()
        .map(str::to_string)
}
