// BeamLink-owned module (no herdr original): one terminal session = a PTY
// (blt-pty) feeding a pane core (blt-pane), links (observe/control) receiving
// TerminalAnsi frames (blt-frame) from a render tick. Replaces herdr's
// headless server, client sockets and render stream; see
// docs/terminal-workspace/ENGINE.md.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;

use blt_frame::{CursorInput, LinkEncoder};
use blt_pane::input::mouse::Position;
use blt_pane::{PaneId, PaneTerminal, WheelRouting, MIN_PANE_COLS, MIN_PANE_ROWS};
use blt_pty::XdgRestore;

use crate::beamlink::phone_images::{LinkImages, FRAME_IMAGE_BUDGET};
use crate::beamlink::tap;

/// Minimum render interval (herdr `MIN_RENDER_INTERVAL`): frames coalesce up
/// to one video tick.
const RENDER_TICK: Duration = Duration::from_millis(16);

/// Scrollback held by the emulator per session. herdr BeamLink config
/// (`scrollback_limit_bytes`), 32 MiB.
pub const SCROLLBACK_LIMIT_BYTES: usize = 33_554_432;

/// One link's frame, as the dispatcher wraps it into BLT1.
#[derive(Debug)]
pub struct EngineFrame {
    pub link_id: u64,
    /// The link encoder's own sequence (BLT1 `herdr_seq`), starting at 1.
    pub engine_seq: u64,
    pub full: bool,
    pub cols: u16,
    pub rows: u16,
    pub bytes: Vec<u8>,
}

/// Events a session reports to the dispatcher (the old SinkEvent shape).
#[derive(Debug)]
pub enum SessionEvent {
    Frame {
        terminal_id: String,
        frame: EngineFrame,
    },
    /// The link ended: dropped, replaced or the session closed.
    LinkClosed {
        terminal_id: String,
        link_id: u64,
        reason: String,
    },
    /// The child exited (or was terminated).
    Exited { terminal_id: String, reason: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkMode {
    Observe,
    Control,
}

static NEXT_PANE_ID: AtomicU32 = AtomicU32::new(1);
static NEXT_LINK_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Default)]
struct RenderState {
    dirty: bool,
    shutdown: bool,
}

/// Wake + state shared by the PTY reader, the dispatcher and the render
/// thread (created before the PTY so the reader can wake renders).
type RenderWake = Arc<(Mutex<RenderState>, Condvar)>;

fn wake_render(shared: &RenderWake) {
    let (state, cond) = &**shared;
    let mut state = state.lock().unwrap_or_else(|p| p.into_inner());
    state.dirty = true;
    cond.notify_all();
}

struct LinkShared {
    id: u64,
    mode: LinkMode,
    tx: SyncSender<EngineFrame>,
    /// The pump's receiver, stashed here until its thread starts.
    rx_slot: Mutex<Option<Receiver<EngineFrame>>>,
    encoder: Mutex<LinkEncoder>,
    /// Set when the handle was dropped; ends the pump after the queue drains.
    disconnected: AtomicBool,
    /// The pump sets this once its slot drained, so a deferred render runs.
    drained: AtomicBool,
    /// 이 링크의 클라이언트(폰)가 kitty 그림을 받겠다고 알렸다.
    kitty_images: AtomicBool,
    images: Mutex<LinkImages>,
}

impl LinkShared {
    fn try_deliver(&self, frame: EngineFrame) -> bool {
        match self.tx.try_send(frame) {
            Ok(()) => {
                self.drained.store(false, Ordering::Release);
                true
            }
            Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => false,
        }
    }
}

/// A link the dispatcher (or GUI) holds. Dropping it ends the stream.
pub struct LinkHandle {
    pub id: u64,
    pub mode: LinkMode,
    shared: Arc<LinkShared>,
    #[allow(dead_code)]
    keepalive: Arc<()>,
}

impl LinkHandle {
    pub fn id(&self) -> u64 {
        self.id
    }

    /// 이 링크 프레임에 kitty 그림을 싣는다(지원을 알린 폰). 다음 렌더부터 — 부른 쪽이 렌더를 요청한다.
    pub fn enable_kitty_images(&self) {
        self.shared.kitty_images.store(true, Ordering::Release);
    }

    pub fn kitty_images(&self) -> bool {
        self.shared.kitty_images.load(Ordering::Acquire)
    }
}

impl Drop for LinkHandle {
    fn drop(&mut self) {
        self.shared.disconnected.store(true, Ordering::Release);
    }
}

/// A live terminal. Clone-safe handle; the internals are shared.
pub struct Session {
    pub terminal_id: String,
    pub pane_id: u32,
    pub pane: Arc<PaneTerminal>,
    /// `None` for detached test sessions.
    pub pty: Option<Arc<blt_pty::PtyHandle>>,
    pub child_pid: Arc<AtomicU32>,
    /// The folder the shell started in (`None` for detached test sessions).
    spawn_cwd: Option<std::path::PathBuf>,
    /// Latest OSC 7 report; shared with the PTY reader that parses it.
    reported_cwd: Arc<Mutex<Option<std::path::PathBuf>>>,
    /// The agent detector's latest verdict (driven by the detector thread).
    pub detection: Arc<Mutex<DetectionView>>,
    links: Mutex<Vec<Arc<LinkShared>>>,
    render: RenderWake,
    detector_stop: Arc<AtomicBool>,
    exited: AtomicBool,
    exit_reason: Mutex<Option<String>>,
    /// Session events go through this (the dispatcher wraps them as
    /// `RuntimeEvent::Session`).
    emit: Arc<dyn Fn(SessionEvent) + Send + Sync>,
    /// 마지막으로 컨트롤러가 알린 칸 픽셀 크기(너비, 높이). 0 = 모름. PTY winsize 픽셀과 kitty 그림
    /// 크기 계산에 쓴다 — 알리지 않는 클라이언트(폰)의 resize 는 이 값을 그대로 둔다.
    cell_px: Mutex<(u32, u32)>,
    /// pane env 에 넣은 상태 신호 토큰(런타임 교체 때 그대로 넘긴다 — 셸이 같은 토큰을 쥐고 있다).
    status_token: String,
}

/// What the detector last concluded about a session's agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectionView {
    /// herdr agent label (`claude`, `xita`, …); none while no agent runs.
    pub agent: Option<&'static str>,
    pub state: blt_detect::detect::AgentState,
}

impl Default for DetectionView {
    fn default() -> Self {
        Self {
            agent: None,
            state: blt_detect::detect::AgentState::Unknown,
        }
    }
}

/// pane 안 프로그램이 자기 터미널을 가리킬 때 쓰는 env. 값은 런타임 터미널 id(`w3` 등)이고,
/// Mac 앱은 `beamlink://terminal/<id>` 로 그 탭을 연다.
pub const TERMINAL_ID_ENV: &str = "BEAMLINK_TERMINAL_ID";

