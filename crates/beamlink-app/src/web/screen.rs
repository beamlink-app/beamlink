//! 브라우저 화면 보기(웹 접속의 확장): 인증된 웹 소켓 하나마다 이 Mac 의 Host 에 QUIC 클라이언트로 붙어 화면을
//! 받고, 그 H.264 를 WebRTC(`super::rtc`)로 브라우저에 보낸다. 브라우저 입력은 INPUT_EVENT 로, 붙여넣기·모니터
//! 선택·화면 깨우기는 폰과 같은 제어 메시지로 돌려보낸다.
//!
//! Host 쪽은 바뀌지 않는다 — 폰과 같은 "화면 연결"이라 화면 소유권(한 연결만)·입력 주입·인코더를 그대로 쓴다.
//! 인증은 GUI 가 신뢰 저장소에 넣어 둔 이 Mac 전용 토큰(`DEVICE_AUTH`)으로 한다.
//!
//! 웹 소켓은 시그널링(offer/answer)·입력·상태만 싣는다. 영상 바이트는 웹 소켓으로 가지 않는다.

use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use beamlink_host::VideoCodec;
use beamlink_host::pairing_qr::PairingEnvironment;
use beamlink_protocol::{ControlMessage, ControlMessageType as T, InputEventType, Json, Uuid};
use beamlink_quic::client::{ClientEvent, ClientOptions, MsQuicClient, ServerPin};

use super::rtc::{RtcEvent, RtcSender, high_profile_agreed};
use super::server::Outbox;

/// 키프레임 다시 요청 사이 최소 간격.
const KEYFRAME_REQUEST_INTERVAL: Duration = Duration::from_secs(1);
/// 웹 화면 기본 화질: 1080p30 4Mbps, H.264(브라우저가 가장 널리 받는 코덱).
const DEFAULT_WIDTH: u16 = 1920;
const DEFAULT_HEIGHT: u16 = 1080;
const DEFAULT_FPS: u16 = 30;
const DEFAULT_BITRATE_BPS: u32 = 4_000_000;
/// offer SDP 상한(브라우저 offer 는 수 KB).
pub const MAX_OFFER_BYTES: usize = 64 * 1024;

/// 이 Mac 의 Host 에 붙는 데 필요한 것(웹 접근이 Host 상태에서 채운다).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenAccess {
    pub port: u16,
    /// Host 인증서 지문(`AB:CD:…`).
    pub fingerprint: String,
    /// 신뢰 저장소에 해시를 넣어 둔 이 Mac 전용 토큰.
    pub token: String,
}

type ClientSlot = Arc<Mutex<Option<Arc<MsQuicClient>>>>;

/// 소켓 하나의 화면 중계. 버리면 Host 연결과 WebRTC 송신을 닫는다.
pub struct ScreenRelay {
    client: ClientSlot,
    session: Arc<Mutex<Option<Uuid>>>,
    stopped: Arc<AtomicBool>,
    rtc: Arc<RtcSender>,
}

/*
 * 브라우저 화면 보기 시작 (WebRTC 전환)
 *
 * 변경 전 정책 - `screen.start` 를 받으면 Host 에 붙어 받은 H.264 를 웹 소켓 바이너리 프레임(종류 16)으로
 *   넘겼다. 브라우저가 밀리면(미응답 2MiB) 다음 키프레임까지 버렸다. 브라우저 디코더(WebCodecs) 때문에
 *   Tailscale HTTPS 에서만 켰다.
 * 변경 후 정책 - `screen.start` 는 브라우저 offer(SDP)를 싣고 온다. 먼저 WebRTC answer 를 만들어
 *   `screen.answer` 로 돌려주고, Host 에 붙어 받은 H.264 를 RTP(UDP)로 보낸다. 브라우저의 키프레임 요청(PLI)과
 *   연결 직후 한 번은 Host 에 REQUEST_KEYFRAME 으로 넘긴다(1초 간격 제한).
 * 변경 이유 - TCP(웹 소켓)는 앞 패킷이 늦으면 뒤 프레임이 모두 기다려 느린 망에서 화면이 밀렸다. WebRTC 는
 *   UDP·재전송·키프레임 요청이 들어 있고 보안 연결이 아니어도 동작한다(2026-12-14).
 * 영향 범위 - 웹 접속의 `screen.*` 메시지, 화면 보기마다 여는 UDP 소켓(허용 범위 주소마다 하나). Host·폰·
 *   브라우저 터미널은 바뀌지 않는다.
 */
