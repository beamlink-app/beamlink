//! 제공자 응답 파서 — 응답 JSON 을 사용량 행([`Row`])과 요금제 이름으로 바꾼다.
//!
//! 네트워크·파일을 건드리지 않는 순수 함수라 골든 시험으로 고정한다.

use beamlink_protocol::Json;

use crate::Row;
use crate::time::{self, DAY_MS};
use crate::values::{
    V, capitalize_words, clamp, currency, detail, display_label, first_date, first_number,
    first_truthy_string, format_number, js_round, percent, to_fixed, upper_string,
};

/// 파서 결과: 행과 요금제 이름(없으면 빈 문자열).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Parsed {
    pub rows: Vec<Row>,
    pub plan: String,
}

impl Parsed {
    fn new(rows: Vec<Row>, plan: String) -> Self {
        Parsed { rows, plan }
    }
}

/// 행 하나를 만든다(퍼센트는 0~100 으로 자른다).
pub fn row(
    label: &str,
    value: Option<f64>,
    reset_at: Option<i64>,
    detail: Option<String>,
    period_secs: Option<f64>,
) -> Row {
    Row {
        id: label.to_string(),
        label: label.to_string(),
        percent: value.map(|value| clamp(value, 0.0, 100.0)),
        reset_at,
        detail,
        period_secs,
    }
}

fn used_text(value: Option<f64>) -> Option<String> {
    value.map(|value| format!("{}% used", format_number(value)))
}

/// 공통 창 파서(`monthly`·`daily` 같은 키 아래 used/limit/reset).
pub fn generic_windows(payload: V<'_>, definitions: &[(&str, &str)]) -> Vec<Row> {
    definitions
        .iter()
        .filter_map(|(key, label)| {
            let window = payload.get(key);
            if !window.truthy() {
                return None;
            }
            let used = first_number(window, &["used", "usage", "consumed", "current", "spent"]);
            let limit = first_number(window, &["limit", "max", "quota", "total", "entitlement"]);
            let reset_at = first_date(
                window,
                &[
                    "reset_at",
                    "resets_at",
                    "resetAt",
                    "reset",
                    "window_end",
                    "period_end",
                    "end_time",
                    "quota_reset_date",
                    "limited_user_reset_date",
                ],
            );
            if used.is_none() && limit.is_none() && reset_at.is_none() {
                return None;
            }
            Some(row(
                label,
                percent(used, limit),
                reset_at,
                detail(used, limit),
                None,
            ))
        })
        .collect()
}

/// Claude `/api/oauth/usage`.
pub fn claude(payload: &Json) -> Parsed {
    let p = V::of(payload);
    let plan = first_truthy_string(&[
        p.get("plan").get("display_name"),
        p.get("plan").get("name"),
        p.get("plan"),
        p.get("plan_name"),
        p.get("planName"),
        p.get("subscription").get("plan"),
    ]);
    let mut rows: Vec<Row> = [
        ("five_hour", "5h", 18_000.0),
        ("seven_day", "7d", 604_800.0),
        ("seven_day_sonnet", "7d Sonnet", 604_800.0),
        ("seven_day_omelette", "7d Omelette", 604_800.0),
    ]
    .iter()
    .filter_map(|(key, label, period)| {
        let window = p.get(key);
        if !window.truthy() {
            return None;
        }
        let value = first_number(window, &["utilization", "used_percent", "usedPercent"]);
        let reset_at = first_date(window, &["resets_at", "reset_at", "resetAt", "window_end"]);
        if value.is_none() && reset_at.is_none() {
            return None;
        }
        Some(row(label, value, reset_at, used_text(value), Some(*period)))
    })
    .collect();
    for limit in p.get("limits").items() {
        if limit.get("kind").as_str() != Some("weekly_scoped") {
            continue;
        }
        let Some(model) = limit
            .get("scope")
            .get("model")
            .get("display_name")
            .non_empty()
        else {
            continue;
        };
        let label = format!("7d {model}");
        if rows.iter().any(|existing| existing.label == label) {
            continue;
        }
        let value = first_number(limit, &["percent", "utilization"]);
        let reset_at = first_date(limit, &["resets_at", "reset_at"]);
        if value.is_none() && reset_at.is_none() {
            continue;
        }
        rows.push(row(
            &label,
            value,
            reset_at,
            used_text(value),
            Some(604_800.0),
        ));
    }
    Parsed::new(rows, plan)
}

/// Claude CLI `/usage` 글(`Current session: 54% used · … · resets Dec 23 at 4:40pm (Asia/Seoul)`).
/// CLI 는 이 Mac 의 시간대로 쓴다 — `offset_at` 은 그 순간의 UTC 오프셋(초).
pub fn claude_usage_text(text: &str, now_ms: i64, offset_at: &dyn Fn(i64) -> i32) -> Vec<Row> {
    text.lines()
        .filter_map(|line| {
            let (name, rest) = line.trim().split_once(": ")?;
            let (label, period) = if name == "Current session" {
                ("5h".to_string(), 18_000.0)
            } else {
                let scope = name.strip_prefix("Current week")?.trim();
                let scope = scope.trim_matches(|c| c == '(' || c == ')');
                let label = match scope.strip_suffix(" only").unwrap_or(scope) {
                    "" | "all models" => "7d".to_string(),
                    model => format!("7d {model}"),
                };
                (label, 604_800.0)
            };
            let (value, tail) = rest.split_once("% used")?;
            let value = value.trim().parse::<f64>().ok().filter(|v| v.is_finite())?;
            let reset_at = tail
                .split_once("resets ")
                .and_then(|(_, at)| claude_reset(at, now_ms, offset_at));
            Some(row(
                &label,
                Some(value),
                reset_at,
                used_text(Some(value)),
                Some(period),
            ))
        })
        .collect()
}

