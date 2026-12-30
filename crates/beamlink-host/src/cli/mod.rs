//! Host CLI 프로세스 — Swift `Sources/BeamLinkHost/main.swift` 의 `HostCLI`·
//! `RealQuicListenerWaitMode` 구조를 옮긴 것.
//!
//! - 인자는 [`options`], stdin 명령은 [`stdin`], stdout 이벤트는 [`events`].
//! - `--listen`: 리스너 + 세션 코어 + Bonjour 광고 + 5ms 폴 루프. SIGINT·stdin EOF·
//!   `--duration` 경과로 끝나며 `beamlink_real_msquic_listener_stopped` 뒤 종료 코드 0.
//! - 그 밖: `beamlink_host_started` 한 줄 뒤 종료 코드 0. 인자·실행 오류는
//!   `beamlink_host_error` 뒤 종료 코드 2.
//!
//! 바깥 의존(stdout·stderr·인증서 폴더·신뢰 파일·msquic 경로·mDNS 등록기·시스템 조회·
//! stdin·SIGINT)은 [`CliEnvironment`] 로 주입한다. [`CliEnvironment::from_process`] 가
//! 실제 프로세스 값을 만든다.

pub mod events;
pub mod options;
pub mod services;
/// `--real-quic-smoke` 는 디버그 전용 플래그라 루프백 클라이언트와 함께 디버그 빌드에만 둔다.
#[cfg(debug_assertions)]
pub mod smoke;
pub mod stdin;

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use beamlink_protocol::{ControlMessage, PROTOCOL_VERSION, VideoDatagram};
use beamlink_quic::{
    BeamLinkTransport, ConnectionId, FakeTransport, HostCertificate, MsQuicServer, ServerOptions,
    TransportConfiguration, TransportError,
};
use sha2::{Digest, Sha256};

use crate::bonjour::{BonjourAdvertiser, ServiceRegistrar};
use crate::clock::SystemClock;
use crate::config::HostSessionConfig;
use crate::diag::{LogOutput, PollErrorLog, VerboseState, json_string};
use crate::pairing_qr::{PairingEnvironment, terminal_pairing_text};
use crate::seams::{HostTransport, SharedPairingInbox, shared_event_sink};
use crate::session::{AuthorizedDevice, ConnectionEvents, HostServices, HostSession};
use crate::terminal::{AppCallBroker, WebUrls};
use crate::token::SystemRandom;
use crate::trust::TrustedDeviceStore;
use crate::virtual_display::{
    ManagerConfig, NoPhysicalDisplays, PhysicalDisplays, VirtualDisplayController,
    VirtualDisplayEvent,
};

use crate::capture_smoke::{
    CaptureSmokeParts, CaptureSmokeResult, run_capture_smoke, smoke_deadline,
    smoke_duration_seconds,
};

use self::events::{StdoutEventSink, uuid_string};
use self::options::HostOptions;
use self::services::{ServiceMode, TerminalRuntimeLocation, inert_services, mac_services};
use self::stdin::{StdinCommand, StdinEvent};

/// 인증서 폴더를 바꾸는 환경 변수(Swift `persistentCertificateDirectory` 그대로).
pub const CERT_DIR_ENV: &str = "BEAMLINK_CERT_DIR";
/// 디버그 빌드 시험 전용: `1` 이면 리스너를 127.0.0.1 의 OS 가 고른 포트로 열고 Bonjour
/// 광고를 건너뛴다. Swift 에 없는 항목이다(시험이 8484·LAN 에 열지 않게).
pub const LOOPBACK_EPHEMERAL_ENV: &str = "BEAMLINK_HOST_LOOPBACK_EPHEMERAL";
/// 인증서 파일 이름(Swift `FileCertificateStore`).
pub use crate::certificate::{CERTIFICATE_FILE, PRIVATE_KEY_FILE};
/// 폴 주기(Swift `Thread.sleep(forTimeInterval: 0.005)`).
pub const POLL_INTERVAL: Duration = Duration::from_millis(5);

/// CLI 가 바깥과 닿는 곳.
pub struct CliEnvironment {
    pub stdout: LogOutput,
    /// `--terminal-qr` 출력처(Swift 는 stderr).
    pub stderr: LogOutput,
    pub cert_dir: PathBuf,
    pub trust_store_path: PathBuf,
    /// msquic dylib. 없으면 기본 후보.
    pub msquic_library: Option<PathBuf>,
    /// [`LOOPBACK_EPHEMERAL_ENV`] 가 켜졌는지(디버그 빌드에서만 참이 될 수 있다).
    pub loopback_ephemeral: bool,
    /// 입력·클립보드·모니터·파일·터미널 seam 을 실제 macOS 구현으로 채울지.
    pub services: ServiceMode,
    pub registrar: Arc<dyn ServiceRegistrar>,
    pub pairing: Box<dyn PairingEnvironment>,
    pub stdin: Option<Box<dyn Read + Send>>,
    pub sigint: Arc<dyn Fn() -> bool + Send + Sync>,
    /// 가상 디스플레이 헬퍼를 어떻게 찾고 띄우는지·물리 모니터 크기를 어디서 읽는지.
    pub virtual_displays: VirtualDisplaySetup,
    /// `--capture-smoke`(디버그) 한 번: 길이(초)를 받아 결과를 돌려준다. 실제 실행은
    /// [`real_capture_smoke`], 시험은 가짜를 넣는다.
    pub capture_smoke: CaptureSmokeRunner,
}

/// [`CliEnvironment::capture_smoke`].
pub type CaptureSmokeRunner = Arc<dyn Fn(u64) -> CaptureSmokeResult + Send + Sync>;

