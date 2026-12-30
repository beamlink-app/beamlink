//! 워크스페이스 창 골격.
//!
//! 위→아래·뒤→앞: 사이드바 자리 → 오른쪽 기둥(머리줄 + 1px 경계 + 내용 + 상태바) → 사이드바
//! 경계선 → 왼쪽 위 내비게이션 줄(뒤로·앞으로·사이드바 토글). 머리줄과 내비게이션 줄의 빈 곳은
//! 창 끌기, 두 번 누르면 창 확대(시스템 설정의 제목 막대 동작).

use gpui::{
    AnyElement, Context, Div, FontWeight, Hsla, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Render, Rgba, Stateful, StatefulInteractiveElement as _, Styled as _,
    Window, WindowAppearance, div, img, px, relative,
};

use super::model::state::Arrangement;
use super::settings::{CollapsedStyle, SIDEBAR_EXPANDED_KEY, WorkspaceSettings};
use super::style::catalog::Catalog;
use super::style::colors::UiColors;
use super::style::metrics::{Sizes, base};
use super::style::{UI_FONT_FAMILY, UI_LINE_HEIGHT};
use crate::l10n::{tr, trf};
use crate::symbol;

/// 신호등 버튼 왼쪽·위 여백(배율 1 의 제목 막대 32 에서 가운데).
const TRAFFIC_LIGHT_INSET: f32 = 9.0;
/// 새 탭 버튼 바탕(시스템 파랑).
const NEW_TAB_BLUE: u32 = 0x0a7cff;

/// 신호등 위치: 제목 막대가 커진 만큼의 절반을 아래로, 화소 격자에 맞춘다.
pub fn traffic_light_position(sizes: Sizes, scale_factor: f32) -> gpui::Point<gpui::Pixels> {
    let growth = f32::from(sizes.px(base::TITLE_BAR)) - base::TITLE_BAR;
    let y = TRAFFIC_LIGHT_INSET + growth / 2.0;
    gpui::point(
        px(TRAFFIC_LIGHT_INSET),
        px((y * scale_factor).round() / scale_factor),
    )
}

/// 사이드바가 화면에서 차지하는 폭(펼침 / 접힌 아이콘 열 / 숨김).
pub fn sidebar_width(settings: &WorkspaceSettings, sizes: Sizes) -> f32 {
    if settings.sidebar_expanded {
        f32::from(sizes.px(settings.sidebar_width))
    } else if settings.sidebar_collapsed_style == CollapsedStyle::Icons {
        f32::from(sizes.px(base::SIDEBAR_COLLAPSED))
    } else {
        0.0
    }
}

/// 내비게이션 줄 폭: 신호등 + 화살표 자리.
pub fn navigation_width(sizes: Sizes) -> f32 {
    f32::from(sizes.px(base::TRAFFIC_LIGHTS) + sizes.px(base::NAVIGATION_ARROWS))
}

