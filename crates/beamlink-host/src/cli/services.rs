//! Host 바이너리가 세션 코어 seam 에 넣는 구현.
//!
//! - 영상(캡처·인코더): [`ServiceMode::Mac`] 이면 ScreenCaptureKit·VideoToolbox 실제 구현
//!   ([`mac_video_pipeline`]), [`ServiceMode::Inert`] 면 [`UnavailableVideo`](캡처 시작을
//!   실패로 답한다 — 세션이 폰에 fatal ERROR 를 보낸다).
//! - 오디오: [`ServiceMode::Mac`] 이면 ScreenCaptureKit·AudioToolbox·CoreAudio 실제 구현
//!   ([`mac_audio_pipeline`]), [`ServiceMode::Inert`] 면 [`Inert`].
//! - 품질·디스플레이 전원·자원 측정: [`ServiceMode::Mac`] 이면 [`AdaptiveQualityControl`](선택한
//!   디스플레이 비율 맞춤 포함)·IOKit assertion·`task_info` 실제 구현, [`ServiceMode::Inert`]
//!   면 [`Inert`].
//! - 입력 주입·클립보드·모니터(디스플레이 열거)·파일·HOST_WAKE·터미널: [`ServiceMode::Mac`]
//!   이면 W6·W7 의 실제 macOS 구현([`mac_services`]), [`ServiceMode::Inert`] 면 빈 구현
//!   ([`inert_services`]). 어느 쪽인지는 [`super::CliEnvironment`] 가 정한다 —
//!   `from_process` 는 실제 실행이면 `Mac`, 시험용 루프백 모드(`BEAMLINK_HOST_LOOPBACK_EPHEMERAL=1`)
//!   면 `Inert`, 시험이 직접 만드는 환경은 `Inert` 다. 시험은 이 Mac 의 입력·클립보드·
//!   디스플레이·파일·런타임 소켓에 닿지 않는다.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use beamlink_protocol::{ControlMessage, Uuid};
use beamlink_quic::MsQuicServer;

use crate::audio::AudioStreamingPipeline;
use crate::clipboard::ClipboardBridge;
use crate::clock::Clock;
use crate::config::VideoEncoderConfig;
use crate::encode::EncodeThread;
use crate::files::service::ThreadPerJob;
use crate::files::{FileRules, FileService, SerialFileQueue};
use crate::input::{InputInjector, SelectedDisplayFrame};
use crate::macos::{
    MacAudioBackend, MacDisplays, MacInputBackend, MacPasteboard, MacPowerBackend, MacVolumes,
    MachTaskUsage, ScreenCaptureKitCapture, VideoToolboxEncoderFactory, active_processor_count,
    bundle_executable,
};
use crate::monitors::{Monitors, VirtualDisplayIds};
use crate::power::DisplayPowerControl;
use crate::quality::AdaptiveQualityControl;
use crate::resources::ProcessResourceMonitor;
use crate::router::{CaffeinateWaker, HostRouter};
use crate::seams::{
    AudioDatagramSink, AudioPipeline, CaptureStartError, ClipboardSync, ControlRouter,
    DisplayPower, FileTransport, HostTransport, InputSink, MonitorDirectory, QualityChangeOutcome,
    QualityControl, QualityDecision, ResourceSampler, SharedEventSink, TerminalHooks,
    VideoPipeline, VideoStreamSink,
};
use crate::session::AuthorizedDevice;
use crate::stats::{FlowStats, HostResources};
use crate::terminal::tools::{
    HostTools, HostToolsConfig, ProcessGitRunner, PushTargetStore, WhichLocator,
};
use crate::terminal::{
    AppCallHandler, CONGESTION_DRAIN_POLL, DAEMON_SOCKET_TIMEOUT, DaemonLauncher, GUI_SOCKET_NAME,
    LaunchedDaemon, LegacyLaunchAgent, ProcessDaemonLauncher, RUNTIME_BINARY_ENV,
    RUNTIME_REQUEST_TIMEOUT, RUNTIME_RESOURCE_PATH, RuntimeBinarySearch, RuntimeDiagnostics,
    RuntimeError, TerminalChannel, TerminalChannelConfig, TerminalHostTools,
    TerminalStreamTransport, WebUrls, default_state_directory, ensure_daemon_serving_gui,
    legacy_agent_for, runtime_socket_path, standard_connectors,
};
use crate::token::SystemRandom;
use crate::video::FlowVideoPipeline;

