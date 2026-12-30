//! Swift 원본에서 만든 골든(`tools/parity/media-flow-golden`)과의 비교. 같은 입력
//! 시퀀스를 Rust 타입에 먹여 같은 출력이 나와야 한다.
//!
//! - W: FrameFlowWindow — 40 사례 × 80 단계.
//! - B: FrameFlowBitrate — 40 사례 × 120 단계.
//! - M: NetworkQualityMonitor — 40 사례 × 150 단계.
//! - C·L·P: 단계 상한·전이·프리셋.
//!
//! 정수·단계·이유 문자열·평활값(비트 단위)은 정확히 같아야 한다. RTT(초)는 Swift 가
//! `Date` 의 Double 뺄셈으로, Rust 는 정수 ns 뺄셈으로 재므로 마지막 자리 반올림만
//! 다를 수 있어 1e-12초 안에서 같으면 같은 값으로 본다.

use std::collections::BTreeMap;
use std::time::Duration;

use beamlink_media::{
    AdaptiveQualityLevel, FrameFlowBitrate, FrameFlowWindow, NetworkQualityMonitor, VideoCodec,
    VideoEncoderConfig, VideoQualityMode,
};

const GOLDEN: &str = include_str!("golden/media_flow_v1.txt");

struct Line<'a> {
    number: usize,
    input: Vec<&'a str>,
    output: Vec<&'a str>,
}

fn lines(kind: &str) -> Vec<Line<'static>> {
    GOLDEN
        .lines()
        .enumerate()
        .filter(|(_, line)| line.starts_with(kind) && line[kind.len()..].starts_with(' '))
        .map(|(index, line)| {
            let (input, output) = line.split_once(" = ").expect("input = output");
            Line {
                number: index + 1,
                input: input.split(' ').skip(1).collect(),
                output: output.split(' ').collect(),
            }
        })
        .collect()
}

/// 사례(case) 번호별로 묶는다. 단계 순서는 파일 순서 그대로.
fn by_case(kind: &str) -> BTreeMap<u32, Vec<Line<'static>>> {
    let mut cases: BTreeMap<u32, Vec<Line<'static>>> = BTreeMap::new();
    for line in lines(kind) {
        cases
            .entry(line.input[0].parse().unwrap())
            .or_default()
            .push(line);
    }
    cases
}

fn ms(text: &str) -> Duration {
    Duration::from_millis(text.parse().unwrap())
}

fn optional<T: std::str::FromStr>(text: &str) -> Option<T>
where
    T::Err: std::fmt::Debug,
{
    (text != "~").then(|| text.parse().unwrap())
}

fn assert_seconds(actual: Option<f64>, expected: &str, line: usize, what: &str) {
    match (actual, optional::<f64>(expected)) {
        (None, None) => {}
        (Some(actual), Some(expected)) => assert!(
            (actual - expected).abs() <= 1e-12,
            "line {line} {what}: rust {actual} swift {expected}"
        ),
        (actual, _) => panic!("line {line} {what}: rust {actual:?} swift {expected}"),
    }
}

fn bits(value: Option<f64>) -> String {
    value.map_or("~".to_string(), |value| format!("{:x}", value.to_bits()))
}

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&text[index..index + 2], 16).unwrap())
        .collect()
}

fn level(label: &str) -> AdaptiveQualityLevel {
    AdaptiveQualityLevel::from_label(label).expect("known level")
}

fn config(fields: &[&str]) -> VideoEncoderConfig {
    VideoEncoderConfig {
        width: fields[0].parse().unwrap(),
        height: fields[1].parse().unwrap(),
        frames_per_second: fields[2].parse().unwrap(),
        target_bitrate_bps: fields[3].parse().unwrap(),
        keyframe_interval_seconds: fields[4].parse().unwrap(),
        codec: VideoCodec::from_wire(fields[5]).unwrap(),
    }
}

fn config_fields(config: &VideoEncoderConfig) -> Vec<String> {
    vec![
        config.width.to_string(),
        config.height.to_string(),
        config.frames_per_second.to_string(),
        config.target_bitrate_bps.to_string(),
        config.keyframe_interval_seconds.to_string(),
        config.codec.as_str().to_string(),
    ]
}

/// 창 공식·클램프·10초 최소 RTT·누적/늦은 ACK·reset 이 Swift 와 같다.
#[test]
fn par_1_644_frame_flow_window_trace_matches_swift() {
    let cases = by_case("W");
    assert_eq!(cases.len(), 40);
    let mut steps = 0;
    for lines in cases.values() {
        let mut flow = FrameFlowWindow::new();
        for line in lines {
            let (n, input, output) = (line.number, &line.input, &line.output);
            match input[2] {
                "S" => {
                    flow.sent(input[3].parse().unwrap(), ms(input[4]));
                    assert_eq!(flow.frames_in_flight().to_string(), output[0], "line {n}");
                    assert_eq!(flow.last_sent_frame_id().to_string(), output[1], "line {n}");
                }
                "A" | "R" => {
                    if input[2] == "A" {
                        flow.acked(input[3].parse().unwrap(), ms(input[4]));
                    } else {
                        flow.reset_frames();
                    }
                    assert_eq!(flow.frames_in_flight().to_string(), output[0], "line {n}");
                    assert_eq!(flow.last_sent_frame_id().to_string(), output[1], "line {n}");
                    assert_seconds(flow.smoothed_rtt(), output[2], n, "srtt");
                }
                "Q" => {
                    let now = ms(input[3]);
                    for (index, fps) in [1, 24, 30, 60, 120].into_iter().enumerate() {
                        assert_eq!(
                            flow.window(fps, now).to_string(),
                            output[index],
                            "line {n} window fps {fps}"
                        );
                    }
                    assert_eq!(
                        if flow.can_send(60, now) { "1" } else { "0" },
                        output[5],
                        "line {n}"
                    );
                    assert_seconds(flow.min_rtt(now), output[6], n, "min rtt");
                    assert_seconds(flow.smoothed_rtt(), output[7], n, "srtt");
                }
                other => panic!("line {n}: unknown op {other}"),
            }
            steps += 1;
        }
    }
    assert_eq!(steps, 3_200);
}

