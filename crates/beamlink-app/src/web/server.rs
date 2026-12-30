//! 웹 접근 서버 I/O(Swift `WebAccessServer`·`WebConnection`).
//!
//! Swift 는 직렬 큐 하나에서 모든 상태를 다뤘다. 여기서는 `Core` 를 잠금 하나로 묶어 같은 의미를
//! 낸다. 연결마다 읽기 스레드와 쓰기 스레드를 따로 둔다 — 읽지 않는 브라우저에 쓰느라 서버 전체가
//! 막히지 않게(쓰기는 큐에 넣고 outstanding 바이트만 센다). 5초 타이머가 승인 만료·유휴·닫기 유예를
//! 본다. 앱 통지는 채널로 메인 스레드에 넘긴다.

use std::collections::{HashMap, HashSet};
use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use beamlink_protocol::Json;
use sha2::{Digest, Sha256};

use super::http::{ParseError, Parser, Request, Response};
use super::pairing::{Browser, BrowserStore, PairingBook, PairingRequest, Poll, REQUEST_LIFETIME};
use super::policy::{self, Reach};
use super::websocket::{self, Decoder, Message, Opcode};
use crate::trust_store::quoted;

pub const DEFAULT_PORT: u16 = 8485;
const MAX_CONNECTIONS: usize = 48;
const TIMER: Duration = Duration::from_secs(5);
/// 읽지 않은 출력이 이만큼 쌓이면 끊고 다시 붙게 한다.
const MAX_OUTSTANDING_BYTES: usize = 8 << 20;
const HTTP_IDLE: Duration = Duration::from_secs(60);
/// 백그라운드 탭이 페이지의 20초 ping 을 1분까지 늘릴 수 있다.
const SOCKET_IDLE: Duration = Duration::from_secs(120);
const AUTH_DEADLINE: Duration = Duration::from_secs(10);
/// 닫기 프레임을 받을 여유. 넘기면 강제로 끊는다.
const CLOSE_GRACE: Duration = Duration::from_secs(5);
/// accept 대기 중 정지 요청을 보는 간격.
const ACCEPT_POLL: Duration = Duration::from_millis(50);

/// 에셋 이름 → 내용(앱이 번들·개발 폴더에서 찾는다).
type AssetLoader = Box<dyn Fn(&str) -> Option<Vec<u8>> + Send>;

