//! 메뉴바 엑스트라가 보여 주는 값: Host 상태 → 아이콘·첫 행 제목·토글 문구.
//!
//! Swift `MenuBarController.updateStatus` 와 같은 규칙이다. 관찰자는 발행된 새 값을 그대로 넘긴다 —
//! 컨트롤러를 다시 읽어 한 박자 늦던 Swift 이력을 되풀이하지 않는다.

/// Host 상태 중 메뉴바가 쓰는 세 값. 셸이 `HostState` 가 바뀔 때마다 [`HostStatus::from_state`] 로 채운다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HostStatus {
    pub listening: bool,
    pub port: u16,
    pub connected: bool,
}

impl gpui::Global for HostStatus {}

/// 아이콘 3상태.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusIcon {
    Idle,
    Listening,
    Connected,
}

impl StatusIcon {
    /// SF Symbol 이름.
    pub fn symbol_name(self) -> &'static str {
        match self {
            Self::Idle => "bolt.horizontal.circle",
            Self::Listening => "bolt.horizontal.circle.fill",
            Self::Connected => "display",
        }
    }

    /// 연결됨만 초록(systemGreen)으로 칠하고 나머지는 템플릿(메뉴바 라이트/다크 추종).
    pub fn tinted_green(self) -> bool {
        self == Self::Connected
    }

    pub fn accessibility_description(self) -> &'static str {
        match self {
            Self::Idle => "BeamLink — idle",
            Self::Listening => "BeamLink — listening",
            Self::Connected => "BeamLink — client connected",
        }
    }
}

impl HostStatus {
    /*
     * 메뉴바 상태를 실제 Host 상태에서 만든다
     *
     * 변경 전 정책 - `HostStatus` 는 시작 때 기본값(대기·리스너 꺼짐)으로 한 번 넣고 다시 채우지 않았다. 실제로
     *   수신·연결 중이어도 메뉴바·Host 메뉴는 늘 "대기 / Start Listener" 였고, 토글은 실제 상태로 동작해 "시작"을
     *   누르면 리스너가 꺼졌다.
     * 변경 후 정책 - `HostState` 의 수신 여부·포트·연결 여부(`connection_active`)에서 만든다. 셸이 `HostState` 가
     *   바뀔 때마다 이 값으로 다시 발행한다(같으면 발행하지 않음).
     * 변경 이유 - 메뉴 표시가 실제 상태와 어긋나 잘못 누르면 연결이 끊긴다(사용자 보고 2026-12-14).
     * 영향 범위 - 메뉴바 아이콘·첫 행·토글 제목, 앱 Host 메뉴 토글 제목. 리스너 동작은 그대로.
     */
    pub fn from_state(state: &crate::host_state::HostState) -> Self {
        Self {
            listening: state.is_listening,
            port: state.port,
            connected: state.connection_active,
        }
    }

    /// 수신하지 않으면 연결 여부와 상관없이 대기.
    pub fn icon(self) -> StatusIcon {
        match (self.listening, self.connected) {
            (true, true) => StatusIcon::Connected,
            (true, false) => StatusIcon::Listening,
            (false, _) => StatusIcon::Idle,
        }
    }

    /// 메뉴 첫 행(비활성 정보 행). 포트는 천 단위 구분 없는 정수(Swift `String(format: "%d")`).
    pub fn title(self) -> String {
        let state = match self.icon() {
            StatusIcon::Connected => format!("Connected :{}", self.port),
            StatusIcon::Listening => format!("Listening :{}", self.port),
            StatusIcon::Idle => crate::l10n::tr("Idle"),
        };
        format!("BeamLink — {state}")
    }

    /// 리스너 토글 항목 제목(메뉴바·Host 메뉴 공통).
    pub fn toggle_title(self) -> &'static str {
        if self.listening {
            "Stop Listener"
        } else {
            "Start Listener"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(listening: bool, connected: bool) -> HostStatus {
        HostStatus {
            listening,
            port: 18484,
            connected,
        }
    }

    #[test]
    fn three_icon_states() {
        assert_eq!(status(false, false).icon(), StatusIcon::Idle);
        assert_eq!(status(false, true).icon(), StatusIcon::Idle);
        assert_eq!(status(true, false).icon(), StatusIcon::Listening);
        assert_eq!(status(true, true).icon(), StatusIcon::Connected);
        assert!(StatusIcon::Connected.tinted_green());
        assert!(!StatusIcon::Listening.tinted_green());
        assert_eq!(
            StatusIcon::Listening.symbol_name(),
            "bolt.horizontal.circle.fill"
        );
    }

    #[test]
    fn title_uses_plain_port() {
        assert_eq!(status(true, true).title(), "BeamLink — Connected :18484");
        assert_eq!(status(true, false).title(), "BeamLink — Listening :18484");
        assert_eq!(status(false, true).title(), "BeamLink — Idle");
        assert_eq!(HostStatus::default().title(), "BeamLink — Idle");
    }

    #[test]
    fn toggle_follows_listening() {
        assert_eq!(status(true, false).toggle_title(), "Stop Listener");
        assert_eq!(status(false, false).toggle_title(), "Start Listener");
    }

    /// 메뉴 표시값은 실제 Host 상태(수신·포트·연결)를 따른다.
    #[test]
    fn status_follows_host_state() {
        let mut state = crate::host_state::HostState::new("mac".into(), 8484);
        assert_eq!(
            HostStatus::from_state(&state).toggle_title(),
            "Start Listener"
        );
        state.is_listening = true;
        let listening = HostStatus::from_state(&state);
        assert_eq!(listening.toggle_title(), "Stop Listener");
        assert_eq!(listening.title(), "BeamLink — Listening :8484");
        state.connection_active = true;
        assert_eq!(HostStatus::from_state(&state).icon(), StatusIcon::Connected);
    }
}
