//! VideoToolbox H.264/HEVC 인코더 — Swift
//! `Sources/BeamLinkMedia/VideoToolboxEncoder.swift` 를 옮긴 것.
//!
//! 바이트 규칙(Annex-B 변환·IDR 판정·상수)은 `beamlink_media::annex_b` 에 있고, 여기는
//! VTCompressionSession·CoreMedia·CoreVideo 호출만 한다. 인코더는
//! [`crate::EncodeExecutor`] 작업 안에서만 불린다(세션 코어의 encodeQueue 규칙).

use std::any::Any;
use std::ffi::{c_int, c_void};
use std::ptr::{self, NonNull};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use beamlink_media::annex_b::{
    self, ENCODE_TIMEOUT_SECONDS, access_unit_from_avcc, data_rate_limits, forces_keyframe,
    max_key_frame_interval, presentation_time,
};
use beamlink_media::{EncodedAccessUnit, MediaError, VideoCodec, VideoEncoderConfig};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType,
};
use objc2_core_media::{
    CMFormatDescription, CMSampleBuffer, CMTime,
    CMVideoFormatDescriptionGetH264ParameterSetAtIndex,
    CMVideoFormatDescriptionGetHEVCParameterSetAtIndex, kCMSampleAttachmentKey_NotSync,
    kCMTimeInvalid, kCMVideoCodecType_H264, kCMVideoCodecType_HEVC,
};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferCreate, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
    CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth,
    CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
    kCVPixelBufferCGBitmapContextCompatibilityKey, kCVPixelBufferCGImageCompatibilityKey,
    kCVPixelBufferIOSurfacePropertiesKey, kCVReturnSuccess,
};
use objc2_video_toolbox::{
    VTCompressionSession, VTCopyVideoEncoderList, VTEncodeInfoFlags, VTSessionSetProperty,
    kVTCompressionPropertyKey_AllowFrameReordering, kVTCompressionPropertyKey_AverageBitRate,
    kVTCompressionPropertyKey_DataRateLimits, kVTCompressionPropertyKey_ExpectedFrameRate,
    kVTCompressionPropertyKey_MaxKeyFrameInterval,
    kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration, kVTCompressionPropertyKey_ProfileLevel,
    kVTCompressionPropertyKey_RealTime, kVTEncodeFrameOptionKey_ForceKeyFrame,
    kVTProfileLevel_H264_ConstrainedBaseline_AutoLevel, kVTProfileLevel_H264_High_AutoLevel,
    kVTProfileLevel_HEVC_Main_AutoLevel, kVTVideoEncoderList_CodecType,
    kVTVideoEncoderList_IsHardwareAccelerated,
    kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder,
    kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder,
};

use crate::capture::{BGRA_PIXEL_FORMAT, media_start_error};
use crate::seams::{CaptureStartError, CapturedFrame, VideoEncoder, VideoEncoderFactory};

/// 캡처한 화면 한 장의 CVPixelBuffer — [`CapturedFrame::image`] 의 실제 내용.
pub struct MacPixelBuffer(CFRetained<CVPixelBuffer>);

// SAFETY: CVPixelBuffer 는 참조 계수가 원자적인 CF 객체다. 캡처 콜백 스레드가 만들어 넘긴 뒤
// 인코드 스레드가 읽기만 하고(VTCompressionSessionEncodeFrame 이 다시 retain 한다), 화소를
// 쓰는 곳은 만든 직후 넘기기 전의 한 스레드뿐이다.
unsafe impl Send for MacPixelBuffer {}
// SAFETY: 위와 같다 — 공유 중에는 화소를 쓰지 않는다.
unsafe impl Sync for MacPixelBuffer {}

impl MacPixelBuffer {
    /// 이미 retain 된 화소 버퍼를 감싼다.
    pub(crate) fn from_retained(buffer: CFRetained<CVPixelBuffer>) -> Self {
        Self(buffer)
    }

    pub(crate) fn buffer(&self) -> &CVPixelBuffer {
        &self.0
    }

