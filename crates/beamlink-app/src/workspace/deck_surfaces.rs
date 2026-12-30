//! 사이드바에서 여는 관리 탭(사용자 정정 2026-12-05 — 별도 묶음이 아니라 사이드바 구성 안으로).
//!
//! 진입점은 사이드바다: 프로젝트 메뉴 "관리" 묶음(이슈·배포·브랜치 청소·노트)은 그 프로젝트 탭 줄에 프로젝트·종류당
//! 탭 하나를 열고(있으면 그리로), 그룹 메뉴 "노트…"는 그룹 범위 노트를 지금 있는 곳에 연다. 따로 떨어진 묶음
//! 화면이나 팔레트 전용 진입점은 두지 않는다(노트 열기·빠른 메모만 팔레트에 남는다).
//!
//! - 페인 종류 `PaneContent::Deck { view, root }`. 레이아웃 파일에는 쓰지 않는 일시 탭이다(`Arrangement::persistable`).
//!   `view` = issues·deploys·cleanup·notes, 그룹 노트는 `notes:ws:<그룹 id>`.
//! - 본문은 웹 표면 `deck:<pane>`(주인 `deck`, `index.html`). 문맥 = 화면·폴더·프로젝트·노트 범위·테마·포커스 요청.
//!   폴더는 앱이 정한다 — 페이지는 고르지 못한다(`ext::host` 의 deck 라우터가 문맥만 읽는다).

use beamlink_protocol::{Json, Uuid};
use gpui::{AnyElement, Context, IntoElement, ParentElement as _, Styled as _, Window, div};

use super::model::layout::{Node, PaneContent};
use super::model::state::Tab;
use super::style::colors::UiColors;
use super::style::metrics::Sizes;
use super::view::WorkspaceView;

/// 열 수 있는 관리 화면(기본 이름 — 그룹 노트는 `notes:ws:<id>`).
/// 하위 작업은 `subagent:<부모 세션>:<자식>`(하위 작업마다 탭 하나).
/// `canvas` 는 라이브 캔버스 — 탭 규칙만 같이 쓰고 본문은 `live_canvas` 가 그린다.
pub const VIEWS: &[&str] = &[
    "cleanup", "notes", "issues", "deploys", "board", "subagent", "canvas",
];

/// 그룹 노트 화면 이름의 머리.
const GROUP_NOTES: &str = "notes:ws:";

/// 화면 이름의 기본 부분(`notes:ws:…` → `notes`).
pub fn view_base(view: &str) -> &str {
    view.split(':').next().unwrap_or(view)
}

/// 화면 이름(영어 키, 띄울 때 지역화).
pub fn view_title(view: &str) -> &'static str {
    match view_base(view) {
        "issues" => "Issues",
        "deploys" => "Deploys",
        "cleanup" => "Branch Cleanup",
        "board" => "Control Room",
        "subagent" => "Subagent",
        "canvas" => "Live Canvas",
        _ => "Notes",
    }
}

/// 머리줄 기호(SF Symbol).
pub fn view_symbol(view: &str) -> &'static str {
    match view_base(view) {
        "issues" => "exclamationmark.circle",
        "deploys" => "shippingbox",
        "cleanup" => "scissors",
        "board" => "rectangle.3.group",
        "subagent" => "arrow.triangle.branch",
        "canvas" => "cursorarrow.rays",
        _ => "note.text",
    }
}

/// 사이드바 헤더에서 여는 전체 보기 화면(페이지 문맥 `mode: "all"`).
pub const ALL_NOTES: &str = "notes:all";
pub const ALL_ISSUES: &str = "issues:all";

/// 전체 보기 화면인가(`<종류>:all`).
pub fn is_all_view(view: &str) -> bool {
    view.strip_prefix(view_base(view)) == Some(":all")
}

/// 그룹 노트 화면 이름.
pub fn group_notes_view(group: Uuid) -> String {
    format!("{GROUP_NOTES}{group}")
}

/// 그룹 노트 화면이면 그 그룹 id.
pub fn group_of_view(view: &str) -> Option<Uuid> {
    Uuid::parse_str(view.strip_prefix(GROUP_NOTES)?).ok()
}

/// deck 페인 자리 이름.
pub fn deck_key(pane: Uuid) -> String {
    format!("deck:{pane}")
}

