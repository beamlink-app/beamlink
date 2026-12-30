//! 원격 머신 연결 — 다른 Mac 의 Host 에 폰과 같은 자리로 붙어 터미널 요청·이벤트·프레임을 주고받는다.
//!
//! 순서: QUIC(서버 인증서 지문 고정) → 토큰이 있으면 DEVICE_AUTH, 없으면 PAIRING_REQUEST(상대 Mac 승인 대기)
//! → 인증 확인용 `runtime.info` 요청 → 연결 유지. Host 는 DEVICE_AUTH 성공에 답하지 않고, 인증 전 메시지를
//! 보관했다가 인증 뒤 재생하므로 `runtime.info` 응답이 곧 인증 성공 신호다.
//!
//! 스레드: 연결 하나에 수신 스레드 하나(응답 상관·이벤트·프레임·시한 만료). 콜백은 잠금을 놓은 뒤 부른다.
//! 토큰은 로그·오류 문구에 남기지 않는다.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use beamlink_protocol::{
    ControlMessage, ControlMessageType as T, Json, TerminalStreamFrame, Uuid, parse_json,
};
use beamlink_quic::client::{
    ClientError as QuicError, ClientEvent, ClientOptions, MsQuicClient, ServerPin,
};

use crate::gui_client::{ClientError, Completion, fail_later};

/// 상대 Mac 의 페어링 승인을 기다리는 상한(사람이 알림을 보고 누르는 시간).
pub const PAIRING_TIMEOUT: Duration = Duration::from_secs(120);
/// 인증 확인(`runtime.info`) 상한.
const AUTH_TIMEOUT: Duration = Duration::from_secs(10);
/// 시한 검사 간격.
const REAP_EVERY: Duration = Duration::from_millis(250);

/// 붙을 곳.
#[derive(Debug, Clone)]
pub struct LinkTarget {
    pub host: String,
    pub port: u16,
    pub fingerprint: String,
    /// 이 앱의 머신 id(머신별 설정 — 원시 스트림 버퍼 상한).
    pub machine_id: String,
}

/// 상대 Mac 의 신뢰 기기 목록에 이 Mac 으로 남는 값.
#[derive(Debug, Clone)]
pub struct ClientIdentity {
    pub device_id: String,
    pub device_name: String,
    pub fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkError {
    /// 주소·지문 형식이 틀렸다.
    Invalid(String),
    /// 서버 인증서가 페어링 때와 다르다 — 자동 재연결 금지, 사용자에게 알린다.
    FingerprintMismatch,
    /// 저장된 토큰이 없거나 상대가 모른다 — 다시 페어링해야 한다.
    PairingRequired,
    /// 상대 Mac 이 이 Mac 을 차단했다.
    Blocked,
    /// 상대 Mac 이 페어링을 거절했다(사유).
    Rejected(String),
    Timeout,
    Unreachable(String),
}

impl std::fmt::Display for LinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(what) => write!(f, "invalid {what}"),
            Self::FingerprintMismatch => f.write_str("certificate changed"),
            Self::PairingRequired => f.write_str("pairing required"),
            Self::Blocked => f.write_str("blocked by the other Mac"),
            Self::Rejected(reason) => write!(f, "pairing rejected: {reason}"),
            Self::Timeout => f.write_str("timed out"),
            Self::Unreachable(reason) => write!(f, "unreachable: {reason}"),
        }
    }
}

impl LinkError {
    /// 사용자가 무언가 해야 끝나는 실패(재시도해도 같다).
    pub fn needs_user(&self) -> bool {
        matches!(
            self,
            Self::Invalid(_)
                | Self::FingerprintMismatch
                | Self::PairingRequired
                | Self::Blocked
                | Self::Rejected(_)
        )
    }
}

/// 연결에서 온 것(수신 스레드에서 불린다).
pub trait LinkListener: Send + Sync {
    /// 0x03 터미널 레코드.
    fn terminal_frame(&self, frame: TerminalStreamFrame);
    /// TERMINAL_EVENT 의 런타임 이벤트 JSON.
    fn event(&self, event: &Json);
    /// 연결이 끝났다(이 뒤 콜백 없음). 재연결 여부는 호출자가 정한다.
    fn closed(&self, error: Option<LinkError>);
}

struct Pending {
    completion: Completion,
    deadline: Instant,
}

struct State {
    pending: HashMap<Uuid, Pending>,
    /// 진행 중 파일 업로드: 전송 id → 그 전송의 Host 답(FILE_UPLOAD_BEGIN·FILE_TRANSFER_COMPLETE·오류)을 받을 곳.
    uploads: HashMap<Uuid, std::sync::mpsc::Sender<ControlMessage>>,
    closed: bool,
}

/// Host 업로드 시작 답을 기다리는 상한(화면 연결이 따로 있으면 Host 가 답하지 않는다 — 그때 끝나는 시점).
pub const UPLOAD_BEGIN_TIMEOUT: Duration = Duration::from_secs(15);
/// 업로드 끝 답을 기다리는 상한(편집 상한 1 MiB 기준 넉넉히).
pub const UPLOAD_COMPLETE_TIMEOUT: Duration = Duration::from_secs(60);

