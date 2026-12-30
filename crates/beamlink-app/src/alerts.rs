//! 확인창·알림 알럿(059, 064~066, 083). 문구는 Swift 원문 그대로
//! (ContentView.swift 168-216, 663-699, SettingsView.swift 147-151).
//!
//! 모두 창에 붙는 NSAlert 시트로 띄운다(`macos::begin_alert`). Swift 의 confirmationDialog 는
//! SwiftUI 가 Cancel 을 자동으로 붙이므로 여기서는 "Cancel" 을 직접 넣는다 — 버튼 순서·기본 버튼은
//! [미확인](골든 비교에서 맞춘다).

use gpui::Window;

use crate::l10n::{tr, trf};
use crate::macos::{self, AlertButton};

/// 띄울 알럿 하나: 제목·본문·버튼(배열 첫 항목 = 순번 0 = 먼저 넣는 버튼).
/// (버튼 이름, destructive 여부)
#[derive(Debug, PartialEq)]
pub struct Alert {
    pub title: &'static str,
    pub message: String,
    pub buttons: &'static [(&'static str, bool)],
}

/// 확인 버튼(destructive) + Cancel. 순번 0 이 확인이다.
const CONFIRM_REMOVE: &[(&str, bool)] = &[("Remove", true), ("Cancel", false)];
const OK: &[(&str, bool)] = &[("OK", false)];

impl Alert {
    /// 시트로 띄운다. 끝나면 누른 버튼 순번으로 `on_end`.
    pub fn show(&self, window: &Window, on_end: impl Fn(usize) + 'static) -> bool {
        self.show_with(window, None, move |index, _| on_end(index))
    }

    /// 아래쪽 "이 선택 기억하기" 체크박스와 함께. `on_end(순번, 체크했는지)`.
    pub fn show_remembering(
        &self,
        window: &Window,
        on_end: impl Fn(usize, bool) + 'static,
    ) -> bool {
        self.show_with(window, Some(tr("Remember this choice")), on_end)
    }

    fn show_with(
        &self,
        window: &Window,
        remember: Option<String>,
        on_end: impl Fn(usize, bool) + 'static,
    ) -> bool {
        // 표의 제목·버튼은 영어 키 그대로 두고 띄울 때 지역화한다.
        let titles: Vec<(String, bool)> = self
            .buttons
            .iter()
            .map(|&(title, destructive)| (tr(title), destructive))
            .collect();
        let buttons: Vec<AlertButton<'_>> = titles
            .iter()
            .map(|(title, destructive)| AlertButton {
                title,
                destructive: *destructive,
            })
            .collect();
        match remember {
            Some(remember) => macos::begin_alert_remembering(
                window,
                &tr(self.title),
                &self.message,
                &buttons,
                &remember,
                on_end,
            ),
            None => macos::begin_alert(
                window,
                &tr(self.title),
                &self.message,
                &buttons,
                move |index| on_end(index, false),
            ),
        }
    }
}

/// 폰 제거 확인. 순번 0 = Remove.
pub fn remove_phone(name: &str) -> Alert {
    Alert {
        title: "Remove this phone?",
        message: trf(
            "%@ will be disconnected and has to pair again to connect.",
            &[name],
        ),
        buttons: CONFIRM_REMOVE,
    }
}

/// 브라우저 제거 확인. 순번 0 = Remove.
pub fn remove_browser(name: &str) -> Alert {
    Alert {
        title: "Remove this browser?",
        message: trf(
            "%@ will be signed out and has to be approved again to connect.",
            &[name],
        ),
        buttons: CONFIRM_REMOVE,
    }
}

/// 인증서 회전 확인. 순번 0 = Rotate.
pub fn rotate_certificate() -> Alert {
    Alert {
        title: "Rotate the certificate?",
        message: tr(
            "Paired phones will have to scan the new pairing code before they can connect.",
        ),
        buttons: &[("Rotate", true), ("Cancel", false)],
    }
}

/// 테스트 알림 결과(OK 1버튼). 전송은 `push_alerts::send_test`.
pub fn test_alert_result(name: &str, sent: bool) -> Alert {
    if sent {
        Alert {
            title: "Test alert sent",
            message: trf("Check %@ for a BeamLink notification.", &[name]),
            buttons: OK,
        }
    } else {
        Alert {
            title: "Couldn't send the test alert",
            message: trf(
                "Open BeamLink on %@ and connect to this Mac once, then try again.",
                &[name],
            ),
            buttons: OK,
        }
    }
}

/// 오류 알럿(OK 1버튼). 닫으면 컨트롤러가 오류를 비운다(`host_controller::set_error`).
pub fn error(message: &str) -> Alert {
    Alert {
        title: "BeamLink",
        message: message.into(),
        buttons: OK,
    }
}

