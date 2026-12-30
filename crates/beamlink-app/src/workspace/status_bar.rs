//! 워크스페이스 상태바.
//!
//! - 크롬: 높이 28, 바탕 bg, 위 경계 1px. 왼쪽 묶음(늘어남, 좌우 10, 간격 8) = 경로 칩 + 경로 메뉴 단추.
//!   오른쪽 묶음(좌우 10, 간격 8) = 런타임 연결 상태. 설정 `workspace.statusBarVisible` 로 끈다.
//! - 경로 칩: 지금 폴더(홈은 `~` 로 줄임, 40자 넘으면 앞을 `…` 로). 누르면 Finder 에서 보이고, 우클릭·
//!   ⋯ 단추는 경로 복사·Finder 메뉴. 기타 세션(폴더 없음)이면 칩이 없다.
//! - git 칩: 경로 칩 폴더가 git 저장소면 경로 묶음 뒤에 (구분선) 브랜치 · 변경 수 · 진행 표시 또는
//!   PR 칩. 브랜치·변경 수 칩은 git 패널을 열고, PR 칩은 배포관리 탭에서 그 PR 을, "PR 미확인" 칩은 다시 읽는다.
//!   AI 칩은 두지 않는다. 데이터는 백그라운드에서 읽어 [`GitChips`] 에 둔다 — 경로가 바뀔 때, git 패널이 본
//!   상태가 바뀌거나 바꾸는 작업이 끝날 때(`ext::host` 알림), 창이 포커스를 얻을 때. 읽는 중이면 끝난 뒤 한
//!   번만 다시 읽는다.
//! - 업데이트 칩: 오른쪽 묶음 맨 앞. Sparkle 위임(`macos::update_status`)이 새 버전·실패를 알렸을 때만
//!   점 + 라벨로 보이고, 누르면 Sparkle 업데이트 창을 연다.
//! - 연결 상태: 런타임 결과를 받기 전 "Connecting…", 끊기면 "Disconnected", 붙어 있으면 없음.

use std::collections::HashSet;
use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Animation, AnimationExt as _, AnyElement, Context, FontWeight, Hsla, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement as _, StatefulInteractiveElement as _, Styled as _,
    Window, div, px,
};

use super::context_menu::MenuBuilder;
use super::dialog::Dialog;
use super::project_sidebar::{is_under, text_tip};
use super::style::colors::UiColors;
use super::style::metrics::{Sizes, base};
use super::view::{WorkspaceView, glyph};
use crate::ext::git_api::BranchPull;
use crate::l10n::{tr, trf};

/// 경로 칩에 그대로 보이는 최대 글자 수.
pub const PATH_CHARS: usize = 40;

/// 홈 아래 경로는 `~` 로 줄인다.
pub fn path_label(path: &str, home: &str) -> String {
    match path.strip_prefix(home) {
        Some("") => "~".into(),
        Some(rest) if rest.starts_with('/') && home != "/" => format!("~{rest}"),
        _ => path.to_string(),
    }
}

/// `max` 자를 넘으면 앞을 줄이고 끝 `max - 1` 자에 `…` 를 붙인다.
pub fn shortened(display: &str, max: usize) -> String {
    let count = display.chars().count();
    if count <= max {
        return display.to_string();
    }
    let tail: String = display.chars().skip(count - (max - 1)).collect();
    format!("…{tail}")
}

/// 업데이트 칩 (라벨, 실패 여부). 확인 전·최신이면 None.
pub fn update_chip(status: &crate::macos::UpdateStatus) -> Option<(String, bool)> {
    use crate::macos::UpdateStatus;
    match status {
        UpdateStatus::Idle => None,
        UpdateStatus::Available(version) if version.is_empty() => {
            Some((tr("Update Available"), false))
        }
        UpdateStatus::Available(version) => Some((trf("Update %@ Available", &[version]), false)),
        UpdateStatus::Failed => Some((tr("Update Failed"), true)),
    }
}

/// 런타임 연결 표시(영어 키). 붙어 있으면 None.
pub fn runtime_label(has_feed: bool, tried: bool, connected: bool) -> Option<&'static str> {
    if connected {
        None
    } else if has_feed && !tried {
        Some("Connecting…")
    } else {
        Some("Disconnected")
    }
}

/// 브랜치 칩 내용.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchText {
    Name(String),
    /// 분리 HEAD — 커밋 해시 앞 8자.
    Detached(String),
    /// 커밋이 하나도 없는 저장소.
    Unborn,
}

/// porcelain v2 머리줄(`branch.head`·`branch.oid`)에서 브랜치 칩 내용.
pub fn branch_text(head: Option<&str>, oid: Option<&str>) -> BranchText {
    match (head, oid) {
        (_, Some("(initial)")) | (_, None) => BranchText::Unborn,
        (Some("(detached)") | None, Some(oid)) => {
            BranchText::Detached(oid.chars().take(8).collect())
        }
        (Some(name), Some(_)) => BranchText::Name(name.to_string()),
    }
}

/// 변경 수 칩 내용.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangesText {
    Clean,
    One,
    Many(usize),
}

pub fn changes_text(changed: usize) -> ChangesText {
    match changed {
        0 => ChangesText::Clean,
        1 => ChangesText::One,
        n => ChangesText::Many(n),
    }
}

/// 칩 색의 뜻.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Danger,
    Warning,
    Accent,
}

/// 변경 수 칩 색: 충돌 > 변경 있음 > 깨끗함.
pub fn changes_tone(changed: usize, conflicted: usize) -> Tone {
    if conflicted > 0 {
        Tone::Danger
    } else if changed > 0 {
        Tone::Warning
    } else {
        Tone::Accent
    }
}

/// PR 칩 색: 실패한 체크 > 도는 체크 > 그 밖.
pub fn pull_tone(failing: u64, pending: u64) -> Tone {
    if failing > 0 {
        Tone::Danger
    } else if pending > 0 {
        Tone::Warning
    } else {
        Tone::Accent
    }
}

fn tone_color(tone: Tone, colors: &UiColors) -> Hsla {
    match tone {
        Tone::Danger => colors.danger,
        Tone::Warning => colors.warning,
        Tone::Accent => colors.accent,
    }
}

/// PR 칩 뒤의 체크 상태(실패 > 도는 중 > 통과, 체크가 없으면 없음).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChecksText {
    Failing(u64),
    Running(u64),
    Passed(u64),
}

pub fn checks_text(failing: u64, pending: u64, passing: u64) -> Option<ChecksText> {
    if failing > 0 {
        Some(ChecksText::Failing(failing))
    } else if pending > 0 {
        Some(ChecksText::Running(pending))
    } else if passing > 0 {
        Some(ChecksText::Passed(passing))
    } else {
        None
    }
}

/// 진행 표시(앱이 아는 진행 중 git 작업).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    MergingPr(u64),
    ClosingPr(u64),
    UpdatingPr(u64),
    CreatingWorktree,
    RemovingWorktree,
}

/// 이 저장소의 진행 중 요청들 `(verb, PR 번호)`(오래된 것 먼저)·워크트리 만들기·지우기 중 보일 것 하나:
/// PR 작업이 먼저, 그다음 만들기, 지우기.
pub fn progress(running: &[(&str, u64)], creating: bool, removing: bool) -> Option<Progress> {
    running
        .iter()
        .find_map(|(verb, number)| match *verb {
            "pr.merge" => Some(Progress::MergingPr(*number)),
            "pr.close" => Some(Progress::ClosingPr(*number)),
            "pr.updateBranch" => Some(Progress::UpdatingPr(*number)),
            _ => None,
        })
        .or_else(|| creating.then_some(Progress::CreatingWorktree))
        .or_else(|| removing.then_some(Progress::RemovingWorktree))
}

