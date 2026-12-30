//! 화면 캡처의 프레임워크에 묶이지 않은 규칙 — Swift
//! `Sources/BeamLinkCapture/ScreenCaptureEngine.swift` 와 Host 의 캡처 시작 실패 처리
//! (`main.swift:3736-3763`).
//!
//! 실제 ScreenCaptureKit·CoreGraphics 호출은 `macos::capture` 에만 있고, 이 모듈의 규칙
//! (설정 clamp·디스플레이 선택·frameID·폴백 판정·타임스탬프·합성 배치·오류 문구)으로 동작을
//! 정한다. 시험은 이 모듈만 부른다 — 화면 기록 권한 프롬프트·실제 캡처는 일어나지 않는다.

use std::time::Duration;

use beamlink_media::{MediaError, VideoEncoderConfig};
use beamlink_protocol::ErrorCode;

use crate::geometry::Rect;
use crate::monitors::DisplaySelection;
use crate::seams::CaptureStartError;

/// `kCVPixelFormatType_32BGRA`(`'BGRA'`) — SCK 출력·폴백 화소 버퍼 형식
/// (`ScreenCaptureEngine.swift:137,327`).
pub const BGRA_PIXEL_FORMAT: u32 = 0x4247_5241;
/// SCK `queueDepth` 기본값(`ScreenCaptureEngine.swift:33,42`).
pub const DEFAULT_QUEUE_DEPTH: i64 = 3;
/// 60fps 를 넘는 캡처의 `queueDepth`(120fps 에서 약 40ms 분량).
pub const HIGH_FPS_QUEUE_DEPTH: i64 = 5;
/// 폴백 타이머 첫 발화(`ScreenCaptureEngine.swift:198`).
pub const FALLBACK_FIRST_FIRE: Duration = Duration::from_millis(300);
/// 마지막 SCK 프레임 뒤 이만큼 조용해야 폴백 프레임을 낸다(`ScreenCaptureEngine.swift:224`).
pub const FALLBACK_SILENCE: Duration = Duration::from_millis(300);
/// 폴백 타이머 간격의 하한 fps(`ScreenCaptureEngine.swift:196`).
pub const FALLBACK_MAX_FPS: f64 = 120.0;

/// 화면 기록 권한 거부 문구(`main.swift:3754`).
pub const PERMISSION_DENIED_MESSAGE: &str = "Mac Screen Recording permission is required. Enable it in System Settings > Privacy & Security > Screen & System Audio Recording, then restart BeamLink.";
/// 캡처할 디스플레이 없음(`main.swift:3756`).
pub const NO_DISPLAY_MESSAGE: &str = "No Mac display is available for capture.";
/// 이미 캡처 중(`main.swift:3758`).
pub const ALREADY_RUNNING_MESSAGE: &str = "Screen capture is already running.";

/// Swift `ScreenCaptureEngineError`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureEngineError {
    ScreenRecordingPermissionDenied,
    NoDisplayAvailable,
    AlreadyRunning,
}

impl CaptureEngineError {
    /// 폰에 보낼 fatal ERROR 의 문구·코드(`main.swift:3736-3763`). 코드는 권한 거부일 때만.
    pub fn start_error(self) -> CaptureStartError {
        match self {
            Self::ScreenRecordingPermissionDenied => CaptureStartError {
                message: PERMISSION_DENIED_MESSAGE.into(),
                code: Some(ErrorCode::ScreenRecordingPermissionDenied),
            },
            Self::NoDisplayAvailable => CaptureStartError {
                message: NO_DISPLAY_MESSAGE.into(),
                code: None,
            },
            Self::AlreadyRunning => CaptureStartError {
                message: ALREADY_RUNNING_MESSAGE.into(),
                code: None,
            },
        }
    }
}

/*
 * 변경 전 정책 - Swift 는 캡처 엔진 밖의 시작 오류(인코더 생성 실패 등)를
 *   `error.localizedDescription` 으로 폰에 보냈다. `BeamLinkMediaError` 는 LocalizedError 가
 *   아니라 Foundation 이 만든 일반 문구("The operation couldn’t be completed. (…)")였다.
 * 변경 후 정책 - 오류 종류와 OSStatus 가 보이는 [`MediaError`] 문구를 보낸다(코드 없음, fatal
 *   은 같다).
 * 변경 이유 - 폰은 code 로만 분기하고(권한 거부만 code 가 있다) 문구는 표시용이다. Foundation
 *   일반 문구는 원인을 알 수 없어 외부 계약으로 보지 않는다.
 * 영향 범위 - 인코더 생성 실패로 START_VIDEO 가 실패한 경우의 ERROR `message` 문자열.
 */
/// 인코더 생성 실패의 fatal ERROR.
pub fn media_start_error(error: &MediaError) -> CaptureStartError {
    CaptureStartError {
        message: error.to_string(),
        code: None,
    }
}

