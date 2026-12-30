//! 내장 git 웹 표면을 창에 놓는 곳(git 패널·diff 탭은 웹 표면, 페이지는 새로 작성).
//!
//! - 오른쪽 git 패널(현행 사이드바 Git 화면 `GitPanelView`): 레일 단추·사이드바 "Show Git"로 연다. 문맥 =
//!   지금 보는 폴더(프로젝트·워크트리)와 테마. 폴더가 없으면(기타) 페이지가 안내를 보인다.
//! - diff 탭(현행 `DiffPane`): `PaneContent::Diff` 페인의 본문. 문맥 = 루트·경로·staged·테마.
//! - 페이지가 부탁한 화면 동작(`git.openDiff`·`git.openPanel`)을 처리한다. diff 열기는 현행 `reveal` 과 같다:
//!   같은 diff 를 보이는 페인이 있으면(지금 폴더 탭 먼저) 그리로, 없으면 새 탭.
//!
//! 저장소 폴더는 여기(앱)가 문맥으로 정한다 — 페이지는 고르지 못한다(`ext::host` 의 git 라우터가 문맥만 읽는다).

use beamlink_protocol::{Json, Uuid};
use gpui::{AnyElement, Context, Hsla, IntoElement, ParentElement as _, Styled as _, Window, div};

use super::model::layout::{Node, PaneContent};
use super::model::state::Tab;
use super::settings::GIT_PANEL_OPEN_KEY;
use super::style::colors::UiColors;
use super::style::metrics::Sizes;
use super::view::WorkspaceView;
use crate::ext::git_api::OWNER;
use crate::ext::host::ExtAction;

/// 오른쪽 git 패널 자리 이름.
pub const GIT_PANEL_KEY: &str = "git-panel";

/// diff 페인 자리 이름.
pub fn diff_key(pane: Uuid) -> String {
    format!("diff:{pane}")
}

/// CSS 색(`rgba(r,g,b,a)`).
pub fn css(color: Hsla) -> String {
    let c = gpui::Rgba::from(color);
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!(
        "rgba({},{},{},{:.3})",
        byte(c.r),
        byte(c.g),
        byte(c.b),
        c.a.clamp(0.0, 1.0)
    )
}

/// 페이지가 쓰는 테마(앱 색 그대로 — 사이드바·탭과 같은 색).
pub fn theme_json(colors: &UiColors, dark: bool, font_px: f32) -> Json {
    let pairs = [
        ("bg", colors.bg),
        ("fg", colors.fg),
        ("fgMuted", colors.fg_muted),
        ("fgDim", colors.fg_dim),
        ("surface", colors.surface),
        ("raised", colors.raised()),
        ("border", colors.border),
        ("hover", colors.hover),
        ("accent", colors.accent),
        ("accentSoft", colors.accent_soft),
        ("onAccent", colors.on_accent),
        ("warning", colors.warning),
        ("danger", colors.danger),
        ("diffAdded", colors.diff_added),
        ("diffRemoved", colors.diff_removed),
        ("diffHunk", colors.diff_hunk),
    ];
    let mut fields: Vec<(String, Json)> = pairs
        .iter()
        .map(|(name, color)| (name.to_string(), Json::String(css(*color))))
        .collect();
    fields.push(("dark".into(), Json::Bool(dark)));
    // 페이지 문구 언어(앱 언어 설정을 따른다). 페이지는 영어·한국어 두 벌을 가진다.
    let lang = if crate::l10n::is_korean() { "ko" } else { "en" };
    fields.push(("lang".into(), Json::String(lang.into())));
    fields.push(("fontPx".into(), Json::Number(format!("{font_px:.1}"))));
    Json::Object(fields)
}

/// 원격 범위 표면 문맥에 더하는 값: 출처 꼬리표와 그 범위 폴더(호스트가 이것으로 원격에 보낸다).
pub fn remote_fields(
    remote: Option<&(crate::remote::fs::RemoteSource, String)>,
) -> Vec<(&'static str, Json)> {
    match remote {
        Some((source, root)) => vec![
            ("remote", Json::String(source.tag())),
            ("remoteRoot", Json::String(root.clone())),
        ],
        None => Vec::new(),
    }
}

fn context(fields: Vec<(&str, Json)>) -> Json {
    Json::Object(
        fields
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    )
}