/// 경로 칩 폴더의 저장소 상태(백그라운드에서 읽은 것).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitSummary {
    /// 저장소 꼭대기.
    pub root: String,
    pub head: Option<String>,
    pub oid: Option<String>,
    /// 바뀐 파일 수(추적 안 된 파일 포함, 무시된 파일 제외).
    pub changed: usize,
    pub conflicted: usize,
}

impl GitSummary {
    /// PR 을 찾을 브랜치(분리 HEAD·빈 저장소면 없음).
    pub fn branch(&self) -> Option<String> {
        match branch_text(self.head.as_deref(), self.oid.as_deref()) {
            BranchText::Name(name) => Some(name),
            _ => None,
        }
    }
}

/// 상태바 왼쪽이 보일 자리.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChipPlace {
    /// 지금 범위(프로젝트·워크트리 폴더). PR 을 배포관리에서 열 때 쓴다.
    pub scope: Option<String>,
    /// 보이는 경로: 포커스 터미널의 작업 폴더, 모르면 범위 폴더. 원격이면 그 Mac 의 경로.
    pub path: String,
    /// git 을 읽을 폴더(원격이면 원격 범위 글자). None = git 칩 없음.
    pub git: Option<String>,
}

/// 변경 파일 팝오버의 한 줄.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedFile {
    pub path: String,
    /// 상태 글자(M·A·D·U …).
    pub badge: String,
    /// 올린(staged) 변경만 있다 — diff 도 그쪽을 연다.
    pub staged: bool,
}

/// 팝오버에 보이는 변경 파일 수.
const CHANGED_FILES_SHOWN: usize = 12;
/// 팝오버 한 줄에 보이는 경로 글자 수.
const CHANGED_PATH_CHARS: usize = 56;

/// `git.status` 답 → 변경 파일(git 순서, 무시된 파일 제외).
pub fn changed_files(value: &beamlink_protocol::Json) -> Vec<ChangedFile> {
    use beamlink_protocol::Json;
    let Some(Json::Array(items)) = value.get("entries") else {
        return Vec::new();
    };
    let on = |item: &Json, key: &str| matches!(item.get(key), Some(Json::Bool(true)));
    items
        .iter()
        .filter(|item| item.get("kind").and_then(Json::as_str) != Some("ignored"))
        .filter_map(|item| {
            Some(ChangedFile {
                path: item.get("path")?.as_str()?.to_string(),
                badge: item
                    .get("badge")
                    .and_then(Json::as_str)
                    .unwrap_or_default()
                    .to_string(),
                staged: on(item, "staged") && !on(item, "unstaged"),
            })
        })
        .collect()
}

/// 브랜치 팝오버의 한 줄.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchChoice {
    /// 보이는 이름(원격이면 `origin/feature`).
    pub label: String,
    /// `git.switch` 에 줄 이름(원격이면 앞의 원격 이름을 뗀 `feature` — git 이 추적 브랜치를 만든다).
    pub switch_to: String,
    pub remote: bool,
    pub current: bool,
}

/// `git.branches` 답 → 팝오버 줄. 로컬 전부, 그리고 같은 이름의 로컬 브랜치가 없는 원격만(이름순은 git 순서 그대로).
pub fn branch_choices(value: &beamlink_protocol::Json) -> Vec<BranchChoice> {
    use beamlink_protocol::Json;
    let Json::Array(items) = value else {
        return Vec::new();
    };
    let parsed: Vec<(String, bool, bool)> = items
        .iter()
        .filter_map(|item| {
            let name = item.get("name").and_then(Json::as_str)?.to_string();
            let remote = matches!(item.get("remote"), Some(Json::Bool(true)));
            let current = matches!(item.get("current"), Some(Json::Bool(true)));
            Some((name, remote, current))
        })
        .collect();
    let locals: HashSet<&str> = parsed
        .iter()
        .filter(|(_, remote, _)| !remote)
        .map(|(name, _, _)| name.as_str())
        .collect();
    parsed
        .iter()
        .filter_map(|(name, remote, current)| {
            if !remote {
                return Some(BranchChoice {
                    label: name.clone(),
                    switch_to: name.clone(),
                    remote: false,
                    current: *current,
                });
            }
            let short = name.split_once('/').map(|(_, rest)| rest)?;
            (!short.is_empty() && !locals.contains(short)).then(|| BranchChoice {
                label: name.clone(),
                switch_to: short.to_string(),
                remote: true,
                current: false,
            })
        })
        .collect()
}

/// 원격 사이드바(`sidebar.get`)가 받은 그 폴더의 브랜치(끝 `/` 는 무시). 모르는 폴더·분리 HEAD 면 None.
pub fn sidebar_branch(sidebar: &super::machine_hub::RemoteSidebar, folder: &str) -> Option<String> {
    let folder = folder.trim_end_matches('/');
    sidebar
        .worktrees
        .values()
        .flatten()
        .find(|f| f.path.trim_end_matches('/') == folder)?
        .branch
        .clone()
}

/// 칩 폴더의 git 을 부르는 수단.
pub enum ChipGit {
    /// 이 Mac 의 저장소(꼭대기).
    Local(std::path::PathBuf),
    /// 원격 머신의 폴더.
    Remote {
        backend: crate::remote::fs::Backend,
        root: String,
        machine: String,
    },
}

impl ChipGit {
    /// 변경 파일 경로의 기준 폴더.
    fn root(&self) -> String {
        match self {
            Self::Local(root) => root.display().to_string(),
            Self::Remote { root, .. } => root.clone(),
        }
    }

    /// verb 하나(막는다 — 백그라운드에서 부른다). 실패는 보일 문구.
    pub fn call(
        &self,
        verb: &str,
        args: &beamlink_protocol::Json,
    ) -> Result<beamlink_protocol::Json, String> {
        match self {
            Self::Local(root) => {
                crate::ext::git_api::dispatch(root, verb, args, &|_| Err("not supported".into()))
                    .map_err(|e| e.message)
            }
            Self::Remote { backend, root, .. } => {
                crate::remote::fs::dispatch_surface(backend, root, "git", verb, args, None, false)
                    .map_err(|e| e.message)
            }
        }
    }
}

/// 폴더의 저장소 상태(막는다 — 백그라운드에서 부른다). 저장소가 아니면 None.
fn read_summary(folder: &str) -> Option<GitSummary> {
    let git = crate::ext::git_api::repository(std::path::Path::new(folder))?;
    let status = git.status(false).ok()?;
    Some(GitSummary {
        root: git.root().display().to_string(),
        head: status.branch.head.clone(),
        oid: status.branch.oid.clone(),
        changed: status.entries.len(),
        conflicted: status.conflicted().len(),
    })
}

