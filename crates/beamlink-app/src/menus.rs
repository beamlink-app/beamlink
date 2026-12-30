//! 앱 메뉴와 메뉴 동작. 메뉴바 엑스트라도 같은 액션을 디스패치한다 —
//! "설정…"·"워크스페이스 열기" 등이 어느 진입점에서든 같은 경로를 탄다.
//!
//! 메뉴 순서·항목은 VM 의 Swift 앱(0.12.0-beta.39) 메뉴바를 실측한 것이다: BeamLink · Edit ·
//! View(SwiftUI 기본) · Host · View(로그) · Window · Help.
//!
//! 컨트롤러가 필요한 동작(리스너 토글·로그 비우기·업데이트 확인)은 아직 핸들러가 없다. gpui 는
//! 핸들러 없는 액션의 메뉴 항목을 비활성으로 보이므로, 핸들러만 붙이면 켜진다.

use gpui::{App, KeyBinding, Menu, MenuItem, OsAction, SystemMenuType, actions};

use crate::l10n::{Language, tr};
use crate::macos;
use crate::menu_model::HostStatus;

use crate::shell;

actions!(
    beamlink,
    [
        ShowApp,
        OpenSettings,
        OpenWorkspace,
        ToggleListener,
        ClearLog,
        CheckForUpdates,
        HideApp,
        HideOthers,
        ShowAll,
        Quit,
        Undo,
        Redo,
        Cut,
        Copy,
        Paste,
        SelectAll,
        CloseWindow,
        Minimize,
        Zoom,
        BringAllToFront,
        ShowHelp,
    ]
);

/// 액션 핸들러·단축키·앱 메뉴를 설치하고, Host 상태가 바뀌면 메뉴 제목을 다시 그린다.
pub fn install(cx: &mut App) {
    cx.on_action(|_: &ShowApp, cx| shell::show_main(cx));
    cx.on_action(|_: &OpenSettings, cx| open_settings(cx));
    cx.on_action(|_: &OpenWorkspace, cx| shell::open_workspace(cx, true));
    cx.on_action(|_: &ClearLog, cx| crate::app_log::clear(cx));
    cx.on_action(|_: &ToggleListener, cx| crate::host_controller::toggle_listening(cx));
    cx.on_action(|_: &CheckForUpdates, _| {
        if macos::can_check_for_updates() {
            macos::check_for_updates();
        }
    });
    cx.on_action(|_: &HideApp, cx| outside_app(cx, macos::hide_app));
    cx.on_action(|_: &HideOthers, cx| outside_app(cx, macos::hide_others));
    cx.on_action(|_: &ShowAll, cx| outside_app(cx, macos::show_all));
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &CloseWindow, cx| outside_app(cx, macos::close_key_window));
    cx.on_action(|_: &Minimize, cx| outside_app(cx, macos::minimize_key_window));
    cx.on_action(|_: &Zoom, cx| outside_app(cx, macos::zoom_key_window));
    cx.on_action(|_: &BringAllToFront, cx| outside_app(cx, macos::bring_all_to_front));
    cx.on_action(|_: &ShowHelp, cx| outside_app(cx, macos::show_help));

    bind_keys(cx);

    apply_menus(cx);
    cx.observe_global::<HostStatus>(apply_menus).detach();
    // 언어 전환(U8): GPUI 메뉴는 넘긴 문자열 그대로라 다시 만들어야 바뀐다.
    cx.observe_global::<Language>(apply_menus).detach();
}

/// 앱 전역 단축키(어느 창에서나). 워크스페이스 단축키 표가 바뀌어 묶음을 모두 다시 걸 때도 부른다
/// (`workspace::keys::rebind_all`). 같은 목록이 `workspace::model::keymap::APP_KEYS`(충돌 검사)에 있다.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys(app_key_bindings());
}

fn app_key_bindings() -> [KeyBinding; 9] {
    [
        KeyBinding::new("cmd-,", OpenSettings, None),
        KeyBinding::new("cmd-l", ToggleListener, None),
        KeyBinding::new("alt-cmd-t", OpenWorkspace, None),
        KeyBinding::new("shift-cmd-k", ClearLog, None),
        KeyBinding::new("cmd-h", HideApp, None),
        KeyBinding::new("alt-cmd-h", HideOthers, None),
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-w", CloseWindow, None),
        KeyBinding::new("cmd-m", Minimize, None),
    ]
}

