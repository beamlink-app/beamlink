//! 에이전트 알림 푸시(Swift `AgentAlertCenter`·`PushNotifier`).
//!
//! 런타임이 보내는 herdr 알림(`agent.alert`)을 받아, "끝남"·"입력 필요"는 1.5초 뒤에도 세션이 그
//! 상태일 때만, 스크립트 알림(custom)은 바로 보낸다. 옛 런타임(runtime.info `alerts` 없음)이면 세션
//! 상태 전이(working → blocked/done)로 대신한다. 폰이 등록한 키로 AES-256-GCM 봉인해 중계에
//! POST, 429·5xx·무응답은 그 폰에만 지수 백오프로 재시도, 410 은 보낸 handle 이 지금도 등록일 때만
//! 지운다. 로그에는 기기별 결과만 남기고 알림 내용은 적지 않는다.
//!
//! 알림 소스는 gui.sock 연결 하나를 직접 연다(Swift 는 WorkspaceStore 를 구독했다 — Rust 워크스페이스
//! 스토어가 생기면 [`Center::observe`]·[`Center::receive`] 입력을 그쪽으로 옮긴다).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use beamlink_host::terminal::tools::{PushTarget, PushTargetStore};
use beamlink_protocol::Json;
use gpui::{App, AsyncApp};
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::rand::{SecureRandom, SystemRandom};

use crate::app_log;
use crate::gui_client::{GuiClient, Listener, StreamEvent};
use crate::host_state::{HostState, LogLevel};
use crate::trust_store::quoted;

pub const RELAY_SEND_URL: &str = "https://getbeamlink.com/push/v1/send";
const AAD: &[u8] = b"beamlink.push.v1";
/// 중계가 받는 암호문 3000 base64자 = 2250바이트, 태그 16바이트를 빼면.
const MAX_PLAINTEXT_BYTES: usize = 2234;
const MAX_TITLE_CHARACTERS: usize = 120;
const MAX_BODY_CHARACTERS: usize = 240;
const SETTLE_DELAY: Duration = Duration::from_millis(1500);
const RETRY_DELAY: Duration = Duration::from_secs(5);
const MAX_RETRY_DELAY: Duration = Duration::from_secs(600);
/// 중계의 FCM 보관 시간.
const ALERT_LIFETIME: Duration = Duration::from_secs(3600);
const RELAY_TIMEOUT: Duration = Duration::from_secs(15);
const RECONNECT_AFTER: Duration = Duration::from_secs(2);

// ── 알림·세션(순수) ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Finished,
    NeedsAttention,
    /// herdr 소켓의 프로그램이 보낸 `notification.show`.
    Custom,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentAlert {
    pub kind: Kind,
    /// custom 이면 없다.
    pub terminal_id: Option<String>,
    pub agent: Option<String>,
    pub title: String,
    pub body: Option<String>,
}

impl AgentAlert {
    /// 런타임 `agent.alert` 이벤트(그 밖은 None). custom 이 아니면 terminalId 필수.
    pub fn from_event(event: &Json) -> Option<Self> {
        let text = |key| {
            event
                .get(key)
                .and_then(Json::as_str)
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        };
        if event.get("type").and_then(Json::as_str) != Some("agent.alert") {
            return None;
        }
        let kind = match text("kind")?.as_str() {
            "finished" => Kind::Finished,
            "needs_attention" => Kind::NeedsAttention,
            "custom" => Kind::Custom,
            _ => return None,
        };
        let title = text("title")?;
        if kind != Kind::Custom && text("terminalId").is_none() {
            return None;
        }
        Some(Self {
            kind,
            terminal_id: text("terminalId"),
            agent: text("agent"),
            title,
            body: text("body"),
        })
    }
}

/// 알림이 보는 세션 하나.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Session {
    pub id: String,
    pub label: String,
    /// working / blocked / idle / done / unknown.
    pub status: Option<String>,
    pub agent: Option<String>,
    /// OSC 작업 제목.
    pub title: Option<String>,
    pub process: Option<String>,
}

impl Session {
    /// Swift `WorkspaceSession.displayName`: 붙인 이름 > 에이전트 > 실행 중 프로그램 > 셸 제목 > "셸".
    pub fn display_name(&self) -> String {
        if !self.label.is_empty() && self.label != self.id {
            return self.label.clone();
        }
        if let Some(agent) = self.agent.as_deref().filter(|a| !a.is_empty()) {
            return agent_title(agent);
        }
        if let Some(process) = self.process.as_deref().filter(|p| !p.is_empty()) {
            return process.to_string();
        }
        if let Some(title) = self.title.as_deref().filter(|t| !t.is_empty()) {
            return title.to_string();
        }
        "셸".into()
    }

    /// 푸시 name: OSC 작업 제목이 있으면 그것, 없으면 표시 이름(폰 허브와 같은 title 우선).
    pub fn alert_name(&self) -> String {
        self.title
            .clone()
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| self.display_name())
    }
}

/// Swift `WorkspaceSession.agentTitle`.
pub fn agent_title(agent: &str) -> String {
    match agent.to_lowercase().as_str() {
        "claude" => "Claude Code".into(),
        "codex" => "Codex".into(),
        "opencode" => "OpenCode".into(),
        "xal" => "Xal".into(),
        _ => capitalized(agent),
    }
}

/// Swift `String.capitalized`: 단어마다 첫 글자 대문자, 나머지 소문자.
fn capitalized(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut start = true;
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            if start {
                out.extend(ch.to_uppercase());
            } else {
                out.extend(ch.to_lowercase());
            }
            start = false;
        } else {
            out.push(ch);
            start = true;
        }
    }
    out
}

/// 옛 런타임: blocked 는 입력 대기, done 은 아직 안 본 끝남(idle 은 Mac 이 이미 본 것).
fn status_alert_kind(status: Option<&str>) -> Option<Kind> {
    match status {
        Some("blocked") => Some(Kind::NeedsAttention),
        Some("done") => Some(Kind::Finished),
        _ => None,
    }
}

/// 정착 뒤에도 알림 내용이 맞는가.
fn still_holds(kind: Kind, status: Option<&str>) -> bool {
    match kind {
        Kind::NeedsAttention => status == Some("blocked"),
        Kind::Finished => status != Some("working") && status != Some("blocked"),
        Kind::Custom => true,
    }
}

// ── 페이로드·봉인(폰 계약, 순수) ──────────────────────────────────────────────

/// 앞 `limit` 글자, 잘랐으면 끝을 "…"(Swift 는 문자소 단위 — 여기서는 char 단위).
fn clipped(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit - 1).collect();
    out.push('…');
    out
}

/// 키 정렬된 JSON 객체(JSONSerialization `.sortedKeys`, 호출자가 정렬된 순서로 넘긴다).
fn sorted_object(fields: &[(&str, String)]) -> Vec<u8> {
    let body: Vec<String> = fields
        .iter()
        .map(|(k, v)| format!("{}:{v}", quoted(k)))
        .collect();
    format!("{{{}}}", body.join(",")).into_bytes()
}

/// 에이전트 알림: `{agent?, mac, name, status: blocked|done, terminalId, v:1}`.
pub fn payload(mac: &str, alert: &AgentAlert, session: &Session) -> Vec<u8> {
    let mut fields = Vec::new();
    // herdr 의 라벨이 감지 못한 에이전트도 덮는다.
    if let Some(agent) = alert
        .agent
        .clone()
        .or_else(|| session.agent.clone())
        .filter(|a| !a.is_empty())
    {
        fields.push(("agent", quoted(&clipped(&agent, MAX_TITLE_CHARACTERS))));
    }
    fields.push(("mac", quoted(mac)));
    fields.push((
        "name",
        quoted(&clipped(&session.alert_name(), MAX_TITLE_CHARACTERS)),
    ));
    let status = if alert.kind == Kind::NeedsAttention {
        "blocked"
    } else {
        "done"
    };
    fields.push(("status", quoted(status)));
    fields.push(("terminalId", quoted(&session.id)));
    fields.push(("v", "1".into()));
    sorted_object(&fields)
}

/// 스크립트 알림: `{body?, kind: custom, mac, title, v:1}`. 2234바이트를 넘으면 본문을 뺀다.
pub fn custom_payload(mac: &str, alert: &AgentAlert) -> Vec<u8> {
    let title = quoted(&clipped(&alert.title, MAX_TITLE_CHARACTERS));
    let tail = [
        ("kind", quoted("custom")),
        ("mac", quoted(mac)),
        ("title", title),
        ("v", "1".to_string()),
    ];
    if let Some(body) = &alert.body {
        let mut fields = vec![("body", quoted(&clipped(body, MAX_BODY_CHARACTERS)))];
        fields.extend(tail.clone());
        let data = sorted_object(&fields);
        if data.len() <= MAX_PLAINTEXT_BYTES {
            return data;
        }
    }
    sorted_object(&tail)
}

/// 이미 확인한 세션의 알림 지우기: `{at, kind: clear, mac, terminalId, v:1}`. `status` 가 없어 옛 폰 앱은 아무것도
/// 띄우지 않고 버린다.
pub fn clear_payload(mac: &str, terminal_id: &str, at_ms: u64) -> Vec<u8> {
    sorted_object(&[
        ("at", at_ms.to_string()),
        ("kind", quoted("clear")),
        ("mac", quoted(mac)),
        ("terminalId", quoted(terminal_id)),
        ("v", "1".into()),
    ])
}

