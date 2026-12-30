//! AI 사용량: 상태바 배지 + 팝오버. 수집·캐시·계산은 `beamlink-usage`.
//!
//! - 배지: 상태바 오른쪽 `✦ 72%`. 창마다 15초에 한 번 캐시 파일을 읽어 다시 그린다(팝오버가 닫혀 있을 때).
//! - 백그라운드: 앱에 스레드 하나 — 캐시의 주기마다 `background_tick`(추적·가능한 제공자만, 팝오버가 열려 있으면
//!   토큰을 돌리는 제공자는 빼고)으로 캐시를 새로 쓴다.
//! - 팝오버: 배지를 누르면 상태바 위에 연다. 열 때와 고른 주기마다 추적·켠 제공자를 직접 수집하고, 하트비트를
//!   담아 캐시를 쓴다. 설정은 UserDefaults `workspace.aiUsage.*`.
//! - 제공자는 색 바탕 첫 글자로 보이고, 고르기는 칩, 키 지우기 확인은 시스템 알림창.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use beamlink_usage::{
    self as usage, ApiKeys, DisplayMode, PaceStatus, Prefs, RealSys, Row, Snapshot, Sys as _,
    cache, keys,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, Entity, Focusable as _, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Rgba,
    StatefulInteractiveElement as _, Styled as _, Window, div, px,
};

use super::project_sidebar::text_tip;
use super::settings::Store as _;
use super::style::colors::UiColors;
use super::style::metrics::{Sizes, base};
use super::view::WorkspaceView;
use crate::l10n::{tr, trf};
use crate::text_field::{TextField, TextFieldEvent};

const PREF_PREFIX: &str = "workspace.aiUsage.";
const BADGE_POLL: Duration = Duration::from_secs(15);
const WIDTH: f32 = 368.0;
const MAX_HEIGHT: f32 = 520.0;

/// 상태 줄.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Empty,
    Refreshing,
    Cached,
    Updated(String),
    RemoveFailed,
}

/// 키 입력 중.
pub struct KeyEdit {
    pub id: &'static str,
    pub field: Entity<TextField>,
    pub saving: bool,
    pub error: Option<&'static str>,
}

/// 창 하나의 사용량 화면 상태.
#[derive(Default)]
pub struct UsageState {
    pub open: bool,
    pub prefs: Prefs,
    /// 화면용(추적 제공자, 카탈로그 순서).
    pub shown: Vec<Snapshot>,
    /// 마지막 원본 수집 결과(429 때 이전 값 유지용).
    pub raw: Vec<Snapshot>,
    pub status: Option<Status>,
    pub busy: bool,
    pub hidden_open: bool,
    /// (제공자 id, 가린 키).
    pub key_hints: Vec<(String, String)>,
    pub editing: Option<KeyEdit>,
    pub badge: Option<usage::Badge>,
    /// 지역 시간대 오프셋(초) — 그릴 때 프로세스를 부르지 않게 수집 때 구해 둔다.
    pub offset_secs: i32,
    pub started: bool,
    pub timer: Option<gpui::Task<()>>,
}

fn defaults() -> crate::macos::UserDefaults {
    crate::macos::UserDefaults::standard()
}

/// 설정 읽기(카탈로그가 바뀌었으면 새 제공자를 추적 목록에 더해 저장).
pub fn load_prefs() -> Prefs {
    let d = defaults();
    let read = |key: &str| d.string(&format!("{PREF_PREFIX}{key}"));
    let mut write = |key: &str, value: &str| d.set_string(&format!("{PREF_PREFIX}{key}"), value);
    Prefs::from_storage(&read, Some(&mut write))
}

fn save_prefs(prefs: &Prefs) {
    let d = defaults();
    for (key, value) in prefs.to_storage() {
        d.set_string(&format!("{PREF_PREFIX}{key}"), &value);
    }
}

fn key_hints(keys: &ApiKeys) -> Vec<(String, String)> {
    keys::FORM
        .iter()
        .filter_map(|f| keys.get(f.id).map(|k| (f.id.to_string(), keys::mask(k))))
        .collect()
}

fn badge_of(shown: &[Snapshot], prefs: &Prefs) -> Option<usage::Badge> {
    usage::status_badge(
        usage::select_preview(shown, &prefs.pinned),
        prefs.display_mode,
    )
}

static POLLER: AtomicBool = AtomicBool::new(false);