pub struct WorkspaceView {
    pub(super) settings: WorkspaceSettings,
    pub(super) catalog: Catalog,
    pub(super) arrangement: Arrangement,
    /// 끌고 있는 분할 구분선.
    pub(super) split_drag: Option<super::panes::SplitDrag>,
    /// 분할 상자마다 지난 그리기의 창 좌표(끌기 비율 계산).
    pub(super) split_bounds: std::rc::Rc<
        std::cell::RefCell<
            std::collections::HashMap<beamlink_protocol::Uuid, gpui::Bounds<gpui::Pixels>>,
        >,
    >,
    /// 프로젝트 목록(`workspace-projects.json`).
    pub(super) projects: super::model::projects::ProjectList,
    /// 그룹·접힘·정렬·최근(`workspace-sidebar.json`).
    pub(super) sidebar: super::model::sidebar::SidebarState,
    /// 홈 폴더(Home 프로젝트).
    pub(super) home: String,
    /// 상태 파일 폴더(없으면 저장하지 않는다).
    pub(super) state_dir: Option<std::path::PathBuf>,
    /// 사이드바 검색 입력(처음 그릴 때 만든다).
    pub(super) search: Option<gpui::Entity<crate::text_field::TextField>>,
    /// 프로젝트마다 폴더 구성(워크트리·서브모듈·내부 저장소, 백그라운드로 읽음).
    pub(super) worktrees: std::collections::HashMap<String, Vec<super::model::worktrees::Folder>>,
    /// 폴더 구성을 읽는 중인 프로젝트.
    pub(super) worktrees_loading: std::collections::HashSet<String>,
    /// 사이드바 목록 스크롤(활성 행 보이기).
    pub(super) sidebar_scroll: gpui::ScrollHandle,
    /// 보이는 폴더가 바뀌어 다음 그리기에서 활성 행을 보이게 해야 함.
    pub(super) reveal_active: std::rc::Rc<std::cell::Cell<bool>>,
    /// 세션 목록이 오기 전에 받은 `beamlink://terminal/<id>` 요청 — 목록이 오면 그 탭으로 간다.
    pub(super) pending_reveal: Option<String>,
    /// git 저장소인 프로젝트 폴더.
    pub(super) repos: std::collections::HashSet<String>,
    /// 사이드바 폭을 끄는 중.
    pub(super) sidebar_resizing: bool,
    /// 오른쪽 files·git 패널 폭을 끄는 중.
    pub(super) right_panel_resizing: bool,
    /// 창 안 대화상자(이름 입력·저장소 추가).
    pub(super) dialog: Option<super::dialog::Dialog>,
    /// 컨텍스트 메뉴(맨 위 층).
    pub(super) context_menu: Option<super::context_menu::ContextMenu>,
    /// 창 루트의 포커스 자리: 아무것도 포커스가 없으면 여기로(워크스페이스 키가 늘 닿게).
    pub(super) root_focus: Option<gpui::FocusHandle>,
    /// 워크스페이스 설정 탭(배치에 넣지 않는 임시 탭).
    pub(super) settings_tab: Option<super::settings_tab::SettingsTab>,
    /// 알림 토스트·팁.
    pub(super) toasts: super::toast::Toasts,
    /// 런타임 세션 표(gui.sock)와 연결.
    pub(super) sessions: super::model::sessions::SessionTable,
    pub(super) session_feed: Option<std::sync::Arc<super::sessions::SessionFeed>>,
    /// 이 창이 허브의 피드를 빌려 쓰고 그 갱신을 받는 중(창을 닫으면 허브가 떼어 낸다).
    pub(super) hub_attached: bool,
    pub(super) runtime_connected: bool,
    /// 런타임 연결을 한 번이라도 시도해 결과를 받았다(그 전엔 상태바가 "연결 중").
    pub(super) runtime_tried: bool,
    /// 이번 그리기의 Agents 섹션 행(사이드바를 그릴 때 세션 표에서).
    pub(super) agents_now: Vec<super::model::agents::AgentRow>,
    /// 이번 그리기의 다른 머신 에이전트 행(Agents 섹션에만 섞는다).
    pub(super) remote_agents_now: Vec<super::model::agents::AgentRow>,
    /// 직전 에이전트 상태(작업 중 → 대기/입력 대기 전이 감지용, 미확인 완료 표시).
    pub(super) agent_prev: std::collections::HashMap<String, super::model::agents::AgentGroup>,
    /// Agents 섹션 스플리터를 끄는 중.
    pub(super) agents_drag: Option<super::agents_section::AgentsDrag>,
    /// 지난 그리기의 Agents 섹션 몸통·사이드바 목록 높이(창 px, 끌기 시작 값).
    pub(super) agents_body_height: std::rc::Rc<std::cell::Cell<f32>>,
    pub(super) sidebar_list_height: std::rc::Rc<std::cell::Cell<f32>>,
    /// Agents 섹션 행들의 실제 높이(창 px, 기본 높이 = 이것과 150 중 작은 것).
    pub(super) agents_content_height: std::rc::Rc<std::cell::Cell<f32>>,
    /// 활동 표시 시계의 기준 시각과 돌고 있는지(깜빡임·맥동).
    pub(super) agents_epoch: std::time::Instant,
    pub(super) agents_ticking: bool,
    /// 세션 만들기·닫기 요청 상태.
    pub(super) requests: super::session_requests::SessionRequests,
    /// 크기 주도권: 터미널별 마지막 요청 크기와 컨트롤로 붙은 것.
    pub(super) size_drive: super::terminal_size::SizeDrive,
    /// 선택된 탭의 터미널 페인 엔티티.
    pub(super) terminal_panes: super::terminal::attach::TerminalPanes,
    /// 화면을 열 수 없는 터미널과 사유(복구 오버레이).
    pub(super) stream_failures: std::collections::HashMap<String, String>,
    /// 원격 터미널 페인 → 그 머신 id(이 Mac 페인은 없음, 원격 머신 5단계).
    pub(super) pane_machines: std::collections::HashMap<beamlink_protocol::Uuid, String>,
    /// 원격 머신별 크기 주도권(이 Mac 런타임의 터미널 id 와 겹치지 않게 따로).
    pub(super) remote_sizes: std::collections::HashMap<String, super::terminal_size::SizeDrive>,
    /// 원격 화면을 열 수 없는 (머신, 터미널)과 사유.
    pub(super) remote_failures: std::collections::HashMap<(String, String), String>,
    /// 이 창에서 이미 붙여 본 머신(펼쳐 둔 머신은 처음 그릴 때 한 번만 붙는다).
    pub(super) machines_started: std::collections::HashSet<String>,
    /// 마지막으로 디스크에 있는 배치 JSON(읽어 온 것 또는 마지막 저장). 다를 때만 쓴다.
    pub(super) layout_saved: String,
    /// 뒤로·앞으로 이력: (폴더, 탭). 폴더 None = 기타.
    pub(super) navigation:
        super::model::navigation::Navigation<(Option<String>, beamlink_protocol::Uuid)>,
    /// 이 창의 내장 웹 표면들.
    pub(super) ext_slots: std::rc::Rc<crate::ext::host::Slots>,
    /// 내장 표면 진단(`BEAMLINK_EXT_DIAG=1`, 확인용)과 그 이벤트 시계.
    pub(super) ext_diag: bool,
    /// 라이브 캔버스 페인별 상태(페인이 사라지면 버린다).
    pub(super) canvases:
        std::collections::HashMap<beamlink_protocol::Uuid, super::live_canvas::Canvas>,
    /// AI 사용량 배지·팝오버.
    pub(super) usage: super::usage::UsageState,
    /// 상태 막대 음성 입력: 녹음·전사·모델 받기.
    pub(super) voice: super::voice_input::VoiceState,
    pub(super) ext_diag_ping: Option<gpui::Task<()>>,
    /// git 패널이 따라갈 폴더를 지금 폴더에 못 박아 둔 것(워크트리 핀). None = 추종.
    pub(super) git_pinned: Option<String>,
    /// 터미널 폴더 → 저장소 꼭대기 찾기 결과(같은 폴더면 다시 찾지 않는다).
    pub(super) git_follow_cache: Option<(String, Option<String>)>,
    /// 마지막으로 포커스됐던 터미널의 (소속 폴더, 작업 폴더) — 에디터·diff 처럼 터미널 아닌 페인에 포커스가 가도
    /// git·files 패널이 그 폴더를 계속 따라가게.
    pub(super) followed_terminal: Option<(Option<String>, String)>,
    /// 활성 창에 지금 보이는 터미널들(원격 머신 id, 터미널 id) — 새로 보인 것만 "확인함"으로 알린다.
    pub(super) seen_sessions: Vec<(Option<String>, String)>,
    /// 오른쪽 파일 패널 상태(열려 있고 폴더가 있을 때).
    pub(super) files: Option<super::files_panel::FilesPanel>,
    /// 미리보기 탭(창에 하나 — 손대지 않아 다음 파일이 바꿔 쓸 수 있는 에디터 탭).
    pub(super) preview_tab: Option<beamlink_protocol::Uuid>,
    /// 고른 파일 아이콘 테마(None = 내장 SF Symbol 세트)와 저장된 테마 목록(id, 이름).
    pub(super) icon_theme: Option<std::sync::Arc<super::model::icon_theme::IconTheme>>,
    pub(super) icon_themes: Vec<(String, String)>,
    /// 테마 목록·고른 테마를 읽었다(또는 읽는 중).
    pub(super) icon_themes_loaded: bool,
    /// 파일 내용 검색 상태(⌘⇧F)와 그 화면이 파일 패널 자리에 떠 있는지.
    pub(super) find: Option<super::find_panel::FindState>,
    pub(super) find_open: bool,
    /// 열 때 갈 줄(절대 경로 → 1부터). 에디터가 열면서 꺼내 쓴다.
    pub(super) editor_goto: std::collections::HashMap<String, u64>,
    /// 에디터 페인별 "갈 줄"(줄, 순번) — 문맥에 실어 보낸다. 순번이 바뀔 때만 페이지가 옮긴다.
    pub(super) editor_jumps: std::collections::HashMap<beamlink_protocol::Uuid, (u64, u64)>,
    pub(super) editor_seq: u64,
    /// 관리 탭 페인별 포커스 요청(종류 quick·compose·pull, 순번 — `editor_seq` 와 같이 쓴다, pull 이면 PR 번호).
    pub(super) deck_focus:
        std::collections::HashMap<beamlink_protocol::Uuid, (&'static str, u64, Option<u64>)>,
    /// 지난 그리기의 키보드 주인 신호(오버레이 열림·고른 탭·포커스 페인) — 바뀌면 웹 표면에서 키보드를 되찾는다.
    pub(super) keyboard_signature: Option<KeyboardSignature>,
    /// 컨트롤룸·작성 도우미가 보는 세션 화면 글자(연결 스레드가 채운다).
    pub(super) screens: super::control_room::ScreenStore,
    /// 화면 읽기 주기가 도는 중인가.
    pub(super) screens_polling: bool,
    /// 최근 1시간 XITA 하위 작업과 XITA 에이전트 터미널 → 그 화면의 XITA 세션 id.
    pub(super) subagents: Vec<super::model::subagents::Subagent>,
    pub(super) xita_sessions: std::collections::HashMap<String, String>,
    pub(super) subagents_polling: bool,
    /// 상태바 git 칩.
    pub(super) git_chips: super::status_bar::GitChips,
    /// 워크스페이스 설정 탭에 내장된 호스트·화면 설정 및 로그 페이지.
    pub(super) host_settings_page: Option<gpui::Entity<crate::settings_page::SettingsPage>>,
    pub(super) host_logs_page: Option<gpui::Entity<crate::logs::LogsPage>>,
    /// 연결·기기·호스트 설정 분류의 스크롤 자리(분류를 오가도 유지, `SettingsCategory::host_scroll`).
    pub(super) host_scrolls: [gpui::ScrollHandle; 4],
    pub(super) host_router_bound: bool,
}

/// gpui 가 키보드를 가져야 하는지 가르는 상태(`macos::reclaim_keyboard`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct KeyboardSignature {
    overlay: bool,
    tab: Option<beamlink_protocol::Uuid>,
    pane: Option<beamlink_protocol::Uuid>,
}