    /// 폴백·시험용 BGRA 버퍼(`ScreenCaptureEngine.swift:321-335` 의 속성: CGImage·
    /// CGBitmapContext 호환, IOSurface). 내용은 0.
    pub fn create_bgra(width: usize, height: usize) -> Result<Self, MediaError> {
        // SAFETY: 정적 CF 키를 읽기만 한다.
        let (cg_image, bitmap, io_surface) = unsafe {
            (
                kCVPixelBufferCGImageCompatibilityKey,
                kCVPixelBufferCGBitmapContextCompatibilityKey,
                kCVPixelBufferIOSurfacePropertiesKey,
            )
        };
        let empty = CFDictionary::<CFString, CFType>::empty();
        let keys: [&CFString; 3] = [cg_image, bitmap, io_surface];
        let values: [&CFType; 3] = [CFBoolean::new(true), CFBoolean::new(true), &empty];
        let attributes = CFDictionary::<CFString, CFType>::from_slices(&keys, &values);
        let mut out: *mut CVPixelBuffer = ptr::null_mut();
        // SAFETY: 속성은 CFString→CFType 사전, 출력 포인터는 이 지역 변수다.
        let status = unsafe {
            CVPixelBufferCreate(
                None,
                width,
                height,
                BGRA_PIXEL_FORMAT,
                Some(attributes.as_opaque()),
                NonNull::from(&mut out),
            )
        };
        match NonNull::new(out) {
            // SAFETY: Create 규칙(+1) — CFRetained 가 한 번 놓는다.
            Some(buffer) if status == kCVReturnSuccess => {
                Ok(Self(unsafe { CFRetained::from_raw(buffer) }))
            }
            _ => Err(MediaError::PixelBufferCreationFailed(status)),
        }
    }

    pub fn width(&self) -> usize {
        CVPixelBufferGetWidth(&self.0)
    }

    pub fn height(&self) -> usize {
        CVPixelBufferGetHeight(&self.0)
    }

    pub fn pixel_format(&self) -> u32 {
        CVPixelBufferGetPixelFormatType(&self.0)
    }

    /// base address 를 잠그고 `(주소, bytesPerRow)` 로 `body` 를 부른다. 다른 스레드와 공유하기
    /// 전에만 쓴다(폴백 이미지 그리기·시험 채우기).
    pub(crate) fn with_base_address<R>(
        &self,
        body: impl FnOnce(*mut c_void, usize) -> R,
    ) -> Result<R, MediaError> {
        // SAFETY: 이 버퍼를 잠그고, 아래에서 같은 플래그로 푼다.
        let status = unsafe { CVPixelBufferLockBaseAddress(&self.0, CVPixelBufferLockFlags(0)) };
        if status != kCVReturnSuccess {
            return Err(MediaError::PixelBufferBaseAddressUnavailable);
        }
        let base = CVPixelBufferGetBaseAddress(&self.0);
        let result = if base.is_null() {
            Err(MediaError::PixelBufferBaseAddressUnavailable)
        } else {
            Ok(body(base, CVPixelBufferGetBytesPerRow(&self.0)))
        };
        // SAFETY: 위에서 잠근 것을 푼다.
        unsafe { CVPixelBufferUnlockBaseAddress(&self.0, CVPixelBufferLockFlags(0)) };
        result
    }

    /// 시험용: 모든 화소를 같은 BGRA 값으로 채운다.
    pub fn fill_bgra(&self, bgra: [u8; 4]) -> Result<(), MediaError> {
        let height = self.height();
        let width = self.width();
        self.with_base_address(|base, bytes_per_row| {
            for row in 0..height {
                // SAFETY: 잠근 버퍼의 한 줄(bytesPerRow ≥ width×4) 안에서만 쓴다.
                let line = unsafe {
                    std::slice::from_raw_parts_mut(
                        base.cast::<u8>().add(row * bytes_per_row),
                        width * 4,
                    )
                };
                for pixel in line.chunks_exact_mut(4) {
                    pixel.copy_from_slice(&bgra);
                }
            }
        })
    }

    /// [`CapturedFrame`] 의 화상으로.
    pub fn into_frame_image(self) -> crate::seams::FrameImage {
        Arc::new(self)
    }
}

/// 출력 콜백이 결과를 넣을 자리(Swift `EncodingRequest`).
struct EncodingRequest {
    frame_id: u64,
    timestamp_us: u64,
    codec: VideoCodec,
    result: Mutex<Option<Result<EncodedAccessUnit, MediaError>>>,
    done: Condvar,
}

impl EncodingRequest {
    fn complete(&self, result: Result<EncodedAccessUnit, MediaError>) {
        *self.result.lock().unwrap_or_else(PoisonError::into_inner) = Some(result);
        self.done.notify_all();
    }

