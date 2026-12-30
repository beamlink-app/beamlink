//! BeamLink-only: size cap for history / agent transcript replies.
//!
//! 변경 전 정책 - `terminal.history` / `terminal.agent_read`는 요청한 줄 수만큼의
//!   텍스트를 그대로 돌려줬다. ANSI 포맷이면 응답이 Host의 터미널 컨트롤 상한
//!   (256 KiB)을 쉽게 넘었고, 넘친 응답은 전달되지 못해 폰이 30초 뒤 타임아웃됐다.
//! 변경 후 정책 - 요청에 `maxBytes`가 있으면 JSON으로 이스케이프한 텍스트 크기가 그
//!   값 이하가 될 때까지 가장 오래된 줄부터 버리고 `truncated: true`로 알린다. 응답에는
//!   실제로 돌려준 줄 수 `lineCount`를 항상 붙인다.
//! 변경 이유 - 폰이 스크롤백을 직접 들고 부드럽게 스크롤·선택·검색하려면 최근
//!   스크롤백을 한 번에 안전하게 받아야 한다. 최신 줄이 가장 중요하므로 오래된 쪽을
//!   자른다.
//! 영향 범위 - `maxBytes`를 보낸 요청만 잘린다. 보내지 않은 기존 클라이언트는 텍스트가
//!   그대로이고 `lineCount` 필드만 늘어난다.

use serde_json::{json, Value};

/// Applies `maxBytes` (when given) and adds `lineCount` to a herdr
/// `pane_read` result (`{"type":"pane_read","read":{"text":…,"truncated":…}}`).
pub(crate) fn cap_read_result(result: &mut Value, max_bytes: Option<u64>) {
    let Some(read) = result.get_mut("read").and_then(Value::as_object_mut) else {
        return;
    };
    let Some(text) = read.get("text").and_then(Value::as_str) else {
        return;
    };
    let limit = max_bytes.map(|value| usize::try_from(value).unwrap_or(usize::MAX));
    let start = limit.map_or(0, |limit| newest_lines_start(text, limit));
    let kept = &text[start..];
    let line_count = kept.lines().count();
    if start > 0 {
        let kept = kept.to_owned();
        read.insert("text".to_owned(), Value::String(kept));
        read.insert("truncated".to_owned(), Value::Bool(true));
    }
    read.insert("lineCount".to_owned(), Value::from(line_count));
}

/// Size of `text` once written as a JSON string body (quotes excluded).
///
/// Counts what the strictest encoder on the path may emit: `"` `\` and `/`
/// as two bytes, `\n` `\r` `\t` `\b` `\f` as two, every other C0 control
/// (ESC included) as a six-byte `\u00XX`, everything else as its UTF-8 size.
pub(crate) fn json_escaped_len(text: &str) -> usize {
    text.chars().map(json_escaped_char_len).sum()
}

fn json_escaped_char_len(ch: char) -> usize {
    match ch {
        '"' | '\\' | '/' => 2,
        '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
        ch if (ch as u32) < 0x20 => 6,
        ch => ch.len_utf8(),
    }
}

/// Byte offset where the newest whole lines that fit in `max_bytes` begin.
/// Returns 0 when the whole text fits and `text.len()` when not even the
/// last line does.
fn newest_lines_start(text: &str, max_bytes: usize) -> usize {
    if json_escaped_len(text) <= max_bytes {
        return 0;
    }
    let mut size = 0usize;
    let mut start = text.len();
    for (index, ch) in text.char_indices().rev() {
        if ch == '\n' {
            // `text[index + 1..]` is a suffix made of whole lines.
            if size <= max_bytes {
                start = index + 1;
            } else {
                break;
            }
        }
        size += json_escaped_char_len(ch);
        if size > max_bytes {
            break;
        }
    }
    start
}

