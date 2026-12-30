//! 캡처 스모크 진단(Swift `CaptureSmokeTest.swift`, `main.swift:272-280`,
//! 디버그 빌드 전용 `--capture-smoke`).
//!
//! 결과 JSON 은 Swift `DiagnosticsLogger.encode`(`.sortedKeys`·`.withoutEscapingSlashes`)와
//! 바이트가 같다: 키는 `datagram_count`·`encoded_bytes`·`error_code`(없으면 생략)·
//! `frame_count`·`result`. `result` 는 `captured`·`no_frames`·`permission_denied`·`failed`·
//! `timed_out`.
//!
//! 흐름은 리스너와 같은 실제 영상 경로를 쓴다: 화면 기록 권한 preflight(요청 다이얼로그는
//! 띄우지 않는다) → [`FlowVideoPipeline`](주어진 캡처·인코더·인코드 실행기, 1280×720 30fps
//! 4 Mbps) 을 `duration` 동안 돌리고 → 정지 대기. 보낸 프레임마다 Swift packetizer 처럼
//! 1200바이트 조각 수를 센다. 캡처·인코더·대기·권한은 [`CaptureSmokeParts`] 로 주입한다 —
//! 시험은 가짜로 흐름만 확인한다.

use std::fmt::Write as _;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use beamlink_protocol::{DatagramFlags, ErrorCode, Uuid, VideoDatagram, VideoStreamFrame};
use beamlink_quic::TransportError;

use crate::clock::Clock;
use crate::config::VideoEncoderConfig;
use crate::encode::EncodeExecutor;
use crate::events::HostEvent;
use crate::seams::{
    HostEventSink, ScreenCapture, VideoEncoderFactory, VideoPipeline, VideoStreamSink,
};
use crate::video::FlowVideoPipeline;

/// Swift `BeamLinkCaptureModule.smokeFlag`.
pub const CAPTURE_SMOKE_FLAG: &str = "--capture-smoke";
/// Swift `CaptureSmokeRunner(frameLimit: 90)`.
pub const SMOKE_FRAME_LIMIT: usize = 90;
/// Swift `CaptureSmokePacketizer.maxPayloadBytes`.
pub const SMOKE_MAX_PAYLOAD_BYTES: usize = 1_200;
/// `--duration 0` 이면 3초(`main.swift:273`).
pub const SMOKE_DEFAULT_DURATION_SECONDS: u64 = 3;

/// 스모크 인코더 설정(`CaptureSmokeTest.swift:79`): 1280×720 30fps 4 Mbps, 기본 코덱.
pub fn smoke_encoder_config() -> VideoEncoderConfig {
    VideoEncoderConfig::default()
}

/// `--duration` 값으로 스모크 길이(초)를 고른다.
pub fn smoke_duration_seconds(duration_option: u64) -> u64 {
    if duration_option == 0 {
        SMOKE_DEFAULT_DURATION_SECONDS
    } else {
        duration_option
    }
}

/// 전체 대기 상한: `max(duration + 10, 10)` 초(`CaptureSmokeTest.swift:54`).
pub fn smoke_deadline(duration_seconds: u64) -> Duration {
    Duration::from_secs(duration_seconds.saturating_add(10).max(10))
}

/// Swift `CaptureSmokeResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureSmokeResult {
    pub datagram_count: i64,
    pub encoded_bytes: i64,
    pub error_code: Option<String>,
    pub frame_count: i64,
    pub result: String,
}

impl CaptureSmokeResult {
    fn empty(result: &str, error_code: Option<String>) -> Self {
        Self {
            datagram_count: 0,
            encoded_bytes: 0,
            error_code,
            frame_count: 0,
            result: result.into(),
        }
    }

    /// Swift `CaptureSmokeResult.permissionDenied`.
    pub fn permission_denied() -> Self {
        Self::empty(
            "permission_denied",
            Some(ErrorCode::ScreenRecordingPermissionDenied.as_str().into()),
        )
    }

