//! 워크스페이스 창의 런타임 세션 연결: 창마다 gui.sock
//! 클라이언트 하나로 `terminal.list` → `terminal.statuses` 를 받고 이벤트로 갱신한다. 세션 만들기·닫기는
//! `session_requests.rs`, 화면 스트림은 여기.
//!
//! - 연결 실패·끊김은 3초 뒤 다시(세션 표는 마지막 것을 둔다).
//! - 이벤트: agent.status → 상태 덮기, terminal.closed → 지우기, terminal.created·updated·
//!   terminals.restored·runtime.ready·workspace.project.add/remove → 목록 다시,
//!   terminal.stream.ended → 그 스트림 다시 열기. 나머지는 무시.
//! - 화면 스트림: 터미널마다 참조 수. 첫 페인이 붙으면 `terminal.stream.open`, 마지막 페인이
//!   떠나면 `terminal.stream.close`. 연결될 때·목록을 받을 때·ended 뒤 열린 표시가 없는 것을 다시
//!   연다. 끊기면 열린 표시를 모두 지운다. 원시 스트림은 읽기 스레드에서 바로 미러에 넣는다.
//! - 런타임 폴더: `BEAMLINK_WORKSPACE_RUNTIME_DIR`(시험 격리) 없으면 Application Support/BeamLink/terminal
//!   (알림 원천 `push_alerts.rs` 와 같은 곳).
//! - 클라이언트 콜백은 읽기 스레드에서 오므로 채널로 넘겨 gpui 쪽 작업이 뷰에 적용한다.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::Duration;

use beamlink_protocol::Json;
use gpui::{Context, Window};

use crate::gui_client::{ClientError, GuiClient, Listener, RuntimeLink, StreamEvent};
use crate::l10n::tr;

use super::model::layout::{Node, PaneContent};
use super::model::picker::PickerItem;
use super::model::sessions::{Session, SessionStatus, SessionTable};
use super::model::state::Tab;
use super::model::worktrees::FolderIndex;
use super::picker::PickerPurpose;
use super::tab_strip::tab_title;
use super::terminal::TerminalStream;
use super::view::WorkspaceView;

/// 시험용 런타임 폴더(gui.sock 이 있는 곳).
pub const RUNTIME_DIR_ENV: &str = "BEAMLINK_WORKSPACE_RUNTIME_DIR";
const RECONNECT_AFTER: Duration = Duration::from_secs(3);
/// sync 가 이미 싣는 행(런타임 `SYNC_HISTORY_ROWS` 2,000 + 화면 넉넉히) — history 페이지에서 미러가 잘라낸다.
const SYNC_COVERED_ROWS: u32 = 2_300;
/// 스트림을 열 때 요청하는 history 행 수: sync 보다 오래된 2,000행을 더 채운다. 맨 위에 닿거나
/// 검색하면 최대치로 다시 채운다.
pub const INITIAL_HISTORY_ROWS: u32 = 2_000 + SYNC_COVERED_ROWS;
/// 다시 채우는 최대치 — 런타임 history 한 페이지 상한(20,000행, 재시작 아카이브 상한과 같음).
pub const MAX_HISTORY_ROWS: u32 = 20_000;
/// history 응답 상한(JSON 이스케이프 뒤 바이트) — gui.sock 한 메시지 상한(8MB) 안.
const HISTORY_MAX_BYTES: u64 = 4_000_000;
/// 화면 글자 한 번 읽기 한도(카드 하나 — 넉넉히 한 화면).
const SCREEN_MAX_BYTES: u64 = 64 * 1024;
/// 세션 이름 상한(런타임 `MAX_LABEL_CHARS`).
const MAX_LABEL_CHARS: usize = 64;
/// UI 가 한 번에 꺼내 적용하는 갱신 수(출력 폭주 때 깨우기 한 번에 여러 개).
const DRAIN_BATCH: usize = 256;

/// 읽기 스레드 → 뷰.
#[derive(Debug)]
pub enum SessionUpdate {
    List(Json),
    Statuses(Json),
    Status(Json),
    Closed(String),
    /// `terminal.created`: id 와 요청 때의 cwd.
    Created {
        id: String,
        cwd: Option<String>,
    },
    Connected(bool),
    /// 이 창이 보낸 `terminal.create` 의 답(id 또는 오류). 뷰가 탭을 만든다.
    CreateResult {
        token: u64,
        result: Result<String, ClientError>,
    },
    /// 그 터미널 화면이 바뀌었다(UI 가 볼 때까지 한 번만).
    Screen(String),
    /// `terminal.stream.open` 성공.
    StreamOpened(String),
    /// `terminal.stream.open` 실패.
    StreamFailed {
        id: String,
        error: ClientError,
    },
    /// 크기 맞추기(attach control·resize) 실패.
    ResizeFailed {
        id: String,
        error: ClientError,
    },
    /// 폰이 Mac 워크스페이스에 프로젝트를 더해 달라고 했다(`workspace.project.add {path}`).
    ProjectAdd(String),
    /// 폰이 프로젝트를 목록에서 빼 달라고 했다(`workspace.project.remove {path}`).
    ProjectRemove(String),
    /// `workspace.meta.set` 이 받아들여졌다(보낸 메타의 직렬화 — 같은 것을 다시 보내지 않는다).
    MetaPublished(String),
}

impl SessionUpdate {
    /// 세션 표·연결 상태를 바꾸는 갱신의 사본(허브가 자기 표에 적용하고 원본은 창에 넘긴다).
    pub fn table_copy(&self) -> Option<Self> {
        Some(match self {
            Self::List(j) => Self::List(j.clone()),
            Self::Statuses(j) => Self::Statuses(j.clone()),
            Self::Status(j) => Self::Status(j.clone()),
            Self::Closed(id) => Self::Closed(id.clone()),
            Self::Created { id, cwd } => Self::Created {
                id: id.clone(),
                cwd: cwd.clone(),
            },
            Self::Connected(on) => Self::Connected(*on),
            _ => return None,
        })
    }
}

/// 터미널 하나의 화면 스트림.
struct StreamSlot {
    stream: Arc<TerminalStream>,
    /// 보이는 페인 수.
    refs: usize,
    /// 이 연결에서 열었다(열기 요청을 보냈다).
    open: bool,
    /// 열 때 요청하는 history 행 수(처음 [`INITIAL_HISTORY_ROWS`], 최대치로 다시 채운 뒤에는 그대로 유지).
    history_rows: u32,
    /// 다시 채우려고 닫았다: `stream.ended` 를 받으면 이 복원 거리로 다시 연다.
    reload: Option<Option<usize>>,
    /// 이 Mac 이 `terminal.close` 를 보냈다 — 페인이 놓을 때까지 다시 열지 않는다.
    closed: bool,
}

pub struct SessionFeed {
    /// 이 Mac 의 gui.sock(GuiClient) 또는 원격 머신 연결.
    client: OnceLock<Box<dyn RuntimeLink>>,
    updates: Mutex<Sender<SessionUpdate>>,
    streams: Mutex<HashMap<String, StreamSlot>>,
    connected: AtomicBool,
    /// 못 붙으면 런타임을 띄울 실사용 폴더(시험 폴더면 없음).
    autostart_dir: Option<PathBuf>,
    /// 끊기면 스스로 3초 뒤 다시 붙는다(원격 머신 공급은 관리자가 다시 붙이므로 false).
    reconnects: bool,
    /// 원격 머신을 화면 프레임(폰 방식)으로 받는다 — 연결마다 관리자가 정한다([`Self::set_frames`]).
    frames: AtomicBool,
}

pub(crate) fn runtime_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(RUNTIME_DIR_ENV).filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    production_runtime_dir()
}

/// 실사용 런타임 폴더(Host 가 데몬을 띄우는 곳과 같다).
fn production_runtime_dir() -> Option<PathBuf> {
    beamlink_host::TrustedDeviceStore::default_path()
        .and_then(|p| p.parent().map(|d| d.join("terminal")))
}

/// 런타임 자동 시작이 실패한 뒤 다시 띄우지 않는 시간(연결 재시도 3초마다 띄우지 않게).
const AUTOSTART_BACKOFF: Duration = Duration::from_secs(30);

/*
 * 변경 전 정책 - 워크스페이스는 gui.sock 에 못 붙으면 3초마다 다시 붙어 보기만 했다. 런타임은 폰의
 *   터미널 요청으로 Host 가 띄울 때만 떠서, 재부팅 뒤 폰 없이 창을 열면 "터미널 런타임에 연결할 수
 *   없어요"만 반복되고 기존·새 터미널이 모두 열리지 않았다.
 * 변경 후 정책 - 실사용 런타임 폴더에 못 붙으면 Host 와 같은 방법으로 데몬을 띄운 뒤 바로 다시
 *   붙는다(`ensure_terminal_runtime_for_gui`, gui.sock 으로만 확인·같은 시작 잠금). 실패하면
 *   30초 동안은 다시 띄우지 않고 종전처럼 3초마다 붙어 보기만 한다.
 * 변경 이유 - 2026-12-10 재부팅 뒤 Mac 워크스페이스 터미널 전면 불가(예전 판 자동 시작의 포팅 누락).
 * 영향 범위 - 워크스페이스 창·허브·퀵 터미널의 연결 실패 경로. 시험 폴더(`BEAMLINK_WORKSPACE_RUNTIME_DIR`·
 *   임시 폴더)는 띄우지 않는다. 이미 떠 있는 런타임·폰 경로는 그대로.
 */
/// 실사용 런타임이 꺼져 있으면 띄운다(막는 호출 — 연결 스레드에서만). 띄웠거나 이미 떠 있으면 true.
fn autostart_runtime(dir: &std::path::Path) -> bool {
    static LAST_FAILURE: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    if LAST_FAILURE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_some_and(|at| at.elapsed() < AUTOSTART_BACKOFF)
    {
        return false;
    }
    match beamlink_host::cli::services::ensure_terminal_runtime_for_gui(dir) {
        Ok(()) => true,
        Err(error) => {
            eprintln!("beamlink-app: terminal runtime autostart failed: {error}");
            *LAST_FAILURE.lock().unwrap_or_else(|e| e.into_inner()) =
                Some(std::time::Instant::now());
            false
        }
    }
}