/// 페어링 승인. 순번 0 = Approve, 1 = Reject(destructive). 30초 만료는 `pairing` 모듈.
/*
 * 페어링 승인 문구
 *
 * 변경 전 정책 - 제목 "이 폰을 페어링할까요?", 본문 "본인 폰일 때만 승인".
 * 변경 후 정책 - 제목 "이 기기를 페어링할까요?", 본문 "본인 폰이나 Mac일 때만 승인". 페어링 요청에는 기기 종류가
 *   실려 오지 않아(이름·지문뿐) 폰·Mac 모두 맞는 중립 문구로 둔다.
 * 변경 이유 - 원격 머신(다른 Mac) 페어링이 생겨 VM 두 대 E2E(2026-12-12)에서 Mac 이 요청해도 "이 폰을"로 나왔다.
 * 영향 범위 - 모든 페어링 승인 알럿의 제목·본문(한·영). 버튼·30초 만료는 그대로.
 */
pub fn pair_request(device_name: &str) -> Alert {
    Alert {
        title: "Pair this device?",
        message: trf(
            "%@ wants to connect. Approve only if it is your phone or Mac: it will be able to see and control this Mac and use its terminal.\n\nWithout an answer in 30 seconds the request is declined.",
            &[device_name],
        ),
        buttons: &[("Approve", false), ("Reject", true)],
    }
}

/// 브라우저 승인. 순번 0 = Allow, 1 = Decline. 큐·만료는 `web_access`.
pub fn browser_request(browser_name: &str, address: &str, code: &str) -> Alert {
    Alert {
        title: "Allow this browser?",
        message: trf(
            "%@ at %@ wants to use BeamLink. The browser shows the code %@. Allow it only if the codes match: it will be able to see and type into your terminal sessions.",
            &[browser_name, address, &spaced_code(code)],
        ),
        buttons: &[("Allow", false), ("Decline", false)],
    }
}

// ── 워크스페이스 사이드바. Swift 원문이 없는 새 문구다. ──

/// AI 사용량 API 키를 지울지. 순번 0 = Remove.
pub fn remove_usage_key(label: &str) -> Alert {
    Alert {
        title: "Remove this API key?",
        message: trf(
            "%@ is deleted from this Mac. Usage for this provider stops until you add a key again.",
            &[label],
        ),
        buttons: CONFIRM_REMOVE,
    }
}

/// 프로젝트를 목록에서 뺄지. 순번 0 = Remove.
pub fn remove_project(name: &str) -> Alert {
    Alert {
        title: "Remove this project from the list?",
        message: trf(
            "“%@” leaves the sidebar. Its folder on disk stays as it is.",
            &[name],
        ),
        buttons: CONFIRM_REMOVE,
    }
}

/// 그룹을 지울지. 순번 0 = Delete. 안의 프로젝트는 미분류로 빠진다.
pub fn delete_group(name: &str, members: usize) -> Alert {
    let message = if members == 0 {
        trf(
            "The group “%@” is deleted. Projects and folders are not deleted.",
            &[name],
        )
    } else {
        trf(
            "The group “%@” is deleted and its %@ projects move to Ungrouped. Projects and folders are not deleted.",
            &[name, &members.to_string()],
        )
    };
    Alert {
        title: "Delete this group?",
        message,
        buttons: &[("Delete", true), ("Cancel", false)],
    }
}

/// 탭을 닫으면 어느 탭에도 안 남는 세션이 있을 때. 순번 0 = 세션 종료,
/// 1 = 탭만 닫기, 2 = 취소(Esc). 이름은 3개까지, 나머지는 개수로.
pub fn end_sessions(names: &[String]) -> Alert {
    let shown: Vec<&str> = names.iter().take(3).map(String::as_str).collect();
    let mut listed = shown.join(", ");
    if names.len() > 3 {
        listed = trf("%@ and %@ more", &[&listed, &(names.len() - 3).to_string()]);
    }
    Alert {
        title: "End the sessions too?",
        message: trf(
            "%@ will not be shown in any tab. End them, or keep them running in the background?",
            &[&listed],
        ),
        buttons: &[
            ("End Sessions", true),
            ("Close Tab Only", false),
            ("Cancel", false),
        ],
    }
}

/// Agents 섹션에서 세션을 끝낼지. 순번 0 = End. 그 터미널에서 돌던 것은 모두 끝난다.
pub fn end_terminal(name: &str) -> Alert {
    Alert {
        title: "End this terminal?",
        message: trf(
            "“%@” and everything running in it will stop. This cannot be undone.",
            &[name],
        ),
        buttons: &[("End", true), ("Cancel", false)],
    }
}

/// 내장 기능의 파괴적·바깥 발송 작업 확인. 본문은 그 기능이
/// 사용자 언어로 이미 만든 설명. 순번 0 = 이번만 허용, 1 = 항상 허용, 2 = 허용 안 함.
pub fn ext_action(summary: &str) -> Alert {
    Alert {
        title: "Allow this action?",
        message: summary.to_string(),
        buttons: &[
            ("Allow", false),
            ("Always Allow", false),
            ("Don't Allow", false),
        ],
    }
}