/// 실제 캡처 스모크: 화면 기록 권한 preflight(다이얼로그 없음) → ScreenCaptureKit(메인
/// 디스플레이)·VideoToolbox·전용 인코드 스레드로 리스너와 같은 영상 경로를 `duration` 초 돌린다.
/// 전체가 `max(duration + 10, 10)` 초 안에 끝나지 않으면 `timed_out`.
pub fn real_capture_smoke(duration_seconds: u64) -> CaptureSmokeResult {
    let (sender, receiver) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("beamlink-capture-smoke".into())
        .spawn(move || {
            let executor = match crate::encode::EncodeThread::spawn() {
                Ok(executor) => executor,
                Err(error) => {
                    let _ = sender.send(CaptureSmokeResult::failed(error.to_string()));
                    return;
                }
            };
            let parts = CaptureSmokeParts {
                clock: Arc::new(crate::clock::SystemClock::new()),
                executor,
                capture: Box::new(crate::macos::ScreenCaptureKitCapture::new(Arc::new(|| {
                    crate::monitors::DisplaySelection::Main
                }))),
                encoders: Box::new(crate::macos::VideoToolboxEncoderFactory),
                preflight: Box::new(crate::macos::screen_capture_preflight),
                wait: Box::new(std::thread::sleep),
            };
            let _ = sender.send(run_capture_smoke(parts, duration_seconds));
        });
    if let Err(error) = spawned {
        return CaptureSmokeResult::failed(error.to_string());
    }
    receiver
        .recv_timeout(smoke_deadline(duration_seconds))
        .unwrap_or_else(|_| CaptureSmokeResult::timed_out())
}

/// [`VirtualDisplayController`] 를 만드는 재료.
#[derive(Clone)]
pub struct VirtualDisplaySetup {
    pub manager: ManagerConfig,
    pub physical: Arc<dyn PhysicalDisplays>,
}

impl VirtualDisplaySetup {
    /// 실제 헬퍼(`VirtualDisplayHelper`)와 실제 디스플레이 목록.
    pub fn for_process() -> Self {
        Self {
            manager: ManagerConfig::for_process(),
            physical: Arc::new(crate::macos::MacPhysicalDisplays),
        }
    }

    /// 헬퍼를 띄우지 않는다(요청은 `VirtualDisplayHelper executable not found` 로 실패).
    pub fn disabled() -> Self {
        Self {
            manager: ManagerConfig::disabled(),
            physical: Arc::new(NoPhysicalDisplays),
        }
    }
}

impl CliEnvironment {
    /// 실제 프로세스 값. 인증서 폴더는 `BEAMLINK_CERT_DIR`, 없으면
    /// `~/Library/Application Support/BeamLink`. 신뢰 파일은 같은 폴더의
    /// `trusted_devices.json`.
    pub fn from_process() -> Self {
        let cert_dir = std::env::var(CERT_DIR_ENV)
            .ok()
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(default_state_dir);
        crate::macos::signals::install_sigint_handler();
        let loopback_ephemeral =
            cfg!(debug_assertions) && std::env::var(LOOPBACK_EPHEMERAL_ENV).as_deref() == Ok("1");
        Self {
            stdout: LogOutput::stdout(),
            stderr: LogOutput::stderr(),
            trust_store_path: cert_dir.join(TrustedDeviceStore::FILE_NAME),
            cert_dir,
            msquic_library: None,
            loopback_ephemeral,
            /*
             * 변경 전 정책 - 바이너리는 입력·클립보드·모니터·파일·터미널 seam 을 늘 빈
             *   구현(`Inert`)으로 채웠다.
             * 변경 후 정책 - 실제 실행이면 W6·W7 의 macOS 구현(`ServiceMode::Mac`)을 잇는다.
             *   시험용 루프백 모드(`BEAMLINK_HOST_LOOPBACK_EPHEMERAL=1`, 디버그 빌드)는
             *   계속 빈 구현이다.
             * 변경 이유 - S1 마무리: Swift Host CLI 와 같은 기능을 바이너리에서 낸다.
             * 영향 범위 - 인증된 폰의 INPUT_EVENT·CLIPBOARD_*·MONITOR_*·FILE_*·HOST_WAKE·
             *   TERMINAL_* 처리. 바이너리 시험(cli_e2e)은 루프백 모드라 이 Mac 에 닿지 않는다.
             */
            services: if loopback_ephemeral {
                ServiceMode::Inert
            } else {
                ServiceMode::Mac
            },
            registrar: Arc::new(crate::macos::DnsSdRegistrar::new()),
            pairing: Box::new(crate::macos::MacPairingEnvironment::new()),
            stdin: Some(Box::new(std::io::stdin())),
            sigint: Arc::new(crate::macos::signals::sigint_received),
            /*
             * 변경 전 정책 - `--virtual-displays`·stdin `setVirtualDisplays` 는 해석만 하고
             *   처리하지 않았다(가상 디스플레이 없음).
             * 변경 후 정책 - 실제 실행이면 Swift 처럼 `VirtualDisplayHelper` 를 띄워 가상
             *   디스플레이를 만들고 없앤다. 시험용 루프백 모드는 헬퍼를 찾지 않는다(요청은
             *   `helperNotFound` 실패 줄로 끝난다).
             * 변경 이유 - 가상 디스플레이 연결.
             * 영향 범위 - 리스너 모드의 가상 디스플레이 요청과 프라이버시 세션의 모니터 목록.
             */
            virtual_displays: if loopback_ephemeral {
                VirtualDisplaySetup::disabled()
            } else {
                VirtualDisplaySetup::for_process()
            },
            capture_smoke: Arc::new(real_capture_smoke),
        }
    }
}