/// `terminal.list` 응답의 터미널 id.
fn listed_ids(list: &Json) -> HashSet<String> {
    match list.get("terminals") {
        Some(Json::Array(rows)) => rows
            .iter()
            .filter_map(|row| row.get("terminalId").and_then(Json::as_str))
            .map(str::to_string)
            .collect(),
        _ => HashSet::new(),
    }
}

/// 탭 안 페인들의 가장 급한 세션 상태. `local` = 이 Mac 터미널 id → 상태, `remote` = (머신, 터미널) → 상태.
fn tab_status_of(
    tab: &Tab,
    local: impl Fn(&str) -> Option<SessionStatus>,
    remote: impl Fn(&str, &str) -> Option<SessionStatus>,
) -> Option<SessionStatus> {
    tab.root
        .leaves()
        .into_iter()
        .filter_map(|(_, c)| match c.remote_terminal() {
            Some((machine, id)) => remote(machine, id),
            None => c.terminal_id().and_then(&local),
        })
        .min()
}

impl SessionFeed {
    /// `dir`(gui.sock 이 있는 런타임 상태 폴더)에 붙기 시작한다. 갱신은 돌려준 채널로 온다.
    pub fn start(dir: &std::path::Path) -> (Arc<Self>, Receiver<SessionUpdate>) {
        let autostart_dir = production_runtime_dir()
            .filter(|production| runtime_dir().as_ref() == Some(production))
            .filter(|production| production.as_path() == dir);
        let dir = dir.to_path_buf();
        Self::start_linked(autostart_dir, true, move |listener| {
            Box::new(GuiClient::new(&dir, listener))
        })
    }

    /*
     * 원격 런타임 세션 공급 (원격 머신 3단계 D → 5단계)
     *
     * 변경 전 정책 - (3단계) `start_with` 가 받은 연결로 같은 세션 공급을 돌렸다. 만들자마자 연결 스레드를 띄우고,
     *   끊기면 3초마다 새 스레드로 다시 붙었다.
     * 변경 후 정책 - `start_managed` 공급은 스스로 붙지도 다시 붙지도 않는다. 붙이기는 머신 연결 관리자가 자기 연결
     *   시도 스레드에서 [`Self::connect_now`] 로 하고, 끊김은 `Connected(false)` 갱신으로만 알린다(관리자가 지수 대기로
     *   다시 붙는다). 런타임 자동 시작은 하지 않는다(원격 Mac 의 런타임은 그 Mac 이 띄운다).
     * 변경 이유 - 원격 머신마다 스레드를 "링크 수신 1 + 연결 시도 1" 이내로 두고, 페어링 승인 대기·사용자 조치
     *   필요 상태에서 헛되이 다시 붙지 않게.
     * 영향 범위 - 원격 머신 공급만. 이 Mac 의 `start` 동작은 그대로.
     */
    pub fn start_managed(
        make: impl FnOnce(Arc<dyn Listener>) -> Box<dyn RuntimeLink>,
    ) -> (Arc<Self>, Receiver<SessionUpdate>) {
        Self::start_linked(None, false, make)
    }

    fn start_linked(
        autostart_dir: Option<PathBuf>,
        reconnects: bool,
        make: impl FnOnce(Arc<dyn Listener>) -> Box<dyn RuntimeLink>,
    ) -> (Arc<Self>, Receiver<SessionUpdate>) {
        let (tx, rx): (Sender<SessionUpdate>, Receiver<SessionUpdate>) = channel();
        let feed = Arc::new(SessionFeed {
            client: OnceLock::new(),
            updates: Mutex::new(tx),
            streams: Mutex::new(HashMap::new()),
            connected: AtomicBool::new(false),
            autostart_dir,
            reconnects,
            frames: AtomicBool::new(false),
        });
        let client = make(Arc::new(FeedEvents(Arc::downgrade(&feed))));
        let _ = feed.client.set(client);
        if reconnects {
            let connecting = feed.clone();
            let _ = std::thread::Builder::new()
                .name("com.getbeamlink.workspace.connect".into())
                .spawn(move || connecting.connect());
        }
        (feed, rx)
    }

    /// 지금 붙는다(막는 호출 — 관리자의 연결 시도 스레드에서만). 붙었으면 true.
    pub fn connect_now(self: &Arc<Self>) -> bool {
        self.connect()
    }

    fn client(&self) -> Option<&dyn RuntimeLink> {
        self.client.get().map(|client| client.as_ref())
    }