    /// 최대 `timeout` 기다린다. 끝내 결과가 없으면 [`MediaError::EncodeTimedOut`].
    fn wait(&self, timeout: Duration) -> Result<EncodedAccessUnit, MediaError> {
        let guard = self.result.lock().unwrap_or_else(PoisonError::into_inner);
        let (mut guard, _) = self
            .done
            .wait_timeout_while(guard, timeout, |result| result.is_none())
            .unwrap_or_else(PoisonError::into_inner);
        guard.take().unwrap_or(Err(MediaError::EncodeTimedOut))
    }
}

/// VideoToolbox 출력 콜백. `source_frame_ref_con` 은 [`Arc::into_raw`] 한 요청이다 — 여기서
/// 그 참조를 되찾는다(Swift `takeRetainedValue`).
unsafe extern "C-unwind" fn output_callback(
    _output_ref_con: *mut c_void,
    source_frame_ref_con: *mut c_void,
    status: i32,
    _info_flags: VTEncodeInfoFlags,
    sample_buffer: *mut CMSampleBuffer,
) {
    if source_frame_ref_con.is_null() {
        return;
    }
    // SAFETY: encode() 가 Arc::into_raw 로 넘긴 참조 하나를 정확히 한 번 되찾는다.
    let request = unsafe { Arc::from_raw(source_frame_ref_con.cast::<EncodingRequest>()) };
    if status != 0 {
        request.complete(Err(MediaError::EncodeFailed(status)));
        return;
    }
    // SAFETY: 콜백 동안 유효한 샘플 버퍼(없을 수 있다).
    let Some(sample) = (unsafe { sample_buffer.as_ref() }) else {
        request.complete(Err(MediaError::SampleBufferUnavailable));
        return;
    };
    // SAFETY: 유효한 샘플 버퍼에 대한 읽기 전용 질의.
    if !unsafe { sample.data_is_ready() } {
        request.complete(Err(MediaError::SampleBufferUnavailable));
        return;
    }
    request.complete(access_unit(sample, &request));
}

/// 샘플 하나를 access unit 으로(`VideoToolboxEncoder.swift:192-230`).
fn access_unit(
    sample: &CMSampleBuffer,
    request: &EncodingRequest,
) -> Result<EncodedAccessUnit, MediaError> {
    let keyframe = is_keyframe(sample);
    let mut parameter_sets: Vec<Vec<u8>> = Vec::new();
    if keyframe {
        // SAFETY: 유효한 샘플 버퍼의 형식 설명(없을 수 있다).
        if let Some(format) = unsafe { sample.format_description() } {
            for index in 0..annex_b::parameter_set_count(request.codec) {
                parameter_sets.push(parameter_set(&format, index, request.codec)?);
            }
        }
    }
    // SAFETY: 유효한 샘플 버퍼의 블록 버퍼.
    let block = unsafe { sample.data_buffer() }.ok_or(MediaError::SampleBufferUnavailable)?;
    // SAFETY: 블록 버퍼 길이 질의.
    let length = unsafe { block.data_length() };
    let mut bytes = vec![0u8; length];
    if length > 0 {
        // SAFETY: `bytes` 는 `length` 바이트를 담는다.
        let status = unsafe {
            block.copy_data_bytes(0, length, NonNull::new_unchecked(bytes.as_mut_ptr().cast()))
        };
        if status != 0 {
            return Err(MediaError::SampleDataUnavailable(status));
        }
    }
    let sets: Vec<&[u8]> = parameter_sets.iter().map(Vec::as_slice).collect();
    access_unit_from_avcc(
        request.frame_id,
        request.timestamp_us,
        &sets,
        &bytes,
        keyframe,
        request.codec,
    )
}

fn parameter_set(
    format: &CMFormatDescription,
    index: usize,
    codec: VideoCodec,
) -> Result<Vec<u8>, MediaError> {
    let mut pointer: *const u8 = ptr::null();
    let mut size = 0usize;
    let mut count = 0usize;
    let mut header_length: c_int = 0;
    // SAFETY: 출력 포인터는 전부 이 지역 변수다. 받은 포인터는 형식 설명이 살아 있는 동안 유효하다.
    let status = unsafe {
        match codec {
            VideoCodec::H264 | VideoCodec::H264Baseline => {
                CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                    format,
                    index,
                    &mut pointer,
                    &mut size,
                    &mut count,
                    &mut header_length,
                )
            }
            VideoCodec::Hevc => CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(
                format,
                index,
                &mut pointer,
                &mut size,
                &mut count,
                &mut header_length,
            ),
        }
    };
    if status != 0 || pointer.is_null() || size == 0 {
        return Err(MediaError::SampleDataUnavailable(status));
    }
    // SAFETY: CoreMedia 가 준 `size` 바이트를 복사한다.
    Ok(unsafe { std::slice::from_raw_parts(pointer, size) }.to_vec())
}