/*
 * 스크롤백 뒤로 넘기기(history 페이징)
 *
 * 변경 전 정책 - `terminal.history`는 herdr pane.read를 거쳐 가장 최근 1000줄까지만
 *   돌려줬고, 그보다 오래된 줄을 이어서 받을 방법이 없었다.
 * 변경 후 정책 - 요청에 `offset`이나 `anchorTotal`이 있으면 live pane에서 직접 읽는다.
 *   맨 아래에서 `offset`줄을 건너뛴 위치부터 위로 최대 `lines`줄(≤ 20,000)의 창을 한
 *   번의 잠금 안에서 읽는다. 첫 페이지 이후 출력이 늘었으면(`anchorTotal`보다 전체 줄이
 *   많으면) 그만큼 offset을 늘려 페이지가 끊기지 않게 한다. `maxBytes`는 창의 가장
 *   오래된 줄부터 버린다. 응답에 totalLines/offset/lineCount/hasMore를 붙인다.
 * 변경 이유 - 폰이 스크롤백 전체(32 MB/pane)를 페이지 단위로 받아 직접 들고 있어야
 *   부드러운 스크롤·선택·검색이 예전 host 스크롤보다 덜 보이는 일이 없다.
 * 영향 범위 - offset/anchorTotal을 보낸 요청만. 기존 호출은 herdr 경로 그대로다.
 */
/// Most rows one history page may read from the live pane.
pub(crate) const MAX_PAGE_LINES: usize = 20_000;

/// One bottom-anchored history page request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageRequest {
    pub offset: u64,
    pub anchor_total: Option<u64>,
    pub lines: usize,
    pub ansi: bool,
    pub unwrap: bool,
    pub max_bytes: Option<u64>,
}

/// Absolute row range `[start, end)` of a page, with the offset it used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageWindow {
    pub start: usize,
    pub end: usize,
    pub offset: u64,
}

/// Rows of the window, oldest first. `continues[i]` is true when row `i`
/// soft-wraps into row `i + 1` (filled only for unwrapped reads).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageRows {
    pub total: usize,
    pub window: PageWindow,
    pub rows: Vec<String>,
    pub continues: Vec<bool>,
}

/// Window over `total` rows: skip `offset` rows from the bottom (plus the rows
/// that arrived since `anchor_total`), then take up to `lines` rows above.
pub(crate) fn page_window(
    total: usize,
    offset: u64,
    anchor_total: Option<u64>,
    lines: usize,
) -> PageWindow {
    let total_u64 = total as u64;
    let grown = anchor_total
        .filter(|anchor| total_u64 > *anchor)
        .map_or(0, |anchor| total_u64 - anchor);
    let offset = offset.saturating_add(grown);
    let end = usize::try_from(total_u64.saturating_sub(offset)).unwrap_or(0);
    let start = end.saturating_sub(lines);
    PageWindow { start, end, offset }
}

/// Reads the page's rows straight from the pane's emulator. The caller holds
/// the pane core lock, so `total` and the rows describe the same instant.
/// (The prefix-composing wrapper below is the production path.)
#[allow(dead_code)]
pub(crate) fn read_page_rows(
    terminal: &crate::ghostty::Terminal,
    request: &PageRequest,
) -> Result<PageRows, crate::ghostty::Error> {
    read_page_rows_with_prefix(terminal, &[], request)
}

/*
 * 재시작 이전 스크롤백(prefix)과 live pane의 병합 페이지 읽기
 *
 * 변경 전 정책 - history 페이징은 live pane의 emulator 행만 읽었다. 런타임이
 *   재시작되면 emulator는 비어 다시 시작하므로, 재실행된 명령의 새 출력만 보이고
 *   재시작 전 출력(스크롤백)은 폰에서 사라졌다.
 * 변경 후 정책 - `scrollback.rs`가 디스크에 저장해 둔 재시작 전 행들을 prefix로
 *   논리 버퍼 맨 앞에 붙인다. total = prefix + live이고 page_window의 바닥 고정
 *   계산은 그대로 적용된다. prefix 행은 text로 저장돼 있어 ANSI 페이지에서는
 *   스타일 없이 내용만 제공하고, soft-wrap(continues) 정보가 없어 각자 한 논리
 *   줄로 취급된다.
 * 변경 이유 - "런타임 재시작·앱 종료를 넘어 이전 출력을 보존하라"는 요구.
 *   anchorTotal/offset 의미는 바닥이 계속 자라는 형태로 유지되므로 기존 폰
 *   페이징 코드와 그대로 호환된다.
 * 영향 범위 - prefix가 비어 있으면(저장 파일 없음) 기존 동작과 완전히 동일.
 */