    /// 런타임과 붙어 있나(메타 발행은 붙어 있을 때만).
    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Acquire)
    }

    fn send_update(&self, update: SessionUpdate) {
        let _ = self
            .updates
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .send(update);
        super::hub::wake();
    }

    fn connect(self: &Arc<Self>) -> bool {
        let Some(client) = self.client() else {
            return false;
        };
        if client.connect().is_err()
            && !self
                .autostart_dir
                .as_deref()
                .is_some_and(|dir| autostart_runtime(dir) && client.connect().is_ok())
        {
            self.send_update(SessionUpdate::Connected(false));
            self.reconnect_later();
            return false;
        }
        // 표시를 먼저 켠다: `Connected(true)` 를 받은 창이 곧바로 크기를 다시 보낼 때 붙은 것으로 보여야 한다
        // (`WorkspaceView::request_size`).
        self.connected.store(true, Ordering::Release);
        self.send_update(SessionUpdate::Connected(true));
        // 새 연결(런타임 재시작일 수 있다): 보이는 터미널은 모두 새 sync 부터.
        self.mark_streams_closed();
        self.refresh();
        self.open_streams();
        // 이 Mac 런타임만: 앱 번들의 런타임이 바뀌었으면 실행 중인 런타임을 무중단 교체한다.
        if self.autostart_dir.is_some() {
            self.upgrade_runtime_if_bundle_changed();
        }
        true
    }

    /*
     * 런타임 버전 감지 → 무중단 교체
     *
     * 변경 전 정책 - 앱이 업데이트돼도 이미 돌던 런타임이 그대로 남았다(버전 비교 없음) — 새 런타임은 재부팅이나
     *   직접 다시 시작할 때까지 적용되지 않았다.
     * 변경 후 정책 - 이 Mac 런타임에 붙을 때마다 `runtime.info` 의 실행 파일 정체를 번들 런타임 파일과 비교해, 다르면
     *   `runtime.upgrade {binary: 번들 경로}` 를 한 번 보낸다. 런타임은 터미널을 이어받은 채 새 바이너리로 바뀌고,
     *   이 연결은 끊겼다가 다시 붙는다(그때는 같으므로 더 보내지 않는다). 교체를 모르는 옛 런타임은 그대로 둔다.
     * 변경 이유 - 업데이트해도 탭·세션이 유지되고 새 런타임이 적용돼야 한다.
     * 영향 범위 - 앱 번들에서 실행한 이 Mac 의 세션 공급(원격 머신·개발 실행은 제외).
     */
    fn upgrade_runtime_if_bundle_changed(self: &Arc<Self>) {
        use super::runtime_upgrade::{
            bundled_runtime, file_identity, first_request, upgrade_needed,
        };
        let Some(bundled) = bundled_runtime() else {
            return;
        };
        let Some(identity) = file_identity(&bundled) else {
            return;
        };
        let path = bundled.display().to_string();
        let feed = Arc::downgrade(self);
        self.request(
            "runtime.info",
            Vec::new(),
            Box::new(move |result| {
                let (Ok(info), Some(feed)) = (result, feed.upgrade()) else {
                    return;
                };
                if !upgrade_needed(&info, identity) {
                    return;
                }
                let pid = info.get("pid").and_then(Json::integer).unwrap_or(0);
                if !first_request(pid, identity) {
                    return;
                }
                eprintln!(
                    "beamlink-app: bundled terminal runtime changed; upgrading runtime {pid} in place"
                );
                // 성공하면 답 대신 연결이 끊긴다(새 런타임이 이어받는다) — 오류일 때만 남긴다.
                feed.request(
                    "runtime.upgrade",
                    vec![("binary".to_string(), Json::String(path))],
                    Box::new(|result| {
                        if let Err(error) = result
                            && !matches!(error, ClientError::Disconnected)
                        {
                            eprintln!("beamlink-app: runtime upgrade failed: {error:?}");
                        }
                    }),
                );
            }),
        );
    }

    fn streams(&self) -> MutexGuard<'_, HashMap<String, StreamSlot>> {
        self.streams.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 페인이 터미널을 보이기 시작한다. 그 터미널의 화면을 돌려주고, 열려 있지 않으면 연다
    /// (실패 뒤 새 페인이 붙어도 다시 시도한다 — 현행 register 와 같다).
    pub fn retain_stream(self: &Arc<Self>, id: &str) -> Option<Arc<TerminalStream>> {
        let stream = {
            let mut streams = self.streams();
            if let Some(slot) = streams.get_mut(id) {
                slot.refs += 1;
                slot.stream.clone()
            } else {
                let stream = TerminalStream::new()?;
                // 새 화면만: 프레임 모드면 전체 화면을 받을 때까지 delta 를 버린다(frame_gate).
                stream.set_frames(self.uses_frames());
                streams.insert(
                    id.to_string(),
                    StreamSlot {
                        stream: stream.clone(),
                        refs: 1,
                        open: false,
                        history_rows: INITIAL_HISTORY_ROWS,
                        reload: None,
                        closed: false,
                    },
                );
                stream
            }
        };
        self.open_stream(id);
        Some(stream)
    }

    /// 프레임 모드 휠(행 수, 음수 = 위로): 원격 런타임이 굴린다 — 마우스 추적·대체 화면·셸 스크롤을 그쪽이 나눈다.
    pub fn scroll(&self, id: &str, rows: i32) {
        if rows == 0 || !self.uses_frames() {
            return;
        }
        let Some(client) = self.client() else { return };
        let field = |key: &str, value: Json| (key.to_string(), value);
        client.send(
            "terminal.scroll",
            vec![
                field("terminalId", Json::String(id.to_string())),
                field(
                    "direction",
                    Json::String(if rows < 0 { "up" } else { "down" }.into()),
                ),
                field(
                    "lines",
                    Json::Number(rows.unsigned_abs().min(500).to_string()),
                ),
            ],
            Box::new(|_| {}),
        );
    }

    /// 페인 하나가 떠났다. 마지막이면 스트림을 닫는다(열기 요청을 보냈으면 응답 전이어도 — 같은
    /// 연결의 요청은 순서대로 처리된다).
    pub fn release_stream(&self, id: &str) {
        let close = {
            let mut streams = self.streams();
            let Some(slot) = streams.get_mut(id) else {
                return;
            };
            slot.refs = slot.refs.saturating_sub(1);
            if slot.refs > 0 {
                return;
            }
            streams.remove(id).is_some_and(|slot| slot.open)
        };
        if close && let Some(client) = self.client() {
            client.send(
                self.close_command(),
                vec![("terminalId".to_string(), Json::String(id.to_string()))],
                Box::new(|_| {}),
            );
        }
    }

    /*
     * 원격 터미널 화면 프레임 모드 (2026-12-16)
     *
     * 변경 전 정책 - 화면은 늘 원시 스트림(`terminal.history` + `terminal.stream.open`, 닫을 때 `stream.close`)이었다.
     * 변경 후 정책 - 관리자가 프레임 모드로 정한 원격 공급은 원시 스트림을 열지 않는다. 화면은 페인 크기 맞추기가
     *   보내는 `terminal.attach`(control, 상대 Host 가 폰 경로로 보낸다)로 구독되고, 렌더된 snapshot·delta 가
     *   미러에 들어온다. 열기는 표시만 하고, 놓을 때는 `terminal.release`. history 채우기·다시 채우기는 하지 않는다
     *   (화면 한 장). 상대가 `frame.overflow` 를 알리면 `terminal.resync` 로 새 화면을 받는다.
     * 변경 이유 - 원격 머신이 느릴 때 폰처럼 최신 화면만 받아 밀리지 않게, 설정으로 두 방식을 비교한다.
     * 영향 범위 - 설정이 켜진 원격 머신 공급. 이 Mac 공급·옛 Host 연결은 그대로.
     */
    pub fn set_frames(&self, on: bool) {
        self.frames.store(on, Ordering::Release);
    }

    pub fn uses_frames(&self) -> bool {
        self.frames.load(Ordering::Acquire)
    }

    /// 페인을 놓을 때 보내는 명령(원시 스트림 닫기 / 프레임 구독 놓기).
    fn close_command(&self) -> &'static str {
        if self.uses_frames() {
            "terminal.release"
        } else {
            "terminal.stream.close"
        }
    }

    /// 보이는 터미널이고 아직 안 열었으면 연다(연결돼 있을 때만).
    pub fn open_stream(self: &Arc<Self>, id: &str) {
        if !self.connected.load(Ordering::Acquire) {
            return;
        }
        let (rows, restore) = {
            let mut streams = self.streams();
            match streams.get_mut(id) {
                Some(slot) if !slot.open && !slot.closed => {
                    slot.open = true;
                    (slot.history_rows, slot.reload.take().flatten())
                }
                _ => return,
            }
        };
        if self.uses_frames() {
            // 구독은 크기 맞추기의 attach 가 한다(이 열기는 표시만).
            self.send_update(SessionUpdate::StreamOpened(id.to_string()));
            return;
        }
        let Some(client) = self.client() else { return };
        /*
         * 원격 탭 열기: 추가 기록은 맨 위에 닿을 때 ("원격 머신에서 탭 클릭 시 터미널 렌더링 느림")
         *
         * 변경 전 정책 - 스트림을 열 때마다 sync(2,000행 포함) 앞에 추가 기록(INITIAL_HISTORY_ROWS, 최대 4 MB)을 받았다.
         *   원격 머신은 탭을 바꿀 때마다 열고 닫으므로 그 수 MB 가 네트워크로 와야 화면이 떴다.
         * 변경 후 정책 - 관리자가 붙이는 공급(원격 머신)은 처음 열 때 추가 기록을 받지 않는다. 더 오래된 행이 있을 수
         *   있다고 표시해 두어, 맨 위에 닿거나 검색하면 지금처럼 최대치로 다시 채운다. 이 Mac 공급은 그대로.
         * 변경 이유 - 원격 탭이 바로 뜨게.
         * 영향 범위 - 원격 머신 원본 출력 탭 열기. sync 의 2,000행은 그대로 보인다.
         */
        if !self.reconnects && rows == INITIAL_HISTORY_ROWS {
            if let Some(stream) = self.stream(id) {
                stream.assume_older_history();
            }
        } else {
            self.request_history(client, id, rows, restore);
        }
        self.send_open(client, id);
    }

    /// 프레임 모드: 상대가 화면이 비었다고 알렸다 — 보고 있으면 새 snapshot 을 받는다.
    fn resync_frames(&self, id: &str) {
        if !self.uses_frames() || !self.shows(id) {
            return;
        }
        if let Some(client) = self.client() {
            client.send(
                "terminal.resync",
                vec![("terminalId".to_string(), Json::String(id.to_string()))],
                Box::new(|_| {}),
            );
        }
    }

    /*
     * 열기 전 출력 채우기
     *
     * 변경 전 정책 - 스트림을 열면 첫 sync(화면)만 받았다. 그 전 출력은 볼 수 없었다(현행 Swift 도 같음).
     * 변경 후 정책 - `terminal.stream.open` 바로 앞에 `terminal.history`(recent·ansi·offset 0)를 보낸다. 런타임은
     *   요청을 차례로 처리하고 읽기 스레드는 응답·sync 를 도착 순서대로 처리하므로, 응답이 먼저 미러에 페이지를
     *   맡기고 이어지는 sync 가 그것을 스크롤백으로 쓴다. 실패하면 페이지 없이 화면만(전과 같음).
     * 변경 이유 - 사용자 결정(2026-12-04, 최대 기능): 페인을 열기 전·런타임 재시작 전 출력까지 위로 스크롤.
     * 영향 범위 - 스트림 열기·다시 채우기 때 history 요청 한 번. 출력이 몰리는 순간에 열면 요청과 sync 사이에
     *   밀려 올라간 몇 줄이 빠질 수 있다(둘 사이 수 ms).
     */
    fn request_history(
        self: &Arc<Self>,
        client: &dyn RuntimeLink,
        id: &str,
        rows: u32,
        restore: Option<usize>,
    ) {
        let feed = Arc::downgrade(self);
        let terminal = id.to_string();
        let field = |key: &str, value: Json| (key.to_string(), value);
        client.send(
            "terminal.history",
            vec![
                field("terminalId", Json::String(id.to_string())),
                field("source", Json::String("recent".into())),
                field("format", Json::String("ansi".into())),
                field("offset", Json::Number("0".into())),
                field("lines", Json::Number(rows.to_string())),
                field("maxBytes", Json::Number(HISTORY_MAX_BYTES.to_string())),
                // 미러가 그림을 직접 그리고 이 행들을 sync 와 글자로 맞춰 본다 — 그림 자리표시를 그대로 받는다.
                field("keepPlaceholders", Json::Bool(true)),
            ],
            Box::new(move |result| {
                let Ok(data) = result else { return };
                let Some(read) = data.get("read") else { return };
                let Some(text) = read.get("text").and_then(Json::as_str) else {
                    return;
                };
                let has_more = matches!(read.get("hasMore"), Some(Json::Bool(true)));
                if let Some(stream) = feed.upgrade().and_then(|feed| feed.stream(&terminal)) {
                    stream.set_prefill(text.as_bytes().to_vec(), restore, has_more);
                }
            }),
        );
    }

    /*
     * history 최대치로 다시 채우기
     *
     * 변경 전 정책 - (없음) 스트림을 열 때 한 번만 채웠다.
     * 변경 후 정책 - 맨 위에 닿거나 검색을 시작하면 그 스트림을 닫고(`stream.close`), 런타임이 옛 구독의 남은
     *   이벤트를 다 보낸 뒤 보내는 `terminal.stream.ended` 를 받으면 history 최대치 + `stream.open` 으로 다시 연다.
     *   새 sync 뒤 맨 아래에서 `restore` 행 올라간 자리로 돌아간다. 이후 끊겨 다시 열 때도 최대치를 쓴다.
     * 변경 이유 - 열린 채로 `stream.open` 을 다시 보내면 옛 구독의 `ended` 가 새 sync 뒤에 와 한 번 더 열리고
     *   (스크롤 자리 유실, E2E 로 확인), 출력이 흐르는 중이면 옛 구독에 쌓인 출력이 새 sync 뒤에 섞인다.
     *   `ended` 는 옛 구독의 마지막 메시지라 그 뒤에 열면 섞일 것이 없다.
     * 영향 범위 - 다시 채우는 그 스트림. 닫혀 있는 동안(수 ms) 화면은 마지막 상태 그대로다.
     */
    pub fn reload_history(self: &Arc<Self>, id: &str, restore: Option<usize>) {
        // 프레임 모드는 화면 한 장이라 다시 채울 스크롤백이 없다.
        if !self.connected.load(Ordering::Acquire) || self.uses_frames() {
            return;
        }
        {
            let mut streams = self.streams();
            let Some(slot) = streams.get_mut(id) else {
                return;
            };
            if !slot.open || slot.reload.is_some() {
                return;
            }
            slot.history_rows = MAX_HISTORY_ROWS;
            slot.reload = Some(restore);
        }
        let Some(client) = self.client() else { return };
        client.send(
            "terminal.stream.close",
            vec![("terminalId".to_string(), Json::String(id.to_string()))],
            Box::new(|_| {}),
        );
    }

    fn send_open(self: &Arc<Self>, client: &dyn RuntimeLink, id: &str) {
        let feed = Arc::downgrade(self);
        let terminal = id.to_string();
        client.send(
            "terminal.stream.open",
            vec![("terminalId".to_string(), Json::String(id.to_string()))],
            Box::new(move |opened| {
                let Some(feed) = feed.upgrade() else { return };
                match opened {
                    Ok(_) => feed.send_update(SessionUpdate::StreamOpened(terminal)),
                    Err(error) => {
                        if let Some(slot) = feed.streams().get_mut(&terminal) {
                            slot.open = false;
                        }
                        feed.send_update(SessionUpdate::StreamFailed {
                            id: terminal,
                            error,
                        });
                    }
                }
            }),
        );
    }

    /*
     * 목록 갱신 뒤 화면 다시 열기 (현행 refresh 끝 `ensureStream`)
     *
     * 변경 전 정책 - 목록을 받을 때마다 열리지 않은 슬롯을 모두 다시 열었다. 새 셸로 다시 시작한 직후 페인이
     *   새 세션으로 바뀌기 전에 갱신이 오면 방금 닫은 옛 id 를 다시 열어 `STREAM_UNAVAILABLE` 을 받았고, 그 옛
     *   세션이 아직 "복원 세션"으로 표에 있으면 새 셸을 한 번 더 만들 수 있었다(T5 VM 에서 옛 id 재요청 확인).
     * 변경 후 정책 - 현행처럼 새 목록에 있는 터미널만 다시 연다. 연결 직후 열기·`stream.ended` 다시 열기·
     *   "다시 연결" 단추는 그대로.
     * 변경 이유 - 현행과 같은 동작(닫히거나 없는 세션은 다시 열지 않는다).
     * 영향 범위 - 목록 갱신 때의 자동 다시 열기만.
     */
    fn reopen_listed(self: &Arc<Self>, listed: &HashSet<String>) {
        let ids: Vec<String> = self
            .streams()
            .iter()
            .filter(|(id, slot)| !slot.open && listed.contains(*id))
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            self.open_stream(&id);
        }
    }

    /// 보이는 터미널 중 열지 않은 것을 모두 연다.
    fn open_streams(self: &Arc<Self>) {
        let ids: Vec<String> = self
            .streams()
            .iter()
            .filter(|(_, slot)| !slot.open)
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            self.open_stream(&id);
        }
    }

    fn mark_streams_closed(&self) {
        for slot in self.streams().values_mut() {
            slot.open = false;
        }
    }

    /// 그 터미널을 보이는 페인이 있나(늦게 온 실패를 버릴 때).
    pub fn shows(&self, id: &str) -> bool {
        self.streams().contains_key(id)
    }

    /// 그 터미널의 화면(보이는 페인이 있을 때만).
    pub fn stream(&self, id: &str) -> Option<Arc<TerminalStream>> {
        self.streams().get(id).map(|slot| slot.stream.clone())
    }

    /// 읽기 스레드: 원시 스트림 사건을 미러에 넣고, 필요하면 UI 에 알린다.
    fn stream_event(&self, id: &str, event: &StreamEvent) {
        let Some(stream) = self.stream(id) else {
            return;
        };
        // 프레임 모드: 전체 화면 전 delta 는 버리고 새 화면을 청한다(TerminalStream::frame_gate).
        let (apply, ask) = stream.frame_gate(event);
        if ask {
            self.resync_frames(id);
        }
        if !apply {
            return;
        }
        if stream.apply(event) {
            self.send_update(SessionUpdate::Screen(id.to_string()));
        }
    }

    /// 런타임이 스트림을 끊었다(뒤처짐 등): 보이고 있으면 새 sync 로 다시 연다.
    fn stream_ended(self: &Arc<Self>, id: &str) {
        if let Some(slot) = self.streams().get_mut(id) {
            slot.open = false;
        }
        self.open_stream(id);
    }

    fn reconnect_later(self: &Arc<Self>) {
        // 관리자가 붙이는 공급(원격 머신)은 관리자가 다시 붙인다.
        if !self.reconnects {
            return;
        }
        let feed = Arc::downgrade(self);
        let _ = std::thread::Builder::new()
            .name("com.getbeamlink.workspace.reconnect".into())
            .spawn(move || {
                std::thread::sleep(RECONNECT_AFTER);
                if let Some(feed) = feed.upgrade() {
                    feed.connect();
                }
            });
    }

    /// `terminal.create`. 답은 `CreateResult{token}` 으로 같은 채널에 — 목록 갱신과 같은
    /// 순서로 도착하므로, 뒤이은 목록보다 먼저 처리된다.
    pub fn create(self: &Arc<Self>, fields: Vec<(String, Json)>, token: u64) {
        let Some(client) = self.client() else { return };
        let feed = Arc::downgrade(self);
        client.send(
            "terminal.create",
            fields,
            Box::new(move |created| {
                let Some(feed) = feed.upgrade() else { return };
                // 응답은 `{terminal: {terminalId, …}}`.
                let result = created.map(|data| {
                    data.get("terminal")
                        .and_then(|t| t.get("terminalId"))
                        .and_then(Json::as_str)
                        .unwrap_or_default()
                        .to_string()
                });
                feed.send_update(SessionUpdate::CreateResult { token, result });
            }),
        );
    }

    /// `terminal.close`. 사라지는 것은 `terminal.closed` 이벤트로 온다.
    pub fn close_terminal(&self, id: &str) {
        // 닫은 세션은 페인이 새 세션으로 바뀌거나 사라질 때까지 다시 열지 않는다(목록 갱신·재연결이 옛 id 를
        // 다시 열어 STREAM_UNAVAILABLE 을 받고 복원 세션으로 오인해 새 셸을 또 만드는 일을 막는다).
        if let Some(slot) = self.streams().get_mut(id) {
            slot.closed = true;
        }
        if let Some(client) = self.client() {
            client.send(
                "terminal.close",
                vec![("terminalId".to_string(), Json::String(id.to_string()))],
                Box::new(|_| {}),
            );
        }
    }

    /*
     * 세션 이름 변경 (현행 `renameSession`)
     *
     * 변경 전 정책 - (포팅판) 세션 이름을 바꿀 수 없었다(탭 제목만 로컬로 바꿨다).
     * 변경 후 정책 - 앞뒤 공백을 빼고 비면 무시, 아니면 `terminal.rename` 을 보내고 응답이 오면 목록을 다시
     *   받는다(런타임은 이름 변경 이벤트를 보내지 않는다). 64자(런타임 상한)를 넘으면 앞 64자로 자른다 —
     *   현행은 그대로 보내 조용히 실패했다(외부 계약이 아닌 결함이라 재현하지 않는다). 동시 변경은 마지막
     *   쓰기가 이긴다(현행과 같음 — 앱 측 비교·CAS 없음).
     * 변경 이유 - 현행 기능 유지: 이름이 런타임에 남아 폰 세션 목록·재시작 뒤에도 보인다.
     * 영향 범위 - 그 세션의 런타임 라벨(폰·다른 Mac 에도 보임)과 목록 갱신 한 번.
     */
    pub fn rename_terminal(self: &Arc<Self>, id: &str, label: &str) {
        let label: String = label.trim().chars().take(MAX_LABEL_CHARS).collect();
        if label.is_empty() {
            return;
        }
        let Some(client) = self.client() else { return };
        let feed = Arc::downgrade(self);
        client.send(
            "terminal.rename",
            vec![
                ("terminalId".to_string(), Json::String(id.to_string())),
                ("label".to_string(), Json::String(label)),
            ],
            Box::new(move |_| {
                if let Some(feed) = feed.upgrade() {
                    feed.refresh();
                }
            }),
        );
    }

    /// 런타임 요청 하나(답은 연결 스레드에서 `done`). 런타임에 닿지 못하면 바로 `Disconnected`.
    pub fn request(
        &self,
        method: &str,
        fields: Vec<(String, Json)>,
        done: Box<dyn FnOnce(Result<Json, ClientError>) + Send>,
    ) {
        match self.client() {
            Some(client) => client.send(method, fields, done),
            None => done(Err(ClientError::Disconnected)),
        }
    }

    /// 키 입력을 그 터미널로(결과를 기다리지 않는다).
    pub fn write(&self, id: &str, bytes: &[u8]) {
        if let Some(client) = self.client() {
            client.write(id, bytes);
        }
    }

    /// 지금 보이는 화면 글자(컨트롤룸·작성 도우미). 결과는 연결 스레드에서 `done` 으로 온다.
    /// 런타임에 닿지 못하면 바로 오류로 부른다.
    pub fn read_screen(&self, id: &str, done: Box<dyn FnOnce(Result<String, String>) + Send>) {
        let Some(client) = self.client() else {
            done(Err(tr("The terminal runtime is not reachable.")));
            return;
        };
        client.send(
            "terminal.history",
            vec![
                ("terminalId".into(), Json::String(id.to_string())),
                ("source".into(), Json::String("visible".into())),
                ("format".into(), Json::String("text".into())),
                (
                    "maxBytes".into(),
                    Json::Number(SCREEN_MAX_BYTES.to_string()),
                ),
            ],
            Box::new(move |result| {
                done(match result {
                    Ok(data) => Ok(data
                        .get("read")
                        .and_then(|r| r.get("text"))
                        .and_then(Json::as_str)
                        .unwrap_or_default()
                        .to_string()),
                    Err(error) => Err(super::session_requests::error_text(&error)),
                })
            }),
        );
    }

    /// 크기 주도권: 처음이면 attach(control), 그 뒤에는 resize. 결과는 채널로 온다. `cell_px` 가 있으면
    /// 칸 픽셀도 함께 알린다(kitty 그림 — 옛 런타임은 모르는 필드를 무시한다).
    pub fn drive(
        self: &Arc<Self>,
        id: &str,
        cols: u16,
        rows: u16,
        cell_px: Option<(u32, u32)>,
        control: bool,
    ) {
        let Some(client) = self.client() else { return };
        let feed = Arc::downgrade(self);
        let id_owned = id.to_string();
        let completion: Box<dyn FnOnce(Result<Json, ClientError>) + Send> =
            Box::new(move |result| {
                if let (Err(error), Some(feed)) = (result, feed.upgrade()) {
                    feed.send_update(SessionUpdate::ResizeFailed {
                        id: id_owned.clone(),
                        error,
                    });
                }
            });
        if control {
            client.attach_control(id, cols, rows, cell_px, completion);
        } else {
            client.resize(id, cols, rows, cell_px, completion);
        }
    }

    /// `workspace.meta.set`. 받아들여지면 `MetaPublished`. 옛 런타임(명령 없음)·끊김은 조용히
    /// 넘긴다(현행 — 다음 변경이나 다시 연결 때 또 보낸다).
    pub fn publish_meta(self: &Arc<Self>, meta: Json) {
        if !self.connected.load(Ordering::Acquire) {
            return;
        }
        let Some(client) = self.client() else { return };
        let feed = Arc::downgrade(self);
        let sent = meta.to_compact_string();
        client.send(
            "workspace.meta.set",
            vec![("meta".to_string(), meta)],
            Box::new(move |result| {
                if let (Ok(_), Some(feed)) = (result, feed.upgrade()) {
                    feed.send_update(SessionUpdate::MetaPublished(sent));
                }
            }),
        );
    }

    /// 창이 닫혔다: 보이던 화면 스트림을 모두 닫고 잊는다(연결은 허브가 계속 쓴다).
    pub fn release_all_streams(&self) {
        let open: Vec<String> = {
            let mut streams = self.streams();
            let open = streams
                .iter()
                .filter(|(_, slot)| slot.open)
                .map(|(id, _)| id.clone())
                .collect();
            streams.clear();
            open
        };
        let Some(client) = self.client() else { return };
        for id in open {
            client.send(
                self.close_command(),
                vec![("terminalId".to_string(), Json::String(id))],
                Box::new(|_| {}),
            );
        }
    }

    /// list → statuses.
    pub fn refresh(self: &Arc<Self>) {
        let Some(client) = self.client() else { return };
        let feed = Arc::downgrade(self);
        client.send(
            "terminal.list",
            Vec::new(),
            Box::new(move |listed| {
                let Some(feed) = feed.upgrade() else { return };
                let Ok(list) = listed else { return };
                let listed = listed_ids(&list);
                feed.send_update(SessionUpdate::List(list));
                // 복원되어 이제 목록에 나타난 세션 등, 열리지 않은 화면을 다시 시도한다(현행 refresh 끝).
                feed.reopen_listed(&listed);
                let Some(client) = feed.client() else { return };
                let after = Arc::downgrade(&feed);
                client.send(
                    "terminal.statuses",
                    Vec::new(),
                    Box::new(move |statuses| {
                        if let (Some(feed), Ok(statuses)) = (after.upgrade(), statuses) {
                            feed.send_update(SessionUpdate::Statuses(statuses));
                        }
                    }),
                );
            }),
        );
    }
}

