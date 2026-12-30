//! 앱 셸: 시작 순서와 워크스페이스 창의 수명주기.
//!
//! 창은 워크스페이스 하나다(단일 인스턴스). 설정·승인 시트·"BeamLink 보기"도 모두 이 창을 쓴다. 창을 닫아도 앱은
//! 계속 돌고(허브·리스너), 다시 열면 새로 만든다.

use gpui::{
    App, AppContext, Bounds, TitlebarOptions, WindowBounds, WindowHandle, WindowOptions, px, size,
};

use crate::host_state::HostState;
use crate::launch::{self, LaunchStep, Preferences};
use crate::macos;
use crate::menu_model::HostStatus;
use crate::policy::WorkspacePolicy;
use crate::router::MainWindowRouter;
use crate::theme::Theme;
use crate::{menubar, menus, settings, text_field};

/// 개발 하네스가 워크스페이스를 띄울 때 주는 환경 변수 — 있으면 창을 열어도 앱을 앞으로 가져오지
/// 않는다(Swift `WorkspaceWindow` 와 같다).
const WORKSPACE_DEV_DIR_ENV: &str = "BEAMLINK_WORKSPACE_DEV_DIR";

/// 워크스페이스 창 콘텐츠 최소 크기(Swift 앱과 같은 값).
const WORKSPACE_MIN_SIZE: (f32, f32) = (760.0, 460.0);
const WORKSPACE_TITLE: &str = "BeamLink Workspace";
/// 워크스페이스 창 크기·위치 자동 저장 이름(UserDefaults `NSWindow Frame <이름>`).
const WORKSPACE_FRAME_AUTOSAVE_NAME: &str = "BeamLinkWorkspace";

/// 앱 전역 셸 상태.
pub struct AppShell {
    workspace: Option<WindowHandle<WorkspaceWindow>>,
    policy: WorkspacePolicy,
}

impl gpui::Global for AppShell {}

/*
 * 워크스페이스 메인 승격 (일반 데스크탑 앱 전환)
 * - 변경 전 정책: 앱 시작 때 accessory(`set_regular(false)`)로 두고 숨긴 메인 창을 별도로 만들었다.
 *   워크스페이스 창을 닫으면 다시 accessory 로 돌아갔다.
 * - 변경 후 정책: 앱 시작 때부터 regular(`set_regular(true)`)로 실행해 워크스페이스 창을 단일 메인 창으로 바로 연다.
 *   별도 메인 창은 없고, 승인 시트·설정·보기 진입점도 모두 워크스페이스 창으로 통합한다.
 * - 변경 이유: 메뉴바 유틸리티가 아닌 터미널 워크스페이스 중심 앱으로 동작하게 하기 위해.
 * - 영향 범위: 앱 시작(`start`), 창 닫기(`open_workspace`), `show_main`, `with_main_window`, `open_settings`.
 */
/// `Application::run` 콜백: 정책·아이콘을 정하고 시작 순서를 실행한다.
pub fn start(cx: &mut App) {
    macos::set_regular(true);
    macos::apply_app_icon();
    cx.set_global(MainWindowRouter::default());
    // 저장된 기본 포트(`beamlink.defaultPort`), 없으면 8484.
    let saved_port = macos::UserDefaults::standard()
        .integer(settings::DEFAULT_PORT_KEY)
        .and_then(|v| u16::try_from(v).ok())
        .unwrap_or(settings::DEFAULT_LISTEN_PORT);
    cx.set_global(HostState::new(macos::host_name(), saved_port));
    // 메뉴바·Host 메뉴 표시값은 실제 Host 상태를 따른다(바뀐 때만 다시 발행해 메뉴를 다시 그린다).
    cx.set_global(HostStatus::from_state(cx.global::<HostState>()));
    cx.observe_global::<HostState>(|cx| {
        let status = HostStatus::from_state(cx.global::<HostState>());
        if *cx.global::<HostStatus>() != status {
            cx.set_global(status);
        }
    })
    .detach();
    Theme::sync(cx);
    crate::trust_store::init(cx);
    crate::host_controller::init(cx);
    crate::web_access::init(cx);
    // `BeamLinkApp status`·`qr` 가 읽는 상태 파일.
    crate::cli::start_writer(cx);
    // 메뉴·창보다 먼저: 첫 그림부터 저장된 언어(U8).
    crate::l10n::init(cx);
    cx.set_global(AppShell {
        workspace: None,
        policy: WorkspacePolicy::default(),
    });
    // 액션 핸들러가 먼저 있어야 메뉴바가 항목 활성 여부를 정할 수 있다.
    menus::install(cx);
    text_field::init(cx);
    crate::text_area::init(cx);
    crate::workspace::keys::init(cx);
    // 퀵 터미널 전역 단축키 — 키맵이 있어야 패널 닫기 키를 묶는다.
    crate::workspace::quick_terminal::init(cx);
    // 퀵 메모 전역 단축키와 옛 스티키 노트 옮기기 — 퀵 터미널 단축키와 겹치는지 보므로 그 다음에.
    crate::workspace::quick_memo::init(cx);
    // 내장 웹 표면의 요청 라우터 — 창이 표면을 만들기 전에.
    crate::ext::host::install(cx);
    // Swift HostController.init 과 같은 시점(창보다 먼저). 번들 실행일 때만 실제로 켜진다.
    macos::start_updater();

    let preferences = macos::UserDefaults::standard();
    for step in launch::launch_plan(&preferences, false) {
        match step {
            LaunchStep::InstallMenuBar => {
                menubar::install(cx, preferences.bool(menubar::SHOW_ICON_KEY));
            }
            // 앱이 켜져 있는 동안 런타임에 붙어 폰의 workspace.meta·세션 이벤트를 받는다.
            LaunchStep::StartHub => crate::workspace::hub::start(cx),
            LaunchStep::OpenWorkspace => open_workspace(cx, false),
            LaunchStep::StartListener => crate::host_controller::start_listening(cx),
            LaunchStep::StartWebAccess => crate::web_access::start(cx),
            LaunchStep::StartPushNotifier => crate::push_alerts::start(cx),
        }
    }
    // 창·허브가 준비된 뒤: 그 전에 온 `beamlink://` URL 도 여기서 처리한다.
    crate::deep_link::install(cx);
}

