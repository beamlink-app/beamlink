//! The JSON reader/writer behind the control codec.
//!
//! Hand-written instead of serde_json because the wire must match what the
//! Swift coders do, measured against them (tools/parity/wire-golden, the
//! `X*` and `D*` records in tests/golden/wire_v3.txt):
//!
//! Writer (Swift `JSONEncoder` with `.sortedKeys`):
//! - keys in byte order, absent fields omitted;
//! - `/` escaped as `\/`; `\b \f \n \r \t` named; other C0 controls as
//!   `\u00xx` (lower-case hex); DEL, U+2028/2029 and all non-ASCII raw;
//! - doubles in Swift `description` form minus a trailing `.0`: `1`, `-0`,
//!   `0.0001`, `1e-05`, `1e+16` (exponent when |v| > 2^53 or the decimal
//!   exponent is below -4; exponent sign always, at least two digits).
//!
//! Reader (Swift `JSONDecoder`):
//! - a leading UTF-8 BOM is skipped; the payload must be valid UTF-8;
//! - duplicate keys keep the FIRST value;
//! - numbers keep their source text so integer fields can accept `1.0` and
//!   `1e2` (integral values) and reject `1.5`, as Swift does;
//! - lone surrogates, raw control characters in strings, trailing data and
//!   leading zeros are rejected.

use std::fmt::Write as _;

use crate::ProtocolError;

/// Swift's JSON scanner refuses documents nested deeper than this.
const MAX_DEPTH: usize = 512;
const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

/// A parsed JSON value. Public read-only so the host session can read the
/// GUI-owned trust file (`trusted_devices.json`) with the same reader rules
/// (BOM skipped, first duplicate key wins) instead of a second parser.
#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    /// The number's source text, already checked against the JSON grammar.
    Number(String),
    String(String),
    Array(Vec<Json>),
    /// Keys in document order, duplicates kept; [`Json::get`] picks the first.
    Object(Vec<(String, Json)>),
}

impl Json {
    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(fields) => fields.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// Integer value of a number, accepting integral fractions and exponents
    /// (`1.0`, `1e2`). `None` for non-numbers, fractions and overflow.
    pub fn integer(&self) -> Option<i128> {
        let Json::Number(text) = self else {
            return None;
        };
        if text.bytes().all(|b| b.is_ascii_digit() || b == b'-') {
            return text.parse::<i128>().ok();
        }
        let value: f64 = text.parse().ok()?;
        if !value.is_finite() || value.fract() != 0.0 || value.abs() >= 1.7e38 {
            return None;
        }
        Some(value as i128)
    }

    /// Finite double value of a number.
    pub fn double(&self) -> Option<f64> {
        let Json::Number(text) = self else {
            return None;
        };
        let value: f64 = text.parse().ok()?;
        value.is_finite().then_some(value)
    }

    /// String value, if this is a string.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Json::String(text) => Some(text),
            _ => None,
        }
    }

    /// Compact single-line text: object keys in document order (a duplicate
    /// key keeps its first value, as [`Json::get`] reads it), numbers as
    /// their source text, strings escaped like the control writer.
    ///
    /// The terminal bridge (beamlink-host) re-emits runtime JSON with it.
    /// Swift did that with `JSONSerialization`, whose key order is not
    /// defined, so only the value is part of the contract there.
    pub fn to_compact_string(&self) -> String {
        let mut out = String::new();
        self.write_compact(&mut out);
        out
    }

    fn write_compact(&self, out: &mut String) {
        match self {
            Json::Null => out.push_str("null"),
            Json::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
            Json::Number(text) => out.push_str(text),
            Json::String(text) => write_string(text, out),
            Json::Array(items) => {
                out.push('[');
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    item.write_compact(out);
                }
                out.push(']');
            }
            Json::Object(fields) => {
                out.push('{');
                let mut written: Vec<&str> = Vec::with_capacity(fields.len());
                for (key, value) in fields {
                    if written.contains(&key.as_str()) {
                        continue;
                    }
                    if !written.is_empty() {
                        out.push(',');
                    }
                    written.push(key);
                    write_string(key, out);
                    out.push(':');
                    value.write_compact(out);
                }
                out.push('}');
            }
        }
    }
}

/// Parses one JSON document (the reader rules in the module docs).
pub fn parse(bytes: &[u8]) -> Result<Json, ProtocolError> {
    let bytes = bytes.strip_prefix(UTF8_BOM).unwrap_or(bytes);
    let text = std::str::from_utf8(bytes).map_err(|error| ProtocolError::Json {
        offset: error.valid_up_to(),
        reason: "invalid UTF-8",
    })?;
    let mut parser = Parser {
        text,
        bytes: text.as_bytes(),
        pos: 0,
        depth: 0,
    };
    parser.skip_whitespace();
    let value = parser.value()?;
    parser.skip_whitespace();
    if parser.pos != parser.bytes.len() {
        return Err(parser.error("trailing characters"));
    }
    Ok(value)
}

struct Parser<'a> {
    text: &'a str,
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
}