/// 세션 코어의 입력·클립보드·모니터·라우터·터미널 seam 을 무엇으로 채울지.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceMode {
    /// 빈 구현. 시험·루프백 모드.
    Inert,
    /// W6·W7 의 실제 macOS 구현(이 Mac 의 입력·클립보드·디스플레이·파일·터미널 런타임).
    Mac,
}

/// 세션 코어에 넣을 seam 묶음.
pub struct HostServiceSet {
    pub video: Box<dyn VideoPipeline>,
    pub audio: Box<dyn AudioPipeline>,
    pub quality: Box<dyn QualityControl>,
    pub display: Box<dyn DisplayPower>,
    pub resources: Box<dyn ResourceSampler>,
    pub clipboard: Box<dyn ClipboardSync>,
    pub monitors: Box<dyn MonitorDirectory>,
    pub input: Box<dyn InputSink>,
    pub router: Box<dyn ControlRouter>,
    pub terminal: Box<dyn TerminalHooks>,
}

/// 전부 빈 구현.
pub fn inert_services() -> HostServiceSet {
    HostServiceSet {
        video: Box::new(UnavailableVideo),
        audio: Box::new(Inert),
        quality: Box::new(Inert),
        display: Box::new(Inert),
        resources: Box::new(Inert),
        clipboard: Box::new(Inert),
        monitors: Box::new(Inert),
        input: Box::new(Inert),
        router: Box::new(Inert),
        terminal: Box::new(Inert),
    }
}

/// 터미널 런타임 위치(Swift `TerminalSessionState.defaultStateDirectory`·
/// `resolveRuntimeBinary`). 실제 실행에서만 만든다.
pub struct TerminalRuntimeLocation {
    pub state_directory: PathBuf,
    pub binary: RuntimeBinarySearch,
    /// 옛 launchd 에이전트 처리기 — 실사용 상태 폴더일 때만 있다(Swift `managesLegacyAgent`).
    pub legacy_agent: Option<Arc<dyn LegacyLaunchAgent>>,
}

impl TerminalRuntimeLocation {
    /// 실제 프로세스 값: 상태 폴더 `<home>/Library/Application Support/BeamLink/terminal`,
    /// 바이너리는 `BEAMLINK_TERMINAL_RUNTIME_BIN` → 실행 파일 기준 `Contents/Resources/bin`
    /// → 실행 파일 폴더(Swift `Bundle.main.resourceURL` 이 Helpers CLI 에서 풀리는 곳) →
    /// 저장소 빌드 산출물.
    pub fn for_process(home: &Path) -> Self {
        let state_directory = default_state_directory(home);
        let binary = process_binary_search();
        Self {
            legacy_agent: legacy_agent_for(&state_directory, home, binary.resolve().ok()),
            state_directory,
            binary,
        }
    }
}

/// 지금 프로세스 기준 런타임 바이너리 찾기([`TerminalRuntimeLocation::for_process`] 와 같은 순서).
fn process_binary_search() -> RuntimeBinarySearch {
    let executable = std::env::current_exe().ok();
    RuntimeBinarySearch {
        configured: None,
        env_override: std::env::var_os(RUNTIME_BINARY_ENV)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from),
        main_resources: executable
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf),
        main_executable: executable,
        repo_root: Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")),
    }
}

/// Mac 워크스페이스용: `state_directory` 의 런타임 데몬이 gui.sock 을 열고 있지 않으면 Host 와 같은
/// 방법(번들이면 `--terminal-host`)으로 띄운다. 막는 호출이다(최대 [`DAEMON_SOCKET_TIMEOUT`]).
pub fn ensure_terminal_runtime_for_gui(state_directory: &Path) -> Result<(), RuntimeError> {
    let launcher = ResolvingDaemonLauncher {
        binary: process_binary_search(),
    };
    ensure_daemon_serving_gui(state_directory, &launcher, DAEMON_SOCKET_TIMEOUT)
}