/// 상태바 git 칩 상태(창 하나).
#[derive(Default)]
pub struct GitChips {
    /// 상태바 왼쪽이 보일 자리(그릴 때마다 맞춘다).
    pub place: Option<ChipPlace>,
    /// 칩이 보이는 폴더(`place.git`).
    pub folder: Option<String>,
    /// 그 폴더의 저장소 상태. None = 저장소가 아니거나 아직 못 읽음(칩 없음).
    pub summary: Option<GitSummary>,
    /// 지금 브랜치의 PR. None = 아직 못 읽음(PR 칩 없음).
    pub pull: Option<BranchPull>,
    /// 읽는 중이다.
    pub loading: bool,
    /// 읽는 동안 들어온 다시 읽기(PR 까지 읽을지) — 끝나면 한 번만 더 읽는다.
    pub again: Option<bool>,
    /// 워크트리를 지우는 중인 프로젝트들.
    pub removing: HashSet<String>,
    /// 창 포커스 구독(처음 그릴 때 한 번).
    pub activation: Option<gpui::Subscription>,
}

/// 스피너 글자들.
pub(super) const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

impl WorkspaceView {
    /// 경로가 바뀌었으면 칩을 비우고 다시 읽는다(상태바가 꺼져 있으면 폴더 없음 — 읽지 않는다). 창 포커스
    /// 구독도 여기서 한 번 건다.
    pub(super) fn sync_git_chips(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.git_chips.activation.is_none() {
            self.git_chips.activation =
                Some(cx.observe_window_activation(window, |view, window, cx| {
                    if window.is_window_active() {
                        view.refresh_git_chips(true, cx);
                    }
                }));
        }
        let place = if self.settings.status_bar_visible {
            self.chip_place()
        } else {
            None
        };
        let folder = place.as_ref().and_then(|p| p.git.clone());
        self.git_chips.place = place;
        if folder != self.git_chips.folder {
            // 같은 저장소 안에서 `cd` 했으면 보이던 칩을 두고 다시 읽는다(깜빡임·PR 조회를 줄인다).
            let was_local = self
                .git_chips
                .folder
                .as_deref()
                .is_some_and(|f| crate::remote::fs::RemoteSource::from_scope(f).is_none());
            let same = was_local
                && matches!((&folder, &self.git_chips.summary),
                    (Some(folder), Some(summary)) if is_under(folder, &summary.root));
            self.git_chips.folder = folder;
            if !same {
                self.git_chips.summary = None;
                self.git_chips.pull = None;
            }
            self.refresh_git_chips(!same, cx);
        }
    }

    /*
     * 상태바가 따르는 자리
     *
     * 변경 전 정책 - 경로·브랜치·변경 수가 늘 사이드바에서 고른 프로젝트 폴더 기준이었다. 터미널에서 다른 폴더나
     *   저장소로 옮겨도 그대로였다.
     * 변경 후 정책 - 포커스 터미널의 작업 폴더를 따른다(이 Mac·원격 모두). 터미널이 아닌 페인이면 마지막 터미널 폴더,
     *   작업 폴더를 모르거나 지워졌으면 프로젝트 폴더. 원격 git 은 그 폴더를 품은 등록 폴더에서 읽고, 등록 폴더 밖이면
     *   경로만 보인다.
     * 변경 이유 - 실제 터미널이 열린 위치가 보이게.
     * 영향 범위 - 상태바 왼쪽의 경로·git 칩.
     */
    fn chip_place(&mut self) -> Option<ChipPlace> {
        let scope = self
            .arrangement
            .active_scope
            .clone()
            .filter(|s| !s.is_empty());
        let cwd = self.focused_terminal_cwd();
        if let Some((source, folder)) = self.active_remote() {
            let crate::remote::fs::RemoteSource::Machine(machine) = &source;
            let git = self
                .remote_git_folder()
                .map(|folder| super::machine_hub::remote_scope(machine, &folder));
            return Some(ChipPlace {
                scope,
                path: cwd.unwrap_or(folder),
                git,
            });
        }
        let path = cwd
            .filter(|cwd| std::path::Path::new(cwd).is_dir())
            .or_else(|| scope.clone())?;
        Some(ChipPlace {
            scope,
            git: Some(path.clone()),
            path,
        })
    }