/// `Dec 23 at 4:40pm (…)`·`Aug 25, 8pm (…)`·`4:40pm (…)` → 시각. 해는 적혀 있지 않아 지금과 가까운 앞날로 본다.
fn claude_reset(text: &str, now_ms: i64, offset_at: &dyn Fn(i64) -> i32) -> Option<i64> {
    let text = text.split('(').next()?.replace(',', " ").to_lowercase();
    let words: Vec<&str> = text.split_whitespace().filter(|w| *w != "at").collect();
    let (clock, date) = words.split_last()?;
    let (clock, noon) = match clock.strip_suffix("pm") {
        Some(clock) => (clock, 12),
        None => (clock.strip_suffix("am")?, 0),
    };
    let (hour, minute) = clock.split_once(':').unwrap_or((clock, "0"));
    let (hour, minute): (u32, u32) = (hour.parse().ok()?, minute.parse().ok()?);
    if !(1..=12).contains(&hour) || minute > 59 {
        return None;
    }
    let local = |year: i64, month: u32, day: u32| {
        if day == 0 || day > time::days_in_month(year, month) {
            return None;
        }
        let wall = time::utc_ms(year, month, day, hour % 12 + noon, minute, 0, 0);
        // 벽시계 시각을 그 무렵의 오프셋으로 되돌린다.
        let guess = wall - i64::from(offset_at(wall)) * 1000;
        Some(wall - i64::from(offset_at(guess)) * 1000)
    };
    let today = (now_ms + i64::from(offset_at(now_ms)) * 1000).div_euclid(DAY_MS);
    let (year, month, day) = time::civil_from_days(today);
    match date {
        [] => {
            let at = local(year, month, day)?;
            Some(if at < now_ms { at + DAY_MS } else { at })
        }
        [month, day] => {
            let month = time::MONTHS
                .iter()
                .position(|name| month.starts_with(name))? as u32
                + 1;
            let day = day.parse().ok()?;
            let at = local(year, month, day)?;
            if at < now_ms - 180 * DAY_MS {
                local(year + 1, month, day)
            } else {
                Some(at)
            }
        }
        _ => None,
    }
}

/// Codex WHAM `/backend-api/wham/usage`.
pub fn codex(payload: &Json) -> Parsed {
    let p = V::of(payload);
    let raw_plan = first_truthy_string(&[
        p.get("plan_type"),
        p.get("planType"),
        p.get("account").get("plan"),
        p.get("plan"),
        p.get("plan_name"),
        p.get("planName"),
    ]);
    let plan = match raw_plan.to_lowercase().as_str() {
        "prolite" => "Pro 5x".to_string(),
        "pro" => "Pro 20x".to_string(),
        _ => raw_plan,
    };
    let rate_limit = p.get("rate_limit");
    if !rate_limit.truthy() {
        let rows = generic_windows(
            p,
            &[
                ("monthly", "Monthly"),
                ("daily", "Daily"),
                ("hourly", "Hourly"),
                ("current_billing_period", "Billing"),
            ],
        );
        return Parsed::new(rows, plan);
    }
    let rows = [
        codex_window(rate_limit.get("primary_window"), "5h"),
        codex_window(rate_limit.get("secondary_window"), "7d"),
        codex_window(
            p.get("code_review_rate_limit").get("primary_window"),
            "Reviews",
        ),
    ]
    .into_iter()
    .flatten()
    .collect();
    Parsed::new(rows, plan)
}

fn codex_window(window: V<'_>, fallback: &str) -> Option<Row> {
    if !window.truthy() {
        return None;
    }
    let value = first_number(window, &["used_percent"]);
    let reset_at = first_date(window, &["reset_at"]);
    let seconds = first_number(window, &["limit_window_seconds"]);
    if value.is_none() && reset_at.is_none() {
        return None;
    }
    let label = match seconds {
        Some(18_000.0) => "5h",
        Some(604_800.0) => {
            if fallback == "Reviews" {
                "Reviews"
            } else {
                "7d"
            }
        }
        _ => fallback,
    };
    Some(row(label, value, reset_at, used_text(value), seconds))
}

fn skip_ws(chars: &[char], mut at: usize) -> usize {
    while at < chars.len() && chars[at].is_whitespace() {
        at += 1;
    }
    at
}

/// `[0-9]+(?:\.[0-9]+)?`.
fn scan_number(chars: &[char], at: usize) -> Option<(f64, usize)> {
    let mut end = at;
    while end < chars.len() && chars[end].is_ascii_digit() {
        end += 1;
    }
    if end == at {
        return None;
    }
    if end + 1 < chars.len() && chars[end] == '.' && chars[end + 1].is_ascii_digit() {
        end += 1;
        while end < chars.len() && chars[end].is_ascii_digit() {
            end += 1;
        }
    }
    let text: String = chars[at..end].iter().collect();
    Some((text.parse().ok()?, end))
}

fn scan_word(chars: &[char], at: usize, word: &str) -> Option<usize> {
    let mut index = at;
    for expected in word.chars() {
        if index >= chars.len() || !chars[index].eq_ignore_ascii_case(&expected) {
            return None;
        }
        index += 1;
    }
    Some(index)
}

/// `\$a\s*/\s*\$b\s*remaining`(대소문자 무시) — 처음 맞는 자리.
fn amp_balance(chars: &[char]) -> Option<(f64, f64)> {
    (0..chars.len())
        .filter(|&at| chars[at] == '$')
        .find_map(|at| {
            let (remaining, next) = scan_number(chars, at + 1)?;
            let next = skip_ws(chars, next);
            if chars.get(next) != Some(&'/') {
                return None;
            }
            let next = skip_ws(chars, next + 1);
            if chars.get(next) != Some(&'$') {
                return None;
            }
            let (total, next) = scan_number(chars, next + 1)?;
            scan_word(chars, skip_ws(chars, next), "remaining")?;
            Some((remaining, total))
        })
}

/// `Individual credits:\s*\$n\s*remaining`(대소문자 무시).
fn amp_credits(chars: &[char]) -> Option<f64> {
    (0..chars.len()).find_map(|at| {
        let next = scan_word(chars, at, "individual credits:")?;
        let next = skip_ws(chars, next);
        if chars.get(next) != Some(&'$') {
            return None;
        }
        let (amount, next) = scan_number(chars, next + 1)?;
        scan_word(chars, skip_ws(chars, next), "remaining")?;
        Some(amount)
    })
}