/// Swift `ScreenCaptureEngineConfiguration` — 값은 1 이상으로 clamp 한다(`:33-53`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureSettings {
    pub width: i64,
    pub height: i64,
    pub frames_per_second: i64,
    pub queue_depth: i64,
    pub selection: DisplaySelection,
}

impl CaptureSettings {
    pub fn new(
        width: i64,
        height: i64,
        frames_per_second: i64,
        queue_depth: i64,
        selection: DisplaySelection,
    ) -> Self {
        Self {
            width: width.max(1),
            height: height.max(1),
            frames_per_second: frames_per_second.max(1),
            queue_depth: queue_depth.max(1),
            selection,
        }
    }

    /*
     * 높은 프레임 수 캡처 대기열
     *
     * 변경 전 정책 - 캡처 대기열은 fps 와 관계없이 3장이었다.
     * 변경 후 정책 - 60fps 를 넘으면 [HIGH_FPS_QUEUE_DEPTH] 장. 60fps 이하는 그대로 3장.
     * 변경 이유 - 120fps 에서 3장은 약 25ms 분량이라 인코더가 잠깐만 밀려도 캡처 프레임이 빠진다(사용자 요청 2026-12-14).
     * 영향 범위 - 60fps 를 넘는 화면 연결의 SCK queueDepth 만.
     */
    /// Host 의 캡처 시작(`main.swift:1842-1847`): 인코더 설정의 크기·fps, fps 에 맞춘 queueDepth.
    pub fn for_encoder(config: &VideoEncoderConfig, selection: DisplaySelection) -> Self {
        let queue_depth = if config.frames_per_second > 60 {
            HIGH_FPS_QUEUE_DEPTH
        } else {
            DEFAULT_QUEUE_DEPTH
        };
        Self::new(
            i64::from(config.width),
            i64::from(config.height),
            i64::from(config.frames_per_second),
            queue_depth,
            selection,
        )
    }

    /// SCK `minimumFrameInterval` = `CMTime(value: 1, timescale: fps)` 의 `(value, timescale)`.
    pub fn minimum_frame_interval(&self) -> (i64, i32) {
        (1, i32::try_from(self.frames_per_second).unwrap_or(i32::MAX))
    }

    /// 폴백 타이머 간격 `max(1/fps, 1/120)` 초.
    pub fn fallback_interval(&self) -> Duration {
        Duration::from_secs_f64((1.0 / self.frames_per_second as f64).max(1.0 / FALLBACK_MAX_FPS))
    }
}

/// 시작할 캡처 방식(`ScreenCaptureEngine.swift:102-129`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureTarget {
    /// SCK 스트림 + 침묵 감시 폴백 타이머.
    Stream { display_id: u32 },
    /// 폴링 전용. `display_id` 가 `None` 이면 전체 합성(`.all`). `probe_all` 은 시작 시 첫
    /// 이미지 확인을 합성으로 하는지(Swift `startPollingOnlyFallback` 의 `selection` 인자).
    Polling {
        display_id: Option<u32>,
        probe_all: bool,
    },
}

/// SCK 가 준 디스플레이 목록(id)과 선택으로 캡처 방식을 고른다. 목록은 id 오름차순으로
/// 정렬해 쓴다. 목록이 비면 메인 디스플레이 폴링, `.all` 은 폴링 전용 합성, `.main` 은 정렬
/// 첫 디스플레이, `.single(id)` 는 그 id 가 없으면 정렬 첫 디스플레이.
pub fn choose_capture_target(
    shareable_display_ids: &[u32],
    selection: DisplaySelection,
    main_display_id: u32,
) -> CaptureTarget {
    let mut sorted = shareable_display_ids.to_vec();
    sorted.sort_unstable();
    let Some(&first) = sorted.first() else {
        return CaptureTarget::Polling {
            display_id: Some(main_display_id),
            probe_all: false,
        };
    };
    match selection {
        DisplaySelection::All => CaptureTarget::Polling {
            display_id: None,
            probe_all: true,
        },
        DisplaySelection::Main => CaptureTarget::Stream { display_id: first },
        DisplaySelection::Single(wanted) => CaptureTarget::Stream {
            display_id: if sorted.contains(&wanted) {
                wanted
            } else {
                first
            },
        },
    }
}

/// 폴백 프레임을 어디서 만드는지(`ScreenCaptureEngine.swift:227,260-265`): 설정 선택이 `.all`
/// 이면 합성, 아니면 그 디스플레이(없으면 메인).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FallbackSource {
    Composite,
    Display(u32),
}

pub fn fallback_source(
    selection: DisplaySelection,
    display_id: Option<u32>,
    main_display_id: u32,
) -> FallbackSource {
    if selection == DisplaySelection::All {
        FallbackSource::Composite
    } else {
        FallbackSource::Display(display_id.unwrap_or(main_display_id))
    }
}