/*
 * pane 의 터미널 식별 env (사용자 요청 2026-12-07 "외부 앱 알림의 '터미널 열기'로 정확한 탭으로")
 *
 * 변경 전 정책 - pane 에는 TERM_PROGRAM=BeamLink 만 있어, 안에서 도는 에이전트를 지켜보는 외부 앱이 어느
 *   탭인지 알 수 없었다.
 * 변경 후 정책 - 모든 pane(새로 만든 것·복원한 것)에 BEAMLINK_TERMINAL_ID=<터미널 id> 를 넣는다. 호출부가
 *   같은 이름을 넘겨도 실제 id 가 이긴다.
 * 변경 이유 - 특정 앱 전용 연동 없이 어떤 앱이든 env 를 읽고 공통 URL 로 탭을 열 수 있게 한다.
 * 영향 범위 - 새로 뜨는 셸부터. 이미 떠 있던 셸에는 없다(다시 띄우거나 런타임 재시작 뒤 복원되면 생김).
 */
fn pane_identity_env(
    terminal_id: &str,
    status_token: &str,
    extra_env: &[(String, String)],
) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = extra_env
        .iter()
        .filter(|(key, _)| key != TERMINAL_ID_ENV && key != STATUS_TOKEN_ENV)
        .cloned()
        .collect();
    env.push((TERMINAL_ID_ENV.to_owned(), terminal_id.to_owned()));
    env.push((STATUS_TOKEN_ENV.to_owned(), status_token.to_owned()));
    env
}

/// pane 의 상태 신호 토큰 env. `LC_` 로 시작해 ssh 기본 설정(SendEnv/AcceptEnv LC_*)이 원격까지
/// 넘긴다 — SSH 너머 hook 도 같은 토큰으로 알린다.
pub const STATUS_TOKEN_ENV: &str = "LC_BEAMLINK_STATUS_TOKEN";

/*
 * pane 상태 신호 토큰 (2026-12-13 사용자 결정 "리스크 모두 해결")
 *
 * 변경 전 정책 - (BeamLink 상태 신호 도입 직후) 어떤 출력이든 `OSC 7373` 이면 상태 보고로 받았다.
 * 변경 후 정책 - 세션마다 무작위 토큰(16바이트, 16진수)을 만들어 pane env 와 신호 검사에 함께 건다.
 *   토큰이 같은 신호만 받는다. 셸이 새로 뜨면(생성·복원) 새 토큰이다.
 * 변경 이유 - 화면에 찍힌 남의 출력(파일 내용·로그)이 상태를 바꾸거나 가짜 푸시를 만들지 못하게.
 * 영향 범위 - 상태 신호를 보내는 hook 은 env 의 토큰을 붙여야 한다. 그 밖의 pane 동작은 그대로.
 */
fn new_status_token() -> String {
    use std::io::Read;
    let mut bytes = [0u8; 16];
    let random = std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut bytes));
    if random.is_err() {
        // 거의 없는 경우: 시각·pid 로라도 pane 마다 다르게.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        bytes = (nanos ^ ((std::process::id() as u128) << 64)).to_le_bytes();
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub struct SessionConfig {
    pub terminal_id: String,
    pub cwd: std::path::PathBuf,
    pub cols: u16,
    pub rows: u16,
    pub scrollback_limit_bytes: usize,
    pub program_version: String,
    pub extra_env: Vec<(String, String)>,
    pub xdg_restore: Option<XdgRestore>,
    /// Test override; empty = $SHELL then /bin/sh.
    pub shell: String,
    /// Restored sessions start the detector the way herdr restored panes did
    /// (Idle + a pending restore probe).
    pub restored: bool,
}

/// PTY 읽기 콜백(터미널 응답을 돌려준다)과 자식 종료 콜백 — 새로 띄우기·이어받기 공통.
type ReadHook = Box<dyn FnMut(&[u8]) -> Vec<u8> + Send>;
type ExitHook = Box<dyn FnOnce(blt_pty::ExitInfo) + Send>;

/// 런타임 교체(exec) 때 이 세션을 새 런타임에 넘기는 데 필요한 것.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffParts {
    pub master_fd: std::os::fd::RawFd,
    pub child_pid: u32,
    pub status_token: String,
    pub cell_px: (u32, u32),
    /// 터미널 상태(`PaneTerminal::handoff_state_ansi`).
    pub state: String,
}

impl Session {
    /// Spawn the shell and start the render tick.
    pub fn spawn(
        config: SessionConfig,
        emit: Arc<dyn Fn(SessionEvent) + Send + Sync>,
    ) -> std::io::Result<Arc<Session>> {
        let shell_config = (
            config.program_version.clone(),
            config.extra_env.clone(),
            config.xdg_restore.clone(),
            config.shell.clone(),
        );
        Self::start(
            config,
            emit,
            new_status_token(),
            (0, 0),
            "",
            move |pane_id, cwd, cols, rows, terminal_id, token, on_read, on_exit| {
                let (program_version, extra_env, xdg_restore, shell) = shell_config;
                blt_pty::spawn_pane(
                    blt_pty::PaneSpawnConfig {
                        pane_id,
                        cwd,
                        cols,
                        rows,
                        program_version,
                        extra_env: pane_identity_env(terminal_id, token, &extra_env),
                        xdg_restore,
                        shell,
                        shell_mode: blt_pty::ShellMode::Auto,
                        base_env: None,
                    },
                    on_read,
                    on_exit,
                )
            },
        )
    }

    /*
     * 런타임 교체 뒤 세션 이어받기
     *
     * 변경 전 정책 - 세션은 이 프로세스가 띄운 셸뿐이었다. 런타임을 바꾸면 셸이 끝나고 복원이 새 셸을 띄웠다.
     * 변경 후 정책 - exec 로 넘어온 PTY 마스터와 살아 있는 자식(pid)을 그대로 이어받아 같은 세션 id·상태 토큰·
     *   칸 픽셀로 다시 세운다. 화면은 새 터미널에서 시작하고, 호출부가 다시 그리게 한다(SIGWINCH).
     * 변경 이유 - 업데이트해도 실행 중인 프로그램이 유지돼야 한다.
     * 영향 범위 - `--handoff` 로 시작한 런타임만. 새로 만들기·복원은 그대로.
     *
     * 터미널 상태 이어받기
     *
     * 변경 전 정책 - 새 터미널은 모드가 모두 기본값이고 화면이 비어 있었다. 프로그램은 모드를 다시 켜지 않아, 교체 뒤 전체
     *   화면 프로그램이 일반 셸로 보였다(폰·Mac 의 스크롤이 프로그램이 아니라 터미널 기록을 움직임). 바뀐 칸만 그리는
     *   프로그램은 화면도 비었다.
     * 변경 후 정책 - 옛 런타임이 적어 둔 상태(`state`: 모드, 전체 화면이면 화면 내용까지)를 PTY 를 읽기 전에 새 터미널에
     *   심는다. 비어 있으면 전과 같다.
     * 변경 이유 - 업데이트 뒤에도 화면이 남고 스크롤·클릭·붙여넣기·키 입력이 프로그램에 그대로 가야 한다.
     * 영향 범위 - 교체로 이어받은 터미널의 처음 상태만. 이 칸을 적지 않는 옛 런타임에서 넘어온 교체는 전과 같다.
     */
    #[allow(clippy::too_many_arguments)]
    pub fn adopt(
        config: SessionConfig,
        emit: Arc<dyn Fn(SessionEvent) + Send + Sync>,
        master_fd: std::os::fd::OwnedFd,
        child_pid: u32,
        status_token: String,
        cell_px: (u32, u32),
        state: &str,
    ) -> std::io::Result<Arc<Session>> {
        Self::start(
            config,
            emit,
            status_token,
            cell_px,
            state,
            move |pane_id, _cwd, _cols, _rows, _terminal_id, _token, on_read, on_exit| {
                blt_pty::adopt_pane(pane_id, master_fd, child_pid, on_read, on_exit)
            },
        )
    }