    /// 칩을 백그라운드에서 다시 읽는다(`pull` = PR 도). 읽는 중이면 끝난 뒤 한 번만 더 읽는다. 브랜치가
    /// 바뀌었으면 `pull` 이 아니어도 PR 을 읽는다.
    pub(super) fn refresh_git_chips(&mut self, pull: bool, cx: &mut Context<Self>) {
        let Some(folder) = self.git_chips.folder.clone() else {
            return;
        };
        if self.git_chips.loading {
            self.git_chips.again = Some(self.git_chips.again.unwrap_or(false) || pull);
            return;
        }
        self.git_chips.loading = true;
        /*
         * 원격 범위의 상태바 git (원격 머신 6·7단계)
         *
         * 변경 전 정책 - 원격 머신 범위에서는 상태바 git 칩을 껐다(이 Mac 의 경로·git 만 읽었다).
         * 변경 후 정책 - 원격 머신·Connection 범위면 그 출처의 `git.status`(원격 머신 `ext.dispatch`·Connection ssh git)
         *   로 브랜치·변경 수만 백그라운드에서 읽는다. PR 칩·진행 표시는 이 Mac 도구(gh)·작업 목록이라 원격에서는 없다.
         *   다시 읽기 시점은 로컬과 같다(범위가 바뀔 때·창이 앞으로 올 때·git 패널이 바꾼 뒤).
         * 변경 이유 - 원격에서도 상태바 git 이 로컬과 같게(사용자 확정).
         * 영향 범위 - 원격 범위의 상태바 왼쪽 git 칩.
         *
         * 원격 칩이 비지 않게
         * 변경 전 정책 - 원격 `git.status` 가 실패하면(머신이 아직 안 붙음 — 창 복원 직후 등, 시한 초과) 칩이 비었고,
         *   범위가 바뀌거나 창이 앞으로 올 때까지 다시 읽지 않았다.
         * 변경 후 정책 - 실패하면 그 머신 사이드바(`sidebar.get`)가 이미 받은 그 폴더의 브랜치로 칩을 채운다(변경 수
         *   없음). 머신이 붙으면(`Connected(true)`) 그 머신 범위의 칩을 다시 읽는다.
         * 변경 이유 - 원격 머신 터미널에서 하단 브랜치가 안 보였다(사용자 보고 2026-12-14).
         * 영향 범위 - 원격 범위의 상태바 git 칩. 로컬 범위는 그대로.
         */
        if let Some((source, remote_folder)) = crate::remote::fs::RemoteSource::from_scope(&folder)
        {
            let machines = self.machines();
            let backend = machines
                .as_ref()
                .and_then(|machines| machines.backend(&source, &remote_folder));
            let fallback = machines.and_then(|machines| {
                let crate::remote::fs::RemoteSource::Machine(machine) = &source;
                sidebar_branch(machines.view(machine)?.sidebar.as_ref()?, &remote_folder)
            });
            cx.spawn(async move |view, cx| {
                let root = remote_folder.clone();
                let read = match backend {
                    Some(backend) => {
                        cx.background_executor()
                            .spawn(async move {
                                crate::remote::fs::branch_summary(&backend, &remote_folder)
                            })
                            .await
                    }
                    None => None,
                };
                let summary =
                    read.or_else(|| fallback.map(|head| (Some(head), 0)))
                        .map(|(head, changed)| GitSummary {
                            root,
                            head,
                            oid: None,
                            changed,
                            conflicted: 0,
                        });
                let _ = view.update(cx, |view, cx| {
                    view.git_chips.loading = false;
                    if view.git_chips.folder.as_deref() == Some(folder.as_str()) {
                        view.git_chips.summary = summary;
                        view.git_chips.pull = None;
                    }
                    if let Some(pull) = view.git_chips.again.take() {
                        view.refresh_git_chips(pull, cx);
                    }
                    cx.notify();
                });
            })
            .detach();
            return;
        }
        let head_of = |summary: Option<&GitSummary>| summary.map(|s| (s.root.clone(), s.branch()));
        let before = head_of(self.git_chips.summary.as_ref());
        cx.spawn(async move |view, cx| {
            let path = folder.clone();
            let summary = cx
                .background_executor()
                .spawn(async move { read_summary(&path) })
                .await;
            let branch = summary.as_ref().and_then(GitSummary::branch);
            let moved = head_of(summary.as_ref()) != before;
            let shown = view
                .update(cx, |view, cx| {
                    let same = view.git_chips.folder.as_deref() == Some(folder.as_str());
                    if same {
                        view.git_chips.summary = summary.clone();
                        cx.notify();
                    }
                    same
                })
                .unwrap_or(false);
            let found = match (shown, summary, branch.clone()) {
                (true, Some(summary), Some(name)) if pull || moved => Some(Some(
                    cx.background_executor()
                        .spawn(async move {
                            crate::ext::git_api::branch_pull(
                                std::path::Path::new(&summary.root),
                                &name,
                            )
                        })
                        .await,
                )),
                (true, _, None) => Some(None),
                _ => None,
            };
            let _ = view.update(cx, |view, cx| {
                view.git_chips.loading = false;
                if view.git_chips.folder.as_deref() == Some(folder.as_str())
                    && let Some(found) = found
                {
                    view.git_chips.pull = found;
                }
                if let Some(pull) = view.git_chips.again.take() {
                    view.refresh_git_chips(pull, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 칩 폴더 저장소의 진행 표시.
    fn git_progress(&self, folder: &str, summary: &GitSummary) -> Option<Progress> {
        let running: Vec<(String, u64)> = crate::ext::host::running_git()
            .into_iter()
            .filter(|r| {
                let root = r.root.display().to_string();
                root == folder || is_under(&root, &summary.root)
            })
            .map(|r| {
                let number = r
                    .args
                    .get("number")
                    .and_then(beamlink_protocol::Json::integer)
                    .and_then(|n| u64::try_from(n).ok())
                    .unwrap_or(0);
                (r.verb, number)
            })
            .collect();
        let running: Vec<(&str, u64)> = running.iter().map(|(v, n)| (v.as_str(), *n)).collect();
        let index = self.folder_index();
        let project = index.owner(folder).map(|(_, project)| project.to_string());
        let creating = matches!(
            &self.dialog,
            Some(Dialog::Worktree(form)) if form.creating && Some(&form.project) == project.as_ref()
        );
        let removing = project
            .as_ref()
            .is_some_and(|p| self.git_chips.removing.contains(p));
        progress(&running, creating, removing)
    }

    #[allow(clippy::too_many_arguments, reason = "one clickable chip")]
    fn git_chip(
        &self,
        id: &'static str,
        icon: &'static str,
        label: String,
        color: Hsla,
        tip: String,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .gap(sizes.px(4.0))
            .h_full()
            .text_color(color)
            .cursor_pointer()
            .hover(|s| s.text_color(colors.fg))
            .tooltip(text_tip(vec![tip], colors))
            .child(glyph(
                icon,
                f32::from(sizes.px(base::FONT_CAPTION)),
                color,
                window,
            ))
            .child(
                div()
                    .text_size(sizes.px(base::FONT_FOOTNOTE))
                    .font_weight(FontWeight::MEDIUM)
                    .child(label),
            )
    }

    /// 경로 묶음 뒤의 git 칩들(저장소가 아니거나 아직 못 읽었으면 없음).
    fn git_controls(
        &self,
        folder: &str,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(summary) = self
            .git_chips
            .summary
            .as_ref()
            .filter(|_| self.git_chips.folder.as_deref() == Some(folder))
        else {
            return Vec::new();
        };
        let separator = || {
            div()
                .w(px(1.0))
                .h_full()
                .flex_none()
                .bg(colors.border)
                .into_any_element()
        };
        let branch = match branch_text(summary.head.as_deref(), summary.oid.as_deref()) {
            BranchText::Name(name) => name,
            BranchText::Detached(hash) => trf("Detached %@", &[&hash]),
            BranchText::Unborn => tr("Unborn HEAD"),
        };
        let changes = match changes_text(summary.changed) {
            ChangesText::Clean => tr("Clean"),
            ChangesText::One => tr("1 Change"),
            ChangesText::Many(n) => trf("%lld Changes", &[&n.to_string()]),
        };
        let branch_chip = self
            .git_chip(
                "status-git-branch",
                "arrow.triangle.branch",
                branch.clone(),
                colors.fg_muted,
                trf("Branch: %@", &[&branch]),
                colors,
                sizes,
                window,
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, event: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    view.open_branch_menu(event.position, window, cx);
                }),
            );
        let changes_chip = self
            .git_chip(
                "status-git-changes",
                "plus.forwardslash.minus",
                changes.clone(),
                tone_color(changes_tone(summary.changed, summary.conflicted), colors),
                trf("Git Changes: %@", &[&changes]),
                colors,
                sizes,
                window,
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, event: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    view.open_changes_menu(event.position, window, cx);
                }),
            );
        let mut controls = vec![
            separator(),
            branch_chip.into_any_element(),
            separator(),
            changes_chip.into_any_element(),
        ];
        if let Some(progress) = self.git_progress(folder, summary) {
            let label = match progress {
                Progress::MergingPr(n) => trf("Merging PR #%lld", &[&n.to_string()]),
                Progress::ClosingPr(n) => trf("Closing PR #%lld", &[&n.to_string()]),
                Progress::UpdatingPr(n) => trf("Updating PR #%lld", &[&n.to_string()]),
                Progress::CreatingWorktree => tr("Creating worktree"),
                Progress::RemovingWorktree => tr("Removing worktree"),
            };
            controls.push(separator());
            controls.push(
                div()
                    .id("status-git-progress")
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(sizes.px(4.0))
                    .h_full()
                    .text_color(colors.fg_muted)
                    .child(
                        div()
                            .text_size(sizes.px(base::FONT_CAPTION))
                            .with_animation(
                                "status-git-spinner",
                                Animation::new(Duration::from_millis(800)).repeat(),
                                |el, delta| {
                                    let i = ((delta * SPINNER.len() as f32) as usize)
                                        .min(SPINNER.len() - 1);
                                    el.child(SPINNER[i])
                                },
                            ),
                    )
                    .child(
                        div()
                            .text_size(sizes.px(base::FONT_FOOTNOTE))
                            .font_weight(FontWeight::MEDIUM)
                            .child(label),
                    )
                    .into_any_element(),
            );
            return controls;
        }
        match &self.git_chips.pull {
            Some(BranchPull::Open {
                number,
                url: _,
                failing,
                pending,
                passing,
            }) => {
                let color = tone_color(pull_tone(*failing, *pending), colors);
                let checks = checks_text(*failing, *pending, *passing).map(|c| match c {
                    ChecksText::Failing(n) => trf("%lld failing", &[&n.to_string()]),
                    ChecksText::Running(n) => trf("%lld running", &[&n.to_string()]),
                    ChecksText::Passed(n) => trf("%lld passed", &[&n.to_string()]),
                });
                let title = trf("PR #%lld", &[&number.to_string()]);
                let tip = match &checks {
                    Some(checks) => format!("{title} · {checks}"),
                    None => title.clone(),
                };
                let number = *number;
                // 배포관리는 터미널 폴더가 아니라 프로젝트로 연다.
                let folder = self
                    .git_chips
                    .place
                    .as_ref()
                    .and_then(|p| p.scope.clone())
                    .unwrap_or_else(|| folder.to_string());
                let root = summary.root.clone();
                let chip = self
                    .git_chip(
                        "status-git-pr",
                        "arrow.triangle.pull",
                        title,
                        color,
                        tip,
                        colors,
                        sizes,
                        window,
                    )
                    .children(checks.map(|checks| {
                        div()
                            .text_size(sizes.px(base::FONT_CAPTION))
                            .child(format!("· {checks}"))
                    }))
                    /*
                     * 상태바 PR 칩 누르기
                     * - 변경 전 정책: PR 주소(https)를 기본 브라우저로 열었다.
                     * - 변경 후 정책: 그 프로젝트의 배포관리(Deploys) 탭을 열고 PR 리뷰 탭에서 그 PR 상세를 바로 연다.
                     * - 변경 이유: 앱 밖으로 나가지 않고 배포관리에서 PR 을 보고 머지·리뷰하게 한다.
                     * - 영향 범위: 이 Mac 범위 상태바의 열린 PR 칩만. git 패널 PR 줄과 원격 범위는 그대로.
                     */
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.open_pull_in_deploys(&folder, &root, number, cx);
                    }));
                controls.push(separator());
                controls.push(chip.into_any_element());
            }
            Some(BranchPull::Unavailable) => {
                controls.push(separator());
                controls.push(
                    div()
                        .id("status-git-pr-unavailable")
                        .flex()
                        .flex_none()
                        .items_center()
                        .h_full()
                        .px(sizes.px(2.0))
                        .cursor_pointer()
                        .tooltip(text_tip(
                            vec![tr(
                                "Pull request status is unavailable. Click to retry. GitHub pull requests require an installed and authenticated gh CLI.",
                            )],
                            colors,
                        ))
                        .on_click(cx.listener(|view, _, _, cx| view.refresh_git_chips(true, cx)))
                        .child(glyph(
                            "arrow.triangle.pull",
                            f32::from(sizes.px(base::FONT_CAPTION)),
                            colors.fg_dim,
                            window,
                        ))
                        .into_any_element(),
                );
            }
            Some(BranchPull::None) | None => {}
        }
        controls
    }
}