/// 공개 에셋 이름 → Content-Type. 그 밖은 내보내지 않는다.
pub const ASSET_TYPES: [(&str, &str); 11] = [
    ("index.html", "text/html; charset=utf-8"),
    ("app.js", "text/javascript; charset=utf-8"),
    ("keys.js", "text/javascript; charset=utf-8"),
    // 화면 보기(웹 접속의 확장, Tailscale HTTPS 에서만 쓴다).
    ("screen.js", "text/javascript; charset=utf-8"),
    ("app.css", "text/css; charset=utf-8"),
    ("xterm.mjs", "text/javascript; charset=utf-8"),
    ("xterm-addon-fit.mjs", "text/javascript; charset=utf-8"),
    ("xterm.css", "text/css; charset=utf-8"),
    ("icon.svg", "image/svg+xml"),
    ("icon.png", "image/png"),
    ("manifest.webmanifest", "application/manifest+json"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Configuration {
    pub port: u16,
    pub reach: Reach,
    /// 페이지에 보이는 이름.
    pub mac_name: String,
    /// 이 Mac 을 뜻하는 소문자 호스트 이름(Host 헤더 검사).
    pub mac_host_names: HashSet<String>,
    /// 터미널 브리지가 붙을 런타임 상태 폴더(브리지는 gui.sock 클라이언트 단위에서 붙는다).
    pub runtime_state_directory: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Stopped,
    Starting,
    Running(u16),
    Failed(String),
}

/// 앱(메인 스레드)으로 가는 알림.
#[derive(Debug, Clone)]
pub enum Event {
    State(State),
    PairingRequest(PairingRequest),
    /// 묻던 요청이 사라졌다(답함·만료).
    PairingClosed(String),
    Browsers(Vec<Browser>, HashSet<String>),
    SignInCode(String),
    /// 앱 로그에 남길 한 줄(웹 소켓·화면 보기가 끝난 사유).
    Log(String),
}

enum Phase {
    Http,
    AwaitingAuth(Instant),
    Open,
    Closed,
}

/// 쓰기 스레드로 가는 바이트와 "보낸 뒤 닫기" 여부.
struct Outgoing(Vec<u8>, bool);

/// 연결 하나의 쓰기 큐(터미널 브리지·화면 중계가 쓴다). 서버 잠금 없이 넣는다 — gui.sock 콜백이 서버
/// 잠금과 엇갈리지 않게. 출력이 밀려 끊어야 할 때만 다른 스레드에서 잠금을 잡는다.
#[derive(Clone)]
pub struct Outbox {
    writer: Sender<Outgoing>,
    outstanding: Arc<AtomicUsize>,
    core: Weak<Mutex<Core>>,
    id: u64,
    /// 앱 알림 채널(서버 잠금 없이 로그를 보낸다 — 서버가 잠금을 쥔 채 중계를 멈출 때도 안전하게).
    events: Sender<Event>,
}

impl Outbox {
    pub fn send_json(&self, text: &str) {
        self.push(websocket::frame(Opcode::Text, text.as_bytes()));
    }

    /// 이 연결의 일을 앱 로그에 한 줄 남긴다.
    pub fn log(&self, message: &str) {
        let _ = self
            .events
            .send(Event::Log(format!("Web connection {}: {message}", self.id)));
    }

    /// 터미널 출력. 읽지 않는 브라우저(미응답 8MiB)는 1001 로 끊어 다시 붙게 한다.
    pub fn send_binary(&self, data: &[u8]) {
        if self.outstanding.load(Ordering::SeqCst) >= MAX_OUTSTANDING_BYTES {
            let core = self.core.clone();
            let id = self.id;
            let _ = std::thread::Builder::new()
                .name("com.getbeamlink.web.backlog".into())
                .spawn(move || {
                    if let Some(core) = core.upgrade() {
                        core.lock().unwrap_or_else(|e| e.into_inner()).close_socket(
                            id,
                            websocket::GOING_AWAY,
                            "output backlog over 8 MiB",
                        );
                    }
                });
            return;
        }
        self.push(websocket::frame(Opcode::Binary, data));
    }

    fn push(&self, data: Vec<u8>) {
        let len = data.len();
        self.outstanding.fetch_add(len, Ordering::SeqCst);
        if self.writer.send(Outgoing(data, false)).is_err() {
            self.outstanding.fetch_sub(len, Ordering::SeqCst);
        }
    }
}

struct Connection {
    peer: String,
    browser: Option<Browser>,
    bridge: Option<super::bridge::Bridge>,
    /// 화면 보기 중계(브라우저가 `screen.start` 를 보낸 뒤).
    screen: Option<super::screen::ScreenRelay>,
    /// 이 소켓의 상대 주소가 화면 보기 허용 범위다(`screen_allowed`).
    screen_allowed: bool,
    phase: Phase,
    parser: Parser,
    decoder: Decoder,
    stream: TcpStream,
    writer: Option<Sender<Outgoing>>,
    outstanding: Arc<AtomicUsize>,
    last_activity: Instant,
    closing_since: Option<Instant>,
    peer_closed: bool,
    close_after_reply: bool,
}

struct Core {
    configuration: Option<Configuration>,
    store: BrowserStore,
    pairing: PairingBook,
    connections: HashMap<u64, Connection>,
    next_id: u64,
    assets: AssetLoader,
    asset_cache: HashMap<String, (Vec<u8>, String)>,
    events: Sender<Event>,
    /// 지금 서버 세대(정지·재시작하면 올라간다). 이전 세대의 accept·타이머 스레드가 멈춘다.
    generation: u64,
    /// 자기 자신(Outbox 가 밀린 연결을 닫을 때). 순환 참조가 되지 않게 약한 참조.
    this: Weak<Mutex<Core>>,
    /// 화면 보기가 붙을 이 Mac 의 Host(수신 중일 때만). 앱이 Host 상태에 맞춰 넣는다.
    screen_access: Option<super::screen::ScreenAccess>,
}

#[derive(Clone)]
pub struct Server {
    core: Arc<Mutex<Core>>,
    running: Arc<AtomicBool>,
}

fn now_seconds() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

impl Server {
    pub fn new(
        store_path: PathBuf,
        assets: impl Fn(&str) -> Option<Vec<u8>> + Send + 'static,
    ) -> (Self, Receiver<Event>) {
        let (events, rx) = channel();
        let store = BrowserStore::load(store_path);
        let core = Arc::new_cyclic(|this| {
            Mutex::new(Core {
                configuration: None,
                store,
                pairing: PairingBook::default(),
                connections: HashMap::new(),
                next_id: 1,
                assets: Box::new(assets),
                asset_cache: HashMap::new(),
                events,
                generation: 0,
                this: this.clone(),
                screen_access: None,
            })
        });
        (
            Self {
                core,
                running: Arc::new(AtomicBool::new(false)),
            },
            rx,
        )
    }

    fn lock(&self) -> MutexGuard<'_, Core> {
        self.core.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 멈추고 새 설정으로 다시 띄운다. 바인드 실패는 Failed.
    pub fn start(&self, configuration: Configuration) {
        let mut core = self.lock();
        core.stop_locked();
        core.generation += 1;
        let generation = core.generation;
        core.configuration = Some(configuration.clone());
        core.report(State::Starting);
        let address = match configuration.reach {
            Reach::ThisMac => SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), configuration.port),
            // [::] 는 macOS 에서 IPv4 도 받는다(IPv4-mapped 로 온다 — 정책이 IPv4 규칙을 쓴다).
            Reach::Network => {
                SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), configuration.port)
            }
        };
        let listener = match TcpListener::bind(address).and_then(|l| {
            l.set_nonblocking(true)?;
            Ok(l)
        }) {
            Ok(listener) => listener,
            Err(error) => {
                let message = if error.kind() == ErrorKind::AddrInUse {
                    "The port is already in use".to_string()
                } else {
                    error.to_string()
                };
                core.configuration = None;
                core.report(State::Failed(message));
                return;
            }
        };
        core.report(State::Running(configuration.port));
        core.publish_browsers();
        drop(core);
        self.running.store(true, Ordering::SeqCst);
        let server = self.clone();
        let _ = std::thread::Builder::new()
            .name("com.getbeamlink.web.accept".into())
            .spawn(move || server.accept_loop(listener, generation));
        let server = self.clone();
        let _ = std::thread::Builder::new()
            .name("com.getbeamlink.web.timer".into())
            .spawn(move || server.timer_loop(generation));
    }

    pub fn stop(&self) {
        let mut core = self.lock();
        core.stop_locked();
        core.generation += 1;
        core.report(State::Stopped);
    }

    fn current(&self, generation: u64) -> bool {
        self.lock().generation == generation
    }

    fn accept_loop(&self, listener: TcpListener, generation: u64) {
        while self.current(generation) {
            match listener.accept() {
                Ok((stream, peer)) => self.accept(stream, peer.ip(), generation),
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    std::thread::sleep(ACCEPT_POLL)
                }
                Err(_) => std::thread::sleep(ACCEPT_POLL),
            }
        }
    }

    fn timer_loop(&self, generation: u64) {
        loop {
            std::thread::sleep(TIMER);
            let mut core = self.lock();
            if core.generation != generation {
                return;
            }
            for request in core.pairing.prune(now_seconds()) {
                core.notify(Event::PairingClosed(request.id));
            }
            let ids: Vec<u64> = core.connections.keys().copied().collect();
            for id in ids {
                core.check_idle(id);
            }
        }
    }

    fn accept(&self, stream: TcpStream, peer: IpAddr, generation: u64) {
        let mut core = self.lock();
        let allowed = core.generation == generation
            && core.connections.len() < MAX_CONNECTIONS
            && core.configuration.as_ref().is_some_and(|c| match c.reach {
                Reach::Network => policy::is_allowed_peer(peer),
                Reach::ThisMac => policy::is_loopback(peer),
            });
        if !allowed {
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
        let _ = stream.set_nonblocking(false);
        let (Ok(read_half), Ok(write_half)) = (stream.try_clone(), stream.try_clone()) else {
            return;
        };
        let id = core.next_id;
        core.next_id += 1;
        let (tx, rx) = channel();
        let outstanding = Arc::new(AtomicUsize::new(0));
        core.connections.insert(
            id,
            Connection {
                peer: address_string(peer),
                browser: None,
                bridge: None,
                screen: None,
                screen_allowed: false,
                phase: Phase::Http,
                parser: Parser::default(),
                decoder: Decoder::default(),
                stream,
                writer: Some(tx),
                outstanding: outstanding.clone(),
                last_activity: Instant::now(),
                closing_since: None,
                peer_closed: false,
                close_after_reply: false,
            },
        );
        drop(core);
        let server = self.clone();
        let _ = std::thread::Builder::new()
            .name("com.getbeamlink.web.write".into())
            .spawn(move || server.write_loop(id, write_half, rx, outstanding));
        let server = self.clone();
        let _ = std::thread::Builder::new()
            .name("com.getbeamlink.web.read".into())
            .spawn(move || server.read_loop(id, read_half));
    }

    fn read_loop(&self, id: u64, mut stream: TcpStream) {
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            let result = stream.read(&mut buffer);
            let mut core = self.lock();
            if !core.connections.contains_key(&id) {
                return;
            }
            match result {
                Ok(0) => {
                    core.log_socket_end(id, "the browser side closed the connection");
                    // 상대가 보내기를 끝냈다: 남은 답을 다 보낸 뒤 닫는다.
                    let connection = core
                        .connections
                        .get_mut(&id)
                        .unwrap_or_else(|| unreachable!());
                    connection.peer_closed = true;
                    if connection.outstanding.load(Ordering::SeqCst) == 0 {
                        core.close(id, false);
                    }
                    return;
                }
                Ok(n) => {
                    if let Some(connection) = core.connections.get_mut(&id) {
                        connection.last_activity = Instant::now();
                    }
                    core.consume(id, &buffer[..n]);
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => {
                    core.log_socket_end(id, &format!("read error: {error}"));
                    core.close(id, false);
                    return;
                }
            }
        }
    }

    fn write_loop(
        &self,
        id: u64,
        mut stream: TcpStream,
        rx: Receiver<Outgoing>,
        outstanding: Arc<AtomicUsize>,
    ) {
        for Outgoing(data, then_close) in rx {
            let failed = stream.write_all(&data).is_err();
            outstanding.fetch_sub(data.len(), Ordering::SeqCst);
            let mut core = self.lock();
            let peer_closed = core.connections.get(&id).is_some_and(|c| c.peer_closed);
            if failed {
                core.log_socket_end(id, "write to the browser failed");
            }
            if failed || then_close || (peer_closed && outstanding.load(Ordering::SeqCst) == 0) {
                core.close(id, false);
            }
            if failed {
                break;
            }
        }
        // 큐가 닫혔다(정상 닫기): 쌓인 출력을 다 보냈으니 FIN.
        let _ = stream.shutdown(Shutdown::Both);
    }

    // ── 앱 동작 ──

    /// 브라우저 승인 요청에 대한 Mac 의 답.
    pub fn answer(&self, id: &str, approve: bool) {
        let mut core = self.lock();
        let Some(request) = core.pairing.request(id).cloned() else {
            return;
        };
        let mut token = None;
        if approve {
            token = core
                .store
                .add(
                    &request.browser_name,
                    Some(&request.address),
                    now_seconds() as i64,
                )
                .map(|(_, token)| token);
            core.publish_browsers();
        }
        core.pairing.decide(id, token, now_seconds());
        core.notify(Event::PairingClosed(id.to_string()));
    }

    pub fn remove_browser(&self, id: &str) {
        let mut core = self.lock();
        core.store.remove(id);
        core.revoke_where(|b| b.id == id);
        core.publish_browsers();
    }

    pub fn remove_all_browsers(&self) {
        let mut core = self.lock();
        core.store.remove_all();
        core.revoke_where(|_| true);
        core.publish_browsers();
    }

    /// `/?signin=<code>` 용 1회 코드(10분). 결과는 [`Event::SignInCode`].
    pub fn make_sign_in_code(&self) {
        let mut core = self.lock();
        let code = core.pairing.issue_link(now_seconds());
        core.notify(Event::SignInCode(code));
    }

    pub fn refresh_browsers(&self) {
        self.lock().publish_browsers();
    }

    /// 화면 보기가 붙을 이 Mac 의 Host(수신이 꺼지면 None). 이미 연 화면 보기는 Host 쪽이 끝나면 스스로 닫힌다.
    pub fn set_screen_access(&self, access: Option<super::screen::ScreenAccess>) {
        self.lock().screen_access = access;
    }
}

