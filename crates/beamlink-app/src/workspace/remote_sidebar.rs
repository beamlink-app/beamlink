//! 사이드바 맨 위 머신 묶음과 원격 머신 행(원격 머신 5단계).
//!
//! - 맨 위 묶음 줄([`crate::remote::sections`]): 이름·주소·상태 점·펼침 화살표. 원격을 펼치면 붙는다(접힌 원격은
//!   붙지 않는다). 앱을 켤 때 펼쳐져 있던 머신은 창이 처음 그릴 때 한 번만 붙는다(끊거나 실패한 뒤 자꾸 붙지 않게).
//! - 원격 머신 아래: 그 머신의 `sidebar.get` 사본(그룹·정렬·프로젝트·폴더)과 세션 표로 그린다. 그룹·접힘·이동은
//!   `sidebar.update`([`super::machine_hub::Machines::update_sidebar`]). 이 Mac 파일 시스템 동작(Finder·폴더 추가·
//!   저장소 다시 읽기·워크트리·파일·git)은 두지 않는다. 다른 머신의 묶음으로 끌어 놓을 수 없다.
//! - 세션 행을 누르면 그 세션을 원격 탭으로 연다. `+` 는 그 폴더에서 원격 새 세션.

use std::collections::HashMap;
use std::sync::Arc;

use beamlink_protocol::Uuid;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, FontWeight, Hsla, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    Window, div, px,
};

use crate::l10n::tr;
use crate::remote::sections::{self, LinkStatus, Section as MachineSection, Target};

use super::context_menu::MenuBuilder;
use super::dialog::PromptPurpose;
use super::machine_hub::{Machines, RemoteSidebar, link_error_text};
use super::model::projects::Project;
use super::model::sessions::{Session, SessionTable};
use super::model::sidebar::{Bucket, Row, Section, folder_key, project_key, worktree_key};
use super::model::worktrees::{Folder, FolderIndex, branches, project_folders, shows_folder_rows};
use super::project_sidebar::{CHEVRON_ICON_GAP, DragGhost, DraggedProject, accepts_drop, text_tip};
use super::style::colors::UiColors;
use super::style::metrics::{Sizes, base};
use super::tab_strip::status_color;
use super::view::{WorkspaceView, glyph};

/// 들여쓴 하위 목록의 왼쪽 여백(이 Mac 사이드바 `TAB_INDENT` 와 같은 값 — 2026-12-15 26 → 18).
const CHILD_INDENT: f32 = 18.0;
/// 머신 아래 그룹 섹션의 들여쓰기(2026-12-15: 머신 소속이 보이게).
const GROUP_SECTION_INDENT: f32 = 10.0;
/// 행 사이 간격(이 Mac 사이드바와 같은 값).
const ROW_GAP: f32 = 2.0;

/// 맨 위 묶음 줄의 상태 점 색.
pub fn status_dot(status: LinkStatus, colors: &UiColors) -> Hsla {
    match status {
        LinkStatus::Connected => colors.diff_added,
        LinkStatus::Connecting | LinkStatus::AwaitingApproval => colors.warning,
        LinkStatus::NeedsAttention => colors.danger,
        LinkStatus::Disconnected => colors.fg_dim,
    }
}

/// 상태 한 줄(툴팁·안내).
pub fn status_text(status: LinkStatus) -> String {
    tr(match status {
        LinkStatus::Connected => "Connected",
        LinkStatus::Connecting => "Connecting…",
        LinkStatus::AwaitingApproval => "Waiting for approval on that Mac",
        LinkStatus::NeedsAttention => "Needs attention",
        LinkStatus::Disconnected => "Not connected",
    })
}

/// 원격 세션을 그 머신의 폴더(세션 cwd 를 품은 가장 깊은 프로젝트·워크트리 폴더)로 묶는다. 어느 폴더에도 없는
/// 세션은 둘째 값(기타). 순서는 세션 표 순서(id 순).
pub fn sessions_by_folder(
    remote: &RemoteSidebar,
    sessions: &SessionTable,
) -> (HashMap<String, Vec<Session>>, Vec<Session>) {
    let index = FolderIndex::new(&remote.projects, &remote.worktrees);
    let mut by_folder: HashMap<String, Vec<Session>> = HashMap::new();
    let mut loose = Vec::new();
    for session in sessions.sessions.values() {
        match session.cwd.as_deref().and_then(|cwd| index.owner(cwd)) {
            Some((folder, _)) => by_folder
                .entry(folder.to_string())
                .or_default()
                .push(session.clone()),
            None => loose.push(session.clone()),
        }
    }
    (by_folder, loose)
}

/// 원격 머신 하나를 그릴 때 함께 쓰는 값.
struct RemoteContext<'a> {
    machine: &'a str,
    remote: &'a RemoteSidebar,
    by_folder: &'a HashMap<String, Vec<Session>>,
}

impl RemoteContext<'_> {
    fn trees(&self, project: &str) -> &[Folder] {
        self.remote
            .worktrees
            .get(project)
            .map_or(&[], Vec::as_slice)
    }

    fn is_home(&self, path: &str) -> bool {
        self.remote.projects.is_home(path, &self.remote.home)
    }
}

impl WorkspaceView {
    /*
     * 맨 위 묶음 줄 목록 (원격 머신 5단계)
     *
     * 변경 전 정책 - (새 기능) 사이드바 맨 위에는 이 Mac 의 그룹뿐이었다.
     * 변경 후 정책 - 등록한 머신·Connection 이 있으면 이 Mac → 머신 → Connection 묶음 줄을 둔다(없으면 빈 목록 —
     *   지금 모습 그대로). 펼쳐 둔 원격 머신은 이 창에서 처음 그릴 때 한 번 붙는다. 그 뒤로는 펼침·"연결"·"다시 연결"
     *   때만 붙는다.
     * 변경 이유 - 접힌 원격은 붙지 않고(자원 최소), 펼쳐 둔 것은 다시 열어도 보이게.
     * 영향 범위 - 펼친 사이드바의 맨 위 묶음과 원격 연결 시작 시점.
     */
    pub(super) fn machine_sections(&mut self, searching: bool) -> Vec<MachineSection> {
        let Some(machines) = self.machines() else {
            return Vec::new();
        };
        let book = machines.book();
        let list = sections::sections(
            &book,
            &machines.statuses(),
            &self.sidebar.collapsed,
            searching,
            &tr("This Mac"),
        );
        for section in &list {
            if let Target::Machine(id) = &section.target
                && section.open
                && !searching
                && self.machines_started.insert(id.clone())
            {
                // 그리면서 저절로 붙는 것이라 토큰이 없어도 상대 Mac 에 페어링을 요청하지 않는다.
                machines.want_quietly(id);
            }
        }
        list
    }

