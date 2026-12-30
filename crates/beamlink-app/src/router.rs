//! 설정 화면 사이 이동. 설정 탭이 이 값을 보고 분류를 바꾼다.

/// 다른 화면의 단추·링크가 가리키는 설정 화면.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MainSection {
    #[default]
    Overview,
    Devices,
    Logs,
    Settings,
}

/// 현재 화면. gpui 전역으로 둔다.
#[derive(Debug, Default)]
pub struct MainWindowRouter {
    pub section: MainSection,
}

impl gpui::Global for MainWindowRouter {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_at_the_overview() {
        assert_eq!(MainWindowRouter::default().section, MainSection::Overview);
    }
}
