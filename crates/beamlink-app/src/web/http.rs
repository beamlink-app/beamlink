//! 브라우저 페이지에 필요한 HTTP/1.1 조각(Swift `HTTP.swift`): 한 번에 한 요청,
//! 헤드 16KiB·본문 64KiB 한도, chunked 업로드 거부, 파이프라이닝(남은 바이트 보관).

use std::collections::HashMap;

use beamlink_protocol::{Json, parse_json};

pub const MAX_HEAD_BYTES: usize = 16 * 1024;
pub const MAX_BODY_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub method: String,
    /// 쿼리 없는 디코드된 경로.
    pub path: String,
    pub query: HashMap<String, String>,
    /// 소문자 이름. 반복 헤더는 ", " 로 잇는다.
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(&name.to_lowercase()).map(String::as_str)
    }

    /// `Authorization: Bearer <token>`.
    pub fn bearer_token(&self) -> Option<String> {
        let value = self.header("authorization")?;
        let (scheme, token) = value.split_once(' ')?;
        let token = token.trim();
        (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then(|| token.to_string())
    }

    pub fn is_websocket_upgrade(&self) -> bool {
        self.header("upgrade")
            .is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
            && self
                .header("connection")
                .is_some_and(|v| v.to_lowercase().contains("upgrade"))
    }

    /// 본문이 JSON 객체면.
    pub fn json_body(&self) -> Option<Json> {
        if self.body.is_empty() {
            return None;
        }
        parse_json(&self.body)
            .ok()
            .filter(|j| matches!(j, Json::Object(_)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseError {
    Malformed,
    TooLarge,
    Unsupported,
}

/// 점진 파서. 완성된 요청 뒤 바이트는 남긴다(WebSocket 첫 프레임 등).
#[derive(Default)]
pub struct Parser {
    buffer: Vec<u8>,
}

impl Parser {
    pub fn feed(&mut self, data: &[u8]) -> Result<Option<Request>, ParseError> {
        self.buffer.extend_from_slice(data);
        self.next()
    }

    pub fn next(&mut self) -> Result<Option<Request>, ParseError> {
        let Some(head_end) = find(&self.buffer, b"\r\n\r\n") else {
            if self.buffer.len() > MAX_HEAD_BYTES {
                return Err(ParseError::TooLarge);
            }
            return Ok(None);
        };
        if head_end > MAX_HEAD_BYTES {
            return Err(ParseError::Malformed);
        }
        let head =
            std::str::from_utf8(&self.buffer[..head_end]).map_err(|_| ParseError::Malformed)?;
        let mut lines = head.split("\r\n");
        let request_line: Vec<&str> = lines
            .next()
            .unwrap_or("")
            .split(' ')
            .filter(|p| !p.is_empty())
            .collect();
        if request_line.len() != 3 || !request_line[2].starts_with("HTTP/1.") {
            return Err(ParseError::Malformed);
        }
        let mut headers: HashMap<String, String> = HashMap::new();
        for line in lines.filter(|l| !l.is_empty()) {
            let (name, value) = line.split_once(':').ok_or(ParseError::Malformed)?;
            let name = name.trim_matches([' ', '\t']).to_lowercase();
            let value = value.trim_matches([' ', '\t']).to_string();
            if name.is_empty() {
                return Err(ParseError::Malformed);
            }
            headers
                .entry(name)
                .and_modify(|old| {
                    old.push_str(", ");
                    old.push_str(&value);
                })
                .or_insert(value);
        }
        if headers.contains_key("transfer-encoding") {
            return Err(ParseError::Unsupported);
        }
        let body_length = match headers.get("content-length") {
            Some(raw) => {
                let value: i64 = raw.parse().map_err(|_| ParseError::Malformed)?;
                if value < 0 {
                    return Err(ParseError::Malformed);
                }
                if value as u64 > MAX_BODY_BYTES as u64 {
                    return Err(ParseError::TooLarge);
                }
                value as usize
            }
            None => 0,
        };
        let body_start = head_end + 4;
        if self.buffer.len() - body_start < body_length {
            return Ok(None);
        }
        let method = request_line[0].to_uppercase();
        let target = request_line[1].to_string();
        let body = self.buffer[body_start..body_start + body_length].to_vec();
        self.buffer.drain(..body_start + body_length);
        let (path, query) = split_target(&target)?;
        Ok(Some(Request {
            method,
            path,
            query,
            headers,
            body,
        }))
    }

    /// 마지막 완성 요청 뒤에 온 바이트.
    pub fn take_remainder(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.buffer)
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// `URLComponents(string:)` 이 받는 글자(RFC 3986 unreserved·reserved·`%`). 그 밖(공백 등)은 실패.
fn is_uri_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"-._~:/?#[]@!$&'()*+,;=%".contains(&b)
}

/// `%XX` 디코드. 잘못된 `%` 나 UTF-8 이 아니면 None(Swift `removingPercentEncoding` nil).
fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// 경로·쿼리 분리. 경로는 디코드(실패하면 원문) 후 `/../`·끝 `/..` 거부. 쿼리 항목은 같은 이름이면
/// 뒤의 값.
fn split_target(target: &str) -> Result<(String, HashMap<String, String>), ParseError> {
    if !target.starts_with('/') || !target.bytes().all(is_uri_char) {
        return Err(ParseError::Malformed);
    }
    let without_fragment = target.split('#').next().unwrap_or("");
    let (raw_path, raw_query) = match without_fragment.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (without_fragment, None),
    };
    let mut query = HashMap::new();
    if let Some(raw_query) = raw_query {
        for item in raw_query.split('&').filter(|i| !i.is_empty()) {
            let (name, value) = item.split_once('=').unwrap_or((item, ""));
            let name = percent_decode(name).unwrap_or_else(|| name.to_string());
            let value = percent_decode(value).unwrap_or_else(|| value.to_string());
            query.insert(name, value);
        }
    }
    let path = percent_decode(raw_path).unwrap_or_else(|| raw_path.to_string());
    if path.contains("/../") || path.ends_with("/..") {
        return Err(ParseError::Malformed);
    }
    Ok((path, query))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

const BASELINE: [(&str, &str); 3] = [
    ("X-Content-Type-Options", "nosniff"),
    ("Referrer-Policy", "no-referrer"),
    ("X-Frame-Options", "DENY"),
];

impl Response {
    pub fn new(status: u16, headers: Vec<(String, String)>, body: Vec<u8>) -> Self {
        Self {
            status,
            headers,
            body,
        }
    }

    /// JSON 객체 응답(본문은 키 정렬 — 호출자가 정렬된 키로 넘긴다).
    pub fn json(status: u16, body: String) -> Self {
        Self::new(
            status,
            vec![
                (
                    "Content-Type".into(),
                    "application/json; charset=utf-8".into(),
                ),
                ("Cache-Control".into(), "no-store".into()),
            ],
            body.into_bytes(),
        )
    }

    /// `{"error":"<code>"}`.
    pub fn error(status: u16, code: &str) -> Self {
        Self::json(
            status,
            format!("{{\"error\":{}}}", crate::trust_store::quoted(code)),
        )
    }

    /// 호출자 헤더 먼저, 빠진 기본 보안 헤더 나중. 101 이 아니면 Content-Length·Connection.
    pub fn serialized(&self, keep_alive: bool) -> Vec<u8> {
        let mut text = format!("HTTP/1.1 {} {}\r\n", self.status, reason(self.status));
        let mut names = Vec::new();
        for (name, value) in &self.headers {
            names.push(name.to_lowercase());
            text.push_str(&format!("{name}: {value}\r\n"));
        }
        for (name, value) in BASELINE {
            if !names.contains(&name.to_lowercase()) {
                text.push_str(&format!("{name}: {value}\r\n"));
            }
        }
        if self.status != 101 {
            text.push_str(&format!("Content-Length: {}\r\n", self.body.len()));
            text.push_str(&format!(
                "Connection: {}\r\n",
                if keep_alive { "keep-alive" } else { "close" }
            ));
        }
        text.push_str("\r\n");
        let mut data = text.into_bytes();
        data.extend_from_slice(&self.body);
        data
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        101 => "Switching Protocols",
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        421 => "Misdirected Request",
        426 => "Upgrade Required",
        429 => "Too Many Requests",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pipelined_requests_and_keeps_remainder() {
        let mut parser = Parser::default();
        let raw = b"POST /api/pair?x=1&y=%41 HTTP/1.1\r\nHost: m.local\r\nX-A: 1\r\nx-a: 2\r\nContent-Length: 2\r\n\r\n{}GET /a%20b HTTP/1.1\r\n\r\nrest";
        let first = parser.feed(&raw[..20]).unwrap();
        assert!(first.is_none());
        let first = parser.feed(&raw[20..]).unwrap().unwrap();
        assert_eq!(first.method, "POST");
        assert_eq!(first.path, "/api/pair");
        assert_eq!(first.query.get("y").map(String::as_str), Some("A"));
        assert_eq!(first.header("X-A"), Some("1, 2"));
        assert_eq!(first.body, b"{}");
        let second = parser.next().unwrap().unwrap();
        assert_eq!(second.path, "/a b");
        assert_eq!(parser.take_remainder(), b"rest");
    }

    #[test]
    fn limits_and_rejections() {
        let mut big_head = Parser::default();
        assert_eq!(
            big_head.feed(&vec![b'a'; MAX_HEAD_BYTES + 1]),
            Err(ParseError::TooLarge)
        );
        let body = format!(
            "POST / HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
            MAX_BODY_BYTES + 1
        );
        assert_eq!(
            Parser::default().feed(body.as_bytes()),
            Err(ParseError::TooLarge)
        );
        let chunked = b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n";
        assert_eq!(
            Parser::default().feed(chunked),
            Err(ParseError::Unsupported)
        );
        for bad in [
            &b"GET / HTTP/2\r\n\r\n"[..],
            b"GET /a/../b HTTP/1.1\r\n\r\n",
            b"GET /a/.. HTTP/1.1\r\n\r\n",
            b"GET x HTTP/1.1\r\n\r\n",
            b"GET / HTTP/1.1\r\nnocolon\r\n\r\n",
            b"GET / HTTP/1.1\r\nContent-Length: -1\r\n\r\n",
        ] {
            assert_eq!(Parser::default().feed(bad), Err(ParseError::Malformed));
        }
    }

    #[test]
    fn response_bytes_put_caller_headers_first() {
        let r = Response::error(404, "not_found");
        assert_eq!(
            String::from_utf8(r.serialized(true)).unwrap(),
            "HTTP/1.1 404 Not Found\r\nContent-Type: application/json; charset=utf-8\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nX-Frame-Options: DENY\r\nContent-Length: 21\r\nConnection: keep-alive\r\n\r\n{\"error\":\"not_found\"}"
        );
        let switching = Response::new(
            101,
            vec![("X-Frame-Options".into(), "SAMEORIGIN".into())],
            vec![],
        );
        let text = String::from_utf8(switching.serialized(false)).unwrap();
        assert!(text.contains("X-Frame-Options: SAMEORIGIN") && !text.contains("DENY"));
        assert!(!text.contains("Content-Length") && text.ends_with("\r\n\r\n"));
    }

    #[test]
    fn bearer_and_upgrade() {
        let mut parser = Parser::default();
        let r = parser
            .feed(b"GET /ws HTTP/1.1\r\nUpgrade: WebSocket\r\nConnection: keep-alive, Upgrade\r\nAuthorization: Bearer  tok \r\n\r\n")
            .unwrap()
            .unwrap();
        assert!(r.is_websocket_upgrade());
        assert_eq!(r.bearer_token().as_deref(), Some("tok"));
    }
}
