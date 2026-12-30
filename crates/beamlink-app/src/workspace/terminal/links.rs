//! 터미널 글자 속 링크·경로 찾기(⌘ 올리기·⌘클릭). 프로그램이 OSC 8 로 붙인 링크가 아닌, 출력에 그냥 찍힌
//! URL·파일 경로를 포인터 칸에서 찾아낸다. 화면·파일 시스템과 무관한 순수 함수라 시험한다.
//!
//! - URL: `scheme://…`(http·https·file·ftp·ssh·git 등 영문 scheme) 또는 `www.…`(https 로 연다).
//! - 경로: `/`·`~/`·`./`·`../` 로 시작하거나 안에 `/` 가 든 낱말. 끝의 `:줄` `:줄:열` 은 뗀다(컴파일러·grep
//!   출력). 실제로 있는지는 부르는 쪽이 판단한다.
//! - 낱말 경계: 공백, 따옴표, 괄호·꺾쇠, `|`. 끝에 붙은 문장 부호(`.,;:!?`)는 뗀다.

use std::ops::Range;
use std::path::{Path, PathBuf};

/// 찾은 것.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkTarget {
    /// 브라우저 등 기본 앱으로 열 주소.
    Url(String),
    /// 출력에 적힌 그대로의 경로(아직 풀지 않음).
    Path(String),
}

/// 한 줄에서 찾은 링크: 칸 범위(끝 제외)와 대상.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkHit {
    pub columns: Range<u16>,
    pub target: LinkTarget,
}

/// 두 칸 글자의 뒤 칸을 나타내는 표시(그 칸은 앞 칸 글자에 붙는다).
pub const CONTINUATION: &str = "\u{0}";

fn is_boundary(text: &str) -> bool {
    text.is_empty()
        || text
            .chars()
            .all(|c| c.is_whitespace() || "\"'`<>()[]{}|".contains(c))
}

/// `columns`(칸마다 글자, 빈 칸은 공백, 두 칸 글자의 뒤 칸은 [`CONTINUATION`]) 에서 `column` 칸에 걸친 링크.
pub fn hit_at(columns: &[String], column: usize) -> Option<LinkHit> {
    let at = columns.get(column)?;
    if at != CONTINUATION && is_boundary(at) {
        return None;
    }
    let part = |i: usize| columns[i] == CONTINUATION || !is_boundary(&columns[i]);
    let mut start = column;
    while start > 0 && part(start - 1) {
        start -= 1;
    }
    let mut end = column + 1;
    while end < columns.len() && part(end) {
        end += 1;
    }
    // 낱말을 글자로 펴고, 글자마다 시작 칸을 기억한다(두 칸 글자는 한 글자).
    let mut chars: Vec<(char, usize)> = Vec::new();
    for (i, text) in columns.iter().enumerate().take(end).skip(start) {
        if text == CONTINUATION {
            continue;
        }
        for c in text.chars() {
            chars.push((c, i));
        }
    }
    let word: String = chars.iter().map(|(c, _)| *c).collect();
    let (range, target) = classify(&word)?;
    // 글자 범위 → 칸 범위(끝 글자의 뒤 칸까지).
    let first = chars[range.start].1;
    let last = chars[range.end - 1].1;
    let mut last_end = last + 1;
    while last_end < end && columns[last_end] == CONTINUATION {
        last_end += 1;
    }
    if column < first || column >= last_end {
        return None;
    }
    Some(LinkHit {
        columns: first as u16..last_end as u16,
        target,
    })
}

/// 낱말 하나 → (그 안의 글자 범위, 대상).
fn classify(word: &str) -> Option<(Range<usize>, LinkTarget)> {
    let chars: Vec<char> = word.chars().collect();
    let text = |r: &Range<usize>| chars[r.clone()].iter().collect::<String>();
    // 끝 문장 부호·짝 없는 닫는 괄호는 뗀다.
    let trim_end = |mut r: Range<usize>| {
        while r.end > r.start && ".,;:!?".contains(chars[r.end - 1]) {
            r.end -= 1;
        }
        r
    };
    // URL: `://` 앞의 영문 scheme 부터.
    if let Some(found) = word.find("://") {
        let sep = word[..found].chars().count();
        let mut start = sep;
        while start > 0
            && (chars[start - 1].is_ascii_alphanumeric() || "+.-".contains(chars[start - 1]))
        {
            start -= 1;
        }
        while start < sep && !chars[start].is_ascii_alphabetic() {
            start += 1;
        }
        let range = trim_end(start..chars.len());
        if start < sep && range.end > sep + 3 {
            return Some((range.clone(), LinkTarget::Url(text(&range))));
        }
        return None;
    }
    if word.starts_with("www.") {
        let range = trim_end(0..chars.len());
        if range.end > 4 {
            return Some((
                range.clone(),
                LinkTarget::Url(format!("https://{}", text(&range))),
            ));
        }
        return None;
    }
    // 경로: 앞에 붙은 `=` 같은 것은 떼고 `/`·`~`·`.` 부터.
    if !word.contains('/') {
        return None;
    }
    let start = chars
        .iter()
        .position(|c| *c == '/' || *c == '~' || *c == '.' || c.is_alphanumeric() || *c == '_')?;
    let mut range = trim_end(start..chars.len());
    // `:줄` `:줄:열` 떼기(두 번까지).
    for _ in 0..2 {
        let s = text(&range);
        if let Some(colon) = s.rfind(':')
            && !s[colon + 1..].is_empty()
            && s[colon + 1..].chars().all(|c| c.is_ascii_digit())
        {
            range.end = range.start + s[..colon].chars().count();
        }
        range = trim_end(range);
    }
    let path = text(&range);
    if path.is_empty() || path == "/" || path.chars().all(|c| c == '/' || c == '.') {
        return None;
    }
    Some((range, LinkTarget::Path(path)))
}