/// 앱에 하나: 캐시 주기마다 백그라운드 한 회. 캐시에 스냅숏이 있으면 바로 한 번.
fn ensure_poller() {
    if POLLER.swap(true, Ordering::SeqCst) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("ai-usage".into())
        .spawn(|| {
            let sys = RealSys::new();
            let mut interval = cache::read(&sys)
                .map_or(usage::prefs::DEFAULT_REFRESH_SECS, |c| c.auto_refresh_secs);
            if cache::read(&sys).is_some_and(|c| !c.snapshots.is_empty())
                && let Some(tick) = usage::background_tick(&sys)
            {
                interval = tick.interval_secs;
            }
            loop {
                std::thread::sleep(Duration::from_secs(u64::from(interval.max(60))));
                if let Some(tick) = usage::background_tick(&sys) {
                    interval = tick.interval_secs;
                }
            }
        });
    if spawned.is_err() {
        POLLER.store(false, Ordering::SeqCst);
    }
}

/// 제공자·수집기 문구(영어 고정)를 앱 언어로. 시각이 붙은 문구는 틀로 바꾼다.
fn message_text(message: &str) -> String {
    for (prefix, key) in [
        ("Rate limited until ", "Rate limited until %@"),
        ("Token refreshed ", "Token refreshed %@"),
        ("Token refresh failed: ", "Token refresh failed: %@"),
    ] {
        if let Some(rest) = message.strip_prefix(prefix) {
            return trf(key, &[rest]);
        }
    }
    if let Some(rest) = message.strip_prefix("Rate limited · showing ")
        && let Some((data, until)) = rest.split_once(" data until ")
    {
        return trf("Rate limited · showing %@ data until %@", &[data, until]);
    }
    tr(message)
}

/// `6/4 13:00`(지역 시각).
fn reset_text(ms: i64, offset: i32) -> String {
    let local = ms + i64::from(offset) * 1000;
    let (_, month, day) = usage::time::civil_from_days(local.div_euclid(86_400_000));
    format!("{month}/{day} {}", usage::time::format_clock(ms, offset))
}

fn rgb(value: u32) -> Hsla {
    Rgba {
        r: ((value >> 16) & 0xff) as f32 / 255.0,
        g: ((value >> 8) & 0xff) as f32 / 255.0,
        b: (value & 0xff) as f32 / 255.0,
        a: 1.0,
    }
    .into()
}

fn accent_of(id: &str) -> Hsla {
    usage::provider(id).map_or(gpui::hsla(0.0, 0.0, 0.5, 1.0), |p| rgb(p.accent))
}

impl WorkspaceView {
    /// 첫 그리기 때 한 번: 배지를 캐시에서 채우고 15초마다 다시 읽는다. 백그라운드 스레드도 띄운다.
    pub(super) fn start_usage(&mut self, cx: &mut Context<Self>) {
        if self.usage.started {
            return;
        }
        self.usage.started = true;
        self.usage.prefs = load_prefs();
        ensure_poller();
        cx.spawn(async move |view, cx| {
            loop {
                let shown = cx
                    .background_executor()
                    .spawn(async { cache::read(&RealSys::new()).map(|c| c.snapshots) })
                    .await;
                let alive = view.update(cx, |view, cx| {
                    if !view.usage.open
                        && let Some(shown) = shown
                    {
                        let badge = badge_of(&shown, &view.usage.prefs);
                        if badge != view.usage.badge {
                            view.usage.badge = badge;
                            cx.notify();
                        }
                    }
                });
                if alive.is_err() {
                    return;
                }
                cx.background_executor().timer(BADGE_POLL).await;
            }
        })
        .detach();
    }

