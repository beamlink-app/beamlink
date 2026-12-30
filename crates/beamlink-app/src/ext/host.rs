//! 내장 표면을 gpui 창에 놓는 연결과 요청 라우터.
//!
//! 배치 규칙: 표면 자리(`slot`)는 그릴 때마다 자기 칸(창 좌상단 기준 pt)을 표면에 알리고 "이번 그리기에 보였다"
//! 고 적는다. 창 뿌리의 맨 마지막 자식(`sweep`)이 그 뒤에 그려지며, 이번 그리기에 자리가 없던 표면을 숨긴다 —
//! 탭을 바꾸거나 패널을 닫아 자리가 사라지면 다음 그리기에서 표면도 사라진다. 표면은 처음 보일 때 만든다.
//!
//! 라우터: 공통 verb 는 `host.info`·`host.context`·`storage.get/set/delete/keys`·`http.fetch`. git 페이지의
//! `git.*` 는 `git_api` 로. 페이지가 창에 부탁하는 화면 동작(diff 열기 등)은 창 대기열([`ExtAction`])로.
//!
//! 겹침(R5): gpui 메뉴·대화 상자 안의 [`occluder`] 가 칸을 기록하고, `sweep` 이 그 칸과 닿는 표면을 숨긴다.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};

use beamlink_protocol::Json;
use gpui::{AppContext as _, Bounds, IntoElement, Pixels, Styled as _, Window, canvas};

use super::bridge::BridgeError;
use super::gate::{Action, Decision, Grants};
use super::storage::Storage;
use super::surface::{self, Call, WebSurface};

/// 페이지가 창에 부탁한 화면 동작(예: diff 탭 열기). 창이 다음 그리기에서 처리한다.
#[derive(Debug, Clone, PartialEq)]
pub struct ExtAction {
    /// 부탁한 표면의 자리 이름.
    pub key: String,
    pub verb: String,
    pub args: Json,
}

struct Placed {
    surface: WebSurface,
    owner: String,
    /// 앱이 정한 문맥(저장소 폴더·diff 대상·테마 등). 페이지는 `host.context` 로 읽고, 바뀌면
    /// `context.changed` 를 받는다. 페이지가 저장소를 고르지 못하게 하는 경계다.
    context: Json,
    /// 이번 그리기에 놓인 칸(겹침 판정용).
    bounds: Option<Bounds<Pixels>>,
}

/// 창 하나의 내장 표면들(키 = 자리 이름).
#[derive(Default)]
pub struct Slots {
    placed: RefCell<HashMap<String, Placed>>,
    seen: RefCell<HashSet<String>>,
    /// 이번 그리기에 gpui 가 표면 위에 그린 것(메뉴·대화 상자)의 칸.
    occluders: RefCell<Vec<Bounds<Pixels>>>,
    actions: RefCell<Vec<ExtAction>>,
    /// 다음에 놓일 때 키보드를 줄 자리.
    keyboard_to: RefCell<Option<String>>,
}

impl Slots {
    #[allow(clippy::too_many_arguments, reason = "one placement step")]
    fn place(
        self: &Rc<Self>,
        key: &str,
        owner: &str,
        page: &str,
        context: &Json,
        bounds: Bounds<Pixels>,
        window: &Window,
    ) {
        let Some(parent) = crate::macos::content_view(window) else {
            return;
        };
        let mut placed = self.placed.borrow_mut();
        if !placed.contains_key(key) {
            let made = if owner == super::canvas::OWNER {
                WebSurface::dev(context)
            } else {
                WebSurface::new(owner, page)
            };
            let Some(surface) = made else {
                return;
            };
            SURFACE_SLOTS.with(|slots| {
                slots
                    .borrow_mut()
                    .insert(surface.id(), (Rc::downgrade(self), key.to_string()))
            });
            placed.insert(
                key.to_string(),
                Placed {
                    surface,
                    owner: owner.to_string(),
                    context: context.clone(),
                    bounds: None,
                },
            );
        }
        let Some(entry) = placed.get_mut(key) else {
            return;
        };
        if entry.context != *context {
            entry.context = context.clone();
            entry.surface.context_changed(context);
        }
        entry.bounds = Some(bounds);
        entry.surface.place(
            &parent,
            f64::from(f32::from(bounds.origin.x)),
            f64::from(f32::from(bounds.origin.y)),
            f64::from(f32::from(bounds.size.width)),
            f64::from(f32::from(bounds.size.height)),
        );
        if self.keyboard_to.borrow().as_deref() == Some(key) {
            self.keyboard_to.borrow_mut().take();
            entry.surface.take_keyboard();
        }
        // 페이지 요청이 확인 시트를 띄울 창(표면이 놓인 창).
        SURFACE_WINDOWS.with(|windows| {
            windows
                .borrow_mut()
                .insert(entry.surface.id(), window.window_handle())
        });
        self.seen.borrow_mut().insert(key.to_string());
    }