/*
 * 브라우저 화면 보기 허용 (웹 접속의 확장)
 *
 * 변경 전 정책 - Tailscale HTTPS(`tailscale serve` 가 이 Mac 안에서 TLS 를 풀어 loopback 으로 넘긴 요청, Host 가
 *   `*.ts.net`)로 연 소켓만 화면 보기를 켤 수 있었다. 같은 네트워크 http 접속은 터미널만.
 * 변경 후 정책 - 웹 접속 허용 범위(루프백·사설망·Tailscale·IPv6 ULA/링크로컬, `policy::is_allowed_peer`)에서 연
 *   인증된 소켓이면 http·https 모두 화면 보기를 켤 수 있다. 영상이 오가는 UDP 도 같은 범위만 받는다(`web::rtc`).
 * 변경 이유 - 영상을 WebRTC 로 바꿔 브라우저 디코더(WebCodecs)의 보안 연결 조건이 없어졌다(2026-12-14
 *   결정. 비보안 http 의 Chrome 수신을 2026-12-15 스파이크로 확인).
 * 영향 범위 - 인증된 웹 소켓의 `screen.*` 메시지와 welcome 의 `screen` 값. 공인 주소는 TCP 수락 단계에서
 *   이미 막히고 여기서도 거절한다.
 */
fn screen_allowed(peer: &str) -> bool {
    peer.parse::<IpAddr>().is_ok_and(policy::is_allowed_peer)
}

fn address_string(peer: IpAddr) -> String {
    match peer {
        IpAddr::V6(v6) => v6
            .to_ipv4_mapped()
            .map_or_else(|| v6.to_string(), |v4| v4.to_string()),
        IpAddr::V4(v4) => v4.to_string(),
    }
}

/// index.html 에만 붙는 CSP.
pub fn content_security_policy(host: Option<&str>) -> String {
    let socket = host.map_or(String::new(), |h| format!(" ws://{h} wss://{h}"));
    format!(
        "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'{socket}; frame-ancestors 'none'; base-uri 'none'"
    )
}

/// 내용 SHA-256 앞 12바이트 hex 를 따옴표로.
fn etag(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    let hex: String = digest[..12].iter().map(|b| format!("{b:02x}")).collect();
    format!("\"{hex}\"")
}

fn json_object(fields: &[(&str, String)]) -> String {
    // 호출자가 키를 정렬된 순서로 넘긴다(JSONSerialization .sortedKeys).
    let body: Vec<String> = fields
        .iter()
        .map(|(k, v)| format!("{}:{v}", quoted(k)))
        .collect();
    format!("{{{}}}", body.join(","))
}

impl Core {
    fn notify(&self, event: Event) {
        let _ = self.events.send(event);
    }

    fn report(&self, state: State) {
        self.notify(Event::State(state));
    }

    fn publish_browsers(&self) {
        let connected: HashSet<String> = self
            .connections
            .values()
            .filter_map(|c| c.browser.as_ref().map(|b| b.id.clone()))
            .collect();
        self.notify(Event::Browsers(self.store.browsers().to_vec(), connected));
    }

    /// 연결을 모두 닫고, 묻던 요청은 닫혔다고 알리고, 승인 북을 비운다.
    fn stop_locked(&mut self) {
        let ids: Vec<u64> = self.connections.keys().copied().collect();
        for id in ids {
            self.close(id, false);
        }
        for request in self.pairing.pending() {
            self.notify(Event::PairingClosed(request.id));
        }
        self.pairing = PairingBook::default();
        self.configuration = None;
    }