impl ScreenRelay {
    /// offer 에 답하고(answer 는 `screen.answer` 로 보낸다) Host 연결을 작업 스레드에서 시작한다. 진행은
    /// `{"op":"screen.state","state":…}` 로 알린다. answer 를 못 만들면 Err(사유).
    pub fn start(access: ScreenAccess, outbox: Outbox, offer: &str) -> Result<Self, String> {
        let client: ClientSlot = Arc::new(Mutex::new(None));
        let session = Arc::new(Mutex::new(None));
        let stopped = Arc::new(AtomicBool::new(false));
        let keyframes = KeyframeGate::new(Arc::clone(&client));
        let events_outbox = outbox.clone();
        let (events_client, events_stopped) = (Arc::clone(&client), Arc::clone(&stopped));
        // 검은 화면을 가리려고 브라우저 쪽 연결 여부와 끝난 사유를 앱 로그에 남긴다.
        let (rtc, answer) =
            RtcSender::start(offer, &local_addresses(), move |event| match event {
                RtcEvent::Connected => {
                    events_outbox.log("screen view reached the browser (WebRTC connected)");
                    keyframes.request();
                }
                RtcEvent::KeyframeRequest => keyframes.request(),
                RtcEvent::Note(note) => events_outbox.log(&format!("screen view: {note}")),
                RtcEvent::Ended(reason) => {
                    events_outbox.log(&format!("screen view to the browser ended: {reason}"));
                    if !events_stopped.swap(true, Ordering::SeqCst) {
                        state(&events_outbox, "ended", Some(&reason));
                        if let Some(client) = events_client
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .take()
                        {
                            close(&client);
                        }
                    }
                }
            })?;
        /*
         * 브라우저에 맞는 H.264 형식
         *
         * 변경 전 정책 - Host 에 늘 High 형식을 요청했다. 브라우저가 Baseline 만 받겠다고 해도 High 영상을
         *   Baseline 이라고 표시해 보냈다.
         * 변경 후 정책 - 브라우저와 합의한 형식에 High 가 있으면 High, 없으면 Constrained Baseline 을 요청한다.
         * 변경 이유 - 합의와 다른 형식을 풀지 못하는 브라우저에서는 화면이 검게만 보일 수 있다.
         * 영향 범위 - 웹 접속의 화면 보기. High 를 받는 브라우저와 폰 앱의 영상은 그대로다.
         */
        let high = high_profile_agreed(&answer);
        let codec = if high {
            VideoCodec::H264.as_str()
        } else {
            VideoCodec::H264_BASELINE_REQUEST
        };
        outbox.log(&format!("screen view: video format {codec}"));
        let rtc = Arc::new(rtc);
        outbox.send_json(
            &Json::Object(vec![
                ("op".into(), Json::String("screen.answer".into())),
                ("sdp".into(), Json::String(answer)),
            ])
            .to_compact_string(),
        );
        let relay = Self {
            client: Arc::clone(&client),
            session: Arc::clone(&session),
            stopped: Arc::clone(&stopped),
            rtc: Arc::clone(&rtc),
        };
        let _ = std::thread::Builder::new()
            .name("com.getbeamlink.web.screen".into())
            .spawn(move || run(access, outbox, client, session, stopped, rtc, codec));
        Ok(relay)
    }

    /// 브라우저 입력 한 건(`screen.input`). 연결 전이거나 모양이 틀리면 버린다.
    pub fn handle_input(&self, message: &Json) {
        let Some(session) = *self.session.lock().unwrap_or_else(|e| e.into_inner()) else {
            return;
        };
        if let Some(input) = input_message(message, session, now_us()) {
            self.send(&input);
        }
    }

    /// 화면 조작 명령(`screen.command`): 붙여넣기 글자 보내기·모니터 고르기·화면 깨우기.
    pub fn handle_command(&self, message: &Json) {
        if let Some(command) = command_message(message, random_uuid()) {
            self.send(&command);
        }
    }

    fn send(&self, message: &ControlMessage) {
        if let Some(client) = self
            .client
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            let _ = client.send_control(message);
        }
    }

    /// 화면 보기를 끝낸다(Host 에는 잠그거나 재우지 말라고 알린 뒤 닫는다).
    pub fn stop(&self) {
        if self.stopped.swap(true, Ordering::SeqCst) {
            return;
        }
        self.rtc.stop();
        if let Some(client) = self.client.lock().unwrap_or_else(|e| e.into_inner()).take() {
            close(&client);
        }
    }
}