pub(crate) fn read_page_rows_with_prefix(
    terminal: &crate::ghostty::Terminal,
    prefix: &[String],
    request: &PageRequest,
) -> Result<PageRows, crate::ghostty::Error> {
    let live_total = terminal.total_rows()?;
    let total = prefix.len() + live_total;
    let cols = terminal.cols()?;
    let window = page_window(total, request.offset, request.anchor_total, request.lines);
    let mut rows = Vec::with_capacity(window.end.saturating_sub(window.start));
    let mut continues = Vec::new();
    if cols > 0 {
        for y in window.start..window.end {
            if y < prefix.len() {
                rows.push(prefix[y].clone());
                if request.unwrap {
                    continues.push(false);
                }
                continue;
            }
            let live_y = y - prefix.len();
            let Ok(live_y) = u32::try_from(live_y) else {
                break;
            };
            let last = cols.saturating_sub(1);
            let text = if request.ansi {
                terminal.read_ansi_screen((0, live_y), (last, live_y), false, false)?
            } else {
                terminal.read_text_screen((0, live_y), (last, live_y), false)?
            };
            rows.push(text.trim_end_matches(['\n', '\r']).to_owned());
            if request.unwrap {
                continues.push(terminal.screen_row_soft_wrapped(live_y)?);
            }
        }
    }
    Ok(PageRows {
        total,
        window,
        rows,
        continues,
    })
}

/// Newest `max_rows` text rows of the pane, oldest first — the snapshot
/// payload `scrollback.rs` persists. Same lock contract as the page reads.
pub(crate) fn read_recent_rows(
    terminal: &crate::ghostty::Terminal,
    max_rows: usize,
) -> Result<Vec<String>, crate::ghostty::Error> {
    let total = terminal.total_rows()?;
    let cols = terminal.cols()?;
    let start = total.saturating_sub(max_rows);
    let mut rows = Vec::with_capacity(total - start);
    if cols > 0 {
        for y in start..total {
            let Ok(y) = u32::try_from(y) else { break };
            let last = cols.saturating_sub(1);
            let text = terminal.read_text_screen((0, y), (last, y), false)?;
            let text = blank_placeholders(text);
            rows.push(text.trim_end().to_owned());
        }
    }
    Ok(rows)
}

/*
 * 지난 기록의 그림 자리 빈칸 처리
 *
 * 변경 전 정책 - 기록 응답(`terminal.history`·`terminal.agent_read`)과 재시작용 저장 파일이 kitty 그림 자리표시
 *   글자(U+10EEEE + 행·열 결합 문자)를 그대로 실었다. 실시간 화면은 이 글자를 빈칸으로 바꿔 그린다.
 * 변경 후 정책 - 기록도 자리표시 한 칸을 빈칸 하나로 바꿔 보낸다. 요청에 `keepPlaceholders: true` 가 있으면
 *   살아 있는 터미널의 행은 그대로 둔다(그림을 직접 그리고, 받은 행을 sync 와 글자로 맞춰 보는 Mac 창).
 *   저장 파일은 쓸 때와 읽을 때 모두 바꾼다 — 재시작 뒤에는 그 그림이 없다.
 * 변경 이유 - 폰에서 위로 끌면 그림 자리가 깨진 글자로 보였다.
 * 영향 범위 - 그림 자리표시가 있는 행만. 칸 수·스타일·다른 글자와 자리표시가 없는 기록은 그대로다.
 */
pub(crate) fn blank_placeholders(text: String) -> String {
    match ghostty_vt::blank_kitty_placeholders(&text) {
        std::borrow::Cow::Borrowed(_) => text,
        std::borrow::Cow::Owned(blanked) => blanked,
    }
}

