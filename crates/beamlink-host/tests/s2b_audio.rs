//! 오디오.
//!
//! - 파이프라인 규칙: 기록 fake 캡처·인코더·mute(실제 캡처·권한·출력 장치는 건드리지 않는다).
//! - mute 규칙: fake 장치.
//! - AAC: 실제 AudioToolbox 변환기에 **합성** PCM 을 넣는다.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use beamlink_host::macos::{
    AacEncoder, AudioStreamBasicDescription, FORMAT_FLAG_IS_PACKED, FORMAT_LINEAR_PCM,
};
use beamlink_host::testing::{MediaRecorder, Recorder};
use beamlink_host::{
    AudioBackend, AudioCaptureSession, AudioCodec, AudioEncoder, AudioEncoderConfig,
    AudioMuteDevice, AudioPipeline, AudioSampleSink, AudioStreamingPipeline, CapturedAudioSample,
    HostEvent, StatsHandle, audio_config_message, mute_output, restore_output, shared_event_sink,
};
use beamlink_media::audio::AudioCaptureConfig;
use beamlink_media::{EncodedAudioPacket, MediaError};
use beamlink_protocol::{AUDIO_STREAM_ID, Uuid};

// ------------------------------------------------------------------ fakes

#[derive(Default)]
struct BackendState {
    calls: Vec<String>,
    sinks: Vec<AudioSampleSink>,
    capture_error: Option<String>,
    encode_error: bool,
    /// 인코딩 한 번에 내는 패킷 수.
    packets_per_sample: usize,
    mute_result: Option<bool>,
}

#[derive(Clone, Default)]
struct FakeBackend(Arc<Mutex<BackendState>>);

impl FakeBackend {
    fn new(packets_per_sample: usize) -> Self {
        let backend = Self::default();
        backend.state().packets_per_sample = packets_per_sample;
        backend
    }

    fn state(&self) -> MutexGuard<'_, BackendState> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn calls(&self) -> Vec<String> {
        self.state().calls.clone()
    }

    fn deliver(&self, timestamp_us: u64) {
        let sink = self.state().sinks.last().cloned().expect("capture started");
        sink.deliver(sample(timestamp_us));
    }

    fn deliver_from(&self, index: usize, timestamp_us: u64) {
        let sink = self.state().sinks[index].clone();
        sink.deliver(sample(timestamp_us));
    }
}

fn sample(timestamp_us: u64) -> CapturedAudioSample {
    CapturedAudioSample {
        packet_id: 0,
        timestamp_us,
        buffer: Box::new(()),
    }
}

struct FakeCapture(FakeBackend);

impl AudioCaptureSession for FakeCapture {
    fn start(&mut self, samples: AudioSampleSink) -> Result<(), String> {
        let mut state = self.0.state();
        state.calls.push("capture.start".into());
        if let Some(error) = state.capture_error.clone() {
            return Err(error);
        }
        state.sinks.push(samples);
        Ok(())
    }

    fn stop(&mut self) {
        self.0.state().calls.push("capture.stop".into());
    }
}

struct FakeEncoder(FakeBackend);

impl AudioEncoder for FakeEncoder {
    fn encode(
        &mut self,
        _sample: &CapturedAudioSample,
        packet_id: u64,
        timestamp_us: u64,
    ) -> Result<Vec<EncodedAudioPacket>, MediaError> {
        let state = self.0.state();
        if state.encode_error {
            return Err(MediaError::AudioEncodeFailed("boom".into()));
        }
        Ok((0..state.packets_per_sample)
            .map(|index| EncodedAudioPacket {
                packet_id: packet_id + index as u64,
                timestamp_us: timestamp_us + index as u64,
                data: vec![index as u8; 3],
                codec: AudioCodec::Aac,
            })
            .collect())
    }
}

impl AudioBackend for FakeBackend {
    fn make_capture(&self, config: AudioCaptureConfig) -> Box<dyn AudioCaptureSession> {
        self.state().calls.push(format!(
            "make_capture {} {}",
            config.sample_rate, config.channels
        ));
        Box::new(FakeCapture(self.clone()))
    }

    fn make_encoder(&self, config: AudioEncoderConfig) -> Box<dyn AudioEncoder> {
        self.state().calls.push(format!(
            "make_encoder {} {} {} {}",
            config.sample_rate,
            config.channels,
            config.bitrate_bps,
            config.codec.as_str()
        ));
        Box::new(FakeEncoder(self.clone()))
    }

