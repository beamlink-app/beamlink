//! 터미널 런타임 gui.sock(BLT1) 클라이언트(Swift
//! `WorkspaceRuntimeClient`). 제어는 `terminal.*` 요청(0x01 control JSON, id 상관), 화면은 원시
//! 스트림(0x04: 상태 sync → 출력 → 리사이즈), 런타임 이벤트는 0x05.
//!
//! 잠금 순서: 호출자(웹 서버 등) 잠금 → 이 클라이언트 잠금. 읽기 스레드는 이 잠금을 놓은 뒤에만
//! 콜백을 부른다(콜백이 호출자 잠금을 잡아도 교착이 없다). 워크스페이스용 어댑터는 BLT1 단위.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use beamlink_protocol::{Json, parse_json};
use blt_ipc::{FrameDecoder, MAX_PAYLOAD_BYTES, MessageType, TYPE_CONTROL_JSON, encode_message};

/// 기본 요청 시한(Swift `timeout: 20`).
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(20);
/// 시한 검사 간격.
const REAP_EVERY: Duration = Duration::from_millis(250);

/// 터미널 하나의 원시 스트림 사건(PTY 순서).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamEvent {
    /// 전체 상태: 에뮬레이터를 비우고 크기를 맞춘 뒤 넣는다.
    Sync {
        cols: u16,
        rows: u16,
        vt: Vec<u8>,
    },
    /// `Sync` 인데 그림은 보내지 않았다 — 미러가 가진 그림을 새 에뮬레이터에 다시 놓는다(원격 재동기, 레코드 종류 4).
    SyncKeepImages {
        cols: u16,
        rows: u16,
        vt: Vec<u8>,
    },
    Output(Vec<u8>),
    Resize {
        cols: u16,
        rows: u16,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientError {
    SocketUnavailable(String),
    Disconnected,
    Timeout(String),
    Runtime { code: String, message: String },
    Malformed(String),
}

pub type Completion = Box<dyn FnOnce(Result<Json, ClientError>) + Send>;

/// 런타임에서 온 것(읽기 스레드에서 불린다).
pub trait Listener: Send + Sync {
    fn stream(&self, terminal_id: &str, event: StreamEvent);
    fn event(&self, event: &Json);
    fn disconnected(&self);
}

struct Pending {
    completion: Completion,
    deadline: Instant,
    kind: String,
}

struct Inner {
    stream: Option<UnixStream>,
    next_id: i64,
    pending: HashMap<i64, Pending>,
    /// 연결마다 올린다 — 끊긴 연결의 읽기 스레드가 새 연결을 건드리지 않게.
    generation: u64,
    listener: Option<Arc<dyn Listener>>,
    closed: bool,
}

#[derive(Clone)]
pub struct GuiClient {
    socket_path: PathBuf,
    inner: Arc<Mutex<Inner>>,
}

/// `<state>/gui.sock`.
pub fn socket_path(state_directory: &Path) -> PathBuf {
    state_directory.join("gui.sock")
}

impl GuiClient {
    pub fn new(state_directory: &Path, listener: Arc<dyn Listener>) -> Self {
        let client = Self {
            socket_path: socket_path(state_directory),
            inner: Arc::new(Mutex::new(Inner {
                stream: None,
                next_id: 1,
                pending: HashMap::new(),
                generation: 0,
                listener: Some(listener),
                closed: false,
            })),
        };
        let reaper = client.clone();
        let _ = std::thread::Builder::new()
            .name("com.getbeamlink.gui-client.reap".into())
            .spawn(move || reaper.reap_loop());
        client
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 이미 붙어 있으면 그대로. 소켓이 없거나 못 붙으면 SocketUnavailable.
    pub fn connect(&self) -> Result<(), ClientError> {
        let mut inner = self.lock();
        if inner.stream.is_some() {
            return Ok(());
        }
        let stream = UnixStream::connect(&self.socket_path)
            .map_err(|_| ClientError::SocketUnavailable(self.socket_path.display().to_string()))?;
        let reader = stream
            .try_clone()
            .map_err(|_| ClientError::SocketUnavailable(self.socket_path.display().to_string()))?;
        inner.generation += 1;
        let generation = inner.generation;
        inner.stream = Some(stream);
        drop(inner);
        let client = self.clone();
        let _ = std::thread::Builder::new()
            .name("com.getbeamlink.gui-client.read".into())
            .spawn(move || client.read_loop(reader, generation));
        Ok(())
    }

    /// 영구 정지: 끊고, 이후 콜백·시한 검사를 멈춘다.
    pub fn close(&self) {
        let failed = {
            let mut inner = self.lock();
            inner.closed = true;
            inner.listener = None;
            if let Some(stream) = inner.stream.take() {
                let _ = stream.shutdown(std::net::Shutdown::Both);
            }
            inner.generation += 1;
            inner
                .pending
                .drain()
                .map(|(_, p)| p.completion)
                .collect::<Vec<_>>()
        };
        fail_all(failed);
    }

    /// 요청 하나. 응답 `data`(없으면 빈 객체)나 오류가 `completion` 으로 온다.
    pub fn send(&self, kind: &str, fields: Vec<(String, Json)>, completion: Completion) {
        self.send_with_timeout(kind, fields, DEFAULT_TIMEOUT, completion);
    }

    pub fn send_with_timeout(
        &self,
        kind: &str,
        fields: Vec<(String, Json)>,
        timeout: Duration,
        completion: Completion,
    ) {
        let mut inner = self.lock();
        if inner.stream.is_none() {
            drop(inner);
            return fail_later(completion, ClientError::Disconnected);
        }
        let id = inner.next_id;
        inner.next_id += 1;
        let mut body = fields;
        body.push(("id".into(), Json::Number(id.to_string())));
        body.push(("type".into(), Json::String(kind.into())));
        let Ok(frame) = encode_message(
            TYPE_CONTROL_JSON,
            Json::Object(body).to_compact_string().as_bytes(),
        ) else {
            drop(inner);
            return fail_later(
                completion,
                ClientError::Malformed(format!("unencodable {kind}")),
            );
        };
        let written = inner
            .stream
            .as_ref()
            .is_some_and(|mut stream| stream.write_all(&frame).is_ok());
        if !written {
            // 이 요청도 대기 요청과 함께 실패, 끊김 알림은 그 뒤(Swift 순서).
            let mut failed = vec![completion];
            failed.extend(self.drop_locked(&mut inner));
            drop(inner);
            fail_all_completions(failed);
            return;
        }
        inner.pending.insert(
            id,
            Pending {
                completion,
                deadline: Instant::now() + timeout,
                kind: kind.into(),
            },
        );
    }

    /// 결과를 기다리지 않는 키 입력(한 연결 안에서 순서 유지).
    pub fn write(&self, terminal_id: &str, bytes: &[u8]) {
        let (kind, fields) = write_request(terminal_id, bytes);
        self.send(kind, fields, Box::new(|_| {}));
    }

    fn read_loop(&self, mut reader: UnixStream, generation: u64) {
        let mut decoder = FrameDecoder::new(MAX_PAYLOAD_BYTES as u32);
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            let read = reader.read(&mut buffer);
            let data = match read {
                Ok(0) | Err(_) => break,
                Ok(n) => &buffer[..n],
            };
            let Ok(messages) = decoder.feed(data) else {
                break;
            };
            for message in messages {
                if !self.dispatch(message.message_type, &message.payload, generation) {
                    return;
                }
            }
        }
        let failed = self.drop_connection(Some(generation));
        fail_all(failed);
    }

    /// 메시지 하나. 이 연결이 이미 끝났으면 false.
    fn dispatch(&self, kind: MessageType, payload: &[u8], generation: u64) -> bool {
        let (listener, completion) = {
            let mut inner = self.lock();
            if inner.generation != generation {
                return false;
            }
            let completion = match kind {
                MessageType::ControlJson => parse_json(payload).ok().and_then(|body| {
                    let id = body.get("id")?.integer()? as i64;
                    inner.pending.remove(&id).map(|p| (p.completion, body))
                }),
                _ => None,
            };
            (inner.listener.clone(), completion)
        };
        match kind {
            MessageType::ControlJson => {
                if let Some((completion, body)) = completion {
                    completion(response_result(&body));
                }
            }
            MessageType::EventJson => {
                if let (Some(listener), Ok(event)) = (listener, parse_json(payload)) {
                    listener.event(&event);
                }
            }
            MessageType::TerminalRaw => {
                if let (Some(listener), Some((id, event))) = (listener, decode_raw(payload)) {
                    listener.stream(&id, event);
                }
            }
            MessageType::TerminalFrame | MessageType::TerminalSnapshot => {}
        }
        true
    }

    /// 끊고 대기 요청을 돌려준다. `generation` 이 주어지면 그 연결일 때만.
    fn drop_connection(&self, generation: Option<u64>) -> Vec<Completion> {
        let mut inner = self.lock();
        if generation.is_some_and(|g| g != inner.generation) || inner.stream.is_none() {
            return Vec::new();
        }
        self.drop_locked(&mut inner)
    }

    fn drop_locked(&self, inner: &mut Inner) -> Vec<Completion> {
        if let Some(stream) = inner.stream.take() {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
        inner.generation += 1;
        let failed: Vec<Completion> = inner.pending.drain().map(|(_, p)| p.completion).collect();
        if let Some(listener) = inner.listener.clone() {
            // 콜백은 잠금 밖에서: 끊김 알림은 대기 요청 실패 뒤(Swift 순서).
            let notify: Completion = Box::new(move |_| listener.disconnected());
            let mut all = failed;
            all.push(notify);
            return all;
        }
        failed
    }

    fn reap_loop(&self) {
        loop {
            std::thread::sleep(REAP_EVERY);
            let expired: Vec<(Completion, String)> = {
                let mut inner = self.lock();
                if inner.closed {
                    return;
                }
                let now = Instant::now();
                let ids: Vec<i64> = inner
                    .pending
                    .iter()
                    .filter(|(_, p)| p.deadline <= now)
                    .map(|(id, _)| *id)
                    .collect();
                ids.into_iter()
                    .filter_map(|id| inner.pending.remove(&id))
                    .map(|p| (p.completion, p.kind))
                    .collect()
            };
            for (completion, kind) in expired {
                completion(Err(ClientError::Timeout(kind)));
            }
        }
    }
}

/// `terminal.write` 요청(로컬·원격 공통).
pub(crate) fn write_request(
    terminal_id: &str,
    bytes: &[u8],
) -> (&'static str, Vec<(String, Json)>) {
    (
        "terminal.write",
        vec![
            ("terminalId".into(), Json::String(terminal_id.into())),
            ("bytesB64".into(), Json::String(STANDARD.encode(bytes))),
        ],
    )
}

/*
 * 크기 주도권
 *
 * 변경 전 정책 - 새 세션은 늘 100×30 으로 만들어지고, 페인 크기가 달라도 런타임에 알리지 않아 화면이
 *   페인보다 작거나 컸다.
 * 변경 후 정책 - 페인 크기에서 잰 칸 수가 바뀌면 그 터미널의 컨트롤이 되겠다고 알린다: 처음에는
 *   `terminal.attach {mode:"control", takeover:true, cols, rows}`, 그 뒤에는 `terminal.resize`. 실패하면
 *   요청을 버리고 오류 배너.
 * 변경 이유 - 현행 Swift `drive` 와 같은 규칙(다른 기기가 주도하던 세션을 이 Mac 이 넘겨받는다).
 * 영향 범위 - 그 터미널의 크기만. 성공 뒤 화면은 런타임이 보내는 resize 마커로 다시 그려진다.
 * 칸 픽셀을 알면 선택 필드 `cellWidthPx`·`cellHeightPx` 를 함께 보낸다 —
 * 런타임이 PTY 픽셀 크기·kitty 그림 크기에 쓴다. 옛 런타임은 모르는 필드를 무시한다.
 * (원격 머신) 요청 생성은 로컬·원격이 이 함수를 같이 쓴다([`RuntimeLink::attach_control`]).
 */
pub(crate) fn attach_request(
    terminal_id: &str,
    cols: u16,
    rows: u16,
    cell_px: Option<(u32, u32)>,
) -> (&'static str, Vec<(String, Json)>) {
    let mut fields = vec![
        ("terminalId".into(), Json::String(terminal_id.into())),
        ("mode".into(), Json::String("control".into())),
        ("takeover".into(), Json::Bool(true)),
        ("cols".into(), Json::Number(cols.to_string())),
        ("rows".into(), Json::Number(rows.to_string())),
    ];
    push_cell_pixels(&mut fields, cell_px);
    ("terminal.attach", fields)
}

/// `terminal.resize` 요청(로컬·원격 공통).
pub(crate) fn resize_request(
    terminal_id: &str,
    cols: u16,
    rows: u16,
    cell_px: Option<(u32, u32)>,
) -> (&'static str, Vec<(String, Json)>) {
    let mut fields = vec![
        ("terminalId".into(), Json::String(terminal_id.into())),
        ("cols".into(), Json::Number(cols.to_string())),
        ("rows".into(), Json::Number(rows.to_string())),
    ];
    push_cell_pixels(&mut fields, cell_px);
    ("terminal.resize", fields)
}

/*
 * 런타임 연결 표면
 *
 * 변경 전 정책 - 워크스페이스 세션 공급(SessionFeed)은 이 Mac 의 gui.sock 클라이언트(GuiClient)에 직접 묶였다.
 * 변경 후 정책 - 세션 공급이 쓰는 표면(연결·요청·닫기 + 입력·attach·크기)을 trait 하나로 둔다. 입력·attach·
 *   크기는 같은 요청 함수로 만든 `send` 라서 구현은 연결·요청·닫기 셋만 하면 된다. GuiClient 의 동작·바이트는
 *   그대로다.
 * 변경 이유 - 원격 머신(다른 Mac 의 런타임)을 같은 세션 공급 경로로 붙이기 위해서(docs/remote-machines).
 * 영향 범위 - SessionFeed 의 클라이언트 타입만. 웹 브리지·푸시는 GuiClient 를 그대로 쓴다.
 */
pub trait RuntimeLink: Send + Sync {
    fn connect(&self) -> Result<(), ClientError>;
    fn send_with_timeout(
        &self,
        kind: &str,
        fields: Vec<(String, Json)>,
        timeout: Duration,
        completion: Completion,
    );
    /// 영구 정지(이후 콜백 없음).
    fn close(&self);

    fn send(&self, kind: &str, fields: Vec<(String, Json)>, completion: Completion) {
        self.send_with_timeout(kind, fields, DEFAULT_TIMEOUT, completion);
    }

    fn write(&self, terminal_id: &str, bytes: &[u8]) {
        let (kind, fields) = write_request(terminal_id, bytes);
        self.send(kind, fields, Box::new(|_| {}));
    }

    fn attach_control(
        &self,
        terminal_id: &str,
        cols: u16,
        rows: u16,
        cell_px: Option<(u32, u32)>,
        completion: Completion,
    ) {
        let (kind, fields) = attach_request(terminal_id, cols, rows, cell_px);
        self.send(kind, fields, completion);
    }

    fn resize(
        &self,
        terminal_id: &str,
        cols: u16,
        rows: u16,
        cell_px: Option<(u32, u32)>,
        completion: Completion,
    ) {
        let (kind, fields) = resize_request(terminal_id, cols, rows, cell_px);
        self.send(kind, fields, completion);
    }
}

impl RuntimeLink for GuiClient {
    fn connect(&self) -> Result<(), ClientError> {
        GuiClient::connect(self)
    }

    fn send_with_timeout(
        &self,
        kind: &str,
        fields: Vec<(String, Json)>,
        timeout: Duration,
        completion: Completion,
    ) {
        GuiClient::send_with_timeout(self, kind, fields, timeout, completion);
    }

    fn close(&self) {
        GuiClient::close(self);
    }
}

/// attach·resize 의 선택 필드(칸 하나의 기기 픽셀). 없으면 아무것도 더하지 않는다(런타임 값 유지).
fn push_cell_pixels(fields: &mut Vec<(String, Json)>, cell_px: Option<(u32, u32)>) {
    if let Some((width, height)) = cell_px {
        fields.push(("cellWidthPx".into(), Json::Number(width.to_string())));
        fields.push(("cellHeightPx".into(), Json::Number(height.to_string())));
    }
}

fn fail_all(completions: Vec<Completion>) {
    fail_all_completions(completions);
}

/// 실패 콜백은 호출자 스레드에서 부르지 않는다(Swift 는 callbackQueue 에 async 로 넘겼다):
/// 호출자가 자기 잠금을 쥔 채 send·disconnect 하면 콜백이 그 잠금을 다시 잡아 교착한다.
fn fail_all_completions(completions: Vec<Completion>) {
    if completions.is_empty() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("com.getbeamlink.gui-client.fail".into())
        .spawn(move || {
            for completion in completions {
                completion(Err(ClientError::Disconnected));
            }
        });
}

/// 오류 하나를 호출자 밖 스레드에서 알린다(원격 머신 연결도 같은 규칙으로 쓴다).
pub(crate) fn fail_later(completion: Completion, error: ClientError) {
    let _ = std::thread::Builder::new()
        .name("com.getbeamlink.gui-client.fail".into())
        .spawn(move || completion(Err(error)));
}

/// `{"ok":true,"data":{…}}` → data(없거나 객체가 아니면 빈 객체), 아니면 runtime 오류.
/// 원격 머신의 TERMINAL_RESPONSE 봉투도 같은 형식이라 함께 쓴다.
pub(crate) fn response_result(body: &Json) -> Result<Json, ClientError> {
    if matches!(body.get("ok"), Some(Json::Bool(true))) {
        return Ok(match body.get("data") {
            Some(data @ Json::Object(_)) => data.clone(),
            _ => Json::Object(Vec::new()),
        });
    }
    let error = body.get("error");
    let text = |key| {
        error
            .and_then(|e| e.get(key))
            .and_then(Json::as_str)
            .map(str::to_string)
    };
    Err(ClientError::Runtime {
        code: text("code").unwrap_or_else(|| "UNKNOWN".into()),
        message: text("message").unwrap_or_default(),
    })
}

/// 런타임 `encode_raw_payload`(gui.rs) 의 역: kind u8, id(u16 LE 길이 + UTF-8), cols u16 LE,
/// rows u16 LE, 바이트.
pub fn decode_raw(payload: &[u8]) -> Option<(String, StreamEvent)> {
    let id_len = usize::from(u16::from_le_bytes([*payload.get(1)?, *payload.get(2)?]));
    let header_end = 3 + id_len + 4;
    if payload.len() < header_end {
        return None;
    }
    let id = std::str::from_utf8(&payload[3..3 + id_len])
        .ok()?
        .to_string();
    let cols = u16::from_le_bytes([payload[3 + id_len], payload[4 + id_len]]);
    let rows = u16::from_le_bytes([payload[5 + id_len], payload[6 + id_len]]);
    let body = payload[header_end..].to_vec();
    let event = match payload[0] {
        1 => StreamEvent::Sync {
            cols,
            rows,
            vt: body,
        },
        2 => StreamEvent::Output(body),
        3 => StreamEvent::Resize { cols, rows },
        4 => StreamEvent::SyncKeepImages {
            cols,
            rows,
            vt: body,
        },
        _ => return None,
    };
    Some((id, event))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_payload_matches_runtime_layout() {
        // gui.rs raw_payload_layout_is_stable 와 같은 레이아웃: kind, u16 LE id 길이, id, cols, rows.
        let payload = [1, 3, 0, b'w', b'_', b'1', 80, 0, 24, 0, b'x', b'y'];
        assert_eq!(
            decode_raw(&payload),
            Some((
                "w_1".into(),
                StreamEvent::Sync {
                    cols: 80,
                    rows: 24,
                    vt: b"xy".to_vec()
                }
            ))
        );
        assert_eq!(
            decode_raw(&[3, 1, 0, b'a', 0x2C, 0x01, 0x10, 0]),
            Some((
                "a".into(),
                StreamEvent::Resize {
                    cols: 300,
                    rows: 16
                }
            ))
        );
        // 종류 4: 그림 유지 sync(런타임 RAW_KIND_SYNC_KEEP_IMAGES).
        assert_eq!(
            decode_raw(&[4, 1, 0, b'a', 80, 0, 24, 0, b'v']),
            Some((
                "a".into(),
                StreamEvent::SyncKeepImages {
                    cols: 80,
                    rows: 24,
                    vt: b"v".to_vec()
                }
            ))
        );
        assert_eq!(decode_raw(&[9, 0, 0, 0, 0, 0, 0]), None);
        assert_eq!(decode_raw(&[2, 5, 0, b'a']), None);
    }

    #[test]
    fn responses_map_to_data_or_runtime_error() {
        let ok = parse_json(br#"{"id":1,"ok":true,"data":{"a":1}}"#).unwrap();
        assert_eq!(
            response_result(&ok)
                .unwrap()
                .get("a")
                .and_then(Json::integer),
            Some(1)
        );
        let bare = parse_json(br#"{"id":1,"ok":true}"#).unwrap();
        assert_eq!(response_result(&bare), Ok(Json::Object(Vec::new())));
        let err =
            parse_json(br#"{"id":1,"ok":false,"error":{"code":"NOT_FOUND","message":"gone"}}"#)
                .unwrap();
        assert_eq!(
            response_result(&err),
            Err(ClientError::Runtime {
                code: "NOT_FOUND".into(),
                message: "gone".into()
            })
        );
    }
}
