//! 다른 Mac 이 이 Mac 의 앱 소유 기능을 부르는 요청(`app.call`, 원격 머신 3단계 C)을 처리한다.
//!
//! Host CLI 가 stdout 줄 `beamlink_app_call {callId, deviceId, method, params}` 로 넘기면 여기서 처리하고
//! `appCallReply` stdin 줄로 답한다([`crate::host_controller`]).
//!
//! - `sidebar.get` → `{"projects": <workspace-projects.json>, "sidebar": <workspace-sidebar.json>, "home", "folders"}`
//!   (`folders` = 폰 메타의 프로젝트 줄 — 워크트리 포함). 정본은 이 Mac:
//!   창이 열려 있으면 창의 상태, 닫혀 있으면 상태 파일.
//! - `sidebar.update {"sidebar": …}` → 같은 소유자(창 또는 파일)에 반영·저장(그룹은 각 머신에 귀속 — 사용자 결정).
//! - `ext.dispatch {extension, root, verb, args}` → files·git 확장 verb 를 백그라운드에서. root 는 이 Mac 에 등록된
//!   프로젝트·워크트리·서브모듈 폴더 중 하나와 정규화 뒤 같아야 한다(아니면 `FORBIDDEN`). 로컬에서 확인 시트를
//!   거치는 git verb 는 요청한 Mac 이 확인하고 `confirmed: true` 를 실었을 때만 실행한다(없으면 `CONFIRM_REQUIRED`).
//!   이 Mac 화면에 무언가 띄우는 files verb(외부 앱 열기·Finder·클립보드)는 `LOCAL_ONLY`. 큰 저장은
//!   `files.uploadBegin`·`files.uploadCommit`(바이트는 Host 의 파일 스트림 업로드로).
//! - `search.files {root, cursor?}`·`search.text {root, query, options, cursor?}` → ⌘P 목록·전체 검색 결과를 쪽으로
//!   (root 는 위와 같은 등록 폴더 검사).
//! - 결과는 `{"result": <verb 결과>}` 로 싸서 보낸다(배열·null 결과도 그대로 남게).
//! - `machines.offer {machines:[{name,host,port,fingerprint,tailscaleHost?}]}`(폰 → 이 Mac, 원격 머신 5단계) → 검사를
//!   통과한 항목이 있으면 가져오기 확인창을 띄우고 곧바로 `{"offered": 띄운 개수}`. 확인하면 머신 목록에 더한다.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use beamlink_protocol::{Json, parse_json};
use gpui::{App, AsyncApp};

use super::model::projects::ProjectList;
use super::model::sidebar::{FILE_NAME as SIDEBAR_FILE, SidebarState};
use super::model::worktrees::{Folder, scan_folders};

/// 원격에서 부를 수 없는 files verb — 이 Mac 의 화면·클립보드에 작용한다.
pub const LOCAL_ONLY_FILE_VERBS: [&str; 4] = [
    "files.openExternal",
    "files.reveal",
    "files.copyPath",
    "files.openWith",
];

/// Host 가 넘긴 호출 하나.
#[derive(Debug, Clone, PartialEq)]
pub struct AppCall {
    pub call_id: String,
    pub method: String,
    pub params: Json,
}

/// 호출 실패(코드·문구).
pub type CallError = (String, String);

fn error(code: &str, message: impl Into<String>) -> CallError {
    (code.to_string(), message.into())
}