    fn mute_host_output(&self) -> Option<bool> {
        let mut state = self.state();
        state.calls.push("mute".into());
        state.mute_result
    }

    fn restore_host_output(&self, previous: Option<bool>) {
        self.state().calls.push(format!("restore {previous:?}"));
    }
}

struct Rig {
    backend: FakeBackend,
    media: MediaRecorder,
    events: Recorder,
    stats: StatsHandle,
    pipeline: AudioStreamingPipeline,
}

fn rig(packets_per_sample: usize) -> Rig {
    let backend = FakeBackend::new(packets_per_sample);
    let media = MediaRecorder::default();
    let events = Recorder::default();
    let mut pipeline = AudioStreamingPipeline::new(
        Arc::new(backend.clone()),
        media.audio_sink(),
        shared_event_sink(events.event_sink()),
    )
    .expect("worker thread");
    let stats = StatsHandle::new();
    pipeline.attach_stats(stats.clone());
    Rig {
        backend,
        media,
        events,
        stats,
        pipeline,
    }
}

fn session() -> Uuid {
    Uuid::from_bytes([0x11; 16])
}

/// (이벤트 이름, verbose, 필드).
type LogLine = (&'static str, bool, Vec<(&'static str, String)>);

fn log_events(events: &Recorder) -> Vec<LogLine> {
    events
        .events()
        .into_iter()
        .filter_map(|event| match event {
            HostEvent::Log {
                event,
                verbose,
                fields,
            } => Some((event, verbose, fields)),
            _ => None,
        })
        .collect()
}

// ------------------------------------------------------------------ pipeline

/// `startAudioStreaming`: 기본 설정(48 kHz·2ch·96 kbps·aac)으로 캡처·인코더를 만들고, 시작이
/// 성공한 뒤에 mute, verbose `..._audio_stream_started`.
#[test]
fn start_uses_default_config_then_mutes_after_capture_success() {
    let mut rig = rig(1);
    rig.backend.state().mute_result = Some(false);
    rig.pipeline.start(session());
    rig.pipeline.sync();
    assert_eq!(
        rig.backend.calls(),
        [
            "make_capture 48000 2",
            "make_encoder 48000 2 96000 aac",
            "capture.start",
            "mute",
        ]
    );
    let logs = log_events(&rig.events);
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0].0, "beamlink_real_msquic_audio_stream_started");
    assert!(logs[0].1, "verbose");
    assert_eq!(
        logs[0].2,
        vec![
            (
                "session_id",
                "11111111-1111-1111-1111-111111111111".to_string()
            ),
            ("sample_rate", "48000".to_string()),
            ("channels", "2".to_string()),
        ]
    );
}

/// `stopAudioStreaming`: 캡처 정지 뒤 mute 이전 상태로 복원.
#[test]
fn stop_stops_capture_then_restores_previous_mute() {
    let mut rig = rig(1);
    rig.backend.state().mute_result = Some(false);
    rig.pipeline.start(session());
    rig.pipeline.stop();
    rig.pipeline.sync();
    let calls = rig.backend.calls();
    assert_eq!(
        calls[calls.len() - 2..],
        [
            "capture.stop".to_string(),
            "restore Some(false)".to_string()
        ]
    );
}

/// 기본 출력이 없으면(`mute()` 가 nil) 복원은 nil 을 받는다 — 장치에 아무것도 쓰지 않는다.
#[test]
fn stop_passes_none_when_mute_had_no_device() {
    let mut rig = rig(1);
    rig.pipeline.start(session());
    rig.pipeline.stop();
    rig.pipeline.sync();
    assert!(rig.backend.calls().contains(&"restore None".to_string()));
}

/// 캡처 시작 실패는 비fatal: 경고 한 줄, mute·복원 없음, 샘플 없음.
#[test]
fn capture_failure_is_a_warning_without_mute() {
    let mut rig = rig(1);
    rig.backend.state().capture_error = Some("Screen recording permission denied.".into());
    rig.pipeline.start(session());
    rig.pipeline.stop();
    rig.pipeline.sync();
    let calls = rig.backend.calls();
    assert!(
        !calls
            .iter()
            .any(|call| call == "mute" || call.starts_with("restore"))
    );
    assert!(!calls.contains(&"capture.stop".to_string()));
    let logs = log_events(&rig.events);
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0].0, "beamlink_real_msquic_audio_stream_unavailable");
    assert!(!logs[0].1);
    assert_eq!(
        logs[0].2,
        vec![
            ("level", "warning".to_string()),
            (
                "session_id",
                "11111111-1111-1111-1111-111111111111".to_string()
            ),
            ("message", "Screen recording permission denied.".to_string()),
        ]
    );
}