/// Swift `DiagnosticsLogger.writeJSON`: 중간 폴더를 만들고 결과 JSON 을 원자적으로 쓴다(끝 LF 없음).
/// 시험(`tests/s2d_host.rs`)이 파일 쓰기 계약을 직접 확인하도록 공개한다.
pub fn write_smoke_result(path: &Path, result: &CaptureSmokeResult) -> Result<(), String> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    crate::macos::foundation::write_atomically(&path.to_string_lossy(), result.to_json().as_bytes())
}

fn default_home_dir() -> PathBuf {
    std::env::home_dir().unwrap_or_default()
}

fn default_state_dir() -> PathBuf {
    default_home_dir()
        .join("Library")
        .join("Application Support")
        .join("BeamLink")
}

/// Swift `FingerprintFormatter.sha256Fingerprint`: 대문자 hex 를 `:` 로 잇는다.
pub fn sha256_fingerprint(der: &[u8]) -> String {
    format_fingerprint(&Sha256::digest(der))
}

/// Swift `FingerprintFormatter.format`: 바이트마다 대문자 두 자리 hex, `:` 로 잇는다.
pub fn format_fingerprint(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

/// Swift `FileCertificateStore.loadCertificate` — 인증서가 없으면 None.
pub fn load_certificate(dir: &Path) -> Result<Option<HostCertificate>, String> {
    crate::certificate::load(dir)
}

/*
 * 변경 전 정책 - 인증서 폴더에 `host_cert.der` 가 없으면 "certificate generation is not
 *   ported yet" 오류(`beamlink_host_error`, 종료 코드 2)로 끝났다.
 * 변경 후 정책 - Swift `CertificateManager.currentOrCreate` 처럼 없으면 자체 서명 인증서를
 *   만들어 주입된 인증서 폴더에 저장하고 이어 간다. 만들거나 저장하지 못하면 Swift 와 같은
 *   `certificateGenerationFailed("…")`·`certificateStorageFailed("…")` 문구로 종료 코드 2.
 * 변경 이유 - S1 마무리: 인증서 생성기 이식(Swift 동작 그대로).
 * 영향 범위 - `--fingerprint-out`·`--real-quic-smoke`·`--listen` 과 stdin
 *   `reloadCertificate`. 이미 있는 인증서 파일은 읽기만 한다.
 */
fn current_certificate(dir: &Path) -> Result<HostCertificate, String> {
    crate::certificate::current_or_create(
        dir,
        crate::certificate::DEFAULT_COMMON_NAME,
        crate::certificate::DEFAULT_VALIDITY_DAYS,
        &mut SystemRandom,
    )
}

/// Swift `HostCLI.run`. 종료 코드를 돌려준다.
pub fn run(arguments: &[String], mut environment: CliEnvironment) -> i32 {
    let options = match options::parse(arguments) {
        Ok(options) => options,
        Err(message) => {
            environment
                .stdout
                .log("beamlink_host_error", vec![("message", message)]);
            return 2;
        }
    };
    if options.show_help {
        environment.stdout.line(&options::help_line());
        return 0;
    }
    match execute(&options, &mut environment) {
        Ok(()) => 0,
        Err(message) => {
            environment
                .stdout
                .log("beamlink_host_error", vec![("message", message)]);
            2
        }
    }
}

fn transport_configuration(
    options: &HostOptions,
    environment: &CliEnvironment,
) -> Result<TransportConfiguration, String> {
    if environment.loopback_ephemeral {
        Ok(TransportConfiguration::loopback_ephemeral())
    } else {
        TransportConfiguration::new(options.listen_port, true).map_err(|error| error.to_string())
    }
}

fn execute(options: &HostOptions, environment: &mut CliEnvironment) -> Result<(), String> {
    let certificate = if options.fingerprint_out || options.real_quic_smoke || options.listen {
        Some(current_certificate(&environment.cert_dir)?)
    } else {
        None
    };
    let mut fields: Vec<(&str, String)> = vec![
        ("protocol_version", PROTOCOL_VERSION.to_string()),
        ("listen_port", options.listen_port.to_string()),
        ("listen", options.listen.to_string()),
        ("fake_send", options.fake_send.to_string()),
        ("capture_smoke", options.capture_smoke.to_string()),
        ("duration", options.duration_seconds.to_string()),
        (
            "expected_pin",
            options.expected_pin.clone().unwrap_or_default(),
        ),
    ];
    if let Some(certificate) = &certificate
        && options.fingerprint_out
    {
        fields.push((
            "fingerprint",
            sha256_fingerprint(&certificate.certificate_der),
        ));
    }

    if options.listen {
        let certificate = certificate.ok_or("listener certificate unavailable")?;
        return listen(options, certificate, environment);
    }

    if options.fake_send {
        let transport = FakeTransport::new(
            TransportConfiguration::new(options.listen_port, true)
                .map_err(|error| error.to_string())?,
        );
        transport
            .start_listening()
            .map_err(|error| error.to_string())?;
        let session = crate::token::random_uuid(&mut SystemRandom);
        transport
            .send_control(&ControlMessage {
                session_id: Some(session),
                supports_datagram: Some(true),
                video_stream_id: Some(beamlink_protocol::VIDEO_STREAM_ID),
                ..ControlMessage::new(beamlink_protocol::ControlMessageType::Hello)
            })
            .map_err(|error| error.to_string())?;
        let wall_us = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_micros() as u64)
            .unwrap_or(0);
        let datagram = VideoDatagram::new(
            session,
            1,
            0,
            1,
            wall_us,
            beamlink_protocol::DatagramFlags::KEYFRAME
                | beamlink_protocol::DatagramFlags::FRAME_START
                | beamlink_protocol::DatagramFlags::FRAME_END
                | beamlink_protocol::DatagramFlags::CONFIG,
            vec![0x00, 0x00, 0x00, 0x01],
        )
        .map_err(|error| error.to_string())?;
        transport
            .send_video_datagram(&datagram)
            .map_err(|error| error.to_string())?;
        fields.push(("transport", "fake".into()));
        fields.push((
            "control_sent",
            transport.sent_control_messages().len().to_string(),
        ));
        fields.push((
            "datagrams_sent",
            transport.sent_video_datagrams().len().to_string(),
        ));
        transport.stop();
    }

    /*
     * 변경 전 정책 - `--capture-smoke`(디버그)는 받기만 하고 캡처가 없어 `beamlink_host_error` 로
     *   끝났다.
     * 변경 후 정책 - Swift `main.swift:272-280` 처럼 스모크를 돌리고(`--duration 0` 이면 3초),
     *   `--output` 이 있으면 결과 JSON 을 그 경로에 원자적으로 쓰며(중간 폴더 생성),
     *   `beamlink_host_started` 에 `capture_result`·`frame_count`·`error_code` 를 붙인다.
     * 변경 이유 - 캡처 진단 경로.
     * 영향 범위 - 디버그 빌드의 `--capture-smoke` 만(release 는 플래그를 받지 않는다).
     */
    if options.capture_smoke {
        let duration = smoke_duration_seconds(options.duration_seconds.max(0) as u64);
        let result = (environment.capture_smoke)(duration);
        if let Some(path) = &options.output_path {
            write_smoke_result(Path::new(path), &result)?;
        }
        fields.push(("capture_result", result.result.clone()));
        fields.push(("frame_count", result.frame_count.to_string()));
        fields.push(("error_code", result.error_code.clone().unwrap_or_default()));
    }

    // release 빌드는 `--real-quic-smoke` 를 받지 않으므로(options::DEBUG_FLAGS_ENABLED) 이
    // 갈래와 루프백 클라이언트를 함께 뺀다.
    #[cfg(debug_assertions)]
    if options.real_quic_smoke {
        let certificate = certificate.ok_or("loopback smoke certificate unavailable")?;
        let fingerprint = sha256_fingerprint(&certificate.certificate_der);
        let server = MsQuicServer::new(
            transport_configuration(options, environment)?,
            certificate,
            ServerOptions {
                library_path: environment.msquic_library.clone(),
                verbose_transport_logging: false,
                diagnostics_sink: None,
            },
        );
        server
            .start_listening()
            .map_err(|error| error.to_string())?;
        let port = server.bound_port().unwrap_or(options.listen_port as u16);
        let library = server_library_path(environment)?;
        let timeout = if options.duration_seconds == 0 {
            Duration::from_secs(5)
        } else {
            Duration::from_secs(options.duration_seconds as u64)
        };
        let result = smoke::run(
            &server,
            &library,
            port,
            &fingerprint,
            timeout,
            &environment.stdout,
        );
        server.stop();
        let result = result.map_err(|error| error.to_string())?;
        let verdict = |pass: bool| if pass { "PASS" } else { "FAIL" }.to_string();
        fields.push(("transport", "msquic".into()));
        fields.push(("real_quic_result", verdict(result.success)));
        fields.push(("control_round_trip", verdict(result.control_round_trip)));
        fields.push(("datagram_round_trip", verdict(result.datagram_round_trip)));
    }

    environment.stdout.log("beamlink_host_started", fields);
    Ok(())
}

