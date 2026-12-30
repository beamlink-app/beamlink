//! 퀵 메모: 어느 앱에서든 단축키로 여닫는 작은 메모 패널. 데이터·규칙은
//! `model::quick_memo`.
//!
//! - 여는 길: 전역 단축키(기본 ⌃⌥N), 워크스페이스 안 ⌃⇧N, 사이드바 노트 단추 우클릭 메뉴, 팔레트.
//! - 창은 퀵 터미널과 같은 방식(앱을 활성화하지 않는 떠 있는 패널)이고, 다른 창으로 옮겨 가면 숨는다.
//! - 메모 한 장은 정식 노트와 따로 `quick-memo.json` 에 치는 대로 저장한다. 닫아도 남고 "비우기"로 지운다(되돌리기
//!   있음). "노트로 저장"을 누르면 전역 범위의 "퀵 메모" 노트에 더하고 패널을 비운다.
//! - "최근 노트"는 노트 폴더의 최근 노트를 읽기 전용으로 보인다.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use beamlink_host::macos::clock::local_minute_stamp_at;
use beamlink_protocol::Json;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, Context, CursorStyle, Entity, FocusHandle, Focusable as _,
    Global, InteractiveElement as _, IntoElement, KeyBinding, MouseButton, ParentElement as _,
    Render, StatefulInteractiveElement as _, Styled as _, Subscription, Window, WindowHandle,
    actions, div, px, relative,
};

use super::keys::WorkspaceKeymap;
use super::model::keymap::{self, Shortcut};
use super::model::quick_memo::{self as model, Draft};
use super::quick_terminal;
use super::style::colors::UiColors;
use super::style::metrics::{Sizes, base};
use super::style::{UI_FONT_FAMILY, UI_LINE_HEIGHT};
use crate::ext::notes;
use crate::form;
use crate::l10n::tr;
use crate::macos::{self, HotKeySlot, UserDefaults};
use crate::text_area::{Rules, TextArea, TextAreaEvent};

actions!(quick_memo, [HideQuickMemo, SaveQuickMemo]);

/// 패널 안의 키 문맥.
pub const KEY_CONTEXT: &str = "QuickMemo";
/// 패널 크기(배율 1, pt).
const PANEL_WIDTH: f32 = 520.0;
const PANEL_HEIGHT: f32 = 340.0;
/// 위아래 막대 높이.
const BAR: f32 = 40.0;

/// 앱 전역 퀵 메모 상태.
pub struct QuickMemo {
    /// 전역 단축키(정규화한 키맵 표기). None = 지정 안 함.
    shortcut: Option<String>,
    /// 마지막 핫키 등록이 실패했으면 Carbon 상태 코드.
    hot_key_error: Option<i32>,
    panel: Option<WindowHandle<MemoPanel>>,
    /// 워크스페이스 창이 마지막으로 그린 색·배율(패널이 같은 모습을 쓴다).
    look: Option<(UiColors, Sizes)>,
}

impl Global for QuickMemo {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Memo,
    Recent,
}

/// 앱 시작 때 한 번(퀵 터미널 다음): 단축키를 읽어 걸고, 옛 스티키 노트를 노트로 옮긴다.
pub fn init(cx: &mut App) {
    let stored = crate::launch::Preferences::string(&UserDefaults::standard(), model::SHORTCUT_KEY);
    let terminal = quick_terminal::settings(cx).shortcut;
    let shortcut = model::shortcut_from(
        stored.as_deref(),
        &cx.global::<WorkspaceKeymap>().0,
        terminal.as_deref(),
    );
    cx.set_global(QuickMemo {
        shortcut,
        hot_key_error: None,
        panel: None,
        look: None,
    });
    // Carbon 처리기는 메인 스레드에서 gpui 를 빌리지 않은 채 불린다 — 다음 작업으로 넘겨 토글한다.
    let app = cx.to_async();
    let executor = cx.foreground_executor().clone();
    macos::set_hot_key_action(HotKeySlot::Memo, move || {
        let app = app.clone();
        executor
            .spawn(async move {
                let _ = app.update(toggle);
            })
            .detach();
    });
    register(cx);
    let moved = cx.background_executor().spawn(async move {
        super::state_directory()
            .is_some_and(|dir| move_stickies(&dir, &crate::ext::deck_api::notes_store()))
    });
    cx.spawn(async move |_| {
        if moved.await {
            crate::ext::host::notes_changed();
        }
    })
    .detach();
}