/// 같은 화면·폴더를 보이는 페인(지금 폴더 탭 먼저).
pub fn find_deck(tabs: &[Tab], first: Option<&str>, wanted: &PaneContent) -> Option<(Uuid, Uuid)> {
    super::git_surfaces::find_diff(tabs, first, wanted)
}

impl WorkspaceView {
    /// 관리 탭 본문(웹 표면).
    pub(super) fn deck_surface(
        &self,
        pane: Uuid,
        view: &str,
        root: &str,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
    ) -> AnyElement {
        // 노트 범위·이슈 저장소 맞추기에 쓰는 프로젝트(경로·이름). 목록에 없으면 폴더 자신.
        let project = self
            .projects
            .containing(root, &self.home)
            .map(|p| (p.path.clone(), p.name.clone()))
            .unwrap_or_else(|| {
                let name = root
                    .trim_end_matches('/')
                    .rsplit('/')
                    .next()
                    .unwrap_or(root);
                (root.to_string(), name.to_string())
            });
        /*
         * 노트 범위 문맥 (deck 노트 화면 재구성 2026-12-14)
         *
         * 변경 전 정책 - 그룹 노트면 그 그룹(kind·id·name), 아니면 프로젝트.
         * 변경 후 정책 - 그룹 범위에 소속 프로젝트 경로(`members`)를 더한다. 노트 탭에는 새 노트 범위 고르기용
         *   `scopeChoices`(그룹들·프로젝트들)를 싣는다.
         * 변경 이유 - 그룹 노트 탭의 기본 보기가 그룹·소속 프로젝트·전역 노트를 함께 보이고, 새 노트를 아무 범위로나 만든다.
         * 영향 범위 - deck 노트 탭 문맥만(다른 deck 화면은 쓰지 않는다).
         */
        let note_scope = match group_of_view(view) {
            Some(group) => {
                let found = self.sidebar.groups.iter().find(|g| g.id == group);
                Json::Object(vec![
                    ("kind".into(), Json::String("ws".into())),
                    ("id".into(), Json::String(group.to_string())),
                    (
                        "name".into(),
                        Json::String(found.map(|g| g.name.clone()).unwrap_or_default()),
                    ),
                    (
                        "members".into(),
                        Json::Array(
                            found
                                .map(|g| g.members.iter().cloned().map(Json::String).collect())
                                .unwrap_or_default(),
                        ),
                    ),
                ])
            }
            None => Json::Object(vec![
                ("kind".into(), Json::String("proj".into())),
                ("id".into(), Json::String(project.0.clone())),
                ("name".into(), Json::String(project.1.clone())),
            ]),
        };
        let mut fields = vec![
            ("view".into(), Json::String(view_base(view).to_string())),
            // 사이드바 헤더의 전체 보기(노트 "전체"·이슈 "전체 프로젝트")면 "all".
            (
                "mode".into(),
                Json::String(if is_all_view(view) { "all" } else { "" }.into()),
            ),
            ("root".into(), Json::String(root.to_string())),
            (
                "project".into(),
                Json::Object(vec![
                    ("path".into(), Json::String(project.0)),
                    ("name".into(), Json::String(project.1)),
                ]),
            ),
            ("noteScope".into(), note_scope),
            // 살아 있는 세션의 폴더(위임한 에이전트가 아직 도는지 — 실행 중 표시).
            (
                "agentDirs".into(),
                Json::Array(
                    self.sessions
                        .sessions
                        .values()
                        .filter_map(|s| s.cwd.clone())
                        .collect::<std::collections::BTreeSet<_>>()
                        .into_iter()
                        .map(Json::String)
                        .collect(),
                ),
            ),
            /*
             * 이슈 중복 실행 검사용 에이전트 세션
             * 변경 전 정책 - 페이지는 살아 있는 세션의 폴더(agentDirs)와 자기 실행 기록만으로 "실행 중"을 판정했다 —
             *   다른 경로(직접 연 터미널·다른 창)로 같은 이슈를 잡은 에이전트는 몰랐다.
             * 변경 후 정책 - 에이전트가 도는 세션마다 폴더·에이전트 이름·명령줄·제목·이름을 넘긴다. 페이지가 이슈 위임을
             *   시작하기 전에 그 이슈 번호가 들어 있는 세션이 있으면 막는다.
             * 변경 이유 - 이슈 중복 실행 막기.
             * 영향 범위 - deck 페이지 문맥(읽기 전용). 이 Mac 세션만(원격 머신 세션은 넣지 않는다).
             */
            (
                "agentSessions".into(),
                Json::Array(
                    self.sessions
                        .sessions
                        .values()
                        .filter(|s| s.agent.is_some())
                        .map(|s| {
                            let text = [&s.command, &s.title, &s.label]
                                .into_iter()
                                .flatten()
                                .cloned()
                                .collect::<Vec<_>>()
                                .join("\n");
                            Json::Object(vec![
                                (
                                    "cwd".into(),
                                    Json::String(s.cwd.clone().unwrap_or_default()),
                                ),
                                (
                                    "agent".into(),
                                    Json::String(s.agent.clone().unwrap_or_default()),
                                ),
                                ("text".into(), Json::String(text)),
                            ])
                        })
                        .collect(),
                ),
            ),
            ("theme".into(), self.ext_theme(colors, window, sizes)),
            // 포커스 요청(종류·순번 — 순번이 바뀔 때만 페이지가 반응한다).
            (
                "focus".into(),
                self.deck_focus
                    .get(&pane)
                    .map_or(Json::Null, |(what, n, number)| {
                        let mut focus = vec![
                            ("what".into(), Json::String((*what).into())),
                            ("n".into(), Json::Number(n.to_string())),
                        ];
                        if let Some(number) = number {
                            focus.push(("number".into(), Json::Number(number.to_string())));
                        }
                        Json::Object(focus)
                    }),
            ),
        ];
        // 컨트롤룸은 에이전트 카드, 노트는 작성 도우미 세션(화면 글자 포함).
        match view_base(view) {
            "board" => fields.push(("agents".into(), self.board_context())),
            "notes" => {
                fields.push(("helpers".into(), self.helper_context()));
                fields.push(("scopeChoices".into(), self.note_scope_choices()));
            }
            "subagent" => fields.push(("subagent".into(), self.subagent_context(view))),
            _ => {}
        }
        let ctx = Json::Object(fields);
        div()
            .size_full()
            .bg(colors.bg)
            .child(crate::ext::host::slot(
                &self.ext_slots,
                &deck_key(pane),
                crate::ext::deck_api::OWNER,
                "index.html",
                ctx,
            ))
            .into_any_element()
    }