/// 워크트리를 지울지(현행 ProjectsSidebar.swift 58-79 문구). 순번 0 = 삭제(더러우면
/// "변경사항까지 삭제" — 강제 삭제).
pub fn remove_worktree(name: &str, dirty: bool) -> Alert {
    Alert {
        title: "Delete this worktree?",
        message: if dirty {
            trf(
                "%@ has uncommitted changes. The folder and the sessions in it will be cleaned up.",
                &[name],
            )
        } else {
            trf(
                "The %@ folder and the sessions in it will be cleaned up.",
                &[name],
            )
        },
        buttons: if dirty {
            &[("Delete With Changes", true), ("Cancel", false)]
        } else {
            &[("Delete", true), ("Cancel", false)]
        },
    }
}

/// 다시 읽었는데 새 저장소가 없을 때.
pub fn no_new_repositories(root: &str) -> Alert {
    Alert {
        title: "No new repositories found",
        message: trf("Every repository under %@ is already in the list.", &[root]),
        buttons: OK,
    }
}

/// 터미널 런타임을 다시 시작할지. 순번 0 = Restart.
pub fn restart_runtime() -> Alert {
    Alert {
        title: "Restart the terminal runtime?",
        message: tr(
            "Every terminal session on this Mac ends now: shells, agents, dev servers and SSH connections. Tabs and folders come back with fresh shells, and agents resume where they can.",
        ),
        buttons: &[("Restart", true), ("Cancel", false)],
    }
}

// ── 원격 머신(원격 머신 5단계). Swift 원문이 없는 새 문구다. ──

/// 원격 머신을 지울지. 순번 0 = Remove. 그 Mac 의 연결 토큰도 지운다.
pub fn remove_machine(name: &str) -> Alert {
    Alert {
        title: "Remove this machine?",
        message: trf(
            "“%@” leaves the sidebar and this Mac forgets its sign-in. Connecting again needs approval on that Mac.",
            &[name],
        ),
        buttons: CONFIRM_REMOVE,
    }
}

/// SSH Connection 을 지울지. 순번 0 = Remove.
pub fn remove_connection(name: &str) -> Alert {
    Alert {
        title: "Remove this connection?",
        message: trf(
            "“%@” leaves the sidebar. Nothing changes on the remote computer.",
            &[name],
        ),
        buttons: CONFIRM_REMOVE,
    }
}

/// 원격 머신 프로젝트를 그 Mac 목록에서 뺄지. 순번 0 = Remove.
pub fn remove_remote_project(name: &str) -> Alert {
    Alert {
        title: "Remove this project from the list?",
        message: trf(
            "“%@” leaves the project list on that Mac. Its folder and sessions stay as they are.",
            &[name],
        ),
        buttons: CONFIRM_REMOVE,
    }
}

/// 폰이 보낸 머신을 가져올지. 순번 0 = Import. 목록은 줄마다 이름.
pub fn import_machines(names: &[String]) -> Alert {
    Alert {
        title: "Import machines from your phone?",
        message: format!(
            "{}\n\n{}",
            trf(
                "%@ machines will be added. Only their address and fingerprint came from the phone, so each Mac has to approve this Mac once before it connects.",
                &[&names.len().to_string()],
            ),
            names.join("\n")
        ),
        buttons: &[("Import", false), ("Cancel", false)],
    }
}

/// 6자리 코드는 "123 456" 으로 띄운다. 그 밖은 그대로(Swift `spaced`, 글자 수 기준).
fn spaced_code(code: &str) -> String {
    let chars: Vec<char> = code.chars().collect();
    if chars.len() == 6 {
        format!(
            "{} {}",
            chars[..3].iter().collect::<String>(),
            chars[3..].iter().collect::<String>()
        )
    } else {
        code.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn six_digit_code_is_split_in_the_middle() {
        assert_eq!(spaced_code("123456"), "123 456");
        assert_eq!(spaced_code("12345"), "12345");
        assert_eq!(spaced_code("1234567"), "1234567");
        assert_eq!(spaced_code(""), "");
    }

    #[test]
    fn browser_request_shows_the_spaced_code() {
        let alert = browser_request("Safari", "100.64.0.2", "482913");
        assert!(alert.message.contains("shows the code 482 913. Allow"));
        assert_eq!(alert.buttons[0].0, "Allow");
    }

    #[test]
    fn destructive_buttons_match_the_swift_roles() {
        assert_eq!(remove_phone("Pixel").buttons, CONFIRM_REMOVE);
        assert_eq!(rotate_certificate().buttons[0], ("Rotate", true));
        assert_eq!(pair_request("Pixel").buttons[1], ("Reject", true));
        assert_eq!(
            test_alert_result("Pixel", false).title,
            "Couldn't send the test alert"
        );
        assert_eq!(error("boom").message, "boom");
        assert_eq!(remove_project("app").buttons, CONFIRM_REMOVE);
        assert_eq!(delete_group("Work", 0).buttons[0], ("Delete", true));
    }

    #[test]
    fn deleting_a_group_says_where_its_projects_go() {
        assert!(
            delete_group("Work", 3)
                .message
                .contains("its 3 projects move to Ungrouped")
        );
        assert!(!delete_group("Work", 0).message.contains("Ungrouped"));
    }
}
