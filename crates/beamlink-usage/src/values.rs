//! 값 헬퍼 — 제공자 응답을 읽을 때 쓰는 숫자·문자열·날짜 해석과 표시 문구 규칙.
//!
//! 응답 형식은 제공자마다 느슨해서(숫자가 문자열로 오거나 키 이름이 여러 개) 숫자·문자열·
//! 날짜를 너그럽게 읽는 규칙을 여기서 직접 구현한다(외부 crate 없음).

use beamlink_protocol::Json;

use crate::time;

/// JSON 값 하나(없으면 `None`)를 감싼 읽기 도구. `?.` 연쇄처럼 없는 키를 따라가도 패닉하지 않는다.
#[derive(Clone, Copy, Debug)]
pub struct V<'a>(pub Option<&'a Json>);

impl<'a> V<'a> {
    pub fn of(json: &'a Json) -> Self {
        V(Some(json))
    }

    pub fn none() -> Self {
        V(None)
    }

    /// 객체 키(첫 값). 객체가 아니면 없음.
    pub fn get(self, key: &str) -> V<'a> {
        V(self.0.and_then(|json| json.get(key)))
    }

    /// JSON `null`이거나 없으면 참.
    pub fn is_nullish(self) -> bool {
        matches!(self.0, None | Some(Json::Null))
    }

    /// `a ?? b`.
    pub fn or(self, other: V<'a>) -> V<'a> {
        if self.is_nullish() { other } else { self }
    }

    /// `a || b`.
    pub fn or_truthy(self, other: V<'a>) -> V<'a> {
        if self.truthy() { self } else { other }
    }

    /// JS truthiness.
    pub fn truthy(self) -> bool {
        match self.0 {
            None | Some(Json::Null) => false,
            Some(Json::Bool(value)) => *value,
            Some(Json::Number(_)) => self
                .0
                .and_then(Json::double)
                .is_some_and(|value| value != 0.0),
            Some(Json::String(text)) => !text.is_empty(),
            Some(Json::Array(_) | Json::Object(_)) => true,
        }
    }

    pub fn is_object(self) -> bool {
        matches!(self.0, Some(Json::Object(_)))
    }

    pub fn as_array(self) -> Option<&'a [Json]> {
        match self.0 {
            Some(Json::Array(items)) => Some(items),
            _ => None,
        }
    }

    /// 배열이면 원소들, 아니면 빈 목록.
    pub fn items(self) -> Vec<V<'a>> {
        self.as_array()
            .map(|items| items.iter().map(V::of).collect())
            .unwrap_or_default()
    }

    /// 객체의 (키, 값) — 같은 키가 여러 번 나오면 첫 자리·첫 값만.
    pub fn entries(self) -> Vec<(&'a str, V<'a>)> {
        let Some(Json::Object(fields)) = self.0 else {
            return Vec::new();
        };
        let mut seen: Vec<&str> = Vec::new();
        let mut out = Vec::new();
        for (key, _) in fields {
            if seen.contains(&key.as_str()) {
                continue;
            }
            seen.push(key);
            out.push((key.as_str(), self.get(key)));
        }
        out
    }

    /// 원래 문자열(문자열일 때만).
    pub fn as_str(self) -> Option<&'a str> {
        self.0.and_then(Json::as_str)
    }

    /// JS `String(value)` — 문자열·숫자·불만. 객체·배열·null 은 `None`.
    pub fn js_string(self) -> Option<String> {
        match self.0? {
            Json::String(text) => Some(text.clone()),
            Json::Number(_) => self.0.and_then(Json::double).map(js_number_string),
            Json::Bool(value) => Some(value.to_string()),
            _ => None,
        }
    }

    /// `nonEmptyString` — 문자열로 바꿔 앞뒤 공백을 자르고 비었으면 `None`.
    pub fn non_empty(self) -> Option<String> {
        non_empty(&self.js_string()?)
    }

    /// `numberOrNull`.
    pub fn num(self) -> Option<f64> {
        match self.0? {
            Json::Null | Json::Array(_) | Json::Object(_) => None,
            Json::Bool(value) => Some(if *value { 1.0 } else { 0.0 }),
            Json::Number(_) => self.0.and_then(Json::double),
            Json::String(text) if text.is_empty() => None,
            Json::String(text) => js_number_str(text),
        }
    }

    /// `parseDate` — 숫자(1e10 초과면 밀리초, 아니면 초) 또는 날짜 문구.
    pub fn date(self) -> Option<i64> {
        match self.0? {
            Json::Number(_) => self.0.and_then(Json::double).and_then(date_from_number),
            Json::String(text) => parse_date_str(text),
            _ => None,
        }
    }
}