// ── 단축키 ────────────────────────────────────────────────────────────────

/// 지금 단축키로 핫키를 다시 건다(단축키를 녹화하는 동안은 푼다).
pub(super) fn register(cx: &mut App) {
    let recording = quick_terminal::recording(cx);
    let Some(state) = cx.try_global::<QuickMemo>() else {
        return;
    };
    let key = state.shortcut.clone().filter(|_| !recording);
    let error = quick_terminal::bind_hot_key(HotKeySlot::Memo, key.as_deref());
    cx.global_mut::<QuickMemo>().hot_key_error = error;
}

pub fn shortcut(cx: &App) -> Option<String> {
    cx.try_global::<QuickMemo>()
        .and_then(|m| m.shortcut.clone())
}

/// 지정한 단축키의 등록이 실패했나(설정 화면 안내).
pub fn registration_failed(cx: &App) -> bool {
    cx.try_global::<QuickMemo>()
        .is_some_and(|m| m.hot_key_error.is_some())
}

/// 단축키를 바꿔 저장하고 다시 건다. None 은 빈 문자열로 남겨 기본 키로 돌아가지 않게 한다.
pub fn set_shortcut(cx: &mut App, shortcut: Option<String>) {
    if cx.try_global::<QuickMemo>().is_none() {
        return;
    }
    UserDefaults::standard().set_string(model::SHORTCUT_KEY, shortcut.as_deref().unwrap_or(""));
    cx.global_mut::<QuickMemo>().shortcut = shortcut;
    quick_terminal::register(cx);
}

/// 패널 안의 키: ⎋·페인/탭 닫기 키·빠른 메모 키 = 숨김, ⌘↩ = 노트로 저장(묶음을 다시 걸 때마다).
pub fn bind_keys(cx: &mut App) {
    let Some(keymap) = cx.try_global::<WorkspaceKeymap>().map(|k| k.0.clone()) else {
        return;
    };
    let mut bindings: Vec<KeyBinding> =
        [Shortcut::ClosePane, Shortcut::CloseTab, Shortcut::QuickNote]
            .into_iter()
            .flat_map(|s| keymap.keys(s))
            .filter(|k| keymap::normalize(k).is_some())
            .map(|k| KeyBinding::new(&k, HideQuickMemo, Some(KEY_CONTEXT)))
            .collect();
    bindings.push(KeyBinding::new("escape", HideQuickMemo, Some(KEY_CONTEXT)));
    bindings.push(KeyBinding::new(
        "cmd-enter",
        SaveQuickMemo,
        Some(KEY_CONTEXT),
    ));
    cx.bind_keys(bindings);
}

// ── 보이기·숨기기 ─────────────────────────────────────────────────────────

/// 워크스페이스 창이 그릴 때마다: 색·배율이 바뀌었으면 기억하고 떠 있는 패널을 다시 그린다.
pub(super) fn set_look(colors: &UiColors, sizes: Sizes, cx: &mut App) {
    let Some(state) = cx.try_global::<QuickMemo>() else {
        return;
    };
    if state
        .look
        .as_ref()
        .is_some_and(|(c, s)| c == colors && *s == sizes)
    {
        return;
    }
    cx.global_mut::<QuickMemo>().look = Some((colors.clone(), sizes));
    cx.defer(|cx| {
        if let Some(handle) = live_panel(cx) {
            let _ = handle.update(cx, |_, _, cx| cx.notify());
        }
    });
}

/// 패널의 색·배율. 워크스페이스 창을 아직 그린 적이 없으면 기본 테마.
fn look(window: &Window, cx: &App) -> (UiColors, Sizes) {
    cx.try_global::<QuickMemo>()
        .and_then(|m| m.look.clone())
        .unwrap_or_else(|| {
            let dark = super::view::system_is_dark(window);
            (
                super::style::catalog::Catalog::built_in().ui_colors("", dark),
                Sizes::new(1.0),
            )
        })
}

fn live_panel(cx: &mut App) -> Option<WindowHandle<MemoPanel>> {
    let handle = cx.try_global::<QuickMemo>()?.panel?;
    handle.update(cx, |_, _, _| ()).ok().map(|_| handle)
}

