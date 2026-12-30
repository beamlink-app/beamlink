//! IME 조합. 순수 값이라 단위 시험으로 검사한다.
//!
//! 현행 Swift `GhosttyTerminalView.keyDown` 결정 트리를 gpui 순서(키 바인딩 → 키 리스너 → IME,
//! 조합 중이거나 출력 글자가 없는 키는 IME 먼저)로 옮긴다:
//! 1. 조합 중이 아니고 조합할 수 있는 글자 키(Ctrl·Option·⌘ 없음, 제어 문자·기능 키 아님)는 키 리스너가
//!    보내지 않고 IME 로 넘긴다 → `insertText` 면 그 글자를 보내고, `setMarkedText` 면 조합 표시만.
//! 2. 그 밖의 키(Enter·방향·Ctrl/Option 조합)는 키 리스너가 바로 인코딩해 보낸다. 조합 중이면 gpui 가
//!    IME 를 먼저 거치게 해서, 확정 글자가 먼저 나가고 명령 키(`doCommandBySelector`)가 이어서 온다.
//! 3. 조합만 고친 키(자모 지우기)는 IME 가 `setMarkedText` 만 불러 아무것도 보내지 않는다.
//! 4. 포커스를 잃으면 조합 중 글자를 확정해 보낸다(페인).
//! 5. 조합 중 글자는 커서 자리에 밑줄과 함께 그린다(동아시아 와이드는 2칸).

use gpui::Modifiers;

use super::frame::{CellWidth, Line, Placed, Style};

/// 조합할 수 있는 글자 키인가(현행 `isComposableText`): Ctrl·Option·⌘ 없이, 첫 글자가 제어 문자·DEL·
/// macOS 기능 키 사용자 영역(U+F700~F8FF)이 아닌 글자.
pub fn is_composable(key_char: Option<&str>, modifiers: &Modifiers) -> bool {
    if modifiers.control || modifiers.alt || modifiers.platform {
        return false;
    }
    let Some(first) = key_char.and_then(|text| text.chars().next()) else {
        return false;
    };
    let value = u32::from(first);
    value >= 0x20 && value != 0x7F && !(0xF700..=0xF8FF).contains(&value)
}

/// 조합 글자 하나의 표시 폭(현행 `cellSpan` 표 그대로 — 동아시아 와이드·이모지는 2칸).
pub fn cell_span(character: char) -> u16 {
    match u32::from(character) {
        0x1100..=0x115F
        | 0x2E80..=0x303E
        | 0x3041..=0x33FF
        | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF
        | 0xA000..=0xA4CF
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x1F300..=0x1F64F
        | 0x1F900..=0x1F9FF
        | 0x20000..=0x3FFFD => 2,
        _ => 1,
    }
}

/// 글자들이 차지하는 칸 수(제어 문자는 0).
pub fn text_span(text: &str) -> u16 {
    text.chars()
        .filter(|c| !c.is_control())
        .map(cell_span)
        .fold(0u16, u16::saturating_add)
}

/*
 * 원격 페인: 에코를 기다리는 확정 글자만큼 조합 글자를 민다 (2026-12-16)
 *
 * 변경 전 정책 - 조합 글자는 늘 미러 커서 자리에 그렸다. 원격 터미널은 방금 확정한 글자의 에코가 와야 커서가
 *   움직이므로, 그 사이 다음 조합 글자가 확정 글자 자리에 겹쳐 그려져 "마지막 글자가 안 보이는" 것처럼 보였다.
 * 변경 후 정책 - 보냈지만 아직 화면에 오지 않은 확정 글자의 칸 수(`pending`)를 기억해, 그때의 커서(`sent`)에서
 *   지금 커서가 같은 줄에서 앞으로 간 만큼 빼고 남은 칸만큼 조합 글자를 오른쪽으로 민다. 줄이 바뀌면 0.
 * 변경 이유 - 에코가 늦는 원격에서도 조합 중인 글자가 제자리에 보이게.
 * 영향 범위 - 원격 페인의 조합 글자 위치만(페인이 만료·적용을 정한다).
 */