impl KeyboardSignature {
    /// 바뀌었고(첫 그리기 제외) 키보드를 gpui 로 되돌려야 하는가.
    pub(super) fn needs_reclaim(previous: Option<&Self>, now: &Self) -> bool {
        previous.is_some_and(|before| before != now)
    }
}

/// 창을 열 때 읽은 것.
pub struct Loaded {
    pub settings: WorkspaceSettings,
    pub catalog: Catalog,
    pub arrangement: Arrangement,
    pub projects: super::model::projects::ProjectList,
    pub sidebar: super::model::sidebar::SidebarState,
    pub home: String,
    pub state_dir: Option<std::path::PathBuf>,
}

impl WorkspaceView {
    /// 터미널 페인 하나가 키보드 포커스를 갖고 있는가.
    fn terminal_has_keyboard(&self, window: &Window, cx: &gpui::App) -> bool {
        self.terminal_panes
            .values()
            .any(|pane| pane.read(cx).focus_handle().is_focused(window))
    }

    pub fn new(loaded: Loaded) -> Self {
        let mut view = Self {
            settings: loaded.settings,
            catalog: loaded.catalog,
            arrangement: loaded.arrangement,
            split_drag: None,
            split_bounds: Default::default(),
            projects: loaded.projects,
            sidebar: loaded.sidebar,
            home: loaded.home,
            state_dir: loaded.state_dir,
            search: None,
            worktrees: Default::default(),
            worktrees_loading: Default::default(),
            sidebar_scroll: gpui::ScrollHandle::new(),
            reveal_active: Default::default(),
            pending_reveal: None,
            repos: Default::default(),
            sidebar_resizing: false,
            right_panel_resizing: false,
            dialog: None,
            context_menu: None,
            root_focus: None,
            settings_tab: None,
            toasts: Default::default(),
            sessions: Default::default(),
            session_feed: None,
            hub_attached: false,
            runtime_connected: false,
            runtime_tried: false,
            agents_now: Vec::new(),
            remote_agents_now: Vec::new(),
            agent_prev: Default::default(),
            agents_drag: None,
            agents_body_height: Default::default(),
            sidebar_list_height: Default::default(),
            agents_content_height: Default::default(),
            agents_epoch: std::time::Instant::now(),
            agents_ticking: false,
            requests: Default::default(),
            size_drive: Default::default(),
            terminal_panes: Default::default(),
            stream_failures: Default::default(),
            pane_machines: Default::default(),
            remote_sizes: Default::default(),
            remote_failures: Default::default(),
            machines_started: Default::default(),
            layout_saved: String::new(),
            navigation: Default::default(),
            ext_slots: Default::default(),
            canvases: Default::default(),
            ext_diag: std::env::var("BEAMLINK_EXT_DIAG").is_ok_and(|v| v == "1"),
            usage: Default::default(),
            voice: Default::default(),
            ext_diag_ping: None,
            git_pinned: None,
            git_follow_cache: None,
            followed_terminal: None,
            seen_sessions: Vec::new(),
            files: None,
            preview_tab: None,
            icon_theme: None,
            icon_themes: Vec::new(),
            icon_themes_loaded: false,
            find: None,
            find_open: false,
            editor_goto: Default::default(),
            editor_jumps: Default::default(),
            editor_seq: 0,
            deck_focus: Default::default(),
            keyboard_signature: None,
            screens: Default::default(),
            screens_polling: false,
            subagents: Vec::new(),
            xita_sessions: Default::default(),
            subagents_polling: false,
            git_chips: Default::default(),
            host_settings_page: None,
            host_logs_page: None,
            host_scrolls: Default::default(),
            host_router_bound: false,
        };
        view.layout_saved = view.arrangement.to_json();
        let paths: Vec<String> = view
            .projects
            .projects
            .iter()
            .map(|p| p.path.clone())
            .collect();
        for path in paths {
            view.repos_refresh(&path);
        }
        view
    }

    /// 상태 폴더에 원자적으로 쓴다(임시 파일 → 이름 바꾸기).
    fn write_state(&self, name: &str, contents: &str) {
        if let Some(dir) = &self.state_dir {
            super::write_state_file(dir, name, contents);
        }
    }