/// 페이로드에 만든 시각을 더한다 — 지우기보다 늦게 도착한 옛 알림을 폰이 가려낸다.
fn stamped(payload: &[u8], at_ms: u64) -> Vec<u8> {
    let mut out = format!("{{\"at\":{at_ms},").into_bytes();
    out.extend_from_slice(&payload[1..]);
    out
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// 기기 화면의 시험 알림.
pub fn test_payload(mac: &str) -> Vec<u8> {
    sorted_object(&[
        ("kind", quoted("test")),
        ("mac", quoted(mac)),
        ("v", "1".into()),
    ])
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sealed {
    /// base64(암호문 ‖ 태그).
    pub ciphertext: String,
    /// base64(12바이트 nonce).
    pub nonce: String,
    /// 폰에 보일 것이 없는 메시지(알림 지우기) — 중계가 보통 우선순위로 보낸다.
    pub quiet: bool,
}

/// AES-256-GCM(폰 키, AAD `beamlink.push.v1`) — 폰 `PushCrypto.kt` 가 연다.
pub fn seal(plaintext: &[u8], key: &[u8]) -> Option<Sealed> {
    let mut nonce = [0u8; 12];
    SystemRandom::new().fill(&mut nonce).ok()?;
    seal_with_nonce(plaintext, key, nonce)
}

fn seal_with_nonce(plaintext: &[u8], key: &[u8], nonce: [u8; 12]) -> Option<Sealed> {
    let key = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).ok()?);
    let mut data = plaintext.to_vec();
    key.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce),
        Aad::from(AAD),
        &mut data,
    )
    .ok()?;
    Some(Sealed {
        ciphertext: STANDARD.encode(&data),
        nonce: STANDARD.encode(nonce),
        quiet: false,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    Sent,
    /// FCM 이 이 폰을 모른다: 등록을 지운다.
    Gone,
    /// 바쁘거나 닿지 않음(429·5xx·무응답). 중계가 말하면 그 뒤에.
    Retry(Option<Duration>),
    Failed,
}

impl Delivery {
    fn label(self) -> &'static str {
        match self {
            Self::Sent => "sent",
            Self::Gone => "gone",
            Self::Retry(_) => "retry",
            Self::Failed => "failed",
        }
    }
}

/// 중계 응답 → 결과(200 sent, 410 gone, 429·5xx retry, 그 밖 failed, 무응답 retry).
fn delivery_for(reply: Option<crate::macos::HttpReply>) -> Delivery {
    let Some(reply) = reply else {
        return Delivery::Retry(None);
    };
    match reply.status {
        200 => Delivery::Sent,
        410 => Delivery::Gone,
        429 | 500..=599 => Delivery::Retry(retry_after(reply.retry_after.as_deref())),
        _ => Delivery::Failed,
    }
}

/// `Retry-After` 초(중계는 날짜를 보내지 않는다).
fn retry_after(header: Option<&str>) -> Option<Duration> {
    header?
        .trim()
        .parse::<u64>()
        .ok()
        .filter(|s| *s > 0)
        .map(Duration::from_secs)
}

/// `first` 부터 두 배씩 `last` 까지. 중계의 Retry-After 가 이기고, 1초~1시간으로 자른다.
fn retry_delay(attempt: u32, first: Duration, last: Duration, after: Option<Duration>) -> Duration {
    if let Some(after) = after {
        return after.clamp(Duration::from_secs(1), Duration::from_secs(3600));
    }
    (first * (1u32 << attempt.min(16))).min(last)
}

fn post(handle: &str, sealed: &Sealed) -> Delivery {
    let mut fields = vec![
        ("c", quoted(&sealed.ciphertext)),
        ("handle", quoted(handle)),
        ("n", quoted(&sealed.nonce)),
    ];
    if sealed.quiet {
        fields.push(("priority", quoted("normal")));
    }
    delivery_for(crate::macos::http_post_json(
        RELAY_SEND_URL,
        &sorted_object(&fields),
        RELAY_TIMEOUT,
    ))
}

// ── 센터 ───────────────────────────────────────────────────────────────────

enum Note {
    Log(String),
    Registered(Vec<String>),
    /// 시험 알림 결과(기기 이름, 보냄 여부) — 기기 화면 알럿.
    TestResult(String, bool),
}

struct State {
    latest: HashMap<String, Session>,
    last_status: HashMap<String, Option<String>>,
    /// 세션마다 대기 중인 알림의 세대. 새 알림·닫힘이 올리면 이전 것은 스스로 멈춘다.
    pending: HashMap<String, u64>,
    /// 폰에 닿은 알림이 있고 아직 확인하지 않은 세션.
    alerted: HashSet<String>,
    runtime_sends_alerts: bool,
}

/// 폰 한 대에 봉인한 알림을 넘긴다(실행: 중계 POST, 시험: 기록).
pub type Deliver = Arc<dyn Fn(&str, &Sealed) -> Delivery + Send + Sync>;

/// 시간 값·발송·지문(Swift `AgentAlertCenter.init` 인자와 같은 주입 지점).
#[derive(Clone)]
pub struct Config {
    pub settle: Duration,
    pub retry: Duration,
    pub max_retry: Duration,
    pub lifetime: Duration,
    pub deliver: Deliver,
    pub mac: Arc<dyn Fn() -> String + Send + Sync>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            settle: SETTLE_DELAY,
            retry: RETRY_DELAY,
            max_retry: MAX_RETRY_DELAY,
            lifetime: ALERT_LIFETIME,
            deliver: Arc::new(post),
            mac: Arc::new(mac_fingerprint),
        }
    }
}

struct Inner {
    state: Mutex<State>,
    notes: Sender<Note>,
    next_generation: AtomicU64,
    trust_path: PathBuf,
    targets_path: PathBuf,
    config: Config,
    /// 돌고 있는 알림 작업 수(시험의 `settled`).
    inflight: Mutex<usize>,
    idle: Condvar,
}

/// 작업 하나가 끝나면(어느 경로로든) 수를 내린다.
struct Running(Center);

impl Drop for Running {
    fn drop(&mut self) {
        let mut count = self.0.0.inflight.lock().unwrap_or_else(|e| e.into_inner());
        *count -= 1;
        if *count == 0 {
            self.0.0.idle.notify_all();
        }
    }
}

#[derive(Clone)]
pub struct Center(Arc<Inner>);

fn mac_fingerprint_cell() -> &'static Mutex<String> {
    static CELL: OnceLock<Mutex<String>> = OnceLock::new();
    CELL.get_or_init(|| Mutex::new(String::new()))
}

/// 페이로드의 `mac`(Swift `HostController.fingerprint`). 지문이 바뀔 때마다 호출자가 알린다.
pub fn set_mac_fingerprint(fingerprint: &str) {
    *mac_fingerprint_cell()
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = fingerprint.to_string();
}

