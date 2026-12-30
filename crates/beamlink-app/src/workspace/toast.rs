//! 워크스페이스 토스트와 팁. 일정·순환은 [`super::model::tips`].
//!
//! - 알림 토스트: 창 위쪽 가운데(위 40), 알약 모양, 3초 뒤 저절로 닫힘. 하나만(새것이 바꿔 낌).
//! - 팁 카드: 오른쪽 아래(오른쪽 12·상태바 위 12), 폭 300, 머리 "BEAMLINK TIP" + 본문 + "Don't Show Tips"·
//!   "Got It". 30초 뒤 저절로 숨고, 포인터가 올라가 있는 동안은 멈췄다가 떠나면 다시 30초.
//!   "Don't Show Tips" 는 설정(workspace.tipsVisible)을 끄고 안내 토스트를 띄운다.
//! - 나타나는 애니메이션은 없다.
//! - 시험용: UserDefaults `workspace.tipsFirstDelaySeconds`(양수)가 있으면 첫 팁까지의 10분 대신 그 초.

use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, Window, div, px,
};

use super::model::tips::{
    FIRST_DELAY, NOTICE_FOR, SHOW_FOR, TIPS, TipDecision, TipRotation, decide,
};
use super::style::colors::UiColors;
use super::style::elevation::Elevation;
use super::style::metrics::{Sizes, base};
use super::view::{WorkspaceView, glyph};
use crate::l10n::tr;

/// 시험용 첫 팁 지연(초).
pub const TIPS_FIRST_DELAY_KEY: &str = "workspace.tipsFirstDelaySeconds";
const NOTICE_TOP: f32 = 40.0;
const TIP_WIDTH: f32 = 300.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub message: String,
    pub body: Option<String>,
    generation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShownTip {
    pub index: usize,
    generation: u64,
    hovered: bool,
}

/// 문제 배너 종류. 오류가 설정 경고보다 먼저 보인다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProblemKind {
    /// 방금 한 일이 실패했다(세션 만들기·화면 열기).
    Error,
    /// 설정·테마 파일을 읽지 못했다.
    Warning,
}

/// 닫을 때까지 남는 문제 배너 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub kind: ProblemKind,
    pub message: String,
    pub body: Option<String>,
}

/// 팁·토스트 상태(뷰가 하나 갖는다).
#[derive(Debug)]
pub struct Toasts {
    pub notice: Option<Notice>,
    pub tip: Option<ShownTip>,
    /// 종류별 마지막 문제(오류, 경고).
    error: Option<Problem>,
    warning: Option<Problem>,
    /// 사용자가 닫은 문제 — 같은 내용이면 다시 띄우지 않는다.
    dismissed: Vec<Problem>,
    rotation: TipRotation,
    started: bool,
    generation: u64,
}

impl Default for Toasts {
    fn default() -> Self {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos().into());
        Self {
            notice: None,
            tip: None,
            error: None,
            warning: None,
            dismissed: Vec::new(),
            rotation: TipRotation::new(seed),
            started: false,
            generation: 0,
        }
    }
}

impl Toasts {
    fn next_generation(&mut self) -> u64 {
        self.generation += 1;
        self.generation
    }

    /// 문제를 알린다(같은 종류의 이전 것을 바꿔 낀다). 경고는 닫았던 것과 같으면 무시한다 — 오류는
    /// 다시 시도해 또 실패한 것이므로 늘 보인다.
    pub fn report(&mut self, problem: Problem) {
        if problem.kind == ProblemKind::Warning && self.dismissed.contains(&problem) {
            return;
        }
        match problem.kind {
            ProblemKind::Error => self.error = Some(problem),
            ProblemKind::Warning => self.warning = Some(problem),
        }
    }

    /// 지금 보일 문제: 오류가 먼저, 없으면 경고.
    pub fn problem(&self) -> Option<&Problem> {
        self.error.as_ref().or(self.warning.as_ref())
    }

    /// 보이는 문제를 닫는다. 같은 내용은 다시 띄우지 않는다.
    pub fn dismiss_problem(&mut self) {
        let Some(problem) = self.problem().cloned() else {
            return;
        };
        match problem.kind {
            ProblemKind::Error => self.error = None,
            ProblemKind::Warning => self.warning = None,
        }
        self.dismissed.push(problem);
    }
}

fn first_delay() -> Duration {
    crate::macos::UserDefaults::standard()
        .double(TIPS_FIRST_DELAY_KEY)
        .filter(|s| s.is_finite() && *s > 0.0)
        .map_or(FIRST_DELAY, Duration::from_secs_f64)
}