    /// 이 세션을 넘길 것(자식이 끝났거나 넘길 fd 가 없으면 None).
    pub fn handoff_parts(&self) -> Option<HandoffParts> {
        let pty = self.pty.as_ref()?;
        if self.is_exited() {
            return None;
        }
        Some(HandoffParts {
            master_fd: pty.handoff_fd()?,
            child_pid: pty.child_pid()?,
            status_token: self.status_token.clone(),
            cell_px: self.cell_pixels(),
            state: self.pane.handoff_state_ansi(),
        })
    }

    /// 이어받은 뒤 새(빈) 터미널을 채우게 PTY 앞쪽 프로세스 그룹에 SIGWINCH 를 보낸다(TUI·셸이 다시 그린다).
    pub fn nudge_redraw(&self) {
        let Some(group) = self.pty.as_ref().and_then(|pty| pty.foreground_process_group_id()) else {
            return;
        };
        if group > 1 {
            unsafe {
                libc::killpg(group as libc::pid_t, libc::SIGWINCH);
            }
        }
    }

    /// 터미널·pane·렌더를 준비하고 `launch` 로 PTY 를 띄우거나 이어받은 뒤 세션을 세운다.
    #[allow(clippy::too_many_arguments)]
    fn start(
        config: SessionConfig,
        emit: Arc<dyn Fn(SessionEvent) + Send + Sync>,
        status_token: String,
        cell_px: (u32, u32),
        state: &str,
        launch: impl FnOnce(
            u32,
            std::path::PathBuf,
            u16,
            u16,
            &str,
            &str,
            ReadHook,
            ExitHook,
        ) -> std::io::Result<blt_pty::PtyHandle>,
    ) -> std::io::Result<Arc<Session>> {
        let pane_id = NEXT_PANE_ID.fetch_add(1, Ordering::Relaxed);
        let cols = config.cols.max(MIN_PANE_COLS);
        let rows = config.rows.max(MIN_PANE_ROWS);
        let mut terminal =
            blt_pane::ghostty_vt::Terminal::new(cols, rows, config.scrollback_limit_bytes.max(1))
                .map_err(|err| std::io::Error::other(format!("terminal: {err:?}")))?;
        /*
         * 터미널 안 그림 (kitty graphics)
         *
         * 변경 전 정책 - pane 터미널은 kitty 그래픽을 켜지 않았다(이미지 저장 한도 0). 지원 질의(a=q)에 답하지
         *   않아 icat·파일 미리보기 같은 프로그램이 그림을 보내지 않았고, 보내도 버려졌다.
         * 변경 후 정책 - 세션마다 켠다(터미널당 저장 64 MiB·APC 16 MiB, 직접 전송 t=d 만 — 파일·임시 파일·공유
         *   메모리 매체는 오류로 답해 프로그램이 직접 전송으로 바꾸게 한다). 질의에 지원으로 답하고 그림을 저장·
         *   배치한다. Mac 창은 원시 바이트 스트림으로 같은 그림 데이터를 받아 자기 미러에서 그린다(임시 파일은
         *   런타임이 읽자마자 지워 미러가 얻을 수 없다). 폰 화면(TerminalAnsi)은 그림을 싣지 않으므로 그 자리가 빈칸이다 —
         *   placeholder 문자(U+10EEEE)도 빈칸으로 그리도록 프로세스 플래그를 함께 켠다.
         * 변경 이유 - 사용자 결정(2026-12-04, "다 넣어줘"): 터미널 그림을 지원한다.
         * 영향 범위 - 새로 만들거나 복원한 모든 세션. 그림을 쓰는 세션만 메모리를 더 쓴다(한도 안).
         */
        terminal
            .enable_kitty_graphics_with_media(false)
            .map_err(|err| std::io::Error::other(format!("kitty graphics: {err:?}")))?;
        blt_pane::set_kitty_graphics_enabled(true);
        let pane = Arc::new(PaneTerminal::from_terminal(terminal)?);
        pane.set_status_token(status_token.clone());
        pane.seed_handoff_state(state);
        let render: RenderWake = Arc::new((Mutex::new(RenderState::default()), Condvar::new()));

        let child_pid = Arc::new(AtomicU32::new(0));
        let pane_for_pty = pane.clone();
        let pid_for_pty = child_pid.clone();
        let render_for_pty = render.clone();
        let reported_cwd: Arc<Mutex<Option<std::path::PathBuf>>> = Arc::new(Mutex::new(None));
        let cwd_for_pty = reported_cwd.clone();
        let pty = launch(
            pane_id,
            config.cwd.clone(),
            cols,
            rows,
            &config.terminal_id,
            &status_token,
            Box::new(move |bytes: &[u8]| -> Vec<u8> {
                let shell_pid = pid_for_pty.load(Ordering::Acquire);
                let result =
                    pane_for_pty.process_pty_bytes(PaneId::from_raw(pane_id), shell_pid, bytes);
                if result.request_render {
                    wake_render(&render_for_pty);
                }
                if let Some(cwd) = result.reported_cwd {
                    *cwd_for_pty
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(cwd);
                }
                let mut responses = Vec::new();
                for part in &result.terminal_responses {
                    responses.extend_from_slice(part);
                }
                responses
            }),
            Box::new({
                let emit = emit.clone();
                let terminal_id = config.terminal_id.clone();
                move |info: blt_pty::ExitInfo| {
                    let reason = match info.reason {
                        blt_pty::ChildExitReason::Exited => {
                            format!("process exited ({})", info.exit_code.unwrap_or(0))
                        }
                        blt_pty::ChildExitReason::Interrupted => format!(
                            "process interrupted ({})",
                            info.signal.clone().unwrap_or_default()
                        ),
                        blt_pty::ChildExitReason::WaitFailed => "process wait failed".to_owned(),
                    };
                    emit(SessionEvent::Exited {
                        terminal_id,
                        reason,
                    });
                }
            }),
        )?;

        if let Some(pid) = pty.child_pid() {
            child_pid.store(pid, Ordering::Release);
        }

        let session = Arc::new(Session {
            terminal_id: config.terminal_id.clone(),
            pane_id,
            pane: pane.clone(),
            pty: Some(Arc::new(pty)),
            child_pid: child_pid.clone(),
            spawn_cwd: Some(config.cwd.clone()),
            reported_cwd,
            detection: Arc::new(Mutex::new(DetectionView::default())),
            links: Mutex::new(Vec::new()),
            render: render.clone(),
            detector_stop: Arc::new(AtomicBool::new(false)),
            exited: AtomicBool::new(false),
            exit_reason: Mutex::new(None),
            emit,
            cell_px: Mutex::new(cell_px),
            status_token,
        });
        session.install_tap();
        start_render_thread(session.clone());
        start_detector_thread(session.clone(), config.restored);
        Ok(session)
    }