    /// 새 노트 범위 고르기: 그룹들(`ws`)과 프로젝트들(`proj`, 사이드바 순서). 전역은 페이지가 앞에 붙인다.
    fn note_scope_choices(&self) -> Json {
        let pick = |kind: &str, id: String, name: String| {
            Json::Object(vec![
                ("kind".into(), Json::String(kind.into())),
                ("id".into(), Json::String(id)),
                ("name".into(), Json::String(name)),
            ])
        };
        let groups = self
            .sidebar
            .groups
            .iter()
            .map(|g| pick("ws", g.id.to_string(), g.name.clone()));
        let projects = self
            .projects
            .projects
            .iter()
            .map(|p| pick("proj", p.path.clone(), p.name.clone()));
        Json::Array(groups.chain(projects).collect())
    }

    /// 관리 탭을 연다: `root` 폴더의 탭 줄에 화면·폴더당 하나(있으면 그리로). 노트는 탭 하나를 데려온다
    /// ([`Self::bring_notes_tab`]). 연 페인을 돌려준다.
    pub(super) fn open_deck_at(
        &mut self,
        view: &str,
        root: String,
        cx: &mut Context<Self>,
    ) -> Uuid {
        let content = PaneContent::Deck {
            view: view.to_string(),
            root: root.clone(),
        };
        if view_base(view) == "notes"
            && let Some(pane) = self.bring_notes_tab(&content, &root, cx)
        {
            return pane;
        }
        if let Some((tab, pane)) = find_deck(&self.arrangement.tabs, Some(&root), &content) {
            self.select_tab(tab, cx);
            self.focus_pane(tab, pane, cx);
            return pane;
        }
        let mut random = beamlink_host::SystemRandom;
        let tab_id = beamlink_host::random_uuid(&mut random);
        let pane = beamlink_host::random_uuid(&mut random);
        let mut tab = Tab::new(tab_id, Node::leaf(pane, content), Some(root));
        tab.focused_pane = Some(pane);
        self.arrangement.tabs.push(tab);
        self.select_tab(tab_id, cx);
        pane
    }

