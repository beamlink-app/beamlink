//! 워크스페이스 창 수에 따른 활성화 정책.
//!
//! 메뉴바 앱이라 평소는 accessory(Dock·앱 메뉴 없음)다. 워크스페이스 창이 하나라도 열려 있으면
//! regular 로 바꿔 Dock 아이콘과 앱 메뉴를 보이고, 마지막 창이 닫히면 accessory 로 돌아간다.

/// 창을 열 때 할 일.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OnOpen {
    /// regular 로 바꾸고 Dock 타일에 아이콘을 다시 넣는다(매번).
    pub become_regular: bool,
    /// 앱을 앞으로. `BEAMLINK_WORKSPACE_DEV_DIR` 가 있으면(개발 하네스) 키 입력을 뺏지 않게 생략.
    pub activate: bool,
}

/// 열린 워크스페이스 창 수.
#[derive(Debug, Default)]
pub struct WorkspacePolicy {
    open_windows: usize,
}

impl WorkspacePolicy {
    pub fn opened(&mut self, dev_harness: bool) -> OnOpen {
        self.open_windows += 1;
        OnOpen {
            become_regular: true,
            activate: !dev_harness,
        }
    }

    /// 창 하나가 닫혔다. accessory 로 돌아가야 하면 true.
    pub fn closed(&mut self) -> bool {
        self.open_windows = self.open_windows.saturating_sub(1);
        self.open_windows == 0
    }

    #[cfg(test)]
    pub fn open_windows(&self) -> usize {
        self.open_windows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accessory_only_after_the_last_window() {
        let mut policy = WorkspacePolicy::default();
        assert_eq!(
            policy.opened(false),
            OnOpen {
                become_regular: true,
                activate: true
            }
        );
        assert_eq!(
            policy.opened(true),
            OnOpen {
                become_regular: true,
                activate: false
            }
        );
        assert!(!policy.closed());
        assert!(policy.closed());
        // A stray close never underflows.
        assert!(policy.closed());
        assert_eq!(policy.open_windows(), 0);
    }
}
