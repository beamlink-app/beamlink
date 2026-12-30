//! 브라우저 접속 허용 범위(Swift `WebAccessPolicy`). 토큰을 보기 전에 막는다:
//! 접속 주소(루프백·사설망·Tailscale·IPv6 ULA/링크로컬만), Host 헤더(DNS rebinding 방어),
//! Origin(상태 변경 요청·WebSocket 은 같은 출처만).

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// 페이지를 열 수 있는 범위(`web.reach` 원시값).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// 이 Mac 만(루프백 바인드).
    ThisMac,
    /// 로컬 네트워크와 Tailscale.
    Network,
}

impl Reach {
    /// 저장값 → 범위. 모르는 값·없음은 기본 network.
    pub fn from_raw(raw: Option<&str>) -> Self {
        match raw {
            Some("local") => Self::ThisMac,
            _ => Self::Network,
        }
    }
}

fn ipv4_allowed(octets: [u8; 4]) -> bool {
    matches!(
        (octets[0], octets[1]),
        (127, _) | (10, _) | (192, 168) | (169, 254) | (172, 16..=31) | (100, 64..=127)
    )
}

fn ipv6_allowed(address: &Ipv6Addr) -> bool {
    let bytes = address.octets();
    *address == Ipv6Addr::LOCALHOST
        || (bytes[0] == 0xFE && bytes[1] & 0xC0 == 0x80)
        || bytes[0] & 0xFE == 0xFC
}

fn mapped_ipv4(address: &Ipv6Addr) -> Option<Ipv4Addr> {
    let b = address.octets();
    (b[..10].iter().all(|x| *x == 0) && b[10] == 0xFF && b[11] == 0xFF)
        .then(|| Ipv4Addr::new(b[12], b[13], b[14], b[15]))
}

/// network 범위의 상대 주소 판정. IPv4-mapped 는 IPv4 규칙. 공인 주소(포트포워딩)는 거부.
pub fn is_allowed_peer(peer: IpAddr) -> bool {
    match peer {
        IpAddr::V4(v4) => ipv4_allowed(v4.octets()),
        IpAddr::V6(v6) => {
            mapped_ipv4(&v6).map_or_else(|| ipv6_allowed(&v6), |v4| ipv4_allowed(v4.octets()))
        }
    }
}

pub fn is_loopback(peer: IpAddr) -> bool {
    match peer {
        IpAddr::V4(v4) => v4.octets()[0] == 127,
        IpAddr::V6(v6) => {
            v6 == Ipv6Addr::LOCALHOST || mapped_ipv4(&v6).is_some_and(|v4| v4.octets()[0] == 127)
        }
    }
}

/// `"Mac.local:8485"` → `"mac.local"`, `"[::1]:8485"` → `"::1"`. 끝 점 제거.
pub fn host_name(header: Option<&str>) -> Option<String> {
    let mut value = header?.trim().to_lowercase();
    if value.is_empty() {
        return None;
    }
    if let Some(rest) = value.strip_prefix('[') {
        return rest.find(']').map(|close| rest[..close].to_string());
    }
    if let Some(colon) = value.rfind(':') {
        value.truncate(colon);
    }
    if value.ends_with('.') {
        value.pop();
    }
    (!value.is_empty()).then_some(value)
}

/// IP 리터럴·localhost·*.local·*.ts.net·이 Mac 의 이름(소문자)만.
pub fn is_allowed_host(header: Option<&str>, mac_names: &HashSet<String>) -> bool {
    let Some(name) = host_name(header) else {
        return false;
    };
    name.parse::<IpAddr>().is_ok()
        || name == "localhost"
        || name.ends_with(".local")
        || name.ends_with(".ts.net")
        || mac_names.contains(&name)
}

/// Origin 의 scheme(http/https)·host·port 가 요청한 Host 헤더와 같아야 한다(대소문자 무시).
pub fn is_same_origin(origin: Option<&str>, host_header: Option<&str>) -> bool {
    let (Some(origin), Some(host_header)) = (origin, host_header) else {
        return false;
    };
    let Some((scheme, rest)) = origin.split_once("://") else {
        return false;
    };
    let scheme = scheme.to_lowercase();
    if scheme != "http" && scheme != "https" {
        return false;
    }
    // authority 는 경로·쿼리 앞까지. userinfo 는 Origin 에 오지 않는다.
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() {
        return false;
    }
    authority.to_lowercase() == host_header.to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn peers_follow_swift_ranges() {
        for ok in [
            "127.0.0.1",
            "10.1.2.3",
            "192.168.0.25",
            "169.254.1.1",
            "172.31.0.1",
            "100.64.0.2",
            "::1",
            "fe80::1",
            "fd7a:115c:a1e0::1",
            "::ffff:192.168.1.2",
        ] {
            assert!(is_allowed_peer(ip(ok)), "{ok}");
        }
        for bad in [
            "8.8.8.8",
            "172.32.0.1",
            "100.128.0.1",
            "2001:db8::1",
            "::ffff:8.8.8.8",
        ] {
            assert!(!is_allowed_peer(ip(bad)), "{bad}");
        }
        assert!(
            is_loopback(ip("127.5.5.5"))
                && is_loopback(ip("::1"))
                && is_loopback(ip("::ffff:127.0.0.1"))
        );
        assert!(!is_loopback(ip("192.168.0.1")));
    }

    #[test]
    fn host_header_rules() {
        let names: HashSet<String> = ["my-mac".to_string()].into();
        assert_eq!(
            host_name(Some("Mac.local:8485")).as_deref(),
            Some("mac.local")
        );
        assert_eq!(host_name(Some("[::1]:8485")).as_deref(), Some("::1"));
        assert_eq!(
            host_name(Some("example.com.")).as_deref(),
            Some("example.com")
        );
        assert_eq!(host_name(Some("  ")), None);
        for ok in [
            "192.168.0.2:8485",
            "[fe80::1]:1",
            "localhost:8485",
            "x.local",
            "m.tail1.ts.net",
            "My-Mac:8485",
        ] {
            assert!(is_allowed_host(Some(ok), &names), "{ok}");
        }
        for bad in ["evil.com:8485", "", "local"] {
            assert!(!is_allowed_host(Some(bad), &names), "{bad}");
        }
        assert!(!is_allowed_host(None, &names));
    }

    #[test]
    fn origin_must_match_host() {
        assert!(is_same_origin(
            Some("http://Mac.local:8485"),
            Some("mac.local:8485")
        ));
        assert!(is_same_origin(
            Some("https://[::1]:8485"),
            Some("[::1]:8485")
        ));
        assert!(!is_same_origin(
            Some("http://evil.com"),
            Some("mac.local:8485")
        ));
        assert!(!is_same_origin(Some("file://x"), Some("x")));
        assert!(!is_same_origin(None, Some("x")));
        assert!(!is_same_origin(
            Some("http://mac.local"),
            Some("mac.local:8485")
        ));
    }
}