/// `a || b || …` 문자열 연쇄: 처음으로 truthy 한 문자열·숫자 값을 문자열로 돌려준다(없으면 빈 문자열).
pub fn first_truthy_string(values: &[V<'_>]) -> String {
    values
        .iter()
        .filter(|value| value.truthy())
        .find_map(|value| value.js_string())
        .unwrap_or_default()
}

/// `parseDate`의 문자열 경로.
pub fn parse_date_str(text: &str) -> Option<i64> {
    if text.is_empty() {
        return None;
    }
    if !text.trim().is_empty()
        && let Some(number) = js_number_str(text)
    {
        return date_from_number(number);
    }
    time::parse_date_text(text)
}

/// 숫자 시각: 1e10 초과면 밀리초, 아니면 초. JS `Date` 범위(±8.64e15 ms)를 넘으면 `None`.
pub fn date_from_number(number: f64) -> Option<i64> {
    let ms = if number > 10_000_000_000.0 {
        number
    } else {
        number * 1000.0
    };
    (ms.is_finite() && ms.abs() <= 8.64e15).then_some(ms.trunc() as i64)
}

/// JS `Number(string)` — 앞뒤 공백을 자르고 비었으면 0, 10진 숫자 꼴이 아니면 `None`, 유한값만.
pub fn js_number_str(text: &str) -> Option<f64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Some(0.0);
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-'))
    {
        return None;
    }
    trimmed
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
}