/// Amp `userDisplayBalanceInfo`.
pub fn amp(payload: &Json) -> Parsed {
    let p = V::of(payload);
    let plan = first_truthy_string(&[
        p.get("plan"),
        p.get("plan_name"),
        p.get("planName"),
        p.get("subscription").get("plan"),
        p.get("product").get("name"),
    ]);
    let result = p.get("result");
    let Some(text) = result
        .get("displayText")
        .or(result.get("display_text"))
        .non_empty()
    else {
        return Parsed::new(Vec::new(), plan);
    };
    let chars: Vec<char> = text.chars().collect();
    let mut rows = Vec::new();
    if let Some((remaining, total)) = amp_balance(&chars) {
        let used = (total - remaining).max(0.0);
        rows.push(row(
            "Free balance",
            percent(Some(used), Some(total)),
            None,
            Some(format!("{}/{}", format_number(used), format_number(total))),
            None,
        ));
    }
    if let Some(amount) = amp_credits(&chars) {
        rows.push(row("Credits", None, None, Some(currency(amount)), None));
    }
    Parsed::new(rows, plan)
}

/// Antigravity `agy usage --json` 또는 `retrieveUserQuotaSummary`.
pub fn antigravity(payload: &Json) -> Vec<Row> {
    let p = V::of(payload);
    let groups = p
        .get("command")
        .get("data")
        .get("groups")
        .or_truthy(p.get("response").get("groups"))
        .or_truthy(p.get("groups"));
    let buckets: Vec<V<'_>> = groups
        .items()
        .into_iter()
        .flat_map(|group| group.get("buckets").items())
        .collect();
    [
        ("gemini-5h", "Session", 18_000.0),
        ("gemini-weekly", "Weekly", 604_800.0),
        ("3p-5h", "Claude", 18_000.0),
        ("3p-weekly", "Claude Weekly", 604_800.0),
    ]
    .iter()
    .filter_map(|(bucket_id, label, period)| {
        let bucket = buckets.iter().find(|bucket| {
            bucket.get("id").as_str() == Some(bucket_id)
                || bucket.get("bucketId").as_str() == Some(bucket_id)
        })?;
        let remaining = first_number(*bucket, &["remaining_fraction", "remainingFraction"])?;
        let used = clamp((1.0 - remaining) * 100.0, 0.0, 100.0);
        Some(row(
            label,
            Some(js_round(used)),
            first_date(*bucket, &["reset_time", "resetTime", "resetAt", "reset_at"]),
            Some(format!("{}/100", format_number(used))),
            Some(*period),
        ))
    })
    .collect()
}

/// Codex `codex app-server --stdio` JSON-RPC `account/rateLimits/read` 응답.
pub fn codex_rpc(payload: &Json) -> Parsed {
    let p = V::of(payload);
    let limits = p
        .get("result")
        .get("rateLimits")
        .or_truthy(p.get("rateLimits"));
    if !limits.is_object() {
        return Parsed::default();
    }
    let raw_plan = first_truthy_string(&[limits.get("planType"), limits.get("plan_type")]);
    let plan = match raw_plan.to_lowercase().as_str() {
        "prolite" => "Pro 5x".to_string(),
        "pro" => "Pro 20x".to_string(),
        _ => raw_plan,
    };
    let rows = [
        codex_rpc_window(limits.get("primary"), "5h"),
        codex_rpc_window(limits.get("secondary"), "7d"),
    ]
    .into_iter()
    .flatten()
    .collect();
    Parsed::new(rows, plan)
}

fn codex_rpc_window(window: V<'_>, fallback: &str) -> Option<Row> {
    if !window.is_object() {
        return None;
    }
    let value = first_number(window, &["usedPercent", "used_percent"]);
    let reset_at = first_date(window, &["resetsAt", "resetAt", "reset_at"]);
    let seconds = first_number(window, &["windowDurationMins", "window_duration_mins"])
        .map(|mins| mins * 60.0)
        .or_else(|| first_number(window, &["limit_window_seconds"]));
    if value.is_none() && reset_at.is_none() {
        return None;
    }
    let label = match seconds {
        Some(18_000.0) => "5h",
        Some(604_800.0) => "7d",
        Some(2_592_000.0) => "Monthly",
        _ => fallback,
    };
    Some(row(label, value, reset_at, used_text(value), seconds))
}

/// Amp CLI (`amp usage`) 텍스트 출력 파싱.
pub fn amp_text(text: &str) -> Vec<Row> {
    let chars: Vec<char> = text.chars().collect();
    let mut rows = Vec::new();
    if let Some((remaining, total)) = amp_balance(&chars) {
        let used = (total - remaining).max(0.0);
        rows.push(row(
            "Free balance",
            percent(Some(used), Some(total)),
            None,
            Some(format!("{}/{}", format_number(used), format_number(total))),
            None,
        ));
    }
    if let Some(amount) = amp_credits(&chars) {
        rows.push(row("Credits", None, None, Some(currency(amount)), None));
    }
    rows
}

/// OpenCode CLI (`opencode stats --models --cost --json`) 에서 `opencode-go` 제공자 비용 합계.
pub fn opencode_go_stats_cost(payload: &Json) -> Option<f64> {
    let models = V::of(payload).get("models").items();
    let mut matched = false;
    let mut total = 0.0;
    for entry in models {
        if entry.get("model").get("providerID").as_str() == Some("opencode-go") {
            matched = true;
            total += entry.get("cost").num().unwrap_or(0.0).max(0.0);
        }
    }
    matched.then(|| js_round(total * 10_000.0) / 10_000.0)
}

/*
 * Antigravity 자체 모델(Gemini) 사용량 파싱 (사용자 요청 2026-12-08)
 *
 * 변경 전 정책 - `retrieveUserQuotaSummary` 의 `gemini-5h`/`gemini-weekly` 만 읽었다. 3p(Claude/GPT) 그룹만
 *   내려오는 계정에서는 Gemini 자체 모델 사용량이 전혀 표시되지 않았다.
 * 변경 후 정책 - `retrieveUserQuota` 응답의 `buckets` 에서 `gemini*` 모델 버킷을 추출해 Pro 와 Flash/일반 풀이
 *   서로 다르면 `Gemini Pro`·`Gemini Flash` 로, 같은 풀을 쓰거나 하나만 있으면 `Gemini` 단일 행으로 만든다.
 * 변경 이유 - 요약 엔드포인트에 Gemini 그룹이 없는 계정에서도 자체 모델 사용량을 함께 보기 위해.
 * 영향 범위 - Antigravity 제공자의 행 목록(요약에 Gemini 행이 없을 때만 보강).
 */
