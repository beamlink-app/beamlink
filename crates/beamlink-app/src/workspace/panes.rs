//! 탭 내용: 분할 배치·페인 머리줄·흐림·확대 틀.
//!
//! - 분할: 비율대로 나누고 1px 경계선. (끌어서 크기 바꾸기는 다음 단위.)
//! - 페인 머리줄: 높이 32, 13pt, 왼쪽 글리프 + 제목, 오른쪽 동작(오른쪽 분할·아래 분할·확대·닫기,
//!   20pt)은 포커스 페인이나 hover 때만.
//! - 분할된 탭에서 포커스 없는 페인은 바탕색 35% 로 덮어 흐리게.
//! - 확대된 페인은 16pt 여백 안에 둥근(8) 틀 + 1px 경계 + 떠 있는 그림자.
//! - 터미널 본문은 렌더러 단위가 채운다.

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, Hsla, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Window, canvas,
    div, px, relative,
};

use super::model::keymap::Shortcut;
use super::model::layout::{Axis, Direction, MAX_RATIO, MIN_RATIO, Node, PaneContent};
use super::model::state::Tab;
use super::project_sidebar::text_tip;
use super::style::colors::UiColors;
use super::style::elevation::Elevation;
use super::style::metrics::{Sizes, base};
use super::terminal::pane::rgb_hsla;
use super::view::{WorkspaceRequest, WorkspaceView, glyph};
use crate::l10n::{tr, trf};
use beamlink_protocol::Uuid;

/// 포커스 없는 페인을 덮는 바탕색 불투명도.
const UNFOCUSED_DIM: f32 = 0.35;

/// 끌고 있는 분할 구분선.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SplitDrag {
    pub tab: Uuid,
    pub split: Uuid,
    pub axis: Axis,
}

