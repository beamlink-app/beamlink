//! 원격 머신 연결 관리자(원격 머신 5단계): 등록한 머신(`workspace-machines.json`)·연결 상태·머신별 세션 공급과 그 머신의
//! 사이드바 상태(`app.call sidebar.get`)를 앱이 켜진 동안 하나로 들고 있다. 허브([`super::hub::Hub`])의 필드다.
//!
//! - 접힌 머신은 붙지 않는다. 펼치거나(사이드바), "연결"·"다시 연결"을 누르면 붙는다.
//! - 머신마다 스레드는 링크 수신 1개(링크가 띄움) + 연결 시도 1개 이내. 연결 시도 스레드는 계획(대기 시간)을 하나
//!   집어 기다렸다가 붙고, 그 사이 새 계획이 오면 이어서 그것을 한다(동시에 둘이 붙지 않는다).
//! - 토큰이 있으면 DEVICE_AUTH, 없으면 페어링 요청(상대 Mac 승인 대기 = `AwaitingApproval`). 받은 토큰은 Keychain 에.
//! - 실패: 사용자가 해야 끝나는 것(지문 바뀜·차단·거절·다시 페어링, 페어링 승인 시간 초과)은 `NeedsAttention` 으로 두고
//!   다시 붙지 않는다. 그 밖은 지수 대기(1초부터 두 배, 상한 60초)로 다시 붙는다. 끊기면 `Disconnected`, 원하던
//!   머신이면 같은 규칙으로 다시 붙는다.
//! - 세션 갱신·상태 변화는 허브 갱신 루프(UI 스레드, 20ms)가 꺼내 창에 넘긴다 — 사건마다 다시 그리지 않는다.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use beamlink_protocol::{Json, parse_json};

use super::model::projects::ProjectList;
use super::model::sessions::{Session, SessionTable};
use super::model::sidebar::SidebarState;
use super::model::worktrees::{Folder, FolderKind};
use super::sessions::{SessionFeed, SessionUpdate};
use crate::ext::bridge::BridgeError;
use crate::gui_client::{ClientError, Listener};
use crate::l10n::tr;
use crate::remote::fs::{Backend, MachineApp, MachineCall, MachineUpload, RemoteSource};
use crate::remote::link::{ClientIdentity, LinkError, LinkTarget, MachineLink};
use crate::remote::machines::{self, BookError, MachineBook, SshConnection};
use crate::remote::runtime::{RawStreamAdapter, RemoteRuntime};
use crate::remote::sections::{LinkStatus, Target};

/// 첫 재연결 대기.
pub const BACKOFF_FIRST: Duration = Duration::from_secs(1);
/// 재연결 대기 상한.
pub const BACKOFF_MAX: Duration = Duration::from_secs(60);
/// 대기 중 계획이 바뀌었는지 보는 간격.
const WAIT_SLICE: Duration = Duration::from_millis(250);
/// 매직 패킷을 보낸 뒤 상대 Mac 이 깨어 네트워크가 붙을 때까지 기다리는 시간.
const WAKE_RECONNECT_DELAY: Duration = Duration::from_secs(8);
/// 한 번에 꺼내는 세션 갱신 수(머신마다).
const DRAIN_BATCH: usize = 256;

/// `failures` 번 실패한 뒤의 대기: 1·2·4·…초, 60초 상한.
pub fn backoff(failures: u32) -> Duration {
    let factor = 1u64 << failures.min(16);
    (BACKOFF_FIRST * u32::try_from(factor).unwrap_or(u32::MAX)).min(BACKOFF_MAX)
}

/// 다음에 할 일.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// 이만큼 기다렸다가 붙는다.
    Attempt(Duration),
    Idle,
}

/// 머신 하나의 연결 상태 전이(순수 — 시험한다).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LinkState {
    pub status: LinkStatus,
    /// 사용자가 붙기를 원한다(펼침·연결·다시 연결). 끊기면 다시 붙는다.
    pub wanted: bool,
    /// 연결 시도가 계획됐거나 진행 중.
    pub attempting: bool,
    /// 연속 실패 수(대기 계산).
    pub failures: u32,
    /// 마지막 실패 사유.
    pub error: Option<LinkError>,
    /// 이번 시도에서 토큰이 없으면 상대 Mac 에 페어링을 요청해도 되는지 — 사용자가 직접 붙인 첫 시도만.
    pub may_pair: bool,
}

impl LinkState {
    /// 붙기를 원한다. 이미 붙었거나 시도 중이면 할 일 없음, 아니면 바로 시도.
    pub fn want(&mut self) -> Next {
        self.wanted = true;
        if self.attempting || self.status == LinkStatus::Connected {
            return Next::Idle;
        }
        self.attempting = true;
        self.failures = 0;
        self.error = None;
        Next::Attempt(Duration::ZERO)
    }

    /*
     * 자동 연결은 페어링을 요청하지 않는다
     *
     * 변경 전 정책 - 토큰이 없으면 어떤 시도든(앱 시작 때 펼쳐 둔 머신의 자동 연결, 실패 뒤 재시도 포함) 상대 Mac 에
     *   페어링을 요청해, 사용자가 아무것도 하지 않았는데 상대 Mac 에 승인 알럿이 떴다.
     * 변경 후 정책 - 사용자가 직접 붙인 시도(펼침·연결·다시 연결·깨우기·추가)만 페어링을 요청할 수 있다. 자동 연결과
     *   재시도는 토큰이 없으면 요청하지 않고 "다시 페어링 필요"(`PairingRequired`)로 멈춘다.
     * 변경 이유 - 저장된 기기의 자동 재연결이 매번 승인 알럿을 띄우던 결함과 같은 문제.
     * 영향 범위 - 토큰이 없는 머신의 연결 시도만. 토큰이 있는 연결·재시도는 그대로.
     */
    /// 사용자가 붙인 시도: 토큰이 없으면 페어링을 요청해도 된다.
    pub fn want_by_user(&mut self) -> Next {
        let next = self.want();
        if next != Next::Idle {
            self.may_pair = true;
        }
        next
    }

    /// 자동 연결(앱 시작 때 펼쳐 둔 머신 등): 페어링을 요청하지 않는다.
    pub fn want_quietly(&mut self) -> Next {
        let next = self.want();
        if next != Next::Idle {
            self.may_pair = false;
        }
        next
    }

    /// 시도를 시작했다(토큰이 없으면 상대 Mac 의 승인 대기).
    pub fn begin(&mut self, pairing: bool) {
        self.status = if pairing {
            LinkStatus::AwaitingApproval
        } else {
            LinkStatus::Connecting
        };
    }

    pub fn connected(&mut self) {
        self.status = LinkStatus::Connected;
        self.attempting = false;
        self.failures = 0;
        self.error = None;
    }

    /*
     * 연결 실패 분류 (원격 머신 5단계)
     *
     * 변경 전 정책 - (새 기능) 원격 런타임은 실패하면 3초마다 다시 붙었다(사용자 조치 필요 실패만 기억).
     * 변경 후 정책 - 사용자가 해야 끝나는 실패(`LinkError::needs_user` — 지문 바뀜·차단·거절·다시 페어링)와 페어링
     *   승인 시간 초과는 `NeedsAttention` 으로 두고 다시 붙지 않는다. 그 밖은 원할 때만 지수 대기(1초부터 두 배, 60초
     *   상한)로 다시 붙는다.
     * 변경 이유 - 지문이 바뀐 Mac 에 자동으로 계속 붙지 않고(안전), 상대 Mac 에 승인 알럿이 되풀이해 뜨지 않게.
     * 영향 범위 - 원격 머신 연결 시도 결과 처리만.
     */
    pub fn failed(&mut self, error: LinkError, pairing: bool) -> Next {
        self.attempting = false;
        if error.needs_user() || (pairing && error == LinkError::Timeout) {
            self.status = LinkStatus::NeedsAttention;
            self.error = Some(error);
            return Next::Idle;
        }
        self.status = LinkStatus::Disconnected;
        self.error = Some(error);
        self.retry()
    }

