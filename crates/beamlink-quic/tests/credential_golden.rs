//! PEM 블록·P-256 키 → SEC1 DER 변환이 Swift 원본과 바이트 단위로 같은지 본다.
//! 골든은 `tools/parity/quic-credential-golden` 이 Swift
//! `MsQuicCredentialFiles` 함수를 직접 컴파일해 뽑았다.

use beamlink_quic::credential::{ec_private_key_der, pem_block};

const GOLDEN: &str = include_str!("golden/credential_v1.txt");

fn hex(text: &str) -> Vec<u8> {
    if text == "-" {
        return Vec::new();
    }
    assert!(text.len().is_multiple_of(2), "odd hex {text}");
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&text[index..index + 2], 16).unwrap())
        .collect()
}

#[test]
fn pem_blocks_match_swift_byte_for_byte() {
    let mut checked = 0;
    for line in GOLDEN.lines().filter(|line| line.starts_with("pem ")) {
        let fields: Vec<&str> = line.split(' ').collect();
        assert_eq!(fields.len(), 4, "{line}");
        let name = fields[1].replace('_', " ");
        let der = hex(fields[2]);
        let expected = hex(fields[3]);
        assert_eq!(
            pem_block(&name, &der),
            expected,
            "pem {name} for {} DER bytes",
            der.len()
        );
        checked += 1;
    }
    assert_eq!(checked, 30);
}

#[test]
fn private_key_representations_match_swift_byte_for_byte() {
    let (mut accepted, mut rejected) = (0, 0);
    for line in GOLDEN.lines().filter(|line| line.starts_with("key ")) {
        let fields: Vec<&str> = line.split(' ').collect();
        let input = hex(fields[1]);
        match fields[2] {
            "ok" => {
                assert_eq!(
                    ec_private_key_der(&input).unwrap(),
                    hex(fields[3]),
                    "input of {} bytes",
                    input.len()
                );
                accepted += 1;
            }
            "err" => {
                assert!(
                    ec_private_key_der(&input).is_err(),
                    "input of {} bytes",
                    input.len()
                );
                rejected += 1;
            }
            other => panic!("unknown outcome {other}"),
        }
    }
    // 32B 스칼라 6, 97B x963 3, DER 통과 2 / 거절 8.
    assert_eq!((accepted, rejected), (11, 8));
}