/// 스모크 클라이언트가 열 dylib: 서버와 같은 것.
#[cfg(debug_assertions)]
fn server_library_path(environment: &CliEnvironment) -> Result<PathBuf, String> {
    if let Some(path) = &environment.msquic_library {
        return Ok(path.clone());
    }
    beamlink_quic::loader::Library::load(None)
        .map(|library| library.path().to_path_buf())
        .map_err(|error| error.to_string())
}

/// 세션 코어에 넘기는 전송: 받은 control 을 세고 `--verbose` 면 한 줄씩 낸다
/// (Swift 폴 루프의 `logControlMessage`).
struct LoggingTransport {
    server: Arc<MsQuicServer>,
    verbose: VerboseState,
    output: LogOutput,
    received: Arc<AtomicU64>,
}

impl HostTransport for LoggingTransport {
    fn send_control(&self, message: &ControlMessage) -> Result<(), TransportError> {
        BeamLinkTransport::send_control(&*self.server, message)
    }

    fn receive_control(&self) -> Result<Option<ControlMessage>, TransportError> {
        let message = BeamLinkTransport::receive_control(&*self.server)?;
        if let Some(message) = &message {
            let count = self.received.fetch_add(1, Ordering::SeqCst) + 1;
            if self.verbose.value() {
                log_control_message(&self.output, message, count);
            }
        }
        Ok(message)
    }

    fn is_control_stream_ready(&self) -> bool {
        self.server.is_control_stream_ready()
    }

    fn disconnect_client(&self, reason: &str) {
        self.server.disconnect_client(reason);
    }

    fn close_file_stream(&self) {
        self.server.close_file_stream();
    }

    fn outstanding_datagram_count(&self) -> usize {
        self.server.outstanding_datagram_count()
    }