/// 샘플 첨부의 NotSync 가 true 가 아니면 키프레임(첨부가 없으면 키프레임,
/// `VideoToolboxEncoder.swift:307-313`).
fn is_keyframe(sample: &CMSampleBuffer) -> bool {
    // SAFETY: 만들지 않고 있는 첨부만 읽는다.
    let Some(attachments) = (unsafe { sample.sample_attachments_array(false) }) else {
        return true;
    };
    // SAFETY: 첨부 배열 원소는 CFDictionary 다(CoreMedia 문서 계약). 타입은 아래에서 확인한다.
    let Some(first) = (unsafe { attachments.cast_unchecked::<CFType>() }).get(0) else {
        return true;
    };
    let Some(dictionary) = first.downcast_ref::<CFDictionary>() else {
        return true;
    };
    // SAFETY: 정적 키, 사전은 CFString 키를 쓴다.
    let not_sync = unsafe {
        let typed = dictionary.cast_unchecked::<CFString, CFType>();
        typed.get(kCMSampleAttachmentKey_NotSync)
    };
    !not_sync
        .and_then(|value| value.downcast_ref::<CFBoolean>().map(CFBoolean::as_bool))
        .unwrap_or(false)
}

/// 하드웨어 HEVC 인코더가 있나(`VideoToolboxEncoder.swift:48-57`).
pub fn is_hardware_hevc_supported() -> bool {
    let mut list: *const CFArray = ptr::null();
    // SAFETY: 옵션 없음, 출력은 이 지역 변수(Copy 규칙 +1).
    let status = unsafe { VTCopyVideoEncoderList(None, NonNull::from(&mut list)) };
    let Some(list) = NonNull::new(list.cast_mut()) else {
        return false;
    };
    // SAFETY: Copy 규칙(+1) — CFRetained 가 놓는다.
    let list = unsafe { CFRetained::from_raw(list) };
    if status != 0 {
        return false;
    }
    // SAFETY: 정적 키 읽기와 원소 타입 확인 뒤의 사전 조회.
    let (codec_key, hardware_key) = unsafe {
        (
            kVTVideoEncoderList_CodecType,
            kVTVideoEncoderList_IsHardwareAccelerated,
        )
    };
    let entries = unsafe { list.cast_unchecked::<CFType>() };
    entries.iter().any(|entry| {
        let Some(dictionary) = entry.downcast_ref::<CFDictionary>() else {
            return false;
        };
        // SAFETY: 인코더 목록 사전은 CFString 키를 쓴다.
        let typed = unsafe { dictionary.cast_unchecked::<CFString, CFType>() };
        let codec = typed
            .get(codec_key)
            .and_then(|value| value.downcast_ref::<CFNumber>().and_then(CFNumber::as_i64));
        let hardware = typed
            .get(hardware_key)
            .and_then(|value| value.downcast_ref::<CFBoolean>().map(CFBoolean::as_bool))
            .unwrap_or(false);
        codec == Some(i64::from(kCMVideoCodecType_HEVC)) && hardware
    })
}

/// VideoToolbox 인코더 하나(Swift `VideoToolboxEncoder`).
pub struct VideoToolboxEncoder {
    config: VideoEncoderConfig,
    active_codec: VideoCodec,
    active_target_bitrate_bps: i64,
    session: CFRetained<VTCompressionSession>,
}

// SAFETY: 세션은 인코드 실행 맥락(한 스레드)에서만 쓴다. VTCompressionSession 은 CF 객체라
// 참조 계수는 원자적이고, 출력 콜백은 요청 객체로만 결과를 넘긴다(인코더 상태를 만지지 않는다).
unsafe impl Send for VideoToolboxEncoder {}