    /*
     * 표면 숨기기 — 자리 없음 + gpui 겹침
     *
     * 변경 전 정책 - 이번 그리기에 자리가 없던 표면만 숨겼다. 네이티브 웹뷰는 gpui 가 그린 메뉴·대화 상자보다
     *   위에 놓여, 표면 위로 연 메뉴·대화 상자가 웹뷰에 가렸다.
     * 변경 후 정책 - 이번 그리기에 gpui 가 표면 위 층(컨텍스트 메뉴 판·대화 상자)을 그렸으면 그 칸을 겹침으로
     *   기록하고, 놓인 칸이 겹침과 닿는 표면도 숨긴다. 겹침이 사라진 다음 그리기에서 다시 보인다.
     * 변경 이유 - 웹뷰를 gpui 층 아래로 내릴 방법이 없다(웹뷰는 창 뷰의 하위 뷰라 항상 위).
     * 영향 범위 - 모든 내장 웹 표면. 알림(토스트)·툴팁은 겹침으로 치지 않는다(가리면 표면이 자주 사라져서).
     *
     * 토스트·툴팁 구멍 (이월 항목)
     * 변경 전 정책 - 토스트·툴팁은 겹침에서 빠져 있어 웹 표면(git 패널·에디터) 위에 뜨면 웹뷰 아래에 깔려 안 보였다.
     * 변경 후 정책 - 토스트·툴팁 안의 [`cutout`] 이 칸을 기록하고, 보이는 표면마다 그 칸과 겹친 부분만 웹뷰
     *   레이어 마스크로 뚫는다(표면은 숨기지 않는다). 겹침이 없으면 마스크를 뗀다.
     * 변경 이유 - 표면을 통째로 숨기면 툴팁·토스트가 뜰 때마다 패널이 깜빡여 일부러 뺐던 것 — 구멍이면 그 걱정이 없다.
     * 영향 범위 - 내장 웹 표면의 보이는 부분(구멍 칸은 gpui 층이 보이고 그 칸의 클릭은 웹뷰가 그대로 받는다).
     */
    fn sweep(&self, window: &Window) {
        let seen = std::mem::take(&mut *self.seen.borrow_mut());
        let occluders = std::mem::take(&mut *self.occluders.borrow_mut());
        let cutouts = CUTOUTS
            .with(|map| map.borrow_mut().remove(&window.window_handle().window_id()))
            .unwrap_or_default();
        for (key, entry) in self.placed.borrow().iter() {
            let covered = entry
                .bounds
                .is_some_and(|b| occluders.iter().any(|o| o.intersects(&b)));
            if !seen.contains(key) || covered {
                entry.surface.hide();
                continue;
            }
            let Some(bounds) = entry.bounds else { continue };
            let pt = |v: Pixels| f64::from(f32::from(v));
            let holes: Vec<[f64; 4]> = cutouts
                .iter()
                .filter(|c| c.intersects(&bounds))
                .map(|c| {
                    let hole = c.intersect(&bounds);
                    [
                        pt(hole.origin.x - bounds.origin.x),
                        pt(hole.origin.y - bounds.origin.y),
                        pt(hole.size.width),
                        pt(hole.size.height),
                    ]
                })
                .collect();
            entry.surface.set_cutouts(&holes);
        }
    }

    /// 자리 `key` 의 표면에 이벤트를 보낸다(없으면 아무 일도 없다).
    pub fn emit(&self, key: &str, name: &str, payload: &Json) {
        if let Some(entry) = self.placed.borrow().get(key) {
            entry.surface.emit(name, payload);
        }
    }

    /// 주인 `owner` 의 모든 표면에 이벤트를 보낸다.
    pub fn emit_owner(&self, owner: &str, name: &str, payload: &Json) {
        for entry in self.placed.borrow().values() {
            if entry.owner == owner {
                entry.surface.emit(name, payload);
            }
        }
    }

    /// 자리 `key` 의 라이브 캔버스에 보내기 결과를 알린다.
    pub fn finish_pick(&self, key: &str, result: Result<(), &str>) {
        if let Some(entry) = self.placed.borrow().get(key) {
            entry.surface.finish_pick(result);
        }
    }

    /// 자리 `key` 의 문맥(앱이 정한 것).
    pub fn context(&self, key: &str) -> Option<Json> {
        self.placed.borrow().get(key).map(|e| e.context.clone())
    }

    /// 자리 `key` 의 표면을 없앤다(창에서 떼고 기다리던 요청에 실패로 답한다).
    pub fn close(&self, key: &str) {
        if let Some(entry) = self.placed.borrow_mut().remove(key) {
            forget_surface(entry.surface.id());
        }
    }

    /// 자리 이름이 `keep` 에 없는 표면을 모두 없앤다(닫힌 diff 탭 정리).
    pub fn retain(&self, keep: impl Fn(&str) -> bool) {
        let gone: Vec<String> = self
            .placed
            .borrow()
            .keys()
            .filter(|k| !keep(k))
            .cloned()
            .collect();
        for key in gone {
            self.close(&key);
        }
    }

    /// 자리 `key` 의 표면이 다음에 놓일 때 키보드를 준다(같은 그리기의 되찾기보다 나중에 처리된다).
    pub fn give_keyboard(&self, key: &str) {
        *self.keyboard_to.borrow_mut() = Some(key.to_string());
    }

    /// 페이지가 부탁한 화면 동작을 꺼낸다(창이 그릴 때).
    pub fn take_actions(&self) -> Vec<ExtAction> {
        std::mem::take(&mut *self.actions.borrow_mut())
    }
}

fn forget_surface(id: u64) {
    SURFACE_WINDOWS.with(|windows| windows.borrow_mut().remove(&id));
    SURFACE_SLOTS.with(|slots| slots.borrow_mut().remove(&id));
}

impl Drop for Slots {
    fn drop(&mut self) {
        // 창이 닫혀 표면들이 사라진다 — 창 기록도 지운다.
        for entry in self.placed.borrow().values() {
            forget_surface(entry.surface.id());
        }
    }
}

/// 표면 자리: 부모 칸을 다 채운다. `page` = 주인 자산 안의 페이지(`index.html` 등), `context` = 앱이 정한 문맥.
pub fn slot(
    slots: &Rc<Slots>,
    key: &str,
    owner: &str,
    page: &str,
    context: Json,
) -> impl IntoElement {
    let slots = slots.clone();
    let key = key.to_string();
    let owner = owner.to_string();
    let page = page.to_string();
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| slots.place(&key, &owner, &page, &context, bounds, window),
    )
    .size_full()
}