    fn toggle_usage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.usage.open {
            self.close_usage(cx);
            return;
        }
        self.usage.open = true;
        self.usage.prefs = load_prefs();
        self.usage.editing = None;
        let _ = window;
        // 먼저 캐시를 그리고(있으면) 바로 새로 고친다.
        let cached = cache::read(&RealSys::new());
        if let Some(cached) = cached.filter(|c| usage::has_available_usage(&c.snapshots)) {
            self.usage.shown = cached.snapshots.clone();
            if self.usage.raw.is_empty() {
                self.usage.raw = cached.snapshots;
            }
            self.usage.status = Some(Status::Cached);
        } else {
            self.usage.status = Some(Status::Refreshing);
        }
        self.refresh_usage(cx);
        self.arm_usage_timer(cx);
        cx.notify();
    }

    pub(super) fn close_usage(&mut self, cx: &mut Context<Self>) {
        self.usage.open = false;
        self.usage.editing = None;
        self.usage.timer = None;
        cx.notify();
    }

    /// 열려 있는 동안 고른 주기마다 새로 고친다.
    fn arm_usage_timer(&mut self, cx: &mut Context<Self>) {
        let every = Duration::from_secs(u64::from(self.usage.prefs.auto_refresh_secs));
        self.usage.timer = Some(cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor().timer(every).await;
                let open = view.update(cx, |view, cx| {
                    if view.usage.open {
                        view.refresh_usage(cx);
                    }
                    view.usage.open
                });
                if !matches!(open, Ok(true)) {
                    return;
                }
            }
        }));
    }

    /// 추적·켠 제공자를 수집해 화면·캐시·배지를 고친다(백그라운드에서 수집).
    fn refresh_usage(&mut self, cx: &mut Context<Self>) {
        if self.usage.busy {
            return;
        }
        self.usage.busy = true;
        if self.usage.status != Some(Status::Cached) {
            self.usage.status = Some(Status::Refreshing);
        }
        let prefs = self.usage.prefs.clone();
        let previous = self.usage.raw.clone();
        let task = cx.background_executor().spawn(async move {
            let sys = RealSys::new();
            let keys = keys::load(&sys);
            let ids = prefs.collect_ids();
            let fetched = usage::collect(&sys, &keys, Some(&ids));
            let fetched = usage::keep_cached_on_rate_limit(fetched, &previous, &sys);
            let now = sys.now_ms();
            let shown = usage::compose(&fetched, &prefs, now);
            let offset = sys.utc_offset_secs(now);
            if usage::has_available_usage(&shown) {
                let _ = cache::write(&sys, &cache::StatusCache::from_popover(&shown, &prefs, now));
            }
            (fetched, shown, key_hints(&keys), offset, now)
        });
        cx.spawn(async move |view, cx| {
            let (fetched, shown, hints, offset, now) = task.await;
            let _ = view.update(cx, |view, cx| {
                let state = &mut view.usage;
                state.busy = false;
                state.offset_secs = offset;
                state.key_hints = hints;
                let any = usage::has_available_usage(&shown);
                if any {
                    state.raw = fetched;
                }
                // 새 결과에 사용률이 하나도 없고 캐시를 그려 두었으면 화면은 그대로 둔다.
                if any || state.status != Some(Status::Cached) {
                    state.shown = shown;
                }
                state.status = Some(if state.shown.iter().any(|s| s.state.is_available()) {
                    Status::Updated(usage::time::format_clock(now, offset))
                } else {
                    Status::Empty
                });
                state.badge = badge_of(&state.shown, &state.prefs);
                cx.notify();
            });
        })
        .detach();
    }

    fn usage_prefs_changed(&mut self, refresh: bool, cx: &mut Context<Self>) {
        save_prefs(&self.usage.prefs);
        self.usage.badge = badge_of(&self.usage.shown, &self.usage.prefs);
        if refresh {
            self.usage.shown =
                usage::compose(&self.usage.raw, &self.usage.prefs, RealSys::new().now_ms());
            self.refresh_usage(cx);
        } else {
            let prefs = self.usage.prefs.clone();
            let shown = self.usage.shown.clone();
            cx.background_executor()
                .spawn(async move {
                    let sys = RealSys::new();
                    let _ = cache::write(
                        &sys,
                        &cache::StatusCache::from_popover(&shown, &prefs, sys.now_ms()),
                    );
                })
                .detach();
        }
        cx.notify();
    }

    fn toggle_pin(&mut self, id: &str, label: &str, cx: &mut Context<Self>) {
        let value = usage::pin_value(id, label);
        self.usage.prefs.pinned = if self.usage.prefs.pinned == value {
            String::new()
        } else {
            value
        };
        self.usage_prefs_changed(false, cx);
    }

    fn toggle_tracked(&mut self, id: &str, cx: &mut Context<Self>) {
        let tracked = &mut self.usage.prefs.tracked;
        if let Some(at) = tracked.iter().position(|t| t == id) {
            tracked.remove(at);
        } else {
            // 카탈로그 순서를 지킨다.
            tracked.push(id.to_string());
            let order = |t: &String| usage::CATALOG.iter().position(|p| p.id == t).unwrap_or(99);
            tracked.sort_by_key(order);
        }
        self.usage_prefs_changed(true, cx);
    }

    fn edit_key(&mut self, id: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let placeholder = keys::FORM
            .iter()
            .find(|f| f.id == id)
            .map_or("", |f| f.placeholder);
        let field = cx.new(|cx| {
            let mut field = TextField::new(placeholder, window, cx);
            field.set_masked(true, cx);
            field
        });
        cx.subscribe(&field, |view, _, event: &TextFieldEvent, cx| {
            if matches!(event, TextFieldEvent::Submitted) {
                view.save_key(cx);
            }
        })
        .detach();
        window.focus(&field.read(cx).focus_handle(cx));
        self.usage.editing = Some(KeyEdit {
            id,
            field,
            saving: false,
            error: None,
        });
        cx.notify();
    }

    fn save_key(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.usage.editing.as_mut() else {
            return;
        };
        if edit.saving {
            return;
        }
        let value = edit.field.read(cx).text().trim().to_string();
        if value.is_empty() {
            edit.error = Some("Paste a key first.");
            cx.notify();
            return;
        }
        edit.saving = true;
        edit.error = None;
        let id = edit.id;
        let task = cx
            .background_executor()
            .spawn(async move { keys::save(&RealSys::new(), id, &value).is_ok() });
        cx.spawn(async move |view, cx| {
            let ok = task.await;
            let _ = view.update(cx, |view, cx| {
                if ok {
                    view.usage.editing = None;
                    view.refresh_usage(cx);
                } else if let Some(edit) = view.usage.editing.as_mut() {
                    edit.saving = false;
                    edit.error = Some("Couldn't save the key. Try again.");
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn confirm_remove_key(&mut self, id: &'static str, window: &Window, cx: &mut Context<Self>) {
        let label = keys::FORM
            .iter()
            .find(|f| f.id == id)
            .map_or(id, |f| f.label);
        let app = cx.to_async();
        let view = cx.entity().downgrade();
        crate::alerts::remove_usage_key(&tr(label)).show(window, move |choice| {
            if choice != 0 {
                return;
            }
            let _ = view.update(&mut app.clone(), |_, cx| {
                let task = cx
                    .background_executor()
                    .spawn(async move { keys::save(&RealSys::new(), id, "").is_ok() });
                cx.spawn(async move |view, cx| {
                    let ok = task.await;
                    let _ = view.update(cx, |view, cx| {
                        if ok {
                            view.refresh_usage(cx);
                        } else {
                            view.usage.status = Some(Status::RemoveFailed);
                        }
                        cx.notify();
                    });
                })
                .detach();
            });
        });
    }

    /// 상태바 오른쪽 배지(누르면 팝오버).
    pub(super) fn usage_badge(
        &self,
        colors: &UiColors,
        sizes: Sizes,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let text = self.usage.badge.as_ref().map(|b| b.text.clone());
        let accent = self
            .usage
            .badge
            .as_ref()
            .map_or(colors.fg_muted, |b| accent_of(&b.icon));
        div()
            .id("status-ai-usage")
            .flex()
            .items_center()
            .gap(sizes.spacing(1))
            .px(sizes.px(4.0))
            .rounded(sizes.px(base::RADIUS_SM))
            .cursor_pointer()
            .text_size(sizes.px(base::FONT_FOOTNOTE))
            .text_color(colors.fg_muted)
            .when(self.usage.open, |d| d.bg(colors.hover))
            .hover(|d| d.bg(colors.hover))
            .tooltip(text_tip(vec![tr("AI Usage")], colors))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, window, cx| {
                    cx.stop_propagation();
                    view.toggle_usage(window, cx);
                }),
            )
            .child(div().text_color(accent).child("✦"))
            .children(text)
            .into_any_element()
    }

    /// 팝오버 층(열려 있을 때). 바깥을 누르면 닫는다.
    pub(super) fn usage_layer(
        &self,
        colors: &UiColors,
        sizes: Sizes,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.usage.open {
            return None;
        }
        let state = &self.usage;
        let head = div()
            .flex()
            .items_center()
            .gap(sizes.spacing(3))
            .child(
                div()
                    .size(sizes.px(base::CONTROL_MEDIUM))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(sizes.px(base::RADIUS_MD))
                    .bg(colors.accent_soft)
                    .text_color(colors.accent)
                    .child("✦"),
            )
            .child(
                div()
                    .flex_1()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(sizes.px(base::FONT_HEADLINE))
                    .child(tr("AI Usage")),
            )
            .child(
                small_button("usage-refresh", "↻", colors, sizes)
                    .tooltip(text_tip(vec![tr("Refresh")], colors))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, _, _, cx| {
                            cx.stop_propagation();
                            view.refresh_usage(cx);
                        }),
                    ),
            );
        let mode_chips = [
            (DisplayMode::Used, "Used"),
            (DisplayMode::Remaining, "Remaining"),
        ]
        .into_iter()
        .map(|(mode, label)| {
            chip(
                format!("usage-mode-{label}"),
                tr(label),
                state.prefs.display_mode == mode,
                colors,
                sizes,
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _, _, cx| {
                    cx.stop_propagation();
                    view.usage.prefs.display_mode = mode;
                    view.usage_prefs_changed(false, cx);
                }),
            )
        });
        let refresh_chips = [
            (300, "5 min"),
            (900, "15 min"),
            (1800, "30 min"),
            (3600, "1h"),
        ]
        .into_iter()
        .map(|(secs, label)| {
            chip(
                format!("usage-every-{secs}"),
                tr(label),
                state.prefs.auto_refresh_secs == secs,
                colors,
                sizes,
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _, _, cx| {
                    cx.stop_propagation();
                    view.usage.prefs.auto_refresh_secs = secs;
                    view.arm_usage_timer(cx);
                    view.usage_prefs_changed(true, cx);
                }),
            )
        });
        let settings = div()
            .flex()
            .flex_col()
            .gap(sizes.spacing(2))
            .px(sizes.spacing(3))
            .py(sizes.px(10.0))
            .rounded(sizes.px(8.0))
            .border_1()
            .border_color(colors.border)
            .bg(colors.surface.opacity(0.4))
            .child(setting_row(
                tr("Display"),
                mode_chips.collect(),
                colors,
                sizes,
            ))
            .child(setting_row(
                tr("Refresh"),
                refresh_chips.collect(),
                colors,
                sizes,
            ));
        let status_text = match &state.status {
            Some(Status::Empty) | None => tr("No usage data yet."),
            Some(Status::Refreshing) => tr("Refreshing usage data..."),
            Some(Status::Cached) => tr("Loaded cached usage. Refreshing..."),
            Some(Status::Updated(at)) => trf("Updated %@", &[at]),
            Some(Status::RemoveFailed) => tr("Couldn't remove the key. Try again."),
        };
        let status = div()
            .px(sizes.spacing(3))
            .py(sizes.px(6.0))
            .rounded(sizes.px(base::RADIUS_SM))
            .border_l_2()
            .border_color(colors.accent)
            .bg(colors.accent_soft)
            .text_size(sizes.px(base::FONT_FOOTNOTE))
            .child(status_text);
        let mut list = div().flex().flex_col().gap(sizes.spacing(3));
        /*
         * 숨긴 제공자 다시 켜기 (사용자 보고 2026-12-07 "체크 한번 끄면 다시 보이게 할 수가 없다")
         *
         * 변경 전 정책 - "숨긴 제공자 (N)" 펼침 줄이 모든 제공자 카드 아래(긴 목록 맨 끝)에 작은 회색 글씨로
         *   접혀 있어, 끝까지 스크롤해야 보였다.
         * 변경 후 정책 - 같은 펼침 줄을 목록 맨 위에 둔다(배경 있는 줄 + 마우스 올림 표시). 펼치면 숨긴 카드가
         *   바로 아래에 나오고, 체크하면 지금처럼 다시 추적된다.
         * 변경 이유 - 기능은 있었지만 찾을 수 없어 다시 켤 방법이 없는 것처럼 보였다.
         * 영향 범위 - AI 사용량 팝오버의 배치만. 추적 저장값·새로 고침 동작은 그대로.
         */
        let hidden: Vec<_> = usage::CATALOG
            .iter()
            .filter(|p| !state.prefs.is_tracked(p.id))
            .collect();
        if !hidden.is_empty() {
            let open = state.hidden_open;
            list = list.child(
                div()
                    .id("usage-hidden")
                    .flex()
                    .items_center()
                    .gap(sizes.spacing(1))
                    .px(sizes.spacing(3))
                    .py(sizes.spacing(2))
                    .rounded(sizes.px(base::RADIUS_SM))
                    .bg(colors.surface)
                    .hover(|d| d.bg(colors.hover))
                    .cursor_pointer()
                    .text_color(colors.fg_muted)
                    .text_size(sizes.px(base::FONT_FOOTNOTE))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, _, _, cx| {
                            cx.stop_propagation();
                            view.usage.hidden_open = !view.usage.hidden_open;
                            cx.notify();
                        }),
                    )
                    .child(if open { "⌄" } else { "›" })
                    .child(trf("Hidden providers (%@)", &[&hidden.len().to_string()])),
            );
            if open {
                for p in hidden {
                    let snap = Snapshot::unavailable(p, usage::NO_USAGE_DATA, 0);
                    list = list.child(self.usage_card(&snap, true, colors, sizes, cx));
                }
            }
        }
        let tracked: Vec<&Snapshot> = state.shown.iter().collect();
        for snap in &tracked {
            list = list.child(self.usage_card(snap, false, colors, sizes, cx));
        }
        /*
         * AI 사용량 팝오버 헤더 고정·본문 스크롤·패딩 조정 (사용자 요청 2026-12-08)
         *
         * 변경 전 정책 - 팝오버 전체에 `overflow_y_scroll()` 이 걸려 상단 헤더·설정·상태 줄도 함께 스크롤됐다.
         * 변경 후 정책 - 상단 헤더(제목·설정·상태)는 `flex_none()` 으로 고정하고 아래 제공자 목록만 스크롤한다.
         * 변경 이유 - 제공자 목록을 내려 볼 때도 새로고침·표시 모드·상태가 계속 보이게.
         * 영향 범위 - AI 사용량 팝오버 레이아웃과 카드·칩 패딩.
         */
        let fixed_header = div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(sizes.spacing(3))
            .px(sizes.spacing(4))
            .pt(sizes.spacing(4))
            .pb(sizes.spacing(3))
            .border_b_1()
            .border_color(colors.border)
            .child(head)
            .child(settings)
            .child(status);
        let body = div()
            .id("usage-popover-body")
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .px(sizes.spacing(4))
            .py(sizes.spacing(3))
            .child(list);
        let panel = div()
            .id("usage-popover")
            .absolute()
            .right(sizes.px(8.0))
            .bottom(sizes.px(base::STATUS_BAR + 4.0))
            .w(px(WIDTH))
            .max_h(px(MAX_HEIGHT))
            .overflow_hidden()
            .occlude()
            .flex()
            .flex_col()
            .rounded(sizes.px(10.0))
            .border_1()
            .border_color(colors.border)
            .bg(colors.bg)
            .shadow_lg()
            .text_color(colors.fg)
            .text_size(sizes.px(base::FONT_BODY))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(fixed_header)
            .child(body);
        Some(
            div()
                .id("usage-layer")
                .absolute()
                .inset_0()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, _, cx| view.close_usage(cx)),
                )
                .child(crate::ext::host::occluder(&self.ext_slots))
                .child(panel)
                .into_any_element(),
        )
    }

    fn usage_card(
        &self,
        snap: &Snapshot,
        hidden: bool,
        colors: &UiColors,
        sizes: Sizes,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id: &'static str = usage::provider(&snap.id).map_or("", |p| p.id);
        let name = usage::provider(&snap.id).map_or(snap.name.as_str(), |p| p.name);
        let accent = accent_of(&snap.id);
        let chip_text = if hidden {
            tr("Hidden")
        } else if snap.state.is_available() {
            snap.plan_name.clone().unwrap_or_else(|| tr("Live"))
        } else {
            message_text(snap.state.message().unwrap_or(usage::NO_USAGE_DATA))
        };
        let monogram: String = name.chars().next().map(String::from).unwrap_or_default();
        let tracked = self.usage.prefs.is_tracked(id);
        let head = div()
            .flex()
            .items_center()
            .gap(sizes.spacing(3))
            .child(
                div()
                    .size(sizes.px(base::CONTROL_MEDIUM))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .rounded(sizes.px(base::RADIUS_MD))
                    .bg(accent)
                    .text_color(gpui::white())
                    .font_weight(FontWeight::BOLD)
                    .child(monogram),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(name.to_string()),
            )
            .child(
                div()
                    .flex_none()
                    .max_w(px(150.0))
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .px(sizes.spacing(2))
                    .rounded(sizes.px(base::RADIUS_SM))
                    .bg(colors.surface)
                    .text_color(colors.fg_muted)
                    .text_size(sizes.px(base::FONT_CAPTION))
                    .child(chip_text),
            )
            .child(
                small_button(
                    format!("usage-track-{id}"),
                    if tracked { "☑" } else { "☐" },
                    colors,
                    sizes,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, _, cx| {
                        cx.stop_propagation();
                        view.toggle_tracked(id, cx);
                    }),
                ),
            );
        let mut body = div()
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(sizes.spacing(3))
            .p(sizes.spacing(3))
            .child(head);
        if !hidden {
            if let Some(note) = &snap.refresh_message {
                body = body.child(
                    div()
                        .text_size(sizes.px(base::FONT_CAPTION))
                        .text_color(colors.fg_muted)
                        .child(message_text(note)),
                );
            }
            if snap.state.is_available() {
                for (i, row) in snap.rows.iter().enumerate() {
                    if i > 0 {
                        body = body.child(div().h(px(1.0)).bg(colors.border));
                    }
                    body = body.child(self.usage_metric(snap, row, accent, colors, sizes, cx));
                }
            }
            if let Some(form) = keys::FORM.iter().find(|f| f.id == id) {
                body = body.child(self.usage_key_area(snap, form, colors, sizes, cx));
            }
        }
        div()
            .flex()
            .rounded(sizes.px(8.0))
            .overflow_hidden()
            .border_1()
            .border_color(colors.border)
            .bg(colors.surface.opacity(0.35))
            .child(div().w(px(3.0)).flex_none().bg(accent.opacity(0.8)))
            .child(body)
            .into_any_element()
    }

    fn usage_metric(
        &self,
        snap: &Snapshot,
        row: &Row,
        accent: Hsla,
        colors: &UiColors,
        sizes: Sizes,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mode = self.usage.prefs.display_mode;
        let shown = usage::row_display(row, mode);
        let pace = usage::row_pace(row, snap.fetched_at);
        let pin = usage::pin_value(&snap.id, &row.label);
        let pinned = self.usage.prefs.pinned == pin;
        let (pid, label) = (snap.id.clone(), row.label.clone());
        let value = shown.percent_text.as_ref().map(|p| match mode {
            DisplayMode::Used => trf("Used %@", &[p]),
            DisplayMode::Remaining => trf("Remaining %@", &[p]),
        });
        let pace_dot = pace.map(|p| {
            let color = match p.status {
                PaceStatus::Ahead => colors.diff_added,
                PaceStatus::OnTrack => colors.accent,
                PaceStatus::Behind => colors.diff_removed,
            };
            div().size(px(6.0)).rounded_full().bg(color)
        });
        let head = div()
            .flex()
            .items_center()
            .gap(sizes.spacing(2))
            .child(div().child(row.label.clone()))
            .children(pace_dot)
            .child(
                small_button(
                    format!("usage-pin-{}-{}", snap.id, row.label),
                    if pinned { "★" } else { "☆" },
                    colors,
                    sizes,
                )
                .tooltip(text_tip(
                    vec![tr(if pinned {
                        "Unpin from status bar"
                    } else {
                        "Pin to status bar"
                    })],
                    colors,
                ))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, _, cx| {
                        cx.stop_propagation();
                        view.toggle_pin(&pid, &label, cx);
                    }),
                ),
            )
            .child(div().flex_1())
            .children(value.map(|v| div().text_color(colors.fg_muted).child(v)));
        let mut block = div()
            .flex()
            .flex_col()
            .gap(sizes.px(6.0))
            .py(sizes.px(2.0))
            .child(head);
        if let Some(percent) = shown.percent {
            let fill = if shown.critical {
                colors.diff_removed
            } else {
                accent
            };
            block = block.child(
                div()
                    .h(px(6.0))
                    .w_full()
                    .rounded_full()
                    .bg(colors.surface)
                    .child(
                        div()
                            .h_full()
                            .rounded_full()
                            .bg(fill)
                            .w(gpui::relative((percent / 100.0).clamp(0.0, 1.0) as f32)),
                    ),
            );
        }
        let small = |text: String| {
            div()
                .text_size(sizes.px(base::FONT_CAPTION))
                .text_color(colors.fg_muted)
                .child(text)
        };
        if let Some(detail) = shown.detail {
            block = block.child(small(detail));
        }
        if let Some(at) = row.reset_at {
            block = block.child(small(trf(
                "Resets %@",
                &[&reset_text(at, self.usage.offset_secs)],
            )));
        }
        block.into_any_element()
    }

    fn usage_key_area(
        &self,
        snap: &Snapshot,
        form: &'static keys::KeyForm,
        colors: &UiColors,
        sizes: Sizes,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = form.id;
        let small = |text: String| {
            div()
                .text_size(sizes.px(base::FONT_CAPTION))
                .text_color(colors.fg_muted)
                .child(text)
        };
        if let Some(edit) = self.usage.editing.as_ref().filter(|e| e.id == id) {
            let saving = edit.saving;
            return div()
                .flex()
                .flex_col()
                .gap(sizes.spacing(1))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(tr(form.label)),
                )
                .child(
                    div()
                        .px(sizes.spacing(2))
                        .py(sizes.spacing(1))
                        .rounded(sizes.px(base::RADIUS_MD))
                        .border_1()
                        .border_color(colors.border)
                        .on_key_down(cx.listener(|view, e: &gpui::KeyDownEvent, _, cx| {
                            if e.keystroke.key == "escape" {
                                cx.stop_propagation();
                                view.usage.editing = None;
                                cx.notify();
                            }
                        }))
                        .child(edit.field.clone()),
                )
                .child(
                    div()
                        .flex()
                        .gap(sizes.spacing(2))
                        .child(
                            chip(
                                format!("usage-key-save-{id}"),
                                tr(if saving { "Saving…" } else { "Save" }),
                                true,
                                colors,
                                sizes,
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|view, _, _, cx| {
                                    cx.stop_propagation();
                                    view.save_key(cx);
                                }),
                            ),
                        )
                        .child(
                            chip(
                                format!("usage-key-cancel-{id}"),
                                tr("Cancel"),
                                false,
                                colors,
                                sizes,
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|view, _, _, cx| {
                                    cx.stop_propagation();
                                    view.usage.editing = None;
                                    cx.notify();
                                }),
                            ),
                        ),
                )
                .children(
                    edit.error
                        .map(|e| div().text_color(colors.danger).child(tr(e))),
                )
                .child(small(trf(
                    "🔒 Saved only on this Mac in an owner-only file and sent only to %@ to read usage.",
                    &[form.host],
                )))
                .into_any_element();
        }
        if let Some((_, hint)) = self.usage.key_hints.iter().find(|(k, _)| k == id) {
            return div()
                .flex()
                .items_center()
                .gap(sizes.spacing(2))
                .child(small(trf("🔒 Saved locally %@", &[hint])))
                .child(div().flex_1())
                .child(
                    chip(
                        format!("usage-key-change-{id}"),
                        tr("Change"),
                        false,
                        colors,
                        sizes,
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _, window, cx| {
                            cx.stop_propagation();
                            view.edit_key(id, window, cx);
                        }),
                    ),
                )
                .child(
                    chip(
                        format!("usage-key-remove-{id}"),
                        tr("Remove"),
                        false,
                        colors,
                        sizes,
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _, window, cx| {
                            cx.stop_propagation();
                            view.confirm_remove_key(id, window, cx);
                        }),
                    ),
                )
                .into_any_element();
        }
        if snap.api_key_missing {
            return div()
                .flex()
                .flex_col()
                .gap(sizes.spacing(1))
                .child(
                    chip(
                        format!("usage-key-add-{id}"),
                        trf("Add %@", &[&tr(form.label)]),
                        true,
                        colors,
                        sizes,
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _, window, cx| {
                            cx.stop_propagation();
                            view.edit_key(id, window, cx);
                        }),
                    ),
                )
                .child(small(tr("Stays on this Mac — never synced or shared.")))
                .into_any_element();
        }
        div().into_any_element()
    }
}