impl WorkspaceView {
    /*
     * 실패 알림 (배너)
     *
     * 변경 전 정책 - 세션 만들기·화면 열기 실패도 안내 토스트(초록 체크)로 3초 떴다 사라졌다.
     * 변경 후 정책 - 실패는 위쪽 가운데 문제 배너(빨간 아이콘·테두리)로 띄우고 사용자가 × 로 닫을 때까지
     *   남는다(새 실패는 바꿔 낀다). 테마 파일 문제는 경고 배너(주황), 닫으면 같은 내용은 다시 안 띄운다.
     * 변경 이유 - 실패를 성공 모양으로 잠깐 보여 놓치기 쉬웠다. 실패는 문제 배너로 보인다.
     * 영향 범위 - 세션 만들기 실패(런타임 끊김·런타임 오류), 화면 열기 실패 알림, 창을 열 때 테마 문제.
     */
    pub(super) fn report_problem(
        &mut self,
        kind: ProblemKind,
        message: String,
        body: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.toasts.report(Problem {
            kind,
            message,
            body,
        });
        cx.notify();
    }

    /// 문제 배너: 종류 아이콘 + 문구(3줄까지) + 본문(최대 120, 스크롤) + 닫기 ×.
    fn problem_banner(
        &self,
        problem: &Problem,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (symbol, color) = match problem.kind {
            ProblemKind::Error => ("xmark.octagon.fill", colors.danger),
            ProblemKind::Warning => ("exclamationmark.triangle.fill", colors.warning),
        };
        let close = div()
            .id("problem-dismiss")
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(sizes.px(base::CONTROL_SMALL))
            .rounded(sizes.px(base::RADIUS_SM))
            .cursor_pointer()
            .hover(|s| s.bg(colors.hover))
            .tooltip(super::project_sidebar::text_tip(
                vec![tr("Dismiss")],
                colors,
            ))
            .on_click(cx.listener(|view, _, _, cx| {
                cx.stop_propagation();
                view.toasts.dismiss_problem();
                cx.notify();
            }))
            .child(glyph(
                "xmark",
                f32::from(sizes.px(base::ICON_SM)),
                colors.fg_muted,
                window,
            ));
        div()
            .id("problem-banner")
            .flex()
            .items_start()
            .gap(sizes.spacing(3))
            .max_w_full()
            .px(sizes.px(14.0))
            .py(sizes.spacing(4))
            .rounded(sizes.px(base::RADIUS_LG))
            .bg(colors.bg)
            .border_1()
            .border_color(color)
            .shadow(Elevation::Floating.shadows(colors.bg))
            .occlude()
            .child(glyph(
                symbol,
                f32::from(sizes.px(base::FONT_BODY)),
                color,
                window,
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w(px(0.0))
                    .max_w(sizes.px(420.0))
                    .child(
                        div()
                            .text_size(sizes.px(base::FONT_BODY))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colors.fg)
                            .line_clamp(3)
                            .child(problem.message.replace(['\r', '\n'], " ")),
                    )
                    .children(problem.body.clone().map(|body| {
                        div()
                            .id("problem-body")
                            .mt(sizes.spacing(1))
                            .max_h(sizes.px(120.0))
                            .overflow_y_scroll()
                            .text_size(sizes.px(base::FONT_FOOTNOTE))
                            .text_color(colors.fg_muted)
                            .child(body)
                    })),
            )
            .child(close)
            .into_any_element()
    }