    /// 프로젝트 목록을 파일에 쓰고 허브에도 바로 넘긴다([`Self::share_with_hub`]).
    pub(super) fn save_projects(&self) {
        self.write_state(super::model::projects::FILE_NAME, &self.projects.to_json());
        self.share_with_hub();
    }

    /*
     * 허브에 프로젝트·워크트리·세션 소속 넘기기
     *
     * 변경 전 정책 - 창을 그릴 때만 넘겼다. 창이 가려지거나 화면이 잠기면 그리기가 멈추므로, 폰에서 더하거나 뺀
     *   프로젝트가 파일에는 저장돼도 폰 목록에는 창이 다시 보일 때까지 나타나지 않았다. 그 상태로 창을 닫으면
     *   허브가 옛 목록을 들고 있어, 다음 폰 요청 때 그 목록으로 파일을 덮어쓸 수 있었다.
     * 변경 후 정책 - 프로젝트를 저장할 때와 워크트리를 다시 읽었을 때 바로 넘긴다. 그릴 때 넘기는 것은 그대로 둔다
     *   (세션 소속처럼 저장을 거치지 않는 변경용). 바뀐 것이 없으면 허브가 무시한다.
     * 변경 이유 - Mac 창이 보이지 않아도 폰에서 더하고 뺀 프로젝트가 폰 목록에 바로 반영되게.
     * 영향 범위 - 폰으로 보내는 `workspace.meta` 의 발행 시점과 허브가 든 목록. 메타 형식과 0.4초 모으기는 그대로.
     */
    pub(super) fn share_with_hub(&self) {
        if let Some(hub) = super::hub::Hub::global() {
            self.share_with(hub);
        }
    }

    pub(super) fn share_with(&self, hub: &super::hub::Hub) {
        hub.contributions(
            &self.projects,
            &self.worktrees,
            &self.arrangement.session_scopes,
        );
    }

    pub(super) fn save_sidebar(&self) {
        self.write_state(super::model::sidebar::FILE_NAME, &self.sidebar.to_json());
    }

    /*
     * 탭 배치 저장 (Swift `WorkspaceStore.layout didSet`)
     *
     * 변경 전 정책 - 배치(`workspace-layout.json`)는 읽기만 하고 쓰지 않아, 탭·분할·고정·선택·폴더 기억·
     *   "탭만 닫기" 기록이 앱을 다시 열면 사라졌다.
     * 변경 후 정책 - 그릴 때마다 지금 배치를 직렬화해 마지막으로 디스크에 둔 것과 다르면 원자적으로 쓴다
     *   (모든 배치 변경은 다시 그리기를 부르므로 Swift 의 "바뀔 때마다 저장"과 같은 시점). 읽어 온 것과
     *   같으면 쓰지 않는다 — 못 읽은 파일을 빈 배치로 곧장 덮어쓰지 않는다.
     * 변경 이유 - 현행 앱과 같은 재시작 복원(스토어 단위).
     * 영향 범위 - 상태 폴더가 있을 때(`BEAMLINK_WORKSPACE_STATE_DIR` 또는 Application Support/BeamLink)의
     *   `workspace-layout.json`. 형식은 Swift 와 바이트가 같은 직렬화(state.rs 골든 시험).
     */
    pub(super) fn persist_layout(&mut self) {
        // 분할 비율을 끄는 동안은 프레임마다 바뀌므로 끝난 뒤(다시 그릴 때) 한 번만 쓴다.
        if self.state_dir.is_none() || self.split_drag.is_some() {
            return;
        }
        let json = self.arrangement.to_json();
        if json != self.layout_saved {
            self.write_state(super::model::state::FILE_NAME, &json);
            self.layout_saved = json;
        }
    }

    /// 지금 고른 탭의 위치(설정 탭이 앞이거나 고른 탭이 없으면 None).
    fn current_location(&self) -> Option<(Option<String>, beamlink_protocol::Uuid)> {
        if self.settings_tab.is_some_and(|t| t.active) {
            return None;
        }
        let scope = self
            .arrangement
            .active_scope
            .clone()
            .filter(|s| !s.is_empty());
        let tab = self.arrangement.selected(scope.as_deref())?.id;
        Some((scope, tab))
    }

    /// 그 위치의 탭이 아직 그 폴더에 있는지.
    fn location_alive(&self, at: &(Option<String>, beamlink_protocol::Uuid)) -> bool {
        self.arrangement.tabs.iter().any(|t| {
            t.id == at.1 && t.scope.as_deref().filter(|s| !s.is_empty()) == at.0.as_deref()
        })
    }

    pub(super) fn can_navigate(&self, forward: bool) -> bool {
        self.navigation
            .target(forward, |at| self.location_alive(at))
            .is_some()
    }

    /*
     * 뒤로·앞으로
     *
     * 변경 전 정책 - 내비게이션 줄 화살표는 늘 흐리게 비활성이었다(이력이 없었다).
     * 변경 후 정책 - 고른 탭이 바뀔 때마다 (폴더, 탭)을 적고, 화살표·⌃⌘←/⌃⌘→ 로 그 탭의 폴더로 가서
     *   그 탭을 고른다. 닫힌 탭은 건너뛴다. 갈 곳이 없으면 화살표가 흐리다.
     * 변경 이유 - 탭·프로젝트 이력을 뒤로·앞으로 오가게 한다.
     * 영향 범위 - 탭 선택·보이는 폴더. 이력은 디스크에 저장하지 않는다(실행마다 새로).
     */
    pub(super) fn navigate(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some((index, (scope, tab))) = self
            .navigation
            .target(forward, |at| self.location_alive(at))
        else {
            return;
        };
        self.navigation.commit(index);
        self.arrangement.select(tab, scope.as_deref());
        self.set_active_folder(scope, cx);
    }

    pub fn settings(&self) -> &WorkspaceSettings {
        &self.settings
    }

    pub(super) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.settings.sidebar_expanded = !self.settings.sidebar_expanded;
        crate::macos::UserDefaults::standard()
            .set_bool(SIDEBAR_EXPANDED_KEY, self.settings.sidebar_expanded);
        cx.notify();
    }

    /// 지금 보이는 폴더 이름(빈 상태 문구): 등록된 프로젝트 자체면 그 이름(Home 은
    /// "Home"), 아니면 폴더 이름, 폴더가 없으면 기타 세션.
    fn scope_name(&self) -> String {
        let Some(scope) = self
            .arrangement
            .active_scope
            .as_deref()
            .filter(|s| !s.is_empty())
        else {
            return tr("Other Sessions");
        };
        if let Some(project) = self.projects.get(scope) {
            return project.name.clone();
        }
        std::path::Path::new(scope)
            .file_name()
            .map_or_else(|| scope.to_string(), |n| n.to_string_lossy().into_owned())
    }
}