    /// 붙어 있던 연결이 끊겼다. 붙어 있지 않았으면(시도 중 실패 등) 시도 쪽이 처리하므로 할 일 없음.
    pub fn dropped(&mut self, error: Option<LinkError>) -> Next {
        if self.status != LinkStatus::Connected {
            return Next::Idle;
        }
        match error {
            Some(error) if error.needs_user() => {
                self.status = LinkStatus::NeedsAttention;
                self.error = Some(error);
                Next::Idle
            }
            error => {
                self.status = LinkStatus::Disconnected;
                self.error = error;
                self.retry()
            }
        }
    }

    /// 사용자가 끊었다(또는 지웠다): 더 붙지 않는다.
    pub fn stop(&mut self) {
        self.wanted = false;
        self.attempting = false;
        self.failures = 0;
        if self.status != LinkStatus::NeedsAttention {
            self.status = LinkStatus::Disconnected;
        }
    }

    fn retry(&mut self) -> Next {
        if !self.wanted {
            return Next::Idle;
        }
        // 재시도는 사용자가 누른 것이 아니다 — 토큰이 없으면 페어링을 다시 요청하지 않는다.
        self.may_pair = false;
        let wait = backoff(self.failures);
        self.failures = self.failures.saturating_add(1);
        self.attempting = true;
        Next::Attempt(wait)
    }
}

/// 원격 머신의 사이드바 상태(그 머신이 정본 — `sidebar.get`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RemoteSidebar {
    pub projects: ProjectList,
    pub sidebar: SidebarState,
    /// 프로젝트 → 폴더 구성(기본 체크아웃·워크트리·내부 저장소).
    pub worktrees: HashMap<String, Vec<Folder>>,
    /// 그 머신의 홈 폴더(Home 프로젝트 판정).
    pub home: String,
}

impl RemoteSidebar {
    /// `sidebar.get` 답. 프로젝트 목록이 깨졌으면 None.
    pub fn from_reply(data: &Json) -> Option<Self> {
        let compact = |key: &str| data.get(key).map(Json::to_compact_string);
        let projects = ProjectList::from_json(compact("projects")?.as_bytes())?;
        let sidebar = compact("sidebar")
            .map(|text| SidebarState::from_json(text.as_bytes()))
            .unwrap_or_default();
        let home = data
            .get("home")
            .and_then(Json::as_str)
            .unwrap_or_default()
            .to_string();
        let mut worktrees = HashMap::new();
        if let Some(Json::Array(rows)) = data.get("folders") {
            for row in rows {
                let Some(project) = row.get("path").and_then(Json::as_str) else {
                    continue;
                };
                let Some(Json::Array(trees)) = row.get("worktrees") else {
                    continue;
                };
                let folders = trees
                    .iter()
                    .filter_map(|tree| {
                        let mut folder = Folder::new(tree.get("path").and_then(Json::as_str)?);
                        folder.branch = tree
                            .get("branch")
                            .and_then(Json::as_str)
                            .map(str::to_string);
                        folder.is_main = matches!(tree.get("isMain"), Some(Json::Bool(true)));
                        folder.kind = match tree.get("kind").and_then(Json::as_str) {
                            Some("submodule") => FolderKind::Submodule,
                            Some("repo") => FolderKind::NestedRepo,
                            _ => FolderKind::Worktree,
                        };
                        if folder.kind != FolderKind::Worktree {
                            folder.repo_root = Some(folder.path.clone());
                        }
                        Some(folder)
                    })
                    .collect();
                worktrees.insert(
                    project.to_string(),
                    super::model::worktrees::without_plain_folder(folders),
                );
            }
        }
        Some(Self {
            projects,
            sidebar,
            worktrees,
            home,
        })
    }
}

/// 창이 그릴 때 읽는 머신 하나의 사본.
#[derive(Debug, Clone, Default)]
pub struct MachineView {
    pub sidebar: Option<RemoteSidebar>,
    pub sessions: SessionTable,
    pub state: LinkState,
}

struct Slot {
    state: LinkState,
    /// 연결 시도 스레드가 집을 다음 대기(없으면 시도 없음).
    plan: Option<Duration>,
    /// 계획이 바뀔 때마다 오른다(오래된 시도 결과를 버린다).
    generation: u64,
    /// 연결 시도 스레드가 돌고 있다.
    busy: bool,
    runtime: Arc<RemoteRuntime>,
    feed: Arc<SessionFeed>,
    listener: Arc<dyn Listener>,
    updates: Receiver<SessionUpdate>,
    sessions: SessionTable,
    sidebar: Option<RemoteSidebar>,
}

impl Slot {
    fn new() -> Self {
        let runtime = Arc::new(RemoteRuntime::default());
        let mut captured: Option<Arc<dyn Listener>> = None;
        let shared = Arc::clone(&runtime);
        let (feed, updates) = SessionFeed::start_managed(|listener| {
            captured = Some(listener);
            Box::new(shared)
        });
        Self {
            state: LinkState::default(),
            plan: None,
            generation: 0,
            busy: false,
            runtime,
            feed,
            listener: captured.unwrap_or_else(|| Arc::new(Quiet)),
            updates,
            sessions: SessionTable::default(),
            sidebar: None,
        }
    }
}

/// 공급이 사건 수신자를 넘기지 않은 경우(일어나지 않는다)의 자리.
struct Quiet;

impl Listener for Quiet {
    fn stream(&self, _: &str, _: crate::gui_client::StreamEvent) {}
    fn event(&self, _: &Json) {}
    fn disconnected(&self) {}
}

struct Inner {
    book: MachineBook,
    slots: HashMap<String, Slot>,
}

/// 상대 Host 가 원격 워크스페이스를 모른다(옛 판)는 실패의 표식.
const WORKSPACE_UNSUPPORTED: &str = "remote workspace support";

/// 옛 BeamLink(`host.capabilities` 미지원·워크스페이스 없음)라 붙을 수 없다는 실패인가.
pub fn is_outdated(error: &LinkError) -> bool {
    matches!(error, LinkError::Invalid(what) if what == WORKSPACE_UNSUPPORTED)
}

/// 옛 판 머신 줄에 붙이는 짧은 표시.
pub const OUTDATED_BADGE: &str = "Update needed";

/// 머신 줄의 옛 판 표시: (짧은 표시, 툴팁 문구). 옛 판 실패가 아니면 None.
pub fn outdated_notice(error: Option<&LinkError>) -> Option<(String, String)> {
    error
        .filter(|e| is_outdated(e))
        .map(|e| (tr(OUTDATED_BADGE), link_error_text(e)))
}

/*
 * 연결 실패의 사용자 문구(지역화).
 *
 * 옛 판 안내 (사용자 승인 B4)
 * 변경 전 정책 - 옛 Host 는 "너무 오래됐다, 머신으로 쓰려면 업데이트" 문구를 펼친 영역에만 보였다.
 * 변경 후 정책 - 문구를 "그 Mac 의 BeamLink 를 업데이트해야 워크스페이스를 볼 수 있어요"로 바꾸고, 사이드바 머신 줄에도
 *   [`OUTDATED_BADGE`] 표시와 같은 문구 툴팁을 단다(판정은 [`is_outdated`] — 그대로).
 * 변경 이유 - 접힌 채로도 왜 안 붙는지, 무엇을 하면 되는지 보이게.
 * 영향 범위 - 옛 판 Mac 의 머신 줄·펼친 영역 안내 문구.
 */
pub fn link_error_text(error: &LinkError) -> String {
    tr(match error {
        LinkError::Invalid(what) if what == WORKSPACE_UNSUPPORTED => {
            "Update BeamLink on that Mac to see its workspace."
        }
        LinkError::Invalid(_) => "The address or fingerprint is not valid.",
        LinkError::FingerprintMismatch => {
            "That Mac's certificate changed. Check the fingerprint and edit the machine."
        }
        LinkError::PairingRequired => {
            "That Mac no longer knows this Mac. Reconnect to ask for approval again."
        }
        LinkError::Blocked => "That Mac blocked this Mac.",
        LinkError::Rejected(_) => "That Mac declined the request.",
        LinkError::Timeout => "No answer from that Mac.",
        LinkError::Unreachable(_) => {
            "Can't reach that Mac. Check that BeamLink is running there and the address is right."
        }
    })
}

