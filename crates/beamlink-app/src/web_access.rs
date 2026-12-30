//! 웹 브라우저 접근의 앱 쪽(Swift `WebAccessController`).
//!
//! 설정 > Web Access 를 켜면 브라우저 페이지 서버를 띄운다(기본 포트 8485, 기본 범위 같은 네트워크·
//! Tailscale, 기본 꺼짐). 처음 여는 브라우저는 확인 코드와 함께 승인을 요청하고 이 Mac 에서 승인해야
//! 쓴다. 서버 시작·정지는 제어 스레드 하나에서 요청 순서대로(호스트 이름 조회가 DNS 를 기다릴 수
//! 있어 메인 스레드 밖).

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{App, AsyncApp, Global};

use crate::app_log;
use crate::host_state::{HostState, LogLevel, WebBrowser};
use crate::launch::Preferences;
use crate::macos::UserDefaults;
use crate::settings;
use crate::web::pairing::{Browser, FILE_NAME, PairingRequest};
use crate::web::policy::Reach;
use crate::web::server::{Configuration, DEFAULT_PORT, Event, Server, State};

/// 다음 승인 알럿까지 이전 알럿이 닫힐 시간.
const NEXT_ALERT_DELAY: Duration = Duration::from_millis(300);

enum Control {
    Start(u16, Reach),
    Stop,
}

pub struct WebAccess {
    server: Server,
    control: Sender<Control>,
    state: State,
    started: bool,
    /// 지금 떠 있는 승인 알럿의 요청.
    pending: Option<PairingRequest>,
    queued: VecDeque<PairingRequest>,
    pub addresses: Vec<String>,
    browsers: Vec<Browser>,
    /// 브라우저 화면 보기가 이 Mac 의 Host 에 붙는 토큰(앱 시작마다 새로, 처음 필요할 때 등록).
    screen_token: Option<String>,
    /// 마지막으로 서버에 넣은 화면 접근 정보(같으면 다시 넣지 않는다).
    screen_access: Option<crate::web::screen::ScreenAccess>,
}

impl Global for WebAccess {}

/// Host 상태에서 화면 보기 접근 정보를 맞춘다: 수신 중이고 지문이 있으면 그 포트·지문, 아니면 None.
fn sync_screen_access(cx: &mut App) {
    if !cx.has_global::<WebAccess>() {
        return;
    }
    let host = cx.global::<HostState>();
    let target = (host.is_listening && !host.fingerprint.is_empty())
        .then(|| (host.port, host.fingerprint.clone()));
    // 인증서를 바꾸면 신뢰 저장소가 비워진다 — 지문이 바뀌면 토큰을 새로 등록한다.
    let previous = cx
        .global::<WebAccess>()
        .screen_access
        .as_ref()
        .map(|a| a.fingerprint.clone());
    if let (Some(previous), Some((_, fingerprint))) = (previous, target.as_ref())
        && previous != *fingerprint
    {
        cx.global_mut::<WebAccess>().screen_token = None;
    }
    let access = match target {
        Some((port, fingerprint)) => {
            let token = match cx.global::<WebAccess>().screen_token.clone() {
                Some(token) => token,
                None => {
                    let Ok(issued) =
                        beamlink_host::DeviceToken::issue(&mut beamlink_host::SystemRandom)
                    else {
                        return;
                    };
                    crate::trust_store::register_web_screen(cx, &issued.hash);
                    cx.global_mut::<WebAccess>().screen_token = Some(issued.token.clone());
                    issued.token
                }
            };
            Some(crate::web::screen::ScreenAccess {
                port,
                fingerprint,
                token,
            })
        }
        None => None,
    };
    let web = cx.global_mut::<WebAccess>();
    if web.screen_access != access {
        web.screen_access = access.clone();
        web.server.set_screen_access(access);
    }
}

fn enabled() -> bool {
    enabled_from(UserDefaults::standard().bool(settings::WEB_ENABLED_KEY))
}

/// 포트를 여는 것은 사용자가 켰을 때만(저장값이 없으면 꺼짐).
fn enabled_from(stored: Option<bool>) -> bool {
    stored.unwrap_or(false)
}

pub(crate) fn port() -> u16 {
    UserDefaults::standard()
        .integer(settings::WEB_PORT_KEY)
        .and_then(|v| u16::try_from(v).ok())
        .filter(|v| *v >= 1024)
        .unwrap_or(DEFAULT_PORT)
}

