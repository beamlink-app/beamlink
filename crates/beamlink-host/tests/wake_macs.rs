//! 잠든 Mac 깨우기 주소 고르기(`wake_macs_from_links`).

use beamlink_host::pairing_qr::{
    IFF_LOOPBACK, IFF_RUNNING, IFF_UP, LinkAddress, MAX_WAKE_MACS, wake_macs_from_links,
};

const ON: u32 = IFF_UP | IFF_RUNNING;

fn link(name: &str, flags: u32, bytes: &[u8]) -> LinkAddress {
    LinkAddress {
        name: name.into(),
        flags,
        bytes: bytes.to_vec(),
    }
}

#[test]
fn only_running_en_interfaces_with_six_byte_addresses() {
    let links = [
        link("lo0", ON | IFF_LOOPBACK, &[]),
        link("en0", ON, &[0xaa, 0xbb, 0xcc, 0x01, 0x02, 0x0f]),
        link("en1", IFF_UP, &[0xaa, 0xbb, 0xcc, 0x01, 0x02, 0x10]),
        link("bridge0", ON, &[0x36, 0, 0, 0, 0, 1]),
        link("awdl0", ON, &[0x12, 0, 0, 0, 0, 1]),
        link("utun3", ON, &[]),
        link("en5", ON, &[0, 0, 0, 0, 0, 0]),
        link("en6", ON, &[1, 2, 3, 4, 5, 6, 7, 8]),
        link("en7", ON, &[0xaa, 0xbb, 0xcc, 0x01, 0x02, 0x0f]),
        link("en8", ON, &[0x00, 0x1c, 0x42, 0xde, 0xad, 0x01]),
    ];
    assert_eq!(
        wake_macs_from_links(&links),
        ["aa:bb:cc:01:02:0f", "00:1c:42:de:ad:01"]
    );
}

/// 실제 `getifaddrs` 조회(읽기만): 나온 값은 모두 `aa:bb:cc:dd:ee:ff` 형식이고 상한을 넘지 않는다.
#[test]
fn mac_lookup_returns_well_formed_addresses() {
    use beamlink_host::pairing_qr::PairingEnvironment;
    let macs = beamlink_host::macos::MacPairingEnvironment.wake_mac_addresses();
    assert!(macs.len() <= MAX_WAKE_MACS);
    for mac in &macs {
        let parts: Vec<&str> = mac.split(':').collect();
        assert_eq!(parts.len(), 6, "{mac}");
        assert!(
            parts
                .iter()
                .all(|p| p.len() == 2 && u8::from_str_radix(p, 16).is_ok()),
            "{mac}"
        );
    }
    println!("wake macs on this machine: {}", macs.len());
}

#[test]
fn at_most_four_addresses() {
    let links: Vec<LinkAddress> = (0..8u8)
        .map(|i| link(&format!("en{i}"), ON, &[2, 0, 0, 0, 0, i + 1]))
        .collect();
    let macs = wake_macs_from_links(&links);
    assert_eq!(macs.len(), MAX_WAKE_MACS);
    assert_eq!(macs[0], "02:00:00:00:00:01");
    assert!(wake_macs_from_links(&[]).is_empty());
}
