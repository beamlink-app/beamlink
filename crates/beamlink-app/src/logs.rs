//! 로그 페이지: 필터 줄 · 입력 지연 행 · 최신이 위인 로그 목록 · 복사 토스트.
//!
//! 로그와 지연 통계는 `HostState`에서 읽는다. Clear 는 메뉴와 같은 action 을 보낸다 — 실제 지우기는
//! 컨트롤러가 한 곳에서 붙인다.

use std::time::Duration;

use gpui::{
    AppContext, Context, Entity, FontWeight, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, ParentElement, Pixels, Point, Render, ScrollHandle, StatefulInteractiveElement,
    Styled, Window, div, point, px,
};

use crate::form::{self, Look};
use crate::host_state::{HostState, LatencyGrade, LogEntry, LogLevel};
use crate::l10n::{tr, trf};
use crate::menus;
use crate::pages;
use crate::text_field::{TextField, TextFieldEvent};
use crate::workspace::style::metrics::base;
use crate::workspace::view::glyph;

/// 복사 토스트 표시 시간.
const TOAST_DURATION: Duration = Duration::from_millis(1200);
/// 검색 칸 폭(좁으면 줄어든다).
const SEARCH_W: f32 = 260.0;

pub struct LogsPage {
    filter: Entity<TextField>,
    level: Option<LogLevel>,
    toast_visible: bool,
    /// 토스트 타이머 세대 — 마지막 복사의 타이머만 토스트를 닫는다.
    toast_generation: u64,
    scroll: ScrollHandle,
    /// 마지막으로 본 로그 수 — 늘면 목록을 맨 위(최신)로 올린다.
    seen_logs: usize,
    /// 워크스페이스 설정 탭이 그릴 때마다 주는 색·크기.
    look: Look,
}

impl LogsPage {
    /// 설정 탭이 이 페이지를 그리기 직전에 부른다(같은 그리기에서 바로 쓰인다).
    pub fn set_look(&mut self, look: Look) {
        self.look = look;
    }