fn reach() -> Reach {
    Reach::from_raw(
        UserDefaults::standard()
            .string(settings::WEB_REACH_KEY)
            .as_deref(),
    )
}

/// 개발 격리 런타임(`BEAMLINK_WORKSPACE_STATE_DIR`)이면 그 옆, 아니면 Application Support/BeamLink.
fn browsers_file() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("BEAMLINK_WORKSPACE_STATE_DIR").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(dir).join(FILE_NAME));
    }
    crate::trust_store::TrustStore::default_path()
        .and_then(|p| p.parent().map(|d| d.join(FILE_NAME)))
}

/// 페이지 파일: 번들 Resources/Web(AppIcon 은 Resources 바로 아래), 개발 실행이면 저장소 원본.
fn asset(name: &str) -> Option<Vec<u8>> {
    let file = match name {
        "icon.svg" => "AppIcon.svg",
        "icon.png" => "AppIcon-dock.png",
        other => other,
    };
    let relative = if file.starts_with("AppIcon") {
        PathBuf::from(file)
    } else {
        PathBuf::from("Web").join(file)
    };
    if let Some(resources) = crate::macos::bundle_resource_path()
        && let Ok(data) = std::fs::read(resources.join(&relative))
    {
        return Some(data);
    }
    if crate::macos::is_in_app_bundle() {
        return None;
    }
    std::fs::read(crate::icon::repo_resources().join(relative)).ok()
}

/// `scutil --get LocalHostName`(Swift `SCDynamicStoreCopyLocalHostName`). 메인 스레드 밖에서만.
fn local_host_name() -> Option<String> {
    let output = std::process::Command::new("/usr/sbin/scutil")
        .args(["--get", "LocalHostName"])
        .output()
        .ok()?;
    let name = String::from_utf8(output.stdout).ok()?.trim().to_string();
    (output.status.success() && !name.is_empty()).then_some(name)
}

/// `scutil --get ComputerName`(Swift `SCDynamicStoreCopyComputerName`, 기본 "Mac").
fn computer_name() -> String {
    std::process::Command::new("/usr/sbin/scutil")
        .args(["--get", "ComputerName"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Mac".into())
}

/// Bonjour 로컬 호스트명(소문자)과 `.local` 붙은 것. ProcessInfo.hostName 은 DNS 를 기다릴 수 있어
/// 일부러 뺀다 — *.local·*.ts.net·IP 는 정책이 이미 받는다.
fn host_names() -> HashSet<String> {
    let mut names = HashSet::new();
    if let Some(local) = local_host_name().map(|n| n.to_lowercase()) {
        names.insert(format!("{local}.local"));
        names.insert(local);
    }
    names
}

/*
 * 웹 브리지가 붙을 런타임 폴더(gui.sock)
 *
 * 변경 전 정책 - 시험용 환경 변수 `BEAMLINK_WORKSPACE_STATE_DIR`(현행 Swift 의 한 변수)만 봤다. 포팅판 워크스페이스는
 *   런타임 폴더를 `BEAMLINK_WORKSPACE_RUNTIME_DIR` 로 따로 받아, 시험 때 웹과 워크스페이스가 다른 런타임을 봤다.
 * 변경 후 정책 - 워크스페이스와 같은 `BEAMLINK_WORKSPACE_RUNTIME_DIR` 를 먼저, 없으면 옛 변수, 없으면 실사용 기본
 *   경로(신뢰 기기 폴더 옆 `terminal`).
 * 변경 이유 - 같은 앱의 두 기능이 같은 런타임을 보게(T8 브라우저 E2E).
 * 영향 범위 - 환경 변수를 준 시험 실행만. 실사용 경로는 그대로다.
 */
fn runtime_state_directory() -> Option<PathBuf> {
    for key in [
        crate::workspace::sessions::RUNTIME_DIR_ENV,
        "BEAMLINK_WORKSPACE_STATE_DIR",
    ] {
        if let Some(dir) = std::env::var_os(key).filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(dir));
        }
    }
    crate::trust_store::TrustStore::default_path()
        .and_then(|p| p.parent().map(|d| d.join("terminal")))
}

