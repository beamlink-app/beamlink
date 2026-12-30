//! 브라우저 소켓 하나 ↔ gui.sock 연결 하나(Swift `WebTerminalBridge`).
//!
//! 세션 상태는 런타임만 갖는다 — 브리지는 번역·팬아웃만. 브라우저로 가는 것은 그 연결의 쓰기
//! 큐([`Outbox`])에 바로 넣어 웹 서버 잠금을 거치지 않는다(gui.sock 콜백이 서버 잠금과 엇갈리지
//! 않게). 런타임이 없거나 끊기면 `{"op":"runtime","state":"unavailable"}` 후 2초마다 다시 붙는다.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use beamlink_protocol::Json;

use super::server::Outbox;
use crate::gui_client::{ClientError, Completion, GuiClient, Listener, StreamEvent};

const RECONNECT_AFTER: Duration = Duration::from_secs(2);
const SNAPSHOT_DEBOUNCE: Duration = Duration::from_millis(120);
/// 세션 이름 상한(런타임 `MAX_LABEL_CHARS`).
const MAX_LABEL_CHARS: usize = 64;
const STATUS_KEYS: [&str; 5] = ["agent", "status", "title", "cwd", "process"];

fn text(value: &str) -> Json {
    Json::String(value.into())
}

fn int(value: i64) -> Json {
    Json::Number(value.to_string())
}

fn object(fields: Vec<(&str, Json)>) -> Json {
    Json::Object(
        fields
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    )
}

