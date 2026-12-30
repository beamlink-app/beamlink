//! 파일 내용 검색(⌘⇧F) — 오른쪽 파일 패널 자리의 "검색" 화면.
//!
//! 현행 Swift `SearchPanel` 과 같이 지금 폴더(프로젝트·워크트리 루트)에서 찾고 결과를 파일별로 묶어 보이며,
//! 대소문자(Aa)·단어(W)·정규식(.*) 옵션, 상한(2000)에 닿으면 "N개 이상"을 보인다. 엔진은 `beamlink-git::search`
//! (rg → git grep → grep). 새 검색을 시작하면 진행 중인 검색을 취소한다. 결과 줄을 누르면 그 파일을 에디터
//! 탭으로 연다(갈 줄은 `editor_goto` 에 적어 둔다).

use std::collections::HashSet;

use beamlink_git::search::{self, Cancel, Found, Options};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, Entity, HighlightStyle, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement as _, StatefulInteractiveElement as _, Styled as _,
    StyledText, Task, UniformListScrollHandle, Window, div, px, uniform_list,
};

use super::project_sidebar::text_tip;
use super::style::colors::UiColors;
use super::style::metrics::{Sizes, base};
use super::view::{WorkspaceView, glyph};
use crate::l10n::{tr, trf};
use crate::text_field::{TextField, TextFieldEvent};

const ROW_HEIGHT: f32 = 22.0;

/// 결과 화면 한 줄.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FindRow {
    /// 파일 머리줄(경로·일치 수·접힘).
    File {
        path: String,
        count: usize,
        collapsed: bool,
    },
    /// 일치 줄(결과 안 순번).
    Match(usize),
}

/// 결과를 파일별 머리줄 + 일치 줄로 평탄화(파일은 처음 나온 순서, 접힌 파일은 머리줄만).
pub fn flatten(found: &Found, collapsed: &HashSet<String>) -> Vec<FindRow> {
    let mut order: Vec<&str> = Vec::new();
    let mut groups: std::collections::HashMap<&str, Vec<usize>> = Default::default();
    for (i, m) in found.matches.iter().enumerate() {
        let entry = groups.entry(m.path.as_str()).or_default();
        if entry.is_empty() {
            order.push(m.path.as_str());
        }
        entry.push(i);
    }
    let mut rows = Vec::new();
    for path in order {
        let hits = &groups[path];
        let closed = collapsed.contains(path);
        rows.push(FindRow::File {
            path: path.to_string(),
            count: hits.len(),
            collapsed: closed,
        });
        if !closed {
            rows.extend(hits.iter().map(|i| FindRow::Match(*i)));
        }
    }
    rows
}

/// 요약 줄(현행 문장): 상한이면 "N개 이상".
pub fn summary(found: &Found) -> String {
    let files: HashSet<&str> = found.matches.iter().map(|m| m.path.as_str()).collect();
    let (count, files) = (found.matches.len().to_string(), files.len().to_string());
    if found.truncated {
        trf("%@+ results in %@ files", &[&count, &files])
    } else {
        trf("%@ results in %@ files", &[&count, &files])
    }
}

pub struct FindState {
    /// 찾는 폴더(사용자가 고른 경로 — 원격 범위면 그 Mac 의 폴더).
    pub root: String,
    /// 이 검색 화면을 연 범위 값(머신이 다르면 같은 경로라도 다른 검색).
    scope: String,
    /// 범위가 원격 머신이면 그 머신의 실행 수단(검색을 그 Mac 에서 한다).
    remote: Option<crate::remote::fs::Backend>,
    pub field: Entity<TextField>,
    pub options: Options,
    pub found: Option<Found>,
    pub error: Option<String>,
    pub collapsed: HashSet<String>,
    running: Option<(Cancel, Task<()>)>,
    scroll: UniformListScrollHandle,
}