/// 지금 포커스된 페인의 종류(터미널 추종용).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FocusedPane {
    /// 고른 탭이 없다.
    Nothing,
    /// 터미널 페인과 그 작업 폴더(런타임이 아직 알리지 않았으면 None).
    Terminal(Option<String>),
    /// 에디터·diff·웹 표면 같은 터미널 아닌 페인.
    Other,
}

/*
 * 따라갈 터미널 폴더
 *
 * 변경 전 정책 - 포커스 페인이 터미널일 때만 그 작업 폴더를 따랐다. 에디터·diff 탭으로 포커스가 가면 폴더가 없어
 *   git·files 패널이 사이드바 폴더(프로젝트 루트)로 돌아갔다 — 트리에서 파일을 열거나 git 패널에서 diff 를 열면
 *   그 즉시 패널이 다른 폴더로 바뀌었다.
 * 변경 후 정책 - 터미널이 포커스면 그 작업 폴더를 따르고 (소속 폴더, 작업 폴더)로 기억한다. 터미널 아닌 페인이
 *   포커스면 같은 소속 폴더에서 기억한 터미널 폴더를 그대로 쓴다(다른 프로젝트로 가면 쓰지 않는다). 작업 폴더를
 *   모르는 터미널이거나 고른 탭이 없으면 따를 폴더가 없다.
 * 변경 이유 - 터미널이 아닌 탭에 포커스해도 지금 폴더를 유지해야 패널이 흔들리지 않는다.
 * 영향 범위 - git 패널 대상(추종일 때)·files 패널 시작 폴더(따라가기 켬일 때). 핀·끔은 그대로.
 */
pub fn follow_cwd(
    focused: FocusedPane,
    scope: Option<&str>,
    kept: &mut Option<(Option<String>, String)>,
) -> Option<String> {
    match focused {
        FocusedPane::Terminal(Some(cwd)) => {
            *kept = Some((scope.map(str::to_string), cwd.clone()));
            Some(cwd)
        }
        FocusedPane::Terminal(None) | FocusedPane::Nothing => None,
        FocusedPane::Other => kept
            .as_ref()
            .filter(|(owner, _)| owner.as_deref() == scope)
            .map(|(_, cwd)| cwd.clone()),
    }
}

/// diff 를 보이는 페인이 있는 탭과 그 페인. `first` 폴더의 탭을 먼저 본다(현행 reveal).
pub fn find_diff(tabs: &[Tab], first: Option<&str>, wanted: &PaneContent) -> Option<(Uuid, Uuid)> {
    let hit = |t: &Tab| {
        t.root
            .leaves()
            .into_iter()
            .find(|(_, c)| *c == wanted)
            .map(|(pane, _)| (t.id, pane))
    };
    tabs.iter()
        .filter(|t| t.scope.as_deref() == first)
        .find_map(hit)
        .or_else(|| {
            tabs.iter()
                .filter(|t| t.scope.as_deref() != first)
                .find_map(hit)
        })
}

impl WorkspaceView {
    pub(super) fn ext_theme(&self, colors: &UiColors, window: &Window, sizes: Sizes) -> Json {
        theme_json(
            colors,
            self.is_dark(window),
            f32::from(sizes.px(super::style::metrics::base::FONT_BODY)),
        )
    }