/// 창(시스템) 외관이 다크인지. 워크스페이스 색은 이것을 직접 쓰지 않고 [`WorkspaceView::workspace_look`] 을 거친다.
pub(super) fn system_is_dark(window: &Window) -> bool {
    matches!(
        window.appearance(),
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    )
}

/*
 * 워크스페이스 외관·테마 판정 지점 (사용자 요청 2026-12-07)
 *
 * 변경 전 정책 - UI 색·파일 아이콘·내장 페이지가 각자 창 외관(시스템)으로 다크 여부를 정했고, 테마 피커는 고르는
 *   동안 저장된 설정 값을 직접 바꿨다가 닫을 때 되돌렸다(그 외관이 아닌 쪽 테마는 미리보기가 보이지 않았다).
 * 변경 후 정책 - 다크 여부와 테마 이름을 여기 한 곳에서 정한다. ① 테마 미리보기 중이면 그 피커의 외관과 하이라이트한
 *   테마(없으면 원래 테마) ② 아니면 외관 모드(System 은 시스템을 따르고 Light·Dark 는 고정)와 그 외관의 저장된 테마.
 *   미리보기는 설정 값에 쓰지 않으므로 피커가 어떻게 닫히든(Escape·바깥 클릭·다른 대화상자) 저장된 값으로 돌아간다.
 * 변경 이유 - 외관 모드 설정을 모든 워크스페이스 색에 똑같이 적용하고, 반대 외관의 테마도 고르면서 바로 보이게.
 * 영향 범위 - 워크스페이스 창의 UI 색·터미널 색·파일 패널 아이콘 명암·내장 페이지 테마. 저장 키·값은 피커 확정 때만 바뀐다.
 */
pub(super) fn resolve_look<'a>(
    settings: &'a WorkspaceSettings,
    system_dark: bool,
    preview: Option<(bool, &'a str)>,
) -> (bool, &'a str) {
    if let Some(preview) = preview {
        return preview;
    }
    let dark = settings.appearance_mode.is_dark(system_dark);
    let theme = if dark {
        &settings.dark_theme
    } else {
        &settings.light_theme
    };
    (dark, theme)
}

impl WorkspaceView {
    /// 워크스페이스가 지금 그릴 (다크 여부, 테마 이름). 워크스페이스의 모든 색이 이 판정을 쓴다.
    pub(super) fn workspace_look(&self, window: &Window) -> (bool, &str) {
        resolve_look(&self.settings, system_is_dark(window), self.theme_preview())
    }

    /// 워크스페이스가 지금 다크로 그려지는지([`Self::workspace_look`]).
    pub(super) fn is_dark(&self, window: &Window) -> bool {
        self.workspace_look(window).0
    }
}

fn rgba(color: Hsla) -> Rgba {
    color.into()
}

/// SF Symbol 하나(없으면 빈 칸).
pub(crate) fn glyph(name: &'static str, size: f32, color: Hsla, window: &Window) -> AnyElement {
    symbol::tinted(name, size, rgba(color), window.scale_factor())
        .map(|g| img(g.image).w(g.width).h(g.height).into_any_element())
        .unwrap_or_else(|| div().into_any_element())
}

/// 빈 곳: 끌면 창 이동, 두 번 누르면 창 확대.
pub(super) fn drag_area(id: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .on_mouse_down(MouseButton::Left, |event, window, _| {
            if event.click_count >= 2 {
                window.titlebar_double_click();
            } else {
                window.start_window_move();
            }
        })
}

impl WorkspaceView {
    fn navigation(
        &self,
        colors: &UiColors,
        sizes: Sizes,
        sidebar: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let expanded = self.settings.sidebar_expanded;
        let button = |id: &'static str, symbol: &'static str, color: Hsla| {
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(sizes.px(22.0))
                .rounded(sizes.px(base::RADIUS_SM))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(glyph(
                    symbol,
                    f32::from(sizes.px(base::FONT_BODY)),
                    color,
                    window,
                ))
        };
        // 갈 곳이 없으면 흐리게(fg_muted × 0.35).
        let disabled = Hsla {
            a: colors.fg_muted.a * 0.35,
            ..colors.fg_muted
        };
        let arrow = |forward: bool, cx: &mut Context<Self>| {
            let (id, symbol, title, shortcut) = if forward {
                (
                    "nav-forward",
                    "chevron.right",
                    "Forward",
                    super::model::keymap::Shortcut::NavigateForward,
                )
            } else {
                (
                    "nav-back",
                    "chevron.left",
                    "Back",
                    super::model::keymap::Shortcut::NavigateBack,
                )
            };
            if !self.can_navigate(forward) {
                return button(id, symbol, disabled);
            }
            button(id, symbol, colors.fg_muted)
                .tooltip(super::project_sidebar::text_tip(
                    vec![super::keys::hint(cx, crate::l10n::tr(title), shortcut)],
                    colors,
                ))
                .cursor_pointer()
                .hover(|s| s.bg(colors.hover))
                .on_click(cx.listener(move |view, _, _, cx| {
                    cx.stop_propagation();
                    view.navigate(forward, cx);
                }))
        };
        let back = arrow(false, cx);
        let forward = arrow(true, cx);
        let toggle_color = if expanded { colors.fg } else { colors.fg_muted };
        drag_area("workspace-navigation")
            .occlude()
            .absolute()
            .top_0()
            .left_0()
            .w(px(sidebar.max(navigation_width(sizes))))
            .h(sizes.px(base::TITLE_BAR))
            .flex()
            .items_center()
            .justify_end()
            .pr(sizes.spacing(4))
            .gap(sizes.spacing(1))
            .bg(if expanded {
                gpui::transparent_black()
            } else {
                colors.bg
            })
            .border_r_1()
            .border_color(colors.border)
            .child(back)
            .child(forward)
            .child(
                button("toggle-sidebar", "sidebar.left", toggle_color)
                    .tooltip(super::project_sidebar::text_tip(
                        vec![super::keys::hint(
                            cx,
                            crate::l10n::tr("Toggle Sidebar"),
                            super::model::keymap::Shortcut::ToggleSidebar,
                        )],
                        colors,
                    ))
                    .cursor_pointer()
                    .hover(|s| s.bg(colors.hover))
                    .on_click(cx.listener(|view, _, _, cx| {
                        cx.stop_propagation();
                        view.toggle_sidebar(cx);
                    })),
            )
            .into_any_element()
    }

