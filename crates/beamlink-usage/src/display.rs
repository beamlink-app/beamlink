//! 행 표시 변환 — 표시 모드(사용/남음)에 맞춰 퍼센트·상세 문구를 바꾸고 위험 여부를 정한다.

use crate::Row;
use crate::prefs::DisplayMode;
use crate::values::{clamp, format_number, js_number_string, js_round, non_empty};

/// 행 하나의 화면 값.
#[derive(Clone, Debug, PartialEq)]
pub struct RowDisplay {
    /// 모드에 맞춘 퍼센트(0~100).
    pub percent: Option<f64>,
    /// `36%` 꼴.
    pub percent_text: Option<String>,
    /// 모드에 맞춘 상세 문구.
    pub detail: Option<String>,
    /// 위험 색: 사용 모드 80% 이상, 남음 모드 20% 이하.
    pub critical: bool,
}

/// 모드에 맞춘 퍼센트(남음 모드는 100 - 사용률).
pub fn display_percent(percent: Option<f64>, mode: DisplayMode) -> Option<f64> {
    let used = clamp(percent?, 0.0, 100.0);
    Some(match mode {
        DisplayMode::Used => used,
        DisplayMode::Remaining => clamp(100.0 - used, 0.0, 100.0),
    })
}

/// 행을 화면 값으로 바꾼다.
pub fn row_display(row: &Row, mode: DisplayMode) -> RowDisplay {
    let percent = display_percent(row.percent, mode);
    RowDisplay {
        percent,
        percent_text: percent.map(|value| format!("{}%", js_number_string(js_round(value)))),
        detail: row
            .detail
            .as_deref()
            .and_then(|text| detail_for_mode(text, mode)),
        critical: match (percent, mode) {
            (None, _) => false,
            (Some(value), DisplayMode::Remaining) => value <= 20.0,
            (Some(value), DisplayMode::Used) => value >= 80.0,
        },
    }
}

/// 상세 문구 변환: 사용 모드는 `a/b left`·`n% left`를 사용 기준으로, 남음 모드는 `a/b`·`n% used`를
/// 남음 기준으로 바꾼다. 맞는 꼴이 아니면 그대로 둔다.
pub fn detail_for_mode(detail: &str, mode: DisplayMode) -> Option<String> {
    let trimmed = non_empty(detail)?;
    let converted = match mode {
        DisplayMode::Used => fraction(&trimmed)
            .filter(|fraction| fraction.remaining_label)
            .map(|fraction| fraction.flip())
            .or_else(|| {
                percent_with(&trimmed, &["left", "remaining"])
                    .map(|value| format!("{}% used", flip_percent(value)))
            }),
        DisplayMode::Remaining => fraction(&trimmed)
            .filter(|fraction| !fraction.remaining_label)
            .map(|fraction| fraction.flip())
            .or_else(|| {
                percent_with(&trimmed, &["used"])
                    .map(|value| format!("{}% left", flip_percent(value)))
            }),
    };
    Some(converted.unwrap_or(trimmed))
}

fn flip_percent(value: f64) -> String {
    format_number(clamp(100.0 - value, 0.0, 100.0))
}

struct Fraction {
    left: f64,
    total: f64,
    remaining_label: bool,
}

impl Fraction {
    fn flip(&self) -> String {
        format!(
            "{}/{}",
            format_number((self.total - self.left).max(0.0)),
            format_number(self.total)
        )
    }
}

struct Cursor<'a> {
    text: &'a str,
    at: usize,
}

impl<'a> Cursor<'a> {
    fn rest(&self) -> &'a str {
        &self.text[self.at..]
    }

    fn skip_ws(&mut self) {
        let rest = self.rest();
        self.at += rest.len() - rest.trim_start().len();
    }

    /// `[0-9]+(\.[0-9]+)?`
    fn number(&mut self) -> Option<f64> {
        let bytes = self.rest().as_bytes();
        let mut end = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
        if end == 0 {
            return None;
        }
        if bytes.get(end) == Some(&b'.') && bytes.get(end + 1).is_some_and(u8::is_ascii_digit) {
            end += 1 + bytes[end + 1..]
                .iter()
                .take_while(|b| b.is_ascii_digit())
                .count();
        }
        let value = self.rest()[..end].parse().ok()?;
        self.at += end;
        Some(value)
    }

    fn eat(&mut self, token: &str) -> bool {
        let rest = self.rest();
        if rest.len() >= token.len()
            && rest.is_char_boundary(token.len())
            && rest[..token.len()].eq_ignore_ascii_case(token)
        {
            self.at += token.len();
            true
        } else {
            false
        }
    }

    fn done(&mut self) -> bool {
        self.skip_ws();
        self.at == self.text.len()
    }
}