impl Parser<'_> {
    fn error(&self, reason: &'static str) -> ProtocolError {
        ProtocolError::Json {
            offset: self.pos,
            reason,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_whitespace(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn expect(&mut self, byte: u8, reason: &'static str) -> Result<(), ProtocolError> {
        if self.peek() == Some(byte) {
            self.pos += 1;
            Ok(())
        } else {
            Err(self.error(reason))
        }
    }

    fn value(&mut self) -> Result<Json, ProtocolError> {
        match self.peek() {
            Some(b'{') => self.object(),
            Some(b'[') => self.array(),
            Some(b'"') => Ok(Json::String(self.string()?)),
            Some(b't') => self.literal("true", Json::Bool(true)),
            Some(b'f') => self.literal("false", Json::Bool(false)),
            Some(b'n') => self.literal("null", Json::Null),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(_) => Err(self.error("unexpected character")),
            None => Err(self.error("unexpected end of input")),
        }
    }

    fn enter(&mut self) -> Result<(), ProtocolError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(self.error("nesting too deep"));
        }
        Ok(())
    }

    fn object(&mut self) -> Result<Json, ProtocolError> {
        self.pos += 1;
        self.enter()?;
        let mut fields = Vec::new();
        self.skip_whitespace();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            self.depth -= 1;
            return Ok(Json::Object(fields));
        }
        loop {
            self.skip_whitespace();
            if self.peek() != Some(b'"') {
                return Err(self.error("expected object key"));
            }
            let key = self.string()?;
            self.skip_whitespace();
            self.expect(b':', "expected ':'")?;
            self.skip_whitespace();
            let value = self.value()?;
            fields.push((key, value));
            self.skip_whitespace();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    break;
                }
                _ => return Err(self.error("expected ',' or '}'")),
            }
        }
        self.depth -= 1;
        Ok(Json::Object(fields))
    }

    fn array(&mut self) -> Result<Json, ProtocolError> {
        self.pos += 1;
        self.enter()?;
        let mut items = Vec::new();
        self.skip_whitespace();
        if self.peek() == Some(b']') {
            self.pos += 1;
            self.depth -= 1;
            return Ok(Json::Array(items));
        }
        loop {
            self.skip_whitespace();
            items.push(self.value()?);
            self.skip_whitespace();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    break;
                }
                _ => return Err(self.error("expected ',' or ']'")),
            }
        }
        self.depth -= 1;
        Ok(Json::Array(items))
    }

    fn literal(&mut self, word: &'static str, value: Json) -> Result<Json, ProtocolError> {
        if self.bytes[self.pos..].starts_with(word.as_bytes()) {
            self.pos += word.len();
            Ok(value)
        } else {
            Err(self.error("invalid literal"))
        }
    }

    fn digits(&mut self) -> usize {
        let start = self.pos;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        self.pos - start
    }

    fn number(&mut self) -> Result<Json, ProtocolError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => {
                self.digits();
            }
            _ => return Err(self.error("invalid number")),
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if self.digits() == 0 {
                return Err(self.error("invalid number"));
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if self.digits() == 0 {
                return Err(self.error("invalid number"));
            }
        }
        Ok(Json::Number(self.text[start..self.pos].to_string()))
    }

    fn hex4(&mut self) -> Result<u32, ProtocolError> {
        let digits = self
            .bytes
            .get(self.pos..self.pos + 4)
            .ok_or_else(|| self.error("short \\u escape"))?;
        let mut value = 0u32;
        for &digit in digits {
            let nibble = (digit as char)
                .to_digit(16)
                .ok_or_else(|| self.error("invalid \\u escape"))?;
            value = value << 4 | nibble;
        }
        self.pos += 4;
        Ok(value)
    }

    fn string(&mut self) -> Result<String, ProtocolError> {
        self.pos += 1; // opening quote
        let mut out = String::new();
        let mut run = self.pos;
        loop {
            let Some(byte) = self.peek() else {
                return Err(self.error("unterminated string"));
            };
            match byte {
                b'"' => {
                    out.push_str(&self.text[run..self.pos]);
                    self.pos += 1;
                    return Ok(out);
                }
                b'\\' => {
                    out.push_str(&self.text[run..self.pos]);
                    self.pos += 1;
                    let escape = self
                        .peek()
                        .ok_or_else(|| self.error("unterminated escape"))?;
                    self.pos += 1;
                    match escape {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => out.push(self.unicode_escape()?),
                        _ => return Err(self.error("invalid escape")),
                    }
                    run = self.pos;
                }
                0x00..=0x1F => return Err(self.error("control character in string")),
                _ => self.pos += 1,
            }
        }
    }

    fn unicode_escape(&mut self) -> Result<char, ProtocolError> {
        let first = self.hex4()?;
        let scalar = match first {
            0xD800..=0xDBFF => {
                if !self.bytes[self.pos..].starts_with(b"\\u") {
                    return Err(self.error("lone surrogate"));
                }
                self.pos += 2;
                let second = self.hex4()?;
                if !(0xDC00..=0xDFFF).contains(&second) {
                    return Err(self.error("lone surrogate"));
                }
                0x10000 + ((first - 0xD800) << 10) + (second - 0xDC00)
            }
            0xDC00..=0xDFFF => return Err(self.error("lone surrogate")),
            other => other,
        };
        char::from_u32(scalar).ok_or_else(|| self.error("invalid scalar"))
    }
}

