//! 마우스·휠·링크 판정. 순수 값이라 단위 시험으로 검사한다.
//!
//! 현행 Swift `GhosttyTerminalView` 규칙:
//! - 프로그램이 마우스 트래킹을 켰으면 왼쪽 버튼 누름·끌기·놓기를 보고한다. Shift·Option 을 누르고 있으면
//!   보고하지 않는다(선택용). 오른쪽·가운데 버튼은 보고하지 않는다(현행이 받지 않는다).
//! - 버튼을 누르지 않은 움직임은 트래킹 중이면 늘 보고한다(어느 움직임을 실제로 보낼지는 인코더가 모드로).
//! - 휠: 정밀 델타(트랙패드)는 칸 높이로 나눠 행으로, 소수는 다음 번에 이어 더한다. 0 행이면 아무것도.
//!   트래킹 중 = 버튼 4(위)/5(아래) 누름을 최대 20번, 대체 화면 = 방향키 위/아래를 최대 20번,
//!   그 밖 = 스크롤백 스크롤(제한 없음).
//! - ⌘클릭은 그 칸의 OSC 8 링크를 연다. 그대로 URL 이 안 되면 퍼센트 인코딩해서 다시 본다.

use ghostty_vt::ffi;
use gpui::Modifiers;

/// 휠 한 번에 보낼 버튼·방향키 최대 수.
pub const WHEEL_MAX: u32 = 20;

/// 인코더에 넘길 마우스 사건 하나. 위치는 격자 왼쪽 위부터의 pt(인코더가 칸 크기로 바꾼다).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MouseInput {
    pub action: ffi::GhosttyMouseAction,
    pub button: Option<ffi::GhosttyMouseButton>,
    pub mods: u16,
    pub x: f32,
    pub y: f32,
}

/// gpui 수정키 → ghostty 수정키(Shift·Ctrl·Alt·Super).
pub fn mods(modifiers: &Modifiers) -> u16 {
    let mut mods = 0u32;
    if modifiers.shift {
        mods |= ffi::GHOSTTY_MODS_SHIFT;
    }
    if modifiers.control {
        mods |= ffi::GHOSTTY_MODS_CTRL;
    }
    if modifiers.alt {
        mods |= ffi::GHOSTTY_MODS_ALT;
    }
    if modifiers.platform {
        mods |= ffi::GHOSTTY_MODS_SUPER;
    }
    u16::try_from(mods).unwrap_or(0)
}

/// 버튼 사건을 프로그램에 보고하나(트래킹 중이고 Shift·Option 이 없을 때 — 있으면 선택).
pub fn reports_mouse(tracking: bool, modifiers: &Modifiers) -> bool {
    tracking && !modifiers.shift && !modifiers.alt
}

/// 휠·트랙패드 델타를 행으로(소수 잔여 누적).
#[derive(Debug, Default)]
pub struct Wheel {
    remainder: f32,
}

impl Wheel {
    /// 이번에 움직일 행 수(+ = 위로). `precise` 면 델타가 pt 라 칸 높이로 나눈다.
    pub fn rows(&mut self, delta_y: f32, precise: bool, cell_height: f32) -> i32 {
        let delta = if precise {
            delta_y / cell_height.max(1.0)
        } else {
            delta_y
        };
        if !delta.is_finite() {
            return 0;
        }
        self.remainder += delta;
        let steps = self.remainder.trunc();
        if steps == 0.0 {
            return 0;
        }
        self.remainder -= steps;
        steps.clamp(i32::MIN as f32, i32::MAX as f32) as i32
    }
}

/// 휠 3분기 결과.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WheelRoute {
    /// 트래킹 중: 휠 버튼 누름을 `count` 번.
    Buttons {
        button: ffi::GhosttyMouseButton,
        count: u32,
    },
    /// 대체 화면(less·man·vim 등, 트래킹 없음): 방향키를 `count` 번.
    Arrows { key: ffi::GhosttyKey, count: u32 },
    /// 기본: 스크롤백을 이만큼(− = 위로 — 현행 `scrollViewport(delta: -steps)`).
    Scrollback(i32),
}

pub fn route(steps: i32, tracking: bool, alternate: bool) -> Option<WheelRoute> {
    if steps == 0 {
        return None;
    }
    let count = steps.unsigned_abs().min(WHEEL_MAX);
    let up = steps > 0;
    Some(if tracking {
        WheelRoute::Buttons {
            button: if up {
                ffi::GhosttyMouseButton_GHOSTTY_MOUSE_BUTTON_FOUR
            } else {
                ffi::GhosttyMouseButton_GHOSTTY_MOUSE_BUTTON_FIVE
            },
            count,
        }
    } else if alternate {
        WheelRoute::Arrows {
            key: if up {
                ffi::GhosttyKey_GHOSTTY_KEY_ARROW_UP
            } else {
                ffi::GhosttyKey_GHOSTTY_KEY_ARROW_DOWN
            },
            count,
        }
    } else {
        WheelRoute::Scrollback(-steps)
    })
}

