//! 가상 디스플레이 매니저·컨트롤러 — Swift
//! `Sources/BeamLinkVirtualDisplay/VirtualDisplayManager.swift` 와 `Sources/BeamLinkHost/main.swift`
//! 의 `CLIVirtualDisplayController`(`:337-467`).
//!
//! - [`VirtualDisplayManager`]: 헬퍼(`VirtualDisplayHelper`) 하나를 띄워 state file 을 100ms 마다
//!   읽고(`10 + 5×count` 초 기한), 부분 생성이면 정리 → 500ms → 1회 재시도. 프로세스 실행은
//!   [`HelperLauncher`] seam 뒤에 있다 — 시험은 가짜 헬퍼(셸 스크립트)만 띄운다.
//! - [`VirtualDisplayController`]: stdin `setVirtualDisplays`·`--virtual-displays` 요청을 작업
//!   스레드 하나가 받은 순서대로 처리(Swift Task 체인)하고, 현재 개수 대비 목표 개수로 정리·생성을
//!   재조정한다. 크기는 물리 모니터를 왼쪽부터 맞추고 모자라면 1920×1080. 결과는 stdout
//!   (`beamlink_virtual_displays_changed`·`_removed`·`_failed`)과 폴 루프로 가는
//!   [`VirtualDisplayEvent`](세션의 캡처 재조준·프라이버시 실패 통지).
//! - 지금 가상 디스플레이 id 는 [`VirtualDisplayController::ids_provider`] 가 모니터 seam
//!   ([`crate::monitors::VirtualDisplayIds`])에 준다.
//!
//! 헬퍼와의 인자·state file 형식은 `beamlink-virtual-display` crate 하나에서 온다.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use beamlink_protocol::Uuid;
use beamlink_virtual_display::{
    DEFAULT_HEIGHT, DEFAULT_WIDTH, HELPER_EXECUTABLE_NAME, VENDOR_ID, parse_state_file,
};

use crate::diag::LogOutput;
use crate::monitors::VirtualDisplayIds;

/// 매니저 타이밍(Swift 상수). 시험만 줄인다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManagerTiming {
    /// state file 확인 주기(`Task.sleep(100ms)`).
    pub poll_interval: Duration,
    /// 기한 = `timeout_base + timeout_per_display × count`(`10.0 + 5.0 * count`).
    pub timeout_base: Duration,
    pub timeout_per_display: Duration,
    /// 부분 생성 뒤 재시도까지(`Task.sleep(500ms)`).
    pub retry_delay: Duration,
}

impl ManagerTiming {
    pub const SWIFT: Self = Self {
        poll_interval: Duration::from_millis(100),
        timeout_base: Duration::from_secs(10),
        timeout_per_display: Duration::from_secs(5),
        retry_delay: Duration::from_millis(500),
    };

    pub fn timeout(&self, count: usize) -> Duration {
        self.timeout_base + self.timeout_per_display * u32::try_from(count).unwrap_or(u32::MAX)
    }
}

/// 한 디스플레이의 화소 크기(Swift `VirtualDisplaySize` — 둘 다 1 이상).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtualDisplaySize {
    pub width: i64,
    pub height: i64,
}

impl VirtualDisplaySize {
    pub fn new(width: i64, height: i64) -> Self {
        Self {
            width: width.max(1),
            height: height.max(1),
        }
    }

    /// `--sizes` 항목 `WxH`.
    pub fn argument(&self) -> String {
        format!("{}x{}", self.width, self.height)
    }
}

/// 물리 모니터가 모자랄 때 쓰는 크기.
pub const FALLBACK_SIZE: VirtualDisplaySize = VirtualDisplaySize {
    width: DEFAULT_WIDTH,
    height: DEFAULT_HEIGHT,
};

/// Swift `VirtualDisplayManagerError`(문구는 `errorDescription` 그대로) + 헬퍼 실행 실패.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VirtualDisplayError {
    HelperNotFound,
    CreationFailed {
        expected: usize,
        actual: usize,
    },
    HelperTerminated {
        status: i32,
    },
    Timeout,
    /// 헬퍼를 띄우지 못했다(Swift 는 `Process.run()` 이 던진 Foundation 오류).
    Launch(String),
}

