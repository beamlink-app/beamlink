//! 외부 앱이 BeamLink 를 여는 URL (사용자 요청 2026-12-07).
//!
//! - `beamlink://terminal/<id>` — 워크스페이스 창을 앞으로 가져와 그 터미널의 탭·페인으로 간다.
//!   `<id>` 는 런타임 터미널 id 로, 그 터미널 안 프로그램은 env `BEAMLINK_TERMINAL_ID` 로 읽는다.
//! - 같은 뜻으로 `beamlink://terminal?id=<id>` 도 받는다.
//!
//! 특정 앱 전용 연동은 두지 않는다 — 에이전트 알림을 띄우는 앱은 이 URL 을 열기만 하면 된다.

use std::cell::RefCell;

use gpui::{App, AsyncApp};

use crate::host_state::LogLevel;

/// URL scheme(Info.plist `CFBundleURLTypes`).
pub const SCHEME: &str = "beamlink";

thread_local! {
    /// `start` 가 끝나면 채워진다. 그 전에 온 URL 은 [`EARLY`] 에 쌓는다.
    static APP: RefCell<Option<AsyncApp>> = const { RefCell::new(None) };
    static EARLY: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// 플랫폼이 URL 을 넘길 때(AppKit `application:openURLs:`, 메인 스레드). 앱을 빌린 중일 수 있어
/// 여기서 바로 처리하지 않고 메인 실행기에 넘긴다.
pub fn receive(urls: Vec<String>) {
    let app = APP.with(|slot| slot.borrow().clone());
    let Some(app) = app else {
        EARLY.with(|early| early.borrow_mut().extend(urls));
        return;
    };
    let task_app = app.clone();
    app.foreground_executor()
        .spawn(async move {
            let _ = task_app.update(|cx| {
                for url in urls {
                    handle(&url, cx);
                }
            });
        })
        .detach();
}

/// 시작 순서 끝에서 한 번: 이후 URL 은 바로 처리하고, 그 전에 온 것도 지금 처리한다.
pub fn install(cx: &mut App) {
    APP.with(|slot| *slot.borrow_mut() = Some(cx.to_async()));
    let early = EARLY.with(|early| std::mem::take(&mut *early.borrow_mut()));
    for url in early {
        handle(&url, cx);
    }
}

/// 형식이 틀린 링크도 앱(워크스페이스 창)은 앞으로 올리고, 탭은 건드리지 않는다.
fn handle(url: &str, cx: &mut App) {
    match terminal_id(url) {
        Some(id) => crate::shell::reveal_terminal(cx, &id),
        None => {
            crate::app_log::add_to_file(
                LogLevel::Warning,
                &format!("open url: not a BeamLink terminal link: {url}"),
            );
            crate::shell::open_workspace(cx, true);
        }
    }
}

/// id 최대 길이(외부 앱과의 약속: `[A-Za-z0-9_-]{1,128}`).
pub const MAX_ID_LEN: usize = 128;

/// `beamlink://terminal/<id>` 또는 `beamlink://terminal?id=<id>` 의 id. `[A-Za-z0-9_-]` 1~128자만 받는다.
pub fn terminal_id(url: &str) -> Option<String> {
    let rest = url.strip_prefix(SCHEME)?.strip_prefix("://")?;
    let rest = rest.strip_prefix("terminal")?;
    let raw = match rest.strip_prefix('/') {
        Some(path) => path
            .split(['?', '#'])
            .next()
            .unwrap_or("")
            .trim_end_matches('/'),
        None => rest
            .strip_prefix('?')?
            .split('#')
            .next()
            .unwrap_or("")
            .split('&')
            .find_map(|pair| pair.strip_prefix("id="))?,
    };
    let valid = !raw.is_empty()
        && raw.len() <= MAX_ID_LEN
        && raw
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    valid.then(|| raw.to_string())
}

#[cfg(test)]
mod tests {
    use super::terminal_id;

    #[test]
    fn reads_the_terminal_id_in_both_forms() {
        assert_eq!(terminal_id("beamlink://terminal/w3").as_deref(), Some("w3"));
        assert_eq!(
            terminal_id("beamlink://terminal/w3/").as_deref(),
            Some("w3")
        );
        assert_eq!(
            terminal_id("beamlink://terminal/w12?from=x").as_deref(),
            Some("w12")
        );
        assert_eq!(
            terminal_id("beamlink://terminal?id=w4&from=x").as_deref(),
            Some("w4")
        );
    }

    #[test]
    fn rejects_other_links_and_odd_ids() {
        for url in [
            "beamlink://terminal/",
            "beamlink://terminal",
            "beamlink://terminals/w3",
            "beamlink://other/w3",
            "https://terminal/w3",
            "beamlink://terminal/w3%20x",
            "beamlink://terminal/../w3",
            "beamlink://terminal?name=w3",
            "beamlink://terminal?id=",
            "beamlink://terminal?id=w3;rm",
        ] {
            assert_eq!(terminal_id(url), None, "{url}");
        }
    }

    #[test]
    fn id_length_limit_is_128() {
        let at_limit = "a".repeat(super::MAX_ID_LEN);
        let over = "a".repeat(super::MAX_ID_LEN + 1);
        assert_eq!(
            terminal_id(&format!("beamlink://terminal?id={at_limit}")).as_deref(),
            Some(at_limit.as_str())
        );
        assert_eq!(terminal_id(&format!("beamlink://terminal?id={over}")), None);
        assert_eq!(
            terminal_id("beamlink://terminal?id=Ab_9-z").as_deref(),
            Some("Ab_9-z")
        );
    }
}
