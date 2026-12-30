//! 창 안 대화상자(오버레이 W6 의 먼저 쓰는 부분).
//!
//! - 이름 입력: 그룹 만들기·이름 바꾸기, 프로젝트·탭 이름, 프로젝트 아이콘(SF Symbol 이름). Enter =
//!   확인, Escape·바깥 = 닫기. 비운 이름은 무시(아이콘은 비우면 기본으로).
//! - 저장소 추가: 찾은 저장소를 체크(이미 있는 것은 끔+"Added"), 넣을 곳(그룹·새 그룹·
//!   미분류), 새 그룹이면 이름(기본 = 고른 폴더 이름). 추가한 것은 종류·고른 폴더를 기록한다(계층).

use beamlink_protocol::Uuid;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, Entity, Focusable as _, FontWeight,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div, px,
};

use super::model::projects::now_reference_seconds;
use super::model::scan::{Found, RepoKind};
use super::model::sidebar::{Bucket, Scanned};
use super::picker::PickerOverlay;
use super::style::colors::UiColors;
use super::style::elevation::Elevation;
use super::style::metrics::{Sizes, base};
use super::view::{WorkspaceView, glyph};
use crate::l10n::{tr, trf};
use crate::text_field::{TextField, TextFieldEvent};

/// 이름 입력이 무엇을 바꾸는지.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptPurpose {
    /// 새 그룹. `then_move` 가 있으면 그 프로젝트를 새 그룹으로 옮긴다.
    NewGroup {
        then_move: Option<String>,
    },
    RenameGroup(Uuid),
    RenameProject(String),
    ProjectIcon(String),
    RenameTab(Uuid),
    /// Agents 섹션 행의 이름(터미널 id). 비우면 자동 이름으로.
    RenameAgent(String),
    /// 세션 이름(터미널 id) — 런타임 라벨. 비우면 그대로.
    RenameSession(String),
    /// 파일 패널: 그 폴더(트리 루트 기준 상대)에 새 파일.
    NewFile(String),
    /// 파일 패널: 그 폴더에 새 폴더.
    NewFolder(String),
    /// 원격 머신 이름(머신 id).
    RenameMachine(String),
    /// 원격 머신에 프로젝트 더하기(머신 id) — 입력은 그 Mac 의 폴더 경로.
    RemoteProjectAdd(String),
    /// 원격 머신의 새 그룹. `then_move` 가 있으면 그 프로젝트를 옮긴다.
    RemoteNewGroup {
        machine: String,
        then_move: Option<String>,
    },
    /// 원격 머신의 그룹 이름 바꾸기.
    RemoteRenameGroup {
        machine: String,
        group: Uuid,
    },
    /// 원격 머신 프로젝트의 표시 이름(그 Mac 에 저장).
    RemoteRenameProject {
        machine: String,
        path: String,
    },
    /// 설정: 터미널 색 직접 입력(`#rrggbb`). true = 바탕, false = 기본 글자.
    TerminalColor {
        background: bool,
    },
}

/// 저장소 추가의 넣을 곳.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddTarget {
    Bucket(Bucket),
    NewGroup,
}

pub struct FoundItem {
    pub found: Found,
    pub already: bool,
    pub checked: bool,
}

pub enum Dialog {
    Prompt {
        purpose: PromptPurpose,
        title: String,
        field: Entity<TextField>,
    },
    AddRepos {
        root: String,
        items: Vec<FoundItem>,
        target: AddTarget,
        new_name: Entity<TextField>,
    },
    /// 모달 피커(`picker.rs`).
    Picker(PickerOverlay),
    /// 새 워크트리 폼.
    Worktree(Box<WorktreeForm>),
    /// 원격 머신 추가·편집(원격 머신 5단계).
    Machine(Box<super::machine_forms::MachineForm>),
    /// SSH Connection 추가·편집.
    Connection(Box<super::machine_forms::ConnectionForm>),
}

