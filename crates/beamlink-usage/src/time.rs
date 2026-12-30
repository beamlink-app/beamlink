//! 날짜 도구 — 외부 crate 없이 UTC 달력 계산, ISO 8601 읽기·쓰기, HTTP 날짜 읽기, `HH:MM` 시각 문구를 만든다.
//!
//! 시각은 모두 Unix epoch 밀리초(`i64`)로 다룬다. 지역 시각은 호출자가 넘기는 UTC 오프셋(초)으로만
//! 계산하므로 이 모듈은 시스템 시간대를 읽지 않는다.

/// 하루의 밀리초.
pub const DAY_MS: i64 = 86_400_000;

/// 그레고리력 날짜(월 1~12)를 1970-01-01 기준 일수로 바꾼다.
pub fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year - era * 400;
    let mp = i64::from((month + 9) % 12);
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// 1970-01-01 기준 일수를 (연, 월 1~12, 일)로 바꾼다.
pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// 윤년이면 참.
pub fn is_leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

/// 그 달의 날 수(월 1~12).
pub fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if is_leap(year) => 29,
        _ => 28,
    }
}

/// UTC 날짜·시각을 epoch 밀리초로 바꾼다(월 1~12).
pub fn utc_ms(
    year: i64,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
    milli: u32,
) -> i64 {
    days_from_civil(year, month, day) * DAY_MS
        + i64::from(hour) * 3_600_000
        + i64::from(minute) * 60_000
        + i64::from(second) * 1000
        + i64::from(milli)
}

/// 요일(0 = 일요일 … 6 = 토요일).
pub fn weekday(ms: i64) -> u32 {
    (ms.div_euclid(DAY_MS) + 4).rem_euclid(7) as u32
}

/// `2026-06-04T13:00:00.000Z` 꼴(JS `toISOString`과 같은 모양, 연도 0~9999)로 쓴다.
pub fn to_iso(ms: i64) -> String {
    let days = ms.div_euclid(DAY_MS);
    let rest = ms.rem_euclid(DAY_MS);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rest / 3_600_000,
        rest / 60_000 % 60,
        rest / 1000 % 60,
        rest % 1000
    )
}

/// 지역 시각 `HH:MM`(24시간)을 만든다. `offset_secs`는 그 순간의 UTC 오프셋이다.
pub fn format_clock(ms: i64, offset_secs: i32) -> String {
    let local = ms + i64::from(offset_secs) * 1000;
    let rest = local.rem_euclid(DAY_MS);
    format!("{:02}:{:02}", rest / 3_600_000, rest / 60_000 % 60)
}

/// ISO 8601 또는 HTTP 날짜 문구를 읽는다. 둘 다 아니면 `None`.
pub fn parse_date_text(text: &str) -> Option<i64> {
    let text = text.trim();
    parse_iso(text).or_else(|| parse_http_date(text))
}

/// ISO 8601 날짜를 읽는다: `YYYY[-MM[-DD]][(T| )HH:MM[:SS[.fff]]][Z|±HH[:]MM|±HH]`.
///
/// 오프셋이 없으면 UTC로 본다(날짜만 있는 경우 JS 와 같고, 시각이 있는 경우 JS 는 지역 시각으로
/// 읽지만 제공자 응답은 모두 오프셋을 붙이므로 UTC 로 고정한다).
pub fn parse_iso(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    let mut at = 0;
    let year = i64::from(read_digits(bytes, &mut at, 4)?);
    let (mut month, mut day) = (1, 1);
    if eat(bytes, &mut at, b'-') {
        month = read_digits(bytes, &mut at, 2)?;
        if eat(bytes, &mut at, b'-') {
            day = read_digits(bytes, &mut at, 2)?;
        }
    }
    let (mut hour, mut minute, mut second, mut milli) = (0, 0, 0, 0);
    let mut offset_min: i64 = 0;
    if at < bytes.len() && matches!(bytes[at], b'T' | b't' | b' ') {
        at += 1;
        hour = read_digits(bytes, &mut at, 2)?;
        if !eat(bytes, &mut at, b':') {
            return None;
        }
        minute = read_digits(bytes, &mut at, 2)?;
        if eat(bytes, &mut at, b':') {
            second = read_digits(bytes, &mut at, 2)?;
            if at < bytes.len() && matches!(bytes[at], b'.' | b',') {
                at += 1;
                let start = at;
                while at < bytes.len() && bytes[at].is_ascii_digit() {
                    at += 1;
                }
                if at == start {
                    return None;
                }
                let mut value = 0;
                for index in 0..3 {
                    let digit = bytes
                        .get(start + index)
                        .filter(|_| start + index < at)
                        .map_or(0, |b| u32::from(b - b'0'));
                    value = value * 10 + digit;
                }
                milli = value;
            }
        }
        if at < bytes.len() {
            match bytes[at] {
                b'Z' | b'z' => at += 1,
                sign @ (b'+' | b'-') => {
                    at += 1;
                    let hours = i64::from(read_digits(bytes, &mut at, 2)?);
                    eat(bytes, &mut at, b':');
                    let minutes = if at < bytes.len() {
                        i64::from(read_digits(bytes, &mut at, 2)?)
                    } else {
                        0
                    };
                    if hours > 23 || minutes > 59 {
                        return None;
                    }
                    offset_min = (hours * 60 + minutes) * if sign == b'-' { -1 } else { 1 };
                }
                _ => return None,
            }
        }
    }
    if at != bytes.len() {
        return None;
    }
    if !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month) {
        return None;
    }
    if hour > 24
        || minute > 59
        || second > 59
        || (hour == 24 && (minute, second, milli) != (0, 0, 0))
    {
        return None;
    }
    Some(utc_ms(year, month, day, hour, minute, second, milli) - offset_min * 60_000)
}

