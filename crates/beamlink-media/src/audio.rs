//! 오디오 캡처·AAC 인코딩의 프레임워크 없는 규칙 — Swift
//! `Sources/BeamLinkCapture/AudioCaptureEngine.swift`·`Sources/BeamLinkMedia/OpusEncoder.swift`
//! 중 ScreenCaptureKit·AVFoundation 에 묶이지 않은 부분.
//!
//! 실제 캡처·AudioToolbox 호출은 `beamlink-host` 의 `src/macos/audio.rs` 에 있다.

use crate::config::{AudioCodec, AudioEncoderConfig, EncodedAudioPacket};

/// AAC 한 패킷의 PCM 프레임 수 — 패킷별 타임스탬프 간격 공식의 `1_024`
/// (`OpusEncoder.swift:60`).
pub const AAC_FRAMES_PER_PACKET: i64 = 1_024;

/// 한 번 변환에 받는 압축 패킷 수(`AVAudioCompressedBuffer(packetCapacity: 8)`,
/// `OpusEncoder.swift:27-31`).
pub const AAC_OUTPUT_PACKET_CAPACITY: u32 = 8;

/// 패킷 최대 크기의 하한(`max(converter.maximumOutputPacketSize, 4096)`,
/// `OpusEncoder.swift:26`).
pub const AAC_MIN_MAXIMUM_PACKET_SIZE: u32 = 4_096;

/// 캡처 샘플레이트 하한(`AudioCaptureEngine.swift:23`).
pub const AUDIO_CAPTURE_MIN_SAMPLE_RATE: i64 = 8_000;

/// 오디오 탭 스트림의 더미 영상 크기(`AudioCaptureEngine.swift:70-71`).
pub const AUDIO_CAPTURE_VIDEO_SIZE: usize = 2;

/// 오디오 탭 스트림의 queueDepth(`AudioCaptureEngine.swift:72`).
pub const AUDIO_CAPTURE_QUEUE_DEPTH: isize = 3;

/// Swift `AudioCaptureEngineConfiguration`: 샘플레이트 ≥ 8000, 채널 1~2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioCaptureConfig {
    pub sample_rate: i64,
    pub channels: i64,
}

impl AudioCaptureConfig {
    pub fn new(sample_rate: i64, channels: i64) -> Self {
        Self {
            sample_rate: sample_rate.max(AUDIO_CAPTURE_MIN_SAMPLE_RATE),
            channels: channels.clamp(1, 2),
        }
    }

    /// Host 가 인코더 설정에서 만드는 캡처 설정(`main.swift:1902-1905` —
    /// `Int(sampleRate)`·`Int(channels)`).
    pub fn for_encoder(config: &AudioEncoderConfig) -> Self {
        Self::new(config.sample_rate as i64, i64::from(config.channels))
    }
}

impl Default for AudioCaptureConfig {
    /// 48 kHz·2ch.
    fn default() -> Self {
        Self::new(48_000, 2)
    }
}

/// 인코더가 실제로 쓰는 설정: `opus` 요청도 `aac` 로 바꾼다(`OpusEncoder.swift:12-19`).
/// 이름과 달리 Opus 인코더는 없다.
pub fn effective_audio_encoder_config(config: AudioEncoderConfig) -> AudioEncoderConfig {
    AudioEncoderConfig {
        codec: AudioCodec::Aac,
        ..config
    }
}

/// 패킷별 타임스탬프 간격(µs): `Int64(1_000_000) * 1_024 / Int64(sampleRate)`
/// (`OpusEncoder.swift:60`, 정수 나눗셈). 48 kHz 면 21_333. 샘플레이트가 0 이하면 0
/// (Swift 는 0 으로 나눠 trap — 인코더 설정은 항상 양수라 실제로는 오지 않는다).
pub fn packet_timestamp_step_us(sample_rate: f64) -> i64 {
    let rate = sample_rate as i64;
    if rate <= 0 {
        return 0;
    }
    1_000_000 * AAC_FRAMES_PER_PACKET / rate
}

/// 압축 버퍼의 패킷 설명(`AudioStreamPacketDescription` 의 쓰는 칸).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioPacketDescription {
    pub start_offset: i64,
    pub data_byte_size: u32,
}

/// 변환 결과를 패킷으로 나눈다(`OpusEncoder.swift:48,53-74`).
///
/// - 바이트가 없으면 빈 목록.
/// - 패킷 설명이 없거나 0개면 버퍼 전체가 패킷 하나(`packet_id`·`timestamp_us` 그대로).
/// - 아니면 설명마다 패킷 하나: id `packet_id + index`, 시각 `timestamp_us + index × 간격`.
///   길이 0·음수 오프셋·범위 밖 설명은 건너뛴다 — 건너뛰어도 뒤 패킷의 index 는 그대로다
///   (`compactMap` 의 index).
pub fn split_audio_packets(
    data: &[u8],
    descriptions: Option<&[AudioPacketDescription]>,
    packet_id: u64,
    timestamp_us: u64,
    config: &AudioEncoderConfig,
) -> Vec<EncodedAudioPacket> {
    if data.is_empty() {
        return Vec::new();
    }
    let codec = effective_audio_encoder_config(*config).codec;
    let descriptions = match descriptions {
        Some(list) if !list.is_empty() => list,
        _ => {
            return vec![EncodedAudioPacket {
                packet_id,
                timestamp_us,
                data: data.to_vec(),
                codec,
            }];
        }
    };
    let step = packet_timestamp_step_us(config.sample_rate);
    descriptions
        .iter()
        .enumerate()
        .filter_map(|(index, description)| {
            let offset = description.start_offset;
            let length = i64::from(description.data_byte_size);
            if length <= 0 || offset < 0 || offset + length > data.len() as i64 {
                return None;
            }
            let start = offset as usize;
            Some(EncodedAudioPacket {
                packet_id: packet_id.wrapping_add(index as u64),
                timestamp_us: timestamp_us.wrapping_add((index as i64 * step) as u64),
                data: data[start..start + length as usize].to_vec(),
                codec,
            })
        })
        .collect()
}
