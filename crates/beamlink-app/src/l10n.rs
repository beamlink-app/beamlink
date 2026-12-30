//! 메인 창·메뉴 지역화.
//!
//! - 카탈로그: Swift `Resources/ko.lproj/Localizable.strings` 의 바이트 사본(`resources/l10n/ko.strings`).
//!   키 = 영어 원문. en.lproj 는 102키 모두 키와 값이 같아(2026-12-02 확인) 영어는 키를 그대로 쓴다.
//! - 보충 카탈로그 `resources/l10n/ko-system.strings`: Swift 에서는 AppKit 이 채우는 표준 메뉴 문자열
//!   (Edit·Window·Help·Undo…). VM Swift ko 메뉴바 실측값. 원본 사본과 키가 겹치지 않는다(시험).
//! - 보충 카탈로그 `resources/l10n/ko-workspace.strings`: Rust 워크스페이스에서 새로
//!   생긴 문구(사이드바·Agents·상태바·설정 탭·팔레트·팁 등). Swift 에 같은 키가 있으면 그 번역을 쓰고 여기
//!   두지 않는다(시험). 코드가 `tr`·`trf` 로 띄우는 키와 표(단축키·팔레트·설정·팁…)는 모두 한국어가 있어야
//!   한다(시험 `every_shown_key_has_korean`).
//! - 언어: `beamlink.appLanguage` — korean/english 는 고정, system 은 `NSLocale.preferredLanguages`
//!   첫 항목이 `ko` 로 시작하면 한국어. Swift 는 system 에서 `Locale.autoupdatingCurrent` 를 뷰에
//!   주는데, 그 문자열 선택 규칙과 이 판정이 모든 경우 같은지는 [추정].
//! - 전환: 설정을 바꾸면 즉시(`set_language`) — 창을 다시 그리고 `Language` 전역 관찰자(메뉴)가 다시 만든다.
//! - 형식: `%@`·`%lld` 는 순서대로, `%n$@` 는 n 번째 인자, `%%` 는 `%`.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{App, Global};
use objc2_foundation::NSLocale;

use crate::launch::Preferences;
use crate::macos::UserDefaults;
use crate::settings;

const KO_STRINGS: &str = include_str!("../resources/l10n/ko.strings");
const KO_SYSTEM_STRINGS: &str = include_str!("../resources/l10n/ko-system.strings");
const KO_WORKSPACE_STRINGS: &str = include_str!("../resources/l10n/ko-workspace.strings");
/// 메인 창 문구 중 Swift 원본에도 번역이 없던 것(2026-12-07 사용자 보고로 추가).
const KO_MAIN_STRINGS: &str = include_str!("../resources/l10n/ko-main.strings");

static KOREAN: AtomicBool = AtomicBool::new(false);

/// 언어가 바뀔 때마다 새 값으로 설정되는 전역 — 메뉴처럼 다시 만들어야 하는 쪽이 관찰한다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Language {
    pub korean: bool,
}

impl Global for Language {}

pub(crate) fn catalog() -> &'static HashMap<String, String> {
    static TABLE: OnceLock<HashMap<String, String>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = parse_strings(KO_STRINGS);
        table.extend(parse_strings(KO_SYSTEM_STRINGS));
        table.extend(parse_strings(KO_WORKSPACE_STRINGS));
        table.extend(parse_strings(KO_MAIN_STRINGS));
        table
    })
}

/// 지금 화면 언어가 한국어인지.
pub fn is_korean() -> bool {
    KOREAN.load(Ordering::Relaxed)
}

/// 화면 문자열. 한국어면 카탈로그 값, 키가 없거나 영어면 키 그대로(Swift 시스템 폴백).
pub fn tr(key: &str) -> String {
    if is_korean()
        && let Some(value) = catalog().get(key)
    {
        return value.clone();
    }
    key.to_string()
}

/// 형식 인자가 있는 문자열(`tr` 뒤 치환).
pub fn trf(key: &str, args: &[&str]) -> String {
    format_args_into(&tr(key), args)
}

/// 저장값(`system`/`korean`/`english`) → 한국어 여부.
pub fn resolve(raw: &str) -> bool {
    match raw {
        "korean" => true,
        "english" => false,
        _ => system_prefers_korean(),
    }
}

fn system_prefers_korean() -> bool {
    NSLocale::preferredLanguages()
        .firstObject()
        .is_some_and(|first| first.to_string().starts_with("ko"))
}