/// 업로드 실패(코드·문구). 코드: `upload-refused`(Host 가 거절 — 문구는 Host 원문), `timed-out`, `disconnected`.
pub type UploadError = (String, String);

/// 업로드가 쓰는 송신 수단(앱은 QUIC 클라이언트, 시험은 기록).
pub trait UploadSink {
    fn control(&self, message: &ControlMessage) -> Result<(), String>;
    fn file_bytes(&self, bytes: Vec<u8>) -> Result<(), String>;
}

impl UploadSink for MsQuicClient {
    fn control(&self, message: &ControlMessage) -> Result<(), String> {
        self.send_control(message).map_err(|e| e.to_string())
    }

    fn file_bytes(&self, bytes: Vec<u8>) -> Result<(), String> {
        self.send_file_bytes(bytes).map_err(|e| e.to_string())
    }
}

/*
 * 파일 업로드 절차 (원격 머신 — 큰 파일 저장)
 *
 * 변경 전 정책 - (새 기능) Mac 클라이언트는 상대 Mac 에 파일을 보낼 수 없었다(앱 호출 응답·요청 256 KiB 상한).
 * 변경 후 정책 - 폰 업로드와 같은 순서: FILE_UPLOAD_REQUEST {전송 id, 폴더, 이름, 크기} → Host 의 FILE_UPLOAD_BEGIN
 *   (실제로 만든 경로 — 이름이 겹치면 Host 가 바꾼다)을 기다린 뒤 0x02 스트림에 `FileChunk`(최대 256 KiB, 마지막에
 *   END_OF_FILE — 크기가 청크의 배수이거나 빈 파일이면 빈 끝 표지)를 보내고 FILE_TRANSFER_COMPLETE(ok)를 기다린다.
 *   FILE_TRANSFER_ERROR 는 Host 원문 그대로 실패, 시작 전 [`UPLOAD_BEGIN_TIMEOUT`]·끝 [`UPLOAD_COMPLETE_TIMEOUT`]
 *   를 넘기면 `timed-out`. 돌려주는 값은 Host 가 받은 파일 경로(호출자가 검사·이름 바꾸기를 이어 한다).
 * 변경 이유 - 원격 머신 에디터 저장이 크기 상한 없이(사용자 승인 B2). Host 의 기존 업로드 규칙(홈 안·쓸 수 있는 폴더·
 *   디스크 여유·부분 파일 삭제)을 그대로 쓴다.
 * 영향 범위 - 원격 머신 에디터의 큰 파일 저장만.
 */
pub fn run_upload(
    sink: &dyn UploadSink,
    replies: &Receiver<ControlMessage>,
    transfer: Uuid,
    directory: &str,
    name: &str,
    bytes: &[u8],
    timeouts: (Duration, Duration),
) -> Result<String, UploadError> {
    use beamlink_protocol::{FileChunk, FileChunkFlags};
    let refused = |message: &ControlMessage| {
        (
            "upload-refused".to_string(),
            message
                .error_message
                .clone()
                .unwrap_or_else(|| "upload failed".into()),
        )
    };
    let wait = |deadline: Instant| -> Result<ControlMessage, UploadError> {
        replies
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|error| match error {
                RecvTimeoutError::Timeout => {
                    ("timed-out".to_string(), "upload timed out".to_string())
                }
                RecvTimeoutError::Disconnected => (
                    "disconnected".to_string(),
                    "the connection closed".to_string(),
                ),
            })
    };
    let total = bytes.len() as u64;
    sink.control(&ControlMessage {
        request_id: Some(transfer),
        directory_path: Some(directory.to_string()),
        file_name: Some(name.to_string()),
        total_bytes: Some(total),
        ..ControlMessage::new(T::FileUploadRequest)
    })
    .map_err(|e| ("disconnected".to_string(), e))?;
    let begin_deadline = Instant::now() + timeouts.0;
    let destination = loop {
        let message = wait(begin_deadline)?;
        match message.message_type {
            T::FileUploadBegin => {
                break message
                    .file_path
                    .filter(|p| !p.is_empty())
                    .ok_or_else(|| refused(&ControlMessage::new(T::FileTransferError)))?;
            }
            T::FileTransferError => return Err(refused(&message)),
            _ => {}
        }
    };
    let mut offset = 0usize;
    loop {
        let end = (offset + FileChunk::MAX_PAYLOAD_BYTES).min(bytes.len());
        let last = end == bytes.len();
        let chunk = FileChunk {
            transfer_id: transfer,
            offset: offset as u64,
            total_length: total,
            flags: if last {
                FileChunkFlags::END_OF_FILE
            } else {
                FileChunkFlags::empty()
            },
            payload: bytes[offset..end].to_vec(),
        };
        sink.file_bytes(chunk.encode())
            .map_err(|e| ("disconnected".to_string(), e))?;
        offset = end;
        if last {
            break;
        }
    }
    let done_deadline = Instant::now() + timeouts.1;
    loop {
        let message = wait(done_deadline)?;
        match message.message_type {
            T::FileTransferComplete if message.transfer_status.as_deref() == Some("ok") => {
                return Ok(destination);
            }
            T::FileTransferComplete | T::FileTransferError => return Err(refused(&message)),
            _ => {}
        }
    }
}