/// `beamlink://terminal/<id>`: 워크스페이스 창을 열거나 앞으로 가져온 뒤 그 터미널의 탭으로 간다.
pub fn reveal_terminal(cx: &mut App, id: &str) {
    open_workspace(cx, true);
    if let Some(handle) = cx.global::<AppShell>().workspace {
        let _ = handle.update(cx, |view, _, cx| view.reveal_terminal(id, cx));
    }
}

/// 퀵 메모 패널의 "노트 열기": 워크스페이스 창을 앞으로 가져와 전체 노트 탭을 연다(패널이 그 일을 끝낸 다음 차례에).
pub fn reveal_notes(cx: &mut App) {
    cx.defer(|cx| {
        open_workspace(cx, true);
        if let Some(handle) = cx.global::<AppShell>().workspace {
            let _ = handle.update(cx, |view, _, cx| view.open_notes_header(cx));
        }
    });
}

/// "BeamLink 보기": 앱을 먼저 활성화하고 워크스페이스 창을 앞으로 가져온다.
pub fn show_main(cx: &mut App) {
    open_workspace(cx, true);
}

/// 워크스페이스 창(없으면 연다)에서 `f` 를 실행한다. 페어링·브라우저 승인 시트 등이 이 창에 붙는다.
/// 부르는 곳은 모두 창 밖(Host 이벤트·비동기 작업)이고, 결과를 바로 쓰는 곳이 있어 즉시 실행한다.
pub fn with_main_window(cx: &mut App, f: impl FnOnce(&mut gpui::Window, &mut App)) {
    if cx.global::<AppShell>().workspace.is_none() {
        open_workspace(cx, false);
    }
    if let Some(handle) = cx.global::<AppShell>().workspace {
        let _ = handle.update(cx, |_, window, cx| f(window, cx));
    }
}

/// 워크스페이스 창을 열고 설정 탭(선택 분류가 있으면 그 분류)으로 이동한다. ⌘,·팔레트처럼 그 창이 키를
/// 처리하는 중에 불려도 동작하게 다음 차례에 실행한다.
pub fn open_settings(
    cx: &mut App,
    category: Option<crate::workspace::settings_tab::SettingsCategory>,
) {
    cx.defer(move |cx| {
        open_workspace(cx, true);
        if let Some(handle) = cx.global::<AppShell>().workspace {
            let _ = handle.update(cx, |view, _, cx| view.open_settings_category(category, cx));
        }
    });
}

