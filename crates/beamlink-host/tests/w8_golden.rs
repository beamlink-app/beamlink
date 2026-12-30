//! Swift 원본에서 만든 W8 골든(`tools/parity/host-w8-golden`)과의 비교.
//!
//! - G/C: QR 페이로드(G-38). GUI 는 `port` 문자열, CLI 는 숫자 — 둘 다 바이트 일치.
//! - R: CLI 터미널 QR 렌더. 같은 페이로드로 실제 CoreImage(macOS 구현)를 돌려 비교한다
//!   (읽기만 하는 렌더링이라 시스템 상태를 바꾸지 않는다).
//! - X/F/N: Bonjour TXT·지문 정규화·서비스 이름(G-39). 서비스 이름의 grapheme 경계
//!   한 건은 Rust 가 스칼라 경계에서 자르는 차이를 명시해 단언한다.
//! - L: `JSONLogLine.render()`.

use std::collections::BTreeMap;

use beamlink_host::bonjour::{
    BonjourAdvertiser, RecordingRegistrar, bonjour_normalized_fingerprint, bonjour_service_name,
    txt_record,
};
use beamlink_host::diag::JsonLogLine;
use beamlink_host::macos::MacPairingEnvironment;
use beamlink_host::pairing_qr::{
    ConnectionPayload, PairingEnvironment, TERMINAL_QR_QUIET_ZONE, render_terminal_qr,
};

const GOLDEN: &str = include_str!("golden/host_w8_v1.txt");
const FINGERPRINT: &str = "AB:CD:EF:01:23:45:67:89:AB:CD:EF:01:23:45:67:89:AB:CD:EF:01:23:45:67:89:AB:CD:EF:01:23:45:67:89";

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&text[index..index + 2], 16).unwrap())
        .collect()
}

fn unhex_string(text: &str) -> String {
    String::from_utf8(unhex(text)).unwrap()
}

/// (종류, id) → 나머지 필드.
fn golden() -> BTreeMap<(String, String), Vec<String>> {
    let mut records = BTreeMap::new();
    for line in GOLDEN.lines().filter(|line| !line.starts_with('#')) {
        let mut parts = line.split(' ');
        let kind = parts.next().unwrap().to_string();
        let id = parts.next().unwrap().to_string();
        let rest: Vec<String> = parts.map(str::to_string).collect();
        assert!(
            records.insert((kind, id), rest).is_none(),
            "duplicate record"
        );
    }
    records
}

fn record(kind: &str, id: &str) -> Vec<String> {
    golden()
        .remove(&(kind.to_string(), id.to_string()))
        .unwrap_or_else(|| panic!("golden {kind} {id} missing"))
}

fn qr_cases() -> Vec<(&'static str, ConnectionPayload)> {
    let payload =
        |name: &str, host: &str, port: i64, fingerprint: &str, tailscale: Option<&str>| {
            ConnectionPayload {
                name: name.into(),
                host: host.into(),
                tailscale_host: tailscale.map(str::to_string),
                port,
                fingerprint: fingerprint.into(),
                pairing_secret: None,
            }
        };
    vec![
        (
            "plain",
            payload(
                "Sample MacBook Pro",
                "192.168.0.10",
                8484,
                FINGERPRINT,
                None,
            ),
        ),
        (
            "tailscale",
            payload(
                "Sample MacBook Pro",
                "192.168.0.10",
                8484,
                FINGERPRINT,
                Some("100.101.102.103"),
            ),
        ),
        (
            "fallback_host",
            payload("Mac", "127.0.0.1", 49200, FINGERPRINT, None),
        ),
        (
            "unicode_name",
            payload(
                "데모의 맥북 \"프로\" / A\\B",
                "10.0.0.2",
                1,
                "aa:bb",
                Some("100.64.0.1"),
            ),
        ),
        (
            "control_chars",
            payload("Tab\tLine\nEnd\u{7F}\u{2028}", "10.0.0.3", 65535, "", None),
        ),
        (
            "emoji",
            payload(
                "Mac \u{1F600}\u{301}",
                "172.16.5.4",
                8484,
                FINGERPRINT,
                None,
            ),
        ),
    ]
}