/// 메뉴를 다시 만든다(묶음을 다시 건 뒤 키 표시를 맞춘다).
pub fn refresh(cx: &mut App) {
    apply_menus(cx);
}

/// 메뉴바에서 앱·Edit·Window 메뉴의 자리(`app_menus` 순서).
const APP_MENU_INDEX: usize = 0;
const EDIT_MENU_INDEX: usize = 1;
/// 앱 메뉴에서 Hide BeamLink 자리(Hide Others·Show All 이 이어진다).
const APP_HIDE_AT: isize = 6;
const WINDOW_MENU_INDEX: usize = 5;
/// Edit 메뉴에서 Paste 다음 자리 — SwiftUI 기본 Edit 메뉴의 Delete 위치.
const EDIT_DELETE_AT: isize = 6;
/// Edit 메뉴 Cut·Copy·Paste 자리(`app_menus` 순서: Undo·Redo·구분선 다음)와 ⌘ 단축키 글자.
/// Undo·Redo·Select All 은 달지 않는다 — 웹 에디터(CodeMirror)는 그 키를 자기 키맵으로 처리하고,
/// 메뉴가 먼저 가로채면 웹뷰의 표준 액션(빈 실행 취소 등)으로 가 버린다.
const EDIT_COMMAND_KEYS: [(isize, &str); 3] = [(3, "x"), (4, "c"), (5, "v")];
/// Window 메뉴에서 "Bring All to Front" 자리(씬 항목과 구분선 2개 다음).
const WINDOW_BRING_ALL_AT: isize = 6;
/// Swift 워크스페이스 씬 항목 제목 — SwiftUI 가 씬 제목 그대로 넣어 언어와 무관하다.
const WORKSPACE_SCENE_TITLE: &str = "BeamLink Workspace";

/// 메뉴바를 만든 뒤 SwiftUI 기본 메뉴와 같아지도록 AppKit 쪽을 손본다. `set_menus` 는 메인 메뉴를
/// 바로 바꾸므로 이어서 고칠 수 있다.
/// - Window 항목을 표준 셀렉터로 바꿔 AppKit 이 표준 창 항목으로 알아보게 한다(순서·보조 항목).
/// - Edit 의 Cut·Copy·Paste 에 ⌘X·⌘C·⌘V 를 단다 — 웹 표면이 `copy:` 등을 받는 길(`macos::set_command_key_equivalents`).
/// - Edit 에 Delete(`delete:`)를 넣는다 — gpui OS 액션에는 없다.
/// - Window 메뉴를 위치로 지정한다 — 한국어 제목 "윈도우"는 gpui 가 지정하지 않는다.
fn apply_menus(cx: &mut App) {
    let status = *cx.global::<HostStatus>();
    cx.set_menus(app_menus(status));
    // Delete 를 넣기 전(자리가 밀리기 전)에 단다.
    macos::set_command_key_equivalents(EDIT_MENU_INDEX as isize, &EDIT_COMMAND_KEYS);
    macos::insert_standard_item(
        EDIT_MENU_INDEX as isize,
        EDIT_DELETE_AT,
        &tr("Delete"),
        objc2::sel!(delete:),
    );
    // 표준 셀렉터면 AppKit 이 활성 상태를 판정한다(숨긴 앱이 없으면 Show All 비활성 — Swift 실측).
    macos::adopt_standard_actions(
        APP_MENU_INDEX as isize,
        &[
            (APP_HIDE_AT, objc2::sel!(hide:)),
            (APP_HIDE_AT + 1, objc2::sel!(hideOtherApplications:)),
            (APP_HIDE_AT + 2, objc2::sel!(unhideAllApplications:)),
        ],
    );
    macos::adopt_standard_actions(
        WINDOW_MENU_INDEX as isize,
        &[
            (0, objc2::sel!(performClose:)),
            (1, objc2::sel!(performMiniaturize:)),
            (2, objc2::sel!(performZoom:)),
            (WINDOW_BRING_ALL_AT, objc2::sel!(arrangeInFront:)),
        ],
    );
    macos::designate_windows_menu(WINDOW_MENU_INDEX as isize);
}