impl WorkspaceView {
    /*
     * ⌘⇧F: 파일 패널을 열고 검색 화면으로, 입력 상자에 포커스.
     *
     * 원격 범위 (사용자 승인 B3)
     * 변경 전 정책 - 지금 폴더 값을 늘 이 Mac 경로로 보고 찾았다(원격 범위는 결과가 없었다).
     * 변경 후 정책 - 범위가 원격 머신이면 찾는 폴더는 그 Mac 의 폴더이고, 검색은 그 Mac 에 `search.text` 로 보내 결과를
     *   쪽으로 이어 받는다([`crate::remote::fs::remote_search`] — 같은 엔진·옵션·상한·취소). 결과 줄을 누르면 같은 원격
     *   범위의 에디터 탭으로 열린다. 붙어 있지 않으면 열지 않는다.
     * 변경 이유 - 원격 범위에서도 전체 검색이 로컬과 같게.
     * 영향 범위 - 원격 범위의 전체 검색만. 이 Mac 범위는 그대로.
     */
    pub(super) fn open_find_in_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(scope) = self
            .arrangement
            .active_scope
            .clone()
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        let (root, remote) = match self.active_remote() {
            Some((source, folder)) => {
                let Some(backend) = self.machines().and_then(|m| m.backend(&source, &folder))
                else {
                    return;
                };
                (folder, Some(backend))
            }
            None => (scope.clone(), None),
        };
        if !self.settings.files_panel_open {
            self.set_files_panel(true, cx);
        }
        self.find_open = true;
        let same = self.find.as_ref().is_some_and(|f| f.scope == scope);
        if !same {
            let field = cx.new(|cx| TextField::new(tr("Search in files"), window, cx));
            cx.subscribe(&field, |view, _, event: &TextFieldEvent, cx| {
                if matches!(event, TextFieldEvent::Submitted) {
                    view.run_find(cx);
                }
            })
            .detach();
            self.find = Some(FindState {
                root,
                scope,
                remote,
                field,
                options: Options::default(),
                found: None,
                error: None,
                collapsed: HashSet::new(),
                running: None,
                scroll: UniformListScrollHandle::new(),
            });
        }
        if let Some(find) = &self.find {
            window.focus(&gpui::Focusable::focus_handle(find.field.read(cx), cx));
        }
        cx.notify();
    }

    /// 지금 검색어로 찾는다. 진행 중인 검색은 취소한다.
    fn run_find(&mut self, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else { return };
        if let Some((cancel, _)) = find.running.take() {
            cancel.cancel();
        }
        let query = find.field.read(cx).text().to_string();
        if query.is_empty() {
            find.found = None;
            find.error = None;
            cx.notify();
            return;
        }
        let cancel = Cancel::new();
        let (root, options, token) = (find.root.clone(), find.options, cancel.clone());
        let remote = find.remote.clone();
        let work = cx.background_executor().spawn(async move {
            match remote {
                Some(backend) => {
                    crate::remote::fs::remote_search(&backend.app, &root, &query, &options, &token)
                        .map_err(|e| e.message)
                }
                None => search::search(std::path::Path::new(&root), &query, &options, &token)
                    .map_err(|e| e.to_string()),
            }
        });
        let task = cx.spawn(async move |view, cx| {
            let result = work.await;
            let _ = view.update(cx, |view, cx| {
                let Some(find) = &mut view.find else { return };
                match result {
                    Ok(found) if found.cancelled => return,
                    Ok(found) => {
                        find.found = Some(found);
                        find.error = None;
                    }
                    Err(e) => {
                        find.found = None;
                        find.error = Some(e);
                    }
                }
                find.collapsed.clear();
                find.running = None;
                cx.notify();
            });
        });
        find.running = Some((cancel, task));
        cx.notify();
    }

    /// 검색 화면 닫기(파일 트리로).
    fn close_find(&mut self, cx: &mut Context<Self>) {
        if let Some((cancel, _)) = self.find.as_mut().and_then(|f| f.running.take()) {
            cancel.cancel();
        }
        self.find_open = false;
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn find_option(
        &self,
        label: &'static str,
        tip: String,
        on: bool,
        which: u8,
        colors: &UiColors,
        sizes: Sizes,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id(label)
            .flex()
            .items_center()
            .justify_center()
            .h(sizes.px(20.0))
            .px(sizes.spacing(2))
            .rounded(sizes.px(base::RADIUS_SM))
            .cursor_pointer()
            .text_color(if on { colors.accent } else { colors.fg_muted })
            .when(on, |b| b.bg(colors.accent_soft))
            .hover(|s| s.bg(colors.hover))
            .tooltip(text_tip(vec![tip], colors))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |view, _, _, cx| {
                if let Some(find) = &mut view.find {
                    match which {
                        0 => find.options.case_sensitive = !find.options.case_sensitive,
                        1 => find.options.whole_word = !find.options.whole_word,
                        _ => find.options.regex = !find.options.regex,
                    }
                }
                view.run_find(cx);
            }))
            .child(label)
            .into_any_element()
    }

    /// 검색 화면(파일 패널 자리).
    pub(super) fn find_view(
        &mut self,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let find = self.find.as_ref()?;
        let options = find.options;
        let field = find.field.clone();
        let running = find.running.is_some();
        let error = find.error.clone();
        let found = find.found.clone();
        let rows = found
            .as_ref()
            .map(|f| flatten(f, &find.collapsed))
            .unwrap_or_default();
        let scroll = find.scroll.clone();
        let root = find.root.clone();
        let status = if running {
            Some(tr("Searching…"))
        } else {
            found.as_ref().map(|f| {
                if f.matches.is_empty() {
                    tr("No results")
                } else {
                    summary(f)
                }
            })
        };
        let font = f32::from(sizes.px(base::FONT_BODY));
        let opts = vec![
            self.find_option(
                "Aa",
                tr("Match Case"),
                options.case_sensitive,
                0,
                colors,
                sizes,
                cx,
            ),
            self.find_option(
                "W",
                tr("Whole Word"),
                options.whole_word,
                1,
                colors,
                sizes,
                cx,
            ),
            self.find_option(
                ".*",
                tr("Regular Expression"),
                options.regex,
                2,
                colors,
                sizes,
                cx,
            ),
        ];
        let row_colors = colors.clone();
        let list = uniform_list(
            "find-list",
            rows.len(),
            cx.processor(
                move |_view: &mut Self, range: std::ops::Range<usize>, window, cx| {
                    let colors = &row_colors;
                    range
                        .filter_map(|i| rows.get(i).cloned())
                        .map(|row| match row {
                            FindRow::File {
                                path,
                                count,
                                collapsed,
                            } => {
                                let key = path.clone();
                                let name = path.rsplit('/').next().unwrap_or(&path).to_string();
                                let folder = path
                                    .rsplit_once('/')
                                    .map(|(f, _)| f.to_string())
                                    .unwrap_or_default();
                                div()
                                    .id(gpui::SharedString::from(format!("find-file:{path}")))
                                    .flex()
                                    .items_center()
                                    .gap(sizes.spacing(1))
                                    .h(sizes.px(ROW_HEIGHT))
                                    .px(sizes.spacing(2))
                                    .hover(|s| s.bg(colors.hover))
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        if let Some(find) = &mut view.find
                                            && !find.collapsed.remove(&key)
                                        {
                                            find.collapsed.insert(key.clone());
                                        }
                                        cx.notify();
                                    }))
                                    .child(glyph(
                                        if collapsed {
                                            "chevron.right"
                                        } else {
                                            "chevron.down"
                                        },
                                        font * 0.7,
                                        colors.fg_dim,
                                        window,
                                    ))
                                    .child(div().flex_none().text_color(colors.fg).child(name))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .whitespace_nowrap()
                                            .text_color(colors.fg_dim)
                                            .child(folder),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_color(colors.fg_muted)
                                            .child(count.to_string()),
                                    )
                                    .into_any_element()
                            }
                            FindRow::Match(index) => {
                                let Some(m) =
                                    found.as_ref().and_then(|f| f.matches.get(index)).cloned()
                                else {
                                    return div().into_any_element();
                                };
                                let preview = m.preview.trim_end().to_string();
                                let lead = preview.len() - preview.trim_start().len();
                                let shown = preview[lead..].to_string();
                                let highlight = HighlightStyle {
                                    background_color: Some(colors.accent_soft),
                                    color: Some(colors.fg),
                                    ..Default::default()
                                };
                                let ranges: Vec<_> = m
                                    .ranges
                                    .iter()
                                    .filter(|(s, e)| *s >= lead && *e <= preview.len() && s < e)
                                    .map(|(s, e)| (s - lead..e - lead, highlight))
                                    .collect();
                                let path = format!("{}/{}", root.trim_end_matches('/'), m.path);
                                let line = m.line;
                                div()
                                    .id(gpui::SharedString::from(format!("find-hit:{index}")))
                                    .flex()
                                    .items_center()
                                    .gap(sizes.spacing(2))
                                    .h(sizes.px(ROW_HEIGHT))
                                    .pl(sizes.px(22.0))
                                    .pr(sizes.spacing(2))
                                    .hover(|s| s.bg(colors.hover))
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        view.editor_goto.insert(path.clone(), line);
                                        view.open_file(path.clone(), cx);
                                    }))
                                    .child(
                                        div()
                                            .flex_none()
                                            .w(sizes.px(32.0))
                                            .text_color(colors.fg_dim)
                                            .child(line.to_string()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .text_color(colors.fg_muted)
                                            .child(StyledText::new(shown).with_highlights(ranges)),
                                    )
                                    .into_any_element()
                            }
                        })
                        .collect::<Vec<_>>()
                },
            ),
        )
        .track_scroll(scroll)
        .flex_1()
        .min_h(px(0.0));
        Some(
            div()
                .flex()
                .flex_col()
                .size_full()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(sizes.spacing(1))
                        .px(sizes.spacing(3))
                        .h(sizes.px(32.0))
                        .flex_none()
                        .border_b_1()
                        .border_color(colors.border)
                        .child(glyph("magnifyingglass", font, colors.fg_muted, window))
                        .child(
                            div()
                                .flex_1()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(colors.fg)
                                .child(tr("Search")),
                        )
                        .child(
                            div()
                                .id("find-close")
                                .flex()
                                .items_center()
                                .justify_center()
                                .size(sizes.px(22.0))
                                .rounded(sizes.px(base::RADIUS_SM))
                                .cursor_pointer()
                                .hover(|s| s.bg(colors.hover))
                                .tooltip(text_tip(vec![tr("Files")], colors))
                                .on_click(cx.listener(|view, _, _, cx| view.close_find(cx)))
                                .child(glyph("folder", font, colors.fg_muted, window)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(sizes.spacing(1))
                        .px(sizes.spacing(3))
                        .py(sizes.spacing(2))
                        .flex_none()
                        .border_b_1()
                        .border_color(colors.border)
                        .child(
                            // 한 줄 높이 입력칸을 24 상자의 세로 가운데에(사이드바 검색칸과 같게 —
                            // 사용자 보고 2026-12-07: 커서가 위로 붙어 있었다).
                            div()
                                .flex()
                                .items_center()
                                .h(sizes.px(24.0))
                                .px(sizes.spacing(2))
                                .rounded(sizes.px(base::RADIUS_SM))
                                .border_1()
                                .border_color(colors.border)
                                .bg(colors.surface)
                                .text_size(sizes.px(base::FONT_BODY))
                                .child(div().flex_1().min_w(px(0.0)).child(field)),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(sizes.spacing(1))
                                .children(opts)
                                .child(div().flex_1())
                                .children(status.map(|s| div().text_color(colors.fg_dim).child(s))),
                        ),
                )
                .children(error.map(|message| {
                    div()
                        .flex_none()
                        .px(sizes.spacing(3))
                        .py(sizes.spacing(2))
                        .text_color(colors.danger)
                        .child(message)
                }))
                .child(list)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use beamlink_git::search::{Engine, Match};

    fn found(paths: &[&str], truncated: bool) -> Found {
        Found {
            engine: Engine::Grep,
            matches: paths
                .iter()
                .enumerate()
                .map(|(i, p)| Match {
                    path: p.to_string(),
                    line: i as u64 + 1,
                    preview: "x".into(),
                    ranges: vec![],
                })
                .collect(),
            truncated,
            cancelled: false,
        }
    }

    #[test]
    fn rows_group_by_file_in_first_seen_order_and_collapse() {
        let f = found(&["b.rs", "a.rs", "b.rs"], false);
        let rows = flatten(&f, &HashSet::new());
        assert_eq!(
            rows,
            vec![
                FindRow::File {
                    path: "b.rs".into(),
                    count: 2,
                    collapsed: false
                },
                FindRow::Match(0),
                FindRow::Match(2),
                FindRow::File {
                    path: "a.rs".into(),
                    count: 1,
                    collapsed: false
                },
                FindRow::Match(1),
            ]
        );
        let closed = HashSet::from(["b.rs".to_string()]);
        assert_eq!(flatten(&f, &closed).len(), 3);
    }

    #[test]
    fn summary_marks_truncated_results() {
        assert!(summary(&found(&["a", "b", "a"], false)).contains('3'));
        assert!(summary(&found(&["a"], true)).contains("1+"));
    }
}