    fn receive_control_from(
        &self,
    ) -> Result<Option<(Option<ConnectionId>, ControlMessage)>, TransportError> {
        let received = HostTransport::receive_control_from(&*self.server)?;
        if let Some((_, message)) = &received {
            let count = self.received.fetch_add(1, Ordering::SeqCst) + 1;
            if self.verbose.value() {
                log_control_message(&self.output, message, count);
            }
        }
        Ok(received)
    }

    fn send_control_to(
        &self,
        connection: Option<ConnectionId>,
        message: &ControlMessage,
    ) -> Result<(), TransportError> {
        HostTransport::send_control_to(&*self.server, connection, message)
    }

    fn is_control_stream_ready_on(&self, connection: Option<ConnectionId>) -> bool {
        HostTransport::is_control_stream_ready_on(&*self.server, connection)
    }

    fn disconnect_connection(&self, connection: Option<ConnectionId>, reason: &str) {
        HostTransport::disconnect_connection(&*self.server, connection, reason);
    }

    fn close_connection(&self, connection: ConnectionId) {
        self.server.close_connection(connection);
    }

    fn mark_connection_authenticated(&self, connection: ConnectionId) -> bool {
        self.server.mark_connection_authenticated(connection)
    }

    fn set_primary_connection(&self, connection: Option<ConnectionId>) {
        self.server.set_primary_connection(connection);
    }
}

fn optional<T: ToString>(value: Option<T>) -> String {
    value.map(|value| value.to_string()).unwrap_or_default()
}

/// Swift `logControlMessage`(`main.swift:4126-4148`). `text_length` 는 Swift
/// `String.count`(grapheme 수) 대신 Unicode 스칼라 수다.
pub fn log_control_message(output: &LogOutput, message: &ControlMessage, count: u64) {
    output.log(
        "beamlink_real_msquic_control_received",
        vec![
            ("count", count.to_string()),
            ("type", message.message_type.as_str().into()),
            (
                "session_id",
                message
                    .session_id
                    .as_ref()
                    .map(uuid_string)
                    .unwrap_or_default(),
            ),
            (
                "client_name",
                message.client_name.clone().unwrap_or_default(),
            ),
            ("supports_datagram", optional(message.supports_datagram)),
            (
                "requested_video_stream_id",
                optional(message.requested_video_stream_id),
            ),
            ("video_stream_id", optional(message.video_stream_id)),
            ("reason", message.reason.clone().unwrap_or_default()),
            (
                "event_type",
                message
                    .event_type
                    .map(|kind| kind.as_str().to_string())
                    .unwrap_or_default(),
            ),
            ("x", optional(message.x)),
            ("y", optional(message.y)),
            ("button", optional(message.button)),
            ("click_count", optional(message.click_count)),
            (
                "text_length",
                optional(message.text.as_ref().map(|text| text.chars().count())),
            ),
        ],
    );
}

fn log_video_datagram(output: &LogOutput, datagram: &VideoDatagram, count: u64) {
    let header = &datagram.header;
    output.log(
        "beamlink_real_msquic_video_datagram_received",
        vec![
            ("count", count.to_string()),
            ("session_id", uuid_string(&header.session_id)),
            ("stream_id", header.stream_id.to_string()),
            ("frame_id", header.frame_id.to_string()),
            ("chunk_index", header.chunk_index.to_string()),
            ("chunk_count", header.chunk_count.to_string()),
            ("payload_bytes", datagram.payload.len().to_string()),
            ("flags", header.flags.bits().to_string()),
        ],
    );
}

/// stdin 명령 하나를 처리한다. 종료 요청이면 true.
#[allow(clippy::too_many_arguments)]
fn handle_stdin(
    event: StdinEvent,
    session: &mut HostSession,
    server: &MsQuicServer,
    inbox: &SharedPairingInbox,
    verbose: &VerboseState,
    environment: &CliEnvironment,
    output: &LogOutput,
    virtual_displays: &VirtualDisplayController,
    app_calls: &AppCallBroker,
    web_urls: &WebUrls,
) -> bool {
    let command = match event {
        StdinEvent::Closed => {
            output.log(
                "beamlink_stdin_closed",
                vec![("action", "shutting_down".into())],
            );
            return true;
        }
        StdinEvent::Command(command) => command,
    };
    match command {
        StdinCommand::SetVerbose { enabled } => {
            verbose.set(enabled);
            server.set_verbose_logging(enabled);
            output.raw(
                "beamlink_verbose_changed",
                &[("enabled", enabled.to_string())],
            );
        }
        StdinCommand::PairingRespond {
            request_id,
            approve,
        } => {
            if !inbox.respond(&request_id, approve) {
                output.log(
                    "beamlink_pairing_response_ignored",
                    vec![
                        ("level", "warning".into()),
                        ("request_id", request_id),
                        (
                            "message",
                            "no pending pairing request for this requestId".into(),
                        ),
                    ],
                );
            }
        }
        // 비밀의 해시도 로그에 남기지 않는다.
        StdinCommand::PairingOffer {
            secret_hash,
            lifetime_ms,
        } => inbox.set_offer(&secret_hash, Duration::from_millis(lifetime_ms)),
        StdinCommand::ReloadCertificate => match current_certificate(&environment.cert_dir) {
            Ok(certificate) => output.raw(
                "beamlink_certificate_reloaded",
                &[(
                    "fingerprint",
                    json_string(&sha256_fingerprint(&certificate.certificate_der)),
                )],
            ),
            Err(message) => output.log(
                "beamlink_certificate_reload_failed",
                vec![("level", "warning".into()), ("message", message)],
            ),
        },
        StdinCommand::DisconnectClient { reason } => {
            session.handle_host_initiated_disconnect(&reason)
        }
        StdinCommand::RevokeDevice { device_id, reason } => {
            session.revoke_device(&device_id, &reason)
        }
        StdinCommand::SetVirtualDisplays { count, size } => virtual_displays.apply_sized(
            count,
            size.map(|(w, h)| crate::virtual_display::VirtualDisplaySize::new(w, h)),
        ),
        // 기다리는 호출이 없으면(시한이 지난 늦은 답) 버린다.
        StdinCommand::AppCallReply { call_id, envelope } => {
            let _ = app_calls.reply(&call_id, envelope);
        }
        StdinCommand::SetWebUrls { urls } => web_urls.set(urls),
        StdinCommand::SetVideoConfig {
            codec,
            width,
            height,
            fps,
            bitrate_bps,
        } => match session.apply_video_config_command(&codec, width, height, fps, bitrate_bps) {
            Ok(applied) => output.raw(
                "beamlink_video_config_changed",
                &[
                    ("codec", json_string(applied.codec.as_str())),
                    ("width", applied.width.to_string()),
                    ("height", applied.height.to_string()),
                    ("fps", applied.frames_per_second.to_string()),
                    ("bitrateBps", applied.target_bitrate_bps.to_string()),
                ],
            ),
            Err(message) => output.log(
                "beamlink_video_config_change_failed",
                vec![("level", "warning".into()), ("message", message.into())],
            ),
        },
    }
    false
}

