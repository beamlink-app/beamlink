//! 원격 머신 클라이언트 — 이 Mac 이 다른 Mac 의 Host(QUIC 서버)에 폰과 같은 자리로 붙는다.
//!
//! 루프백 시험 클라이언트([`crate::loopback`], 디버그 전용)와 달리 출하 빌드에 들어가므로 서버 인증서를
//! 반드시 검증한다: 서버 인증서 DER 의 SHA-256 이 페어링 때 고정한 지문과 같을 때만 연결이 성립한다.
//!
//! 수신은 msquic 워커 스레드의 콜백에서 처리한다. 콜백은 상태 잠금을 짧게만 잡고(스트림 분류·프레임
//! 자르기·디코드), 잠금을 푼 뒤 채널([`ClientEvent`])로 넘긴다 — 콜백 안에서 블로킹하지 않는다.

use std::collections::HashMap;
use std::ffi::{CString, c_void};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use beamlink_protocol::{
    ControlCodec, ControlMessage, FILE_CHANNEL_TAG, TERMINAL_CHANNEL_TAG, TerminalStreamFrame,
    VideoStreamFrame,
};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::ALPN;
use crate::api::MsQuicApi;
use crate::ffi::*;
use crate::loader::Library;
use crate::settings::{client_settings, video_client_settings};

/// control 프레임 하나의 상한(서버와 같은 1 MiB).
pub const MAX_CONTROL_FRAME_BYTES: usize = 1024 * 1024;
/// 터미널 레코드 하나의 상한: 길이 필드 + 고정 머리 + id(최대 255) + payload 상한.
const MAX_TERMINAL_RECORD_BYTES: usize =
    4 + TerminalStreamFrame::FIXED_HEADER_SIZE + 255 + TerminalStreamFrame::MAX_PAYLOAD_BYTES;
/// 영상 프레임 하나의 상한(길이 필드 포함). 1440p IDR 도 넉넉히 들어간다.
const MAX_VIDEO_FRAME_BYTES: usize = 16 * 1024 * 1024;
/// 연결 기다림의 기본 상한(핸드셰이크 + 서버 control 스트림).
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ClientError {
    #[error("msquic unavailable: {0}")]
    Unavailable(String),
    #[error("invalid server fingerprint")]
    InvalidFingerprint,
    /// 서버 인증서가 고정 지문과 다르다 — 자동 재연결하지 않는다.
    #[error("server certificate does not match the paired fingerprint")]
    FingerprintMismatch,
    #[error("connection failed: {0}")]
    Connect(String),
    #[error("connection timed out")]
    Timeout,
    #[error("connection closed")]
    Closed,
    #[error("send failed: {0}")]
    Send(String),
}

/// 서버 인증서 지문(DER 전체의 SHA-256). `AB:CD:…`·대소문자·공백 차이는 같은 값으로 본다.
#[derive(Clone, PartialEq, Eq)]
pub struct ServerPin([u8; 32]);

impl std::fmt::Debug for ServerPin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ServerPin(")?;
        for byte in &self.0[..4] {
            write!(f, "{byte:02X}")?;
        }
        f.write_str("…)")
    }
}

impl ServerPin {
    pub fn parse(text: &str) -> Result<Self, ClientError> {
        let hex: Vec<u8> = text
            .bytes()
            .filter(|byte| !matches!(byte, b':' | b' ' | b'-' | b'\t' | b'\n' | b'\r'))
            .collect();
        if hex.len() != 64 {
            return Err(ClientError::InvalidFingerprint);
        }
        let mut out = [0u8; 32];
        for (index, pair) in hex.chunks(2).enumerate() {
            let digit = |byte: u8| (byte as char).to_digit(16);
            match (digit(pair[0]), digit(pair[1])) {
                (Some(high), Some(low)) => out[index] = (high * 16 + low) as u8,
                _ => return Err(ClientError::InvalidFingerprint),
            }
        }
        Ok(Self(out))
    }

    pub fn of_certificate(der: &[u8]) -> Self {
        Self(Sha256::digest(der).into())
    }

    /// 상수 시간 비교.
    pub fn matches(&self, der: &[u8]) -> bool {
        let actual: [u8; 32] = Sha256::digest(der).into();
        actual
            .iter()
            .zip(self.0.iter())
            .fold(0u8, |diff, (a, b)| diff | (a ^ b))
            == 0
    }
}

pub struct ClientOptions {
    /// IP 주소 또는 호스트 이름(Tailscale 이름 포함).
    pub host: String,
    pub port: u16,
    pub pin: ServerPin,
    /// msquic dylib 위치. None 이면 앱 번들·워크트리 기본 후보.
    pub library: Option<PathBuf>,
    pub connect_timeout: Duration,
    /// 서버가 여는 영상 스트림(단방향)을 받는다(웹 화면 보기). 끄면 원격 워크스페이스처럼 받지 않는다.
    pub receive_video: bool,
}