impl VideoToolboxEncoder {
    /*
     * 변경 전 정책 - Swift 는 HEVC 요청 + 하드웨어 HEVC 가 있을 때 하드웨어 전용 세션을 만들고,
     *   실패하면 H.264 로 다시 만들었다. 실제 코덱(`activeCodec`)은 VIDEO_CONFIG 에 쓰이지
     *   않아 폰은 HEVC 라고 들었다(P-1).
     * 변경 후 정책 - 생성 순서·fallback 은 같다. 실제 코덱은 [`Self::active_codec`] 으로 알리고,
     *   세션 코어는 START 전에 [`VideoEncoderFactory::resolve_codec`] 로 하드웨어가 없는 HEVC
     *   요청을 H.264 로 바꿔 VIDEO_CONFIG 와 인코더가 같은 코덱을 쓴다.
     * 변경 이유 - 외부 계약이 아닌 결함은 재현하지 않는다.
     * 영향 범위 - 폰이 HEVC 를 요청하고 이 Mac 에 하드웨어 HEVC 가 없을 때의 VIDEO_CONFIG
     *   codec. 하드웨어가 있는데 세션 생성만 실패한 드문 경우는 남는다(README 미검증).
     */
    pub fn new(config: VideoEncoderConfig) -> Result<Self, MediaError> {
        if config.codec == VideoCodec::Hevc
            && is_hardware_hevc_supported()
            && let Ok(encoder) = Self::with_codec(config, VideoCodec::Hevc, true)
        {
            return Ok(encoder);
        }
        let h264 = match config.codec {
            VideoCodec::H264Baseline => VideoCodec::H264Baseline,
            VideoCodec::H264 | VideoCodec::Hevc => VideoCodec::H264,
        };
        Self::with_codec(config, h264, false)
    }

    fn with_codec(
        config: VideoEncoderConfig,
        codec: VideoCodec,
        require_hardware: bool,
    ) -> Result<Self, MediaError> {
        let session = create_session(&config, codec, require_hardware)?;
        let encoder = Self {
            config,
            active_codec: codec,
            active_target_bitrate_bps: config.target_bitrate_bps,
            session,
        };
        encoder.configure()?;
        // SAFETY: 유효한 세션. 반환값은 Swift 처럼 보지 않는다.
        unsafe { encoder.session.prepare_to_encode_frames() };
        Ok(encoder)
    }

    pub fn active_codec(&self) -> VideoCodec {
        self.active_codec
    }

    pub fn active_target_bitrate_bps(&self) -> i64 {
        self.active_target_bitrate_bps
    }

    fn configure(&self) -> Result<(), MediaError> {
        // SAFETY: 정적 VideoToolbox 키·값 읽기.
        let (real_time, reordering, profile, key_interval, key_duration, profile_value) = unsafe {
            (
                kVTCompressionPropertyKey_RealTime,
                kVTCompressionPropertyKey_AllowFrameReordering,
                kVTCompressionPropertyKey_ProfileLevel,
                kVTCompressionPropertyKey_MaxKeyFrameInterval,
                kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration,
                match self.active_codec {
                    VideoCodec::H264 => kVTProfileLevel_H264_High_AutoLevel,
                    VideoCodec::H264Baseline => kVTProfileLevel_H264_ConstrainedBaseline_AutoLevel,
                    VideoCodec::Hevc => kVTProfileLevel_HEVC_Main_AutoLevel,
                },
            )
        };
        self.set_property(real_time, CFBoolean::new(true), "RealTime")?;
        self.set_property(reordering, CFBoolean::new(false), "AllowFrameReordering")?;
        self.set_property(profile, profile_value, "ProfileLevel")?;
        /*
         * 높은 프레임 수 인코더 힌트
         *
         * 변경 전 정책 - ExpectedFrameRate 를 주지 않았다(인코더가 "모름"으로 둠).
         * 변경 후 정책 - 60fps 를 넘는 연결(폰 커스텀 120fps)이면 ExpectedFrameRate 를 그 값으로 알린다.
         *   인코더가 거절해도 연결은 계속한다(힌트일 뿐). 60fps 이하는 지금 그대로다.
         * 변경 이유 - RealTime 인코딩에서 하드웨어 인코더가 120fps 에 맞춰 미리 설정하도록(사용자 요청 2026-12-14).
         * 영향 범위 - 60fps 를 넘는 화면 연결의 인코더 세션 설정만.
         */
        if self.config.frames_per_second > 60 {
            // SAFETY: 정적 VideoToolbox 키 읽기.
            let expected = unsafe { kVTCompressionPropertyKey_ExpectedFrameRate };
            let _ = self.set_property(
                expected,
                &CFNumber::new_i64(i64::from(self.config.frames_per_second)),
                "ExpectedFrameRate",
            );
        }
        self.set_bitrate_properties(self.config.target_bitrate_bps)?;
        self.set_property(
            key_interval,
            &CFNumber::new_i64(max_key_frame_interval(&self.config)),
            "MaxKeyFrameInterval",
        )?;
        self.set_property(
            key_duration,
            &CFNumber::new_i64(self.config.keyframe_interval_seconds),
            "MaxKeyFrameIntervalDuration",
        )
    }