/// Antigravity `retrieveUserQuota` 응답에서 Gemini 자체 모델 사용량 행을 만든다.
pub fn antigravity_gemini_models(payload: &Json) -> Vec<Row> {
    let p = V::of(payload);
    let buckets = p.get("response").get("buckets").or_truthy(p.get("buckets"));
    let mut pro: Option<(f64, Option<i64>)> = None;
    let mut other: Option<(f64, Option<i64>)> = None;
    for bucket in buckets.items() {
        let Some(model_id) = bucket.get("modelId").as_str() else {
            continue;
        };
        let lower = model_id.to_ascii_lowercase();
        if !lower.starts_with("gemini") {
            continue;
        }
        let Some(remaining) = bucket.get("remainingFraction").num() else {
            continue;
        };
        let reset = first_date(bucket, &["resetTime", "resetAt", "reset_at"]);
        let slot = if lower.contains("pro") {
            &mut pro
        } else {
            &mut other
        };
        // 같은 풀 안에서는 가장 많이 쓴(remaining 이 작은) 값을 대표로 쓴다.
        match slot {
            Some((cur_rem, cur_reset)) if remaining >= *cur_rem => {
                if cur_reset.is_none() {
                    *cur_reset = reset;
                }
            }
            _ => *slot = Some((remaining, reset)),
        }
    }
    let make = |label: &str, remaining: f64, reset: Option<i64>| {
        let used = clamp((1.0 - remaining) * 100.0, 0.0, 100.0);
        row(
            label,
            Some(js_round(used)),
            reset,
            Some(format!("{}/100", format_number(used))),
            Some(18_000.0),
        )
    };
    match (pro, other) {
        (Some((p_rem, p_rst)), Some((o_rem, o_rst))) => {
            if (p_rem - o_rem).abs() < 1e-4 && p_rst == o_rst {
                vec![make("Gemini", p_rem, p_rst)]
            } else {
                vec![
                    make("Gemini Pro", p_rem, p_rst),
                    make("Gemini Flash", o_rem, o_rst),
                ]
            }
        }
        (Some((rem, rst)), None) => vec![make("Gemini Pro", rem, rst)],
        (None, Some((rem, rst))) => vec![make("Gemini", rem, rst)],
        (None, None) => Vec::new(),
    }
}

/// Copilot `copilot_internal/user`.
pub fn copilot(payload: &Json) -> Parsed {
    let p = V::of(payload);
    let plan = first_truthy_string(&[
        p.get("copilot_plan"),
        p.get("plan"),
        p.get("plan_name"),
        p.get("planName"),
        p.get("product").get("name"),
        p.get("subscription").get("plan"),
    ]);
    let quota_reset = first_date(p, &["quota_reset_date"]);
    let limited_reset = first_date(p, &["limited_user_reset_date"]);
    let Some(reset_at) = quota_reset.or(limited_reset) else {
        return Parsed::new(Vec::new(), plan);
    };
    let mut rows = Vec::new();
    for (key, item) in p.get("quota_snapshots").entries() {
        let limit = first_number(item, &["entitlement", "quota", "limit"]);
        let remaining = first_number(item, &["remaining"]);
        let used = limit
            .zip(remaining)
            .map(|(limit, remaining)| limit - remaining);
        let value = match first_number(item, &["percent_remaining"]) {
            Some(left) => Some(clamp(100.0 - left, 0.0, 100.0)),
            None => percent(used, limit),
        };
        rows.push(row(
            &display_label(key),
            value,
            Some(reset_at),
            detail(used, limit),
            Some(2_592_000.0),
        ));
    }
    let limited = p.get("limited_user_quotas");
    let monthly = p.get("monthly_quotas");
    if let Some(limited_reset) = limited_reset.filter(|_| limited.truthy() && monthly.truthy()) {
        for (key, label) in [("chat", "Chat"), ("completions", "Completions")] {
            let remaining = first_number(limited, &[key]);
            let total = first_number(monthly, &[key]);
            if let (Some(remaining), Some(total)) = (remaining, total)
                && total > 0.0
            {
                let used = (total - remaining).max(0.0);
                rows.push(row(
                    label,
                    percent(Some(used), Some(total)),
                    Some(limited_reset),
                    detail(Some(used), Some(total)),
                    Some(2_592_000.0),
                ));
            }
        }
    }
    rows.retain(|item| item.percent.is_some() || item.reset_at.is_some() || item.detail.is_some());
    Parsed::new(rows, plan)
}

fn unix_seconds(value: V<'_>) -> Option<i64> {
    let seconds = value.num()?;
    let ms = seconds * 1000.0;
    (ms.is_finite() && ms.abs() <= 8.64e15).then_some(ms.trunc() as i64)
}

/// Devin `GetUserStatus`.
pub fn devin(payload: &Json) -> Parsed {
    let status = V::of(payload).get("userStatus").get("planStatus");
    let info = status.get("planInfo");
    let plan = info
        .get("planName")
        .non_empty()
        .unwrap_or_else(|| "Unknown".to_string());
    let hide_daily = info.get("hideDailyQuota").truthy();
    let mut rows = Vec::new();
    let daily = status.get("dailyQuotaRemainingPercent").num();
    if !hide_daily && let Some(remaining) = daily {
        let used = clamp(100.0 - remaining, 0.0, 100.0);
        rows.push(row(
            "Daily quota",
            Some(used),
            unix_seconds(status.get("dailyQuotaResetAtUnix")),
            Some(format!("{}/100", format_number(used))),
            Some(86_400.0),
        ));
    }
    let weekly = status
        .get("weeklyQuotaRemainingPercent")
        .num()
        .or(if hide_daily { daily } else { None });
    if let Some(remaining) = weekly {
        let used = clamp(100.0 - remaining, 0.0, 100.0);
        rows.push(row(
            "Weekly quota",
            Some(used),
            unix_seconds(status.get("weeklyQuotaResetAtUnix")),
            Some(format!("{}/100", format_number(used))),
            Some(604_800.0),
        ));
    }
    if let Some(balance) = status.get("overageBalanceMicros").num() {
        rows.push(row(
            "Extra usage balance",
            None,
            None,
            Some(currency(balance.max(0.0) / 1_000_000.0)),
            None,
        ));
    }
    Parsed::new(rows, plan)
}