#[test]
fn g38_gui_qr_payload_matches_swift_with_string_port() {
    for (id, payload) in qr_cases() {
        let expected = unhex_string(&record("G", id)[0]);
        assert_eq!(payload.gui_json(), expected, "GUI payload {id}");
    }
    // 의도한 차이: GUI 는 "port":"8484".
    assert!(qr_cases()[0].1.gui_json().contains(r#""port":"8484""#));
}

#[test]
fn g38_cli_qr_payload_matches_swift_with_numeric_port() {
    for (id, payload) in qr_cases() {
        let expected = unhex_string(&record("C", id)[0]);
        assert_eq!(payload.cli_json(), expected, "CLI payload {id}");
    }
    assert!(qr_cases()[0].1.cli_json().contains(r#""port":8484,"#));
}

#[test]
fn g38_terminal_qr_render_matches_swift_core_image() {
    let environment = MacPairingEnvironment::new();
    for id in ["plain", "tailscale"] {
        let payload = unhex_string(&record("C", id)[0]);
        let matrix = environment
            .qr_matrix(&payload)
            .expect("CoreImage QR generator");
        let rendered = render_terminal_qr(&matrix, TERMINAL_QR_QUIET_ZONE);
        assert_eq!(
            rendered,
            unhex_string(&record("R", id)[0]),
            "terminal QR {id}"
        );
    }
}

#[test]
fn g39_txt_records_match_swift() {
    let a256 = "a".repeat(256);
    let b252 = "b".repeat(252);
    let c253 = "c".repeat(253);
    let normalized = bonjour_normalized_fingerprint(FINGERPRINT);
    let unicode_fp = bonjour_normalized_fingerprint("aa:bb-cc dd");
    let cases: Vec<(&str, Vec<(&str, &str)>)> = vec![
        ("swift_test", vec![("fp", "AABB"), ("v", "2")]),
        ("oversized_dropped", vec![("fp", &a256), ("v", "2")]),
        ("exact_255", vec![("fp", &b252), ("v", "3")]),
        ("exact_256_dropped", vec![("fp", &c253), ("v", "3")]),
        ("empty_value", vec![("name", ""), ("v", "3")]),
        (
            "start_plain",
            vec![
                ("fp", &normalized),
                ("name", "Sample MacBook Pro"),
                ("v", "3"),
            ],
        ),
        (
            "start_unicode",
            vec![
                ("fp", &unicode_fp),
                ("name", "데모의 맥북 \u{1F600}"),
                ("v", "3"),
            ],
        ),
    ];
    for (id, entries) in cases {
        assert_eq!(txt_record(&entries), unhex(&record("X", id)[0]), "TXT {id}");
    }
}

/// 광고기가 등록기에 넘기는 TXT 가 Swift `start()` 가 만드는 것과 같다.
#[test]
fn g39_advertiser_start_txt_matches_swift() {
    let registrar = RecordingRegistrar::new();
    let advertiser = BonjourAdvertiser::new(std::sync::Arc::new(registrar.clone()));
    advertiser
        .start("Sample MacBook Pro", 8484, FINGERPRINT, 3)
        .expect("fake registration");
    let registered = registrar.registrations();
    assert_eq!(registered.len(), 1);
    assert_eq!(registered[0].txt, unhex(&record("X", "start_plain")[0]));
    advertiser.stop();
}

#[test]
fn g39_fingerprint_normalization_matches_swift() {
    for (_, id) in golden().keys().filter(|(kind, _)| kind == "F") {
        let fields = record("F", id);
        let input = unhex_string(&fields[0]);
        let expected = unhex_string(&fields[1]);
        assert_eq!(
            bonjour_normalized_fingerprint(&input),
            expected,
            "fingerprint {id}"
        );
    }
}

#[test]
fn g39_service_names_match_swift_except_grapheme_boundary() {
    for (_, id) in golden().keys().filter(|(kind, _)| kind == "N") {
        let fields = record("N", id);
        let input = unhex_string(&fields[0]);
        let expected = unhex_string(&fields[1]);
        if id == "combining_boundary" {
            // Swift 는 "e\u{301}" grapheme 째 뺀다(61바이트). Rust 는 스칼라 경계에서 잘라
            // "e" 까지 넣는다(62바이트) — README 'Swift와 다르게 한 것'.
            assert_eq!(expected, "a".repeat(61));
            assert_eq!(bonjour_service_name(&input), format!("{}e", "a".repeat(61)));
            continue;
        }
        assert_eq!(bonjour_service_name(&input), expected, "service name {id}");
    }
}

#[test]
fn d1_017_json_log_lines_match_swift() {
    let cases = [
        (
            "swift_test",
            JsonLogLine::new(
                "test_event",
                vec![("alpha", "1".into()), ("beta", "two".into())],
            ),
        ),
        (
            "no_fields",
            JsonLogLine::new("beamlink_stdin_closed", vec![]),
        ),
        (
            "escapes",
            JsonLogLine::new("e\"v", vec![("message", "a\\b \"q\" /x".into())]),
        ),
        (
            "newline_kept",
            JsonLogLine::new(
                "beamlink_real_msquic_poll_error",
                vec![("message", "line1\nline2\r\nend\t".into())],
            ),
        ),
        (
            "unicode",
            JsonLogLine::new(
                "beamlink_bonjour_registered",
                vec![
                    ("service_name", "데모의 맥북 (2)".into()),
                    ("service_type", "_beamlink._udp".into()),
                    ("listen_port", "8484".into()),
                ],
            ),
        ),
    ];
    for (id, line) in cases {
        assert_eq!(line.render(), unhex_string(&record("L", id)[0]), "log {id}");
    }
}

#[test]
fn golden_record_count_is_complete() {
    // G 6 + C 6 + R 2 + X 7 + F 6 + N 8 + L 5.
    assert_eq!(golden().len(), 40);
}