/// Swift `TerminalRuntimeHost.hostExecutable(containing:)`: 실행 파일이 든 `.app` 의 메인
/// 실행 파일. 그 번들에 런타임(`Contents/Resources/bin/...`)도 있을 때만.
pub fn bundle_host_executable(executable: &Path) -> Option<PathBuf> {
    let resolved = std::fs::canonicalize(executable).unwrap_or_else(|_| executable.to_path_buf());
    let mut directory = resolved.parent()?;
    loop {
        if directory
            .extension()
            .is_some_and(|extension| extension == "app")
        {
            let main = bundle_executable(directory)?;
            let runtime = main
                .parent()?
                .parent()?
                .join("Resources")
                .join(RUNTIME_RESOURCE_PATH);
            return (is_executable(&main) && is_executable(&runtime)).then_some(main);
        }
        directory = directory.parent()?;
    }
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

/// 데몬을 띄울 때 프로그램을 고른다(Swift `TerminalAgent.launchDaemon`): 번들 안이면 앱
/// 메인 실행 파일의 `--terminal-host` 모드, 아니면 찾은 런타임 바이너리.
struct ResolvingDaemonLauncher {
    binary: RuntimeBinarySearch,
}

impl DaemonLauncher for ResolvingDaemonLauncher {
    fn launch(
        &self,
        state_directory: &Path,
        socket_path: &Path,
    ) -> Result<Box<dyn LaunchedDaemon>, RuntimeError> {
        let host = std::env::current_exe()
            .ok()
            .and_then(|current| bundle_host_executable(&current));
        daemon_launcher_for(host, &self.binary)?.launch(state_directory, socket_path)
    }
}

/// Swift `TerminalAgent.launchDaemon` 의 두 갈래: 번들 host 가 있으면 그 실행 파일의
/// `--terminal-host` 모드를 책임 분리(disclaim)로, 없으면 런타임 바이너리를 분리 없이 띄운다.
pub fn daemon_launcher_for(
    bundle_host: Option<PathBuf>,
    binary: &RuntimeBinarySearch,
) -> Result<ProcessDaemonLauncher, RuntimeError> {
    Ok(match bundle_host {
        Some(program) => ProcessDaemonLauncher {
            program,
            leading_arguments: vec!["--terminal-host".into()],
            disclaim_responsibility: true,
        },
        None => ProcessDaemonLauncher {
            program: binary.resolve()?,
            leading_arguments: Vec::new(),
            disclaim_responsibility: false,
        },
    })
}

/*
 * 변경 전 정책 - 실제 실행의 터미널 채널은 호스트 도구 없이(`tools: None`) 만들어, 폰의
 *   `terminal.file.*`·`terminal.git.*`·`terminal.integrations.list`·`push.*` 17개 명령에
 *   TOOL_UNAVAILABLE 로 답했다.
 * 변경 후 정책 - Swift `TerminalSessionState` 처럼 호스트 도구를 붙인다: git 은 `/usr/bin/git`(5초),
 *   휴지통은 실제 볼륨, 통합 목록은 현재 사용자 홈, 푸시 등록은 신뢰 파일과 같은 폴더의
 *   `push_targets.json`, 기기 id 는 세션이 발행하는 [`AuthorizedDevice`].
 * 변경 이유 - S1: Swift Host 와 같은 터미널 기능.
 * 영향 범위 - `ServiceMode::Mac` 의 TERMINAL_REQUEST 17개 명령. 시험·루프백(`Inert`)은 그대로.
 */
/// 실제 실행의 호스트 도구 조립. 만들기만 하고 아무것도 실행하지 않는다.
pub fn mac_host_tools(
    home: &str,
    trust_store_path: &Path,
    authorized_device: AuthorizedDevice,
) -> HostTools {
    let push_targets_path = trust_store_path
        .parent()
        .unwrap_or(Path::new("/"))
        .join(PushTargetStore::FILE_NAME);
    HostTools::new(HostToolsConfig {
        current_device_id: Arc::new(move || authorized_device.current()),
        push_targets_path,
        trust_store_path: trust_store_path.to_path_buf(),
        git: Arc::new(ProcessGitRunner::system()),
        volumes: Arc::new(MacVolumes),
        process_home: home.to_string(),
        binaries: Arc::new(WhichLocator),
        wall_clock: Arc::new(SystemTime::now),
    })
}

/// W6·W7 의 실제 macOS 구현을 잇는다(Swift `CLIStreamingSession` 이 쓰던 구성):
/// - 입력: CGEvent 주입(`MacInputBackend`). 시작 시 AX 권한 프롬프트는 띄우지 않는다
///   (Swift Host CLI 도 띄우지 않고 GUI 가 띄운다).
/// - 클립보드: 일반 pasteboard push 동기·GET/SET.
/// - 모니터: 실제 디스플레이 열거. 가상 디스플레이 id 는 [`crate::virtual_display::VirtualDisplayController`]
///   가 준다(프라이버시 세션이면 가상 디스플레이만 보인다).
/// - 파일: 현재 사용자 홈 규칙·실제 볼륨(여유 공간·휴지통), 터미널 범위 다운로드 루트.
/// - HOST_WAKE: `/usr/bin/caffeinate -u -t 5`.
/// - 터미널: 첫 TERMINAL_* 에서 런타임을 lazy 기동(데몬 소켓 → 자식 폴백). 호스트 도구 17개는
///   [`mac_host_tools`].
#[allow(clippy::too_many_arguments)]
pub fn mac_services(
    server: &Arc<MsQuicServer>,
    transport: Arc<dyn HostTransport>,
    clock: Arc<dyn Clock>,
    events: SharedEventSink,
    runtime: TerminalRuntimeLocation,
    diagnostics: RuntimeDiagnostics,
    trust_store_path: &Path,
    authorized_device: AuthorizedDevice,
    virtual_display_ids: VirtualDisplayIds,
    app_calls: Arc<dyn AppCallHandler>,
    web_urls: WebUrls,
) -> HostServiceSet {
    let rules = FileRules::for_current_user();
    let gui_socket = runtime.state_directory.join(GUI_SOCKET_NAME);
    let tools: Arc<dyn TerminalHostTools> = Arc::new(mac_host_tools(
        rules.home(),
        trust_store_path,
        authorized_device,
    ));
    let socket_path = runtime_socket_path(&runtime.state_directory);
    let launcher: Arc<dyn DaemonLauncher> = Arc::new(ResolvingDaemonLauncher {
        binary: runtime.binary.clone(),
    });
    let terminal_server: Arc<dyn TerminalStreamTransport> = server.clone();
    let channel = TerminalChannel::new(
        terminal_server,
        TerminalChannelConfig {
            connectors: standard_connectors(
                runtime.state_directory,
                socket_path,
                runtime.binary,
                launcher,
                runtime.legacy_agent,
            ),
            request_timeout: RUNTIME_REQUEST_TIMEOUT,
            home_directory: rules.home().to_string(),
            clock: Arc::clone(&clock),
            tools: Some(tools),
            events: Some(events.clone()),
            diagnostics,
            drain_poll_interval: CONGESTION_DRAIN_POLL,
            gui_socket: Some(gui_socket),
            app_calls: Some(app_calls),
            web_urls,
        },
    );

    let selected_frame = SelectedDisplayFrame::new();
    let clipboard = ClipboardBridge::new(
        Box::new(MacPasteboard::general()),
        Arc::clone(&transport),
        events.clone(),
        Arc::clone(&clock),
        Box::new(SystemRandom),
    );
    let monitors = Monitors::new(
        Arc::new(MacDisplays),
        virtual_display_ids,
        Arc::clone(&transport),
        events.clone(),
        selected_frame.clone(),
    );
    let video = mac_video_pipeline(server, Arc::clone(&clock), &events, monitors.clone());
    let audio = mac_audio_pipeline(server, &events);
    let file_transport: Arc<dyn FileTransport> = server.clone();
    let files = FileService::new(
        rules,
        Arc::new(MacVolumes),
        file_transport,
        events.clone(),
        Box::new(SystemRandom),
        SerialFileQueue::new("beamlink.host.file-transfer"),
        Arc::new(ThreadPerJob),
        channel.root_resolver(),
    );
    let quality = Box::new(AdaptiveQualityControl::with_monitors(
        Arc::clone(&clock),
        monitors.clone(),
    ));
    let display = Box::new(DisplayPowerControl::new(MacPowerBackend, events.clone()));
    let resources = mac_resource_sampler(clock);
    HostServiceSet {
        video,
        audio,
        quality,
        display,
        resources,
        clipboard: Box::new(clipboard.clone()),
        monitors: Box::new(monitors.clone()),
        input: Box::new(InputInjector::new(
            MacInputBackend::new(),
            Box::new(events.clone()),
            selected_frame,
        )),
        router: Box::new(HostRouter::new(
            clipboard,
            monitors,
            files,
            Box::new(CaffeinateWaker),
            events,
        )),
        terminal: channel.hooks(),
    }
}

/*
 * 변경 전 정책 - Host 바이너리의 영상 파이프라인은 빈 구현(`UnavailableVideo`)이라 START_VIDEO 에
 *   "Screen capture is not available in this host build." fatal ERROR 로 답했다.
 * 변경 후 정책 - 실제 실행(`ServiceMode::Mac`)은 Swift `CLIStreamingSession` 처럼 화면을
 *   캡처(ScreenCaptureKit, 지금 모니터 선택)·인코딩(VideoToolbox, 전용 인코드 스레드)해
 *   [`FlowVideoPipeline`] 으로 영상 스트림에 보낸다. 인코드 스레드를 못 만들면 빈 구현으로 남는다.
 * 변경 이유 - 화면 캡처·인코딩 연결.
 * 영향 범위 - `ServiceMode::Mac` 의 START_VIDEO·STOP_VIDEO·품질 단계·FRAME_ACK. 시험·루프백
 *   (`Inert`)은 그대로 빈 구현이다.
 */
/// 실제 실행의 영상 파이프라인. 만들기만 한다 — 캡처는 START_VIDEO 때 시작한다.
pub fn mac_video_pipeline(
    server: &Arc<MsQuicServer>,
    clock: Arc<dyn Clock>,
    events: &SharedEventSink,
    monitors: Monitors,
) -> Box<dyn VideoPipeline> {
    let Ok(executor) = EncodeThread::spawn() else {
        return Box::new(UnavailableVideo);
    };
    let stream: Arc<dyn VideoStreamSink> = server.clone();
    Box::new(FlowVideoPipeline::new(
        clock,
        stream,
        executor,
        Box::new(ScreenCaptureKitCapture::new(Arc::new(move || {
            monitors.selection()
        }))),
        Box::new(VideoToolboxEncoderFactory),
        Box::new(events.clone()),
    ))
}

/*
 * 변경 전 정책 - Host 바이너리의 오디오는 빈 구현(`Inert`)이라 폰이 audio_enabled 를 켜도
 *   AUDIO_CONFIG 만 가고 오디오 datagram 은 없었다.
 * 변경 후 정책 - 실제 실행(`ServiceMode::Mac`)은 Swift 처럼 ScreenCaptureKit 오디오 탭 →
 *   AAC(AudioToolbox) → 오디오 datagram(streamID 2, 20B 헤더)으로 보내고, 시작 성공 뒤 호스트
 *   기본 출력을 mute·정지 때 복원한다. 작업 스레드를 못 만들면 빈 구현으로 남는다.
 * 변경 이유 - 오디오 연결.
 * 영향 범위 - `ServiceMode::Mac` 의 오디오 선호·START/STOP_VIDEO·세션 종료. 시험·루프백
 *   (`Inert`)은 그대로 빈 구현이다.
 */
/// 실제 실행의 오디오 파이프라인. 캡처는 오디오 선호가 켜진 채 영상이 시작될 때 시작한다.
pub fn mac_audio_pipeline(
    server: &Arc<MsQuicServer>,
    events: &SharedEventSink,
) -> Box<dyn AudioPipeline> {
    let sink: Arc<dyn AudioDatagramSink> = server.clone();
    match AudioStreamingPipeline::new(Arc::new(MacAudioBackend), sink, events.clone()) {
        Ok(pipeline) => Box::new(pipeline),
        Err(_) => Box::new(Inert),
    }
}

/*
 * 변경 전 정책 - Host 바이너리의 품질·디스플레이 전원·자원 측정은 빈 구현(`Inert`)이었다:
 *   TELEMETRY 로 품질 단계가 바뀌지 않았고, VIDEO_CONFIG 가 선택한 디스플레이 비율에 맞춰지지
 *   않았으며, 화면 연결 중에도 디스플레이가 잠들 수 있었고, 폰이 끝낸 세션에서 잠금·화면 끄기가
 *   없었으며, `beamlink_stats` 의 Host CPU·메모리는 0 이었다.
 * 변경 후 정책 - 실제 실행(`ServiceMode::Mac`)은 Swift `CLIStreamingSession` 처럼 망 품질
 *   모니터·단계(+ 디스플레이 비율 맞춤), IOPMAssertion(`PreventUserIdleDisplaySleep`)·사용자 활동
 *   선언·`SACLockScreenImmediate`·`pmset displaysleepnow`, `task_info` 자원 측정을 쓴다.
 * 변경 이유 - 전원·자원 측정 등을 Host 에 연결.
 * 영향 범위 - `ServiceMode::Mac` 의 TELEMETRY·VIDEO_CONFIG 값·START_VIDEO 뒤 화면 유지·DISCONNECT
 *   잠금/슬립·통계 값. 시험·루프백(`Inert`)은 그대로 빈 구현이다.
 */
/// 실제 실행의 자원 측정(이 프로세스 `task_info`, CPU 상한 = 100 × 활성 프로세서 수).
pub fn mac_resource_sampler(clock: Arc<dyn Clock>) -> Box<dyn ResourceSampler> {
    Box::new(ProcessResourceMonitor::new(
        Box::new(MachTaskUsage),
        clock,
        active_processor_count(),
    ))
}

/// 캡처를 시작하지 못할 때 폰에 보내는 문구.
pub const CAPTURE_UNAVAILABLE_MESSAGE: &str = "Screen capture is not available in this host build.";

/// 캡처 없는 영상 파이프라인.
#[derive(Debug, Default)]
pub struct UnavailableVideo;

impl VideoPipeline for UnavailableVideo {
    fn start_capture(
        &mut self,
        _session_id: Uuid,
        _config: &VideoEncoderConfig,
    ) -> Result<(), CaptureStartError> {
        Err(CaptureStartError {
            message: CAPTURE_UNAVAILABLE_MESSAGE.into(),
            code: None,
        })
    }

    fn stop_capture(&mut self) {}

    fn stop_capture_and_wait(&mut self) {}

    fn restart_capture(
        &mut self,
        session_id: Uuid,
        _generation: u64,
        config: &VideoEncoderConfig,
    ) -> Result<(), CaptureStartError> {
        self.start_capture(session_id, config)
    }

    fn force_next_keyframe(&mut self) {}

    fn reset_flow_for_new_connection(&mut self) {}

    fn frame_acked(&mut self, _frame_id: u64) {}

    fn apply_quality_change(
        &mut self,
        _session_id: Uuid,
        _previous: &VideoEncoderConfig,
        _applied: &VideoEncoderConfig,
        _frame_ack: bool,
    ) -> QualityChangeOutcome {
        QualityChangeOutcome::RestartCapture
    }

    fn flow_stats(&self) -> FlowStats {
        FlowStats::default()
    }

    fn dropped_frame_count(&self) -> u64 {
        0
    }
}

/// 아무것도 하지 않는 seam 묶음.
#[derive(Debug, Default)]
pub struct Inert;

impl AudioPipeline for Inert {
    fn start(&mut self, _session_id: Uuid) {}
    fn stop(&mut self) {}
}

impl QualityControl for Inert {
    fn reset(&mut self) {}

    fn record(
        &mut self,
        _rtt_ms: Option<u32>,
        _packet_loss_percent: Option<f64>,
    ) -> Option<QualityDecision> {
        None
    }

    fn set_level(&mut self, _decision: &QualityDecision) {}

    fn effective_config(&self, base: &VideoEncoderConfig) -> VideoEncoderConfig {
        *base
    }

    fn smoothed_rtt_ms(&self) -> Option<f64> {
        None
    }

    fn smoothed_loss_percent(&self) -> Option<f64> {
        None
    }
}

impl ClipboardSync for Inert {
    fn start(&mut self) {}
    fn stop(&mut self) {}
}

impl MonitorDirectory for Inert {
    fn send_monitor_list(&mut self) {}
    fn reset_display_selection(&mut self) {}
}

impl DisplayPower for Inert {
    fn declare_user_activity(&mut self) {}
    fn begin_assertion(&mut self) {}
    fn end_assertion(&mut self) {}

    fn lock_screen(&mut self) -> bool {
        false
    }

    fn sleep_displays(&mut self, _already_locked: bool) {}
}

impl InputSink for Inert {
    fn inject(&mut self, _event: &ControlMessage) {}
    fn reset_state(&mut self) {}

    fn is_text_input_focused(&mut self) -> bool {
        false
    }
}

impl ControlRouter for Inert {
    fn route(&mut self, _message: ControlMessage) {}
    fn cancel_downloads(&mut self) {}
    fn discard_uploads(&mut self) {}
}

impl TerminalHooks for Inert {
    fn connection_took_over(&mut self) {}
    fn handle(&mut self, _message: ControlMessage) {}
    fn session_ended(&mut self) {}
}

impl ResourceSampler for Inert {
    fn reset(&mut self) {}

    fn sample(&mut self) -> HostResources {
        HostResources::default()
    }
}
