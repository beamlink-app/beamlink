//! 런치 설정과 시작 순서.
//!
//! 값은 UserDefaults 에서 읽는다([`Preferences`]). 앱은 늘 워크스페이스 창을 연다. 옛 "시작할 때 열 창" 설정은 읽지
//! 않는다.

/// 리스너 자동 시작(기본 true).
pub const AUTOSTART_KEY: &str = "beamlink.autostart";

/// 설정 저장소 읽기(실제는 `NSUserDefaults.standardUserDefaults`).
pub trait Preferences {
    /// 문자열 값. 없거나 문자열이 아니면 `None`.
    fn string(&self, key: &str) -> Option<String>;
    /// 값이 있으면 그 Bool 해석, 없으면 `None`.
    fn bool(&self, key: &str) -> Option<bool>;
}

/// Swift `@AppStorage("beamlink.autostart") var autostart = true`.
pub fn autostart(preferences: &impl Preferences) -> bool {
    preferences.bool(AUTOSTART_KEY).unwrap_or(true)
}

/// 앱 시작 때 한 번 하는 일.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchStep {
    /// 메뉴바 아이템.
    InstallMenuBar,
    /// 창과 무관하게 런타임에 붙는다 — 폰이 workspace.meta·세션 이벤트를 받도록.
    StartHub,
    /// 워크스페이스 창을 연다.
    OpenWorkspace,
    /// 리스너 시작.
    StartListener,
    StartWebAccess,
    StartPushNotifier,
}

/*
 * 워크스페이스 메인 창 승격 (앱 실행 시 바로 워크스페이스 표시)
 * - 변경 전 정책: `launch.openWindow` 값에 따라 옛 메인 창(`Main`)·워크스페이스(`Workspace`)·창 없음(`None`) 중 하나를 열었다.
 * - 변경 후 정책: 앱 실행 시 항상 워크스페이스 창을 바로 연다. 맥 화면 연결·설정은
 *   워크스페이스 내부 설정 탭으로 통합한다.
 * - 변경 이유: 메뉴바 원격제어 중심에서 터미널 워크스페이스 중심 앱으로 전환하기 위해.
 * - 영향 범위: 콜드 런치 시작 계획(`launch_plan`).
 */
/*
 * 허브를 창보다 먼저
 * - 변경 전 정책: 워크스페이스 창을 연 뒤에 허브를 시작했다. 창은 열리면서 바로 한 번 그려지고 그때 허브를 찾는데, 아직
 *   없으므로 이 Mac 런타임에 따로 붙었다. 허브는 그 창을 끝까지 몰라 원격 머신 갱신(새 세션 답·화면 바뀜·스트림 실패)을
 *   모두 버렸다 — 원격 새 탭이 사이드바에만 생기고, 원격 터미널은 다른 이유로 다시 그려질 때만 새 글자가 보였다.
 * - 변경 후 정책: 허브를 먼저 시작하고 창을 연다. 창은 언제나 허브에 붙는다(런타임 연결도 하나).
 * - 변경 이유: 앱을 켜자마자 연 창에서도 원격 머신이 이 Mac 과 똑같이 반응하게.
 * - 영향 범위: 시작 순서. 창을 닫았다 다시 연 경우는 전부터 정상이었다.
 */
/// 앱 시작 순서: 메뉴바 설치 → 허브 → 워크스페이스 열기 → 리스너 자동 시작 → 웹 접근 → 푸시 알림.
pub fn launch_plan(preferences: &impl Preferences, is_listening: bool) -> Vec<LaunchStep> {
    let mut steps = vec![
        LaunchStep::InstallMenuBar,
        LaunchStep::StartHub,
        LaunchStep::OpenWorkspace,
    ];
    if autostart(preferences) && !is_listening {
        steps.push(LaunchStep::StartListener);
    }
    steps.extend([LaunchStep::StartWebAccess, LaunchStep::StartPushNotifier]);
    steps
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[derive(Default)]
    struct Stored {
        strings: HashMap<&'static str, &'static str>,
        bools: HashMap<&'static str, bool>,
    }

    impl Preferences for Stored {
        fn string(&self, key: &str) -> Option<String> {
            self.strings.get(key).map(|value| (*value).to_string())
        }
        fn bool(&self, key: &str) -> Option<bool> {
            self.bools.get(key).copied()
        }
    }

    fn with(strings: &[(&'static str, &'static str)], bools: &[(&'static str, bool)]) -> Stored {
        Stored {
            strings: strings.iter().copied().collect(),
            bools: bools.iter().copied().collect(),
        }
    }

    /// 옛 "시작할 때 열 창" 설정. 옛 버전에서 올라온 Mac 에는 값이 남아 있다.
    const LAUNCH_WINDOW_KEY: &str = "launch.openWindow";

    #[test]
    fn autostart_defaults_on() {
        assert!(autostart(&Stored::default()));
        assert!(!autostart(&with(&[], &[(AUTOSTART_KEY, false)])));
    }

    #[test]
    fn launch_plan_always_opens_workspace() {
        assert_eq!(
            launch_plan(&with(&[(LAUNCH_WINDOW_KEY, "main")], &[]), false),
            [
                LaunchStep::InstallMenuBar,
                LaunchStep::StartHub,
                LaunchStep::OpenWorkspace,
                LaunchStep::StartListener,
                LaunchStep::StartWebAccess,
                LaunchStep::StartPushNotifier,
            ]
        );
        assert_eq!(
            launch_plan(
                &with(&[(LAUNCH_WINDOW_KEY, "none")], &[(AUTOSTART_KEY, false)]),
                false
            ),
            [
                LaunchStep::InstallMenuBar,
                LaunchStep::StartHub,
                LaunchStep::OpenWorkspace,
                LaunchStep::StartWebAccess,
                LaunchStep::StartPushNotifier,
            ]
        );
        assert!(!launch_plan(&Stored::default(), true).contains(&LaunchStep::StartListener));
    }

    /// 창은 처음 그려질 때 허브에 붙는다 — 허브가 먼저 있어야 원격 머신 갱신이 창까지 온다.
    #[test]
    fn the_hub_starts_before_the_window_opens() {
        let plan = launch_plan(&Stored::default(), false);
        let at = |step: LaunchStep| plan.iter().position(|s| *s == step).unwrap();
        assert!(at(LaunchStep::StartHub) < at(LaunchStep::OpenWorkspace));
    }
}