/*
 * 설정 진입점 워크스페이스 통합
 * - 변경 전 정책: `menus::open_settings`(⌘, · 메뉴바 설정 · 팔레트)가 별도 `MainWindow` 의 Settings 페이지를 열었다.
 * - 변경 후 정책: 워크스페이스 창 안의 설정 탭을 바로 연다.
 * - 변경 이유: 모든 메뉴바·화면·호스트 설정을 워크스페이스 내부 설정으로 통합하기 위해.
 * - 영향 범위: ⌘, 단축키, 앱 메뉴·메뉴바 "설정…", 명령 팔레트 설정 열기.
 */
/// "설정…": 워크스페이스 창을 앞으로 가져오고 설정 탭을 연다.
pub fn open_settings(cx: &mut App) {
    shell::open_settings(cx, None);
}

/// AppKit 호출을 액션 핸들러(앱을 빌린 상태) 밖, 다음 작업에서 실행한다. `performClose` 처럼
/// 같은 호출 안에서 gpui 창 콜백을 부르는 동작이 앱을 다시 빌리지 않게 한다.
fn outside_app(cx: &mut App, f: fn()) {
    cx.spawn(async move |_| f()).detach();
}

/*
 * 메뉴 정리
 * - 변경 전 정책: Host 메뉴에 "워크스페이스 열기", 로그 메뉴와 ⇧⌘E 에 "진단 내보내기…"가 있었다.
 * - 변경 후 정책: 둘 다 없앤다. 닫은 창은 Window 메뉴의 창 항목·⌥⌘T·Dock 아이콘으로 다시 연다.
 * - 변경 이유: 앱을 열면 늘 워크스페이스가 뜨고, 진단 내보내기는 파일을 쓰지 않는 빈 기능이었다.
 * - 영향 범위: 앱 메뉴와 ⇧⌘E. 메뉴 막대 아이콘 메뉴는 `menubar` 참고.
 */
