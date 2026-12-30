//! 설정 화면이 읽고 쓰는 값.
//!
//! 키와 기본값은 Swift 앱과 같다 — 같은 UserDefaults 도메인을 이어 쓴다(이관 호환).

/// 리스너 기본 포트(Swift `BeamLinkTransportModule.defaultListenPort`).
pub const DEFAULT_LISTEN_PORT: u16 = 8484;
/// 웹 접근 기본 포트(Swift `WebAccessServer.defaultPort`).
pub const DEFAULT_WEB_PORT: u16 = 8485;

pub const DEFAULT_PORT_KEY: &str = "beamlink.defaultPort";
pub const DEBUG_LOGGING_KEY: &str = "beamlink.enableDebugLogging";
pub const MAX_LOG_ENTRIES_KEY: &str = "beamlink.maxLogEntries";
pub const VIDEO_MODE_KEY: &str = "beamlink.videoMode";
/// 저장값이 없을 때의 Host 초기 화질(Swift 기본 그대로). 화면 연결이 시작되면 폰 설정이 덮어쓴다.
pub const DEFAULT_VIDEO_MODE: &str = "720p30";
pub const CODEC_KEY: &str = "beamlink.preferredCodec";
pub const MOVE_WINDOWS_KEY: &str = "beamlink.moveWindowsToVirtualDisplay";
pub const KEEP_ALIVE_ON_QUIT_KEY: &str = "beamlink.terminalKeepAliveOnQuit";
pub const APP_LANGUAGE_KEY: &str = "beamlink.appLanguage";
pub const CLOSE_TAB_SESSIONS_KEY: &str = "workspace.closeTabSessions";
pub const OPEN_OTHER_DEVICE_SESSIONS_KEY: &str = "workspace.openOtherDeviceSessions";
pub const TERMINAL_FONT_KEY: &str = "workspace.terminalFontSize";
pub const EDITOR_FONT_KEY: &str = "workspace.editorFontSize";
pub const WEB_ENABLED_KEY: &str = "web.enabled";
pub const WEB_PORT_KEY: &str = "web.port";
pub const WEB_REACH_KEY: &str = "web.reach";

pub const DEFAULT_MAX_LOG_ENTRIES: i64 = 1000;
pub const DEFAULT_TERMINAL_FONT: f64 = 13.0;
pub const DEFAULT_EDITOR_FONT: f64 = 12.5;
pub const FONT_RANGE: (f64, f64) = (9.0, 24.0);

pub const PORT_ERROR: &str = "Enter a port between 1024 and 65535.";
pub const MAX_LOG_ERROR: &str = "Enter a value between 100 and 10000.";

/// Swift `HostController.isValidPort`: 1024~65535 정수.
pub fn parse_port(text: &str) -> Option<u16> {
    let value: i64 = text.trim().parse().ok()?;
    (1024..=65535).contains(&value).then_some(value as u16)
}

/// 최대 로그 수: 정수가 아니면 `None`(빨간 캡션), 정수면 100~10000 으로 클램프.
pub fn parse_max_log_entries(text: &str) -> Option<i64> {
    let value: i64 = text.trim().parse().ok()?;
    Some(value.clamp(100, 10_000))
}

/// 글꼴 스테퍼: 1pt 씩, 9~24 로 클램프.
pub fn step_font(size: f64, delta: f64) -> f64 {
    (size + delta).clamp(FONT_RANGE.0, FONT_RANGE.1)
}

/// `%g pt` 표기(13 → "13 pt", 12.5 → "12.5 pt").
pub fn font_label(size: f64) -> String {
    if size.fract() == 0.0 {
        format!("{} pt", size as i64)
    } else {
        format!("{size} pt")
    }
}

/// 선택지 하나: 저장값과 영어 원문 라벨.
pub type Choice = (&'static str, &'static str);

pub const LANGUAGES: [Choice; 3] = [
    ("system", "Follow system"),
    ("korean", "한국어"),
    ("english", "English"),
];
pub const CLOSE_TAB_POLICIES: [Choice; 3] = [
    ("ask", "Ask every time"),
    ("keep", "Keep sessions running"),
    ("end", "End sessions"),
];
pub const WEB_REACHES: [Choice; 2] = [
    ("thisMac", "This Mac only"),
    ("network", "Local network and Tailscale"),
];

/// 앱 언어가 다음 실행·번들 리소스에도 닿도록 쓰는 시스템 키(Swift `AppLanguage.persist`).
pub const APPLE_LANGUAGES_KEY: &str = "AppleLanguages";

/// `beamlink.appLanguage` 값 → AppleLanguages. `None` 이면 키를 지운다(system).
pub fn apple_languages(raw: &str) -> Option<&'static [&'static str]> {
    match raw {
        "korean" => Some(&["ko"]),
        "english" => Some(&["en"]),
        _ => None,
    }
}

/// 저장값의 라벨, 모르는 값이면 첫 번째(기본) 선택지 라벨.
pub fn label_of(choices: &[Choice], raw: &str, default: &str) -> &'static str {
    choices
        .iter()
        .find(|(value, _)| *value == raw)
        .or_else(|| choices.iter().find(|(value, _)| *value == default))
        .map_or("", |(_, label)| label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_boundaries() {
        assert_eq!(parse_port("1023"), None);
        assert_eq!(parse_port("1024"), Some(1024));
        assert_eq!(parse_port("65535"), Some(65535));
        assert_eq!(parse_port("65536"), None);
        assert_eq!(parse_port("abc"), None);
        assert_eq!(parse_port(""), None);
    }

    #[test]
    fn max_log_entries_clamps() {
        assert_eq!(parse_max_log_entries("99"), Some(100));
        assert_eq!(parse_max_log_entries("100"), Some(100));
        assert_eq!(parse_max_log_entries("10000"), Some(10_000));
        assert_eq!(parse_max_log_entries("10001"), Some(10_000));
        assert_eq!(parse_max_log_entries("x"), None);
    }

    #[test]
    fn font_step_and_label() {
        assert_eq!(step_font(24.0, 1.0), 24.0);
        assert_eq!(step_font(9.0, -1.0), 9.0);
        assert_eq!(step_font(12.5, 1.0), 13.5);
        assert_eq!(font_label(13.0), "13 pt");
        assert_eq!(font_label(12.5), "12.5 pt");
    }

    #[test]
    fn apple_languages_follow_app_language() {
        assert_eq!(apple_languages("korean"), Some(&["ko"][..]));
        assert_eq!(apple_languages("english"), Some(&["en"][..]));
        assert_eq!(apple_languages("system"), None);
    }

    #[test]
    fn unknown_raw_falls_back_to_default() {
        assert_eq!(
            label_of(&CLOSE_TAB_POLICIES, "bogus", "ask"),
            "Ask every time"
        );
        assert_eq!(label_of(&CLOSE_TAB_POLICIES, "end", "ask"), "End sessions");
    }
}
