//! VideoToolbox 인코더의 프레임워크에 묶이지 않은 규칙 — Swift
//! `VideoToolboxEncoder.swift` 의 상수·공식과 `H264Encoder.swift` 의 `H264AnnexB`.
//!
//! 실제 VTCompressionSession 호출은 `beamlink-host` 의 macOS 모듈에 있고, 거기서 이 모듈의
//! 함수로 출력 바이트를 만든다. 그래서 바이트 규칙은 VideoToolbox 없이 시험한다.

use crate::config::{EncodedAccessUnit, MediaError, VideoCodec, VideoEncoderConfig};

/// Annex-B 4바이트 스타트 코드(`H264Encoder.swift:29`). 3바이트 코드는 쓰지 않는다.
pub const START_CODE: [u8; 4] = [0x00, 0x00, 0x00, 0x01];

/// `DataRateLimits` 창(초) — `VideoToolboxEncoder.swift:10`.
pub const DATA_RATE_WINDOW_SECONDS: f64 = 1.0;
/// 창 하나가 목표를 넘을 수 있는 배수 — `VideoToolboxEncoder.swift:14`.
pub const DATA_RATE_BURST_FACTOR: f64 = 1.5;
/// `encode()` 가 출력 콜백을 기다리는 최대 시간(초) — `VideoToolboxEncoder.swift:130`.
pub const ENCODE_TIMEOUT_SECONDS: u64 = 5;

/// H.264 는 High AutoLevel, HEVC 는 Main AutoLevel(`VideoToolboxEncoder.swift:334-343`) —
/// VideoToolbox 상수 이름. 저비트레이트 화질 때문에 의도적으로 High 다.
pub const fn profile_level_name(codec: VideoCodec) -> &'static str {
    match codec {
        VideoCodec::H264 => "H264_High_AutoLevel",
        VideoCodec::H264Baseline => "H264_ConstrainedBaseline_AutoLevel",
        VideoCodec::Hevc => "HEVC_Main_AutoLevel",
    }
}

/// `DataRateLimits` 값 `[bytes, seconds]`(`VideoToolboxEncoder.swift:161-165`):
/// `bitrate / 8 × 1.0 × 1.5` 바이트를 1.0초에.
pub fn data_rate_limits(bitrate_bps: i64) -> (f64, f64) {
    let bytes_per_window =
        bitrate_bps as f64 / 8.0 * DATA_RATE_WINDOW_SECONDS * DATA_RATE_BURST_FACTOR;
    (bytes_per_window, DATA_RATE_WINDOW_SECONDS)
}

/// `MaxKeyFrameInterval` = fps × IDR 간격(초)(`VideoToolboxEncoder.swift:149`).
pub fn max_key_frame_interval(config: &VideoEncoderConfig) -> i64 {
    i64::from(config.frames_per_second).wrapping_mul(config.keyframe_interval_seconds)
}

/// `encode()` 의 PTS·duration 을 `(value, timescale)` 로(`VideoToolboxEncoder.swift:114-115`):
/// 캡처 타임스탬프가 아니라 frameID 로 합성한다 — PTS = `(frameID-1)/fps`, duration = `1/fps`.
pub fn presentation_time(frame_id: u64, frames_per_second: i32) -> ((i64, i32), (i64, i32)) {
    let value = frame_id.wrapping_sub(1) as i64;
    ((value, frames_per_second), (1, frames_per_second))
}

/// 첫 프레임은 늘 IDR(`VideoToolboxEncoder.swift:111`).
pub fn forces_keyframe(frame_id: u64, force_keyframe: bool) -> bool {
    force_keyframe || frame_id == 1
}

/// 파라미터 셋 개수: H.264 SPS·PPS 2개, HEVC VPS·SPS·PPS 3개(`VideoToolboxEncoder.swift:232-242`).
pub const fn parameter_set_count(codec: VideoCodec) -> usize {
    match codec {
        VideoCodec::H264 | VideoCodec::H264Baseline => 2,
        VideoCodec::Hevc => 3,
    }
}

