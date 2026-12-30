//! W5 송신 바이트 골든 — Swift 원본을 `swiftc` 로 컴파일해 만든
//! `beamlink-media/tests/golden/media_flow_v1.txt` 의 V·F 줄과 비교한다
//! (`tools/parity/media-flow-golden`).
//!
//! - V: 품질 단계를 씌운 설정의 VIDEO_CONFIG(Mac→폰). 함수 단위로 21건,
//!   그리고 세션 코어를 실제로 돌려(TELEMETRY → 단계 변경) 나간 바이트도 같은 줄과 비교.
//! - F: 인코더 출력 → VideoStreamFrame 플래그 4조합. 헤더 형식 자체는
//!   W2 wire 골든 G-33 이 이미 덮는다.

mod common;

use beamlink_host::testing::{RecordingHost, ScriptedRandom, open_config};
use beamlink_host::{
    HostSession, VideoCodec, VideoEncoderConfig, video_config_message, video_stream_frame,
};
use beamlink_media::{AdaptiveQualityLevel, EncodedAccessUnit};
use beamlink_protocol::{ControlCodec, ControlMessage, ControlMessageType as T};
use common::{SESSION, TempDir, WALL_START_US};

const GOLDEN: &str = include_str!("../../beamlink-media/tests/golden/media_flow_v1.txt");

/// (입력 필드, 출력 hex)
fn records(kind: &str) -> Vec<(Vec<&'static str>, &'static str)> {
    GOLDEN
        .lines()
        .filter(|line| line.starts_with(kind) && line[kind.len()..].starts_with(' '))
        .map(|line| {
            let (input, output) = line.split_once(" = ").unwrap();
            (input.split(' ').skip(1).collect(), output)
        })
        .collect()
}

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&text[index..index + 2], 16).unwrap())
        .collect()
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

fn golden_video_config(id: &str) -> Vec<u8> {
    let (_, hex) = records("V")
        .into_iter()
        .find(|(input, _)| input[0] == id)
        .unwrap_or_else(|| panic!("missing V {id}"));
    unhex(hex)
}

/// 단계 상한을 씌운 VIDEO_CONFIG 가 Swift 와 바이트 단위로 같다.
#[test]
fn par_2_623_video_config_after_each_quality_level_matches_swift() {
    let records = records("V");
    assert_eq!(records.len(), 21);
    for (input, hex) in records {
        let base = config(&input[1..7]);
        let level = AdaptiveQualityLevel::from_label(input[7]).unwrap();
        let message = video_config_message(Some(SESSION), &level.encoder_config(&base)).unwrap();
        assert_eq!(
            ControlCodec::encode(&message).unwrap(),
            unhex(hex),
            "{}",
            input[0]
        );
    }
}

/// 세션 코어에 실제 품질 제어를 달고 혼잡 TELEMETRY 5번 → 나간
/// VIDEO_CONFIG 바이트가 Swift 골든(같은 설정의 medium)과 같다. 심각 1번 → low 도.
#[test]
fn par_1_646_session_resends_swift_identical_video_config_on_a_quality_step() {
    for (steps, expected) in [(5, "p1080p30ack.medium"), (1, "p1080p30ack.low")] {
        let dir = TempDir::new("video-golden");
        let mut host = RecordingHost::new(WALL_START_US, ScriptedRandom::new(0..=255));
        let (_media, _executor) = host.use_flow_video();
        let recorder = host.recorder.clone();
        let mut session =
            HostSession::new(open_config(dir.file("trusted_devices.json")), host.services);
        session.note_client_connected(None);
        session.handle(ControlMessage {
            session_id: Some(SESSION),
            default_width: Some(1920),
            default_height: Some(1080),
            default_fps: Some(30),
            target_bitrate_bps: Some(8_000_000),
            frame_ack: Some(true),
            ..ControlMessage::new(T::StartVideo)
        });
        recorder.take_sent();
        let rtt = if steps == 1 { 350 } else { 220 };
        for _ in 0..steps {
            session.handle(ControlMessage {
                session_id: Some(SESSION),
                rtt_ms: Some(rtt),
                ..ControlMessage::new(T::TelemetryReport)
            });
        }
        let sent: Vec<ControlMessage> = recorder
            .take_sent()
            .into_iter()
            .filter(|message| message.message_type == T::VideoConfig)
            .collect();
        assert_eq!(sent.len(), 1, "{expected}");
        assert_eq!(
            ControlCodec::encode(&sent[0]).unwrap(),
            golden_video_config(expected),
            "{expected}"
        );
    }
}

/// IDR → keyframe, 파라미터 셋 → config, frameStart·frameEnd 항상.
#[test]
fn par_2_643_stream_record_flags_from_encoder_output_match_swift() {
    let records = records("F");
    assert_eq!(records.len(), 4);
    for (input, hex) in records {
        let (idr, config) = (input[1] == "1", input[2] == "1");
        let unit = EncodedAccessUnit {
            frame_id: 0x0102_0304_0506_0708,
            timestamp_us: 33_366,
            data: vec![0, 0, 0, 1, if idr { 0x65 } else { 0x41 }, 0x9a],
            is_idr: idr,
            includes_configuration: config,
            codec: VideoCodec::H264,
        };
        assert_eq!(
            video_stream_frame(SESSION, unit).encode(),
            unhex(hex),
            "{}",
            input[0]
        );
    }
}