    fn toggle_machine(&mut self, target: &Target, cx: &mut Context<Self>) {
        let opened = sections::toggle(target, &mut self.sidebar.collapsed);
        self.save_sidebar();
        if opened
            && let Target::Machine(id) = target
            && let Some(machines) = self.machines()
        {
            self.machines_started.insert(id.clone());
            machines.want(id);
        }
        cx.notify();
    }

    /// 맨 위 묶음 줄 하나: 아이콘·이름·주소·상태 점·펼침 화살표. 오른쪽 단추는 메뉴.
    pub(super) fn machine_head(
        &self,
        section: &MachineSection,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let target = section.target.clone();
        let symbol = match target {
            Target::Local => "laptopcomputer",
            Target::Machine(_) => "desktopcomputer",
            Target::Connection(_) => "server.rack",
        };
        let local = target == Target::Local;
        // Connection 은 접속 목록 항목: 펼침·상태 점 없이 줄 끝 + 단추로 새 ssh 탭.
        let bookmark = matches!(target, Target::Connection(_));
        let mut tip = vec![section.name.clone()];
        if !section.detail.is_empty() {
            tip.push(section.detail.clone());
        }
        // 옛 판 Mac: 줄에 '업데이트 필요' 를 달고 툴팁에 안내 문구(사용자 승인 B4).
        let outdated = match &target {
            Target::Machine(id) => self
                .machines()
                .and_then(|m| super::machine_hub::outdated_notice(m.error(id).as_ref())),
            _ => None,
        };
        if bookmark {
            tip.push(tr("Use + to connect in a new tab."));
        } else if let Some((_, notice)) = &outdated {
            tip.push(notice.clone());
        } else if !local {
            tip.push(status_text(section.status));
        }
        let detail = match &outdated {
            Some((badge, _)) => badge.clone(),
            None => section.detail.clone(),
        };
        let click_target = target.clone();
        let menu_target = target.clone();
        let connect_target = target.clone();
        let row_group = SharedString::from(format!("machine-head-group-{}", target.collapse_key()));
        div()
            .id(SharedString::from(format!(
                "machine-head-{}",
                target.collapse_key()
            )))
            .group(row_group.clone())
            .flex()
            .items_center()
            .gap(sizes.px(6.0))
            .px(sizes.px(8.0))
            .py(sizes.px(5.0))
            .mt(sizes.spacing(1))
            .rounded(sizes.px(base::RADIUS_MD))
            .text_size(sizes.px(base::FONT_BODY))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(colors.fg)
            .cursor_pointer()
            .hover(|s| s.bg(colors.hover))
            .tooltip(text_tip(tip, colors))
            /*
             * SSH 연결 행: 누르면 열지 않고 + 단추로 연다 (2026-12-16, 변경)
             *
             * 변경 전 정책 - 연결 행을 누르면 바로 새 ssh 탭을 열었다.
             * 변경 후 정책 - 행을 눌러도 아무 일도 하지 않고(아래 묶인 탭을 고르는 자리), 행 끝 + 단추(마우스를
             *   올렸을 때 보임)로 새 탭을 연다.
             * 변경 이유 - 묶인 탭을 보려고 행을 누를 때마다 탭이 늘었다.
             * 영향 범위 - 사이드바 Connection 행. 머신 행의 펼치기는 그대로.
             */
            .on_click(cx.listener(move |view, _, _, cx| match &click_target {
                Target::Connection(_) => {}
                other => view.toggle_machine(other, cx),
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    view.open_machine_menu(menu_target.clone(), event.position, window, cx);
                }),
            )
            .child(glyph(
                symbol,
                f32::from(sizes.px(13.0)),
                colors.fg_muted,
                window,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .items_center()
                    .gap(sizes.px(6.0))
                    .child(
                        div()
                            .min_w(px(0.0))
                            .flex_shrink()
                            .truncate()
                            .child(section.name.clone()),
                    )
                    .when(!detail.is_empty(), |d| {
                        d.child(
                            div()
                                .min_w(px(0.0))
                                .flex_shrink()
                                .truncate()
                                .text_size(sizes.px(base::FONT_FOOTNOTE))
                                .font_weight(FontWeight::NORMAL)
                                .text_color(if outdated.is_some() {
                                    colors.warning
                                } else {
                                    colors.fg_dim
                                })
                                .child(detail),
                        )
                    }),
            )
            .when(!local && !bookmark, |r| {
                r.child(
                    div()
                        .flex_none()
                        .size(sizes.px(7.0))
                        .rounded_full()
                        .bg(status_dot(section.status, colors)),
                )
            })
            .when(bookmark, |r| {
                r.child(
                    div()
                        .id(SharedString::from(format!(
                            "connection-new-tab-{}",
                            connect_target.collapse_key()
                        )))
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(sizes.px(16.0))
                        .rounded(sizes.px(base::RADIUS_SM))
                        .opacity(0.0)
                        .group_hover(row_group, |s| s.opacity(1.0))
                        .hover(|s| s.bg(colors.hover))
                        .tooltip(text_tip(vec![tr("Connect in New Tab")], colors))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            cx.stop_propagation();
                            if let Target::Connection(id) = &connect_target {
                                view.open_connection(id, cx);
                            }
                        }))
                        .child(glyph(
                            "plus",
                            f32::from(sizes.px(9.0)),
                            colors.fg_muted,
                            window,
                        )),
                )
            })
            .when(!bookmark, |r| {
                r.child(glyph(
                    if section.open {
                        "chevron.down"
                    } else {
                        "chevron.right"
                    },
                    f32::from(sizes.px(9.0)),
                    colors.fg_dim,
                    window,
                ))
            })
            .into_any_element()
    }

    /// 맨 위 묶음 줄 메뉴: 이 Mac 은 추가 항목, 머신은 연결/끊기·새 세션·프로젝트 추가·새 그룹·편집·이름 바꾸기·
    /// 삭제, Connection 은 새 탭으로 접속·편집·삭제.
    fn open_machine_menu(
        &mut self,
        target: Target,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(machines) = self.machines() else {
            return;
        };
        let mut menu = MenuBuilder::new();
        match target {
            Target::Local => {
                menu.item(tr("Add Machine…"), |view, window, cx| {
                    view.open_machine_form(None, window, cx);
                });
                menu.item(tr("Add SSH Connection…"), |view, window, cx| {
                    view.open_connection_form(None, window, cx);
                });
            }
            Target::Machine(id) => {
                let status = machines.status(&id);
                let home = machines
                    .view(&id)
                    .and_then(|v| v.sidebar)
                    .map(|s| s.home)
                    .filter(|h| !h.is_empty());
                if status == LinkStatus::Connected {
                    if let Some(home) = home {
                        let m = id.clone();
                        menu.item(tr("New Session"), move |view, _, cx| {
                            view.new_remote_session(&m, &home, cx);
                        });
                    }
                    let m = id.clone();
                    menu.item(tr("Add Project…"), move |view, window, cx| {
                        view.open_prompt(
                            PromptPurpose::RemoteProjectAdd(m.clone()),
                            tr("Folder path on that Mac"),
                            "",
                            window,
                            cx,
                        );
                    });
                    let m = id.clone();
                    menu.item(tr("New Group…"), move |view, window, cx| {
                        view.open_prompt(
                            PromptPurpose::RemoteNewGroup {
                                machine: m.clone(),
                                then_move: None,
                            },
                            tr("New Group"),
                            "",
                            window,
                            cx,
                        );
                    });
                    menu.separator();
                    let m = id.clone();
                    menu.item(tr("Disconnect"), move |view, _, cx| {
                        if let Some(machines) = view.machines() {
                            machines.disconnect(&m);
                        }
                        cx.notify();
                    });
                } else if matches!(
                    status,
                    LinkStatus::Connecting | LinkStatus::AwaitingApproval
                ) {
                    let m = id.clone();
                    menu.item(tr("Stop Connecting"), move |view, _, cx| {
                        if let Some(machines) = view.machines() {
                            machines.disconnect(&m);
                        }
                        cx.notify();
                    });
                } else {
                    let m = id.clone();
                    menu.item(tr("Connect"), move |view, _, cx| {
                        if let Some(machines) = view.machines() {
                            view.machines_started.insert(m.clone());
                            machines.want(&m);
                        }
                        cx.notify();
                    });
                }
                menu.separator();
                let m = id.clone();
                menu.item(tr("Edit…"), move |view, window, cx| {
                    view.open_machine_form(Some(m.clone()), window, cx);
                });
                let m = id.clone();
                let name = machines.name(&id).unwrap_or_default();
                menu.item(tr("Rename…"), move |view, window, cx| {
                    view.open_prompt(
                        PromptPurpose::RenameMachine(m.clone()),
                        tr("Rename Machine"),
                        &name,
                        window,
                        cx,
                    );
                });
                menu.separator();
                menu.item(tr("Remove Machine…"), move |view, window, cx| {
                    view.confirm_remove_machine(id.clone(), window, cx);
                })
                .set_destructive();
            }
            Target::Connection(id) => {
                let c = id.clone();
                menu.item(tr("Connect in New Tab"), move |view, _, cx| {
                    view.open_connection(&c, cx);
                });
                menu.separator();
                let c = id.clone();
                menu.item(tr("Edit…"), move |view, window, cx| {
                    view.open_connection_form(Some(c.clone()), window, cx);
                });
                menu.separator();
                menu.item(tr("Remove Connection…"), move |view, window, cx| {
                    view.confirm_remove_connection(id.clone(), window, cx);
                })
                .set_destructive();
            }
        }
        self.open_context_menu(menu, at, window, cx);
    }

    /// 머신 삭제 확인: 목록·연결·Keychain 토큰을 지우고, 그 머신의 펼침 기억도 거둔다.
    fn confirm_remove_machine(&self, id: String, window: &Window, cx: &mut Context<Self>) {
        let name = self.machine_name(&id).unwrap_or_default();
        let app = cx.to_async();
        let view = cx.entity().downgrade();
        crate::alerts::remove_machine(&name).show(window, move |choice| {
            if choice != 0 {
                return;
            }
            let _ = view.update(&mut app.clone(), |view, cx| {
                if let Some(machines) = view.machines() {
                    machines.remove_machine(&id);
                }
                sections::forget(&Target::Machine(id.clone()), &mut view.sidebar.collapsed);
                view.machines_started.remove(&id);
                view.save_sidebar();
                cx.notify();
            });
        });
    }

    fn confirm_remove_connection(&self, id: String, window: &Window, cx: &mut Context<Self>) {
        let Some(machines) = self.machines() else {
            return;
        };
        let name = machines
            .book()
            .connection(&id)
            .map(|c| c.name.clone())
            .unwrap_or_default();
        let app = cx.to_async();
        let view = cx.entity().downgrade();
        crate::alerts::remove_connection(&name).show(window, move |choice| {
            if choice != 0 {
                return;
            }
            let _ = view.update(&mut app.clone(), |view, cx| {
                if let Some(machines) = view.machines() {
                    machines.remove_connection(&id);
                }
                cx.notify();
            });
        });
    }

    /// 원격 머신의 그룹을 지울지 확인한 뒤 그 머신에서 지운다(안의 프로젝트는 그 머신의 미분류로).
    fn confirm_delete_remote_group(
        &self,
        machine: String,
        group: Uuid,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(remote) = self
            .machines()
            .and_then(|m| m.view(&machine))
            .and_then(|v| v.sidebar)
        else {
            return;
        };
        let Some(found) = remote.sidebar.groups.iter().find(|g| g.id == group) else {
            return;
        };
        let alert = crate::alerts::delete_group(&found.name, found.members.len());
        let app = cx.to_async();
        let view = cx.entity().downgrade();
        alert.show(window, move |choice| {
            if choice != 0 {
                return;
            }
            let _ = view.update(&mut app.clone(), |view, cx| {
                if let Some(machines) = view.machines() {
                    machines.update_sidebar(&machine, |s| {
                        s.delete_group(group);
                    });
                }
                cx.notify();
            });
        });
    }

    /// 원격 프로젝트를 그 머신의 다른 묶음으로(수동 순서는 그 머신의 프로젝트 파일이라 바꾸지 않는다).
    fn move_remote_project(
        &mut self,
        machine: &str,
        path: &str,
        bucket: Bucket,
        cx: &mut Context<Self>,
    ) {
        let Some(machines) = self.machines() else {
            return;
        };
        let Some(remote) = machines.view(machine).and_then(|v| v.sidebar) else {
            return;
        };
        let mut projects = remote.projects.clone();
        let home = remote.home.clone();
        let path = path.to_string();
        machines.update_sidebar(machine, move |s| {
            s.move_project(&path, bucket, None, &mut projects, &home);
        });
        cx.notify();
    }

    /// 원격 사이드바 상태 하나를 바꾼다(그 머신에 저장).
    fn edit_remote_sidebar(
        &mut self,
        machine: &str,
        change: impl FnOnce(&mut super::model::sidebar::SidebarState),
        cx: &mut Context<Self>,
    ) {
        if let Some(machines) = self.machines() {
            machines.update_sidebar(machine, change);
        }
        cx.notify();
    }

    /// 원격 머신 묶음 아래: 상태 안내 + 그 머신의 Home·그룹·미분류·기타 세션.
    pub(super) fn remote_machine_rows(
        &self,
        machine: &str,
        query: &str,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(machines) = self.machines() else {
            return Vec::new();
        };
        let status = machines.status(machine);
        let mut out = Vec::new();
        if let Some(line) = machine_note(&machines, machine, status) {
            out.push(note_row(line, colors, sizes));
        }
        // 잠든 Mac 깨우기: 같은 LAN 에서 붙어 본 적 있어 주소를 알 때만.
        if machines.can_wake(machine) {
            let wake_target = machine.to_string();
            out.push(
                div()
                    .id(SharedString::from(format!("remote-wake-{machine}")))
                    .mx(sizes.px(8.0))
                    .px(sizes.px(6.0))
                    .py(sizes.px(3.0))
                    .rounded(sizes.px(base::RADIUS_MD))
                    .text_size(sizes.px(base::FONT_FOOTNOTE))
                    .text_color(colors.accent)
                    .cursor_pointer()
                    .hover(|s| s.bg(colors.hover))
                    .tooltip(text_tip(
                        vec![tr(
                            "Sends a wake signal on this network, then connects again.",
                        )],
                        colors,
                    ))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if let Some(machines) = view.machines() {
                            machines.wake(&wake_target);
                        }
                        cx.notify();
                    }))
                    .child(tr("Wake this Mac"))
                    .into_any_element(),
            );
        }
        let Some(view) = machines.view(machine) else {
            return out;
        };
        let Some(remote) = view.sidebar else {
            return out;
        };
        let searching = !query.trim().is_empty();
        let ungrouped = tr("Ungrouped");
        let sections = remote.sidebar.sections(
            &remote.projects,
            &remote.home,
            query,
            &|p| branches(remote.worktrees.get(p).map_or(&[], Vec::as_slice)),
            &ungrouped,
        );
        let (by_folder, loose) = sessions_by_folder(&remote, &view.sessions);
        let ctx = RemoteContext {
            machine,
            remote: &remote,
            by_folder: &by_folder,
        };
        let homes: Vec<Project> = remote
            .projects
            .projects
            .iter()
            .filter(|p| ctx.is_home(&p.path))
            .cloned()
            .collect();
        for home in &homes {
            out.push(self.remote_project_row(
                &ctx,
                home,
                Bucket::Ungrouped,
                0,
                colors,
                sizes,
                window,
                cx,
            ));
        }
        for section in &sections {
            out.push(self.remote_section(&ctx, section, searching, colors, sizes, window, cx));
        }
        if !searching && !loose.is_empty() {
            let folder = remote.home.clone();
            out.push(
                div()
                    .pl(sizes.px(14.0))
                    .pt(sizes.spacing(2))
                    .text_size(sizes.px(base::FONT_FOOTNOTE))
                    .text_color(colors.fg_dim)
                    .child(tr("Other Sessions"))
                    .into_any_element(),
            );
            out.push(self.remote_session_list(machine, &folder, &loose, colors, sizes, window, cx));
        }
        out
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "render helper takes the shared style values"
    )]
    fn remote_section(
        &self,
        ctx: &RemoteContext<'_>,
        section: &Section,
        searching: bool,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let bucket = section.bucket;
        let machine = ctx.machine.to_string();
        let toggle_machine = machine.clone();
        let menu_machine = machine.clone();
        let drop_machine = machine.clone();
        let drop_target = machine.clone();
        let head = div()
            .id(SharedString::from(format!(
                "remote-bucket-{machine}-{}",
                bucket.collapse_key()
            )))
            .flex()
            .items_center()
            .gap(sizes.px(6.0))
            .px(sizes.px(8.0))
            .py(sizes.px(5.0))
            .rounded(sizes.px(base::RADIUS_MD))
            .text_size(sizes.px(base::FONT_BODY))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(colors.fg_muted)
            .cursor_pointer()
            .hover(|s| s.bg(colors.hover))
            .on_click(cx.listener(move |view, _, _, cx| {
                let key = bucket.collapse_key();
                view.edit_remote_sidebar(&toggle_machine, |s| s.toggle_collapsed(&key), cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    view.open_remote_bucket_menu(
                        menu_machine.clone(),
                        bucket,
                        event.position,
                        window,
                        cx,
                    );
                }),
            )
            .can_drop(move |d, _, _| accepts_drop(d, Some(drop_target.as_str())))
            .drag_over::<DraggedProject>(|style, _, _, _| style.border_b_2())
            .on_drop(cx.listener(move |view, d: &DraggedProject, _, cx| {
                if d.machine.as_deref() == Some(drop_machine.as_str()) {
                    view.move_remote_project(&drop_machine, &d.path, bucket, cx);
                }
            }))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .child(section.name.clone()),
            )
            .child(
                div()
                    .text_size(sizes.px(base::FONT_FOOTNOTE))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(colors.fg_dim)
                    .child(section.total.to_string()),
            )
            .child(glyph(
                if section.open {
                    "chevron.down"
                } else {
                    "chevron.right"
                },
                f32::from(sizes.px(9.0)),
                colors.fg_dim,
                window,
            ));
        // 머신 머리줄보다 한 단계 들어가 그 머신의 그룹임이 보이게 한다(2026-12-15).
        let mut block = div()
            .flex()
            .flex_col()
            .ml(sizes.px(GROUP_SECTION_INDENT))
            .child(head);
        if section.open {
            for row in ctx.remote.sidebar.rows(&section.members, searching) {
                block = match row {
                    Row::Project { path, depth } => match ctx.remote.projects.get(&path) {
                        Some(project) => block.child(self.remote_project_row(
                            ctx, project, bucket, depth, colors, sizes, window, cx,
                        )),
                        None => block,
                    },
                    Row::Folder { root, name, count } => block.child(
                        self.remote_folder_row(ctx, &root, name, count, colors, sizes, window, cx),
                    ),
                };
            }
        }
        block.into_any_element()
    }

    /// 원격 그룹·미분류 머리줄 메뉴: 이름 바꾸기·접기/펴기·삭제(미분류는 접기/펴기만).
    fn open_remote_bucket_menu(
        &mut self,
        machine: String,
        bucket: Bucket,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(remote) = self
            .machines()
            .and_then(|m| m.view(&machine))
            .and_then(|v| v.sidebar)
        else {
            return;
        };
        let open = !remote.sidebar.collapsed.contains(&bucket.collapse_key());
        let mut menu = MenuBuilder::new();
        if let Bucket::Group(group) = bucket {
            let name = remote
                .sidebar
                .groups
                .iter()
                .find(|g| g.id == group)
                .map(|g| g.name.clone())
                .unwrap_or_default();
            let m = machine.clone();
            menu.item(tr("Rename…"), move |view, window, cx| {
                view.open_prompt(
                    PromptPurpose::RemoteRenameGroup {
                        machine: m.clone(),
                        group,
                    },
                    tr("Rename Group"),
                    &name,
                    window,
                    cx,
                );
            });
        }
        let m = machine.clone();
        menu.item(
            tr(if open { "Collapse" } else { "Expand" }),
            move |view, _, cx| {
                let key = bucket.collapse_key();
                view.edit_remote_sidebar(&m, |s| s.toggle_collapsed(&key), cx);
            },
        );
        if let Bucket::Group(group) = bucket {
            menu.separator();
            menu.item(tr("Delete Group…"), move |view, window, cx| {
                view.confirm_delete_remote_group(machine.clone(), group, window, cx);
            })
            .set_destructive();
        }
        self.open_context_menu(menu, at, window, cx);
    }

    /// 원격 프로젝트 메뉴: 새 세션·그룹 이동·경로 복사(이 Mac 파일 시스템 동작은 없다).
    fn open_remote_project_menu(
        &mut self,
        machine: String,
        path: String,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(remote) = self
            .machines()
            .and_then(|m| m.view(&machine))
            .and_then(|v| v.sidebar)
        else {
            return;
        };
        let home = remote.projects.is_home(&path, &remote.home);
        let mut menu = MenuBuilder::new();
        let (m, p) = (machine.clone(), path.clone());
        menu.item(tr("New Session"), move |view, _, cx| {
            view.new_remote_session(&m, &p, cx);
        });
        if !home {
            let current = remote.sidebar.group_of(&path);
            let groups: Vec<(Uuid, String)> = remote
                .sidebar
                .groups
                .iter()
                .map(|g| (g.id, g.name.clone()))
                .collect();
            menu.separator();
            menu.submenu(tr("Move to Group"), |sub| {
                for (id, group_name) in groups {
                    let (m, p) = (machine.clone(), path.clone());
                    sub.item(group_name, move |view, _, cx| {
                        view.move_remote_project(&m, &p, Bucket::Group(id), cx);
                    })
                    .set_checked(current == Some(id));
                }
                sub.separator();
                let (m, p) = (machine.clone(), path.clone());
                sub.item(tr("New Group…"), move |view, window, cx| {
                    view.open_prompt(
                        PromptPurpose::RemoteNewGroup {
                            machine: m.clone(),
                            then_move: Some(p.clone()),
                        },
                        tr("New Group"),
                        "",
                        window,
                        cx,
                    );
                });
                let (m, p) = (machine.clone(), path.clone());
                sub.item(tr("Ungrouped"), move |view, _, cx| {
                    view.move_remote_project(&m, &p, Bucket::Ungrouped, cx);
                })
                .set_checked(current.is_none());
            });
        }
        menu.separator();
        let (m, p) = (machine.clone(), path.clone());
        let scope = super::machine_hub::remote_scope(&machine, &path);
        let files_scope = scope.clone();
        menu.item(tr("Show Files"), move |view, _, cx| {
            view.set_active_folder(Some(files_scope.clone()), cx);
            view.set_files_panel(true, cx);
        });
        menu.item(tr("Show Git"), move |view, _, cx| {
            view.show_git(scope.clone(), cx);
        });
        menu.separator();
        let name = remote
            .projects
            .get(&path)
            .map(|p| p.name.clone())
            .unwrap_or_default();
        if !home {
            let current = name.clone();
            menu.item(tr("Rename…"), move |view, window, cx| {
                view.open_prompt(
                    PromptPurpose::RemoteRenameProject {
                        machine: m.clone(),
                        path: p.clone(),
                    },
                    tr("Rename Project"),
                    &current,
                    window,
                    cx,
                );
            });
        }
        let copy = path.clone();
        menu.item(tr("Copy Path"), move |_, _, cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy.clone()));
        });
        if !home {
            menu.separator();
            menu.item(tr("Remove from List…"), move |view, window, cx| {
                view.confirm_remove_remote_project(
                    machine.clone(),
                    path.clone(),
                    &name,
                    window,
                    cx,
                );
            })
            .set_destructive();
        }
        self.open_context_menu(menu, at, window, cx);
    }

    /*
     * 원격 프로젝트 이름 바꾸기·목록에서 빼기 (원격 머신 5단계 남은 위험)
     *
     * 변경 전 정책 - 원격 프로젝트 메뉴에는 새 세션·그룹 이동·경로 복사뿐이었다.
     * 변경 후 정책 - 이름 바꾸기는 그 머신 `app.call project.rename {path, name}`, 목록에서 빼기는 확인 뒤 그 머신 런타임
     *   `workspace.project.remove {path}`(원격 허용 목록에 있음). 둘 다 성공하면 그 머신 사이드바를 다시 받고, 실패하면
     *   알린다. 폴더·세션은 그대로(그 Mac 의 목록만 바뀐다). Home 은 둘 다 없다.
     * 변경 이유 - 원격에서도 프로젝트 목록을 로컬과 같게 다루게.
     * 영향 범위 - 원격 머신의 `workspace-projects.json`.
     */
    pub(super) fn rename_remote_project(
        &mut self,
        machine: &str,
        path: &str,
        name: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(machines) = self.machines() else {
            return;
        };
        let params = beamlink_protocol::Json::Object(vec![
            (
                "path".into(),
                beamlink_protocol::Json::String(path.to_string()),
            ),
            (
                "name".into(),
                beamlink_protocol::Json::String(name.to_string()),
            ),
        ]);
        let (tx, rx) = std::sync::mpsc::channel();
        machines.app_call(
            machine,
            "project.rename",
            params,
            Box::new(move |result| {
                let _ = tx.send(result.map(|_| ()));
            }),
        );
        self.finish_remote_project_change(
            machine.to_string(),
            rx,
            tr("Couldn't rename the project"),
            cx,
        );
    }

    fn confirm_remove_remote_project(
        &self,
        machine: String,
        path: String,
        name: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let app = cx.to_async();
        let view = cx.entity().downgrade();
        crate::alerts::remove_remote_project(name).show(window, move |choice| {
            if choice != 0 {
                return;
            }
            let _ = view.update(&mut app.clone(), |view, cx| {
                let Some(machines) = view.machines() else {
                    return;
                };
                let (tx, rx) = std::sync::mpsc::channel();
                machines.remove_project(
                    &machine,
                    &path,
                    Box::new(move |result| {
                        let _ = tx.send(result);
                    }),
                );
                view.finish_remote_project_change(
                    machine.clone(),
                    rx,
                    tr("Couldn't remove the project"),
                    cx,
                );
            });
        });
    }

    /// 원격 프로젝트 변경 답을 백그라운드에서 기다렸다가: 성공이면 그 머신 사이드바를 다시 받고, 실패면 알린다.
    fn finish_remote_project_change(
        &mut self,
        machine: String,
        rx: std::sync::mpsc::Receiver<Result<(), crate::gui_client::ClientError>>,
        failed: String,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    rx.recv_timeout(super::machine_hub::EXT_CALL_TIMEOUT)
                        .unwrap_or(Err(crate::gui_client::ClientError::Disconnected))
                })
                .await;
            let _ = view.update(cx, |view, cx| match result {
                Ok(()) => {
                    if let Some(machines) = view.machines() {
                        machines.refresh_sidebar(&machine);
                    }
                }
                Err(error) => view.report_problem(
                    super::toast::ProblemKind::Error,
                    failed,
                    Some(super::session_requests::error_text(&error)),
                    cx,
                ),
            });
        })
        .detach();
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "render helper takes the shared style values"
    )]
    fn remote_project_row(
        &self,
        ctx: &RemoteContext<'_>,
        project: &Project,
        bucket: Bucket,
        depth: usize,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let machine = ctx.machine.to_string();
        let path = project.path.clone();
        let home = ctx.is_home(&path);
        let open = ctx
            .remote
            .sidebar
            .expanded
            .get(&project_key(&path))
            .copied()
            .unwrap_or(false);
        let active = self
            .arrangement
            .active_scope
            .as_deref()
            .and_then(super::machine_hub::parse_remote_scope)
            .is_some_and(|(m, f)| {
                m == machine && super::project_sidebar::is_under(f, &path) && {
                    // 더 깊은 다른 프로젝트 폴더면 그 프로젝트가 활성이다.
                    FolderIndex::new(&ctx.remote.projects, &ctx.remote.worktrees)
                        .owner(f)
                        .is_some_and(|(_, p)| p == path)
                }
            });
        let symbol = if let Some(custom) = ctx.remote.sidebar.icons.get(&path) {
            super::project_sidebar::interned(custom)
        } else if home {
            "house"
        } else {
            "folder"
        };
        let group = SharedString::from(format!("remote-project-{machine}-{path}"));
        let ghost_colors = colors.clone();
        let dragged = DraggedProject {
            path: path.clone(),
            name: project.name.clone(),
            machine: Some(machine.clone()),
        };
        let (toggle_m, toggle_p) = (machine.clone(), path.clone());
        let (menu_m, menu_p) = (machine.clone(), path.clone());
        let (new_m, new_p) = (machine.clone(), path.clone());
        let drop_target = machine.clone();
        let drop_machine = machine.clone();
        let row = div()
            .id(SharedString::from(format!(
                "remote-project-row-{machine}-{path}"
            )))
            .group(group.clone())
            .flex()
            .items_center()
            .gap(sizes.px(7.0))
            .pl(sizes.px(2.0))
            .pr(sizes.px(8.0))
            .py(sizes.px(5.0))
            .rounded(sizes.px(base::RADIUS_MD))
            .text_size(sizes.px(base::FONT_BODY))
            .cursor_pointer()
            .tooltip(text_tip(vec![project.name.clone(), path.clone()], colors))
            .when(active, |r| r.bg(colors.accent_soft))
            .when(!active, |r| r.hover(|s| s.bg(colors.hover)))
            .on_click(cx.listener(move |view, _, _, cx| {
                let key = project_key(&toggle_p);
                view.edit_remote_sidebar(
                    &toggle_m,
                    move |s| {
                        let now = s.expanded.get(&key).copied().unwrap_or(false);
                        s.expanded.insert(key, !now);
                    },
                    cx,
                );
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    view.open_remote_project_menu(
                        menu_m.clone(),
                        menu_p.clone(),
                        event.position,
                        window,
                        cx,
                    );
                }),
            )
            .when(!home, |r| {
                r.on_drag(dragged, move |d, _, _, cx| {
                    cx.new(|_| DragGhost::new(d.name.clone(), ghost_colors.clone()))
                })
                .can_drop(move |d, _, _| accepts_drop(d, Some(drop_target.as_str())))
                .drag_over::<DraggedProject>(|style, _, _, _| style.border_t_2())
                .on_drop(cx.listener(move |view, d: &DraggedProject, _, cx| {
                    if d.machine.as_deref() == Some(drop_machine.as_str()) {
                        view.move_remote_project(&drop_machine, &d.path, bucket, cx);
                    }
                }))
            })
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(sizes.px(CHEVRON_ICON_GAP))
                    .child(div().w(sizes.px(12.0)).flex().justify_center().child(glyph(
                        if open {
                            "chevron.down"
                        } else {
                            "chevron.right"
                        },
                        f32::from(sizes.px(9.0)),
                        colors.fg_dim,
                        window,
                    )))
                    .child(glyph(
                        symbol,
                        f32::from(sizes.px(14.0)),
                        colors.fg_muted,
                        window,
                    )),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .when(active, |d| d.font_weight(FontWeight::MEDIUM))
                    .child(project.name.clone()),
            )
            .child(self.new_session_button(
                format!("remote-project-new-{machine}-{path}"),
                group,
                colors,
                sizes,
                window,
                cx.listener(move |view, _, _, cx| {
                    cx.stop_propagation();
                    view.new_remote_session(&new_m, &new_p, cx);
                }),
            ));
        let mut block = div()
            .flex()
            .flex_col()
            .gap(sizes.px(ROW_GAP))
            .ml(sizes.px(6.0 * depth as f32))
            .child(row);
        if open {
            block = block
                .child(self.remote_project_contents(ctx, &path, home, colors, sizes, window, cx));
        }
        block.into_any_element()
    }

    /// 펼친 원격 프로젝트 아래: git 저장소거나 폴더가 둘 이상이면 워크트리 행과 그 세션, 아니면 그 프로젝트의 세션.
    #[allow(
        clippy::too_many_arguments,
        reason = "render helper takes the shared style values"
    )]
    fn remote_project_contents(
        &self,
        ctx: &RemoteContext<'_>,
        project: &str,
        home: bool,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let trees = ctx.trees(project);
        let folders = project_folders(project, trees);
        let sessions_of = |folder: &str| ctx.by_folder.get(folder).cloned().unwrap_or_default();
        if !shows_folder_rows(project, trees, home) {
            let mut sessions: Vec<Session> = Vec::new();
            for folder in &folders {
                sessions.extend(sessions_of(folder));
            }
            return div()
                .ml(sizes.px(CHILD_INDENT))
                .child(self.remote_session_list(
                    ctx.machine,
                    project,
                    &sessions,
                    colors,
                    sizes,
                    window,
                    cx,
                ))
                .into_any_element();
        }
        let mut block = div()
            .flex()
            .flex_col()
            .gap(sizes.px(ROW_GAP))
            .ml(sizes.px(CHILD_INDENT))
            .pl(sizes.px(4.0))
            .border_l_1()
            .border_color(colors.border);
        for folder in folders {
            let info = trees.iter().find(|f| f.path == folder);
            // 저장소가 아닌 프로젝트 폴더 자신은 행을 두지 않고 그 세션만 맨 위에(이 Mac 사이드바와 같은 규칙).
            if folder == project && info.is_none() {
                let sessions = sessions_of(&folder);
                if !sessions.is_empty() {
                    block = block.child(self.remote_session_list(
                        ctx.machine,
                        &folder,
                        &sessions,
                        colors,
                        sizes,
                        window,
                        cx,
                    ));
                }
                continue;
            }
            let unfolded = ctx
                .remote
                .sidebar
                .expanded
                .get(&worktree_key(&folder))
                .copied()
                .unwrap_or(true);
            block = block.child(self.remote_worktree_row(
                ctx.machine,
                project,
                &folder,
                info,
                unfolded,
                colors,
                sizes,
                window,
                cx,
            ));
            if unfolded {
                block = block.child(div().ml(sizes.px(12.0)).child(self.remote_session_list(
                    ctx.machine,
                    &folder,
                    &sessions_of(&folder),
                    colors,
                    sizes,
                    window,
                    cx,
                )));
            }
        }
        block.into_any_element()
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "render helper takes the shared style values"
    )]
    fn remote_worktree_row(
        &self,
        machine: &str,
        project: &str,
        folder: &str,
        info: Option<&Folder>,
        unfolded: bool,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let primary = folder == project;
        let inner = info.is_some_and(Folder::is_inner_repo);
        let folder_name = std::path::Path::new(folder)
            .file_name()
            .map_or_else(|| folder.to_string(), |n| n.to_string_lossy().into_owned());
        let label = if inner {
            folder_name.clone()
        } else {
            info.and_then(|f| f.branch.clone()).unwrap_or(folder_name)
        };
        let symbol = if primary {
            "house"
        } else if inner {
            "shippingbox"
        } else {
            "arrow.triangle.branch"
        };
        let group = SharedString::from(format!("remote-worktree-{machine}-{folder}"));
        let (toggle_m, toggle_f) = (machine.to_string(), folder.to_string());
        let (new_m, new_f) = (machine.to_string(), folder.to_string());
        div()
            .id(SharedString::from(format!(
                "remote-worktree-row-{machine}-{folder}"
            )))
            .group(group.clone())
            .flex()
            .items_center()
            .gap(sizes.px(6.0))
            .px(sizes.px(6.0))
            .py(sizes.px(3.0))
            .rounded(sizes.px(5.0))
            .text_size(sizes.px(base::FONT_BODY))
            .cursor_pointer()
            .hover(|s| s.bg(colors.hover))
            .tooltip(text_tip(vec![label.clone(), folder.to_string()], colors))
            .on_click(cx.listener(move |view, _, _, cx| {
                let key = worktree_key(&toggle_f);
                view.edit_remote_sidebar(
                    &toggle_m,
                    move |s| {
                        s.expanded.insert(key, !unfolded);
                    },
                    cx,
                );
            }))
            .child(glyph(
                symbol,
                f32::from(sizes.px(11.0)),
                colors.fg_muted,
                window,
            ))
            .child(div().flex_1().min_w(px(0.0)).truncate().child(label))
            .child(self.new_session_button(
                format!("remote-worktree-new-{machine}-{folder}"),
                group,
                colors,
                sizes,
                window,
                cx.listener(move |view, _, _, cx| {
                    cx.stop_propagation();
                    view.new_remote_session(&new_m, &new_f, cx);
                }),
            ))
            .into_any_element()
    }

    /// 스캔 폴더 행(그 자신은 프로젝트 아님): 누르면 그 머신에서 접고 편다.
    #[allow(
        clippy::too_many_arguments,
        reason = "render helper takes the shared style values"
    )]
    fn remote_folder_row(
        &self,
        ctx: &RemoteContext<'_>,
        root: &str,
        name: String,
        count: usize,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = folder_key(root);
        let open = !ctx.remote.sidebar.collapsed.contains(&key);
        let machine = ctx.machine.to_string();
        div()
            .id(SharedString::from(format!(
                "remote-folder-row-{machine}-{root}"
            )))
            .flex()
            .items_center()
            .gap(sizes.px(7.0))
            .pl(sizes.px(2.0))
            .pr(sizes.px(8.0))
            .py(sizes.px(5.0))
            .rounded(sizes.px(base::RADIUS_MD))
            .text_size(sizes.px(base::FONT_BODY))
            .text_color(colors.fg_muted)
            .cursor_pointer()
            .hover(|s| s.bg(colors.hover))
            .on_click(cx.listener(move |view, _, _, cx| {
                let key = key.clone();
                view.edit_remote_sidebar(&machine, move |s| s.toggle_collapsed(&key), cx);
            }))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(sizes.px(CHEVRON_ICON_GAP))
                    .child(div().w(sizes.px(12.0)).flex().justify_center().child(glyph(
                        if open {
                            "chevron.down"
                        } else {
                            "chevron.right"
                        },
                        f32::from(sizes.px(9.0)),
                        colors.fg_dim,
                        window,
                    )))
                    .child(glyph(
                        "folder",
                        f32::from(sizes.px(14.0)),
                        colors.fg_muted,
                        window,
                    )),
            )
            .child(div().flex_1().min_w(px(0.0)).truncate().child(name))
            .child(
                div()
                    .text_size(sizes.px(base::FONT_FOOTNOTE))
                    .text_color(colors.fg_dim)
                    .child(count.to_string()),
            )
            .into_any_element()
    }

    /// 원격 세션 행들: 상태 글리프·이름. 누르면 그 세션을 탭으로(지금 보는 탭이면 강조).
    #[allow(
        clippy::too_many_arguments,
        reason = "render helper takes the shared style values"
    )]
    fn remote_session_list(
        &self,
        machine: &str,
        folder: &str,
        sessions: &[Session],
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let list = div()
            .flex()
            .flex_col()
            .gap(sizes.px(ROW_GAP))
            .pl(sizes.px(4.0))
            .border_l_1()
            .border_color(colors.border);
        if sessions.is_empty() {
            return list
                .child(
                    div()
                        .py(sizes.px(3.0))
                        .px(sizes.px(6.0))
                        .text_size(sizes.px(base::FONT_FOOTNOTE))
                        .text_color(colors.fg_dim)
                        .child(tr("No sessions")),
                )
                .into_any_element();
        }
        let shown = self.shown_remote_terminal();
        list.children(sessions.iter().map(|session| {
            let name = session.display_name().unwrap_or_else(|| tr("Shell"));
            let active = shown
                .as_ref()
                .is_some_and(|(m, id)| m == machine && *id == session.id);
            let (m, id, f) = (machine.to_string(), session.id.clone(), folder.to_string());
            div()
                .id(SharedString::from(format!(
                    "remote-session-{machine}-{}",
                    session.id
                )))
                .flex()
                .items_center()
                .gap(sizes.px(6.0))
                .px(sizes.px(6.0))
                .py(sizes.px(3.0))
                .rounded(sizes.px(5.0))
                .text_size(sizes.px(base::FONT_BODY))
                .cursor_pointer()
                .tooltip(text_tip(
                    [name.clone()]
                        .into_iter()
                        .chain(session.cwd.clone())
                        .collect(),
                    colors,
                ))
                .when(active, |r| r.bg(colors.accent_soft))
                .when(!active, |r| r.hover(|s| s.bg(colors.hover)))
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.open_remote_session_tab(&m, &id, &f, cx);
                }))
                .child(glyph(
                    "terminal",
                    f32::from(sizes.px(11.0)),
                    status_color(session.status, colors).unwrap_or(colors.fg_muted),
                    window,
                ))
                .child(div().flex_1().min_w(px(0.0)).truncate().child(name))
        }))
        .into_any_element()
    }

    /// 지금 고른 탭의 포커스 페인이 원격 터미널이면 (머신, 터미널).
    pub(super) fn shown_remote_terminal(&self) -> Option<(String, String)> {
        let scope = self
            .arrangement
            .active_scope
            .as_deref()
            .filter(|s| !s.is_empty());
        let tab = self.arrangement.selected(scope)?;
        let pane = tab
            .focused_pane
            .or_else(|| tab.root.leaves().first().map(|(id, _)| *id))?;
        let (machine, id) = tab.root.content(pane)?.remote_terminal()?;
        Some((machine.to_string(), id.to_string()))
    }

    /// hover 때 보이는 `+`(새 세션).
    fn new_session_button(
        &self,
        id: String,
        group: SharedString,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
    ) -> AnyElement {
        div()
            .id(SharedString::from(id))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(sizes.px(18.0))
            .rounded(sizes.px(base::RADIUS_SM))
            .opacity(0.0)
            .group_hover(group, |s| s.opacity(1.0))
            .hover(|s| s.bg(colors.hover))
            .tooltip(text_tip(vec![tr("New Session")], colors))
            .on_click(on_click)
            .child(glyph(
                "plus",
                f32::from(sizes.px(10.0)),
                colors.fg_muted,
                window,
            ))
            .into_any_element()
    }
}

