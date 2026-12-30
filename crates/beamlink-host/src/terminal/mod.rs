//! 터미널 브리지 — Host 가 터미널 런타임(runtime.sock 데몬
//! 또는 자식 stdio)에 붙어 폰의 TERMINAL_* 를 라우팅하고 화면 조각을 0x03 스트림으로
//! 내보낸다.
//!
//! - BLT1 프레임 코덱은 런타임과 같은 `blt-ipc` crate 하나를 쓴다(Swift
//!   `TerminalIPC.swift` 대응). Host 고유 정책(디코드
//!   실패 시 링크 끊기·0x04 버리기)은 [`runtime`] 에 있다.
//! - [`runtime`]: 감독자 — 요청 id 상관·타임아웃·이벤트 단일 소비자.
//! - [`connect`]: 링크 열기(데몬 소켓·자식 프로세스·바이너리 탐색).
//! - [`bridge`]: 라우팅·소유권·fan-out(Swift `TerminalBridge.swift`).
//! - [`channel`]: Host 배선(직렬 큐·lazy 기동·재접속·QUIC 어댑터·다운로드 루트).
//! - [`paths`]: 터미널 범위 다운로드 경로 해석.
//! - [`tools`]: Host 가 직접 답하는 호스트 도구 17개(파일·git·통합 목록·푸시 등록).
//! - [`runtime_host`]: 앱 메인 실행 파일의 `--terminal-host` 모드(번들 런타임을 띄우고 기다림).
//! - [`app_call`]: `app.call` 을 부모 앱(stdout 줄 → stdin 답)에 넘기는 중개(원격 머신 3단계 C).
//! - [`workspace`]: 원격 워크스페이스 모드의 연결 전용 gui.sock 클라이언트(원격 머신 3단계 B).

pub mod app_call;
pub mod bridge;
pub mod channel;
pub mod connect;
pub mod json;
pub mod paths;
pub mod runtime;
pub mod runtime_host;
pub mod tools;
pub mod workspace;

pub use app_call::{
    APP_CALL_EVENT, APP_CALL_TIMEOUT, AppCallBroker, DEVICE_KIND_EVENT, device_kind_line,
};
pub use bridge::{
    AppCallError, AppCallHandler, BridgeConfig, CONGESTION_DRAIN_POLL, CONTROLLER_LOST_CODES,
    CONTROLLER_WRITE_COMMANDS, FRAME_BYTES_IN_FLIGHT_HIGH_WATER, FRAME_BYTES_IN_FLIGHT_LOW_WATER,
    FRAME_STREAM_REPAIR_INTERVAL, HOST_CAPABILITIES, HOST_COMMANDS, HOST_GLOBAL_TOOL_COMMANDS,
    HOST_TOOL_COMMANDS, HostToolError, MAX_APP_CALLS_PER_LINK, MAX_PENDING_LIFECYCLE_EVENTS,
    OwnerUpdate, RAW_BURST_MAX, RAW_BURST_MIN, RAW_BYTES_IN_FLIGHT_LIMIT, RAW_CONGESTION_BYTES,
    RAW_RESYNC_FEATURE, RAW_RESYNC_RESUME_BYTES, REMOTE_CLIENT_COMMANDS, Signal, TerminalBridge,
    TerminalHostTools, TerminalSessionTransport, WORKSPACE_ONLY_COMMANDS, WebUrls,
    control_attach_preempts, controller_write_is_stale, error_envelope, event_body,
    is_remote_client_command, is_workspace_client_command, owner_update, runtime_error_code,
    success_envelope, terminal_id_in, terminal_losing_controller, terminal_response,
};
pub use channel::{
    ConnectorFactory, QuicTerminalTransport, TERMINAL_STREAM_READY_TIMEOUT, TerminalChannel,
    TerminalChannelConfig, TerminalStreamTransport, standard_connectors,
};
pub use connect::{
    ChildProcessConnector, DAEMON_SOCKET_TIMEOUT, DaemonLauncher, DaemonSocketConnector,
    GUI_SOCKET_NAME, LEGACY_AGENT_LABEL, LaunchdLegacyAgent, LaunchedDaemon, LegacyLaunchAgent,
    MAX_SOCKET_PATH_BYTES, ProcessDaemonLauncher, RUNTIME_BINARY_ENV, RUNTIME_RESOURCE_PATH,
    RUNTIME_SOCKET_NAME, RuntimeBinarySearch, RuntimeStop, child_arguments, daemon_arguments,
    default_state_directory, ensure_daemon_serving_gui, legacy_agent_for, legacy_agent_plist,
    manages_legacy_agent, request_runtime_shutdown, runtime_socket_path, stop_runtime,
};
pub use paths::resolve_existing_download_path;
pub use runtime::{
    LinkCloser, LinkKind, RUNTIME_REQUEST_TIMEOUT, RuntimeConnection, RuntimeConnector,
    RuntimeDiagnostics, RuntimeError, RuntimeEvent, RuntimeProcess, RuntimeSupervisor,
};
