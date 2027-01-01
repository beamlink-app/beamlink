//! 앱이 켜져 있는 동안의 워크스페이스 연결과 폰 공유 메타.
//!
//! 현행 `WorkspaceStore` 는 앱 전역 하나로, 창을 열지 않아도 런타임에 붙어 폰이 workspace.meta·세션 이벤트를
//! 받게 했다. 포팅판도 같게 둔다:
//! - 앱 런치(`LaunchStep::StartWorkspace`)에 [`Hub`] 하나를 만들어 그 세션 피드를 앱이 켜진 내내 들고 있다.
//!   창은 그 피드를 빌려 쓰고(연결 하나) 닫힐 때 자기 화면 스트림만 놓는다.
//! - 허브는 세션 표를 직접 유지하며 프로젝트·워크트리·세션 소속이 바뀌면 0.4초 모아 `workspace.meta.set` 을
//!   보낸다(마지막으로 받아들여진 것과 다를 때만). 창이 열려 있으면 창이 바뀐 입력만 [`Hub::contributions`] 로
//!   넘긴다 — 발행은 허브 하나뿐이다.
//! - 폰발 프로젝트 추가·제거(`workspace.project.add/remove`): 창이 있으면 창이(보이는 목록을 그 자리에서
//!   고친다), 없으면 허브가 상태 파일을 고치고 목록을 다시 읽는다. 같은 순수 함수(`forget_project`)를 쓴다.
//!   폰에서 더해도 Mac 창의 '보는 폴더'는 바꾸지 않는다 — 현행은 바꿨는데(로컬 추가와 같은 경로), 폰에서
//!   누른 것이 Mac 화면을 옮기는 것은 외부 계약이 아니라 재현하지 않는다.
//! - 갱신 루프는 UI 스레드의 비동기 과제다(뷰를 만질 수 있는 곳). 갱신이 없으면 쉬다가 [`wake`] 에 바로 깬다.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Poll, Waker};
use std::time::{Duration, Instant};

use gpui::{App, WeakEntity};

use super::machine_hub::Machines;
use super::meta;
use super::model::projects::ProjectList;
use super::model::sessions::SessionTable;
use super::model::worktrees::{Folder, scan_folders};
use super::sessions::{SessionFeed, SessionUpdate, runtime_dir};
use super::view::WorkspaceView;

/// 바뀐 뒤 이만큼 모아서 한 번 보낸다(현행 `scheduleMetaPublish` 0.4초).
const PUBLISH_DEBOUNCE: Duration = Duration::from_millis(400);
/// 갱신이 없을 때 쉬는 시간(그동안 발행 예약이 익었는지도 본다). 갱신이 오면 [`wake`] 가 먼저 깨운다.
const PUMP_IDLE: Duration = Duration::from_millis(20);
/// 한 번 처리한 뒤 다음 처리까지의 최소 간격 — 출력이 쏟아질 때 조각마다 UI 를 깨우지 않고 모은다.
const PUMP_GAP: Duration = Duration::from_millis(2);

/*
 * 갱신이 오면 바로 깨우기
 *
 * 변경 전 정책 - 갱신 루프가 20ms 마다 한 번씩만 들여다봤다. 터미널에 친 글자의 에코가 도착해도 다음 차례까지(평균 10ms,
 *   길면 20ms) 화면에 나오지 않았고, 원격 터미널은 왕복 시간 위에 그만큼이 더해졌다.
 * 변경 후 정책 - 세션 공급이 갱신을 넣을 때 루프를 깨운다. 연달아 오면 2ms 안의 것을 모아 한 번에 처리한다. 갱신이 없을 때
 *   20ms 마다 도는 것(메타 발행 예약 확인)은 그대로다.
 * 변경 이유 - 입력한 글자가 도착하는 즉시 보이게.
 * 영향 범위 - 워크스페이스 창의 이 Mac·원격 머신 터미널 갱신 시점. 처리 순서와 내용은 그대로.
 */
struct Bell {
    rung: AtomicBool,
    waker: Mutex<Option<Waker>>,
}

static BELL: Bell = Bell {
    rung: AtomicBool::new(false),
    waker: Mutex::new(None),
};