/// gpui 가 표면 위에 그리는 층(메뉴 판·대화 상자) 안에 둔다: 부모 칸을 이번 그리기의 겹침으로 기록한다.
pub fn occluder(slots: &Rc<Slots>) -> impl IntoElement {
    let slots = slots.clone();
    canvas(
        |_, _, _| {},
        move |bounds, (), _, _| slots.occluders.borrow_mut().push(bounds),
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// 토스트·툴팁처럼 표면 위에 잠깐 뜨는 작은 gpui 층 안에 둔다: 부모 칸을 이번 그리기의 구멍으로 기록한다.
/// 툴팁은 창 뿌리를 칠하기 전에 자리를 잡으므로(prepaint) 여기서 기록하면 같은 그리기의 `sweep` 에 닿는다.
pub fn cutout() -> impl IntoElement {
    canvas(
        |bounds, window, _| {
            CUTOUTS.with(|map| {
                map.borrow_mut()
                    .entry(window.window_handle().window_id())
                    .or_default()
                    .push(bounds)
            })
        },
        |_, (), _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// 창 뿌리의 맨 마지막 자식으로 둔다: 이번 그리기에 자리가 없거나 gpui 층에 가린 표면을 숨긴다.
pub fn sweep(slots: &Rc<Slots>) -> impl IntoElement {
    let slots = slots.clone();
    canvas(|_, _, _| {}, move |_, (), window, _| slots.sweep(window))
        .absolute()
        .size_0()
}

/*
 * 파괴적·바깥 발송 작업 확인
 *
 * 변경 전 정책 - (없음) 내장 기능의 확인 절차가 없었다.
 * 변경 후 정책 - 내장 기능은 신뢰하되, 각 기능이 파괴적이거나 바깥으로 보내는 작업을 `Action` 으로 물으면:
 *   "항상 허용"으로 기억된 것은 묻지 않고 통과(감사에 always-allow), 아니면 창 시트로 이번만·항상·허용 안 함을
 *   묻고 답을 기억·감사에 남긴 뒤 `done(허용했나)`. 시트를 띄우지 못하면 허용하지 않는다(`done(false)`).
 * 변경 이유 - 현행 확인 UX 유지(기억하기 포함) — 외부 확장 권한 모델은 두지 않는다.
 * 영향 범위 - 확인을 요청하는 내장 작업. 기억은 ext-grants.json, 기록은 ext-audit.log(상태 폴더).
 */
pub fn confirm(window: &Window, action: Action, done: impl FnOnce(bool) + 'static) {
    let grants = Grants::load(Grants::default_path());
    if grants.remembered(&action) {
        log_decision(&action, Decision::AlwaysAllow);
        done(true);
        return;
    }
    let grants = RefCell::new(grants);
    let done = Rc::new(RefCell::new(Some(done)));
    let answered = done.clone();
    let asked = action.clone();
    let shown = crate::alerts::ext_action(&action.summary).show(window, move |index| {
        let decision = match index {
            0 => Decision::AllowOnce,
            1 => Decision::AlwaysAllow,
            _ => Decision::Deny,
        };
        let _ = grants.borrow_mut().record(&asked, decision);
        log_decision(&asked, decision);
        if let Some(done) = answered.borrow_mut().take() {
            done(decision.allows());
        }
    });
    if !shown {
        // 시트를 띄우지 못했다(창 없음) — 묻지 못한 작업은 하지 않는다.
        log_decision(&action, Decision::Deny);
        if let Some(done) = done.borrow_mut().take() {
            done(false);
        }
    }
}

fn log_decision(action: &Action, decision: Decision) {
    let Some(path) = super::audit::default_path() else {
        return;
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let _ = super::audit::append(&path, now, action, decision);
}

thread_local! {
    /// 오래 걸리는 verb(`http.fetch`)를 백그라운드에서 돌리고 메인 스레드에서 답하기 위한 gpui 핸들.
    static ASYNC_APP: RefCell<Option<gpui::AsyncApp>> = const { RefCell::new(None) };
    /// 표면 id → 그 표면이 놓인 창(확인 시트를 띄울 곳).
    static SURFACE_WINDOWS: RefCell<HashMap<u64, gpui::AnyWindowHandle>> =
        RefCell::new(HashMap::new());
    /// 표면 id → 그 표면을 가진 창의 자리 목록과 자리 이름(문맥 읽기·화면 동작 부탁).
    static SURFACE_SLOTS: RefCell<HashMap<u64, (Weak<Slots>, String)>> =
        RefCell::new(HashMap::new());
    /// 창 id → 이번 그리기에 gpui 가 표면 위에 그리는 작은 층(토스트·툴팁)의 칸. `sweep` 이 꺼내 간다.
    static CUTOUTS: RefCell<HashMap<gpui::WindowId, Vec<Bounds<Pixels>>>> =
        RefCell::new(HashMap::new());
    /// 진행 중인 바꾸는 git·포지 요청(상태바 진행 표시용).
    static RUNNING_GIT: RefCell<Vec<RunningGit>> = const { RefCell::new(Vec::new()) };
    /// 폴더별 마지막 `git.status` 답(바뀌었을 때만 창에 알린다).
    static STATUS_SEEN: RefCell<HashMap<std::path::PathBuf, String>> =
        RefCell::new(HashMap::new());
}

/// 진행 중인 바꾸는 git·포지 요청 하나(상태바 git 진행 표시).
#[derive(Debug, Clone, PartialEq)]
pub struct RunningGit {
    /// 요청한 표면 문맥의 폴더.
    pub root: std::path::PathBuf,
    pub verb: String,
    pub args: Json,
    /// (표면 id, 요청 id).
    id: (u64, u64),
}

/// 지금 진행 중인 바꾸는 git·포지 요청들(오래된 것 먼저).
pub fn running_git() -> Vec<RunningGit> {
    RUNNING_GIT.with(|running| running.borrow().clone())
}

/// 창의 상태바가 git 칩을 다시 읽게 하는 화면 동작(페이지는 이 verb 를 보낼 수 없다 — 창 쪽만 쓴다).
pub const CHIPS_STATUS: &str = "chips.status";
/// PR 에 닿는 작업이 끝났다 — 칩과 PR 을 다시 읽는다.
pub const CHIPS_REPOSITORY: &str = "chips.repository";
/// 바꾸는 작업이 시작됐다 — 진행 표시만 다시 그린다.
pub const CHIPS_PROGRESS: &str = "chips.progress";

/// 표면이 있는 모든 창에 화면 동작 `verb` 를 넣고 다시 그리게 한다.
fn notify_windows(verb: &str) {
    let all: Vec<Rc<Slots>> = SURFACE_SLOTS.with(|map| {
        let mut seen: Vec<Rc<Slots>> = Vec::new();
        for (weak, _) in map.borrow().values() {
            if let Some(slots) = weak.upgrade()
                && !seen.iter().any(|s| Rc::ptr_eq(s, &slots))
            {
                seen.push(slots);
            }
        }
        seen
    });
    for slots in all {
        let mut actions = slots.actions.borrow_mut();
        if !actions.iter().any(|a| a.verb == verb) {
            actions.push(ExtAction {
                key: String::new(),
                verb: verb.to_string(),
                args: Json::Null,
            });
        }
    }
    let Some(app) = ASYNC_APP.with(|slot| slot.borrow().clone()) else {
        return;
    };
    let mut handles: Vec<gpui::AnyWindowHandle> = Vec::new();
    SURFACE_WINDOWS.with(|windows| {
        for handle in windows.borrow().values() {
            if !handles.contains(handle) {
                handles.push(*handle);
            }
        }
    });
    app.spawn(async move |cx| {
        for handle in handles {
            let _ = cx.update_window(handle, |_, window, _| window.refresh());
        }
    })
    .detach();
}

fn slots_of(surface_id: u64) -> Option<(Rc<Slots>, String)> {
    SURFACE_SLOTS.with(|map| {
        let map = map.borrow();
        let (weak, key) = map.get(&surface_id)?;
        Some((weak.upgrade()?, key.clone()))
    })
}

/// 모든 창의 `owner` 표면에 이벤트를 보낸다(저장소가 바뀌었다 — 패널·diff 탭이 다시 읽는다).
fn broadcast(owner: &str, name: &str, payload: &Json) {
    let all: Vec<Rc<Slots>> = SURFACE_SLOTS.with(|map| {
        let mut seen: Vec<Rc<Slots>> = Vec::new();
        for (weak, _) in map.borrow().values() {
            if let Some(slots) = weak.upgrade()
                && !seen.iter().any(|s| Rc::ptr_eq(s, &slots))
            {
                seen.push(slots);
            }
        }
        seen
    });
    for slots in all {
        slots.emit_owner(owner, name, payload);
    }
}

/// 앱 쪽에서 노트 파일을 바꿨다(퀵 메모) — 열린 노트 탭이 다시 읽는다. 메인 스레드에서만.
pub fn notes_changed() {
    broadcast(super::deck_api::OWNER, "notes.changed", &Json::Null);
}

/// 페이지가 부탁한 화면 동작을 그 창 대기열에 넣고 창을 다시 그리게 한다.
fn request_view(call: &Call) -> Result<Json, BridgeError> {
    push_action(call.surface, &call.request.verb, call.request.args.clone())
}

/// 표면 `surface_id` 이름으로 화면 동작을 넣는다(라이브 캔버스는 브리지 없이 이 길로 알린다).
pub(super) fn push_action(surface_id: u64, verb: &str, args: Json) -> Result<Json, BridgeError> {
    let (slots, key) = slots_of(surface_id)
        .ok_or_else(|| BridgeError::new("gone", "surface is not in a window"))?;
    slots.actions.borrow_mut().push(ExtAction {
        key,
        verb: verb.to_string(),
        args,
    });
    let app = ASYNC_APP.with(|slot| slot.borrow().clone());
    let handle = SURFACE_WINDOWS.with(|windows| windows.borrow().get(&surface_id).copied());
    if let (Some(app), Some(handle)) = (app, handle) {
        app.spawn(async move |cx| {
            let _ = cx.update_window(handle, |_, window, _| window.refresh());
        })
        .detach();
    }
    Ok(Json::Null)
}

/// 바꾸지 않는(읽기만 하는) git 요청 — 끝나도 다른 표면에 알리지 않는다.
const GIT_READS: &[&str] = &[
    "git.status",
    "git.diff",
    "git.branches",
    "git.stash.list",
    "git.log",
    "git.commit.detail",
    "git.pr",
    "git.message",
];

/// 화면 동작 부탁(창이 처리한다).
const GIT_VIEW_ACTIONS: &[&str] = &[
    "git.openDiff",
    "git.openPanel",
    "git.setFollow",
    "git.pinTarget",
];

/// https 주소만(공백·제어 문자 없이, 2 KiB 이하). 현행 PR 줄 클릭처럼 기본 브라우저로 연다.
pub fn browsable(url: &str) -> bool {
    url.starts_with("https://")
        && url.len() > "https://".len()
        && url.len() <= 2048
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

fn open_url(args: &Json) -> Result<Json, BridgeError> {
    let url = args
        .get("url")
        .and_then(Json::as_str)
        .filter(|u| browsable(u))
        .ok_or_else(|| BridgeError::bad_args("url must be an https address"))?;
    std::process::Command::new("/usr/bin/open")
        .arg(url)
        .spawn()
        .map(|_| Json::Null)
        .map_err(|e| BridgeError::new("open-failed", e.to_string()))
}

/// 표면 문맥이 원격 범위를 가리키면 (출처, 그 출처의 범위 폴더). 문맥은 창이 범위에서 만든다(페이지가 고르지 못함).
fn remote_of(context: &Json) -> Option<(crate::remote::fs::RemoteSource, String)> {
    let source = context
        .get("remote")
        .and_then(Json::as_str)
        .and_then(crate::remote::fs::RemoteSource::from_tag)?;
    let root = context
        .get("remoteRoot")
        .and_then(Json::as_str)
        .filter(|r| !r.is_empty())?
        .to_string();
    Some((source, root))
}

/// 원격으로 보낼 표면 요청 하나.
struct RemoteRequest {
    surface_id: u64,
    request_id: u64,
    verb: String,
    args: Json,
}

impl RemoteRequest {
    fn of(call: &Call) -> Self {
        Self {
            surface_id: call.surface,
            request_id: call.request.id,
            verb: call.request.verb.clone(),
            args: call.request.args.clone(),
        }
    }
}

/*
 * 원격 범위 표면 요청 (원격 머신 6단계)
 *
 * 변경 전 정책 - 에디터·git 표면 요청은 늘 이 Mac 파일·git 으로 처리했다.
 * 변경 후 정책 - 문맥에 원격 출처(`remote`)가 있으면 이 Mac 파일·git 을 건드리지 않고 그 출처의 실행 수단
 *   (`Machines::backend`)으로 백그라운드에서 [`crate::remote::fs::dispatch_surface`] 를 부르고 답은 메인 스레드에서
 *   보낸다. 바꾸는 git verb 가 끝나면 로컬과 같이 git 표면들에 `git.changed` 를 보낸다.
 * 변경 이유 - 원격 범위에서도 에디터·git 패널이 로컬과 같게(사용자 확정), 원격 호출은 UI 스레드 밖.
 * 영향 범위 - `remote` 문맥을 가진 표면(원격 범위 탭의 에디터·diff 와 그 범위의 git 패널).
 *
 * 확인 필요 git verb (사용자 승인 B1)
 * 변경 전 정책 - 원격 git 요청은 확인 시트를 띄우지 않았다(그 Mac 이 `CONFIRM_REQUIRED` 로 막았다).
 * 변경 후 정책 - `git_api::confirmation` 이 확인을 요구하는 verb(변경 버리기·브랜치 삭제·강제 push·stash 버리기)는
 *   로컬과 같은 확인 시트([`confirm_for_surface`])를 이 Mac 에 띄우고, 허용하면 `confirmed: true` 를 실어 보낸다.
 *   거절하면 로컬과 같은 `denied`.
 * 변경 이유 - 원격 머신에서도 되돌리기 어려운 git 작업을 하되, 확인은 작업하는 사람 앞에서.
 * 영향 범위 - 원격 범위 git 패널의 확인 verb 만.
 */
fn remote_call(
    request: RemoteRequest,
    extension: &'static str,
    source: crate::remote::fs::RemoteSource,
    root: String,
    path: Option<String>,
    confirmed: bool,
) {
    let (surface_id, request_id) = (request.surface_id, request.request_id);
    let Some(app) = ASYNC_APP.with(|slot| slot.borrow().clone()) else {
        return surface::respond(
            surface_id,
            request_id,
            Err(BridgeError::new("unavailable", "app is not ready")),
        );
    };
    let backend =
        crate::workspace::hub::Hub::global().and_then(|hub| hub.machines().backend(&source, &root));
    let Some(backend) = backend else {
        return surface::respond(
            surface_id,
            request_id,
            Err(BridgeError::new(
                "disconnected",
                crate::l10n::tr("That Mac is not connected."),
            )),
        );
    };
    let (verb, args) = (request.verb, request.args);
    let changes = extension == "git" && !GIT_READS.contains(&verb.as_str());
    let work = app.background_executor().spawn(async move {
        crate::remote::fs::dispatch_surface(
            &backend,
            &root,
            extension,
            &verb,
            &args,
            path.as_deref(),
            confirmed,
        )
    });
    app.spawn(async move |_| {
        let result = work.await;
        let ok = result.is_ok();
        surface::respond(surface_id, request_id, result);
        if changes && ok {
            broadcast(super::git_api::OWNER, "git.changed", &Json::Null);
            notify_windows(CHIPS_STATUS);
        }
    })
    .detach();
}

/*
 * 내장 git 요청 처리
 *
 * 변경 전 정책 - (없음) git 페이지 요청이 없었다.
 * 변경 후 정책 - 저장소 폴더는 그 표면의 문맥(`root`)에서만 읽는다(페이지 인자 무시). 화면 동작은 창 대기열로.
 *   되돌리기 어려운 작업(변경 버리기·브랜치 삭제·강제 push·stash 버리기)은 확인 시트(항상 허용 기억)를 거친다.
 *   git 실행은 백그라운드, 답은 메인 스레드. 바꾸는 작업이 끝나면 모든 git 표면에 `git.changed` 를 보낸다.
 * 변경 이유 - 현행 Swift GitPanel·DiffPane 기능을 웹 표면으로 옮긴다(페이지는 새로 작성).
 * 영향 범위 - git 패널·diff 탭 페이지.
 *
 * 상태바 git 칩 연동
 * 변경 전 정책 - 요청 결과는 그 페이지와 git 표면들(`git.changed`)만 알았다.
 * 변경 후 정책 - 바꾸는 요청은 도는 동안 진행 목록([`running_git`])에 두고(시작 때 창을 다시 그린다), 끝나면 빼고
 *   창들에 알린다 — 포지 작업·push·PR 만들기는 칩과 PR 을, 나머지는 칩만 다시 읽게. `git.status` 답은 폴더별로 지난번과 다를 때만 창들에
 *   상태가 바뀌었다고 알린다(칩만 다시 읽기 — 패널의 2초 읽기가 그대로 칩 git 실행으로 번지지 않게).
 * 변경 이유 - 상태바 브랜치·변경 수·진행·PR 칩이 패널이 본 변화와 진행 중 작업을 따라가야 한다.
 * 영향 범위 - 표면이 있는 창의 상태바 git 칩. 페이지 쪽 답·이벤트는 그대로.
 */
fn git(call: Call) {
    let (surface_id, request_id) = (call.surface, call.request.id);
    if call.request.verb == "git.openUrl" {
        return surface::respond(surface_id, request_id, open_url(&call.request.args));
    }
    if GIT_VIEW_ACTIONS.contains(&call.request.verb.as_str()) {
        return surface::respond(surface_id, request_id, request_view(&call));
    }
    let context = slots_of(surface_id).and_then(|(slots, key)| slots.context(&key));
    if let Some((source, root)) = context.as_ref().and_then(remote_of) {
        // 포지(PR·이슈)는 이 Mac 의 gh 가 필요하다 — 원격 범위에서는 git verb 만.
        if super::forge_api::handles(&call.request.verb) {
            return surface::respond(
                surface_id,
                request_id,
                Err(BridgeError::new(
                    "unsupported",
                    "not available for remote folders",
                )),
            );
        }
        // diff 탭은 자기 저장소 꼭대기(root)를, 패널은 범위 폴더를 쓴다 — 둘 다 그 출처 안.
        let target = context
            .as_ref()
            .and_then(|c| c.get("root").and_then(Json::as_str))
            .map(str::to_string)
            .unwrap_or(root);
        let request = RemoteRequest::of(&call);
        let confirmation = super::git_api::confirmation(
            std::path::Path::new(&target),
            &request.verb,
            &request.args,
        );
        return match confirmation {
            Some(action) => confirm_for_surface(surface_id, action, move |allowed| {
                if allowed {
                    remote_call(request, "git", source, target, None, true);
                } else {
                    surface::respond(
                        surface_id,
                        request_id,
                        Err(BridgeError::new("denied", "not allowed")),
                    );
                }
            }),
            None => remote_call(request, "git", source, target, None, false),
        };
    }
    let root = slots_of(surface_id)
        .and_then(|(slots, key)| slots.context(&key))
        .and_then(|context| {
            context
                .get("root")
                .and_then(Json::as_str)
                .map(str::to_string)
        });
    let Some(root) = root.map(std::path::PathBuf::from) else {
        return surface::respond(
            surface_id,
            request_id,
            Err(BridgeError::new("no-folder", "no folder is shown")),
        );
    };
    let verb = call.request.verb;
    let args = call.request.args;
    let forge = super::forge_api::handles(&verb);
    let confirmation = if forge {
        super::forge_api::confirmation(&root, &verb, &args)
    } else {
        super::git_api::confirmation(&root, &verb, &args)
    };
    let run = move |allowed: bool| {
        if !allowed {
            return surface::respond(
                surface_id,
                request_id,
                Err(BridgeError::new("denied", "not allowed")),
            );
        }
        let Some(app) = ASYNC_APP.with(|slot| slot.borrow().clone()) else {
            return surface::respond(
                surface_id,
                request_id,
                Err(BridgeError::new("unavailable", "app is not ready")),
            );
        };
        let changes = if forge {
            !super::forge_api::is_read(&verb)
        } else {
            !GIT_READS.contains(&verb.as_str())
        };
        let id = (surface_id, request_id);
        // PR 칩까지 다시 읽을 작업(브랜치가 바뀐 것은 칩 쪽이 알아서 PR 을 읽는다).
        let touches_pull = forge || matches!(verb.as_str(), "git.push" | "git.pr.create");
        let status_root = (verb == "git.status").then(|| root.clone());
        if changes {
            RUNNING_GIT.with(|running| {
                running.borrow_mut().push(RunningGit {
                    root: root.clone(),
                    verb: verb.clone(),
                    args: args.clone(),
                    id,
                })
            });
            notify_windows(CHIPS_PROGRESS);
        }
        let work = app.background_executor().spawn(async move {
            if forge {
                return super::forge_api::dispatch(&root, &verb, &args);
            }
            let trash = |path: &std::path::Path| {
                beamlink_host::macos::trash_item(&path.display().to_string())
            };
            super::git_api::dispatch(&root, &verb, &args, &trash)
        });
        app.spawn(async move |_| {
            let result = work.await;
            // 패널이 읽은 상태가 지난번과 다르면 상태바 칩도 다시 읽는다(PR 은 그대로).
            let status_changed = match (&status_root, &result) {
                (Some(root), Ok(value)) => {
                    let text = value.to_compact_string();
                    STATUS_SEEN.with(|seen| {
                        seen.borrow_mut().insert(root.clone(), text.clone()) != Some(text)
                    })
                }
                _ => false,
            };
            surface::respond(surface_id, request_id, result);
            if changes {
                RUNNING_GIT.with(|running| running.borrow_mut().retain(|r| r.id != id));
                broadcast(super::git_api::OWNER, "git.changed", &Json::Null);
                notify_windows(if touches_pull {
                    CHIPS_REPOSITORY
                } else {
                    CHIPS_STATUS
                });
            } else if status_changed {
                notify_windows(CHIPS_STATUS);
            }
        })
        .detach();
    };
    match confirmation {
        Some(action) => confirm_for_surface(surface_id, action, run),
        None => run(true),
    }
}

/// 페이지 요청이 확인을 구하는 작업을 그 표면의 창에서 묻고 `done(허용했나)` — 창이 없거나 닫혔으면 `done(false)`.
pub fn confirm_for_surface(surface_id: u64, action: Action, done: impl FnOnce(bool) + 'static) {
    let app = ASYNC_APP.with(|slot| slot.borrow().clone());
    let handle = SURFACE_WINDOWS.with(|windows| windows.borrow().get(&surface_id).copied());
    let (Some(app), Some(handle)) = (app, handle) else {
        return done(false);
    };
    let done = Rc::new(RefCell::new(Some(done)));
    app.spawn(async move |cx| {
        let asked = done.clone();
        let opened = cx.update_window(handle, move |_, window, _| {
            confirm(window, action, move |allowed| {
                if let Some(done) = asked.borrow_mut().take() {
                    done(allowed);
                }
            });
        });
        if opened.is_err()
            && let Some(done) = done.borrow_mut().take()
        {
            done(false);
        }
    })
    .detach();
}

/// 진단 전용 `diag.confirm`: 확인 시트를 띄워 고른 답을 `{allowed}` 로 돌려준다.
fn diag_confirm(call: Call) {
    let (surface_id, request_id) = (call.surface, call.request.id);
    let action = Action {
        owner: call.owner,
        kind: "diag.test".into(),
        target: String::new(),
        summary: "내장 표면 진단: 확인 창 시험".into(),
    };
    confirm_for_surface(surface_id, action, move |allowed| {
        surface::respond(
            surface_id,
            request_id,
            Ok(Json::Object(vec![("allowed".into(), Json::Bool(allowed))])),
        );
    });
}

/*
 * 앱 시작 때 한 번(메인 스레드): 표면 요청을 라우터로.
 *
 * outbox 중계 재시작 (`issueOutbox`, 이월 항목)
 * 변경 전 정책 - 중계 스레드는 이슈 실행 등록·Linear 요청 때만 떴다. 앱을 다시 켜면 남은 등록(7일)이 있어도 다음
 *   Linear 사용 전까지 에이전트가 쓴 댓글·상태 줄이 올라가지 않았다.
 * 변경 후 정책 - 시작 때도 중계를 띄운다. 등록이 없으면 스레드는 첫 회차(5초)에 스스로 끝난다.
 * 변경 이유 - 실행 중 앱을 재시작(업데이트·로그인)해도 중계가 끊기지 않게.
 * 영향 범위 - outbox 등록이 남은 경우의 Linear 댓글·상태 옮기기. 키가 없으면 그 회차는 쉰다(기존 규칙).
 */
pub fn install(cx: &mut gpui::App) {
    let app = cx.to_async();
    ASYNC_APP.with(|slot| *slot.borrow_mut() = Some(app));
    surface::set_router(route);
    super::outbox::ensure_relay();
}

/*
 * 바깥 요청 대행 `http.fetch`
 *
 * 변경 전 정책 - (없음)
 * 변경 후 정책 - 인자 검사(`http::parse_fetch`) 실패는 바로 답한다. 통과하면 백그라운드에서 이름 풀이 → 결과가
 *   모두 공인 주소인지 검사 → 요청(리디렉션 안 따라감, 응답 4 MiB·30초 상한) → 메인 스레드에서 답한다.
 * 변경 이유 - 내장 페이지는 CSP 로 바깥에 직접 못 나간다. 앱이 검사하고 대신 보낸다(메인 스레드를 막지 않게).
 * 영향 범위 - 내장 페이지의 http.fetch(deck 의 Linear 등).
 */
fn fetch(call: Call) {
    let request = match super::http::parse_fetch(&call.request.args) {
        Ok(request) => request,
        Err(error) => return surface::respond(call.surface, call.request.id, Err(error)),
    };
    let Some(app) = ASYNC_APP.with(|slot| slot.borrow().clone()) else {
        return surface::respond(
            call.surface,
            call.request.id,
            Err(BridgeError::new("unavailable", "app is not ready")),
        );
    };
    let (surface_id, request_id) = (call.surface, call.request.id);
    let work = app
        .background_executor()
        .spawn(async move { fetch_blocking(&request) });
    app.spawn(async move |_| {
        let result = work.await;
        surface::respond(surface_id, request_id, result);
    })
    .detach();
}

fn fetch_blocking(request: &super::http::FetchRequest) -> Result<Json, BridgeError> {
    use std::net::ToSocketAddrs as _;
    let target = &request.target;
    let resolved: Vec<std::net::IpAddr> = (target.host.as_str(), target.port)
        .to_socket_addrs()
        .map_err(|err| BridgeError::new("unresolved", err.to_string()))?
        .map(|address| address.ip())
        .collect();
    super::http::check_resolved(&resolved)?;
    let reply = crate::macos::http_fetch(
        &request.method,
        &request.url,
        &request.headers,
        request.body.as_deref(),
        super::http::TIMEOUT,
        super::http::MAX_RESPONSE_BYTES,
    )
    .map_err(|message| BridgeError::new("fetch-failed", message))?;
    Ok(super::http::reply_json(
        reply.status,
        reply.content_type.as_deref(),
        &reply.body,
    ))
}

/*
 * 내장 files 에디터 요청 처리
 *
 * 변경 전 정책 - (없음) 에디터 페이지가 없었다.
 * 변경 후 정책 - 파일은 그 표면 문맥의 `path` 하나뿐(페이지 인자로 고르지 못함). 읽기·쓰기는 백그라운드, 답은
 *   메인 스레드. 쓰기는 디스크가 페이지가 아는 시각과 다르면 거절(덮어쓰기 방지, 페이지가 물은 뒤 force).
 * 변경 이유 - 현행 Swift CodeEditor 를 웹 표면 에디터로 옮긴다.
 * 영향 범위 - 에디터 탭 페이지(editor.html).
 */
fn files(call: Call) {
    // 첫 편집 알림: 창이 그 미리보기 탭을 고정한다 — 파일에는 손대지 않는다.
    // 에디터 설정 시트 변경: 창이 키·범위를 거른 뒤 저장하고 모든 에디터 탭 문맥을 바꾼다.
    if call.request.verb == "files.edited" || call.request.verb == "files.setConfig" {
        return surface::respond(call.surface, call.request.id, request_view(&call));
    }
    let (surface_id, request_id) = (call.surface, call.request.id);
    let context = slots_of(surface_id).and_then(|(slots, key)| slots.context(&key));
    if let Some((source, root)) = context.as_ref().and_then(remote_of) {
        let path = context
            .as_ref()
            .and_then(|c| c.get("path").and_then(Json::as_str))
            .map(str::to_string);
        return remote_call(RemoteRequest::of(&call), "files", source, root, path, false);
    }
    let path = context.and_then(|context| super::files_api::context_path(&context));
    let Some(path) = path else {
        return surface::respond(
            surface_id,
            request_id,
            Err(BridgeError::new("no-file", "no file is shown")),
        );
    };
    let Some(app) = ASYNC_APP.with(|slot| slot.borrow().clone()) else {
        return surface::respond(
            surface_id,
            request_id,
            Err(BridgeError::new("unavailable", "app is not ready")),
        );
    };
    let (verb, args) = (call.request.verb, call.request.args);
    let work = app
        .background_executor()
        .spawn(async move { super::files_api::dispatch(&path, &verb, &args) });
    app.spawn(async move |_| {
        let result = work.await;
        surface::respond(surface_id, request_id, result);
    })
    .detach();
}

/*
 * 내장 deck 요청 처리
 *
 * 변경 전 정책 - (없음) deck 탭이 없었다.
 * 변경 후 정책 - 저장소 폴더는 그 표면 문맥(`root`)에서만. 되돌리기 어려운 작업(브랜치 지우기)은 확인 시트를 거친다.
 *   실행은 백그라운드, 답은 메인 스레드. 바꾸는 작업이 끝나면 git 표면들에 `git.changed` 를 보낸다(브랜치 목록 갱신).
 * 변경 이유 - deck 탭을 내장 웹 표면으로 옮긴다(페이지는 새로 작성).
 * 영향 범위 - deck 탭 페이지.
 */
fn deck(call: Call) {
    let (surface_id, request_id) = (call.surface, call.request.id);
    if call.request.verb == "deck.openUrl" {
        return surface::respond(surface_id, request_id, open_url(&call.request.args));
    }
    // 에이전트 세션 열기·그 세션으로 가기는 창이 처리한다(명령은 토큰으로만, 앱 안에 있다).
    if matches!(
        call.request.verb.as_str(),
        "deck.startAgent"
            | "deck.focusAgent"
            // 노트 메모 → 이 프로젝트의 새 이슈 폼.
            | "deck.newIssue"
            // 컨트롤룸·작성 도우미의 세션 입력(대상·키는 창이 거른다).
            | "deck.agentSend"
            | "deck.agentKey"
            | "deck.agentRefresh"
            | "deck.agentOpen"
            | "deck.agentEnd"
            // 노트 실시간 전사(마이크·시스템 소리를 창이 쥔다).
            | "deck.voiceLive"
    ) {
        return surface::respond(surface_id, request_id, request_view(&call));
    }
    let root = slots_of(surface_id)
        .and_then(|(slots, key)| slots.context(&key))
        .and_then(|context| {
            context
                .get("root")
                .and_then(Json::as_str)
                .map(str::to_string)
        });
    let Some(root) = root.map(std::path::PathBuf::from) else {
        return surface::respond(
            surface_id,
            request_id,
            Err(BridgeError::new("no-folder", "no folder is shown")),
        );
    };
    let (verb, args) = (call.request.verb, call.request.args);
    let confirmation = super::deck_api::confirmation(&root, &verb, &args);
    let run = move |allowed: bool| {
        if !allowed {
            return surface::respond(
                surface_id,
                request_id,
                Err(BridgeError::new("denied", "not allowed")),
            );
        }
        let Some(app) = ASYNC_APP.with(|slot| slot.borrow().clone()) else {
            return surface::respond(
                surface_id,
                request_id,
                Err(BridgeError::new("unavailable", "app is not ready")),
            );
        };
        let event = super::deck_api::event_after(&verb);
        let work = app
            .background_executor()
            .spawn(async move { super::deck_api::dispatch(&root, &verb, &args) });
        app.spawn(async move |_| {
            let result = work.await;
            let ok = result.is_ok();
            surface::respond(surface_id, request_id, result);
            if let (true, Some((owner, name))) = (ok, event) {
                broadcast(owner, name, &Json::Null);
            }
        })
        .detach();
    };
    match confirmation {
        Some(action) => confirm_for_surface(surface_id, action, run),
        None => run(true),
    }
}

fn route(call: Call) {
    if call.request.verb == "http.fetch" {
        return fetch(call);
    }
    if call.request.verb == "diag.confirm" && call.owner == super::builtin::DIAG {
        return diag_confirm(call);
    }
    if call.request.verb == "host.context" {
        let context = slots_of(call.surface)
            .and_then(|(slots, key)| slots.context(&key))
            .unwrap_or(Json::Null);
        return surface::respond(call.surface, call.request.id, Ok(context));
    }
    if call.owner == super::git_api::OWNER
        && (call.request.verb.starts_with("git.") || super::forge_api::handles(&call.request.verb))
    {
        return git(call);
    }
    if call.owner == super::files_api::OWNER && call.request.verb.starts_with("files.") {
        return files(call);
    }
    if call.owner == super::deck_api::OWNER && super::deck_api::handles(&call.request.verb) {
        return deck(call);
    }
    let storage = Storage::default_location();
    let result = dispatch(
        storage.as_ref(),
        &call.owner,
        &call.request.verb,
        &call.request.args,
    );
    surface::respond(call.surface, call.request.id, result);
}

/// verb 하나를 처리한다.
pub fn dispatch(
    storage: Option<&Storage>,
    owner: &str,
    verb: &str,
    args: &Json,
) -> Result<Json, BridgeError> {
    match verb {
        "host.info" => Ok(Json::Object(vec![
            ("owner".into(), Json::String(owner.into())),
            (
                "version".into(),
                Json::String(crate::macos::bundle_version()),
            ),
        ])),
        "storage.get" | "storage.set" | "storage.delete" | "storage.keys" => {
            let storage = storage.ok_or_else(|| {
                BridgeError::new("storage-unavailable", "no state folder for storage")
            })?;
            let key = || {
                args.get("key")
                    .and_then(Json::as_str)
                    .ok_or_else(|| BridgeError::bad_args("key is required"))
            };
            match verb {
                "storage.get" => storage.get(owner, key()?),
                "storage.set" => {
                    let value = args.get("value").cloned().unwrap_or(Json::Null);
                    storage.set(owner, key()?, value).map(|()| Json::Null)
                }
                "storage.delete" => storage.delete(owner, key()?).map(Json::Bool),
                _ => storage
                    .keys(owner)
                    .map(|keys| Json::Array(keys.into_iter().map(Json::String).collect())),
            }
        }
        other => Err(BridgeError::unknown_verb(other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(text: &str) -> Json {
        beamlink_protocol::parse_json(text.as_bytes()).unwrap()
    }

    #[test]
    fn only_plain_https_addresses_open() {
        assert!(browsable("https://github.com/o/r/pull/7"));
        for bad in [
            "http://x",
            "https://",
            "file:///etc/passwd",
            "https://a b",
            "https://a\nb",
            "-a https://x",
        ] {
            assert!(!browsable(bad), "{bad}");
        }
        assert!(!browsable(&format!("https://{}", "a".repeat(3000))));
    }

    #[test]
    fn verbs_route_to_info_and_owner_scoped_storage() {
        let dir = std::env::temp_dir().join(format!("bl-ext-host-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let storage = Storage::new(dir.clone());
        let info = dispatch(Some(&storage), "diag", "host.info", &Json::Null).unwrap();
        assert_eq!(info.get("owner").and_then(Json::as_str), Some("diag"));
        assert!(info.get("version").and_then(Json::as_str).is_some());

        let set = args(r#"{"key":"draft","value":{"n":1}}"#);
        assert_eq!(
            dispatch(Some(&storage), "git", "storage.set", &set).unwrap(),
            Json::Null
        );
        let get = args(r#"{"key":"draft"}"#);
        assert_eq!(
            dispatch(Some(&storage), "git", "storage.get", &get).unwrap(),
            args(r#"{"n":1}"#)
        );
        // 다른 주인은 따로.
        assert_eq!(
            dispatch(Some(&storage), "deck", "storage.get", &get).unwrap(),
            Json::Null
        );
        assert_eq!(
            dispatch(Some(&storage), "git", "storage.keys", &Json::Null).unwrap(),
            args(r#"["draft"]"#)
        );
        assert_eq!(
            dispatch(Some(&storage), "git", "storage.delete", &get).unwrap(),
            Json::Bool(true)
        );
        assert_eq!(
            dispatch(Some(&storage), "git", "storage.get", &Json::Null)
                .unwrap_err()
                .code,
            "bad-args"
        );
        assert_eq!(
            dispatch(None, "git", "storage.get", &get).unwrap_err().code,
            "storage-unavailable"
        );
        assert_eq!(
            dispatch(Some(&storage), "git", "panes.send", &Json::Null)
                .unwrap_err()
                .code,
            "unknown-verb"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