    /*
     * git 패널이 보여 줄 폴더
     *
     * 변경 전 정책 - 패널은 늘 사이드바에서 고른 폴더(프로젝트·워크트리)만 봤다.
     * 변경 후 정책 - 셋 중 하나: ① 핀(사용자가 지금 폴더에 못 박음) ② 추종(설정 켬, 기본) — 포커스 터미널의
     *   작업 폴더에서 저장소 꼭대기를 찾아 본다. 저장소가 아니면 사이드바 폴더로 돌아간다 ③ 추종 끔 — 사이드바 폴더.
     *   찾은 결과는 폴더가 바뀔 때만 다시 계산한다(그리기마다 git 을 부르지 않게).
     * 변경 이유 - 터미널에서 다른 저장소로 옮겨 가면 패널도 따라가야 한다.
     * 영향 범위 - git 패널 문맥뿐. diff 탭은 자기가 정한 대상을 그대로 본다.
     */
    /*
     * 원격 범위의 git 패널 대상 (원격 머신 6·7단계)
     *
     * 변경 전 정책 - 원격 머신 범위에서는 git 패널 대상이 없었다(패널이 "폴더 없음").
     * 변경 후 정책 - 원격 머신·Connection 범위면 그 범위 폴더가 대상이다(핀·터미널 추종은 이 Mac 경로라 쓰지
     *   않는다). 요청은 문맥의 `remote` 로 그 출처에 간다([`crate::ext::host`]).
     * 변경 이유 - 원격에서도 git 패널이 로컬과 같게(사용자 확정).
     * 영향 범위 - 원격 범위의 git 패널 문맥.
     *
     * 원격 터미널 위치 따르기
     * 변경 전 정책 - 원격 범위에서는 터미널이 어디에 있든 범위 폴더(프로젝트)만 봤다.
     * 변경 후 정책 - 터미널 따라가기가 켜져 있으면 포커스 원격 터미널의 작업 폴더를 품은 가장 깊은 등록 폴더(프로젝트·
     *   워크트리)를 본다. 등록 폴더 밖이면 범위 폴더. 원격 Mac 은 등록되지 않은 폴더의 git 을 열어 주지 않는다.
     * 변경 이유 - 상태바와 패널이 실제 터미널이 있는 곳을 보이게.
     * 영향 범위 - 원격 범위의 git 패널·상태바 git 칩·거기서 연 diff.
     */
    fn git_target(&mut self) -> (Option<String>, &'static str) {
        let folder = self
            .arrangement
            .active_scope
            .clone()
            .filter(|s| !s.is_empty());
        if let Some((_, remote)) = self.active_remote() {
            let followed = self
                .settings
                .git_follow_terminal
                .then(|| self.remote_git_folder())
                .flatten();
            return (Some(followed.unwrap_or(remote)), "folder");
        }
        if let Some(pinned) = self.git_pinned.clone() {
            return (Some(pinned), "pinned");
        }
        if !self.settings.git_follow_terminal {
            return (folder, "folder");
        }
        let Some(cwd) = self.focused_terminal_cwd() else {
            return (folder, "folder");
        };
        let cached = match &self.git_follow_cache {
            Some((seen, root)) if *seen == cwd => root.clone(),
            _ => {
                let root = beamlink_git::repository_root(std::path::Path::new(&cwd))
                    .map(|path| path.display().to_string());
                self.git_follow_cache = Some((cwd.clone(), root.clone()));
                root
            }
        };
        match cached {
            Some(root) => (Some(root), "terminal"),
            None => (folder, "folder"),
        }
    }

    /// 포커스 페인의 터미널 작업 폴더(없으면 None). 파일 패널도 쓴다. 터미널 아닌 페인이 포커스면 같은
    /// 소속 폴더에서 마지막으로 본 터미널 폴더([`follow_cwd`]). 원격 범위면 그 머신의 터미널만 보고 그 Mac 의 경로를 준다.
    pub(super) fn focused_terminal_cwd(&mut self) -> Option<String> {
        let machine = self.active_remote().map(|(source, _)| {
            let crate::remote::fs::RemoteSource::Machine(machine) = source;
            machine
        });
        let scope = self
            .arrangement
            .active_scope
            .clone()
            .filter(|s| !s.is_empty());
        let focused = match self.arrangement.selected(scope.as_deref()) {
            None => FocusedPane::Nothing,
            Some(tab) => {
                let pane = tab
                    .focused_pane
                    .filter(|p| tab.root.contains(*p))
                    .or_else(|| tab.root.leaves().first().map(|(id, _)| *id));
                let content = pane.and_then(|p| tab.root.content(p));
                let cwd = match &machine {
                    Some(machine) => content
                        .and_then(|c| c.remote_terminal())
                        .filter(|(m, _)| m == machine)
                        .map(|(m, id)| self.remote_session(m, id).and_then(|s| s.cwd)),
                    None => content.and_then(|c| c.terminal_id()).map(|id| {
                        self.sessions
                            .get(id)
                            .and_then(|session| session.cwd.clone())
                    }),
                };
                match cwd {
                    Some(cwd) => FocusedPane::Terminal(cwd.filter(|cwd| !cwd.is_empty())),
                    None => FocusedPane::Other,
                }
            }
        };
        follow_cwd(focused, scope.as_deref(), &mut self.followed_terminal)
    }