/// 단축키: 앞에 떠 있으면 숨기고, 아니면 메모를 보인다.
pub fn toggle(cx: &mut App) {
    let front = live_panel(cx).is_some_and(|handle| {
        handle
            .update(cx, |panel, window, _| {
                panel.visible && window.is_window_active()
            })
            .unwrap_or(false)
    });
    if !front {
        show(cx, Page::Memo);
    } else if let Some(handle) = live_panel(cx) {
        let _ = handle.update(cx, |panel, window, cx| panel.hide_in(window, cx));
    }
}

pub fn show(cx: &mut App, page: Page) {
    let factor = cx
        .try_global::<QuickMemo>()
        .and_then(|m| m.look.as_ref().map(|(_, s)| s.factor()))
        .unwrap_or(1.0);
    let Some(frame) = quick_terminal::place(
        (PANEL_WIDTH * factor).round() as u16,
        (PANEL_HEIGHT * factor).round() as u16,
    ) else {
        return;
    };
    let handle = match live_panel(cx) {
        Some(handle) => handle,
        None => {
            let opened = cx.open_window(quick_terminal::panel_options(&frame), |window, cx| {
                macos::prepare_quick_panel(window);
                cx.new(|cx| MemoPanel::new(window, cx))
            });
            match opened {
                Ok(handle) => {
                    cx.global_mut::<QuickMemo>().panel = Some(handle);
                    handle
                }
                Err(error) => {
                    eprintln!("BeamLink: quick memo panel failed to open: {error:#}");
                    return;
                }
            }
        }
    };
    let _ = handle.update(cx, |panel, window, cx| {
        macos::set_quick_panel_all_spaces(window, false);
        macos::show_quick_panel(window, [frame.x, frame.y, frame.width, frame.height], 1.0);
        panel.visible = true;
        panel.go(page, window, cx);
    });
}

// ── 저장 ──────────────────────────────────────────────────────────────────

/// 마지막으로 예약한 저장 순번(늦게 깬 예전 예약은 쓰지 않는다).
static SAVE_GENERATION: AtomicU64 = AtomicU64::new(0);
/// 쓰기 한 번에 하나(임시 파일 이름이 같다).
static WRITE_LOCK: Mutex<()> = Mutex::new(());

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// 더 새 저장이 예약돼 있으면 아무것도 쓰지 않는다.
fn write_draft(dir: &Path, json: &str, generation: u64) -> std::io::Result<()> {
    let _guard = WRITE_LOCK.lock();
    if SAVE_GENERATION.load(Ordering::SeqCst) != generation {
        return Ok(());
    }
    super::try_write_state_file(dir, model::FILE_NAME, json)
}

/*
 * 스티키 노트를 노트로 옮기기
 *
 * 변경 전 정책 - 스티키 노트는 상태 폴더의 `sticky-notes.json` 에만 있고 창 가장자리 리본으로 보였다.
 * 변경 후 정책 - 앱을 켤 때 그 파일이 있으면 사용자가 쓴 노트를 하나씩 정식 노트로 만든다(어디서나 노트는 전역,
 *   프로젝트 전용은 그 프로젝트 범위, 만든 시각 유지). 다 옮긴 뒤에만 원본을 `sticky-notes.migrated.json` 으로 이름을
 *   바꿔 남긴다. 하나라도 저장하지 못하거나 파일을 못 읽으면 원본을 그대로 두고 다음에 다시 한다. 이미 옮긴 노트는
 *   파일 이름으로 알아보고 덮어쓰지 않는다.
 * 변경 이유 - 스티키 노트를 없애도 써 둔 글은 잃지 않아야 한다.
 * 영향 범위 - 스티키 노트 파일이 있는 Mac 의 첫 실행 한 번. 옮긴 노트가 있으면 true.
 */