/// 연결에서 온 것. 순서는 스트림 안에서만 보장된다.
#[derive(Debug)]
pub enum ClientEvent {
    /// 상자에 담는다 — control 은 1 KB 넘는 구조체라 터미널 프레임 이벤트까지 그 크기가 되지 않게.
    Control(Box<ControlMessage>),
    /// 0x03 스트림의 레코드 하나.
    Terminal(TerminalStreamFrame),
    /// 0x02 스트림의 바이트(태그 뒤, 프레임 경계 무관).
    FileBytes(Vec<u8>),
    /// 서버가 연 단방향 영상 스트림의 프레임 하나(START_VIDEO 를 보낸 클라이언트만 받는다).
    Video(VideoFrame),
    /// 연결이 끝났다. 이 뒤로 이벤트는 오지 않는다.
    Closed { reason: String },
}

/// 받은 영상 프레임(`VideoStreamFrame` 머리를 푼 것). `payload` 는 Annex B 액세스 단위 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoFrame {
    pub frame_id: u64,
    pub timestamp_us: u64,
    /// `DatagramFlags` 비트(KEYFRAME·CONFIG 등).
    pub flags: u16,
    pub payload: Vec<u8>,
}

impl VideoFrame {
    /// 길이 필드부터의 레코드 하나를 푼다(`VideoStreamFrame::encode` 의 역). 머리보다 짧으면 None.
    pub fn decode(record: &[u8]) -> Option<Self> {
        if record.len() < VideoStreamFrame::HEADER_SIZE {
            return None;
        }
        let u64_at =
            |at: usize| u64::from_be_bytes(record[at..at + 8].try_into().unwrap_or([0; 8]));
        Some(Self {
            // 4 길이 + 2 버전 + 16 세션 = 22
            frame_id: u64_at(22),
            timestamp_us: u64_at(30),
            flags: u16::from_be_bytes([record[38], record[39]]),
            payload: record[VideoStreamFrame::HEADER_SIZE..].to_vec(),
        })
    }
}

#[derive(Default)]
enum Rx {
    /// 첫 바이트를 아직 못 받았다.
    #[default]
    Pending,
    Control(Vec<u8>),
    Terminal(Vec<u8>),
    File,
    /// 서버가 연 단방향 스트림(영상). 태그 없이 길이 접두 프레임이 이어진다.
    Video(Vec<u8>),
}

#[derive(Default)]
struct State {
    /// PEER_CERTIFICATE_RECEIVED 결과. None 이면 아직 안 왔다.
    pin_ok: Option<bool>,
    connected: bool,
    /// 서버가 CONNECTED 에서 연 첫 bidi 스트림 — control 송신에 쓴다.
    control_stream: Option<usize>,
    /// 이 클라이언트가 연 파일 송신 스트림(0x02 태그를 이미 보냄). 처음 쓸 때 연다.
    file_stream: Option<usize>,
    streams: HashMap<usize, Rx>,
    /// 끝났으면 사유.
    closed: Option<String>,
}

struct Shared {
    api: MsQuicApi,
    pin: ServerPin,
    events: Sender<ClientEvent>,
    state: Mutex<State>,
    changed: Condvar,
    /// 연결 핸들(ConnectionOpen 뒤 한 번 채운다). 스트림 콜백이 연결 전체를 끊을 때 쓴다.
    connection: AtomicUsize,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn emit(&self, events: Vec<ClientEvent>) {
        for event in events {
            // 받는 쪽이 이미 버렸으면(연결을 버린 뒤) 조용히 무시한다.
            let _ = self.events.send(event);
        }
    }

    /// 연결을 끝낸다(콜백에서도 불러도 된다 — Shutdown 은 기다리지 않는다).
    fn abort(&self, connection: HQuic, reason: &str) {
        {
            let mut state = self.state();
            if state.closed.is_none() {
                state.closed = Some(reason.to_string());
            }
        }
        self.changed.notify_all();
        // SAFETY: connection 은 콜백이 받은(또는 이 클라이언트가 연) 살아 있는 핸들이다.
        unsafe {
            self.api
                .connection_shutdown(connection, QUIC_CONNECTION_SHUTDOWN_FLAG_NONE, 0)
        };
    }
}

struct SendBuffer {
    buffer: QuicBuffer,
    bytes: Vec<u8>,
}