impl WorkspaceView {
    /// 경로 메뉴: 경로 복사, Finder 에서 보기(폴더가 있을 때).
    fn open_path_menu(
        &mut self,
        path: String,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut menu = MenuBuilder::new();
        let p = path.clone();
        menu.item(tr("Copy Path"), move |_, _, cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(p.clone()));
        });
        if std::path::Path::new(&path).is_dir() {
            menu.item(tr("Show in Finder"), move |_, _, _| {
                let _ = std::process::Command::new("/usr/bin/open")
                    .arg(&path)
                    .spawn();
            });
        }
        self.open_context_menu(menu, at, window, cx);
    }

    /// 칩 폴더의 git 을 부를 수단(로컬 = 그 저장소, 원격 = 그 머신). 칩이 없으면 None.
    fn chip_git(&self) -> Option<ChipGit> {
        let folder = self.git_chips.folder.clone()?;
        let summary = self.git_chips.summary.as_ref()?;
        if let Some((source, remote_folder)) = crate::remote::fs::RemoteSource::from_scope(&folder)
        {
            let crate::remote::fs::RemoteSource::Machine(machine) = &source;
            let backend = self.machines()?.backend(&source, &remote_folder)?;
            return Some(ChipGit::Remote {
                backend,
                root: remote_folder,
                machine: machine.clone(),
            });
        }
        Some(ChipGit::Local(std::path::PathBuf::from(&summary.root)))
    }

    /*
     * 상태바 브랜치 칩: 브랜치 팝오버
     *
     * 변경 전 정책 - 브랜치 칩(로컬·원격)을 누르면 git 패널을 열었다. 브랜치를 보거나 바꾸려면 패널 안 메뉴로 가야 했다.
     * 변경 후 정책 - 누르면 칩 자리에 팝오버를 연다: 지금 브랜치(체크), 바꿀 수 있는 로컬 브랜치, 로컬에 없는 원격
     *   브랜치, 그리고 "Git 패널 열기". 목록은 그 폴더의 `git.branches`(원격 범위면 그 머신의 `ext.dispatch`)를
     *   백그라운드에서 읽어 만든다. 고르면 `git.switch`(원격 브랜치는 원격 이름을 뗀 이름 — git 이 추적 브랜치를
     *   만든다) 뒤 칩을 다시 읽고, 원격이면 그 머신 사이드바도 다시 받는다. 실패는 git 이 준 문구 그대로 알림.
     *   변경 수 칩은 지금처럼 git 패널을 연다.
     * 변경 이유 - 하단에서 바로 브랜치를 보고 바꾸게(사용자 요청 2026-12-14).
     * 영향 범위 - 상태바 브랜치 칩 클릭. 전환은 git 패널의 전환과 같은 verb 라 같은 규칙(변경이 남아 충돌하면 git 거절).
     *
     * 변경 전 정책 - 목록을 다 읽은 뒤에 팝오버를 열었다. 원격 머신은 읽는 데 시간이 걸려 누르고 한참 뒤에 떴다.
     * 변경 후 정책 - 누르면 바로 연다(지금 브랜치 + 도는 표시의 "불러오는 중" + Git 패널 열기). 목록이 오면 그
     *   팝오버가 아직 열려 있을 때만 같은 자리의 전체 목록으로 바꾼다. 그 사이 닫았으면 다시 열지 않는다. 읽기
     *   실패는 열려 있으면 닫고 알린다.
     * 변경 이유 - 원격 브랜치 지연이 반응 없음처럼 보였다(시험 2026-12-15).
     * 영향 범위 - 브랜치 칩 팝오버가 뜨는 시점과 불러오는 동안의 내용. 목록·전환 동작은 그대로.
     */
    fn open_branch_menu(
        &mut self,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(git) = self.chip_git() else {
            self.set_git_panel(true, cx);
            return;
        };
        let mut loading = MenuBuilder::new();
        loading.heading(tr("Current Branch"));
        loading
            .item(self.current_branch_label(&[]), |_, _, _| {})
            .set_checked(true);
        loading.separator();
        loading
            .item(tr("Loading branches…"), |_, _, _| {})
            .set_loading();
        loading.separator();
        loading.item(tr("Open Git Panel"), |view, _, cx| {
            view.set_git_panel(true, cx);
        });
        let menu_id = self.open_context_menu(loading, at, window, cx);
        let git = std::sync::Arc::new(git);
        cx.spawn_in(window, async move |view, cx| {
            let runner = git.clone();
            let listed = cx
                .background_executor()
                .spawn(async move { runner.call("git.branches", &beamlink_protocol::Json::Null) })
                .await;
            let _ = view.update_in(cx, move |view, window, cx| {
                let still_open = view.context_menu_is_open(menu_id);
                match listed {
                    Ok(value) if still_open => {
                        view.show_branch_menu(git, branch_choices(&value), at, window, cx);
                    }
                    Ok(_) => {}
                    Err(message) => {
                        if still_open {
                            view.close_context_menu(window, cx);
                        }
                        view.report_problem(
                            super::toast::ProblemKind::Error,
                            tr("Couldn't read the branches"),
                            Some(message),
                            cx,
                        );
                    }
                }
            });
        })
        .detach();
    }

    /*
     * 상태바 변경 수 칩: 변경 파일 팝오버
     *
     * 변경 전 정책 - 숫자만 보였고, 누르면 git 패널(원격은 브랜치 메뉴)을 열었다.
     * 변경 후 정책 - 누르면 변경 파일을 상태 글자와 함께 보인다(많으면 앞의 것만). 파일을 고르면 그 diff 를, "Git 패널
     *   열기"는 오른쪽 패널을 연다. 변경이 없으면 바로 패널을 연다. 원격도 같다.
     * 변경 이유 - 어떤 파일이 바뀌었는지 패널을 열지 않고 보게.
     * 영향 범위 - 상태바 변경 수 칩(이 Mac·원격).
     */
    fn open_changes_menu(
        &mut self,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let changed = self.git_chips.summary.as_ref().map_or(0, |s| s.changed);
        let Some(git) = self.chip_git().filter(|_| changed > 0) else {
            self.set_git_panel(true, cx);
            return;
        };
        let mut loading = MenuBuilder::new();
        loading
            .item(tr("Loading changes…"), |_, _, _| {})
            .set_loading();
        loading.separator();
        loading.item(tr("Open Git Panel"), |view, _, cx| {
            view.set_git_panel(true, cx);
        });
        let menu_id = self.open_context_menu(loading, at, window, cx);
        let root = git.root();
        cx.spawn_in(window, async move |view, cx| {
            let read = cx
                .background_executor()
                .spawn(async move { git.call("git.status", &beamlink_protocol::Json::Null) })
                .await;
            let _ = view.update_in(cx, move |view, window, cx| {
                if !view.context_menu_is_open(menu_id) {
                    return;
                }
                match read {
                    Ok(value) => {
                        view.show_changes_menu(root, changed_files(&value), at, window, cx);
                    }
                    Err(message) => {
                        view.close_context_menu(window, cx);
                        view.report_problem(
                            super::toast::ProblemKind::Error,
                            tr("Couldn't read the changes"),
                            Some(message),
                            cx,
                        );
                    }
                }
            });
        })
        .detach();
    }

    fn show_changes_menu(
        &mut self,
        root: String,
        files: Vec<ChangedFile>,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut menu = MenuBuilder::new();
        menu.heading(match changes_text(files.len()) {
            ChangesText::Clean => tr("Clean"),
            ChangesText::One => tr("1 Change"),
            ChangesText::Many(n) => trf("%lld Changes", &[&n.to_string()]),
        });
        for file in files.iter().take(CHANGED_FILES_SHOWN) {
            let label = format!(
                "{}  {}",
                file.badge,
                shortened(&file.path, CHANGED_PATH_CHARS)
            );
            let (root, file) = (root.clone(), file.clone());
            menu.item(label, move |view, _, cx| {
                // 추적 안 된 폴더는 diff 가 없다 — 패널에서 본다.
                if file.path.ends_with('/') {
                    view.set_git_panel(true, cx);
                } else {
                    view.open_diff(root.clone(), file.path.clone(), file.staged, cx);
                }
            });
        }
        if files.len() > CHANGED_FILES_SHOWN {
            let more = (files.len() - CHANGED_FILES_SHOWN).to_string();
            menu.item(trf("and %@ more", &[&more]), |view, _, cx| {
                view.set_git_panel(true, cx);
            });
        }
        menu.separator();
        menu.item(tr("Open Git Panel"), |view, _, cx| {
            view.set_git_panel(true, cx);
        });
        self.open_context_menu(menu, at, window, cx);
    }

    /// 팝오버 맨 위 "지금 브랜치" 줄: 목록에서 고른 것, 없으면(불러오는 중·목록에 없음) 칩의 값.
    fn current_branch_label(&self, choices: &[BranchChoice]) -> String {
        choices
            .iter()
            .find(|c| c.current)
            .map(|c| c.label.clone())
            .unwrap_or_else(|| {
                let summary = self.git_chips.summary.as_ref();
                match branch_text(
                    summary.and_then(|s| s.head.as_deref()),
                    summary.and_then(|s| s.oid.as_deref()),
                ) {
                    BranchText::Name(name) => name,
                    BranchText::Detached(hash) => trf("Detached %@", &[&hash]),
                    BranchText::Unborn => tr("Unborn HEAD"),
                }
            })
    }

    fn show_branch_menu(
        &mut self,
        git: std::sync::Arc<ChipGit>,
        choices: Vec<BranchChoice>,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut menu = MenuBuilder::new();
        menu.heading(tr("Current Branch"));
        menu.item(self.current_branch_label(&choices), |_, _, _| {})
            .set_checked(true);
        let others: Vec<&BranchChoice> = choices.iter().filter(|c| !c.current).collect();
        for (remote, heading) in [(false, tr("Local Branches")), (true, tr("Remote Branches"))] {
            let group: Vec<&&BranchChoice> = others.iter().filter(|c| c.remote == remote).collect();
            if group.is_empty() {
                continue;
            }
            menu.separator();
            menu.heading(heading);
            for choice in group {
                let (git, name) = (git.clone(), choice.switch_to.clone());
                menu.item(choice.label.clone(), move |view, _, cx| {
                    view.switch_branch(git.clone(), name.clone(), cx);
                })
                .set_checked(false);
            }
        }
        if others.is_empty() {
            menu.separator();
            menu.item(tr("No other branches"), |_, _, _| {})
                .set_disabled(true);
        }
        menu.separator();
        menu.item(tr("Open Git Panel"), |view, _, cx| {
            view.set_git_panel(true, cx);
        });
        self.open_context_menu(menu, at, window, cx);
    }

    fn switch_branch(
        &mut self,
        git: std::sync::Arc<ChipGit>,
        name: String,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |view, cx| {
            let runner = git.clone();
            let args = beamlink_protocol::Json::Object(vec![(
                "name".into(),
                beamlink_protocol::Json::String(name.clone()),
            )]);
            let switched = cx
                .background_executor()
                .spawn(async move { runner.call("git.switch", &args) })
                .await;
            let _ = view.update(cx, |view, cx| {
                if let Err(message) = switched {
                    view.report_problem(
                        super::toast::ProblemKind::Error,
                        trf("Couldn't switch to %@", &[&name]),
                        Some(message),
                        cx,
                    );
                }
                if let ChipGit::Remote { machine, .. } = git.as_ref()
                    && let Some(machines) = view.machines()
                {
                    machines.refresh_sidebar(machine);
                }
                view.refresh_git_chips(true, cx);
            });
        })
        .detach();
    }

    fn path_items(
        &self,
        path: &str,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let display = path_label(path, &self.home);
        let available = std::path::Path::new(path).is_dir();
        let reveal = path.to_string();
        let menu_path = path.to_string();
        let actions_path = path.to_string();
        let chip = div()
            .id("status-path")
            .flex()
            .flex_initial()
            .min_w(px(0.0))
            .items_center()
            .gap(sizes.px(4.0))
            .h_full()
            .text_color(colors.fg_muted)
            .tooltip(text_tip(vec![trf("Folder: %@", &[&display])], colors))
            .when(available, |chip| {
                chip.cursor_pointer()
                    .hover(|s| s.text_color(colors.fg))
                    .on_click(move |_, _, _| {
                        let _ = std::process::Command::new("/usr/bin/open")
                            .arg("-R")
                            .arg(&reveal)
                            .spawn();
                    })
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    view.open_path_menu(menu_path.clone(), event.position, window, cx);
                }),
            )
            .child(glyph(
                "folder",
                f32::from(sizes.px(base::FONT_CAPTION)),
                colors.fg_muted,
                window,
            ))
            .child(
                div()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(sizes.px(base::FONT_FOOTNOTE))
                    .font_weight(FontWeight::MEDIUM)
                    .child(shortened(&display, PATH_CHARS)),
            );
        let actions = div()
            .id("status-path-actions")
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(sizes.px(18.0))
            .rounded(sizes.px(base::RADIUS_SM))
            .cursor_pointer()
            .hover(|s| s.bg(colors.hover))
            .tooltip(text_tip(
                vec![trf("Actions for %@", &[&tr("Folder")])],
                colors,
            ))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    view.open_path_menu(actions_path.clone(), event.position, window, cx);
                }),
            )
            .child(glyph(
                "ellipsis",
                f32::from(sizes.px(base::FONT_FOOTNOTE)),
                colors.fg_muted,
                window,
            ));
        vec![chip.into_any_element(), actions.into_any_element()]
    }

    /*
     * 상태바 왼쪽 묶음
     *
     * 변경 전 정책 - 경로 칩과 ⋯ 단추만 있었다.
     * 변경 후 정책 - 경로 칩 폴더가 git 저장소면 그 뒤에 구분선을 사이에 두고 브랜치 칩, 변경 수 칩, 그리고 진행 중
     *   git 작업이 있으면 진행 표시를, 없으면 PR 칩(열린 PR) 또는 PR 미확인 칩을 놓는다. 저장소가 아니거나 경로
     *   칩이 없으면 git 칩도 없다.
     * 변경 이유 - 상태바에서 바로 git 상태를 보고 다루게 한다.
     * 영향 범위 - 워크스페이스 창 상태바 왼쪽 묶음. 오른쪽 묶음은 그대로.
     */
    pub(super) fn status_bar(
        &self,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // 원격 머신 폴더(원격 머신 5단계): 이 Mac 의 경로·git 을 보지 않고 머신 이름과 그 머신의 폴더만 보인다.
        let left = match (self.git_chips.place.clone(), self.active_remote()) {
            (Some(ChipPlace { path: folder, .. }), Some((source, _))) => {
                let crate::remote::fs::RemoteSource::Machine(machine) = &source;
                let (name, symbol) = (
                    self.machine_name(machine)
                        .unwrap_or_else(|| tr("Removed Machine")),
                    "desktopcomputer",
                );
                let mut items = vec![
                    div()
                        .id("status-machine")
                        .flex()
                        .items_center()
                        .gap(sizes.px(6.0))
                        .min_w(px(0.0))
                        .text_size(sizes.px(base::FONT_FOOTNOTE))
                        .text_color(colors.fg_muted)
                        .tooltip(text_tip(vec![name.clone(), folder.clone()], colors))
                        .child(glyph(
                            symbol,
                            f32::from(sizes.px(11.0)),
                            colors.fg_muted,
                            window,
                        ))
                        .child(div().flex_none().child(name))
                        .child(div().min_w(px(0.0)).truncate().child(folder))
                        .into_any_element(),
                ];
                // 원격 git 칩: 브랜치·변경 수. PR·진행은 원격에서 없다.
                if let Some(summary) = &self.git_chips.summary {
                    let branch = summary.head.clone().unwrap_or_else(|| tr("Detached"));
                    items.push(
                        self.git_chip(
                            "status-remote-git",
                            "arrow.triangle.branch",
                            branch.clone(),
                            colors.fg_muted,
                            trf("Branch: %@", &[&branch]),
                            colors,
                            sizes,
                            window,
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|view, event: &gpui::MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                view.open_branch_menu(event.position, window, cx);
                            }),
                        )
                        .into_any_element(),
                    );
                    if summary.changed > 0 {
                        let changes = match changes_text(summary.changed) {
                            ChangesText::Clean => tr("Clean"),
                            ChangesText::One => tr("1 Change"),
                            ChangesText::Many(n) => trf("%lld Changes", &[&n.to_string()]),
                        };
                        items.push(
                            self.git_chip(
                                "status-remote-git-changes",
                                "plus.forwardslash.minus",
                                changes.clone(),
                                tone_color(
                                    changes_tone(summary.changed, summary.conflicted),
                                    colors,
                                ),
                                trf("Git Changes: %@", &[&changes]),
                                colors,
                                sizes,
                                window,
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|view, event: &gpui::MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    view.open_changes_menu(event.position, window, cx);
                                }),
                            )
                            .into_any_element(),
                        );
                    }
                }
                items
            }
            (Some(ChipPlace { path, .. }), None) => {
                let mut items = self.path_items(&path, colors, sizes, window, cx);
                items.extend(self.git_controls(&path, colors, sizes, window, cx));
                items
            }
            (None, _) => Vec::new(),
        };
        let runtime = runtime_label(
            self.session_feed.is_some(),
            self.runtime_tried,
            self.runtime_connected,
        )
        .map(|label| {
            div()
                .id("status-runtime")
                .flex()
                .items_center()
                .gap(sizes.spacing(4))
                .text_color(colors.fg_muted)
                .text_size(sizes.px(base::FONT_FOOTNOTE))
                .tooltip(text_tip(vec![tr("Terminal Runtime")], colors))
                .child(tr(label))
        });
        // 업데이트 칩: Sparkle 이 새 버전·실패를 알렸을 때만. 점 + 라벨, 누르면 Sparkle 업데이트 창.
        let update = update_chip(&crate::macos::update_status()).map(|(label, failed)| {
            div()
                .id("status-update")
                .flex()
                .flex_none()
                .items_center()
                .gap(sizes.px(6.0))
                .h_full()
                .text_color(colors.fg_muted)
                .text_size(sizes.px(base::FONT_FOOTNOTE))
                .font_weight(FontWeight::MEDIUM)
                .cursor_pointer()
                .hover(|s| s.text_color(colors.fg))
                .on_click(|_, _, _| crate::macos::check_for_updates())
                .child(
                    div()
                        .size(sizes.px(5.0))
                        .flex_none()
                        .rounded_full()
                        .bg(if failed {
                            colors.warning
                        } else {
                            colors.accent
                        }),
                )
                .child(label)
        });
        div()
            .id("status-bar")
            .flex()
            .flex_none()
            .items_center()
            .h(sizes.px(base::STATUS_BAR))
            .bg(colors.bg)
            .border_t_1()
            .border_color(colors.border)
            .child(
                div()
                    .flex()
                    .flex_grow()
                    .min_w(px(0.0))
                    .items_center()
                    .gap(sizes.px(8.0))
                    .h_full()
                    .px(sizes.px(10.0))
                    .children(left),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(sizes.px(8.0))
                    .h_full()
                    .px(sizes.px(10.0))
                    .children(update)
                    .children(runtime)
                    // 음성 입력 — AI 사용량 배지 바로 왼쪽.
                    .child(self.voice_button(colors, sizes, window, cx))
                    // AI 사용량 배지(오른쪽 끝).
                    .child(self.usage_badge(colors, sizes, cx)),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changed_files_skip_ignored_and_open_the_right_side() {
        let value = beamlink_protocol::parse_json(
            br#"{"entries":[
                {"path":"a.rs","kind":"ordinary","staged":true,"unstaged":false,"badge":"M"},
                {"path":"b.rs","kind":"ordinary","staged":true,"unstaged":true,"badge":"M"},
                {"path":"new/","kind":"untracked","staged":false,"unstaged":true,"badge":"U"},
                {"path":"target/","kind":"ignored"}]}"#,
        )
        .unwrap();
        let files = changed_files(&value);
        let seen: Vec<_> = files
            .iter()
            .map(|f| (f.badge.as_str(), f.path.as_str(), f.staged))
            .collect();
        assert_eq!(
            seen,
            [
                ("M", "a.rs", true),
                ("M", "b.rs", false),
                ("U", "new/", false)
            ]
        );
        assert!(changed_files(&beamlink_protocol::Json::Null).is_empty());
    }

    #[test]
    fn paths_under_home_use_a_tilde() {
        assert_eq!(path_label("/Users/me", "/Users/me"), "~");
        assert_eq!(path_label("/Users/me/work/a", "/Users/me"), "~/work/a");
        assert_eq!(path_label("/Users/meow", "/Users/me"), "/Users/meow");
        assert_eq!(path_label("/tmp/x", "/Users/me"), "/tmp/x");
        assert_eq!(path_label("/tmp", "/"), "/tmp");
    }

    #[test]
    fn long_paths_keep_their_end() {
        let long = "~/workspace/demo-apps/beamlink-app-rust-port/crates";
        let short = shortened(long, PATH_CHARS);
        assert_eq!(short.chars().count(), PATH_CHARS);
        assert!(short.starts_with('…') && short.ends_with("rust-port/crates"));
        assert_eq!(shortened("~/한글/폴더", PATH_CHARS), "~/한글/폴더");
        let exact: String = "a".repeat(PATH_CHARS);
        assert_eq!(shortened(&exact, PATH_CHARS), exact);
    }

    #[test]
    fn runtime_label_says_connecting_until_the_first_answer() {
        assert_eq!(runtime_label(true, false, false), Some("Connecting…"));
        assert_eq!(runtime_label(true, true, false), Some("Disconnected"));
        assert_eq!(runtime_label(true, true, true), None);
        assert_eq!(runtime_label(false, false, false), Some("Disconnected"));
    }

    #[test]
    fn branch_chip_names_the_branch_or_the_detached_commit() {
        assert_eq!(
            branch_text(Some("main"), Some("1234abcd5678")),
            BranchText::Name("main".into())
        );
        assert_eq!(
            branch_text(Some("(detached)"), Some("1234abcd5678")),
            BranchText::Detached("1234abcd".into())
        );
        assert_eq!(
            branch_text(Some("(detached)"), Some("abc")),
            BranchText::Detached("abc".into())
        );
        assert_eq!(
            branch_text(Some("main"), Some("(initial)")),
            BranchText::Unborn
        );
        assert_eq!(branch_text(None, None), BranchText::Unborn);
        let summary = |head: &str, oid: &str| GitSummary {
            root: "/r".into(),
            head: Some(head.into()),
            oid: Some(oid.into()),
            changed: 0,
            conflicted: 0,
        };
        assert_eq!(
            summary("feat/x", "ab12").branch().as_deref(),
            Some("feat/x")
        );
        assert_eq!(summary("(detached)", "ab12").branch(), None);
        assert_eq!(summary("main", "(initial)").branch(), None);
    }

    #[test]
    fn changes_chip_counts_and_colours() {
        assert_eq!(changes_text(0), ChangesText::Clean);
        assert_eq!(changes_text(1), ChangesText::One);
        assert_eq!(changes_text(12), ChangesText::Many(12));
        assert_eq!(changes_tone(0, 0), Tone::Accent);
        assert_eq!(changes_tone(3, 0), Tone::Warning);
        assert_eq!(changes_tone(3, 1), Tone::Danger, "충돌이 먼저");
    }

    #[test]
    fn pull_chip_checks_prefer_failures_then_running() {
        assert_eq!(checks_text(0, 0, 0), None);
        assert_eq!(checks_text(0, 0, 4), Some(ChecksText::Passed(4)));
        assert_eq!(checks_text(0, 2, 4), Some(ChecksText::Running(2)));
        assert_eq!(checks_text(1, 2, 4), Some(ChecksText::Failing(1)));
        assert_eq!(pull_tone(0, 0), Tone::Accent);
        assert_eq!(pull_tone(0, 2), Tone::Warning);
        assert_eq!(pull_tone(1, 2), Tone::Danger);
    }

    #[test]
    fn progress_prefers_pull_request_work_then_worktrees() {
        assert_eq!(progress(&[], false, false), None);
        assert_eq!(progress(&[("git.commit", 0)], false, false), None);
        assert_eq!(
            progress(&[("git.push", 0), ("pr.merge", 7)], true, true),
            Some(Progress::MergingPr(7))
        );
        assert_eq!(
            progress(&[("pr.close", 3)], false, false),
            Some(Progress::ClosingPr(3))
        );
        assert_eq!(
            progress(&[("pr.updateBranch", 9)], false, false),
            Some(Progress::UpdatingPr(9))
        );
        assert_eq!(
            progress(&[("pr.comment", 9)], true, true),
            Some(Progress::CreatingWorktree)
        );
        assert_eq!(progress(&[], false, true), Some(Progress::RemovingWorktree));
    }

    /// 브랜치 팝오버: 로컬 전부(지금 브랜치 표시), 로컬에 같은 이름이 없는 원격만(원격 이름을 뗀 이름으로 전환).
    #[test]
    fn branch_choices_keep_locals_and_untracked_remotes() {
        let value = beamlink_protocol::parse_json(
            br#"[
                {"name":"main","remote":false,"current":true},
                {"name":"feature","remote":false,"current":false},
                {"name":"origin/main","remote":true,"current":false},
                {"name":"origin/fix/login","remote":true,"current":false},
                {"name":"bad","remote":true}
            ]"#,
        )
        .unwrap();
        let choices = branch_choices(&value);
        let shown: Vec<(&str, &str, bool, bool)> = choices
            .iter()
            .map(|c| (c.label.as_str(), c.switch_to.as_str(), c.remote, c.current))
            .collect();
        assert_eq!(
            shown,
            [
                ("main", "main", false, true),
                ("feature", "feature", false, false),
                ("origin/fix/login", "fix/login", true, false),
            ]
        );
        assert!(branch_choices(&beamlink_protocol::Json::Null).is_empty());
    }

    /// 원격 칩 대신 값: 사이드바가 받은 그 폴더(끝 `/` 무시)의 브랜치.
    #[test]
    fn sidebar_branch_finds_the_folder() {
        let mut sidebar = super::super::machine_hub::RemoteSidebar::default();
        let mut main = super::super::model::worktrees::Folder::new("/Users/me/app");
        main.branch = Some("main".into());
        let mut tree = super::super::model::worktrees::Folder::new("/Users/me/app.worktrees/x");
        tree.branch = Some("x".into());
        sidebar
            .worktrees
            .insert("/Users/me/app".into(), vec![main, tree]);
        assert_eq!(
            sidebar_branch(&sidebar, "/Users/me/app/").as_deref(),
            Some("main")
        );
        assert_eq!(
            sidebar_branch(&sidebar, "/Users/me/app.worktrees/x").as_deref(),
            Some("x")
        );
        assert_eq!(sidebar_branch(&sidebar, "/Users/me/other"), None);
    }
}
