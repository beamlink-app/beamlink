//! gpui 키 → libghostty 키 입력. 순수 값이라 단위 시험으로 검사한다.
//!
//! - gpui `Keystroke.key`(물리 키의 ASCII 이름)를 ghostty 키로 옮긴다. 문자 키는 그 문자 그대로, 이름 있는
//!   키(enter·tab·방향키·F1…)는 표로. 수정키만 누른 것은 터미널에 보내지 않는다.
//! - Shift 는 키의 대문자 여부로도 알 수 있다(`shift` 가 false 인데 `A` 면 Shift 로 친다).
//! - 글자(`text`)는 `key_char` 를 쓴다 — 한글 입력소스에서도 물리 키(`key`)는 그대로라 이름·조합키가 맞는다.
//!   Cmd 와 함께면 `key_char` 가 없으므로 빈 글자(명령 키는 터미널이 아니다).
//! - Option 은 터미널에서 Alt 로 쓴다(인코더 옵션, [`super::mirror`]). 그래서 Option+글자도 글자를 보내되
//!   Alt 수정키로 표시해 ESC 접두어가 붙게 한다.

use ghostty_vt::ffi;

/// 인코더에 넘길 한 번의 키 입력.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyInput {
    pub key: ffi::GhosttyKey,
    pub mods: u16,
    pub text: String,
    /// Shift 로 글자가 바뀌는 키의 원래 코드포인트(Shift+1 → `1`).
    pub unshifted: Option<u32>,
    pub action: ffi::GhosttyKeyAction,
}

fn named(name: &str) -> Option<ffi::GhosttyKey> {
    let key = match name {
        "enter" | "return" => ffi::GhosttyKey_GHOSTTY_KEY_ENTER,
        "tab" => ffi::GhosttyKey_GHOSTTY_KEY_TAB,
        "space" => ffi::GhosttyKey_GHOSTTY_KEY_SPACE,
        "backspace" => ffi::GhosttyKey_GHOSTTY_KEY_BACKSPACE,
        "delete" => ffi::GhosttyKey_GHOSTTY_KEY_DELETE,
        "escape" | "esc" => ffi::GhosttyKey_GHOSTTY_KEY_ESCAPE,
        "home" => ffi::GhosttyKey_GHOSTTY_KEY_HOME,
        "end" => ffi::GhosttyKey_GHOSTTY_KEY_END,
        "pageup" | "page_up" => ffi::GhosttyKey_GHOSTTY_KEY_PAGE_UP,
        "pagedown" | "page_down" => ffi::GhosttyKey_GHOSTTY_KEY_PAGE_DOWN,
        "insert" => ffi::GhosttyKey_GHOSTTY_KEY_INSERT,
        "up" => ffi::GhosttyKey_GHOSTTY_KEY_ARROW_UP,
        "down" => ffi::GhosttyKey_GHOSTTY_KEY_ARROW_DOWN,
        "left" => ffi::GhosttyKey_GHOSTTY_KEY_ARROW_LEFT,
        "right" => ffi::GhosttyKey_GHOSTTY_KEY_ARROW_RIGHT,
        "backquote" | "`" => ffi::GhosttyKey_GHOSTTY_KEY_BACKQUOTE,
        "backslash" | "\\" => ffi::GhosttyKey_GHOSTTY_KEY_BACKSLASH,
        "bracketleft" | "[" => ffi::GhosttyKey_GHOSTTY_KEY_BRACKET_LEFT,
        "bracketright" | "]" => ffi::GhosttyKey_GHOSTTY_KEY_BRACKET_RIGHT,
        "comma" | "," => ffi::GhosttyKey_GHOSTTY_KEY_COMMA,
        "equal" | "=" => ffi::GhosttyKey_GHOSTTY_KEY_EQUAL,
        "minus" | "-" => ffi::GhosttyKey_GHOSTTY_KEY_MINUS,
        "period" | "." => ffi::GhosttyKey_GHOSTTY_KEY_PERIOD,
        "quote" | "'" => ffi::GhosttyKey_GHOSTTY_KEY_QUOTE,
        "semicolon" | ";" => ffi::GhosttyKey_GHOSTTY_KEY_SEMICOLON,
        "slash" | "/" => ffi::GhosttyKey_GHOSTTY_KEY_SLASH,
        "f1" => ffi::GhosttyKey_GHOSTTY_KEY_F1,
        "f2" => ffi::GhosttyKey_GHOSTTY_KEY_F2,
        "f3" => ffi::GhosttyKey_GHOSTTY_KEY_F3,
        "f4" => ffi::GhosttyKey_GHOSTTY_KEY_F4,
        "f5" => ffi::GhosttyKey_GHOSTTY_KEY_F5,
        "f6" => ffi::GhosttyKey_GHOSTTY_KEY_F6,
        "f7" => ffi::GhosttyKey_GHOSTTY_KEY_F7,
        "f8" => ffi::GhosttyKey_GHOSTTY_KEY_F8,
        "f9" => ffi::GhosttyKey_GHOSTTY_KEY_F9,
        "f10" => ffi::GhosttyKey_GHOSTTY_KEY_F10,
        "f11" => ffi::GhosttyKey_GHOSTTY_KEY_F11,
        "f12" => ffi::GhosttyKey_GHOSTTY_KEY_F12,
        "f13" => ffi::GhosttyKey_GHOSTTY_KEY_F13,
        "f14" => ffi::GhosttyKey_GHOSTTY_KEY_F14,
        "f15" => ffi::GhosttyKey_GHOSTTY_KEY_F15,
        "f16" => ffi::GhosttyKey_GHOSTTY_KEY_F16,
        "f17" => ffi::GhosttyKey_GHOSTTY_KEY_F17,
        "f18" => ffi::GhosttyKey_GHOSTTY_KEY_F18,
        "f19" => ffi::GhosttyKey_GHOSTTY_KEY_F19,
        "f20" => ffi::GhosttyKey_GHOSTTY_KEY_F20,
        _ => return None,
    };
    Some(key)
}