/*
 * 원격 머신 QUIC 클라이언트
 *
 * 변경 전 정책 - (새 기능) Mac 은 서버 역할만 했고, 클라이언트는 인증서를 검증하지 않는 디버그 전용
 *   루프백 클라이언트뿐이었다.
 * 변경 후 정책 - 출하 빌드용 클라이언트. 서버 인증서 DER 의 SHA-256 이 고정 지문과 다르거나 인증서가
 *   없으면 핸드셰이크를 거부하고(FingerprintMismatch), 지문 확인 없이 CONNECTED 가 와도 실패로 본다.
 *   서버가 연 bidi 스트림을 첫 바이트로 분류해(0x02 파일·0x03 터미널·그 밖 control) control 은 1 MiB,
 *   터미널 레코드는 프로토콜 상한을 넘으면 연결을 끊는다. 영상은 받지 않는다.
 * 변경 이유 - 원격 머신 작업(사용자 결정 2026-12-11·12): 다른 Mac 의 워크스페이스를 이 Mac 에서 쓴다.
 * 영향 범위 - 이 클라이언트로 맺는 연결만. 서버·루프백 클라이언트는 그대로.
 */
pub struct MsQuicClient {
    shared: Box<Shared>,
    registration: HQuic,
    configuration: HQuic,
    connection: HQuic,
    closed: bool,
}

// SAFETY: 핸들은 msquic 이 스레드 안전하게 다루고, 공유 상태는 Mutex 로 보호한다.
unsafe impl Send for MsQuicClient {}
// SAFETY: 위와 같음 — &self 메서드는 잠금과 msquic 호출만 한다.
unsafe impl Sync for MsQuicClient {}

impl MsQuicClient {
    /// 연결하고 서버 control 스트림이 열릴 때까지 기다린다. 성공하면 이벤트 수신기를 함께 준다.
    ///
    /// 돌려받은 클라이언트는 msquic 콜백 스레드가 아닌 곳에서 버려야 한다(닫기가 콜백 종료를 기다린다).
    pub fn connect(options: ClientOptions) -> Result<(Self, Receiver<ClientEvent>), ClientError> {
        let library = Library::load(options.library.as_deref())
            .map_err(|error| ClientError::Unavailable(error.to_string()))?;
        let api = MsQuicApi::open(library)
            .map_err(|error| ClientError::Unavailable(error.to_string()))?;
        let (sender, receiver) = channel();
        let mut client = Self {
            shared: Box::new(Shared {
                api,
                pin: options.pin,
                events: sender,
                state: Mutex::new(State::default()),
                changed: Condvar::new(),
                connection: AtomicUsize::new(0),
            }),
            registration: std::ptr::null_mut(),
            configuration: std::ptr::null_mut(),
            connection: std::ptr::null_mut(),
            closed: false,
        };
        client.open(&options.host, options.port, options.receive_video)?;
        client.wait_ready(options.connect_timeout)?;
        Ok((client, receiver))
    }

    fn context(&self) -> *mut c_void {
        (&*self.shared as *const Shared).cast_mut().cast()
    }

    fn open(&mut self, host: &str, port: u16, receive_video: bool) -> Result<(), ClientError> {
        let check = |status: QuicStatus, what: &str| {
            if status_failed(status) {
                Err(ClientError::Connect(format!(
                    "{what} {}",
                    status_hex(status)
                )))
            } else {
                Ok(())
            }
        };
        let host = CString::new(host.trim()).map_err(|_| ClientError::Connect("host".into()))?;
        if host.as_bytes().is_empty() {
            return Err(ClientError::Connect("empty host".into()));
        }
        let name = CString::new("BeamLinkMachineClient").expect("no interior NUL");
        let config = QuicRegistrationConfig {
            app_name: name.as_ptr(),
            execution_profile: QUIC_EXECUTION_PROFILE_TYPE_REAL_TIME,
        };
        let api = &self.shared.api;
        // SAFETY: config 는 호출 동안 유효, out 은 self 의 필드.
        check(
            unsafe { api.registration_open(&config, &mut self.registration) },
            "RegistrationOpen",
        )?;
        let settings = if receive_video {
            video_client_settings()
        } else {
            client_settings()
        };
        let alpn = [QuicBuffer {
            length: ALPN.len() as u32,
            buffer: ALPN.as_ptr().cast_mut(),
        }];
        // SAFETY: registration 은 방금 열었고, alpn·settings 는 호출 동안 유효.
        check(
            unsafe {
                api.configuration_open(
                    self.registration,
                    &alpn,
                    Some(&settings),
                    &mut self.configuration,
                )
            },
            "ConfigurationOpen",
        )?;
        // 기본 신뢰 저장소 검증은 끄고(자체 서명 인증서), 대신 인증서를 직접 받아 지문으로 검사한다.
        let credential = QuicCredentialConfig {
            credential_type: QUIC_CREDENTIAL_TYPE_NONE,
            flags: QUIC_CREDENTIAL_FLAG_CLIENT
                | QUIC_CREDENTIAL_FLAG_NO_CERTIFICATE_VALIDATION
                | QUIC_CREDENTIAL_FLAG_INDICATE_CERTIFICATE_RECEIVED
                | QUIC_CREDENTIAL_FLAG_USE_PORTABLE_CERTIFICATES,
            certificate: std::ptr::null_mut(),
            principal: std::ptr::null(),
            reserved: std::ptr::null_mut(),
            async_handler: std::ptr::null(),
            allowed_cipher_suites: 0,
            ca_certificate_file: std::ptr::null(),
        };
        // SAFETY: configuration 은 방금 열었다.
        check(
            unsafe { api.configuration_load_credential(self.configuration, &credential) },
            "ConfigurationLoadCredential",
        )?;
        let context = self.context();
        // SAFETY: context 는 Box 안 Shared 로, 연결을 닫을 때(Drop)까지 살아 있다.
        check(
            unsafe {
                api.connection_open(
                    self.registration,
                    client_connection_callback,
                    context,
                    &mut self.connection,
                )
            },
            "ConnectionOpen",
        )?;
        self.shared
            .connection
            .store(self.connection as usize, Ordering::Release);
        // SAFETY: 방금 연 연결·configuration, host 는 NUL 종료 문자열. AF_UNSPEC 이면 이름·IPv6 도 푼다.
        check(
            unsafe {
                api.connection_start(
                    self.connection,
                    self.configuration,
                    libc::AF_UNSPEC as libc::sa_family_t,
                    host.as_ptr(),
                    port,
                )
            },
            "ConnectionStart",
        )
    }