/// `^\s*a\s*/\s*b(?:\s*(left|remaining))?\s*$` (대소문자 무시, 총량은 0 보다 커야 함).
fn fraction(text: &str) -> Option<Fraction> {
    let mut cursor = Cursor { text, at: 0 };
    cursor.skip_ws();
    let left = cursor.number()?;
    cursor.skip_ws();
    if !cursor.eat("/") {
        return None;
    }
    cursor.skip_ws();
    let total = cursor.number()?;
    let mut remaining_label = false;
    let mark = cursor.at;
    cursor.skip_ws();
    if cursor.eat("left") || cursor.eat("remaining") {
        remaining_label = true;
    } else {
        cursor.at = mark;
    }
    if !cursor.done() || total <= 0.0 {
        return None;
    }
    Some(Fraction {
        left,
        total,
        remaining_label,
    })
}

/// `^\s*n%\s*(word)\s*$` (대소문자 무시).
fn percent_with(text: &str, words: &[&str]) -> Option<f64> {
    let mut cursor = Cursor { text, at: 0 };
    cursor.skip_ws();
    let value = cursor.number()?;
    if !cursor.eat("%") {
        return None;
    }
    cursor.skip_ws();
    if !words.iter().any(|word| cursor.eat(word)) {
        return None;
    }
    cursor.done().then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(percent: Option<f64>, detail: &str) -> Row {
        Row {
            id: "r".into(),
            label: "Session".into(),
            percent,
            reset_at: None,
            detail: Some(detail.into()),
            period_secs: None,
        }
    }

    #[test]
    fn detail_conversions() {
        use DisplayMode::{Remaining, Used};
        assert_eq!(
            detail_for_mode("75% used", Remaining).as_deref(),
            Some("25.0% left")
        );
        assert_eq!(
            detail_for_mode("25% left", Used).as_deref(),
            Some("75.0% used")
        );
        assert_eq!(
            detail_for_mode("40 % remaining", Used).as_deref(),
            Some("40 % remaining")
        );
        assert_eq!(
            detail_for_mode(" 30/100 ", Remaining).as_deref(),
            Some("70.0/100")
        );
        assert_eq!(
            detail_for_mode("30/100 left", Used).as_deref(),
            Some("70.0/100")
        );
        assert_eq!(
            detail_for_mode("30/100 left", Remaining).as_deref(),
            Some("30/100 left")
        );
        assert_eq!(
            detail_for_mode("120/100 left", Used).as_deref(),
            Some("0.0/100")
        );
        assert_eq!(detail_for_mode("3/0", Remaining).as_deref(), Some("3/0"));
        assert_eq!(
            detail_for_mode("$37.5", Remaining).as_deref(),
            Some("$37.5")
        );
        assert_eq!(detail_for_mode("  ", Used), None);
    }

    #[test]
    fn percent_text_and_critical_follow_mode() {
        let display = row_display(&row(Some(64.0), "64/100"), DisplayMode::Remaining);
        assert_eq!(display.percent_text.as_deref(), Some("36%"));
        assert_eq!(display.detail.as_deref(), Some("36.0/100"));
        let nearly_full = row(Some(90.0), "90% used");
        let mostly_free = row(Some(10.0), "10% used");
        assert!(row_display(&nearly_full, DisplayMode::Used).critical);
        assert!(!row_display(&mostly_free, DisplayMode::Used).critical);
        assert!(row_display(&nearly_full, DisplayMode::Remaining).critical);
        assert!(!row_display(&mostly_free, DisplayMode::Remaining).critical);
        assert!(!row_display(&row(None, "$1"), DisplayMode::Used).critical);
        assert_eq!(
            row_display(&row(Some(42.5), ""), DisplayMode::Used)
                .percent_text
                .as_deref(),
            Some("43%")
        );
    }
}
