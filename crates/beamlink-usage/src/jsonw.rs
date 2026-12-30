//! JSON 출력 — JS `JSON.stringify`와 같은 모양으로 쓴다(`/` 를 이스케이프하지 않음, 키는 넣은 순서).
//!
//! `beamlink_protocol::Json::to_compact_string`은 Swift 규칙(`\/`)으로 쓰므로, 다른 도구가 다시 읽는
//! 자격증명 파일·캐시 파일·요청 바디는 이 출력기로 쓴다. 숫자는 `Json::Number`의 원래 글자를 그대로
//! 옮겨 읽어 온 값(만료 시각 등)이 바뀌지 않게 한다.

use beamlink_protocol::Json;

use crate::values::js_number_string;

/// 한 줄 출력(`JSON.stringify(value)`).
pub fn compact(value: &Json) -> String {
    let mut out = String::new();
    write(value, None, 0, &mut out);
    out
}

/// 두 칸 들여쓰기 출력(`JSON.stringify(value, null, 2)`).
pub fn pretty(value: &Json) -> String {
    let mut out = String::new();
    write(value, Some(2), 0, &mut out);
    out
}

/// 문자열 값.
pub fn s(text: impl Into<String>) -> Json {
    Json::String(text.into())
}

/// 숫자 값(JS `String(number)` 글자).
pub fn n(value: f64) -> Json {
    if value.is_finite() {
        Json::Number(js_number_string(value))
    } else {
        Json::Null
    }
}

/// 선택 숫자(`None` → null).
pub fn opt_n(value: Option<f64>) -> Json {
    value.map_or(Json::Null, n)
}

/// 선택 문자열(`None` → null).
pub fn opt_s(value: Option<&str>) -> Json {
    value.map_or(Json::Null, s)
}

/// 객체(키 순서 그대로).
pub fn obj(fields: Vec<(&str, Json)>) -> Json {
    Json::Object(
        fields
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    )
}

/// 객체의 키 값을 바꾸거나(첫 자리 유지) 없으면 끝에 더한다. 객체가 아니면 아무것도 하지 않는다.
pub fn set_field(target: &mut Json, key: &str, value: Json) {
    let Json::Object(fields) = target else {
        return;
    };
    match fields.iter_mut().find(|(existing, _)| existing == key) {
        Some(slot) => slot.1 = value,
        None => fields.push((key.to_string(), value)),
    }
}

fn write(value: &Json, indent: Option<usize>, depth: usize, out: &mut String) {
    match value {
        Json::Null => out.push_str("null"),
        Json::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Json::Number(text) => out.push_str(text),
        Json::String(text) => write_string(text, out),
        Json::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                newline(indent, depth + 1, out);
                write(item, indent, depth + 1, out);
            }
            newline(indent, depth, out);
            out.push(']');
        }
        Json::Object(fields) => {
            let mut seen: Vec<&str> = Vec::new();
            let unique: Vec<&(String, Json)> = fields
                .iter()
                .filter(|(key, _)| {
                    let fresh = !seen.contains(&key.as_str());
                    seen.push(key);
                    fresh
                })
                .collect();
            if unique.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push('{');
            for (index, (key, item)) in unique.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                newline(indent, depth + 1, out);
                write_string(key, out);
                out.push(':');
                if indent.is_some() {
                    out.push(' ');
                }
                write(item, indent, depth + 1, out);
            }
            newline(indent, depth, out);
            out.push('}');
        }
    }
}

fn newline(indent: Option<usize>, depth: usize, out: &mut String) {
    if let Some(width) = indent {
        out.push('\n');
        out.extend(std::iter::repeat_n(' ', width * depth));
    }
}

fn write_string(text: &str, out: &mut String) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if (ch as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;
    use beamlink_protocol::parse_json;

    #[test]
    fn matches_json_stringify_shapes() {
        let value = obj(vec![
            ("a", s("x/y\n\"")),
            ("b", n(44.4)),
            ("c", Json::Array(vec![])),
            ("d", obj(vec![])),
        ]);
        assert_eq!(compact(&value), r#"{"a":"x/y\n\"","b":44.4,"c":[],"d":{}}"#);
        assert_eq!(
            pretty(&value),
            "{\n  \"a\": \"x/y\\n\\\"\",\n  \"b\": 44.4,\n  \"c\": [],\n  \"d\": {}\n}"
        );
        let nested = parse_json(br#"{"k":[1,{"z":1.50}]}"#).unwrap();
        assert_eq!(
            pretty(&nested),
            "{\n  \"k\": [\n    1,\n    {\n      \"z\": 1.50\n    }\n  ]\n}"
        );
        assert_eq!(compact(&n(-0.0)), "0");
        assert_eq!(compact(&n(42.0)), "42");
    }

    #[test]
    fn set_field_keeps_position() {
        let mut value = parse_json(br#"{"a":1,"b":2}"#).unwrap();
        set_field(&mut value, "a", n(3.0));
        set_field(&mut value, "c", s("x"));
        assert_eq!(compact(&value), r#"{"a":3,"b":2,"c":"x"}"#);
    }
}