struct Quota {
    used: f64,
    limit: f64,
    reset_at: Option<i64>,
}

fn kimi_quota(item: V<'_>) -> Option<Quota> {
    if !item.truthy() {
        return None;
    }
    let limit = first_number(item, &["limit", "max", "total"]).filter(|limit| *limit > 0.0)?;
    let direct = first_number(item, &["used", "current"]);
    let remaining = first_number(item, &["remaining", "remains", "left"]);
    let used = direct.or(remaining.map(|remaining| (limit - remaining).max(0.0)))?;
    Some(Quota {
        used: used.min(limit),
        limit,
        reset_at: first_date(item, &["resetTime", "reset_at", "resetAt", "reset_time"]),
    })
}

fn kimi_window_ms(window: V<'_>) -> Option<f64> {
    let duration = first_number(window, &["duration"]).filter(|duration| *duration != 0.0)?;
    let unit = upper_string(window, &["timeUnit", "time_unit"]);
    if unit.is_empty() {
        return None;
    }
    if unit.contains("MINUTE") {
        Some(duration * 60_000.0)
    } else if unit.contains("HOUR") {
        Some(duration * 3_600_000.0)
    } else if unit.contains("DAY") {
        Some(duration * 86_400_000.0)
    } else if unit.contains("SECOND") {
        Some(duration * 1000.0)
    } else {
        None
    }
}

fn quota_row(label: &str, quota: &Quota, period_ms: Option<f64>) -> Row {
    let value = percent(Some(quota.used), Some(quota.limit));
    row(
        label,
        value,
        quota.reset_at,
        used_text(value),
        period_ms.filter(|ms| *ms != 0.0).map(|ms| ms / 1000.0),
    )
}

