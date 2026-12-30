//! QUIC 수락 시 상대 주소 필터.
//!
//! 앱의 웹 접근 정책과 같은 범위를 쓰지만, 이 crate 는 앱에 의존할 수 없어 따로 둔다.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

fn ipv4_allowed(address: Ipv4Addr) -> bool {
    let [first, second, ..] = address.octets();
    matches!(
        (first, second),
        // 루프백 127/8, 사설망 10/8·172.16/12·192.168/16, 링크로컬 169.254/16,
        // Tailscale CGNAT 100.64/10.
        (127, _) | (10, _) | (172, 16..=31) | (192, 168) | (169, 254) | (100, 64..=127)
    )
}

fn ipv6_allowed(address: Ipv6Addr) -> bool {
    let bytes = address.octets();
    address == Ipv6Addr::LOCALHOST
        // 링크로컬 fe80::/10
        || (bytes[0] == 0xFE && bytes[1] & 0xC0 == 0x80)
        // ULA fc00::/7 (Tailscale fd7a:115c:a1e0::/48 포함)
        || bytes[0] & 0xFE == 0xFC
}

fn mapped_ipv4(address: Ipv6Addr) -> Option<Ipv4Addr> {
    let bytes = address.octets();
    (bytes[..10].iter().all(|byte| *byte == 0) && bytes[10] == 0xFF && bytes[11] == 0xFF)
        .then(|| Ipv4Addr::new(bytes[12], bytes[13], bytes[14], bytes[15]))
}

/*
 * 변경 전 정책 - QUIC 리스너는 어느 주소에서 온 연결이든 받았다(공인 주소·포트포워딩 포함).
 * 변경 후 정책 - 루프백·사설망(10/8, 172.16/12, 192.168/16, 169.254/16)·Tailscale CGNAT(100.64/10),
 *   IPv6 루프백·ULA(fc00::/7, Tailscale fd7a:115c:a1e0::/48 포함)·링크로컬(fe80::/10)만 받는다.
 *   IPv4-mapped IPv6 는 IPv4 규칙을 따른다. 주소를 모르면 거부한다.
 * 변경 이유 - 보안 보강(사용자 결정): 페어링 기기는 같은 망이나 Tailscale 로만 붙는다. 공인 주소의
 *   스캔·무차별 접속이 인증 게이트까지 오지 못하게 한다.
 * 영향 범위 - 모든 QUIC 수락. 위 범위 밖의 상대는 핸드셰이크 전에 거절된다.
 */
/// 이 상대 주소의 QUIC 연결을 받을지. `None`(주소 모름)은 거부.
pub fn is_allowed_peer_address(peer: Option<IpAddr>) -> bool {
    match peer {
        Some(IpAddr::V4(v4)) => ipv4_allowed(v4),
        Some(IpAddr::V6(v6)) => mapped_ipv4(v6).map_or_else(|| ipv6_allowed(v6), ipv4_allowed),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allowed(text: &str) -> bool {
        is_allowed_peer_address(Some(text.parse().expect("ip literal")))
    }

    #[test]
    fn private_loopback_and_tailscale_ranges_are_accepted() {
        for ok in [
            "127.0.0.1",
            "127.255.255.254",
            "10.0.0.1",
            "10.255.255.255",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.0.25",
            "169.254.1.1",
            "100.64.0.1",
            "100.88.0.7",
            "100.127.255.255",
            "::1",
            "fe80::1",
            "febf::1",
            "fc00::1",
            "fdff::1",
            "fd7a:115c:a1e0::1",
            "::ffff:192.168.1.2",
            "::ffff:100.100.1.1",
            "::ffff:127.0.0.1",
        ] {
            assert!(allowed(ok), "{ok} must be accepted");
        }
    }

    #[test]
    fn public_and_unknown_addresses_are_rejected() {
        for bad in [
            "8.8.8.8",
            "1.1.1.1",
            "172.15.255.255",
            "172.32.0.1",
            "192.169.0.1",
            "169.253.0.1",
            "100.63.255.255",
            "100.128.0.1",
            "0.0.0.0",
            "255.255.255.255",
            "2001:db8::1",
            "2606:4700::1111",
            "fec0::1",
            "::",
            "::ffff:8.8.8.8",
            "::ffff:172.32.0.1",
        ] {
            assert!(!allowed(bad), "{bad} must be rejected");
        }
        assert!(
            !is_allowed_peer_address(None),
            "unknown address is rejected"
        );
    }
}