/// `beamlink_app_call` 줄 → 호출. callId·method 가 없으면 `None`.
pub fn parse_call(event: &Json) -> Option<AppCall> {
    let text = |key: &str| {
        event
            .get(key)
            .and_then(Json::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    Some(AppCall {
        call_id: text("callId")?,
        method: text("method")?,
        params: match event.get("params") {
            Some(params @ Json::Object(_)) => params.clone(),
            _ => Json::Object(Vec::new()),
        },
    })
}

/// `appCallReply` stdin 줄(끝 LF 포함).
pub fn reply_line(call_id: &str, result: Result<Json, CallError>) -> String {
    let mut fields = vec![
        ("command".to_string(), Json::String("appCallReply".into())),
        ("callId".to_string(), Json::String(call_id.to_string())),
    ];
    match result {
        Ok(data) => {
            fields.push(("ok".into(), Json::Bool(true)));
            fields.push(("data".into(), data));
        }
        Err((code, message)) => {
            fields.push(("ok".into(), Json::Bool(false)));
            fields.push(("code".into(), Json::String(code)));
            fields.push(("message".into(), Json::String(message)));
        }
    }
    format!("{}\n", Json::Object(fields).to_compact_string())
}

/*
 * 원격 앱 호출 처리 (원격 머신 3단계 C)
 *
 * 변경 전 정책 - (새 기능) 다른 Mac 은 이 Mac 의 사이드바 상태·files/git 확장을 쓸 수 없었다.
 * 변경 후 정책 - `sidebar.get`·`sidebar.update`·`ext.dispatch` 를 처리해 답한다. 모르는 method 는 `UNKNOWN_METHOD`.
 *   files·git 작업은 백그라운드에서 돌리고 UI 스레드에서는 답만 쓴다.
 * 변경 이유 - 원격 머신의 그룹·정렬·파일·git 정본은 그 Mac 이다(사용자 결정 2026-12-11·12).
 * 영향 범위 - 페어링된 원격 Mac 이 `app.call` 을 보낼 때만. 로컬 창·확장 동작은 그대로.
 */
pub fn handle(cx: &mut App, call: AppCall) {
    match call.method.as_str() {
        "sidebar.get" => {
            let result = sidebar_get(cx);
            reply(cx, &call.call_id, result);
        }
        "sidebar.update" => {
            let result = sidebar_update(cx, &call.params);
            reply(cx, &call.call_id, result);
        }
        "ext.dispatch" | "search.files" | "search.text" => folder_call(cx, call),
        "project.rename" => {
            let result = project_rename(cx, &call.params);
            reply(cx, &call.call_id, result);
        }
        "machines.offer" => {
            let result = machines_offer(cx, &call.params);
            reply(cx, &call.call_id, result);
        }
        // 폰이나 다른 Mac 에서 이 Mac 의 세션을 봤다: 폰들에 온 그 세션의 알림을 지운다.
        "agent.seen" => {
            let result = seen_terminal(&call.params).map(|id| {
                crate::push_alerts::seen(cx, id);
                Json::Object(Vec::new())
            });
            reply(cx, &call.call_id, result);
        }
        "agent.subagents" => subagents_call(cx, call.call_id),
        other => reply(
            cx,
            &call.call_id,
            Err(error(
                "UNKNOWN_METHOD",
                format!("unknown app method '{other}'"),
            )),
        ),
    }
}

/// 폰이 묻는 하위 작업 목록(subagents::answer_phone). 기록과 화면 글자는 백그라운드에서 읽는다.
fn subagents_call(cx: &mut App, call_id: String) {
    let Some(hub) = super::hub::Hub::global() else {
        let result = Err(error("UNAVAILABLE", "the workspace is not running"));
        return reply(cx, &call_id, result);
    };
    let hidden = match view() {
        Some(view) => view.read(cx).sidebar.sub_hidden.clone(),
        None => super::state_directory()
            .and_then(|dir| std::fs::read(dir.join(SIDEBAR_FILE)).ok())
            .map(|bytes| SidebarState::from_json(&bytes).sub_hidden)
            .unwrap_or_default(),
    };
    let (agents, feed) = (hub.agent_terminals(), hub.feed().clone());
    let home = hub.home().to_string();
    let work = cx.background_executor().spawn(async move {
        super::subagents::answer_phone(&home, &agents, &hidden, &|ids| {
            super::subagents::read_screens(&feed, ids)
        })
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let answer = work.await;
        let _ = cx.update(|cx| reply(cx, &call_id, Ok(answer)));
    })
    .detach();
}

/// `agent.seen` 의 터미널 id.
fn seen_terminal(params: &Json) -> Result<&str, CallError> {
    params
        .get("terminalId")
        .and_then(Json::as_str)
        .filter(|id| !id.is_empty() && id.len() <= 128)
        .ok_or_else(|| error("BAD_ARGS", "terminalId is required"))
}

fn reply(cx: &mut App, call_id: &str, result: Result<Json, CallError>) {
    crate::host_controller::send_raw_line(cx, &reply_line(call_id, result));
}

fn parsed(text: &str) -> Json {
    parse_json(text.as_bytes()).unwrap_or(Json::Null)
}

/// 열려 있는 워크스페이스 창(사이드바 상태의 소유자). 없으면 상태 파일이 소유자다.
fn view() -> Option<gpui::Entity<super::view::WorkspaceView>> {
    super::hub::Hub::global()
        .and_then(|hub| hub.view())
        .and_then(|weak| weak.upgrade())
}

/*
 * 원격 사이드바 읽기 응답 (원격 머신 5단계)
 *
 * 변경 전 정책 - `{projects, sidebar}` 만 답했다.
 * 변경 후 정책 - 이 Mac 의 홈 폴더(`home` — Home 프로젝트 판정)와 프로젝트별 폴더 줄(`folders` — 폰 메타와 같은
 *   `{name, path, worktrees:[{path,name,branch,isMain,kind}]}` 배열)을 함께 싣는다. 부르는 Mac 은 이것으로 이 Mac 의
 *   워크트리·세션 소속을 그린다. 키를 더하기만 해서 옛 판이 받아도 무시한다.
 * 변경 이유 - 원격 사이드바 계층(머신 > 그룹 > 프로젝트 > 워크트리 > 세션)을 그리려면 워크트리가 필요하다.
 * 영향 범위 - `sidebar.get` 응답 크기만(프로젝트 수만큼). 폴더 구성은 이미 읽어 둔 것을 쓴다(git 을 새로 돌리지 않는다).
 */
/// 사이드바 정본: 창이 열려 있으면 창, 아니면 상태 파일.
fn sidebar_get(cx: &mut App) -> Result<Json, CallError> {
    let (known, worktrees) = known_folders(cx);
    let mut answer = sidebar_files(cx)?;
    let folders = super::meta::build(
        &known,
        &worktrees,
        &super::model::sessions::SessionTable::default(),
        None,
    )
    .get("projects")
    .cloned()
    .unwrap_or(Json::Array(Vec::new()));
    let home = std::env::home_dir()
        .map(|home| home.display().to_string())
        .unwrap_or_else(|| "/".into());
    if let Json::Object(fields) = &mut answer {
        fields.push(("home".into(), Json::String(home)));
        fields.push(("folders".into(), folders));
    }
    Ok(answer)
}

fn sidebar_files(cx: &mut App) -> Result<Json, CallError> {
    let (projects, sidebar) = match view() {
        Some(view) => {
            let view = view.read(cx);
            (view.projects.to_json(), view.sidebar.to_json())
        }
        None => {
            let dir = super::state_directory();
            let read = |name: &str| {
                dir.as_ref()
                    .and_then(|dir| std::fs::read(dir.join(name)).ok())
            };
            let projects = read(super::model::projects::FILE_NAME)
                .and_then(|bytes| ProjectList::from_json(&bytes))
                .unwrap_or_default();
            let sidebar = read(SIDEBAR_FILE)
                .map(|bytes| SidebarState::from_json(&bytes))
                .unwrap_or_default();
            (projects.to_json(), sidebar.to_json())
        }
    };
    Ok(Json::Object(vec![
        ("projects".into(), parsed(&projects)),
        ("sidebar".into(), parsed(&sidebar)),
    ]))
}

/// 사이드바 상태를 바꾼다(같은 소유자에 — 창이 열려 있으면 창이 저장, 아니면 파일).
fn sidebar_update(cx: &mut App, params: &Json) -> Result<Json, CallError> {
    let Some(sidebar @ Json::Object(_)) = params.get("sidebar") else {
        return Err(error("BAD_ARGS", "sidebar must be an object"));
    };
    let state = SidebarState::from_json(sidebar.to_compact_string().as_bytes());
    match view() {
        Some(view) => view.update(cx, |view, cx| {
            view.sidebar = state;
            view.save_sidebar();
            cx.notify();
        }),
        None => {
            let Some(dir) = super::state_directory() else {
                return Err(error("UNAVAILABLE", "no workspace state folder"));
            };
            super::write_state_file(&dir, SIDEBAR_FILE, &state.to_json());
        }
    }
    Ok(Json::Object(vec![("saved".into(), Json::Bool(true))]))
}

/*
 * 원격 프로젝트 이름 바꾸기 (원격 머신 5단계 남은 위험)
 *
 * 변경 전 정책 - 다른 Mac 은 이 Mac 프로젝트의 표시 이름을 바꿀 수 없었다.
 * 변경 후 정책 - `project.rename {path, name}`: 이 Mac 에 등록된 프로젝트면 이름을 바꿔 저장한다(창이 열려 있으면 창이,
 *   아니면 프로젝트 파일). 이름이 비었거나 200자를 넘으면 `BAD_ARGS`, 모르는 프로젝트면 `NOT_FOUND`.
 * 변경 이유 - 어느 Mac 에서 보든·바꾸든 같은 프로젝트 이름(그 Mac 파일이 정본).
 * 영향 범위 - `workspace-projects.json` 의 그 프로젝트 이름만.
 */
fn project_rename(cx: &mut App, params: &Json) -> Result<Json, CallError> {
    let text = |key: &str| {
        params
            .get(key)
            .and_then(Json::as_str)
            .map(str::trim)
            .unwrap_or_default()
    };
    let (path, name) = (text("path"), text("name"));
    if path.is_empty() || name.is_empty() || name.chars().count() > 200 {
        return Err(error("BAD_ARGS", "path and name are required"));
    }
    let home = std::env::home_dir()
        .map(|home| home.display().to_string())
        .unwrap_or_else(|| "/".into());
    let saved = |projects: &mut ProjectList| {
        if projects.get(path).is_none() {
            return false;
        }
        projects.rename(path, name, &home);
        true
    };
    let found = match view() {
        Some(view) => view.update(cx, |view, cx| {
            let found = saved(&mut view.projects);
            if found {
                view.save_projects();
                cx.notify();
            }
            found
        }),
        None => {
            let Some(dir) = super::state_directory() else {
                return Err(error("UNAVAILABLE", "no workspace state folder"));
            };
            let mut projects = std::fs::read(dir.join(super::model::projects::FILE_NAME))
                .ok()
                .and_then(|bytes| ProjectList::from_json(&bytes))
                .unwrap_or_default();
            let found = saved(&mut projects);
            if found {
                super::write_state_file(
                    &dir,
                    super::model::projects::FILE_NAME,
                    &projects.to_json(),
                );
            }
            found
        }
    };
    if !found {
        return Err(error("NOT_FOUND", "unknown project"));
    }
    Ok(Json::Object(vec![("saved".into(), Json::Bool(true))]))
}

/// 이 Mac 이 아는 프로젝트와 폴더 구성(창이 열려 있으면 창, 아니면 허브).
fn known_folders(cx: &App) -> (ProjectList, HashMap<String, Vec<Folder>>) {
    if let Some(view) = view() {
        let view = view.read(cx);
        return (view.projects.clone(), view.worktrees.clone());
    }
    super::hub::Hub::global()
        .map(|hub| hub.known_folders())
        .unwrap_or_default()
}

/// 등록 폴더 검사를 거치는 호출(`ext.dispatch`·`search.*`)을 백그라운드에서 처리하고 답한다.
fn folder_call(cx: &mut App, call: AppCall) {
    let (projects, worktrees) = known_folders(cx);
    let home = std::env::home_dir()
        .map(|home| home.display().to_string())
        .unwrap_or_else(|| "/".into());
    let mut folders: Vec<String> = projects.projects.iter().map(|p| p.path.clone()).collect();
    folders.extend(
        worktrees
            .values()
            .flatten()
            .map(|folder| folder.path.clone()),
    );
    let project_paths: Vec<String> = projects.projects.iter().map(|p| p.path.clone()).collect();
    let call_id = call.call_id.clone();
    let work = cx.background_executor().spawn(async move {
        let scan = |project: &str| {
            scan_folders(project, &home)
                .into_iter()
                .map(|folder| folder.path)
                .collect::<Vec<_>>()
        };
        if call.method == "ext.dispatch" {
            run_ext(&call.params, &folders, &project_paths, &scan, &|path| {
                beamlink_host::macos::trash_item(&path.display().to_string())
            })
        } else {
            run_search(&call.method, &call.params, &folders, &project_paths, &scan)
        }
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let result = work.await;
        let _ = cx.update(|cx| reply(cx, &call_id, result));
    })
    .detach();
}

/// 폰이 보낸 머신 하나(검사를 통과한 것).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfferedMachine {
    pub name: String,
    /// 붙을 주소(`tailscaleHost` 가 있으면 그것).
    pub host: String,
    pub port: u16,
    /// 정규화한 지문(`AB:CD:…`).
    pub fingerprint: String,
}

/*
 * 폰에서 머신 가져오기 검사 (원격 머신 5단계, 결정 2)
 *
 * 변경 전 정책 - (새 기능) 폰에 등록된 Mac 을 이 Mac 의 머신으로 옮길 수 없었다.
 * 변경 후 정책 - `machines.offer {machines:[{name,host,port,fingerprint,tailscaleHost?}]}` 의 각 항목을 검사한다:
 *   지문은 32바이트 hex 여야 하고(정규화), 주소는 `tailscaleHost` 가 올바르면 그것, 아니면 `host`(둘 다 틀리면 버림),
 *   포트는 없으면 8484(0·범위 밖은 버림). 이 Mac 자신(Host 인증서 지문과 같음)·이미 등록된 지문·같은 요청 안의 중복
 *   지문은 뺀다. 토큰은 받지 않는다(항목에 있어도 읽지 않는다). `machines` 가 배열이 아니면 `BAD_ARGS`.
 * 변경 이유 - 주소·지문만 옮기고 각 Mac 이 이 Mac 을 새로 승인하게(폰 토큰 복사 금지).
 * 영향 범위 - `machines.offer` 앱 호출만.
 */
pub fn parse_offer(
    params: &Json,
    own_fingerprint: Option<&str>,
    known: &[String],
) -> Result<Vec<OfferedMachine>, CallError> {
    use crate::remote::machines::{DEFAULT_PORT, normalize_fingerprint, valid_host};
    let Some(Json::Array(items)) = params.get("machines") else {
        return Err(error("BAD_ARGS", "machines must be an array"));
    };
    let own = own_fingerprint.and_then(normalize_fingerprint);
    let known: Vec<String> = known
        .iter()
        .filter_map(|f| normalize_fingerprint(f))
        .collect();
    let text = |item: &Json, key: &str| {
        item.get(key)
            .and_then(Json::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    let mut out: Vec<OfferedMachine> = Vec::new();
    for item in items {
        let Some(fingerprint) = text(item, "fingerprint").and_then(|f| normalize_fingerprint(&f))
        else {
            continue;
        };
        if own.as_deref() == Some(fingerprint.as_str())
            || known.contains(&fingerprint)
            || out.iter().any(|m| m.fingerprint == fingerprint)
        {
            continue;
        }
        let Some(host) = text(item, "tailscaleHost")
            .filter(|h| valid_host(h))
            .or_else(|| text(item, "host").filter(|h| valid_host(h)))
        else {
            continue;
        };
        let port = match item.get("port") {
            None | Some(Json::Null) => DEFAULT_PORT,
            Some(value) => match value.integer().and_then(|p| u16::try_from(p).ok()) {
                Some(port) if port != 0 => port,
                _ => continue,
            },
        };
        let name = text(item, "name").unwrap_or_else(|| host.clone());
        out.push(OfferedMachine {
            name,
            host,
            port,
            fingerprint,
        });
    }
    Ok(out)
}

/// `machines.offer` 답(사용자 결정을 기다리지 않는다 — 앱 호출 시한 30초).
pub fn offer_reply(offered: usize) -> Json {
    Json::Object(vec![("offered".into(), Json::Number(offered.to_string()))])
}

/// 가져오기 확인을 기다리는 머신(확인창은 한 번에 하나 — 그 사이 온 요청은 여기에 더한다).
#[derive(Default)]
struct OfferState {
    pending: Option<Vec<OfferedMachine>>,
}

impl gpui::Global for OfferState {}

/// 대기 중 목록에 새 항목만 더한다. 더한 수.
fn merge_offer(pending: &mut Vec<OfferedMachine>, offered: Vec<OfferedMachine>) -> usize {
    let mut added = 0;
    for machine in offered {
        if !pending.iter().any(|m| m.fingerprint == machine.fingerprint) {
            pending.push(machine);
            added += 1;
        }
    }
    added
}

/*
 * 폰에서 머신 가져오기 확인 (원격 머신 5단계)
 *
 * 변경 전 정책 - (새 기능) 없음.
 * 변경 후 정책 - 검사를 통과한 항목이 있으면 메인 창에 확인창(가져올 이름 목록, "주소와 지문만 받았고 각 Mac 에서
 *   한 번씩 승인해야 연결")을 띄우고 곧바로 `{offered: 띄운 개수}` 로 답한다. 확인창이 떠 있는 동안 온 요청은 새
 *   항목만 그 대기 목록에 더하고(확인창은 하나), 더한 수로 답한다. 확인하면 각 항목을 머신 목록에 더한다(같은 지문은
 *   갱신). 붙지는 않는다 — 펼치거나 "연결"할 때 그 Mac 에 승인 요청이 간다.
 * 변경 이유 - 폰에 등록된 머신을 옮겨 오되, 이 Mac 사용자가 확인하고 각 Mac 이 승인하게(결정 2).
 * 영향 범위 - `workspace-machines.json`(확인할 때만). 토큰·Keychain 은 건드리지 않는다.
 */
fn machines_offer(cx: &mut App, params: &Json) -> Result<Json, CallError> {
    let Some(machines) = super::hub::Hub::global().map(|hub| hub.machines().clone()) else {
        return Err(error("UNAVAILABLE", "the workspace is not running"));
    };
    let own = cx
        .try_global::<crate::host_state::HostState>()
        .map(|state| state.fingerprint.clone())
        .filter(|f| !f.is_empty());
    let offered = parse_offer(params, own.as_deref(), &machines.known_fingerprints())?;
    if offered.is_empty() {
        return Ok(offer_reply(0));
    }
    // 확인창이 이미 떠 있다: 새 항목만 그 목록에 더한다(확인창은 하나).
    if cx
        .try_global::<OfferState>()
        .is_some_and(|state| state.pending.is_some())
    {
        let pending = cx
            .global_mut::<OfferState>()
            .pending
            .get_or_insert_with(Vec::new);
        return Ok(offer_reply(merge_offer(pending, offered)));
    }
    let count = offered.len();
    let names: Vec<String> = offered.iter().map(|m| m.name.clone()).collect();
    cx.set_global(OfferState {
        pending: Some(offered),
    });
    let alert = crate::alerts::import_machines(&names);
    let app = cx.to_async();
    let shown = std::rc::Rc::new(std::cell::Cell::new(false));
    let shown_flag = shown.clone();
    crate::shell::with_main_window(cx, move |window, _| {
        let opened = alert.show(window, move |choice| {
            let machines = machines.clone();
            let _ = app.update(|cx| {
                let pending = if cx.try_global::<OfferState>().is_some() {
                    cx.global_mut::<OfferState>()
                        .pending
                        .take()
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                if choice != 0 {
                    return;
                }
                for machine in pending {
                    if let Err(e) = machines.add_machine(
                        &machine.name,
                        &machine.host,
                        machine.port,
                        &machine.fingerprint,
                    ) {
                        eprintln!("beamlink-app: skipped an offered machine: {e}");
                    }
                }
            });
        });
        shown_flag.set(opened);
    });
    if !shown.get() {
        // 확인창을 못 띄웠다: 대기를 비워 다음 요청이 막히지 않게 하고 0 으로 답한다.
        cx.global_mut::<OfferState>().pending = None;
        return Ok(offer_reply(0));
    }
    crate::shell::show_main(cx);
    Ok(offer_reply(count))
}

/// 정규화한 경로(없으면 `None`).
fn canonical(path: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(path).ok()
}

/// `root` 가 알려진 폴더 중 하나와 정규화 뒤 같은가. 같으면 정규화한 root.
fn matching_root(root: &Path, folders: &[String]) -> Option<PathBuf> {
    let root = canonical(root)?;
    folders
        .iter()
        .filter_map(|folder| canonical(Path::new(folder)))
        .any(|folder| folder == root)
        .then_some(root)
}

/// 원격이 준 root 가 이 Mac 에 등록된 프로젝트·워크트리·서브모듈 폴더(정규화 뒤 같음)면 정규화한 root. 모르는 폴더면
/// 그 폴더를 품은 등록 프로젝트만 다시 훑어 본다. 아니면 `FORBIDDEN`(비었거나 상대 경로면 `BAD_ARGS`).
fn registered_root(
    root: &str,
    folders: &[String],
    projects: &[String],
    scan: &dyn Fn(&str) -> Vec<String>,
) -> Result<PathBuf, CallError> {
    if root.is_empty() || !Path::new(root).is_absolute() {
        return Err(error("BAD_ARGS", "root (absolute) and verb are required"));
    }
    let root_path = Path::new(root);
    matching_root(root_path, folders)
        .or_else(|| {
            // 아직 훑지 않은 워크트리·서브모듈: 그 폴더를 품은 등록 프로젝트만 다시 훑는다.
            let rescanned: Vec<String> = projects
                .iter()
                .filter(|project| {
                    root == project.as_str() || root.starts_with(&format!("{project}/"))
                })
                .flat_map(|project| scan(project))
                .collect();
            matching_root(root_path, &rescanned)
        })
        .ok_or_else(|| error("FORBIDDEN", "root is not a registered project folder"))
}

/*
 * 원격 확장 호출의 폴더 검사 (원격 머신 3단계 C)
 *
 * 변경 전 정책 - (새 기능) 확장 verb 의 폴더는 늘 이 Mac 창의 표면 문맥이 정했다.
 * 변경 후 정책 - 원격이 준 root 는 이 Mac 에 등록된 프로젝트·워크트리·서브모듈 폴더 중 하나와 정규화(심볼릭 링크
 *   풀기) 뒤 같아야 한다. 모르는 폴더면 그 폴더를 품은 등록 프로젝트만 다시 훑어 본 뒤에도 없으면 `FORBIDDEN`.
 *   files verb 의 파일 경로(`args.path`, 상대면 root 기준)는 정규화 뒤 root 안이어야 한다(밖이면 `FORBIDDEN`).
 *   로컬에서 확인 시트를 거치는 git verb 는 `CONFIRM_REQUIRED`, 이 Mac 화면에 작용하는 files verb 는 `LOCAL_ONLY`.
 * 변경 이유 - 원격 Mac 이 이 Mac 의 아무 폴더나 읽고 쓰지 못하게(안전성).
 * 영향 범위 - `ext.dispatch` 만.
 *
 * 확인 필요 git verb (사용자 승인 B1)
 * 변경 전 정책 - 로컬에서 확인 시트를 거치는 git verb(`git_api::confirmation` — 변경 버리기·브랜치 삭제·강제 push·
 *   stash 버리기)는 원격에서 늘 `CONFIRM_REQUIRED` 로 막았다.
 * 변경 후 정책 - 요청한 Mac 이 로컬과 같은 확인 시트를 띄우고, 사용자가 허용하면 params 에 `confirmed: true` 를 싣는다.
 *   있으면 실행, 없으면 지금처럼 `CONFIRM_REQUIRED`. 대상 verb 는 `git_api::confirmation` 그대로.
 * 변경 이유 - 원격 머신에서도 그 작업을 할 수 있게(확인은 작업하는 사람 앞에서).
 * 영향 범위 - 원격 `ext.dispatch` 의 git verb 중 확인이 필요한 것만. 폴더 검사·다른 verb 는 그대로.
 */
/// 확장 verb 하나(막는다 — 백그라운드에서 부른다). 결과는 `{"result": …}`.
pub fn run_ext(
    params: &Json,
    folders: &[String],
    projects: &[String],
    scan: &dyn Fn(&str) -> Vec<String>,
    trash: &dyn Fn(&Path) -> Result<(), String>,
) -> Result<Json, CallError> {
    let text = |key: &str| params.get(key).and_then(Json::as_str).unwrap_or_default();
    let (extension, root, verb) = (text("extension"), text("root"), text("verb"));
    let args = match params.get("args") {
        Some(args @ Json::Object(_)) => args.clone(),
        _ => Json::Object(Vec::new()),
    };
    if verb.is_empty() {
        return Err(error("BAD_ARGS", "root (absolute) and verb are required"));
    }
    let root_path = registered_root(root, folders, projects, scan)?;
    let wrap = |value: Json| Json::Object(vec![("result".into(), value)]);
    let bridge_error = |e: crate::ext::bridge::BridgeError| error(e.code, e.message);
    match extension {
        "git" => {
            // 확인은 요청한 Mac 이 자기 확인 시트로 받고 `confirmed: true` 를 싣는다. 없으면 막는다.
            let confirmed = matches!(params.get("confirmed"), Some(Json::Bool(true)));
            if !confirmed && crate::ext::git_api::confirmation(&root_path, verb, &args).is_some() {
                return Err(error(
                    "CONFIRM_REQUIRED",
                    format!("'{verb}' needs a confirmation"),
                ));
            }
            crate::ext::git_api::dispatch(&root_path, verb, &args, trash)
                .map(wrap)
                .map_err(bridge_error)
        }
        "files" if TREE_VERBS.contains(&verb) => {
            tree_verb(&root_path, verb, &args, trash).map(wrap)
        }
        "files" if UPLOAD_VERBS.contains(&verb) => upload_verb(&root_path, verb, &args).map(wrap),
        "files" => {
            if LOCAL_ONLY_FILE_VERBS.contains(&verb) {
                return Err(error(
                    "LOCAL_ONLY",
                    format!("'{verb}' acts on that Mac's screen"),
                ));
            }
            let raw = args.get("path").and_then(Json::as_str).unwrap_or_default();
            let path = file_inside(&root_path, raw)
                .ok_or_else(|| error("FORBIDDEN", "path is outside the root"))?;
            crate::ext::files_api::dispatch(&path, verb, &args)
                .map(wrap)
                .map_err(bridge_error)
        }
        other => Err(error(
            "UNKNOWN_EXTENSION",
            format!("unknown extension '{other}'"),
        )),
    }
}

/// 파일 트리 verb(경로는 root 기준 상대 또는 root 아래 절대 — `beamlink_git::files::Root` 가 밖·링크 탈출을 막는다).
pub const TREE_VERBS: [&str; 9] = [
    "files.list",
    "files.create",
    "files.mkdir",
    "files.rename",
    "files.duplicate",
    "files.move",
    "files.trash",
    "files.exists",
    "files.gitStatus",
];

/// `files.list` 한 번에 돌려주는 최대 항목 수.
pub const MAX_LIST_ENTRIES: usize = 2000;
/// `files.list` 답의 이름·경로 바이트 합 상한(원격 응답 256 KiB 안에 들게).
pub const MAX_LIST_BYTES: usize = 160 * 1024;

/// 트리 verb 의 경로 인자 → root 기준 상대 경로. 절대 경로는 root(주어진 값 또는 실제 경로) 아래여야 한다.
fn tree_rel(root: &Path, raw: &str) -> Option<String> {
    if raw.is_empty() {
        return Some(String::new());
    }
    if !raw.starts_with('/') {
        return Some(raw.trim_matches('/').to_string());
    }
    let raw = Path::new(raw);
    raw.strip_prefix(root)
        .ok()
        .map(|rest| rest.to_string_lossy().trim_matches('/').to_string())
}

/*
 * 원격 파일 트리 verb (원격 머신 6단계)
 *
 * 변경 전 정책 - 원격 Mac 은 파일 하나(읽기·쓰기·조각 읽기·상태)만 다룰 수 있었다 — 폴더 목록이 없어 트리를 그릴 수
 *   없었다.
 * 변경 후 정책 - root(등록 폴더, 위에서 검사) 에 묶인 `Root` 로 트리 verb 를 처리한다: `files.list {path}` 는 한 단계
 *   목록(이름·상대 경로·폴더 여부·크기·숨김·링크, `.git`·`.DS_Store` 제외, 폴더 먼저 이름순), 링크는 root 안 폴더를
 *   가리킬 때만 폴더로 보고 밖을 가리키는 링크 폴더는 펼칠 수 없다(`Escape`). [`MAX_LIST_ENTRIES`]·[`MAX_LIST_BYTES`]
 *   를 넘으면 자르고 `truncated:true`. 새 파일·폴더·이름 바꾸기·복제·옮기기·있는가·휴지통(그 Mac 의 휴지통 —
 *   되돌릴 수 있음)·트리 git 색(`files.gitStatus` → `{states:{경로:상태}}`)도 같은 root 규칙.
 * 변경 이유 - 어느 Mac 에 앉든 원격 프로젝트의 파일 트리를 로컬과 같게(사용자 확정).
 * 영향 범위 - `ext.dispatch` 의 files 트리 verb 만. root 밖·링크 탈출은 `FORBIDDEN`.
 */
fn tree_verb(
    root: &Path,
    verb: &str,
    args: &Json,
    trash: &dyn Fn(&Path) -> Result<(), String>,
) -> Result<Json, CallError> {
    use beamlink_git::files::{FileError, Root};
    let fs = Root::open(root).map_err(|e| error("NOT_FOUND", e.to_string()))?;
    let rel = |key: &str| -> Result<String, CallError> {
        let raw = args.get(key).and_then(Json::as_str).unwrap_or_default();
        tree_rel(root, raw)
            .or_else(|| tree_rel(fs.path(), raw))
            .ok_or_else(|| error("FORBIDDEN", "path is outside the root"))
    };
    let file_error = |e: FileError| match e {
        FileError::Escape(_) => error("FORBIDDEN", e.to_string()),
        FileError::NotFound(_) => error("NOT_FOUND", e.to_string()),
        FileError::Exists(_) => error("EXISTS", e.to_string()),
        _ => error("FILE_FAILED", e.to_string()),
    };
    let path_reply = |path: String| Json::Object(vec![("path".into(), Json::String(path))]);
    match verb {
        "files.list" => {
            let entries = fs.list(&rel("path")?).map_err(file_error)?;
            let mut out = Vec::new();
            let mut bytes = 0usize;
            let mut truncated = false;
            for entry in entries {
                bytes += entry.name.len() + entry.path.len() + 64;
                if out.len() >= MAX_LIST_ENTRIES || bytes > MAX_LIST_BYTES {
                    truncated = true;
                    break;
                }
                out.push(Json::Object(vec![
                    ("name".into(), Json::String(entry.name.clone())),
                    ("path".into(), Json::String(entry.path.clone())),
                    ("dir".into(), Json::Bool(entry.is_dir)),
                    ("size".into(), Json::Number(entry.size.to_string())),
                    ("hidden".into(), Json::Bool(entry.name.starts_with('.'))),
                    (
                        "link".into(),
                        Json::Bool(entry.kind == beamlink_git::files::EntryKind::Symlink),
                    ),
                ]));
            }
            Ok(Json::Object(vec![
                ("entries".into(), Json::Array(out)),
                ("truncated".into(), Json::Bool(truncated)),
            ]))
        }
        "files.create" => fs
            .create_file(&rel("path")?)
            .map(|()| Json::Null)
            .map_err(file_error),
        "files.mkdir" => fs
            .create_dir(&rel("path")?)
            .map(|()| Json::Null)
            .map_err(file_error),
        "files.rename" => fs
            .rename(&rel("path")?, &rel("to")?)
            .map(|()| Json::Null)
            .map_err(file_error),
        "files.duplicate" => fs
            .duplicate(&rel("path")?)
            .map(path_reply)
            .map_err(file_error),
        "files.move" => fs
            .move_into(&rel("path")?, &rel("folder")?)
            .map(path_reply)
            .map_err(file_error),
        "files.trash" => fs
            .trash(&rel("path")?, trash)
            .map(|()| Json::Null)
            .map_err(file_error),
        "files.exists" => Ok(Json::Bool(fs.entry_path(&rel("path")?).is_ok())),
        // 저장소가 아니면 null(트리는 색을 지운다).
        "files.gitStatus" => Ok(crate::remote::fs::local_decorations(fs.path())
            .map_or(Json::Null, |d| crate::remote::fs::decorations_json(&d))),
        other => Err(error("UNKNOWN_VERB", format!("unknown verb '{other}'"))),
    }
}

/// 검색 답 한 쪽의 이름·경로·미리보기 바이트 합 상한(원격 응답 256 KiB 안에 들게).
pub const SEARCH_PAGE_BYTES: usize = 160 * 1024;

/// 페이지 시작(`cursor`, 없으면 0).
fn cursor_of(params: &Json) -> usize {
    params
        .get("cursor")
        .and_then(Json::integer)
        .and_then(|c| usize::try_from(c).ok())
        .unwrap_or(0)
}

/// `items` 를 `cursor` 부터 바이트 상한까지 자른 한 쪽과 다음 시작(끝이면 None). 한 항목은 늘 넣는다.
fn page<T>(items: &[T], cursor: usize, size: impl Fn(&T) -> usize) -> (&[T], Option<usize>) {
    let start = cursor.min(items.len());
    let mut end = start;
    let mut bytes = 0;
    while end < items.len() {
        bytes += size(&items[end]);
        if bytes > SEARCH_PAGE_BYTES && end > start {
            break;
        }
        end += 1;
    }
    (&items[start..end], (end < items.len()).then_some(end))
}

fn next_json(next: Option<usize>) -> Json {
    next.map_or(Json::Null, |n| Json::Number(n.to_string()))
}

/*
 * 원격 범위 검색 (사용자 승인 B3)
 *
 * 변경 전 정책 - ⌘P·전체 검색은 이 Mac 폴더만 찾았다(원격 범위에서는 결과가 없었다).
 * 변경 후 정책 - `search.files {root, cursor?}` → `{files:[상대 경로], next}`(이 앱의 ⌘P 목록 규칙 `search::list_files`
 *   그대로), `search.text {root, query, options:{caseSensitive, wholeWord, regex}, cursor?}` → `{engine, matches:[{path,
 *   line, preview, ranges}], truncated, next}`(전체 검색 엔진 `search::search` 그대로, 상한 2000). 답은 [`SEARCH_PAGE_BYTES`]
 *   씩 나눠 `next` 로 이어 받는다(응답 256 KiB 안 — 쪽마다 다시 찾으므로 경로·줄 순으로 정렬해 순서를 고정한다). root 는
 *   `ext.dispatch` 와 같은 등록 폴더 검사([`registered_root`]).
 * 변경 이유 - 원격 머신 범위에서도 ⌘P·전체 검색이 로컬과 같게(그 Mac 의 파일을 그 Mac 에서 찾는다).
 * 영향 범위 - 새 app.call method 두 개만. 로컬 검색은 그대로.
 */
pub fn run_search(
    method: &str,
    params: &Json,
    folders: &[String],
    projects: &[String],
    scan: &dyn Fn(&str) -> Vec<String>,
) -> Result<Json, CallError> {
    use beamlink_git::search;
    let root_text = params
        .get("root")
        .and_then(Json::as_str)
        .unwrap_or_default();
    let root = registered_root(root_text, folders, projects, scan)?;
    let cursor = cursor_of(params);
    match method {
        "search.files" => {
            let mut files = search::list_files(&root);
            files.sort();
            let (shown, next) = page(&files, cursor, |f| {
                Json::String(f.clone()).to_compact_string().len() + 1
            });
            Ok(Json::Object(vec![
                (
                    "files".into(),
                    Json::Array(shown.iter().map(|f| Json::String(f.clone())).collect()),
                ),
                ("next".into(), next_json(next)),
            ]))
        }
        "search.text" => {
            let query = params
                .get("query")
                .and_then(Json::as_str)
                .unwrap_or_default();
            if query.is_empty() {
                return Err(error("BAD_ARGS", "query is required"));
            }
            let flag = |key: &str| {
                matches!(
                    params.get("options").and_then(|o| o.get(key)),
                    Some(Json::Bool(true))
                )
            };
            let options = search::Options {
                case_sensitive: flag("caseSensitive"),
                whole_word: flag("wholeWord"),
                regex: flag("regex"),
                ..search::Options::default()
            };
            let mut found = search::search(&root, query, &options, &search::Cancel::new())
                .map_err(|e| error("SEARCH_FAILED", e.to_string()))?;
            // 쪽마다 다시 찾으므로 순서를 고정한다(병렬 엔진은 실행마다 순서가 다를 수 있다).
            found
                .matches
                .sort_by(|a, b| a.path.cmp(&b.path).then(a.line.cmp(&b.line)));
            let encoded = |text: &str| Json::String(text.to_string()).to_compact_string().len();
            let (shown, next) = page(&found.matches, cursor, |m| {
                encoded(&m.path) + encoded(&m.preview) + 32 * (m.ranges.len() + 2)
            });
            let number = |n: usize| Json::Number(n.to_string());
            let matches = shown
                .iter()
                .map(|m| {
                    Json::Object(vec![
                        ("path".into(), Json::String(m.path.clone())),
                        ("line".into(), Json::Number(m.line.to_string())),
                        ("preview".into(), Json::String(m.preview.clone())),
                        (
                            "ranges".into(),
                            Json::Array(
                                m.ranges
                                    .iter()
                                    .map(|(s, e)| Json::Array(vec![number(*s), number(*e)]))
                                    .collect(),
                            ),
                        ),
                    ])
                })
                .collect();
            Ok(Json::Object(vec![
                ("engine".into(), Json::String(found.engine.name().into())),
                ("matches".into(), Json::Array(matches)),
                ("truncated".into(), Json::Bool(found.truncated)),
                ("next".into(), next_json(next)),
            ]))
        }
        other => Err(error(
            "UNKNOWN_METHOD",
            format!("unknown app method '{other}'"),
        )),
    }
}

/// 큰 파일 저장(업로드) 앞뒤 verb.
pub const UPLOAD_VERBS: [&str; 2] = ["files.uploadBegin", "files.uploadCommit"];
/// Host 업로드가 임시 파일에 붙이는 꼬리(대상 이름 앞에 `.`, 뒤에 이 꼬리 — Host 가 겹치면 ` (1)` 을 더 붙인다).
pub const UPLOAD_SUFFIX: &str = ".beamlink-upload";

fn modified_ms(path: &Path) -> u64 {
    path.metadata()
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as u64)
}

/// 디스크 변경 감지(로컬 `files.write` 와 같은 규칙): 있는 파일의 수정 시각이 페이지가 아는 값과 다르면 거절.
fn changed_on_disk(target: &Path, args: &Json) -> bool {
    let force = matches!(args.get("force"), Some(Json::Bool(true)));
    let expected = args
        .get("mtime")
        .and_then(Json::integer)
        .unwrap_or(0)
        .max(0) as u64;
    target.exists() && !force && expected != 0 && modified_ms(target) != expected
}

/// 업로드 임시 파일 이름(`.<대상 이름>.beamlink-upload`).
fn upload_stem(target: &Path) -> Option<String> {
    let name = target.file_name()?.to_str()?;
    Some(format!(".{name}{UPLOAD_SUFFIX}"))
}

/// `name` 이 `target_name` 의 업로드 임시 이름인가: `.<대상>.beamlink-upload` 또는 Host 가 겹침을 피해 붙인
/// `.<대상> (N).beamlink-upload`.
fn is_upload_name(name: &str, target_name: &str) -> bool {
    let Some(rest) = name
        .strip_prefix('.')
        .and_then(|n| n.strip_prefix(target_name))
        .and_then(|n| n.strip_suffix(UPLOAD_SUFFIX))
    else {
        return false;
    };
    rest.is_empty()
        || rest
            .strip_prefix(" (")
            .and_then(|n| n.strip_suffix(')'))
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/*
 * 큰 파일 저장 (사용자 승인 B2)
 *
 * 변경 전 정책 - 원격 저장은 `files.write`(앱 호출 한 번) 뿐이라 요청 256 KiB 상한에 걸렸다.
 * 변경 후 정책 - 세 단계로 나눈다. `files.uploadBegin {path, mtime?, force?}`: 대상(등록 폴더 root 안, 심볼릭 링크를
 *   푼 뒤에도 안 — [`file_inside`])과 디스크 변경을 검사하고, 같은 폴더에 받을 임시 이름 `{directory, name}`
 *   (`.<이름>.beamlink-upload`)을 돌려준다. 바이트는 클라이언트가 Host 의 기존 업로드 경로(0x02 파일 스트림)로 그
 *   폴더에 올린다. `files.uploadCommit {path, upload, mtime?, force?}`: 대상과 받은 파일을 다시 검사한다 — 둘 다 root
 *   안, 같은 폴더, 받은 파일은 임시 이름 꼴의 일반 파일(링크 아님), 디스크 변경 없음. 통과하면 `rename` 으로 원자적으로
 *   바꾸고 `{mtime}`(로컬 `files.write` 와 같은 답). 실패하면 받은 파일을 지운다.
 * 변경 이유 - 원격 머신 에디터 저장이 크기 상한 없이, 쓰다 끊겨도 원본이 반쯤 덮이지 않게(원자적), 등록 폴더 밖으로
 *   새지 않게.
 * 영향 범위 - 원격 `ext.dispatch` 의 이 두 verb 만. 폰 업로드 경로·규칙은 그대로.
 */
fn upload_verb(root: &Path, verb: &str, args: &Json) -> Result<Json, CallError> {
    let raw = args.get("path").and_then(Json::as_str).unwrap_or_default();
    let target =
        file_inside(root, raw).ok_or_else(|| error("FORBIDDEN", "path is outside the root"))?;
    if target.is_dir() {
        return Err(error("not-a-file", "not a file"));
    }
    let directory = target
        .parent()
        .ok_or_else(|| error("FORBIDDEN", "path is outside the root"))?
        .to_path_buf();
    let stem = upload_stem(&target).ok_or_else(|| error("BAD_ARGS", "bad file name"))?;
    match verb {
        "files.uploadBegin" => {
            if changed_on_disk(&target, args) {
                return Err(error("changed-on-disk", "the file changed on disk"));
            }
            Ok(Json::Object(vec![
                (
                    "directory".into(),
                    Json::String(directory.display().to_string()),
                ),
                ("name".into(), Json::String(stem)),
            ]))
        }
        _ => {
            let uploaded_raw = args
                .get("upload")
                .and_then(Json::as_str)
                .unwrap_or_default();
            // 받은 파일 검사: root 안·대상과 같은 폴더·임시 이름 꼴·링크 아닌 일반 파일. 아니면 건드리지 않는다.
            let uploaded = file_inside(root, uploaded_raw)
                .filter(|p| p.parent() == Some(directory.as_path()))
                .filter(|p| {
                    let target_name = target.file_name().and_then(|n| n.to_str()).unwrap_or_default();
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| is_upload_name(n, target_name))
                })
                // 받은 경로 자체가 링크면(정규화로 풀리기 전) 받지 않는다.
                .filter(|_| {
                    Path::new(uploaded_raw).is_absolute()
                        && std::fs::symlink_metadata(uploaded_raw).is_ok_and(|m| m.file_type().is_file())
                })
                .ok_or_else(|| error("FORBIDDEN", "the uploaded file is not where it should be"))?;
            let discard = || {
                let _ = std::fs::remove_file(&uploaded);
            };
            if changed_on_disk(&target, args) {
                discard();
                return Err(error("changed-on-disk", "the file changed on disk"));
            }
            if let Err(e) = std::fs::rename(&uploaded, &target) {
                discard();
                return Err(error("write-failed", e.to_string()));
            }
            Ok(Json::Object(vec![(
                "mtime".into(),
                Json::Number(modified_ms(&target).to_string()),
            )]))
        }
    }
}

/// `raw`(절대 또는 root 기준 상대)를 정규화해 root 안이면 그 경로. 아직 없는 파일은 부모 폴더로 판단한다.
fn file_inside(root: &Path, raw: &str) -> Option<PathBuf> {
    if raw.is_empty() {
        return None;
    }
    let joined = if Path::new(raw).is_absolute() {
        PathBuf::from(raw)
    } else {
        root.join(raw)
    };
    let resolved = match canonical(&joined) {
        Some(path) => path,
        None => {
            let name = joined.file_name()?;
            if name == ".." || name == "." {
                return None;
            }
            canonical(joined.parent()?)?.join(name)
        }
    };
    (resolved != root && resolved.starts_with(root)).then_some(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("bl-remote-calls-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    fn params(text: &str) -> Json {
        parse_json(text.as_bytes()).unwrap()
    }

    fn no_scan(_: &str) -> Vec<String> {
        Vec::new()
    }

    fn no_trash(_: &Path) -> Result<(), String> {
        Err("no trash in tests".into())
    }

    #[test]
    fn a_seen_session_needs_a_terminal_id() {
        assert_eq!(seen_terminal(&params(r#"{"terminalId":"w5"}"#)), Ok("w5"));
        for bad in [r#"{}"#, r#"{"terminalId":""}"#, r#"{"terminalId":5}"#] {
            assert_eq!(seen_terminal(&params(bad)).unwrap_err().0, "BAD_ARGS");
        }
    }

    #[test]
    fn calls_and_replies_have_the_line_shapes() {
        let event = params(
            r#"{"event":"beamlink_app_call","callId":"call-1","deviceId":"d","method":"sidebar.get","params":{"a":1}}"#,
        );
        let call = parse_call(&event).unwrap();
        assert_eq!(call.call_id, "call-1");
        assert_eq!(call.method, "sidebar.get");
        assert_eq!(call.params.get("a").and_then(Json::integer), Some(1));
        assert!(parse_call(&params(r#"{"callId":"x"}"#)).is_none());

        let ok = reply_line("call-1", Ok(params(r#"{"x":true}"#)));
        assert!(ok.ends_with('\n') && ok.matches('\n').count() == 1);
        let ok = params(ok.trim_end());
        assert_eq!(
            ok.get("command").and_then(Json::as_str),
            Some("appCallReply")
        );
        assert_eq!(ok.get("ok"), Some(&Json::Bool(true)));
        let failed = params(reply_line("c", Err(error("FORBIDDEN", "line\nbreak"))).trim_end());
        assert_eq!(failed.get("code").and_then(Json::as_str), Some("FORBIDDEN"));
        assert_eq!(
            failed.get("message").and_then(Json::as_str),
            Some("line\nbreak")
        );
    }

    const OWN: &str = "00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF";
    const KNOWN: &str = "AB:CD:EF:01:23:45:67:89:AB:CD:EF:01:23:45:67:89:AB:CD:EF:01:23:45:67:89:AB:CD:EF:01:23:45:67:89";
    const NEW: &str = "1111111111111111111111111111111111111111111111111111111111111111";
    const OTHER: &str = "22:22:22:22:22:22:22:22:22:22:22:22:22:22:22:22:22:22:22:22:22:22:22:22:22:22:22:22:22:22:22:22";

    /// machines.offer: 지문·주소 검사, 이 Mac 자신·등록된 지문·요청 안 중복 제외, tailscaleHost 우선, 기본 포트,
    /// 토큰은 읽지 않는다.
    #[test]
    fn offers_are_checked_and_skip_self_known_and_duplicates() {
        let offer = params(&format!(
            r#"{{"machines":[
                {{"name":"Self","host":"10.0.0.1","port":8484,"fingerprint":"{}"}},
                {{"name":"Known","host":"10.0.0.2","port":8484,"fingerprint":"{KNOWN}"}},
                {{"name":"Studio","host":"192.168.0.9","port":9000,"fingerprint":"{NEW}","tailscaleHost":"office.example.ts.net","token":"secret"}},
                {{"name":"Again","host":"192.168.0.10","fingerprint":"{NEW}"}},
                {{"name":"Bad fp","host":"10.0.0.3","fingerprint":"AB:CD"}},
                {{"name":"Bad host","host":"-oProxy","fingerprint":"{OTHER}"}},
                {{"name":"Bad port","host":"10.0.0.4","port":0,"fingerprint":"{OTHER}"}},
                {{"name":"","host":"laptop.local","fingerprint":"{OTHER}","tailscaleHost":"bad host"}}
            ]}}"#,
            OWN.to_lowercase()
        ));
        let offered = parse_offer(&offer, Some(OWN), &[KNOWN.to_lowercase()]).unwrap();
        assert_eq!(
            offered,
            vec![
                OfferedMachine {
                    name: "Studio".into(),
                    host: "office.example.ts.net".into(),
                    port: 9000,
                    fingerprint: crate::remote::machines::normalize_fingerprint(NEW).unwrap(),
                },
                // 틀린 tailscaleHost 는 버리고 host 로, 이름이 없으면 주소, 포트가 없으면 8484.
                OfferedMachine {
                    name: "laptop.local".into(),
                    host: "laptop.local".into(),
                    port: 8484,
                    fingerprint: OTHER.into(),
                },
            ]
        );
        // 이 Mac 지문을 모르면(Host 꺼짐) 자기 항목도 후보다.
        assert_eq!(parse_offer(&offer, None, &[]).unwrap().len(), 4);
        assert_eq!(
            parse_offer(&params(r#"{"machines":{}}"#), None, &[])
                .unwrap_err()
                .0,
            "BAD_ARGS"
        );
        assert!(
            parse_offer(&params(r#"{"machines":[]}"#), None, &[])
                .unwrap()
                .is_empty()
        );
    }

    /// 답 형식은 `{"offered": N}`(폰은 data.offered 를 읽는다), 연달아 온 요청은 새 항목만 대기 목록에 더한다.
    #[test]
    fn offer_replies_count_and_merge_only_new_entries() {
        let reply = params(reply_line("c1", Ok(offer_reply(2))).trim_end());
        assert_eq!(
            reply
                .get("data")
                .and_then(|d| d.get("offered"))
                .and_then(Json::integer),
            Some(2)
        );
        let machine = |fingerprint: &str| OfferedMachine {
            name: "m".into(),
            host: "h".into(),
            port: 8484,
            fingerprint: fingerprint.into(),
        };
        let mut pending = vec![machine(KNOWN)];
        assert_eq!(
            merge_offer(&mut pending, vec![machine(KNOWN), machine(OTHER)]),
            1
        );
        assert_eq!(pending.len(), 2);
    }

    /// 모르는 method 는 UNKNOWN_METHOD(옛 앱에 보낸 폰의 machines.offer 가 미지원으로 읽는 코드).
    #[test]
    fn unknown_methods_keep_their_error_code() {
        let failed = params(
            reply_line("c", Err(error("UNKNOWN_METHOD", "unknown app method 'x'"))).trim_end(),
        );
        assert_eq!(
            failed.get("code").and_then(Json::as_str),
            Some("UNKNOWN_METHOD")
        );
    }

    /// 등록 밖 폴더·root 밖 파일은 거절, 등록 폴더 안 파일은 읽는다.
    #[test]
    fn ext_dispatch_only_runs_inside_registered_folders() {
        let base = temp("roots");
        let project = base.join("project");
        let outside = base.join("outside");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(project.join("a.txt"), "hello").unwrap();
        std::fs::write(outside.join("secret.txt"), "no").unwrap();
        let folders = vec![project.display().to_string()];
        let call = |root: &Path, path: &str, verb: &str| {
            run_ext(
                &params(&format!(
                    r#"{{"extension":"files","root":"{}","verb":"{verb}","args":{{"path":"{path}"}}}}"#,
                    root.display()
                )),
                &folders,
                &folders,
                &no_scan,
                &no_trash,
            )
        };
        let read = call(&project, "a.txt", "files.read").unwrap();
        assert_eq!(
            read.get("result")
                .and_then(|r| r.get("text"))
                .and_then(Json::as_str),
            Some("hello")
        );
        let chunk = call(&project, "a.txt", "files.readChunk").unwrap();
        assert_eq!(
            chunk
                .get("result")
                .and_then(|r| r.get("size"))
                .and_then(Json::integer),
            Some(5)
        );
        assert_eq!(
            call(&outside, "secret.txt", "files.read").unwrap_err().0,
            "FORBIDDEN"
        );
        assert_eq!(
            call(&project, "../outside/secret.txt", "files.read")
                .unwrap_err()
                .0,
            "FORBIDDEN"
        );
        assert_eq!(
            call(
                &project,
                &outside.join("secret.txt").display().to_string(),
                "files.read"
            )
            .unwrap_err()
            .0,
            "FORBIDDEN"
        );
        // 심볼릭 링크로 밖을 가리켜도 정규화 뒤 밖이면 거절.
        std::os::unix::fs::symlink(&outside, project.join("link")).unwrap();
        assert_eq!(
            call(&project, "link/secret.txt", "files.read")
                .unwrap_err()
                .0,
            "FORBIDDEN"
        );
        assert_eq!(
            call(&project, "a.txt", "files.reveal").unwrap_err().0,
            "LOCAL_ONLY"
        );
        // 등록 폴더의 하위 폴더 자체는 root 가 될 수 없다(등록된 폴더와 같아야 한다).
        std::fs::create_dir_all(project.join("sub")).unwrap();
        assert_eq!(
            call(&project.join("sub"), "x", "files.read").unwrap_err().0,
            "FORBIDDEN"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// `files.list`: root 안 한 단계 목록, root 밖·링크 탈출은 FORBIDDEN, 밖을 가리키는 링크는 폴더로 보이지 않고,
    /// 항목 상한을 넘으면 잘라 `truncated`.
    #[test]
    fn files_list_stays_inside_the_root_and_is_capped() {
        let base = temp("list");
        let project = base.join("project");
        let outside = base.join("outside");
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(project.join(".env"), "x").unwrap();
        std::fs::write(project.join("a.txt"), "hello").unwrap();
        std::fs::write(outside.join("secret.txt"), "no").unwrap();
        std::os::unix::fs::symlink(&outside, project.join("out")).unwrap();
        let folders = vec![project.display().to_string()];
        let list = |path: &str| {
            run_ext(
                &params(&format!(
                    r#"{{"extension":"files","root":"{}","verb":"files.list","args":{{"path":"{path}"}}}}"#,
                    project.display()
                )),
                &folders,
                &folders,
                &no_scan,
                &no_trash,
            )
        };
        let answer = list("").unwrap();
        let result = answer.get("result").unwrap();
        let Some(Json::Array(entries)) = result.get("entries") else {
            panic!("entries");
        };
        let row = |name: &str| {
            entries
                .iter()
                .find(|e| e.get("name").and_then(Json::as_str) == Some(name))
                .cloned()
        };
        assert_eq!(row("src").unwrap().get("dir"), Some(&Json::Bool(true)));
        assert_eq!(
            row("a.txt").unwrap().get("size").and_then(Json::integer),
            Some(5)
        );
        assert_eq!(row(".env").unwrap().get("hidden"), Some(&Json::Bool(true)));
        let link = row("out").unwrap();
        assert_eq!(link.get("link"), Some(&Json::Bool(true)));
        assert_eq!(
            link.get("dir"),
            Some(&Json::Bool(false)),
            "a link out of the root is not a folder"
        );
        assert_eq!(result.get("truncated"), Some(&Json::Bool(false)));
        assert_eq!(list("out").unwrap_err().0, "FORBIDDEN");
        assert_eq!(list("../outside").unwrap_err().0, "FORBIDDEN");
        assert_eq!(
            list(&outside.display().to_string()).unwrap_err().0,
            "FORBIDDEN"
        );
        // 절대 경로도 root 아래면 받는다.
        let src = list(&project.join("src").display().to_string()).unwrap();
        assert!(
            matches!(src.get("result").and_then(|r| r.get("entries")), Some(Json::Array(e)) if e.is_empty())
        );

        let many = project.join("many");
        std::fs::create_dir_all(&many).unwrap();
        for i in 0..MAX_LIST_ENTRIES + 5 {
            std::fs::write(many.join(format!("f{i}")), "").unwrap();
        }
        let capped = list("many").unwrap();
        let result = capped.get("result").unwrap();
        assert_eq!(result.get("truncated"), Some(&Json::Bool(true)));
        assert!(
            matches!(result.get("entries"), Some(Json::Array(e)) if e.len() == MAX_LIST_ENTRIES)
        );
        assert!(
            capped.to_compact_string().len() < 256 * 1024,
            "fits the remote answer limit"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// B1: 확인 필요 git verb 는 `confirmed: true` 가 있을 때만 확인 관문을 지난다(등록 폴더 검사는 그대로).
    #[test]
    fn confirmed_git_requests_pass_the_confirmation_gate() {
        let base = temp("git-confirmed");
        let project = base.join("repo");
        std::fs::create_dir_all(&project).unwrap();
        let folders = vec![project.display().to_string()];
        let discard = |confirmed: &str| {
            run_ext(
                &params(&format!(
                    r#"{{"extension":"git","root":"{}","verb":"git.discard","args":{{"paths":["a"]}}{confirmed}}}"#,
                    project.display()
                )),
                &folders,
                &folders,
                &no_scan,
                &no_trash,
            )
        };
        // 확인 표지가 없거나 참이 아니면 지금처럼 막는다.
        assert_eq!(discard("").unwrap_err().0, "CONFIRM_REQUIRED");
        assert_eq!(
            discard(r#","confirmed":false"#).unwrap_err().0,
            "CONFIRM_REQUIRED"
        );
        assert_eq!(
            discard(r#","confirmed":"yes""#).unwrap_err().0,
            "CONFIRM_REQUIRED"
        );
        // 요청한 Mac 이 확인했으면 실행 단계로 간다(저장소가 아니라 그 오류로 끝난다 — 확인 관문은 통과).
        assert_eq!(
            discard(r#","confirmed":true"#).unwrap_err().0,
            "not-a-repository"
        );
        // 등록 폴더 검사는 확인과 상관없이 그대로.
        let outside = run_ext(
            &params(&format!(
                r#"{{"extension":"git","root":"{}","verb":"git.discard","args":{{"paths":["a"]}},"confirmed":true}}"#,
                base.display()
            )),
            &folders,
            &folders,
            &no_scan,
            &no_trash,
        );
        assert_eq!(outside.unwrap_err().0, "FORBIDDEN");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 큰 저장 앞뒤(B2): 시작·마무리 모두 등록 폴더 안만, 받은 파일은 같은 폴더의 임시 이름 꼴 일반 파일만, 디스크가
    /// 그 사이 바뀌면 거절하고 받은 파일을 지운다, 통과하면 원자적으로 바꾼다.
    #[test]
    fn upload_begin_and_commit_check_paths_and_swap_atomically() {
        let base = temp("upload");
        let project = base.join("project");
        let outside = base.join("outside");
        std::fs::create_dir_all(project.join("sub")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let target = project.join("sub").join("a.txt");
        std::fs::write(&target, "old").unwrap();
        let folders = vec![project.display().to_string()];
        let call = |verb: &str, args: Json| {
            let params = Json::Object(vec![
                ("extension".into(), Json::String("files".into())),
                ("root".into(), Json::String(project.display().to_string())),
                ("verb".into(), Json::String(verb.into())),
                ("args".into(), args),
            ]);
            run_ext(&params, &folders, &folders, &no_scan, &no_trash)
                .map(|v| v.get("result").cloned().unwrap_or(Json::Null))
        };
        let args = |pairs: &[(&str, Json)]| {
            Json::Object(
                pairs
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.clone()))
                    .collect(),
            )
        };
        let text = |s: &str| Json::String(s.to_string());
        // 시작: root 밖·링크 탈출 거부, 안이면 같은 폴더의 임시 이름.
        let escape = call(
            "files.uploadBegin",
            args(&[("path", text(&outside.join("x").display().to_string()))]),
        );
        assert_eq!(escape.unwrap_err().0, "FORBIDDEN");
        std::os::unix::fs::symlink(&outside, project.join("link")).unwrap();
        let through_link = call("files.uploadBegin", args(&[("path", text("link/x.txt"))]));
        assert_eq!(through_link.unwrap_err().0, "FORBIDDEN");
        let begin = call("files.uploadBegin", args(&[("path", text("sub/a.txt"))])).unwrap();
        let directory = begin
            .get("directory")
            .and_then(Json::as_str)
            .unwrap()
            .to_string();
        assert_eq!(Path::new(&directory), target.parent().unwrap());
        assert_eq!(
            begin.get("name").and_then(Json::as_str),
            Some(".a.txt.beamlink-upload")
        );
        // 시작에서 디스크 변경 감지.
        let stale = call(
            "files.uploadBegin",
            args(&[
                ("path", text("sub/a.txt")),
                ("mtime", Json::Number("1000".into())),
            ]),
        );
        assert_eq!(stale.unwrap_err().0, "changed-on-disk");

        // 마무리 거부: 다른 폴더·다른 이름·링크로 받은 파일은 건드리지 않는다.
        let elsewhere = outside.join(".a.txt.beamlink-upload");
        std::fs::write(&elsewhere, "evil").unwrap();
        let wrong_name = project.join("sub").join("b.txt");
        std::fs::write(&wrong_name, "b").unwrap();
        let linked = project.join("sub").join(".a.txt (1).beamlink-upload");
        std::os::unix::fs::symlink(&elsewhere, &linked).unwrap();
        for bad in [&elsewhere, &wrong_name, &linked] {
            let result = call(
                "files.uploadCommit",
                args(&[
                    ("path", text("sub/a.txt")),
                    ("upload", text(&bad.display().to_string())),
                ]),
            );
            assert_eq!(result.unwrap_err().0, "FORBIDDEN", "{bad:?}");
            assert!(
                std::fs::symlink_metadata(bad).is_ok(),
                "left alone: {bad:?}"
            );
        }
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "old");
        std::fs::remove_file(&linked).unwrap();

        // 그 사이 바뀌었으면 거절하고 받은 파일을 지운다.
        let uploaded = project.join("sub").join(".a.txt (1).beamlink-upload");
        std::fs::write(&uploaded, "new").unwrap();
        let changed = call(
            "files.uploadCommit",
            args(&[
                ("path", text("sub/a.txt")),
                ("upload", text(&uploaded.display().to_string())),
                ("mtime", Json::Number("1000".into())),
            ]),
        );
        assert_eq!(changed.unwrap_err().0, "changed-on-disk");
        assert!(!uploaded.exists());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "old");

        // 통과: 원자적으로 바뀌고 임시 파일은 남지 않는다. 답은 로컬 files.write 와 같은 {mtime}.
        std::fs::write(&uploaded, "new").unwrap();
        let done = call(
            "files.uploadCommit",
            args(&[
                ("path", text("sub/a.txt")),
                ("upload", text(&uploaded.display().to_string())),
            ]),
        )
        .unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
        assert!(!uploaded.exists());
        assert_eq!(
            done.get("mtime").and_then(Json::integer),
            Some(i128::from(modified_ms(&target)))
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn upload_names_match_only_their_target() {
        assert!(is_upload_name(".a.txt.beamlink-upload", "a.txt"));
        assert!(is_upload_name(".a.txt (1).beamlink-upload", "a.txt"));
        assert!(is_upload_name(".a.txt (1a2b3c4d).beamlink-upload", "a.txt"));
        assert!(!is_upload_name(".a.txt.beamlink-upload", "a"));
        assert!(!is_upload_name("a.txt.beamlink-upload", "a.txt"));
        assert!(!is_upload_name(".a.txt (../x).beamlink-upload", "a.txt"));
        assert!(!is_upload_name(".a.txt ().beamlink-upload", "a.txt"));
    }

    /// 확인 시트를 거치는 git verb 는 원격에서 막히고, 다시 훑은 워크트리는 root 로 받는다.
    #[test]
    fn destructive_git_verbs_need_confirmation_and_rescans_find_worktrees() {
        let base = temp("git");
        let project = base.join("repo");
        let worktree = base.join("repo").join("wt");
        std::fs::create_dir_all(&worktree).unwrap();
        let folders = vec![project.display().to_string()];
        let blocked = run_ext(
            &params(&format!(
                r#"{{"extension":"git","root":"{}","verb":"git.discard","args":{{"paths":["a"]}}}}"#,
                project.display()
            )),
            &folders,
            &folders,
            &no_scan,
            &no_trash,
        );
        assert_eq!(blocked.unwrap_err().0, "CONFIRM_REQUIRED");
        let worktree_text = worktree.display().to_string();
        let scan = |_: &str| vec![worktree_text.clone()];
        let status = run_ext(
            &params(&format!(
                r#"{{"extension":"git","root":"{}","verb":"git.status"}}"#,
                worktree.display()
            )),
            &folders,
            &folders,
            &scan,
            &no_trash,
        )
        .unwrap();
        // 저장소가 아닌 폴더의 상태는 repository:false(root 검사는 통과).
        assert_eq!(
            status.get("result").and_then(|r| r.get("repository")),
            Some(&Json::Bool(false))
        );
        assert_eq!(
            run_ext(
                &params(&format!(
                    r#"{{"extension":"deck","root":"{}","verb":"x"}}"#,
                    project.display()
                )),
                &folders,
                &folders,
                &no_scan,
                &no_trash,
            )
            .unwrap_err()
            .0,
            "UNKNOWN_EXTENSION"
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