fn small_button(
    id: impl Into<gpui::SharedString>,
    text: &'static str,
    colors: &UiColors,
    sizes: Sizes,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(gpui::ElementId::Name(id.into()))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(sizes.px(base::CONTROL_SMALL))
        .rounded(sizes.px(base::RADIUS_SM))
        .cursor_pointer()
        .text_color(colors.fg_muted)
        .hover(|d| d.bg(colors.hover))
        .child(text)
}

fn chip(
    id: impl Into<gpui::SharedString>,
    text: String,
    on: bool,
    colors: &UiColors,
    sizes: Sizes,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(gpui::ElementId::Name(id.into()))
        .px(sizes.px(8.0))
        .py(sizes.px(3.0))
        .rounded(sizes.px(base::RADIUS_SM))
        .cursor_pointer()
        .text_size(sizes.px(base::FONT_FOOTNOTE))
        .border_1()
        .border_color(if on { colors.accent } else { colors.border })
        .when(on, |d| d.bg(colors.accent_soft).text_color(colors.accent))
        .hover(|d| d.bg(colors.hover))
        .child(text)
}

fn setting_row(
    label: String,
    chips: Vec<gpui::Stateful<gpui::Div>>,
    colors: &UiColors,
    sizes: Sizes,
) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(sizes.spacing(2))
        .child(
            div()
                .w(px(64.0))
                .text_size(sizes.px(base::FONT_FOOTNOTE))
                .text_color(colors.fg_muted)
                .child(label),
        )
        .children(chips)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_with_times_keep_their_time() {
        assert!(message_text("Rate limited until 13:05").contains("13:05"));
        assert!(message_text("Rate limited · showing 12:00 data until 13:05").contains("12:00"));
        assert_eq!(reset_text(0, 9 * 3600), "1/1 09:00");
    }
}
