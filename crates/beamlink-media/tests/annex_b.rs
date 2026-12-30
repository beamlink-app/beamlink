//! VideoToolbox 인코더 규칙 — `annex_b` 모듈. 상수는 Swift
//! `VideoToolboxEncoder.swift`·`H264Encoder.swift` 값 그대로 단언한다.

use beamlink_media::annex_b::{
    DATA_RATE_BURST_FACTOR, DATA_RATE_WINDOW_SECONDS, ENCODE_TIMEOUT_SECONDS, START_CODE,
    access_unit_from_avcc, data_rate_limits, forces_keyframe, has_parameter_sets_before_idr,
    is_idr_nal_unit, max_key_frame_interval, nal_unit_types, parameter_set_count,
    presentation_time, profile_level_name,
};
use beamlink_media::{MediaError, VideoCodec, VideoEncoderConfig, VideoQualityMode};

/// Swift `CaptureSmokeFixture` 의 Annex-B 예시(`BeamLinkCaptureTests` `annex_b_hex`).
const FIXTURE_ANNEX_B: [u8; 25] = [
    0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0x00, 0x1f, 0xe5, 0x00, 0x00, 0x00, 0x01, 0x68, 0xce, 0x3c,
    0x80, 0x00, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84, 0x21,
];

fn avcc(nals: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for nal in nals {
        out.extend_from_slice(&(nal.len() as u32).to_be_bytes());
        out.extend_from_slice(nal);
    }
    out
}

#[test]
fn encoder_constants_match_swift() {
    assert_eq!(START_CODE, [0, 0, 0, 1]);
    assert_eq!(DATA_RATE_WINDOW_SECONDS, 1.0);
    assert_eq!(DATA_RATE_BURST_FACTOR, 1.5);
    assert_eq!(ENCODE_TIMEOUT_SECONDS, 5);
    assert_eq!(profile_level_name(VideoCodec::H264), "H264_High_AutoLevel");
    assert_eq!(profile_level_name(VideoCodec::Hevc), "HEVC_Main_AutoLevel");
    assert_eq!(parameter_set_count(VideoCodec::H264), 2);
    assert_eq!(parameter_set_count(VideoCodec::Hevc), 3);
}

#[test]
fn data_rate_limits_are_one_and_a_half_target_bytes_per_second() {
    // 프리셋 3종 + 적응 단계 하한 근처.
    assert_eq!(data_rate_limits(4_000_000), (750_000.0, 1.0));
    assert_eq!(data_rate_limits(8_000_000), (1_500_000.0, 1.0));
    assert_eq!(data_rate_limits(12_000_000), (2_250_000.0, 1.0));
    assert_eq!(data_rate_limits(300_000), (56_250.0, 1.0));
    assert_eq!(data_rate_limits(250_001), (46_875.187_5, 1.0));
}

#[test]
fn max_keyframe_interval_is_fps_times_seconds() {
    let config = VideoEncoderConfig::DEFAULT;
    assert_eq!(max_key_frame_interval(&config), 60);
    let ack = VideoEncoderConfig {
        keyframe_interval_seconds: VideoEncoderConfig::FRAME_ACK_KEYFRAME_INTERVAL_SECONDS,
        ..VideoQualityMode::P1080p60.into_config()
    };
    assert_eq!(max_key_frame_interval(&ack), 60 * 3_600);
}

trait IntoConfig {
    fn into_config(self) -> VideoEncoderConfig;
}

impl IntoConfig for VideoQualityMode {
    fn into_config(self) -> VideoEncoderConfig {
        beamlink_media::VideoConfig {
            mode: self,
            ..beamlink_media::VideoConfig::DEFAULT
        }
        .encoder_config()
    }
}

#[test]
fn presentation_time_is_synthesised_from_frame_id() {
    assert_eq!(presentation_time(1, 30), ((0, 30), (1, 30)));
    assert_eq!(presentation_time(91, 60), ((90, 60), (1, 60)));
}

#[test]
fn first_frame_and_forced_frames_are_keyframes() {
    assert!(forces_keyframe(1, false));
    assert!(forces_keyframe(2, true));
    assert!(!forces_keyframe(2, false));
}

#[test]
fn idr_nal_detection_per_codec() {
    assert!(is_idr_nal_unit(&[0x65], VideoCodec::H264));
    assert!(
        is_idr_nal_unit(&[0x25], VideoCodec::H264),
        "nal_ref_idc ignored"
    );
    assert!(!is_idr_nal_unit(&[0x41], VideoCodec::H264));
    assert!(!is_idr_nal_unit(&[], VideoCodec::H264));
    for nal_type in 0u8..64 {
        let header = nal_type << 1;
        assert_eq!(
            is_idr_nal_unit(&[header, 0x01], VideoCodec::Hevc),
            matches!(nal_type, 19..=21),
            "hevc type {nal_type}"
        );
    }
}