/// NAL 하나가 IDR 인지(`VideoToolboxEncoder.swift:284-293`): H.264 type 5, HEVC 19·20·21.
pub fn is_idr_nal_unit(nal: &[u8], codec: VideoCodec) -> bool {
    let Some(&first) = nal.first() else {
        return false;
    };
    match codec {
        VideoCodec::H264 | VideoCodec::H264Baseline => first & 0x1f == 5,
        VideoCodec::Hevc => matches!((first & 0x7e) >> 1, 19..=21),
    }
}

/// 인코더 출력 한 프레임을 Annex-B access unit 으로(`VideoToolboxEncoder.swift:192-230`).
///
/// - `parameter_sets`: 키프레임일 때만 앞에 붙는다(각각 스타트 코드 뒤에).
/// - `avcc`: 4바이트 빅엔디안 길이 프리픽스 NAL 열. 길이 0 이거나 남은 바이트를 넘는 NAL
///   에서 멈춘다(그때까지 변환한 것은 남는다).
/// - `is_keyframe`: 샘플 첨부의 NotSync 가 없으면 true(호출자가 판정).
/// - 결과가 비면 [`MediaError::EmptyAccessUnit`].
pub fn access_unit_from_avcc(
    frame_id: u64,
    timestamp_us: u64,
    parameter_sets: &[&[u8]],
    avcc: &[u8],
    is_keyframe: bool,
    codec: VideoCodec,
) -> Result<EncodedAccessUnit, MediaError> {
    let mut data = Vec::with_capacity(avcc.len() + 64);
    if is_keyframe {
        for set in parameter_sets {
            data.extend_from_slice(&START_CODE);
            data.extend_from_slice(set);
        }
    }
    let mut offset = 0usize;
    let mut contains_idr = false;
    while offset + 4 <= avcc.len() {
        let length = u32::from_be_bytes([
            avcc[offset],
            avcc[offset + 1],
            avcc[offset + 2],
            avcc[offset + 3],
        ]) as usize;
        offset += 4;
        if length == 0 || length > avcc.len() - offset {
            break;
        }
        let nal = &avcc[offset..offset + length];
        if is_idr_nal_unit(nal, codec) {
            contains_idr = true;
        }
        data.extend_from_slice(&START_CODE);
        data.extend_from_slice(nal);
        offset += length;
    }
    if data.is_empty() {
        return Err(MediaError::EmptyAccessUnit);
    }
    Ok(EncodedAccessUnit {
        frame_id,
        timestamp_us,
        data,
        is_idr: contains_idr || is_keyframe,
        includes_configuration: is_keyframe,
        codec,
    })
}

/// Swift `H264AnnexB.nalUnitTypes(in:)`: 3·4바이트 스타트 코드 뒤 NAL 의 `type & 0x1f`.
pub fn nal_unit_types(access_unit: &[u8]) -> Vec<u8> {
    let starts = start_code_ranges(access_unit);
    starts
        .iter()
        .enumerate()
        .filter_map(|(index, &(_, nal_start))| {
            let nal_end = starts
                .get(index + 1)
                .map_or(access_unit.len(), |&(next, _)| next);
            (nal_start < nal_end).then(|| access_unit[nal_start] & 0x1f)
        })
        .collect()
}

/// Swift `H264AnnexB.hasParameterSetsBeforeIDR`: 첫 IDR(5) 앞에 SPS(7)·PPS(8)가 다 있었나.
pub fn has_parameter_sets_before_idr(access_unit: &[u8]) -> bool {
    let (mut sps, mut pps) = (false, false);
    for nal_type in nal_unit_types(access_unit) {
        match nal_type {
            7 => sps = true,
            8 => pps = true,
            5 => return sps && pps,
            _ => {}
        }
    }
    false
}

/// `(스타트 코드 시작, NAL 시작)` 목록(`H264Encoder.swift:55-77`).
fn start_code_ranges(bytes: &[u8]) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut index = 0usize;
    while index + 3 <= bytes.len() {
        if index + 4 <= bytes.len() && bytes[index..index + 4] == START_CODE {
            ranges.push((index, index + 4));
            index += 4;
        } else if bytes[index..index + 3] == [0x00, 0x00, 0x01] {
            ranges.push((index, index + 3));
            index += 3;
        } else {
            index += 1;
        }
    }
    ranges
}
