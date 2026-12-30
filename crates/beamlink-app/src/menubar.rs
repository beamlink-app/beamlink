//! 메뉴바 엑스트라(Swift `MenuBarController`).
//!
//! 아이콘만 보이고 클릭하면 메뉴가 열린다. 행을 고르면 앱 메뉴와 같은 gpui 액션을 디스패치한다.
//! 첫 행 문구·아이콘·리스너 토글 제목은 `HostStatus` 가 바뀔 때마다 새 값으로 다시 그린다.

use gpui::{Action, App};

use crate::l10n::{Language, tr};
use crate::macos::{self, StatusRow};
use crate::menu_model::HostStatus;
use crate::menus;

/// 메뉴바 아이콘 표시 설정 키(기본 true).
pub const SHOW_ICON_KEY: &str = "menubar.showIcon";

/// 행 번호(구분선 포함, 위에서부터).
const STATUS_ROW: usize = 0;
const TOGGLE_ROW: usize = 3;

/// 메뉴 한 행과 그 행이 디스패치할 액션. `None` 은 구분선, 액션 없는 행은 정보 행.
type MenuRow = Option<(StatusRow, Option<Box<dyn Action>>)>;

/*
 * 메뉴 막대 아이콘 메뉴 정리
 * - 변경 전 정책: BeamLink 보기 · 리스너 토글 · 워크스페이스 열기 · 설정… · 진단 내보내기… · 종료. 업데이트 확인이 없었다.
 * - 변경 후 정책: BeamLink 보기 · 리스너 토글 · 설정… · 업데이트 확인… · 종료.
 * - 변경 이유: "BeamLink 보기"가 워크스페이스를 열어 같은 항목이 둘이었고, 진단 내보내기는 파일을 쓰지 않는 빈 기능이었다.
 * - 영향 범위: 메뉴 막대 아이콘 메뉴. 앱 메뉴는 `menus::app_menus` 참고.
 */
fn rows(status: HostStatus) -> Vec<MenuRow> {
    fn row(title: &str, key: &'static str, action: impl Action) -> MenuRow {
        Some((
            StatusRow {
                title: tr(title),
                key,
                enabled: true,
            },
            Some(Box::new(action)),
        ))
    }
    vec![
        Some((
            StatusRow {
                title: status.title(),
                key: "",
                enabled: false,
            },
            None,
        )),
        None,
        row("Show BeamLink", "", menus::ShowApp),
        row(status.toggle_title(), "", menus::ToggleListener),
        row("Settings…", ",", menus::OpenSettings),
        row("Check for Updates…", "", menus::CheckForUpdates),
        None,
        row("Quit BeamLink", "q", menus::Quit),
    ]
}

/// 상태 아이템을 만들고 Host 상태를 구독한다.
pub fn install(cx: &mut App, show_icon: Option<bool>) {
    let status = *cx.global::<HostStatus>();
    let built = rows(status);
    let actions: Vec<Option<Box<dyn Action>>> = built
        .iter()
        .map(|row| {
            row.as_ref()
                .and_then(|(_, action)| action.as_ref().map(|a| a.boxed_clone()))
        })
        .collect();
    let mut status_rows: Vec<Option<StatusRow>> = built
        .into_iter()
        .map(|row| row.map(|(row, _)| row))
        .collect();
    // 핸들러가 아직 없는 동작(리스너 토글)은 앱 메뉴처럼 비활성으로 보인다.
    for (row, action) in status_rows.iter_mut().zip(&actions) {
        if let (Some(row), Some(action)) = (row, action) {
            row.enabled = cx.is_action_available(action.as_ref());
        }
    }

    let app = cx.to_async();
    macos::install_status_item(&status_rows, move |index| {
        let Some(Some(action)) = actions.get(index) else {
            return;
        };
        let action = action.boxed_clone();
        // AppKit 메뉴 추적에서 돌아온 콜백이라 앱을 빌리지 않은 상태다.
        let _ = app.update(|cx| cx.dispatch_action(action.as_ref()));
    });
    macos::set_status_item_visible(show_icon.unwrap_or(true));
    apply(status);

    cx.observe_global::<HostStatus>(|cx| apply(*cx.global::<HostStatus>()))
        .detach();
    // 언어를 바꾸면 모든 행 제목을 새 언어로 다시 단다.
    cx.observe_global::<Language>(|cx| relabel(*cx.global::<HostStatus>()))
        .detach();
}

/// 행 제목 전부를 지금 언어로 다시 단다(행 구성은 그대로).
fn relabel(status: HostStatus) {
    for (index, row) in rows(status).into_iter().enumerate() {
        if let Some((row, _)) = row {
            macos::set_status_row_title(index, &row.title);
        }
    }
    apply(status);
}

/// 발행된 상태 값으로 아이콘·첫 행·토글 제목을 다시 그린다.
fn apply(status: HostStatus) {
    macos::set_status_icon(status.icon());
    macos::set_status_row_title(STATUS_ROW, &status.title());
    macos::set_status_row_title(TOGGLE_ROW, &tr(status.toggle_title()));
}

/// 설정 > General "메뉴바 아이콘 표시" 토글(U6)이 부른다.
pub fn set_icon_visible(visible: bool) {
    macos::set_status_item_visible(visible);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn titles(status: HostStatus) -> Vec<Option<String>> {
        rows(status)
            .into_iter()
            .map(|row| row.map(|(row, _)| row.title))
            .collect()
    }

    #[test]
    fn rows_come_in_order() {
        let status = HostStatus {
            listening: true,
            port: 8484,
            connected: false,
        };
        let expected = [
            Some("BeamLink — Listening :8484"),
            None,
            Some("Show BeamLink"),
            Some("Stop Listener"),
            Some("Settings…"),
            Some("Check for Updates…"),
            None,
            Some("Quit BeamLink"),
        ];
        let got = titles(status);
        assert_eq!(
            got.iter().map(Option::as_deref).collect::<Vec<_>>(),
            expected
        );
        assert_eq!(
            got[STATUS_ROW].as_deref(),
            Some("BeamLink — Listening :8484")
        );
        assert_eq!(got[TOGGLE_ROW].as_deref(), Some("Stop Listener"));
    }

    #[test]
    fn info_row_disabled_and_shortcuts() {
        let built = rows(HostStatus::default());
        let (first, action) = built[0].as_ref().expect("info row");
        assert!(!first.enabled);
        assert!(action.is_none());
        let keys: Vec<&str> = built.iter().flatten().map(|(row, _)| row.key).collect();
        assert_eq!(keys, ["", "", "", ",", "", "q"]);
    }
}