/// 캡처 타임스탬프(µs): PTS 가 유효·유한·0 이상이면 `초 × 1e6`(버림), 아니면 벽시계
/// (`ScreenCaptureEngine.swift:248-253`).
pub fn timestamp_us(presentation_seconds: Option<f64>, wall_clock_us: u64) -> u64 {
    match presentation_seconds {
        Some(seconds) if seconds.is_finite() && seconds >= 0.0 => (seconds * 1_000_000.0) as u64,
        _ => wall_clock_us,
    }
}

/// 전체 모니터 합성 배치(`ScreenCaptureEngine.swift:285-319`): 각 디스플레이 bounds 의
/// 합집합이 캔버스, 크기는 올림·최소 1. 그리는 사각형은 원점 오프셋을 빼고 y 를 뒤집는다
/// (`y = frame.maxY - bounds.maxY`, CoreGraphics 의 아래가 원점인 좌표).
#[derive(Debug, Clone, PartialEq)]
pub struct CompositeLayout {
    pub width: usize,
    pub height: usize,
    pub draw_rects: Vec<Rect>,
}

pub fn composite_layout(display_bounds: &[Rect]) -> Option<CompositeLayout> {
    if display_bounds.is_empty() {
        return None;
    }
    let frame = display_bounds
        .iter()
        .fold(Rect::NULL, |partial, bounds| partial.union(bounds));
    let width = (frame.width.ceil() as i64).max(1) as usize;
    let height = (frame.height.ceil() as i64).max(1) as usize;
    let draw_rects = display_bounds
        .iter()
        .map(|bounds| Rect {
            x: bounds.min_x() - frame.min_x(),
            y: frame.max_y() - bounds.max_y(),
            width: bounds.width,
            height: bounds.height,
        })
        .collect();
    Some(CompositeLayout {
        width,
        height,
        draw_rects,
    })
}

/// 캡처 엔진 하나의 프레임 번호·스트림 식별·폴백 판정(Swift `ScreenCaptureEngine` 의 lock
/// 안 상태). 시각은 단조 시계 값이다.
#[derive(Debug, Clone, Default)]
pub struct CaptureState {
    /// 지금 프레임을 내는 SCK 스트림(구현이 붙인 식별 번호).
    stream: Option<u64>,
    fallback_only: bool,
    display_id: Option<u32>,
    last_stream_frame: Option<Duration>,
    next_frame_id: u64,
}

impl CaptureState {
    pub fn new() -> Self {
        Self::default()
    }

    /// 캡처가 돌고 있는가(Swift `isRunning` 은 스트림만 보지만, 폴링 전용도 돈다).
    pub fn is_active(&self) -> bool {
        self.stream.is_some() || self.fallback_only
    }

    pub fn display_id(&self) -> Option<u32> {
        self.display_id
    }

    /// SCK 스트림 시작 완료(`install(stream:)`): 프레임 번호는 1부터.
    pub fn install_stream(&mut self, stream: u64, display_id: u32) {
        self.stream = Some(stream);
        self.fallback_only = false;
        self.display_id = Some(display_id);
        self.last_stream_frame = None;
        self.next_frame_id = 1;
    }

    /// 폴링 전용 시작(`startPollingOnlyFallback`).
    pub fn install_polling(&mut self, display_id: Option<u32>) {
        self.stream = None;
        self.fallback_only = true;
        self.display_id = display_id;
        self.last_stream_frame = None;
        self.next_frame_id = 1;
    }

    /// SCK 프레임 하나. 지금 스트림의 것이면 frameID 를 매기고 마지막 프레임 시각을 남긴다.
    /// 다른(옛) 스트림의 늦은 콜백이면 `None`.
    pub fn stream_frame(&mut self, stream: u64, now: Duration) -> Option<u64> {
        if self.stream != Some(stream) {
            return None;
        }
        self.last_stream_frame = Some(now);
        Some(self.take_frame_id())
    }

    /// 폴백 타이머 발화: 돌고 있고 마지막 SCK 프레임 뒤 0.3초 이상 조용하면 true.
    pub fn fallback_due(&self, now: Duration) -> bool {
        self.is_active()
            && self
                .last_stream_frame
                .is_none_or(|last| now.saturating_sub(last) >= FALLBACK_SILENCE)
    }

    /// 폴백 이미지를 만든 뒤 frameID 를 받는다. 그사이 멈췄으면 `None`.
    pub fn fallback_frame_id(&mut self) -> Option<u64> {
        self.is_active().then(|| self.take_frame_id())
    }

    /// 정지(`takeActiveStream`): 상태를 비우고 떼어 낸 스트림을 돌려준다.
    pub fn stop(&mut self) -> Option<u64> {
        self.fallback_only = false;
        self.display_id = None;
        self.stream.take()
    }

    fn take_frame_id(&mut self) -> u64 {
        let id = self.next_frame_id;
        self.next_frame_id = self.next_frame_id.wrapping_add(1);
        id
    }
}