/*
 * 원격 머신 연결
 *
 * 변경 전 정책 - (새 기능) 워크스페이스는 이 Mac 의 런타임(gui.sock)에만 붙었다.
 * 변경 후 정책 - 다른 Mac 의 Host 에 지문 고정 QUIC 으로 붙는다. 토큰이 있으면 DEVICE_AUTH, 없으면
 *   PAIRING_REQUEST 로 상대 Mac 의 승인을 받아 새 토큰을 받는다(폰 토큰은 쓰지 않는다). 요청은 로컬
 *   런타임 클라이언트와 같은 완료 형식(`data` 또는 ClientError)으로 돌려준다.
 * 변경 이유 - 원격 머신 작업(사용자 결정 2026-12-11·12).
 * 영향 범위 - 원격 머신 연결만. 로컬 gui.sock 경로는 그대로.
 */
pub struct MachineLink {
    client: Arc<MsQuicClient>,
    state: Arc<Mutex<State>>,
    /// 상대 Host 가 `host.capabilities` 로 알린 기능(옛 Host 면 비어 있다).
    capabilities: Vec<String>,
    /// 업로드는 한 번에 하나(파일 스트림 하나를 순서대로 쓴다).
    upload_turn: Mutex<()>,
    /// 이 앱의 머신 id(모드를 켤 때 그 머신의 버퍼 상한을 읽는다).
    machine_id: String,
}

/// `app.call` 응답 시한(Host 가 앱을 30초 기다린다 — 그보다 조금 길게).
pub const APP_CALL_TIMEOUT: Duration = Duration::from_secs(35);
/// 지원 확인·모드 켜기 시한.
const NEGOTIATE_TIMEOUT: Duration = Duration::from_secs(10);

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

fn random_uuid() -> Uuid {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut bytes = [0u8; 16];
    if SystemRandom::new().fill(&mut bytes).is_err() {
        // 난수 실패는 사실상 없지만, 시각으로라도 겹치지 않게 한다.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        bytes = nanos.to_le_bytes();
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}

/// TERMINAL_RESPONSE 봉투 → 완료 결과(로컬 런타임 응답과 같은 해석).
fn envelope_result(payload: Option<&str>) -> Result<Json, ClientError> {
    let Some(payload) = payload else {
        return Err(ClientError::Malformed("empty response".into()));
    };
    let json = parse_json(payload.as_bytes())
        .map_err(|_| ClientError::Malformed("response is not JSON".into()))?;
    crate::gui_client::response_result(&json)
}

fn closed_error(reason: &str) -> LinkError {
    match reason {
        "pairing_required" => LinkError::PairingRequired,
        "device_blocked" => LinkError::Blocked,
        other => LinkError::Unreachable(other.to_string()),
    }
}

fn terminal_request(request_id: Uuid, kind: &str, fields: Vec<(String, Json)>) -> ControlMessage {
    let mut body = fields;
    body.push(("type".into(), Json::String(kind.into())));
    ControlMessage {
        request_id: Some(request_id),
        terminal_payload: Some(Json::Object(body).to_compact_string()),
        ..ControlMessage::new(T::TerminalRequest)
    }
}

/// 폼의 '연결 시험' 결과.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MachineProbe {
    /// 그 주소에서 BeamLink 가 답했고 인증서 지문도 맞다.
    Reachable,
    /// 닿았지만 인증서 지문이 다르다.
    FingerprintMismatch,
    Timeout,
    Unreachable(String),
    InvalidFingerprint,
}

/// 시험 연결 시한(폼에서 기다리는 시간).
const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/*
 * 머신 연결 시험 (사용자 요청 2026-12-12)
 *
 * 변경 전 정책 - (없음) 추가해야 연결을 시작했고, 틀리면 상대 Mac 에 승인 요청이 가거나 실패로 남았다.
 * 변경 후 정책 - 폼 값으로 QUIC 핸드셰이크(인증서 지문 고정)까지만 하고 바로 닫는다. 인증·페어링 요청은 보내지
 *   않아 상대 Mac 에 승인 알럿이 뜨지 않는다. 5초 안에 답이 없으면 시간 초과.
 * 변경 이유 - 추가하기 전에 주소·포트·지문이 맞는지 확인하고 싶다.
 * 영향 범위 - 폼의 '연결 시험' 버튼만. 상대 Host 에는 인증 없이 닫힌 연결 하나가 기록된다.
 */