impl Drop for SessionFeed {
    fn drop(&mut self) {
        if let Some(client) = self.client.get() {
            client.close();
        }
    }
}

struct FeedEvents(Weak<SessionFeed>);

impl Listener for FeedEvents {
    fn stream(&self, terminal_id: &str, event: StreamEvent) {
        if let Some(feed) = self.0.upgrade() {
            feed.stream_event(terminal_id, &event);
        }
    }

    fn event(&self, event: &Json) {
        let Some(feed) = self.0.upgrade() else { return };
        match event.get("type").and_then(Json::as_str) {
            Some("agent.status") => feed.send_update(SessionUpdate::Status(event.clone())),
            Some("frame.overflow") => {
                if let Some(id) = event.get("terminalId").and_then(Json::as_str) {
                    feed.resync_frames(id);
                }
            }
            Some("terminal.stream.ended") => {
                if let Some(id) = event.get("terminalId").and_then(Json::as_str) {
                    feed.stream_ended(id);
                }
            }
            Some("terminal.closed") => {
                if let Some(id) = event.get("terminalId").and_then(Json::as_str) {
                    // 끝난 세션의 스트림은 런타임이 이미 거뒀다(현행 openStreams.remove).
                    if let Some(slot) = feed.streams().get_mut(id) {
                        slot.open = false;
                    }
                    feed.send_update(SessionUpdate::Closed(id.to_string()));
                }
            }
            Some("terminal.created") => {
                let id = event
                    .get("terminal")
                    .and_then(|t| t.get("terminalId"))
                    .and_then(Json::as_str);
                if let Some(id) = id {
                    let cwd = event.get("cwd").and_then(Json::as_str).map(str::to_string);
                    feed.send_update(SessionUpdate::Created {
                        id: id.to_string(),
                        cwd,
                    });
                }
                feed.refresh();
            }
            /*
             * 폰발 프로젝트 추가·제거 (현행 `WorkspaceStore` 이벤트 처리 355-382행)
             *
             * 변경 전 정책 - (포팅판) 목록만 다시 받고 프로젝트는 등록·제거하지 않았다 — 폰에서 더한 프로젝트가
             *   Mac 목록·폰 허브에 나타나지 않았다.
             * 변경 후 정책 - 빈 path 가 아니면 ProjectAdd/ProjectRemove 를 넘긴다(창이 있으면 창, 없으면 허브가
             *   등록·제거하고 메타를 다시 올린다). 목록 다시 받기는 그대로.
             * 변경 이유 - 현행 기능 유지(폰 허브의 프로젝트 추가·제거).
             * 영향 범위 - 런타임이 중계하는 두 이벤트만.
             */
            Some(kind @ ("workspace.project.add" | "workspace.project.remove")) => {
                if let Some(path) = event
                    .get("path")
                    .and_then(Json::as_str)
                    .filter(|p| !p.is_empty())
                {
                    let path = path.to_string();
                    feed.send_update(if kind == "workspace.project.add" {
                        SessionUpdate::ProjectAdd(path)
                    } else {
                        SessionUpdate::ProjectRemove(path)
                    });
                }
                feed.refresh();
            }
            Some("terminal.updated" | "terminals.restored" | "runtime.ready") => feed.refresh(),
            _ => {}
        }
    }

