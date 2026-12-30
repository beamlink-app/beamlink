//! 페이스 — 지금 속도로 쓰면 리셋 때 몇 % 를 쓰게 될지 예상한다.
//!
//! 수식: 창 시작 = 리셋 - 창 길이, 경과 비율 = 경과 / 창 길이, 사용 속도 = 사용률 / 경과,
//! 예상 = 속도 × 창 길이. 예상 ≤ 80 이면 여유(ahead), ≤ 100 이면 맞춤(onTrack), 넘으면 부족(behind).
//! 반올림은 JS `Math.round`(.5 는 +무한대 쪽).

use crate::Row;
use crate::values::{clamp, js_round};

/// 페이스 상태.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaceStatus {
    Ahead,
    OnTrack,
    Behind,
}

impl PaceStatus {
    /// 상태 이름(`ahead`·`onTrack`·`behind`).
    pub fn as_str(self) -> &'static str {
        match self {
            PaceStatus::Ahead => "ahead",
            PaceStatus::OnTrack => "onTrack",
            PaceStatus::Behind => "behind",
        }
    }
}

/// 페이스 계산 결과.
#[derive(Clone, Debug, PartialEq)]
pub struct Pace {
    pub status: PaceStatus,
    pub projected_used_percent: f64,
    pub projected_left_percent: f64,
    /// 리셋 전에 다 쓰게 되면 남은 초.
    pub runs_out_in_secs: Option<f64>,
    /// 경과 비율보다 많이 쓴 만큼(%).
    pub deficit_percent: Option<f64>,
    /// `Runs out in 1h 0m` · `30% in deficit` · `80% used at reset` · `10% left at reset`.
    pub detail: String,
}

/// 페이스를 계산한다. 창 길이가 0 이하이거나, 창 밖 시각이거나, 경과 5% 미만에 이미 쓴 경우 `None`.
pub fn pace(used_percent: f64, reset_at_ms: i64, period_secs: f64, now_ms: i64) -> Option<Pace> {
    if period_secs.is_nan() || period_secs <= 0.0 {
        return None;
    }
    let used = clamp(used_percent, 0.0, 100.0);
    if used >= 100.0 {
        return Some(fixed(PaceStatus::Behind, 100.0, "100% used at reset"));
    }
    let start_ms = reset_at_ms as f64 - period_secs * 1000.0;
    let elapsed = (now_ms as f64 - start_ms) / 1000.0;
    let remaining = (reset_at_ms - now_ms) as f64 / 1000.0;
    if elapsed <= 0.0 || remaining <= 0.0 {
        return None;
    }
    let fraction = elapsed / period_secs;
    if fraction < 0.05 {
        return (used == 0.0).then(|| fixed(PaceStatus::Ahead, 0.0, "0% used at reset"));
    }
    let rate = used / elapsed;
    let projected = rate * period_secs;
    let projected_used = clamp(js_round(projected), 0.0, 100.0);
    let projected_left = clamp(100.0 - js_round(projected), 0.0, 100.0);
    let status = if projected <= 80.0 {
        PaceStatus::Ahead
    } else if projected <= 100.0 {
        PaceStatus::OnTrack
    } else {
        PaceStatus::Behind
    };
    let deficit_raw = used - fraction * 100.0;
    let deficit = (deficit_raw > 0.0).then(|| clamp(js_round(deficit_raw), 0.0, 100.0));
    let eta = (status == PaceStatus::Behind && rate > 0.0).then(|| (100.0 - used) / rate);
    let runs_out = eta.filter(|eta| *eta > 0.0 && *eta < remaining);
    let detail = if let Some(secs) = runs_out {
        format!("Runs out in {}", format_duration(secs))
    } else if let Some(deficit) = deficit.filter(|deficit| *deficit > 0.0) {
        format!("{deficit}% in deficit")
    } else if status == PaceStatus::Ahead {
        format!("{projected_used}% used at reset")
    } else {
        format!("{projected_left}% left at reset")
    };
    Some(Pace {
        status,
        projected_used_percent: projected_used,
        projected_left_percent: projected_left,
        runs_out_in_secs: runs_out,
        deficit_percent: deficit,
        detail,
    })
}