    fn header(
        &self,
        colors: &UiColors,
        sizes: Sizes,
        sidebar: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .flex_none()
            .bg(colors.bg)
            .child(self.tab_strip(colors, sizes, sidebar, window, cx))
            .child(div().h(px(1.0)).flex_none().bg(colors.border))
            .into_any_element()
    }

    fn empty_state(
        &self,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // 보이는 폴더가 디스크에 없으면 안내만(새 탭을 열 수 없다).
        let missing = self
            .arrangement
            .active_scope
            .as_deref()
            .filter(|s| !s.is_empty())
            .is_some_and(|s| !std::path::Path::new(s).is_dir());
        let (title, detail) = if missing {
            (
                tr("Project folder is missing"),
                tr(
                    "BeamLink can't find this folder. Remove the project from the sidebar and its tabs move to Other Sessions.",
                ),
            )
        } else {
            (
                trf("No tabs in %@", &[&self.scope_name()]),
                tr("Open a new terminal tab to start working in this project."),
            )
        };
        let key = super::keys::label(cx, super::model::keymap::Shortcut::NewTab);
        div()
            .size_full()
            .bg(colors.bg)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(sizes.spacing(7))
            .child(glyph(
                "macwindow",
                f32::from(sizes.px(base::ICON_XXL)),
                colors.fg_muted,
                window,
            ))
            .child(
                div()
                    .text_size(sizes.px(base::FONT_HEADLINE))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(
                div()
                    .max_w(sizes.px(360.0))
                    .text_center()
                    .text_size(sizes.px(base::FONT_BODY))
                    .text_color(colors.fg_muted)
                    .child(detail),
            )
            .when(!missing, |view| {
                view.child(
                    div()
                    .id("empty-new-tab")
                    .flex()
                    .items_center()
                    .gap(sizes.spacing(4))
                    .px(sizes.spacing(6))
                    .py(sizes.spacing(3))
                    .rounded(sizes.px(base::RADIUS_MD))
                    .bg(gpui::rgb(NEW_TAB_BLUE))
                    .text_color(gpui::white())
                    .text_size(sizes.px(base::FONT_BODY))
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.85))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(WorkspaceRequest::NewTab)))
                    .child(tr("New Tab"))
                    // 지금 키맵의 새 탭 키(바꿨으면 그 키, 없으면 칩 없음).
                    .children(key.map(|key| {
                        div()
                            .text_size(sizes.px(base::FONT_FOOTNOTE))
                            .font_weight(FontWeight::MEDIUM)
                            .opacity(0.72)
                            .child(key)
                    })),
                )
            })
            .into_any_element()
    }
}

/// 뷰가 바깥(스토어)에 청하는 일과 알리는 일. 세션을 만들고 끝내는 것은 스토어 몫이다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceRequest {
    /// 지금 폴더에 새 터미널 탭.
    NewTab,
    /// `anchor` 탭 옆에 새 탭.
    NewTabBeside {
        anchor: beamlink_protocol::Uuid,
        right: bool,
    },
    /// 페인을 나눠 새 세션을 `edge` 쪽에.
    SplitPane {
        tab: beamlink_protocol::Uuid,
        pane: beamlink_protocol::Uuid,
        edge: super::model::layout::Direction,
    },
    /// 탭이 닫혔다(그 탭에만 있던 세션은 닫기 정책대로).
    TabClosed(beamlink_protocol::Uuid),
    /// 페인이 닫혔다(보여 주던 것).
    PaneClosed(super::model::layout::PaneContent),
    /// 탭의 분할 비율이 바뀌었다(끌기가 끝남 — 배치를 저장할 때).
    LayoutChanged(beamlink_protocol::Uuid),
}

impl WorkspaceView {
    /*
     * 내장 표면 진단
     *
     * 변경 전 정책 - (없음)
     * 변경 후 정책 - `BEAMLINK_EXT_DIAG=1` 로 켠 창에만 오른쪽 아래 380×320 진단 표면(`diag`)을 두고 2초마다
     *   `diag.ping` 이벤트를 보낸다. 환경 변수가 없으면 아무것도 만들지 않는다.
     * 변경 이유 - 웹 표면·스킴 격리·브리지·저장소·이벤트를 실제 WebKit 으로 확인할 자리가 필요하다(내장 기능
     *   페이지는 따로 있다).
     * 영향 범위 - 진단 환경 변수로 연 워크스페이스 창만.
     */
    fn start_ext_diag(&mut self, cx: &mut Context<Self>) {
        if !self.ext_diag || self.ext_diag_ping.is_some() {
            return;
        }
        self.ext_diag_ping = Some(cx.spawn(async move |view, cx| {
            let mut n: u64 = 0;
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(2))
                    .await;
                n += 1;
                let payload = beamlink_protocol::Json::Object(vec![(
                    "n".into(),
                    beamlink_protocol::Json::Number(n.to_string()),
                )]);
                let alive = view.update(cx, |view, _| {
                    view.ext_slots.emit("diag", "diag.ping", &payload);
                });
                if alive.is_err() {
                    break;
                }
            }
        }));
    }
}

impl gpui::EventEmitter<WorkspaceRequest> for WorkspaceView {}