impl fmt::Display for VirtualDisplayError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HelperNotFound => {
                formatter.write_str("VirtualDisplayHelper executable not found")
            }
            Self::CreationFailed { expected, actual } => write!(
                formatter,
                "Virtual display creation failed: expected {expected}, created {actual}"
            ),
            Self::HelperTerminated { status } => write!(
                formatter,
                "VirtualDisplayHelper terminated unexpectedly (status {status})"
            ),
            Self::Timeout => formatter.write_str("Timed out waiting for virtual display creation"),
            Self::Launch(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for VirtualDisplayError {}

/// 띄운 헬퍼 하나.
pub trait HelperProcess: Send {
    /// 끝났으면 Swift `terminationStatus`(종료 코드, 시그널로 끝났으면 시그널 번호).
    fn exit_status(&mut self) -> Option<i32>;
    /// SIGTERM(Swift `Process.terminate()`) — 기다리지 않는다.
    fn terminate(self: Box<Self>);
}

/// 헬퍼 프로세스를 띄운다.
pub trait HelperLauncher: Send + Sync {
    fn launch(&self, program: &Path, arguments: &[String]) -> io::Result<Box<dyn HelperProcess>>;
}

/// 실제 프로세스. stdin·stdout·stderr 는 버린다(매니저는 state file 만 읽는다).
pub struct ProcessHelperLauncher;

struct ChildHelper(std::process::Child);

fn termination_status(status: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status.code().or_else(|| status.signal()).unwrap_or(-1)
}

impl HelperProcess for ChildHelper {
    fn exit_status(&mut self) -> Option<i32> {
        match self.0.try_wait() {
            Ok(Some(status)) => Some(termination_status(status)),
            Ok(None) => None,
            // 상태를 못 읽으면 이미 거둔 것으로 본다.
            Err(_) => Some(-1),
        }
    }

    fn terminate(self: Box<Self>) {
        let mut child = self.0;
        crate::macos::send_sigterm(&child);
        // 기다리지 않되 끝난 자식은 거둔다(좀비 방지).
        let _ = std::thread::Builder::new()
            .name("beamlink-vd-reaper".into())
            .spawn(move || {
                let _ = child.wait();
            });
    }
}

impl HelperLauncher for ProcessHelperLauncher {
    fn launch(&self, program: &Path, arguments: &[String]) -> io::Result<Box<dyn HelperProcess>> {
        let child = std::process::Command::new(program)
            .args(arguments)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        Ok(Box::new(ChildHelper(child)))
    }
}

fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

/// Swift `resolveHelperURL`: 실행 파일 옆 → `../MacOS/` → `../Helpers/` → 작업 폴더의
/// 개발 빌드. 개발 빌드 후보는 Swift `.build/release|debug` 대신 이 workspace 의
/// `target/release|debug` 다(헬퍼가 Rust 산출물이다). 번들에서는 Host 가
/// `Contents/Helpers/BeamLinkHost`, 헬퍼가 `Contents/MacOS/VirtualDisplayHelper` 라 두 번째에 걸린다.
pub fn resolve_helper(executable: Option<&Path>, working_directory: &Path) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(directory) = executable.and_then(Path::parent) {
        candidates.push(directory.join(HELPER_EXECUTABLE_NAME));
        if let Some(contents) = directory.parent() {
            candidates.push(contents.join("MacOS").join(HELPER_EXECUTABLE_NAME));
            candidates.push(contents.join("Helpers").join(HELPER_EXECUTABLE_NAME));
        }
    }
    for profile in ["release", "debug"] {
        candidates.push(
            working_directory
                .join("target")
                .join(profile)
                .join(HELPER_EXECUTABLE_NAME),
        );
    }
    candidates
        .into_iter()
        .find(|candidate| is_executable_file(candidate))
}

/// 매니저가 바깥과 닿는 곳.
#[derive(Clone)]
pub struct ManagerConfig {
    /// 헬퍼 위치(부를 때마다 찾는다 — Swift 도 생성마다 찾았다).
    pub locate_helper: Arc<dyn Fn() -> Option<PathBuf> + Send + Sync>,
    pub launcher: Arc<dyn HelperLauncher>,
    /// state file 을 둘 폴더(Swift `FileManager.default.temporaryDirectory`).
    pub temporary_directory: PathBuf,
    pub timing: ManagerTiming,
}

