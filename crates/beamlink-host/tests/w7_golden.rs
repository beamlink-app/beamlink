//! Swift 원본에서 만든 W7 골든(`tools/parity/host-w7-golden`)과의 비교.
//!
//! BLT1 코덱은 런타임과 같은 blt-ipc crate 것을 쓴다.
//! 이 시험이 그 crate 의 인코딩·디코딩이 Swift `TerminalIPC.swift` 와 바이트 단위로 같은지
//! 확인한다.
//!
//! - M: 프레임 인코딩(`encode_message`·`write_message` 둘 다).
//! - P/F: 화면 조각 페이로드 인코딩·디코딩(`TerminalFramePayload`).
//! - D: 스트림 디코더(`FrameDecoder`)를 같은 조각으로 먹인 결과. 일부러 다르게 정한 두 경우는
//!   [`RUST_DIFFERS`] 에 Rust 결과를 적는다.
//! - S: 화면 조각 → 0x03 레코드. Host 브리지의 `forward_frame` 과 같은 필드 매핑이다.

use std::collections::BTreeMap;

use beamlink_protocol::{TerminalFrameKind, TerminalStreamFrame};
use blt_ipc::{DecodeError, FrameDecoder, TerminalFramePayload, encode_message, write_message};

const GOLDEN: &str = include_str!("golden/host_w7_v1.txt");

/// Swift 와 일부러 다르게 정한 디코더 결과(id → Rust 결과).
/// - unknown_type_partial: Swift 는 모르는 TYPE 의 덜 온 프레임에서 `truncatedFrame` 을 던졌다
///   (감독자가 진행 중 요청을 실패시키고 `exited(-1)`). 길이로 경계를 이미 아니 나머지를
///   기다린다.
/// - unknown_type_over_cap: Swift 는 모르는 TYPE 에 상한을 걸지 않고 다 온 프레임을 건너뛰었다.
///   위처럼 덜 온 프레임을 기다리기로 했으니, 거짓 LENGTH 로 버퍼가 끝없이 자라지 않게 상한은
///   TYPE 과 무관하게 건다.
const RUST_DIFFERS: &[(&str, &str)] = &[
    ("unknown_type_partial", "01=7b7d"),
    ("unknown_type_over_cap", "!payloadTooLarge:16:8"),
];

fn unhex(text: &str) -> Vec<u8> {
    if text == "-" {
        return Vec::new();
    }
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&text[index..index + 2], 16).unwrap())
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return "-".to_string();
    }
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn records(kind: &str) -> Vec<Vec<&'static str>> {
    let records: Vec<Vec<&str>> = GOLDEN
        .lines()
        .filter(|line| !line.starts_with('#') && !line.is_empty())
        .map(|line| line.split(' ').collect::<Vec<_>>())
        .filter(|fields| fields[0] == kind)
        .collect();
    assert!(!records.is_empty(), "golden has no {kind} records");
    records
}

fn describe(error: &DecodeError) -> String {
    match error {
        DecodeError::BadMagic => "badMagic".into(),
        DecodeError::UnsupportedVersion(version) => format!("unsupportedVersion:{version}"),
        DecodeError::PayloadTooLarge { length, max } => format!("payloadTooLarge:{length}:{max}"),
    }
}

fn frame_result(frame: &TerminalFramePayload) -> String {
    format!(
        "ok:{}:{}:{}:{}:{}:{}",
        hex(frame.terminal_id.as_bytes()),
        frame.cols,
        frame.rows,
        frame.seq,
        frame.herdr_seq,
        hex(&frame.ansi)
    )
}

#[test]
fn golden_covers_every_record_kind() {
    let mut counts = BTreeMap::new();
    for line in GOLDEN.lines().filter(|line| !line.starts_with('#')) {
        *counts.entry(&line[..1]).or_insert(0) += 1;
    }
    assert_eq!(
        counts,
        BTreeMap::from([("D", 16), ("F", 8), ("M", 8), ("P", 4), ("S", 3)])
    );
}