pub fn probe(host: &str, port: u16, fingerprint: &str) -> MachineProbe {
    let Ok(pin) = ServerPin::parse(fingerprint) else {
        return MachineProbe::InvalidFingerprint;
    };
    match MsQuicClient::connect(ClientOptions {
        host: host.trim().to_string(),
        port,
        pin,
        library: None,
        connect_timeout: PROBE_TIMEOUT,
        receive_video: false,
    }) {
        Ok((client, _events)) => {
            client.close();
            MachineProbe::Reachable
        }
        Err(QuicError::FingerprintMismatch) => MachineProbe::FingerprintMismatch,
        Err(QuicError::Timeout) => MachineProbe::Timeout,
        Err(QuicError::InvalidFingerprint) => MachineProbe::InvalidFingerprint,
        Err(other) => MachineProbe::Unreachable(other.to_string()),
    }
}

impl MachineLink {
    /// 연결·인증까지 기다린다(블로킹 — UI 스레드에서 부르지 말 것). 토큰이 없어 새로 페어링했으면 받은
    /// 토큰을 함께 돌려준다(호출자가 Keychain 에 저장한다).
    pub fn connect(
        target: &LinkTarget,
        identity: &ClientIdentity,
        token: Option<&str>,
        listener: Arc<dyn LinkListener>,
    ) -> Result<(Self, Option<String>), LinkError> {
        let pin = ServerPin::parse(&target.fingerprint)
            .map_err(|_| LinkError::Invalid("fingerprint".into()))?;
        let device_id = Uuid::parse_str(&identity.device_id)
            .map_err(|_| LinkError::Invalid("device id".into()))?;
        let (client, events) = MsQuicClient::connect(ClientOptions {
            host: target.host.clone(),
            port: target.port,
            pin,
            library: None,
            connect_timeout: beamlink_quic::client::DEFAULT_CONNECT_TIMEOUT,
            receive_video: false,
        })
        .map_err(|error| match error {
            QuicError::FingerprintMismatch => LinkError::FingerprintMismatch,
            QuicError::Timeout => LinkError::Timeout,
            QuicError::InvalidFingerprint => LinkError::Invalid("fingerprint".into()),
            other => LinkError::Unreachable(other.to_string()),
        })?;

        let mut issued = None;
        match token {
            Some(token) => {
                let auth = ControlMessage {
                    auth_token: Some(token.to_string()),
                    ..ControlMessage::new(T::DeviceAuth)
                };
                client
                    .send_control(&auth)
                    .map_err(|e| LinkError::Unreachable(e.to_string()))?;
            }
            None => {
                let request = ControlMessage {
                    device_name: Some(identity.device_name.clone()),
                    device_id: Some(device_id),
                    public_key_fingerprint: Some(identity.fingerprint.clone()),
                    ..ControlMessage::new(T::PairingRequest)
                };
                client
                    .send_control(&request)
                    .map_err(|e| LinkError::Unreachable(e.to_string()))?;
                issued = Some(wait_pairing(&events)?);
            }
        }

        // 인증 확인: 인증 전 요청은 Host 가 보관했다가 인증 뒤 재생한다.
        let probe = random_uuid();
        client
            .send_control(&terminal_request(probe, "runtime.info", Vec::new()))
            .map_err(|e| LinkError::Unreachable(e.to_string()))?;
        let early = wait_probe(&events, probe)?;

        let mut link = Self {
            client: Arc::new(client),
            state: Arc::new(Mutex::new(State {
                pending: HashMap::new(),
                uploads: HashMap::new(),
                closed: false,
            })),
            capabilities: Vec::new(),
            upload_turn: Mutex::new(()),
            machine_id: target.machine_id.clone(),
        };
        // 확인을 기다리는 동안 온 이벤트·프레임도 잃지 않는다.
        for event in early {
            dispatch(&link.state, listener.as_ref(), event);
        }
        let state = Arc::clone(&link.state);
        let _ = std::thread::Builder::new()
            .name("com.getbeamlink.machine-link.read".into())
            .spawn(move || read_loop(events, state, listener));
        link.capabilities = link.negotiate()?;
        Ok((link, issued))
    }

    /*
     * 지원 확인·원격 워크스페이스 모드 (원격 머신 3단계 A·B)
     *
     * 변경 전 정책 - 인증 확인 뒤 바로 연결을 썼다(렌더된 화면 조각 경로만).
     * 변경 후 정책 - `host.capabilities` 로 상대가 알리는 기능을 받는다. 오류 응답(옛 Host)은 "지원 없음". `workspace`
     *   를 알리면 `host.workspace.enable` 로 이 연결을 원격 워크스페이스 모드로 바꾼다(원시 스트림·gui 이벤트).
     *   모드를 켜지 못하면 `workspace` 를 지원 목록에서 뺀다.
     * 변경 이유 - 다른 Mac 의 런타임을 로컬과 같은 의미로 쓴다. 옛 Host 와는 지금 동작 그대로.
     * 영향 범위 - 원격 머신 연결만.
     */
    fn negotiate(&self) -> Result<Vec<String>, LinkError> {
        let mut capabilities =
            match self.request_blocking("host.capabilities", Vec::new(), NEGOTIATE_TIMEOUT) {
                Ok(data) => match data.get("capabilities") {
                    Some(Json::Array(names)) => names
                        .iter()
                        .filter_map(Json::as_str)
                        .map(str::to_string)
                        .collect(),
                    _ => Vec::new(),
                },
                Err(ClientError::Runtime { .. }) => Vec::new(),
                Err(ClientError::Disconnected) => {
                    return Err(LinkError::Unreachable("closed".into()));
                }
                Err(ClientError::Timeout(_)) => return Err(LinkError::Timeout),
                Err(_) => Vec::new(),
            };
        if capabilities.iter().any(|name| name == "workspace") && self.enable_workspace().is_err() {
            capabilities.retain(|name| name != "workspace");
        }
        Ok(capabilities)
    }