impl ManagerConfig {
    /// 실제 프로세스 값.
    pub fn for_process() -> Self {
        Self {
            locate_helper: Arc::new(|| {
                let executable = std::env::current_exe().ok();
                let working_directory = std::env::current_dir().unwrap_or_default();
                resolve_helper(executable.as_deref(), &working_directory)
            }),
            launcher: Arc::new(ProcessHelperLauncher),
            temporary_directory: std::env::temp_dir(),
            timing: ManagerTiming::SWIFT,
        }
    }

    /// 헬퍼를 절대 띄우지 않는 값(시험·루프백 모드): 찾기가 늘 실패한다.
    pub fn disabled() -> Self {
        Self {
            locate_helper: Arc::new(|| None),
            launcher: Arc::new(ProcessHelperLauncher),
            temporary_directory: std::env::temp_dir(),
            timing: ManagerTiming::SWIFT,
        }
    }
}

/// Swift `VirtualDisplayManager`.
pub struct VirtualDisplayManager {
    config: ManagerConfig,
    process: Option<Box<dyn HelperProcess>>,
    ids: Vec<u32>,
}

/// 헬퍼 인자(Swift `createVirtualDisplaysOnce` 의 `process.arguments`).
pub fn helper_arguments(sizes: &[VirtualDisplaySize], state_file: &Path) -> Vec<String> {
    vec![
        "--count".into(),
        sizes.len().to_string(),
        "--sizes".into(),
        sizes
            .iter()
            .map(VirtualDisplaySize::argument)
            .collect::<Vec<_>>()
            .join(","),
        "--state-file".into(),
        state_file.to_string_lossy().into_owned(),
    ]
}

/// state file 이름 `beamlink_vd_<UUID 대문자>.txt`.
pub fn state_file_name(id: &Uuid) -> String {
    format!(
        "beamlink_vd_{}.txt",
        id.as_hyphenated().to_string().to_uppercase()
    )
}

impl VirtualDisplayManager {
    pub fn new(config: ManagerConfig) -> Self {
        Self {
            config,
            process: None,
            ids: Vec::new(),
        }
    }

    /// Swift `activeVirtualDisplayIDs`.
    pub fn active_ids(&self) -> &[u32] {
        &self.ids
    }

    /// Swift `createVirtualDisplays(sizes:)`.
    pub fn create(
        &mut self,
        sizes: &[VirtualDisplaySize],
    ) -> Result<Vec<u32>, VirtualDisplayError> {
        // 스스로 죽은 헬퍼는 디스플레이를 남기지 않는다 — 옛 id 를 돌려주지 않는다.
        if let Some(process) = self.process.as_mut()
            && process.exit_status().is_some()
        {
            self.process = None;
            self.ids.clear();
        }
        if self.process.is_some() {
            return Ok(self.ids.clone());
        }
        let count = sizes.len();
        if count == 0 {
            return Ok(Vec::new());
        }

        let ids = self.create_once(sizes)?;
        if ids.len() == count {
            self.ids = ids.clone();
            return Ok(ids);
        }

        // 부분 생성은 WindowServer 경합일 수 있어 한 번 더 해 본다.
        self.destroy();
        std::thread::sleep(self.config.timing.retry_delay);
        let retried = self.create_once(sizes)?;
        if retried.len() != count {
            self.destroy();
            return Err(VirtualDisplayError::CreationFailed {
                expected: count,
                actual: retried.len(),
            });
        }
        self.ids = retried.clone();
        Ok(retried)
    }

