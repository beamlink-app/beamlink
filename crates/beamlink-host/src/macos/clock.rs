//! 로컬 시각 쪼개기(`localtime_r`) — 노트 메모 머리줄처럼 사람이 읽는 시각에 쓴다.

/// 유닉스 초 → 로컬 (년, 월, 일, 시, 분). 실패하면 UTC 로 계산한 값.
pub fn local_parts(epoch_secs: i64) -> (i32, u32, u32, u32, u32) {
    let time = epoch_secs as libc::time_t;
    // SAFETY: tm 은 0 으로 채운 값으로 시작하고, localtime_r 은 넘긴 두 포인터만 쓴다(재진입 안전).
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let ok = unsafe { !libc::localtime_r(&time, &mut tm).is_null() };
    if !ok {
        // SAFETY: 위와 같다.
        unsafe { libc::gmtime_r(&time, &mut tm) };
    }
    (
        tm.tm_year + 1900,
        (tm.tm_mon + 1) as u32,
        tm.tm_mday as u32,
        tm.tm_hour as u32,
        tm.tm_min as u32,
    )
}

/// 지금 로컬 시각 `YYYY-MM-DD HH:MM`.
pub fn local_minute_stamp() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    local_minute_stamp_at(now)
}

/// 유닉스 초 `at` 의 로컬 시각 `YYYY-MM-DD HH:MM`.
pub fn local_minute_stamp_at(at: i64) -> String {
    let (y, mo, d, h, mi) = local_parts(at);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamps_have_the_minute_shape() {
        let stamp = local_minute_stamp();
        assert_eq!(stamp.len(), 16, "{stamp}");
        assert_eq!(
            (&stamp[4..5], &stamp[10..11], &stamp[13..14]),
            ("-", " ", ":")
        );
        let (y, mo, d, _, _) = local_parts(0);
        assert!(y == 1970 || y == 1969, "{y}");
        assert!((1..=12).contains(&mo) && (1..=31).contains(&d));
    }
}