fn listen(
    options: &HostOptions,
    certificate: HostCertificate,
    environment: &mut CliEnvironment,
) -> Result<(), String> {
    let output = environment.stdout.clone();
    let fingerprint = sha256_fingerprint(&certificate.certificate_der);
    let server = Arc::new(MsQuicServer::new(
        transport_configuration(options, environment)?,
        certificate,
        ServerOptions {
            library_path: environment.msquic_library.clone(),
            verbose_transport_logging: options.verbose,
            diagnostics_sink: None,
        },
    ));
    let verbose = VerboseState::new(options.verbose);
    let clock: Arc<SystemClock> = Arc::new(SystemClock::new());
    let inbox = SharedPairingInbox::new(clock.clone());
    let received = Arc::new(AtomicU64::new(0));
    let transport: Arc<dyn HostTransport> = Arc::new(LoggingTransport {
        server: server.clone(),
        verbose: verbose.clone(),
        output: output.clone(),
        received: received.clone(),
    });
    let events = ConnectionEvents::new();
    events.install(&server);

    // 리스너를 먼저 열어야 OS 가 고른 포트를 안다(루프백 시험 모드). 실제 모드의 포트는
    // 인자 그대로다.
    server
        .start_listening()
        .map_err(|error| error.to_string())?;
    let listen_port = if environment.loopback_ephemeral {
        server.bound_port().map_or(0, i64::from)
    } else {
        options.listen_port
    };

    // 세션 코어와 W6·W7 서비스(파일 전송 큐·목록 송신 스레드 등)가 같은 stdout 출구를 쓴다.
    let event_sink = shared_event_sink(Box::new(StdoutEventSink::new(
        output.clone(),
        verbose.clone(),
        listen_port,
    )));
    // 세션이 인증 기기 id 를 써 두고 호스트 도구(`push.*`)가 읽는다.
    let authorized_device = AuthorizedDevice::new();
    // 가상 디스플레이. 모니터 seam 이 지금 id 를 읽고, 결과는 폴 루프가 세션에 넘긴다.
    let (virtual_displays, virtual_display_events) = VirtualDisplayController::start(
        environment.virtual_displays.manager.clone(),
        Arc::clone(&environment.virtual_displays.physical),
        output.clone(),
    )
    .map_err(|error| error.to_string())?;
    virtual_displays.apply(options.virtual_displays);
    // 원격 연결의 `app.call` 을 부모 앱으로(stdout 줄) 넘기고 stdin `appCallReply` 로 답을 받는다(원격 머신 3단계 C).
    let app_calls = {
        let calls_output = output.clone();
        Arc::new(AppCallBroker::new(Arc::new(move |line: String| {
            calls_output.line(&line)
        })))
    };
    // 부모 앱이 stdin `setWebUrls` 로 넘기는 웹 접속 주소 — 폰이 `host.capabilities` 로 읽는다.
    let web_urls = WebUrls::default();
    let services = match environment.services {
        ServiceMode::Inert => inert_services(),
        ServiceMode::Mac => {
            let diagnostics_output = environment.stderr.clone();
            mac_services(
                &server,
                Arc::clone(&transport),
                clock.clone(),
                event_sink.clone(),
                TerminalRuntimeLocation::for_process(&default_home_dir()),
                Arc::new(move |message: String| diagnostics_output.line(&message)),
                &environment.trust_store_path,
                authorized_device.clone(),
                virtual_displays.ids_provider(),
                Arc::clone(&app_calls) as Arc<dyn crate::terminal::AppCallHandler>,
                web_urls.clone(),
            )
        }
    };

    let device_name = environment.pairing.device_name();
    let mut session = HostSession::new(
        HostSessionConfig {
            require_pairing_approval: options.require_pairing_approval,
            expected_pin: options.expected_pin.clone(),
            trust_store_path: environment.trust_store_path.clone(),
            host_name: Some(device_name.clone()),
            wake_macs: environment.pairing.wake_mac_addresses(),
        },
        HostServices {
            transport,
            clock: clock.clone(),
            random: Box::new(SystemRandom),
            events: Box::new(event_sink),
            pairing: Arc::new(inbox.clone()),
            video: services.video,
            audio: services.audio,
            quality: services.quality,
            clipboard: services.clipboard,
            monitors: services.monitors,
            display: services.display,
            input: services.input,
            router: services.router,
            terminal: services.terminal,
            resources: services.resources,
        },
    );
    session.publish_authorized_device(authorized_device);

    // Bonjour 광고는 best-effort — 실패는 경고 한 줄, 세션은 계속.
    let advertiser = BonjourAdvertiser::new(environment.registrar.clone());
    {
        let registered_output = output.clone();
        advertiser.set_on_registered(Some(Arc::new(move |service_name: &str| {
            registered_output.log(
                "beamlink_bonjour_registered",
                vec![
                    ("service_name", service_name.to_string()),
                    ("service_type", crate::bonjour::BONJOUR_SERVICE_TYPE.into()),
                    ("listen_port", listen_port.to_string()),
                ],
            );
        })));
        let failure_output = output.clone();
        advertiser.set_on_failure(Some(Arc::new(move |message: &str| {
            failure_output.log(
                "beamlink_bonjour_unavailable",
                vec![
                    ("level", "warning".into()),
                    ("message", message.to_string()),
                ],
            );
        })));
    }

    let (stdin_sender, stdin_events) = std::sync::mpsc::channel();
    if let Some(input) = environment.stdin.take() {
        std::thread::Builder::new()
            .name("beamlink-host-stdin".into())
            .spawn(move || stdin::read_commands(input, stdin_sender))
            .map_err(|error| error.to_string())?;
    }

    if environment.loopback_ephemeral {
        output.log(
            "beamlink_bonjour_unavailable",
            vec![
                ("level", "warning".into()),
                (
                    "message",
                    "listener is loopback-only; bonjour advertising skipped".into(),
                ),
            ],
        );
    } else if let Err(error) =
        advertiser.start(&device_name, listen_port, &fingerprint, PROTOCOL_VERSION)
    {
        output.log(
            "beamlink_bonjour_unavailable",
            vec![("level", "warning".into()), ("message", error.to_string())],
        );
    }

    output.log(
        "beamlink_real_msquic_listener_started",
        vec![
            ("listen_port", listen_port.to_string()),
            (
                "duration",
                if options.duration_seconds == 0 {
                    "indefinite".to_string()
                } else {
                    options.duration_seconds.to_string()
                },
            ),
            (
                "fingerprint",
                if options.fingerprint_out {
                    fingerprint.clone()
                } else {
                    String::new()
                },
            ),
        ],
    );
    if options.terminal_qr {
        let text = terminal_pairing_text(&*environment.pairing, listen_port, &fingerprint);
        // Swift 는 끝 LF 를 포함해 그대로 썼다. 한 줄 출력처는 LF 를 붙이므로 하나 뗀다.
        environment
            .stderr
            .line(text.strip_suffix('\n').unwrap_or(&text));
    }

    let (exit_reason, datagrams_received, parent_crashed_eof) = poll_loop(
        options,
        &mut session,
        &server,
        &events,
        &inbox,
        &verbose,
        environment,
        &stdin_events,
        &output,
        &virtual_displays,
        &virtual_display_events,
        &app_calls,
        &web_urls,
    );

    advertiser.stop();
    session.stop(true);
    server.stop();
    virtual_displays.shutdown();
    output.log(
        "beamlink_real_msquic_listener_stopped",
        vec![
            ("listen_port", listen_port.to_string()),
            ("exit_reason", exit_reason.to_string()),
            (
                "control_received",
                received.load(Ordering::SeqCst).to_string(),
            ),
            ("datagrams_received", datagrams_received.to_string()),
            (
                "datagrams_sent",
                session.stats_handle().datagrams_sent().to_string(),
            ),
        ],
    );
    if parent_crashed_eof {
        maybe_relaunch_parent_app(&output);
    }
    Ok(())
}