    /*
     * 노트 탭 하나
     *
     * 변경 전 정책 - 노트 탭은 프로젝트마다(그 프로젝트 탭 줄에), 그룹 노트는 그룹마다(`notes:ws:<id>`) 따로 열렸다.
     * 변경 후 정책 - 노트를 여는 모든 경로(사이드바·메뉴·헤더·빠른 메모·팔레트·그룹 노트)가 열려 있는 노트 탭 하나를
     *   찾아, 그 탭을 지금 연 폴더의 탭 줄로 옮기고 그 페인을 새 범위(프로젝트 또는 그룹)로 바꾼다. 없으면 전처럼 새로 연다.
     *   페이지는 범위가 바뀌면 범위 거르기·연 노트를 새 범위에 맞춘다.
     * 변경 이유 - 프로젝트를 넘나드는 노트 탭 하나.
     * 영향 범위 - 노트 탭 열기·위치. 다른 관리 탭(이슈·배포·청소)은 전처럼 프로젝트·종류당 하나.
     */
    fn bring_notes_tab(
        &mut self,
        content: &PaneContent,
        root: &str,
        cx: &mut Context<Self>,
    ) -> Option<Uuid> {
        let (tab_id, pane) = self.arrangement.tabs.iter().find_map(|tab| {
            tab.root.leaves().into_iter().find_map(|(pane, c)| match c {
                PaneContent::Deck { view, .. } if view_base(view) == "notes" => {
                    Some((tab.id, pane))
                }
                _ => None,
            })
        })?;
        let tab = self.arrangement.tabs.iter_mut().find(|t| t.id == tab_id)?;
        tab.root.set_content(pane, content.clone());
        tab.scope = Some(root.to_string());
        tab.focused_pane = Some(pane);
        self.select_tab(tab_id, cx);
        self.focus_pane(tab_id, pane, cx);
        Some(pane)
    }

    /*
     * 프로젝트 관리 탭 (사용자 정정 2026-12-05)
     *
     * 변경 전 정책 - 팔레트 명령(Branch Cleanup…·Issues…·Deploys…)이 지금 폴더(워크트리일 수도)에 따로 탭을 열었다.
     * 변경 후 정책 - 사이드바 프로젝트 메뉴 "관리" 묶음에서 연다. 그 프로젝트 폴더로 전환하고 그 탭 줄에 종류당 하나.
     * 변경 이유 - 사용자 정정: 사이드바를 그 방식대로 구성하라는 뜻이지 기능을 따로 두라는 뜻이 아니었다.
     * 영향 범위 - 이슈·배포·브랜치 청소·노트 탭의 진입점과 소속 폴더.
     */
    pub(super) fn open_manager(
        &mut self,
        project: &str,
        view: &str,
        cx: &mut Context<Self>,
    ) -> Uuid {
        self.set_active_folder(Some(project.to_string()), cx);
        self.open_deck_at(view, project.to_string(), cx)
    }

    /// 프로젝트 메뉴 "새 이슈…": 이슈 탭을 열고 새 이슈 폼을 띄운다.
    pub(super) fn new_issue_for(&mut self, project: &str, cx: &mut Context<Self>) {
        let pane = self.open_manager(project, "issues", cx);
        self.request_deck_focus(pane, "compose", cx);
    }