pub fn init(cx: &mut App) {
    let Some(store_path) = browsers_file() else {
        return;
    };
    let (server, events) = Server::new(store_path, asset);
    let (control, control_rx) = channel::<Control>();
    let control_server = server.clone();
    let _ = std::thread::Builder::new()
        .name("com.getbeamlink.web.control".into())
        .spawn(move || run_control(control_server, control_rx));
    cx.set_global(WebAccess {
        server: server.clone(),
        control,
        state: State::Stopped,
        started: false,
        pending: None,
        queued: VecDeque::new(),
        addresses: Vec::new(),
        browsers: Vec::new(),
        screen_token: None,
        screen_access: None,
    });
    forward_events(cx, events);
    server.refresh_browsers();
    sync_host_state(cx);
    // 브라우저 화면 보기: Host 가 수신을 시작·멈추거나 인증서가 바뀌면 접근 정보를 맞춘다.
    sync_screen_access(cx);
    cx.observe_global::<HostState>(sync_screen_access).detach();
}

fn run_control(server: Server, rx: Receiver<Control>) {
    for request in rx {
        match request {
            Control::Stop => server.stop(),
            Control::Start(port, reach) => server.start(Configuration {
                port,
                reach,
                mac_name: computer_name(),
                mac_host_names: host_names(),
                runtime_state_directory: runtime_state_directory(),
            }),
        }
    }
}

fn forward_events(cx: &mut App, events: Receiver<Event>) {
    let events = Arc::new(Mutex::new(events));
    cx.spawn(async move |cx: &mut AsyncApp| {
        loop {
            let source = events.clone();
            let Some(event) = cx
                .background_executor()
                .spawn(async move { source.lock().ok()?.recv().ok() })
                .await
            else {
                break;
            };
            let _ = cx.update(|cx| handle_event(cx, event));
        }
    })
    .detach();
}

/// 처음 한 번 시작. 이후엔 멈췄거나 실패했을 때만 다시(돌고 있으면 연결을 끊지 않는다).
pub fn start(cx: &mut App) {
    let Some(web) = cx.try_global::<WebAccess>() else {
        return;
    };
    if web.started && matches!(web.state, State::Running(_) | State::Starting) {
        return;
    }
    cx.global_mut::<WebAccess>().started = true;
    apply(cx);
}

/// 켜기·범위·포트를 바꿨을 때(설정 화면이 저장한 뒤 부른다). 꺼짐이면 멈추고 주소를 비운다.
pub fn apply(cx: &mut App) {
    if !cx.has_global::<WebAccess>() {
        return;
    }
    if !enabled() {
        let web = cx.global_mut::<WebAccess>();
        let _ = web.control.send(Control::Stop);
        web.addresses.clear();
        sync_host_state(cx);
        crate::host_controller::send_web_urls(cx);
        return;
    }
    refresh_addresses(cx);
    let _ = cx
        .global::<WebAccess>()
        .control
        .send(Control::Start(port(), reach()));
    sync_host_state(cx);
    crate::host_controller::send_web_urls(cx);
}

/// 다른 기기(폰)에서 열 수 있는 웹 접속 주소. 꺼짐·준비 전·이 Mac 한정(localhost)이면 빈 목록.
pub fn phone_urls(cx: &App) -> Vec<String> {
    match cx.try_global::<WebAccess>() {
        Some(web) if enabled() && reach() == Reach::Network => web.addresses.clone(),
        _ => Vec::new(),
    }
}

/// network 면 Tailscale → `<Bonjour>.local` → LAN, thisMac 이면 localhost.
pub fn refresh_addresses(cx: &mut App) {
    let addresses = if enabled() {
        let hosts: Vec<String> = match reach() {
            Reach::ThisMac => vec!["localhost".into()],
            Reach::Network => {
                use beamlink_host::pairing_qr::{
                    PairingEnvironment, preferred_local_ipv4, tailscale_ipv4_from_ifconfig,
                    tailscale_ipv4_from_interfaces,
                };
                let environment = beamlink_host::macos::MacPairingEnvironment::new();
                let interfaces = environment.ipv4_interfaces();
                let tailscale = tailscale_ipv4_from_interfaces(&interfaces).or_else(|| {
                    environment
                        .ifconfig_output()
                        .and_then(|o| tailscale_ipv4_from_ifconfig(&o))
                });
                tailscale
                    .into_iter()
                    .chain(local_host_name().map(|n| format!("{n}.local")))
                    .chain(preferred_local_ipv4(&interfaces))
                    .collect()
            }
        };
        let port = port();
        hosts.iter().map(|h| format!("http://{h}:{port}")).collect()
    } else {
        Vec::new()
    };
    cx.global_mut::<WebAccess>().addresses = addresses;
}

