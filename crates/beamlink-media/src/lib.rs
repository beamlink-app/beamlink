//! BeamLink 미디어 값 타입 — Swift `Sources/BeamLinkMedia` 중 캡처·인코더(VideoToolbox·
//! AudioToolbox)에 묶이지 않은 순수 타입을 옮긴 것.
//!
//! - [`VideoEncoderConfig`]·[`AudioEncoderConfig`]·[`VideoCodec`]·[`VideoQualityMode`]·
//!   [`VideoConfig`]: 인코더 설정 값과 기본값(`BeamLinkMedia.swift`).
//! - [`FrameFlowWindow`]: FRAME_ACK 동시 전송 창.
//! - [`FrameFlowBitrate`]: 창 막힘 기반 인코더 bitrate.
//! - [`AdaptiveQualityLevel`]·[`NetworkQualityMonitor`]: 해상도 단계와 망 품질
//!   모니터.
//! - [`annex_b`]: VideoToolbox 인코더의 상수·출력 바이트 규칙.
//!
//! 시간은 전부 인자로 받는다. Swift 는 `Date` 를 받았고, 여기서는 Host 세션 코어의
//! 주입 시계(`beamlink-host` `Clock::now`)와 같은 단조 [`std::time::Duration`] 을
//! 받는다. RTT·평활값은 Swift 처럼 `f64` 초·ms 로 둔다.
#![forbid(unsafe_code)]

mod adaptive_quality;
pub mod annex_b;
pub mod audio;
mod config;
mod frame_flow_bitrate;
mod frame_flow_window;

pub use adaptive_quality::{AdaptiveQualityLevel, NetworkQualityDecision, NetworkQualityMonitor};
pub use config::{
    AudioCodec, AudioEncoderConfig, EncodedAccessUnit, EncodedAudioPacket, MediaError, VideoCodec,
    VideoConfig, VideoEncoderConfig, VideoQualityMode,
};
pub use frame_flow_bitrate::FrameFlowBitrate;
pub use frame_flow_window::FrameFlowWindow;

/// Swift `BeamLinkMediaModule.placeholder`.
pub const MODULE_NAME: &str = "BeamLinkMedia";

/// Swift `BeamLinkMediaModule.defaultCodec`(`VideoCodec.h264.displayName`).
pub const DEFAULT_CODEC_NAME: &str = VideoCodec::H264.display_name();