/// 새 워크트리 폼의 상태(현행 `NewWorktreeSheet` 의 필드·순서 그대로).
pub struct WorktreeForm {
    pub project: String,
    /// 서브모듈·폴더 안 저장소면 그 저장소, 아니면 None(프로젝트).
    pub repo_root: Option<String>,
    /// 워크트리 명령을 돌릴 저장소(제목·기본 위치의 기준).
    pub root: String,
    pub title: String,
    pub create_branch: bool,
    /// 새 브랜치 이름 입력.
    pub branch: Entity<TextField>,
    /// 기존 브랜치 고르기(빈 값 = 아직 안 골랐다).
    pub existing: String,
    /// 새 브랜치의 기준(빈 값 = 지금 HEAD).
    pub base: String,
    /// 놓을 위치 입력(빈 값 = 기본 위치).
    pub location: Entity<TextField>,
    /// 고를 수 있는 로컬 브랜치(지금 브랜치·이 저장소의 다른 워크트리가 쓰는 것 제외).
    pub branches: Vec<String>,
    /// 기준 후보(전체 브랜치 이름, 원격 포함 — `origin/main` 처럼).
    pub bases: Vec<String>,
    /// 설정의 setup 명령 이름들(없으면 토글을 숨긴다).
    pub setup_names: Vec<String>,
    pub run_setup: bool,
    pub error: Option<String>,
    pub creating: bool,
}