    pub fn timed_out() -> Self {
        Self::empty("timed_out", None)
    }

    pub fn no_frames() -> Self {
        Self::empty("no_frames", None)
    }

    pub fn failed(error_code: impl Into<String>) -> Self {
        Self::empty("failed", Some(error_code.into()))
    }

    /// Swift `DiagnosticsLogger.encode(result)` 의 바이트.
    pub fn to_json(&self) -> String {
        let mut out = String::from("{");
        let _ = write!(out, "\"datagram_count\":{}", self.datagram_count);
        let _ = write!(out, ",\"encoded_bytes\":{}", self.encoded_bytes);
        if let Some(code) = &self.error_code {
            out.push_str(",\"error_code\":");
            write_json_string(code, &mut out);
        }
        let _ = write!(out, ",\"frame_count\":{}", self.frame_count);
        out.push_str(",\"result\":");
        write_json_string(&self.result, &mut out);
        out.push('}');
        out
    }
}

/// Swift `JSONEncoder`(`.withoutEscapingSlashes`) 문자열: `"`·`\`·`\b \f \n \r \t` 이름,
/// 그 밖의 C0 는 `\u00xx`(소문자), 나머지(`/`·DEL·U+2028 포함)는 그대로.
fn write_json_string(value: &str, out: &mut String) {
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Swift packetizer 의 조각 수: 1200바이트씩, 빈 프레임은 0.
pub fn smoke_datagram_count(payload_len: usize) -> usize {
    payload_len.div_ceil(SMOKE_MAX_PAYLOAD_BYTES)
}

/// Swift `CaptureSmokeFixture`(교차 플랫폼 datagram 고정값).
pub mod fixture {
    use super::*;

    pub const SESSION_ID: &str = "00112233-4455-6677-8899-AABBCCDDEEFF";
    pub const ANNEX_B_IDR: [u8; 24] = [
        0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0x00, 0x1f, 0xe5, 0x00, 0x00, 0x00, 0x01, 0x68, 0xce,
        0x3c, 0x80, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84, 0x21,
    ];

    pub fn datagram() -> VideoDatagram {
        let session = Uuid::parse_str(SESSION_ID).expect("고정 UUID");
        VideoDatagram::new(
            session,
            1,
            0,
            1,
            1_000,
            DatagramFlags::KEYFRAME
                | DatagramFlags::FRAME_START
                | DatagramFlags::FRAME_END
                | DatagramFlags::CONFIG,
            ANNEX_B_IDR.to_vec(),
        )
        .expect("고정 datagram")
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// Swift `CaptureSmokeFixture.text()`.
    pub fn text() -> String {
        [
            "session_id=00112233-4455-6677-8899-aabbccddeeff".to_string(),
            "frame_id=1".into(),
            "timestamp_us=1000".into(),
            "flags=15".into(),
            format!("annex_b_hex={}", hex(&ANNEX_B_IDR)),
            format!("datagram_hex={}", hex(&datagram().encode())),
        ]
        .join("\n")
            + "\n"
    }
}

/// 스모크 한 번의 재료.
pub struct CaptureSmokeParts {
    pub clock: Arc<dyn Clock>,
    pub executor: Arc<dyn EncodeExecutor>,
    pub capture: Box<dyn ScreenCapture>,
    pub encoders: Box<dyn VideoEncoderFactory>,
    /// 화면 기록 권한 preflight(다이얼로그 없음).
    pub preflight: Box<dyn FnOnce() -> bool + Send>,
    /// 캡처를 돌리는 동안 기다린다(실제는 `thread::sleep`).
    pub wait: Box<dyn FnOnce(Duration) + Send>,
}

/// 보낸 프레임을 세는 영상 스트림(첫 90장까지).
#[derive(Default)]
struct CountingStream {
    payload_lengths: Mutex<Vec<usize>>,
}

impl VideoStreamSink for CountingStream {
    fn open_video_stream(&self) -> Result<(), TransportError> {
        Ok(())
    }

    fn send_video_frame(&self, frame: &VideoStreamFrame) -> Result<(), TransportError> {
        let mut lengths = self
            .payload_lengths
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if lengths.len() < SMOKE_FRAME_LIMIT {
            lengths.push(frame.payload.len());
        }
        Ok(())
    }
}

struct DiscardEvents;

impl HostEventSink for DiscardEvents {
    fn emit(&mut self, _event: HostEvent) {}
}

/*
 * 변경 전 정책 - Swift 스모크는 캡처 엔진에서 프레임을 90장까지 모은 뒤 정지하고, 모은 프레임을
 *   전부 새 VideoToolbox 인코더로 차례로 인코딩해 1200바이트 datagram 으로 나눠 셌다
 *   (`frame_count` = 모은 프레임 수). 인코딩 실패는 `failed` + `String(describing: error)`.
 * 변경 후 정책 - 리스너와 같은 영상 경로(최신 1장 슬롯·전용 인코드 스레드)로 캡처하면서 바로
 *   인코딩하고, 보낸 프레임 중 첫 90장을 센다(`frame_count` = 보낸 프레임 수 — 인코딩 전에 새
 *   화면으로 바뀐 프레임은 빠진다). 시작 실패의 `error_code` 는 폰에 보내는 ERROR 문구.
 * 변경 이유 - 스모크의 목적(실제 캡처·인코딩 경로 확인)을 Rust 에 하나뿐인 실제 경로로 확인한다.
 *   별도 프레임 수집기를 두면 리스너 경로를 시험하지 않는다.
 * 영향 범위 - 디버그 빌드 `--capture-smoke` 의 `frame_count`·`datagram_count`·`encoded_bytes`
 *   값과 실패 문구. 결과 JSON 키·`result` 값·권한 거부 결과는 그대로다.
 */
/// 스모크를 한 번 돌린다(대기 상한은 부르는 쪽 — [`smoke_deadline`]).
pub fn run_capture_smoke(parts: CaptureSmokeParts, duration_seconds: u64) -> CaptureSmokeResult {
    if !(parts.preflight)() {
        return CaptureSmokeResult::permission_denied();
    }
    let stream = Arc::new(CountingStream::default());
    let mut pipeline = FlowVideoPipeline::new(
        parts.clock,
        stream.clone(),
        parts.executor,
        parts.capture,
        parts.encoders,
        Box::new(DiscardEvents),
    );
    let session = Uuid::from_u128(0x0011_2233_4455_6677_8899_aabb_ccdd_eeff);
    if let Err(error) = pipeline.start_capture(session, &smoke_encoder_config()) {
        return if error.code == Some(ErrorCode::ScreenRecordingPermissionDenied) {
            CaptureSmokeResult::permission_denied()
        } else {
            CaptureSmokeResult::failed(error.message)
        };
    }
    if duration_seconds > 0 {
        (parts.wait)(Duration::from_secs(duration_seconds));
    }
    let late_failure = pipeline.take_start_failure();
    pipeline.stop_capture_and_wait();
    if let Some((_, error)) = late_failure {
        return if error.code == Some(ErrorCode::ScreenRecordingPermissionDenied) {
            CaptureSmokeResult::permission_denied()
        } else {
            CaptureSmokeResult::failed(error.message)
        };
    }
    let lengths = stream
        .payload_lengths
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    if lengths.is_empty() {
        return CaptureSmokeResult::no_frames();
    }
    CaptureSmokeResult {
        datagram_count: lengths
            .iter()
            .map(|len| smoke_datagram_count(*len))
            .sum::<usize>() as i64,
        encoded_bytes: lengths.iter().sum::<usize>() as i64,
        error_code: None,
        frame_count: lengths.len() as i64,
        result: "captured".into(),
    }
}