/// Kimi `/coding/v1/usages`.
pub fn kimi(payload: &Json) -> Parsed {
    let p = V::of(payload);
    let level = p.get("user").get("membership").get("level");
    let plan = if level.truthy() {
        let text = level.js_string().unwrap_or_default();
        let text = text
            .strip_prefix("LEVEL_")
            .unwrap_or(&text)
            .replace('_', " ");
        capitalize_words(&text)
    } else {
        first_truthy_string(&[
            p.get("plan"),
            p.get("plan_name"),
            p.get("planName"),
            p.get("data").get("plan"),
            p.get("data").get("plan_name"),
            p.get("data").get("planName"),
            p.get("product"),
            p.get("product_name"),
        ])
    };
    let data = p.get("data").or_truthy(p);
    let candidates: Vec<(Quota, Option<f64>)> = data
        .get("limits")
        .items()
        .into_iter()
        .filter_map(|item| {
            let quota = kimi_quota(item.get("detail").or_truthy(item))?;
            Some((quota, kimi_window_ms(item.get("window"))))
        })
        .collect();
    // 가장 짧은 창이 세션(창 길이를 모르면 맨 뒤, 같으면 앞 순서).
    let session = (0..candidates.len()).min_by(|&a, &b| {
        let left = candidates[a].1.unwrap_or(f64::INFINITY);
        let right = candidates[b].1.unwrap_or(f64::INFINITY);
        left.partial_cmp(&right)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut rows = Vec::new();
    if let Some(index) = session {
        rows.push(quota_row(
            "Session",
            &candidates[index].0,
            candidates[index].1,
        ));
    }
    if let Some(usage) = kimi_quota(data.get("usage")) {
        rows.push(quota_row("Weekly", &usage, None));
    } else if let Some((other, _)) = candidates
        .iter()
        .enumerate()
        .find(|(index, _)| Some(*index) != session)
        .map(|(_, item)| item)
    {
        rows.push(quota_row("Weekly", other, None));
    }
    Parsed::new(rows, plan)
}

/// Factory `/api/organization/subscription/usage`.
pub fn factory(payload: &Json) -> Parsed {
    let p = V::of(payload);
    let plan = first_truthy_string(&[
        p.get("plan_name"),
        p.get("planName"),
        p.get("usage").get("plan_name"),
        p.get("usage").get("planName"),
    ]);
    let usage = p.get("usage");
    if !usage.truthy() {
        return Parsed::new(Vec::new(), plan);
    }
    let start = first_date(usage, &["startDate", "start_date"]);
    let end = first_date(usage, &["endDate", "end_date"]);
    let duration = start
        .zip(end)
        .map(|(start, end)| ((end - start) as f64 / 1000.0).max(0.0));
    let rows = [("Standard", "standard"), ("Premium", "premium")]
        .iter()
        .filter_map(|(label, key)| {
            let bucket = usage.get(key);
            if !bucket.truthy() {
                return None;
            }
            let limit = first_number(bucket, &["totalAllowance", "total_allowance"])
                .filter(|limit| *limit > 0.0)?;
            let used = first_number(
                bucket,
                &[
                    "orgTotalTokensUsed",
                    "org_total_tokens_used",
                    "tokensUsed",
                    "tokens_used",
                    "used",
                ],
            )
            .unwrap_or(0.0);
            Some(row(
                label,
                percent(Some(used), Some(limit)),
                end,
                Some(format!(
                    "{} / {} tokens",
                    format_number(used),
                    format_number(limit)
                )),
                duration,
            ))
        })
        .collect();
    Parsed::new(rows, plan)
}

/// OpenRouter `/api/v1/credits`.
pub fn openrouter_credits(payload: &Json) -> Vec<Row> {
    let p = V::of(payload);
    let data = p.get("data").or_truthy(p);
    let Some(total_usage) = data.get("total_usage").num() else {
        return Vec::new();
    };
    let used = total_usage.max(0.0);
    let total = data.get("total_credits").num().unwrap_or(0.0).max(0.0);
    let mut rows = Vec::new();
    if total > 0.0 {
        rows.push(row(
            "Credits",
            percent(Some(used), Some(total)),
            None,
            Some(format!("{}/{}", format_number(used), format_number(total))),
            None,
        ));
    }
    rows.push(row(
        "Balance",
        None,
        None,
        Some(currency((total - used).max(0.0))),
        None,
    ));
    rows
}

/// OpenRouter `/api/v1/key`.
pub fn openrouter_key(payload: &Json) -> Parsed {
    let p = V::of(payload);
    let data = p.get("data").or_truthy(p);
    let mut rows = Vec::new();
    for (label, key) in [
        ("Today", "usage_daily"),
        ("This Week", "usage_weekly"),
        ("This Month", "usage_monthly"),
    ] {
        if let Some(amount) = data.get(key).num() {
            rows.push(row(
                label,
                None,
                None,
                Some(currency(amount.max(0.0))),
                None,
            ));
        }
    }
    if let Some(limit) = data.get("limit").num().filter(|limit| *limit > 0.0) {
        let used = data.get("usage").num().unwrap_or(0.0).max(0.0);
        rows.push(row(
            "Key Limit",
            percent(Some(used), Some(limit)),
            None,
            Some(format!("{}/{}", format_number(used), format_number(limit))),
            None,
        ));
    }
    let plan = match data.get("is_free_tier").0 {
        Some(Json::Bool(true)) => "Free tier".to_string(),
        Some(Json::Bool(false)) => "Pay as you go".to_string(),
        _ => String::new(),
    };
    Parsed::new(rows, plan)
}

/// MiniMax coding plan `remains`.
pub fn minimax(payload: &Json) -> Parsed {
    let p = V::of(payload);
    let plan = first_truthy_string(&[
        p.get("data").get("plan_name"),
        p.get("data").get("planName"),
        p.get("data").get("result").get("plan_name"),
        p.get("data").get("result").get("planName"),
    ]);
    const TOTAL: [&str; 4] = [
        "current_interval_total_count",
        "currentIntervalTotalCount",
        "total",
        "limit",
    ];
    const REMAINING: [&str; 4] = [
        "current_interval_remaining_count",
        "currentIntervalRemainingCount",
        "remaining",
        "remains",
    ];
    for candidate in [
        p,
        p.get("data"),
        p.get("data").get("result"),
        p.get("result"),
    ] {
        if !candidate.truthy() {
            continue;
        }
        let remains = candidate
            .get("model_remains")
            .or_truthy(candidate.get("modelRemains"))
            .items();
        let Some(first) = remains.first() else {
            continue;
        };
        let selected = remains
            .iter()
            .find(|item| first_number(**item, &TOTAL).is_some_and(|total| total > 0.0))
            .unwrap_or(first);
        let total = first_number(*selected, &TOTAL);
        let remaining = first_number(*selected, &REMAINING);
        let used = first_number(
            *selected,
            &[
                "used_count",
                "current_interval_used_count",
                "currentIntervalUsedCount",
                "used",
            ],
        )
        .or(total
            .zip(remaining)
            .map(|(total, remaining)| total - remaining));
        let (Some(total), Some(used)) = (total, used) else {
            continue;
        };
        if total <= 0.0 {
            continue;
        }
        let reset_at = first_date(*selected, &["end_time", "endTime", "reset_at", "resetAt"]);
        let rows = vec![row(
            "Session",
            percent(Some(used), Some(total)),
            reset_at,
            Some(format!("{}/{}", format_number(used), format_number(total))),
            Some(18_000.0),
        )];
        return Parsed::new(rows, plan);
    }
    Parsed::new(
        generic_windows(
            p,
            &[
                ("monthly", "Monthly"),
                ("daily", "Daily"),
                ("requests", "Requests"),
            ],
        ),
        plan,
    )
}

const ZAI_USED: [&str; 6] = [
    "used",
    "current",
    "currentValue",
    "currentUsage",
    "consumed",
    "spent",
];
const ZAI_TOTAL: [&str; 7] = [
    "limit",
    "quota",
    "total",
    "usage",
    "totalValue",
    "max",
    "entitlement",
];

fn zai_window_text(item: V<'_>) -> String {
    let value = item
        .get("window")
        .or_truthy(item.get("period"))
        .or_truthy(item.get("duration"))
        .or_truthy(item.get("label"));
    if value.truthy() {
        value.js_string().unwrap_or_default().to_uppercase()
    } else {
        String::new()
    }
}

fn zai_row(label: &str, item: V<'_>, duration: f64, now_ms: i64) -> Row {
    let direct = first_number(item, &["percentage", "usedPercent", "used_percent"]);
    let used = first_number(item, &ZAI_USED);
    let total = first_number(item, &ZAI_TOTAL);
    let value = direct.or_else(|| percent(used, total));
    let reset_at = first_date(
        item,
        &[
            "nextResetTime",
            "resetAt",
            "reset_at",
            "next_flush_time",
            "expireTime",
            "endTime",
        ],
    )
    .unwrap_or(now_ms + (duration * 1000.0) as i64);
    let detail_text = if used.is_some() && total.is_some() {
        detail(used, total)
    } else {
        value.map(|value| format!("{}/100", format_number(value)))
    };
    row(
        label,
        Some(value.unwrap_or(0.0)),
        Some(reset_at),
        detail_text,
        Some(duration),
    )
}

/// Z.ai `/api/monitor/usage/quota/limit`. 리셋 시각이 없으면 지금 + 창 길이로 본다.
pub fn zai(payload: &Json, now_ms: i64) -> Vec<Row> {
    let p = V::of(payload);
    let limits_value = p.get("data").get("limits").or_truthy(p.get("limits"));
    let limits = if limits_value.truthy() {
        limits_value.items()
    } else if p.get("data").as_array().is_some() {
        p.get("data").items()
    } else {
        Vec::new()
    };
    let kind = |item: V<'_>| upper_string(item, &["limitType", "type", "name"]);
    let tokens: Vec<usize> = (0..limits.len())
        .filter(|&index| {
            matches!(
                kind(limits[index]).as_str(),
                "TOKENS_LIMIT" | "CREDIT_LIMIT"
            )
        })
        .collect();
    let session = tokens
        .iter()
        .copied()
        .find(|&index| {
            limits[index].get("unit").num() == Some(3.0)
                || zai_window_text(limits[index]).contains('5')
        })
        .or(tokens.first().copied());
    let weekly = tokens.iter().copied().find(|&index| {
        let text = zai_window_text(limits[index]);
        limits[index].get("unit").num() == Some(6.0) || text.contains('7') || text.contains("WEEK")
    });
    let mcp = (0..limits.len()).find(|&index| kind(limits[index]) == "TIME_LIMIT");
    let mut rows = Vec::new();
    if let Some(index) = session {
        rows.push(zai_row("Session", limits[index], 18_000.0, now_ms));
    }
    if let Some(index) = weekly.filter(|index| Some(*index) != session) {
        rows.push(zai_row("Weekly", limits[index], 604_800.0, now_ms));
    }
    if let Some(index) = mcp {
        rows.push(zai_row("MCP", limits[index], 2_592_000.0, now_ms));
    }
    rows
}

/// Z.ai `/api/biz/subscription/list` → 요금제 이름.
pub fn zai_plan(payload: &Json) -> String {
    V::of(payload)
        .get("data")
        .items()
        .into_iter()
        .find_map(|item| {
            item.get("productName")
                .or_truthy(item.get("product_name"))
                .or_truthy(item.get("name"))
                .non_empty()
        })
        .unwrap_or_default()
}

/// Grok `/v1/billing?format=credits`.
pub fn grok(payload: &Json) -> Vec<Row> {
    let config = V::of(payload).get("config");
    if !config.is_object() {
        return Vec::new();
    }
    let period = config.get("currentPeriod");
    if period.is_object() {
        let kind = period.get("type").non_empty();
        let start = first_date(period, &["start"]);
        let end = first_date(period, &["end"]);
        let (Some(kind), Some(start), Some(end)) = (kind, start, end) else {
            return Vec::new();
        };
        if end <= start {
            return Vec::new();
        }
        let mut rows = Vec::new();
        if kind == "USAGE_PERIOD_TYPE_WEEKLY" {
            // creditUsagePercent 는 사용률(0~100). proto-JSON 은 0 을 빼므로 없으면 0% 사용이다.
            let used = clamp(
                config.get("creditUsagePercent").num().unwrap_or(0.0),
                0.0,
                100.0,
            );
            rows.push(row(
                "Weekly limit",
                Some(used),
                Some(end),
                used_text(Some(used)),
                Some((end - start) as f64 / 1000.0),
            ));
        }
        let cap = config.get("onDemandCap").get("val").num().unwrap_or(0.0);
        let text = if cap > 0.0 {
            format!("{} cap", format_number(cap))
        } else {
            "Disabled".to_string()
        };
        rows.push(row("Pay as you go", None, None, Some(text), None));
        return rows;
    }
    let used = config.get("used").get("val").num();
    let limit = config.get("monthlyLimit").get("val").num();
    let (Some(used), Some(limit)) = (used, limit) else {
        return Vec::new();
    };
    if limit <= 0.0 {
        return Vec::new();
    }
    vec![row(
        "Credits",
        Some(clamp(used / limit * 100.0, 0.0, 100.0)),
        first_date(config, &["billingPeriodEnd"]),
        Some(format!(
            "{} / {} units",
            format_number(used),
            format_number(limit)
        )),
        Some(2_592_000.0),
    )]
}

/// Cursor `GetCurrentPeriodUsage`.
pub fn cursor(payload: &Json) -> Parsed {
    let p = V::of(payload);
    let plan = p
        .get("planInfo")
        .get("planName")
        .non_empty()
        .unwrap_or_default();
    let usage = p.get("planUsage");
    if !usage.is_object() {
        return Parsed::new(Vec::new(), plan);
    }
    let Some(limit) = usage.get("limit").num().filter(|limit| *limit > 0.0) else {
        return Parsed::new(Vec::new(), plan);
    };
    let spend = usage.get("totalSpend").num().unwrap_or(0.0);
    let value = first_number(usage, &["totalPercentUsed"])
        .unwrap_or_else(|| clamp(spend / limit * 100.0, 0.0, 100.0));
    let rows = vec![row(
        "Monthly",
        Some(value),
        first_date(p, &["billingCycleEnd"]),
        Some(format!(
            "${} / ${}",
            to_fixed(spend / 100.0, 2),
            to_fixed(limit / 100.0, 2)
        )),
        Some(2_592_000.0),
    )];
    Parsed::new(rows, plan)
}

/// OpenCode Go 로컬 기록 한 줄(생성 시각 ms, 비용).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CostEntry {
    pub created_ms: i64,
    pub cost: f64,
}

const FIVE_HOURS_MS: i64 = 5 * 3_600_000;
const WEEK_MS: i64 = 7 * DAY_MS;

fn sum_range(entries: &[CostEntry], start: i64, end: i64) -> f64 {
    let total: f64 = entries
        .iter()
        .filter(|entry| entry.created_ms >= start && entry.created_ms < end)
        .map(|entry| entry.cost)
        .sum();
    js_round(total * 10_000.0) / 10_000.0
}

/// 그 주 월요일 00:00 UTC.
fn start_of_utc_week(now_ms: i64) -> i64 {
    let day = now_ms.div_euclid(DAY_MS);
    let weekday = i64::from(time::weekday(now_ms));
    (day - (weekday + 6) % 7) * DAY_MS
}

/// 첫 사용일을 기준일로 한 구독식 월 창. 기록이 없으면 UTC 달력 월.
fn anchor_month(now_ms: i64, anchor_ms: Option<i64>) -> (i64, i64) {
    let (year, month, _) = time::civil_from_days(now_ms.div_euclid(DAY_MS));
    let next = |year: i64, month: u32| {
        if month == 12 {
            (year + 1, 1)
        } else {
            (year, month + 1)
        }
    };
    let Some(anchor) = anchor_ms else {
        let (next_year, next_month) = next(year, month);
        return (
            time::utc_ms(year, month, 1, 0, 0, 0, 0),
            time::utc_ms(next_year, next_month, 1, 0, 0, 0, 0),
        );
    };
    let (_, _, anchor_day) = time::civil_from_days(anchor.div_euclid(DAY_MS));
    let (mut year, mut month) = (year, month);
    let mut start = time::utc_ms(
        year,
        month,
        anchor_day.min(time::days_in_month(year, month)),
        0,
        0,
        0,
        0,
    );
    if start > now_ms {
        (year, month) = if month == 1 {
            (year - 1, 12)
        } else {
            (year, month - 1)
        };
        start = time::utc_ms(
            year,
            month,
            anchor_day.min(time::days_in_month(year, month)),
            0,
            0,
            0,
            0,
        );
    }
    let (end_year, end_month) = next(year, month);
    let end = time::utc_ms(
        end_year,
        end_month,
        anchor_day.min(time::days_in_month(end_year, end_month)),
        0,
        0,
        0,
        0,
    );
    (start, end)
}

/// OpenCode Go: 로컬 사용 기록으로 5시간·주·월 크레딧 사용률을 계산한다(한도 12·30·60).
pub fn opencode_go(entries: &[CostEntry], now_ms: i64) -> Vec<Row> {
    const SESSION: f64 = 12.0;
    const WEEKLY: f64 = 30.0;
    const MONTHLY: f64 = 60.0;
    let session_cost = sum_range(entries, now_ms - FIVE_HOURS_MS, now_ms);
    let week_start = start_of_utc_week(now_ms);
    let weekly_cost = sum_range(entries, week_start, week_start + WEEK_MS);
    let anchor = entries.iter().map(|entry| entry.created_ms).min();
    let (month_start, month_end) = anchor_month(now_ms, anchor);
    let monthly_cost = sum_range(entries, month_start, month_end);
    let oldest = entries
        .iter()
        .map(|entry| entry.created_ms)
        .filter(|created| *created >= now_ms - FIVE_HOURS_MS && *created < now_ms)
        .min()
        .unwrap_or(now_ms);
    vec![
        row(
            "Session",
            percent(Some(session_cost), Some(SESSION)),
            Some(oldest + FIVE_HOURS_MS),
            Some(format!("{} / 12 credits", format_number(session_cost))),
            Some((FIVE_HOURS_MS / 1000) as f64),
        ),
        row(
            "Weekly",
            percent(Some(weekly_cost), Some(WEEKLY)),
            Some(week_start + WEEK_MS),
            Some(format!("{} / 30 credits", format_number(weekly_cost))),
            Some((WEEK_MS / 1000) as f64),
        ),
        row(
            "Monthly",
            percent(Some(monthly_cost), Some(MONTHLY)),
            Some(month_end),
            Some(format!("{} / 60 credits", format_number(monthly_cost))),
            Some((month_end - month_start) as f64 / 1000.0),
        ),
    ]
}

/// OpenCode Go sqlite 출력(`createdMs|cost` 줄들)을 읽는다. 잘못된 줄·음수 비용은 버린다.
pub fn opencode_go_entries(stdout: &str) -> Vec<CostEntry> {
    stdout
        .trim()
        .lines()
        .filter(|line| !line.is_empty())
        .filter_map(|line| {
            let (created, cost) = line.split_once('|')?;
            let created = crate::values::js_number_str(created)?;
            let cost = crate::values::js_number_str(cost)?;
            (created > 0.0 && cost >= 0.0).then_some(CostEntry {
                created_ms: created as i64,
                cost,
            })
        })
        .collect()
}

/// Alibaba Token Plan 결과. `unauthenticated`면 콘솔 로그인이 풀린 것이다.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AlibabaParsed {
    pub parsed: Parsed,
    pub unauthenticated: bool,
}