/// `encodeAndSendAudio`: 인코더 base packetID 는 낸 패킷 수만큼 이어지고(1부터), datagram
/// 헤더는 streamID 2·version 3, 통계는 payload + 20B.
#[test]
fn packets_continue_ids_and_go_out_as_audio_datagrams() {
    let mut rig = rig(2);
    rig.pipeline.start(session());
    rig.pipeline.sync();
    rig.backend.deliver(1_000);
    rig.backend.deliver(2_000);
    rig.pipeline.sync();
    let datagrams = rig.media.audio_datagrams();
    assert_eq!(
        datagrams
            .iter()
            .map(|d| (d.header.packet_id, d.header.timestamp_us))
            .collect::<Vec<_>>(),
        [(1, 1_000), (2, 1_001), (3, 2_000), (4, 2_001)]
    );
    for datagram in &datagrams {
        assert_eq!(datagram.header.stream_id, AUDIO_STREAM_ID);
        assert_eq!(datagram.header.stream_id, 2);
        assert_eq!(datagram.header.protocol_version, 3);
    }
    // 와이어: 20B 헤더(version 0x0003, streamID 0x0002, packetID u64 BE, timestampUs u64 BE) + payload.
    assert_eq!(
        datagrams[2].encode(),
        [
            0, 3, 0, 2, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0x07, 0xd0, 0, 0, 0
        ]
    );
    assert_eq!(rig.stats.datagrams_sent(), 4);
}

/// 다시 시작하면 packetID 가 1부터, 정지된 시작의 늦은 샘플은 버린다.
#[test]
fn restart_resets_ids_and_drops_stale_samples() {
    let mut rig = rig(1);
    rig.pipeline.start(session());
    rig.pipeline.sync();
    rig.backend.deliver(10);
    rig.pipeline.sync();
    rig.pipeline.stop();
    rig.pipeline.start(session());
    rig.pipeline.sync();
    rig.backend.deliver_from(0, 20);
    rig.backend.deliver(30);
    rig.pipeline.sync();
    assert_eq!(
        rig.media
            .audio_datagrams()
            .iter()
            .map(|d| (d.header.packet_id, d.header.timestamp_us))
            .collect::<Vec<_>>(),
        [(1, 10), (1, 30)]
    );
}

/// 정지를 부르면 아직 처리 전인 샘플도 보내지 않는다(송신 가드가 곧바로 거짓).
#[test]
fn pending_samples_are_dropped_after_stop() {
    let mut rig = rig(1);
    rig.pipeline.start(session());
    rig.pipeline.sync();
    rig.backend.deliver(10);
    rig.pipeline.stop();
    rig.pipeline.sync();
    assert!(rig.media.audio_datagrams().is_empty());
}

/// 이미 돌고 있으면 두 번째 시작은 무시한다(캡처 하나).
#[test]
fn second_start_while_running_is_ignored() {
    let mut rig = rig(1);
    rig.pipeline.start(session());
    rig.pipeline.start(session());
    rig.pipeline.sync();
    let starts = rig
        .backend
        .calls()
        .iter()
        .filter(|call| *call == "capture.start")
        .count();
    assert_eq!(starts, 1);
}

#[test]
fn send_and_encode_failures_are_warnings() {
    let mut rig = rig(1);
    rig.pipeline.start(session());
    rig.pipeline.sync();
    rig.media.set_fail_audio_send(true);
    rig.backend.deliver(1);
    rig.pipeline.sync();
    rig.media.set_fail_audio_send(false);
    rig.backend.state().encode_error = true;
    rig.backend.deliver(2);
    rig.pipeline.sync();
    let failures: Vec<_> = log_events(&rig.events)
        .into_iter()
        .filter(|(event, _, _)| *event == "beamlink_real_msquic_audio_datagram_send_failed")
        .collect();
    assert_eq!(failures.len(), 2);
    assert_eq!(failures[0].2[0], ("level", "warning".to_string()));
    assert_eq!(
        failures[1].2[1],
        ("message", "audio encode failed: boom".to_string())
    );
    assert!(rig.media.audio_datagrams().is_empty());
}