    /// `AverageBitRate` + 같은 목표의 `DataRateLimits`(`VideoToolboxEncoder.swift:147-148,161-165`).
    fn set_bitrate_properties(&self, bitrate_bps: i64) -> Result<(), MediaError> {
        // SAFETY: 정적 키 읽기.
        let (average, limits_key) = unsafe {
            (
                kVTCompressionPropertyKey_AverageBitRate,
                kVTCompressionPropertyKey_DataRateLimits,
            )
        };
        self.set_property(average, &CFNumber::new_i64(bitrate_bps), "AverageBitRate")?;
        let (bytes, seconds) = data_rate_limits(bitrate_bps);
        let limits =
            CFArray::from_retained_objects(&[CFNumber::new_f64(bytes), CFNumber::new_f64(seconds)]);
        self.set_property(limits_key, &limits, "DataRateLimits")
    }

    fn set_property(&self, key: &CFString, value: &CFType, name: &str) -> Result<(), MediaError> {
        // SAFETY: 유효한 세션·CF 키·값. 값 타입은 각 키의 VideoToolbox 문서 형식이다.
        let status = unsafe { VTSessionSetProperty(&self.session, key, Some(value)) };
        if status != 0 {
            return Err(MediaError::EncoderPropertyFailed(name.to_string(), status));
        }
        Ok(())
    }

    fn encode_buffer(
        &mut self,
        frame_id: u64,
        timestamp_us: u64,
        buffer: &CVPixelBuffer,
        force_keyframe: bool,
    ) -> Result<EncodedAccessUnit, MediaError> {
        let request = Arc::new(EncodingRequest {
            frame_id,
            timestamp_us,
            codec: self.active_codec,
            result: Mutex::new(None),
            done: Condvar::new(),
        });
        let ((pts_value, pts_scale), (duration_value, duration_scale)) =
            presentation_time(frame_id, self.config.frames_per_second);
        // SAFETY: CMTimeMake 는 순수 값 생성.
        let (pts, duration) = unsafe {
            (
                CMTime::new(pts_value, pts_scale),
                CMTime::new(duration_value, duration_scale),
            )
        };
        let force = forces_keyframe(frame_id, force_keyframe);
        // SAFETY: 정적 키 읽기.
        let force_key = unsafe { kVTEncodeFrameOptionKey_ForceKeyFrame };
        let properties = force.then(|| {
            CFDictionary::<CFString, CFBoolean>::from_slices(&[force_key], &[CFBoolean::new(true)])
        });
        let ref_con = Arc::into_raw(Arc::clone(&request))
            .cast_mut()
            .cast::<c_void>();
        let mut info_flags = VTEncodeInfoFlags(0);
        // SAFETY: 유효한 세션·화소 버퍼. `ref_con` 은 출력 콜백이 한 번 되찾는 Arc 참조다.
        let status = unsafe {
            self.session.encode_frame(
                buffer,
                pts,
                duration,
                properties.as_deref().map(CFDictionary::as_opaque),
                ref_con,
                &mut info_flags,
            )
        };
        if status != 0 {
            // 콜백이 오지 않는다 — 넘긴 참조를 여기서 놓는다(Swift `release()`).
            // SAFETY: 위에서 into_raw 한 참조 하나.
            drop(unsafe { Arc::from_raw(ref_con.cast::<EncodingRequest>()) });
            return Err(MediaError::EncodeFailed(status));
        }
        request.wait(Duration::from_secs(ENCODE_TIMEOUT_SECONDS))
    }
}

impl Drop for VideoToolboxEncoder {
    fn drop(&mut self) {
        // SAFETY: 유효한 세션을 한 번 무효화한다(Swift deinit).
        unsafe { self.session.invalidate() };
    }
}