/// 부모 앱 크래시(SIGINT 없는 stdin EOF) 시 재실행 제한: 최근 60초 내 최대 3회.
const APP_RELAUNCH_WINDOW_SECS: u64 = 60;
const APP_RELAUNCH_MAX_ATTEMPTS: usize = 3;
const APP_RELAUNCH_ENV: &str = "BEAMLINK_RELAUNCH_APP_BUNDLE";

/*
 * 부모 앱 크래시 감지 시 가상화면 정리 후 자동 재실행(자가복구)
 *
 * 변경 전 정책 - 부모 GUI 앱이 크래시(SIGABRT/SIGSEGV 등)해 stdin EOF 가 오면 Host 도 그대로 종료하고
 *   앱은 꺼진 상태로 남았다.
 * 변경 후 정책 - 정상 종료(SIGINT)가 아닌 stdin EOF 이고 `BEAMLINK_RELAUNCH_APP_BUNDLE` 에 `.app` 번들이
 *   지정돼 있으면, 리스너·가상 디스플레이를 모두 정리한 뒤 최근 60초 내 3회 한도로 `/usr/bin/open` 으로
 *   부모 앱을 자동 재실행한다.
 * 변경 이유 - 앱 프로세스 자체가 크래시되더라도 가상화면 해제와 함께 자동으로 복구되어야 함(사용자 요구 2026-12-18).
 * 영향 범위 - 번들 GUI 가 띄운 Host 의 비정상 EOF 종료 시점만. 정상 종료(SIGINT)·테스트·CLI 직접 실행은 무관.
 */