    fn disconnected(&self) {
        if let Some(feed) = self.0.upgrade() {
            feed.connected.store(false, Ordering::Release);
            feed.mark_streams_closed();
            feed.send_update(SessionUpdate::Connected(false));
            feed.reconnect_later();
        }
    }
}

impl WorkspaceView {
    /*
     * 창의 세션 연결
     *
     * 변경 전 정책 - 창마다 `SessionFeed` 를 새로 만들어 붙었다. 런타임에 붙는 것은 창이 열려 있을 때뿐이었고,
     *   창을 닫으면 연결이 끊겨 폰이 받던 `workspace.meta`·세션 이벤트도 멈췄다(현행은 앱 전역 스토어가 계속
     *   붙어 있었다).
     * 변경 후 정책 - 앱 런치에서 만든 허브(`workspace::hub`)의 피드를 빌려 쓴다(연결 하나). 갱신은 허브가 자기
     *   세션 표에 적용한 뒤 이 창으로 넘겨 준다. 허브가 없으면(시험·홈 폴더 없음) 전처럼 창이 직접 붙는다.
     * 변경 이유 - 현행과 같은 "앱이 켜져 있으면 언제나 붙어 있음"과 폰 허브용 메타 발행.
     * 영향 범위 - 세션 표·사건의 출처만. 탭·화면 스트림·요청 경로는 그대로.
     */
    pub(super) fn start_sessions(&mut self, cx: &mut Context<Self>) {
        if self.session_feed.is_some() {
            return;
        }
        if let Some(hub) = super::hub::Hub::global() {
            let feed = hub.feed().clone();
            hub.attach_window(cx.weak_entity());
            self.hub_attached = true;
            // 앱 런치 뒤 나중에 연 창: 허브는 이미 붙어 있어 Connected·첫 목록이 다시 오지 않는다. 지금 연결
            // 상태를 바로 쓰고(그리기 중이라 갱신 적용 대신 필드), 목록은 다시 받아 허브 루프로 넘겨받는다.
            if feed.is_connected() {
                self.runtime_connected = true;
                self.runtime_tried = true;
                feed.refresh();
            }
            self.session_feed = Some(feed);
            return;
        }
        let Some(dir) = runtime_dir() else { return };
        let (feed, rx) = SessionFeed::start(&dir);
        self.session_feed = Some(feed);
        let rx = Arc::new(Mutex::new(rx));
        cx.spawn(async move |view, cx| {
            loop {
                let source = rx.clone();
                // 하나를 기다린 뒤 쌓인 것을 함께 꺼낸다(출력 폭주 때 UI 깨우기를 줄인다).
                let Some(updates) = cx
                    .background_executor()
                    .spawn(async move {
                        let source = source.lock().ok()?;
                        let mut updates = vec![source.recv().ok()?];
                        while updates.len() < DRAIN_BATCH {
                            match source.try_recv() {
                                Ok(update) => updates.push(update),
                                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
                            }
                        }
                        Some(updates)
                    })
                    .await
                else {
                    break;
                };
                let applied = view.update(cx, |view, cx| {
                    for update in updates {
                        view.apply_session_update(update, cx);
                    }
                });
                if applied.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// 허브가 넘긴 세션 갱신 하나(허브가 자기 표에 적용한 뒤). 허브가 없을 때의 직접 경로와 같다.
    pub(super) fn apply_hub_update(&mut self, update: SessionUpdate, cx: &mut Context<Self>) {
        self.apply_session_update(update, cx);
    }

    /// 탭 제목: 사용자가 붙인 이름, 없으면 포커스 페인 세션의 표시 이름, 그다음 페인 기본값. 원격 세션이면
    /// 머신 이름을 붙인다(원격 머신 5단계).
    pub(super) fn tab_label(&self, tab: &Tab) -> String {
        if tab.title.as_deref().is_some_and(|t| !t.trim().is_empty()) {
            return tab_title(tab);
        }
        let focused = tab
            .focused_pane
            .and_then(|p| tab.root.content(p))
            .or_else(|| tab.root.leaves().first().map(|(_, c)| *c));
        if let Some((machine, id)) = focused.and_then(|c| c.remote_terminal()) {
            let session = self
                .remote_session(machine, id)
                .and_then(|s| s.tab_name())
                .unwrap_or_else(|| tr("Shell"));
            let name = self
                .machine_name(machine)
                .unwrap_or_else(|| tr("Removed Machine"));
            return format!("{session} · {name}");
        }
        // 에이전트가 돌면 그 에이전트가 정한 제목이 먼저다(`Session::tab_name`).
        self.tab_session(tab)
            .map(|s| s.tab_name().unwrap_or_else(|| tr("Shell")))
            .unwrap_or_else(|| tab_title(tab))
    }

    /// 탭이 보여 주는 세션이 정확히 하나면 그 세션(현행 탭 메뉴 `sessions.count == 1`).
    pub(super) fn single_session(&self, tab: &Tab) -> Option<&Session> {
        let mut ids: Vec<&str> = tab
            .root
            .leaves()
            .into_iter()
            .filter_map(|(_, c)| c.terminal_id())
            .filter(|id| self.sessions.get(id).is_some())
            .collect();
        ids.sort_unstable();
        ids.dedup();
        match ids.as_slice() {
            [only] => self.sessions.get(only),
            _ => None,
        }
    }

    /// 탭의 포커스 페인(없으면 첫 페인)이 보이는 세션.
    pub(super) fn tab_session(&self, tab: &Tab) -> Option<&Session> {
        let terminal = tab
            .focused_pane
            .and_then(|p| tab.root.terminal_id(p))
            .or_else(|| {
                tab.root
                    .leaves()
                    .into_iter()
                    .find_map(|(_, c)| c.terminal_id())
            })?;
        self.sessions.get(terminal)
    }

    /*
     * 탭 아이콘 상태 색 — 원격 세션 포함
     *
     * 변경 전 정책 - 탭 안 이 Mac 터미널 페인의 세션 상태만 봤다. 원격 머신 세션 탭은 늘 상태 색이 없었다.
     * 변경 후 정책 - 원격 터미널 페인은 그 머신 세션 표의 상태를 함께 본다(머신이 붙어 있을 때만 — 끊기면 마지막
     *   표는 낡았으므로 색을 칠하지 않는다). 탭의 상태는 모든 페인 중 가장 급한 것.
     * 변경 이유 - 원격 세션 탭에서도 에이전트 작업 중·입력 대기를 탭 아이콘으로 보게(사용자 요청 2026-12-14).
     * 영향 범위 - 탭 줄 아이콘 색·입력 대기 테두리. 이 Mac 탭은 그대로.
     */
    /// 탭 안 세션 중 가장 급한 상태(blocked < working < …).
    pub(super) fn tab_status(&self, tab: &Tab) -> Option<SessionStatus> {
        let machines = self.machines();
        tab_status_of(
            tab,
            |id| self.sessions.get(id).map(|s| s.status),
            |machine, id| {
                let machines = machines.as_ref()?;
                if !machines.is_connected(machine) {
                    return None;
                }
                machines.session(machine, id).map(|s| s.status)
            },
        )
    }

    /// 지금 폴더(없으면 기타)의 탭 없는 세션. 런타임과 끊겨 있으면 없음(목록이 낡았고 열어도
    /// 붙을 수 없다).
    pub(super) fn background_sessions(&self) -> Vec<Session> {
        if !self.runtime_connected {
            return Vec::new();
        }
        let folder = self
            .arrangement
            .active_scope
            .clone()
            .filter(|s| !s.is_empty());
        let index = self.folder_index();
        let shown = self.arrangement.shown_terminals();
        let fallback = tr("Shell");
        self.sessions
            .background(
                folder.as_deref(),
                &shown,
                |s| self.session_folder(&index, s),
                &fallback,
            )
            .into_iter()
            .cloned()
            .collect()
    }

    /// 세션이 속한 폴더: 이 Mac 에서 만들 때 고정한 폴더(sessionScopes), 없으면 cwd 가 속한
    /// 가장 깊은 등록 폴더. 둘 다 없으면 기타(None).
    pub(super) fn session_folder(&self, index: &FolderIndex, session: &Session) -> Option<String> {
        super::meta::session_folder(self.arrangement.session_scopes.as_ref(), index, session)
    }

    /// 기존 터미널 피커: 탭 없는 세션 — 이름, 상태·폴더. 고르면 지금 폴더에 새 탭으로.
    pub(super) fn open_session_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sessions = self.background_sessions();
        if sessions.is_empty() {
            return;
        }
        let home = self.home.clone();
        let items = sessions
            .iter()
            .map(|s| {
                let mut detail = vec![tr(s.status.label())];
                if s.restored_without_process {
                    detail.push(tr("Restarted"));
                }
                if let Some(cwd) = &s.cwd {
                    detail.push(match cwd.strip_prefix(&home) {
                        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
                            format!("~{rest}")
                        }
                        _ => cwd.clone(),
                    });
                }
                PickerItem {
                    detail: Some(detail.join(" · ")),
                    keywords: [s.id.clone()]
                        .into_iter()
                        .chain(s.agent.clone())
                        .chain(s.process.clone())
                        .collect(),
                    ..PickerItem::new(
                        s.id.clone(),
                        s.display_name().unwrap_or_else(|| tr("Shell")),
                    )
                }
            })
            .collect();
        self.open_picker_overlay(
            PickerPurpose::Sessions,
            tr("Open Existing Terminal…"),
            items,
            None,
            window,
            cx,
        );
    }

    /// 세션 하나를 지금 폴더의 새 탭으로 연다(이미 탭에 있으면 그 탭으로).
    pub(super) fn open_session_tab(&mut self, terminal: &str, cx: &mut Context<Self>) {
        let scope = self
            .arrangement
            .active_scope
            .clone()
            .filter(|s| !s.is_empty());
        let existing = self
            .arrangement
            .tabs
            .iter()
            .find(|t| {
                t.root
                    .leaves()
                    .into_iter()
                    .any(|(_, c)| c.terminal_id() == Some(terminal))
            })
            .map(|t| t.id);
        let id = match existing {
            Some(id) => id,
            None => {
                let mut random = beamlink_host::SystemRandom;
                let tab_id = beamlink_host::random_uuid(&mut random);
                let pane = beamlink_host::random_uuid(&mut random);
                let mut tab = Tab::new(
                    tab_id,
                    Node::leaf(pane, PaneContent::Terminal(terminal.to_string())),
                    scope,
                );
                tab.focused_pane = Some(pane);
                self.arrangement.tabs.push(tab);
                tab_id
            }
        };
        // 다시 열었으니 "탭만 닫기" 기록에서 뺀다.
        if let Some(dismissed) = &mut self.arrangement.dismissed_sessions {
            dismissed.retain(|d| d != terminal);
        }
        self.select_tab(id, cx);
    }

    fn apply_session_update(&mut self, update: SessionUpdate, cx: &mut Context<Self>) {
        match update {
            SessionUpdate::CreateResult { token, result } => {
                self.finish_create(token, result, cx);
                return;
            }
            // 화면 바뀜은 그 페인만 다시 그린다(창 전체를 다시 그리지 않는다).
            SessionUpdate::Screen(id) => {
                self.terminal_screen_changed(None, &id, cx);
                return;
            }
            SessionUpdate::StreamOpened(id) => {
                self.stream_opened(&id, cx);
                return;
            }
            SessionUpdate::StreamFailed { id, error } => {
                self.stream_failed(&id, error, cx);
                return;
            }
            SessionUpdate::ResizeFailed { id, error } => {
                self.size_drive.failed(&id);
                // 끊김은 알리지 않는다: 다시 붙으면 크기를 다시 보낸다(`resend_sizes`).
                let Some(detail) = super::terminal::attach::resize_problem(error) else {
                    return;
                };
                self.report_problem(
                    super::toast::ProblemKind::Error,
                    tr("Couldn't resize the terminal"),
                    Some(detail),
                    cx,
                );
                return;
            }
            /*
             * 폰발 프로젝트 추가·제거 (현행 `WorkspaceStore` 355-382행)
             *
             * 변경 전 정책 - (포팅판) 목록만 다시 받고 프로젝트는 등록·제거하지 않았다.
             * 변경 후 정책 - 창이 보이는 목록·사이드바·탭 소속을 그 자리에서 고치고 상태 파일에 쓴다. 폰에서
             *   더해도 창이 보는 폴더는 그대로 둔다(Swift 앱은 바꿨다). 창이 없으면
             *   허브가 같은 순수 함수로 처리한다.
             * 변경 이유 - 현행 기능 유지(폰 허브에서 프로젝트 추가·제거).
             * 영향 범위 - 그 프로젝트의 목록·사이드바 기억·탭 소속과 `workspace-projects.json`.
             */
            SessionUpdate::ProjectAdd(path) => {
                self.add_project_from_phone(&path, cx);
                return;
            }
            SessionUpdate::ProjectRemove(path) => {
                self.remove_project(&path, cx);
                return;
            }
            _ => {}
        }
        let listed = matches!(update, SessionUpdate::List(_) | SessionUpdate::Closed(_));
        if matches!(update, SessionUpdate::Connected(false)) {
            // 재연결하면 새 연결에서 다시 attach 해야 한다.
            self.size_drive.disconnected();
        }
        if matches!(update, SessionUpdate::Connected(true)) {
            self.resend_sizes(None, cx);
        }
        if matches!(update, SessionUpdate::Connected(_)) {
            self.runtime_tried = true;
        }
        update.apply(&mut self.sessions, &mut self.runtime_connected);
        if listed {
            self.sessions_changed(cx);
        }
        cx.notify();
    }
}

impl SessionUpdate {
    /// 세션 표와 연결 상태에 적용한다(뷰·시험이 같이 쓴다).
    pub fn apply(self, table: &mut SessionTable, connected: &mut bool) {
        match self {
            Self::List(list) => table.apply_list(&list),
            Self::Statuses(statuses) => table.apply_statuses(&statuses),
            Self::Status(status) => table.apply_status(&status),
            Self::Closed(id) => {
                table.remove(&id);
            }
            Self::Created { id, cwd } => table.note_created(&id, cwd),
            Self::Connected(on) => *connected = on,
            // 탭·페인을 다루는 일이라 뷰가 직접 처리한다(`finish_create`, `terminal/attach.rs`).
            Self::CreateResult { .. }
            | Self::Screen(_)
            | Self::StreamOpened(_)
            | Self::ResizeFailed { .. }
            | Self::StreamFailed { .. }
            | Self::ProjectAdd(_)
            | Self::ProjectRemove(_)
            | Self::MetaPublished(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 격리된 실제 런타임 상대 E2E: 연결 → 목록, 세션 생성 이벤트 → 목록 다시, 닫기 →
    /// 지움. 런타임 바이너리가 있어야 하므로 기본 실행에서 빠진다:
    /// `BEAMLINK_TEST_RUNTIME=<경로> cargo test -p beamlink-app session_feed_e2e -- --ignored`.
    /// 상태 폴더·HOME 은 임시 폴더 — 이 Mac 의 런타임·세션은 건드리지 않는다.
    #[test]
    #[ignore = "needs BEAMLINK_TEST_RUNTIME (real terminal runtime binary)"]
    fn session_feed_e2e_against_isolated_runtime() {
        let Some(binary) = std::env::var_os("BEAMLINK_TEST_RUNTIME") else {
            return;
        };
        let root = PathBuf::from(format!("/tmp/blsf{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let state = root.join("s");
        let home = root.join("h");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        /// 실패(panic)해도 런타임을 끄고 임시 폴더를 지운다.
        struct Cleanup(std::process::Child, PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
                let _ = std::fs::remove_dir_all(&self.1);
            }
        }
        let runtime = std::process::Command::new(binary)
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
        let _cleanup = Cleanup(runtime, root.clone());
        for _ in 0..100 {
            if state.join("gui.sock").exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(state.join("gui.sock").exists(), "runtime made no gui.sock");

        let (feed, rx) = SessionFeed::start(&state);
        let mut table = SessionTable::default();
        let mut connected = false;
        // `until` 이 참이 될 때까지 갱신을 적용한다(10초).
        let pump = |table: &mut SessionTable,
                    connected: &mut bool,
                    until: &dyn Fn(&SessionTable, bool) -> bool| {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while !until(table, *connected) {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                assert!(!left.is_zero(), "timed out: {table:?}");
                if let Ok(update) = rx.recv_timeout(left) {
                    update.apply(table, connected);
                }
            }
        };
        pump(&mut table, &mut connected, &|t, c| c && t.loaded);
        assert!(table.sessions.is_empty());

        // 다른 클라이언트가 세션을 만든다(폰·다른 창처럼) → created 이벤트로 목록 다시.
        struct Quiet;
        impl Listener for Quiet {
            fn stream(&self, _: &str, _: StreamEvent) {}
            fn event(&self, _: &Json) {}
            fn disconnected(&self) {}
        }
        let other = GuiClient::new(&state, Arc::new(Quiet));
        other.connect().unwrap();
        let (tx, created) = channel();
        let field = |k: &str, v: Json| (k.to_string(), v);
        other.send(
            "terminal.create",
            vec![
                field("cwd", Json::String(home.display().to_string())),
                field("label", Json::String("e2e-one".into())),
                field("cols", Json::Number("80".into())),
                field("rows", Json::Number("24".into())),
            ],
            Box::new(move |result| {
                // 응답은 `{terminal: {terminalId, …}}`.
                let _ = tx.send(result.map(|d| {
                    d.get("terminal")
                        .and_then(|t| t.get("terminalId"))
                        .and_then(Json::as_str)
                        .unwrap_or_default()
                        .to_string()
                }));
            }),
        );
        let id = created
            .recv_timeout(Duration::from_secs(10))
            .unwrap()
            .unwrap();
        // 생성 이벤트가 cwd 를 먼저 적고, 이어지는 목록이 라벨을 채운다.
        pump(&mut table, &mut connected, &|t, _| {
            t.get(&id).is_some_and(|s| s.label.is_some())
        });
        let session = table.get(&id).unwrap();
        assert_eq!(session.display_name().as_deref(), Some("e2e-one"));
        assert_eq!(session.cwd.as_deref(), Some(home.to_str().unwrap()));
        // 탭 없는 세션으로 보인다(그 폴더 기준).
        let home_text = home.display().to_string();
        let background = table.background(
            Some(&home_text),
            &std::collections::HashSet::new(),
            |s| (s.cwd.as_deref() == Some(home_text.as_str())).then(|| home_text.clone()),
            "Shell",
        );
        assert_eq!(background.len(), 1);

        // 닫으면 terminal.closed 로 지워진다.
        other.send(
            "terminal.close",
            vec![field("terminalId", Json::String(id.clone()))],
            Box::new(|_| {}),
        );
        pump(&mut table, &mut connected, &|t, _| t.get(&id).is_none());

        // 이 창이 만든다: 답은 같은 채널의 CreateResult, 닫기는 closed 이벤트로.
        feed.create(
            vec![
                field("cwd", Json::String(home.display().to_string())),
                field("cols", Json::Number("100".into())),
                field("rows", Json::Number("30".into())),
            ],
            7,
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mine = loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            assert!(!left.is_zero(), "no CreateResult");
            match rx.recv_timeout(left) {
                Ok(SessionUpdate::CreateResult { token, result }) => {
                    assert_eq!(token, 7);
                    break result.unwrap();
                }
                Ok(update) => update.apply(&mut table, &mut connected),
                Err(_) => {}
            }
        };
        assert!(!mine.is_empty() && mine != id);
        pump(&mut table, &mut connected, &|t, _| t.get(&mine).is_some());

        // 세션 이름 변경: 앞뒤 공백을 빼고 보내고, 응답 뒤 목록이 새 이름으로. 64자를 넘으면 자른다.
        feed.rename_terminal(&mine, "  t5-renamed  ");
        pump(&mut table, &mut connected, &|t, _| {
            t.get(&mine).and_then(|s| s.label.as_deref()) == Some("t5-renamed")
        });
        let long = "가".repeat(70);
        feed.rename_terminal(&mine, &long);
        pump(&mut table, &mut connected, &|t, _| {
            t.get(&mine)
                .and_then(|s| s.label.as_deref())
                .is_some_and(|l| l.chars().count() == 64 && l.starts_with('가'))
        });

        // 컨트롤룸 화면 읽기·입력: 이 창이 쓴 명령의 결과(셸이 계산해야 나오는 글자)가 보이는 화면에
        // 나온다. 없는 세션은 오류로 온다.
        let read = |id: &str| {
            let (tx, rx) = channel();
            feed.read_screen(
                id,
                Box::new(move |r| {
                    let _ = tx.send(r);
                }),
            );
            rx.recv_timeout(Duration::from_secs(10)).unwrap()
        };
        feed.write(&mine, b"echo BL$((6*7))SCREEN");
        feed.write(&mine, b"\r");
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let text = read(&mine).unwrap();
            if text.contains("BL42SCREEN") {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "screen never showed the output: {text:?}"
            );
            std::thread::sleep(Duration::from_millis(200));
        }
        assert!(read("no-such-terminal").is_err());

        // 스트림을 열기 전 출력: 붙일 때 history 가 sync 앞에 미러 스크롤백으로 채워진다.
        // sync 는 최근 2,000행만 싣는다 — 2,600행을 내서 그보다 오래된 행이 history 로 오는지 본다.
        other.write(&mine, b"for i in $(seq 1 2600); do echo pre-$i; done\r");
        std::thread::sleep(Duration::from_millis(1500));

        // 화면 스트림: 붙이면 첫 sync 로 미러가 차고, 쓴 것이 프레임에 나온다.
        let stream = feed.retain_stream(&mine).expect("mirror");
        let screen_text = |stream: &TerminalStream| {
            let frame = stream.frame();
            frame
                .lines
                .iter()
                .map(|line| line.text.clone())
                .collect::<Vec<_>>()
                .join("\n")
        };
        // `until` 이 참이 될 때까지 Screen·StreamOpened 를 받는다(UI 처럼 받을 때마다 notice_seen).
        let wait_screen = |until: &dyn Fn(&TerminalStream) -> bool| {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            loop {
                if until(&stream) {
                    return;
                }
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                assert!(!left.is_zero(), "timed out: {:?}", screen_text(&stream));
                match rx.recv_timeout(left) {
                    Ok(SessionUpdate::Screen(id)) => {
                        assert_eq!(id, mine);
                        stream.notice_seen();
                    }
                    Ok(SessionUpdate::StreamFailed { error, .. }) => panic!("{error:?}"),
                    _ => {}
                }
            }
        };
        wait_screen(&|s| s.seq() > 0);
        let frame = stream.frame();
        assert_eq!((frame.cols, frame.rows), (100, 30));
        // 열기 전에 화면 위로 밀려난 줄들이 스크롤백에 있다(history 응답이 sync 보다 먼저 닿았다).
        // pre-1..pre-2600 이 모두 정확히 한 번씩: history(오래된 쪽)와 sync(최근 2,000행)가 겹치지도
        // 빠지지도 않는다.
        let counts = |text: &str| {
            let mut counts = std::collections::HashMap::<&str, usize>::new();
            for line in text.lines() {
                *counts.entry(line.trim_end()).or_default() += 1;
            }
            (1..=2600)
                .filter(|n| counts.get(format!("pre-{n}").as_str()).copied() != Some(1))
                .collect::<Vec<_>>()
        };
        let all = stream.all_text();
        let wrong = counts(&all);
        assert!(wrong.is_empty(), "missing or doubled rows: {wrong:?}");
        assert!(stream.scroll_position().total > 2600);
        // 최대치로 다시 채워도 그대로이고, 맨 아래에서 같은 거리로 돌아온다.
        let seq = stream.seq();
        feed.reload_history(&mine, Some(7));
        wait_screen(&|s| s.seq() > seq && s.scroll_position().scrolled_up() == 7);
        let wrong = counts(&stream.all_text());
        assert!(wrong.is_empty(), "after reload: {wrong:?}");
        assert!(stream.scroll_to_bottom());
        other.write(&mine, b"echo w8c-$((6*7))\r");
        wait_screen(&|s| screen_text(s).contains("w8c-42"));
        // 두 번째 페인이 같은 터미널을 보이면 같은 미러.
        let again = feed.retain_stream(&mine).unwrap();
        assert!(Arc::ptr_eq(&again, &stream));
        feed.release_stream(&mine);
        assert!(feed.shows(&mine));
        // 마지막 페인이 떠나면 닫는다: 그 뒤 출력은 이 미러에 오지 않는다.
        feed.release_stream(&mine);
        assert!(!feed.shows(&mine));
        std::thread::sleep(Duration::from_millis(300));
        let before = stream.seq();
        other.write(&mine, b"echo after-close\r");
        std::thread::sleep(Duration::from_millis(800));
        assert_eq!(stream.seq(), before);
        assert!(!screen_text(&stream).contains("after-close"));
        // 다시 붙이면 새 sync 에 그사이 출력까지 있다.
        let fresh = feed.retain_stream(&mine).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !screen_text(&fresh).contains("after-close") {
            assert!(std::time::Instant::now() < deadline, "no resync");
            if let Ok(SessionUpdate::Screen(_)) = rx.recv_timeout(Duration::from_millis(200)) {
                fresh.notice_seen();
            }
        }
        feed.release_stream(&mine);

        feed.close_terminal(&mine);
        pump(&mut table, &mut connected, &|t, _| t.get(&mine).is_none());

        other.close();
        drop(feed);
    }

    /// Swift `WorkspaceRuntimeClientTests.testMidSessionAttachMatchesScreenAndModes` — 격리된 실제
    /// 런타임 상대: 첫 클라이언트(`GuiClient` + 미러)가 세션을 주도해 대체 화면·마우스 트래킹·괄호
    /// 붙여넣기를 켠 뒤, 두 번째 클라이언트가 세션 중간에 붙으면 첫 sync 만으로 크기·모드·화면이
    /// 같아지고, 이어지는 출력과 주도자의 resize 도 둘 다 따라간다.
    /// `BEAMLINK_TEST_RUNTIME=<경로> cargo test -p beamlink-app mid_session_attach -- --ignored`.
    /// 상태 폴더·HOME 은 임시 폴더 — 이 Mac 의 런타임·세션은 건드리지 않는다.
    #[test]
    #[ignore = "needs BEAMLINK_TEST_RUNTIME (real terminal runtime binary)"]
    fn mid_session_attach_matches_screen_and_modes_against_isolated_runtime() {
        use super::super::terminal::mirror::Mirror;
        use base64::Engine as _;
        use std::time::Instant;

        let Some(binary) = std::env::var_os("BEAMLINK_TEST_RUNTIME") else {
            return;
        };
        let root = PathBuf::from(format!("/tmp/blma{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let state = root.join("s");
        let home = root.join("h");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        /// 실패(panic)해도 런타임을 끄고 임시 폴더를 지운다.
        struct Cleanup(std::process::Child, PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
                let _ = std::fs::remove_dir_all(&self.1);
            }
        }
        let runtime = std::process::Command::new(binary)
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
        let _cleanup = Cleanup(runtime, root.clone());
        for _ in 0..100 {
            if state.join("gui.sock").exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(state.join("gui.sock").exists(), "runtime made no gui.sock");

        /// 스트림 사건을 (클라이언트 번호, 터미널, 사건) 으로 넘긴다 — 미러는 이 스레드에서만 만진다.
        struct Forward(usize, Mutex<Sender<(usize, String, StreamEvent)>>);
        impl Listener for Forward {
            fn stream(&self, terminal_id: &str, event: StreamEvent) {
                let _ = self
                    .1
                    .lock()
                    .unwrap()
                    .send((self.0, terminal_id.to_string(), event));
            }
            fn event(&self, _: &Json) {}
            fn disconnected(&self) {}
        }
        let (tx, rx) = channel();
        let client = |index: usize| {
            let client = GuiClient::new(&state, Arc::new(Forward(index, Mutex::new(tx.clone()))));
            client.connect().unwrap();
            client
        };
        // 요청 하나를 보내고 응답을 기다린다(거절되면 시험 실패).
        let request = |client: &GuiClient, kind: &str, fields: Vec<(String, Json)>| {
            let (done, result) = channel();
            client.send(
                kind,
                fields,
                Box::new(move |r| {
                    let _ = done.send(r);
                }),
            );
            result
                .recv_timeout(Duration::from_secs(10))
                .unwrap_or_else(|_| panic!("{kind}: no answer"))
                .unwrap_or_else(|error| panic!("{kind}: {error:?}"))
        };
        let field = |k: &str, v: Json| (k.to_string(), v);
        let screen = |mirror: &mut Mirror| {
            let frame = mirror.frame();
            let rows: Vec<String> = frame
                .lines
                .iter()
                .map(|line| {
                    line.cells
                        .iter()
                        .map(|cell| match line.text_of(cell) {
                            "" if !cell.wide.is_spacer() => " ",
                            text => text,
                        })
                        .collect::<String>()
                        .trim_end()
                        .to_string()
                })
                .collect();
            ((frame.cols, frame.rows), rows.join("\n"))
        };

        let first = client(0);
        let mut mirrors = [Mirror::new().unwrap(), Mirror::new().unwrap()];
        let created = request(
            &first,
            "terminal.create",
            vec![
                field("cwd", Json::String(home.display().to_string())),
                field("label", Json::String("ws-test".into())),
                field("cols", Json::Number("100".into())),
                field("rows", Json::Number("30".into())),
            ],
        );
        let id = created
            .get("terminal")
            .and_then(|t| t.get("terminalId"))
            .and_then(Json::as_str)
            .expect("terminalId")
            .to_string();
        let open = |client: &GuiClient| {
            request(
                client,
                "terminal.stream.open",
                vec![field("terminalId", Json::String(id.clone()))],
            );
        };
        // `until` 이 참이 될 때까지 두 미러에 사건을 적용한다.
        let pump = |mirrors: &mut [Mirror; 2],
                    what: &str,
                    timeout: Duration,
                    until: &dyn Fn(&mut [Mirror; 2]) -> bool| {
            let deadline = Instant::now() + timeout;
            while !until(mirrors) {
                let left = deadline.saturating_duration_since(Instant::now());
                assert!(!left.is_zero(), "timed out: {what}");
                if let Ok((index, terminal, event)) =
                    rx.recv_timeout(left.min(Duration::from_millis(200)))
                    && terminal == id
                {
                    mirrors[index].apply(&event);
                }
            }
        };
        let write = |text: &str| {
            request(
                &first,
                "terminal.write",
                vec![
                    field("terminalId", Json::String(id.clone())),
                    field(
                        "bytesB64",
                        Json::String(base64::engine::general_purpose::STANDARD.encode(text)),
                    ),
                ],
            );
        };

        open(&first);
        let (done, attached) = channel();
        first.attach_control(
            &id,
            100,
            30,
            None,
            Box::new(move |r| {
                let _ = done.send(r.is_ok());
            }),
        );
        assert!(attached.recv_timeout(Duration::from_secs(10)).unwrap());
        pump(
            &mut mirrors,
            "first sized to the PTY",
            Duration::from_secs(10),
            &|m| m[0].synced() && screen(&mut m[0]).0 == (100, 30),
        );
        // 셸이 다 뜨기 전에 친 글자는 버려질 수 있다 — 프롬프트를 기다린 뒤 1초 더.
        pump(
            &mut mirrors,
            "shell prompt drawn",
            Duration::from_secs(20),
            &|m| !screen(&mut m[0]).1.trim().is_empty(),
        );
        std::thread::sleep(Duration::from_secs(1));

        write("printf 'BEAMLINK_%s\\n' SWIFT_OK\r");
        pump(
            &mut mirrors,
            "echo reaches the first mirror",
            Duration::from_secs(10),
            &|m| screen(&mut m[0]).1.contains("BEAMLINK_SWIFT_OK"),
        );
        write("printf '\\033[?1049h\\033[?1000h\\033[?1006h\\033[?2004hALT_SCREEN_READY'\r");
        pump(
            &mut mirrors,
            "first follows into the alternate screen",
            Duration::from_secs(10),
            &|m| m[0].alternate_screen() && screen(&mut m[0]).1.contains("ALT_SCREEN_READY"),
        );

        // 두 번째 클라이언트가 세션 중간에 붙는다.
        let late = client(1);
        open(&late);
        pump(
            &mut mirrors,
            "late mirror receives the state sync",
            Duration::from_secs(10),
            &|m| m[1].synced(),
        );
        assert_eq!(screen(&mut mirrors[1]).0, (100, 30));
        assert!(mirrors[1].alternate_screen(), "alternate screen restored");
        assert!(mirrors[1].mouse_tracking(), "mouse tracking restored");
        assert!(
            mirrors[1].modes().bracketed_paste,
            "bracketed paste restored"
        );
        pump(
            &mut mirrors,
            "both mirrors show the same screen",
            Duration::from_secs(10),
            &|m| {
                let (a, b) = (screen(&mut m[0]), screen(&mut m[1]));
                a == b
            },
        );

        // 둘 다 이후 출력과 주도자의 크기 변경을 따라간다.
        write("printf 'AFTER_ATTACH'\r");
        let (done, resized) = channel();
        first.resize(
            &id,
            90,
            20,
            None,
            Box::new(move |r| {
                let _ = done.send(r.is_ok());
            }),
        );
        assert!(resized.recv_timeout(Duration::from_secs(10)).unwrap());
        pump(
            &mut mirrors,
            "both mirrors resized in-band",
            Duration::from_secs(10),
            &|m| screen(&mut m[0]).0 == (90, 20) && screen(&mut m[1]).0 == (90, 20),
        );
        pump(
            &mut mirrors,
            "live output after the late attach matches",
            Duration::from_secs(10),
            &|m| {
                let (a, b) = (screen(&mut m[0]), screen(&mut m[1]));
                b.1.contains("AFTER_ATTACH") && a == b
            },
        );

        late.close();
        first.close();
    }

    /// 탭 아이콘 상태: 이 Mac·원격 페인을 함께 보고 가장 급한 것. 원격은 그 머신 표(끊기면 None)에서.
    #[test]
    fn tab_status_counts_remote_panes() {
        use super::super::model::layout::Axis;
        let id = beamlink_protocol::Uuid::from_u128;
        let remote_leaf = |n: u128, terminal: &str| {
            Node::leaf(
                id(n),
                PaneContent::RemoteTerminal {
                    machine: "M1".into(),
                    id: terminal.into(),
                },
            )
        };
        let local = |tid: &str| match tid {
            "w1" => Some(SessionStatus::Idle),
            _ => None,
        };
        let connected = |machine: &str, tid: &str| match (machine, tid) {
            ("M1", "w1") => Some(SessionStatus::Working),
            ("M1", "w2") => Some(SessionStatus::Blocked),
            _ => None,
        };
        let disconnected = |_: &str, _: &str| None;

        // 원격 한 페인 탭: 같은 id "w1" 이라도 이 Mac 세션(Idle)이 아니라 그 머신 세션(Working).
        let remote_tab = Tab::new(id(1), remote_leaf(10, "w1"), None);
        assert_eq!(
            tab_status_of(&remote_tab, local, connected),
            Some(SessionStatus::Working)
        );
        assert_eq!(tab_status_of(&remote_tab, local, disconnected), None);

        // 이 Mac(Idle) + 원격(Blocked) 분할: 가장 급한 입력 대기.
        let split = Node::Split {
            id: id(2),
            axis: Axis::Horizontal,
            ratio: 0.5,
            first: Box::new(Node::leaf(id(20), PaneContent::Terminal("w1".into()))),
            second: Box::new(remote_leaf(21, "w2")),
        };
        let mixed = Tab::new(id(3), split, None);
        assert_eq!(
            tab_status_of(&mixed, local, connected),
            Some(SessionStatus::Blocked)
        );
        assert_eq!(
            tab_status_of(&mixed, local, disconnected),
            Some(SessionStatus::Idle)
        );
    }
}