    /// 이 연결을 원격 워크스페이스 모드로(이미 켜졌으면 그대로 — 상대의 gui.sock 이 끊긴 뒤 다시 켤 때도 쓴다).
    /// `features:["rawResync"]` — 이 클라이언트는 Host 가 혼잡 뒤 스스로 다시 구독해 보내는 sync(그림 유지 종류 4
    /// 포함)를 받는다. 옛 Host 는 필드를 무시한다.
    /// 설정이 화면 프레임이고 상대가 `frames` 를 알렸으면 `frames` 도 싣는다 — 상대 Host
    /// 가 화면 명령을 폰 경로로 보낸다. 지원 목록을 받기 전(첫 협상)에는 싣지 않고, 이어지는 다시 켜기에서 싣는다.
    /*
     * 머신별 원시 스트림 버퍼 상한 ("버퍼 상한만 설정으로, 여유 있게")
     *
     * 변경 전 정책 - 상대 Host 가 원시 스트림 평소 미송신 상한을 늘 1 MiB 로 썼다(넘으면 건너뛰고 재동기).
     * 변경 후 정책 - 모드를 켤 때 그 머신의 설정값(기본 4 MiB)을 `rawCongestionMaxBytes` 로 싣는다. 새 Host 는
     *   0.5~16 MiB 로 잘라 쓰고, 옛 Host 는 필드를 무시한다(1 MiB 그대로).
     * 변경 이유 - 회선마다 알맞은 여유가 다르다. 기본을 넉넉히 해 잦은 재동기(화면 다시 받기)를 줄인다.
     * 영향 범위 - 원격 머신 원본 출력 연결. 화면 프레임 모드·이 Mac 은 그대로.
     */
    pub fn enable_workspace(&self) -> Result<(), ClientError> {
        let mut features = vec![Json::String("rawResync".into())];
        if self.wants_frames() {
            features.push(Json::String("frames".into()));
        }
        let buffer = crate::workspace::settings::remote_buffer_bytes(&self.machine_id);
        self.request_blocking(
            "host.workspace.enable",
            vec![
                ("features".into(), Json::Array(features)),
                (
                    "rawCongestionMaxBytes".into(),
                    Json::Number(buffer.to_string()),
                ),
            ],
            NEGOTIATE_TIMEOUT,
        )
        .map(|_| ())
    }

    /// 이 연결이 화면 프레임 모드인가(설정 + 상대 지원).
    pub fn wants_frames(&self) -> bool {
        self.supports("frames") && crate::workspace::settings::remote_terminal_frames()
    }

    /// 상대 Host 가 알린 기능(`workspace`·`app`).
    pub fn supports(&self, capability: &str) -> bool {
        self.capabilities.iter().any(|name| name == capability)
    }

    /// 앱 소유 기능 호출(`sidebar.get`·`sidebar.update`·`ext.dispatch`). 답 `data` 나 오류가 `completion` 으로 온다.
    pub fn app_call(&self, method: &str, params: Json, completion: Completion) {
        self.send_with_timeout(
            "app.call",
            vec![
                ("method".into(), Json::String(method.into())),
                ("params".into(), params),
            ],
            APP_CALL_TIMEOUT,
            completion,
        );
    }

    /// 답을 기다리는 요청(수신 스레드가 답한다 — 수신 스레드 안에서 부르지 말 것).
    fn request_blocking(
        &self,
        kind: &str,
        fields: Vec<(String, Json)>,
        timeout: Duration,
    ) -> Result<Json, ClientError> {
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        self.send_with_timeout(
            kind,
            fields,
            timeout,
            Box::new(move |result| {
                let _ = sender.try_send(result);
            }),
        );
        receiver
            .recv_timeout(timeout + REAP_EVERY * 2)
            .unwrap_or(Err(ClientError::Timeout(kind.to_string())))
    }

    pub fn is_open(&self) -> bool {
        !lock(&self.state).closed && self.client.is_open()
    }