    /// A pane without a PTY, for tests.
    pub fn detached(terminal_id: &str, cols: u16, rows: u16) -> Arc<Session> {
        let pane_id = NEXT_PANE_ID.fetch_add(1, Ordering::Relaxed);
        let terminal =
            blt_pane::ghostty_vt::Terminal::new(cols.max(4), rows.max(2), 100).expect("terminal");
        let pane = Arc::new(PaneTerminal::from_terminal(terminal).expect("pane"));
        let session = Arc::new(Session {
            terminal_id: terminal_id.to_owned(),
            pane_id,
            pane: pane.clone(),
            pty: None,
            child_pid: Arc::new(AtomicU32::new(0)),
            spawn_cwd: None,
            reported_cwd: Arc::new(Mutex::new(None)),
            detection: Arc::new(Mutex::new(DetectionView::default())),
            links: Mutex::new(Vec::new()),
            render: Arc::new((Mutex::new(RenderState::default()), Condvar::new())),
            detector_stop: Arc::new(AtomicBool::new(true)),
            exited: AtomicBool::new(false),
            exit_reason: Mutex::new(None),
            emit: Arc::new(|_| {}),
            cell_px: Mutex::new((0, 0)),
            status_token: String::new(),
        });
        session.install_tap();
        session
    }

    fn install_tap(self: &Arc<Self>) {
        let pane_id = self.pane_id;
        let pane = self.pane.clone();
        pane.set_output_observer(Some(Box::new(move |event| match event {
            blt_pane::TerminalOutputEvent::Output(bytes) => tap::publish(pane_id, bytes),
            blt_pane::TerminalOutputEvent::Resize { cols, rows } => {
                tap::publish_resize(pane_id, cols, rows)
            }
        })));
        tap::register(tap::TapParts {
            pane_id,
            terminal_id: self.terminal_id.clone(),
            terminal: self.pane.clone(),
            input: self.pty.clone(),
            child_pid: self.child_pid.clone(),
        });
    }

    pub fn is_exited(&self) -> bool {
        self.exited.load(Ordering::Acquire)
    }

    /* 세션 cwd
     * 변경 전 정책: 시작 폴더로 채운 값을 돌려줬다. OSC 7 보고는 PTY 읽기 쪽의 별도 저장소에만 들어가 세션에
     *   닿지 않았고, 값이 늘 있어 셸 프로세스 cwd 대체 경로도 쓰이지 않았다 — `cd` 해도 시작 폴더 그대로.
     * 변경 후 정책: OSC 7 마지막 보고 → 사용자가 입력하는 셸(래퍼 안쪽 셸 포함)의 실제 cwd → 시작 폴더 순.
     *   보고 저장소는 PTY 읽기와 세션이 함께 쓴다.
     * 변경 이유: 셸에서 `cd` 해도 git 패널·상태바가 따라가지 않았다(이월, sh·zsh 확인).
     * 영향 범위: `current_cwd` 를 쓰는 곳 — 세션 목록의 cwd, 새 분할·탭의 시작 폴더, git 대상 추종. */
    pub fn current_cwd(&self) -> Option<std::path::PathBuf> {
        if let Some(cwd) = self
            .reported_cwd
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
        {
            return Some(cwd);
        }
        let pid = self.child_pid.load(Ordering::Acquire);
        let live = (pid > 0)
            .then(|| {
                blt_detect::platform::process_cwd(crate::beamlink::process::interactive_shell_pid(
                    pid,
                ))
            })
            .flatten();
        live.or_else(|| self.spawn_cwd.clone())
    }