impl Bell {
    fn ring(&self) {
        self.rung.store(true, Ordering::Release);
        let waker = self.waker.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    /// 울릴 때까지, 또는 `limit` 이 끝날 때까지 기다린다. 기다리기 전에 울린 것도 놓치지 않는다.
    async fn wait(&self, limit: impl Future<Output = ()>) {
        let mut limit = Box::pin(limit);
        std::future::poll_fn(|cx| {
            *self.waker.lock().unwrap_or_else(|e| e.into_inner()) = Some(cx.waker().clone());
            if self.rung.swap(false, Ordering::AcqRel) || limit.as_mut().poll(cx).is_ready() {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await
    }
}

/// 갱신 루프를 깨운다(어느 스레드에서나).
pub(super) fn wake() {
    BELL.ring();
}
/// 한 번에 꺼내 처리하는 갱신 수.
const PUMP_BATCH: usize = 256;

struct State {
    projects: ProjectList,
    worktrees: HashMap<String, Vec<Folder>>,
    sessions: SessionTable,
    session_scopes: Option<BTreeMap<String, String>>,
    /// 발행 예약이 걸렸는지(익으면 보낸다). 연결 전이면 익은 채로 다음 틱에 다시 본다.
    due: Option<Instant>,
    /// 마지막으로 런타임이 받아들인 메타(직렬화).
    published: Option<String>,
    /// 창이 넘긴 입력과 폴더 구성이 바뀐 횟수(표식).
    inputs: u64,
    /// 세션 표가 바뀐 횟수(표식).
    applied: u64,
}

pub struct Hub {
    feed: Arc<SessionFeed>,
    /// 원격 머신 목록·연결·머신별 세션 공급(원격 머신 5단계). 접힌 머신은 붙지 않는다.
    machines: Arc<Machines>,
    state: Mutex<State>,
    window: Mutex<Option<WeakEntity<WorkspaceView>>>,
    home: String,
    state_dir: Option<std::path::PathBuf>,
    /// 갱신 채널(루프를 시작하기 전까지만 들고 있다가 [`pump`] 가 가져간다).
    pending_updates: Mutex<Option<Receiver<SessionUpdate>>>,
}

/// 앱 전역 허브(앱이 켜져 있는 동안 하나).
static HUB: std::sync::OnceLock<Arc<Hub>> = std::sync::OnceLock::new();

/// 앱 런치에 한 번: 런타임에 붙어 세션·프로젝트 입력을 계속 받는다(창이 없어도).
pub fn start(cx: &mut App) {
    if HUB.get().is_some() {
        return;
    }
    let Some(dir) = runtime_dir() else { return };
    let _ = HUB.set(new_hub(&dir));
    pump(cx);
}

/// 메타·프로젝트 정규화에 쓰는 홈 폴더(창과 같은 규칙 — `std::env::home_dir`).
fn home_for_meta() -> String {
    std::env::home_dir()
        .map(|h| h.display().to_string())
        .unwrap_or_else(|| "/".into())
}

/// 런타임 폴더 `dir` 에 붙는 허브(창 없이 세션 표·메타를 유지한다). 갱신 루프는 부른 쪽이 [`pump`] 로.
pub fn new_hub(dir: &std::path::Path) -> Arc<Hub> {
    new_hub_with(dir, super::state_directory())
}

/// 상태 폴더를 지정해 만든다(시험이 실제 상태 폴더를 건드리지 않게).
fn new_hub_with(dir: &std::path::Path, directory: Option<std::path::PathBuf>) -> Arc<Hub> {
    let read = |name: &str| {
        directory
            .as_ref()
            .and_then(|d| std::fs::read(d.join(name)).ok())
    };
    let mut projects = read(super::model::projects::FILE_NAME)
        .and_then(|bytes| ProjectList::from_json(&bytes))
        .unwrap_or_default();
    // 현행 스토어처럼 Home 을 늘 첫 항목으로 둔다(`WorkspaceStore.init` 의 ensureHome — 창이 없어도 같은 메타).
    projects.ensure_home(
        &home_for_meta(),
        super::model::projects::now_reference_seconds(),
    );
    let session_scopes = read(super::model::state::FILE_NAME)
        .and_then(|bytes| super::model::state::Arrangement::from_json(&bytes))
        .and_then(|a| a.session_scopes);
    let home = home_for_meta();
    let (feed, rx) = SessionFeed::start(dir);
    // 이 Mac 이름은 첫 연결 시도 때 연결 스레드에서 읽는다(빈 값).
    let machines = Machines::load(directory.clone(), String::new());
    let hub = Arc::new(Hub {
        feed,
        machines,
        state: Mutex::new(State {
            projects,
            worktrees: HashMap::new(),
            sessions: SessionTable::default(),
            session_scopes,
            due: None,
            published: None,
            inputs: 0,
            applied: 0,
        }),
        window: Mutex::new(None),
        home,
        state_dir: directory,
        pending_updates: Mutex::new(None),
    });
    hub.spawn_worktree_scan();
    hub.pending_updates
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .replace(rx);
    hub
}

impl Hub {
    /// 앱 전역 허브(시험·홈 폴더 없음이면 None).
    pub fn global() -> Option<&'static Arc<Hub>> {
        HUB.get()
    }
    /// 창이 이 피드를 빌려 쓰기 시작한다.
    pub fn attach_window(&self, view: WeakEntity<WorkspaceView>) {
        *self.window.lock().unwrap_or_else(|e| e.into_inner()) = Some(view);
    }

    /// 창이 닫혔다: 화면 스트림을 모두 놓고(연결은 계속), 다음에 창이 열리면 새로 말을 건다.
    pub fn detach_window(&self) {
        *self.window.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.feed.release_all_streams();
        self.machines.release_all_streams();
    }

    pub fn feed(&self) -> &Arc<SessionFeed> {
        &self.feed
    }

    /// 원격 머신 연결 관리자.
    pub fn machines(&self) -> &Arc<Machines> {
        &self.machines
    }

    pub fn view(&self) -> Option<WeakEntity<WorkspaceView>> {
        self.window
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn home(&self) -> &str {
        &self.home
    }

    /// 허브가 아는 프로젝트 목록과 그 폴더 구성(워크트리·서브모듈 — 원격 `ext.dispatch` 의 root 검사용 복사본).
    pub fn known_folders(&self) -> (ProjectList, HashMap<String, Vec<Folder>>) {
        let state = self.state();
        (state.projects.clone(), state.worktrees.clone())
    }

    /// 에이전트가 도는 이 Mac 의 터미널(창이 없어도 안다).
    pub(super) fn agent_terminals(&self) -> Vec<super::subagents::AgentTerminal> {
        self.state()
            .sessions
            .sessions
            .values()
            .filter_map(|s| {
                Some(super::subagents::AgentTerminal {
                    id: s.id.clone(),
                    agent: s.agent.as_deref()?.trim().to_string(),
                    cwd: s.cwd.clone(),
                })
            })
            .collect()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /*
     * 창의 워크스페이스 입력 받기 (현행은 스토어 하나가 모두 가졌다)
     *
     * 변경 전 정책 - (포팅판) 메타를 올리는 코드가 없었다.
     * 변경 후 정책 - 창이 그릴 때마다 프로젝트·워크트리·세션 소속의 최신 값을 넘긴다(바뀐 때만 복사한다).
     *   허브는 그 값을 메타에 쓰고 0.4초 모아 한 번 보낸다.
     * 변경 이유 - 지금 상태의 단일 창구는 창이다(로컬 추가·이름 변경·워크트리 스캔이 창에서 일어난다).
     * 영향 범위 - 창이 열려 있을 때의 메타 입력만. 창이 없으면 허브가 시작 때 읽은 것을 올린다.
     */
    pub fn contributions(
        &self,
        projects: &ProjectList,
        worktrees: &HashMap<String, Vec<Folder>>,
        session_scopes: &Option<BTreeMap<String, String>>,
    ) {
        let mut state = self.state();
        let same = state.projects == *projects
            && state.session_scopes == *session_scopes
            && state.worktrees.len() == worktrees.len()
            && worktrees
                .iter()
                .all(|(k, v)| state.worktrees.get(k) == Some(v));
        if same {
            return;
        }
        state.projects = projects.clone();
        state.worktrees = worktrees.clone();
        state.session_scopes = session_scopes.clone();
        state.inputs += 1;
        state.due.get_or_insert_with(Instant::now);
    }

    /// 갱신이 들어왔거나 처리했다는 표식(표가 바뀐 경우). 0.4초 모아 한 번.
    fn mark_changed(&self) {
        let mut state = self.state();
        state.applied += 1;
        state.due.get_or_insert_with(Instant::now);
    }

    /// 세션 갱신 하나: 자기 표에 적용한다. 폰 프로젝트 요청은 창이 없을 때 여기서 처리한다.
    fn absorb(self: &Arc<Self>, update: &SessionUpdate) {
        match update {
            SessionUpdate::ProjectAdd(path) if self.view().is_none() => {
                self.add_project(path.clone())
            }
            SessionUpdate::ProjectRemove(path) if self.view().is_none() => {
                self.remove_project(path.clone())
            }
            SessionUpdate::MetaPublished(sent) => {
                self.state().published = Some(sent.clone());
                return;
            }
            _ => {}
        }
        if let Some(copy) = update.table_copy() {
            let mut state = self.state();
            let mut connected = false;
            copy.apply(&mut state.sessions, &mut connected);
            drop(state);
            self.mark_changed();
        }
    }

    /// 지금 보낼 메타가 있으면 보낸다(마지막으로 받아들여진 것과 다를 때만, 연결돼 있을 때만).
    fn publish_if_due(&self) {
        if !self.feed.is_connected() {
            return;
        }
        let meta_json = {
            let mut state = self.state();
            let Some(due) = state.due else { return };
            if due.elapsed() < PUBLISH_DEBOUNCE {
                return;
            }
            state.due = None;
            let meta_json = meta::build(
                &state.projects,
                &state.worktrees,
                &state.sessions,
                state.session_scopes.as_ref(),
            );
            let sent = meta_json.to_compact_string();
            if state.published.as_deref() == Some(sent.as_str()) {
                return;
            }
            meta_json
        };
        self.feed.publish_meta(meta_json);
    }

    /// 창이 없을 때의 폰 프로젝트 추가: 로컬 추가와 같은 규칙(저장소 루트)이되 보는 폴더는 두지 않는다.
    fn add_project(self: &Arc<Self>, path: String) {
        let root = super::project_sidebar::repository_root(std::path::Path::new(&path))
            .map(|p| p.display().to_string())
            .unwrap_or(path);
        let now = super::model::projects::now_reference_seconds();
        let (added, json) = {
            let mut state = self.state();
            let before = state.projects.projects.len();
            state.projects.add(&root, &self.home, now);
            let added = state.projects.projects.len() != before;
            (added, state.projects.to_json())
        };
        if !added {
            return;
        }
        self.write(super::model::projects::FILE_NAME, &json);
        self.inputs_changed();
        self.scan_one(root);
    }

    /// 창이 없을 때의 폰 프로젝트 제거: 목록·사이드바 기억·탭 소속에서 뺀다(탭 소속은 시작 때 읽은 배치 기준).
    fn remove_project(self: &Arc<Self>, path: String) {
        let (removed, json) = {
            let mut state = self.state();
            let mut sidebar = super::model::sidebar::SidebarState::default();
            let mut arrangement = super::model::state::Arrangement::default();
            let State {
                projects,
                worktrees,
                ..
            } = &mut *state;
            let removed = super::project_sidebar::forget_project(
                &path,
                &self.home,
                projects,
                &mut sidebar,
                &mut arrangement,
                worktrees,
            );
            (removed, state.projects.to_json())
        };
        if !removed {
            return;
        }
        self.write(super::model::projects::FILE_NAME, &json);
        self.inputs_changed();
    }

    fn inputs_changed(&self) {
        let mut state = self.state();
        state.inputs += 1;
        state.due.get_or_insert_with(Instant::now);
    }

    fn write(&self, name: &str, json: &str) {
        if let Some(dir) = &self.state_dir {
            super::write_state_file(dir, name, json);
        }
    }

    /// 프로젝트 하나의 폴더 구성을 읽어 둔다(폰이 더한 직후). git 명령이라 백그라운드에서(UI 를 막지 않게).
    fn scan_one(self: &Arc<Self>, project: String) {
        let hub = self.clone();
        let home = self.home.clone();
        std::thread::Builder::new()
            .name("com.getbeamlink.workspace.scan".into())
            .spawn(move || {
                let folders = scan_folders(&project, &home);
                hub.state().worktrees.insert(project, folders);
                hub.inputs_changed();
            })
            .ok();
    }

    /// 시작할 때 모든 프로젝트의 폴더 구성을 읽는다(창 없이도 메타에 워크트리가 실리도록). 백그라운드.
    fn spawn_worktree_scan(self: &Arc<Self>) {
        let projects: Vec<String> = self
            .state()
            .projects
            .projects
            .iter()
            .map(|p| p.path.clone())
            .collect();
        let hub = self.clone();
        let home = self.home.clone();
        std::thread::Builder::new()
            .name("com.getbeamlink.workspace.scan".into())
            .spawn(move || {
                for project in projects {
                    let folders = scan_folders(&project, &home);
                    hub.state().worktrees.insert(project, folders);
                }
                hub.inputs_changed();
            })
            .ok();
    }
}

/// 앱 전역 허브의 갱신 루프(UI 스레드의 비동기 과제): 갱신을 꺼내 허브에 적용하고 창으로 넘긴다.
fn pump(cx: &mut App) {
    let Some(hub) = HUB.get().cloned() else {
        return;
    };
    let Some(rx) = hub
        .pending_updates
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
    else {
        return;
    };
    let rx = Mutex::new(rx);
    cx.spawn(async move |cx| {
        loop {
            let (batch, closed) = {
                let rx = rx.lock().unwrap_or_else(|e| e.into_inner());
                let mut batch = Vec::new();
                let mut closed = false;
                while batch.len() < PUMP_BATCH {
                    match rx.try_recv() {
                        Ok(update) => batch.push(update),
                        Err(std::sync::mpsc::TryRecvError::Empty) => break,
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                            closed = true;
                            break;
                        }
                    }
                }
                (batch, closed)
            };
            for update in batch {
                hub.absorb(&update);
                if let Some(view) = hub.view() {
                    let _ = view.update(cx, |view, cx| view.apply_hub_update(update, cx));
                }
            }
            // 원격 머신: 세션 갱신은 그 머신 표에 적용한 뒤 창으로, 상태·목록 변화는 한 번 다시 그리기로.
            let remote = hub.machines.drain();
            let changed = hub.machines.take_dirty();
            if (changed || !remote.is_empty())
                && let Some(view) = hub.view()
            {
                let _ = view.update(cx, |view, cx| {
                    for (machine, update) in remote {
                        view.apply_machine_update(&machine, update, cx);
                    }
                    if changed {
                        cx.notify();
                    }
                });
            }
            hub.publish_if_due();
            if closed {
                return;
            }
            cx.background_executor().timer(PUMP_GAP).await;
            BELL.wait(cx.background_executor().timer(PUMP_IDLE)).await;
        }
    })
    .detach();
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::model::projects::FILE_NAME;
    use std::sync::mpsc::RecvTimeoutError;

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("blhub-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 기다리기 전에 울린 것도, 기다리는 중 다른 스레드에서 울린 것도 바로 깨운다. 울리지 않으면 제한 시간에 깬다.
    #[test]
    fn the_bell_wakes_the_pump_right_away() {
        struct Unpark(std::thread::Thread);
        impl std::task::Wake for Unpark {
            fn wake(self: Arc<Self>) {
                self.0.unpark();
            }
        }
        fn block_on(future: impl Future<Output = ()>) -> Duration {
            let started = Instant::now();
            let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
            let mut cx = std::task::Context::from_waker(&waker);
            let mut future = Box::pin(future);
            while future.as_mut().poll(&mut cx).is_pending() {
                assert!(started.elapsed() < Duration::from_secs(5), "never woke");
                std::thread::park_timeout(Duration::from_secs(5));
            }
            started.elapsed()
        }
        static LOCAL: Bell = Bell {
            rung: AtomicBool::new(false),
            waker: Mutex::new(None),
        };
        LOCAL.ring();
        block_on(LOCAL.wait(std::future::pending()));
        let ringer = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(30));
            LOCAL.ring();
        });
        block_on(LOCAL.wait(std::future::pending()));
        ringer.join().unwrap();
        block_on(LOCAL.wait(std::future::ready(())));
    }

    /// 창이 없는 허브가 폰의 프로젝트 추가·제거를 상태 파일에 반영한다(같은 순수 함수, 중복 무시).
    #[test]
    fn a_windowless_hub_applies_phone_project_requests() {
        let root = temp("phone");
        let hub_state = root.join("hs");
        let project = root.join("proj");
        std::fs::create_dir_all(&hub_state).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        let hub = new_hub_with(&root.join("rt"), Some(hub_state.clone()));
        let path = project.display().to_string();
        let saved = |hub_state: &std::path::Path| {
            std::fs::read_to_string(hub_state.join(FILE_NAME)).unwrap_or_default()
        };
        let listed = |text: String| -> Vec<String> {
            beamlink_protocol::parse_json(text.as_bytes())
                .ok()
                .and_then(|meta| match meta.get("projects").cloned() {
                    Some(beamlink_protocol::Json::Array(rows)) => Some(
                        rows.iter()
                            .filter_map(|r| r.get("path").and_then(beamlink_protocol::Json::as_str))
                            .map(str::to_string)
                            .collect(),
                    ),
                    _ => None,
                })
                .unwrap_or_default()
        };
        hub.absorb(&SessionUpdate::ProjectAdd(path.clone()));
        // 현행처럼 Home 이 늘 첫 항목이고 그 뒤에 더한 프로젝트(창이 없어도 같은 메타).
        assert_eq!(
            listed(saved(&hub_state)),
            vec![hub.home().to_string(), path.clone()]
        );
        hub.absorb(&SessionUpdate::ProjectAdd(path.clone()));
        assert_eq!(
            hub.state()
                .projects
                .projects
                .iter()
                .filter(|p| p.path == path)
                .count(),
            1
        );
        hub.absorb(&SessionUpdate::ProjectRemove(path.clone()));
        assert_eq!(
            listed(saved(&hub_state)),
            vec![hub.home().to_string()],
            "{}",
            saved(&hub_state)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 창이 그려지지 않아도 창의 추가·제거가 허브에 닿아 발행이 예약된다. 창을 닫은 뒤 폰이 더해도 창에서 더한
    /// 프로젝트가 파일에서 빠지지 않는다.
    #[test]
    fn a_hidden_window_still_hands_its_projects_to_the_hub() {
        let root = temp("hidden");
        let hub_state = root.join("hs");
        let (first, second) = (root.join("first"), root.join("second"));
        for dir in [&hub_state, &first, &second] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let hub = new_hub_with(&root.join("rt"), Some(hub_state.clone()));
        let mut view = WorkspaceView::new(crate::workspace::view::Loaded {
            settings: Default::default(),
            catalog: crate::workspace::style::catalog::Catalog::built_in(),
            arrangement: Default::default(),
            projects: hub.known_folders().0,
            sidebar: Default::default(),
            home: hub.home().to_string(),
            state_dir: Some(hub_state.clone()),
        });
        let first = view
            .projects
            .add(&first.display().to_string(), hub.home(), 1.0)
            .path;
        hub.state().due = None;
        view.share_with(&hub);
        assert!(hub.known_folders().0.get(&first).is_some());
        assert!(hub.state().due.is_some(), "publish is scheduled");
        // 창 없는 허브에 폰이 다른 프로젝트를 더한다: 파일에 둘 다 있다.
        hub.absorb(&SessionUpdate::ProjectAdd(second.display().to_string()));
        let saved = std::fs::read(hub_state.join(FILE_NAME)).unwrap();
        let saved = ProjectList::from_json(&saved).unwrap();
        assert!(saved.get(&first).is_some(), "the window's project is kept");
        assert_eq!(saved.projects.len(), 3, "home, first, second");
        // 제거도 같은 길로 닿는다.
        assert!(view.projects.remove(&first, hub.home()));
        hub.state().due = None;
        view.share_with(&hub);
        assert!(hub.known_folders().0.get(&first).is_none());
        assert!(hub.state().due.is_some());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 격리된 실제 런타임 상대 E2E: 허브가 붙으면 프로젝트·워크트리 메타를 올리고, 런타임이 그 것을
    /// `workspace-meta.json` 에 남긴다. cwd 가 프로젝트 안인 세션은 sessionFolders 에 그 폴더로 실린다.
    /// `BEAMLINK_TEST_RUNTIME=<경로> cargo test -p beamlink-app hub_publishes_meta -- --ignored`.
    #[test]
    #[ignore = "needs BEAMLINK_TEST_RUNTIME (real terminal runtime binary)"]
    fn hub_publishes_meta_against_an_isolated_runtime() {
        use crate::gui_client::{GuiClient, Listener, StreamEvent};
        use crate::workspace::model::sessions::SessionTable;
        use beamlink_protocol::Json;
        use std::sync::mpsc::channel;

        let Some(binary) = std::env::var_os("BEAMLINK_TEST_RUNTIME") else {
            return;
        };
        let root = temp("meta");
        let state = root.join("s");
        let home = root.join("h");
        let hub_state = root.join("hs");
        let project = root.join("repo");
        for dir in [&state, &home, &hub_state, &project] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let git = |args: &[&str]| {
            let status = std::process::Command::new("/usr/bin/git")
                .arg("-C")
                .arg(&project)
                .args(args)
                .env("HOME", &home)
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@example.com")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@example.com")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        git(&["init", "-b", "main"]);
        std::fs::write(project.join("a.txt"), "x").unwrap();
        git(&["add", "a.txt"]);
        git(&["commit", "-m", "one"]);
        let project_path = crate::workspace::model::projects::normalize(
            &project.display().to_string(),
            &home.display().to_string(),
        );
        let mut list = ProjectList::default();
        list.add(&project_path, &home.display().to_string(), 1.0);
        std::fs::write(hub_state.join(FILE_NAME), list.to_json()).unwrap();

        struct Cleanup(std::process::Child, std::path::PathBuf);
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

        let hub = new_hub_with(&state, Some(hub_state.clone()));
        let rx = hub
            .pending_updates
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .expect("updates");
        let meta_file = state.join("workspace-meta.json");
        let saved = |file: &std::path::Path| -> Json {
            std::fs::read_to_string(file)
                .ok()
                .and_then(|text| beamlink_protocol::parse_json(text.as_bytes()).ok())
                .unwrap_or(Json::Null)
        };
        let drain = |until: &dyn Fn() -> bool, what: &str| {
            let deadline = Instant::now() + Duration::from_secs(20);
            while !until() {
                assert!(Instant::now() < deadline, "timed out waiting for {what}");
                match rx.recv_timeout(Duration::from_millis(50)) {
                    Ok(update) => hub.absorb(&update),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => panic!("updates closed"),
                }
                hub.publish_if_due();
            }
        };
        // 프로젝트·워크트리·기본 체크아웃 브랜치가 런타임에 저장됐다.
        drain(
            &|| {
                let Json::Array(rows) = saved(&meta_file)
                    .get("projects")
                    .cloned()
                    .unwrap_or(Json::Null)
                else {
                    return false;
                };
                rows.iter().any(|row| {
                    row.get("path").and_then(Json::as_str) == Some(project_path.as_str())
                        && matches!(
                            row.get("worktrees"),
                            Some(Json::Array(trees))
                                if matches!(
                                    trees.first().and_then(|m| m.get("branch")).and_then(Json::as_str),
                                    Some("main")
                                )
                        )
                })
            },
            "project meta with the main branch",
        );

        // 다른 클라이언트(폰)가 프로젝트 폴더에서 세션을 만들면 sessionFolders 에 그 폴더로 실린다.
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
                field("cwd", Json::String(project.display().to_string())),
                field("label", Json::String("hub-e2e".into())),
                field("cols", Json::Number("80".into())),
                field("rows", Json::Number("24".into())),
            ],
            Box::new(move |result| {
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
        drain(
            &|| {
                saved(&meta_file)
                    .get("sessionFolders")
                    .and_then(|m| m.get(&id))
                    .and_then(Json::as_str)
                    == Some(project_path.as_str())
            },
            "sessionFolders for the new session",
        );
        // 세션 표도 허브가 들고 있다(창이 없어도).
        let mut table = SessionTable::default();
        let _ = &mut table;
        assert!(
            hub.state().sessions.get(&id).is_some(),
            "hub keeps the session table"
        );
        other.close();
    }
}