/// 분할 상자(시작, 길이) 안의 포인터 위치 → 비율. 화소 격자에 맞추고 0.15~0.85 로 자른다.
pub fn drag_ratio(start: f32, length: f32, pointer: f32, scale: f32) -> Option<f64> {
    if length.is_nan() || length <= 0.0 || !pointer.is_finite() || scale.is_nan() || scale <= 0.0 {
        return None;
    }
    let offset = ((pointer - start) * scale).round() / scale;
    Some(f64::from(offset / length).clamp(MIN_RATIO, MAX_RATIO))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PaneAction {
    SplitRight,
    SplitDown,
    Zoom,
    Close,
}

impl PaneAction {
    /// 머리줄 단추 툴팁(단축키 힌트).
    fn tip(self) -> (&'static str, Shortcut) {
        match self {
            Self::SplitRight => ("Split Right", Shortcut::SplitRight),
            Self::SplitDown => ("Split Down", Shortcut::SplitDown),
            Self::Zoom => ("Zoom Pane", Shortcut::ToggleZoomPane),
            Self::Close => ("Close Pane", Shortcut::ClosePane),
        }
    }
}

/// 페인 머리줄 제목: 터미널은 세션 표시 이름(없으면 Shell), 파일은 파일 이름.
pub fn pane_title(content: &PaneContent, session_name: Option<String>) -> String {
    match content {
        PaneContent::Terminal(_) | PaneContent::RemoteTerminal { .. } => {
            session_name.unwrap_or_else(|| tr("Shell"))
        }
        PaneContent::Deck { view, .. } => tr(super::deck_surfaces::view_title(view)),
        other => file_title(other),
    }
}

/// 파일을 보이는 페인의 이름: 파일 이름, 변경 내용이면 앞에 `diff: `(같은 파일의 에디터 탭과 구분되게).
pub fn file_title(content: &PaneContent) -> String {
    let name = content
        .file_path()
        .as_deref()
        .and_then(|p| std::path::Path::new(p).file_name())
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    match content {
        PaneContent::Diff { .. } if !name.is_empty() => format!("diff: {name}"),
        _ => name,
    }
}

/// 머리줄 폴더: 홈 아래면 `~`, 제목이 이미 그 폴더로 끝나면 생략.
pub fn header_directory(cwd: Option<&str>, home: &str, title: &str) -> Option<String> {
    let cwd = cwd.filter(|c| !c.is_empty())?;
    let shown = match cwd.strip_prefix(home) {
        Some(rest) if home.len() > 1 && (rest.is_empty() || rest.starts_with('/')) => {
            format!("~{rest}")
        }
        _ => cwd.to_string(),
    };
    (!title.ends_with(&shown)).then_some(shown)
}

impl WorkspaceView {
    fn tab_mut(&mut self, tab: Uuid) -> Option<&mut Tab> {
        self.arrangement.tabs.iter_mut().find(|t| t.id == tab)
    }

    pub(super) fn focus_pane(&mut self, tab: Uuid, pane: Uuid, cx: &mut Context<Self>) {
        if let Some(t) = self.tab_mut(tab)
            && t.focused_pane != Some(pane)
        {
            t.focused_pane = Some(pane);
            cx.notify();
        }
    }

    pub(super) fn pane_action(
        &mut self,
        tab: Uuid,
        pane: Uuid,
        action: PaneAction,
        cx: &mut Context<Self>,
    ) {
        match action {
            PaneAction::SplitRight => cx.emit(WorkspaceRequest::SplitPane {
                tab,
                pane,
                edge: Direction::Right,
            }),
            PaneAction::SplitDown => cx.emit(WorkspaceRequest::SplitPane {
                tab,
                pane,
                edge: Direction::Down,
            }),
            PaneAction::Zoom => {
                if let Some(t) = self.tab_mut(tab) {
                    t.zoomed_pane = if t.zoomed_pane == Some(pane) {
                        None
                    } else {
                        Some(pane)
                    };
                    t.focused_pane = Some(pane);
                }
                cx.notify();
            }
            PaneAction::Close => self.close_pane(tab, pane, cx),
        }
    }

    /// 끄는 동안 포인터를 따라 비율을 바꾼다.
    fn drag_split_to(
        &mut self,
        pointer: gpui::Point<gpui::Pixels>,
        scale: f32,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.split_drag else { return };
        let Some(area) = self.split_bounds.borrow().get(&drag.split).copied() else {
            return;
        };
        let ratio = match drag.axis {
            Axis::Horizontal => drag_ratio(
                f32::from(area.origin.x),
                f32::from(area.size.width),
                f32::from(pointer.x),
                scale,
            ),
            Axis::Vertical => drag_ratio(
                f32::from(area.origin.y),
                f32::from(area.size.height),
                f32::from(pointer.y),
                scale,
            ),
        };
        if let Some(ratio) = ratio
            && let Some(t) = self.tab_mut(drag.tab)
            && t.root.set_ratio(drag.split, ratio)
        {
            cx.notify();
        }
    }

    /// 끌기가 끝났다(끝난 뒤 그리기에서 배치가 저장된다 — `persist_layout`).
    fn end_split_drag(&mut self, cx: &mut Context<Self>) {
        if let Some(drag) = self.split_drag.take() {
            cx.emit(WorkspaceRequest::LayoutChanged(drag.tab));
            cx.notify();
        }
    }

    /// 끄는 동안 창 전체를 덮어 포인터를 받는 층(없으면 None).
    pub(super) fn split_drag_layer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let drag = self.split_drag?;
        let layer = div()
            .id("split-drag-layer")
            .absolute()
            .inset_0()
            .occlude()
            .when(drag.axis == Axis::Horizontal, |l| l.cursor_col_resize())
            .when(drag.axis == Axis::Vertical, |l| l.cursor_row_resize())
            .on_mouse_move(
                cx.listener(|view, event: &gpui::MouseMoveEvent, window, cx| {
                    if event.pressed_button != Some(MouseButton::Left) {
                        view.end_split_drag(cx);
                        return;
                    }
                    view.drag_split_to(event.position, window.scale_factor(), cx);
                }),
            )
            // 놓은 자리가 최종 위치다(마지막 이동 이벤트가 놓은 자리와 다를 수 있다).
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view, event: &gpui::MouseUpEvent, window, cx| {
                    view.drag_split_to(event.position, window.scale_factor(), cx);
                    view.end_split_drag(cx);
                }),
            );
        Some(layer.into_any_element())
    }

    /// 페인 하나를 바로 지운다. 마지막 페인이면 탭을 지운다. 포커스는 가장 가까운 이웃으로.
    /// 세션 정책은 입구 [`Self::close_pane`](`session_requests.rs`)가 먼저 정한다.
    pub(super) fn remove_pane(&mut self, tab: Uuid, pane: Uuid, cx: &mut Context<Self>) {
        let Some(t) = self.tab_mut(tab) else { return };
        let Some(content) = t.root.content(pane).cloned() else {
            return;
        };
        let next = t.root.nearest(pane);
        match t.root.removing(pane) {
            Some(root) => {
                t.root = root;
                if t.zoomed_pane == Some(pane) {
                    t.zoomed_pane = None;
                }
                if t.focused_pane == Some(pane) || t.focused_pane.is_none() {
                    t.focused_pane = next;
                }
                cx.emit(WorkspaceRequest::PaneClosed(content));
                cx.notify();
            }
            None => self.remove_tabs(&[tab], cx),
        }
    }

    pub(super) fn tab_content(
        &self,
        tab: &Tab,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let split = matches!(tab.root, Node::Split { .. });
        let focused = tab
            .focused_pane
            .filter(|p| tab.root.contains(*p))
            .or_else(|| tab.root.leaves().first().map(|(id, _)| *id));
        if let Some(zoomed) = tab.zoomed_pane.filter(|p| tab.root.contains(*p))
            && let Some(content) = tab.root.content(zoomed)
        {
            let pane = self.pane(
                tab.id, zoomed, content, true, false, colors, sizes, window, cx,
            );
            return div()
                .size_full()
                .bg(colors.bg)
                .p(sizes.spacing(7))
                .child(
                    div()
                        .size_full()
                        .rounded(sizes.px(base::RADIUS_LG))
                        .overflow_hidden()
                        .border_1()
                        .border_color(colors.border)
                        .shadow(Elevation::Floating.shadows(colors.bg))
                        .child(pane),
                )
                .into_any_element();
        }
        self.node(tab.id, &tab.root, focused, split, colors, sizes, window, cx)
    }

    #[allow(clippy::too_many_arguments, reason = "one recursive render step")]
    fn node(
        &self,
        tab: Uuid,
        node: &Node,
        focused: Option<Uuid>,
        split: bool,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match node {
            Node::Leaf { id, content } => {
                let is_focused = focused == Some(*id);
                self.pane(
                    tab,
                    *id,
                    content,
                    is_focused,
                    split && !is_focused,
                    colors,
                    sizes,
                    window,
                    cx,
                )
            }
            Node::Split {
                axis,
                ratio,
                first,
                second,
                ..
            } => {
                let split_id = node.id();
                let first = self.node(tab, first, focused, split, colors, sizes, window, cx);
                let second = self.node(tab, second, focused, split, colors, sizes, window, cx);
                let horizontal = *axis == Axis::Horizontal;
                let hit = sizes.px(base::RESIZE_HANDLE_HIT);
                // 보이는 선은 1px, 잡는 영역은 그 둘레 10px.
                let grip = div()
                    .id(SharedString::from(format!("split-{split_id}")))
                    .absolute()
                    .when(horizontal, |g| {
                        g.top_0()
                            .bottom_0()
                            .left(-(hit / 2.0) + px(0.5))
                            .w(hit)
                            .cursor_col_resize()
                    })
                    .when(!horizontal, |g| {
                        g.left_0()
                            .right_0()
                            .top(-(hit / 2.0) + px(0.5))
                            .h(hit)
                            .cursor_row_resize()
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _, _, cx| {
                            cx.stop_propagation();
                            view.split_drag = Some(SplitDrag {
                                tab,
                                split: split_id,
                                axis: if horizontal {
                                    Axis::Horizontal
                                } else {
                                    Axis::Vertical
                                },
                            });
                            cx.notify();
                        }),
                    );
                let divider = div().relative().flex_none().bg(colors.border).child(grip);
                let bounds = self.split_bounds.clone();
                div()
                    .relative()
                    .flex()
                    .size_full()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .when(horizontal, |d| d.flex_row())
                    .when(!horizontal, |d| d.flex_col())
                    .child(
                        canvas(
                            move |area, _, _| {
                                bounds.borrow_mut().insert(split_id, area);
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full(),
                    )
                    .child(
                        div()
                            .flex_basis(relative(*ratio as f32))
                            .flex_shrink_0()
                            .min_w(px(0.0))
                            .min_h(px(0.0))
                            .overflow_hidden()
                            .child(first),
                    )
                    .child(if horizontal {
                        divider.w(px(1.0)).h_full()
                    } else {
                        divider.h(px(1.0)).w_full()
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .min_h(px(0.0))
                            .overflow_hidden()
                            .child(second),
                    )
                    .into_any_element()
            }
        }
    }

    #[allow(clippy::too_many_arguments, reason = "one pane with its header")]
    fn pane(
        &self,
        tab: Uuid,
        pane: Uuid,
        content: &PaneContent,
        focused: bool,
        dimmed: bool,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let group = SharedString::from(format!("pane-{pane}"));
        let terminal = self.terminal_panes.get(&pane).cloned();
        // 머리줄 색은 터미널 바탕에서. 터미널이 아니면 창 색.
        let (header_bg, header_fg) = match &terminal {
            Some(entity) => {
                let (bg, fg) = entity.read(cx).header_colors();
                (rgb_hsla(bg, 1.0), rgb_hsla(fg, 1.0))
            }
            None => (colors.bg, colors.fg),
        };
        let muted = Hsla {
            a: 0.55,
            ..header_fg
        };
        let bell = self.pane_bell(pane, cx);
        let (symbol, symbol_color) = match content {
            PaneContent::Terminal(_) | PaneContent::RemoteTerminal { .. } if bell => {
                ("bell", colors.accent)
            }
            PaneContent::Terminal(_) => ("terminal", header_fg),
            PaneContent::RemoteTerminal { .. } => ("desktopcomputer", header_fg),
            PaneContent::Editor { .. } => ("doc.text", colors.fg_muted),
            PaneContent::Diff { .. } => ("plusminus", colors.fg_muted),
            PaneContent::Deck { view, .. } => {
                (super::deck_surfaces::view_symbol(view), colors.fg_muted)
            }
        };
        // 원격 세션은 그 머신의 표에서(한 세션만 복제), 머리줄 폴더 앞에 머신 이름.
        let remote = content.remote_terminal();
        let remote_session = remote.and_then(|(machine, id)| self.remote_session(machine, id));
        let session = content
            .terminal_id()
            .and_then(|id| self.sessions.get(id))
            .or(remote_session.as_ref());
        let title = pane_title(content, session.and_then(|s| s.display_name()));
        let directory = match content {
            PaneContent::Terminal(_) => {
                header_directory(session.and_then(|s| s.cwd.as_deref()), &self.home, &title)
            }
            PaneContent::RemoteTerminal { machine, .. } => {
                let name = self
                    .machine_name(machine)
                    .unwrap_or_else(|| tr("Removed Machine"));
                Some(match session.and_then(|s| s.cwd.clone()) {
                    Some(cwd) => format!("{name} · {cwd}"),
                    None => name,
                })
            }
            _ => None,
        };
        // 머리줄 바탕이 터미널 색이어도 보이게, 글자색 8% 를 hover 로.
        let hover = Hsla {
            a: 0.08,
            ..header_fg
        };
        let button = |action: PaneAction, symbol: &'static str, cx: &mut Context<Self>| {
            let (title, shortcut) = action.tip();
            let tip = super::keys::hint(cx, tr(title), shortcut);
            div()
                .id(SharedString::from(format!("pane-{pane}-{action:?}")))
                .tooltip(text_tip(vec![tip], colors))
                .flex()
                .items_center()
                .justify_center()
                .size(sizes.px(base::CONTROL_SMALL))
                .rounded(sizes.px(base::RADIUS_SM))
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |view, _, _, cx| {
                    cx.stop_propagation();
                    view.pane_action(tab, pane, action, cx);
                }))
                .child(glyph(
                    symbol,
                    f32::from(sizes.px(base::FONT_BODY)),
                    muted,
                    window,
                ))
        };
        let actions = div()
            .flex()
            .items_center()
            .gap(sizes.spacing(2))
            .opacity(if focused { 1.0 } else { 0.0 })
            .group_hover(group.clone(), |s| s.opacity(1.0))
            .child(button(PaneAction::SplitRight, "rectangle.split.2x1", cx))
            .child(button(PaneAction::SplitDown, "rectangle.split.1x2", cx))
            .child(button(
                PaneAction::Zoom,
                "arrow.up.left.and.arrow.down.right",
                cx,
            ))
            .child(button(PaneAction::Close, "xmark", cx));
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(sizes.spacing(3))
            .h(sizes.px(base::TITLE_BAR))
            .pl(sizes.spacing(6))
            .pr(sizes.spacing(4))
            .bg(header_bg)
            .text_size(sizes.px(base::FONT_EMPHASIS))
            .text_color(header_fg)
            .child(glyph(
                symbol,
                f32::from(sizes.px(13.0)),
                symbol_color,
                window,
            ))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w(px(0.0))
                    .gap(sizes.spacing(3))
                    .text_color(muted)
                    .child(
                        div()
                            .flex_shrink_0()
                            .max_w(relative(0.7))
                            .truncate()
                            .child(title),
                    )
                    .children(directory.map(|d| div().flex_1().min_w(px(0.0)).truncate().child(d))),
            )
            .child(actions);
        let failure = content.terminal_id().and_then(|id| {
            self.stream_failures
                .get(id)
                .map(|r| (id.to_string(), r.clone()))
        });
        // diff 페인 본문은 내장 git 웹 표면(현행 DiffPane), 에디터는 files 웹 표면.
        // 원격 범위 탭의 에디터·diff 는 그 출처로(원격 머신 6·7단계 — 문맥의 `remote`).
        let tab_remote = match content {
            PaneContent::Diff { .. } | PaneContent::Editor { .. } => self.tab_remote(tab),
            _ => None,
        };
        let web = match content {
            PaneContent::Diff { root, path, staged } => Some(self.diff_surface(
                pane,
                root,
                path,
                *staged,
                tab_remote.as_ref(),
                colors,
                sizes,
                window,
            )),
            PaneContent::Editor { path } => {
                Some(self.editor_surface(pane, path, tab_remote.as_ref(), colors, sizes, window))
            }
            PaneContent::Deck { view, .. } if view == super::live_canvas::VIEW => {
                Some(self.canvas_view(pane, colors, sizes, window, cx))
            }
            PaneContent::Deck { view, root } => {
                Some(self.deck_surface(pane, view, root, colors, sizes, window))
            }
            PaneContent::Terminal(_) | PaneContent::RemoteTerminal { .. } => None,
        };
        let remote_overlay = remote.and_then(|(machine, id)| {
            self.remote_overlay(machine, id, header_fg, sizes, window, cx)
        });
        let body = div()
            .relative()
            .flex_1()
            .min_h(px(0.0))
            .overflow_hidden()
            .children(terminal)
            .children(web)
            .children(failure.map(|(id, reason)| {
                self.recovery_overlay(id, reason, header_fg, sizes, window, cx)
            }))
            .children(remote_overlay);
        div()
            .id(group.clone())
            .group(group)
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(header_bg)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _, _, cx| view.focus_pane(tab, pane, cx)),
            )
            // 파일 패널에서 끌어 온 항목: 경로를 따옴표 처리해 이 터미널에 붙여 넣는다.
            .when(matches!(content, PaneContent::Terminal(_)), |p| {
                let accent = colors.accent;
                p.drag_over::<super::files_panel::DraggedFiles>(move |style, _, _, _| {
                    style.border_2().border_color(accent)
                })
                .on_drop(cx.listener(
                    move |view, dragged: &super::files_panel::DraggedFiles, window, cx| {
                        view.drop_files_on_terminal(tab, pane, dragged, window, cx);
                    },
                ))
            })
            // Finder 등 다른 앱에서 끌어 온 파일(이 Mac·원격 머신 터미널).
            .when(content.is_terminal(), |p| {
                let accent = colors.accent;
                p.drag_over::<gpui::ExternalPaths>(move |style, _, _, _| {
                    style.border_2().border_color(accent)
                })
                .on_drop(cx.listener(
                    move |view, files: &gpui::ExternalPaths, window, cx| {
                        view.drop_external_files(tab, pane, files.paths(), window, cx);
                    },
                ))
            })
            .child(header)
            .child(body)
            .when(dimmed, |p| {
                p.child(div().absolute().inset_0().bg(Hsla {
                    a: UNFOCUSED_DIM,
                    ..header_bg
                }))
            })
            .into_any_element()
    }

    /*
     * 원격 페인 오버레이 (원격 머신 5단계)
     *
     * 변경 전 정책 - (새 기능) 페인은 이 Mac 런타임 세션만 보였다.
     * 변경 후 정책 - 원격 페인은 그 머신이 붙어 있지 않으면 복구 오버레이와 같은 모양으로 "연결 끊김"과 "다시 연결"
     *   (상대 Mac 승인 대기·연결 중이면 단추 없이 그 상태)을, 붙어 있는데 화면을 못 열었으면 사유와 "다시 연결"을
     *   보인다. 원격에서 새 셸로 다시 시작은 두지 않는다. 지운 머신이면 안내만.
     * 변경 이유 - 끊긴 머신의 탭이 빈 화면으로만 남지 않게(사용자 확정 범위 2).
     * 영향 범위 - 원격 터미널 페인 본문.
     */
    fn remote_overlay(
        &self,
        machine: &str,
        terminal: &str,
        foreground: Hsla,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        use crate::remote::sections::LinkStatus;
        let machines = self.machines();
        let name = self.machine_name(machine);
        let status = machines
            .as_ref()
            .map_or(LinkStatus::Disconnected, |m| m.status(machine));
        let failure = self
            .remote_failures
            .get(&(machine.to_string(), terminal.to_string()));
        let (title, detail, retry) = match (&name, status, failure) {
            (None, _, _) => (tr("This machine was removed"), None, false),
            (Some(_), LinkStatus::Connected, Some(reason)) => (
                tr("Can't open this session's screen"),
                Some(reason.clone()),
                true,
            ),
            (Some(_), LinkStatus::Connected, None) => return None,
            (Some(name), LinkStatus::Connecting, _) => {
                (trf("Connecting to %@…", &[name]), None, false)
            }
            (Some(name), LinkStatus::AwaitingApproval, _) => (
                trf("Waiting for approval on %@", &[name]),
                Some(tr("Approve this Mac on that Mac to connect.")),
                false,
            ),
            (Some(name), LinkStatus::Disconnected | LinkStatus::NeedsAttention, _) => (
                trf("Disconnected from %@", &[name]),
                machines
                    .as_ref()
                    .and_then(|m| m.error(machine))
                    .map(|e| super::machine_hub::link_error_text(&e)),
                true,
            ),
        };
        let secondary = Hsla {
            a: 0.62,
            ..foreground
        };
        let machine_id = machine.to_string();
        let terminal_id = terminal.to_string();
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(sizes.spacing(4))
                .p(sizes.spacing(9))
                .text_color(foreground)
                .child(glyph(
                    "desktopcomputer",
                    f32::from(sizes.px(26.0)),
                    secondary,
                    window,
                ))
                .child(
                    div()
                        .text_size(sizes.px(base::FONT_EMPHASIS))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(title),
                )
                .children(detail.map(|detail| {
                    div()
                        .max_w(sizes.px(340.0))
                        .text_center()
                        .text_size(sizes.px(base::FONT_BODY))
                        .text_color(secondary)
                        .child(detail)
                }))
                .when(retry, |overlay| {
                    overlay.child(
                        div()
                            .id("remote-retry")
                            .px(sizes.spacing(5))
                            .py(sizes.spacing(2))
                            .rounded(sizes.px(base::RADIUS_SM))
                            .text_size(sizes.px(base::FONT_FOOTNOTE))
                            .bg(gpui::rgb(0x0a7cff))
                            .text_color(gpui::white())
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.retry_remote(&machine_id, &terminal_id, cx);
                            }))
                            .child(tr("Reconnect")),
                    )
                })
                .into_any_element(),
        )
    }

    /// 화면을 열 수 없는 세션(현행 `TerminalRecoveryOverlay`): 사유와 다시 연결·새 셸로 다시 시작.
    fn recovery_overlay(
        &self,
        terminal: String,
        reason: String,
        foreground: Hsla,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let restarting = self.requests.restarting.contains(&terminal);
        let secondary = Hsla {
            a: 0.62,
            ..foreground
        };
        let button = |id: &'static str, label: String, prominent: bool| {
            div()
                .id(id)
                .px(sizes.spacing(5))
                .py(sizes.spacing(2))
                .rounded(sizes.px(base::RADIUS_SM))
                .text_size(sizes.px(base::FONT_FOOTNOTE))
                .when(prominent, |b| {
                    b.bg(gpui::rgb(0x0a7cff)).text_color(gpui::white())
                })
                .when(!prominent, |b| {
                    b.border_1().border_color(secondary).text_color(foreground)
                })
                .child(label)
        };
        let retry_id = terminal.clone();
        let restart_id = terminal;
        div()
            .absolute()
            .inset_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(sizes.spacing(4))
            .p(sizes.spacing(9))
            .text_color(foreground)
            .child(glyph(
                "exclamationmark.triangle",
                f32::from(sizes.px(26.0)),
                secondary,
                window,
            ))
            .child(
                div()
                    .text_size(sizes.px(base::FONT_EMPHASIS))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(tr("Can't open this session's screen")),
            )
            .child(
                div()
                    .max_w(sizes.px(340.0))
                    .text_center()
                    .text_size(sizes.px(base::FONT_BODY))
                    .text_color(secondary)
                    .child(tr(
                        "Restart it in a new shell to keep working in the same folder. The current session will be closed.",
                    )),
            )
            .child(
                div()
                    .flex()
                    .gap(sizes.spacing(4))
                    .child(
                        button("recovery-retry", tr("Reconnect"), false)
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.retry_stream(&retry_id, cx);
                            })),
                    )
                    .child(
                        button(
                            "recovery-restart",
                            if restarting {
                                tr("Restarting…")
                            } else {
                                tr("Restart in New Shell")
                            },
                            true,
                        )
                        .when(restarting, |b| b.opacity(0.5))
                        .when(!restarting, |b| {
                            b.cursor_pointer()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation()
                                })
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    view.restart_session(&restart_id, cx);
                                }))
                        }),
                    ),
            )
            .child(
                div()
                    .text_size(sizes.px(base::FONT_FOOTNOTE))
                    .text_color(Hsla {
                        a: 0.4,
                        ..foreground
                    })
                    .child(reason),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_ratio_snaps_to_pixels_and_stays_in_range() {
        // 상자 100~500(길이 400), 2배 화면.
        assert_eq!(drag_ratio(100.0, 400.0, 300.0, 2.0), Some(0.5));
        assert_eq!(
            drag_ratio(100.0, 400.0, 300.3, 2.0),
            Some(f64::from(200.5_f32 / 400.0))
        );
        assert_eq!(drag_ratio(100.0, 400.0, 101.0, 2.0), Some(MIN_RATIO));
        assert_eq!(drag_ratio(100.0, 400.0, 900.0, 2.0), Some(MAX_RATIO));
        assert_eq!(drag_ratio(100.0, 0.0, 300.0, 2.0), None);
        assert_eq!(drag_ratio(100.0, 400.0, f32::NAN, 2.0), None);
    }

    #[test]
    fn titles_name_the_session_or_the_file() {
        assert_eq!(
            pane_title(&PaneContent::Terminal("w5".into()), Some("claude".into())),
            "claude"
        );
        assert_eq!(
            pane_title(&PaneContent::Terminal("w5".into()), None),
            tr("Shell")
        );
        assert_eq!(
            pane_title(
                &PaneContent::Editor {
                    path: "/a/b.rs".into()
                },
                None
            ),
            "b.rs"
        );
        assert_eq!(
            pane_title(
                &PaneContent::Diff {
                    root: "/r".into(),
                    path: "x/y.swift".into(),
                    staged: false
                },
                Some("ignored".into())
            ),
            "diff: y.swift"
        );
    }

    #[test]
    fn header_directory_shortens_home_and_hides_what_the_title_shows() {
        let home = "/Users/me";
        assert_eq!(
            header_directory(Some("/Users/me/work/app"), home, "zsh").as_deref(),
            Some("~/work/app")
        );
        assert_eq!(
            header_directory(Some("/Users/me"), home, "zsh").as_deref(),
            Some("~")
        );
        // 다른 사용자 폴더처럼 접두만 같은 것은 그대로.
        assert_eq!(
            header_directory(Some("/Users/meow"), home, "zsh").as_deref(),
            Some("/Users/meow")
        );
        // 제목(OSC 타이틀 등)이 이미 폴더로 끝나면 생략.
        assert_eq!(
            header_directory(Some("/Users/me/app"), home, "zsh — ~/app"),
            None
        );
        assert_eq!(header_directory(None, home, "zsh"), None);
        assert_eq!(header_directory(Some(""), home, "zsh"), None);
    }
}
