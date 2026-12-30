//! Swift 원본에서 뽑은 골든(`tools/parity/virtual-display-golden`)과 바이트 대조 — 인자 해석
//! (O)·`--sizes` 해석(S)·state file 내용(W)·`--help` 출력(H, 원본 헬퍼 바이너리 실행 결과).
//! Z·E 줄은 Host 매니저 시험(`beamlink-host/tests/s2c_virtual_display.rs`)이 쓴다.

use beamlink_virtual_display::{
    Parsed, PixelSize, help_text, parse_options, parse_sizes, state_file_content,
};

const GOLDEN: &str = include_str!("golden/virtual_display_v1.txt");

fn records(kind: &str) -> Vec<Vec<&'static str>> {
    GOLDEN
        .lines()
        .filter(|line| !line.starts_with('#'))
        .map(|line| line.split('\t').collect::<Vec<_>>())
        .filter(|fields| fields[0] == kind)
        .collect()
}

fn hex_decode(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&text[index..index + 2], 16).unwrap())
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn sizes_text(sizes: &[PixelSize]) -> String {
    sizes
        .iter()
        .map(PixelSize::argument)
        .collect::<Vec<_>>()
        .join(",")
}

/// main.swift 의 `optionCases` 와 같은 순서.
fn option_cases() -> Vec<Vec<&'static str>> {
    vec![
        vec![],
        vec!["--count", "3"],
        vec!["--count", "0"],
        vec!["--count", "-2"],
        vec!["--count", "+4"],
        vec!["--count", "abc"],
        vec!["--count"],
        vec!["--width", "800", "--height", "600", "--count", "2"],
        vec!["--width", "0", "--height", "-5"],
        vec!["--sizes", "1800x1169,1920x1080"],
        vec!["--sizes", "1800x1169", "--count", "3"],
        vec!["--sizes", "1800x1169,1920x1080,800x600", "--count", "2"],
        vec![
            "--sizes", "garbage", "--count", "2", "--width", "100", "--height", "50",
        ],
        vec!["--state-file", "/tmp/x.txt", "--count", "1"],
        vec!["--state-file"],
        vec!["--bogus", "--count", "2", "extra"],
        vec!["--count", "99999999999999999999"],
        vec!["--count", " 5"],
        vec!["--sizes", "", "--count", "2"],
        vec!["--count", "2", "--count", "5"],
        vec!["--count", "--width", "640"],
    ]
}

#[test]
fn options_match_swift_golden() {
    let golden = records("O");
    let cases = option_cases();
    assert_eq!(golden.len(), cases.len());
    for (record, case) in golden.iter().zip(&cases) {
        assert_eq!(record[2], case.join("|"), "case {}", record[1]);
        let mut arguments = vec!["VirtualDisplayHelper"];
        arguments.extend(case.iter().copied());
        let Parsed::Run(options) = parse_options(&arguments) else {
            panic!("case {} parsed as help", record[1]);
        };
        let actual = [
            options.count.to_string(),
            options.width.to_string(),
            options.height.to_string(),
            sizes_text(&options.sizes),
            options.state_file.clone().unwrap_or_else(|| "~".into()),
            sizes_text(&options.resolved_sizes()),
        ];
        assert_eq!(
            actual.as_slice(),
            &record[3..9],
            "case {} {case:?}",
            record[1]
        );
    }
}

#[test]
fn sizes_match_swift_golden() {
    let golden = records("S");
    assert_eq!(golden.len(), 23);
    for record in golden {
        let raw = String::from_utf8(hex_decode(record[1])).unwrap();
        assert_eq!(sizes_text(&parse_sizes(&raw)), record[2], "{raw:?}");
    }
}

#[test]
fn state_file_matches_swift_golden() {
    let golden = records("W");
    assert_eq!(golden.len(), 4);
    for record in golden {
        let ids: Vec<u32> = record[1]
            .split(',')
            .filter(|id| !id.is_empty())
            .map(|id| id.parse().unwrap())
            .collect();
        assert_eq!(
            hex(state_file_content(&ids).as_bytes()),
            record[2],
            "{ids:?}"
        );
    }
}

#[test]
fn help_matches_swift_binary_output() {
    let golden = records("H");
    assert_eq!(golden.len(), 1);
    assert_eq!(hex(help_text().as_bytes()), golden[0][1]);
}

/// 실제 Rust 헬퍼 바이너리의 `--help`(인자 해석 중 종료 — 디스플레이를 만들지 않는다).
#[test]
fn helper_binary_help_is_byte_identical_and_exits_zero() {
    let golden = records("H");
    for arguments in [vec!["--count", "2", "--help"], vec!["-h"]] {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_VirtualDisplayHelper"))
            .args(&arguments)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(0), "{arguments:?}");
        assert_eq!(hex(&output.stdout), golden[0][1], "{arguments:?}");
        assert!(output.stderr.is_empty(), "{arguments:?}");
    }
}