    fn revoke_where(&mut self, matches: impl Fn(&Browser) -> bool) {
        let ids: Vec<u64> = self
            .connections
            .iter()
            .filter(|(_, c)| c.browser.as_ref().is_some_and(&matches))
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            self.revoke(id);
        }
    }

    /// Mac 에서 브라우저를 지웠다: `{"op":"revoked"}` + 4001. 열린 소켓이 아니면 그냥 닫는다.
    fn revoke(&mut self, id: u64) {
        let open = self
            .connections
            .get(&id)
            .is_some_and(|c| matches!(c.phase, Phase::Open));
        if !open {
            return self.close(id, false);
        }
        self.send_json(id, &json_object(&[("op", quoted("revoked"))]));
        self.close_socket(id, websocket::ACCESS_REVOKED, "access revoked on the Mac");
    }

    // ── 쓰기 ──

    fn write(&mut self, id: u64, data: Vec<u8>, then_close: bool) {
        let Some(connection) = self.connections.get_mut(&id) else {
            return;
        };
        let Some(writer) = &connection.writer else {
            return;
        };
        connection
            .outstanding
            .fetch_add(data.len(), Ordering::SeqCst);
        let len = data.len();
        if writer.send(Outgoing(data, then_close)).is_err() {
            connection.outstanding.fetch_sub(len, Ordering::SeqCst);
        }
    }

    fn send(&mut self, id: u64, response: Response, keep_alive: bool) {
        let close_after = self
            .connections
            .get(&id)
            .is_some_and(|c| c.close_after_reply);
        let keep = keep_alive && !close_after;
        self.write(id, response.serialized(keep), !keep);
    }

    fn send_json(&mut self, id: u64, text: &str) {
        self.write(id, websocket::frame(Opcode::Text, text.as_bytes()), false);
    }

    /*
     * 웹 소켓이 끝난 사유 남기기
     *
     * 변경 전 정책 - 웹 소켓이 닫혀도 아무 기록이 없었다. 브라우저는 곧 다시 붙으므로 끊김이 반복돼도 왜인지
     *   알 수 없었다.
     * 변경 후 정책 - 웹 소켓(인증 대기·열림) 연결이 끝날 때 사유를 앱 로그에 한 줄 남긴다(이미 닫는 중이면
     *   다시 남기지 않는다). 일반 HTTP 요청은 남기지 않는다.
     * 변경 이유 - 사용자 시험 2026-12-15: 웹 터미널에 "다시 연결하는 중"이 반복됐다 — 끊는 쪽과 사유를 가리려고.
     * 영향 범위 - 앱 로그 줄만. 닫는 동작은 그대로.
     */
    fn log_socket_end(&self, id: u64, why: &str) {
        let is_socket = self
            .connections
            .get(&id)
            .is_some_and(|c| matches!(c.phase, Phase::AwaitingAuth(_) | Phase::Open));
        if is_socket {
            self.notify(Event::Log(format!("Web connection {id} closed: {why}")));
        }
    }

    /// 닫기 프레임을 보내고 Closed. 5초 안에 정리되지 않으면 타이머가 강제로 끊는다. 브리지는 바로
    /// 멈춘다(닫기 프레임 뒤로 출력이 붙지 않게). `why` 는 앱 로그에 남긴다.
    fn close_socket(&mut self, id: u64, code: u16, why: &str) {
        self.log_socket_end(id, &format!("{why} (code {code})"));
        let Some(connection) = self.connections.get_mut(&id) else {
            return;
        };
        if matches!(connection.phase, Phase::Closed) {
            return;
        }
        connection.phase = Phase::Closed;
        connection.closing_since = Some(Instant::now());
        if let Some(bridge) = connection.bridge.take() {
            bridge.stop();
        }
        self.write(id, websocket::close_frame(code), true);
    }

    /// 연결의 쓰기 큐 손잡이(브리지용).
    fn outbox(&self, id: u64) -> Option<Outbox> {
        let connection = self.connections.get(&id)?;
        Some(Outbox {
            writer: connection.writer.clone()?,
            outstanding: connection.outstanding.clone(),
            core: self.this.clone(),
            id,
            events: self.events.clone(),
        })
    }

    /// 목록에서 빼고 소켓을 닫는다. 강제면 바로 끊고(읽지 않는 상대), 아니면 쓰기 큐를 닫아 쌓인
    /// 출력을 보낸 뒤 FIN.
    fn close(&mut self, id: u64, force: bool) {
        let Some(mut connection) = self.connections.remove(&id) else {
            return;
        };
        if let Some(bridge) = connection.bridge.take() {
            bridge.stop();
        }
        if let Some(screen) = connection.screen.take() {
            screen.stop();
        }
        connection.writer = None;
        if force {
            let _ = connection.stream.shutdown(Shutdown::Both);
        } else {
            let _ = connection.stream.shutdown(Shutdown::Read);
        }
        if connection.browser.is_some() {
            self.publish_browsers();
        }
    }

    fn check_idle(&mut self, id: u64) {
        let Some(connection) = self.connections.get(&id) else {
            return;
        };
        let idle = connection.last_activity.elapsed();
        if matches!(connection.phase, Phase::Closed)
            && connection
                .closing_since
                .is_some_and(|s| s.elapsed() > CLOSE_GRACE)
        {
            // 정상 닫기가 아니다: FIN 이 상대가 읽지 않은 출력 뒤에 줄 선다.
            return self.close(id, true);
        }
        match connection.phase {
            Phase::Http if idle > HTTP_IDLE => self.close(id, false),
            Phase::AwaitingAuth(since) if since.elapsed() > AUTH_DEADLINE => {
                self.close_socket(id, websocket::UNAUTHORIZED, "sign-in timed out")
            }
            Phase::Open if idle > SOCKET_IDLE => {
                self.close_socket(id, websocket::GOING_AWAY, "nothing heard for too long")
            }
            _ => {}
        }
    }

    // ── 읽기 ──

    fn consume(&mut self, id: u64, data: &[u8]) {
        let Some(connection) = self.connections.get_mut(&id) else {
            return;
        };
        match connection.phase {
            Phase::Http => {
                let mut next = connection.parser.feed(data);
                loop {
                    match next {
                        Ok(Some(request)) => {
                            let Some(connection) = self.connections.get_mut(&id) else {
                                return;
                            };
                            if !matches!(connection.phase, Phase::Http) {
                                return;
                            }
                            connection.close_after_reply = request
                                .header("connection")
                                .is_some_and(|v| v.eq_ignore_ascii_case("close"));
                            self.respond(id, &request);
                            let Some(connection) = self.connections.get_mut(&id) else {
                                return;
                            };
                            if !matches!(connection.phase, Phase::Http) {
                                return;
                            }
                            next = connection.parser.next();
                        }
                        Ok(None) => return,
                        Err(error) => {
                            let status = if error == ParseError::TooLarge {
                                413
                            } else {
                                400
                            };
                            return self.send(id, Response::error(status, "bad_request"), false);
                        }
                    }
                }
            }
            Phase::AwaitingAuth(_) | Phase::Open => self.consume_frames(id, data),
            Phase::Closed => {}
        }
    }

    fn upgrade(&mut self, id: u64, accept_key: &str) {
        let response = Response::new(
            101,
            vec![
                ("Upgrade".into(), "websocket".into()),
                ("Connection".into(), "Upgrade".into()),
                ("Sec-WebSocket-Accept".into(), accept_key.into()),
            ],
            Vec::new(),
        );
        self.write(id, response.serialized(true), false);
        let Some(connection) = self.connections.get_mut(&id) else {
            return;
        };
        connection.phase = Phase::AwaitingAuth(Instant::now());
        let early = connection.parser.take_remainder();
        if !early.is_empty() {
            self.consume_frames(id, &early);
        }
    }

    fn consume_frames(&mut self, id: u64, data: &[u8]) {
        let Some(connection) = self.connections.get_mut(&id) else {
            return;
        };
        let messages = match connection.decoder.feed(data) {
            Ok(messages) => messages,
            Err(error) => {
                let code = error.close_code();
                return self.close_socket(id, code, "the browser sent a frame that can't be read");
            }
        };
        for message in messages {
            match message {
                Message::Text(text) => {
                    if let Ok(object @ Json::Object(_)) =
                        beamlink_protocol::parse_json(text.as_bytes())
                    {
                        self.receive_message(id, &object);
                    }
                }
                Message::Ping(payload) => {
                    self.write(id, websocket::frame(Opcode::Pong, &payload), false)
                }
                Message::Close(_) => self.close_socket(
                    id,
                    websocket::NORMAL_CLOSURE,
                    "the page closed the connection",
                ),
                Message::Binary(_) | Message::Pong(_) => {}
            }
            if self
                .connections
                .get(&id)
                .is_none_or(|c| matches!(c.phase, Phase::Closed))
            {
                return;
            }
        }
    }

    /// 첫 메시지는 `{"op":"auth","token":…}`.
    fn receive_message(&mut self, id: u64, message: &Json) {
        let Some(connection) = self.connections.get(&id) else {
            return;
        };
        match connection.phase {
            Phase::AwaitingAuth(_) => {
                let token = (message.get("op").and_then(Json::as_str) == Some("auth"))
                    .then(|| message.get("token").and_then(Json::as_str))
                    .flatten()
                    .map(str::to_string);
                let peer = connection.peer.clone();
                let browser = token.and_then(|t| self.store.presenting(&t).cloned());
                let Some(browser) = browser else {
                    self.send_json(id, &json_object(&[("op", quoted("unauthorized"))]));
                    return self.close_socket(
                        id,
                        websocket::UNAUTHORIZED,
                        "sign-in was not accepted",
                    );
                };
                self.store
                    .touch(&browser.id, Some(&peer), now_seconds() as i64);
                let mac = self
                    .configuration
                    .as_ref()
                    .map_or("Mac".to_string(), |c| c.mac_name.clone());
                // 화면 보기: 허용 범위에서 연 소켓이고 이 Mac 의 Host 가 수신 중일 때만 알린다.
                let screen = connection.screen_allowed && self.screen_access.is_some();
                if let Some(connection) = self.connections.get_mut(&id) {
                    connection.browser = Some(browser.clone());
                    connection.phase = Phase::Open;
                }
                let browser_json =
                    json_object(&[("id", quoted(&browser.id)), ("name", quoted(&browser.name))]);
                self.send_json(
                    id,
                    &json_object(&[
                        ("browser", browser_json),
                        ("mac", quoted(&mac)),
                        ("op", quoted("welcome")),
                        ("screen", if screen { "true" } else { "false" }.to_string()),
                    ]),
                );
                // 인증된 소켓마다 gui.sock 연결 하나.
                let runtime = self
                    .configuration
                    .as_ref()
                    .and_then(|c| c.runtime_state_directory.clone());
                if let (Some(directory), Some(outbox)) = (runtime, self.outbox(id)) {
                    let bridge = super::bridge::Bridge::start(&directory, outbox);
                    if let Some(connection) = self.connections.get_mut(&id) {
                        connection.bridge = Some(bridge);
                    }
                }
                self.publish_browsers();
            }
            Phase::Open => {
                let op = message.get("op").and_then(Json::as_str).unwrap_or_default();
                if op.starts_with("screen.") {
                    return self.handle_screen(id, op, message);
                }
                if let Some(bridge) = &connection.bridge {
                    bridge.handle(message);
                }
            }
            Phase::Http | Phase::Closed => {}
        }
    }

    /// `screen.start`(브라우저 offer SDP 를 싣는다)·`screen.input`·`screen.command`·`screen.stop`(화면 보기).
    /// 허용되지 않은 소켓이면 `screen.state` `unavailable`, offer 가 틀리면 `error` 로 답한다.
    fn handle_screen(&mut self, id: u64, op: &str, message: &Json) {
        let access = self.screen_access.clone();
        let outbox = self.outbox(id);
        let Some(connection) = self.connections.get_mut(&id) else {
            return;
        };
        let state =
            |state: &str| json_object(&[("op", quoted("screen.state")), ("state", quoted(state))]);
        match op {
            "screen.start" => {
                let (Some(access), Some(outbox), true) =
                    (access, outbox, connection.screen_allowed)
                else {
                    return self.send_json(id, &state("unavailable"));
                };
                let offer = message
                    .get("sdp")
                    .and_then(Json::as_str)
                    .filter(|sdp| !sdp.is_empty() && sdp.len() <= super::screen::MAX_OFFER_BYTES);
                if let Some(previous) = connection.screen.take() {
                    previous.stop();
                }
                match offer.map(|sdp| super::screen::ScreenRelay::start(access, outbox, sdp)) {
                    Some(Ok(relay)) => connection.screen = Some(relay),
                    _ => self.send_json(id, &state("error")),
                }
            }
            "screen.input" => {
                if let Some(screen) = &connection.screen {
                    screen.handle_input(message);
                }
            }
            "screen.command" => {
                if let Some(screen) = &connection.screen {
                    screen.handle_command(message);
                }
            }
            "screen.stop" => {
                if let Some(screen) = connection.screen.take() {
                    screen.stop();
                }
            }
            _ => {}
        }
    }

    // ── HTTP 라우팅 ──

    fn respond(&mut self, id: u64, request: &Request) {
        let Some(configuration) = self.configuration.clone() else {
            return self.send(id, Response::error(503, "stopped"), false);
        };
        let host = request.header("host").map(str::to_string);
        if !policy::is_allowed_host(host.as_deref(), &configuration.mac_host_names) {
            return self.send(id, Response::error(421, "unknown_host"), false);
        }
        // 상태를 바꾸는 요청은 이 페이지에서 와야 한다.
        if (request.method != "GET" || request.is_websocket_upgrade())
            && !policy::is_same_origin(request.header("origin"), host.as_deref())
        {
            return self.send(id, Response::error(403, "cross_origin"), false);
        }
        let peer = self
            .connections
            .get(&id)
            .map(|c| c.peer.clone())
            .unwrap_or_default();
        let body = request.json_body();
        let body_text = |key: &str| {
            body.as_ref()
                .and_then(|b| b.get(key))
                .and_then(Json::as_str)
                .map(str::to_string)
        };
        match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/ws") => {
                let key = request.header("sec-websocket-key");
                match key {
                    Some(key)
                        if request.is_websocket_upgrade()
                            && request.header("sec-websocket-version") == Some("13") =>
                    {
                        let allowed = screen_allowed(&peer);
                        if let Some(connection) = self.connections.get_mut(&id) {
                            connection.screen_allowed = allowed;
                        }
                        let accept = websocket::accept_value(key);
                        self.upgrade(id, &accept);
                    }
                    _ => self.send(id, Response::error(426, "websocket_required"), false),
                }
            }
            ("GET", "/" | "/index.html") => {
                let response = self.asset("index.html", request, host.as_deref());
                self.send(id, response, true);
            }
            ("GET", path) if path.starts_with("/assets/") => {
                let name = path["/assets/".len()..].to_string();
                let response = self.asset(&name, request, host.as_deref());
                self.send(id, response, true);
            }
            ("GET", "/api/info") => {
                let response = Response::json(
                    200,
                    json_object(&[("mac", quoted(&configuration.mac_name))]),
                );
                self.send(id, response, true);
            }
            ("POST", "/api/pair") => {
                let name = body_text("name").unwrap_or_else(|| "Browser".into());
                let Some(pending) = self.pairing.open(&name, &peer, now_seconds()) else {
                    return self.send(id, Response::error(429, "too_many_requests"), true);
                };
                self.notify(Event::PairingRequest(pending.clone()));
                let response = Response::json(
                    201,
                    json_object(&[
                        ("code", quoted(&pending.code)),
                        ("expiresIn", (REQUEST_LIFETIME as i64).to_string()),
                        ("ticket", quoted(&pending.id)),
                    ]),
                );
                self.send(id, response, true);
            }
            ("POST", "/api/pair/status") => {
                let ticket = body_text("ticket").unwrap_or_default();
                let fields = match self.pairing.poll(&ticket, now_seconds()) {
                    Poll::Pending { expires_in } => vec![
                        ("expiresIn", (expires_in as i64).to_string()),
                        ("state", quoted("pending")),
                    ],
                    Poll::Approved { token } => {
                        vec![("state", quoted("approved")), ("token", quoted(&token))]
                    }
                    Poll::Rejected => vec![("state", quoted("rejected"))],
                    Poll::Unknown => vec![("state", quoted("expired"))],
                };
                self.send(id, Response::json(200, json_object(&fields)), true);
            }
            ("POST", "/api/signin") => {
                let redeemed = body_text("code")
                    .is_some_and(|code| self.pairing.redeem_link(&code, now_seconds()));
                if !redeemed {
                    return self.send(id, Response::error(403, "invalid_link"), true);
                }
                let name = body_text("name").unwrap_or_else(|| "Browser".into());
                let issued = self.store.add(&name, Some(&peer), now_seconds() as i64);
                self.publish_browsers();
                let Some((_, token)) = issued else {
                    return self.send(id, Response::error(503, "stopped"), true);
                };
                self.send(
                    id,
                    Response::json(200, json_object(&[("token", quoted(&token))])),
                    true,
                );
            }
            ("POST", "/api/signout") => {
                if let Some(token) = request.bearer_token()
                    && let Some(browser) = self.store.presenting(&token).cloned()
                {
                    self.store.remove(&browser.id);
                    self.revoke_where(|b| b.id == browser.id);
                    self.publish_browsers();
                }
                self.send(id, Response::new(204, Vec::new(), Vec::new()), true);
            }
            (_, path) if path.starts_with("/api/") || path == "/ws" => {
                self.send(id, Response::error(405, "method_not_allowed"), true)
            }
            _ => self.send(id, Response::error(404, "not_found"), true),
        }
    }

    /// 허용 목록 에셋, ETag·304, no-cache, index.html 만 CSP.
    fn asset(&mut self, name: &str, request: &Request, host: Option<&str>) -> Response {
        let Some(&(_, content_type)) = ASSET_TYPES.iter().find(|(n, _)| *n == name) else {
            return Response::error(404, "not_found");
        };
        if !self.asset_cache.contains_key(name) {
            let Some(data) = (self.assets)(name) else {
                return Response::error(404, "not_found");
            };
            let tag = etag(&data);
            self.asset_cache.insert(name.to_string(), (data, tag));
        }
        let (data, tag) = self.asset_cache[name].clone();
        let mut headers = vec![
            ("Content-Type".to_string(), content_type.to_string()),
            ("Cache-Control".to_string(), "no-cache".to_string()),
            ("ETag".to_string(), tag.clone()),
        ];
        if name == "index.html" {
            headers.push((
                "Content-Security-Policy".to_string(),
                content_security_policy(host),
            ));
        }
        if request.header("if-none-match") == Some(tag.as_str()) {
            return Response::new(304, headers, Vec::new());
        }
        Response::new(200, headers, data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_PORT: u16 = 18485;
    const HOST: &str = "localhost:18485";
    const ORIGIN: &str = "http://localhost:18485";

    /// 화면 보기는 웹 접속 허용 범위(루프백·사설망·Tailscale) 상대면 http·https 모두. 공인 주소·모르는 값은 안 된다.
    #[test]
    fn screen_is_allowed_for_peers_in_the_web_access_range() {
        for ok in [
            "127.0.0.1",
            "::1",
            "192.168.0.20",
            "10.0.0.5",
            "100.64.0.2",
            "fd7a:115c:a1e0::1",
        ] {
            assert!(screen_allowed(ok), "{ok}");
        }
        for bad in [
            "8.8.8.8",
            "100.128.0.1",
            "2001:db8::1",
            "",
            "studio.tail1234.ts.net",
        ] {
            assert!(!screen_allowed(bad), "{bad}");
        }
    }

    /// 응답 하나(헤드+Content-Length 본문)를 읽는다.
    fn read_response(stream: &mut TcpStream) -> (u16, String, String) {
        let mut data = Vec::new();
        let mut byte = [0u8; 1];
        while !data.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            data.push(byte[0]);
        }
        let head = String::from_utf8(data).unwrap();
        let status: u16 = head[9..12].parse().unwrap();
        let length = head
            .lines()
            .find_map(|l| l.strip_prefix("Content-Length: "))
            .map_or(0, |v| v.trim().parse().unwrap());
        let mut body = vec![0u8; length];
        stream.read_exact(&mut body).unwrap();
        (status, head, String::from_utf8(body).unwrap())
    }

    fn request(stream: &mut TcpStream, text: &str) -> (u16, String, String) {
        stream.write_all(text.as_bytes()).unwrap();
        read_response(stream)
    }

    fn post(stream: &mut TcpStream, path: &str, body: &str) -> (u16, String, String) {
        request(
            stream,
            &format!(
                "POST {path} HTTP/1.1\r\nHost: {HOST}\r\nOrigin: {ORIGIN}\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            ),
        )
    }

    fn masked_text(text: &str) -> Vec<u8> {
        let mask = [9, 8, 7, 6];
        let mut out = vec![0x81, 0x80 | text.len() as u8];
        out.extend_from_slice(&mask);
        out.extend(text.bytes().enumerate().map(|(i, b)| b ^ mask[i & 3]));
        out
    }

    /// 서버 프레임 하나: (opcode, payload).
    fn read_frame(stream: &mut TcpStream) -> (u8, Vec<u8>) {
        let mut head = [0u8; 2];
        stream.read_exact(&mut head).unwrap();
        assert_eq!(head[1] & 0x80, 0, "server frames are unmasked");
        let mut payload = vec![0u8; usize::from(head[1] & 0x7F)];
        stream.read_exact(&mut payload).unwrap();
        (head[0] & 0x0F, payload)
    }

    fn upgrade(stream: &mut TcpStream) {
        let (status, head, _) = request(
            stream,
            &format!(
                "GET /ws HTTP/1.1\r\nHost: {HOST}\r\nOrigin: {ORIGIN}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
            ),
        );
        assert_eq!(status, 101);
        assert!(head.contains("Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n"));
    }

    /// 루프백 전용 서버를 실제 소켓으로 끝까지 시험한다(브라우저 저장소는 임시 폴더).
    #[test]
    fn serves_pairs_authenticates_and_revokes_over_real_sockets() {
        let dir = std::env::temp_dir().join(format!("bl-web-server-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (server, events) = Server::new(dir.join("web_browsers.json"), |name| {
            (name == "index.html").then(|| b"<html>hi</html>".to_vec())
        });
        server.start(Configuration {
            port: TEST_PORT,
            reach: Reach::ThisMac,
            mac_name: "Test Mac".into(),
            mac_host_names: HashSet::new(),
            runtime_state_directory: None,
        });
        assert!(matches!(
            events.recv().unwrap(),
            Event::State(State::Starting)
        ));
        assert!(matches!(
            events.recv().unwrap(),
            Event::State(State::Running(TEST_PORT))
        ));

        let mut http = TcpStream::connect(("127.0.0.1", TEST_PORT)).unwrap();
        // 에셋: 200 + CSP(index 만) + ETag, 같은 ETag 면 304.
        let (status, head, body) = request(
            &mut http,
            &format!("GET / HTTP/1.1\r\nHost: {HOST}\r\n\r\n"),
        );
        assert_eq!((status, body.as_str()), (200, "<html>hi</html>"));
        assert!(head.contains("connect-src 'self' ws://localhost:18485 wss://localhost:18485;"));
        let tag = head
            .lines()
            .find_map(|l| l.strip_prefix("ETag: "))
            .unwrap()
            .to_string();
        let (status, _, _) = request(
            &mut http,
            &format!("GET /index.html HTTP/1.1\r\nHost: {HOST}\r\nIf-None-Match: {tag}\r\n\r\n"),
        );
        assert_eq!(status, 304);
        let (status, _, body) = request(
            &mut http,
            &format!("GET /api/info HTTP/1.1\r\nHost: {HOST}\r\n\r\n"),
        );
        assert_eq!((status, body.as_str()), (200, "{\"mac\":\"Test Mac\"}"));
        let (status, _, _) = request(
            &mut http,
            &format!("GET /assets/secret HTTP/1.1\r\nHost: {HOST}\r\n\r\n"),
        );
        assert_eq!(status, 404);
        // 승인 요청 → Mac 승인 → 폴링으로 토큰 1회.
        let (status, _, body) = post(&mut http, "/api/pair", "{\"name\":\"Safari\"}");
        assert_eq!(status, 201);
        let ticket = body
            .split("\"ticket\":\"")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap()
            .to_string();
        let request_id = loop {
            if let Event::PairingRequest(r) = events.recv().unwrap() {
                break r.id;
            }
        };
        assert_eq!(request_id, ticket);
        let (_, _, body) = post(
            &mut http,
            "/api/pair/status",
            &format!("{{\"ticket\":\"{ticket}\"}}"),
        );
        assert!(body.starts_with("{\"expiresIn\":") && body.ends_with(",\"state\":\"pending\"}"));
        server.answer(&ticket, true);
        let (_, _, body) = post(
            &mut http,
            "/api/pair/status",
            &format!("{{\"ticket\":\"{ticket}\"}}"),
        );
        assert!(body.starts_with("{\"state\":\"approved\",\"token\":\""));
        let token = body
            .split("\"token\":\"")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap()
            .to_string();
        let (_, _, body) = post(
            &mut http,
            "/api/pair/status",
            &format!("{{\"ticket\":\"{ticket}\"}}"),
        );
        assert_eq!(body, "{\"state\":\"expired\"}");
        // 정책: 낯선 Host 421(연결 닫힘).
        let (status, head, _) = request(&mut http, "GET / HTTP/1.1\r\nHost: evil.com\r\n\r\n");
        assert_eq!(status, 421);
        assert!(head.contains("Connection: close"));
        // 크로스 오리진 POST 403.
        let mut other = TcpStream::connect(("127.0.0.1", TEST_PORT)).unwrap();
        let (status, _, _) = request(
            &mut other,
            &format!(
                "POST /api/pair HTTP/1.1\r\nHost: {HOST}\r\nOrigin: http://evil.com\r\nContent-Length: 0\r\n\r\n"
            ),
        );
        assert_eq!(status, 403);

        // WebSocket: 인증 → welcome → Mac 에서 제거 → revoked + 4001.
        let mut socket = TcpStream::connect(("127.0.0.1", TEST_PORT)).unwrap();
        upgrade(&mut socket);
        socket
            .write_all(&masked_text(&format!(
                "{{\"op\":\"auth\",\"token\":\"{token}\"}}"
            )))
            .unwrap();
        let (op, payload) = read_frame(&mut socket);
        let welcome = String::from_utf8(payload).unwrap();
        assert_eq!(op, 0x1);
        assert!(welcome.contains("\"op\":\"welcome\"") && welcome.contains("\"mac\":\"Test Mac\""));
        assert!(welcome.contains("\"name\":\"Safari\""));
        let browser_id = welcome
            .split("\"id\":\"")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap()
            .to_string();
        server.remove_browser(&browser_id);
        let (op, payload) = read_frame(&mut socket);
        assert_eq!(
            (op, payload.as_slice()),
            (0x1, &b"{\"op\":\"revoked\"}"[..])
        );
        let (op, payload) = read_frame(&mut socket);
        assert_eq!((op, payload.as_slice()), (0x8, &[0x0F, 0xA1][..]));

        // 잘못된 토큰 → unauthorized + 4003.
        let mut stranger = TcpStream::connect(("127.0.0.1", TEST_PORT)).unwrap();
        upgrade(&mut stranger);
        stranger
            .write_all(&masked_text("{\"op\":\"auth\",\"token\":\"nope\"}"))
            .unwrap();
        let (_, payload) = read_frame(&mut stranger);
        assert_eq!(payload, b"{\"op\":\"unauthorized\"}");
        let (op, payload) = read_frame(&mut stranger);
        assert_eq!((op, payload.as_slice()), (0x8, &[0x0F, 0xA3][..]));

        server.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn csp_and_etag_match_swift_shape() {
        assert_eq!(
            content_security_policy(Some("mac.local:8485")),
            "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self' ws://mac.local:8485 wss://mac.local:8485; frame-ancestors 'none'; base-uri 'none'"
        );
        // SHA-256("abc") 앞 12바이트.
        assert_eq!(etag(b"abc"), "\"ba7816bf8f01cfea414140de\"");
        assert_eq!(
            address_string("::ffff:192.168.0.5".parse().unwrap()),
            "192.168.0.5"
        );
    }

    /// 서버 프레임 하나(확장 길이 포함).
    fn read_any_frame(stream: &mut TcpStream) -> (u8, Vec<u8>) {
        let mut head = [0u8; 2];
        stream.read_exact(&mut head).unwrap();
        let mut length = u64::from(head[1] & 0x7F);
        if length == 126 {
            let mut ext = [0u8; 2];
            stream.read_exact(&mut ext).unwrap();
            length = u64::from(u16::from_be_bytes(ext));
        } else if length == 127 {
            let mut ext = [0u8; 8];
            stream.read_exact(&mut ext).unwrap();
            length = u64::from_be_bytes(ext);
        }
        let mut payload = vec![0u8; length as usize];
        stream.read_exact(&mut payload).unwrap();
        (head[0] & 0x0F, payload)
    }

    /// 조건에 맞는 텍스트 메시지가 올 때까지 읽는다(바이너리 프레임은 따로 모은다).
    fn wait_text(
        stream: &mut TcpStream,
        binary: &mut Vec<Vec<u8>>,
        want: impl Fn(&str) -> bool,
    ) -> String {
        loop {
            let (op, payload) = read_any_frame(stream);
            if op == 0x2 {
                binary.push(payload);
                continue;
            }
            let text = String::from_utf8(payload).unwrap();
            if want(&text) {
                return text;
            }
        }
    }

    /// 포트를 다른 프로그램이 잡고 있으면 Failed(현행 문구). 대기 상태는 없다.
    #[test]
    fn a_busy_port_fails_with_the_swift_message() {
        let root = std::env::temp_dir().join(format!("bl-web-busy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let holder = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = holder.local_addr().unwrap().port();
        let (server, events) = Server::new(root.join("web_browsers.json"), |_| None);
        server.start(Configuration {
            port,
            reach: Reach::ThisMac,
            mac_name: "Test Mac".into(),
            mac_host_names: HashSet::new(),
            runtime_state_directory: None,
        });
        let states: Vec<State> = events
            .try_iter()
            .filter_map(|e| match e {
                Event::State(s) => Some(s),
                _ => None,
            })
            .collect();
        assert_eq!(
            states.last(),
            Some(&State::Failed("The port is already in use".into())),
            "{states:?}"
        );
        drop(holder);
        server.stop();
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 런타임이 없으면 인증 직후 `runtime unavailable`. 2초 뒤 재시도는 계속된다.
    #[test]
    fn bridge_reports_unavailable_runtime() {
        let root = std::env::temp_dir().join(format!("bl-web-nort-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let port = 18487;
        let (server, events) = Server::new(root.join("web_browsers.json"), |_| None);
        server.start(Configuration {
            port,
            reach: Reach::ThisMac,
            mac_name: "Test Mac".into(),
            mac_host_names: HashSet::new(),
            runtime_state_directory: Some(root.clone()),
        });
        let host = format!("localhost:{port}");
        let origin = format!("http://localhost:{port}");
        let mut http = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let (_, _, pair) = request(
            &mut http,
            &format!(
                "POST /api/pair HTTP/1.1\r\nHost: {host}\r\nOrigin: {origin}\r\nContent-Length: 0\r\n\r\n"
            ),
        );
        let ticket = pair
            .split("\"ticket\":\"")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap()
            .to_string();
        while !matches!(events.recv().unwrap(), Event::PairingRequest(_)) {}
        server.answer(&ticket, true);
        let poll = format!("{{\"ticket\":\"{ticket}\"}}");
        let (_, _, approved) = request(
            &mut http,
            &format!(
                "POST /api/pair/status HTTP/1.1\r\nHost: {host}\r\nOrigin: {origin}\r\nContent-Length: {}\r\n\r\n{poll}",
                poll.len()
            ),
        );
        let token = approved
            .split("\"token\":\"")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap()
            .to_string();
        let mut socket = TcpStream::connect(("127.0.0.1", port)).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let (status, _, _) = request(
            &mut socket,
            &format!(
                "GET /ws HTTP/1.1\r\nHost: {host}\r\nOrigin: {origin}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
            ),
        );
        assert_eq!(status, 101);
        socket
            .write_all(&masked_text(&format!(
                "{{\"op\":\"auth\",\"token\":\"{token}\"}}"
            )))
            .unwrap();
        let mut binary = Vec::new();
        wait_text(&mut socket, &mut binary, |t| {
            t.contains("\"op\":\"welcome\"")
        });
        wait_text(&mut socket, &mut binary, |t| {
            t == "{\"op\":\"runtime\",\"state\":\"unavailable\"}"
        });
        server.stop();
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 격리된 실제 런타임 상대 브리지 E2E. 런타임 바이너리가 있어야 하므로 기본
    /// 실행에서 빠진다: `BEAMLINK_TEST_RUNTIME=<경로> cargo test -- --ignored bridge_e2e`.
    /// 상태 폴더·HOME 은 임시 폴더 — 이 Mac 의 런타임·세션은 건드리지 않는다.
    #[test]
    #[ignore = "needs BEAMLINK_TEST_RUNTIME (real terminal runtime binary)"]
    fn bridge_e2e_against_isolated_runtime() {
        let Some(binary) = std::env::var_os("BEAMLINK_TEST_RUNTIME") else {
            return;
        };
        let root = PathBuf::from(format!("/tmp/blrt{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let state = root.join("s");
        let home = root.join("h");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        let mut runtime = std::process::Command::new(binary)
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
        for _ in 0..100 {
            if state.join("gui.sock").exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(state.join("gui.sock").exists(), "runtime made no gui.sock");

        let port = 18486;
        let host = format!("localhost:{port}");
        let origin = format!("http://localhost:{port}");
        let (server, events) = Server::new(root.join("web_browsers.json"), |_| None);
        server.start(Configuration {
            port,
            reach: Reach::ThisMac,
            mac_name: "Test Mac".into(),
            mac_host_names: HashSet::new(),
            runtime_state_directory: Some(state.clone()),
        });
        let mut http = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let body = "{\"name\":\"E2E\"}";
        let (_, _, pair) = request(
            &mut http,
            &format!(
                "POST /api/pair HTTP/1.1\r\nHost: {host}\r\nOrigin: {origin}\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            ),
        );
        let ticket = pair
            .split("\"ticket\":\"")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap()
            .to_string();
        while !matches!(events.recv().unwrap(), Event::PairingRequest(_)) {}
        server.answer(&ticket, true);
        let poll = format!("{{\"ticket\":\"{ticket}\"}}");
        let (_, _, approved) = request(
            &mut http,
            &format!(
                "POST /api/pair/status HTTP/1.1\r\nHost: {host}\r\nOrigin: {origin}\r\nContent-Length: {}\r\n\r\n{poll}",
                poll.len()
            ),
        );
        let token = approved
            .split("\"token\":\"")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap()
            .to_string();

        let mut socket = TcpStream::connect(("127.0.0.1", port)).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(15)))
            .unwrap();
        let (status, _, _) = request(
            &mut socket,
            &format!(
                "GET /ws HTTP/1.1\r\nHost: {host}\r\nOrigin: {origin}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
            ),
        );
        assert_eq!(status, 101);
        let send = |socket: &mut TcpStream, text: &str| {
            let mask = [3u8, 1, 4, 1];
            let bytes = text.as_bytes();
            let mut frame = vec![0x81];
            if bytes.len() < 126 {
                frame.push(0x80 | bytes.len() as u8);
            } else {
                frame.push(0x80 | 126);
                frame.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
            }
            frame.extend_from_slice(&mask);
            frame.extend(bytes.iter().enumerate().map(|(i, b)| b ^ mask[i & 3]));
            socket.write_all(&frame).unwrap();
        };
        let mut binary = Vec::new();
        send(
            &mut socket,
            &format!("{{\"op\":\"auth\",\"token\":\"{token}\"}}"),
        );
        wait_text(&mut socket, &mut binary, |t| {
            t.contains("\"op\":\"welcome\"")
        });
        wait_text(&mut socket, &mut binary, |t| {
            t == "{\"op\":\"runtime\",\"state\":\"connected\"}"
        });
        let first = wait_text(&mut socket, &mut binary, |t| {
            t.contains("\"op\":\"snapshot\"")
        });
        assert!(first.contains("\"terminals\":[") && first.contains("\"restoring\":"));

        // create → reply{id} → 그 세션이 다음 snapshot 에 나온다(120ms 디바운스).
        send(
            &mut socket,
            "{\"op\":\"create\",\"rid\":7,\"label\":\"e2e\"}",
        );
        let reply = wait_text(&mut socket, &mut binary, |t| t.contains("\"op\":\"reply\""));
        assert!(
            reply.contains("\"rid\":7") && reply.contains("\"ok\":true"),
            "{reply}"
        );
        let id = reply
            .split("\"id\":\"")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap()
            .to_string();
        let listed = wait_text(&mut socket, &mut binary, |t| {
            t.contains("\"op\":\"snapshot\"") && t.contains(&id)
        });
        assert!(listed.contains("\"label\":\"e2e\""), "{listed}");

        // watch → 첫 바이너리는 sync(kind 1, id 길이 u8), 이후 입력이 출력 프레임(kind 2)으로.
        binary.clear();
        send(
            &mut socket,
            &format!("{{\"op\":\"watch\",\"id\":\"{id}\"}}"),
        );
        send(
            &mut socket,
            &format!("{{\"op\":\"resize\",\"id\":\"{id}\",\"cols\":90,\"rows\":20}}"),
        );
        send(
            &mut socket,
            &format!("{{\"op\":\"input\",\"id\":\"{id}\",\"data\":\"echo bridge-$((40+2))\\r\"}}"),
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut output = Vec::new();
        let mut saw_sync = false;
        while Instant::now() < deadline && !String::from_utf8_lossy(&output).contains("bridge-42") {
            let (op, payload) = read_any_frame(&mut socket);
            if op != 0x2 {
                continue;
            }
            assert_eq!(usize::from(payload[1]), id.len());
            assert_eq!(&payload[2..2 + id.len()], id.as_bytes());
            match payload[0] {
                1 => saw_sync = true,
                2 => output.extend_from_slice(&payload[2 + id.len() + 4..]),
                _ => {}
            }
        }
        assert!(saw_sync, "no sync frame");
        assert!(
            String::from_utf8_lossy(&output).contains("bridge-42"),
            "no echoed output"
        );

        // 이름 변경: 런타임 상한 64자로 잘라 보내고, 성공하면 스냅샷이 새 이름으로 온다
        // (런타임은 이름 변경 이벤트가 없다). 그 스냅샷에서 앞서 보낸 리사이즈(90×20)도 반영돼 있다.
        let long = "x".repeat(70);
        send(
            &mut socket,
            &format!(
                "{{\"op\":\"rename\",\"id\":\"{id}\",\"label\":\"  {long}  \",\"rid\":\"rn\"}}"
            ),
        );
        let renamed = wait_text(&mut socket, &mut binary, |t| t.contains("\"rid\":\"rn\""));
        assert!(renamed.contains("\"ok\":true"), "{renamed}");
        let label = "x".repeat(64);
        let with_label = format!("\"id\":\"{id}\",\"label\":\"{label}\"");
        let listed = wait_text(&mut socket, &mut binary, |t| {
            t.contains("\"op\":\"snapshot\"") && t.contains(&with_label)
        });
        assert!(listed.contains("\"cols\":90,\"rows\":20"), "{listed}");

        // 새 셸로 다시 시작: 같은 이름의 새 세션, 옛 세션은 닫힌다.
        send(
            &mut socket,
            &format!("{{\"op\":\"restart\",\"id\":\"{id}\",\"rid\":\"rs\"}}"),
        );
        let restarted = wait_text(&mut socket, &mut binary, |t| t.contains("\"rid\":\"rs\""));
        assert!(restarted.contains("\"ok\":true"), "{restarted}");
        let fresh = restarted
            .split("\"id\":\"")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap()
            .to_string();
        assert!(!fresh.is_empty() && fresh != id, "{restarted}");
        let fresh_label = format!("\"id\":\"{fresh}\",\"label\":\"{label}\"");
        let old_entry = format!("\"id\":\"{id}\"");
        wait_text(&mut socket, &mut binary, |t| {
            t.contains("\"op\":\"snapshot\"") && t.contains(&fresh_label) && !t.contains(&old_entry)
        });
        let id = fresh;

        send(
            &mut socket,
            &format!("{{\"op\":\"end\",\"id\":\"{id}\",\"rid\":\"bye\"}}"),
        );
        let ended = wait_text(&mut socket, &mut binary, |t| t.contains("\"rid\":\"bye\""));
        assert!(ended.contains("\"ok\":true"), "{ended}");

        server.stop();
        let _ = runtime.kill();
        let _ = runtime.wait();
        let _ = std::fs::remove_dir_all(&root);
    }
}
