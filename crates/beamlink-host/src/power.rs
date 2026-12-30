//! 디스플레이 전원·잠금(Swift `CLIStreamingSession` 의
//! `beginDisplayAssertion`·`endDisplayAssertion`·`lockScreenImmediate`·`sleepDisplays`,
//! `main.swift:2890-2959`).
//!
//! 규칙(보유는 하나만·id 0 은 없음·잠금/슬립 로그 이름과 필드)은 여기에 두고, 시스템 호출
//! (IOPMAssertion·`SACLockScreenImmediate`·`pmset displaysleepnow`)은 [`PowerBackend`] 뒤에 둔다.
//! macOS 구현은 [`crate::macos::MacPowerBackend`]. 언제 부르는지(START_VIDEO 뒤 보유·0.5초×6회
//! 깨우기·끊김에서 해제·폰이 끝낸 세션의 잠금/슬립)는 세션 코어가 정한다.

use crate::events::HostEvent;
use crate::seams::{DisplayPower, SharedEventSink, emit_shared};

/// assertion 이름(`main.swift:2897`).
pub const DISPLAY_ASSERTION_NAME: &str = "BeamLink remote session";
/// `IOPMAssertionDeclareUserActivity` 이름(`main.swift:2796,3810`).
pub const USER_ACTIVITY_NAME: &str = "BeamLink";
/// 화면을 끄는 명령(`main.swift:2946-2947`).
pub const PMSET_PATH: &str = "/usr/bin/pmset";
pub const PMSET_ARGS: [&str; 1] = ["displaysleepnow"];

/// 전원 관련 시스템 호출. 구현은 오래 막히면 안 된다.
pub trait PowerBackend: Send {
    /// `PreventUserIdleDisplaySleep` assertion 을 만든다. 실패면 `None`.
    fn create_display_assertion(&mut self) -> Option<u32>;
    fn release_assertion(&mut self, assertion_id: u32);
    /// `IOPMAssertionDeclareUserActivity("BeamLink", kIOPMUserActiveLocal, nil)`.
    fn declare_user_activity(&mut self);
    /// `SACLockScreenImmediate()` 의 반환값. 함수를 찾지 못하면 `None`.
    fn lock_screen_immediate(&mut self) -> Option<i32>;
    /// `pmset displaysleepnow` 를 띄운다(끝나길 기다리지 않는다). 실패면 오류 문구.
    fn spawn_display_sleep(&mut self) -> Result<(), String>;
}

/// [`DisplayPower`] 기본 구현.
pub struct DisplayPowerControl<B: PowerBackend> {
    backend: B,
    events: SharedEventSink,
    /// 보유 중인 assertion. 0 이면 없음(Swift `displayAssertionID == 0`).
    assertion_id: u32,
}

impl<B: PowerBackend> DisplayPowerControl<B> {
    pub fn new(backend: B, events: SharedEventSink) -> Self {
        Self {
            backend,
            events,
            assertion_id: 0,
        }
    }

    /// 보유 중인 assertion id(없으면 0).
    pub fn assertion_id(&self) -> u32 {
        self.assertion_id
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    fn log(&self, event: &'static str, fields: Vec<(&'static str, String)>) {
        emit_shared(&self.events, HostEvent::log(event, fields));
    }
}

impl<B: PowerBackend> DisplayPower for DisplayPowerControl<B> {
    fn declare_user_activity(&mut self) {
        self.backend.declare_user_activity();
    }

    fn begin_assertion(&mut self) {
        if self.assertion_id != 0 {
            return;
        }
        if let Some(id) = self.backend.create_display_assertion() {
            self.assertion_id = id;
        }
    }

    fn end_assertion(&mut self) {
        let id = std::mem::take(&mut self.assertion_id);
        if id != 0 {
            self.backend.release_assertion(id);
        }
    }

    fn lock_screen(&mut self) -> bool {
        match self.backend.lock_screen_immediate() {
            Some(status) => {
                self.log(
                    "beamlink_screen_locked",
                    vec![("status", status.to_string())],
                );
                status == 0
            }
            None => false,
        }
    }

    fn sleep_displays(&mut self, already_locked: bool) {
        match self.backend.spawn_display_sleep() {
            Ok(()) => self.log(
                "beamlink_display_slept",
                vec![
                    ("method", "displaysleepnow".into()),
                    (
                        "locked_separately",
                        if already_locked { "true" } else { "false" }.into(),
                    ),
                ],
            ),
            // Swift 는 실패 이름을 잠금 여부로 골랐다(`main.swift:2955`) — 이름 그대로.
            Err(message) => self.log(
                if already_locked {
                    "beamlink_display_sleep_failed"
                } else {
                    "beamlink_screen_lock_failed"
                },
                vec![("level", "warning".into()), ("message", message)],
            ),
        }
    }
}

/*
 * 변경 전 정책 - Swift 는 세션 객체가 사라질 때 보유 중인 assertion 을 놓지 않았다(프로세스가
 *   끝나면 커널이 거둔다).
 * 변경 후 정책 - 이 값이 사라질 때 남은 assertion 을 놓는다.
 * 변경 이유 - 리스너가 끝난 뒤에도 같은 프로세스가 화면 절전을 막고 있지 않게 한다.
 * 영향 범위 - 세션 정리 뒤 assertion 이 남아 있던 경우만(보통은 끊김 경로가 이미 놓았다).
 */
impl<B: PowerBackend> Drop for DisplayPowerControl<B> {
    fn drop(&mut self) {
        self.end_assertion();
    }
}