impl Drop for ScreenRelay {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 키프레임 요청을 1초에 한 번으로 묶어 Host 에 보낸다.
struct KeyframeGate {
    client: ClientSlot,
    last: Mutex<Option<Instant>>,
}

impl KeyframeGate {
    fn new(client: ClientSlot) -> Self {
        Self {
            client,
            last: Mutex::new(None),
        }
    }

    fn request(&self) {
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|at| at.elapsed() < KEYFRAME_REQUEST_INTERVAL) {
            return;
        }
        if let Some(client) = self
            .client
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            *last = Some(Instant::now());
            let _ = client.send_control(&ControlMessage::new(T::RequestKeyframe));
        }
    }
}

/// WebRTC 후보로 쓸 이 Mac 의 IPv4 주소(켜진 인터페이스). 허용 범위 거르기는 `RtcSender` 가 한다.
fn local_addresses() -> Vec<IpAddr> {
    beamlink_host::macos::MacPairingEnvironment
        .ipv4_interfaces()
        .into_iter()
        .filter(|interface| interface.flags & libc::IFF_UP as u32 != 0)
        .filter_map(|interface| interface.address.parse().ok())
        .collect()
}

fn close(client: &MsQuicClient) {
    let _ = client.send_control(&ControlMessage::new(T::StopVideo));
    let _ = client.send_control(&ControlMessage {
        reason: Some("client_closed".into()),
        lock_screen: Some(false),
        sleep_display: Some(false),
        ..ControlMessage::new(T::Disconnect)
    });
    client.close();
}

fn now_us() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0)
}

/// 클립보드 요청 id(v4 모양).
fn random_uuid() -> Uuid {
    use ring::rand::SecureRandom;
    let mut bytes = [0u8; 16];
    let _ = ring::rand::SystemRandom::new().fill(&mut bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}

fn state(outbox: &Outbox, state: &str, message: Option<&str>) {
    let mut fields = vec![
        ("op".to_string(), Json::String("screen.state".into())),
        ("state".to_string(), Json::String(state.into())),
    ];
    if let Some(message) = message {
        fields.push(("message".to_string(), Json::String(message.into())));
    }
    outbox.send_json(&Json::Object(fields).to_compact_string());
}

/*
 * 화면 연결의 첫 메시지
 *
 * 변경 전 정책 - 화질·코덱은 VIDEO_CONFIG 에만 싣고 START_VIDEO 는 비워 보냈다. 폰이 화면을 보는 중이면 Host 는 화면
 *   연결이 아닌 쪽의 VIDEO_CONFIG 를 받지 않아, 넘겨받은 화면이 폰의 화질·코덱으로 나왔다.
 * 변경 후 정책 - 폰처럼 START_VIDEO 에도 같은 설정을 싣는다.
 * 변경 이유 - 폰이 HEVC 를 쓰고 있었으면 브라우저가 풀 수 없는 영상이 와서 화면이 나오지 않는다.
 * 영향 범위 - 웹 접속의 화면 보기. 혼자 붙을 때의 화질·코덱은 그대로다.
 */
/// 인증 → 화질(잠금·재우기 끔, FRAME_ACK 없음 = 주기 키프레임) → 화면 시작.
fn opening_messages(token: &str, codec: &str) -> [ControlMessage; 3] {
    let settings = |message_type| ControlMessage {
        default_width: Some(DEFAULT_WIDTH),
        default_height: Some(DEFAULT_HEIGHT),
        default_fps: Some(DEFAULT_FPS),
        target_bitrate_bps: Some(DEFAULT_BITRATE_BPS),
        codec: Some(codec.into()),
        audio_enabled: Some(false),
        lock_screen: Some(false),
        sleep_display: Some(false),
        ..ControlMessage::new(message_type)
    };
    [
        ControlMessage {
            auth_token: Some(token.into()),
            ..ControlMessage::new(T::DeviceAuth)
        },
        settings(T::VideoConfig),
        settings(T::StartVideo),
    ]
}

fn run(
    access: ScreenAccess,
    outbox: Outbox,
    slot: ClientSlot,
    session: Arc<Mutex<Option<Uuid>>>,
    stopped: Arc<AtomicBool>,
    rtc: Arc<RtcSender>,
    codec: &'static str,
) {
    state(&outbox, "connecting", None);
    let Ok(pin) = ServerPin::parse(&access.fingerprint) else {
        return state(&outbox, "error", Some("certificate"));
    };
    let (client, events) = match MsQuicClient::connect(ClientOptions {
        host: "127.0.0.1".into(),
        port: access.port,
        pin,
        library: None,
        connect_timeout: beamlink_quic::client::DEFAULT_CONNECT_TIMEOUT,
        receive_video: true,
    }) {
        Ok(pair) => pair,
        Err(error) => return state(&outbox, "error", Some(&error.to_string())),
    };
    let client = Arc::new(client);
    if stopped.load(Ordering::SeqCst) {
        return close(&client);
    }
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&client));
    for message in &opening_messages(&access.token, codec) {
        if let Err(error) = client.send_control(message) {
            return state(&outbox, "error", Some(&error.to_string()));
        }
    }
    let mut live = false;
    let mut frames: u64 = 0;
    let ended = |why: &str, frames: u64| {
        outbox.log(&format!(
            "screen view ended ({why}); {frames} frame(s) came from the Mac"
        ));
    };
    for event in events {
        if stopped.load(Ordering::SeqCst) {
            ended("stopped", frames);
            break;
        }
        match event {
            ClientEvent::Video(frame) => {
                frames += 1;
                if !live {
                    live = true;
                    state(&outbox, "live", None);
                }
                rtc.send_frame(frame.payload);
            }
            ClientEvent::Control(message) => {
                if message.message_type == T::VideoConfig {
                    if let Some(id) = message.session_id {
                        *session.lock().unwrap_or_else(|e| e.into_inner()) = Some(id);
                    }
                }
                if message.message_type == T::Disconnect {
                    let reason = message.reason.as_deref().unwrap_or("no reason");
                    ended(&format!("the Mac disconnected: {reason}"), frames);
                    state(&outbox, "ended", message.reason.as_deref());
                    rtc.stop();
                    return;
                }
                // 화면을 못 잡는 등 Host 가 알린 실패: 로그에 남기고, 끝난 실패면 브라우저에도 알린다.
                if message.message_type == T::Error {
                    let why = message.message.as_deref().unwrap_or("no reason");
                    outbox.log(&format!("screen view: the Mac reported an error: {why}"));
                    if message.fatal == Some(true) {
                        state(&outbox, "error", Some(why));
                    }
                }
                if let Some(text) = browser_message(&message) {
                    outbox.send_json(&text);
                }
            }
            ClientEvent::Closed { reason } => {
                if !stopped.load(Ordering::SeqCst) {
                    ended(&format!("connection to the Mac closed: {reason}"), frames);
                    state(&outbox, "ended", Some(&reason));
                }
                rtc.stop();
                return;
            }
            ClientEvent::Terminal(_) | ClientEvent::FileBytes(_) => {}
        }
    }
}