/// 워크스페이스 열기. 메뉴에서 열 때는 `activate_first` — 창보다 먼저 활성화해야 앞으로
/// 나온다. 이미 열려 있으면 그 창을 앞으로.
/*
 * 워크스페이스 창 중복 생성 방지
 * - 변경 전 정책: 기억해 둔 창을 앞으로 가져오지 못하면(`update` 실패) 곧바로 새 워크스페이스 창을 만들었다.
 * - 변경 후 정책: 기억해 둔 창이 있는데 `update` 가 실패하면 새 창을 만들지 않고 다음 차례에 한 번 더 연다.
 *   그때도 창이 없으면(정말 사라졌으면) 그때 새로 만든다.
 * - 변경 이유: 워크스페이스 창이 키 이벤트를 처리하는 중(⌘, · 팔레트)에는 그 창을 빌릴 수 없어 `update` 가
 *   실패한다. 그것을 '창 없음'으로 보고 같은 배치 파일을 쓰는 두 번째 창을 만들었다(0.12.0-beta.59, VM 재현).
 * - 영향 범위: 창 안에서 부르는 설정 열기·BeamLink 보기·승인 시트. 창 밖(메뉴·Dock·딥링크) 경로는 그대로.
 */
pub fn open_workspace(cx: &mut App, activate_first: bool) {
    if activate_first {
        macos::activate();
    }
    if let Some(handle) = cx.global::<AppShell>().workspace {
        if handle
            .update(cx, |_, window, _| macos::order_front(window))
            .is_err()
        {
            cx.defer(move |cx| {
                let shell = cx.global::<AppShell>();
                if shell.workspace == Some(handle)
                    && handle
                        .update(cx, |_, window, _| macos::order_front(window))
                        .is_err()
                {
                    cx.global_mut::<AppShell>().workspace = None;
                    open_workspace(cx, false);
                }
            });
        }
        return;
    }
    let view = crate::workspace::new_view();
    let sizes = crate::workspace::style::metrics::Sizes::of(view.settings().interface_size);
    let options = WindowOptions {
        // 제목 막대는 워크스페이스가 직접 그린다: 신호등만 남기고 투명.
        titlebar: Some(TitlebarOptions {
            title: Some(WORKSPACE_TITLE.into()),
            appears_transparent: true,
            traffic_light_position: Some(crate::workspace::view::traffic_light_position(
                sizes, 1.0,
            )),
        }),
        // 지정하지 않으면 VM 에서 닫기·최소화 버튼이 반응하지 않았다(windowShouldClose 미호출).
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(WORKSPACE_MIN_SIZE.0), px(WORKSPACE_MIN_SIZE.1)),
            cx,
        ))),
        window_min_size: Some(size(px(WORKSPACE_MIN_SIZE.0), px(WORKSPACE_MIN_SIZE.1))),
        ..Default::default()
    };
    let handle = cx.open_window(options, |window, cx| {
        // Window 메뉴에는 "BeamLink Workspace" 씬 항목이 따로 있다(menus::app_menus).
        macos::set_listed_in_windows_menu(window, false);
        // Swift 워크스페이스는 SwiftUI `Window` 씬이라 전체 화면 보조 창이다.
        macos::make_scene_auxiliary(window);
        // 탭을 끌어도 창이 따라오지 않게: 창 끌기는 탭 줄 빈 자리·내비게이션(drag_area)에서만.
        crate::window_drag::manage_window_drag(window);
        // 크기·위치(최대화 포함)를 기억해 다시 열 때·업데이트 재실행 뒤에도 그대로 연다. 개발 하네스는
        // 시험이 늘 같은 크기를 보도록 고정 크기를 둔다.
        if std::env::var_os(WORKSPACE_DEV_DIR_ENV).is_none() {
            macos::autosave_frame(window, WORKSPACE_FRAME_AUTOSAVE_NAME);
        }
        window.on_window_should_close(cx, |_, cx| {
            let shell = cx.global_mut::<AppShell>();
            shell.workspace = None;
            let _ = shell.policy.closed();
            // 창의 화면 스트림을 놓는다(연결은 허브가 계속 — 폰 메타·세션 이벤트).
            if let Some(hub) = crate::workspace::hub::Hub::global() {
                hub.detach_window();
            }
            true
        });
        cx.new(|_| view)
    });
    match handle {
        Ok(handle) => {
            let dev_harness = std::env::var_os(WORKSPACE_DEV_DIR_ENV).is_some();
            let shell = cx.global_mut::<AppShell>();
            shell.workspace = Some(handle);
            let on_open = shell.policy.opened(dev_harness);
            if on_open.become_regular {
                macos::set_regular(true);
                // Dock 타일은 regular 가 될 때 기본 실행 파일 아이콘으로 돌아갈 수 있어 다시 넣는다.
                macos::apply_app_icon();
            }
            if on_open.activate {
                macos::activate();
            }
        }
        Err(error) => eprintln!("BeamLink: workspace window failed to open: {error:#}"),
    }
}

/// 워크스페이스 창 루트.
pub type WorkspaceWindow = crate::workspace::view::WorkspaceView;