fn handle_event(cx: &mut App, event: Event) {
    match event {
        Event::State(state) => {
            let message = match &state {
                State::Running(port) => Some(format!(
                    "Web access on port {port} ({})",
                    if reach() == Reach::ThisMac {
                        "this Mac only"
                    } else {
                        "local network and Tailscale"
                    }
                )),
                State::Failed(message) => Some(format!("Web access could not start: {message}")),
                State::Stopped | State::Starting => None,
            };
            cx.global_mut::<WebAccess>().state = state;
            if let Some(message) = message {
                app_log::add(cx, LogLevel::Info, message);
            }
        }
        Event::PairingRequest(request) => received(cx, request),
        Event::PairingClosed(id) => closed(cx, &id),
        Event::Browsers(mut browsers, connected) => {
            browsers.sort_by_key(|b| std::cmp::Reverse(b.last_seen_at.unwrap_or(b.added_at)));
            cx.global_mut::<WebAccess>().browsers = browsers;
            cx.global_mut::<HostState>().connected_browser_ids = connected.into_iter().collect();
            sync_host_state(cx);
        }
        Event::SignInCode(code) => {
            if let Some(base) = cx.global::<WebAccess>().addresses.first() {
                crate::macos::set_clipboard_string(&format!("{base}/?signin={code}"));
            }
        }
        Event::Log(message) => {
            app_log::add(cx, LogLevel::Info, message);
            return;
        }
    }
    cx.refresh_windows();
}

// ── 승인 알럿 큐 ──

fn received(cx: &mut App, request: PairingRequest) {
    app_log::add(
        cx,
        LogLevel::Info,
        format!(
            "Browser {} at {} asks for access",
            request.browser_name, request.address
        ),
    );
    match arrival(cx.global::<WebAccess>().pending.is_some()) {
        Arrival::ShowWithMainWindow => show_request(cx, request),
        Arrival::Queue => cx.global_mut::<WebAccess>().queued.push_back(request),
    }
}

/// 브라우저 승인 요청이 왔을 때.
#[derive(Debug, PartialEq, Eq)]
enum Arrival {
    /// 승인 알럿을 메인 창에 띄우고 메인 창을 앞으로(Swift `onPairingRequest = showApp`).
    ShowWithMainWindow,
    /// 이미 떠 있는 알럿이 닫힌 뒤 차례로.
    Queue,
}

fn arrival(alert_pending: bool) -> Arrival {
    if alert_pending {
        Arrival::Queue
    } else {
        Arrival::ShowWithMainWindow
    }
}

fn closed(cx: &mut App, id: &str) {
    let web = cx.global_mut::<WebAccess>();
    web.queued.retain(|r| r.id != id);
    if web.pending.as_ref().is_none_or(|p| p.id != id) {
        return;
    }
    web.pending = None;
    crate::shell::with_main_window(cx, |window, _| crate::macos::end_sheet(window));
    show_next_request(cx);
}

fn show_request(cx: &mut App, request: PairingRequest) {
    cx.global_mut::<WebAccess>().pending = Some(request.clone());
    let alert =
        crate::alerts::browser_request(&request.browser_name, &request.address, &request.code);
    let app = cx.to_async();
    let id = request.id.clone();
    crate::shell::with_main_window(cx, move |window, _| {
        alert.show(window, move |choice| {
            let id = id.clone();
            let _ = app.update(|cx| {
                if cx
                    .global::<WebAccess>()
                    .pending
                    .as_ref()
                    .is_some_and(|p| p.id == id)
                {
                    answer(cx, choice == 0);
                }
            });
        });
    });
    // 승인할 수 있게 메인 창을 앞으로(Swift onPairingRequest).
    crate::shell::show_main(cx);
}

fn answer(cx: &mut App, approve: bool) {
    let Some(request) = cx.global_mut::<WebAccess>().pending.take() else {
        return;
    };
    cx.global::<WebAccess>().server.answer(&request.id, approve);
    app_log::add(
        cx,
        LogLevel::Info,
        format!(
            "Browser {} {}",
            request.browser_name,
            if approve { "approved" } else { "declined" }
        ),
    );
    show_next_request(cx);
}