/// 저장된 `beamlink.appLanguage`, 없거나 모르는 값이면 `system`(Swift `AppLanguage.current`).
fn stored_language() -> String {
    UserDefaults::standard()
        .string(settings::APP_LANGUAGE_KEY)
        .filter(|raw| settings::LANGUAGES.iter().any(|(value, _)| value == raw))
        .unwrap_or_else(|| "system".to_string())
}

/// 런치 때 한 번: 저장된 언어로 맞추고 `Language` 전역을 둔다.
pub fn init(cx: &mut App) {
    let korean = resolve(&stored_language());
    KOREAN.store(korean, Ordering::Relaxed);
    cx.set_global(Language { korean });
}

/// 설정에서 언어를 바꿨을 때: 즉시 적용. 저장·AppleLanguages 는 호출한 쪽이 한다.
pub fn set_language(raw: &str, cx: &mut App) {
    let korean = resolve(raw);
    KOREAN.store(korean, Ordering::Relaxed);
    cx.set_global(Language { korean });
    cx.refresh_windows();
}

/// `.strings` 한 파일 → 키·값. `"키" = "값";` 줄만 읽고 주석·빈 줄은 건너뛴다.
fn parse_strings(text: &str) -> HashMap<String, String> {
    let mut table = HashMap::new();
    let mut chars = text.chars().peekable();
    let mut pending_key: Option<String> = None;
    while let Some(c) = chars.next() {
        match c {
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut last = ' ';
                for c in chars.by_ref() {
                    if last == '*' && c == '/' {
                        break;
                    }
                    last = c;
                }
            }
            '/' if chars.peek() == Some(&'/') => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            '"' => {
                let mut s = String::new();
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => match chars.next() {
                            Some('n') => s.push('\n'),
                            Some('t') => s.push('\t'),
                            Some(other) => s.push(other),
                            None => {}
                        },
                        other => s.push(other),
                    }
                }
                match pending_key.take() {
                    None => pending_key = Some(s),
                    Some(key) => {
                        table.insert(key, s);
                    }
                }
            }
            _ => {}
        }
    }
    table
}