/// 글자 하나짜리 키(대소문자·숫자·기호).
fn character(text: &str) -> Option<ffi::GhosttyKey> {
    let mut chars = text.chars();
    let c = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    let key = match c.to_ascii_lowercase() {
        'a'..='z' => {
            let index = c.to_ascii_lowercase() as u8 - b'a';
            ffi::GhosttyKey_GHOSTTY_KEY_A + index as ffi::GhosttyKey
        }
        '0'..='9' => ffi::GhosttyKey_GHOSTTY_KEY_DIGIT_0 + (c as u8 - b'0') as ffi::GhosttyKey,
        '`' | '~' => ffi::GhosttyKey_GHOSTTY_KEY_BACKQUOTE,
        '\\' | '|' => ffi::GhosttyKey_GHOSTTY_KEY_BACKSLASH,
        '[' | '{' => ffi::GhosttyKey_GHOSTTY_KEY_BRACKET_LEFT,
        ']' | '}' => ffi::GhosttyKey_GHOSTTY_KEY_BRACKET_RIGHT,
        ',' | '<' => ffi::GhosttyKey_GHOSTTY_KEY_COMMA,
        '=' | '+' => ffi::GhosttyKey_GHOSTTY_KEY_EQUAL,
        '-' | '_' => ffi::GhosttyKey_GHOSTTY_KEY_MINUS,
        '.' | '>' => ffi::GhosttyKey_GHOSTTY_KEY_PERIOD,
        '\'' | '"' => ffi::GhosttyKey_GHOSTTY_KEY_QUOTE,
        ';' | ':' => ffi::GhosttyKey_GHOSTTY_KEY_SEMICOLON,
        '/' | '?' => ffi::GhosttyKey_GHOSTTY_KEY_SLASH,
        _ => return None,
    };
    Some(key)
}

/// Shift 없이 그 키가 내는 글자(Shift+1 → `1`).
fn unshifted_text(text: &str) -> Option<&'static str> {
    let c = text.chars().next()?;
    let pair = match c {
        '!' => "1",
        '@' => "2",
        '#' => "3",
        '$' => "4",
        '%' => "5",
        '^' => "6",
        '&' => "7",
        '*' => "8",
        '(' => "9",
        ')' => "0",
        '~' => "`",
        '|' => "\\",
        '{' => "[",
        '}' => "]",
        '<' => ",",
        '+' => "=",
        '_' => "-",
        '>' => ".",
        '"' => "'",
        ':' => ";",
        '?' => "/",
        _ => return None,
    };
    Some(pair)
}

/// 인코더에 글자로 실을 수 있는 텍스트인가(Swift `encodableText`): 글자 하나짜리 C0 제어 문자·DEL·
/// macOS 기능 키 사용자 영역(U+F700~F8FF)은 글자가 아니다.
fn encodable(text: &str) -> bool {
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if chars.next().is_some() {
        return true;
    }
    let value = u32::from(first);
    value >= 0x20 && value != 0x7F && !(0xF700..=0xF8FF).contains(&value)
}