#[test]
fn keyframe_prepends_parameter_sets_and_converts_lengths() {
    let sps: &[u8] = &[0x67, 0x42, 0x00, 0x1f, 0xe5];
    let pps: &[u8] = &[0x68, 0xce, 0x3c, 0x80];
    let idr: &[u8] = &[0x65, 0x88, 0x84, 0x21];
    let unit = access_unit_from_avcc(9, 77, &[sps, pps], &avcc(&[idr]), true, VideoCodec::H264)
        .expect("unit");
    assert_eq!(unit.data, FIXTURE_ANNEX_B);
    assert_eq!((unit.frame_id, unit.timestamp_us), (9, 77));
    assert!(unit.is_idr && unit.includes_configuration);
    assert_eq!(unit.codec, VideoCodec::H264);
}

#[test]
fn non_keyframe_drops_parameter_sets() {
    let p_slice: &[u8] = &[0x41, 0x9a];
    let unit = access_unit_from_avcc(
        2,
        0,
        &[&[0x67], &[0x68]],
        &avcc(&[p_slice, p_slice]),
        false,
        VideoCodec::H264,
    )
    .expect("unit");
    assert_eq!(unit.data, [0, 0, 0, 1, 0x41, 0x9a, 0, 0, 0, 1, 0x41, 0x9a]);
    assert!(!unit.is_idr && !unit.includes_configuration);
}

#[test]
fn idr_slice_without_sync_attachment_still_marks_idr() {
    // NotSync 첨부가 있어도 IDR NAL 이 있으면 isIDR(containsIDR || isKeyframe).
    let unit = access_unit_from_avcc(3, 0, &[], &avcc(&[&[0x65, 1]]), false, VideoCodec::H264)
        .expect("unit");
    assert!(unit.is_idr);
    assert!(!unit.includes_configuration);
}

#[test]
fn conversion_stops_at_zero_or_overlong_lengths() {
    let mut bytes = avcc(&[&[0x41, 1]]);
    bytes.extend_from_slice(&[0, 0, 0, 0, 0x41]);
    let unit =
        access_unit_from_avcc(1, 0, &[], &bytes, false, VideoCodec::H264).expect("first kept");
    assert_eq!(unit.data, [0, 0, 0, 1, 0x41, 1]);
    let mut bytes = avcc(&[&[0x41, 2]]);
    bytes.extend_from_slice(&[0, 0, 0, 9, 0x41]);
    let unit =
        access_unit_from_avcc(1, 0, &[], &bytes, false, VideoCodec::H264).expect("first kept");
    assert_eq!(unit.data, [0, 0, 0, 1, 0x41, 2]);
    // 3바이트 이하 꼬리는 무시.
    let mut bytes = avcc(&[&[0x41, 3]]);
    bytes.extend_from_slice(&[0, 0, 1]);
    let unit = access_unit_from_avcc(1, 0, &[], &bytes, false, VideoCodec::H264).expect("kept");
    assert_eq!(unit.data, [0, 0, 0, 1, 0x41, 3]);
}

#[test]
fn empty_output_is_an_error() {
    assert_eq!(
        access_unit_from_avcc(1, 0, &[], &[], false, VideoCodec::H264),
        Err(MediaError::EmptyAccessUnit)
    );
    assert_eq!(
        access_unit_from_avcc(1, 0, &[], &[0, 0, 0, 0], true, VideoCodec::H264),
        Err(MediaError::EmptyAccessUnit),
        "keyframe without parameter sets or slices"
    );
}

#[test]
fn hevc_keyframe_prepends_three_parameter_sets() {
    let vps: &[u8] = &[0x40, 0x01];
    let sps: &[u8] = &[0x42, 0x01];
    let pps: &[u8] = &[0x44, 0x01];
    let idr: &[u8] = &[0x26, 0x01, 0xaf];
    let unit = access_unit_from_avcc(
        1,
        0,
        &[vps, sps, pps],
        &avcc(&[idr]),
        true,
        VideoCodec::Hevc,
    )
    .expect("unit");
    assert_eq!(
        unit.data,
        [
            0, 0, 0, 1, 0x40, 0x01, 0, 0, 0, 1, 0x42, 0x01, 0, 0, 0, 1, 0x44, 0x01, 0, 0, 0, 1,
            0x26, 0x01, 0xaf
        ]
    );
    assert!(unit.is_idr && unit.includes_configuration);
    assert_eq!(unit.codec, VideoCodec::Hevc);
}

#[test]
fn swift_fixture_nal_types_and_parameter_set_check() {
    assert_eq!(nal_unit_types(&FIXTURE_ANNEX_B), [7, 8, 5]);
    assert!(has_parameter_sets_before_idr(&FIXTURE_ANNEX_B));
    // 3바이트 스타트 코드도 읽는다.
    assert_eq!(nal_unit_types(&[0, 0, 1, 0x67, 0, 0, 1, 0x65]), [7, 5]);
    // PPS 없이 IDR → false, IDR 없으면 false.
    assert!(!has_parameter_sets_before_idr(&[
        0, 0, 0, 1, 0x67, 0, 0, 0, 1, 0x65
    ]));
    assert!(!has_parameter_sets_before_idr(&[
        0, 0, 0, 1, 0x67, 0, 0, 0, 1, 0x68
    ]));
    // 스타트 코드만 있고 내용이 없는 NAL 은 건너뛴다.
    assert_eq!(nal_unit_types(&[0, 0, 0, 1]), Vec::<u8>::new());
    assert_eq!(nal_unit_types(&[0x12, 0x34]), Vec::<u8>::new());
}