    /// 원격 범위에서 git 을 볼 폴더: 포커스 터미널의 작업 폴더를 품은 가장 깊은 등록 폴더. 작업 폴더를 모르면 범위 폴더,
    /// 등록 폴더 밖이면 None.
    pub(super) fn remote_git_folder(&mut self) -> Option<String> {
        let (source, folder) = self.active_remote()?;
        let crate::remote::fs::RemoteSource::Machine(machine) = &source;
        let Some(cwd) = self.focused_terminal_cwd() else {
            return Some(folder);
        };
        let machines = self.machines()?;
        let view = machines.view(machine);
        let owner = view
            .as_ref()
            .and_then(|v| v.sidebar.as_ref())
            .and_then(|sidebar| {
                let index = super::model::worktrees::FolderIndex::new(
                    &sidebar.projects,
                    &sidebar.worktrees,
                );
                index.owner(&cwd).map(|(folder, _)| folder.to_string())
            });
        owner.or_else(|| super::project_sidebar::is_under(&cwd, &folder).then_some(folder))
    }

    /// 오른쪽 git 패널(열려 있을 때). 문맥 = 보여 줄 폴더·그 출처·테마.
    pub(super) fn git_panel(
        &mut self,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
    ) -> Option<AnyElement> {
        if !self.settings.git_panel_open || self.settings_active() {
            return None;
        }
        let (folder, kind) = self.git_target();
        // 원격 요청은 문맥의 remoteRoot 로 가므로 보여 줄 폴더와 같게 한다.
        let remote = self
            .active_remote()
            .map(|(source, scope)| (source, folder.clone().unwrap_or(scope)));
        let mut fields = vec![
            ("root", folder.map_or(Json::Null, Json::String)),
            ("rootKind", Json::String(kind.into())),
            ("follow", Json::Bool(self.settings.git_follow_terminal)),
            (
                "pinned",
                Json::Bool(self.git_pinned.is_some() && remote.is_none()),
            ),
            ("theme", self.ext_theme(colors, window, sizes)),
        ];
        fields.extend(remote_fields(remote.as_ref()));
        let ctx = context(fields);
        Some(
            div()
                .flex_none()
                .w(sizes.px(self.settings.right_panel_width))
                .h_full()
                .border_l_1()
                .border_color(colors.border)
                .bg(colors.bg)
                .child(crate::ext::host::slot(
                    &self.ext_slots,
                    GIT_PANEL_KEY,
                    OWNER,
                    "index.html",
                    ctx,
                ))
                .into_any_element(),
        )
    }

    /// diff 페인 본문.
    #[allow(clippy::too_many_arguments, reason = "one pane body")]
    pub(super) fn diff_surface(
        &self,
        pane: Uuid,
        root: &str,
        path: &str,
        staged: bool,
        remote: Option<&(crate::remote::fs::RemoteSource, String)>,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
    ) -> AnyElement {
        let mut fields = vec![
            ("root", Json::String(root.to_string())),
            ("path", Json::String(path.to_string())),
            ("staged", Json::Bool(staged)),
            ("theme", self.ext_theme(colors, window, sizes)),
        ];
        // diff 는 자기가 정한 폴더를 본다(탭 범위의 프로젝트와 다른 워크트리일 수 있다).
        let remote = remote.map(|(source, _)| (source.clone(), root.to_string()));
        fields.extend(remote_fields(remote.as_ref()));
        let ctx = context(fields);
        div()
            .size_full()
            .bg(colors.bg)
            .child(crate::ext::host::slot(
                &self.ext_slots,
                &diff_key(pane),
                OWNER,
                "diff.html",
                ctx,
            ))
            .into_any_element()
    }

    /// git 패널 열기·닫기. 오른쪽 패널은 하나만 — 열면 파일 패널을 숨긴다(트리 상태는 유지).
    pub(super) fn set_git_panel(&mut self, open: bool, cx: &mut Context<Self>) {
        self.settings.git_panel_open = open;
        let defaults = crate::macos::UserDefaults::standard();
        defaults.set_bool(GIT_PANEL_OPEN_KEY, open);
        if open && self.settings.files_panel_open {
            self.settings.files_panel_open = false;
            defaults.set_bool(super::settings::FILES_PANEL_OPEN_KEY, false);
        }
        cx.notify();
    }

    /// 사이드바 "Show Git"(현행 "Git 보기"): 그 폴더로 가서 git 패널을 연다.
    pub(super) fn show_git(&mut self, folder: String, cx: &mut Context<Self>) {
        self.set_active_folder(Some(folder), cx);
        self.set_git_panel(true, cx);
    }