    /*
     * 변경 전 정책 - (Swift `createVirtualDisplaysOnce`, `VirtualDisplayManager.swift:137-169`)
     *   state file 의 id 가 요청 개수 이상일 때만 끝내고, 모자라면 기한(10+5×count 초)까지
     *   계속 읽었다. 헬퍼는 생성을 다 끝낸 뒤 파일을 한 번(원자적으로) 쓰므로 모자란 파일은
     *   더 늘지 않아, 부분 생성은 늘 기한 초과(`timeout`)가 됐고 위의 부분 생성 재시도
     *   (`:89-107`)는 실행되지 않았다.
     * 변경 후 정책 - 파일이 보이면 그 내용이 최종이다. 모자라면 바로 정리하고 부분 결과를
     *   돌려줘 재시도(정리 → 500ms → 1회, 그래도 모자라면 `creationFailed`)로 간다. 기한·
     *   조기 종료(`helperTerminated`)·파일 삭제 규칙은 그대로.
     * 변경 이유 - 원본 주석이 의도한 재시도를
     *   살리고, 디스플레이 하나가 안 만들어졌을 때 GUI 가 최대 30초 기다리던 것을 없앤다.
     * 영향 범위 - 헬퍼가 요청보다 적게 만든 경우의 오류 종류(`timeout` → `creationFailed`)와
     *   걸리는 시간. 정상 생성·헬퍼 조기 종료·헬퍼 없음은 같다.
     */
    fn create_once(
        &mut self,
        sizes: &[VirtualDisplaySize],
    ) -> Result<Vec<u32>, VirtualDisplayError> {
        let count = sizes.len();
        let helper = (self.config.locate_helper)().ok_or(VirtualDisplayError::HelperNotFound)?;
        let state_file =
            self.config
                .temporary_directory
                .join(state_file_name(&crate::token::random_uuid(
                    &mut crate::token::SystemRandom,
                )));
        let process = self
            .config
            .launcher
            .launch(&helper, &helper_arguments(sizes, &state_file))
            .map_err(|error| VirtualDisplayError::Launch(error.to_string()))?;
        self.process = Some(process);

        let timing = self.config.timing;
        let deadline = Instant::now() + timing.timeout(count);
        let mut ids: Vec<u32> = Vec::new();
        while Instant::now() < deadline {
            if let Some(status) = self
                .process
                .as_mut()
                .and_then(|process| process.exit_status())
            {
                let _ = std::fs::remove_file(&state_file);
                self.process = None;
                self.ids.clear();
                return Err(VirtualDisplayError::HelperTerminated { status });
            }
            if let Ok(content) = std::fs::read_to_string(&state_file) {
                let parsed = parse_state_file(&content);
                if parsed.len() < count {
                    // 클래스가 없으면 헬퍼는 빈 파일을 쓰고 곧 종료 코드 1 로 끝난다 — Swift 처럼
                    // `helperTerminated` 로 알리도록 한 주기 더 보고 판단한다.
                    std::thread::sleep(timing.poll_interval);
                    if let Some(status) = self
                        .process
                        .as_mut()
                        .and_then(|process| process.exit_status())
                    {
                        let _ = std::fs::remove_file(&state_file);
                        self.process = None;
                        self.ids.clear();
                        return Err(VirtualDisplayError::HelperTerminated { status });
                    }
                }
                ids = parsed.into_iter().take(count).collect();
                break;
            }
            std::thread::sleep(timing.poll_interval);
        }
        let _ = std::fs::remove_file(&state_file);

        if ids.len() != count {
            self.destroy();
            if Instant::now() >= deadline {
                return Err(VirtualDisplayError::Timeout);
            }
        }
        Ok(ids)
    }

    /// Swift `destroyVirtualDisplays`: 헬퍼에 SIGTERM(디스플레이는 헬퍼와 함께 사라진다).
    pub fn destroy(&mut self) {
        if let Some(process) = self.process.take() {
            process.terminate();
        }
        self.ids.clear();
    }
}

/// 물리 모니터 하나(크기 맞추기용).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhysicalDisplay {
    pub id: u32,
    pub origin_x: f64,
    pub width: f64,
    pub height: f64,
    /// EDID vendor(`CGDisplayVendorNumber`).
    pub vendor: u32,
}

/// 활성 디스플레이 목록(실제 구현은 `macos::MacPhysicalDisplays`).
pub trait PhysicalDisplays: Send + Sync {
    fn active_displays(&self) -> Vec<PhysicalDisplay>;
}

/// 디스플레이가 없는 것으로 답한다(시험·루프백 모드).
pub struct NoPhysicalDisplays;

impl PhysicalDisplays for NoPhysicalDisplays {
    fn active_displays(&self) -> Vec<PhysicalDisplay> {
        Vec::new()
    }
}