/// 1초 tick·0.15초 창 닫힘·RTT 대기열·3초 평온·1초 올림·retarget 이 Swift 와
/// 같다.
#[test]
fn par_1_645_frame_flow_bitrate_trace_matches_swift() {
    let cases = by_case("B");
    assert_eq!(cases.len(), 40);
    let mut changes = 0;
    for lines in cases.values() {
        let mut flow: Option<FrameFlowBitrate> = None;
        for line in lines {
            let (n, input, output) = (line.number, &line.input, &line.output);
            let summary = |flow: &FrameFlowBitrate| {
                vec![
                    flow.current_bps().to_string(),
                    flow.target_bps().to_string(),
                    flow.floor_bps().to_string(),
                ]
            };
            match input[2] {
                "N" => {
                    let created = FrameFlowBitrate::new(input[3].parse().unwrap(), ms(input[4]));
                    assert_eq!(summary(&created), output[..], "line {n}");
                    flow = Some(created);
                }
                "K" => {
                    let flow = flow.as_mut().unwrap();
                    flow.set_blocked(input[3] == "1", ms(input[4]));
                    assert_eq!(flow.current_bps().to_string(), output[0], "line {n}");
                }
                "T" => {
                    let flow = flow.as_mut().unwrap();
                    let seconds = |text: &str| optional::<i64>(text).map(|ms| ms as f64 / 1000.0);
                    let result = flow.tick(seconds(input[4]), seconds(input[5]), ms(input[3]));
                    if result.is_some() {
                        changes += 1;
                    }
                    assert_eq!(
                        result.map_or("~".to_string(), |bps| bps.to_string()),
                        output[0],
                        "line {n}"
                    );
                    assert_eq!(summary(flow), output[1..], "line {n}");
                }
                "G" => {
                    let flow = flow.as_mut().unwrap();
                    flow.retarget(input[3].parse().unwrap());
                    assert_eq!(summary(flow), output[..], "line {n}");
                }
                other => panic!("line {n}: unknown op {other}"),
            }
        }
    }
    assert!(
        changes > 100,
        "the trace exercises cuts and raises ({changes})"
    );
}

/// 0.7/0.3 평활(비트 단위)·5/12 표본·5/15초·심각 즉시·reset 이 Swift 와 같다.
#[test]
fn par_1_646_network_quality_monitor_trace_matches_swift() {
    let cases = by_case("M");
    assert_eq!(cases.len(), 40);
    let mut decisions = 0;
    for lines in cases.values() {
        let mut monitor = NetworkQualityMonitor::new();
        for line in lines {
            let (n, input, output) = (line.number, &line.input, &line.output);
            match input[2] {
                "X" => {
                    monitor.reset();
                    assert_eq!(monitor.level().label(), output[0], "line {n}");
                }
                "R" => {
                    let decision =
                        monitor.record(optional(input[3]), optional(input[4]), ms(input[5]));
                    let (label, reason) = match decision {
                        Some(decision) => {
                            decisions += 1;
                            (
                                decision.level.label().to_string(),
                                decision
                                    .reason
                                    .bytes()
                                    .map(|byte| format!("{byte:02x}"))
                                    .collect(),
                            )
                        }
                        None => ("~".to_string(), "~".to_string()),
                    };
                    assert_eq!(label, output[0], "line {n}");
                    assert_eq!(reason, output[1], "line {n}");
                    assert_eq!(monitor.level().label(), output[2], "line {n}");
                    assert_eq!(bits(monitor.smoothed_rtt_ms()), output[3], "line {n}");
                    assert_eq!(bits(monitor.smoothed_loss_percent()), output[4], "line {n}");
                }
                other => panic!("line {n}: unknown op {other}"),
            }
        }
    }
    assert!(
        decisions > 100,
        "the trace changes level often ({decisions})"
    );
}

/// 단계 상한(medium·low)과 전이·rawValue·이름.
#[test]
fn adaptive_levels_cap_and_step_like_swift() {
    let caps = lines("C");
    assert_eq!(caps.len(), 21);
    for line in caps {
        let base = config(&line.input[1..7]);
        let applied = level(line.input[7]).encoder_config(&base);
        assert_eq!(config_fields(&applied), line.output, "line {}", line.number);
    }
    for line in lines("L") {
        let subject = level(line.input[0]);
        assert_eq!(subject.degraded(false).label(), line.output[0]);
        assert_eq!(subject.degraded(true).label(), line.output[1]);
        assert_eq!(subject.recovered().label(), line.output[2]);
        assert_eq!(subject.raw_value().to_string(), line.output[3]);
        assert_eq!(subject.label(), line.output[4]);
    }
}

/// 프리셋 3종의 값과 표시 문자열.
#[test]
fn quality_mode_presets_match_swift() {
    let presets = lines("P");
    assert_eq!(presets.len(), VideoQualityMode::ALL.len());
    for line in presets {
        let mode = VideoQualityMode::from_wire(line.input[0]).expect("known mode");
        assert_eq!(mode.width().to_string(), line.output[0]);
        assert_eq!(mode.height().to_string(), line.output[1]);
        assert_eq!(mode.frames_per_second().to_string(), line.output[2]);
        assert_eq!(mode.target_bitrate_bps().to_string(), line.output[3]);
        assert_eq!(mode.display_name().as_bytes(), unhex(line.output[4]));
    }
}