/// 격자 안 위치(pt) → 칸. 격자 밖은 가장자리 칸으로(현행 `cell(at:)`).
pub fn cell_at(x: f32, y: f32, cell: (f32, f32), grid: (u16, u16)) -> (u16, u16) {
    let column = (x / cell.0.max(1.0)).floor();
    let row = (y / cell.1.max(1.0)).floor();
    let clamp = |v: f32, count: u16| v.clamp(0.0, f32::from(count.saturating_sub(1))) as u16;
    (clamp(column, grid.0), clamp(row, grid.1))
}

/// OSC 8 링크를 열 URL. 그대로 쓸 수 있으면 그대로, 아니면 쿼리 허용 문자 밖을 퍼센트 인코딩
/// (현행 `URL(string:) ?? addingPercentEncoding(.urlQueryAllowed)`). 빈 링크는 없음.
pub fn link_url(uri: &str) -> Option<String> {
    if uri.is_empty() {
        return None;
    }
    if uri.bytes().all(url_safe) {
        return Some(uri.to_string());
    }
    let mut encoded = String::with_capacity(uri.len() * 3);
    for byte in uri.bytes() {
        if query_allowed(byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    Some(encoded)
}

/// URL 에 그대로 둘 수 있는 바이트(RFC 3986 예약·비예약 문자와 `%`).
fn url_safe(byte: u8) -> bool {
    query_allowed(byte) || matches!(byte, b'%' | b'#' | b'[' | b']')
}

/// Foundation `urlQueryAllowed` 와 같은 집합.
fn query_allowed(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'-' | b'.'
                | b'_'
                | b'~'
                | b'!'
                | b'$'
                | b'&'
                | b'\''
                | b'('
                | b')'
                | b'*'
                | b'+'
                | b','
                | b';'
                | b'='
                | b':'
                | b'@'
                | b'/'
                | b'?'
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(shift: bool, alt: bool, control: bool) -> Modifiers {
        Modifiers {
            shift,
            alt,
            control,
            ..Modifiers::default()
        }
    }

    #[test]
    fn shift_or_option_selects_instead_of_reporting() {
        assert!(reports_mouse(true, &with(false, false, false)));
        assert!(
            reports_mouse(true, &with(false, false, true)),
            "ctrl 은 보고"
        );
        assert!(!reports_mouse(true, &with(true, false, false)));
        assert!(!reports_mouse(true, &with(false, true, false)));
        assert!(!reports_mouse(false, &with(false, false, false)));
        assert_eq!(mods(&with(true, true, true)), 1 | 2 | 4);
    }

    #[test]
    fn trackpad_points_become_rows_and_keep_the_remainder() {
        let mut wheel = Wheel::default();
        // 칸 높이 16pt: 10pt 는 아직 0행, 다음 10pt 와 합쳐 1행(남은 4pt 는 이어진다).
        assert_eq!(wheel.rows(10.0, true, 16.0), 0);
        assert_eq!(wheel.rows(10.0, true, 16.0), 1);
        assert_eq!(wheel.rows(12.0, true, 16.0), 1);
        // 마우스 휠은 행 그대로, 0 쪽으로 자른다.
        let mut wheel = Wheel::default();
        assert_eq!(wheel.rows(-2.5, false, 16.0), -2);
        assert_eq!(wheel.rows(-0.5, false, 16.0), -1);
        assert_eq!(wheel.rows(f32::NAN, false, 16.0), 0);
    }

    #[test]
    fn wheel_goes_to_buttons_arrows_or_scrollback() {
        assert_eq!(route(0, true, true), None);
        assert_eq!(
            route(3, true, true),
            Some(WheelRoute::Buttons {
                button: ffi::GhosttyMouseButton_GHOSTTY_MOUSE_BUTTON_FOUR,
                count: 3
            })
        );
        assert_eq!(
            route(-50, true, false),
            Some(WheelRoute::Buttons {
                button: ffi::GhosttyMouseButton_GHOSTTY_MOUSE_BUTTON_FIVE,
                count: WHEEL_MAX
            })
        );
        assert_eq!(
            route(2, false, true),
            Some(WheelRoute::Arrows {
                key: ffi::GhosttyKey_GHOSTTY_KEY_ARROW_UP,
                count: 2
            })
        );
        // 스크롤백은 제한 없이, 위로(+) 휠은 뷰포트를 위로(−).
        assert_eq!(route(50, false, false), Some(WheelRoute::Scrollback(-50)));
    }

    #[test]
    fn cells_clamp_to_the_grid() {
        assert_eq!(cell_at(25.0, 40.0, (8.0, 16.0), (80, 24)), (3, 2));
        assert_eq!(cell_at(-5.0, 9999.0, (8.0, 16.0), (80, 24)), (0, 23));
    }

    #[test]
    fn links_open_as_is_or_percent_encoded() {
        assert_eq!(link_url(""), None);
        assert_eq!(
            link_url("https://example.com/a?b=1#c").as_deref(),
            Some("https://example.com/a?b=1#c")
        );
        assert_eq!(
            link_url("file:///tmp/a b.txt").as_deref(),
            Some("file:///tmp/a%20b.txt")
        );
        assert_eq!(
            link_url("https://ko.wikipedia.org/wiki/한").as_deref(),
            Some("https://ko.wikipedia.org/wiki/%ED%95%9C")
        );
    }
}