/*
 * 키 입력의 글자 (사용자 보고 2026-12-07 "쉬프트 엔터 치면 개행돼야 하는데 안 된다")
 *
 * 변경 전 정책 - gpui 가 키에 붙인 글자를 그대로 인코더에 실었다. gpui 는 Enter 에 "\n"(Tab 에 "\t" 등)을
 *   붙이는데, ghostty 인코더는 글자가 있으면 Shift 를 '글자가 소비한 수정키'로 보고 지운다 — ⇧Enter 가
 *   kitty 키보드 모드에서도 그냥 CR 로 나가 TUI 입력창(Claude Code 등)에서 줄바꿈이 안 됐다.
 * 변경 후 정책 - Swift `encodableText` 처럼 글자 하나짜리 제어 문자·DEL·기능 키 영역은 글자로 싣지 않는다.
 *   Enter·Tab·Backspace 는 키 이름만으로 인코딩돼 수정키가 그대로 간다(kitty 모드면 ⇧Enter = CSI 13;2u).
 * 변경 이유 - Swift 판과 같은 바이트. 이식하며 이 거르기가 빠졌다.
 * 영향 범위 - 제어 글자가 붙어 오는 키(Enter·Tab·Backspace·Escape 등)의 인코딩. 수정키 없는 경우 바이트는
 *   같다(Enter = CR). 일반 글자·IME 경로는 그대로.
 */
/// 키 이름과 수정키를 ghostty 입력으로. 수정키만 눌렀거나 모르는 키면 None(터미널에 보내지 않는다).
pub fn input(
    key: &str,
    text: Option<&str>,
    modifiers: &gpui::Modifiers,
    repeat: bool,
) -> Option<KeyInput> {
    // Shift 로 대문자가 된 글자는 Shift 수정키로 친다.
    let literal = text.or_else(|| Some(key).filter(|k| k.chars().count() == 1));
    let typed = literal.filter(|t| encodable(t));
    let key_upper = key.chars().all(|c| !c.is_lowercase()) && key.chars().any(|c| c.is_uppercase());
    let typed_upper = typed
        .and_then(|t| t.chars().next())
        .is_some_and(|c| c.is_uppercase());
    let shift = modifiers.shift || key_upper || typed_upper;
    let ghostty_key = named(key)
        .or_else(|| character(&key.to_ascii_lowercase()))
        .or_else(|| match character(&key.to_ascii_uppercase()) {
            Some(base) => Some(base),
            None => character(literal.unwrap_or(key)),
        })?;
    // Cmd 가 붙은 것은 앱 명령이라 터미널 글자가 아니다(단축키 처리기가 먼저 받는다).
    let text = if modifiers.platform {
        String::new()
    } else {
        typed.unwrap_or("").to_string()
    };
    let mut mods = 0;
    if shift {
        mods |= u16::try_from(ffi::GHOSTTY_MODS_SHIFT).unwrap_or(1);
    }
    if modifiers.control {
        mods |= u16::try_from(ffi::GHOSTTY_MODS_CTRL).unwrap_or(2);
    }
    if modifiers.alt {
        mods |= u16::try_from(ffi::GHOSTTY_MODS_ALT).unwrap_or(4);
    }
    if modifiers.platform {
        mods |= u16::try_from(ffi::GHOSTTY_MODS_SUPER).unwrap_or(8);
    }
    Some(KeyInput {
        key: ghostty_key,
        mods,
        /* 수정키 없이 누른 글자(kitty 키 번호)
         * 변경 전 정책 - Shift 일 때만 넣었다. kitty 키보드 모드에서 인코더는 이 값으로 `CSI 번호;수정키 u` 를
         *   만드는데, 없으면 Ctrl+C 도 글자 'c' 만 나가 TUI(xita 등)가 Ctrl+C 를 받지 못했다.
         * 변경 후 정책 - Shift 가 없으면 키 이름이 ASCII 한 글자일 때 그 소문자를 넣는다(Ctrl+C = CSI 99;5u).
         *   기능 키(Enter·방향 등)는 이름이 여러 글자라 넣지 않는다. Shift 는 전과 같다.
         * 변경 이유 - 사용자 보고 2026-12-12: BeamLink 터미널에서 xita 의 Ctrl+C 두 번 종료가 안 됨(VM 에서 바이트
         *   확인: 보통 모드 0x03, kitty 모드 'c').
         * 영향 범위 - kitty 키보드 모드를 켠 프로그램에 가는 Ctrl·Alt+글자 키. 보통 모드 바이트는 그대로(0x03).
         */
        unshifted: if shift {
            unshifted_text(&text)
                .and_then(|base| base.chars().next())
                .map(u32::from)
        } else {
            let mut chars = key.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if c.is_ascii_graphic() => Some(u32::from(c.to_ascii_lowercase())),
                _ => None,
            }
        },
        text,
        action: if repeat {
            ffi::GhosttyKeyAction_GHOSTTY_KEY_ACTION_REPEAT
        } else {
            ffi::GhosttyKeyAction_GHOSTTY_KEY_ACTION_PRESS
        },
    })
}

