//! 사이드바의 일반 워크트리 만들기·지우기(현행
//! `WorkspaceStore.createWorktree`·`removeWorktree`, ProjectsSidebar 의 삭제 확인).
//!
//! - 만들기: 이름 입력 → 백그라운드에서 `git worktree add` + 폴더 구성
//!   다시 읽기 → 새 워크트리로 이동 → 그 안 새 세션(라벨 = 브랜치)에 setup 한 줄을 넣는다.
//! - 지우기: 더러운지 보고 확인(더러우면 "변경사항까지 삭제" = 강제) → teardown(실패하면 멈춤) → cwd 가
//!   그 안인 세션 종료 → `git worktree remove` → 그 폴더의 탭·세션 소속을 풀고 폴더 구성 다시 읽기.
//! - 실패는 알림 하나(현행 "워크트리를 삭제하지 못했어요: …" 와 같은 뜻).

use std::collections::HashSet;
use std::path::PathBuf;

use beamlink_git::{Git, WorktreeConfig, WorktreeRequest};

use super::dialog::{Dialog, WorktreeForm};
use gpui::{Context, Focusable as _, Window};

use crate::l10n::{tr, trf};

use super::model::projects::normalize;
use super::model::worktrees::{Folder, FolderKind, scan_folders};
use super::project_sidebar::is_under;
use super::session_requests::Placement;
use super::toast::ProblemKind;
use super::view::WorkspaceView;

impl WorkspaceView {
    /// 새 워크트리 폼을 연다: 고를 수 있는 브랜치·기준 후보·setup 명령 이름을 먼저 읽는다.
    /// `repo_root` = 서브모듈·폴더 안 저장소면 그 저장소, None = 프로젝트.
    pub(super) fn open_worktree_form(
        &mut self,
        project: String,
        repo_root: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root = repo_root.clone().unwrap_or_else(|| project.clone());
        let root_path = PathBuf::from(&root);
        let project_name = self
            .projects
            .get(&project)
            .map_or_else(|| project.clone(), |p| p.name.clone());
        cx.spawn_in(window, async move |view, cx| {
            let listing = cx
                .background_executor()
                .spawn(async move {
                    let git = Git::new(&root_path);
                    let branches = git.branches().unwrap_or_default();
                    let checked_out: HashSet<String> = git
                        .worktrees()
                        .map(|trees| trees.into_iter().filter_map(|f| f.branch).collect())
                        .unwrap_or_default();
                    let config = WorktreeConfig::load(&root_path);
                    (branches, checked_out, config)
                })
                .await;
            let (branches, checked_out, config) = listing;
            let _ = view.update_in(cx, move |view, window, cx| {
                // 현행 시트와 같은 목록: 로컬이고, 지금 브랜치가 아니고, 이 저장소의 워크트리가 안 쓰는 것.
                let pickable: Vec<String> = branches
                    .iter()
                    .filter(|b| !b.is_remote && !b.is_current && !checked_out.contains(&b.name))
                    .map(|b| b.name.clone())
                    .collect();
                let bases: Vec<String> = branches.iter().map(|b| b.name.clone()).collect();
                let setup_names: Vec<String> =
                    config.setup.iter().map(|c| c.name.clone()).collect();
                let title = if root == project {
                    trf("New Worktree — %@", &[&project_name])
                } else {
                    let inner = beamlink_git::worktree::last_component(&root);
                    let name = format!("{project_name}/{inner}");
                    trf("New Worktree — %@", &[&name])
                };
                let branch = view.new_field(tr("e.g. feature/login"), "", window, cx);
                let location = view.new_field(tr("Default location"), "", window, cx);
                window.focus(&branch.focus_handle(cx));
                view.dialog = Some(Dialog::Worktree(Box::new(WorktreeForm {
                    project,
                    repo_root,
                    root,
                    title,
                    create_branch: true,
                    branch,
                    existing: String::new(),
                    base: String::new(),
                    location,
                    branches: pickable,
                    bases,
                    setup_names: setup_names.clone(),
                    run_setup: !setup_names.is_empty(),
                    error: None,
                    creating: false,
                })));
                cx.notify();
            });
        })
        .detach();
    }

