//! 잠든 원격 Mac 깨우기(Wake-on-LAN) — 같은 네트워크에서만.
//!
//! 붙어 있을 때 이 Mac 의 ARP 표(`/usr/sbin/arp -n <주소>`, 읽기만)에서 상대의 하드웨어 주소를 읽어 머신 기록에
//! 남기고, 연결이 안 될 때 그 주소로 매직 패킷(0xFF × 6 + 주소 × 16)을 브로드캐스트한다. Tailscale 너머의 Mac 은
//! ARP 표에 없고 브로드캐스트도 닿지 않으므로 값이 생기지 않는다.

use std::net::{Ipv4Addr, UdpSocket};
use std::process::{Command, Stdio};

/// 매직 패킷을 받는 포트(관례상 9 — discard).
pub const PORT: u16 = 9;
const REPEAT: usize = 3;

/// `aa:bb:cc:dd:ee:ff` → 6바이트. 형식이 틀리면 None.
pub fn parse_mac(text: &str) -> Option<[u8; 6]> {
    let parts: Vec<&str> = text.trim().split([':', '-']).collect();
    if parts.len() != 6 {
        return None;
    }
    let mut bytes = [0u8; 6];
    for (slot, part) in bytes.iter_mut().zip(&parts) {
        if part.is_empty() || part.len() > 2 {
            return None;
        }
        *slot = u8::from_str_radix(part, 16).ok()?;
    }
    (bytes != [0; 6] && bytes != [0xff; 6]).then_some(bytes)
}

/// 바이트 → `aa:bb:cc:dd:ee:ff`.
pub fn format_mac(bytes: &[u8; 6]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(":")
}

/// 매직 패킷 102바이트.
pub fn magic_packet(mac: &[u8; 6]) -> Vec<u8> {
    let mut packet = vec![0xff; 6];
    for _ in 0..16 {
        packet.extend_from_slice(mac);
    }
    packet
}

/// 사설 IPv4(10/8·172.16/12·192.168/16)면 그 주소. Tailscale(100.64/10)·이름·공인 주소는 None.
pub fn private_ipv4(host: &str) -> Option<Ipv4Addr> {
    let address: Ipv4Addr = host.trim().parse().ok()?;
    address.is_private().then_some(address)
}

/// 보낼 브로드캐스트 주소: 전체와, 상대가 사설 IPv4 면 그 /24 끝 주소.
pub fn broadcast_targets(host: &str) -> Vec<Ipv4Addr> {
    let mut targets = vec![Ipv4Addr::BROADCAST];
    if let Some(address) = private_ipv4(host) {
        let [a, b, c, _] = address.octets();
        targets.push(Ipv4Addr::new(a, b, c, 255));
    }
    targets
}

/// `arp -n <주소>` 출력에서 하드웨어 주소를 읽는다. `(incomplete)`·형식 오류면 None.
///
/// macOS 는 앞자리 0 을 빼고 적는다(`0:1c:42:…`) — 두 자리로 맞춘다.
pub fn mac_from_arp_output(output: &str) -> Option<String> {
    let line = output.lines().find(|line| line.contains(" at "))?;
    let after = line.split(" at ").nth(1)?;
    let token = after.split_whitespace().next()?;
    parse_mac(token).map(|bytes| format_mac(&bytes))
}

/// 같은 LAN 의 상대 Mac 하드웨어 주소(이 Mac 의 ARP 표, 읽기만). 사설 IPv4 가 아니면 묻지 않는다.
pub fn lookup_mac(host: &str) -> Option<String> {
    let address = private_ipv4(host)?;
    let output = Command::new("/usr/sbin/arp")
        .args(["-n", &address.to_string()])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|out| out.status.success())?;
    mac_from_arp_output(&String::from_utf8_lossy(&output.stdout))
}

/// 주소마다 매직 패킷을 몇 번 보낸다(블로킹 — 작업 스레드에서). 하나라도 보냈으면 true.
pub fn send(macs: &[String], host: &str) -> bool {
    let packets: Vec<Vec<u8>> = macs
        .iter()
        .filter_map(|mac| parse_mac(mac))
        .map(|mac| magic_packet(&mac))
        .collect();
    if packets.is_empty() {
        return false;
    }
    let Ok(socket) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) else {
        return false;
    };
    if socket.set_broadcast(true).is_err() {
        return false;
    }
    let mut sent = false;
    for _ in 0..REPEAT {
        for target in broadcast_targets(host) {
            for packet in &packets {
                sent |= socket.send_to(packet, (target, PORT)).is_ok();
            }
        }
    }
    sent
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_formats_addresses() {
        assert_eq!(
            parse_mac("aa:bb:cc:1:2:f")
                .map(|b| format_mac(&b))
                .as_deref(),
            Some("aa:bb:cc:01:02:0f")
        );
        assert_eq!(
            parse_mac("AA-BB-CC-01-02-0F"),
            parse_mac("aa:bb:cc:01:02:0f")
        );
        assert_eq!(parse_mac("aa:bb:cc:01:02"), None);
        assert_eq!(parse_mac("aa:bb:cc:01:02:zz"), None);
        assert_eq!(parse_mac("0:0:0:0:0:0"), None);
        assert_eq!(parse_mac("ff:ff:ff:ff:ff:ff"), None);
    }

    #[test]
    fn magic_packet_is_six_ff_then_sixteen_copies() {
        let mac = [1, 2, 3, 4, 5, 6];
        let packet = magic_packet(&mac);
        assert_eq!(packet.len(), 102);
        assert!(packet[..6].iter().all(|b| *b == 0xff));
        assert!(packet[6..].chunks(6).all(|chunk| chunk == mac));
    }

    #[test]
    fn only_private_lan_addresses_get_a_subnet_broadcast() {
        assert_eq!(
            broadcast_targets("192.168.0.10"),
            [Ipv4Addr::BROADCAST, Ipv4Addr::new(192, 168, 0, 255)]
        );
        assert_eq!(broadcast_targets("100.64.0.2"), [Ipv4Addr::BROADCAST]);
        assert_eq!(broadcast_targets("my-mac.local"), [Ipv4Addr::BROADCAST]);
        assert_eq!(private_ipv4("100.64.0.2"), None);
        assert_eq!(private_ipv4("8.8.8.8"), None);
    }

    #[test]
    fn reads_the_hardware_address_from_arp_output() {
        assert_eq!(
            mac_from_arp_output("? (192.168.0.10) at 0:1c:42:de:ad:1 on en0 ifscope [ethernet]\n")
                .as_deref(),
            Some("00:1c:42:de:ad:01")
        );
        assert_eq!(
            mac_from_arp_output("? (192.168.0.10) at (incomplete) on en0 ifscope [ethernet]\n"),
            None
        );
        assert_eq!(
            mac_from_arp_output("192.168.0.99 (192.168.0.99) -- no entry\n"),
            None
        );
    }
}