    /// 위쪽 가운데 알림(3초).
    pub(super) fn show_notice(
        &mut self,
        message: String,
        body: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let generation = self.toasts.next_generation();
        self.toasts.notice = Some(Notice {
            message,
            body,
            generation,
        });
        cx.spawn(async move |view, cx| {
            cx.background_executor().timer(NOTICE_FOR).await;
            let _ = view.update(cx, |view, cx| {
                if view
                    .toasts
                    .notice
                    .as_ref()
                    .is_some_and(|n| n.generation == generation)
                {
                    view.toasts.notice = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// 창이 처음 그려질 때 한 번: 팁 일정을 돌린다(창이 닫히면 끝난다).
    pub(super) fn start_tips(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.toasts.started {
            return;
        }
        self.toasts.started = true;
        // 읽지 못한 테마 파일은 창을 열 때 경고 배너로 한 번.
        if !self.catalog.problems.is_empty() {
            let body = self.catalog.problems.join("\n");
            self.report_problem(
                ProblemKind::Warning,
                tr("Some themes couldn't be loaded"),
                Some(body),
                cx,
            );
        }
        cx.spawn_in(window, async move |view, cx| {
            cx.background_executor().timer(first_delay()).await;
            loop {
                let Ok(decision) = view.update_in(cx, |view, window, cx| {
                    let blocked = view.dialog.is_some()
                        || view.context_menu.is_some()
                        || view.toasts.tip.is_some()
                        || !window.is_window_active();
                    let decision = decide(view.settings.tips_visible, blocked);
                    if decision == TipDecision::Show {
                        view.show_tip(cx);
                    }
                    decision
                }) else {
                    break;
                };
                cx.background_executor().timer(decision.next_check()).await;
            }
        })
        .detach();
    }

    fn show_tip(&mut self, cx: &mut Context<Self>) {
        let index = self.toasts.rotation.take();
        let generation = self.toasts.next_generation();
        self.toasts.tip = Some(ShownTip {
            index,
            generation,
            hovered: false,
        });
        self.schedule_tip_hide(generation, cx);
        cx.notify();
    }

    fn schedule_tip_hide(&mut self, generation: u64, cx: &mut Context<Self>) {
        cx.spawn(async move |view, cx| {
            cx.background_executor().timer(SHOW_FOR).await;
            let _ = view.update(cx, |view, cx| {
                if view
                    .toasts
                    .tip
                    .is_some_and(|t| t.generation == generation && !t.hovered)
                {
                    view.toasts.tip = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn tip_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) {
        let Some(tip) = self.toasts.tip else { return };
        if tip.hovered == hovered {
            return;
        }
        if hovered {
            self.toasts.tip = Some(ShownTip {
                hovered: true,
                ..tip
            });
        } else {
            // 떠나면 다시 30초.
            let generation = self.toasts.next_generation();
            self.toasts.tip = Some(ShownTip {
                hovered: false,
                generation,
                ..tip
            });
            self.schedule_tip_hide(generation, cx);
        }
    }

    fn hide_tip(&mut self, cx: &mut Context<Self>) {
        if self.toasts.tip.take().is_some() {
            cx.notify();
        }
    }

    fn turn_tips_off(&mut self, cx: &mut Context<Self>) {
        self.save_tips_visible(false, cx);
        self.hide_tip(cx);
        self.show_notice(
            tr("Tips turned off"),
            Some(tr("Turn them back on in Workspace Settings › Appearance.")),
            cx,
        );
    }

    fn tip_button(
        id: &'static str,
        label: String,
        primary: bool,
        colors: &UiColors,
        sizes: Sizes,
        cx: &mut Context<Self>,
        on_press: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        div()
            .id(id)
            .px(sizes.spacing(4))
            .py(sizes.spacing(1))
            .rounded(sizes.px(base::RADIUS_SM))
            .text_size(sizes.px(base::FONT_BODY))
            .cursor_pointer()
            .when(primary, |b| {
                b.bg(colors.accent).text_color(colors.on_accent)
            })
            .when(!primary, |b| {
                b.border_1()
                    .border_color(colors.border)
                    .hover(|s| s.bg(colors.hover))
            })
            .on_click(cx.listener(move |view, _, _, cx| on_press(view, cx)))
            .child(label)
            .into_any_element()
    }

    /// 알림 토스트와 팁 카드(맨 위 층 바로 아래).
    pub(super) fn toast_layer(
        &self,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out = Vec::new();
        // 위쪽 가운데 묶음: 문제 배너가 위, 안내 토스트가 그 아래.
        let problem = self
            .toasts
            .problem()
            .map(|p| self.problem_banner(p, colors, sizes, window, cx));
        let notice = self.toasts.notice.as_ref().map(|notice| {
            div()
                .id("notice-toast")
                .flex()
                .items_center()
                .gap(sizes.spacing(3))
                .px(sizes.px(14.0))
                .py(sizes.spacing(4))
                .max_w(sizes.px(360.0 + 60.0))
                .rounded_full()
                .bg(colors.bg)
                .border_1()
                .border_color(colors.border)
                .shadow(Elevation::Floating.shadows(colors.bg))
                .child(glyph(
                    "checkmark.circle.fill",
                    f32::from(sizes.px(base::FONT_BODY)),
                    colors.diff_added,
                    window,
                ))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w(px(0.0))
                        .child(
                            div()
                                .text_size(sizes.px(base::FONT_BODY))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(colors.fg)
                                .truncate()
                                .child(notice.message.clone()),
                        )
                        .children(notice.body.clone().map(|body| {
                            div()
                                .text_size(sizes.px(base::FONT_FOOTNOTE))
                                .text_color(colors.fg_muted)
                                .child(body)
                        })),
                )
                // 웹 표면 위에 뜨면 그 자리만 웹뷰를 뚫는다.
                .child(crate::ext::host::cutout())
                .into_any_element()
        });
        let problem = problem.map(|banner| {
            div()
                .child(banner)
                .child(crate::ext::host::cutout())
                .into_any_element()
        });
        if problem.is_some() || notice.is_some() {
            out.push(
                div()
                    .absolute()
                    .top(sizes.px(NOTICE_TOP))
                    .left_0()
                    .right_0()
                    .px(sizes.spacing(7))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(sizes.spacing(3))
                    .children(problem)
                    .children(notice)
                    .into_any_element(),
            );
        }
        if let Some(tip) = self.toasts.tip {
            let status = if self.settings.status_bar_visible {
                f32::from(sizes.px(base::STATUS_BAR))
            } else {
                0.0
            };
            out.push(
                div()
                    .id("tip-card")
                    .absolute()
                    .right(sizes.spacing(6))
                    .bottom(px(status) + sizes.spacing(6))
                    .w(sizes.px(TIP_WIDTH))
                    .flex()
                    .flex_col()
                    .gap(sizes.spacing(5))
                    .p(sizes.spacing(7))
                    .rounded(sizes.px(base::RADIUS_LG))
                    .bg(colors.raised())
                    .border_1()
                    .border_color(colors.border)
                    .shadow(Elevation::Floating.shadows(colors.bg))
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_hover(cx.listener(|view, hovered: &bool, _, cx| {
                        view.tip_hovered(*hovered, cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(sizes.spacing(3))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(sizes.px(base::CONTROL_SMALL))
                                    .rounded(sizes.px(base::RADIUS_MD))
                                    .bg(colors.accent_soft)
                                    .child(glyph(
                                        "lightbulb",
                                        f32::from(sizes.px(base::ICON_XS)),
                                        colors.accent,
                                        window,
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(sizes.px(base::FONT_CAPTION))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(colors.accent)
                                    .child(tr("BEAMLINK TIP")),
                            ),
                    )
                    .child(
                        div()
                            .text_size(sizes.px(base::FONT_BODY))
                            .text_color(colors.fg)
                            .child(tr(TIPS[tip.index % TIPS.len()])),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .justify_end()
                            .gap(sizes.spacing(3))
                            .child(Self::tip_button(
                                "tip-off",
                                tr("Don't Show Tips"),
                                false,
                                colors,
                                sizes,
                                cx,
                                |view, cx| view.turn_tips_off(cx),
                            ))
                            .child(Self::tip_button(
                                "tip-ok",
                                tr("Got It"),
                                true,
                                colors,
                                sizes,
                                cx,
                                |view, cx| view.hide_tip(cx),
                            )),
                    )
                    .child(crate::ext::host::cutout())
                    .into_any_element(),
            );
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn problem(kind: ProblemKind, message: &str) -> Problem {
        Problem {
            kind,
            message: message.into(),
            body: None,
        }
    }

    #[test]
    fn errors_come_first_and_stay_until_dismissed() {
        let mut toasts = Toasts::default();
        assert!(toasts.problem().is_none());
        toasts.report(problem(ProblemKind::Warning, "themes"));
        toasts.report(problem(ProblemKind::Error, "create"));
        assert_eq!(toasts.problem().unwrap().message, "create", "error first");
        toasts.report(problem(ProblemKind::Error, "create again"));
        assert_eq!(
            toasts.problem().unwrap().message,
            "create again",
            "a new error replaces"
        );
        toasts.dismiss_problem();
        assert_eq!(
            toasts.problem().unwrap().message,
            "themes",
            "warning behind it"
        );
        // 같은 실패를 다시 하면 또 보인다.
        toasts.report(problem(ProblemKind::Error, "create again"));
        assert_eq!(toasts.problem().unwrap().kind, ProblemKind::Error);
    }

    #[test]
    fn a_dismissed_warning_does_not_come_back_unless_it_changes() {
        let mut toasts = Toasts::default();
        toasts.report(problem(ProblemKind::Warning, "themes"));
        toasts.dismiss_problem();
        assert!(toasts.problem().is_none());
        toasts.report(problem(ProblemKind::Warning, "themes"));
        assert!(toasts.problem().is_none(), "same warning stays dismissed");
        toasts.report(problem(ProblemKind::Warning, "other themes"));
        assert_eq!(toasts.problem().unwrap().message, "other themes");
        // 닫을 것이 없으면 아무 일도 없다.
        let mut empty = Toasts::default();
        empty.dismiss_problem();
        assert!(empty.problem().is_none());
    }
}