/*
 * 변경 전 정책 - (Swift `physicalDisplayBounds`, `main.swift:432-447`) 매니저가 아는 가상 id 만
 *   빼고 나머지를 물리 모니터로 봤다. 개수를 바꿀 때 컨트롤러는 먼저 헬퍼를 끝내 매니저 id 를
 *   비우는데, WindowServer 는 사라지는 가상 디스플레이를 잠시 더 보고하므로(`main.swift:2116-2119`
 *   주석) 옛 가상 디스플레이가 물리 모니터로 세어져 새 가상 디스플레이 크기가 될 수 있었다.
 * 변경 후 정책 - GUI(`PrivacyShield.isBeamLinkVirtualDisplay`, `HostController.swift:340-355`)처럼
 *   EDID vendor 가 우리 값(0x2653)인 디스플레이도 뺀다. 정렬(origin.x 오름차순)·1 미만 크기의
 *   1920×1080 대체·남는 개수의 대체는 그대로.
 * 변경 이유 - 외부 계약이 아닌 결함. GUI 의 물리 개수 계산과 같은 규칙으로 맞춘다.
 * 영향 범위 - 개수 재조정 때 가상 디스플레이 크기. 물리 모니터에는 영향 없다.
 */
/// Swift `sizesMatchingPhysicalDisplays`(`main.swift:418-427`).
pub fn sizes_matching_physical_displays(
    count: usize,
    displays: &[PhysicalDisplay],
    known_virtual_ids: &[u32],
) -> Vec<VirtualDisplaySize> {
    let mut physical: Vec<&PhysicalDisplay> = displays
        .iter()
        .filter(|display| !known_virtual_ids.contains(&display.id) && display.vendor != VENDOR_ID)
        .collect();
    physical.sort_by(|left, right| left.origin_x.total_cmp(&right.origin_x));
    (0..count)
        .map(|index| match physical.get(index) {
            Some(display) if display.width >= 1.0 && display.height >= 1.0 => {
                VirtualDisplaySize::new(display.width as i64, display.height as i64)
            }
            _ => FALLBACK_SIZE,
        })
        .collect()
}

/// 컨트롤러가 폴 루프에 넘기는 것(Swift `onChanged`·`onFailed`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VirtualDisplayEvent {
    /// 가상 디스플레이 집합이 실제로 바뀌었다(만들었거나 없앴다).
    Changed(Vec<u32>),
    /// 만들지 못했다 — 프라이버시 모드를 켜지 못한 것을 폰에 알린다.
    Failed { requested: i64, message: String },
}

enum Command {
    /// 개수와, 폰 맞춤이면 그 크기(없으면 모니터와 같은 크기).
    Apply(i64, Option<VirtualDisplaySize>),
    Shutdown(Sender<()>),
}

/// Swift `CLIVirtualDisplayController`.
pub struct VirtualDisplayController {
    commands: Sender<Command>,
    ids: Arc<Mutex<Vec<u32>>>,
    worker: Option<std::thread::JoinHandle<()>>,
}

/// 정지 때 작업 스레드를 기다리는 상한. 생성 중이면(최대 30초) 기다리지 않고 나간다 — 헬퍼는
/// 부모가 사라지면 1초 안에 스스로 끝난다.
pub const SHUTDOWN_WAIT_LIMIT: Duration = Duration::from_secs(2);

struct Worker {
    manager: VirtualDisplayManager,
    physical: Arc<dyn PhysicalDisplays>,
    ids: Arc<Mutex<Vec<u32>>>,
    output: LogOutput,
    events: Sender<VirtualDisplayEvent>,
    /// 지금 디스플레이를 만든 맞춤 크기(모니터 크기로 만들었으면 None).
    fitted: Option<VirtualDisplaySize>,
}

impl Worker {
    fn publish(&self) {
        *self.ids.lock().unwrap_or_else(|poison| poison.into_inner()) =
            self.manager.active_ids().to_vec();
    }

    fn log_changed(&self, count: usize, ids: &[u32]) {
        self.output.log(
            "beamlink_virtual_displays_changed",
            vec![
                ("count", count.to_string()),
                (
                    "display_ids",
                    ids.iter().map(u32::to_string).collect::<Vec<_>>().join(","),
                ),
            ],
        );
    }