    pub fn exit_reason(&self) -> Option<String> {
        self.exit_reason
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Open a link. A control link sizes the PTY; with no controller the PTY
    /// follows the newest observe link (ENGINE.md size policy).
    pub fn open_link(self: &Arc<Self>, mode: LinkMode, cols: u16, rows: u16) -> LinkHandle {
        let effective_cols = cols.max(MIN_PANE_COLS);
        let effective_rows = rows.max(MIN_PANE_ROWS);
        // herdr's headless always announced the controller's size to GUI taps
        // on attach, even when the grid did not change — keep that visible
        // contract (a same-size attach still yields a RAW_RESIZE marker).
        let announce_resize_to_tap = mode == LinkMode::Control;
        let sizes_session = match mode {
            LinkMode::Control => true,
            LinkMode::Observe => !self.has_control(),
        };
        if sizes_session {
            let (cell_w, cell_h) = self.cell_pixels();
            match self
                .pane
                .resize_pane(effective_rows, effective_cols, cell_w, cell_h)
            {
                Some(change) => {
                    let responses: Vec<Bytes> = change
                        .terminal_responses
                        .iter()
                        .map(|bytes| Bytes::from(bytes.to_vec()))
                        .collect();
                    if let Some(pty) = &self.pty {
                        pty.resize_with_responses(
                            change.cols,
                            change.rows,
                            change.cell_width_px,
                            change.cell_height_px,
                            responses,
                        );
                    }
                    // The pane's resize observer already published the Resize
                    // tap event under the core lock.
                }
                None => {
                    if announce_resize_to_tap {
                        // Same-size control attach: the pane did not resize,
                        // but the GUI contract wants the marker anyway.
                        tap::publish_resize(self.pane_id, effective_cols, effective_rows);
                    }
                }
            }
            self.request_render();
        }

        let (tx, rx) = mpsc::sync_channel(1);
        let shared = Arc::new(LinkShared {
            id: NEXT_LINK_ID.fetch_add(1, Ordering::Relaxed),
            mode,
            tx,
            rx_slot: Mutex::new(Some(rx)),
            encoder: Mutex::new(LinkEncoder::new()),
            disconnected: AtomicBool::new(false),
            drained: AtomicBool::new(true),
            kitty_images: AtomicBool::new(false),
            images: Mutex::new(LinkImages::default()),
        });
        // A fresh link starts from a clean baseline (full frame + ESC[2J).
        shared
            .encoder
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .reset_baseline();

        let keepalive = Arc::new(());
        {
            let mut links = self
                .links
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            links.retain(|link| !link.disconnected.load(Ordering::Acquire));
            links.push(shared.clone());
        }

        self.start_link_pump(shared.clone());
        self.request_render();
        LinkHandle {
            id: shared.id,
            mode,
            shared,
            keepalive,
        }
    }

    /// Close one link (ownership release / detach / resync swap).
    pub fn close_link(&self, link_id: u64) {
        let mut links = self
            .links
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        links.retain(|link| link.id != link_id);
    }

    pub fn has_control(&self) -> bool {
        let links = self
            .links
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        links.iter().any(|link| link.mode == LinkMode::Control)
    }

    pub fn control_link_id(&self) -> Option<u64> {
        let links = self
            .links
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        links
            .iter()
            .find(|link| link.mode == LinkMode::Control)
            .map(|link| link.id)
    }

    pub fn observe_link_id(&self) -> Option<u64> {
        let links = self
            .links
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        links
            .iter()
            .find(|link| link.mode == LinkMode::Observe)
            .map(|link| link.id)
    }

    /// True while `link_id` is still a live link of this session (the
    /// dispatcher's superseded-link check).
    pub fn has_link(&self, link_id: u64) -> bool {
        let links = self
            .links
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        links.iter().any(|link| link.id == link_id)
    }

    /// User input (keys). Resets the scrolled viewport first, as herdr did.
    pub fn send_bytes(&self, bytes: Vec<u8>) -> Result<(), InputSendError> {
        self.pane.scroll_reset();
        self.request_render();
        match &self.pty {
            Some(pty) => pty
                .try_write_user_input(Bytes::from(bytes))
                .map_err(InputSendError::from),
            None => Err(InputSendError::NoPty),
        }
    }

    /// Paste, bracketed when the pane has mode 2004 on (herdr try_send_paste).
    pub fn send_paste(&self, mut text: String) -> Result<(), InputSendError> {
        text = text.replace('\n', "\r");
        let payload = if self.pane.bracketed_paste_enabled() {
            format!("\x1b[200~{text}\x1b[201~")
        } else {
            text
        };
        self.send_bytes(payload.into_bytes())
    }

    /*
     * 칸 픽셀 크기 (kitty 그림 크기 · PTY winsize 픽셀)
     *
     * 변경 전 정책 - 크기를 바꿀 때 칸 픽셀을 늘 0 으로 넘겼다. PTY 의 ws_xpixel/ws_ypixel 이 0 이라 그림을 쓰는
     *   프로그램이 화면 픽셀 크기를 몰라 그리지 못했다.
     * 변경 후 정책 - 컨트롤러가 알린 마지막 칸 픽셀(`set_cell_pixels`, gui.sock attach/resize 의 선택 필드)을
     *   attach·resize 때 함께 넘긴다. 알리지 않는 클라이언트(폰·옛 Mac 앱)는 값을 바꾸지 않는다(처음엔 0 — 전과 같음).
     * 변경 이유 - 터미널 그림 지원.
     * 영향 범위 - 그 세션의 PTY winsize 픽셀·터미널 픽셀 크기. 칸 수 계약·폰 와이어는 그대로.
     */
    pub fn set_cell_pixels(&self, width: u32, height: u32) {
        *self
            .cell_px
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = (width, height);
    }

    pub fn cell_pixels(&self) -> (u32, u32) {
        *self
            .cell_px
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Resize the pane and the PTY (min 2x4, no-op when unchanged).
    pub fn resize(&self, cols: u16, rows: u16) {
        let cols = cols.max(MIN_PANE_COLS);
        let rows = rows.max(MIN_PANE_ROWS);
        let (cell_w, cell_h) = self.cell_pixels();
        if let Some(change) = self.pane.resize_pane(rows, cols, cell_w, cell_h) {
            let responses: Vec<Bytes> = change
                .terminal_responses
                .iter()
                .map(|bytes| Bytes::from(bytes.to_vec()))
                .collect();
            if let Some(pty) = &self.pty {
                pty.resize_with_responses(
                    change.cols,
                    change.rows,
                    change.cell_width_px,
                    change.cell_height_px,
                    responses,
                );
            }
            self.request_render();
        }
    }

    /// Wheel / touch scroll, herdr pane_input `apply_scroll` incl. the
    /// BeamLink touch line-step burst (cap 128).
    pub fn apply_scroll(
        &self,
        source: ScrollSource,
        direction: ScrollDirection,
        lines: u16,
    ) -> Result<(), String> {
        apply_scroll(self, source, direction, lines)
    }

    /*
     * "맨 아래로" 버스트를 한 번의 PTY 쓰기로
     *
     * 변경 전 정책 - herdr는 bridge 소켓로 PageKey Down(500)을 32번 나눠
     *   보냈고, 서버가 매번 최대 128 줄 스텝으로 풀었다(합 4096). 소켓 왕복이
     *   자연스러운 속도 조절이었다.
     * 변경 후 정책 - 같은 4096 스텝을 하나의 페이로드로 합쳐 PTY 입력 큐에
     *   한 번만 넣는다. 줄 스텝 상한(128)은 그대로 존중하고, 합계만 유지한다.
     * 변경 이유 - in-process 링크는 왕복 지연이 없어 항목별 쓰기가 1024칸
     *   입력 큐를 순간적으로 채워 WRITE_FAILED가 났다(smoke adaptive bottom).
     * 영향 범위 - terminal.touch_scroll_bottom만. 일반 터치 스크롤·휠·
     *   host scrollback은 그대로.
     */
    /// The touch "scroll to bottom" burst as ONE PTY write: the per-line step
    /// bytes repeated for the same total herdr produced (32 × 128).
    pub fn scroll_to_bottom(&self) -> Result<(), InputSendError> {
        const BURST_MESSAGES: usize = 32;
        const BURST_TOTAL_STEPS: usize = BURST_MESSAGES * TOUCH_SCROLL_MAX_LINE_STEPS as usize;
        use crossterm::event::{KeyModifiers, MouseEventKind};
        match self.pane.wheel_routing() {
            Some(WheelRouting::MouseReport) => {
                let (rows, cols) = self.pane.current_size().unwrap_or((24, 80));
                let position = Position::Cell {
                    column: (cols / 2).max(1),
                    row: (rows / 2).max(1),
                };
                match self.pane.encode_mouse_wheel(
                    MouseEventKind::ScrollDown,
                    position,
                    KeyModifiers::NONE,
                ) {
                    Some(bytes) => self.send_bytes(bytes.repeat(BURST_TOTAL_STEPS)),
                    None => Ok(()),
                }
            }
            Some(WheelRouting::AlternateScroll) => {
                match alternate_scroll_bytes(&self.pane, ScrollDirection::Down) {
                    Some(bytes) => self.send_bytes(bytes.repeat(BURST_TOTAL_STEPS)),
                    None => Ok(()),
                }
            }
            Some(WheelRouting::HostScroll) | None => {
                self.pane.scroll_down(BURST_TOTAL_STEPS);
                self.request_render();
                Ok(())
            }
        }
    }

    /// Mark dirty and wake the render thread (also after viewport moves).
    pub fn request_render(&self) {
        wake_render(&self.render);
    }

    /// Terminate the child, end the links and unregister the tap.
    /// Blocking PTY teardown happens on a helper thread; drop the Arc after.
    pub fn close(self: &Arc<Self>, reason: &str) {
        if self.exited.swap(true, Ordering::AcqRel) {
            return;
        }
        *self
            .exit_reason
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(reason.to_owned());
        {
            let mut links = self
                .links
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            links.clear();
        }
        tap::unregister(&self.terminal_id);
        self.detector_stop.store(true, Ordering::Release);
        if let Some(pty) = self.pty.clone() {
            std::thread::Builder::new()
                .name(format!("blt-close-{}", self.pane_id))
                .spawn(move || drop(pty))
                .ok();
        }
        let (state, cond) = &*self.render;
        let mut state = state.lock().unwrap_or_else(|p| p.into_inner());
        state.shutdown = true;
        cond.notify_all();
    }

    /// Mark the session exited (child exit path) without tearing anything
    /// down: the dispatcher decides whether to close it.
    pub fn mark_exited(&self, reason: &str) {
        self.exited.store(true, Ordering::Release);
        *self
            .exit_reason
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(reason.to_owned());
        self.request_render();
    }

    fn start_link_pump(self: &Arc<Self>, shared: Arc<LinkShared>) {
        let session = self.clone();
        std::thread::Builder::new()
            .name(format!("blt-link-{}", shared.id))
            .spawn(move || {
                let rx: Receiver<EngineFrame> =
                    shared_rx(&shared).expect("link receiver installed");
                loop {
                    if shared.disconnected.load(Ordering::Acquire) {
                        break;
                    }
                    match rx.recv_timeout(Duration::from_millis(500)) {
                        Ok(frame) => {
                            shared.drained.store(true, Ordering::Release);
                            (session.emit)(SessionEvent::Frame {
                                terminal_id: session.terminal_id.clone(),
                                frame,
                            });
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
                let reason = session
                    .exit_reason
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone()
                    .unwrap_or_else(|| "link closed".to_owned());
                (session.emit)(SessionEvent::LinkClosed {
                    terminal_id: session.terminal_id.clone(),
                    link_id: shared.id,
                    reason,
                });
            })
            .expect("link pump thread");
    }

    fn render_pass(self: &Arc<Self>) {
        let links: Vec<Arc<LinkShared>> = {
            let mut links = self
                .links
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            links.retain(|link| !link.disconnected.load(Ordering::Acquire));
            links.clone()
        };
        if links.is_empty() {
            return;
        }
        // current_size() is (rows, cols) like herdr's PaneRuntime.
        let (rows, cols) = self.pane.current_size().unwrap_or((24, 80));
        let scrolled_back = self
            .pane
            .scroll_metrics()
            .map(|metrics| metrics.offset_from_bottom > 0)
            .unwrap_or(false);
        let cursor = self.pane.cursor_state().map(|cursor| CursorInput {
            x: cursor.x,
            y: cursor.y,
            visible: cursor.visible && !scrolled_back,
            shape: cursor.shape,
        });

        let area = ratatui::layout::Rect::new(0, 0, cols, rows);
        let mut buffer = ratatui::buffer::Buffer::empty(area);
        let show_cursor = cursor.is_some_and(|cursor| cursor.visible);
        self.pane.render_to_buffer(&mut buffer, area, show_cursor);
        let hyperlinks = self.pane.visible_hyperlinks(area);
        let frame = blt_frame::frame_from_buffer_with_hyperlinks(
            &buffer,
            cursor,
            scrolled_back,
            &hyperlinks,
        );

        let placements = self.kitty_placements(&links);
        let mut more_images = false;

        for link in links {
            let mut encoder = link
                .encoder
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if link.mode == LinkMode::Observe
                && encoder.render_deferred()
                && !link.drained.load(Ordering::Acquire)
            {
                // herdr: an observe link whose slot is still full skips
                // rendering entirely until the client drains it.
                continue;
            }
            let images = match &placements {
                Some((placements, cell)) if link.kitty_images.load(Ordering::Acquire) => link
                    .images
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .prepare(placements, *cell, FRAME_IMAGE_BUDGET),
                _ => None,
            };
            // 글자가 그대로여도 그림이 바뀌었으면 다시 그리기 프레임에 실어 보낸다.
            let encoded = match encoder.encode(&frame, false) {
                Some(encoded) => Some(encoded),
                None if images.is_some() => encoder.encode(&frame, true),
                None => None,
            };
            let Some(mut encoded) = encoded else {
                continue;
            };
            let engine_seq = encoded.seq;
            let full = encoded.full;
            let mut bytes = encoded.take_bytes();
            if let Some(images) = &images {
                bytes.extend_from_slice(&images.bytes);
            }
            let delivered = link.try_deliver(EngineFrame {
                link_id: link.id,
                engine_seq,
                full,
                cols,
                rows,
                bytes,
            });
            if delivered {
                encoder.commit(encoded);
                if let Some(images) = images {
                    more_images |= images.pending;
                    link.images
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .commit(images);
                }
            } else {
                encoder.defer_render();
            }
        }
        if more_images {
            // 남은 그림 청크는 다음 틱에.
            self.request_render();
        }
    }

    /*
     * 폰 링크에 실을 kitty 배치
     *
     * 변경 전 정책 - (없음) 렌더 패스는 그림을 읽지 않았다.
     * 변경 후 정책 - 그림을 받겠다고 알린 링크가 있을 때만 보이는 배치(가상 배치 포함)를 z 순서로 읽는다. 원본
     *   화소는 그 지문을 아직 모르는 링크가 하나라도 있을 때만 꺼낸다. 그림이 있을 수 없으면 빈 목록(첫 갱신·
     *   사라진 그림 지우기에 쓴다). 런타임 칸 픽셀(터미널 픽셀 크기 ÷ 칸 수, 모르면 0)도 함께 돌려준다. 지원
     *   링크가 없으면 None.
     * 변경 이유 - 폰 터미널에서도 그림을 보이게(사용자 요청 2026-12-08).
     * 영향 범위 - 지원 링크가 있는 세션의 렌더 패스. 없으면 원자 변수 확인 하나로 끝난다.
     */
    fn kitty_placements(
        &self,
        links: &[Arc<LinkShared>],
    ) -> Option<(Vec<ghostty_vt::KittyImagePlacement>, (u32, u32))> {
        let known: Vec<std::collections::HashSet<u64>> = links
            .iter()
            .filter(|link| link.kitty_images.load(Ordering::Acquire))
            .map(|link| {
                link.images
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .known()
            })
            .collect();
        if known.is_empty() {
            return None;
        }
        Some(self.pane.with_terminal(|term| {
            if !term.kitty_graphics_may_have_placements().unwrap_or(false) {
                return (Vec::new(), (0, 0));
            }
            let per_cell = |pixels: Result<u32, _>, cells: Result<u16, _>| match (pixels, cells) {
                (Ok(pixels), Ok(cells)) if cells > 0 => pixels / u32::from(cells),
                _ => 0,
            };
            let cell = (
                per_cell(term.width_px(), term.cols()),
                per_cell(term.height_px(), term.rows()),
            );
            let placements = term
                .kitty_image_placements_with_data_filter(|image| {
                    known
                        .iter()
                        .any(|link| !link.contains(&image.data_fingerprint))
                })
                .unwrap_or_default();
            (placements, cell)
        }))
    }
}

#[derive(Debug)]
pub enum InputSendError {
    Busy,
    Closed,
    NoPty,
}

impl std::fmt::Display for InputSendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            InputSendError::Busy => write!(f, "PTY input queue full"),
            InputSendError::Closed => write!(f, "PTY input closed"),
            InputSendError::NoPty => write!(f, "terminal has no PTY"),
        }
    }
}

impl From<blt_pty::InputError> for InputSendError {
    fn from(err: blt_pty::InputError) -> Self {
        match err {
            blt_pty::InputError::Full(_) => InputSendError::Busy,
            blt_pty::InputError::Closed(_) => InputSendError::Closed,
        }
    }
}

/// The pump's receiver is created in `open_link` and stashed on the shared
/// state until the pump thread picks it up.
fn shared_rx(shared: &Arc<LinkShared>) -> Option<Receiver<EngineFrame>> {
    let mut slot = shared
        .rx_slot
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    slot.take()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollDirection {
    Up,
    Down,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScrollSource {
    Wheel,
    /// Touch scroll carrying the fallback page key bytes.
    PageKey {
        input: Vec<u8>,
    },
}

/// Touch scroll line-step cap (herdr `TOUCH_SCROLL_MAX_LINE_STEPS`).
const TOUCH_SCROLL_MAX_LINE_STEPS: u16 = 128;

fn apply_scroll(
    session: &Session,
    source: ScrollSource,
    direction: ScrollDirection,
    lines: u16,
) -> Result<(), String> {
    use crossterm::event::{KeyModifiers, MouseEventKind};
    let wheel_kind = match direction {
        ScrollDirection::Up => MouseEventKind::ScrollUp,
        ScrollDirection::Down => MouseEventKind::ScrollDown,
    };
    if let ScrollSource::PageKey { input } = source {
        let host_scroll = session
            .pane
            .plain_page_keys_use_host_scrollback()
            .unwrap_or(false);
        if host_scroll {
            match direction {
                ScrollDirection::Up => session.pane.scroll_up(lines.max(1) as usize),
                ScrollDirection::Down => session.pane.scroll_down(lines.max(1) as usize),
            }
            session.request_render();
            return Ok(());
        }
        let per_line = match session.pane.wheel_routing() {
            Some(WheelRouting::MouseReport) => {
                let (rows, cols) = session.pane.current_size().unwrap_or((24, 80));
                let position = Position::Cell {
                    column: (cols / 2).max(1),
                    row: (rows / 2).max(1),
                };
                session
                    .pane
                    .encode_mouse_wheel(wheel_kind, position, KeyModifiers::NONE)
            }
            Some(WheelRouting::AlternateScroll) => alternate_scroll_bytes(&session.pane, direction),
            Some(WheelRouting::HostScroll) | None => None,
        };
        let Some(bytes) = per_line else {
            session.send_bytes(input).map_err(|err| err.to_string())?;
            return Ok(());
        };
        session.pane.scroll_reset();
        for _ in 0..lines.clamp(1, TOUCH_SCROLL_MAX_LINE_STEPS) {
            session
                .send_bytes(bytes.clone())
                .map_err(|err| err.to_string())?;
        }
        return Ok(());
    }

    match session.pane.wheel_routing() {
        Some(WheelRouting::MouseReport) => {
            session.pane.scroll_reset();
            let (rows, cols) = session.pane.current_size().unwrap_or((24, 80));
            let position = Position::Cell {
                column: (cols / 2).max(1),
                row: (rows / 2).max(1),
            };
            let Some(bytes) =
                session
                    .pane
                    .encode_mouse_wheel(wheel_kind, position, KeyModifiers::NONE)
            else {
                return Err("failed to encode wheel event".to_owned());
            };
            session.send_bytes(bytes).map_err(|err| err.to_string())?;
        }
        Some(WheelRouting::AlternateScroll) => {
            session.pane.scroll_reset();
            if let Some(bytes) = alternate_scroll_bytes(&session.pane, direction) {
                session.send_bytes(bytes).map_err(|err| err.to_string())?;
            }
        }
        Some(WheelRouting::HostScroll) | None => {
            match direction {
                ScrollDirection::Up => session.pane.scroll_up(lines.max(1) as usize),
                ScrollDirection::Down => session.pane.scroll_down(lines.max(1) as usize),
            }
            session.request_render();
        }
    }
    Ok(())
}

fn alternate_scroll_bytes(pane: &PaneTerminal, direction: ScrollDirection) -> Option<Vec<u8>> {
    let key = blt_pane::input::TerminalKey::new(
        match direction {
            ScrollDirection::Up => crossterm::event::KeyCode::Up,
            ScrollDirection::Down => crossterm::event::KeyCode::Down,
        },
        crossterm::event::KeyModifiers::NONE,
    );
    let bytes = pane.encode_terminal_key(key);
    (!bytes.is_empty()).then_some(bytes)
}

fn start_render_thread(session: Arc<Session>) {
    std::thread::Builder::new()
        .name(format!("blt-render-{}", session.pane_id))
        .spawn(move || {
            let (state_cell, cond) = &*session.render;
            let mut last_frame = Instant::now();
            loop {
                let deadline;
                {
                    let mut state = state_cell.lock().unwrap_or_else(|p| p.into_inner());
                    if state.shutdown {
                        return;
                    }
                    while !state.dirty && !state.shutdown {
                        state = cond
                            .wait(state)
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                    }
                    if state.shutdown {
                        return;
                    }
                    state.dirty = false;
                    // Coalesce to one video tick.
                    let since = last_frame.elapsed();
                    deadline = (since < RENDER_TICK).then(|| RENDER_TICK - since);
                }
                if let Some(wait) = deadline {
                    std::thread::sleep(wait);
                }
                session.render_pass();
                last_frame = Instant::now();
            }
        })
        .expect("render thread");
}

/*
 * 에이전트 탐지 스레드 (herdr pane.rs 감지 루프를 blt-detect로 이식)
 *
 * 변경 전 정책 - herdr headless 서버가 pane마다 감지 루프를 돌아 판정을
 *   PaneGet으로 노출하고, 상태 전환 알림을 notification으로 보냈다.
 * 변경 후 정책 - 세션마다 탐지 스레드가 blt_detect::AgentDetector를
 *   next_delay() 주기로 돈다. 판정은 session.detection에 기록되고(dispatcher의
 *   400ms 상태 폴링이 읽음), 전환은 AlertTracker 규칙으로 agent.alert가 나간다.
 *   셸 pid는 kiro 래퍼 보정(interactive_shell_pid)을 거쳐 넣는다.
 * 변경 이유 - herdr 제거. 판정 우선순위와 알림 규칙은 herdr와 동일하다.
 * 영향 범위 - 세션당 스레드 1개와 상태 폴링·푸시 경로. 화면·입력 불변.
 */
struct PaneScreenSource {
    pane: Arc<PaneTerminal>,
}

impl blt_detect::ScreenSource for PaneScreenSource {
    fn detection_text(&mut self) -> (String, bool) {
        self.pane.detection_text_for_cache()
    }

    fn osc_title(&mut self) -> String {
        self.pane.agent_osc_title()
    }

    fn osc_progress(&mut self) -> String {
        self.pane.agent_osc_progress()
    }

    fn content_seq_handle(&self) -> std::sync::Arc<std::sync::atomic::AtomicU64> {
        self.pane.content_seq_handle()
    }

    fn detection_content_seq(&self) -> u64 {
        self.pane.detection_content_seq()
    }

    fn clear_agent_osc_state(&mut self) {
        self.pane.clear_agent_osc_state();
    }

    fn reported_status(&mut self) -> Option<blt_detect::ReportedStatus> {
        self.pane.reported_status().map(|status| blt_detect::ReportedStatus {
            state: match status.state {
                blt_pane::ReportedAgentState::Working => blt_detect::AgentState::Working,
                blt_pane::ReportedAgentState::Blocked => blt_detect::AgentState::Blocked,
                blt_pane::ReportedAgentState::Idle => blt_detect::AgentState::Idle,
            },
            // Names BeamLink does not know stay unnamed.
            agent: status
                .agent
                .as_deref()
                .and_then(blt_detect::parse_agent_label),
        })
    }

    fn clear_reported_state(&mut self) {
        self.pane.clear_reported_agent_state();
    }
}

fn start_detector_thread(session: Arc<Session>, restored: bool) {
    std::thread::Builder::new()
        .name(format!("blt-detect-{}", session.pane_id))
        .spawn(move || {
            // Give a shell wrapper (kiro-cli) a moment to exec the inner
            // shell before resolving which pid detection should watch.
            std::thread::sleep(Duration::from_millis(250));
            let child = session.child_pid.load(Ordering::Acquire);
            let shell_pid = if child > 0 {
                crate::beamlink::process::interactive_shell_pid(child)
            } else {
                0
            };
            let mut detector = blt_detect::AgentDetector::new(shell_pid, restored);
            let mut tracker = blt_detect::AlertTracker::new();
            let mut screen = PaneScreenSource {
                pane: session.pane.clone(),
            };
            loop {
                std::thread::sleep(detector.next_delay());
                if session.detector_stop.load(Ordering::Acquire) {
                    return;
                }
                let Some(update) = detector.tick(Instant::now(), &mut screen) else {
                    continue;
                };
                let (agent, state) = detector.current();
                let agent_label = agent.map(blt_detect::detect::agent_label);
                {
                    let mut view = session
                        .detection
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    view.agent = agent_label;
                    view.state = state;
                }
                if let Some(kind) = tracker.observe(&update) {
                    let label = agent_label.unwrap_or(session.terminal_id.as_str());
                    let (title, body) = blt_detect::alert_text(kind, agent.as_ref(), label);
                    let kind = match kind {
                        blt_detect::AlertKind::Finished => {
                            crate::beamlink::alerts::AlertKind::Finished
                        }
                        blt_detect::AlertKind::NeedsAttention => {
                            crate::beamlink::alerts::AlertKind::NeedsAttention
                        }
                    };
                    crate::beamlink::alerts::publish(crate::beamlink::alerts::Alert {
                        kind,
                        pane_id: Some(session.pane_id.to_string()),
                        agent: agent_label.map(str::to_owned),
                        title,
                        body: Some(body),
                    });
                }
            }
        })
        .expect("detector thread");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pane_env_carries_its_terminal_id_over_a_caller_value() {
        let env = pane_identity_env(
            "w7",
            "t-real",
            &[
                ("KEEP".to_owned(), "1".to_owned()),
                (TERMINAL_ID_ENV.to_owned(), "w1".to_owned()),
                (STATUS_TOKEN_ENV.to_owned(), "t-caller".to_owned()),
            ],
        );
        assert_eq!(
            env,
            vec![
                ("KEEP".to_owned(), "1".to_owned()),
                (TERMINAL_ID_ENV.to_owned(), "w7".to_owned()),
                (STATUS_TOKEN_ENV.to_owned(), "t-real".to_owned()),
            ]
        );
    }

    #[test]
    fn status_tokens_are_long_hex_and_differ_per_pane() {
        let a = new_status_token();
        let b = new_status_token();
        assert_eq!(a.len(), 32);
        assert!(a.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    fn wait_for<F: Fn() -> bool>(predicate: F, what: &str) {
        for _ in 0..200 {
            if predicate() {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("timed out waiting for {what}");
    }

    #[test]
    fn detached_session_reports_no_pty_input() {
        let session = Session::detached("t2", 20, 5);
        assert!(matches!(
            session.send_bytes(b"x".to_vec()),
            Err(InputSendError::NoPty)
        ));
    }

    #[test]
    fn shell_scrollback_touch_scroll_moves_the_viewport() {
        let session = Session::detached("t3", 20, 6);
        let output: String = (1..=40).map(|n| format!("line {n}\r\n")).collect();
        session
            .pane
            .process_pty_bytes(PaneId::from_raw(session.pane_id), 0, output.as_bytes());
        session
            .apply_scroll(
                ScrollSource::PageKey {
                    input: b"\x1b[5~".to_vec(),
                },
                ScrollDirection::Up,
                6,
            )
            .expect("scroll");
        wait_for(
            || {
                session
                    .pane
                    .scroll_metrics()
                    .is_some_and(|m| m.offset_from_bottom > 0)
            },
            "viewport moves up",
        );
    }

    #[test]
    fn alt_screen_touch_scroll_sends_line_steps() {
        let session = Session::detached("t4", 20, 6);
        session.pane.process_pty_bytes(
            PaneId::from_raw(session.pane_id),
            0,
            b"\x1b[?1049h\x1b[?1007h",
        );
        let bytes = alternate_scroll_bytes(&session.pane, ScrollDirection::Down)
            .expect("alternate scroll bytes");
        assert_eq!(bytes, b"\x1b[B".to_vec());
    }

    #[test]
    fn control_link_sizes_the_session() {
        let session = Session::detached("t5", 80, 24);
        let handle = session.open_link(LinkMode::Control, 100, 30);
        assert_eq!(session.pane.current_size(), Some((30, 100)));
        drop(handle);
    }
}