    /// 현행 `openDiff` → `reveal`: 같은 diff 를 보이는 페인이 있으면 그 탭·페인, 없으면 새 탭(소속 = 그 루트의 폴더).
    pub(super) fn open_diff(
        &mut self,
        root: String,
        path: String,
        staged: bool,
        cx: &mut Context<Self>,
    ) {
        let content = PaneContent::Diff { root, path, staged };
        let active = self
            .arrangement
            .active_scope
            .clone()
            .filter(|s| !s.is_empty());
        if let Some((tab, pane)) = find_diff(&self.arrangement.tabs, active.as_deref(), &content) {
            self.select_tab(tab, cx);
            self.focus_pane(tab, pane, cx);
            return;
        }
        // 원격 범위의 git 패널에서 연 diff 는 그 원격 범위 탭으로(이 Mac 폴더 색인은 원격 경로를 모른다).
        let remote_scope = active
            .clone()
            .filter(|s| crate::remote::fs::RemoteSource::from_scope(s).is_some());
        let scope = match &content {
            _ if remote_scope.is_some() => remote_scope,
            PaneContent::Diff { root, .. } => self
                .folder_index()
                .owner(root)
                .map(|(folder, _)| folder.to_string()),
            _ => None,
        };
        let mut random = beamlink_host::SystemRandom;
        let tab_id = beamlink_host::random_uuid(&mut random);
        let pane = beamlink_host::random_uuid(&mut random);
        let mut tab = Tab::new(tab_id, Node::leaf(pane, content), scope);
        tab.focused_pane = Some(pane);
        self.arrangement.tabs.push(tab);
        self.select_tab(tab_id, cx);
    }

    /// 내장 페이지가 부탁한 화면 동작.
    pub(super) fn apply_ext_actions(
        &mut self,
        actions: Vec<ExtAction>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for action in actions {
            match action.verb.as_str() {
                // 컨트롤룸·작성 도우미의 세션 입력.
                v if v.starts_with("deck.agent") => {
                    self.apply_agent_action(v, &action.args, window, cx);
                }
                // 라이브 캔버스: 페이지 상태·고른 요소 보내기.
                v if v.starts_with("canvas.") => {
                    self.apply_canvas_action(&action.key, v, &action.args, cx);
                }
                // 노트 실시간 전사.
                "deck.voiceLive" => self.voice_live_action(&action.key, &action.args, cx),
                "git.openDiff" => {
                    let root = self
                        .ext_slots
                        .context(&action.key)
                        .and_then(|c| c.get("root").and_then(Json::as_str).map(str::to_string));
                    let path = action.args.get("path").and_then(Json::as_str);
                    let staged = matches!(action.args.get("staged"), Some(Json::Bool(true)));
                    if let (Some(root), Some(path)) = (root, path)
                        && !path.is_empty()
                        && !path.starts_with('/')
                        && !path.split('/').any(|p| p == "..")
                    {
                        self.open_diff(root, path.to_string(), staged, cx);
                    }
                }
                "git.openPanel" => self.set_git_panel(true, cx),
                // 상태바 git 칩: 호스트가 알린 상태 변화·작업 끝·작업 시작.
                crate::ext::host::CHIPS_STATUS => self.refresh_git_chips(false, cx),
                crate::ext::host::CHIPS_REPOSITORY => self.refresh_git_chips(true, cx),
                crate::ext::host::CHIPS_PROGRESS => cx.notify(),
                // 에디터 페이지의 첫 편집: 그 탭이 미리보기 탭이면 고정한다.
                "files.edited" => self.editor_edited(&action.key, cx),
                // 에디터 설정 시트: 아는 키·맞는 값만 저장하고 다시 그려 모든 에디터 탭에 건넨다.
                "files.setConfig" => {
                    let defaults = crate::macos::UserDefaults::standard();
                    for stored in self.settings.apply_editor_patch(&action.args) {
                        match stored {
                            super::settings::Stored::Bool(key, on) => defaults.set_bool(key, on),
                            super::settings::Stored::Double(key, v) => defaults.set_double(key, v),
                            super::settings::Stored::Text(key, v) => defaults.set_string(key, &v),
                        }
                    }
                    cx.notify();
                }
                // 추종 켜기·끄기. 끄면 핀도 푼다.
                "git.setFollow" => {
                    let on = matches!(action.args.get("on"), Some(Json::Bool(true)));
                    self.settings.git_follow_terminal = on;
                    crate::macos::UserDefaults::standard()
                        .set_bool(super::settings::GIT_FOLLOW_TERMINAL_KEY, on);
                    if !on {
                        self.git_pinned = None;
                    }
                    cx.notify();
                }
                // 지금 보는 폴더에 못 박기 / 풀기(워크트리 핀).
                // 핀은 이 Mac 폴더만(원격 범위의 폴더를 이 Mac 경로로 못 박지 않는다).
                "git.pinTarget" if self.active_remote().is_some() => {}
                "git.pinTarget" => {
                    if self.git_pinned.is_some() {
                        self.git_pinned = None;
                    } else {
                        self.git_pinned = self.git_target().0;
                    }
                    cx.notify();
                }
                // 에이전트 위임: 앱이 준비한 명령을 토큰으로 꺼내 새 세션으로.
                "deck.startAgent" => {
                    if let Some(token) = action.args.get("token").and_then(Json::as_str) {
                        self.start_agent(token, cx);
                    }
                }
                "deck.focusAgent" => {
                    if let Some(dir) = action.args.get("dir").and_then(Json::as_str) {
                        self.focus_agent_dir(dir, cx);
                    }
                }
                // 노트 메모 "이슈로 등록": 그 노트 탭의 프로젝트(문맥 — 페이지가 고르지 못한다)의 새 이슈 폼.
                "deck.newIssue" => {
                    let project = self.ext_slots.context(&action.key).and_then(|c| {
                        c.get("project")
                            .and_then(|p| p.get("path"))
                            .and_then(Json::as_str)
                            .map(str::to_string)
                    });
                    if let Some(project) = project.filter(|p| !p.is_empty()) {
                        self.new_issue_for(&project, cx);
                    }
                }
                _ => {}
            }
        }
    }

