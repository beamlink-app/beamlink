//! 인코더 설정 값(Swift `Sources/BeamLinkMedia/BeamLinkMedia.swift`)과 인코더 출력 값
//! (`H264Encoder.swift` 의 `EncodedAccessUnit`).

/// Swift `BeamLinkMediaError` — 종류와 OSStatus 를 그대로 보존한다.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MediaError {
    #[error("pixel buffer creation failed ({0})")]
    PixelBufferCreationFailed(i32),
    #[error("pixel buffer base address unavailable")]
    PixelBufferBaseAddressUnavailable,
    #[error("encoder creation failed ({0})")]
    EncoderCreationFailed(i32),
    #[error("encoder property {0} failed ({1})")]
    EncoderPropertyFailed(String, i32),
    #[error("encode failed ({0})")]
    EncodeFailed(i32),
    #[error("encode timed out")]
    EncodeTimedOut,
    #[error("sample buffer unavailable")]
    SampleBufferUnavailable,
    #[error("sample data unavailable ({0})")]
    SampleDataUnavailable(i32),
    #[error("empty access unit")]
    EmptyAccessUnit,
    #[error("audio format unavailable")]
    AudioFormatUnavailable,
    #[error("audio buffer copy failed ({0})")]
    AudioBufferCopyFailed(i32),
    #[error("audio encode failed: {0}")]
    AudioEncodeFailed(String),
}

/// Swift `VideoCodec` — 와이어 문자열 그대로.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VideoCodec {
    H264,
    /// H.264 Constrained Baseline. High 를 못 받는 브라우저의 화면 보기만 요청한다.
    H264Baseline,
    Hevc,
}

impl VideoCodec {
    /// 폰·설정에서 고를 수 있는 코덱(웹 화면 전용 Baseline 은 뺀다).
    pub const ALL: [VideoCodec; 2] = [VideoCodec::H264, VideoCodec::Hevc];
    /// 화면 보기가 Baseline 을 달라고 할 때 쓰는 요청 이름.
    pub const H264_BASELINE_REQUEST: &'static str = "h264-baseline";

    /// 상대에게 알리는 이름. Baseline 도 H.264 라서 `h264` 다.
    pub const fn as_str(self) -> &'static str {
        match self {
            VideoCodec::H264 | VideoCodec::H264Baseline => "h264",
            VideoCodec::Hevc => "hevc",
        }
    }

    /// 대소문자 구분(Swift `VideoCodec(rawValue:)`).
    pub fn from_wire(value: &str) -> Option<Self> {
        match value {
            "h264" => Some(VideoCodec::H264),
            Self::H264_BASELINE_REQUEST => Some(VideoCodec::H264Baseline),
            "hevc" => Some(VideoCodec::Hevc),
            _ => None,
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            VideoCodec::H264 | VideoCodec::H264Baseline => "H.264 Annex-B",
            VideoCodec::Hevc => "HEVC Annex-B",
        }
    }
}

/// Swift `VideoEncoderConfig`. 필드 폭도 Swift 와 같게 둔다(Int32·Int).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoEncoderConfig {
    pub width: i32,
    pub height: i32,
    pub frames_per_second: i32,
    pub target_bitrate_bps: i64,
    pub keyframe_interval_seconds: i64,
    pub codec: VideoCodec,
}

impl VideoEncoderConfig {
    /// FRAME_ACK 폰의 주기 IDR 간격 — 사실상 끔(디코더 리셋 때 폰이 REQUEST_KEYFRAME
    /// 을 보낸다). Swift 에서는 Host 쪽 상수(`main.swift:625-627`
    /// `frameAckKeyframeIntervalSeconds`)다.
    pub const FRAME_ACK_KEYFRAME_INTERVAL_SECONDS: i64 = 3_600;

    /// 1280×720, 30fps, 4 Mbps, IDR 2초, H.264.
    pub const DEFAULT: Self = Self {
        width: 1_280,
        height: 720,
        frames_per_second: 30,
        target_bitrate_bps: 4_000_000,
        keyframe_interval_seconds: 2,
        codec: VideoCodec::H264,
    };

    /// Swift `with(codec:)`.
    pub fn with_codec(self, codec: VideoCodec) -> Self {
        Self { codec, ..self }
    }
}

impl Default for VideoEncoderConfig {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Swift `AudioCodec`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AudioCodec {
    Aac,
    Opus,
}

impl AudioCodec {
    pub const fn as_str(self) -> &'static str {
        match self {
            AudioCodec::Aac => "aac",
            AudioCodec::Opus => "opus",
        }
    }