/// 원격 머신 폴더의 탭 범위 접두. 이 Mac 의 범위는 절대 경로(`/` 로 시작)라 겹치지 않는다.
const REMOTE_SCOPE_PREFIX: &str = "machine:";

/*
 * 원격 머신 탭 범위 (원격 머신 5단계)
 *
 * 변경 전 정책 - 탭 범위(scope)는 늘 이 Mac 의 폴더 경로였다("" = 기타).
 * 변경 후 정책 - 원격 머신 폴더의 탭은 `machine:<머신 id>:<그 머신의 폴더>` 범위를 쓴다. 이 Mac 의 폴더 색인은
 *   이 범위를 모르므로 이 Mac 프로젝트·워크트리 판정에 섞이지 않는다.
 * 변경 이유 - 원격 세션을 탭으로 열면서 이 Mac 의 같은 경로 폴더와 겹치지 않게.
 * 영향 범위 - 원격 폴더에서 연 탭의 `scope`(배치 파일의 문자열 값 — 형식은 그대로).
 */
pub fn remote_scope(machine: &str, folder: &str) -> String {
    format!("{REMOTE_SCOPE_PREFIX}{machine}:{folder}")
}

/// 원격 탭 범위 → (머신 id, 폴더). 이 Mac 범위면 None.
pub fn parse_remote_scope(scope: &str) -> Option<(&str, &str)> {
    let rest = scope.strip_prefix(REMOTE_SCOPE_PREFIX)?;
    let (machine, folder) = rest.split_once(':')?;
    (!machine.is_empty()).then_some((machine, folder))
}

/*
 * 머신 간 프로젝트 끌기 (원격 머신 5단계)
 *
 * 변경 전 정책 - 프로젝트는 같은 사이드바 안 어느 묶음으로든 끌어 옮길 수 있었다.
 * 변경 후 정책 - 끈 프로젝트와 놓을 곳이 같은 머신(둘 다 이 Mac, 또는 같은 원격 머신)일 때만 받는다.
 * 변경 이유 - 그룹은 각 머신에 귀속되고, 다른 머신의 그룹으로 옮기면 그 머신에 없는 폴더를 가리키게 된다.
 * 영향 범위 - 사이드바 프로젝트 끌어 놓기.
 */
pub fn drop_allowed(dragged: Option<&str>, target: Option<&str>) -> bool {
    dragged == target
}

pub struct Machines {
    /// 상태 폴더(없으면 저장하지 않는다 — 시험).
    dir: Option<PathBuf>,
    /// 상대 Mac 의 신뢰 기기 목록에 남는 이 Mac 이름. 비었으면 첫 연결 시도 때 시스템에서 읽는다(NSHost 조회는
    /// 느릴 수 있어 UI 스레드에서 하지 않는다).
    device_name: Mutex<String>,
    inner: Mutex<Inner>,
    /// 창이 다시 그려야 하는 변화가 있었다.
    dirty: AtomicBool,
}

/// 원격 머신 `ext.dispatch` 한 번을 기다리는 시한(Host 의 앱 호출 시한 30초보다 조금 길게).
pub const EXT_CALL_TIMEOUT: Duration = Duration::from_secs(35);

fn disconnected_text() -> String {
    tr("That Mac is not connected.")
}

fn ring_random(bytes: &mut [u8]) {
    use ring::rand::SecureRandom as _;
    if ring::rand::SystemRandom::new().fill(bytes).is_err() {
        // 난수 실패는 사실상 없지만, 시각으로라도 겹치지 않게 한다.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
            .to_le_bytes();
        for (i, b) in bytes.iter_mut().enumerate() {
            *b = nanos[i % nanos.len()] ^ (i as u8);
        }
    }
}

fn new_id() -> String {
    let mut random = beamlink_host::SystemRandom;
    beamlink_host::random_uuid(&mut random)
        .hyphenated()
        .to_string()
        .to_uppercase()
}

fn now_seconds() -> f64 {
    super::model::projects::now_reference_seconds()
}