/// 팝오버 규칙: 사용률·리셋·창 길이가 모두 있을 때만 행의 페이스를 계산한다(기준 시각은 수집 시각).
pub fn row_pace(row: &Row, fetched_at_ms: i64) -> Option<Pace> {
    let period = row.period_secs.filter(|period| *period != 0.0)?;
    pace(row.percent?, row.reset_at?, period, fetched_at_ms)
}

/// `1h 5m`·`45m`(분 단위 반올림).
pub fn format_duration(secs: f64) -> String {
    let total = js_round(secs / 60.0).max(0.0) as i64;
    let (hours, minutes) = (total / 60, total % 60);
    if hours > 0 {
        format!("{hours}h {minutes}m")
    } else {
        format!("{minutes}m")
    }
}

fn fixed(status: PaceStatus, projected_used: f64, detail: &str) -> Pace {
    Pace {
        status,
        projected_used_percent: projected_used,
        projected_left_percent: 100.0 - projected_used,
        runs_out_in_secs: None,
        deficit_percent: None,
        detail: detail.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::utc_ms;

    const HOUR: i64 = 3_600_000;

    #[test]
    fn hand_computed_goldens() {
        let reset = utc_ms(2026, 6, 4, 13, 0, 0, 0);
        // 64% 사용, 5시간 창 중 4시간 경과: 64 / 0.8 = 80 → ahead, "80% used at reset".
        let ahead = pace(64.0, reset, 18_000.0, reset - HOUR).unwrap();
        assert_eq!(ahead.status, PaceStatus::Ahead);
        assert_eq!(ahead.detail, "80% used at reset");
        assert_eq!(ahead.deficit_percent, None);
        // 45% 사용, 절반 경과: 예상 90 → onTrack, 남음 10.
        let on_track = pace(45.0, reset, 18_000.0, reset - 9_000_000).unwrap();
        assert_eq!(on_track.status, PaceStatus::OnTrack);
        assert_eq!(on_track.detail, "10% left at reset");
        // 50% 사용, 1시간 경과(20%): 예상 250 → behind, 부족 30, 남은 3600초 안에 소진 → "Runs out in 1h 0m".
        let behind = pace(50.0, reset, 18_000.0, reset - 4 * HOUR).unwrap();
        assert_eq!(behind.status, PaceStatus::Behind);
        assert_eq!(behind.projected_used_percent, 100.0);
        assert_eq!(behind.projected_left_percent, 0.0);
        assert_eq!(behind.deficit_percent, Some(30.0));
        assert_eq!(behind.runs_out_in_secs, Some(3600.0));
        assert_eq!(behind.detail, "Runs out in 1h 0m");
        // 10.25% 사용, 절반 경과: 예상 20.5 → JS round 21.
        let half = pace(10.25, reset, 18_000.0, reset - 9_000_000).unwrap();
        assert_eq!(half.projected_used_percent, 21.0);
        assert_eq!(half.detail, "21% used at reset");
        // 경과 비율 5% 미만: 0% 면 "0% used at reset", 아니면 계산 안 함.
        assert_eq!(
            pace(0.0, reset, 18_000.0, reset - 18_000_000 + 60_000)
                .unwrap()
                .detail,
            "0% used at reset"
        );
        assert_eq!(
            pace(1.0, reset, 18_000.0, reset - 18_000_000 + 60_000),
            None
        );
        assert_eq!(
            pace(100.0, reset, 18_000.0, reset - HOUR).unwrap().detail,
            "100% used at reset"
        );
        assert_eq!(pace(10.0, reset, 18_000.0, reset + 1), None);
        assert_eq!(pace(10.0, reset, 0.0, reset - HOUR), None);
    }

    #[test]
    fn deficit_without_running_out() {
        // 60% 사용, 40% 경과(5시간 창 중 2시간): 예상 150 → behind, 부족 60 - 40 = 20.
        // 소진 ETA = 40 / (60 / 7200) = 4800초 < 남은 10800초라 소진 문구가 부족 문구보다 먼저 나온다.
        let reset = utc_ms(2026, 6, 4, 13, 0, 0, 0);
        let pace_value = pace(60.0, reset, 18_000.0, reset - 3 * HOUR).unwrap();
        assert_eq!(pace_value.detail, "Runs out in 1h 20m");
        assert_eq!(pace_value.deficit_percent, Some(20.0));
        assert_eq!(format_duration(59.0 * 60.0 + 29.0), "59m");
        assert_eq!(format_duration(90.0 * 60.0), "1h 30m");
    }
}