fn create_session(
    config: &VideoEncoderConfig,
    codec: VideoCodec,
    require_hardware: bool,
) -> Result<CFRetained<VTCompressionSession>, MediaError> {
    let specification = require_hardware.then(|| {
        // SAFETY: 정적 키 읽기.
        let (enable, require) = unsafe {
            (
                kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder,
                kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder,
            )
        };
        CFDictionary::<CFString, CFBoolean>::from_slices(
            &[enable, require],
            &[CFBoolean::new(true), CFBoolean::new(true)],
        )
    });
    let codec_type = match codec {
        VideoCodec::H264 | VideoCodec::H264Baseline => kCMVideoCodecType_H264,
        VideoCodec::Hevc => kCMVideoCodecType_HEVC,
    };
    let mut out: *mut VTCompressionSession = ptr::null_mut();
    // SAFETY: 출력 포인터는 이 지역 변수, 콜백은 위의 `output_callback`(ref con 은 쓰지 않는다).
    let status = unsafe {
        VTCompressionSession::create(
            None,
            config.width,
            config.height,
            codec_type,
            specification.as_deref().map(CFDictionary::as_opaque),
            None,
            None,
            Some(output_callback),
            ptr::null_mut(),
            NonNull::from(&mut out),
        )
    };
    match NonNull::new(out) {
        // SAFETY: Create 규칙(+1).
        Some(session) if status == 0 => Ok(unsafe { CFRetained::from_raw(session) }),
        Some(session) => {
            // SAFETY: 실패했어도 받은 참조는 놓는다.
            drop(unsafe { CFRetained::from_raw(session) });
            Err(MediaError::EncoderCreationFailed(status))
        }
        None => Err(MediaError::EncoderCreationFailed(status)),
    }
}

/// 시험·진단용: 화소 버퍼 하나를 바로 인코딩한다.
pub fn encode_pixel_buffer(
    encoder: &mut VideoToolboxEncoder,
    frame_id: u64,
    timestamp_us: u64,
    buffer: &MacPixelBuffer,
    force_keyframe: bool,
) -> Result<EncodedAccessUnit, MediaError> {
    encoder.encode_buffer(frame_id, timestamp_us, buffer.buffer(), force_keyframe)
}

impl VideoEncoder for VideoToolboxEncoder {
    fn encode(
        &mut self,
        frame: &CapturedFrame,
        force_keyframe: bool,
    ) -> Result<EncodedAccessUnit, MediaError> {
        let image: &(dyn Any + Send + Sync) = frame.image.as_ref();
        let buffer = image
            .downcast_ref::<MacPixelBuffer>()
            .ok_or(MediaError::SampleBufferUnavailable)?;
        self.encode_buffer(
            frame.frame_id,
            frame.timestamp_us,
            buffer.buffer(),
            force_keyframe,
        )
    }

    /// 같은 값·0 이하는 무시, 아니면 `AverageBitRate`·`DataRateLimits` 를 함께
    /// (`VideoToolboxEncoder.swift:33-42`).
    fn update_target_bitrate(&mut self, bitrate_bps: i64) -> Result<(), MediaError> {
        if bitrate_bps <= 0 || bitrate_bps == self.active_target_bitrate_bps {
            return Ok(());
        }
        self.set_bitrate_properties(bitrate_bps)?;
        self.active_target_bitrate_bps = bitrate_bps;
        Ok(())
    }

    /// `CompleteFrames(.invalid)`(`VideoToolboxEncoder.swift:136-141`) — 남은 출력은 기대하지
    /// 않는다.
    fn finish(&mut self) {
        // SAFETY: 유효한 세션, 정적 `kCMTimeInvalid` 값.
        unsafe { self.session.complete_frames(kCMTimeInvalid) };
    }
}

/// 캡처 시작마다 [`VideoToolboxEncoder`] 를 만든다.
#[derive(Debug, Default, Clone, Copy)]
pub struct VideoToolboxEncoderFactory;

impl VideoEncoderFactory for VideoToolboxEncoderFactory {
    fn create(
        &mut self,
        config: &VideoEncoderConfig,
    ) -> Result<Box<dyn VideoEncoder>, CaptureStartError> {
        VideoToolboxEncoder::new(*config)
            .map(|encoder| Box::new(encoder) as Box<dyn VideoEncoder>)
            .map_err(|error| media_start_error(&error))
    }

    fn resolve_codec(&self, requested: VideoCodec) -> VideoCodec {
        if requested == VideoCodec::Hevc && !is_hardware_hevc_supported() {
            VideoCodec::H264
        } else {
            requested
        }
    }
}