    /// 그룹 메뉴 "노트…": 그룹에는 폴더가 없어 지금 있는 곳(없으면 홈)에 연다.
    pub(super) fn open_group_notes(&mut self, group: Uuid, cx: &mut Context<Self>) {
        let root = self
            .arrangement
            .active_scope
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.home.clone());
        self.open_deck_at(&group_notes_view(group), root, cx);
    }

    /// 팔레트 "노트 열기": 지금 폴더가 속한 프로젝트의 노트.
    pub(super) fn open_notes_here(&mut self, cx: &mut Context<Self>) -> Option<Uuid> {
        let folder = self
            .arrangement
            .active_scope
            .clone()
            .filter(|s| !s.is_empty())?;
        let project = self
            .projects
            .containing(&folder, &self.home)
            .map_or(folder, |p| p.path.clone());
        Some(self.open_manager(&project, "notes", cx))
    }

    /*
     * 사이드바 헤더 노트·이슈 = 전체 보기, 홈 탭 줄에 ([사이드바])
     *
     * 변경 전 정책 - 헤더 "노트"·"이슈"는 지금 폴더의 프로젝트(없으면 첫 프로젝트) 탭 줄에 그 프로젝트 범위로 열었다.
     * 변경 후 정책 - 홈 폴더 탭 줄에 `notes:all`·`issues:all` 로 연다. 페이지는 문맥 `mode: "all"` 을 보고 노트는
     *   "전체" 범위로, 이슈(Linear)는 "전체 프로젝트"(프로젝트별 섹션·고르기·내 이슈만)로 시작한다. 프로젝트 메뉴의
     *   노트·이슈는 그대로 그 프로젝트 범위.
     * 변경 이유 - 헤더 단추는 프로젝트를 가로지르는 입구여야 한다.
     * 영향 범위 - 사이드바 헤더 두 단추.
     */
    pub(crate) fn open_notes_header(&mut self, cx: &mut Context<Self>) {
        let home = self.home.clone();
        self.open_manager(&home, ALL_NOTES, cx);
    }

    /// 사이드바 헤더 "이슈" 단추(전체 프로젝트, 홈 탭 줄).
    pub(super) fn open_issues_header(&mut self, cx: &mut Context<Self>) {
        let home = self.home.clone();
        self.open_manager(&home, ALL_ISSUES, cx);
    }

    /// 상태바 PR 칩: 그 폴더가 속한 프로젝트(목록에 없으면 저장소 루트)의 배포관리 탭을 열고 PR `number` 상세를 연다.
    pub(super) fn open_pull_in_deploys(
        &mut self,
        folder: &str,
        repo_root: &str,
        number: u64,
        cx: &mut Context<Self>,
    ) {
        let pane = match self.projects.containing(folder, &self.home) {
            Some(project) => {
                let path = project.path.clone();
                self.open_manager(&path, "deploys", cx)
            }
            None => self.open_deck_at("deploys", repo_root.to_string(), cx),
        };
        self.request_deck_focus_with(pane, "pull", Some(number), cx);
    }

    fn request_deck_focus(&mut self, pane: Uuid, what: &'static str, cx: &mut Context<Self>) {
        self.request_deck_focus_with(pane, what, None, cx);
    }

    fn request_deck_focus_with(
        &mut self,
        pane: Uuid,
        what: &'static str,
        number: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        self.editor_seq += 1;
        self.deck_focus
            .insert(pane, (what, self.editor_seq, number));
        // DOM focus() 만으로는 AppKit 키보드가 웹뷰로 가지 않는다.
        self.ext_slots.give_keyboard(&deck_key(pane));
        cx.notify();
    }

    /*
     * ⌃⇧N 퀵 메모
     *
     * 변경 전 정책 - 지금 프로젝트의 노트 탭을 열고 그 안에 작은 빠른 메모 창을 띄웠다. 열린 폴더가 없으면 아무 일도
     *   없었다.
     * 변경 후 정책 - 보던 탭은 그대로 두고 퀵 메모 패널을 여닫는다. 폴더가 없어도 된다.
     * 변경 이유 - 하던 일을 벗어나지 않고 바로 쓰고 볼 수 있어야 한다.
     * 영향 범위 - ⌃⇧N·팔레트 "퀵 메모…".
     */
    pub(super) fn quick_note(&mut self, cx: &mut Context<Self>) {
        cx.defer(super::quick_memo::toggle);
    }

    /*
     * 에이전트 세션 열기
     *
     * 변경 전 정책 - (없음) 이슈·PR 을 에이전트에게 맡길 수 없었다.
     * 변경 후 정책 - 페이지가 받은 일회용 토큰으로 앱이 준비해 둔 명령을 꺼내, 그 프로젝트의 폴더 목록을 다시 읽은 뒤
     *   (새 워크트리가 사이드바에 보이게) 워크트리 폴더로 전환하고 그곳에 새 세션(이름 = 에이전트)을 연다.
     *   토큰이 없거나 지났으면 아무 일도 하지 않는다.
     * 변경 이유 - 페이지가 임의 명령을 세션에 넣지 못하게 명령은 앱 안에만 둔다.
     * 영향 범위 - 이슈 상세 "에이전트로 진행"·PR 상세 "에이전트로 리뷰".
     */
    pub(super) fn start_agent(&mut self, token: &str, cx: &mut Context<Self>) {
        let Some(launch) = crate::ext::delegate_api::take(token) else {
            return;
        };
        let project = self
            .projects
            .containing(&launch.root, &self.home)
            .map_or_else(|| launch.root.clone(), |p| p.path.clone());
        let home = self.home.clone();
        cx.spawn(async move |view, cx| {
            let scan = project.clone();
            let folders = cx
                .background_executor()
                .spawn(async move { super::model::worktrees::scan_folders(&scan, &home) })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.worktrees.insert(project, folders);
                view.share_with_hub();
                let folder = super::model::projects::normalize(&launch.folder, &view.home);
                view.set_active_folder(Some(folder.clone()), cx);
                // 작성 도우미면 만든 세션 id 를 실행 id 로 기억한다(노트 페이지 화면 보기·답장).
                view.requests.next_tag = launch.tag;
                // 이슈 실행이면 탭 이름·Agents 행 이름을 `#번호 제목`으로.
                view.requests.next_issue = launch.issue.clone();
                let sent = view.send_create(
                    Some(launch.dir),
                    Some(folder),
                    super::session_requests::Placement::End,
                    Some(launch.issue.unwrap_or(launch.label)),
                    Some(launch.command),
                    None,
                    cx,
                );
                if !sent {
                    view.requests.next_tag = None;
                    view.requests.next_issue = None;
                }
            });
        })
        .detach();
    }

    /// 위임한 에이전트의 터미널로 간다: 그 폴더(또는 하위)에서 도는 세션을 보이는 탭.
    pub(super) fn focus_agent_dir(&mut self, dir: &str, cx: &mut Context<Self>) {
        let under =
            |cwd: &str| cwd == dir || cwd.starts_with(&format!("{}/", dir.trim_end_matches('/')));
        let found = self.arrangement.tabs.iter().find_map(|tab| {
            tab.root.leaves().into_iter().find_map(|(pane, content)| {
                let id = content.terminal_id()?;
                let cwd = self.sessions.get(id)?.cwd.as_deref()?;
                under(cwd).then_some((tab.id, pane))
            })
        });
        if let Some((tab, pane)) = found {
            self.select_tab_from_sidebar(tab, cx);
            self.focus_pane(tab, pane, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn views_have_their_own_titles_and_symbols() {
        let titles: std::collections::HashSet<_> = VIEWS.iter().map(|v| view_title(v)).collect();
        assert_eq!(titles.len(), VIEWS.len());
        let symbols: std::collections::HashSet<_> = VIEWS.iter().map(|v| view_symbol(v)).collect();
        assert_eq!(symbols.len(), VIEWS.len());
        assert_eq!(deck_key(Uuid::from_u128(1)).split(':').next(), Some("deck"));
    }

    #[test]
    fn group_notes_carry_the_group() {
        let group = Uuid::from_u128(7);
        let view = group_notes_view(group);
        assert_eq!(view_base(&view), "notes");
        assert_eq!(view_title(&view), "Notes");
        assert_eq!(group_of_view(&view), Some(group));
        assert_eq!(group_of_view("notes"), None);
        assert_eq!(group_of_view("notes:ws:bad"), None);
    }

    /// 사이드바 헤더의 전체 보기: 같은 종류·제목, `mode: "all"` 판정은 `:all` 만.
    #[test]
    fn all_views_keep_their_kind() {
        assert_eq!(view_base(ALL_NOTES), "notes");
        assert_eq!(view_title(ALL_ISSUES), "Issues");
        assert!(is_all_view(ALL_NOTES) && is_all_view(ALL_ISSUES));
        assert!(!is_all_view("notes"));
        assert!(!is_all_view(&group_notes_view(Uuid::from_u128(7))));
    }
}