    pub fn new(look: Look, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| TextField::new("Filter", window, cx));
        // 조합 중 글자도 바로 필터에 반영한다.
        cx.subscribe(&filter, |_, _, event: &TextFieldEvent, cx| {
            if *event == TextFieldEvent::Changed {
                cx.notify();
            }
        })
        .detach();
        cx.observe_global::<HostState>(|_, cx| cx.notify()).detach();
        Self {
            filter,
            level: None,
            toast_visible: false,
            toast_generation: 0,
            scroll: ScrollHandle::new(),
            seen_logs: 0,
            look,
        }
    }

    fn show_toast(&mut self, cx: &mut Context<Self>) {
        self.toast_visible = true;
        self.toast_generation += 1;
        let generation = self.toast_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TOAST_DURATION).await;
            this.update(cx, |this, cx| {
                if this.toast_generation == generation {
                    this.toast_visible = false;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// 레벨 피커: "All levels" / 구분선 / INFO…OK.
    fn open_level_picker(
        &mut self,
        look: &Look,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut options = vec![Some((tr("All levels"), self.level.is_none())), None];
        options.extend(
            LogLevel::ALL
                .iter()
                .map(|level| Some((level.raw().to_string(), self.level == Some(*level)))),
        );
        let this = cx.entity().downgrade();
        form::open_picker(look, window, cx, options, at, move |row, cx| {
            this.update(cx, |this, cx| {
                this.level = level_for_row(row);
                cx.notify();
            })
            .ok();
        });
    }
}

/// 피커 행 번호 → 레벨(0 = 전체, 1 = 구분선).
fn level_for_row(row: usize) -> Option<LogLevel> {
    row.checked_sub(2)
        .and_then(|index| LogLevel::ALL.get(index).copied())
}

/// 메시지 대소문자 무시 부분일치 AND 레벨 일치.
fn matches(entry: &LogEntry, needle_lower: &str, level: Option<LogLevel>) -> bool {
    let text = needle_lower.is_empty() || entry.message.to_lowercase().contains(needle_lower);
    text && level.is_none_or(|level| entry.level == level)
}

/*
 * 로그 화면 구성
 *
 * 변경 전 정책 - 흰 검색 칸과 띠, 작은 필터 바, 진단 내보내기 버튼을 고정 색으로 그렸다.
 * 변경 후 정책 - 다른 분류와 같은 머리 제목 아래, 같은 선택 칸·버튼·입력 칸으로 필터 줄을, 설정 행으로 입력 지연을
 *   그린다. 목록만 따로 스크롤한다. 진단 내보내기 버튼은 없다.
 * 변경 이유 - 같은 설정 탭의 다른 분류와 바탕·글자·간격이 달랐고, 내보내기는 파일을 쓰지 않았다.
 * 영향 범위 - 이 화면의 모양과 그 버튼 하나. 필터·레벨·지우기·줄 복사 동작은 그대로.
 */
impl Render for LogsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = self.look.clone();
        let (colors, sizes) = (&look.colors, look.sizes);
        self.filter
            .update(cx, |field, _| field.set_ink(Some(colors.fg.into())));
        let log_count = cx.global::<HostState>().logs.len();
        if log_count > self.seen_logs {
            // 새 로그: 최신(맨 위)으로 올린다.
            self.scroll.set_offset(point(px(0.), px(0.)));
        }
        self.seen_logs = log_count;
        let needle = self.filter.read(cx).text().to_lowercase();
        let state = cx.global::<HostState>();
        let latency = state.latency;
        let entries: Vec<LogEntry> = state
            .logs
            .iter()
            .rev()
            .filter(|entry| matches(entry, &needle, self.level))
            .cloned()
            .collect();

        let search = form::field_box(
            div()
                .flex()
                .flex_1()
                .min_w(px(0.))
                .items_center()
                .gap(sizes.px(6.))
                .child(glyph(
                    "magnifyingglass",
                    f32::from(sizes.px(base::ICON_SM)),
                    colors.fg_muted,
                    window,
                ))
                .child(div().flex_1().min_w(px(0.)).child(self.filter.clone())),
            colors,
            sizes,
        )
        .w(sizes.px(SEARCH_W));
        // 레벨 이름은 번역하지 않는다. "All levels" 만 지역화.
        let level_label = self
            .level
            .map_or_else(|| tr("All levels"), |level| level.raw().to_string());
        let level_picker = {
            let look = look.clone();
            form::dropdown("log-level", level_label, colors, sizes, window).on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_level_picker(&look, event.position, window, cx);
                }),
            )
        };
        let filter_bar = div()
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .gap(sizes.px(8.))
            .pb(sizes.px(form::ROW_PAD))
            .border_b_1()
            .border_color(colors.border)
            .child(search)
            .child(level_picker)
            .child(div().flex_grow())
            .child(form::value(
                trf("%lld entries", &[&log_count.to_string()]),
                colors,
                sizes,
            ))
            .child(
                form::button("log-clear", tr("Clear"), colors, sizes).on_click(|_, window, cx| {
                    window.dispatch_action(Box::new(menus::ClearLog), cx);
                }),
            );

        let grade_dot = latency.grade().map(|grade| {
            form::dot(
                match grade {
                    LatencyGrade::Good => colors.diff_added,
                    LatencyGrade::Noticeable => colors.warning,
                    LatencyGrade::Slow => colors.danger,
                },
                sizes,
            )
        });
        let latency_row = look.row(
            tr("Input latency"),
            None,
            div()
                .flex()
                .items_center()
                .gap(sizes.px(8.))
                .child(form::value(latency.summary(), colors, sizes))
                .children(grade_dot),
        );

        let rows = entries.iter().map(|entry| {
            pages::log_line(entry, &look, 3).on_click(cx.listener(|this, _, _, cx| {
                this.show_toast(cx);
            }))
        });
        let list = div()
            .id("log-list")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .py(sizes.px(6.))
            .flex()
            .flex_col()
            .children(rows);

        let toast = self.toast_visible.then(|| {
            div()
                .absolute()
                .top_0()
                .right_0()
                .px(sizes.px(10.))
                .py(sizes.px(6.))
                .rounded(sizes.px(base::RADIUS_LG))
                .bg(colors.fg)
                .text_color(colors.bg)
                .text_size(sizes.px(base::FONT_FOOTNOTE))
                .font_weight(FontWeight::SEMIBOLD)
                .child(tr("Copied"))
        });

        // 제목·좌우 여백은 설정 탭이 둔다.
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .size_full()
            .text_color(colors.fg)
            .child(filter_bar)
            .child(div().flex_none().child(latency_row))
            .child(list)
            .children(toast)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(level: LogLevel, message: &str) -> LogEntry {
        LogEntry {
            id: 1,
            time: "00:00:00.000".into(),
            level,
            message: message.into(),
        }
    }

    #[test]
    fn filter_is_case_insensitive_and_level_matches() {
        let warn = entry(LogLevel::Warning, "Phone 연결 끊김");
        assert!(matches(&warn, "", None));
        assert!(matches(&warn, "phone", None));
        assert!(matches(&warn, "연결", Some(LogLevel::Warning)));
        assert!(!matches(&warn, "연결", Some(LogLevel::Error)));
        assert!(!matches(&warn, "mac", None));
    }

    #[test]
    fn picker_rows_map_to_levels() {
        assert_eq!(level_for_row(0), None);
        assert_eq!(level_for_row(1), None);
        assert_eq!(level_for_row(2), Some(LogLevel::Info));
        assert_eq!(level_for_row(6), Some(LogLevel::Success));
        assert_eq!(level_for_row(7), None);
    }
}