    fn wait_ready(&self, timeout: Duration) -> Result<(), ClientError> {
        let deadline = Instant::now() + timeout;
        let mut state = self.shared.state();
        loop {
            if state.pin_ok == Some(false) {
                return Err(ClientError::FingerprintMismatch);
            }
            if let Some(reason) = &state.closed {
                return Err(ClientError::Connect(reason.clone()));
            }
            if state.connected && state.control_stream.is_some() {
                return Ok(());
            }
            let now = Instant::now();
            if now >= deadline {
                drop(state);
                self.shared.abort(self.connection, "connect timeout");
                return Err(ClientError::Timeout);
            }
            state = self
                .shared
                .changed
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    pub fn is_open(&self) -> bool {
        self.shared.state().closed.is_none()
    }

    /// 끝났으면 사유.
    pub fn closed_reason(&self) -> Option<String> {
        self.shared.state().closed.clone()
    }

    pub fn send_control(&self, message: &ControlMessage) -> Result<(), ClientError> {
        let bytes =
            ControlCodec::encode(message).map_err(|error| ClientError::Send(error.to_string()))?;
        let stream = {
            let state = self.shared.state();
            if state.closed.is_some() {
                return Err(ClientError::Closed);
            }
            state.control_stream.ok_or(ClientError::Closed)?
        };
        self.send(stream, bytes)
    }

    /*
     * 파일 송신 스트림 (원격 머신 — 큰 파일 저장)
     *
     * 변경 전 정책 - 클라이언트는 서버가 연 스트림으로 control 만 보냈다(파일 스트림은 받기만).
     * 변경 후 정책 - 처음 부를 때 클라이언트 쪽 bidi 스트림 하나를 열고 0x02 태그를 보낸 뒤, 그 스트림에 주어진
     *   바이트(호출자가 만든 `FileChunk` 레코드)를 순서대로 보낸다. 폰 업로드와 같은 모양이라 Host 의 기존 업로드
     *   경로(FILE_UPLOAD_REQUEST → BEGIN → 청크 → COMPLETE)가 그대로 받는다. 연결이 끝나면 스트림도 잊는다.
     * 변경 이유 - 원격 머신 에디터 저장이 TERMINAL 응답 256 KiB 상한에 걸리지 않게(사용자 승인 B2).
     * 영향 범위 - 이 클라이언트로 파일을 보낼 때만. control·터미널 수신은 그대로.
     */
    pub fn send_file_bytes(&self, bytes: Vec<u8>) -> Result<(), ClientError> {
        let stream = self.file_stream()?;
        self.send(stream, bytes)
    }

    fn file_stream(&self) -> Result<usize, ClientError> {
        {
            let state = self.shared.state();
            if state.closed.is_some() {
                return Err(ClientError::Closed);
            }
            if let Some(stream) = state.file_stream {
                return Ok(stream);
            }
        }
        let api = &self.shared.api;
        let mut stream: HQuic = std::ptr::null_mut();
        // SAFETY: connection 은 이 클라이언트가 연 살아 있는 핸들, context 는 Drop 까지 사는 Shared.
        let status = unsafe {
            api.stream_open(
                self.connection,
                QUIC_STREAM_OPEN_FLAG_NONE,
                client_stream_callback,
                self.context(),
                &mut stream,
            )
        };
        if status_failed(status) || stream.is_null() {
            return Err(ClientError::Send(format!(
                "StreamOpen(file) {}",
                status_hex(status)
            )));
        }
        // SAFETY: 방금 연 스트림.
        let status = unsafe { api.stream_start(stream, QUIC_STREAM_START_FLAG_IMMEDIATE) };
        if status_failed(status) {
            // SAFETY: 시작된 적 없는 스트림을 한 번 닫는다.
            unsafe { api.stream_close(stream) };
            return Err(ClientError::Send(format!(
                "StreamStart(file) {}",
                status_hex(status)
            )));
        }
        let handle = stream as usize;
        self.send(handle, vec![FILE_CHANNEL_TAG])?;
        self.shared.state().file_stream = Some(handle);
        Ok(handle)
    }

    fn send(&self, stream: usize, bytes: Vec<u8>) -> Result<(), ClientError> {
        let mut send = Box::new(SendBuffer {
            buffer: QuicBuffer {
                length: 0,
                buffer: std::ptr::null_mut(),
            },
            bytes,
        });
        send.buffer = QuicBuffer {
            length: send.bytes.len() as u32,
            buffer: send.bytes.as_mut_ptr(),
        };
        let raw = Box::into_raw(send);
        // SAFETY: stream 은 서버가 연 살아 있는 스트림이고, 버퍼는 SEND_COMPLETE 에서 되찾을 때까지
        // 힙에 있다(옮기지 않는 Box).
        let status = unsafe {
            self.shared.api.stream_send(
                stream as HQuic,
                &(*raw).buffer,
                QUIC_SEND_FLAG_NONE,
                raw.cast(),
            )
        };
        if status_failed(status) {
            // SAFETY: 실패한 송신은 완료 이벤트가 없다 — 여기서 되찾는다.
            drop(unsafe { Box::from_raw(raw) });
            return Err(ClientError::Send(status_hex(status)));
        }
        Ok(())
    }

    /// 정상 종료를 시작한다(핸들은 Drop 에서 닫는다).
    pub fn close(&self) {
        self.shared.abort(self.connection, "closed by client");
    }

    fn shutdown_and_close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        let api = &self.shared.api;
        // SAFETY: 이 클라이언트가 연 핸들을 한 번씩 닫는다. ConnectionClose 는 남은 콜백이 끝날 때까지
        // 기다리므로 그 뒤 Shared 를 버려도 안전하다.
        unsafe {
            if !self.connection.is_null() {
                api.connection_shutdown(self.connection, QUIC_CONNECTION_SHUTDOWN_FLAG_NONE, 0);
                api.connection_close(self.connection);
            }
            if !self.configuration.is_null() {
                api.configuration_close(self.configuration);
            }
            if !self.registration.is_null() {
                api.registration_close(self.registration);
            }
        }
    }
}

impl Drop for MsQuicClient {
    fn drop(&mut self) {
        self.shutdown_and_close();
    }
}

/// 4B BE 길이 접두 레코드를 앞에서부터 떼어 낸다. 상한을 넘는 길이면 Err.
fn take_records(buffer: &mut Vec<u8>, max: usize) -> Result<Vec<Vec<u8>>, ()> {
    let mut records = Vec::new();
    let mut offset = 0;
    while buffer.len() >= offset + 4 {
        let length = u32::from_be_bytes([
            buffer[offset],
            buffer[offset + 1],
            buffer[offset + 2],
            buffer[offset + 3],
        ]) as usize;
        if length + 4 > max {
            return Err(());
        }
        if buffer.len() < offset + 4 + length {
            break;
        }
        records.push(buffer[offset..offset + 4 + length].to_vec());
        offset += 4 + length;
    }
    if offset > 0 {
        buffer.drain(..offset);
    }
    Ok(records)
}

/// 받은 바이트를 스트림 상태에 넣고, 완성된 것을 이벤트로 돌려준다. Err 면 연결을 끊을 사유.
fn route(rx: &mut Rx, mut bytes: &[u8]) -> Result<Vec<ClientEvent>, String> {
    if matches!(rx, Rx::Pending) {
        let Some((&first, rest)) = bytes.split_first() else {
            return Ok(Vec::new());
        };
        *rx = match first {
            FILE_CHANNEL_TAG => Rx::File,
            TERMINAL_CHANNEL_TAG => Rx::Terminal(Vec::new()),
            // control 의 첫 바이트는 1 MiB 미만 길이의 최상위 바이트(0x00)다.
            _ => Rx::Control(Vec::new()),
        };
        if matches!(rx, Rx::File | Rx::Terminal(_)) {
            bytes = rest;
        }
    }
    match rx {
        Rx::Pending => Ok(Vec::new()),
        Rx::File => Ok(if bytes.is_empty() {
            Vec::new()
        } else {
            vec![ClientEvent::FileBytes(bytes.to_vec())]
        }),
        Rx::Control(buffer) => {
            buffer.extend_from_slice(bytes);
            let frames = take_records(buffer, 4 + MAX_CONTROL_FRAME_BYTES)
                .map_err(|()| "control frame too large".to_string())?;
            frames
                .iter()
                .map(|frame| {
                    ControlCodec::decode(frame)
                        .map(|message| ClientEvent::Control(Box::new(message)))
                        .map_err(|error| format!("control decode: {error}"))
                })
                .collect()
        }
        Rx::Video(buffer) => {
            buffer.extend_from_slice(bytes);
            let records = take_records(buffer, MAX_VIDEO_FRAME_BYTES)
                .map_err(|()| "video frame too large".to_string())?;
            records
                .iter()
                .map(|record| {
                    VideoFrame::decode(record)
                        .map(ClientEvent::Video)
                        .ok_or_else(|| "video frame too short".to_string())
                })
                .collect()
        }
        Rx::Terminal(buffer) => {
            buffer.extend_from_slice(bytes);
            let records = take_records(buffer, MAX_TERMINAL_RECORD_BYTES)
                .map_err(|()| "terminal record too large".to_string())?;
            records
                .iter()
                .map(|record| {
                    TerminalStreamFrame::decode(record)
                        .map(ClientEvent::Terminal)
                        .map_err(|error| format!("terminal decode: {error}"))
                })
                .collect()
        }
    }
}

unsafe extern "C" fn client_connection_callback(
    connection: HQuic,
    context: *mut c_void,
    event: *mut QuicConnectionEvent,
) -> QuicStatus {
    // SAFETY: context 는 connection_open 에 넘긴 Shared, event 는 콜백 동안 유효.
    let (shared, event) = unsafe { (&*context.cast::<Shared>(), &*event) };
    match event.event_type {
        QUIC_CONNECTION_EVENT_PEER_CERTIFICATE_RECEIVED => {
            // SAFETY: 이벤트 종류에 맞는 변형. PORTABLE 이라 certificate 는 DER QUIC_BUFFER* 이고 콜백
            // 동안만 유효하다.
            let ok = unsafe {
                let received = event.payload.peer_certificate_received;
                match received.certificate.as_ref() {
                    Some(buffer) if !buffer.buffer.is_null() && buffer.length > 0 => {
                        let der = std::slice::from_raw_parts(buffer.buffer, buffer.length as usize);
                        shared.pin.matches(der)
                    }
                    _ => false,
                }
            };
            shared.state().pin_ok = Some(ok);
            shared.changed.notify_all();
            return if ok {
                QUIC_STATUS_SUCCESS
            } else {
                QUIC_STATUS_INVALID_PARAMETER
            };
        }
        QUIC_CONNECTION_EVENT_CONNECTED => {
            let verified = shared.state().pin_ok == Some(true);
            if verified {
                shared.state().connected = true;
                shared.changed.notify_all();
            } else {
                // 지문 이벤트 없이 끝난 핸드셰이크는 믿지 않는다.
                shared.state().pin_ok = Some(false);
                shared.abort(connection, "server certificate was not verified");
            }
        }
        QUIC_CONNECTION_EVENT_PEER_STREAM_STARTED => {
            // SAFETY: 이벤트 종류에 맞는 변형.
            let started = unsafe { event.payload.peer_stream_started };
            let unidirectional = started.flags & QUIC_STREAM_OPEN_FLAG_UNIDIRECTIONAL != 0;
            // SAFETY: 콜백으로 받은 스트림에 자기 콜백을 단다.
            unsafe {
                shared.api.set_callback_handler(
                    started.stream,
                    client_stream_callback as *mut c_void,
                    context,
                )
            };
            /*
             * 변경 전 정책 - 서버가 연 단방향 스트림(영상)은 읽지 않았다(Mac 클라이언트는 터미널만 썼다).
             * 변경 후 정책 - 단방향 스트림은 영상으로 받아 `ClientEvent::Video` 로 낸다. 영상은 START_VIDEO 를
             *   보낸 연결에만 오므로 원격 워크스페이스 연결에는 바뀌는 것이 없다.
             * 변경 이유 - 웹 접속이 이 Mac 의 Host 에 클라이언트로 붙어 화면을 브라우저에 보낸다(사용자 요청 2026-12-14).
             * 영향 범위 - START_VIDEO 를 보낸 클라이언트 연결.
             */
            let mut state = shared.state();
            let handle = started.stream as usize;
            if unidirectional {
                state.streams.insert(handle, Rx::Video(Vec::new()));
            } else {
                state.streams.insert(handle, Rx::Pending);
                if state.control_stream.is_none() {
                    state.control_stream = Some(handle);
                }
            }
            drop(state);
            shared.changed.notify_all();
        }
        QUIC_CONNECTION_EVENT_SHUTDOWN_INITIATED_BY_TRANSPORT => {
            // SAFETY: 이벤트 종류에 맞는 변형.
            let status = unsafe { event.payload.shutdown_initiated_by_transport.status };
            let mut state = shared.state();
            if state.closed.is_none() {
                state.closed = Some(format!("transport {}", status_hex(status)));
            }
            drop(state);
            shared.changed.notify_all();
        }
        QUIC_CONNECTION_EVENT_SHUTDOWN_INITIATED_BY_PEER => {
            let mut state = shared.state();
            if state.closed.is_none() {
                state.closed = Some("closed by host".into());
            }
            drop(state);
            shared.changed.notify_all();
        }
        QUIC_CONNECTION_EVENT_SHUTDOWN_COMPLETE => {
            let reason = {
                let mut state = shared.state();
                state.streams.clear();
                state.control_stream = None;
                state.file_stream = None;
                state
                    .closed
                    .get_or_insert_with(|| "connection closed".into())
                    .clone()
            };
            shared.changed.notify_all();
            shared.emit(vec![ClientEvent::Closed { reason }]);
        }
        _ => {}
    }
    QUIC_STATUS_SUCCESS
}

unsafe extern "C" fn client_stream_callback(
    stream: HQuic,
    context: *mut c_void,
    event: *mut QuicStreamEvent,
) -> QuicStatus {
    // SAFETY: 위와 같음.
    let (shared, event) = unsafe { (&*context.cast::<Shared>(), &*event) };
    match event.event_type {
        QUIC_STREAM_EVENT_RECEIVE => {
            // SAFETY: 이벤트 종류에 맞는 변형, 버퍼 배열은 콜백 동안 유효.
            let receive = unsafe { event.payload.receive };
            let mut events = Vec::new();
            let mut failure = None;
            {
                let mut state = shared.state();
                // 영상(unidi) 처럼 등록하지 않은 스트림은 받기만 하고 버린다.
                if let Some(rx) = state.streams.get_mut(&(stream as usize)) {
                    for index in 0..receive.buffer_count as usize {
                        // SAFETY: 위와 같음.
                        let buffer = unsafe { *receive.buffers.add(index) };
                        if buffer.buffer.is_null() || buffer.length == 0 {
                            continue;
                        }
                        // SAFETY: 위와 같음.
                        let bytes = unsafe {
                            std::slice::from_raw_parts(buffer.buffer, buffer.length as usize)
                        };
                        match route(rx, bytes) {
                            Ok(more) => events.extend(more),
                            Err(reason) => {
                                failure = Some(reason);
                                break;
                            }
                        }
                    }
                }
            }
            shared.emit(events);
            if let Some(reason) = failure {
                // 프레이밍이 깨진 스트림은 뒤를 믿을 수 없다 — 연결 전체를 끝낸다.
                let connection = shared.connection.load(Ordering::Acquire) as HQuic;
                if !connection.is_null() {
                    shared.abort(connection, &reason);
                }
            }
        }
        QUIC_STREAM_EVENT_SEND_COMPLETE => {
            // SAFETY: 이벤트 종류에 맞는 변형.
            let context = unsafe { event.payload.send_complete.client_context };
            if !context.is_null() {
                // SAFETY: send() 가 Box::into_raw 로 넘긴 버퍼를 한 번 되찾는다.
                drop(unsafe { Box::from_raw(context.cast::<SendBuffer>()) });
            }
        }
        QUIC_STREAM_EVENT_SHUTDOWN_COMPLETE => {
            {
                let mut state = shared.state();
                state.streams.remove(&(stream as usize));
                if state.file_stream == Some(stream as usize) {
                    state.file_stream = None;
                }
            }
            // SAFETY: 이벤트 종류에 맞는 변형.
            let flags = unsafe { event.payload.shutdown_complete.flags };
            if flags & STREAM_SHUTDOWN_COMPLETE_APP_CLOSE_IN_PROGRESS == 0 {
                // SAFETY: SHUTDOWN_COMPLETE 는 핸들을 닫아도 되는 시점이다.
                unsafe { shared.api.stream_close(stream) };
            }
        }
        _ => {}
    }
    QUIC_STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 서버가 쓰는 `VideoStreamFrame` 을 단방향 스트림으로 쪼개 받아도 프레임 단위로 풀린다.
    #[test]
    fn video_stream_frames_decode_across_chunks() {
        use beamlink_protocol::{DatagramFlags, Uuid};
        let frame = |id: u64, payload: &[u8]| VideoStreamFrame {
            session_id: Uuid::nil(),
            frame_id: id,
            timestamp_us: 1_000 * id,
            flags: DatagramFlags::FRAME_START | DatagramFlags::FRAME_END | DatagramFlags::KEYFRAME,
            payload: payload.to_vec(),
        };
        let mut bytes = frame(1, &[0, 0, 0, 1, 0x67, 0x64]).encode();
        bytes.extend(frame(2, &[0, 0, 0, 1, 0x41]).encode());
        let mut rx = Rx::Video(Vec::new());
        let (first, second) = bytes.split_at(17);
        assert!(route(&mut rx, first).unwrap().is_empty());
        let events = route(&mut rx, second).unwrap();
        let frames: Vec<VideoFrame> = events
            .into_iter()
            .map(|event| match event {
                ClientEvent::Video(frame) => frame,
                _ => panic!("not video"),
            })
            .collect();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].frame_id, 1);
        assert_eq!(frames[0].timestamp_us, 1_000);
        assert_ne!(frames[0].flags & DatagramFlags::KEYFRAME.0, 0);
        assert_eq!(frames[0].payload, [0, 0, 0, 1, 0x67, 0x64]);
        assert_eq!(frames[1].payload, [0, 0, 0, 1, 0x41]);
        assert_eq!(VideoFrame::decode(&[0; 10]), None);
    }

    #[test]
    fn pin_parses_colon_hex_and_rejects_junk() {
        let der = b"certificate bytes";
        let pin = ServerPin::of_certificate(der);
        let text: Vec<String> = pin.0.iter().map(|b| format!("{b:02X}")).collect();
        let colon = text.join(":");
        assert_eq!(ServerPin::parse(&colon).unwrap(), pin);
        assert_eq!(
            ServerPin::parse(&colon.to_lowercase().replace(':', "")).unwrap(),
            pin
        );
        assert!(ServerPin::parse(&colon).unwrap().matches(der));
        assert!(!pin.matches(b"other"));
        assert_eq!(
            ServerPin::parse("AB:CD"),
            Err(ClientError::InvalidFingerprint)
        );
        assert_eq!(
            ServerPin::parse(&"ZZ".repeat(32)),
            Err(ClientError::InvalidFingerprint)
        );
        // Debug 는 앞 4바이트만 보인다(지문 전체가 로그에 남지 않게).
        let debug = format!("{pin:?}");
        assert!(debug.contains(&text[..4].concat()));
        assert!(!debug.contains(&text[4..8].concat()));
    }

    fn record(payload: &[u8]) -> Vec<u8> {
        let mut out = (payload.len() as u32).to_be_bytes().to_vec();
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn records_are_cut_across_receives_and_oversize_is_refused() {
        let mut buffer = Vec::new();
        let one = record(b"abc");
        let two = record(b"defgh");
        buffer.extend_from_slice(&one);
        buffer.extend_from_slice(&two[..3]);
        assert_eq!(take_records(&mut buffer, 64).unwrap(), vec![one]);
        assert_eq!(buffer, two[..3].to_vec());
        buffer.extend_from_slice(&two[3..]);
        assert_eq!(take_records(&mut buffer, 64).unwrap(), vec![two]);
        assert!(buffer.is_empty());
        let mut huge = (1000u32).to_be_bytes().to_vec();
        assert!(take_records(&mut huge, 64).is_err());
    }

    #[test]
    fn streams_are_classified_by_their_first_byte() {
        let mut file = Rx::default();
        let events = route(&mut file, &[FILE_CHANNEL_TAG, 1, 2]).unwrap();
        assert!(matches!(file, Rx::File));
        assert!(matches!(&events[..], [ClientEvent::FileBytes(b)] if b == &vec![1, 2]));

        let frame = TerminalStreamFrame::new(
            "w1",
            beamlink_protocol::TerminalFrameKind::Snapshot,
            7,
            80,
            24,
            b"hi".to_vec(),
        )
        .unwrap();
        let mut bytes = vec![TERMINAL_CHANNEL_TAG];
        bytes.extend_from_slice(&frame.encode());
        let mut terminal = Rx::default();
        // 두 번에 나눠 와도 레코드 하나.
        assert!(route(&mut terminal, &bytes[..5]).unwrap().is_empty());
        let events = route(&mut terminal, &bytes[5..]).unwrap();
        assert!(matches!(&events[..], [ClientEvent::Terminal(f)] if f == &frame));

        let mut control = Rx::default();
        assert!(route(&mut control, &record(b"not json")).is_err());
    }
}
