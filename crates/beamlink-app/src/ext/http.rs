//! 내장 페이지의 바깥 요청 규칙.
//!
//! 페이지는 CSP 로 바깥에 직접 연결하지 못하고, 앱이 대신 요청한다(`http.fetch`). 이 모듈은 그 전에 검사한다:
//! - 주소는 `http`/`https` 만, 사용자 정보(`user@`) 없음, 호스트 필수.
//! - 이름 풀이 결과가 하나라도 공인 주소가 아니면(루프백·사설·링크 로컬·CGNAT·멀티캐스트·문서용·IPv6 고유 로컬
//!   ·IPv4 대응 주소 포함) 막는다 — 내장 페이지가 이 Mac·사내망을 두드리지 못하게.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use super::bridge::BridgeError;

/// 요청 주소의 (스킴, 호스트, 포트).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub https: bool,
    pub host: String,
    pub port: u16,
}

/// 주소를 검사한다.
pub fn check_url(url: &str) -> Result<Target, BridgeError> {
    let bad = |why: &str| BridgeError::new("bad-url", why.to_string());
    let (https, rest) = if let Some(rest) = url.strip_prefix("https://") {
        (true, rest)
    } else if let Some(rest) = url.strip_prefix("http://") {
        (false, rest)
    } else {
        return Err(bad("only http and https"));
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return Err(bad("credentials in the URL are not allowed"));
    }
    let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
        let (host, after) = v6.split_once(']').ok_or_else(|| bad("bad IPv6 host"))?;
        (host.to_string(), after.strip_prefix(':'))
    } else {
        match authority.rsplit_once(':') {
            Some((host, port)) => (host.to_string(), Some(port)),
            None => (authority.to_string(), None),
        }
    };
    if host.is_empty() {
        return Err(bad("host is missing"));
    }
    let port = match port {
        None | Some("") => {
            if https {
                443
            } else {
                80
            }
        }
        Some(text) => text.parse::<u16>().map_err(|_| bad("bad port"))?,
    };
    Ok(Target {
        https,
        host: host.to_ascii_lowercase(),
        port,
    })
}

/// 공인 주소인가.
pub fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => public_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return public_v4(v4);
            }
            public_v6(v6)
        }
    }
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    !(ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_documentation()
        || a == 0
        || (a == 100 && (64..=127).contains(&b))
        || (a == 198 && (b == 18 || b == 19))
        || a >= 240)
}

fn public_v6(ip: Ipv6Addr) -> bool {
    let first = ip.segments()[0];
    !(ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || (first & 0xfe00) == 0xfc00
        || (first & 0xffc0) == 0xfe80
        || first == 0x2001 && ip.segments()[1] == 0x0db8)
}

/// 이름 풀이 결과 전부가 공인 주소여야 통과(하나라도 아니면 거부, 결과 없음도 거부).
pub fn check_resolved(addresses: &[IpAddr]) -> Result<(), BridgeError> {
    if addresses.is_empty() {
        return Err(BridgeError::new("unresolved", "host did not resolve"));
    }
    if let Some(ip) = addresses.iter().find(|ip| !public_ip(**ip)) {
        return Err(BridgeError::new(
            "blocked-host",
            format!("{ip} is not a public address"),
        ));
    }
    Ok(())
}

/// 응답 본문 상한과 요청 시한.
pub const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
pub const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// 페이지가 보낸 `http.fetch` 인자 `{url, method?, headers?, body?}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchRequest {
    pub url: String,
    pub target: Target,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
}

/// 앱이 정하거나 위험한 머리(페이지가 넣어도 버린다).
const DROPPED_HEADERS: [&str; 5] = [
    "host",
    "content-length",
    "cookie",
    "connection",
    "transfer-encoding",
];

/// 인자를 검사한다: 주소 규칙, 메서드 목록, 머리 이름(영문·숫자·`-`)·값(줄바꿈 없음), 본문은 문자열.
pub fn parse_fetch(args: &beamlink_protocol::Json) -> Result<FetchRequest, BridgeError> {
    use beamlink_protocol::Json;
    let url = args
        .get("url")
        .and_then(Json::as_str)
        .ok_or_else(|| BridgeError::bad_args("url is required"))?
        .to_string();
    let target = check_url(&url)?;
    let method = args
        .get("method")
        .and_then(Json::as_str)
        .unwrap_or("GET")
        .to_ascii_uppercase();
    if !["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD"].contains(&method.as_str()) {
        return Err(BridgeError::bad_args(format!(
            "method {method} is not allowed"
        )));
    }
    let mut headers = Vec::new();
    match args.get("headers") {
        None | Some(Json::Null) => {}
        Some(Json::Object(fields)) => {
            for (name, value) in fields {
                let value = value
                    .as_str()
                    .ok_or_else(|| BridgeError::bad_args("header values must be strings"))?;
                let good_name = !name.is_empty()
                    && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
                if !good_name || value.contains(['\r', '\n']) {
                    return Err(BridgeError::bad_args(format!("bad header {name}")));
                }
                if DROPPED_HEADERS.contains(&name.to_ascii_lowercase().as_str()) {
                    continue;
                }
                headers.push((name.clone(), value.to_string()));
            }
        }
        Some(_) => return Err(BridgeError::bad_args("headers must be an object")),
    }
    let body = match args.get("body") {
        None | Some(Json::Null) => None,
        Some(Json::String(text)) => Some(text.as_bytes().to_vec()),
        Some(_) => return Err(BridgeError::bad_args("body must be a string")),
    };
    Ok(FetchRequest {
        url,
        target,
        method,
        headers,
        body,
    })
}