fn move_stickies(dir: &Path, store: &notes::Store) -> bool {
    let source = dir.join(model::LEGACY_FILE_NAME);
    let Some(list) = std::fs::read(&source)
        .ok()
        .and_then(|bytes| model::legacy_notes(&bytes))
    else {
        return false;
    };
    let mut moved = false;
    for legacy in list {
        let scope = match &legacy.project {
            None => notes::Scope::global(),
            Some(path) => notes::Scope {
                kind: "proj".into(),
                id: path.clone(),
                name: Path::new(path)
                    .file_name()
                    .map_or_else(|| path.clone(), |n| n.to_string_lossy().into_owned()),
            },
        };
        let file = format!("{}/sticky-{}.md", scope.dir(), notes::slug(&legacy.id));
        match store.read(&file) {
            Ok(None) => {}
            Ok(Some(_)) => continue,
            Err(_) => return moved,
        }
        let created = local_minute_stamp_at((legacy.created_ms / 1000) as i64);
        let saved = store.save(notes::Note {
            id: notes::new_id("n"),
            file: Some(file),
            title: legacy.title,
            created: created.clone(),
            scope,
            entries: vec![notes::Entry {
                id: notes::new_id("m"),
                ts: created,
                text: legacy.text.trim_end().to_string(),
                thread: None,
                issue: None,
            }],
        });
        if let Err(error) = saved {
            eprintln!("BeamLink: sticky note not moved: {}", error.message);
            return moved;
        }
        moved = true;
    }
    let _ = std::fs::rename(&source, dir.join(model::LEGACY_DONE_NAME));
    moved
}

// ── 패널 뷰 ─────────────────────────────────────────────────────────────

/// 최근 노트 한 줄.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RecentNote {
    file: String,
    title: String,
    /// 프로젝트·그룹 이름(전역이면 빈 문자열).
    scope: String,
    stamp: String,
}

fn recent_note(row: &Json) -> Option<RecentNote> {
    let text = |key: &str| row.get(key).and_then(Json::as_str).map(str::to_string);
    Some(RecentNote {
        file: text("file")?,
        title: text("title").unwrap_or_default(),
        scope: row
            .get("scope")
            .and_then(|s| s.get("name"))
            .and_then(Json::as_str)
            .unwrap_or_default()
            .to_string(),
        stamp: row
            .get("mtime")
            .and_then(Json::integer)
            .and_then(|ms| i64::try_from(ms).ok())
            .map(|ms| local_minute_stamp_at(ms / 1000))
            .unwrap_or_default(),
    })
}

pub struct MemoPanel {
    dir: Option<PathBuf>,
    area: Entity<TextArea>,
    page: Page,
    /// 최근 노트. None = 읽는 중.
    recent: Option<Vec<RecentNote>>,
    /// 최근 노트에서 연 노트.
    open: Option<notes::Note>,
    /// 방금 비운 글(다시 쓰기 전까지 되돌릴 수 있다).
    cleared: Option<String>,
    /// 아래 막대의 안내와 실패 여부.
    status: Option<(String, bool)>,
    /// 노트로 저장하는 중(두 번 눌러도 한 번만).
    saving: bool,
    visible: bool,
    /// 최근 노트 화면이 키(⎋)를 받는 자리.
    focus: FocusHandle,
    _subscriptions: [Subscription; 2],
}