/// `%@`·`%lld`(차례), `%n$@`·`%n$lld`(위치), `%%`.
fn format_args_into(template: &str, args: &[&str]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut next = 0;
    let mut rest = template;
    while let Some(at) = rest.find('%') {
        out.push_str(&rest[..at]);
        let spec = &rest[at + 1..];
        if let Some(after) = spec.strip_prefix('%') {
            out.push('%');
            rest = after;
            continue;
        }
        let digits = spec.chars().take_while(char::is_ascii_digit).count();
        let (index, spec) = if digits > 0 && spec[digits..].starts_with('$') {
            (
                spec[..digits].parse::<usize>().ok().map(|n| n - 1),
                &spec[digits + 1..],
            )
        } else {
            (None, spec)
        };
        let consumed = if spec.starts_with('@') {
            1
        } else if spec.starts_with("lld") {
            3
        } else if spec.starts_with('d') {
            1
        } else {
            out.push('%');
            rest = &rest[at + 1..];
            continue;
        };
        let i = index.unwrap_or_else(|| {
            next += 1;
            next - 1
        });
        out.push_str(args.get(i).copied().unwrap_or(""));
        rest = &spec[consumed..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_has_every_swift_key() {
        // Swift ko.lproj 의 `"…" = "…";` 줄 수(이번 세션 grep: 247) + 보충 17.
        assert_eq!(parse_strings(KO_STRINGS).len(), 247);
        assert_eq!(parse_strings(KO_SYSTEM_STRINGS).len(), 17);
        // 워크스페이스 보충: 음성 입력 22개, 노트 실시간 전사 4개, 앱 안 폴더
        // 탐색기(beamlink-finder-mxo4ts34wgf) 10개, 브랜치 팝오버 불러오는 중 1개, 음성 입력
        // 녹음 오버레이 2개, 원격 터미널 화면 방식 5개, 런타임 다시
        // 시작 8개, 원격 머신별 출력 버퍼 2개, 기기가 없을 때의 Mac 연결 안내 2개가 더해졌다(SSH +
        // 단추 안내는 옛 문구를 바꿔 개수 그대로). 터미널에 파일 넣기(원격 머신으로 보내기) 4개. 변경 파일 팝오버 3개와
        // Claude CLI 사용량 안내 3개를 더하고 token 입력 이름 1개를 뺐다. 라이브 캔버스 41개.
        // 스티키 노트를 없애며 48개를 빼고 퀵 메모 11개를 더했다.
        assert_eq!(parse_strings(KO_WORKSPACE_STRINGS).len(), 657);
        assert_eq!(parse_strings(KO_MAIN_STRINGS).len(), 1);
        assert_eq!(catalog().len(), 247 + 17 + 657 + 1);
        assert_eq!(
            catalog()["Couldn't send the file"],
            "파일을 보내지 못했어요"
        );
        assert_eq!(catalog()["Mac Connection"], "Mac 연결");
        assert_eq!(catalog()["Host & Screen"], "호스트·화면 설정");
        assert_eq!(catalog()["Run agy login"], "agy login 을 실행하세요");
        assert_eq!(catalog()["Output buffer — %@"], "출력 버퍼 — %@");
        assert_eq!(catalog()["Restart…"], "다시 시작…");
        assert_eq!(catalog()["Screen frames"], "화면 프레임");
        assert_eq!(catalog()["Recording %@"], "녹음 중 %@");
        assert_eq!(catalog()["Add This Folder"], "이 폴더 추가");
        assert_eq!(
            catalog()["Couldn't start live transcription: %@"],
            "실시간 전사를 시작하지 못했어요: %@"
        );
        assert_eq!(catalog()["Voice Input"], "음성 입력");
        assert_eq!(catalog()["Test Connection"], "연결 시험");
        assert_eq!(
            catalog()["Add Machine or SSH Connection…"],
            "머신·SSH 연결 추가…"
        );
        assert_eq!(catalog()["Pair this device?"], "이 기기를 페어링할까요?");
        assert_eq!(catalog()["System"], "시스템 설정 따르기");
        assert_eq!(catalog()["Show menu bar icon"], "메뉴 막대에 아이콘 보기");
        assert_eq!(catalog()["Show BeamLink"], "BeamLink 보기");
        assert_eq!(catalog()["Listening :%lld"], "수신 중 :%lld");
        assert_eq!(catalog()["Open Workspace"], "워크스페이스 열기");
    }

    #[test]
    fn swift_localized_menu_titles_have_korean() {
        // Swift 가 Button/CommandMenu 로 직접 만드는 메뉴 제목(BeamLinkApp.swift:65-108, 473).
        for key in [
            "Check for Updates…",
            "Settings…",
            "Host",
            "Start Listener",
            "Stop Listener",
            "Open Workspace",
            "View",
            "Clear Log",
        ] {
            assert!(catalog().contains_key(key), "{key}");
        }
        // 표준 메뉴(보충 카탈로그). "Window" 는 번역되면 gpui 자동 지정이 빠지므로
        // menus::apply_menus 가 위치로 다시 지정한다.
        for key in [
            "Edit", "Window", "Help", "Undo", "Paste", "Close", "Services",
        ] {
            assert!(catalog().contains_key(key), "{key}");
        }
    }

    #[test]
    fn system_supplement_never_overrides_swift_copy() {
        let swift = parse_strings(KO_STRINGS);
        let system = parse_strings(KO_SYSTEM_STRINGS);
        for key in system.keys() {
            assert!(!swift.contains_key(key), "{key}");
        }
        let workspace = parse_strings(KO_WORKSPACE_STRINGS);
        for key in workspace.keys() {
            assert!(
                !swift.contains_key(key) && !system.contains_key(key),
                "{key} is already translated"
            );
        }
        for key in parse_strings(KO_MAIN_STRINGS).keys() {
            assert!(
                !swift.contains_key(key)
                    && !system.contains_key(key)
                    && !workspace.contains_key(key),
                "{key} is already translated"
            );
        }
    }

    /// 소스에서 `tr(…)`·`trf(…)` 호출 인자(괄호 짝) 안의 문자열 리터럴. 주석 줄은 건너뛴다.
    fn literal_keys(source: &str) -> Vec<String> {
        call_literals(source, &["tr(", "trf("])
    }

    /// 라벨을 `&'static str` 로 받아 안에서 `tr` 하는 도우미(메인 창·메뉴). 그 호출부 리터럴 중
    /// 화면 문구로 보이는 것(대문자로 시작하거나 빈칸이 있는 것 — id·설정 키는 소문자·점·대시).
    const LABEL_HELPERS: [&str; 11] = [
        "value_row(",
        "footer(",
        "metric(",
        "pairing_step(",
        "pairing_info(",
        "picker_row(",
        "toggle_row(",
        "font_row(",
        "field_row(",
        "small(",
        "row(",
    ];

    fn helper_keys(source: &str) -> Vec<String> {
        // 값 형식 문자열(`{:.0} MB` 등)은 라벨이 아니다.
        call_literals(source, &LABEL_HELPERS)
            .into_iter()
            .filter(|s| !s.contains('{'))
            .filter(|s| s.starts_with(|c: char| c.is_ascii_uppercase()) || s.contains(' '))
            .collect()
    }

    /// `calls` 중 하나로 시작하는 호출(앞이 식별자 글자가 아닌 곳)의 인자(괄호 짝) 안 문자열 리터럴.
    fn call_literals(source: &str, calls: &[&str]) -> Vec<String> {
        // 시험 블록(파일 끝의 `#[cfg(test)]` 부터)은 화면에 안 나온다.
        let source = source.split("#[cfg(test)]").next().unwrap_or(source);
        let code: String = source
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        let bytes = code.as_bytes();
        let mut keys = Vec::new();
        let mut i = 0;
        while i < bytes.len() {
            let call = calls
                .iter()
                .copied()
                .find(|p| bytes[i..].starts_with(p.as_bytes()))
                .filter(|_| {
                    i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_')
                });
            let Some(call) = call else {
                i += 1;
                continue;
            };
            // `fn tr(` 정의는 건너뛴다.
            if bytes[..i].ends_with(b"fn ") {
                i += call.len();
                continue;
            }
            let mut depth = 1;
            let mut j = i + call.len();
            while j < bytes.len() && depth > 0 {
                match bytes[j] {
                    b'(' => depth += 1,
                    b')' => depth -= 1,
                    b'"' => {
                        let mut s = Vec::new();
                        j += 1;
                        while j < bytes.len() && bytes[j] != b'"' {
                            if bytes[j] == b'\\' && j + 1 < bytes.len() {
                                j += 1;
                                s.push(match bytes[j] {
                                    b'n' => b'\n',
                                    b't' => b'\t',
                                    other => other,
                                });
                            } else {
                                s.push(bytes[j]);
                            }
                            j += 1;
                        }
                        keys.push(String::from_utf8_lossy(&s).into_owned());
                    }
                    _ => {}
                }
                j += 1;
            }
            i = j;
        }
        keys
    }

    fn sources(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                sources(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }

    /*
     * 화면 문구 한국어 빠짐 검사
     *
     * 변경 전 정책 - Rust 에서 새로 생긴 워크스페이스 문구는 한국어가 없어 한국어 화면에서도 영어로 나왔다.
     * 변경 후 정책 - 코드가 띄우는 모든 키(리터럴 + 상수 표)는 카탈로그에 한국어가 있어야 한다. 새 문구를
     *   넣고 번역을 빠뜨리면 이 시험이 실패한다.
     * 변경 이유 - 문구 이관을 한 번에 끝내고, 이후 단위에서 빠뜨리지 않게.
     * 영향 범위 - 앱 전체 `tr`·`trf` 키. 고유명사처럼 번역하지 않는 키는 `SAME` 에 이유와 함께 둔다.
     */
    #[test]
    fn every_shown_key_has_korean() {
        use crate::workspace;
        // 번역해도 같은 말: 언어 이름, 화질·코덱 기술 표기. (Swift 에도 번역이 없던 메인 창 문구는
        // 2026-12-07 부터 ko-main.strings 에서 번역한다.)
        const SAME: [&str; 7] = [
            "한국어",
            "English",
            "1080p · 30 fps",
            "1080p · 60 fps",
            "720p · 30 fps",
            "H.264 Annex-B",
            "HEVC Annex-B",
        ];
        let mut keys: Vec<String> = Vec::new();
        let mut files = Vec::new();
        sources(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut files,
        );
        for file in files {
            if file.ends_with("l10n.rs") {
                continue;
            }
            let source = std::fs::read_to_string(&file).unwrap();
            keys.extend(literal_keys(&source));
            keys.extend(helper_keys(&source));
        }
        let mut add = |k: &str| keys.push(k.to_string());
        for listening in [false, true] {
            add(crate::menu_model::HostStatus {
                listening,
                ..Default::default()
            }
            .toggle_title());
        }
        for choices in [&settings::LANGUAGES[..], &settings::WEB_REACHES] {
            for (_, label) in choices {
                add(label);
            }
        }
        for (feed, tried, connected) in [(true, false, false), (true, true, false)] {
            add(workspace::status_bar::runtime_label(feed, tried, connected).unwrap());
        }
        for c in workspace::palette::PaletteCommand::ALL {
            add(c.title());
        }
        for c in workspace::settings_tab::SettingsCategory::ALL {
            add(c.title());
        }
        for g in workspace::model::keymap::ShortcutGroup::ALL {
            add(g.title());
        }
        for s in workspace::model::keymap::Shortcut::all() {
            add(s.title_key().0);
        }
        for (_, name) in workspace::model::keymap::APP_KEYS {
            add(name);
        }
        for size in workspace::settings_tab::SIZES {
            add(workspace::settings_tab::size_label(size));
        }
        for style in [
            workspace::settings::CollapsedStyle::Icons,
            workspace::settings::CollapsedStyle::Hidden,
        ] {
            add(workspace::settings_tab::style_label(style));
        }
        for (_, label) in settings::CLOSE_TAB_POLICIES {
            add(label);
        }
        for name in workspace::project_sidebar::COLOR_NAMES {
            add(name);
        }
        for tip in workspace::model::tips::TIPS {
            add(tip);
        }
        use workspace::model::sessions::SessionStatus;
        for s in [
            SessionStatus::Blocked,
            SessionStatus::Working,
            SessionStatus::Idle,
            SessionStatus::Done,
            SessionStatus::Unknown,
        ] {
            add(s.label());
        }
        for g in workspace::model::agents::AgentGroup::ALL {
            add(g.label());
        }
        for alert in [
            crate::alerts::remove_project("x"),
            crate::alerts::delete_group("x", 0),
            crate::alerts::delete_group("x", 2),
            crate::alerts::end_sessions(&vec!["a".to_string(); 4]),
            crate::alerts::end_terminal("x"),
            crate::alerts::no_new_repositories("x"),
            crate::alerts::remove_machine("x"),
            crate::alerts::remove_connection("x"),
            crate::alerts::import_machines(&["x".to_string()]),
            crate::alerts::remove_remote_project("x"),
        ] {
            add(alert.title);
            for (button, _) in alert.buttons {
                add(button);
            }
        }
        keys.sort();
        keys.dedup();
        let missing: Vec<&String> = keys
            .iter()
            .filter(|k| !SAME.contains(&k.as_str()) && !catalog().contains_key(k.as_str()))
            .collect();
        assert!(
            missing.is_empty(),
            "{} keys without Korean:\n{}",
            missing.len(),
            missing
                .iter()
                .map(|k| format!("{k:?}"))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    #[test]
    fn catalog_matches_the_strings_shipped_in_the_bundle() {
        assert_eq!(
            include_str!("../resources/bundle/ko.lproj/Localizable.strings"),
            KO_STRINGS,
            "resources/l10n/ko.strings and resources/bundle/ko.lproj drifted apart"
        );
    }

    #[test]
    fn escapes_and_newlines_survive() {
        let value = &catalog()["%@ is requesting to connect.\n\nFingerprint: %@\n\nIf you do not decide within 30 seconds, the request will be automatically rejected."];
        assert!(value.starts_with("%@ 기기가 연결을 요청했습니다.\n\n지문: %@"));
    }

    fn arg_count(s: &str) -> usize {
        let t = s.replace("%%", "");
        t.matches("%@").count()
            + t.matches("%lld").count()
            + (1..=9).filter(|n| t.contains(&format!("%{n}$"))).count()
    }

    #[test]
    fn every_value_keeps_the_key_argument_count() {
        for (key, value) in catalog() {
            assert_eq!(arg_count(key), arg_count(value), "{key}");
        }
    }

    #[test]
    fn format_in_order_and_by_position() {
        assert_eq!(format_args_into("%lld개 항목", &["3"]), "3개 항목");
        assert_eq!(format_args_into("%@ at %@", &["a", "b"]), "a at b");
        assert_eq!(
            format_args_into("%1$@(%2$@)에서 코드 %3$@", &["Safari", "1.2.3.4", "123"]),
            "Safari(1.2.3.4)에서 코드 123"
        );
        assert_eq!(format_args_into("100%% %q", &[]), "100% %q");
    }

    #[test]
    fn parses_comments_and_escaped_quotes() {
        let t = parse_strings("/* c \"x\" */\n// \"y\" = \"z\";\n\"a \\\"b\\\"\" = \"c\\\\d\";\n");
        assert_eq!(t.len(), 1);
        assert_eq!(t["a \"b\""], "c\\d");
    }
}