/// 파이프라인을 버리면 돌던 캡처를 멈추고 복원한다.
#[test]
fn drop_stops_and_restores() {
    let rig = rig(1);
    let backend = rig.backend.clone();
    backend.state().mute_result = Some(true);
    let mut pipeline = rig.pipeline;
    pipeline.start(session());
    pipeline.sync();
    drop(pipeline);
    let calls = backend.calls();
    assert_eq!(
        calls[calls.len() - 2..],
        ["capture.stop".to_string(), "restore Some(true)".to_string()]
    );
}

/// AUDIO_CONFIG(`main.swift:2284-2308`) 값 고정.
#[test]
fn audio_config_values_match_swift() {
    let message = audio_config_message(None);
    assert_eq!(message.target_bitrate_bps, Some(96_000));
    assert_eq!(message.sample_rate, Some(48_000));
    assert_eq!(message.channel_count, Some(2));
    assert_eq!(message.stream_id, Some(2));
    assert_eq!(message.codec.as_deref(), Some("aac"));
}

// ------------------------------------------------------------------ mute 규칙

#[derive(Default)]
struct FakeDevice {
    device: Option<u32>,
    has_mute: bool,
    muted: Option<bool>,
    writes: Mutex<Vec<(u32, bool)>>,
}

impl AudioMuteDevice for FakeDevice {
    fn default_output_device(&self) -> Option<u32> {
        self.device
    }

    fn has_mute_property(&self, _device: u32) -> bool {
        self.has_mute
    }

    fn read_mute(&self, _device: u32) -> Option<bool> {
        self.muted
    }

    fn set_mute(&self, device: u32, muted: bool) {
        self.writes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((device, muted));
    }
}