    /// 상대 Mac 의 `directory` 에 `name` 으로 `bytes` 를 올린다([`run_upload`]) — 막는다(UI 스레드에서 부르지 말 것).
    /// 돌려주는 값은 Host 가 실제로 만든 파일 경로.
    pub fn upload_file(
        &self,
        directory: &str,
        name: &str,
        bytes: &[u8],
    ) -> Result<String, UploadError> {
        let _turn = self.upload_turn.lock().unwrap_or_else(|e| e.into_inner());
        let transfer = random_uuid();
        let (sender, receiver) = std::sync::mpsc::channel();
        {
            let mut state = lock(&self.state);
            if state.closed {
                return Err(("disconnected".into(), "the connection closed".into()));
            }
            state.uploads.insert(transfer, sender);
        }
        let result = run_upload(
            self.client.as_ref(),
            &receiver,
            transfer,
            directory,
            name,
            bytes,
            (UPLOAD_BEGIN_TIMEOUT, UPLOAD_COMPLETE_TIMEOUT),
        );
        lock(&self.state).uploads.remove(&transfer);
        result
    }

    /// 요청 하나. 응답 `data`(없으면 빈 객체)나 오류가 `completion` 으로 온다(수신 스레드).
    pub fn send_with_timeout(
        &self,
        kind: &str,
        fields: Vec<(String, Json)>,
        timeout: Duration,
        completion: Completion,
    ) {
        let id = random_uuid();
        {
            let mut state = lock(&self.state);
            if state.closed {
                drop(state);
                return fail_later(completion, ClientError::Disconnected);
            }
            state.pending.insert(
                id,
                Pending {
                    completion,
                    deadline: Instant::now() + timeout,
                },
            );
        }
        if self
            .client
            .send_control(&terminal_request(id, kind, fields))
            .is_err()
        {
            let failed = lock(&self.state).pending.remove(&id);
            if let Some(pending) = failed {
                fail_later(pending.completion, ClientError::Disconnected);
            }
        }
    }

    /// 정상 종료(상대 Mac 의 터미널은 그대로 돈다).
    pub fn close(&self) {
        let _ = self.client.send_control(&ControlMessage {
            reason: Some("client_closed".into()),
            lock_screen: Some(false),
            sleep_display: Some(false),
            ..ControlMessage::new(T::Disconnect)
        });
        self.client.close();
    }
}

impl Drop for MachineLink {
    fn drop(&mut self) {
        self.client.close();
    }
}

fn wait_pairing(events: &Receiver<ClientEvent>) -> Result<String, LinkError> {
    let deadline = Instant::now() + PAIRING_TIMEOUT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match events.recv_timeout(left) {
            Ok(ClientEvent::Control(message)) => match message.message_type {
                T::PairingResponse if message.accepted == Some(true) => {
                    return message
                        .auth_token
                        .filter(|t| !t.is_empty())
                        .ok_or(LinkError::PairingRequired);
                }
                T::PairingResponse | T::PairingReject => {
                    return Err(LinkError::Rejected(
                        message.reason.unwrap_or_else(|| "rejected".into()),
                    ));
                }
                T::Disconnect => {
                    return Err(closed_error(message.reason.as_deref().unwrap_or_default()));
                }
                _ => {}
            },
            Ok(ClientEvent::Closed { reason }) => return Err(closed_error(&reason)),
            Ok(_) => {}
            Err(RecvTimeoutError::Timeout) => return Err(LinkError::Timeout),
            Err(RecvTimeoutError::Disconnected) => {
                return Err(LinkError::Unreachable("closed".into()));
            }
        }
    }
}

/// 인증 확인 응답을 기다린다. 그 사이 온 다른 이벤트는 돌려준다.
fn wait_probe(events: &Receiver<ClientEvent>, probe: Uuid) -> Result<Vec<ClientEvent>, LinkError> {
    let deadline = Instant::now() + AUTH_TIMEOUT;
    let mut early = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match events.recv_timeout(left) {
            Ok(ClientEvent::Control(message)) => match message.message_type {
                T::TerminalResponse if message.request_id == Some(probe) => return Ok(early),
                T::Disconnect => {
                    return Err(closed_error(message.reason.as_deref().unwrap_or_default()));
                }
                _ => early.push(ClientEvent::Control(message)),
            },
            Ok(ClientEvent::Closed { reason }) => return Err(closed_error(&reason)),
            Ok(other) => early.push(other),
            Err(RecvTimeoutError::Timeout) => return Err(LinkError::Timeout),
            Err(RecvTimeoutError::Disconnected) => {
                return Err(LinkError::Unreachable("closed".into()));
            }
        }
    }
}