/// Host 가 화면 연결에 보내는 알림 중 브라우저가 쓰는 것: 입력칸 포커스(`screen.focus`), 모니터 목록
/// (`screen.monitors`), 고른 모니터(`screen.monitor`). 나머지는 None.
pub fn browser_message(message: &ControlMessage) -> Option<String> {
    let op = |name: &str| ("op".to_string(), Json::String(name.into()));
    let fields = match message.message_type {
        T::TextFocusChanged => vec![
            ("focused".into(), Json::Bool(message.text_focused?)),
            op("screen.focus"),
        ],
        T::MonitorList => {
            let monitors = message.monitors.as_ref()?;
            let list = monitors
                .iter()
                .map(|m| {
                    Json::Object(vec![
                        ("id".into(), Json::String(m.id.clone())),
                        ("name".into(), Json::String(m.name.clone())),
                        ("width".into(), Json::Number(m.width.to_string())),
                        ("height".into(), Json::Number(m.height.to_string())),
                        ("primary".into(), Json::Bool(m.primary)),
                        ("selected".into(), Json::Bool(m.selected)),
                    ])
                })
                .collect();
            vec![
                ("monitors".into(), Json::Array(list)),
                op("screen.monitors"),
            ]
        }
        T::MonitorSelected => vec![
            ("id".into(), Json::String(message.monitor_id.clone()?)),
            op("screen.monitor"),
        ],
        _ => return None,
    };
    Some(Json::Object(fields).to_compact_string())
}