/// 남은 밀기 칸 수: 보낼 때 커서 `sent`(열, 행)에서 지금 커서 `now` 가 같은 줄에서 나아간 만큼 뺀다.
pub fn unechoed_columns(pending: u16, sent: (u16, u16), now: (u16, u16)) -> u16 {
    if now.1 != sent.1 || now.0 < sent.0 {
        return 0;
    }
    pending.saturating_sub(now.0 - sent.0)
}

/// 조합 글자를 `column` 부터 놓은 줄과 글자 자리, 그리고 차지한 칸 수.
pub fn composition_line(text: &str, column: u16) -> (Line, Vec<Placed>, u16) {
    let mut line = Line::default();
    let mut placed = Vec::new();
    let mut at = column;
    let mut buffer = [0u8; 4];
    for character in text.chars() {
        let span = cell_span(character);
        line.push(
            character.encode_utf8(&mut buffer),
            if span == 2 {
                CellWidth::Wide
            } else {
                CellWidth::Narrow
            },
            Style::default(),
        );
        let (start, end) = line
            .cells
            .last()
            .map_or((0, 0), |cell| (cell.start, cell.end));
        placed.push(Placed {
            start,
            end,
            column: at,
            span,
        });
        at = at.saturating_add(span);
    }
    (line, placed, at - column)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(control: bool, alt: bool, platform: bool, shift: bool) -> Modifiers {
        Modifiers {
            control,
            alt,
            platform,
            shift,
            ..Modifiers::default()
        }
    }

    #[test]
    fn only_plain_printable_keys_go_to_the_ime() {
        let plain = with(false, false, false, false);
        assert!(is_composable(Some("a"), &plain));
        assert!(is_composable(Some("ㅎ"), &plain));
        assert!(is_composable(Some(" "), &plain));
        assert!(
            is_composable(Some("A"), &with(false, false, false, true)),
            "Shift 는 글자"
        );
        assert!(!is_composable(Some("c"), &with(true, false, false, false)));
        assert!(!is_composable(Some("å"), &with(false, true, false, false)));
        assert!(!is_composable(Some("t"), &with(false, false, true, false)));
        assert!(!is_composable(Some("\r"), &plain), "Enter");
        assert!(!is_composable(Some("\u{7f}"), &plain), "DEL");
        assert!(
            !is_composable(Some("\u{f700}"), &plain),
            "방향키 사용자 영역"
        );
        assert!(!is_composable(None, &plain), "글자 없는 키");
    }

    /// 원격 에코 대기: 확정 글자 칸만큼 밀고, 커서가 같은 줄에서 나아간 만큼 줄이고, 줄이 바뀌면 0.
    #[test]
    fn unechoed_text_shifts_the_composition_until_the_echo() {
        assert_eq!(text_span("안"), 2);
        assert_eq!(text_span("a한\n"), 3);
        assert_eq!(unechoed_columns(2, (5, 3), (5, 3)), 2, "no echo yet");
        assert_eq!(
            unechoed_columns(4, (5, 3), (7, 3)),
            2,
            "first syllable echoed"
        );
        assert_eq!(unechoed_columns(2, (5, 3), (9, 3)), 0, "echo caught up");
        assert_eq!(unechoed_columns(2, (5, 3), (0, 4)), 0, "new line");
        assert_eq!(unechoed_columns(2, (5, 3), (3, 3)), 0, "cursor went back");
    }

    #[test]
    fn wide_composition_takes_two_cells() {
        assert_eq!(cell_span('한'), 2);
        assert_eq!(cell_span('ㅎ'), 2);
        assert_eq!(cell_span('\u{3042}'), 2, "히라가나");
        assert_eq!(cell_span('a'), 1);
        let (line, placed, width) = composition_line("한a", 5);
        assert_eq!(width, 3);
        assert_eq!(line.text, "한a");
        assert_eq!(
            placed
                .iter()
                .map(|p| (p.column, p.span))
                .collect::<Vec<_>>(),
            vec![(5, 2), (7, 1)]
        );
        assert_eq!(line.text_of(&line.cells[0]), "한");
    }
}