pub(crate) const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];

/// HTTP 날짜(`Wed, 21 Oct 2015 07:28:00 GMT`, 요일 생략 가능)를 읽는다.
pub fn parse_http_date(text: &str) -> Option<i64> {
    let mut tokens: Vec<&str> = text.split_whitespace().collect();
    if tokens.first().is_some_and(|first| first.ends_with(',')) {
        tokens.remove(0);
    }
    let [day, month, year, clock, zone] = tokens.as_slice() else {
        return None;
    };
    let day: u32 = day.parse().ok()?;
    let month = MONTHS
        .iter()
        .position(|name| month.eq_ignore_ascii_case(name))? as u32
        + 1;
    let year: i64 = year.parse().ok()?;
    let mut parts = clock.split(':');
    let hour: u32 = parts.next()?.parse().ok()?;
    let minute: u32 = parts.next()?.parse().ok()?;
    let second: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !matches!(*zone, "GMT" | "UTC" | "+0000" | "Z") {
        return None;
    }
    if day == 0 || day > days_in_month(year, month) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    Some(utc_ms(year, month, day, hour, minute, second.min(59), 0))
}

fn read_digits(bytes: &[u8], at: &mut usize, count: usize) -> Option<u32> {
    let slice = bytes.get(*at..*at + count)?;
    if !slice.iter().all(u8::is_ascii_digit) {
        return None;
    }
    *at += count;
    Some(
        slice
            .iter()
            .fold(0, |acc, b| acc * 10 + u32::from(b - b'0')),
    )
}

fn eat(bytes: &[u8], at: &mut usize, expected: u8) -> bool {
    if bytes.get(*at) == Some(&expected) {
        *at += 1;
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_round_trips_across_eras() {
        for days in [-719_468, -1, 0, 1, 10_957, 20_000, 2_932_896] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days);
        }
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
    }

    #[test]
    fn iso_reads_and_writes_like_to_iso_string() {
        let ms = parse_iso("2026-06-04T13:00:00.000Z").unwrap();
        assert_eq!(to_iso(ms), "2026-06-04T13:00:00.000Z");
        assert_eq!(parse_iso("2026-06-04T22:00:00+09:00"), Some(ms));
        assert_eq!(parse_iso("2026-06-04T08:00:00-0500"), Some(ms));
        assert_eq!(parse_iso("2026-06-04 13:00Z"), Some(ms));
        assert_eq!(parse_iso("2026-06-04T13:00:00.123456Z"), Some(ms + 123));
        assert_eq!(
            parse_iso("2026-07-01"),
            Some(utc_ms(2026, 7, 1, 0, 0, 0, 0))
        );
        assert_eq!(parse_iso("2026-02-30"), None);
        assert_eq!(parse_iso("2026-06-04T13:00:00Zjunk"), None);
        assert_eq!(parse_iso("soon"), None);
    }

    #[test]
    fn http_dates_and_clock_text() {
        assert_eq!(
            parse_http_date("Wed, 21 Oct 2015 07:28:00 GMT"),
            Some(utc_ms(2015, 10, 21, 7, 28, 0, 0))
        );
        assert_eq!(
            parse_date_text(" 21 Oct 2015 07:28:00 GMT "),
            Some(utc_ms(2015, 10, 21, 7, 28, 0, 0))
        );
        assert_eq!(parse_http_date("Wed, 21 Foo 2015 07:28:00 GMT"), None);
        let ms = utc_ms(2026, 10, 11, 10, 5, 0, 0);
        assert_eq!(format_clock(ms, 0), "10:05");
        assert_eq!(format_clock(ms, 9 * 3600), "19:05");
        assert_eq!(format_clock(ms, -11 * 3600), "23:05");
        assert_eq!(weekday(utc_ms(2026, 6, 8, 12, 0, 0, 0)), 1);
    }
}
