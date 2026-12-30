//! Middle truncation (AppKit `.truncationMode(.middle)`).
//!
//! gpui 0.2.2 only truncates at the end (`TextOverflow::Truncate`), so the
//! app measures candidates itself. `measure` returns the rendered width of a
//! string; the caller passes the window's text shaper, tests pass a fake.

const ELLIPSIS: char = '\u{2026}';

/// Fits `text` into `max_width` by replacing its middle with an ellipsis,
/// keeping as many characters as fit, the extra one on the leading side.
/// Returns `text` unchanged when it already fits.
pub fn truncate_middle(text: &str, max_width: f32, measure: impl Fn(&str) -> f32) -> String {
    if text.is_empty() || measure(text) <= max_width {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let build = |keep: usize| -> String {
        let head = keep.div_ceil(2);
        let tail = keep / 2;
        let mut out: String = chars[..head].iter().collect();
        out.push(ELLIPSIS);
        out.extend(&chars[chars.len() - tail..]);
        out
    };
    // Largest `keep` whose candidate fits; widths grow with `keep`.
    let (mut low, mut high) = (0usize, chars.len() - 1);
    while low < high {
        let mid = (low + high).div_ceil(2);
        if measure(&build(mid)) <= max_width {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    build(low)
}

#[cfg(test)]
mod tests {
    use super::truncate_middle;

    fn width(text: &str) -> f32 {
        text.chars().count() as f32
    }

    #[test]
    fn fitting_text_is_unchanged() {
        assert_eq!(truncate_middle("abcdef", 6.0, width), "abcdef");
    }

    #[test]
    fn keeps_both_ends_with_extra_char_in_front() {
        assert_eq!(truncate_middle("abcdefghij", 6.0, width), "abc\u{2026}ij");
        assert_eq!(truncate_middle("abcdefghij", 7.0, width), "abc\u{2026}hij");
    }

    #[test]
    fn narrow_width_leaves_only_ellipsis() {
        assert_eq!(truncate_middle("abcdefghij", 0.5, width), "\u{2026}");
    }

    #[test]
    fn empty_text_with_negative_width_does_not_panic() {
        assert_eq!(truncate_middle("", -1.0, width), "");
    }

    #[test]
    fn counts_characters_not_bytes() {
        assert_eq!(
            truncate_middle("가나다라마바사", 5.0, width),
            "가나\u{2026}바사"
        );
    }
}