fn fields(pairs: Vec<(&str, Json)>) -> Vec<(String, Json)> {
    pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

/// Swift `WebTerminalBridge.describe` — 페이지에 보이는 고정 문구.
fn describe(error: &ClientError) -> String {
    match error {
        ClientError::SocketUnavailable(_) => "The terminal runtime is not running.".into(),
        ClientError::Disconnected => "Lost the connection to the terminal runtime.".into(),
        ClientError::Timeout(_) => "The terminal runtime did not answer in time.".into(),
        ClientError::Runtime { message, .. } if !message.is_empty() => message.clone(),
        ClientError::Runtime { .. } => "The terminal runtime refused the request.".into(),
        ClientError::Malformed(_) => "Unexpected reply from the terminal runtime.".into(),
    }
}

/// 상태 다섯 필드(없으면 null).
fn status_fields(status: Option<&Json>) -> Vec<(&'static str, Json)> {
    STATUS_KEYS
        .iter()
        .map(|k| {
            (
                *k,
                status.and_then(|s| s.get(k)).cloned().unwrap_or(Json::Null),
            )
        })
        .collect()
}

/// 터미널 출력 프레임: kind u8(1 sync, 2 output, 3 resize), id 길이 u8, id(UTF-8, 255바이트까지),
/// cols u16 LE, rows u16 LE, 바이트. (gui.sock 원시 페이로드는 id 길이가 u16 이라 다르다.)
pub fn browser_frame(terminal_id: &str, event: &StreamEvent) -> Vec<u8> {
    let id = &terminal_id.as_bytes()[..terminal_id.len().min(255)];
    let (kind, cols, rows, bytes): (u8, u16, u16, &[u8]) = match event {
        // 브라우저는 그림 유지 재동기를 청하지 않는다(로컬 gui.sock 은 keepImages 없이 연다) — 와도 보통 sync 로.
        StreamEvent::Sync { cols, rows, vt } | StreamEvent::SyncKeepImages { cols, rows, vt } => {
            (1, *cols, *rows, vt)
        }
        StreamEvent::Output(bytes) => (2, 0, 0, bytes),
        StreamEvent::Resize { cols, rows } => (3, *cols, *rows, &[]),
    };
    let mut frame = Vec::with_capacity(6 + id.len() + bytes.len());
    frame.push(kind);
    frame.push(id.len() as u8);
    frame.extend_from_slice(id);
    frame.extend_from_slice(&cols.to_le_bytes());
    frame.extend_from_slice(&rows.to_le_bytes());
    frame.extend_from_slice(bytes);
    frame
}

/*
 * 브라우저로 kitty 그림 보내지 않기 (2026-12-16)
 *
 * 변경 전 정책 - 터미널 출력을 바이트 그대로 브라우저로 보냈다. 스트림을 열면 런타임이 화면 속 kitty 그림을
 *   다시 보내는데(그림 있는 세션 10 MB 실측), 웹 연결 상한 8 MiB 를 넘어 열자마자 끊기고 다시 붙으면 또 넘는
 *   고리가 생겼다 — 웹 화면이 2초마다 깜빡이고 입력·스크롤이 안 됐다(app.log 'output backlog over 8 MiB' 27회).
 * 변경 후 정책 - 브라우저로 보내기 전에 APC 시퀀스(`ESC _ … ESC \` 또는 BEL 끝, kitty 그림)를 걸러 낸다. 조각
 *   경계에 걸친 시퀀스는 터미널마다 상태를 이어 받는다. sync 가 오면 그 터미널 상태를 처음으로 돌린다.
 * 변경 이유 - 웹 화면(xterm.js)은 그림을 그리지 않는다 — 받아도 버려지는 수 MB 가 연결을 끊었다.
 * 영향 범위 - 웹 접속 터미널 출력만. 이 Mac·원격 Mac·폰 화면은 그대로.
 */
#[derive(Default, Clone, Copy, PartialEq, Debug)]
enum ApcState {
    #[default]
    Normal,
    /// ESC 를 보았다(다음 바이트로 APC 인지 정한다 — 아직 내보내지 않았다).
    Escape,
    /// APC 안(버린다).
    InApc,
    /// APC 안에서 ESC 를 보았다(`\` 면 끝).
    InApcEscape,
}

/// `bytes` 에서 APC 를 뺀 바이트. `state` 는 다음 조각으로 이어진다.
fn strip_apc(state: &mut ApcState, bytes: &[u8]) -> Vec<u8> {
    const ESC: u8 = 0x1b;
    let mut out = Vec::with_capacity(bytes.len());
    for &b in bytes {
        *state = match *state {
            ApcState::Normal if b == ESC => ApcState::Escape,
            ApcState::Normal => {
                out.push(b);
                ApcState::Normal
            }
            ApcState::Escape if b == b'_' => ApcState::InApc,
            ApcState::Escape if b == ESC => {
                out.push(ESC);
                ApcState::Escape
            }
            ApcState::Escape => {
                out.push(ESC);
                out.push(b);
                ApcState::Normal
            }
            ApcState::InApc if b == ESC => ApcState::InApcEscape,
            ApcState::InApc if b == 0x07 => ApcState::Normal,
            ApcState::InApc => ApcState::InApc,
            ApcState::InApcEscape if b == b'\\' => ApcState::Normal,
            ApcState::InApcEscape if b == ESC => ApcState::InApcEscape,
            ApcState::InApcEscape => ApcState::InApc,
        };
    }
    out
}

#[derive(Default)]
struct State {
    /// 터미널별 APC 거르기 상태(조각 경계에 걸친 그림 시퀀스).
    apc: HashMap<String, ApcState>,
    watched: HashSet<String>,
    controlled: HashSet<String>,
    /// 마지막으로 안 세션 사실(재시작용 cwd·label 등).
    sessions: HashMap<String, Json>,
}

struct Shared {
    client: OnceLock<GuiClient>,
    outbox: Outbox,
    state: Mutex<State>,
    stopped: AtomicBool,
    snapshot_generation: AtomicU64,
    reconnect_generation: AtomicU64,
}

#[derive(Clone)]
pub struct Bridge(Arc<Shared>);

struct Events(std::sync::Weak<Shared>);

impl Listener for Events {
    fn stream(&self, terminal_id: &str, event: StreamEvent) {
        if let Some(shared) = self.0.upgrade() {
            Bridge(shared).forward(terminal_id, &event);
        }
    }

    fn event(&self, event: &Json) {
        if let Some(shared) = self.0.upgrade() {
            Bridge(shared).runtime_event(event);
        }
    }

    fn disconnected(&self) {
        if let Some(shared) = self.0.upgrade() {
            Bridge(shared).runtime_lost();
        }
    }
}

impl Bridge {
    pub fn start(state_directory: &Path, outbox: Outbox) -> Self {
        let shared = Arc::new(Shared {
            client: OnceLock::new(),
            outbox,
            state: Mutex::new(State::default()),
            stopped: AtomicBool::new(false),
            snapshot_generation: AtomicU64::new(0),
            reconnect_generation: AtomicU64::new(0),
        });
        let client = GuiClient::new(state_directory, Arc::new(Events(Arc::downgrade(&shared))));
        let _ = shared.client.set(client);
        let bridge = Self(shared);
        // 연결 시도와 첫 스냅샷은 호출자(웹 서버 잠금) 밖에서.
        let starter = bridge.clone();
        let _ = std::thread::Builder::new()
            .name("com.getbeamlink.web.bridge".into())
            .spawn(move || starter.connect());
        bridge
    }

    pub fn stop(&self) {
        self.0.stopped.store(true, Ordering::SeqCst);
        self.0.reconnect_generation.fetch_add(1, Ordering::SeqCst);
        self.0.snapshot_generation.fetch_add(1, Ordering::SeqCst);
        if let Some(client) = self.0.client.get() {
            client.close();
        }
    }

    fn stopped(&self) -> bool {
        self.0.stopped.load(Ordering::SeqCst)
    }

    fn client(&self) -> &GuiClient {
        self.0
            .client
            .get()
            .unwrap_or_else(|| unreachable!("set in start"))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn send_json(&self, value: Json) {
        if !self.stopped() {
            self.0.outbox.send_json(&value.to_compact_string());
        }
    }

    fn connect(&self) {
        if self.stopped() {
            return;
        }
        match self.client().connect() {
            Ok(()) => {
                self.send_json(object(vec![
                    ("op", text("runtime")),
                    ("state", text("connected")),
                ]));
                self.snapshot();
                let watched: Vec<String> = self.state().watched.iter().cloned().collect();
                for id in watched {
                    self.open_stream(&id);
                }
            }
            Err(_) => {
                self.send_json(object(vec![
                    ("op", text("runtime")),
                    ("state", text("unavailable")),
                ]));
                self.schedule_reconnect();
            }
        }
    }

    fn runtime_lost(&self) {
        self.state().controlled.clear();
        self.send_json(object(vec![
            ("op", text("runtime")),
            ("state", text("unavailable")),
        ]));
        self.schedule_reconnect();
    }

    fn schedule_reconnect(&self) {
        if self.stopped() {
            return;
        }
        let generation = self.0.reconnect_generation.fetch_add(1, Ordering::SeqCst) + 1;
        let bridge = self.clone();
        let _ = std::thread::Builder::new()
            .name("com.getbeamlink.web.bridge.reconnect".into())
            .spawn(move || {
                std::thread::sleep(RECONNECT_AFTER);
                if bridge.0.reconnect_generation.load(Ordering::SeqCst) == generation {
                    bridge.connect();
                }
            });
    }

    /// 응답 콜백: rid 가 있을 때만 `{"op":"reply","rid","ok","data"|"error"}`.
    fn reply(
        &self,
        rid: Option<Json>,
        map: impl FnOnce(Json) -> Json + Send + 'static,
    ) -> Completion {
        let bridge = self.clone();
        Box::new(move |result| {
            let Some(rid) = rid else { return };
            let message = match result {
                Ok(data) => object(vec![
                    ("op", text("reply")),
                    ("rid", rid),
                    ("ok", Json::Bool(true)),
                    ("data", map(data)),
                ]),
                Err(error) => object(vec![
                    ("op", text("reply")),
                    ("rid", rid),
                    ("ok", Json::Bool(false)),
                    ("error", text(&describe(&error))),
                ]),
            };
            bridge.send_json(message);
        })
    }

    // ── 브라우저 → 런타임 ──

    /// 인증된 소켓의 메시지 하나. 웹 서버 잠금 안에서 불리지만 잠금이 필요한 일은 하지 않는다.
    pub fn handle(&self, message: &Json) {
        let id = message.get("id").and_then(Json::as_str).map(str::to_string);
        let rid = message.get("rid").cloned();
        let int_field = |key| message.get(key).and_then(Json::integer).map(|v| v as i64);
        match message.get("op").and_then(Json::as_str) {
            Some("ping") => self.send_json(object(vec![("op", text("pong"))])),
            Some("watch") => {
                let Some(id) = id else { return };
                // 이미 보고 있으면 새 화면을 다시 청한다.
                self.state().watched.insert(id.clone());
                self.open_stream(&id);
            }
            Some("unwatch") => {
                let Some(id) = id else { return };
                if self.state().watched.remove(&id) {
                    self.client().send(
                        "terminal.stream.close",
                        fields(vec![("terminalId", text(&id))]),
                        Box::new(|_| {}),
                    );
                }
            }
            Some("input") => {
                let Some(id) = id else { return };
                if let Some(data) = message.get("data").and_then(Json::as_str) {
                    self.client().write(&id, data.as_bytes());
                } else if let Some(bytes) = message
                    .get("b64")
                    .and_then(Json::as_str)
                    .and_then(|b| STANDARD.decode(b).ok())
                {
                    self.client().write(&id, &bytes);
                }
            }
            Some("resize") => {
                let (Some(id), Some(cols), Some(rows)) = (id, int_field("cols"), int_field("rows"))
                else {
                    return;
                };
                if (2..=1000).contains(&cols) && (2..=1000).contains(&rows) {
                    self.drive(&id, cols, rows);
                }
            }
            Some("create") => {
                let mut request = vec![("cols", int(100)), ("rows", int(30))];
                for key in ["cwd", "label"] {
                    if let Some(value) = message
                        .get(key)
                        .and_then(Json::as_str)
                        .filter(|v| !v.is_empty())
                    {
                        request.push((key, text(value)));
                    }
                }
                self.client().send(
                    "terminal.create",
                    fields(request),
                    self.reply(rid, |data| object(vec![("id", text(&created_id(&data)))])),
                );
            }
            /*
             * 세션 이름 변경
             *
             * 변경 전 정책 - 앞뒤 공백을 빼고 80자로 잘라 보냈다(현행 Swift 브리지와 같음). 런타임 상한은 64자라
             *   65~80자는 INVALID_REQUEST 로 실패했고, 성공해도 런타임이 이름 변경 이벤트를 보내지 않아 다른
             *   이벤트가 올 때까지 브라우저 목록에 옛 이름이 남았다.
             * 변경 후 정책 - 런타임 상한(64자)으로 잘라 보내고, 성공하면 스냅샷을 다시 보낸다(0.12초 디바운스).
             *   앱 쪽 이름 변경(`SessionFeed::rename_terminal`)과 같은 규칙.
             * 변경 이유 - 외부 계약이 아닌 결함은 재현하지 않는다. 페이지(app.js)는 바꾸지 않는다 —
             *   입력칸 80자 제한은 그대로라 65~80자는 잘려 저장된다.
             * 영향 범위 - 웹에서 바꾼 세션 이름(폰·Mac 에도 보이는 런타임 라벨)과 스냅샷 한 번.
             */
            Some("rename") => {
                let Some(id) = id else { return };
                let label: String = message
                    .get("label")
                    .and_then(Json::as_str)
                    .unwrap_or("")
                    .trim()
                    .chars()
                    .take(MAX_LABEL_CHARS)
                    .collect();
                let bridge = self.clone();
                let reply = self.reply(rid, |_| Json::Object(Vec::new()));
                self.client().send(
                    "terminal.rename",
                    fields(vec![("terminalId", text(&id)), ("label", text(&label))]),
                    Box::new(move |result| {
                        if result.is_ok() {
                            bridge.schedule_snapshot();
                        }
                        reply(result);
                    }),
                );
            }
            Some("end") => {
                let Some(id) = id else { return };
                self.client().send(
                    "terminal.close",
                    fields(vec![("terminalId", text(&id))]),
                    self.reply(rid, |_| Json::Object(Vec::new())),
                );
            }
            Some("restart") => {
                if let Some(id) = id {
                    self.restart(&id, rid);
                }
            }
            Some("touchScroll") => {
                // 전체 화면 프로그램: 휠로 줄지 화살표로 줄지는 런타임이 안다(폰과 같은 요청).
                let Some(id) = id else { return };
                let Some(direction) = message
                    .get("direction")
                    .and_then(Json::as_str)
                    .filter(|d| *d == "up" || *d == "down")
                else {
                    return;
                };
                let lines = int_field("lines").unwrap_or(1).clamp(1, 128);
                self.client().send(
                    "terminal.touch_scroll",
                    fields(vec![
                        ("terminalId", text(&id)),
                        ("direction", text(direction)),
                        ("lines", int(lines)),
                    ]),
                    self.reply(rid, |_| Json::Object(Vec::new())),
                );
            }
            _ => {}
        }
    }

    fn open_stream(&self, id: &str) {
        let bridge = self.clone();
        let terminal = id.to_string();
        self.client().send(
            "terminal.stream.open",
            fields(vec![("terminalId", text(id))]),
            Box::new(move |result| {
                let Err(error) = result else { return };
                let mut payload = vec![
                    ("op", text("streamError")),
                    ("id", text(&terminal)),
                    ("message", text(&describe(&error))),
                ];
                if let ClientError::Runtime { code, .. } = &error {
                    payload.push(("code", text(code)));
                }
                bridge.send_json(object(payload));
            }),
        );
    }

    /// PTY 크기를 가져간다: 처음엔 control 로 attach, 그다음은 resize.
    fn drive(&self, id: &str, cols: i64, rows: i64) {
        let bridge = self.clone();
        let terminal = id.to_string();
        let size = [("cols", int(cols)), ("rows", int(rows))];
        if self.state().controlled.contains(id) {
            let mut request = vec![("terminalId", text(id))];
            request.extend(size);
            self.client().send(
                "terminal.resize",
                fields(request),
                Box::new(move |result| {
                    if result.is_err() {
                        bridge.state().controlled.remove(&terminal);
                    }
                }),
            );
        } else {
            let mut request = vec![
                ("terminalId", text(id)),
                ("mode", text("control")),
                ("takeover", Json::Bool(true)),
            ];
            request.extend(size);
            self.client().send(
                "terminal.attach",
                fields(request),
                Box::new(move |result| {
                    if result.is_ok() {
                        bridge.state().controlled.insert(terminal);
                    }
                }),
            );
        }
    }

    /// 런타임 재시작을 못 버틴 세션: 같은 폴더·이름으로 새 셸을 열고 옛 세션을 닫는다.
    fn restart(&self, id: &str, rid: Option<Json>) {
        let old = self.state().sessions.get(id).cloned();
        let mut request = vec![("cols", int(100)), ("rows", int(30))];
        let old_text = |key| {
            old.as_ref()
                .and_then(|s| s.get(key))
                .and_then(Json::as_str)
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        };
        if let Some(cwd) = old_text("cwd") {
            request.push(("cwd", text(&cwd)));
        }
        if let Some(label) = old_text("label").filter(|l| l != id) {
            request.push(("label", text(&label)));
        }
        let bridge = self.clone();
        let old_id = id.to_string();
        let reply = self.reply(rid, |data| object(vec![("id", text(&created_id(&data)))]));
        self.client().send(
            "terminal.create",
            fields(request),
            Box::new(move |result| {
                if result.is_ok() {
                    bridge.client().send(
                        "terminal.close",
                        fields(vec![("terminalId", text(&old_id))]),
                        Box::new(|_| {}),
                    );
                    bridge.state().watched.remove(&old_id);
                }
                reply(result);
            }),
        );
    }

    // ── 런타임 → 브라우저 ──

    fn runtime_event(&self, event: &Json) {
        let terminal = event
            .get("terminalId")
            .and_then(Json::as_str)
            .map(str::to_string);
        match event.get("type").and_then(Json::as_str) {
            Some("agent.status") => {
                let Some(id) = terminal else { return };
                {
                    let mut state = self.state();
                    let session = state
                        .sessions
                        .entry(id.clone())
                        .or_insert_with(|| Json::Object(Vec::new()));
                    if let Json::Object(entries) = session {
                        for (key, value) in status_fields(Some(event)) {
                            entries.retain(|(k, _)| k != key);
                            entries.push((key.to_string(), value));
                        }
                    }
                }
                let mut payload = vec![("op", text("status")), ("id", text(&id))];
                payload.extend(status_fields(Some(event)));
                self.send_json(object(payload));
            }
            Some("terminal.stream.ended") => {
                // 뒤처졌거나 런타임이 탭을 버렸다: 새 화면을 다시 청한다.
                if let Some(id) = terminal
                    && self.state().watched.contains(&id)
                {
                    self.open_stream(&id);
                }
            }
            Some("terminal.closed") => {
                if let Some(id) = terminal {
                    let mut state = self.state();
                    state.watched.remove(&id);
                    state.controlled.remove(&id);
                }
                self.schedule_snapshot();
            }
            Some(
                "terminal.created"
                | "terminal.updated"
                | "terminals.restored"
                | "runtime.ready"
                | "workspace.meta.updated",
            ) => self.schedule_snapshot(),
            _ => {}
        }
    }

    fn schedule_snapshot(&self) {
        let generation = self.0.snapshot_generation.fetch_add(1, Ordering::SeqCst) + 1;
        let bridge = self.clone();
        let _ = std::thread::Builder::new()
            .name("com.getbeamlink.web.bridge.snapshot".into())
            .spawn(move || {
                std::thread::sleep(SNAPSHOT_DEBOUNCE);
                if bridge.0.snapshot_generation.load(Ordering::SeqCst) == generation
                    && !bridge.stopped()
                {
                    bridge.snapshot();
                }
            });
    }

    /// 세션 + 에이전트 상태 + 프로젝트 메타를 한 메시지로(list → statuses → meta 직렬).
    fn snapshot(&self) {
        let bridge = self.clone();
        self.client().send(
            "terminal.list",
            Vec::new(),
            Box::new(move |listed| {
                let Ok(list) = listed else { return };
                let next = bridge.clone();
                bridge.client().send(
                    "terminal.statuses",
                    Vec::new(),
                    Box::new(move |statuses| {
                        let last = next.clone();
                        next.client().send(
                            "workspace.meta.get",
                            Vec::new(),
                            Box::new(move |meta| {
                                last.send_snapshot(&list, statuses.ok(), meta.ok())
                            }),
                        );
                    }),
                );
            }),
        );
    }

    fn send_snapshot(&self, list: &Json, statuses: Option<Json>, meta: Option<Json>) {
        let mut by_id: HashMap<String, Json> = HashMap::new();
        if let Some(Json::Array(items)) = statuses.as_ref().and_then(|s| s.get("statuses")) {
            for status in items {
                if let Some(id) = status.get("terminalId").and_then(Json::as_str) {
                    by_id.insert(id.to_string(), status.clone());
                }
            }
        }
        let mut sessions = HashMap::new();
        let mut terminals = Vec::new();
        if let Some(Json::Array(items)) = list.get("terminals") {
            for item in items {
                let Some(id) = item.get("terminalId").and_then(Json::as_str) else {
                    continue;
                };
                let mut session = vec![
                    ("id", text(id)),
                    (
                        "label",
                        text(item.get("label").and_then(Json::as_str).unwrap_or("")),
                    ),
                    (
                        "command",
                        item.get("command").cloned().unwrap_or(Json::Null),
                    ),
                    ("cols", item.get("cols").cloned().unwrap_or(Json::Null)),
                    ("rows", item.get("rows").cloned().unwrap_or(Json::Null)),
                    (
                        "restored",
                        Json::Bool(matches!(
                            item.get("restoredWithoutProcess"),
                            Some(Json::Bool(true))
                        )),
                    ),
                ];
                session.extend(status_fields(by_id.get(id)));
                let session = object(session);
                sessions.insert(id.to_string(), session.clone());
                terminals.push(session);
            }
        }
        self.state().sessions = sessions;
        let meta = meta
            .as_ref()
            .and_then(|m| m.get("meta"))
            .filter(|m| !matches!(m, Json::Null))
            .cloned()
            .unwrap_or(Json::Null);
        self.send_json(object(vec![
            ("op", text("snapshot")),
            ("terminals", Json::Array(terminals)),
            ("meta", meta),
            (
                "restoring",
                Json::Bool(matches!(list.get("restoring"), Some(Json::Bool(true)))),
            ),
        ]));
    }

    /// 보고 있는 세션만 브라우저로.
    fn forward(&self, terminal_id: &str, event: &StreamEvent) {
        if self.stopped() {
            return;
        }
        // 그림(APC)을 걸러 낸 사건 — 브라우저는 그리지 않는다(strip_apc 주석).
        let event = {
            let mut state = self.state();
            if !state.watched.contains(terminal_id) {
                return;
            }
            let apc = state.apc.entry(terminal_id.to_string()).or_default();
            match event {
                StreamEvent::Sync { cols, rows, vt }
                | StreamEvent::SyncKeepImages { cols, rows, vt } => {
                    *apc = ApcState::Normal;
                    StreamEvent::Sync {
                        cols: *cols,
                        rows: *rows,
                        vt: strip_apc(apc, vt),
                    }
                }
                StreamEvent::Output(bytes) => {
                    let kept = strip_apc(apc, bytes);
                    if kept.is_empty() {
                        return;
                    }
                    StreamEvent::Output(kept)
                }
                StreamEvent::Resize { cols, rows } => StreamEvent::Resize {
                    cols: *cols,
                    rows: *rows,
                },
            }
        };
        self.0
            .outbox
            .send_binary(&browser_frame(terminal_id, &event));
    }
}

/// `terminal.create` 응답의 새 id(`data.terminal.terminalId`, 없으면 `data.terminalId`).
fn created_id(data: &Json) -> String {
    let terminal = data.get("terminal").unwrap_or(data);
    terminal
        .get("terminalId")
        .and_then(Json::as_str)
        .unwrap_or("")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 그림(APC)은 조각 경계에 걸쳐도 빠지고, 그 밖의 ESC 시퀀스·글자는 그대로 지나간다.
    #[test]
    fn apc_images_are_stripped_across_chunks() {
        let mut state = ApcState::default();
        let mut out = strip_apc(&mut state, b"a\x1b[1mb\x1b_Gf=100;AAAA");
        assert_eq!(state, ApcState::InApc);
        out.extend(strip_apc(&mut state, b"BBBB\x1b"));
        out.extend(strip_apc(&mut state, b"\\c\x1b_Gx\x07d\x1b"));
        assert_eq!(
            state,
            ApcState::Escape,
            "a lone ESC waits for the next byte"
        );
        out.extend(strip_apc(&mut state, b"]0;t\x07"));
        assert_eq!(out, b"a\x1b[1mbcd\x1b]0;t\x07");
        assert_eq!(state, ApcState::Normal);
    }

    #[test]
    fn browser_frames_use_one_byte_id_length() {
        assert_eq!(
            browser_frame(
                "w_1",
                &StreamEvent::Sync {
                    cols: 80,
                    rows: 24,
                    vt: b"x".to_vec()
                }
            ),
            [1, 3, b'w', b'_', b'1', 80, 0, 24, 0, b'x']
        );
        assert_eq!(
            browser_frame("a", &StreamEvent::Output(b"hi".to_vec())),
            [2, 1, b'a', 0, 0, 0, 0, b'h', b'i']
        );
        assert_eq!(
            browser_frame(
                "a",
                &StreamEvent::Resize {
                    cols: 300,
                    rows: 16
                }
            ),
            [3, 1, b'a', 0x2C, 0x01, 0x10, 0]
        );
        let long = "x".repeat(300);
        assert_eq!(
            browser_frame(&long, &StreamEvent::Output(Vec::new()))[1],
            255
        );
    }

    #[test]
    fn error_text_and_created_id() {
        assert_eq!(
            describe(&ClientError::Disconnected),
            "Lost the connection to the terminal runtime."
        );
        assert_eq!(
            describe(&ClientError::Runtime {
                code: "X".into(),
                message: String::new()
            }),
            "The terminal runtime refused the request."
        );
        let nested =
            beamlink_protocol::parse_json(br#"{"terminal":{"terminalId":"w_9"}}"#).unwrap();
        assert_eq!(created_id(&nested), "w_9");
        let flat = beamlink_protocol::parse_json(br#"{"terminalId":"w_2"}"#).unwrap();
        assert_eq!(created_id(&flat), "w_2");
    }
}