impl WorkspaceView {
    pub(super) fn new_field(
        &self,
        placeholder: String,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextField> {
        let field = cx.new(|cx| {
            let mut f = TextField::new(placeholder, window, cx);
            f.set_text(text, cx);
            f
        });
        cx.subscribe(&field, |view, _, event: &TextFieldEvent, cx| match event {
            TextFieldEvent::Submitted => view.confirm_dialog(cx),
            TextFieldEvent::Changed => view.picker_query_changed(cx),
            TextFieldEvent::Blurred => {}
        })
        .detach();
        field
    }

    pub(super) fn open_prompt(
        &mut self,
        purpose: PromptPurpose,
        title: String,
        initial: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let field = self.new_field(String::new(), initial, window, cx);
        window.focus(&field.focus_handle(cx));
        self.dialog = Some(Dialog::Prompt {
            purpose,
            title,
            field,
        });
        cx.notify();
    }

    pub(super) fn open_add_repos(
        &mut self,
        root: String,
        found: Vec<Found>,
        preset: Bucket,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = found
            .into_iter()
            .map(|found| {
                let already = self.projects.get(&found.path).is_some();
                FoundItem {
                    checked: !already,
                    already,
                    found,
                }
            })
            .collect();
        let base_name = root
            .rsplit('/')
            .find(|s| !s.is_empty())
            .unwrap_or(&root)
            .to_string();
        let new_name = self.new_field(tr("New Group Name"), &base_name, window, cx);
        self.dialog = Some(Dialog::AddRepos {
            root,
            items,
            target: AddTarget::Bucket(preset),
            new_name,
        });
        cx.notify();
    }

    /// 확인 없이 닫는다(Escape·바깥 클릭·다른 대화상자). 테마 피커의 미리보기는 피커와 함께 사라져 원래 테마로 돌아간다.
    pub(super) fn close_dialog(&mut self, cx: &mut Context<Self>) {
        if self.dialog.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn confirm_dialog(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.dialog.take() else {
            return;
        };
        match dialog {
            Dialog::Prompt {
                purpose: PromptPurpose::RemoteProjectAdd(machine),
                field,
                ..
            } => {
                let path = field.read(cx).text().trim().to_string();
                self.add_remote_project(machine, path, cx);
            }
            Dialog::Prompt { purpose, field, .. } => {
                let text = field.read(cx).text().trim().to_string();
                self.apply_prompt(purpose, &text, cx);
            }
            Dialog::Machine(form) => self.submit_machine_form(*form, cx),
            Dialog::Connection(form) => self.submit_connection_form(*form, cx),
            Dialog::AddRepos {
                root,
                items,
                target,
                new_name,
            } => {
                let name = new_name.read(cx).text().trim().to_string();
                self.add_found(&root, &items, target, &name);
            }
            Dialog::Picker(picker) => {
                let outcome = picker.state.confirm();
                self.apply_picker(picker.purpose, outcome, picker.window, cx);
            }
            Dialog::Worktree(form) => self.submit_worktree_form(*form, cx),
        }
        cx.notify();
    }

    fn apply_prompt(&mut self, purpose: PromptPurpose, text: &str, cx: &mut Context<Self>) {
        match purpose {
            PromptPurpose::TerminalColor { background } => {
                match super::settings::parse_hex_color(text) {
                    Some(hex) => self.save_terminal_color(
                        background,
                        super::settings::TerminalColor::Fixed(hex),
                        cx,
                    ),
                    None if text.is_empty() => {}
                    None => self.report_problem(
                        super::toast::ProblemKind::Error,
                        tr("Couldn't use that color"),
                        Some(tr("Enter a color like #1E1E1E.")),
                        cx,
                    ),
                }
            }
            PromptPurpose::NewGroup { then_move } => {
                if let Some(id) = self.sidebar.create_group(text, new_id())
                    && let Some(path) = then_move
                {
                    self.sidebar.move_project(
                        &path,
                        Bucket::Group(id),
                        None,
                        &mut self.projects,
                        &self.home,
                    );
                }
                self.save_sidebar();
            }
            PromptPurpose::RenameGroup(id) => {
                self.sidebar.rename_group(id, text);
                self.save_sidebar();
            }
            PromptPurpose::RenameProject(path) => {
                if !text.is_empty() {
                    self.projects.rename(&path, text, &self.home);
                    self.save_projects();
                }
            }
            PromptPurpose::ProjectIcon(path) => {
                if text.is_empty() {
                    self.sidebar.icons.remove(&path);
                } else {
                    self.sidebar.icons.insert(path, text.to_string());
                }
                self.save_sidebar();
            }
            PromptPurpose::RenameTab(id) => {
                if let Some(tab) = self.arrangement.tabs.iter_mut().find(|t| t.id == id) {
                    tab.title = (!text.is_empty()).then(|| text.to_string());
                }
            }
            PromptPurpose::RenameAgent(id) => {
                if text.is_empty() {
                    self.sidebar.agent_aliases.remove(&id);
                } else {
                    self.sidebar.agent_aliases.insert(id, text.to_string());
                }
                self.save_sidebar();
            }
            PromptPurpose::RenameSession(id) => {
                if let Some(feed) = &self.session_feed {
                    feed.rename_terminal(&id, text);
                }
            }
            file @ (PromptPurpose::NewFile(_) | PromptPurpose::NewFolder(_)) => {
                self.apply_file_prompt(file, text, cx)
            }
            PromptPurpose::RenameMachine(id) => {
                if let Some(machines) = self.machines() {
                    machines.rename_machine(&id, text);
                }
            }
            // 확인에서 바로 처리한다(`confirm_dialog`).
            PromptPurpose::RemoteProjectAdd(_) => {}
            PromptPurpose::RemoteRenameProject { machine, path } => {
                if !text.is_empty() {
                    self.rename_remote_project(&machine, &path, text, cx);
                }
            }
            remote @ (PromptPurpose::RemoteNewGroup { .. }
            | PromptPurpose::RemoteRenameGroup { .. }) => {
                if !text.is_empty()
                    && let Some(machines) = self.machines()
                {
                    super::remote_sidebar::apply_remote_group_prompt(&machines, &remote, text);
                }
            }
        }
    }

    /*
     * 원격 프로젝트 추가 (원격 머신 5단계)
     *
     * 변경 전 정책 - (새 기능) 원격 머신에 프로젝트를 더할 수 없었다.
     * 변경 후 정책 - 그 Mac 의 폴더 경로를 받아 그 머신 런타임에 `workspace.project.add {path}` 를 보낸다(그 Mac 앱이
     *   등록한다). 성공하면 그 머신 사이드바를 곧바로, 그리고 1초 뒤 한 번 더 받는다(그 Mac 앱이 사건을 처리할 틈).
     *   실패하면 알림.
     * 변경 이유 - 원격 머신에서 프로젝트 추가(사용자 확정 범위 2 — 경로 입력).
     * 영향 범위 - 그 머신의 프로젝트 목록. 이 Mac 목록은 그대로.
     */
    fn add_remote_project(&mut self, machine: String, path: String, cx: &mut Context<Self>) {
        if path.is_empty() {
            return;
        }
        let Some(machines) = self.machines() else {
            return;
        };
        let (tx, rx) = std::sync::mpsc::channel();
        machines.add_project(
            &machine,
            &path,
            Box::new(move |result| {
                let _ = tx.send(result);
            }),
        );
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { rx.recv().ok() })
                .await;
            let _ = view.update(cx, |view, cx| match result {
                Some(Ok(())) => {
                    machines.refresh_sidebar(&machine);
                    let later = machines.clone();
                    let id = machine.clone();
                    cx.spawn(async move |_, cx| {
                        cx.background_executor()
                            .timer(std::time::Duration::from_secs(1))
                            .await;
                        later.refresh_sidebar(&id);
                    })
                    .detach();
                }
                Some(Err(error)) => view.report_problem(
                    super::toast::ProblemKind::Error,
                    tr("Couldn't add the project"),
                    Some(super::session_requests::error_text(&error)),
                    cx,
                ),
                None => {}
            });
        })
        .detach();
    }

    /// 체크한 저장소를 추가하고 넣을 곳에 넣는다. 종류와 고른 폴더를 기록한다.
    fn add_found(&mut self, root: &str, items: &[FoundItem], target: AddTarget, new_name: &str) {
        let chosen: Vec<&Found> = items
            .iter()
            .filter(|i| i.checked && !i.already)
            .map(|i| &i.found)
            .collect();
        if chosen.is_empty() {
            return;
        }
        let bucket = match target {
            AddTarget::Bucket(bucket) => bucket,
            AddTarget::NewGroup => {
                let fallback = root.rsplit('/').find(|s| !s.is_empty()).unwrap_or(root);
                let name = if new_name.is_empty() {
                    fallback
                } else {
                    new_name
                };
                self.sidebar
                    .create_group(name, new_id())
                    .map_or(Bucket::Ungrouped, Bucket::Group)
            }
        };
        for found in chosen {
            let project = self
                .projects
                .add(&found.path, &self.home, now_reference_seconds());
            self.sidebar
                .move_project(&project.path, bucket, None, &mut self.projects, &self.home);
            self.sidebar.kinds.insert(
                project.path.clone(),
                Scanned {
                    kind: found.kind,
                    root: Some(root.to_string()),
                },
            );
            self.repos_refresh(&project.path);
        }
        self.save_projects();
        self.save_sidebar();
    }

    fn open_target_menu(
        &mut self,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut targets: Vec<(AddTarget, String)> = self
            .sidebar
            .groups
            .iter()
            .map(|g| (AddTarget::Bucket(Bucket::Group(g.id)), g.name.clone()))
            .collect();
        targets.push((AddTarget::NewGroup, tr("New Group…")));
        targets.push((AddTarget::Bucket(Bucket::Ungrouped), tr("Ungrouped")));
        let current = match &self.dialog {
            Some(Dialog::AddRepos { target, .. }) => Some(*target),
            _ => None,
        };
        let mut menu = super::context_menu::MenuBuilder::new();
        for (target, name) in targets {
            menu.item(name, move |view, _, cx| {
                if let Some(Dialog::AddRepos { target: t, .. }) = &mut view.dialog {
                    *t = target;
                }
                cx.notify();
            })
            .set_checked(Some(target) == current);
        }
        self.open_context_menu(menu, at, window, cx);
    }

    fn toggle_found(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(Dialog::AddRepos { items, .. }) = &mut self.dialog
            && let Some(item) = items.get_mut(index)
            && !item.already
        {
            item.checked = !item.checked;
            cx.notify();
        }
    }

    fn target_name(&self, target: AddTarget) -> String {
        match target {
            AddTarget::NewGroup => tr("New Group…"),
            AddTarget::Bucket(Bucket::Ungrouped) => tr("Ungrouped"),
            AddTarget::Bucket(Bucket::Group(id)) => self
                .sidebar
                .groups
                .iter()
                .find(|g| g.id == id)
                .map_or_else(|| tr("Ungrouped"), |g| g.name.clone()),
        }
    }

    pub(super) fn button(
        id: &'static str,
        label: String,
        primary: bool,
        colors: &UiColors,
        sizes: Sizes,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .px(sizes.spacing(5))
            .py(sizes.spacing(2))
            .rounded(sizes.px(base::RADIUS_MD))
            .text_size(sizes.px(base::FONT_BODY))
            .cursor_pointer()
            .when(primary, |b| {
                b.bg(colors.accent).text_color(colors.on_accent)
            })
            .when(!primary, |b| {
                b.bg(colors.surface).hover(|s| s.bg(colors.hover))
            })
            .child(label)
    }

    /// 대화상자가 있으면 창 전체를 덮는 층(바깥을 누르면 닫는다).
    pub(super) fn dialog_layer(
        &self,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let dialog = self.dialog.as_ref()?;
        let field_box = |field: &Entity<TextField>| {
            div()
                .h(sizes.px(base::CONTROL_MEDIUM + 4.0))
                .px(sizes.spacing(3))
                .flex()
                .items_center()
                .rounded(sizes.px(base::RADIUS_MD))
                .bg(colors.surface)
                .border_1()
                .border_color(colors.border)
                .text_size(sizes.px(base::FONT_BODY))
                .child(field.clone())
        };
        let actions = |ok: String, cx: &mut Context<Self>| {
            div()
                .flex()
                .justify_end()
                .gap(sizes.spacing(2))
                .child(
                    Self::button("dialog-cancel", tr("Cancel"), false, colors, sizes)
                        .on_click(cx.listener(|view, _, _, cx| view.close_dialog(cx))),
                )
                .child(
                    Self::button("dialog-ok", ok, true, colors, sizes)
                        .on_click(cx.listener(|view, _, _, cx| view.confirm_dialog(cx))),
                )
        };
        let card = match dialog {
            Dialog::Prompt { title, field, .. } => div()
                .w(sizes.px(320.0))
                .child(
                    div()
                        .text_size(sizes.px(base::FONT_HEADLINE))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title.clone()),
                )
                .child(field_box(field))
                .child(actions(tr("OK"), cx)),
            Dialog::AddRepos {
                root,
                items,
                target,
                new_name,
            } => {
                let rel = |path: &str| {
                    if path == root {
                        trf(
                            "%@ (root)",
                            &[root.rsplit('/').find(|s| !s.is_empty()).unwrap_or(root)],
                        )
                    } else {
                        path.strip_prefix(&format!("{root}/"))
                            .unwrap_or(path)
                            .to_string()
                    }
                };
                let rows = items.iter().enumerate().map(|(i, item)| {
                    let mark = if item.already || item.checked {
                        "checkmark.square.fill"
                    } else {
                        "square"
                    };
                    div()
                        .id(SharedString::from(format!("found-{i}")))
                        .flex()
                        .items_center()
                        .gap(sizes.spacing(3))
                        .px(sizes.spacing(2))
                        .py(sizes.spacing(1))
                        .rounded(sizes.px(base::RADIUS_SM))
                        .when(item.already, |r| r.opacity(0.5))
                        .when(!item.already, |r| {
                            r.cursor_pointer().hover(|s| s.bg(colors.hover)).on_click(
                                cx.listener(move |view, _, _, cx| view.toggle_found(i, cx)),
                            )
                        })
                        .child(glyph(
                            mark,
                            f32::from(sizes.px(13.0)),
                            colors.accent,
                            window,
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .truncate()
                                .child(rel(&item.found.path)),
                        )
                        .when(item.already, |r| r.child(badge(tr("Added"), colors, sizes)))
                        .when(item.found.kind == RepoKind::Submodule, |r| {
                            r.child(badge("submodule".into(), colors, sizes))
                        })
                });
                div()
                    .w(sizes.px(420.0))
                    .child(
                        div()
                            .text_size(sizes.px(base::FONT_HEADLINE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(trf("Found %@ repositories", &[&items.len().to_string()])),
                    )
                    .child(
                        div()
                            .text_size(sizes.px(base::FONT_FOOTNOTE))
                            .text_color(colors.fg_dim)
                            .truncate()
                            .child(root.clone()),
                    )
                    .child(
                        div()
                            .id("found-list")
                            .flex()
                            .flex_col()
                            .max_h(sizes.px(220.0))
                            .overflow_y_scroll()
                            .text_size(sizes.px(base::FONT_BODY))
                            .children(rows),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(sizes.spacing(3))
                            .text_size(sizes.px(base::FONT_BODY))
                            .child(tr("Add to"))
                            .child(
                                Self::button(
                                    "found-target",
                                    self.target_name(*target),
                                    false,
                                    colors,
                                    sizes,
                                )
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|view, e: &gpui::MouseDownEvent, window, cx| {
                                        cx.stop_propagation();
                                        view.open_target_menu(e.position, window, cx);
                                    }),
                                ),
                            ),
                    )
                    .when(*target == AddTarget::NewGroup, |c| {
                        c.child(field_box(new_name))
                    })
                    .child(actions(tr("Add"), cx))
            }
            Dialog::Picker(picker) => self.picker_card(picker, colors, sizes, window, cx),
            Dialog::Worktree(form) => self.worktree_card(form, colors, sizes, window, cx),
            Dialog::Machine(form) => self.form_card(
                tr(if form.editing.is_some() {
                    "Edit Machine"
                } else {
                    "Add Machine"
                }),
                vec![
                    (tr("Name"), form.name.clone()),
                    (tr("Address"), form.host.clone()),
                    (tr("Port"), form.port.clone()),
                    (tr("Fingerprint"), form.fingerprint.clone()),
                ],
                form.error.as_ref(),
                form.probe.as_ref(),
                tr(if form.editing.is_some() {
                    "Save"
                } else {
                    "Add"
                }),
                colors,
                sizes,
                cx,
            ),
            Dialog::Connection(form) => self.form_card(
                tr(if form.editing.is_some() {
                    "Edit SSH Connection"
                } else {
                    "Add SSH Connection"
                }),
                vec![
                    (tr("Name"), form.name.clone()),
                    (tr("Host"), form.target.clone()),
                    (tr("User"), form.user.clone()),
                    (tr("Port"), form.port.clone()),
                    (tr("Key File"), form.identity.clone()),
                ],
                form.error.as_ref(),
                form.probe.as_ref(),
                tr(if form.editing.is_some() {
                    "Save"
                } else {
                    "Add"
                }),
                colors,
                sizes,
                cx,
            ),
        };
        let picker = matches!(dialog, Dialog::Picker(_));
        let viewport = window.viewport_size();
        let (_, picker_top, _, _) = super::picker::placement(
            f32::from(viewport.width),
            f32::from(viewport.height),
            sizes.factor(),
        );
        Some(
            div()
                .id("dialog-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .bg(colors.backdrop)
                .flex()
                .flex_col()
                .items_center()
                // 피커는 창 위쪽, 나머지는 가운데.
                .when(picker, |b| b.pt(px(picker_top)))
                .when(!picker, |b| b.justify_center())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, _, cx| view.close_dialog(cx)),
                )
                .on_key_down(cx.listener(|view, e: &gpui::KeyDownEvent, window, cx| {
                    if e.keystroke.key == "escape" {
                        view.close_dialog(cx);
                    } else if (e.keystroke.key == "tab"
                        && view.form_tab(e.keystroke.modifiers.shift, window, cx))
                        || view.picker_key(&e.keystroke, cx)
                    {
                        cx.stop_propagation();
                    }
                }))
                .child(
                    card.id("dialog-card")
                        .flex()
                        .flex_col()
                        .when(!picker, |c| {
                            c.gap(sizes.spacing(4))
                                .p(sizes.spacing(7))
                                .rounded(sizes.px(base::RADIUS_XL))
                        })
                        .bg(colors.raised())
                        .border_1()
                        .border_color(colors.border)
                        .shadow(Elevation::Modal.shadows(colors.bg))
                        .text_color(colors.fg)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
                )
                .into_any_element(),
        )
    }
    /// 새 워크트리 폼 카드(폭 480, 현행 시트의 행 구성). 브랜치·기준은 눌러서 고른다(컨텍스트 메뉴 재사용).
    fn worktree_card(
        &self,
        form: &WorktreeForm,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        use super::context_menu::MenuBuilder;

        let row_h = sizes.px(base::CONTROL_MEDIUM + 4.0);
        let picker = |id: &'static str, text: String, muted: bool| {
            div()
                .id(id)
                .h(row_h)
                .w_full()
                .flex()
                .items_center()
                .gap(sizes.px(6.0))
                .px(sizes.spacing(3))
                .rounded(sizes.px(base::RADIUS_MD))
                .bg(colors.surface)
                .border_1()
                .border_color(colors.border)
                .text_size(sizes.px(base::FONT_BODY))
                .cursor_pointer()
                .hover(|s| s.bg(colors.hover))
                .when(muted, |d| d.text_color(colors.fg_dim))
                .child(div().flex_1().min_w(px(0.0)).truncate().child(text))
                .child(glyph(
                    "chevron.up.chevron.down",
                    f32::from(sizes.px(9.0)),
                    colors.fg_muted,
                    window,
                ))
        };
        let input = |field: &Entity<TextField>| {
            div()
                .h(row_h)
                .px(sizes.spacing(3))
                .flex()
                .items_center()
                .rounded(sizes.px(base::RADIUS_MD))
                .bg(colors.surface)
                .border_1()
                .border_color(colors.border)
                .text_size(sizes.px(base::FONT_BODY))
                .child(field.clone())
        };
        let row = |label: String, control: AnyElement| {
            div()
                .flex()
                .items_center()
                .gap(sizes.spacing(3))
                .child(
                    div()
                        .w(sizes.px(56.0))
                        .flex_none()
                        .text_size(sizes.px(base::FONT_FOOTNOTE))
                        .text_color(colors.fg_dim)
                        .child(label),
                )
                .child(div().flex_1().min_w(px(0.0)).child(control))
        };
        let segment = |id: &'static str, text: String, active: bool| {
            div()
                .id(id)
                .flex_1()
                .h(row_h)
                .flex()
                .items_center()
                .justify_center()
                .rounded(sizes.px(base::RADIUS_MD))
                .text_size(sizes.px(base::FONT_BODY))
                .cursor_pointer()
                .when(active, |d| d.bg(colors.accent).text_color(colors.on_accent))
                .when(!active, |d| {
                    d.bg(colors.surface)
                        .text_color(colors.fg)
                        .hover(|s| s.bg(colors.hover))
                })
                .child(text)
        };

        let typed = form.branch.read(cx).text().trim().to_string();
        let branch_ready = if form.create_branch {
            !typed.is_empty()
        } else {
            !form.existing.is_empty()
        };
        let new_segment = segment("wt-seg-new", tr("New Branch"), form.create_branch).on_click(
            cx.listener(|view, _, _, cx| {
                if let Some(Dialog::Worktree(f)) = &mut view.dialog {
                    f.create_branch = true;
                    f.error = None;
                }
                cx.notify();
            }),
        );
        let existing_segment = segment(
            "wt-seg-existing",
            tr("Existing Branch"),
            !form.create_branch,
        )
        .on_click(cx.listener(|view, _, _, cx| {
            if let Some(Dialog::Worktree(f)) = &mut view.dialog {
                f.create_branch = false;
                f.error = None;
            }
            cx.notify();
        }));

        let branch_control = if form.create_branch {
            input(&form.branch).into_any_element()
        } else {
            let label = if form.existing.is_empty() {
                tr("Select")
            } else {
                form.existing.clone()
            };
            picker("wt-branch", label, form.existing.is_empty())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, event: &gpui::MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        let options = match &view.dialog {
                            Some(Dialog::Worktree(f)) => f.branches.clone(),
                            _ => Vec::new(),
                        };
                        let mut menu = MenuBuilder::new();
                        if options.is_empty() {
                            menu.item(tr("No branches to choose"), |_, _, _| {});
                        }
                        for name in options {
                            let pick = name.clone();
                            menu.item(name, move |view, _, cx| {
                                if let Some(Dialog::Worktree(f)) = &mut view.dialog {
                                    f.existing = pick.clone();
                                    f.error = None;
                                }
                                cx.notify();
                            });
                        }
                        view.open_context_menu(menu, event.position, window, cx);
                    }),
                )
                .into_any_element()
        };

        let base_control = if form.create_branch {
            let label = if form.base.is_empty() {
                tr("Current HEAD")
            } else {
                form.base.clone()
            };
            picker("wt-base", label, form.base.is_empty())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, event: &gpui::MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        let (bases, current) = match &view.dialog {
                            Some(Dialog::Worktree(f)) => (f.bases.clone(), f.base.clone()),
                            _ => (Vec::new(), String::new()),
                        };
                        let mut menu = MenuBuilder::new();
                        menu.item(tr("Current HEAD"), move |view, _, cx| {
                            if let Some(Dialog::Worktree(f)) = &mut view.dialog {
                                f.base.clear();
                            }
                            cx.notify();
                        })
                        .set_checked(current.is_empty());
                        menu.separator();
                        for name in bases {
                            let pick = name.clone();
                            let checked = name == current;
                            menu.item(name, move |view, _, cx| {
                                if let Some(Dialog::Worktree(f)) = &mut view.dialog {
                                    f.base = pick.clone();
                                }
                                cx.notify();
                            })
                            .set_checked(checked);
                        }
                        view.open_context_menu(menu, event.position, window, cx);
                    }),
                )
                .into_any_element()
        } else {
            div()
                .h(row_h)
                .flex()
                .items_center()
                .text_size(sizes.px(base::FONT_FOOTNOTE))
                .text_color(colors.fg_dim)
                .child(tr("Checks out the selected branch as it is"))
                .into_any_element()
        };

        let branch_for_default = if form.create_branch && !typed.is_empty() {
            typed.as_str()
        } else if !form.create_branch && !form.existing.is_empty() {
            form.existing.as_str()
        } else {
            "new"
        };
        let fallback =
            beamlink_git::default_location(std::path::Path::new(&form.root), branch_for_default);
        let default_hint = div()
            .pl(sizes.px(68.0))
            .text_size(sizes.px(base::FONT_CAPTION))
            .text_color(colors.fg_muted)
            .truncate()
            .child(trf("Default: %@", &[&fallback.display().to_string()]));

        let setup_row = (!form.setup_names.is_empty()).then(|| {
            let setup_line = form.setup_names.join(", ");
            div()
                .id("wt-setup")
                .flex()
                .items_center()
                .gap(sizes.spacing(3))
                .cursor_pointer()
                .on_click(cx.listener(|view, _, _, cx| {
                    if let Some(Dialog::Worktree(f)) = &mut view.dialog {
                        f.run_setup = !f.run_setup;
                    }
                    cx.notify();
                }))
                .child(glyph(
                    if form.run_setup {
                        "checkmark.square.fill"
                    } else {
                        "square"
                    },
                    f32::from(sizes.px(12.0)),
                    colors.accent,
                    window,
                ))
                .child(
                    div()
                        .text_size(sizes.px(base::FONT_FOOTNOTE))
                        .child(trf("Run setup: %@", &[&setup_line])),
                )
        });

        let ok_label = if form.creating {
            tr("Creating…")
        } else {
            tr("Create")
        };
        let enabled = branch_ready && !form.creating;
        let cancel = Self::button("wt-cancel", tr("Cancel"), false, colors, sizes)
            .on_click(cx.listener(|view, _, _, cx| view.close_dialog(cx)));
        let ok = Self::button("wt-create", ok_label, true, colors, sizes)
            .when(enabled, |b| {
                b.on_click(cx.listener(|view, _, _, cx| view.confirm_dialog(cx)))
            })
            .when(!enabled, |b| b.opacity(0.5));

        let mut card = div()
            .w(sizes.px(480.0))
            .flex()
            .flex_col()
            .gap(sizes.spacing(4))
            .child(
                div()
                    .text_size(sizes.px(base::FONT_HEADLINE))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(form.title.clone()),
            )
            .child(new_segment)
            .child(existing_segment)
            .child(row(tr("Branch"), branch_control))
            .child(row(tr("Base"), base_control))
            .child(row(
                tr("Location"),
                input(&form.location).into_any_element(),
            ))
            .child(default_hint);
        if let Some(setup) = setup_row {
            card = card.child(setup);
        }
        if let Some(error) = &form.error {
            card = card.child(
                div()
                    .text_size(sizes.px(base::FONT_CAPTION))
                    .text_color(colors.danger)
                    .child(error.clone()),
            );
        }
        card.child(
            div()
                .flex()
                .justify_end()
                .gap(sizes.spacing(2))
                .child(cancel)
                .child(ok),
        )
    }
}

/// 새 그룹 id(시스템 난수 UUID).
fn new_id() -> Uuid {
    beamlink_host::random_uuid(&mut beamlink_host::SystemRandom)
}

fn badge(text: String, colors: &UiColors, sizes: Sizes) -> gpui::Div {
    div()
        .px(sizes.spacing(2))
        .rounded(sizes.px(base::RADIUS_SM))
        .bg(colors.surface)
        .text_size(sizes.px(base::FONT_CAPTION))
        .text_color(colors.fg_muted)
        .child(text)
}