/// 묶음 아래 상태 안내 한 줄(붙어 있으면 없음).
fn machine_note(machines: &Arc<Machines>, machine: &str, status: LinkStatus) -> Option<String> {
    match status {
        LinkStatus::Connected => None,
        LinkStatus::Connecting => Some(tr("Connecting…")),
        LinkStatus::AwaitingApproval => Some(tr("Approve this Mac on that Mac to connect.")),
        LinkStatus::NeedsAttention | LinkStatus::Disconnected => Some(
            machines
                .error(machine)
                .map(|e| link_error_text(&e))
                .unwrap_or_else(|| tr("Not connected")),
        ),
    }
}

fn note_row(text: String, colors: &UiColors, sizes: Sizes) -> AnyElement {
    div()
        .px(sizes.px(14.0))
        .py(sizes.px(3.0))
        .text_size(sizes.px(base::FONT_FOOTNOTE))
        .text_color(colors.fg_dim)
        .child(text)
        .into_any_element()
}

/// 이 Mac 이 아닌 머신의 그룹 이름 입력 결과를 그 머신에 반영한다(새 그룹·이름 바꾸기).
pub(super) fn apply_remote_group_prompt(
    machines: &Arc<Machines>,
    purpose: &PromptPurpose,
    text: &str,
) {
    match purpose {
        PromptPurpose::RemoteNewGroup { machine, then_move } => {
            let Some(remote) = machines.view(machine).and_then(|v| v.sidebar) else {
                return;
            };
            let mut projects = remote.projects.clone();
            let home = remote.home.clone();
            let id = beamlink_host::random_uuid(&mut beamlink_host::SystemRandom);
            let then_move = then_move.clone();
            let name = text.to_string();
            machines.update_sidebar(machine, move |s| {
                if let Some(id) = s.create_group(&name, id)
                    && let Some(path) = then_move
                {
                    s.move_project(&path, Bucket::Group(id), None, &mut projects, &home);
                }
            });
        }
        PromptPurpose::RemoteRenameGroup { machine, group } => {
            let (group, name) = (*group, text.to_string());
            machines.update_sidebar(machine, move |s| {
                s.rename_group(group, &name);
            });
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use beamlink_protocol::parse_json;

    fn remote() -> RemoteSidebar {
        RemoteSidebar::from_reply(
            &parse_json(
                br#"{"projects":{"projects":[{"name":"Home","path":"/Users/me","addedAt":1},{"name":"app","path":"/Users/me/app","addedAt":2}]},
                    "sidebar":{},"home":"/Users/me",
                    "folders":[{"name":"app","path":"/Users/me/app","worktrees":[
                      {"path":"/Users/me/app","branch":"main","isMain":true,"kind":"worktree"},
                      {"path":"/Users/me/wt/x","branch":"x","isMain":false,"kind":"worktree"}]}]}"#,
            )
            .unwrap(),
        )
        .unwrap()
    }

    /// 원격 세션은 cwd 를 품은 그 머신의 가장 깊은 폴더로, 어디에도 없으면 기타로 묶인다.
    #[test]
    fn remote_sessions_group_under_the_deepest_folder_of_that_machine() {
        let mut table = SessionTable::default();
        for (id, cwd) in [
            ("w1", Some("/Users/me/app/src")),
            ("w2", Some("/Users/me/wt/x")),
            ("w3", Some("/Users/me/notes")),
            ("w4", Some("/tmp")),
            ("w5", None),
        ] {
            table.note_created(id, cwd.map(str::to_string));
        }
        let (by_folder, loose) = sessions_by_folder(&remote(), &table);
        let ids = |folder: &str| -> Vec<String> {
            by_folder
                .get(folder)
                .map(|s| s.iter().map(|s| s.id.clone()).collect())
                .unwrap_or_default()
        };
        assert_eq!(ids("/Users/me/app"), vec!["w1"]);
        assert_eq!(ids("/Users/me/wt/x"), vec!["w2"]);
        assert_eq!(ids("/Users/me"), vec!["w3"]);
        let loose: Vec<&str> = loose.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(loose, vec!["w4", "w5"]);
    }
}