impl Render for WorkspaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.persist_layout();
        if let Some(at) = self.current_location() {
            self.navigation.record(at);
        }
        let sizes = Sizes::of(self.settings.interface_size);
        sizes.apply(window);
        let (dark, theme) = self.workspace_look(window);
        let colors = self.catalog.ui_colors(theme, dark);
        super::quick_memo::set_look(&colors, sizes, cx);
        // 터미널 색(설정 + 지금 테마 — 미리 보기 포함): 바뀌었으면 모든 터미널 페인을 새 색으로 다시 그린다.
        let terminal_colors = super::terminal::resolve_colors(
            self.settings.terminal_background,
            self.settings.terminal_foreground,
            self.settings.terminal_palette_follows_theme,
            self.catalog
                .selected(theme, dark)
                .map(|entry| &entry.scheme),
        );
        if super::terminal::set_colors(terminal_colors) {
            for pane in self.terminal_panes.values() {
                pane.update(cx, |_, cx| cx.notify());
            }
        }
        let sidebar = sidebar_width(&self.settings, sizes);
        // "" = 기타(탭 스트립과 같은 규칙).
        let scope = self
            .arrangement
            .active_scope
            .clone()
            .filter(|s| !s.is_empty());
        // 팔레트·메뉴·대화 상자를 열거나 키보드로 탭·페인을 옮긴 그리기에서는 키보드를 웹 표면에서 되찾는다.
        let selected = self.arrangement.selected(scope.as_deref());
        let signature = KeyboardSignature {
            overlay: self.dialog.is_some() || self.context_menu.is_some() || self.find.is_some(),
            tab: selected.map(|t| t.id),
            pane: selected.and_then(|t| t.focused_pane),
        };
        if KeyboardSignature::needs_reclaim(self.keyboard_signature.as_ref(), &signature) {
            crate::macos::reclaim_keyboard(window);
        }
        self.keyboard_signature = Some(signature);
        self.start_tips(window, cx);
        self.start_requests(window.window_handle(), cx);
        self.start_sessions(cx);
        self.start_ext_diag(cx);
        self.start_usage(cx);
        // 상태바 git 칩: 경로가 바뀌었으면 다시 읽는다(git 은 백그라운드).
        self.sync_git_chips(window, cx);
        self.note_seen_sessions(window, cx);
        // 창이 가진 워크스페이스 상태를 허브(발행기)에 넘긴다 — 바뀐 것이 없으면 허브가 무시한다.
        self.share_with_hub();
        self.sync_terminal_panes(cx);
        // 내장 페이지가 부탁한 화면 동작(diff 열기 등)은 그리기 뒤에 처리한다.
        self.prune_diff_surfaces();
        self.prune_canvases();
        let ext_actions = self.ext_slots.take_actions();
        if !ext_actions.is_empty() {
            cx.defer_in(window, move |view, window, cx| {
                view.apply_ext_actions(ext_actions, window, cx);
            });
        }
        let content = if self.settings_active() {
            self.settings_view(&colors, sizes, window, cx)
        } else {
            match self.arrangement.selected(scope.as_deref()).cloned() {
                Some(tab) => self.tab_content(&tab, &colors, sizes, window, cx),
                None => self.empty_state(&colors, sizes, window, cx),
            }
        };
        let content = self.with_rail(content, &colors, sizes, window, cx);
        let header = self.header(&colors, sizes, sidebar, window, cx);
        let status_bar = self
            .settings
            .status_bar_visible
            .then(|| self.status_bar(&colors, sizes, window, cx));
        let navigation = self.navigation(&colors, sizes, sidebar, window, cx);
        let drag_layer = self.split_drag_layer(cx);
        if sidebar <= 0.0 {
            // 사이드바가 없으면 에이전트 표시도 없다(활동 시계가 멈춘다).
            self.agents_now.clear();
            self.remote_agents_now.clear();
        }
        let panel =
            (sidebar > 0.0).then(|| self.sidebar_panel(sidebar, &colors, sizes, window, cx));
        let resize_handle = self.sidebar_resize_handle(sidebar, sizes, cx);
        let resize_layer = self.sidebar_resize_layer(sizes, cx);
        let right_resize_layer = self.right_panel_resize_layer(sizes, cx);
        let files_scroll_layer = self.files_scroll_drag_layer(sizes, cx);
        let agents_layer = self.agents_resize_layer(sizes, cx);
        let dialog_layer = self.dialog_layer(&colors, sizes, window, cx);
        let menu_layer = self.context_menu_layer(&colors, sizes, window, cx);
        let usage_layer = self.usage_layer(&colors, sizes, cx);
        let toasts = self.toast_layer(&colors, sizes, window, cx);
        let voice_overlay = self.voice_overlay(&colors, sizes, window, cx);
        let divider_top = if sidebar >= navigation_width(sizes) {
            0.0
        } else {
            f32::from(sizes.px(base::TITLE_BAR)) + 1.0
        };
        // 포커스가 비면(처음 열 때·대화상자 입력이 사라졌을 때) 루트가 받는다. 그리는 중에는 포커스를
        // 바꾸지 않고 다음 프레임에.
        let root_focus = self
            .root_focus
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
        if window.focused(cx).is_none() {
            let handle = root_focus.clone();
            window.on_next_frame(move |window, cx| {
                if window.focused(cx).is_none() {
                    window.focus(&handle);
                }
            });
        }
        Self::with_key_actions(
            div()
                .key_context(super::keys::KEY_CONTEXT)
                .track_focus(&root_focus),
            cx,
        )
        /*
         * 터미널 밖을 눌러도 터미널의 키보드 지키기
         *
         * 변경 전 정책 - 사이드바·상태 막대의 빈 곳이나 이미 고른 세션 줄처럼 포커스를 받지 않는 곳을 누르면 루트가
         *   포커스를 가져갔다. 루트는 단축키만 처리하므로 그 뒤에 친 글자가 모두 사라졌다.
         * 변경 후 정책 - 터미널이 포커스를 갖고 있으면 그대로 둔다. 입력칸·파일 패널처럼 스스로 포커스를 받는 곳은
         *   루트보다 먼저 처리되므로 전처럼 가져간다. 입력칸에 있다가 빈 곳을 누르면 전처럼 루트가 받는다(이름
         *   바꾸기 끝내기 등).
         * 변경 이유 - 폰에서 워크스페이스 창을 누른 뒤 Mac 과 폰의 글자 입력이 모두 사라졌다.
         * 영향 범위 - 워크스페이스 창에서 터미널을 쓰던 중의 마우스 누름. 이 Mac·원격 머신 터미널 모두.
         */
        .on_any_mouse_down(cx.listener(|view, _, window, cx| {
            if view.terminal_has_keyboard(window, cx) {
                window.prevent_default();
            }
        }))
        .relative()
        .flex()
        .size_full()
        .bg(colors.bg)
        .text_color(colors.fg)
        .font_family(UI_FONT_FAMILY)
        .line_height(relative(UI_LINE_HEIGHT))
        .children(panel)
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .child(header)
                .child(
                    div()
                        .flex_1()
                        .min_h(px(0.0))
                        .overflow_hidden()
                        .child(content),
                )
                .children(status_bar),
        )
        .when(sidebar > 0.0, |root| {
            root.child(
                div()
                    .absolute()
                    .top(px(divider_top))
                    .bottom_0()
                    .left(px(sidebar - 1.0))
                    .w(px(1.0))
                    .bg(colors.border),
            )
        })
        .child(navigation)
        .children(resize_handle)
        .children(drag_layer)
        .children(resize_layer)
        .children(right_resize_layer)
        .children(files_scroll_layer)
        .children(agents_layer)
        .children(toasts)
        .children(voice_overlay)
        .children(usage_layer)
        .children(dialog_layer)
        .children(menu_layer)
        .children(self.ext_diag.then(|| {
            div()
                .absolute()
                .right(px(16.0))
                .bottom(px(40.0))
                .w(px(380.0))
                .h(px(320.0))
                .child(crate::ext::host::slot(
                    &self.ext_slots,
                    "diag",
                    crate::ext::builtin::DIAG,
                    "index.html",
                    beamlink_protocol::Json::Null,
                ))
        }))
        // 대화 상자는 창 전체를 덮는다 — 내장 웹 표면을 그 동안 숨긴다.
        .children(self.dialog.is_some().then(|| {
            div()
                .absolute()
                .inset_0()
                .child(crate::ext::host::occluder(&self.ext_slots))
        }))
        // 맨 마지막: 이번 그리기에 자리가 없던 내장 표면을 숨긴다.
        .child(crate::ext::host::sweep(&self.ext_slots))
    }
}