fn show_next_request(cx: &mut App) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    let next = {
        let web = cx.global_mut::<WebAccess>();
        if web.pending.is_some() {
            return;
        }
        // 만료된 요청은 건너뛴다.
        loop {
            match web.queued.pop_front() {
                Some(request) if request.expires_at <= now => continue,
                other => break other,
            }
        }
    };
    let Some(next) = next else { return };
    cx.spawn(async move |cx: &mut AsyncApp| {
        cx.background_executor().timer(NEXT_ALERT_DELAY).await;
        let _ = cx.update(|cx| show_request(cx, next));
    })
    .detach();
}

// ── 브라우저 목록 ──

pub fn remove_browser(cx: &mut App, id: &str) {
    let Some(web) = cx.try_global::<WebAccess>() else {
        return;
    };
    let name = web
        .browsers
        .iter()
        .find(|b| b.id == id)
        .map(|b| b.name.clone())
        .unwrap_or_default();
    web.server.remove_browser(id);
    app_log::add(cx, LogLevel::Info, format!("Removed browser {name}"));
}

#[allow(
    dead_code,
    reason = "Remove all browsers has no Rust caller yet (Swift calls it from settings)"
)]
pub fn remove_all(cx: &mut App) {
    if let Some(web) = cx.try_global::<WebAccess>() {
        web.server.remove_all_browsers();
    }
}

/// 1회용 로그인 링크(10분)를 첫 주소로 만들어 클립보드에. 주소가 없으면 아무것도 안 한다.
pub fn copy_sign_in_link(cx: &mut App) {
    let Some(web) = cx.try_global::<WebAccess>() else {
        return;
    };
    if web.addresses.is_empty() {
        return;
    }
    web.server.make_sign_in_code();
}

/// Devices 페이지가 읽는 값.
fn sync_host_state(cx: &mut App) {
    let browsers: Vec<WebBrowser> = cx
        .global::<WebAccess>()
        .browsers
        .iter()
        .map(|b| WebBrowser {
            id: b.id.clone(),
            name: b.name.clone(),
            last_seen: b
                .last_seen_at
                .and_then(|s| u64::try_from(s).ok())
                .map(|s| std::time::UNIX_EPOCH + Duration::from_secs(s)),
            last_address: b.last_address.clone(),
        })
        .collect();
    let state = cx.global_mut::<HostState>();
    state.web_enabled = enabled();
    state.browsers = browsers;
}

/// 설정 화면 Status 행.
pub fn status(cx: &App) -> Option<(State, Vec<String>)> {
    cx.try_global::<WebAccess>()
        .map(|w| (w.state.clone(), w.addresses.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// testWebAccessIsOffByDefaultAndEveryBrowserIsApprovedOnTheMac: 포트는 켰을 때만, 페이지는 앱과 함께.
    #[test]
    fn web_access_is_off_by_default_and_the_page_ships_with_the_app() {
        assert!(!enabled_from(None));
        assert!(!enabled_from(Some(false)));
        assert!(enabled_from(Some(true)));
        // 번들 조립은 Sources/BeamLinkApp/Resources 를 통째로 복사한다(scripts/assemble-app.sh).
        for name in [
            "index.html",
            "app.js",
            "keys.js",
            "app.css",
            "xterm.mjs",
            "xterm-addon-fit.mjs",
            "xterm.css",
            "manifest.webmanifest",
        ] {
            assert!(asset(name).is_some_and(|d| !d.is_empty()), "{name}");
        }
        // 서버가 내주는 이름은 모두 실제 파일이 있다.
        for (name, _) in crate::web::server::ASSET_TYPES {
            assert!(asset(name).is_some(), "{name}");
        }
    }

    /// 같은 시험의 나머지: 웹 브리지는 워크스페이스와 같은 런타임 폴더에 붙고, 브라우저 요청은 메인
    /// 창을 띄워 승인 알럿을 보인다(앞 알럿이 있으면 줄을 선다). 승인 브라우저 제거는
    /// `web::server` 의 `serves_pairs_authenticates_and_revokes_over_real_sockets` 가 단정한다.
    #[test]
    fn web_reaches_the_workspace_runtime_and_requests_raise_the_main_window() {
        assert_eq!(
            runtime_state_directory(),
            crate::workspace::sessions::runtime_dir()
        );
        assert_eq!(arrival(false), Arrival::ShowWithMainWindow);
        assert_eq!(arrival(true), Arrival::Queue);
    }
}