    pub fn from_wire(value: &str) -> Option<Self> {
        match value {
            "aac" => Some(AudioCodec::Aac),
            "opus" => Some(AudioCodec::Opus),
            _ => None,
        }
    }
}

/// Swift `AudioEncoderConfig`. AUDIO_CONFIG 로 나가는 값.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AudioEncoderConfig {
    pub sample_rate: f64,
    pub channels: u32,
    pub bitrate_bps: i64,
    pub codec: AudioCodec,
}

impl AudioEncoderConfig {
    /// aac, 48000, 2, 96000 bps.
    pub const DEFAULT: Self = Self {
        sample_rate: 48_000.0,
        channels: 2,
        bitrate_bps: 96_000,
        codec: AudioCodec::Aac,
    };
}

impl Default for AudioEncoderConfig {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Swift `EncodedAudioPacket`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedAudioPacket {
    pub packet_id: u64,
    pub timestamp_us: u64,
    pub data: Vec<u8>,
    pub codec: AudioCodec,
}

/// Swift `EncodedAccessUnit` — 인코더 한 프레임 출력.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedAccessUnit {
    pub frame_id: u64,
    pub timestamp_us: u64,
    pub data: Vec<u8>,
    pub is_idr: bool,
    /// 파라미터 셋(SPS/PPS)이 앞에 붙었는지(Swift `includesConfiguration`).
    /// 송출 시 `config` 플래그가 된다.
    pub includes_configuration: bool,
    pub codec: VideoCodec,
}

/// Swift `VideoQualityMode` — 설정 프리셋 3종.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VideoQualityMode {
    P720p30,
    P1080p30,
    P1080p60,
}

impl VideoQualityMode {
    pub const ALL: [VideoQualityMode; 3] = [
        VideoQualityMode::P720p30,
        VideoQualityMode::P1080p30,
        VideoQualityMode::P1080p60,
    ];

    /// rawValue 이자 id.
    pub const fn as_str(self) -> &'static str {
        match self {
            VideoQualityMode::P720p30 => "720p30",
            VideoQualityMode::P1080p30 => "1080p30",
            VideoQualityMode::P1080p60 => "1080p60",
        }
    }

    pub fn from_wire(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.as_str() == value)
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            VideoQualityMode::P720p30 => "720p · 30 fps",
            VideoQualityMode::P1080p30 => "1080p · 30 fps",
            VideoQualityMode::P1080p60 => "1080p · 60 fps",
        }
    }

    pub const fn width(self) -> i32 {
        match self {
            VideoQualityMode::P720p30 => 1_280,
            VideoQualityMode::P1080p30 | VideoQualityMode::P1080p60 => 1_920,
        }
    }

    pub const fn height(self) -> i32 {
        match self {
            VideoQualityMode::P720p30 => 720,
            VideoQualityMode::P1080p30 | VideoQualityMode::P1080p60 => 1_080,
        }
    }

    pub const fn frames_per_second(self) -> i32 {
        match self {
            VideoQualityMode::P720p30 | VideoQualityMode::P1080p30 => 30,
            VideoQualityMode::P1080p60 => 60,
        }
    }

    pub const fn target_bitrate_bps(self) -> i64 {
        match self {
            VideoQualityMode::P720p30 => 4_000_000,
            VideoQualityMode::P1080p30 => 8_000_000,
            VideoQualityMode::P1080p60 => 12_000_000,
        }
    }
}

/// Swift `VideoConfig` = 프리셋 + 코덱 + IDR 간격.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoConfig {
    pub mode: VideoQualityMode,
    pub codec: VideoCodec,
    pub keyframe_interval_seconds: i64,
}

impl VideoConfig {
    /// 720p30, H.264, IDR 2초.
    pub const DEFAULT: Self = Self {
        mode: VideoQualityMode::P720p30,
        codec: VideoCodec::H264,
        keyframe_interval_seconds: 2,
    };

    pub fn encoder_config(&self) -> VideoEncoderConfig {
        VideoEncoderConfig {
            width: self.mode.width(),
            height: self.mode.height(),
            frames_per_second: self.mode.frames_per_second(),
            target_bitrate_bps: self.mode.target_bitrate_bps(),
            keyframe_interval_seconds: self.keyframe_interval_seconds,
            codec: self.codec,
        }
    }
}

impl Default for VideoConfig {
    fn default() -> Self {
        Self::DEFAULT
    }
}