/// 이벤트 하나 처리. 연결이 끝났으면 사유를 돌려준다.
fn dispatch(
    state: &Mutex<State>,
    listener: &dyn LinkListener,
    event: ClientEvent,
) -> Option<Option<LinkError>> {
    match event {
        ClientEvent::Control(message) => match message.message_type {
            T::TerminalResponse => {
                let pending = message
                    .request_id
                    .and_then(|id| lock(state).pending.remove(&id));
                if let Some(pending) = pending {
                    (pending.completion)(envelope_result(message.terminal_payload.as_deref()));
                }
            }
            T::TerminalEvent => {
                if let Some(json) = message
                    .terminal_payload
                    .as_deref()
                    .and_then(|p| parse_json(p.as_bytes()).ok())
                {
                    listener.event(&json);
                }
            }
            T::Disconnect => {
                return Some(Some(closed_error(
                    message.reason.as_deref().unwrap_or_default(),
                )));
            }
            // 진행 중 업로드의 Host 답은 그 업로드에(전송 id = request_id).
            T::FileUploadBegin | T::FileTransferComplete | T::FileTransferError => {
                let waiter = message
                    .request_id
                    .and_then(|id| lock(state).uploads.get(&id).cloned());
                if let Some(waiter) = waiter {
                    let _ = waiter.send(*message);
                }
            }
            // 화면 연결 메시지(모니터 목록 등)는 원격 워크스페이스가 쓰지 않는다.
            _ => {}
        },
        ClientEvent::Terminal(frame) => listener.terminal_frame(frame),
        // Host 가 여는 파일 스트림(다운로드)·영상은 원격 워크스페이스가 쓰지 않는다(영상은 요청하지도 않는다).
        ClientEvent::FileBytes(_) | ClientEvent::Video(_) => {}
        ClientEvent::Closed { reason } => return Some(Some(closed_error(&reason))),
    }
    None
}