use gpui::prelude::FluentBuilder as _;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::model::layout::{Node, PaneContent};
    use crate::workspace::model::state::{FILE_NAME, Tab};
    use crate::workspace::style::metrics::InterfaceSize;

    #[test]
    fn look_follows_mode_and_theme_preview_then_returns_to_saved() {
        use super::super::palette::theme_preview;
        use super::super::picker::PickerPurpose;
        use super::super::settings::AppearanceMode;
        let mut settings = WorkspaceSettings {
            dark_theme: "Night".into(),
            light_theme: "Day".into(),
            ..WorkspaceSettings::default()
        };
        // System 은 시스템을 따른다.
        assert_eq!(resolve_look(&settings, true, None), (true, "Night"));
        assert_eq!(resolve_look(&settings, false, None), (false, "Day"));
        // Light·Dark 는 시스템과 무관.
        settings.appearance_mode = AppearanceMode::Light;
        assert_eq!(resolve_look(&settings, true, None), (false, "Day"));
        settings.appearance_mode = AppearanceMode::Dark;
        assert_eq!(resolve_look(&settings, false, None), (true, "Night"));
        // 다크로 보이는 중에 라이트 테마를 고르면 미리보기 동안은 라이트로 그린다.
        let purpose = PickerPurpose::Theme {
            dark: false,
            original: "Day".into(),
        };
        let preview = theme_preview(&purpose, Some("Paper"));
        assert_eq!(resolve_look(&settings, true, preview), (false, "Paper"));
        // 검색 결과가 없으면 원래 테마.
        let preview = theme_preview(&purpose, None);
        assert_eq!(resolve_look(&settings, true, preview), (false, "Day"));
        // 다른 피커는 미리보기가 없다.
        assert_eq!(theme_preview(&PickerPurpose::Commands, Some("x")), None);
        // 피커가 닫히면(미리보기 없음) 저장된 값 그대로 — 미리보기는 설정을 바꾸지 않았다.
        assert_eq!(resolve_look(&settings, true, None), (true, "Night"));
        assert_eq!(
            (settings.dark_theme.as_str(), settings.light_theme.as_str()),
            ("Night", "Day")
        );
    }

    fn view_in(dir: &std::path::Path, arrangement: Arrangement) -> WorkspaceView {
        WorkspaceView::new(Loaded {
            settings: WorkspaceSettings::default(),
            catalog: Catalog::built_in(),
            arrangement,
            projects: Default::default(),
            sidebar: Default::default(),
            home: "/h".into(),
            state_dir: Some(dir.to_path_buf()),
        })
    }

    #[test]
    fn layout_is_written_only_when_it_changes() {
        let dir = std::env::temp_dir().join(format!("bl-layout-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 디스크에 있던 것과 같으면(또는 못 읽어 빈 배치로 시작하면) 그리기만으로는 쓰지 않는다.
        let mut view = view_in(&dir, Arrangement::default());
        view.persist_layout();
        assert!(!dir.join(FILE_NAME).exists(), "nothing changed yet");
        // 탭을 하나 더하면 쓴다 — Swift 형식 그대로(읽어서 같은 배치).
        let id = beamlink_protocol::Uuid::from_u128;
        view.arrangement.tabs.push(Tab::new(
            id(1),
            Node::leaf(id(2), PaneContent::Terminal("w1".into())),
            Some("/r".into()),
        ));
        view.arrangement.select(id(1), Some("/r"));
        view.persist_layout();
        let written = std::fs::read(dir.join(FILE_NAME)).unwrap();
        assert_eq!(
            Arrangement::from_json(&written).as_ref(),
            Some(&view.arrangement)
        );
        // 그대로면 다시 쓰지 않는다.
        std::fs::remove_file(dir.join(FILE_NAME)).unwrap();
        view.persist_layout();
        assert!(!dir.join(FILE_NAME).exists());
        // 다시 열면 그 배치로 시작하고, 그대로면 쓰지 않는다.
        let mut reopened = view_in(&dir, Arrangement::from_json(&written).unwrap());
        reopened.persist_layout();
        assert!(!dir.join(FILE_NAME).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn traffic_lights_stay_centred_as_the_title_bar_grows() {
        for (size, scale, y) in [
            (InterfaceSize::Regular, 2.0, 9.0),
            (InterfaceSize::Large, 2.0, 11.0),
            (InterfaceSize::ExtraLarge, 2.0, 13.0),
            (InterfaceSize::Huge, 2.0, 15.5),
            (InterfaceSize::Huge, 1.0, 15.0),
        ] {
            assert_eq!(
                traffic_light_position(Sizes::of(size), scale),
                gpui::point(px(9.0), px(y)),
                "{size:?} @{scale}"
            );
        }
    }

    #[test]
    fn sidebar_width_follows_expansion_and_collapsed_style() {
        let sizes = Sizes::of(InterfaceSize::Regular);
        let mut settings = WorkspaceSettings::default();
        assert_eq!(sidebar_width(&settings, sizes), 44.0);
        settings.sidebar_collapsed_style = CollapsedStyle::Hidden;
        assert_eq!(sidebar_width(&settings, sizes), 0.0);
        settings.sidebar_expanded = true;
        settings.sidebar_width = 300.0;
        assert_eq!(sidebar_width(&settings, sizes), 300.0);
        assert_eq!(navigation_width(sizes), 153.0);
    }
}