/// Writes a JSON string the way Swift's JSONEncoder does.
pub(crate) fn write_string(value: &str, out: &mut String) {
    out.reserve(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '/' => out.push_str("\\/"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Formats a double the way Swift's JSONEncoder does; `None` for NaN and
/// infinities (Swift throws for them).
pub(crate) fn format_double(value: f64) -> Option<String> {
    if !value.is_finite() {
        return None;
    }
    if value == 0.0 {
        return Some(if value.is_sign_negative() { "-0" } else { "0" }.to_string());
    }
    let scientific = shortest_scientific(value.abs());
    let (mantissa, exponent) = scientific.split_once('e')?;
    let exponent: i32 = exponent.parse().ok()?;
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();

    let mut out = String::new();
    if value < 0.0 {
        out.push('-');
    }
    if exponent < -4 || value.abs() > 9_007_199_254_740_992.0 {
        out.push_str(mantissa);
        out.push('e');
        out.push(if exponent < 0 { '-' } else { '+' });
        let _ = write!(out, "{:02}", exponent.unsigned_abs());
    } else if exponent < 0 {
        out.push_str("0.");
        for _ in 0..(-exponent - 1) {
            out.push('0');
        }
        out.push_str(&digits);
    } else {
        let integer_len = exponent as usize + 1;
        if digits.len() <= integer_len {
            out.push_str(&digits);
            for _ in digits.len()..integer_len {
                out.push('0');
            }
        } else {
            out.push_str(&digits[..integer_len]);
            out.push('.');
            out.push_str(&digits[integer_len..]);
        }
    }
    Some(out)
}

/// Shortest round-trip digits of a positive finite double in scientific form
/// ("1.5e-7", "1e16"), choosing like Swift when two candidates of that
/// length are equally close: the even last digit. Rust's `{:e}` breaks that
/// tie the other way (1000000000000000.25 → `.3`, Swift `.2`), so instead
/// take the first precision whose correctly rounded (ties-to-even) form
/// parses back to the same value: shortest, nearest, ties even. A shorter
/// form never ends in 0, so no trailing zeros appear.
fn shortest_scientific(value: f64) -> String {
    for precision in 0..17 {
        let candidate = format!("{value:.precision$e}");
        if candidate.parse::<f64>() == Ok(value) {
            return candidate;
        }
    }
    format!("{value:.16e}")
}

/// Collects rendered fields and writes them as one object with sorted keys.
pub(crate) struct ObjectWriter {
    fields: Vec<(&'static str, String)>,
}

impl ObjectWriter {
    pub(crate) fn new() -> Self {
        Self { fields: Vec::new() }
    }

    pub(crate) fn push(&mut self, key: &'static str, rendered: String) {
        self.fields.push((key, rendered));
    }

    pub(crate) fn finish(mut self) -> String {
        self.fields
            .sort_unstable_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
        let capacity = self
            .fields
            .iter()
            .map(|(k, v)| k.len() + v.len() + 4)
            .sum::<usize>()
            + 2;
        let mut out = String::with_capacity(capacity);
        out.push('{');
        for (index, (key, value)) in self.fields.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            write_string(key, &mut out);
            out.push(':');
            out.push_str(value);
        }
        out.push('}');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doubles_follow_swift_description() {
        let cases = [
            (0.0, "0"),
            (-0.0, "-0"),
            (1.0, "1"),
            (0.5, "0.5"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (1.5e-7, "1.5e-07"),
            (1e15, "1000000000000000"),
            (9_007_199_254_740_992.0, "9007199254740992"),
            (9_007_199_254_740_994.0, "9.007199254740994e+15"),
            (1e16, "1e+16"),
            (1e300, "1e+300"),
            (5e-324, "5e-324"),
            (-3.25, "-3.25"),
            // Tie between two 17-digit forms: Swift keeps the even digit.
            (1000000000000000.2, "1000000000000000.2"),
        ];
        for (value, expected) in cases {
            assert_eq!(format_double(value).as_deref(), Some(expected), "{value:e}");
        }
        assert_eq!(format_double(f64::NAN), None);
        assert_eq!(format_double(f64::INFINITY), None);
    }

    #[test]
    fn duplicate_keys_keep_the_first_value() {
        let value = parse(br#"{"a":1,"a":2}"#).unwrap();
        assert_eq!(value.get("a"), Some(&Json::Number("1".into())));
    }

    #[test]
    fn rejects_malformed_numbers() {
        for bad in ["01", "1.", ".5", "-", "1e", "+1", "1e+"] {
            assert!(parse(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn nesting_is_bounded() {
        let deep = "[".repeat(MAX_DEPTH + 1) + &"]".repeat(MAX_DEPTH + 1);
        assert!(parse(deep.as_bytes()).is_err());
        let ok = "[".repeat(MAX_DEPTH) + &"]".repeat(MAX_DEPTH);
        assert!(parse(ok.as_bytes()).is_ok());
    }
}
