//! 세션 설정. 와이어에 노출되는 인코더 설정 값(`VideoEncoderConfig`·
//! `AudioEncoderConfig`·`VideoCodec`)은 W5 에서 `beamlink-media` 로 옮겼고, 기존 경로
//! (`beamlink_host::VideoEncoderConfig` 등)는 다시 내보내기로 유지한다.

use std::path::PathBuf;

pub use beamlink_media::{AudioCodec, AudioEncoderConfig, VideoCodec, VideoEncoderConfig};

/// Swift `CLIStreamingSession.init` 의 인자 중 세션 코어가 쓰는 것.
#[derive(Debug, Clone)]
pub struct HostSessionConfig {
    /// `--require-pairing-approval`: 인증 게이트와 Mac 승인 알럿을 켠다. 꺼져
    /// 있으면(도구·스모크용 CLI) 페어링은 자동 승인, 게이트 없음.
    pub require_pairing_approval: bool,
    /// `--expected-pin`: 비어 있지 않으면 PAIRING_REQUEST 지문과 정규화 비교.
    pub expected_pin: Option<String>,
    /// 신뢰 파일 경로. 기본은 [`crate::TrustedDeviceStore::default_path`]; 테스트는
    /// 임시 폴더만 쓴다.
    pub trust_store_path: PathBuf,
    /// PAIRING_RESPONSE 의 `device_name`(Swift `Host.current().localizedName`).
    /// 없거나 비면 응답이 검증에서 걸려 보내지 못한다(Swift 와 같음).
    pub host_name: Option<String>,
    /// VIDEO_CONFIG·PAIRING_RESPONSE 의 `wake_mac`(잠든 Mac 깨우기용 하드웨어 주소). 비면 키를 싣지 않는다.
    pub wake_macs: Vec<String>,
}