fn mac_fingerprint() -> String {
    mac_fingerprint_cell()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

impl Center {
    fn new(trust_path: PathBuf, targets_path: PathBuf, config: Config) -> (Self, Receiver<Note>) {
        let (notes, rx) = channel();
        (
            Self(Arc::new(Inner {
                state: Mutex::new(State {
                    latest: HashMap::new(),
                    last_status: HashMap::new(),
                    pending: HashMap::new(),
                    alerted: HashSet::new(),
                    runtime_sends_alerts: false,
                }),
                notes,
                next_generation: AtomicU64::new(1),
                trust_path,
                targets_path,
                config,
                inflight: Mutex::new(0),
                idle: Condvar::new(),
            })),
            rx,
        )
    }

    /// 알림 작업 하나를 띄운다(돌고 있는 수에 넣는다).
    fn spawn(&self, name: &str, work: impl FnOnce(&Center) + Send + 'static) {
        *self.0.inflight.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        let running = Running(self.clone());
        let spawned = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                let running = running;
                work(&running.0);
            });
        // 띄우지 못하면 클로저와 함께 `running` 이 버려져 수가 돌아온다.
        drop(spawned);
    }

    /// 지금까지 띄운 알림 작업이 모두 끝날 때까지(시험, Swift `settled()`).
    #[cfg(test)]
    fn settled(&self) {
        let mut count = self.0.inflight.lock().unwrap_or_else(|e| e.into_inner());
        while *count > 0 {
            count = self.0.idle.wait(count).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn log(&self, message: String) {
        let _ = self.0.notes.send(Note::Log(message));
    }

    pub fn refresh_registrations(&self) {
        let ids = PushTargetStore::load(&self.0.targets_path)
            .targets
            .into_iter()
            .map(|t| t.device_id)
            .collect();
        let _ = self.0.notes.send(Note::Registered(ids));
    }

    fn set_runtime_sends_alerts(&self, sends: bool) {
        self.state().runtime_sends_alerts = sends;
    }

    /// 워크스페이스 세션 목록: 푸시 이름이고, 알림은 정착 뒤 이 상태와 맞아야 한다.
    pub fn observe(&self, list: Vec<Session>) {
        let mut alerts = Vec::new();
        let mut answered = Vec::new();
        {
            let mut state = self.state();
            state.latest = list.into_iter().map(|s| (s.id.clone(), s)).collect();
            // 닫힌 세션은 열 것이 없다.
            let closed: Vec<String> = state
                .pending
                .keys()
                .filter(|id| !state.latest.contains_key(*id))
                .cloned()
                .collect();
            for id in closed {
                state.pending.remove(&id);
            }
            let sends = state.runtime_sends_alerts;
            let sessions: Vec<Session> = state.latest.values().cloned().collect();
            for session in sessions {
                let previous = state
                    .last_status
                    .insert(session.id.clone(), session.status.clone())
                    .flatten();
                // 다시 일하기 시작했다: 앞 알림에는 이미 답했다.
                if session.status.as_deref() == Some("working") && state.alerted.remove(&session.id)
                {
                    answered.push(session.id.clone());
                }
                // 옛 런타임은 agent.alert 가 없다: 보고하는 상태 전이로 알린다.
                if sends {
                    continue;
                }
                match status_alert_kind(session.status.as_deref()) {
                    Some(kind) if previous.as_deref() == Some("working") => {
                        alerts.push(AgentAlert {
                            kind,
                            terminal_id: Some(session.id.clone()),
                            agent: session.agent.clone(),
                            title: String::new(),
                            body: None,
                        })
                    }
                    Some(_) => {}
                    // 정착 전에 다시 일하러 갔다(또는 조용해졌다): 할 말 없음.
                    None => {
                        state.pending.remove(&session.id);
                    }
                }
            }
            let latest: HashSet<String> = state.latest.keys().cloned().collect();
            state.last_status.retain(|id, _| latest.contains(id));
        }
        for id in answered {
            self.clear(id);
        }
        for alert in alerts {
            self.receive(alert);
        }
    }

    /*
     * 확인한 세션의 폰 알림 지우기
     *
     * 변경 전 정책 - 보낸 알림은 폰에서 직접 지울 때까지 남아 세션마다 쌓였다.
     * 변경 후 정책 - 세션을 확인하면(이 Mac·폰·다른 Mac) 또는 그 세션이 다시 일하기 시작하면, 알림이 닿은 폰들에
     *   지우기를 한 번 보낸다. 보내는 중에 확인했으면 닿은 직후 지운다. 아직 보내지 않은 알림은 그만둔다.
     * 변경 이유 - 이미 본 알림이 쌓이지 않게.
     * 영향 범위 - 에이전트 알림(끝남·입력 필요). 스크립트 알림은 세션이 없어 그대로다. 앱을 다시 켜기 전에 보낸 알림은
     *   기억하지 않아 지우지 못한다.
     */
    pub fn seen(&self, id: &str) {
        let alerted = {
            let mut state = self.state();
            state.pending.remove(id);
            state.alerted.remove(id)
        };
        if alerted {
            self.clear(id.to_string());
        }
    }

    fn clear(&self, id: String) {
        self.log(format!("agent alert cleared: terminal {id}"));
        self.spawn("com.getbeamlink.push.clear", move |center| {
            let plaintext = clear_payload(&(center.0.config.mac)(), &id, now_ms());
            // 그 사이 새 알림이 닿았으면 다시 지우지 않는다.
            center.send_retrying(
                &plaintext,
                true,
                &|| !center.state().alerted.contains(&id),
                &|| {},
            );
        });
    }

    /// 알림이 폰에 닿았다. 보내는 사이 확인했거나 다시 일하기 시작했으면 바로 지운다.
    fn delivered(&self, id: &str) {
        let handled = {
            let mut state = self.state();
            let handled = !state.pending.contains_key(id)
                || state
                    .latest
                    .get(id)
                    .is_some_and(|s| s.status.as_deref() == Some("working"));
            if !handled {
                state.alerted.insert(id.to_string());
            }
            handled
        };
        if handled {
            self.clear(id.to_string());
        }
    }

    pub fn receive(&self, alert: AgentAlert) {
        let kind_label = match alert.kind {
            Kind::Finished => "finished",
            Kind::NeedsAttention => "needsAttention",
            Kind::Custom => "custom",
        };
        self.log(format!(
            "agent alert: {kind_label} terminal {}",
            alert.terminal_id.as_deref().unwrap_or("-")
        ));
        let (Some(id), false) = (alert.terminal_id.clone(), alert.kind == Kind::Custom) else {
            self.spawn("com.getbeamlink.push.custom", move |center| {
                let plaintext = custom_payload(&(center.0.config.mac)(), &alert);
                center.send_retrying(&plaintext, false, &|| true, &|| {});
            });
            return;
        };
        // 같은 세션의 새 알림은 정착 중(또는 재시도 중)인 것을 대체한다.
        let generation = self.0.next_generation.fetch_add(1, Ordering::SeqCst);
        self.state().pending.insert(id.clone(), generation);
        self.spawn("com.getbeamlink.push.alert", move |center| {
            std::thread::sleep(center.0.config.settle);
            let session = {
                let state = center.state();
                if state.pending.get(&id) != Some(&generation) {
                    return;
                }
                state.latest.get(&id).cloned()
            };
            // 정착 전에 다시 일하러 갔거나 닫혔다: 할 말 없음.
            let Some(session) = session.filter(|s| still_holds(alert.kind, s.status.as_deref()))
            else {
                let status = center
                    .state()
                    .latest
                    .get(&id)
                    .and_then(|s| s.status.clone())
                    .unwrap_or_else(|| "closed".into());
                center.log(format!(
                    "push skipped: {kind_label} for {id} no longer holds (status {status})"
                ));
                return;
            };
            let plaintext = stamped(
                &payload(&(center.0.config.mac)(), &alert, &session),
                now_ms(),
            );
            let still_wanted = || {
                let state = center.state();
                state.pending.get(&id) == Some(&generation)
                    && state
                        .latest
                        .get(&id)
                        .is_some_and(|s| still_holds(alert.kind, s.status.as_deref()))
            };
            center.send_retrying(&plaintext, false, &still_wanted, &|| center.delivered(&id));
        });
    }

    /// 차단되지 않은 신뢰 기기 중 등록한 폰(매번 파일을 다시 읽는다).
    fn targets(&self) -> Vec<PushTarget> {
        let trust = beamlink_host::TrustedDeviceStore::load(&self.0.trust_path);
        let allowed: HashSet<String> = trust
            .devices
            .into_iter()
            .filter(|d| !d.blocked && !d.id.is_empty())
            .map(|d| d.id)
            .collect();
        PushTargetStore::load(&self.0.targets_path)
            .targets
            .into_iter()
            .filter(|t| allowed.contains(&t.device_id))
            .collect()
    }

    fn send(
        &self,
        plaintext: &[u8],
        quiet: bool,
        only: Option<&HashSet<String>>,
    ) -> Vec<(String, Delivery)> {
        let mut results = Vec::new();
        for target in self.targets() {
            if only.is_some_and(|ids| !ids.contains(&target.device_id)) {
                continue;
            }
            let Some(mut sealed) = seal(plaintext, &target.key) else {
                results.push((target.device_id, Delivery::Failed));
                continue;
            };
            sealed.quiet = quiet;
            let outcome = (self.0.config.deliver)(&target.handle, &sealed);
            if outcome == Delivery::Gone {
                forget_handle(&self.0.targets_path, &target.device_id, &target.handle);
            }
            results.push((target.device_id, outcome));
        }
        self.refresh_registrations();
        results
    }

    /// 실패한 폰에만 백오프로 다시 보낸다. 1시간을 넘기면 포기, 재시도 직전마다 `still_wanted`. 한 대라도 받았으면
    /// `on_sent`.
    fn send_retrying(
        &self,
        plaintext: &[u8],
        quiet: bool,
        still_wanted: &dyn Fn() -> bool,
        on_sent: &dyn Fn(),
    ) {
        let config = &self.0.config;
        let deadline = Instant::now() + config.lifetime;
        let mut phones: Option<HashSet<String>> = None;
        let mut attempt = 0u32;
        loop {
            let results = self.send(plaintext, quiet, phones.as_ref());
            if results.iter().any(|(_, d)| *d == Delivery::Sent) {
                on_sent();
            }
            if results.is_empty() {
                self.log("push not sent: no registered phone".into());
            } else {
                let mut parts: Vec<String> = results
                    .iter()
                    .map(|(id, d)| {
                        format!("{} {}", id.chars().take(8).collect::<String>(), d.label())
                    })
                    .collect();
                parts.sort();
                self.log(format!(
                    "push attempt {}: {}",
                    attempt + 1,
                    parts.join(", ")
                ));
            }
            let mut busy = HashSet::new();
            let mut hint: Option<Duration> = None;
            for (id, outcome) in &results {
                if let Delivery::Retry(after) = outcome {
                    busy.insert(id.clone());
                    if let Some(after) = after {
                        hint = Some(hint.map_or(*after, |h| h.max(*after)));
                    }
                }
            }
            if busy.is_empty() {
                return;
            }
            let delay = retry_delay(attempt, config.retry, config.max_retry, hint);
            if Instant::now() + delay >= deadline {
                return;
            }
            std::thread::sleep(delay);
            if !still_wanted() {
                return;
            }
            phones = Some(busy);
            attempt += 1;
        }
    }

    /// 기기 화면의 시험 알림(재시도 없음).
    pub fn send_test(&self, device_id: &str) -> Delivery {
        let only: HashSet<String> = [device_id.to_string()].into();
        self.send(&test_payload(&(self.0.config.mac)()), false, Some(&only))
            .into_iter()
            .find(|(id, _)| id == device_id)
            .map_or(Delivery::Failed, |(_, d)| d)
    }
}

/// 410: 보낸 handle 이 지금도 그 폰의 등록일 때만 지운다(재등록 직후 늦은 410 이 새 등록을 지우지
/// 않게).
fn forget_handle(path: &std::path::Path, device_id: &str, handle: &str) {
    let mut store = PushTargetStore::load(path);
    if store.target(device_id).is_some_and(|t| t.handle == handle) && store.remove(device_id) {
        let _ = store.save(path);
    }
}

// ── 앱 배선 ────────────────────────────────────────────────────────

pub struct PushAlerts {
    center: Center,
    /// gui.sock 수신 쪽. 이벤트 리스너는 약한 참조만 쥐므로 여기서 소유해야 산다.
    _source: Arc<Source>,
}

impl gpui::Global for PushAlerts {}

impl PushAlerts {
    /* 푸시 수신기 소유.
     * 변경 전 정책 - `start` 가 gui.sock 수신 쪽(Source)을 연결 스레드에만 넘겼다. 리스너는
     *   약한 참조라 연결·첫 목록 조회가 끝나면 Source 가 해제됐고, 연결은 읽기 스레드가 붙잡아
     *   살아 있는데 그 뒤 오는 agent.alert·agent.status 는 모두 버려졌다(0.12.0-beta.40 부터
     *   완료·입력 필요 푸시와 그 로그가 0건).
     * 변경 후 정책 - 센터와 Source 를 이 값이 함께 소유한다. 앱 전역으로 두는 동안 알림을 받는다.
     * 변경 이유 - 2026-12-13 사용자 제보 "작업 완료 푸시가 안 올 때가 있다".
     * 영향 범위 - 에이전트 알림 푸시 전체(끝남·입력 필요·스크립트 알림). 시험 알림은 원래 됐다.
     */
    fn new(
        trust_path: PathBuf,
        targets_path: PathBuf,
        state_directory: &std::path::Path,
        config: Config,
    ) -> (Self, Receiver<Note>) {
        let (center, notes) = Center::new(trust_path, targets_path, config);
        let source = Arc::new(Source {
            center: center.clone(),
            client: OnceLock::new(),
            sessions: Mutex::new(HashMap::new()),
        });
        let client = GuiClient::new(
            state_directory,
            Arc::new(SourceEvents(Arc::downgrade(&source))),
        );
        let _ = source.client.set(client);
        let connecting = source.clone();
        let _ = std::thread::Builder::new()
            .name("com.getbeamlink.push.connect".into())
            .spawn(move || connecting.connect());
        (
            Self {
                center,
                _source: source,
            },
            notes,
        )
    }
}

/// gui.sock 에서 세션·알림을 받는 쪽(Swift WorkspaceStore 의 해당 부분).
struct Source {
    center: Center,
    client: OnceLock<GuiClient>,
    sessions: Mutex<HashMap<String, Session>>,
}

impl Source {
    fn client(&self) -> &GuiClient {
        self.client
            .get()
            .unwrap_or_else(|| unreachable!("set at start"))
    }

    fn connect(self: &Arc<Self>) {
        if self.client().connect().is_err() {
            let source = self.clone();
            let _ = std::thread::Builder::new()
                .name("com.getbeamlink.push.reconnect".into())
                .spawn(move || {
                    std::thread::sleep(RECONNECT_AFTER);
                    source.connect();
                });
            return;
        }
        // 연결마다 다른 런타임일 수 있다(재시작·업데이트).
        let source = self.clone();
        self.client().send(
            "runtime.info",
            Vec::new(),
            Box::new(move |info| {
                let sends = info
                    .ok()
                    .is_some_and(|i| matches!(i.get("alerts"), Some(Json::Bool(true))));
                source.center.set_runtime_sends_alerts(sends);
                source.refresh();
            }),
        );
    }

    /// Swift `WorkspaceStore.refresh`: list → statuses.
    fn refresh(self: &Arc<Self>) {
        let source = self.clone();
        self.client().send(
            "terminal.list",
            Vec::new(),
            Box::new(move |listed| {
                let Ok(list) = listed else { return };
                let mut next = HashMap::new();
                {
                    let current = source.sessions.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(Json::Array(items)) = list.get("terminals") {
                        for item in items {
                            let Some(id) = item.get("terminalId").and_then(Json::as_str) else {
                                continue;
                            };
                            let mut session = current.get(id).cloned().unwrap_or(Session {
                                id: id.to_string(),
                                ..Session::default()
                            });
                            if let Some(label) = item.get("label").and_then(Json::as_str) {
                                session.label = label.to_string();
                            }
                            next.insert(id.to_string(), session);
                        }
                    }
                }
                let after = source.clone();
                source.client().send(
                    "terminal.statuses",
                    Vec::new(),
                    Box::new(move |statuses| {
                        if let Ok(statuses) = statuses
                            && let Some(Json::Array(items)) = statuses.get("statuses")
                        {
                            for status in items {
                                apply_status(status, &mut next);
                            }
                        }
                        after.publish(next);
                    }),
                );
            }),
        );
    }

    fn publish(&self, next: HashMap<String, Session>) {
        let list: Vec<Session> = next.values().cloned().collect();
        *self.sessions.lock().unwrap_or_else(|e| e.into_inner()) = next;
        self.center.observe(list);
    }
}

/// Swift `WorkspaceStore.apply(status:)`: agent·status·title 은 덮고, cwd·process 는 값이 있을 때만.
fn apply_status(status: &Json, sessions: &mut HashMap<String, Session>) {
    let Some(id) = status.get("terminalId").and_then(Json::as_str) else {
        return;
    };
    let Some(session) = sessions.get_mut(id) else {
        return;
    };
    let text = |key| status.get(key).and_then(Json::as_str).map(str::to_string);
    session.agent = text("agent");
    session.status = text("status");
    session.title = text("title");
    if let Some(process) = text("process") {
        session.process = Some(process);
    }
}

struct SourceEvents(std::sync::Weak<Source>);

impl Listener for SourceEvents {
    fn stream(&self, _: &str, _: StreamEvent) {}

    fn event(&self, event: &Json) {
        let Some(source) = self.0.upgrade() else {
            return;
        };
        match event.get("type").and_then(Json::as_str) {
            Some("agent.status") => {
                let next = {
                    let mut sessions = source.sessions.lock().unwrap_or_else(|e| e.into_inner());
                    apply_status(event, &mut sessions);
                    sessions.clone()
                };
                source.publish(next);
            }
            Some("agent.alert") => {
                if let Some(alert) = AgentAlert::from_event(event) {
                    source.center.receive(alert);
                }
            }
            Some("terminal.closed") => {
                if let Some(id) = event.get("terminalId").and_then(Json::as_str) {
                    let next = {
                        let mut sessions =
                            source.sessions.lock().unwrap_or_else(|e| e.into_inner());
                        sessions.remove(id);
                        sessions.clone()
                    };
                    source.publish(next);
                }
            }
            Some(
                "terminal.created" | "terminal.updated" | "terminals.restored" | "runtime.ready",
            ) => {
                source.refresh();
            }
            _ => {}
        }
    }

    fn disconnected(&self) {
        if let Some(source) = self.0.upgrade() {
            let _ = std::thread::Builder::new()
                .name("com.getbeamlink.push.reconnect".into())
                .spawn(move || {
                    std::thread::sleep(RECONNECT_AFTER);
                    source.connect();
                });
        }
    }
}

/// 런치 때 한 번(Swift `pushNotifier.start(observing:)`, 창이 숨겨져 있어도).
pub fn start(cx: &mut App) {
    if cx.has_global::<PushAlerts>() {
        return;
    }
    let Some(trust_path) = beamlink_host::TrustedDeviceStore::default_path() else {
        return;
    };
    let Some(directory) = trust_path.parent().map(PathBuf::from) else {
        return;
    };
    let targets_path = directory.join(PushTargetStore::FILE_NAME);
    let (alerts, notes) = PushAlerts::new(
        trust_path,
        targets_path,
        &directory.join("terminal"),
        Config::default(),
    );
    let center = alerts.center.clone();
    cx.set_global(alerts);
    forward_notes(cx, notes);
    center.refresh_registrations();
}

fn forward_notes(cx: &mut App, notes: Receiver<Note>) {
    let notes = Arc::new(Mutex::new(notes));
    cx.spawn(async move |cx: &mut AsyncApp| {
        loop {
            let source = notes.clone();
            let Some(note) = cx
                .background_executor()
                .spawn(async move { source.lock().ok()?.recv().ok() })
                .await
            else {
                break;
            };
            let _ = cx.update(|cx| match note {
                Note::Log(message) => app_log::add(cx, LogLevel::Info, message),
                Note::Registered(ids) => {
                    cx.global_mut::<HostState>().alerts_registered = ids;
                    cx.refresh_windows();
                }
                Note::TestResult(name, sent) => {
                    let alert = crate::alerts::test_alert_result(&name, sent);
                    crate::shell::with_main_window(cx, move |window, _| {
                        alert.show(window, |_| {});
                    });
                }
            });
        }
    })
    .detach();
}

/// 이 Mac 의 세션을 확인했다(이 Mac 창·폰·다른 Mac).
pub fn seen(cx: &App, terminal_id: &str) {
    if let Some(alerts) = cx.try_global::<PushAlerts>() {
        alerts.center.seen(terminal_id);
    }
}

/// 기기 제거: 그 폰은 더 받지 않는다(다음 페어링에서 다시 등록). 등록 목록도 갱신.
pub fn forget(cx: &mut App, device_id: &str) {
    let Some(alerts) = cx.try_global::<PushAlerts>() else {
        return;
    };
    forget_device(&alerts.center.0.targets_path, device_id);
    alerts.center.refresh_registrations();
}

/// 지운 폰의 등록을 통째로 지운다(Swift `forget(deviceID:in:)`).
fn forget_device(path: &std::path::Path, device_id: &str) {
    let mut store = PushTargetStore::load(path);
    if store.remove(device_id) {
        let _ = store.save(path);
    }
}

/// 기기 화면 "Send Test Alert" — 결과 알럿(보냄/못 보냄)과 기기별 결과 로그.
pub fn send_test(cx: &mut App, device_id: &str, device_name: &str) {
    let Some(alerts) = cx.try_global::<PushAlerts>() else {
        return;
    };
    let center = alerts.center.clone();
    let id = device_id.to_string();
    let name = device_name.to_string();
    let _ = std::thread::Builder::new()
        .name("com.getbeamlink.push.test".into())
        .spawn(move || {
            let outcome = center.send_test(&id);
            center.log(format!(
                "test push to {}: {}",
                id.chars().take(8).collect::<String>(),
                outcome.label()
            ));
            let _ = center
                .0
                .notes
                .send(Note::TestResult(name, outcome == Delivery::Sent));
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(text: &str) -> Json {
        beamlink_protocol::parse_json(text.as_bytes()).unwrap()
    }

    /// 격리된 실제 런타임 상대 E2E: 식별된 에이전트가 working → idle 로 가면 앱의 gui.sock 수신
    /// 쪽(`Source` → `Center::receive`)까지 `agent.alert` 가 닿는다. 런타임 바이너리가 있어야
    /// 하므로 기본 실행에서 빠진다:
    /// `BEAMLINK_TEST_RUNTIME=<경로> cargo test -p beamlink-app push_source_e2e -- --ignored`.
    /// 상태 폴더·HOME 은 임시 폴더 — 이 Mac 의 런타임·세션은 건드리지 않는다.
    #[test]
    #[ignore = "needs BEAMLINK_TEST_RUNTIME (real terminal runtime binary)"]
    fn push_source_e2e_receives_the_runtime_alert() {
        let Some(binary) = std::env::var_os("BEAMLINK_TEST_RUNTIME") else {
            return;
        };
        let root = PathBuf::from(format!("/tmp/blpa{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let state = root.join("s");
        let home = root.join("h");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        // 파이썬 스크립트는 파일 이름으로 에이전트가 식별된다: 6초 일하고 끝낸 화면으로 쉰다.
        let agent = root.join("xita");
        std::fs::write(
            &agent,
            "import sys,time\nC='● 고쳤습니다\\r\\n\\r\\n╭──────╮\\r\\n│ ›    │\\r\\n╰──────╯\\r\\n gpt · ~/app'\n\
             e=time.time()+6\ni=0\nwhile time.time()<e:\n sys.stdout.write('\\x1b]0;'+'⠋⠙⠹⠸'[i%4]+' 수정\\x07\\x1b[H\\x1b[2J'+C);sys.stdout.flush();i+=1;time.sleep(0.2)\n\
             sys.stdout.write('\\x1b]0;✳ 수정\\x07\\x1b[H\\x1b[2J'+C);sys.stdout.flush();time.sleep(30)\n",
        )
        .unwrap();
        struct Cleanup(std::process::Child, PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
                let _ = std::fs::remove_dir_all(&self.1);
            }
        }
        let runtime = std::process::Command::new(binary)
            .args([
                "--state-dir",
                state.to_str().unwrap(),
                "--ipc",
                "socket",
                "--socket-path",
            ])
            .arg(state.join("runtime.sock"))
            .env("HOME", &home)
            .env("SHELL", "/bin/sh")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let _cleanup = Cleanup(runtime, root.clone());
        for _ in 0..100 {
            if state.join("gui.sock").exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(state.join("gui.sock").exists(), "runtime made no gui.sock");

        // 앱 `start` 와 같은 생성 함수. 시험은 앱 전역처럼 이 값 하나만 쥔다 — 수신 쪽을 따로
        // 붙잡지 않으므로, 소유가 빠지면(0.12.0-beta.40~51 결함) 알림이 0건이 되어 실패한다.
        let config = Config {
            deliver: Arc::new(|_, _| Delivery::Sent),
            mac: Arc::new(String::new),
            ..Config::default()
        };
        let (_alerts, notes) = PushAlerts::new(
            root.join("trust.json"),
            root.join("targets.json"),
            &state,
            config,
        );

        struct Quiet;
        impl Listener for Quiet {
            fn stream(&self, _: &str, _: StreamEvent) {}
            fn event(&self, _: &Json) {}
            fn disconnected(&self) {}
        }
        let other = GuiClient::new(&state, Arc::new(Quiet));
        other.connect().unwrap();
        let (tx, created) = channel();
        other.send(
            "terminal.create",
            vec![
                ("cwd".into(), Json::String(home.display().to_string())),
                ("cols".into(), Json::Number("100".into())),
                ("rows".into(), Json::Number("30".into())),
            ],
            Box::new(move |result| {
                let _ = tx.send(result.map(|d| {
                    d.get("terminal")
                        .and_then(|t| t.get("terminalId"))
                        .and_then(Json::as_str)
                        .unwrap_or_default()
                        .to_string()
                }));
            }),
        );
        let id = created
            .recv_timeout(Duration::from_secs(10))
            .unwrap()
            .unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        other.write(
            &id,
            format!("/usr/bin/python3 {}\r", agent.display()).as_bytes(),
        );

        let deadline = Instant::now() + Duration::from_secs(30);
        let mut logs = Vec::new();
        while Instant::now() < deadline {
            if let Ok(Note::Log(line)) = notes.recv_timeout(Duration::from_millis(200)) {
                let done = line.starts_with("agent alert: finished");
                logs.push(line);
                if done {
                    return;
                }
            }
        }
        panic!("no agent alert reached the push center; logs: {logs:?}");
    }

    #[test]
    fn alerts_parse_like_swift() {
        let alert = AgentAlert::from_event(&event(
            r#"{"type":"agent.alert","kind":"needs_attention","terminalId":"w_1","agent":"claude","title":"t"}"#,
        ))
        .unwrap();
        assert_eq!(alert.kind, Kind::NeedsAttention);
        // custom 이 아니면 terminalId 필수, 제목 필수, 모르는 kind 는 버린다.
        assert!(
            AgentAlert::from_event(&event(
                r#"{"type":"agent.alert","kind":"finished","title":"t"}"#
            ))
            .is_none()
        );
        assert!(
            AgentAlert::from_event(&event(
                r#"{"type":"agent.alert","kind":"custom","title":""}"#
            ))
            .is_none()
        );
        assert!(
            AgentAlert::from_event(&event(
                r#"{"type":"agent.alert","kind":"other","title":"t"}"#
            ))
            .is_none()
        );
        assert!(
            AgentAlert::from_event(&event(
                r#"{"type":"agent.alert","kind":"custom","title":"t"}"#
            ))
            .is_some()
        );
    }

    #[test]
    fn names_follow_workspace_rules() {
        let mut s = Session {
            id: "w_1".into(),
            label: "w_1".into(),
            ..Session::default()
        };
        assert_eq!(s.display_name(), "셸");
        s.process = Some("vim".into());
        assert_eq!(s.display_name(), "vim");
        s.agent = Some("claude".into());
        assert_eq!(s.display_name(), "Claude Code");
        s.agent = Some("my-bot".into());
        assert_eq!(s.display_name(), "My-Bot");
        s.label = "Work".into();
        assert_eq!(s.display_name(), "Work");
        s.title = Some("Fix login".into());
        assert_eq!(s.alert_name(), "Fix login");
    }

    #[test]
    fn holds_and_status_kinds() {
        assert!(still_holds(Kind::NeedsAttention, Some("blocked")));
        assert!(!still_holds(Kind::NeedsAttention, Some("working")));
        assert!(still_holds(Kind::Finished, Some("idle")) && still_holds(Kind::Finished, None));
        assert!(
            !still_holds(Kind::Finished, Some("working"))
                && !still_holds(Kind::Finished, Some("blocked"))
        );
        assert_eq!(status_alert_kind(Some("done")), Some(Kind::Finished));
        assert_eq!(status_alert_kind(Some("idle")), None);
    }

    #[test]
    fn payloads_are_sorted_and_clipped() {
        let session = Session {
            id: "w_1".into(),
            label: "A/B".into(),
            agent: Some("claude".into()),
            ..Session::default()
        };
        let alert = AgentAlert {
            kind: Kind::NeedsAttention,
            terminal_id: Some("w_1".into()),
            agent: None,
            title: String::new(),
            body: None,
        };
        assert_eq!(
            String::from_utf8(payload("AB:CD", &alert, &session)).unwrap(),
            r#"{"agent":"claude","mac":"AB:CD","name":"A\/B","status":"blocked","terminalId":"w_1","v":1}"#
        );
        assert_eq!(
            String::from_utf8(test_payload("M")).unwrap(),
            r#"{"kind":"test","mac":"M","v":1}"#
        );
        assert_eq!(clipped(&"가".repeat(130), 120).chars().count(), 120);
        assert!(clipped(&"가".repeat(130), 120).ends_with('…'));
        // Swift JSONSerialization(.sortedKeys) 골든(/tmp/bl-trust/push_golden.swift): 한글 그대로,
        // `/` 는 `\/`, 제어 문자는 `\u0001`.
        let golden = Session {
            label: "A/B 한글 \u{1}".into(),
            ..session.clone()
        };
        assert_eq!(
            String::from_utf8(payload("AB:CD", &alert, &golden)).unwrap(),
            "{\"agent\":\"claude\",\"mac\":\"AB:CD\",\"name\":\"A\\/B 한글 \\u0001\",\"status\":\"blocked\",\"terminalId\":\"w_1\",\"v\":1}"
        );
        // 제목 120·본문 240자를 모두 제어 문자(6바이트씩)로, mac 은 실제 지문 길이(95자) — 잘라도
        // 2234바이트를 넘으니 본문을 뺀다.
        let mac = ["AB"; 32].join(":");
        let custom = AgentAlert {
            kind: Kind::Custom,
            terminal_id: None,
            agent: None,
            title: "\u{1}".repeat(120),
            body: Some("\u{1}".repeat(240)),
        };
        let dropped = String::from_utf8(custom_payload(&mac, &custom)).unwrap();
        assert!(
            !dropped.contains("\"body\"") && dropped.len() <= MAX_PLAINTEXT_BYTES,
            "{}",
            dropped.len()
        );
        // 한도 안이면 본문 유지.
        let kept = AgentAlert {
            title: "T".into(),
            ..custom.clone()
        };
        assert!(
            String::from_utf8(custom_payload("M", &kept))
                .unwrap()
                .starts_with("{\"body\":\"\\u0001")
        );
        let short = AgentAlert {
            title: "T".into(),
            body: Some("hi".into()),
            ..custom
        };
        assert_eq!(
            String::from_utf8(custom_payload("M", &short)).unwrap(),
            r#"{"body":"hi","kind":"custom","mac":"M","title":"T","v":1}"#
        );
    }

    #[test]
    fn seal_opens_with_the_same_key_and_aad() {
        let key = [7u8; 32];
        let sealed = seal_with_nonce(b"hello", &key, [1u8; 12]).unwrap();
        // CryptoKit AES.GCM.seal 골든(같은 키·nonce·AAD).
        assert_eq!(sealed.ciphertext, "HoTl2/8D9c6VVs3fIAAr844e0ljr");
        assert_eq!(sealed.nonce, "AQEBAQEBAQEBAQEB");
        let mut data = STANDARD.decode(&sealed.ciphertext).unwrap();
        assert_eq!(data.len(), 5 + 16);
        assert_eq!(STANDARD.decode(&sealed.nonce).unwrap(), [1u8; 12]);
        let opener = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &key).unwrap());
        let plain = opener
            .open_in_place(
                Nonce::assume_unique_for_key([1u8; 12]),
                Aad::from(AAD),
                &mut data,
            )
            .unwrap();
        assert_eq!(plain, b"hello");
        assert!(seal(b"x", &[0u8; 31]).is_none());
    }

    #[test]
    fn backoff_and_relay_mapping() {
        let f = Duration::from_secs(5);
        let l = Duration::from_secs(600);
        assert_eq!(retry_delay(0, f, l, None), Duration::from_secs(5));
        assert_eq!(retry_delay(3, f, l, None), Duration::from_secs(40));
        assert_eq!(retry_delay(10, f, l, None), l);
        assert_eq!(
            retry_delay(0, f, l, Some(Duration::from_secs(9000))),
            Duration::from_secs(3600)
        );
        assert_eq!(retry_after(Some(" 30 ")), Some(Duration::from_secs(30)));
        assert_eq!(retry_after(Some("0")), None);
        let reply = |status, retry: Option<&str>| {
            Some(crate::macos::HttpReply {
                status,
                retry_after: retry.map(str::to_string),
            })
        };
        assert_eq!(delivery_for(reply(200, None)), Delivery::Sent);
        assert_eq!(delivery_for(reply(410, None)), Delivery::Gone);
        assert_eq!(
            delivery_for(reply(503, Some("7"))),
            Delivery::Retry(Some(Duration::from_secs(7)))
        );
        assert_eq!(delivery_for(reply(400, None)), Delivery::Failed);
        assert_eq!(delivery_for(None), Delivery::Retry(None));
    }

    #[test]
    fn gone_only_removes_the_same_handle() {
        let dir = std::env::temp_dir().join(format!("bl-push-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(PushTargetStore::FILE_NAME);
        let mut store = PushTargetStore::default();
        store.upsert(PushTarget {
            device_id: "P".into(),
            handle: "new".into(),
            key: vec![0; 32],
            updated_at: "2026-12-02T00:00:00Z".into(),
        });
        store.save(&path).unwrap();
        forget_handle(&path, "P", "old");
        assert!(PushTargetStore::load(&path).target("P").is_some());
        forget_handle(&path, "P", "new");
        assert!(PushTargetStore::load(&path).target("P").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Swift `AgentAlertCenterTests` 23개를 같은 시나리오·단언으로 옮긴 행동 시험.
#[cfg(test)]
mod center_tests {
    use std::collections::VecDeque;
    use std::sync::atomic::AtomicUsize;

    use super::*;

    const PIXEL_KEY: [u8; 32] = [0x11; 32];
    const GALAXY_KEY: [u8; 32] = [0x22; 32];

    /// 중계에 갔을 것을 적는다.
    #[derive(Default)]
    struct Relay {
        sent: Mutex<Vec<(String, Sealed)>>,
        answer: Mutex<Option<Delivery>>,
        /// 앞 호출들의 답(차례로), 다 쓰면 `answer`.
        script: Mutex<VecDeque<Delivery>>,
    }

    impl Relay {
        fn record(&self, handle: &str, sealed: &Sealed) -> Delivery {
            self.sent
                .lock()
                .unwrap()
                .push((handle.into(), sealed.clone()));
            self.script
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| self.answer.lock().unwrap().unwrap_or(Delivery::Sent))
        }

        fn set_answer(&self, value: Delivery) {
            *self.answer.lock().unwrap() = Some(value);
        }

        fn set_script(&self, answers: &[Delivery]) {
            *self.script.lock().unwrap() = answers.iter().copied().collect();
        }

        fn handles(&self) -> Vec<String> {
            self.sent
                .lock()
                .unwrap()
                .iter()
                .map(|(h, _)| h.clone())
                .collect()
        }

        fn count(&self) -> usize {
            self.sent.lock().unwrap().len()
        }

        fn statuses(&self) -> Vec<String> {
            self.sent
                .lock()
                .unwrap()
                .iter()
                .filter_map(|(_, s)| open(s, &PIXEL_KEY))
                .filter_map(|p| p.get("status").and_then(Json::as_str).map(str::to_string))
                .collect()
        }
    }

    struct Fixture {
        directory: PathBuf,
        trust: PathBuf,
        targets: PathBuf,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.directory);
        }
    }

    fn fixture() -> Fixture {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let directory = std::env::temp_dir().join(format!(
            "bl-alerts-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let trust = directory.join("trusted_devices.json");
        let targets = directory.join(PushTargetStore::FILE_NAME);
        std::fs::write(
            &trust,
            r#"{"devices":[
              {"id":"pixel","name":"Pixel","fingerprint":"AA","blocked":false},
              {"id":"galaxy","name":"Galaxy","fingerprint":"BB","blocked":true}
            ]}"#,
        )
        .unwrap();
        let mut store = PushTargetStore::default();
        for (id, handle, key) in [
            ("pixel", "h-pixel", PIXEL_KEY),
            ("galaxy", "h-galaxy", GALAXY_KEY),
            ("removed", "h-removed", PIXEL_KEY),
        ] {
            store.upsert(PushTarget {
                device_id: id.into(),
                handle: handle.into(),
                key: key.to_vec(),
                updated_at: String::new(),
            });
        }
        store.save(&targets).unwrap();
        Fixture {
            directory,
            trust,
            targets,
        }
    }

    struct Options {
        settle: Duration,
        runtime_alerts: bool,
        retry: Duration,
        lifetime: Duration,
    }

    impl Default for Options {
        fn default() -> Self {
            Self {
                settle: Duration::from_millis(30),
                runtime_alerts: true,
                retry: Duration::from_millis(10),
                lifetime: Duration::from_secs(3600),
            }
        }
    }

    fn center_with(fx: &Fixture, deliver: Deliver, options: Options) -> (Center, Receiver<Note>) {
        let config = Config {
            settle: options.settle,
            retry: options.retry,
            max_retry: MAX_RETRY_DELAY,
            lifetime: options.lifetime,
            deliver,
            mac: Arc::new(|| "MAC:FP".to_string()),
        };
        let (center, notes) = Center::new(fx.trust.clone(), fx.targets.clone(), config);
        center.set_runtime_sends_alerts(options.runtime_alerts);
        (center, notes)
    }

    fn center(fx: &Fixture, relay: &Arc<Relay>, options: Options) -> Center {
        let relay = relay.clone();
        center_with(fx, Arc::new(move |h, s| relay.record(h, s)), options).0
    }

    fn session(status: Option<&str>, id: &str, agent: Option<&str>) -> Session {
        Session {
            id: id.into(),
            label: "api".into(),
            status: status.map(str::to_string),
            agent: agent.map(str::to_string),
            ..Session::default()
        }
    }

    fn s(status: &str) -> Session {
        session(Some(status), "w5", Some("claude"))
    }

    fn alert(kind: Kind, id: Option<&str>, agent: Option<&str>) -> AgentAlert {
        let raw = match kind {
            Kind::Finished => "finished",
            Kind::NeedsAttention => "needs_attention",
            Kind::Custom => "custom",
        };
        AgentAlert {
            kind,
            terminal_id: id.map(str::to_string),
            agent: agent.map(str::to_string),
            title: format!("{} {raw}", agent.unwrap_or("agent")),
            body: Some("project".into()),
        }
    }

    fn a(kind: Kind) -> AgentAlert {
        alert(kind, Some("w5"), Some("claude"))
    }

    fn open(sealed: &Sealed, key: &[u8]) -> Option<Json> {
        let mut data = STANDARD.decode(&sealed.ciphertext).ok()?;
        let nonce: [u8; 12] = STANDARD.decode(&sealed.nonce).ok()?.try_into().ok()?;
        let key = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).ok()?);
        let plain = key
            .open_in_place(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(AAD),
                &mut data,
            )
            .ok()?;
        beamlink_protocol::parse_json(plain).ok()
    }

    fn text(json: &Json, key: &str) -> Option<String> {
        json.get(key).and_then(Json::as_str).map(str::to_string)
    }

    fn wait_for_first_send(relay: &Relay) {
        while relay.count() == 0 {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn last_registered(notes: &Receiver<Note>) -> Option<Vec<String>> {
        notes
            .try_iter()
            .filter_map(|n| match n {
                Note::Registered(ids) => Some(ids),
                _ => None,
            })
            .last()
    }

    #[test]
    fn a_waiting_agent_goes_to_each_paired_phone_sealed_with_its_key() {
        let fx = fixture();
        let relay = Arc::new(Relay::default());
        let alerts = center(&fx, &relay, Options::default());
        alerts.observe(vec![s("blocked")]);
        alerts.receive(a(Kind::NeedsAttention));
        alerts.settled();
        // 차단·미페어링 폰은 받지 않는다.
        assert_eq!(relay.handles(), ["h-pixel"]);
        let sealed = relay.sent.lock().unwrap()[0].1.clone();
        let payload = open(&sealed, &PIXEL_KEY).unwrap();
        assert_eq!(payload.get("v").and_then(Json::integer), Some(1));
        assert_eq!(text(&payload, "mac").as_deref(), Some("MAC:FP"));
        assert_eq!(text(&payload, "terminalId").as_deref(), Some("w5"));
        assert_eq!(text(&payload, "name").as_deref(), Some("api"));
        assert_eq!(text(&payload, "agent").as_deref(), Some("claude"));
        assert_eq!(text(&payload, "status").as_deref(), Some("blocked"));
        assert!(open(&sealed, &GALAXY_KEY).is_none());
    }

    /// 보낸 것마다 (종류, 만든 시각, 조용한 전송인가). 알림은 status, 지우기는 kind.
    fn sent(relay: &Relay) -> Vec<(String, i128, bool)> {
        relay
            .sent
            .lock()
            .unwrap()
            .iter()
            .map(|(_, sealed)| {
                let p = open(sealed, &PIXEL_KEY).unwrap();
                let what = text(&p, "status").or_else(|| text(&p, "kind")).unwrap();
                (what, p.get("at").unwrap().integer().unwrap(), sealed.quiet)
            })
            .collect()
    }

    #[test]
    fn a_seen_session_takes_its_alert_off_the_phone_once() {
        let fx = fixture();
        let relay = Arc::new(Relay::default());
        let alerts = center(&fx, &relay, Options::default());
        alerts.observe(vec![s("blocked")]);
        // 알림을 보낸 적 없는 세션은 지울 것이 없다.
        alerts.seen("w5");
        alerts.receive(a(Kind::NeedsAttention));
        alerts.settled();
        alerts.seen("w6");
        alerts.seen("w5");
        alerts.seen("w5");
        alerts.settled();
        let sent = sent(&relay);
        let kinds: Vec<_> = sent.iter().map(|(k, _, q)| (k.as_str(), *q)).collect();
        assert_eq!(kinds, [("blocked", false), ("clear", true)]);
        assert!(sent[1].1 >= sent[0].1, "{sent:?}");
    }

    #[test]
    fn a_session_seen_before_the_alert_goes_out_sends_nothing() {
        let fx = fixture();
        let relay = Arc::new(Relay::default());
        let alerts = center(
            &fx,
            &relay,
            Options {
                settle: Duration::from_millis(150),
                ..Options::default()
            },
        );
        alerts.observe(vec![s("blocked")]);
        alerts.receive(a(Kind::NeedsAttention));
        alerts.seen("w5");
        alerts.settled();
        assert_eq!(relay.count(), 0);
    }

    #[test]
    fn an_alert_seen_while_it_is_being_sent_is_cleared_when_it_lands() {
        let fx = fixture();
        let relay = Arc::new(Relay::default());
        let holder: Arc<OnceLock<Center>> = Arc::new(OnceLock::new());
        let (seen_by, record) = (holder.clone(), relay.clone());
        let deliver: Deliver = Arc::new(move |handle, sealed| {
            if !sealed.quiet {
                seen_by.get().unwrap().seen("w5");
            }
            record.record(handle, sealed)
        });
        let (alerts, _notes) = center_with(&fx, deliver, Options::default());
        let _ = holder.set(alerts.clone());
        alerts.observe(vec![s("blocked")]);
        alerts.receive(a(Kind::NeedsAttention));
        alerts.settled();
        let kinds: Vec<_> = sent(&relay).into_iter().map(|(k, ..)| k).collect();
        assert_eq!(kinds, ["blocked", "clear"]);
    }

    #[test]
    fn going_back_to_work_clears_the_alert_and_staying_put_does_not() {
        let fx = fixture();
        let relay = Arc::new(Relay::default());
        let alerts = center(&fx, &relay, Options::default());
        alerts.observe(vec![s("blocked")]);
        alerts.receive(a(Kind::NeedsAttention));
        alerts.settled();
        alerts.observe(vec![s("blocked")]);
        alerts.settled();
        assert_eq!(relay.count(), 1);
        alerts.observe(vec![s("working")]);
        alerts.observe(vec![s("working")]);
        alerts.settled();
        let kinds: Vec<_> = sent(&relay).into_iter().map(|(k, ..)| k).collect();
        assert_eq!(kinds, ["blocked", "clear"]);
    }

    #[test]
    fn a_finish_goes_out_whether_or_not_herdr_counts_it_as_seen() {
        let fx = fixture();
        let relay = Arc::new(Relay::default());
        let alerts = center(&fx, &relay, Options::default());
        alerts.observe(vec![s("idle"), session(Some("done"), "w6", Some("claude"))]);
        alerts.receive(a(Kind::Finished));
        alerts.receive(alert(Kind::Finished, Some("w6"), Some("claude")));
        alerts.settled();
        assert_eq!(relay.statuses(), ["done", "done"]);
    }

    #[test]
    fn an_alert_the_session_no_longer_shows_when_it_settles_is_dropped() {
        let fx = fixture();
        let relay = Arc::new(Relay::default());
        let alerts = center(
            &fx,
            &relay,
            Options {
                settle: Duration::from_millis(150),
                ..Options::default()
            },
        );
        alerts.observe(vec![
            s("blocked"),
            session(Some("idle"), "w6", Some("claude")),
        ]);
        alerts.receive(a(Kind::NeedsAttention));
        alerts.receive(alert(Kind::Finished, Some("w6"), Some("claude")));
        alerts.observe(vec![
            s("working"),
            session(Some("working"), "w6", Some("claude")),
        ]);
        alerts.settled();
        assert_eq!(relay.count(), 0);
    }

    #[test]
    fn a_newer_alert_replaces_one_still_settling() {
        let fx = fixture();
        let relay = Arc::new(Relay::default());
        let alerts = center(
            &fx,
            &relay,
            Options {
                settle: Duration::from_millis(150),
                ..Options::default()
            },
        );
        alerts.observe(vec![s("blocked")]);
        alerts.receive(a(Kind::Finished));
        alerts.receive(a(Kind::NeedsAttention));
        alerts.settled();
        assert_eq!(relay.statuses(), ["blocked"]);
    }

    #[test]
    fn with_runtime_alerts_a_status_change_alone_sends_nothing() {
        let fx = fixture();
        let relay = Arc::new(Relay::default());
        let alerts = center(&fx, &relay, Options::default());
        for status in ["working", "blocked", "working", "done"] {
            alerts.observe(vec![s(status)]);
        }
        alerts.settled();
        assert_eq!(relay.count(), 0, "herdr's agent.alert is the only trigger");
    }

    #[test]
    fn an_older_runtime_without_alerts_keeps_the_status_transitions() {
        let fx = fixture();
        let relay = Arc::new(Relay::default());
        let alerts = center(
            &fx,
            &relay,
            Options {
                settle: Duration::from_millis(150),
                runtime_alerts: false,
                ..Options::default()
            },
        );
        // 처음 볼 때 이미 기다리는 중(런치): 알림 없음. Mac 에서 본 것·정착 전 복귀도 없음.
        for status in [
            "blocked", "working", "idle", "working", "blocked", "working",
        ] {
            alerts.observe(vec![s(status)]);
        }
        alerts.settled();
        assert_eq!(relay.count(), 0);
        // 안 본 끝남과 입력 대기는 한 번씩 간다.
        alerts.observe(vec![s("done")]);
        alerts.observe(vec![s("done")]);
        alerts.settled();
        alerts.observe(vec![s("working")]);
        alerts.observe(vec![s("blocked")]);
        alerts.settled();
        assert_eq!(relay.statuses(), ["done", "blocked"]);
    }

    #[test]
    fn a_closed_session_cancels_its_pending_alert() {
        let fx = fixture();
        let relay = Arc::new(Relay::default());
        let alerts = center(
            &fx,
            &relay,
            Options {
                settle: Duration::from_millis(150),
                ..Options::default()
            },
        );
        alerts.observe(vec![s("idle")]);
        alerts.receive(a(Kind::Finished));
        alerts.observe(Vec::new());
        alerts.settled();
        assert_eq!(relay.count(), 0);
    }

    #[test]
    fn herdrs_label_names_an_agent_it_does_not_detect() {
        let fx = fixture();
        let relay = Arc::new(Relay::default());
        let alerts = center(&fx, &relay, Options::default());
        alerts.observe(vec![session(Some("idle"), "w5", None)]);
        alerts.receive(alert(Kind::Finished, Some("w5"), Some("xita")));
        alerts.settled();
        let sealed = relay.sent.lock().unwrap()[0].1.clone();
        assert_eq!(
            text(&open(&sealed, &PIXEL_KEY).unwrap(), "agent").as_deref(),
            Some("xita")
        );
    }

    #[test]
    fn a_custom_notification_goes_out_at_once_with_its_title_and_body() {
        let fx = fixture();
        let relay = Arc::new(Relay::default());
        let alerts = center(
            &fx,
            &relay,
            Options {
                settle: Duration::from_secs(60),
                ..Options::default()
            },
        );
        alerts.receive(AgentAlert {
            kind: Kind::Custom,
            terminal_id: None,
            agent: None,
            title: "build failed".into(),
            body: Some("cargo test".into()),
        });
        alerts.settled();
        assert_eq!(relay.handles(), ["h-pixel"]);
        let payload = open(&relay.sent.lock().unwrap()[0].1, &PIXEL_KEY).unwrap();
        assert_eq!(text(&payload, "kind").as_deref(), Some("custom"));
        assert_eq!(text(&payload, "title").as_deref(), Some("build failed"));
        assert_eq!(text(&payload, "body").as_deref(), Some("cargo test"));
        // 터미널 없음: custom 을 모르는 이전 폰은 잘못된 알림 대신 버린다.
        assert!(payload.get("terminalId").is_none());
        assert!(payload.get("status").is_none());
    }

    #[test]
    fn the_runtime_event_parses() {
        let event = |t: &str| beamlink_protocol::parse_json(t.as_bytes()).unwrap();
        assert_eq!(
            AgentAlert::from_event(&event(
                r#"{"type":"agent.alert","kind":"needs_attention","terminalId":"w5","agent":"xita","title":"xita needs attention","body":null}"#
            )),
            Some(AgentAlert {
                kind: Kind::NeedsAttention,
                terminal_id: Some("w5".into()),
                agent: Some("xita".into()),
                title: "xita needs attention".into(),
                body: None,
            })
        );
        assert_eq!(
            AgentAlert::from_event(&event(
                r#"{"type":"agent.alert","kind":"custom","terminalId":null,"title":"hi"}"#
            ))
            .map(|a| a.kind),
            Some(Kind::Custom)
        );
        assert!(
            AgentAlert::from_event(&event(
                r#"{"type":"agent.alert","kind":"finished","title":"x finished"}"#
            ))
            .is_none()
        );
        assert!(
            AgentAlert::from_event(&event(
                r#"{"type":"agent.status","kind":"finished","terminalId":"w5","title":"t"}"#
            ))
            .is_none()
        );
        assert!(
            AgentAlert::from_event(&event(
                r#"{"type":"agent.alert","kind":"updated","terminalId":"w5","title":"t"}"#
            ))
            .is_none()
        );
    }

    #[test]
    fn a_phone_the_relay_forgot_is_dropped() {
        let fx = fixture();
        let relay = Arc::new(Relay::default());
        relay.set_answer(Delivery::Gone);
        let relay2 = relay.clone();
        let (alerts, notes) = center_with(
            &fx,
            Arc::new(move |h, s| relay2.record(h, s)),
            Options::default(),
        );
        alerts.refresh_registrations();
        assert!(
            last_registered(&notes)
                .unwrap()
                .contains(&"pixel".to_string())
        );
        assert_eq!(alerts.send_test("pixel"), Delivery::Gone);
        assert!(PushTargetStore::load(&fx.targets).target("pixel").is_none());
        assert!(
            !last_registered(&notes)
                .unwrap()
                .contains(&"pixel".to_string())
        );
    }

    #[test]
    fn the_test_alert_goes_to_that_phone_only() {
        let fx = fixture();
        let relay = Arc::new(Relay::default());
        let alerts = center(&fx, &relay, Options::default());
        assert_eq!(alerts.send_test("pixel"), Delivery::Sent);
        assert_eq!(alerts.send_test("galaxy"), Delivery::Failed); // 차단
        assert_eq!(relay.handles(), ["h-pixel"]);
        let payload = open(&relay.sent.lock().unwrap()[0].1, &PIXEL_KEY).unwrap();
        assert_eq!(text(&payload, "kind").as_deref(), Some("test"));
        assert_eq!(text(&payload, "mac").as_deref(), Some("MAC:FP"));
    }

    #[test]
    fn forgetting_a_removed_phone() {
        let fx = fixture();
        forget_device(&fx.targets, "pixel");
        let ids: HashSet<String> = PushTargetStore::load(&fx.targets)
            .targets
            .into_iter()
            .map(|t| t.device_id)
            .collect();
        assert_eq!(ids, ["galaxy".to_string(), "removed".to_string()].into());
    }

    #[test]
    fn a_busy_relay_is_tried_again_until_it_takes_the_alert() {
        let fx = fixture();
        let relay = Arc::new(Relay::default());
        relay.set_script(&[Delivery::Retry(None), Delivery::Retry(None)]);
        let alerts = center(&fx, &relay, Options::default());
        alerts.observe(vec![s("blocked")]);
        alerts.receive(a(Kind::NeedsAttention));
        alerts.settled();
        assert_eq!(relay.handles(), ["h-pixel", "h-pixel", "h-pixel"]);
    }

    #[test]
    fn a_scripts_notification_is_retried_too() {
        let fx = fixture();
        let relay = Arc::new(Relay::default());
        relay.set_script(&[Delivery::Retry(None)]);
        let alerts = center(&fx, &relay, Options::default());
        alerts.receive(AgentAlert {
            kind: Kind::Custom,
            terminal_id: None,
            agent: None,
            title: "build failed".into(),
            body: None,
        });
        alerts.settled();
        assert_eq!(relay.count(), 2);
    }

    #[test]
    fn other_failures_and_the_test_alert_are_not_retried() {
        let fx = fixture();
        let relay = Arc::new(Relay::default());
        relay.set_answer(Delivery::Failed);
        let alerts = center(&fx, &relay, Options::default());
        alerts.observe(vec![s("blocked")]);
        alerts.receive(a(Kind::NeedsAttention));
        alerts.settled();
        assert_eq!(
            relay.count(),
            1,
            "a refused alert (400) would be refused again"
        );
        relay.set_answer(Delivery::Retry(None));
        assert_eq!(alerts.send_test("pixel"), Delivery::Retry(None));
        assert_eq!(
            relay.count(),
            2,
            "the Devices pane shows the result at once instead"
        );
    }

    #[test]
    fn a_retry_stops_once_the_session_moved_on() {
        let fx = fixture();
        let relay = Arc::new(Relay::default());
        relay.set_script(&[Delivery::Retry(None)]);
        let alerts = center(
            &fx,
            &relay,
            Options {
                retry: Duration::from_millis(500),
                ..Options::default()
            },
        );
        alerts.observe(vec![s("blocked")]);
        alerts.receive(a(Kind::NeedsAttention));
        // 첫 시도는 거절, 두 번째 전에 사용자가 Mac 에서 답한다.
        wait_for_first_send(&relay);
        alerts.observe(vec![s("working")]);
        alerts.settled();
        assert_eq!(relay.count(), 1);
    }

    #[test]
    fn a_newer_alert_cancels_the_retries_of_the_old_one() {
        let fx = fixture();
        let relay = Arc::new(Relay::default());
        relay.set_script(&[Delivery::Retry(None)]);
        let alerts = center(
            &fx,
            &relay,
            Options {
                retry: Duration::from_millis(500),
                ..Options::default()
            },
        );
        alerts.observe(vec![s("blocked")]);
        alerts.receive(a(Kind::NeedsAttention));
        wait_for_first_send(&relay);
        alerts.observe(vec![s("done")]);
        alerts.receive(a(Kind::Finished));
        alerts.settled();
        assert_eq!(relay.statuses(), ["blocked", "done"]);
    }

    #[test]
    fn a_retry_that_would_land_after_the_alerts_lifetime_is_dropped() {
        let fx = fixture();
        let relay = Arc::new(Relay::default());
        relay.set_answer(Delivery::Retry(None));
        // 재시도를 예약했다면 정착에 몇 분이 걸린다.
        let alerts = center(
            &fx,
            &relay,
            Options {
                retry: Duration::from_secs(120),
                lifetime: Duration::from_secs(1),
                ..Options::default()
            },
        );
        alerts.observe(vec![s("blocked")]);
        alerts.receive(a(Kind::NeedsAttention));
        alerts.settled();
        assert_eq!(relay.count(), 1);
    }

    #[test]
    fn retry_delays_double_up_to_a_cap_and_follow_the_relay() {
        let delay = |attempt, after| {
            retry_delay(
                attempt,
                Duration::from_secs(5),
                Duration::from_secs(600),
                after,
            )
        };
        assert_eq!(delay(0, None), Duration::from_secs(5));
        assert_eq!(delay(1, None), Duration::from_secs(10));
        assert_eq!(delay(6, None), Duration::from_secs(320));
        assert_eq!(delay(7, None), Duration::from_secs(600));
        assert_eq!(delay(100, None), Duration::from_secs(600));
        assert_eq!(
            delay(0, Some(Duration::from_secs(30))),
            Duration::from_secs(30)
        );
        assert_eq!(
            delay(0, Some(Duration::from_millis(1))),
            Duration::from_secs(1)
        );
        assert_eq!(
            delay(0, Some(Duration::from_secs(7200))),
            Duration::from_secs(3600)
        );
        assert_eq!(retry_after(Some("30")), Some(Duration::from_secs(30)));
        assert_eq!(retry_after(Some(" 5 ")), Some(Duration::from_secs(5)));
        assert_eq!(retry_after(None), None);
        assert_eq!(retry_after(Some("0")), None);
        assert_eq!(retry_after(Some("Wed, 21 Oct 2026 07:28:00 GMT")), None);
    }

    #[test]
    fn a_late_410_for_an_old_handle_keeps_the_phones_new_registration() {
        let fx = fixture();
        let path = fx.targets.clone();
        // 알림이 가는 사이 폰이 다시 붙어 새 handle 을 등록한다.
        let (alerts, _notes) = center_with(
            &fx,
            Arc::new(move |_, _| {
                let mut store = PushTargetStore::load(&path);
                store.upsert(PushTarget {
                    device_id: "pixel".into(),
                    handle: "h-pixel-new".into(),
                    key: PIXEL_KEY.to_vec(),
                    updated_at: String::new(),
                });
                let _ = store.save(&path);
                Delivery::Gone
            }),
            Options::default(),
        );
        assert_eq!(alerts.send_test("pixel"), Delivery::Gone);
        assert_eq!(
            PushTargetStore::load(&fx.targets)
                .target("pixel")
                .map(|t| t.handle.clone())
                .as_deref(),
            Some("h-pixel-new")
        );
    }

    #[test]
    fn long_text_is_cut_so_the_relay_takes_it() {
        let mac = "AB:".repeat(32);
        let custom = custom_payload(
            &mac,
            &AgentAlert {
                kind: Kind::Custom,
                terminal_id: None,
                agent: None,
                title: "가".repeat(1000),
                body: Some("🙂".repeat(5000)),
            },
        );
        let parsed = beamlink_protocol::parse_json(&custom).unwrap();
        let title = text(&parsed, "title").unwrap();
        assert_eq!(title.chars().count(), 120);
        assert_eq!(text(&parsed, "body").unwrap().chars().count(), 240);
        assert!(title.ends_with('…'));
        assert!(seal(&custom, &PIXEL_KEY).unwrap().ciphertext.len() <= 3000);
        // 제어 문자는 JSON 에서 6배: 알림을 잃는 대신 본문을 뺀다.
        let escaped = custom_payload(
            &mac,
            &AgentAlert {
                kind: Kind::Custom,
                terminal_id: None,
                agent: None,
                title: "\u{1}".repeat(500),
                body: Some("\u{1}".repeat(500)),
            },
        );
        let fitted = beamlink_protocol::parse_json(&escaped).unwrap();
        assert!(fitted.get("title").is_some());
        assert!(fitted.get("body").is_none());
        assert!(seal(&escaped, &PIXEL_KEY).unwrap().ciphertext.len() <= 3000);
        // 짧은 세션 이름은 그대로, 긴 것은 같은 방식으로 자른다.
        let short = payload("MAC:FP", &a(Kind::Finished), &s("idle"));
        assert_eq!(
            text(&beamlink_protocol::parse_json(&short).unwrap(), "name").as_deref(),
            Some("api")
        );
        let long = payload(
            "MAC:FP",
            &a(Kind::Finished),
            &Session {
                id: "w5".into(),
                label: "x".repeat(400),
                status: Some("idle".into()),
                ..Session::default()
            },
        );
        assert_eq!(
            text(&beamlink_protocol::parse_json(&long).unwrap(), "name")
                .unwrap()
                .chars()
                .count(),
            120
        );
    }

    #[test]
    fn payload_names_the_terminal_title_when_there_is_one() {
        let name = |session: Session| {
            text(
                &beamlink_protocol::parse_json(&payload("MAC:FP", &a(Kind::Finished), &session))
                    .unwrap(),
                "name",
            )
            .unwrap()
        };
        let titled = Session {
            id: "w5".into(),
            label: "Xita".into(),
            status: Some("idle".into()),
            agent: Some("xita".into()),
            title: Some("홈페이지 개선 배포".into()),
            ..Session::default()
        };
        assert_eq!(name(titled.clone()), "홈페이지 개선 배포");
        assert_eq!(name(s("idle")), "api");
        let empty = Session {
            id: "w5".into(),
            label: "api".into(),
            title: Some(String::new()),
            ..Session::default()
        };
        assert_eq!(name(empty), "api");
        let long = Session {
            title: Some("가".repeat(400)),
            ..titled
        };
        assert_eq!(name(long).chars().count(), 120);
    }
}