    /*
     * 폰 맞춤 크기
     *
     * 변경 전 정책 - 개수만 받았고, 개수가 같으면 아무것도 하지 않았다(크기는 늘 모니터와 같음).
     * 변경 후 정책 - 크기를 함께 받으면 그 크기로 만든다. 개수가 같아도 크기(맞춤 여부 포함)가 다르면 다시
     *   만든다(폰 회전 등). 크기 없이 오면 지금과 같다.
     * 변경 이유 - 화면 숨기기 가상 디스플레이를 폰 화면에 맞출 수 있게(사용자 요청 2026-12-14).
     * 영향 범위 - `setVirtualDisplays` 에 width·height 를 실은 요청만.
     */
    /// Swift `applySync`.
    fn apply(&mut self, count: i64, size: Option<VirtualDisplaySize>) {
        let size = size.filter(|_| count > 0);
        let current = self.manager.active_ids().len();
        if i64::try_from(current).ok() == Some(count) && self.fitted == size {
            let ids = self.manager.active_ids().to_vec();
            self.log_changed(current, &ids);
            return;
        }
        if current > 0 {
            self.manager.destroy();
            self.publish();
        }
        self.fitted = None;
        if count > 0 {
            let wanted = usize::try_from(count).unwrap_or(0);
            let sizes = match size {
                Some(size) => vec![size; wanted],
                None => sizes_matching_physical_displays(
                    wanted,
                    &self.physical.active_displays(),
                    self.manager.active_ids(),
                ),
            };
            let result = self.manager.create(&sizes);
            self.publish();
            if result.is_ok() {
                self.fitted = size;
            }
            match result {
                Ok(ids) => {
                    self.log_changed(ids.len(), &ids);
                    let _ = self.events.send(VirtualDisplayEvent::Changed(ids));
                }
                Err(error) => {
                    let message = error.to_string();
                    self.output.log(
                        "beamlink_virtual_displays_failed",
                        vec![
                            ("requested", count.to_string()),
                            ("message", message.clone()),
                        ],
                    );
                    let _ = self.events.send(VirtualDisplayEvent::Failed {
                        requested: count,
                        message,
                    });
                }
            }
        } else {
            self.output.log(
                "beamlink_virtual_displays_removed",
                vec![("count", "0".into())],
            );
            let _ = self.events.send(VirtualDisplayEvent::Changed(Vec::new()));
        }
    }
}

impl VirtualDisplayController {
    /// 작업 스레드를 띄운다. 이벤트는 돌려받은 수신기로 폴 루프가 꺼낸다.
    pub fn start(
        config: ManagerConfig,
        physical: Arc<dyn PhysicalDisplays>,
        output: LogOutput,
    ) -> io::Result<(Self, Receiver<VirtualDisplayEvent>)> {
        let (commands, command_receiver) = channel::<Command>();
        let (events, event_receiver) = channel();
        let ids = Arc::new(Mutex::new(Vec::new()));
        let mut worker = Worker {
            manager: VirtualDisplayManager::new(config),
            physical,
            ids: Arc::clone(&ids),
            output,
            events,
            fitted: None,
        };
        let handle = std::thread::Builder::new()
            .name("beamlink-virtual-displays".into())
            .spawn(move || {
                while let Ok(command) = command_receiver.recv() {
                    match command {
                        Command::Apply(count, size) => worker.apply(count, size),
                        Command::Shutdown(done) => {
                            worker.manager.destroy();
                            worker.publish();
                            let _ = done.send(());
                            return;
                        }
                    }
                }
                worker.manager.destroy();
            })?;
        Ok((
            Self {
                commands,
                ids,
                worker: Some(handle),
            },
            event_receiver,
        ))
    }

    /// Swift `apply(count:)`: 받은 순서대로 하나씩 처리한다. `count` 는 0~4 로 이미 자른 값.
    pub fn apply(&self, count: i64) {
        self.apply_sized(count, None);
    }

    /// 크기를 정해 만든다(폰 맞춤). `None` 이면 [`Self::apply`] 와 같다.
    pub fn apply_sized(&self, count: i64, size: Option<VirtualDisplaySize>) {
        let _ = self.commands.send(Command::Apply(count, size));
    }

    /// 지금 가상 디스플레이 id(모니터 seam 이 읽는다).
    pub fn ids_provider(&self) -> VirtualDisplayIds {
        let ids = Arc::clone(&self.ids);
        Arc::new(move || {
            ids.lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .clone()
        })
    }

    /// Swift `destroy()`(리스너 정리 때): 앞에 쌓인 요청을 처리한 뒤 헬퍼를 끝낸다.
    /// [`SHUTDOWN_WAIT_LIMIT`] 까지만 기다린다.
    pub fn shutdown(mut self) {
        let (done, finished) = channel();
        if self.commands.send(Command::Shutdown(done)).is_ok()
            && finished.recv_timeout(SHUTDOWN_WAIT_LIMIT).is_ok()
            && let Some(worker) = self.worker.take()
        {
            let _ = worker.join();
        }
    }
}