fn maybe_relaunch_parent_app(output: &LogOutput) {
    let Some(bundle) = std::env::var_os(APP_RELAUNCH_ENV) else {
        return;
    };
    let bundle_path = std::path::PathBuf::from(&bundle);
    if !bundle_path.is_dir() {
        return;
    }
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let state_file = std::env::temp_dir().join("beamlink-app-recovery-timestamps.txt");
    if !allow_app_relaunch(&state_file, now_secs) {
        output.log(
            "beamlink_parent_app_relaunch_suppressed",
            vec![("reason", "crash_loop_limit".into())],
        );
        return;
    }
    output.log(
        "beamlink_parent_app_crashed_relaunching",
        vec![("bundle", bundle_path.to_string_lossy().into_owned())],
    );
    // 종료 직후의 이전 프로세스가 완전히 내려갈 짧은 여유 뒤 앱을 다시 띄운다.
    std::thread::sleep(Duration::from_millis(300));
    let _ = std::process::Command::new("/usr/bin/open")
        .arg(&bundle_path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

fn allow_app_relaunch(state_file: &std::path::Path, now_secs: u64) -> bool {
    let existing = std::fs::read_to_string(state_file).unwrap_or_default();
    let mut recent: Vec<u64> = existing
        .lines()
        .filter_map(|line| line.trim().parse::<u64>().ok())
        .filter(|&ts| now_secs.saturating_sub(ts) < APP_RELAUNCH_WINDOW_SECS)
        .collect();
    if recent.len() >= APP_RELAUNCH_MAX_ATTEMPTS {
        return false;
    }
    recent.push(now_secs);
    let content = recent
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    let _ = std::fs::write(state_file, content);
    true
}

/// 종료 사유, 받은 datagram 수, 부모 앱 크래시(SIGINT 없는 stdin EOF) 여부를 돌려준다.
#[allow(clippy::too_many_arguments)]
fn poll_loop(
    options: &HostOptions,
    session: &mut HostSession,
    server: &MsQuicServer,
    events: &ConnectionEvents,
    inbox: &SharedPairingInbox,
    verbose: &VerboseState,
    environment: &CliEnvironment,
    stdin_events: &Receiver<StdinEvent>,
    output: &LogOutput,
    virtual_displays: &VirtualDisplayController,
    virtual_display_events: &Receiver<VirtualDisplayEvent>,
    app_calls: &AppCallBroker,
    web_urls: &WebUrls,
) -> (&'static str, u64, bool) {
    let deadline = (options.duration_seconds > 0)
        .then(|| Instant::now() + Duration::from_secs(options.duration_seconds as u64));
    let mut poll_errors = PollErrorLog::default();
    let mut stdin_eof = false;
    let mut datagram_count: u64 = 0;
    loop {
        // Swift 는 SIGINT 와 stdin EOF 를 같은 플래그로 받아 둘 다 "sigint" 로 기록했다.
        if (environment.sigint)() {
            return ("sigint", datagram_count, false);
        }
        if stdin_eof {
            // 정상 종료(SIGINT + 파이프 닫힘)의 미세한 경합을 피하기 위해 50ms 대기 후 SIGINT 재확인.
            std::thread::sleep(Duration::from_millis(50));
            let parent_crashed = !(environment.sigint)();
            return ("sigint", datagram_count, parent_crashed);
        }
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            return ("duration_elapsed", datagram_count, false);
        }
        while let Ok(event) = stdin_events.try_recv() {
            if handle_stdin(
                event,
                session,
                server,
                inbox,
                verbose,
                environment,
                output,
                virtual_displays,
                app_calls,
                web_urls,
            ) {
                stdin_eof = true;
            }
        }
        // Swift `onChanged`·`onFailed`(`main.swift:3797-3802`).
        while let Ok(event) = virtual_display_events.try_recv() {
            match event {
                VirtualDisplayEvent::Changed(ids) => session.virtual_displays_changed(&ids),
                VirtualDisplayEvent::Failed { requested, message } => {
                    session.report_privacy_unavailable(requested, &message)
                }
            }
        }

        let polled = session.poll_once(events).and_then(|_| {
            if let Some(datagram) = BeamLinkTransport::receive_video_datagram(server)? {
                datagram_count += 1;
                if verbose.value() {
                    log_video_datagram(output, &datagram, datagram_count);
                }
            }
            Ok(())
        });
        if let Err(error) = polled {
            let description = error.to_string();
            if poll_errors.should_log(&description) {
                output.log(
                    "beamlink_real_msquic_poll_error",
                    vec![("message", description)],
                );
            }
        }

        // 다른 버전 프레임을 보낸 그 연결에만 답하고 그 연결만 정리한다(다른 연결은 그대로).
        if let Some((connection, client_version)) = server.poll_protocol_version_mismatch_from() {
            output.log(
                "beamlink_protocol_version_mismatch",
                vec![
                    ("client_version", client_version.to_string()),
                    ("host_version", PROTOCOL_VERSION.to_string()),
                ],
            );
            server.reply_protocol_version_mismatch_to(connection, client_version);
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

#[cfg(test)]
mod recovery_tests {
    use super::*;

    #[test]
    fn parent_app_relaunch_caps_at_three_within_sixty_seconds() {
        let path =
            std::env::temp_dir().join(format!("beamlink-relaunch-test-{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&path);
        assert!(allow_app_relaunch(&path, 1000));
        assert!(allow_app_relaunch(&path, 1010));
        assert!(allow_app_relaunch(&path, 1020));
        // 60초 내 4회차는 크래시 루프 방지로 차단.
        assert!(!allow_app_relaunch(&path, 1030));
        // 60초 창이 지나면 다시 허용.
        assert!(allow_app_relaunch(&path, 1070));
        let _ = std::fs::remove_file(&path);
    }
}