/// The `pane_read`-shaped reply for a page.
pub(crate) fn page_result(
    page: PageRows,
    request: &PageRequest,
    source: &str,
    format: &str,
) -> Value {
    // Logical lines: one row each, or soft-wrapped runs when unwrapping.
    let mut groups: Vec<(String, usize)> = Vec::new();
    let mut open = false;
    for (index, row) in page.rows.iter().enumerate() {
        if open {
            if let Some(last) = groups.last_mut() {
                last.0.push_str(row);
                last.1 += 1;
            }
        } else {
            groups.push((row.clone(), 1));
        }
        open = request.unwrap && page.continues.get(index).copied().unwrap_or(false);
    }
    let limit = request
        .max_bytes
        .map(|value| usize::try_from(value).unwrap_or(usize::MAX));
    let mut kept_from = groups.len();
    let mut size = 0usize;
    let mut cut_newest = false;
    for (index, (text, _)) in groups.iter().enumerate().rev() {
        let cost = json_escaped_len(text) + 2; // + the "\n" after it
        if limit.is_some_and(|limit| size + cost > limit) {
            break;
        }
        size += cost;
        kept_from = index;
    }
    if kept_from == groups.len() && !groups.is_empty() {
        // Not even the newest line fits: send a cut copy of it so the next
        // page still moves up (a page must always consume rows).
        kept_from = groups.len() - 1;
        cut_newest = true;
    }
    let trimmed = kept_from > 0;
    let mut text = String::with_capacity(size);
    let mut line_count = 0usize;
    for (index, (line, rows)) in groups[kept_from..].iter().enumerate() {
        if cut_newest && index == 0 {
            let budget = limit.unwrap_or(usize::MAX).saturating_sub(2);
            text.push_str(&escaped_prefix(line, budget));
        } else {
            text.push_str(line);
        }
        text.push('\n');
        line_count += rows;
    }
    let has_more = page.window.start > 0 || trimmed || cut_newest;
    json!({
        "type": "pane_read",
        "read": {
            "source": source,
            "format": format,
            "text": text,
            "revision": 0,
            "truncated": has_more,
            "totalLines": page.total,
            "offset": page.window.offset,
            "lineCount": line_count,
            "hasMore": has_more,
        }
    })
}