/// 앱 메뉴의 순서·항목. 동적 제목은 리스너 토글 하나뿐이다.
/// 제목은 모두 `tr` — Swift 에서 AppKit 이 채우는 표준 항목(Edit·Window·Undo…)은 보충 카탈로그
/// `ko-system.strings` 로 번역한다.
fn app_menus(status: HostStatus) -> Vec<Menu> {
    vec![
        Menu {
            name: "BeamLink".into(),
            items: vec![
                MenuItem::action(tr("Check for Updates…"), CheckForUpdates),
                MenuItem::separator(),
                MenuItem::action(tr("Settings…"), OpenSettings),
                MenuItem::separator(),
                MenuItem::os_submenu(tr("Services"), SystemMenuType::Services),
                MenuItem::separator(),
                MenuItem::action(tr("Hide BeamLink"), HideApp),
                MenuItem::action(tr("Hide Others"), HideOthers),
                MenuItem::action(tr("Show All"), ShowAll),
                MenuItem::separator(),
                MenuItem::action(tr("Quit BeamLink"), Quit),
            ],
        },
        Menu {
            name: tr("Edit").into(),
            items: vec![
                MenuItem::os_action(tr("Undo"), Undo, OsAction::Undo),
                MenuItem::os_action(tr("Redo"), Redo, OsAction::Redo),
                MenuItem::separator(),
                MenuItem::os_action(tr("Cut"), Cut, OsAction::Cut),
                MenuItem::os_action(tr("Copy"), Copy, OsAction::Copy),
                MenuItem::os_action(tr("Paste"), Paste, OsAction::Paste),
                MenuItem::os_action(tr("Select All"), SelectAll, OsAction::SelectAll),
            ],
        },
        // SwiftUI 가 만드는 기본 View 메뉴 자리. 항목("Enter Full Screen")은 AppKit 이 채운다.
        Menu {
            name: tr("View").into(),
            items: vec![],
        },
        Menu {
            name: tr("Host").into(),
            items: vec![MenuItem::action(tr(status.toggle_title()), ToggleListener)],
        },
        Menu {
            name: tr("View").into(),
            items: vec![MenuItem::action(tr("Clear Log"), ClearLog)],
        },
        Menu {
            name: tr("Window").into(),
            items: vec![
                MenuItem::action(tr("Close"), CloseWindow),
                MenuItem::action(tr("Minimize"), Minimize),
                MenuItem::action(tr("Zoom"), Zoom),
                MenuItem::separator(),
                // Swift 의 `Window(id: "workspace")` 씬이 SwiftUI 로 넣는 씬 열기 항목과 같은 자리·제목
                // (VM 실측: 번역하지 않음). 워크스페이스 창 자체는 AppKit 창 목록에서 뺀다
                // (`macos::set_listed_in_windows_menu`).
                MenuItem::action(WORKSPACE_SCENE_TITLE, OpenWorkspace),
                MenuItem::separator(),
                // AppKit 은 이 항목을 대신 넣지 않는다(VM 실측). 창 목록은 이 뒤에 붙는다.
                MenuItem::action(tr("Bring All to Front"), BringAllToFront),
            ],
        },
        Menu {
            name: tr("Help").into(),
            items: vec![MenuItem::action(tr("BeamLink Help"), ShowHelp)],
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn titles(menus: &[Menu]) -> Vec<String> {
        menus.iter().map(|menu| menu.name.to_string()).collect()
    }

    #[test]
    fn menu_bar_order_matches_swift() {
        let menus = app_menus(HostStatus::default());
        assert_eq!(
            titles(&menus),
            ["BeamLink", "Edit", "View", "Host", "View", "Window", "Help"]
        );
        assert_eq!(menus[WINDOW_MENU_INDEX].name.as_ref(), "Window");
    }

    fn item_name(item: &MenuItem) -> &str {
        match item {
            MenuItem::Action { name, .. } => name.as_ref(),
            MenuItem::Separator => "-",
            _ => "?",
        }
    }

    #[test]
    fn appkit_fixups_point_at_the_right_items() {
        // apply_menus 가 위치로 고치는 항목들 — 메뉴 구성이 바뀌면 여기서 걸린다.
        let menus = app_menus(HostStatus::default());
        let app: Vec<&str> = menus[APP_MENU_INDEX].items
            [APP_HIDE_AT as usize..APP_HIDE_AT as usize + 3]
            .iter()
            .map(item_name)
            .collect();
        assert_eq!(app, ["Hide BeamLink", "Hide Others", "Show All"]);
        let edit = &menus[EDIT_MENU_INDEX];
        assert_eq!(edit.name.as_ref(), "Edit");
        assert_eq!(item_name(&edit.items[EDIT_DELETE_AT as usize - 1]), "Paste");
        assert_eq!(
            item_name(&edit.items[EDIT_DELETE_AT as usize]),
            "Select All"
        );
        let window: Vec<&str> = menus[WINDOW_MENU_INDEX]
            .items
            .iter()
            .map(item_name)
            .collect();
        assert_eq!(
            window,
            [
                "Close",
                "Minimize",
                "Zoom",
                "-",
                WORKSPACE_SCENE_TITLE,
                "-",
                "Bring All to Front"
            ]
        );
    }

    #[test]
    fn host_menu_toggle_title_follows_status() {
        let listening = HostStatus {
            listening: true,
            port: 8484,
            connected: false,
        };
        let host = &app_menus(listening)[3];
        let MenuItem::Action { name, .. } = &host.items[0] else {
            panic!("first Host item is the listener toggle");
        };
        assert_eq!(name.as_ref(), "Stop Listener");
    }

    /// testWorkspaceReplacesTheTerminalWindowAndTakesItsShortcuts(앱 메뉴 쪽): 옛 터미널 창 항목은
    /// 어느 메뉴에도 없고, 그 단축키 ⌥⌘T 는 워크스페이스를 연다(메뉴바 ⌘T 는 `menubar` 시험).
    #[test]
    fn workspace_takes_the_old_terminal_window_shortcut() {
        let menus = app_menus(HostStatus::default());
        for menu in &menus {
            for item in &menu.items {
                assert!(
                    !item_name(item).contains("Terminal"),
                    "{} 메뉴에 터미널 창 항목이 남아 있다",
                    menu.name
                );
            }
        }
        // 정리한 항목은 어느 메뉴에도 없다. 닫은 창은 Window 메뉴의 창 항목으로 연다.
        for menu in &menus {
            for item in &menu.items {
                assert!(!["Open Workspace", "Export Diagnostics…"].contains(&item_name(item)));
            }
        }
        assert!(menus[WINDOW_MENU_INDEX].items.iter().any(|item| matches!(
            item,
            MenuItem::Action { action, .. } if action.partial_eq(&OpenWorkspace)
        )));
        let typed = [gpui::Keystroke::parse("alt-cmd-t").unwrap()];
        let bound: Vec<_> = app_key_bindings()
            .into_iter()
            .filter(|binding| binding.match_keystrokes(&typed) == Some(false))
            .collect();
        assert_eq!(bound.len(), 1);
        assert!(bound[0].action().partial_eq(&OpenWorkspace));
    }
}