#[test]
fn blt1_frames_match_swift_bytes() {
    for fields in records("M") {
        let (id, message_type, payload, expected) = (
            fields[1],
            u8::from_str_radix(fields[2], 16).unwrap(),
            unhex(fields[3]),
            unhex(fields[4]),
        );
        assert_eq!(
            encode_message(message_type, &payload).unwrap(),
            expected,
            "M {id}"
        );
        let mut written = Vec::new();
        write_message(&mut written, message_type, &payload).unwrap();
        assert_eq!(written, expected, "M {id} (write_message)");
        let decoded = FrameDecoder::default().feed(&expected).unwrap();
        assert_eq!(decoded.len(), 1, "M {id}");
        assert_eq!(decoded[0].message_type.as_byte(), message_type, "M {id}");
        assert_eq!(decoded[0].payload, payload, "M {id}");
    }
}

#[test]
fn frame_payloads_match_swift_bytes() {
    for fields in records("P") {
        let id = fields[1];
        let frame = TerminalFramePayload {
            terminal_id: String::from_utf8(unhex(fields[2])).unwrap(),
            cols: fields[3].parse().unwrap(),
            rows: fields[4].parse().unwrap(),
            seq: fields[5].parse().unwrap(),
            herdr_seq: fields[6].parse().unwrap(),
            ansi: unhex(fields[7]),
        };
        let expected = unhex(fields[8]);
        assert_eq!(frame.encode(), expected, "P {id}");
        assert_eq!(
            TerminalFramePayload::decode(&expected).unwrap(),
            frame,
            "P {id}"
        );
    }
}

#[test]
fn frame_payload_decoding_matches_swift() {
    for fields in records("F") {
        let (id, payload, expected) = (fields[1], unhex(fields[2]), fields[3]);
        let actual = match TerminalFramePayload::decode(&payload) {
            Ok(frame) => frame_result(&frame),
            Err(_) => "err:malformedTerminalFrame".to_string(),
        };
        assert_eq!(actual, expected, "F {id}");
    }
}

#[test]
fn stream_decoder_matches_swift_except_documented_cases() {
    let differs: BTreeMap<&str, &str> = RUST_DIFFERS.iter().copied().collect();
    let mut seen = Vec::new();
    for fields in records("D") {
        let (id, max, chunks, swift) =
            (fields[1], fields[2].parse().unwrap(), fields[3], fields[4]);
        let mut decoder = FrameDecoder::new(max);
        let mut parts = Vec::new();
        for chunk in chunks.split(',') {
            match decoder.feed(&unhex(chunk)) {
                Ok(messages) => parts.extend(messages.iter().map(|message| {
                    format!(
                        "{:02x}={}",
                        message.message_type.as_byte(),
                        hex(&message.payload)
                    )
                })),
                Err(error) => {
                    parts.push(format!("!{}", describe(&error)));
                    break;
                }
            }
        }
        let actual = if parts.is_empty() {
            "-".to_string()
        } else {
            parts.join(";")
        };
        match differs.get(id) {
            Some(rust) => {
                assert_ne!(
                    *rust, swift,
                    "D {id} is listed as different but Swift agrees"
                );
                assert_eq!(actual, *rust, "D {id} (documented difference)");
                seen.push(id);
            }
            None => assert_eq!(actual, swift, "D {id}"),
        }
    }
    assert_eq!(
        seen.len(),
        RUST_DIFFERS.len(),
        "every documented difference is in the golden"
    );
}

#[test]
fn render_frames_become_the_same_terminal_stream_records() {
    for fields in records("S") {
        let (id, snapshot, payload, expected) = (
            fields[1],
            fields[2] == "1",
            unhex(fields[3]),
            unhex(fields[4]),
        );
        let frame = TerminalFramePayload::decode(&payload).unwrap();
        // Host 브리지 forward_frame 과 같은 매핑.
        let wire = TerminalStreamFrame::new(
            frame.terminal_id,
            if snapshot {
                TerminalFrameKind::Snapshot
            } else {
                TerminalFrameKind::Delta
            },
            frame.seq,
            frame.cols,
            frame.rows,
            frame.ansi,
        )
        .unwrap();
        assert_eq!(wire.encode(), expected, "S {id}");
    }
}