impl Machines {
    pub fn load(dir: Option<PathBuf>, device_name: String) -> Arc<Self> {
        let book = dir.as_deref().map(MachineBook::load).unwrap_or_default();
        Arc::new(Self {
            dir,
            device_name: Mutex::new(device_name),
            inner: Mutex::new(Inner {
                book,
                slots: HashMap::new(),
            }),
            dirty: AtomicBool::new(false),
        })
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn touch(&self) {
        self.dirty.store(true, Ordering::Release);
        super::hub::wake();
    }

    /// 지난번 뒤로 창이 다시 그려야 할 변화가 있었나(읽으면 지운다).
    pub fn take_dirty(&self) -> bool {
        self.dirty.swap(false, Ordering::AcqRel)
    }

    fn save(&self, book: &MachineBook) {
        if let Some(dir) = &self.dir {
            book.save(dir);
        }
    }

    pub fn book(&self) -> MachineBook {
        self.inner().book.clone()
    }

    /// 사이드바 맨 위 줄 상태(붙어 본 머신만 — 나머지는 끊김).
    pub fn statuses(&self) -> HashMap<Target, LinkStatus> {
        self.inner()
            .slots
            .iter()
            .map(|(id, slot)| (Target::Machine(id.clone()), slot.state.status))
            .collect()
    }

    /// 창이 그릴 머신 하나(붙어 본 적 없으면 None).
    pub fn view(&self, id: &str) -> Option<MachineView> {
        let inner = self.inner();
        let slot = inner.slots.get(id)?;
        Some(MachineView {
            sidebar: slot.sidebar.clone(),
            sessions: slot.sessions.clone(),
            state: slot.state.clone(),
        })
    }

    /// 그 머신의 세션 하나(그리기용 — 표 전체를 복제하지 않는다).
    pub fn session(&self, machine: &str, id: &str) -> Option<Session> {
        self.inner().slots.get(machine)?.sessions.get(id).cloned()
    }

    /// 그 머신의 살아 있는 세션 id(붙어 있고 목록을 받았고 복원 중이 아닐 때만 — 아니면 None: 정리하지 않는다).
    pub fn live_sessions(&self, id: &str) -> Option<std::collections::HashSet<String>> {
        let inner = self.inner();
        let slot = inner.slots.get(id)?;
        (slot.state.status == LinkStatus::Connected
            && slot.sessions.loaded
            && !slot.sessions.restoring)
            .then(|| slot.sessions.sessions.keys().cloned().collect())
    }

    /// 그 머신의 마지막 연결 실패.
    pub fn error(&self, id: &str) -> Option<LinkError> {
        self.inner().slots.get(id)?.state.error.clone()
    }

    /// 그 머신의 연결 상태(붙어 본 적 없으면 끊김).
    pub fn status(&self, id: &str) -> LinkStatus {
        self.inner()
            .slots
            .get(id)
            .map(|slot| slot.state.status)
            .unwrap_or_default()
    }

    /// 창이 닫혔다: 모든 머신의 화면 스트림을 놓는다(연결은 그대로).
    pub fn release_all_streams(&self) {
        let feeds: Vec<Arc<SessionFeed>> = self
            .inner()
            .slots
            .values()
            .map(|slot| slot.feed.clone())
            .collect();
        for feed in feeds {
            feed.release_all_streams();
        }
    }

    /// 등록된 머신의 지문(정규화 형식).
    pub fn known_fingerprints(&self) -> Vec<String> {
        self.inner()
            .book
            .machines
            .iter()
            .map(|m| m.fingerprint.clone())
            .collect()
    }

    pub fn feed(&self, id: &str) -> Option<Arc<SessionFeed>> {
        self.inner().slots.get(id).map(|slot| slot.feed.clone())
    }

    pub fn is_connected(&self, id: &str) -> bool {
        self.inner()
            .slots
            .get(id)
            .is_some_and(|slot| slot.state.status == LinkStatus::Connected)
    }

    /// 머신 이름(없으면 None).
    pub fn name(&self, id: &str) -> Option<String> {
        self.inner().book.machine(id).map(|m| m.name.clone())
    }

    // ── 연결 ────────────────────────────────────────────────────────────

    /// 사용자가 붙기를 원한다(펼침·연결·다시 연결·깨우기·추가). 이미 붙었거나 시도 중이면 그대로. 토큰이 없으면
    /// 상대 Mac 에 페어링을 요청한다.
    pub fn want(self: &Arc<Self>, id: &str) {
        let next = {
            let mut inner = self.inner();
            if inner.book.machine(id).is_none() {
                return;
            }
            let slot = inner.slots.entry(id.to_string()).or_insert_with(Slot::new);
            // 상대가 토큰을 모른다고 했으면 새로 페어링한다(다시 연결 = 다시 페어링 요청).
            if slot.state.error == Some(LinkError::PairingRequired) {
                machines::forget_token(id);
            }
            slot.state.want_by_user()
        };
        self.plan(id, next);
        self.touch();
    }

    /// 자동으로 붙는다(앱 시작 때 펼쳐 둔 머신). 토큰이 없으면 페어링을 요청하지 않고 "다시 페어링 필요"로 멈춘다.
    pub fn want_quietly(self: &Arc<Self>, id: &str) {
        let next = {
            let mut inner = self.inner();
            if inner.book.machine(id).is_none() {
                return;
            }
            let slot = inner.slots.entry(id.to_string()).or_insert_with(Slot::new);
            slot.state.want_quietly()
        };
        self.plan(id, next);
        self.touch();
    }

    /*
     * 잠든 원격 Mac 깨우기 (화면 깨우기의 확장)
     *
     * 변경 전 정책 - 원격 머신이 잠들면 연결이 안 된다는 안내와 다시 연결 시도만 있었다.
     * 변경 후 정책 - 같은 LAN 의 사설 IPv4 로 붙으면 이 Mac 의 ARP 표에서 상대의 하드웨어 주소를 읽어 머신
     *   기록에 남긴다. 그 머신이 끊겨 있으면 사이드바에 "Mac 깨우기"가 나오고, 누르면 매직 패킷을 보낸 뒤
     *   잠시 기다렸다 다시 연결한다.
     * 변경 이유 - 잠든 Mac 에 다른 Mac 에서도 붙을 수 있게(사용자 요청 2026-12-14, 같은 네트워크 직접만).
     * 영향 범위 - workspace-machines.json 의 머신 항목에 선택 키 `wakeMacs`. Tailscale·호스트 이름으로 등록한
     *   머신은 주소를 얻지 않아 버튼이 나오지 않는다.
     */
    /// 붙은 머신의 하드웨어 주소를 ARP 표에서 읽어 둔다(작업 스레드, 바뀐 때만 저장).
    fn learn_wake_mac(self: &Arc<Self>, id: &str, host: String) {
        if crate::remote::wake::private_ipv4(&host).is_none() {
            return;
        }
        let machines = Arc::clone(self);
        let id = id.to_string();
        let _ = std::thread::Builder::new()
            .name("com.getbeamlink.machine.wake-mac".into())
            .spawn(move || {
                let Some(mac) = crate::remote::wake::lookup_mac(&host) else {
                    return;
                };
                let changed = {
                    let mut inner = machines.inner();
                    inner
                        .book
                        .set_wake_mac(&id, &mac)
                        .then(|| inner.book.clone())
                };
                if let Some(book) = changed {
                    machines.save(&book);
                    machines.touch();
                }
            });
    }

    /// 깨울 수 있는 머신인가(주소를 알고 지금 붙어 있지 않다).
    pub fn can_wake(&self, id: &str) -> bool {
        let has_mac = self
            .inner()
            .book
            .machine(id)
            .is_some_and(|m| !m.wake_macs.is_empty());
        has_mac
            && !matches!(
                self.status(id),
                LinkStatus::Connected | LinkStatus::Connecting
            )
    }

    /// 매직 패킷을 보내고, Mac 이 깨어날 시간을 둔 뒤 다시 붙는다.
    pub fn wake(self: &Arc<Self>, id: &str) {
        let Some((macs, host)) = self
            .inner()
            .book
            .machine(id)
            .map(|m| (m.wake_macs.clone(), m.host.clone()))
        else {
            return;
        };
        let machines = Arc::clone(self);
        let id = id.to_string();
        let _ = std::thread::Builder::new()
            .name("com.getbeamlink.machine.wake".into())
            .spawn(move || {
                if crate::remote::wake::send(&macs, &host) {
                    std::thread::sleep(WAKE_RECONNECT_DELAY);
                    machines.want(&id);
                }
            });
    }

    /// 붙어 있는 머신을 모두 끊었다가 다시 붙인다 — 원격 터미널 화면 방식(원본 바이트/프레임) 설정이 바뀌었을 때
    /// (방식은 연결 단위로 정한다).
    pub fn reconnect_connected(self: &Arc<Self>) {
        let ids: Vec<String> = self.inner().slots.keys().cloned().collect();
        for id in ids {
            self.reconnect_if_connected(&id);
        }
    }

    /// 붙어 있으면 그 머신만 다시 붙인다(연결마다 정하는 설정을 바꿨을 때 — 버퍼 상한).
    pub fn reconnect_if_connected(self: &Arc<Self>, id: &str) {
        if self.is_connected(id) {
            self.disconnect(id);
            self.want(id);
        }
    }

    /// 사용자가 끊었다: 링크를 닫고 더 붙지 않는다(세션 표는 마지막 것을 둔다).
    pub fn disconnect(&self, id: &str) {
        let runtime = {
            let mut inner = self.inner();
            let Some(slot) = inner.slots.get_mut(id) else {
                return;
            };
            slot.state.stop();
            slot.plan = None;
            slot.generation += 1;
            slot.runtime.clone()
        };
        runtime.drop_link();
        self.touch();
    }

    /// 계획을 걸고, 연결 시도 스레드가 없으면 띄운다.
    fn plan(self: &Arc<Self>, id: &str, next: Next) {
        let Next::Attempt(wait) = next else { return };
        let spawn = {
            let mut inner = self.inner();
            let Some(slot) = inner.slots.get_mut(id) else {
                return;
            };
            slot.plan = Some(wait);
            slot.generation += 1;
            !std::mem::replace(&mut slot.busy, true)
        };
        if spawn {
            let machines = Arc::clone(self);
            let owned = id.to_string();
            let started = std::thread::Builder::new()
                .name("com.getbeamlink.machine.connect".into())
                .spawn(move || machines.attempts(&owned));
            if started.is_err()
                && let Some(slot) = self.inner().slots.get_mut(id)
            {
                slot.busy = false;
            }
        }
    }

    /// 연결 시도 스레드: 계획이 남아 있는 동안 기다렸다가 붙는다.
    fn attempts(self: &Arc<Self>, id: &str) {
        loop {
            let (wait, generation) = {
                let mut inner = self.inner();
                let Some(slot) = inner.slots.get_mut(id) else {
                    return;
                };
                let Some(wait) = slot.plan.take() else {
                    slot.busy = false;
                    return;
                };
                (wait, slot.generation)
            };
            if !self.wait(id, wait, generation) {
                continue;
            }
            self.attempt(id, generation);
        }
    }

    /// 대기. 그 사이 계획이 바뀌었으면 false.
    fn wait(&self, id: &str, wait: Duration, generation: u64) -> bool {
        let until = Instant::now() + wait;
        loop {
            let current = self.inner().slots.get(id).map(|slot| slot.generation);
            if current != Some(generation) {
                return false;
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return true;
            }
            std::thread::sleep(left.min(WAIT_SLICE));
        }
    }

    /// 이 Mac 이름(연결 시도 스레드에서만 — 처음 한 번 시스템에서 읽는다).
    fn device_name(&self) -> String {
        let mut name = self.device_name.lock().unwrap_or_else(|e| e.into_inner());
        if name.is_empty() {
            use beamlink_host::pairing_qr::PairingEnvironment as _;
            *name = beamlink_host::macos::MacPairingEnvironment::new().device_name();
            if name.is_empty() {
                *name = "Mac".into();
            }
        }
        name.clone()
    }

    fn attempt(self: &Arc<Self>, id: &str, generation: u64) {
        let device_name = self.device_name();
        let prepared = {
            let mut inner = self.inner();
            let Inner { book, slots } = &mut *inner;
            let Some(machine) = book.machine(id).cloned() else {
                return;
            };
            let Some(slot) = slots.get(id) else { return };
            let (runtime, feed, listener, may_pair) = (
                slot.runtime.clone(),
                slot.feed.clone(),
                slot.listener.clone(),
                slot.state.may_pair,
            );
            if book.ensure_identity(ring_random) {
                self.save(book);
            }
            let identity = ClientIdentity {
                device_id: book.client_id.clone(),
                device_name,
                fingerprint: book.client_fingerprint.clone(),
            };
            let target = LinkTarget {
                host: machine.host,
                port: machine.port,
                fingerprint: machine.fingerprint,
                machine_id: id.to_string(),
            };
            (target, identity, runtime, feed, listener, may_pair)
        };
        let (target, identity, runtime, feed, listener, may_pair) = prepared;
        // 상대의 gui.sock 만 끊긴 경우: 같은 링크에서 모드만 다시 켠다.
        let relinked = runtime.is_link_open();
        let mut pairing = false;
        if !relinked {
            let token = machines::load_token(id);
            pairing = token.is_none();
            // 사용자가 붙이지 않은 시도는 상대 Mac 에 알럿을 띄우지 않는다([`LinkState::want_quietly`]).
            if pairing && !may_pair {
                self.finish(id, generation, Err((LinkError::PairingRequired, false)));
                return;
            }
            self.update(id, generation, |state| state.begin(pairing));
            let adapter = Arc::new(RawStreamAdapter::new(listener, &runtime));
            match MachineLink::connect(&target, &identity, token.as_deref(), adapter) {
                Ok((link, issued)) => {
                    if let Some(token) = issued
                        && !machines::store_token(id, &token)
                    {
                        eprintln!("beamlink-app: could not keep the machine token in the Keychain");
                    }
                    if !self.current(id, generation) || !runtime.adopt(link) {
                        return;
                    }
                }
                Err(error) => {
                    self.finish(id, generation, Err((error, pairing)));
                    return;
                }
            }
        }
        // 링크 위에서 원격 워크스페이스 모드를 켜고 목록을 받는다. 화면 방식(원본 바이트/프레임)은 enable 과 같은
        // 판정으로 공급에도 알린다.
        feed.set_frames(runtime.uses_frames());
        let result = if feed.connect_now() {
            Ok(())
        } else {
            Err((workspace_error(&runtime), pairing))
        };
        if result.is_err() && !relinked {
            runtime.drop_link();
        }
        let connected = result.is_ok();
        self.finish(id, generation, result);
        if connected {
            self.refresh_sidebar(id);
        }
    }

    fn current(&self, id: &str, generation: u64) -> bool {
        self.inner()
            .slots
            .get(id)
            .is_some_and(|slot| slot.generation == generation)
    }

    fn update(&self, id: &str, generation: u64, apply: impl FnOnce(&mut LinkState)) {
        if let Some(slot) = self.inner().slots.get_mut(id)
            && slot.generation == generation
        {
            apply(&mut slot.state);
        }
        self.touch();
    }

    fn finish(self: &Arc<Self>, id: &str, generation: u64, result: Result<(), (LinkError, bool)>) {
        let next = {
            let mut inner = self.inner();
            let Inner { book, slots } = &mut *inner;
            let Some(slot) = slots.get_mut(id) else {
                return;
            };
            if slot.generation != generation {
                // 사용자가 그 사이 끊었거나 다시 계획했다.
                if result.is_ok() && !slot.state.wanted {
                    slot.runtime.drop_link();
                }
                return;
            }
            match result {
                Ok(()) => {
                    slot.state.connected();
                    book.touch_machine(id, now_seconds());
                    let host = book.machine(id).map(|m| m.host.clone());
                    let book = book.clone();
                    drop(inner);
                    self.save(&book);
                    if let Some(host) = host {
                        self.learn_wake_mac(id, host);
                    }
                    Next::Idle
                }
                Err((error, pairing)) => slot.state.failed(error, pairing),
            }
        };
        // 같은 스레드가 이어서 집는다(busy 그대로).
        if let Next::Attempt(wait) = next
            && let Some(slot) = self.inner().slots.get_mut(id)
        {
            slot.plan = Some(wait);
            slot.generation += 1;
        }
        self.touch();
    }

    /// 세션 공급이 끊겼다(링크 끝 또는 상대 gui.sock 끊김).
    fn feed_down(self: &Arc<Self>, id: &str) {
        let next = {
            let mut inner = self.inner();
            let Some(slot) = inner.slots.get_mut(id) else {
                return;
            };
            let error = slot.runtime.take_closed_by();
            slot.state.dropped(error)
        };
        self.plan(id, next);
        self.touch();
    }

    // ── 갱신 루프(UI 스레드) ────────────────────────────────────────────

    /// 머신마다 쌓인 세션 갱신을 꺼내 자기 표에 적용하고 돌려준다(창으로 넘긴다).
    pub fn drain(self: &Arc<Self>) -> Vec<(String, SessionUpdate)> {
        let mut out = Vec::new();
        let mut down = Vec::new();
        // 화면 바뀜(Screen) 같은 페인 갱신은 창이 그 페인만 다시 그린다 — 세션 표가 바뀐 때만 사이드바를 다시 그린다.
        let mut table_changed = false;
        {
            let mut inner = self.inner();
            for (id, slot) in &mut inner.slots {
                for _ in 0..DRAIN_BATCH {
                    match slot.updates.try_recv() {
                        Ok(update) => {
                            if let Some(copy) = update.table_copy() {
                                let mut connected = false;
                                copy.apply(&mut slot.sessions, &mut connected);
                                table_changed = true;
                            }
                            if matches!(update, SessionUpdate::Connected(false)) {
                                down.push(id.clone());
                            }
                            out.push((id.clone(), update));
                        }
                        Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
                    }
                }
            }
        }
        for id in down {
            self.feed_down(&id);
        }
        if table_changed {
            self.touch();
        }
        out
    }

    // ── 원격 사이드바 ──────────────────────────────────────────────────

    /// 그 머신의 사이드바 상태를 다시 받는다(붙어 있을 때만).
    pub fn refresh_sidebar(self: &Arc<Self>, id: &str) {
        let Some(runtime) = self.inner().slots.get(id).map(|s| s.runtime.clone()) else {
            return;
        };
        let machines = Arc::downgrade(self);
        let owned = id.to_string();
        runtime.app_call(
            "sidebar.get",
            Json::Object(Vec::new()),
            Box::new(move |result| {
                let Some(machines) = machines.upgrade() else {
                    return;
                };
                let Ok(data) = result else { return };
                let Some(sidebar) = RemoteSidebar::from_reply(&data) else {
                    return;
                };
                if let Some(slot) = machines.inner().slots.get_mut(&owned) {
                    slot.sidebar = Some(sidebar);
                }
                machines.touch();
            }),
        );
    }

    /*
     * 원격 그룹 편집 (원격 머신 5단계, 결정 3 "그룹은 각 머신에 귀속")
     *
     * 변경 전 정책 - (새 기능) 원격 머신의 그룹은 볼 수 없었다.
     * 변경 후 정책 - 이 Mac 이 들고 있는 그 머신의 사이드바 사본을 바꾸고 `sidebar.update` 로 그 머신에 저장한다. 실패하면
     *   그 머신에서 다시 받아 사본을 정본으로 되돌린다.
     * 변경 이유 - 어느 기기에서 보든·바꾸든 같은 그룹(그 머신 파일이 정본).
     * 영향 범위 - 원격 머신의 `workspace-sidebar.json`. 이 Mac 의 사이드바는 그대로.
     */
    pub fn update_sidebar(self: &Arc<Self>, id: &str, change: impl FnOnce(&mut SidebarState)) {
        let (runtime, sidebar) = {
            let mut inner = self.inner();
            let Some(slot) = inner.slots.get_mut(id) else {
                return;
            };
            let Some(remote) = slot.sidebar.as_mut() else {
                return;
            };
            change(&mut remote.sidebar);
            (slot.runtime.clone(), remote.sidebar.to_json())
        };
        self.touch();
        let params = Json::Object(vec![(
            "sidebar".into(),
            parse_json(sidebar.as_bytes()).unwrap_or(Json::Object(Vec::new())),
        )]);
        let machines = Arc::downgrade(self);
        let owned = id.to_string();
        runtime.app_call(
            "sidebar.update",
            params,
            Box::new(move |result| {
                if result.is_err()
                    && let Some(machines) = machines.upgrade()
                {
                    machines.refresh_sidebar(&owned);
                }
            }),
        );
    }

    /// 원격 머신에 프로젝트를 더해 달라고 한다(그 Mac 의 앱이 등록한다). 답은 `done` 으로.
    pub fn add_project(
        &self,
        id: &str,
        path: &str,
        done: Box<dyn FnOnce(Result<(), ClientError>) + Send>,
    ) {
        let Some(feed) = self.feed(id) else {
            done(Err(ClientError::Disconnected));
            return;
        };
        feed.request(
            "workspace.project.add",
            vec![("path".into(), Json::String(path.to_string()))],
            Box::new(move |result| done(result.map(|_| ()))),
        );
    }

    /// 원격 머신에서 프로젝트를 목록에서 빼 달라고 한다(그 Mac 런타임 `workspace.project.remove` — 원격 허용 목록).
    pub fn remove_project(
        &self,
        id: &str,
        path: &str,
        done: Box<dyn FnOnce(Result<(), ClientError>) + Send>,
    ) {
        let Some(feed) = self.feed(id).filter(|_| self.is_connected(id)) else {
            done(Err(ClientError::Disconnected));
            return;
        };
        feed.request(
            "workspace.project.remove",
            vec![("path".into(), Json::String(path.to_string()))],
            Box::new(move |result| done(result.map(|_| ()))),
        );
    }

    /// 그 머신 앱 호출 하나(붙어 있지 않으면 바로 `Disconnected`).
    pub fn app_call(
        &self,
        id: &str,
        method: &str,
        params: Json,
        done: crate::gui_client::Completion,
    ) {
        let runtime = self.inner().slots.get(id).map(|slot| slot.runtime.clone());
        match runtime {
            Some(runtime) => runtime.app_call(method, params, done),
            None => done(Err(ClientError::Disconnected)),
        }
    }

    // ── 목록 편집 ──────────────────────────────────────────────────────

    /// 머신을 더한다(같은 지문이면 그 머신을 갱신). 붙어서 페어링하는 것은 [`Self::want`].
    pub fn add_machine(
        &self,
        name: &str,
        host: &str,
        port: u16,
        fingerprint: &str,
    ) -> Result<String, BookError> {
        let mut inner = self.inner();
        let id =
            inner
                .book
                .upsert_machine(new_id(), name, host, port, fingerprint, now_seconds())?;
        let book = inner.book.clone();
        drop(inner);
        self.save(&book);
        self.touch();
        Ok(id)
    }

    /// 머신을 고친다. 주소·지문이 바뀌었으면 다음 연결부터 새 값으로(지금 연결은 끊는다).
    pub fn edit_machine(
        &self,
        id: &str,
        name: &str,
        host: &str,
        port: u16,
        fingerprint: &str,
    ) -> Result<(), BookError> {
        let mut inner = self.inner();
        let before = inner.book.machine(id).cloned();
        inner.book.edit_machine(id, name, host, port, fingerprint)?;
        let after = inner.book.machine(id).cloned();
        let moved = before.zip(after).is_some_and(|(b, a)| {
            b.host != a.host || b.port != a.port || b.fingerprint != a.fingerprint
        });
        let book = inner.book.clone();
        drop(inner);
        self.save(&book);
        if moved {
            self.disconnect(id);
            // 지문을 고쳤으면 "주의 필요"를 풀어 다시 연결할 수 있게.
            if let Some(slot) = self.inner().slots.get_mut(id) {
                slot.state.status = LinkStatus::Disconnected;
                slot.state.error = None;
            }
        }
        self.touch();
        Ok(())
    }

    pub fn rename_machine(&self, id: &str, name: &str) {
        let mut inner = self.inner();
        if inner.book.rename_machine(id, name) {
            let book = inner.book.clone();
            drop(inner);
            self.save(&book);
            self.touch();
        }
    }

    /// 머신을 지운다: 링크·세션 공급을 닫고 Keychain 토큰도 지운다.
    pub fn remove_machine(&self, id: &str) {
        let (slot, book) = {
            let mut inner = self.inner();
            if !inner.book.remove_machine(id) {
                return;
            }
            let slot = inner.slots.remove(id);
            (slot, inner.book.clone())
        };
        if let Some(slot) = slot {
            slot.runtime.drop_link();
            // 공급을 놓으면 런타임도 닫힌다(시도 스레드는 슬롯이 없어 끝난다).
            drop(slot);
        }
        machines::forget_token(id);
        self.save(&book);
        self.touch();
    }

    /// Connection 을 더하거나(id 가 없으면) 고친다.
    pub fn save_connection(&self, connection: SshConnection) -> Result<(), BookError> {
        let mut inner = self.inner();
        if inner.book.connection(&connection.id).is_some() {
            inner.book.replace_connection(connection)?;
        } else {
            inner.book.add_connection(connection)?;
        }
        let book = inner.book.clone();
        drop(inner);
        self.save(&book);
        self.touch();
        Ok(())
    }

    pub fn remove_connection(&self, id: &str) {
        let mut inner = self.inner();
        if inner.book.remove_connection(id) {
            let book = inner.book.clone();
            drop(inner);
            self.save(&book);
            self.touch();
        }
    }

    /*
     * 원격 공급 실행 수단 (원격 머신 6단계)
     *
     * 변경 전 정책 - (새 기능) 원격 파일·git 은 공급이 없었다.
     * 변경 후 정책 - 원격 머신은 그 머신 링크로 `app.call ext.dispatch {extension, root, verb, args}` 를 보내고 답을
     *   기다리는 막는 호출(시한 [`EXT_CALL_TIMEOUT`] — Host 쪽 30초보다 조금 길게), 붙어 있지 않으면 `disconnected`.
     *   지운 머신은 None.
     * 변경 이유 - 파일 트리·에디터·git 패널이 범위에 따라 같은 경계로 원격을 부르게.
     * 영향 범위 - 원격 범위의 파일·git 호출(모두 백그라운드 스레드에서).
     *
     * 확인·큰 저장·검색 (사용자 승인 B1·B2·B3)
     * 변경 전 정책 - 수단은 `ext.dispatch` 하나였다.
     * 변경 후 정책 - 이 Mac 에서 확인한 git 요청은 params 에 `confirmed: true` 를 싣고, 파일 올리기(그 링크의 0x02 파일
     *   스트림 — [`crate::remote::link::MachineLink::upload_file`])와 일반 앱 호출(`search.*`)을 함께 준다. 같은 시한·
     *   끊김 규칙.
     * 변경 이유 - 원격에서 확인 git 작업·큰 파일 저장·⌘P/전체 검색.
     * 영향 범위 - 원격 범위 git 확인 verb·에디터 큰 저장·검색.
     */
    pub fn backend(self: &Arc<Self>, source: &RemoteSource, root: &str) -> Option<Backend> {
        match source {
            RemoteSource::Machine(id) => {
                self.inner().book.machine(id)?;
                // 링크는 부를 때마다 찾는다(패널을 연 뒤 붙거나 다시 붙어도 그 링크로).
                let machines = Arc::downgrade(self);
                let (id, root) = (id.clone(), root.to_string());
                let runtime_of = {
                    let (machines, id) = (machines.clone(), id.clone());
                    move || {
                        machines.upgrade().and_then(|machines| {
                            let inner = machines.inner();
                            inner
                                .slots
                                .get(&id)
                                .filter(|slot| slot.state.status == LinkStatus::Connected)
                                .map(|slot| slot.runtime.clone())
                        })
                    }
                };
                let upload_runtime = runtime_of.clone();
                let upload: MachineUpload =
                    Arc::new(move |directory: &str, name: &str, bytes: &[u8]| {
                        let Some(runtime) = upload_runtime() else {
                            return Err(BridgeError::new("disconnected", disconnected_text()));
                        };
                        runtime
                            .upload_file(directory, name, bytes)
                            .map_err(|(code, message)| match code.as_str() {
                                "disconnected" => {
                                    BridgeError::new("disconnected", disconnected_text())
                                }
                                "timed-out" => BridgeError::new(
                                    "timed-out",
                                    tr("That Mac did not answer in time."),
                                ),
                                _ => BridgeError::new("write-failed", message),
                            })
                    });
                let app: MachineApp = Arc::new(move |method: &str, params: Json| {
                    let Some(runtime) = runtime_of() else {
                        return Err(BridgeError::new("disconnected", disconnected_text()));
                    };
                    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
                    runtime.app_call(
                        method,
                        params,
                        Box::new(move |result| {
                            let _ = sender.try_send(result);
                        }),
                    );
                    match receiver.recv_timeout(EXT_CALL_TIMEOUT) {
                        Ok(Ok(data)) => Ok(data),
                        Ok(Err(ClientError::Runtime { code, message })) => Err(BridgeError::new(
                            crate::remote::fs::bridge_code(&code),
                            message,
                        )),
                        Ok(Err(ClientError::Disconnected)) => {
                            Err(BridgeError::new("disconnected", disconnected_text()))
                        }
                        Ok(Err(other)) => {
                            Err(BridgeError::new("remote-failed", format!("{other:?}")))
                        }
                        Err(_) => Err(BridgeError::new(
                            "timed-out",
                            tr("That Mac did not answer in time."),
                        )),
                    }
                });
                let dispatch = app.clone();
                let call: MachineCall = Arc::new(
                    move |extension: &str, verb: &str, args: Json, confirmed: bool| {
                        let mut fields = vec![
                            ("extension".into(), Json::String(extension.into())),
                            ("root".into(), Json::String(root.clone())),
                            ("verb".into(), Json::String(verb.into())),
                            ("args".into(), args),
                        ];
                        // 이 Mac 에서 확인 시트를 거친 요청만(그 Mac 은 없으면 `CONFIRM_REQUIRED`).
                        if confirmed {
                            fields.push(("confirmed".into(), Json::Bool(true)));
                        }
                        dispatch("ext.dispatch", Json::Object(fields))
                            .map(|data| data.get("result").cloned().unwrap_or(Json::Null))
                    },
                );
                Some(Backend {
                    call,
                    upload: Some(upload),
                    app,
                })
            }
        }
    }

    /// 새 Connection id.
    pub fn new_connection_id() -> String {
        new_id()
    }
}

/// 링크는 붙었는데 원격 워크스페이스 모드를 켜지 못했다: 옛 Host 면 사용자 조치(업데이트), 아니면 다시 시도.
fn workspace_error(runtime: &Arc<RemoteRuntime>) -> LinkError {
    use crate::gui_client::RuntimeLink as _;
    match runtime.connect() {
        Err(ClientError::Runtime { code, .. }) if code == "WORKSPACE_UNSUPPORTED" => {
            LinkError::Invalid(WORKSPACE_UNSUPPORTED.into())
        }
        _ => runtime
            .take_closed_by()
            .unwrap_or_else(|| LinkError::Unreachable("remote workspace".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 펼침 → 연결 중 → 연결, 끊기면 원할 때만 1초 뒤 다시.
    #[test]
    fn wanting_connects_and_a_drop_reconnects_only_when_wanted() {
        let mut state = LinkState::default();
        assert_eq!(state.want(), Next::Attempt(Duration::ZERO));
        assert_eq!(state.want(), Next::Idle, "one attempt at a time");
        state.begin(false);
        assert_eq!(state.status, LinkStatus::Connecting);
        state.connected();
        assert_eq!(state.status, LinkStatus::Connected);
        assert_eq!(state.want(), Next::Idle, "already connected");
        assert_eq!(
            state.dropped(Some(LinkError::Unreachable("x".into()))),
            Next::Attempt(BACKOFF_FIRST)
        );
        assert_eq!(state.status, LinkStatus::Disconnected);

        let mut stopped = LinkState::default();
        let _ = stopped.want();
        stopped.connected();
        stopped.stop();
        assert_eq!(stopped.status, LinkStatus::Disconnected);
        // 사용자가 끊은 뒤의 끊김은 다시 붙지 않는다(이미 붙어 있지 않다).
        assert_eq!(stopped.dropped(None), Next::Idle);
    }

    /// 토큰이 없으면 승인 대기, 승인 시간이 지나면 되풀이해 묻지 않고 사용자에게 넘긴다.
    #[test]
    fn pairing_waits_for_approval_and_never_re_asks_on_its_own() {
        let mut state = LinkState::default();
        let _ = state.want();
        state.begin(true);
        assert_eq!(state.status, LinkStatus::AwaitingApproval);
        assert_eq!(state.failed(LinkError::Timeout, true), Next::Idle);
        assert_eq!(state.status, LinkStatus::NeedsAttention);
        // 다시 연결을 누르면 다시 시도한다.
        assert_eq!(state.want(), Next::Attempt(Duration::ZERO));
        assert_eq!(state.error, None);
    }

    /// 사용자가 해야 끝나는 실패(지문 바뀜·거절·차단·다시 페어링)는 자동으로 다시 붙지 않는다.
    #[test]
    fn needs_user_failures_stop_retrying() {
        for error in [
            LinkError::FingerprintMismatch,
            LinkError::Rejected("no".into()),
            LinkError::Blocked,
            LinkError::PairingRequired,
        ] {
            let mut state = LinkState::default();
            let _ = state.want();
            state.begin(false);
            assert_eq!(state.failed(error.clone(), false), Next::Idle, "{error:?}");
            assert_eq!(state.status, LinkStatus::NeedsAttention);
            assert!(!state.attempting);
        }
        // 붙어 있다가 차단으로 끊겨도 같다.
        let mut state = LinkState::default();
        let _ = state.want();
        state.connected();
        assert_eq!(state.dropped(Some(LinkError::Blocked)), Next::Idle);
        assert_eq!(state.status, LinkStatus::NeedsAttention);
    }

    /// 사용자가 붙인 첫 시도만 페어링을 요청할 수 있다: 자동 연결과 재시도는 토큰이 없으면 상대 Mac 에 알럿을
    /// 띄우지 않는다. 이미 시도 중이면 플래그를 건드리지 않는다.
    #[test]
    fn only_a_user_started_attempt_may_ask_for_pairing() {
        let mut state = LinkState::default();
        assert_eq!(state.want_quietly(), Next::Attempt(Duration::ZERO));
        assert!(!state.may_pair, "자동 연결은 페어링 요청 없음");
        assert_eq!(state.want_by_user(), Next::Idle, "이미 시도 중");
        assert!(!state.may_pair, "진행 중 시도의 플래그는 그대로");
        state.begin(false);
        let _ = state.failed(LinkError::PairingRequired, false);
        assert_eq!(state.want_by_user(), Next::Attempt(Duration::ZERO));
        assert!(
            state.may_pair,
            "사용자가 다시 연결을 누르면 페어링 요청 가능"
        );
        state.begin(true);
        assert!(matches!(
            state.failed(LinkError::Timeout, false),
            Next::Attempt(_)
        ));
        assert!(!state.may_pair, "재시도는 페어링 요청 없음");
    }

    /// 재연결 대기는 1초부터 두 배로, 60초에서 멈춘다. 원하지 않으면 다시 붙지 않는다.
    #[test]
    fn reconnect_waits_double_up_to_the_cap() {
        let waits: Vec<u64> = (0..10).map(|n| backoff(n).as_secs()).collect();
        assert_eq!(waits, vec![1, 2, 4, 8, 16, 32, 60, 60, 60, 60]);
        assert_eq!(backoff(u32::MAX), BACKOFF_MAX);

        let mut state = LinkState::default();
        let _ = state.want();
        let mut seen = Vec::new();
        for _ in 0..8 {
            state.begin(false);
            match state.failed(LinkError::Timeout, false) {
                Next::Attempt(wait) => seen.push(wait.as_secs()),
                Next::Idle => panic!("wanted machines keep trying"),
            }
        }
        assert_eq!(seen, vec![1, 2, 4, 8, 16, 32, 60, 60]);
        state.stop();
        assert_eq!(state.failed(LinkError::Timeout, false), Next::Idle);
    }

    /// 머신 간 끌기는 받지 않는다: 이 Mac ↔ 원격, 원격 ↔ 다른 원격 모두 거절, 같은 머신끼리만.
    #[test]
    fn projects_never_move_between_machines() {
        assert!(drop_allowed(None, None));
        assert!(drop_allowed(Some("M1"), Some("M1")));
        assert!(!drop_allowed(Some("M1"), None));
        assert!(!drop_allowed(None, Some("M1")));
        assert!(!drop_allowed(Some("M1"), Some("M2")));
    }

    /// 원격 탭 범위는 이 Mac 경로와 겹치지 않고 (머신, 폴더)로 되읽힌다.
    #[test]
    fn remote_scopes_round_trip_and_never_look_local() {
        let scope = remote_scope("M1", "/Users/me/app:x");
        assert_eq!(scope, "machine:M1:/Users/me/app:x");
        assert_eq!(parse_remote_scope(&scope), Some(("M1", "/Users/me/app:x")));
        assert_eq!(parse_remote_scope("/Users/me/app"), None);
        assert_eq!(parse_remote_scope("machine::/x"), None);
        assert_eq!(parse_remote_scope(""), None);
    }

    /// 연결 실패 문구는 원문이 아닌 사용자 문구(옛 Host 는 업데이트 안내).
    #[test]
    fn link_errors_read_as_user_copy() {
        assert_eq!(
            link_error_text(&LinkError::Invalid(WORKSPACE_UNSUPPORTED.into())),
            crate::l10n::tr("Update BeamLink on that Mac to see its workspace.")
        );
        assert!(
            !link_error_text(&LinkError::Unreachable("os error 61".into())).contains("os error")
        );
    }

    /// B4: 옛 판(워크스페이스 미지원)은 사용자 조치가 필요한 실패라 다시 붙지 않고, 줄에는 '업데이트 필요' 표시와 펼친
    /// 영역·툴팁의 같은 안내 문구(한국어 포함)가 붙는다. 다른 실패에는 표시가 없다.
    #[test]
    fn outdated_macs_show_an_update_notice() {
        let outdated = LinkError::Invalid(WORKSPACE_UNSUPPORTED.into());
        assert!(is_outdated(&outdated) && outdated.needs_user());
        let mut state = LinkState::default();
        let _ = state.want();
        assert_eq!(
            state.failed(outdated.clone(), false),
            Next::Idle,
            "no retry loop"
        );
        assert_eq!(state.status, LinkStatus::NeedsAttention);
        let (badge, tip) = outdated_notice(state.error.as_ref()).unwrap();
        assert_eq!(badge, crate::l10n::tr("Update needed"));
        assert_eq!(tip, link_error_text(&outdated));
        // 한국어 문구(언어 설정과 상관없이 카탈로그로 확인).
        let catalog = crate::l10n::catalog();
        assert_eq!(catalog[OUTDATED_BADGE], "업데이트 필요");
        assert_eq!(
            catalog["Update BeamLink on that Mac to see its workspace."],
            "그 Mac 의 BeamLink 를 업데이트해야 워크스페이스를 볼 수 있어요."
        );
        assert_eq!(outdated_notice(Some(&LinkError::Timeout)), None);
        assert_eq!(
            outdated_notice(Some(&LinkError::Invalid("fingerprint".into()))),
            None
        );
        assert_eq!(outdated_notice(None), None);
    }

    /// `sidebar.get` 답 → 그 머신의 프로젝트·그룹·홈·폴더 구성.
    #[test]
    fn remote_sidebar_reads_projects_groups_and_folders() {
        let data = parse_json(
            r#"{"projects":{"projects":[{"name":"Home","path":"/Users/me","addedAt":1},{"name":"app","path":"/Users/me/app","addedAt":2}]},
                "sidebar":{"groups":[{"id":"6E0A2C51-0B2B-4F4B-9C55-36E79A5F7C10","name":"Work","members":["/Users/me/app"]}]},
                "home":"/Users/me",
                "folders":[{"name":"app","path":"/Users/me/app","worktrees":[
                  {"path":"/Users/me/app","name":"기본","branch":"main","isMain":true,"kind":"worktree"},
                  {"path":"/Users/me/app.wt/x","name":"x","branch":"x","isMain":false,"kind":"worktree"},
                  {"path":"/Users/me/app/lib","name":"lib","branch":null,"isMain":false,"kind":"submodule"}]}]}"#
                .as_bytes(),
        )
        .unwrap();
        let remote = RemoteSidebar::from_reply(&data).expect("sidebar");
        assert_eq!(remote.home, "/Users/me");
        assert_eq!(remote.projects.projects.len(), 2);
        assert_eq!(remote.sidebar.groups.len(), 1);
        assert_eq!(remote.sidebar.groups[0].name, "Work");
        let trees = &remote.worktrees["/Users/me/app"];
        assert_eq!(trees.len(), 3);
        assert!(trees[0].is_main);
        assert_eq!(trees[1].branch.as_deref(), Some("x"));
        assert_eq!(trees[2].kind, FolderKind::Submodule);
        assert!(trees[2].is_inner_repo());
        // 옛 판(home·folders 없음)도 읽는다. `projects` 는 그 Mac 의 프로젝트 파일 그대로(`remote_calls::sidebar_get`).
        let old = parse_json(br#"{"projects":{"projects":[]},"sidebar":{}}"#).unwrap();
        assert!(RemoteSidebar::from_reply(&old).is_some_and(|r| r.worktrees.is_empty()));
        assert!(RemoteSidebar::from_reply(&Json::Null).is_none());
    }

    /// 목록 편집은 상태 폴더 파일에만 쓰고(비밀 없음), 지운 머신은 상태에서도 사라진다.
    #[test]
    fn machine_list_edits_are_saved_without_secrets() {
        let dir = std::env::temp_dir().join(format!("blmh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let machines = Machines::load(Some(dir.clone()), "This Mac".into());
        const FP: &str = "AB:CD:EF:01:23:45:67:89:AB:CD:EF:01:23:45:67:89:AB:CD:EF:01:23:45:67:89:AB:CD:EF:01:23:45:67:89";
        let id = machines
            .add_machine("Studio", "office.example.ts.net", 8484, FP)
            .unwrap();
        assert_eq!(
            machines.add_machine("", "x", 8484, "AB"),
            Err(BookError::InvalidFingerprint)
        );
        machines.rename_machine(&id, "Studio Mac");
        assert!(machines.take_dirty());
        let saved = MachineBook::load(&dir);
        assert_eq!(saved.machines[0].name, "Studio Mac");
        assert!(
            !std::fs::read_to_string(dir.join(machines::FILE_NAME))
                .unwrap()
                .to_lowercase()
                .contains("token")
        );
        machines
            .save_connection(SshConnection {
                id: "C1".into(),
                name: "Server".into(),
                target: "dev".into(),
                user: None,
                port: None,
                identity_file: None,
                added_at: 0.0,
            })
            .unwrap();
        machines.remove_connection("C1");
        assert!(MachineBook::load(&dir).connections.is_empty());
        assert!(
            machines.view(&id).is_none(),
            "never wanted = no feed, no threads"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