/// Longest prefix of `text` whose JSON-escaped size fits `budget`, never
/// ending inside an escape sequence.
fn escaped_prefix(text: &str, budget: usize) -> String {
    let mut size = 0usize;
    let mut end = 0usize;
    for (index, ch) in text.char_indices() {
        size += json_escaped_char_len(ch);
        if size > budget {
            break;
        }
        end = index + ch.len_utf8();
    }
    let mut prefix = &text[..end];
    if let Some(esc) = prefix.rfind('\u{1b}') {
        let tail = &prefix[esc..];
        let complete =
            tail.len() > 2 && tail[2..].bytes().any(|byte| (0x40..=0x7e).contains(&byte));
        if !complete {
            prefix = &prefix[..esc];
        }
    }
    prefix.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read(text: &str) -> Value {
        json!({ "type": "pane_read", "read": { "text": text, "revision": 7, "truncated": false } })
    }

    #[test]
    fn escaped_len_counts_controls_quotes_and_utf8() {
        assert_eq!(json_escaped_len("abc"), 3);
        assert_eq!(json_escaped_len("\u{1b}[0m"), 6 + 3);
        assert_eq!(json_escaped_len("a\nb"), 4);
        assert_eq!(json_escaped_len("\"\\/"), 6);
        assert_eq!(json_escaped_len("한"), 3);
    }

    #[test]
    fn without_max_bytes_text_is_untouched_and_lines_counted() {
        let mut result = read("one\ntwo\nthree\n");
        cap_read_result(&mut result, None);
        assert_eq!(result["read"]["text"], "one\ntwo\nthree\n");
        assert_eq!(result["read"]["truncated"], false);
        assert_eq!(result["read"]["lineCount"], 3);
        assert_eq!(result["read"]["revision"], 7);
    }

    #[test]
    fn fitting_text_is_not_marked_truncated() {
        let mut result = read("one\ntwo");
        cap_read_result(&mut result, Some(1_000));
        assert_eq!(result["read"]["text"], "one\ntwo");
        assert_eq!(result["read"]["truncated"], false);
        assert_eq!(result["read"]["lineCount"], 2);
    }

    #[test]
    fn drops_oldest_whole_lines_until_it_fits() {
        let mut result = read("1111\n2222\n3333\n4444");
        // "3333\n4444" escapes to 4 + 2 + 4 = 10 bytes.
        cap_read_result(&mut result, Some(10));
        assert_eq!(result["read"]["text"], "3333\n4444");
        assert_eq!(result["read"]["truncated"], true);
        assert_eq!(result["read"]["lineCount"], 2);
    }

    #[test]
    fn ansi_escapes_count_as_six_bytes() {
        let line = "\u{1b}[31mred\u{1b}[0m"; // (6+4) + 3 + (6+3) = 22
        let text = format!("{line}\n{line}");
        let mut result = read(&text);
        cap_read_result(&mut result, Some(25));
        assert_eq!(result["read"]["text"], line);
        assert_eq!(result["read"]["truncated"], true);
        assert!(json_escaped_len(result["read"]["text"].as_str().unwrap()) <= 25);
    }

    #[test]
    fn a_last_line_larger_than_the_cap_yields_empty_text() {
        let mut result = read("short\nthis line is far too long");
        cap_read_result(&mut result, Some(8));
        assert_eq!(result["read"]["text"], "");
        assert_eq!(result["read"]["truncated"], true);
        assert_eq!(result["read"]["lineCount"], 0);
    }

    #[test]
    fn trailing_newline_keeps_whole_lines() {
        let mut result = read("aa\nbb\ncc\n");
        // "cc\n" = 2 + 2 = 4; "bb\ncc\n" = 8.
        cap_read_result(&mut result, Some(8));
        assert_eq!(result["read"]["text"], "bb\ncc\n");
        assert_eq!(result["read"]["lineCount"], 2);
    }

    #[test]
    fn result_without_read_text_is_left_alone() {
        let mut result = json!({ "type": "pane_read" });
        cap_read_result(&mut result, Some(1));
        assert_eq!(result, json!({ "type": "pane_read" }));
    }

    fn request(
        offset: u64,
        anchor_total: Option<u64>,
        lines: usize,
        max_bytes: Option<u64>,
    ) -> PageRequest {
        PageRequest {
            offset,
            anchor_total,
            lines,
            ansi: false,
            unwrap: false,
            max_bytes,
        }
    }

    /// Rows "1".."total" as a pane would hold them, oldest first.
    fn numbered_page(total: usize, request: &PageRequest) -> PageRows {
        let window = page_window(total, request.offset, request.anchor_total, request.lines);
        let rows = (window.start..window.end)
            .map(|row| (row + 1).to_string())
            .collect();
        PageRows {
            total,
            window,
            rows,
            continues: Vec::new(),
        }
    }

    #[test]
    fn window_is_bottom_anchored_and_clamped() {
        assert_eq!(
            page_window(3000, 0, None, 1000),
            PageWindow {
                start: 2000,
                end: 3000,
                offset: 0
            }
        );
        assert_eq!(
            page_window(3000, 2500, None, 1000),
            PageWindow {
                start: 0,
                end: 500,
                offset: 2500
            }
        );
        assert_eq!(
            page_window(3000, 5000, None, 1000),
            PageWindow {
                start: 0,
                end: 0,
                offset: 5000
            }
        );
        assert_eq!(
            page_window(0, 0, None, 1000),
            PageWindow {
                start: 0,
                end: 0,
                offset: 0
            }
        );
    }

    #[test]
    fn anchor_shifts_offset_by_rows_that_arrived_since_the_first_page() {
        assert_eq!(
            page_window(3050, 1000, Some(3000), 1000),
            PageWindow {
                start: 1000,
                end: 2000,
                offset: 1050
            }
        );
        // Scrollback trimmed below the anchor: use the offset as sent.
        assert_eq!(
            page_window(2900, 1000, Some(3000), 1000),
            PageWindow {
                start: 900,
                end: 1900,
                offset: 1000
            }
        );
    }

    #[test]
    fn pages_are_contiguous_through_byte_caps_and_end_at_the_top() {
        let total = 3000;
        let mut collected: Vec<usize> = Vec::new();
        let mut offset = 0u64;
        let mut anchor = None;
        for _ in 0..200 {
            let req = request(offset, anchor, 1000, Some(1500));
            let page = numbered_page(total, &req);
            let reply = page_result(page, &req, "recent", "text");
            let read = &reply["read"];
            anchor.get_or_insert(read["totalLines"].as_u64().unwrap());
            let mut lines: Vec<usize> = read["text"]
                .as_str()
                .unwrap()
                .lines()
                .map(|l| l.parse().unwrap())
                .collect();
            assert_eq!(lines.len() as u64, read["lineCount"].as_u64().unwrap());
            assert!(json_escaped_len(read["text"].as_str().unwrap()) <= 1500);
            lines.extend(collected);
            collected = lines;
            offset = read["offset"].as_u64().unwrap() + read["lineCount"].as_u64().unwrap();
            if !read["hasMore"].as_bool().unwrap() {
                break;
            }
        }
        assert_eq!(collected, (1..=total).collect::<Vec<_>>());
    }

    #[test]
    fn live_output_between_pages_does_not_break_contiguity() {
        let first = request(0, None, 100, None);
        let reply = page_result(numbered_page(1000, &first), &first, "recent", "text");
        let read = &reply["read"];
        assert_eq!(read["totalLines"], 1000);
        assert_eq!(read["hasMore"], true);
        assert_eq!(read["text"].as_str().unwrap().lines().next(), Some("901"));
        // 37 new rows arrive before the second page.
        let second = request(100, Some(1000), 100, None);
        let reply = page_result(numbered_page(1037, &second), &second, "recent", "text");
        let read = &reply["read"];
        assert_eq!(read["offset"], 137);
        assert_eq!(read["text"].as_str().unwrap().lines().last(), Some("900"));
        assert_eq!(read["text"].as_str().unwrap().lines().next(), Some("801"));
    }

    #[test]
    fn top_page_without_trim_has_no_more() {
        let req = request(0, None, 5000, None);
        let reply = page_result(numbered_page(30, &req), &req, "recent", "text");
        assert_eq!(reply["read"]["hasMore"], false);
        assert_eq!(reply["read"]["truncated"], false);
        assert_eq!(reply["read"]["lineCount"], 30);
    }

    #[test]
    fn unwrapped_pages_join_soft_wrapped_rows_but_count_rows() {
        let req = PageRequest {
            offset: 0,
            anchor_total: None,
            lines: 10,
            ansi: false,
            unwrap: true,
            max_bytes: None,
        };
        let page = PageRows {
            total: 3,
            window: page_window(3, 0, None, 10),
            rows: vec!["abc".into(), "def".into(), "g".into()],
            continues: vec![true, false, false],
        };
        let reply = page_result(page, &req, "recent_unwrapped", "text");
        assert_eq!(reply["read"]["text"], "abcdef\ng\n");
        assert_eq!(reply["read"]["lineCount"], 3);
    }

    #[test]
    fn an_oversized_newest_row_is_cut_but_still_consumed() {
        let req = request(0, None, 10, Some(12));
        let page = PageRows {
            total: 2,
            window: page_window(2, 0, None, 10),
            rows: vec!["old".into(), "\u{1b}[31mabcdefghijklmnop".into()],
            continues: Vec::new(),
        };
        let reply = page_result(page, &req, "recent", "ansi");
        let text = reply["read"]["text"].as_str().unwrap();
        assert_eq!(reply["read"]["lineCount"], 1);
        assert_eq!(reply["read"]["hasMore"], true);
        assert!(json_escaped_len(text) <= 12);
        // Budget 12 - 2 for the newline: ESC[31m (6 + 4) fits, "a" would not.
        assert_eq!(text, "\u{1b}[31m\n");
    }

    #[test]
    fn styled_rows_do_not_bleed_into_the_next_row() {
        let mut terminal = crate::ghostty::Terminal::new(20, 5, 1_000).expect("terminal");
        terminal.write(b"\x1b[31mred\r\nstill red\x1b[0m\r\nplain\r\n");
        let req = PageRequest {
            offset: 0,
            anchor_total: None,
            lines: 4,
            ansi: true,
            unwrap: false,
            max_bytes: None,
        };
        let page = read_page_rows(&terminal, &req).expect("rows");
        eprintln!("rows: {:?}", page.rows);
        let plain = page
            .rows
            .iter()
            .find(|row| row.contains("plain"))
            .expect("plain row");
        assert!(
            !plain.contains("\x1b[31m"),
            "plain row must not carry red: {plain:?}"
        );
    }

    #[test]
    fn rows_read_from_a_real_emulator_page_back_contiguously() {
        let mut terminal = crate::ghostty::Terminal::new(20, 5, 10_000).expect("terminal");
        for line in 1..=300 {
            terminal.write(format!("{line}\r\n").as_bytes());
        }
        let mut collected: Vec<String> = Vec::new();
        let mut offset = 0u64;
        let mut anchor = None;
        loop {
            let req = PageRequest {
                offset,
                anchor_total: anchor,
                lines: 64,
                ansi: true,
                unwrap: false,
                max_bytes: Some(400),
            };
            let page = read_page_rows(&terminal, &req).expect("rows");
            let reply = page_result(page, &req, "recent", "ansi");
            let read = &reply["read"];
            anchor.get_or_insert(read["totalLines"].as_u64().unwrap());
            let mut rows: Vec<String> = read["text"]
                .as_str()
                .unwrap()
                .lines()
                .map(str::to_owned)
                .collect();
            rows.extend(collected);
            collected = rows;
            offset = read["offset"].as_u64().unwrap() + read["lineCount"].as_u64().unwrap();
            if !read["hasMore"].as_bool().unwrap() {
                break;
            }
        }
        let numbers: Vec<String> = collected
            .into_iter()
            .filter(|row| !row.is_empty())
            .collect();
        assert_eq!(
            numbers,
            (1..=300).map(|n| n.to_string()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn prefix_rows_sit_above_live_rows_and_page_contiguously() {
        // A restored pane: 50 archived rows above a fresh emulator holding 100.
        let mut terminal = crate::ghostty::Terminal::new(20, 5, 10_000).expect("terminal");
        for line in 1..=100 {
            terminal.write(format!("{line}\r\n").as_bytes());
        }
        let prefix: Vec<String> = (1..=50).map(|n| format!("p{n}")).collect();
        let mut collected: Vec<String> = Vec::new();
        let mut offset = 0u64;
        let mut anchor = None;
        loop {
            let req = PageRequest {
                offset,
                anchor_total: anchor,
                lines: 32,
                ansi: false,
                unwrap: false,
                max_bytes: None,
            };
            let page = read_page_rows_with_prefix(&terminal, &prefix, &req).expect("rows");
            let reply = page_result(page, &req, "recent", "text");
            let read = &reply["read"];
            anchor.get_or_insert(read["totalLines"].as_u64().unwrap());
            let mut rows: Vec<String> = read["text"]
                .as_str()
                .unwrap()
                .lines()
                .map(str::to_owned)
                .collect();
            rows.extend(collected);
            collected = rows;
            offset = read["offset"].as_u64().unwrap() + read["lineCount"].as_u64().unwrap();
            if !read["hasMore"].as_bool().unwrap() {
                break;
            }
        }
        let expected: Vec<String> = (1..=50)
            .map(|n| format!("p{n}"))
            .chain((1..=100).map(|n| n.to_string()))
            .collect();
        let got: Vec<String> = collected
            .into_iter()
            .filter(|row| !row.is_empty())
            .collect();
        assert_eq!(got, expected);
    }

    #[test]
    fn live_output_after_the_first_page_shifts_the_window_across_the_prefix_boundary() {
        let mut terminal = crate::ghostty::Terminal::new(20, 5, 10_000).expect("terminal");
        for line in 1..=10 {
            terminal.write(format!("{line}\r\n").as_bytes());
        }
        // The live buffer holds 10 written rows PLUS the trailing cursor row
        // the final "\r\n" opened, so the merged total is 5 + 11.
        let prefix: Vec<String> = (1..=5).map(|n| format!("p{n}")).collect();
        let first = PageRequest {
            offset: 0,
            anchor_total: None,
            lines: 100,
            ansi: false,
            unwrap: false,
            max_bytes: None,
        };
        let page = read_page_rows_with_prefix(&terminal, &prefix, &first).expect("rows");
        assert_eq!(page.total, 16); // 5 archived + 10 live + trailing cursor row
        let reply = page_result(page, &first, "recent", "text");
        let anchor = reply["read"]["totalLines"].as_u64().unwrap();
        let rows: Vec<&str> = reply["read"]["text"].as_str().unwrap().lines().collect();
        assert_eq!(rows.first(), Some(&"p1"));
        // 3 new live rows arrive; a follow-up page anchored at the first page
        // must return the SAME logical window (still ending at live row 10),
        // not lose or duplicate the archived/live boundary.
        for line in 11..=13 {
            terminal.write(format!("{line}\r\n").as_bytes());
        }
        let second = PageRequest {
            offset: 0,
            anchor_total: Some(anchor),
            lines: 100,
            ansi: false,
            unwrap: false,
            max_bytes: None,
        };
        let page = read_page_rows_with_prefix(&terminal, &prefix, &second).expect("rows");
        assert_eq!(page.total, 19); // 3 more live rows (each opened a new row)
        let reply = page_result(page, &second, "recent", "text");
        let rows: Vec<&str> = reply["read"]["text"].as_str().unwrap().lines().collect();
        assert_eq!(rows.first(), Some(&"p1"));
        // The anchored window is the SAME logical range as the first page.
        // Its last logical row was the first page's trailing (blank) cursor
        // row — exactly where "11" then landed, so that row is now filled.
        // No boundary loss, no duplication.
        let non_empty_last = rows.iter().rev().find(|row| !row.is_empty()).copied();
        assert_eq!(non_empty_last, Some("11"));
    }

    /// 그림 자리표시 칸(행·열 결합 문자 포함)은 같은 칸 수의 빈칸이 되고, 다른 글자·스타일·결합 문자는 남는다.
    #[test]
    fn image_placeholders_become_blanks_of_the_same_width() {
        let mut terminal = crate::ghostty::Terminal::new(20, 5, 1_000).expect("terminal");
        let cell = "\u{10eeee}\u{0369}\u{0305}";
        terminal.write(
            format!("ab\x1b[38;2;1;2;3m{cell}{cell}\u{10eeee}\x1b[0mcd e\u{0305}").as_bytes(),
        );
        let ansi = terminal
            .read_ansi_screen((0, 0), (19, 0), false, false)
            .expect("ansi");
        assert!(ansi.contains('\u{10eeee}'));
        let blanked = blank_placeholders(ansi);
        assert!(!blanked.contains('\u{10eeee}') && !blanked.contains('\u{0369}'));
        assert!(blanked.contains("38;2;1;2;3m   "), "{blanked:?}");
        assert!(blanked.contains("cd e\u{0305}"), "{blanked:?}");
        let rows = read_recent_rows(&terminal, 5).expect("rows");
        assert_eq!(rows[0], "ab   cd e\u{0305}");
    }

    #[test]
    fn read_recent_rows_returns_the_newest_rows_oldest_first() {
        let mut terminal = crate::ghostty::Terminal::new(20, 5, 1_000).expect("terminal");
        for line in 1..=40 {
            terminal.write(format!("{line}\r\n").as_bytes());
        }
        // 41 buffer rows: 1..=40 written plus the trailing cursor row, so the
        // newest 11 rows are 31..=40 and that (empty) cursor row.
        let rows = read_recent_rows(&terminal, 11).expect("rows");
        let numbers: Vec<String> = rows.into_iter().filter(|row| !row.is_empty()).collect();
        assert_eq!(
            numbers,
            (31..=40).map(|n| n.to_string()).collect::<Vec<_>>()
        );
    }
}