impl FakeDevice {
    fn writes(&self) -> Vec<(u32, bool)> {
        self.writes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// `SystemAudioMute.mute()`·`restore(previous:)` 의 경우들.
#[test]
fn mute_rules_match_system_audio_mute() {
    // 기본 출력 없음 → nil, 쓰기 없음.
    let none = FakeDevice::default();
    assert_eq!(mute_output(&none), None);
    restore_output(&none, Some(false));
    assert!(none.writes().is_empty());

    // 켜져 있던(unmuted) 장치 → false 를 돌려주고 mute, 복원은 false.
    let speaker = FakeDevice {
        device: Some(7),
        has_mute: true,
        muted: Some(false),
        ..FakeDevice::default()
    };
    assert_eq!(mute_output(&speaker), Some(false));
    restore_output(&speaker, Some(false));
    assert_eq!(speaker.writes(), [(7, true), (7, false)]);

    // 이미 mute → true, 다시 쓰지 않는다.
    let muted = FakeDevice {
        device: Some(3),
        has_mute: true,
        muted: Some(true),
        ..FakeDevice::default()
    };
    assert_eq!(mute_output(&muted), Some(true));
    assert!(muted.writes().is_empty());

    // mute 속성 없는 장치(블루투스 등) → nil 이지만 쓰기는 시도(실패는 무시), 복원 nil 은 아무것도 안 함.
    let bluetooth = FakeDevice {
        device: Some(9),
        has_mute: false,
        muted: Some(false),
        ..FakeDevice::default()
    };
    assert_eq!(mute_output(&bluetooth), None);
    restore_output(&bluetooth, None);
    assert_eq!(bluetooth.writes(), [(9, true)]);
}

// ------------------------------------------------------------------ 실제 AAC(합성 PCM)

const FRAMES: u32 = 1_024;

fn sine_float32(frames: u32, offset: u32) -> Vec<u8> {
    (0..frames)
        .flat_map(|index| {
            let t = f64::from(offset + index) / 48_000.0;
            ((t * 440.0 * std::f64::consts::TAU).sin() as f32 * 0.5).to_ne_bytes()
        })
        .collect()
}

fn encode_chunks(
    encoder: &mut AacEncoder,
    format: &AudioStreamBasicDescription,
    chunks: u32,
    buffers_for: impl Fn(u32) -> Vec<Vec<u8>>,
) -> Vec<EncodedAudioPacket> {
    let mut next_id = 1u64;
    let mut all = Vec::new();
    for chunk in 0..chunks {
        let packets = encoder
            .encode_pcm(
                format,
                buffers_for(chunk),
                FRAMES,
                next_id,
                u64::from(chunk) * 21_333,
            )
            .expect("AAC encode");
        next_id += packets.len() as u64;
        all.extend(packets);
    }
    all
}

/// 실제 AudioToolbox 변환기: Float32 비인터리브 48 kHz·2ch(SCK 오디오 탭 모양) → AAC.
#[test]
fn aac_encoder_produces_packets_from_synthetic_float_pcm() {
    let mut encoder = AacEncoder::new(AudioEncoderConfig::DEFAULT);
    let format = AudioStreamBasicDescription::float32_non_interleaved(48_000.0, 2);
    let packets = encode_chunks(&mut encoder, &format, 12, |chunk| {
        let channel = sine_float32(FRAMES, chunk * FRAMES);
        vec![channel.clone(), channel]
    });
    assert!(
        packets.len() >= 8,
        "12 × 1024 프레임이면 AAC 패킷이 여러 개 나와야 한다: {}",
        packets.len()
    );
    // packetID 는 1부터 빈틈 없이, 모든 패킷은 비어 있지 않은 aac.
    for (index, packet) in packets.iter().enumerate() {
        assert_eq!(packet.packet_id, index as u64 + 1);
        assert!(!packet.data.is_empty());
        assert!(packet.data.len() <= 4_096 * 8);
        assert_eq!(packet.codec, AudioCodec::Aac);
    }
    // raw AAC(ADTS 헤더 없음 — 0xFFF 동기어로 시작하지 않는다).
    assert!(packets.iter().all(|packet| !(packet.data.len() >= 2
        && packet.data[0] == 0xFF
        && packet.data[1] & 0xF0 == 0xF0)));
}

/// 인터리브 Int16 입력(형식이 바뀌면 변환기를 새로 만든다)도 같은 출력 형식으로 인코딩한다.
#[test]
fn aac_encoder_accepts_interleaved_int16_and_rebuilds_on_format_change() {
    let mut encoder = AacEncoder::new(AudioEncoderConfig {
        codec: AudioCodec::Opus,
        ..AudioEncoderConfig::DEFAULT
    });
    assert_eq!(encoder.config().codec, AudioCodec::Aac);
    let float = AudioStreamBasicDescription::float32_non_interleaved(48_000.0, 2);
    // 2 덩어리는 인코더 지연(priming) 안이라 출력이 없을 수 있다 — 오류만 없으면 된다.
    encode_chunks(&mut encoder, &float, 2, |chunk| {
        let channel = sine_float32(FRAMES, chunk * FRAMES);
        vec![channel.clone(), channel]
    });
    let int16 = AudioStreamBasicDescription {
        sample_rate: 48_000.0,
        format_id: FORMAT_LINEAR_PCM,
        format_flags: (1 << 2) | FORMAT_FLAG_IS_PACKED, // signed integer | packed
        bytes_per_packet: 4,
        frames_per_packet: 1,
        bytes_per_frame: 4,
        channels_per_frame: 2,
        bits_per_channel: 16,
        reserved: 0,
    };
    let second = encode_chunks(&mut encoder, &int16, 10, |chunk| {
        let bytes: Vec<u8> = (0..FRAMES)
            .flat_map(|index| {
                let value = (((chunk * FRAMES + index) % 64) as i16 - 32) * 400;
                let mut frame = value.to_ne_bytes().to_vec();
                frame.extend(value.to_ne_bytes());
                frame
            })
            .collect();
        vec![bytes]
    });
    assert!(!second.is_empty());
    assert!(second.iter().all(|packet| packet.codec == AudioCodec::Aac));
}

/// 형식과 맞지 않는 버퍼 수는 `audioFormatUnavailable`.
#[test]
fn aac_encoder_rejects_mismatched_buffers() {
    let mut encoder = AacEncoder::new(AudioEncoderConfig::DEFAULT);
    let format = AudioStreamBasicDescription::float32_non_interleaved(48_000.0, 2);
    let result = encoder.encode_pcm(&format, vec![vec![0; 4096]], FRAMES, 1, 0);
    assert_eq!(result, Err(MediaError::AudioFormatUnavailable));
}

/// SCK 샘플이 아닌 버퍼는 인코더가 거절한다(`AudioEncoder` seam).
#[test]
fn aac_encoder_rejects_non_sample_buffers() {
    let mut encoder = AacEncoder::new(AudioEncoderConfig::DEFAULT);
    let result = AudioEncoder::encode(&mut encoder, &sample(0), 1, 0);
    assert_eq!(result, Err(MediaError::AudioFormatUnavailable));
}