fn read_loop(
    events: Receiver<ClientEvent>,
    state: Arc<Mutex<State>>,
    listener: Arc<dyn LinkListener>,
) {
    let end = loop {
        match events.recv_timeout(REAP_EVERY) {
            Ok(event) => {
                if let Some(end) = dispatch(&state, listener.as_ref(), event) {
                    break end;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break None,
        }
        // 시한 지난 요청을 실패시킨다(잠금 밖에서 완료).
        let now = Instant::now();
        let expired: Vec<Completion> = {
            let mut guard = lock(&state);
            let ids: Vec<Uuid> = guard
                .pending
                .iter()
                .filter(|(_, p)| p.deadline <= now)
                .map(|(id, _)| *id)
                .collect();
            ids.into_iter()
                .filter_map(|id| guard.pending.remove(&id))
                .map(|p| p.completion)
                .collect()
        };
        for completion in expired {
            completion(Err(ClientError::Timeout("remote request".into())));
        }
    };
    let failed: Vec<Completion> = {
        let mut guard = lock(&state);
        guard.closed = true;
        // 진행 중 업로드는 받을 곳을 놓아 곧바로 `disconnected` 로 끝나게 한다.
        guard.uploads.clear();
        guard.pending.drain().map(|(_, p)| p.completion).collect()
    };
    for completion in failed {
        completion(Err(ClientError::Disconnected));
    }
    listener.closed(end);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelopes_map_to_completion_results() {
        assert_eq!(
            envelope_result(Some(r#"{"ok":true,"data":{"a":1}}"#)),
            Ok(parse_json(br#"{"a":1}"#).unwrap())
        );
        assert!(
            envelope_result(Some(
                r#"{"ok":false,"error":{"code":"NO_CWD","message":"x"}}"#
            ))
            .is_err()
        );
        assert_eq!(
            envelope_result(Some(r#"{"ok":true}"#)),
            Ok(Json::Object(Vec::new()))
        );
        assert_eq!(
            envelope_result(Some(
                r#"{"ok":false,"error":{"code":"NO_CWD","message":"x"}}"#
            )),
            Err(ClientError::Runtime {
                code: "NO_CWD".into(),
                message: "x".into()
            })
        );
        assert!(matches!(
            envelope_result(None),
            Err(ClientError::Malformed(_))
        ));
        assert!(matches!(
            envelope_result(Some("{")),
            Err(ClientError::Malformed(_))
        ));
    }

    #[test]
    fn host_close_reasons_tell_what_the_user_must_do() {
        assert_eq!(closed_error("pairing_required"), LinkError::PairingRequired);
        assert_eq!(closed_error("device_blocked"), LinkError::Blocked);
        assert!(closed_error("pairing_required").needs_user());
        assert!(!closed_error("transport 0x1").needs_user());
        assert!(LinkError::FingerprintMismatch.needs_user());
    }

    /// 기록 전송 + 가짜 Host: 업로드 순서(REQUEST → BEGIN 기다림 → 청크 → COMPLETE)와 청크 나누기·끝 표지.
    #[test]
    fn uploads_follow_the_phone_upload_sequence() {
        use beamlink_protocol::{FileChunk, FileChunkFlags};
        use std::sync::mpsc::{Sender, channel};
        struct FakeHost {
            controls: Mutex<Vec<ControlMessage>>,
            chunks: Mutex<Vec<FileChunk>>,
            replies: Sender<ControlMessage>,
            refuse: bool,
        }
        impl UploadSink for FakeHost {
            fn control(&self, message: &ControlMessage) -> Result<(), String> {
                self.controls.lock().unwrap().push(message.clone());
                let id = message.request_id;
                let reply = if self.refuse {
                    ControlMessage {
                        request_id: id,
                        error_message: Some("READ_ONLY: outside home".into()),
                        ..ControlMessage::new(T::FileTransferError)
                    }
                } else {
                    ControlMessage {
                        request_id: id,
                        file_path: Some("/srv/app/.big.txt.beamlink-upload".into()),
                        total_bytes: message.total_bytes,
                        ..ControlMessage::new(T::FileUploadBegin)
                    }
                };
                let _ = self.replies.send(reply);
                Ok(())
            }
            fn file_bytes(&self, bytes: Vec<u8>) -> Result<(), String> {
                let chunk = FileChunk::decode(&bytes).map_err(|e| e.to_string())?;
                let end = chunk.flags.contains(FileChunkFlags::END_OF_FILE);
                let id = chunk.transfer_id;
                self.chunks.lock().unwrap().push(chunk);
                if end {
                    let _ = self.replies.send(ControlMessage {
                        request_id: Some(id),
                        transfer_status: Some("ok".into()),
                        ..ControlMessage::new(T::FileTransferComplete)
                    });
                }
                Ok(())
            }
        }
        let short = (Duration::from_millis(500), Duration::from_millis(500));
        let size = FileChunk::MAX_PAYLOAD_BYTES * 2 + 10;
        let bytes: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
        let (sender, receiver) = channel();
        let host = FakeHost {
            controls: Mutex::new(Vec::new()),
            chunks: Mutex::new(Vec::new()),
            replies: sender,
            refuse: false,
        };
        let id = random_uuid();
        let path = run_upload(
            &host,
            &receiver,
            id,
            "/srv/app",
            ".big.txt.beamlink-upload",
            &bytes,
            short,
        )
        .unwrap();
        assert_eq!(path, "/srv/app/.big.txt.beamlink-upload");
        let request = &host.controls.lock().unwrap()[0];
        assert_eq!(request.message_type, T::FileUploadRequest);
        assert_eq!(request.total_bytes, Some(size as u64));
        assert!(
            request.clone().validated().is_ok(),
            "the Host accepts the request shape"
        );
        let chunks = host.chunks.lock().unwrap();
        assert_eq!(chunks.len(), 3);
        assert!(
            chunks
                .iter()
                .all(|c| c.transfer_id == id && c.total_length == size as u64)
        );
        assert_eq!(
            chunks
                .iter()
                .map(|c| c.flags.contains(FileChunkFlags::END_OF_FILE))
                .collect::<Vec<_>>(),
            vec![false, false, true]
        );
        let joined: Vec<u8> = chunks.iter().flat_map(|c| c.payload.clone()).collect();
        assert_eq!(joined, bytes);
        drop(chunks);

        // 빈 파일도 빈 끝 표지 하나로 끝난다.
        let (sender, receiver) = channel();
        let empty = FakeHost {
            controls: Mutex::new(Vec::new()),
            chunks: Mutex::new(Vec::new()),
            replies: sender,
            refuse: false,
        };
        run_upload(&empty, &receiver, random_uuid(), "/d", "n", &[], short).unwrap();
        assert_eq!(empty.chunks.lock().unwrap().len(), 1);

        // Host 거절은 원문 그대로, 답이 없으면 시간 초과(청크는 하나도 보내지 않는다).
        let (sender, receiver) = channel();
        let refusing = FakeHost {
            controls: Mutex::new(Vec::new()),
            chunks: Mutex::new(Vec::new()),
            replies: sender,
            refuse: true,
        };
        let error =
            run_upload(&refusing, &receiver, random_uuid(), "/d", "n", b"x", short).unwrap_err();
        assert_eq!(
            error,
            ("upload-refused".into(), "READ_ONLY: outside home".into())
        );
        assert!(refusing.chunks.lock().unwrap().is_empty());
        let (_silent, receiver) = channel::<ControlMessage>();
        let quiet = FakeHost {
            controls: Mutex::new(Vec::new()),
            chunks: Mutex::new(Vec::new()),
            replies: channel().0,
            refuse: false,
        };
        let error = run_upload(
            &quiet,
            &receiver,
            random_uuid(),
            "/d",
            "n",
            b"x",
            (Duration::from_millis(50), Duration::from_millis(50)),
        )
        .unwrap_err();
        assert_eq!(error.0, "timed-out");
        assert!(quiet.chunks.lock().unwrap().is_empty());
    }

    #[test]
    fn requests_carry_type_inside_the_payload() {
        let id = random_uuid();
        let message = terminal_request(id, "terminal.list", vec![("x".into(), Json::Bool(true))]);
        assert_eq!(message.request_id, Some(id));
        let payload = parse_json(message.terminal_payload.as_deref().unwrap().as_bytes()).unwrap();
        assert_eq!(
            payload.get("type").and_then(Json::as_str),
            Some("terminal.list")
        );
        // Host 가 받는 규칙(request_id + 크기 안의 payload)을 통과한다.
        assert!(message.validated().is_ok());
    }
}
