//! 오디오 규칙 — 값은 Swift 원본 상수로 고정한다.

use beamlink_media::audio::{
    AAC_FRAMES_PER_PACKET, AAC_MIN_MAXIMUM_PACKET_SIZE, AAC_OUTPUT_PACKET_CAPACITY,
    AUDIO_CAPTURE_MIN_SAMPLE_RATE, AUDIO_CAPTURE_QUEUE_DEPTH, AUDIO_CAPTURE_VIDEO_SIZE,
    AudioCaptureConfig, AudioPacketDescription, effective_audio_encoder_config,
    packet_timestamp_step_us, split_audio_packets,
};
use beamlink_media::{AudioCodec, AudioEncoderConfig};

/// `BeamLinkMedia.swift:34`·`OpusEncoder.swift:26-31,60`·`AudioCaptureEngine.swift:22-24,70-72`.
#[test]
fn swift_constants_are_fixed() {
    let config = AudioEncoderConfig::DEFAULT;
    assert_eq!(config.sample_rate, 48_000.0);
    assert_eq!(config.channels, 2);
    assert_eq!(config.bitrate_bps, 96_000);
    assert_eq!(config.codec, AudioCodec::Aac);
    assert_eq!(config.codec.as_str(), "aac");
    assert_eq!(AAC_FRAMES_PER_PACKET, 1_024);
    assert_eq!(AAC_OUTPUT_PACKET_CAPACITY, 8);
    assert_eq!(AAC_MIN_MAXIMUM_PACKET_SIZE, 4_096);
    assert_eq!(AUDIO_CAPTURE_MIN_SAMPLE_RATE, 8_000);
    assert_eq!(AUDIO_CAPTURE_VIDEO_SIZE, 2);
    assert_eq!(AUDIO_CAPTURE_QUEUE_DEPTH, 3);
}

#[test]
fn capture_config_clamps_like_swift() {
    assert_eq!(
        AudioCaptureConfig::default(),
        AudioCaptureConfig {
            sample_rate: 48_000,
            channels: 2
        }
    );
    assert_eq!(AudioCaptureConfig::new(4_000, 0).sample_rate, 8_000);
    assert_eq!(AudioCaptureConfig::new(4_000, 0).channels, 1);
    assert_eq!(AudioCaptureConfig::new(96_000, 6).channels, 2);
    assert_eq!(AudioCaptureConfig::new(-1, -3).channels, 1);
    assert_eq!(
        AudioCaptureConfig::for_encoder(&AudioEncoderConfig::DEFAULT),
        AudioCaptureConfig::new(48_000, 2)
    );
}

#[test]
fn opus_request_becomes_aac() {
    let opus = AudioEncoderConfig {
        codec: AudioCodec::Opus,
        sample_rate: 44_100.0,
        channels: 1,
        bitrate_bps: 64_000,
    };
    let effective = effective_audio_encoder_config(opus);
    assert_eq!(effective.codec, AudioCodec::Aac);
    assert_eq!(effective.sample_rate, 44_100.0);
    assert_eq!(effective.channels, 1);
    assert_eq!(effective.bitrate_bps, 64_000);
}

/// `Int64(1_000_000) * 1_024 / Int64(sampleRate)` — 정수 나눗셈.
#[test]
fn packet_timestamp_step_is_integer_division() {
    assert_eq!(packet_timestamp_step_us(48_000.0), 21_333);
    assert_eq!(packet_timestamp_step_us(44_100.0), 23_219);
    assert_eq!(packet_timestamp_step_us(8_000.0), 128_000);
    assert_eq!(packet_timestamp_step_us(0.0), 0);
}

fn desc(start_offset: i64, data_byte_size: u32) -> AudioPacketDescription {
    AudioPacketDescription {
        start_offset,
        data_byte_size,
    }
}

#[test]
fn split_uses_descriptions_with_index_ids_and_timestamps() {
    let data: Vec<u8> = (0..10).collect();
    let packets = split_audio_packets(
        &data,
        Some(&[desc(0, 3), desc(3, 4), desc(7, 3)]),
        41,
        1_000_000,
        &AudioEncoderConfig::DEFAULT,
    );
    assert_eq!(packets.len(), 3);
    assert_eq!(
        packets.iter().map(|p| p.packet_id).collect::<Vec<_>>(),
        [41, 42, 43]
    );
    assert_eq!(
        packets.iter().map(|p| p.timestamp_us).collect::<Vec<_>>(),
        [1_000_000, 1_021_333, 1_042_666]
    );
    assert_eq!(packets[1].data, [3, 4, 5, 6]);
    assert!(packets.iter().all(|p| p.codec == AudioCodec::Aac));
}

/// `compactMap` 의 index: 건너뛴 설명 뒤 패킷도 자기 index 로 id·시각을 받는다.
#[test]
fn split_skips_invalid_descriptions_but_keeps_index() {
    let data = [9u8; 8];
    let packets = split_audio_packets(
        &data,
        Some(&[desc(0, 0), desc(-1, 2), desc(6, 4), desc(2, 2)]),
        1,
        0,
        &AudioEncoderConfig::DEFAULT,
    );
    assert_eq!(packets.len(), 1);
    assert_eq!(packets[0].packet_id, 4);
    assert_eq!(packets[0].timestamp_us, 3 * 21_333);
}

#[test]
fn split_without_descriptions_is_one_packet_and_empty_is_none() {
    let data = [1u8, 2, 3];
    for descriptions in [None, Some(&[][..])] {
        let packets = split_audio_packets(&data, descriptions, 7, 99, &AudioEncoderConfig::DEFAULT);
        assert_eq!(packets.len(), 1);
        assert_eq!(packets[0].packet_id, 7);
        assert_eq!(packets[0].timestamp_us, 99);
        assert_eq!(packets[0].data, data);
    }
    assert!(
        split_audio_packets(&[], Some(&[desc(0, 1)]), 1, 0, &AudioEncoderConfig::DEFAULT)
            .is_empty()
    );
}

#[test]
fn split_timestamps_use_config_sample_rate() {
    let config = AudioEncoderConfig {
        sample_rate: 44_100.0,
        ..AudioEncoderConfig::DEFAULT
    };
    let packets = split_audio_packets(&[0u8; 4], Some(&[desc(0, 2), desc(2, 2)]), 1, 10, &config);
    assert_eq!(packets[1].timestamp_us, 10 + 23_219);
}