/// 출력에 적힌 경로를 실제 경로로: `~` 는 홈, 상대 경로는 터미널의 지금 폴더 기준. 폴더를 모르면 None.
pub fn resolve(raw: &str, cwd: Option<&str>, home: &str) -> Option<PathBuf> {
    if raw == "~" {
        return Some(PathBuf::from(home));
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        return Some(Path::new(home).join(rest));
    }
    if raw.starts_with('/') {
        return Some(PathBuf::from(raw));
    }
    cwd.filter(|c| !c.is_empty())
        .map(|c| Path::new(c).join(raw))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cols(text: &str) -> Vec<String> {
        text.chars().map(|c| c.to_string()).collect()
    }

    fn at(text: &str, needle: &str) -> Option<LinkHit> {
        let column = text.find(needle).unwrap() + 1;
        hit_at(&cols(text), column)
    }

    #[test]
    fn finds_urls_and_trims_trailing_punctuation() {
        let line = "see https://example.com/a?b=1, then (http://x.io/y).";
        let hit = at(line, "https").unwrap();
        assert_eq!(
            hit.target,
            LinkTarget::Url("https://example.com/a?b=1".into())
        );
        assert_eq!(
            &line[hit.columns.start as usize..hit.columns.end as usize],
            "https://example.com/a?b=1"
        );
        assert_eq!(
            at(line, "x.io").unwrap().target,
            LinkTarget::Url("http://x.io/y".into())
        );
        assert_eq!(
            at("go www.rust-lang.org.", "rust").unwrap().target,
            LinkTarget::Url("https://www.rust-lang.org".into())
        );
        assert_eq!(
            at("url=https://a.b/c", "a.b").unwrap().target,
            LinkTarget::Url("https://a.b/c".into()),
            "prefix before the scheme is not part of the link"
        );
    }

    #[test]
    fn finds_paths_and_strips_line_numbers() {
        let line = "error: src/main.rs:12:5: boom";
        let hit = at(line, "main").unwrap();
        assert_eq!(hit.target, LinkTarget::Path("src/main.rs".into()));
        assert_eq!(
            &line[hit.columns.start as usize..hit.columns.end as usize],
            "src/main.rs"
        );
        assert_eq!(
            at("cd ~/Projects/x", "Proj").unwrap().target,
            LinkTarget::Path("~/Projects/x".into())
        );
        assert_eq!(
            at("ls /usr/bin", "usr").unwrap().target,
            LinkTarget::Path("/usr/bin".into())
        );
        assert_eq!(at("open './a b/c'", "a"), None, "quotes end the word");
        assert_eq!(at("plain words only", "words"), None);
        assert_eq!(at("a / b", "/"), None, "a lone slash is not a path");
        // 포인터가 떼어 낸 `:12` 위면 링크가 아니다.
        assert_eq!(hit_at(&cols("src/a.rs:12"), 10), None);
    }

    #[test]
    fn wide_characters_keep_their_columns() {
        // "한" 은 두 칸: 칸 0 = 한, 칸 1 = 뒤 칸.
        let mut columns = vec!["한".to_string(), CONTINUATION.to_string()];
        columns.extend(cols("/docs"));
        columns.push(" ".into());
        let hit = hit_at(&columns, 4).unwrap();
        assert_eq!(hit.target, LinkTarget::Path("한/docs".into()));
        assert_eq!(hit.columns, 0..7);
        assert_eq!(hit_at(&columns, 7), None, "blank cell");
    }

    #[test]
    fn resolves_home_absolute_and_relative() {
        assert_eq!(
            resolve("~/x", None, "/Users/me"),
            Some(PathBuf::from("/Users/me/x"))
        );
        assert_eq!(
            resolve("/etc/hosts", None, "/h"),
            Some(PathBuf::from("/etc/hosts"))
        );
        assert_eq!(
            resolve("src/a.rs", Some("/p"), "/h"),
            Some(PathBuf::from("/p/src/a.rs"))
        );
        assert_eq!(
            resolve("src/a.rs", None, "/h"),
            None,
            "relative needs the terminal's folder"
        );
    }
}