/// 브라우저 명령(`{"op":"screen.command","type":…}`)을 Host 제어 메시지로. 모양이 틀리면 None.
/// - `paste` + `text`: 붙여넣을 글자를 Mac 클립보드에 넣는다(⌘V 는 페이지가 키 입력으로 보낸다 — 앱과 같다).
/// - `monitor` + `id`: 화면에 보낼 모니터를 고른다.
/// - `wake`: Mac 화면을 깨운다.
pub fn command_message(message: &Json, request_id: Uuid) -> Option<ControlMessage> {
    let text = |key: &str| message.get(key).and_then(Json::as_str);
    let command = match text("type")? {
        "paste" => {
            let value = text("text").filter(|t| !t.is_empty())?.to_string();
            let count = u32::try_from(value.len()).ok()?;
            ControlMessage {
                request_id: Some(request_id),
                clipboard_byte_count: Some(count),
                clipboard_text: Some(value),
                ..ControlMessage::new(T::ClipboardSet)
            }
        }
        "monitor" => ControlMessage {
            monitor_id: Some(
                text("id")
                    .filter(|id| !id.is_empty() && id.len() <= 128)?
                    .to_string(),
            ),
            ..ControlMessage::new(T::MonitorSelect)
        },
        "wake" => ControlMessage::new(T::HostWake),
        _ => return None,
    };
    command.validated().ok()
}

