//! 워크스페이스 팁: 언제 보일지와 어느 팁을 보일지. 그리기와 무관한 순수 값이다.
//!
//! - 실행 10분 뒤 처음, 그 뒤 2시간마다. 팁을 끄면 보이지 않고 2시간 뒤 다시 판단.
//! - 창이 비활성이거나 메뉴·대화상자·피커가 열려 있거나 팁이 이미 떠 있으면 60초 뒤 다시.
//! - 보인 팁은 30초 뒤 저절로 숨는다(포인터가 올라가 있는 동안은 멈춤 — 뷰 몫).
//! - 팁은 실행마다 다른 자리에서 시작해 차례로 돈다. 본 팁은 기억하지 않는다.
//! - 문구는 지금 앱에 있는 기능만 소개한다(영어 키, 띄울 때 지역화).

use std::time::Duration;

pub const FIRST_DELAY: Duration = Duration::from_secs(10 * 60);
pub const INTERVAL: Duration = Duration::from_secs(2 * 60 * 60);
pub const RETRY: Duration = Duration::from_secs(60);
pub const SHOW_FOR: Duration = Duration::from_secs(30);
/// 알림 토스트(성공·안내)가 떠 있는 시간.
pub const NOTICE_FOR: Duration = Duration::from_secs(3);

pub const TIPS: [&str; 10] = [
    "Press ⇧⌘P to open the command palette.",
    "The Agents section at the bottom of the sidebar shows which agents are working or waiting for your answer.",
    "Right-click an agent in the Agents section to give it your own name.",
    "Press ⌥⌘W to switch between this project's worktrees.",
    "Right-click a project in the sidebar to move it to a group or change its color.",
    "Drag a project onto a group header to move it into that group.",
    "Clicking a project row opens or closes its tab list. Click a tab row to switch to it.",
    "Use Rescan Repositories on a project to add the repositories inside it.",
    "Collapse the sidebar and use its search button to switch projects quickly.",
    "Sidebar search also matches branch names.",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TipDecision {
    /// 지금 보인다(다음은 2시간 뒤).
    Show,
    /// 지금은 안 된다(60초 뒤 다시).
    Retry,
    /// 꺼져 있다(2시간 뒤 다시 판단).
    Skip,
}

impl TipDecision {
    /// 다음 판단까지.
    pub fn next_check(self) -> Duration {
        match self {
            Self::Retry => RETRY,
            Self::Show | Self::Skip => INTERVAL,
        }
    }
}

/// 지금 팁을 보일지. `blocked` = 창 비활성·오버레이 열림·팁이 이미 떠 있음.
pub fn decide(visible: bool, blocked: bool) -> TipDecision {
    if !visible {
        TipDecision::Skip
    } else if blocked {
        TipDecision::Retry
    } else {
        TipDecision::Show
    }
}

/// 팁 순환: `seed` 자리에서 시작해 차례로.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TipRotation {
    next: usize,
}

impl TipRotation {
    pub fn new(seed: u64) -> Self {
        Self {
            next: (seed % TIPS.len() as u64) as usize,
        }
    }

    /// 이번에 보일 팁 순번(다음으로 넘긴다).
    pub fn take(&mut self) -> usize {
        let index = self.next;
        self.next = (self.next + 1) % TIPS.len();
        index
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decisions_and_their_next_checks() {
        assert_eq!(decide(false, false), TipDecision::Skip);
        assert_eq!(decide(false, true), TipDecision::Skip, "off wins");
        assert_eq!(decide(true, true), TipDecision::Retry);
        assert_eq!(decide(true, false), TipDecision::Show);
        assert_eq!(TipDecision::Retry.next_check(), Duration::from_secs(60));
        assert_eq!(TipDecision::Show.next_check(), Duration::from_secs(7200));
        assert_eq!(TipDecision::Skip.next_check(), Duration::from_secs(7200));
        assert_eq!(FIRST_DELAY, Duration::from_secs(600));
    }

    #[test]
    fn rotation_starts_at_the_seed_and_wraps() {
        let last = TIPS.len() - 1;
        let mut r = TipRotation::new(TIPS.len() as u64 * 3 + last as u64 - 1);
        assert_eq!(r.take(), last - 1);
        assert_eq!(r.take(), last);
        assert_eq!(r.take(), 0, "wraps");
        assert!(TIPS.iter().all(|t| !t.is_empty() && t.ends_with('.')));
    }
}