/// Alibaba Bailian 콘솔 게이트웨이 Token Plan 사용량. 비율은 0~1, 리셋은 epoch ms. 창이 없으면 한도 정보가
/// 없다는 뜻이라(무제한일 수 있음) 행을 만들지 않는다.
pub fn alibaba(payload: &Json) -> AlibabaParsed {
    let p = V::of(payload);
    let data = p.get("data");
    let failed = |value: V<'_>| matches!(value.0, Some(Json::Bool(false)));
    if failed(p.get("success")) || failed(data.get("success")) {
        let code = p
            .get("code")
            .or_truthy(p.get("errorCode"))
            .or_truthy(data.get("errorCode"))
            .or_truthy(data.get("code"));
        let code = if code.truthy() {
            code.js_string().unwrap_or_default().to_lowercase()
        } else {
            String::new()
        };
        let unauthenticated = ["notlogin", "unauthor", "tokenexpired", "invalidtoken"]
            .iter()
            .any(|needle| code.contains(needle));
        return AlibabaParsed {
            parsed: Parsed::default(),
            unauthenticated,
        };
    }
    let usage = if matches!(data.0, Some(Json::Object(_) | Json::Array(_))) {
        let v2 = data.get("DataV2");
        if matches!(v2.0, Some(Json::Object(_) | Json::Array(_))) {
            v2.get("data").get("data").or(v2.get("data")).or(v2)
        } else {
            data.get("data").or(data)
        }
    } else {
        p
    };
    let rows = [
        ("per5Hour", "5h", Some(18_000.0)),
        ("per1Week", "7d", Some(604_800.0)),
        ("per1Month", "Monthly", None),
    ]
    .iter()
    .filter_map(|(key, label, period)| {
        let ratio = usage.get(&format!("{key}Percentage")).num()?;
        let reset_at = first_date(usage, &[&format!("{key}ResetTime")]);
        let value = clamp(ratio * 100.0, 0.0, 100.0);
        Some(row(
            label,
            Some(value),
            reset_at,
            used_text(Some(value)),
            *period,
        ))
    })
    .collect();
    AlibabaParsed {
        parsed: Parsed::new(rows, "Token Plan".to_string()),
        unauthenticated: false,
    }
}