/// `nonEmptyString` (문자열 입력).
pub fn non_empty(text: &str) -> Option<String> {
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// `clamp`.
pub fn clamp(value: f64, min: f64, max: f64) -> f64 {
    value.max(min).min(max)
}

/// JS `Math.round` — .5 는 +무한대 쪽으로 올린다(음수 -2.5 → -2).
pub fn js_round(value: f64) -> f64 {
    if !value.is_finite() {
        return value;
    }
    let floor = value.floor();
    if value - floor >= 0.5 {
        floor + 1.0
    } else {
        floor
    }
}

/// JS `String(number)`에 맞춘 숫자 문구(정수는 소수점 없이, -0 은 0).
pub fn js_number_string(value: f64) -> String {
    if value == 0.0 {
        return "0".to_string();
    }
    format!("{value}")
}

/// JS `Number.prototype.toFixed(digits)` — 정확히 반인 경우 절댓값이 큰 쪽을 고른다.
pub fn to_fixed(value: f64, digits: usize) -> String {
    if !value.is_finite() {
        return "0".to_string();
    }
    let value = if value == 0.0 { 0.0 } else { value };
    let abs = value.abs();
    // |x|·2^(d+1) 이 홀수 정수일 때만 소수 d 자리 반올림이 정확히 반이다(5^d 는 홀수).
    let scaled = abs * 2f64.powi(digits as i32 + 1);
    if scaled.fract() == 0.0 && scaled < 9.0e15 && (scaled as u64) % 2 == 1 {
        let units = (u128::from(scaled as u64) * 5u128.pow(digits as u32)).div_ceil(2);
        let text = format!("{units:0>width$}", width = digits + 1);
        let body = if digits == 0 {
            text
        } else {
            let (int, frac) = text.split_at(text.len() - digits);
            format!("{int}.{frac}")
        };
        return if value < 0.0 {
            format!("-{body}")
        } else {
            body
        };
    }
    format!("{value:.digits$}")
}

/// `formatNumber` — 100 이상은 반올림 정수, 그 밖은 소수 한 자리.
pub fn format_number(value: f64) -> String {
    if !value.is_finite() {
        return "0".to_string();
    }
    if value >= 100.0 {
        js_number_string(js_round(value))
    } else {
        to_fixed(value, 1)
    }
}

/// `currency` — `$` + en-US 천 단위 쉼표, 소수 최대 두 자리(끝 0 제거).
pub fn currency(value: f64) -> String {
    if !value.is_finite() {
        return "$NaN".to_string();
    }
    let fixed = to_fixed(value.abs(), 2);
    let (int, frac) = fixed.split_once('.').unwrap_or((&fixed, ""));
    let frac = frac.trim_end_matches('0');
    let mut grouped = String::new();
    for (index, ch) in int.chars().enumerate() {
        if index > 0 && (int.len() - index) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    let sign = if value < 0.0 && (int != "0" || !frac.is_empty()) {
        "-"
    } else {
        ""
    };
    if frac.is_empty() {
        format!("${sign}{grouped}")
    } else {
        format!("${sign}{grouped}.{frac}")
    }
}

/// `percent(used, limit)` — 0~100 으로 자른 사용률. 한쪽이 없거나 한도가 0 이하면 `None`.
pub fn percent(used: Option<f64>, limit: Option<f64>) -> Option<f64> {
    let (used, limit) = (used?, limit?);
    (limit > 0.0).then(|| clamp(used / limit * 100.0, 0.0, 100.0))
}

/// `detail(used, limit)` — `12.0/50.0` 꼴.
pub fn detail(used: Option<f64>, limit: Option<f64>) -> Option<String> {
    Some(format!(
        "{}/{}",
        format_number(used?),
        format_number(limit?)
    ))
}

/// `firstNumber`.
pub fn first_number(source: V<'_>, keys: &[&str]) -> Option<f64> {
    keys.iter().find_map(|key| source.get(key).num())
}

/// `firstDate`.
pub fn first_date(source: V<'_>, keys: &[&str]) -> Option<i64> {
    keys.iter().find_map(|key| source.get(key).date())
}

/// `upperString` — 처음 비어 있지 않은 값을 대문자로(없으면 빈 문자열).
pub fn upper_string(source: V<'_>, keys: &[&str]) -> String {
    keys.iter()
        .find_map(|key| source.get(key).non_empty())
        .map(|text| text.to_uppercase())
        .unwrap_or_default()
}

fn is_word(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

/// 정규식 `\b\w` 를 대문자로 — 단어 첫 글자(ASCII)만 올린다.
pub fn capitalize_words(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut previous_word = false;
    for ch in text.chars() {
        let word = is_word(ch);
        if word && !previous_word {
            out.push(ch.to_ascii_uppercase())
        } else {
            out.push(ch)
        }
        previous_word = word;
    }
    out
}

/// `displayLabel` — Copilot 할당량 키를 사람이 읽는 라벨로.
pub fn display_label(raw: &str) -> String {
    match raw {
        "premium_interactions" => "Premium".to_string(),
        "chat" => "Chat".to_string(),
        _ => capitalize_words(&raw.replace('_', " ")),
    }
}

/// `formatPlanName` — 알려진 요금제는 정해진 표기, 그 밖은 첫 글자만 대문자.
pub fn format_plan_name(name: &str) -> String {
    if name.is_empty() {
        return String::new();
    }
    let known = match name.to_lowercase().as_str() {
        "prolite" => "Pro Lite",
        "pro" => "Pro",
        "enterprise" => "Enterprise",
        "business" => "Business",
        "max" => "Max",
        "team" => "Team",
        "plus" => "Plus",
        "hobby" => "Hobby",
        "starter" => "Starter",
        "free" => "Free",
        "personal" => "Personal",
        _ => "",
    };
    if !known.is_empty() {
        return known.to_string();
    }
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Claude 자격증명의 `subscriptionType`·`rateLimitTier`로 요금제 이름을 만든다(`Max 5x` 등).
pub fn claude_plan(subscription_type: &str, rate_limit_tier: &str) -> String {
    let subscription = normalize_claude_plan_text(subscription_type);
    let tier = claude_tier_suffix(rate_limit_tier);
    if !subscription.is_empty() && !tier.is_empty() {
        return format!("{subscription} {tier}");
    }
    if subscription.is_empty() {
        normalize_claude_plan_text(rate_limit_tier)
    } else {
        subscription
    }
}

fn strip_prefix_ignore_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &text[prefix.len()..])
}

/// Claude 요금제 문구 정리: `default_claude_`(오타 `calude` 포함)·`claude` 접두 제거, `_`→공백,
/// 단어 첫 소문자를 대문자로, `5X`→`5x`.
pub fn normalize_claude_plan_text(value: &str) -> String {
    let Some(text) = non_empty(value) else {
        return String::new();
    };
    let mut rest: &str = &text;
    if let Some(stripped) = strip_prefix_ignore_case(rest, "default_calude_")
        .or_else(|| strip_prefix_ignore_case(rest, "default_claude_"))
    {
        rest = stripped;
    }
    if let Some(stripped) = strip_prefix_ignore_case(rest, "claude") {
        let after =
            stripped.trim_start_matches(|ch: char| ch == '_' || ch == '-' || ch.is_whitespace());
        if after.len() < stripped.len() {
            rest = after;
        }
    }
    let spaced = rest.replace('_', " ");
    let collapsed = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return String::new();
    }
    // \b([a-z]) → 대문자(소문자만 바뀐다).
    let mut upper = String::with_capacity(collapsed.len());
    let mut previous_word = false;
    for ch in collapsed.chars() {
        let word = is_word(ch);
        if word && !previous_word && ch.is_ascii_lowercase() {
            upper.push(ch.to_ascii_uppercase());
        } else {
            upper.push(ch);
        }
        previous_word = word;
    }
    // \b(\d+)x\b (대소문자 무시) → `${n}x`.
    let chars: Vec<char> = upper.chars().collect();
    let mut out = String::with_capacity(upper.len());
    let mut index = 0;
    while index < chars.len() {
        let starts_word = index == 0 || !is_word(chars[index - 1]);
        if starts_word && chars[index].is_ascii_digit() {
            let mut end = index;
            while end < chars.len() && chars[end].is_ascii_digit() {
                end += 1;
            }
            let x_at = end;
            if x_at < chars.len()
                && chars[x_at].eq_ignore_ascii_case(&'x')
                && (x_at + 1 == chars.len() || !is_word(chars[x_at + 1]))
            {
                out.extend(&chars[index..end]);
                out.push('x');
                index = x_at + 1;
                continue;
            }
            out.extend(&chars[index..end]);
            index = end;
            continue;
        }
        out.push(chars[index]);
        index += 1;
    }
    out
}

/// `(?:^|_)(\d+x)$` (대소문자 무시) — 끝의 `5x` 같은 배수를 소문자로.
pub fn claude_tier_suffix(value: &str) -> String {
    let Some(text) = non_empty(value) else {
        return String::new();
    };
    let lower = text.to_ascii_lowercase();
    let Some(body) = lower.strip_suffix('x') else {
        return String::new();
    };
    let digits = body.len() - body.trim_end_matches(|ch: char| ch.is_ascii_digit()).len();
    if digits == 0 {
        return String::new();
    }
    let start = body.len() - digits;
    if start == 0 || body.as_bytes()[start - 1] == b'_' {
        return lower[start..].to_string();
    }
    String::new()
}

/// JS `encodeURIComponent` (UTF-8 바이트를 `%XX` 대문자로, 예약하지 않는 문자는 그대로).
pub fn encode_uri_component(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// 표준 base64(패딩 선택) 해독. 잘못된 입력이면 `None`.
pub fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut buffer: u32 = 0;
    let mut bits = 0;
    let trimmed = text.trim_end_matches('=');
    for byte in trimmed.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    (bits < 6).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use beamlink_protocol::parse_json;

    #[test]
    fn to_fixed_follows_js_tie_rule() {
        assert_eq!(to_fixed(0.25, 1), "0.3");
        assert_eq!(to_fixed(0.75, 1), "0.8");
        assert_eq!(to_fixed(0.15, 1), "0.1"); // 0.15 는 실제로 0.1499… 라 반이 아니다
        assert_eq!(to_fixed(2.5, 0), "3");
        assert_eq!(to_fixed(0.125, 2), "0.13");
        assert_eq!(to_fixed(-0.25, 1), "-0.3");
        assert_eq!(to_fixed(42.0, 1), "42.0");
        assert_eq!(to_fixed(232.22, 2), "232.22");
        assert_eq!(to_fixed(0.0, 1), "0.0");
    }

    #[test]
    fn numbers_and_currency() {
        assert_eq!(js_round(2.5), 3.0);
        assert_eq!(js_round(-2.5), -2.0);
        assert_eq!(js_round(0.49999999999999994), 0.0);
        assert_eq!(format_number(67.8), "67.8");
        assert_eq!(format_number(1958.0), "1958");
        assert_eq!(format_number(100.5), "101");
        assert_eq!(format_number(f64::NAN), "0");
        assert_eq!(currency(37.5), "$37.5");
        assert_eq!(currency(7.0), "$7");
        assert_eq!(currency(1234.567), "$1,234.57");
        assert_eq!(currency(1_000_000.0), "$1,000,000");
        assert_eq!(percent(Some(12.5), Some(50.0)), Some(25.0));
        assert_eq!(percent(Some(1.0), Some(0.0)), None);
        assert_eq!(detail(Some(12.5), Some(50.0)).as_deref(), Some("12.5/50.0"));
    }

    #[test]
    fn json_number_and_date_rules() {
        let json = parse_json(br#"{"a":"42","b":" ","c":"x","d":true,"s":1793000000000,"t":1782892800,"u":"2026-06-04T13:00:00Z","v":"1782892800"}"#).unwrap();
        let v = V::of(&json);
        assert_eq!(v.get("a").num(), Some(42.0));
        assert_eq!(v.get("b").num(), Some(0.0));
        assert_eq!(v.get("c").num(), None);
        assert_eq!(v.get("d").num(), Some(1.0));
        assert_eq!(v.get("missing").num(), None);
        assert_eq!(v.get("s").date(), Some(1_793_000_000_000));
        assert_eq!(v.get("t").date(), Some(1_782_892_800_000));
        assert_eq!(v.get("v").date(), Some(1_782_892_800_000));
        assert_eq!(v.get("u").date(), time::parse_iso("2026-06-04T13:00:00Z"));
        assert_eq!(v.get("b").date(), None);
        assert_eq!(v.get("c").date(), None);
    }

    #[test]
    fn labels_and_plans() {
        assert_eq!(display_label("premium_interactions"), "Premium");
        assert_eq!(display_label("completions_extra"), "Completions Extra");
        assert_eq!(format_plan_name("pro"), "Pro");
        assert_eq!(format_plan_name("Pro 5x"), "Pro 5x");
        assert_eq!(format_plan_name("superGrok"), "SuperGrok");
        assert_eq!(claude_plan("Max", "default_calude_max_5x"), "Max 5x");
        assert_eq!(claude_plan("", "default_claude_max_20X"), "Max 20x");
        assert_eq!(claude_plan("claude_pro", ""), "Pro");
        assert_eq!(claude_plan("team", "tier5x"), "Team");
        assert_eq!(encode_uri_component("a b/c?d=é"), "a%20b%2Fc%3Fd%3D%C3%A9");
        assert_eq!(base64_decode("aGVsbG8=").as_deref(), Some(&b"hello"[..]));
        assert_eq!(base64_decode("a$"), None);
    }
}