    /*
     * 폼 제출 → 워크트리 만들기
     *
     * 변경 전 정책 - 입구는 이름 하나를 받아 새 브랜치를 만들었다(기준·위치·setup 토글 없음).
     * 변경 후 정책 - 폼이 고른 그대로 만든다: 새 브랜치/기존 브랜치, 기준(빈 값 = 지금 HEAD), 위치(빈 값 =
     *   기본 위치, 상대 경로면 저장소 기준), setup 실행 여부. 만드는 동안 단추는 "Creating…" 으로 잠기고,
     *   실패는 폼 안 오류 줄에 보인다(창을 닫지 않는다). 성공하면 창을 닫고 새 워크트리로 이동해 그 안 새
     *   세션(라벨 = 브랜치)에서 setup 을 돌린다.
     * 변경 이유 - 전체 폼을 연다. 실패해도 입력을 잃지 않게 폼을 유지한다(현행 시트와 같음).
     * 영향 범위 - 워크트리 만들기 입구 하나. git 동작·순서는 그대로다.
     */
    pub(super) fn submit_worktree_form(&mut self, mut form: WorktreeForm, cx: &mut Context<Self>) {
        if form.creating {
            self.dialog = Some(Dialog::Worktree(Box::new(form)));
            return;
        }
        let branch = if form.create_branch {
            form.branch.read(cx).text().trim().to_string()
        } else {
            form.existing.trim().to_string()
        };
        let typed_location = form.location.read(cx).text().trim().to_string();
        if branch.is_empty() {
            self.dialog = Some(Dialog::Worktree(Box::new(form)));
            return;
        }
        let root = PathBuf::from(&form.root);
        let location = (!typed_location.is_empty()).then(|| {
            let expanded = normalize(&typed_location, &self.home);
            if expanded.starts_with('/') {
                PathBuf::from(expanded)
            } else {
                root.join(expanded)
            }
        });
        let request = WorktreeRequest {
            branch,
            create_branch: form.create_branch,
            base: (form.create_branch && !form.base.is_empty()).then(|| form.base.clone()),
            location,
            run_setup: form.run_setup,
        };
        let project = form.project.clone();
        form.creating = true;
        form.error = None;
        self.dialog = Some(Dialog::Worktree(Box::new(form)));
        let home = self.home.clone();
        cx.spawn(async move |view, cx| {
            let scan_project = project.clone();
            let (made, folders) = cx
                .background_executor()
                .spawn(async move {
                    let made = Git::new(&root).create_worktree_at(&request);
                    (made, scan_folders(&scan_project, &home))
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.worktrees.insert(project.clone(), folders);
                view.share_with_hub();
                match made {
                    Ok(made) => {
                        view.dialog = None;
                        let path = normalize(&made.path.display().to_string(), &view.home);
                        view.set_active_folder(Some(path.clone()), cx);
                        view.send_create(
                            Some(path.clone()),
                            Some(path),
                            Placement::End,
                            Some(made.branch),
                            made.setup,
                            None,
                            cx,
                        );
                    }
                    Err(error) => {
                        if let Some(Dialog::Worktree(f)) = &mut view.dialog {
                            f.creating = false;
                            f.error = Some(error.to_string());
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 지울지 묻는다. 작업 중인 에이전트가 있으면 차단하고, 커밋 안 된 변경이 있으면 강제 삭제로 묻는다.
    pub(super) fn confirm_remove_worktree(
        &mut self,
        project: String,
        folder: Folder,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let busy = self.agents_now.iter().any(|r| {
            r.group == super::model::agents::AgentGroup::Working
                && r.folder
                    .as_deref()
                    .is_some_and(|f| is_under(f, &folder.path))
        });
        if busy {
            self.report_problem(
                ProblemKind::Warning,
                tr("Couldn't delete the worktree"),
                Some(tr("An agent is working in this worktree.")),
                cx,
            );
            return;
        }
        let tree = PathBuf::from(&folder.path);
        cx.spawn_in(window, async move |view, cx| {
            let dirty = cx
                .background_executor()
                .spawn(async move { Git::new(&tree).is_dirty().unwrap_or(false) })
                .await;
            let _ = view.update_in(cx, |_, window, cx| {
                let app = cx.to_async();
                let weak = cx.entity().downgrade();
                crate::alerts::remove_worktree(&folder.name(), dirty).show(window, move |choice| {
                    if choice == 0 {
                        let (project, folder) = (project.clone(), folder.clone());
                        let _ = weak.update(&mut app.clone(), |view, cx| {
                            view.remove_worktree(project, folder, dirty, cx);
                        });
                    }
                });
            });
        })
        .detach();
    }

    /*
     * 워크트리 지우기(현행 removeWorktree 순서)
     *
     * 변경 전 정책 - 포팅판은 워크트리 전환만 있고 지우기가 없었다.
     * 변경 후 정책 - teardown(`.beamlink/worktree.json`, `/bin/zsh -lc`, 300초, 워크트리 안에서)이 실패하면
     *   알림을 띄우고 아무것도 지우지 않는다. 성공하면 cwd 가 그 폴더 안인 세션을 끝내고
     *   `git worktree remove [--force]` 한 뒤, 그 폴더에 속한 탭·세션 소속을 풀고 보던 폴더였으면 프로젝트로
     *   돌아간다. 명령은 그 워크트리의 저장소(서브모듈이면 그 저장소)에서 돈다.
     * 변경 이유 - 빠져 있던 동작을 채운다.
     * 영향 범위 - 사이드바 워크트리 행 메뉴의 "워크트리 삭제…". 기본 체크아웃·내부 저장소 자체는 대상이
     *   아니다(메뉴가 안 보인다).
     *
     * 상태바 진행 표시
     * 변경 전 정책 - 지우는 동안 화면에 진행 표시가 없었다.
     * 변경 후 정책 - 시작부터 끝(성공·teardown 실패·삭제 실패)까지 그 프로젝트를 "지우는 중"으로 두고, 끝나면
     *   상태바 git 칩을 다시 읽는다.
     * 변경 이유 - 같은 프로젝트를 보는 상태바에 "Removing worktree" 를 보인다.
     * 영향 범위 - 상태바 git 진행 표시뿐. 지우는 순서·실패 처리는 그대로.
     */
    pub(super) fn remove_worktree(
        &mut self,
        project: String,
        folder: Folder,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        let root = PathBuf::from(folder.repo_root.clone().unwrap_or_else(|| project.clone()));
        let path = folder.path.clone();
        let home = self.home.clone();
        self.git_chips.removing.insert(project.clone());
        cx.notify();
        cx.spawn(async move |view, cx| {
            let git = Git::new(&root);
            let tree = PathBuf::from(&path);
            let teardown = {
                let (git, tree) = (git.clone(), tree.clone());
                cx.background_executor()
                    .spawn(async move { git.run_teardown(&tree) })
                    .await
            };
            if let Err(error) = teardown {
                let _ = view.update(cx, |view, cx| {
                    view.git_chips.removing.remove(&project);
                    view.refresh_git_chips(false, cx);
                    view.report_problem(
                        ProblemKind::Error,
                        tr("Couldn't delete the worktree"),
                        Some(error.to_string()),
                        cx,
                    );
                });
                return;
            }
            let _ = view.update(cx, |view, _| view.end_sessions_under(&path));
            let scan_project = project.clone();
            let (removed, folders) = cx
                .background_executor()
                .spawn(async move {
                    let removed = git.remove_worktree(&tree, force);
                    (removed, scan_folders(&scan_project, &home))
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.git_chips.removing.remove(&project);
                view.refresh_git_chips(true, cx);
                view.worktrees.insert(project.clone(), folders);
                match removed {
                    Ok(()) => view.release_folder(&project, &path, cx),
                    Err(error) => view.report_problem(
                        ProblemKind::Error,
                        tr("Couldn't delete the worktree"),
                        Some(error.to_string()),
                        cx,
                    ),
                }
                view.share_with_hub();
                cx.notify();
            });
        })
        .detach();
    }

    /// cwd 가 그 폴더(또는 그 아래)인 세션을 런타임에 닫는다(닫히면 목록 갱신이 페인을 정리한다).
    fn end_sessions_under(&self, folder: &str) {
        let Some(feed) = &self.session_feed else {
            return;
        };
        let inside: Vec<String> = self
            .sessions
            .sessions
            .values()
            .filter(|s| {
                s.cwd
                    .as_deref()
                    .is_some_and(|cwd| is_under(&normalize(cwd, &self.home), folder))
            })
            .map(|s| s.id.clone())
            .collect();
        for id in inside {
            feed.close_terminal(&id);
        }
    }

    /// 지운 폴더에 속한 탭·세션 소속을 푼다(현행 releaseTabs). 보던 폴더였으면 프로젝트로 돌아간다.
    fn release_folder(&mut self, project: &str, folder: &str, cx: &mut Context<Self>) {
        for tab in &mut self.arrangement.tabs {
            if tab.scope.as_deref().is_some_and(|s| is_under(s, folder)) {
                tab.scope = None;
            }
        }
        if let Some(scopes) = &mut self.arrangement.session_scopes {
            scopes.retain(|_, scope| !is_under(scope, folder));
        }
        if self
            .arrangement
            .active_scope
            .as_deref()
            .is_some_and(|s| is_under(s, folder))
        {
            self.set_active_folder(Some(project.to_string()), cx);
        }
    }
}

/// 워크트리 행 메뉴에 "새 워크트리…"를 둘지와 그 저장소: 내부 저장소(서브모듈·폴더 안 저장소)의
/// 체크아웃 행만. 프로젝트 자체의 새 워크트리는 프로젝트 메뉴에 있다.
pub(super) fn inner_repo_root(folder: &Folder) -> Option<String> {
    (folder.kind != FolderKind::Worktree).then(|| {
        folder
            .repo_root
            .clone()
            .unwrap_or_else(|| folder.path.clone())
    })
}

/// "워크트리 삭제…"를 둘지: 기본 체크아웃·내부 저장소 체크아웃·폴더 없음이 아닌 워크트리만.
pub(super) fn removable(project: &str, folder: &Folder) -> bool {
    !folder.is_main
        && folder.kind == FolderKind::Worktree
        && !folder.is_prunable
        && folder.path != project
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(path: &str, kind: FolderKind, main: bool, repo_root: Option<&str>) -> Folder {
        Folder {
            is_main: main,
            kind,
            repo_root: repo_root.map(str::to_string),
            ..Folder::new(path)
        }
    }

    #[test]
    fn menu_entries_follow_the_folder_kind() {
        let main = folder("/p", FolderKind::Worktree, true, None);
        let tree = folder("/p.worktrees/x", FolderKind::Worktree, false, None);
        let sub = folder(
            "/p/libs/core",
            FolderKind::Submodule,
            false,
            Some("/p/libs/core"),
        );
        let sub_tree = folder(
            "/p/libs/core.worktrees/y",
            FolderKind::Worktree,
            false,
            Some("/p/libs/core"),
        );
        assert!(!removable("/p", &main));
        assert!(removable("/p", &tree));
        assert!(!removable("/p", &sub), "내부 저장소 체크아웃은 지우지 않음");
        assert!(
            removable("/p", &sub_tree),
            "내부 저장소의 추가 워크트리는 지움"
        );
        let mut gone = tree.clone();
        gone.is_prunable = true;
        assert!(!removable("/p", &gone));

        assert_eq!(inner_repo_root(&sub).as_deref(), Some("/p/libs/core"));
        assert_eq!(inner_repo_root(&tree), None);
        assert_eq!(inner_repo_root(&sub_tree), None);
    }
}