    /// 어느 탭에도 없는 diff·에디터 페인의 표면을 없앤다(페인을 닫으면 표면도 닫는다 — 에디터는 닫히기 전에 저장).
    pub(super) fn prune_diff_surfaces(&self) {
        let live: std::collections::HashSet<String> = self
            .arrangement
            .tabs
            .iter()
            .flat_map(|t| t.root.leaves())
            .filter_map(|(pane, c)| match c {
                PaneContent::Diff { .. } => Some(diff_key(pane)),
                PaneContent::Editor { .. } => Some(super::files_panel::editor_key(pane)),
                PaneContent::Deck { .. } => Some(super::deck_surfaces::deck_key(pane)),
                PaneContent::Terminal(_) | PaneContent::RemoteTerminal { .. } => None,
            })
            .collect();
        self.ext_slots.retain(|key| {
            !(key.starts_with("diff:") || key.starts_with("editor:") || key.starts_with("deck:"))
                || live.contains(key)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    fn diff(path: &str) -> PaneContent {
        PaneContent::Diff {
            root: "/r".into(),
            path: path.into(),
            staged: false,
        }
    }

    #[test]
    fn reveal_prefers_the_shown_folder_then_any_tab() {
        let tabs = vec![
            Tab::new(id(1), Node::leaf(id(11), diff("a")), Some("/other".into())),
            Tab::new(id(2), Node::leaf(id(21), diff("a")), Some("/r".into())),
            Tab::new(id(3), Node::leaf(id(31), diff("b")), Some("/other".into())),
        ];
        assert_eq!(
            find_diff(&tabs, Some("/r"), &diff("a")),
            Some((id(2), id(21)))
        );
        assert_eq!(
            find_diff(&tabs, Some("/r"), &diff("b")),
            Some((id(3), id(31)))
        );
        assert_eq!(find_diff(&tabs, Some("/r"), &diff("c")), None);
        let staged = PaneContent::Diff {
            root: "/r".into(),
            path: "a".into(),
            staged: true,
        };
        assert_eq!(find_diff(&tabs, None, &staged), None, "staged 는 다른 diff");
    }

    #[test]
    fn colors_become_css() {
        assert_eq!(css(gpui::black()), "rgba(0,0,0,1.000)");
        assert_eq!(css(gpui::white()), "rgba(255,255,255,1.000)");
        assert_eq!(diff_key(id(5)), format!("diff:{}", id(5)));
    }
}