/// 응답을 페이지에 돌려줄 모양 `{status, contentType, body}`(본문은 UTF-8, 깨진 바이트는 대체 문자).
pub fn reply_json(
    status: isize,
    content_type: Option<&str>,
    body: &[u8],
) -> beamlink_protocol::Json {
    use beamlink_protocol::Json;
    Json::Object(vec![
        ("status".into(), Json::Number(status.to_string())),
        (
            "contentType".into(),
            content_type.map_or(Json::Null, |t| Json::String(t.into())),
        ),
        (
            "body".into(),
            Json::String(String::from_utf8_lossy(body).into_owned()),
        ),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_must_be_plain_http_or_https() {
        assert_eq!(
            check_url("https://api.linear.app/graphql").unwrap(),
            Target {
                https: true,
                host: "api.linear.app".into(),
                port: 443
            }
        );
        assert_eq!(check_url("http://Example.com:8080/a?b").unwrap().port, 8080);
        assert_eq!(
            check_url("https://[2606:4700::1]/").unwrap().host,
            "2606:4700::1"
        );
        for bad in [
            "ftp://example.com/",
            "file:///etc/hosts",
            "https://user:pw@example.com/",
            "https:///path",
            "https://example.com:99999/",
            "javascript:alert(1)",
        ] {
            assert_eq!(check_url(bad).unwrap_err().code, "bad-url", "{bad}");
        }
    }

    #[test]
    fn only_public_addresses_pass() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        for public in ["1.1.1.1", "140.82.112.3", "2606:4700::1111"] {
            assert!(public_ip(ip(public)), "{public}");
        }
        for private in [
            "127.0.0.1",
            "10.1.2.3",
            "172.20.0.1",
            "192.168.1.10",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "fd00::1",
            "fe80::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "2001:db8::1",
        ] {
            assert!(!public_ip(ip(private)), "{private}");
        }
        assert!(check_resolved(&[ip("1.1.1.1")]).is_ok());
        assert_eq!(
            check_resolved(&[ip("1.1.1.1"), ip("10.0.0.1")])
                .unwrap_err()
                .code,
            "blocked-host"
        );
        assert_eq!(check_resolved(&[]).unwrap_err().code, "unresolved");
    }

    #[test]
    fn fetch_args_are_checked_and_risky_headers_dropped() {
        let args = |text: &str| beamlink_protocol::parse_json(text.as_bytes()).unwrap();
        let ok = parse_fetch(&args(
            r#"{"url":"https://api.linear.app/graphql","method":"post",
                "headers":{"Content-Type":"application/json","Host":"evil","Cookie":"a=b"},
                "body":"{\"q\":1}"}"#,
        ))
        .unwrap();
        assert_eq!(ok.method, "POST");
        assert_eq!(ok.target.host, "api.linear.app");
        assert_eq!(
            ok.headers,
            [("Content-Type".to_string(), "application/json".to_string())]
        );
        assert_eq!(ok.body.as_deref(), Some(br#"{"q":1}"#.as_slice()));
        assert_eq!(
            parse_fetch(&args(r#"{"url":"https://a.example/"}"#))
                .unwrap()
                .method,
            "GET"
        );
        for bad in [
            r#"{}"#,
            r#"{"url":"https://a.example/","method":"TRACE"}"#,
            r#"{"url":"https://a.example/","headers":{"X-A":"1\r\nX-B: 2"}}"#,
            r#"{"url":"https://a.example/","headers":{"X A":"1"}}"#,
            r#"{"url":"https://a.example/","headers":[]}"#,
            r#"{"url":"https://a.example/","body":{"a":1}}"#,
        ] {
            assert_eq!(
                parse_fetch(&args(bad)).unwrap_err().code,
                "bad-args",
                "{bad}"
            );
        }
        assert_eq!(
            parse_fetch(&args(r#"{"url":"file:///etc/hosts"}"#))
                .unwrap_err()
                .code,
            "bad-url"
        );
        let reply = reply_json(200, Some("text/plain"), "안녕".as_bytes());
        assert_eq!(
            reply.to_compact_string(),
            r#"{"status":200,"contentType":"text\/plain","body":"안녕"}"#
        );
    }
}