/// 브라우저 입력(`{"op":"screen.input","type":…}`)을 INPUT_EVENT 로. 좌표는 0~1 로 정규화된 값,
/// 키는 Android 키 코드(폰과 같은 표를 Host 가 Mac 키로 바꾼다). 모양이 틀리면 None.
pub fn input_message(message: &Json, session: Uuid, timestamp_us: u64) -> Option<ControlMessage> {
    let number = |key: &str| message.get(key).and_then(Json::double);
    let unit = |key: &str| number(key).filter(|v| (0.0..=1.0).contains(v));
    let base = ControlMessage {
        session_id: Some(session),
        timestamp_us: Some(timestamp_us),
        ..ControlMessage::new(T::InputEvent)
    };
    let event = match message.get("type").and_then(Json::as_str)? {
        "move" => ControlMessage {
            event_type: Some(InputEventType::MouseMove),
            x: unit("x"),
            y: unit("y"),
            ..base
        },
        kind @ ("down" | "up") => ControlMessage {
            event_type: Some(if kind == "down" {
                InputEventType::MouseDown
            } else {
                InputEventType::MouseUp
            }),
            x: unit("x"),
            y: unit("y"),
            button: Some(number("button").unwrap_or(0.0) as i64).filter(|b| (0..=2).contains(b)),
            click_count: Some(number("clicks").unwrap_or(1.0) as i64)
                .filter(|c| (1..=2).contains(c)),
            ..base
        },
        "scroll" => ControlMessage {
            event_type: Some(InputEventType::MouseScroll),
            x: unit("x"),
            y: unit("y"),
            scroll_delta_x: number("dx").map(|v| v.clamp(-500.0, 500.0)),
            scroll_delta_y: number("dy").map(|v| v.clamp(-500.0, 500.0)),
            ..base
        },
        kind @ ("keydown" | "keyup") => ControlMessage {
            event_type: Some(if kind == "keydown" {
                InputEventType::KeyDown
            } else {
                InputEventType::KeyUp
            }),
            key_code: number("code")
                .map(|v| v as i64)
                .filter(|c| (1..=300).contains(c)),
            modifier_flags: Some(number("mods").unwrap_or(0.0) as i64 & 0x0f),
            ..base
        },
        "text" => ControlMessage {
            event_type: Some(InputEventType::TextInput),
            text: message
                .get("text")
                .and_then(Json::as_str)
                .filter(|t| !t.is_empty() && t.chars().count() <= 256)
                .map(str::to_string),
            ..base
        },
        _ => return None,
    };
    event.validated().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use beamlink_protocol::{MonitorInfo, parse_json};

    fn json(text: &str) -> Json {
        parse_json(text.as_bytes()).unwrap()
    }

    #[test]
    fn browser_input_becomes_valid_input_events() {
        let s = Uuid::nil();
        let down = input_message(
            &json(r#"{"type":"down","x":0.5,"y":0.25,"button":0,"clicks":2}"#),
            s,
            7,
        )
        .unwrap();
        assert_eq!(down.event_type, Some(InputEventType::MouseDown));
        assert_eq!(
            (down.x, down.y, down.click_count),
            (Some(0.5), Some(0.25), Some(2))
        );
        assert_eq!(down.session_id, Some(s));
        let key = input_message(&json(r#"{"type":"keydown","code":66,"mods":9}"#), s, 7).unwrap();
        assert_eq!((key.key_code, key.modifier_flags), (Some(66), Some(9)));
        let scroll = input_message(
            &json(r#"{"type":"scroll","x":0.1,"y":0.1,"dx":0,"dy":-9000}"#),
            s,
            7,
        )
        .unwrap();
        assert_eq!(scroll.scroll_delta_y, Some(-500.0));
        assert!(input_message(&json(r#"{"type":"text","text":"안녕"}"#), s, 7).is_some());
    }

    /// 폰이 보던 화면을 넘겨받을 때도 브라우저의 코덱·화질이 쓰이게, 화면 시작 메시지가 설정을 싣는다.
    #[test]
    fn the_start_message_carries_the_browser_video_settings() {
        let [auth, config, start] = opening_messages("token", VideoCodec::H264.as_str());
        assert_eq!(auth.auth_token.as_deref(), Some("token"));
        assert_eq!(
            (config.message_type, start.message_type),
            (T::VideoConfig, T::StartVideo)
        );
        for message in [config, start] {
            assert_eq!(message.codec.as_deref(), Some("h264"));
            assert_eq!(message.default_width, Some(DEFAULT_WIDTH));
            assert_eq!(message.default_height, Some(DEFAULT_HEIGHT));
            // 브라우저는 FRAME_ACK 를 보내지 않는다.
            assert_eq!(message.frame_ack, None);
            assert!(message.validated().is_ok());
        }
    }

    #[test]
    fn malformed_browser_input_is_dropped() {
        let s = Uuid::nil();
        for bad in [
            r#"{"type":"down","x":1.5,"y":0.2}"#,
            r#"{"type":"down","x":0.5,"y":0.2,"button":7}"#,
            r#"{"type":"keydown","code":0}"#,
            r#"{"type":"text","text":""}"#,
            r#"{"type":"launch"}"#,
            r#"{"x":0.5}"#,
        ] {
            assert!(input_message(&json(bad), s, 1).is_none(), "{bad}");
        }
    }

    #[test]
    fn toolbar_commands_become_the_phone_control_messages() {
        let id = Uuid::from_u128(5);
        let paste = command_message(&json(r#"{"type":"paste","text":"한글 ok"}"#), id).unwrap();
        assert_eq!(paste.message_type, T::ClipboardSet);
        assert_eq!(paste.request_id, Some(id));
        assert_eq!(paste.clipboard_byte_count, Some("한글 ok".len() as u32));
        let monitor = command_message(&json(r#"{"type":"monitor","id":"display-2"}"#), id).unwrap();
        assert_eq!(
            (monitor.message_type, monitor.monitor_id.as_deref()),
            (T::MonitorSelect, Some("display-2"))
        );
        assert_eq!(
            command_message(&json(r#"{"type":"wake"}"#), id).map(|m| m.message_type),
            Some(T::HostWake)
        );
        let huge = format!(r#"{{"type":"paste","text":"{}"}}"#, "a".repeat(70_000));
        for bad in [
            r#"{"type":"paste","text":""}"#,
            r#"{"type":"monitor","id":""}"#,
            r#"{"type":"format-disk"}"#,
            huge.as_str(),
        ] {
            assert!(
                command_message(&json(bad), id).is_none(),
                "{}",
                &bad[..bad.len().min(40)]
            );
        }
    }

    #[test]
    fn host_notices_reach_the_page_in_its_own_shape() {
        let focus = ControlMessage {
            session_id: Some(Uuid::nil()),
            text_focused: Some(true),
            ..ControlMessage::new(T::TextFocusChanged)
        };
        assert_eq!(
            browser_message(&focus).as_deref(),
            Some(r#"{"focused":true,"op":"screen.focus"}"#)
        );
        let list = ControlMessage {
            monitors: Some(vec![MonitorInfo {
                id: "1".into(),
                name: "Built-in".into(),
                width: 3024,
                height: 1964,
                x: 0,
                y: 0,
                scale: 2.0,
                primary: true,
                selected: true,
            }]),
            ..ControlMessage::new(T::MonitorList)
        };
        assert_eq!(
            browser_message(&list).as_deref(),
            Some(
                r#"{"monitors":[{"id":"1","name":"Built-in","width":3024,"height":1964,"primary":true,"selected":true}],"op":"screen.monitors"}"#
            )
        );
        assert!(browser_message(&ControlMessage::new(T::Pong)).is_none());
    }

    #[test]
    fn clipboard_request_ids_are_random_v4() {
        let (a, b) = (random_uuid(), random_uuid());
        assert_ne!(a, b);
        assert_eq!(a.get_version_num(), 4);
    }
}