impl MemoPanel {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let dir = super::state_directory();
        let bytes = dir
            .as_ref()
            .and_then(|d| std::fs::read(d.join(model::FILE_NAME)).ok());
        let draft = bytes.as_deref().and_then(Draft::from_json);
        if bytes.is_some() && draft.is_none() {
            super::keep_unreadable(dir.as_deref(), model::FILE_NAME);
        }
        let area = cx.new(|cx| {
            let mut area = TextArea::new("Write something…  Type [] for a checklist.", window, cx);
            area.set_rules(Rules {
                enter: Some(model::continue_list),
                input: Some(model::checkbox_on_input),
                click: Some(model::toggle_box),
            });
            area.set_text(draft.unwrap_or_default().text, None, cx);
            area
        });
        let edits = cx.subscribe(&area, |panel, area, event: &TextAreaEvent, cx| {
            if matches!(event, TextAreaEvent::Changed) {
                if !area.read(cx).text().is_empty() {
                    panel.cleared = None;
                }
                panel.status = None;
                panel.store(false, cx);
                cx.notify();
            }
        });
        let activation = cx.observe_window_activation(window, |panel, window, cx| {
            if panel.visible && !window.is_window_active() {
                panel.hide_in(window, cx);
            }
        });
        Self {
            dir,
            area,
            page: Page::Memo,
            recent: None,
            open: None,
            cleared: None,
            status: None,
            saving: false,
            visible: false,
            focus: cx.focus_handle(),
            _subscriptions: [edits, activation],
        }
    }

    fn hide_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.visible = false;
        macos::order_out(window);
        self.store(true, cx);
        cx.notify();
    }

    fn go(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        self.page = page;
        self.open = None;
        self.status = None;
        match page {
            Page::Memo => self.focus_memo(window, cx),
            Page::Recent => {
                window.focus(&self.focus);
                self.load_recent(cx);
            }
        }
        cx.notify();
    }

    fn focus_memo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.area.read(cx).focus_handle(cx));
    }

    /// 임시 메모를 파일에 쓴다. `now` 면 바로, 아니면 잠깐 뒤(연달아 바뀌면 마지막 것만).
    fn store(&self, now: bool, cx: &mut Context<Self>) {
        let Some(dir) = self.dir.clone() else {
            return;
        };
        let json = Draft {
            text: self.area.read(cx).text().to_string(),
            updated_ms: now_ms(),
        }
        .to_json();
        let generation = SAVE_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
        let executor = cx.background_executor().clone();
        let task = cx.background_executor().spawn(async move {
            if !now {
                executor
                    .timer(Duration::from_millis(model::SAVE_DELAY_MS))
                    .await;
            }
            write_draft(&dir, &json, generation)
        });
        cx.spawn(async move |panel, cx| {
            if let Err(error) = task.await {
                eprintln!("BeamLink: quick memo not saved: {error}");
                let _ = panel.update(cx, |panel, cx| {
                    panel.status = Some((tr("Couldn't save the memo"), true));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn set_memo(&mut self, text: String, cx: &mut Context<Self>) {
        self.area
            .update(cx, |area, cx| area.set_text(text, None, cx));
        self.store(true, cx);
        cx.notify();
    }

    fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.area.read(cx).text().to_string();
        if text.is_empty() || self.saving {
            return;
        }
        self.cleared = Some(text);
        self.status = Some((tr("Memo cleared"), false));
        self.set_memo(String::new(), cx);
        self.focus_memo(window, cx);
    }

    fn undo_clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.cleared.take() {
            self.status = None;
            self.set_memo(text, cx);
        }
        self.focus_memo(window, cx);
    }

    /*
     * 노트로 저장
     *
     * 변경 전 정책 - ⌃⇧N 이 노트 탭을 열고 그 안의 작은 창에서 쓴 글을 바로 노트에 더했다. 쓰다 만 글은 남지 않았다.
     * 변경 후 정책 - 퀵 메모는 따로 저장돼 있다가 "노트로 저장"(⌘↩)을 누를 때만 전역 범위의 "퀵 메모" 노트에 메모
     *   하나로 더한다. 저장에 성공하고 그 사이 글이 바뀌지 않았으면 패널을 비운다. 실패하면 글을 그대로 두고 알린다.
     * 변경 이유 - 잠깐 쓰고 버릴 글과 남길 글을 사용자가 고르게 한다.
     * 영향 범위 - 퀵 메모 패널. 노트 파일 형식은 그대로다.
     */
    fn save_to_notes(&mut self, cx: &mut Context<Self>) {
        let text = self.area.read(cx).text().to_string();
        if self.page != Page::Memo || self.saving || text.trim().is_empty() {
            return;
        }
        self.saving = true;
        self.status = None;
        let written = text.clone();
        let task = cx.background_executor().spawn(async move {
            crate::ext::deck_api::notes_store().quick_add(notes::Scope::global(), &written)
        });
        cx.spawn(async move |panel, cx| {
            let result = task.await;
            let _ = panel.update(cx, |panel, cx| {
                panel.saving = false;
                match result {
                    Ok(_) => {
                        if panel.area.read(cx).text() == text {
                            panel.cleared = None;
                            panel.set_memo(String::new(), cx);
                        }
                        panel.status = Some((tr("Saved to Notes"), false));
                        crate::ext::host::notes_changed();
                    }
                    Err(error) => {
                        eprintln!("BeamLink: quick memo not added to notes: {}", error.message);
                        panel.status = Some((tr("Couldn't save to Notes"), true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn load_recent(&mut self, cx: &mut Context<Self>) {
        let task = cx.background_executor().spawn(async move {
            crate::ext::deck_api::notes_store()
                .list()
                .iter()
                .filter_map(recent_note)
                .take(model::RECENT_LIMIT)
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |panel, cx| {
            let list = task.await;
            let _ = panel.update(cx, |panel, cx| {
                panel.recent = Some(list);
                cx.notify();
            });
        })
        .detach();
    }

    fn open_note(&mut self, file: String, cx: &mut Context<Self>) {
        let task = cx
            .background_executor()
            .spawn(async move { crate::ext::deck_api::notes_store().load(&file) });
        cx.spawn(async move |panel, cx| {
            let result = task.await;
            let _ = panel.update(cx, |panel, cx| {
                match result {
                    Ok(note) if panel.page == Page::Recent => {
                        panel.status = None;
                        panel.open = Some(note);
                    }
                    Ok(_) => {}
                    Err(_) => {
                        // 그 사이 지워졌거나 옮겨졌다 — 목록을 다시 읽는다.
                        panel.status = Some((tr("Couldn't open the note"), true));
                        panel.load_recent(cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ── 그리기 ─────────────────────────────────────────────────────────

    fn header(&self, colors: &UiColors, sizes: Sizes, cx: &mut Context<Self>) -> AnyElement {
        let tab = |id: &'static str, label: String, page: Page| {
            let active = self.page == page;
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .h(sizes.px(base::CONTROL_MEDIUM))
                .px(sizes.spacing(4))
                .rounded(sizes.px(base::RADIUS_MD))
                .cursor_pointer()
                .when(active, |d| d.bg(colors.surface))
                .when(!active, |d| {
                    d.text_color(colors.fg_muted).hover(|s| s.bg(colors.hover))
                })
                .on_click(cx.listener(move |panel, _, window, cx| panel.go(page, window, cx)))
                .child(label)
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(sizes.spacing(2))
            .h(sizes.px(BAR))
            .px(sizes.spacing(4))
            .border_b_1()
            .border_color(colors.border)
            .child(tab("quick-memo-tab", tr("Quick Memo"), Page::Memo))
            .child(tab(
                "quick-memo-recent-tab",
                tr("Recent Notes"),
                Page::Recent,
            ))
            .child(div().flex_1())
            .child(
                form::button("quick-memo-open-notes", tr("Open Notes"), colors, sizes).on_click(
                    cx.listener(|panel, _, window, cx| {
                        panel.hide_in(window, cx);
                        crate::shell::reveal_notes(cx);
                    }),
                ),
            )
            .into_any_element()
    }

    fn memo_page(
        &self,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pad = sizes.spacing(6);
        // 위아래 막대·안쪽 여백·테두리를 뺀 높이까지 자라고, 넘으면 스크롤한다.
        let height = window.viewport_size().height - sizes.px(BAR) * 2.0 - pad * 2.0 - px(2.0);
        let ink = colors.fg;
        self.area.update(cx, |area, cx| {
            area.set_ink(Some(ink));
            area.set_max_height(Some(height.max(px(40.0))), cx);
        });
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .p(pad)
            .text_size(sizes.px(base::FONT_EMPHASIS))
            .child(div().flex_none().w_full().child(self.area.clone()))
            // 글 아래 빈 곳을 눌러도 글 끝에서 이어 쓴다.
            .child(
                div()
                    .id("quick-memo-rest")
                    .flex_1()
                    .min_h(px(0.0))
                    .cursor(CursorStyle::IBeam)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|panel, _, window, cx| {
                            cx.stop_propagation();
                            window.prevent_default();
                            panel.area.update(cx, |area, cx| {
                                area.move_caret(area.text().len(), cx);
                            });
                            panel.focus_memo(window, cx);
                        }),
                    ),
            )
            .into_any_element()
    }

    fn recent_page(&self, colors: &UiColors, sizes: Sizes, cx: &mut Context<Self>) -> AnyElement {
        let message = |text: String| {
            div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .text_color(colors.fg_muted)
                .child(text)
                .into_any_element()
        };
        let Some(list) = &self.recent else {
            return message(tr("Loading…"));
        };
        if list.is_empty() {
            return message(tr("No notes yet"));
        }
        let rows = list.iter().enumerate().map(|(index, note)| {
            let file = note.file.clone();
            let detail = if note.scope.is_empty() {
                note.stamp.clone()
            } else {
                format!("{} · {}", note.scope, note.stamp)
            };
            div()
                .id(("quick-memo-note", index))
                .flex()
                .flex_none()
                .items_center()
                .gap(sizes.spacing(4))
                .h(sizes.px(base::CONTROL_LARGE))
                .px(sizes.spacing(4))
                .rounded(sizes.px(base::RADIUS_MD))
                .cursor_pointer()
                .hover(|s| s.bg(colors.hover))
                .on_click(cx.listener(move |panel, _, _, cx| panel.open_note(file.clone(), cx)))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .child(note.title.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .max_w(relative(0.5))
                        .truncate()
                        .text_size(sizes.px(base::FONT_FOOTNOTE))
                        .text_color(colors.fg_muted)
                        .child(detail),
                )
        });
        div()
            .id("quick-memo-recent")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .p(sizes.spacing(4))
            .overflow_y_scroll()
            .children(rows)
            .into_any_element()
    }

    fn note_page(&self, note: &notes::Note, colors: &UiColors, sizes: Sizes) -> AnyElement {
        div()
            .id("quick-memo-note-body")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .p(sizes.spacing(6))
            .gap(sizes.spacing(6))
            .overflow_y_scroll()
            .child(
                div()
                    .flex_none()
                    .text_size(sizes.px(base::FONT_HEADLINE))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(note.title.clone()),
            )
            // 최근에 쓴 메모가 위.
            .children(note.entries.iter().rev().map(|entry| {
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .gap(sizes.spacing(2))
                    .child(
                        div()
                            .text_size(sizes.px(base::FONT_FOOTNOTE))
                            .text_color(colors.fg_muted)
                            .child(entry.ts.clone()),
                    )
                    .child(div().w_full().child(entry.text.clone()))
            }))
            .into_any_element()
    }

    fn footer(&self, colors: &UiColors, sizes: Sizes, cx: &mut Context<Self>) -> AnyElement {
        let empty = self.area.read(cx).text().trim().is_empty();
        let bar = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(sizes.spacing(3))
            .h(sizes.px(BAR))
            .px(sizes.spacing(4))
            .border_t_1()
            .border_color(colors.border)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(sizes.px(base::FONT_FOOTNOTE))
                    .text_color(match &self.status {
                        Some((_, true)) => colors.danger,
                        _ => colors.fg_muted,
                    })
                    .children(self.status.as_ref().map(|(text, _)| text.clone())),
            );
        if self.page == Page::Recent {
            return bar
                .when(self.open.is_some(), |bar| {
                    bar.child(
                        form::button("quick-memo-back", tr("Back"), colors, sizes).on_click(
                            cx.listener(|panel, _, _, cx| {
                                panel.open = None;
                                cx.notify();
                            }),
                        ),
                    )
                })
                .into_any_element();
        }
        let bar = if empty && self.cleared.is_some() {
            bar.child(
                form::button("quick-memo-undo", tr("Undo"), colors, sizes)
                    .on_click(cx.listener(|panel, _, window, cx| panel.undo_clear(window, cx))),
            )
        } else if empty {
            bar
        } else {
            bar.child(
                form::button("quick-memo-clear", tr("Clear Memo"), colors, sizes)
                    .on_click(cx.listener(|panel, _, window, cx| panel.clear(window, cx))),
            )
        };
        if empty || self.saving {
            bar.child(form::disabled_button(
                "quick-memo-save",
                tr("Save to Notes"),
                colors,
                sizes,
            ))
        } else {
            bar.child(
                form::primary_button("quick-memo-save", tr("Save to Notes"), colors, sizes)
                    .on_click(cx.listener(|panel, _, window, cx| {
                        panel.save_to_notes(cx);
                        panel.focus_memo(window, cx);
                    })),
            )
        }
        .into_any_element()
    }
}

impl Render for MemoPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (colors, sizes) = look(window, cx);
        sizes.apply(window);
        let header = self.header(&colors, sizes, cx);
        let body = match (&self.page, &self.open) {
            (Page::Memo, _) => self.memo_page(&colors, sizes, window, cx),
            (Page::Recent, Some(note)) => self.note_page(note, &colors, sizes),
            (Page::Recent, None) => self.recent_page(&colors, sizes, cx),
        };
        let footer = self.footer(&colors, sizes, cx);
        div()
            .id("quick-memo")
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|panel, _: &HideQuickMemo, window, cx| {
                panel.hide_in(window, cx);
            }))
            .on_action(cx.listener(|panel, _: &SaveQuickMemo, _, cx| panel.save_to_notes(cx)))
            .flex()
            .flex_col()
            .size_full()
            .bg(colors.bg)
            .border_1()
            .border_color(colors.border)
            .text_color(colors.fg)
            .text_size(sizes.px(base::FONT_BODY))
            .font_family(UI_FONT_FAMILY)
            .line_height(relative(UI_LINE_HEIGHT))
            .child(header)
            .child(body)
            .child(footer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bl-quick-memo-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn store(root: PathBuf) -> notes::Store {
        notes::Store {
            root,
            quick_title: "Quick Memo".into(),
        }
    }

    const STICKIES: &str = r#"{"notes":[
        {"id":"n-a-1","title":"Sticky Notes","text":"guide","createdAt":5,"updatedAt":5},
        {"id":"n-b-2","title":"장보기","text":"☐ 우유\n","project":null,"createdAt":1000,"updatedAt":2000},
        {"id":"n-c-3","title":"","text":"빌드 확인","project":"/p/app","createdAt":1000,"updatedAt":3000}]}"#;

    #[test]
    fn stickies_become_notes_once_and_the_original_is_kept() {
        let dir = temp("move");
        let store = store(dir.join("notes"));
        std::fs::write(dir.join(model::LEGACY_FILE_NAME), STICKIES).unwrap();
        assert!(move_stickies(&dir, &store));
        let global = store.load("global/sticky-n-b-2.md").unwrap();
        assert_eq!(global.title, "장보기");
        assert_eq!(global.entries[0].text, "☐ 우유");
        let project = store.load("proj-app/sticky-n-c-3.md").unwrap();
        assert_eq!(project.title, "빌드 확인");
        assert_eq!(project.scope.key(), "proj:/p/app");
        assert_eq!(store.list().len(), 2, "the untouched guide is not moved");
        assert!(!dir.join(model::LEGACY_FILE_NAME).exists());
        assert_eq!(
            std::fs::read_to_string(dir.join(model::LEGACY_DONE_NAME)).unwrap(),
            STICKIES
        );
        assert!(!move_stickies(&dir, &store), "nothing left to move");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_move_keeps_the_original_and_never_overwrites() {
        let dir = temp("fail");
        std::fs::write(dir.join(model::LEGACY_FILE_NAME), STICKIES).unwrap();
        // 노트 폴더 자리에 파일이 있어 저장할 수 없다.
        std::fs::write(dir.join("notes"), "x").unwrap();
        let store = store(dir.join("notes"));
        assert!(!move_stickies(&dir, &store));
        assert!(dir.join(model::LEGACY_FILE_NAME).exists());
        // 저장할 수 있게 된 뒤 다시 하면 이어서 옮기고, 이미 있는 노트는 그대로 둔다.
        std::fs::remove_file(dir.join("notes")).unwrap();
        std::fs::create_dir_all(dir.join("notes/global")).unwrap();
        std::fs::write(dir.join("notes/global/sticky-n-b-2.md"), "# mine\n").unwrap();
        assert!(move_stickies(&dir, &store));
        assert_eq!(
            std::fs::read_to_string(dir.join("notes/global/sticky-n-b-2.md")).unwrap(),
            "# mine\n"
        );
        assert!(!dir.join(model::LEGACY_FILE_NAME).exists());
        // 읽을 수 없는 파일은 건드리지 않는다.
        std::fs::write(dir.join(model::LEGACY_FILE_NAME), "{broken").unwrap();
        assert!(!move_stickies(&dir, &store));
        assert!(dir.join(model::LEGACY_FILE_NAME).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recent_rows_read_the_note_list() {
        let dir = temp("recent");
        let store = store(dir.clone());
        store.quick_add(notes::Scope::global(), "메모").unwrap();
        let rows: Vec<_> = store.list().iter().filter_map(recent_note).collect();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].file, "global/quick.md");
        assert_eq!(rows[0].title, "Quick Memo");
        assert_eq!(rows[0].scope, "");
        assert_eq!(rows[0].stamp.len(), 16);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_older_save_never_replaces_a_newer_one() {
        let dir = temp("order");
        let first = SAVE_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
        let second = SAVE_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
        write_draft(&dir, "new", second).unwrap();
        write_draft(&dir, "old", first).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join(model::FILE_NAME)).unwrap(),
            "new"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