/// 인코더가 아무것도 못 냈을 때 보낼 글자(Ctrl·Alt 가 없으면 글자를 그대로).
pub fn plain_text(input: &KeyInput) -> Option<&[u8]> {
    let plain_mods = u16::try_from(ffi::GHOSTTY_MODS_CTRL | ffi::GHOSTTY_MODS_ALT).unwrap_or(0);
    (!input.text.is_empty() && input.mods & plain_mods == 0).then_some(input.text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Modifiers;

    fn plain() -> Modifiers {
        Modifiers::default()
    }

    fn mods(control: bool, alt: bool, shift: bool) -> Modifiers {
        Modifiers {
            control,
            alt,
            shift,
            ..Modifiers::default()
        }
    }

    #[test]
    fn letters_digits_and_punctuation_map_by_name() {
        let a = input("a", Some("a"), &plain(), false).unwrap();
        assert_eq!(a.key, ffi::GhosttyKey_GHOSTTY_KEY_A);
        assert_eq!(a.mods, 0);
        assert_eq!(a.text, "a");
        assert_eq!(
            input("1", Some("1"), &plain(), false).unwrap().key,
            ffi::GhosttyKey_GHOSTTY_KEY_DIGIT_1
        );
        assert_eq!(
            input(";", Some(";"), &plain(), false).unwrap().key,
            ffi::GhosttyKey_GHOSTTY_KEY_SEMICOLON
        );
        assert_eq!(
            input("left", None, &plain(), false).unwrap().key,
            ffi::GhosttyKey_GHOSTTY_KEY_ARROW_LEFT
        );
        assert_eq!(
            input("f5", None, &plain(), false).unwrap().key,
            ffi::GhosttyKey_GHOSTTY_KEY_F5
        );
        assert!(input("shift", None, &mods(false, false, true), false).is_none());
    }

    #[test]
    fn shift_comes_from_the_modifier_or_the_character() {
        let upper = input("A", Some("A"), &plain(), false).unwrap();
        assert_ne!(upper.mods & 1, 0, "capital letter is Shift");
        assert_eq!(upper.text, "A");
        let bang = input("1", Some("!"), &mods(false, false, true), false).unwrap();
        assert_eq!(bang.key, ffi::GhosttyKey_GHOSTTY_KEY_DIGIT_1);
        assert_eq!(bang.unshifted, Some(u32::from(b'1')));
        let ctrl_c = input("c", Some("c"), &mods(true, false, false), false).unwrap();
        assert_ne!(ctrl_c.mods & 2, 0, "ctrl");
        assert_eq!(ctrl_c.text, "c");
    }

    #[test]
    fn command_keys_are_not_terminal_text_and_repeats_are_marked() {
        let cmd = input(
            "t",
            None,
            &Modifiers {
                platform: true,
                ..Modifiers::default()
            },
            false,
        )
        .unwrap();
        assert!(cmd.text.is_empty());
        assert_eq!(
            input("a", Some("a"), &plain(), true).unwrap().action,
            ffi::GhosttyKeyAction_GHOSTTY_KEY_ACTION_REPEAT
        );
    }

    #[test]
    fn korean_text_keeps_the_physical_key_and_plain_fallback_rule() {
        // 한글 입력소스: key 는 물리 키(d), 글자는 한글.
        let korean = input("d", Some("ㅇ"), &plain(), false).unwrap();
        assert_eq!(korean.key, ffi::GhosttyKey_GHOSTTY_KEY_D);
        assert_eq!(korean.text, "ㅇ");
        assert_eq!(plain_text(&korean), Some("ㅇ".as_bytes()));
        // Ctrl 이 있으면 인코더가 낸 것만 쓴다(글자 그대로 보내지 않는다).
        let ctrl = input("d", Some("ㅇ"), &mods(true, false, false), false).unwrap();
        assert!(plain_text(&ctrl).is_none());
    }
}
