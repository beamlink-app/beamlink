//! 오디오 캡처·AAC 인코딩·호스트 출력 mute 의 macOS 구현.
//!
//! - [`MacMuteDevice`]: CoreAudio HAL(`AudioObjectGetPropertyData` 등) 자체 FFI — Swift
//!   `SystemAudioMute.swift`.
//! - [`AacEncoder`]: AudioToolbox `AudioConverter` 자체 FFI — Swift `OpusEncoder.swift` 의
//!   `AVAudioConverter` 경로(AVAudioConverter 는 AudioConverter 위의 래퍼라 같은 변환기를
//!   직접 쓴다. objc2-av-foundation 은 새 crate 라 쓰지 않는다).
//! - [`ScreenCaptureKitAudio`]: SCK 오디오 탭 — Swift `AudioCaptureEngine.swift`.
//! - [`MacAudioBackend`]: 위 셋을 [`AudioBackend`] 로 묶는다.
//!
//! 캡처·mute 는 실제 실행(`ServiceMode::Mac`)에서만 만든다 — 시험은 부르지 않는다(화면 기록
//! 권한 프롬프트·출력 장치 변경 없음). 인코더는 합성 PCM 으로 시험한다.

use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use block2::RcBlock;
use dispatch2::{DispatchQoS, DispatchQueue, DispatchQueueAttr, DispatchRetained};
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AllocAnyThread, DefinedClass, define_class, msg_send};
use objc2_core_foundation::CFRetained;
use objc2_core_media::{CMSampleBuffer, CMTimeFlags};
use objc2_foundation::{NSArray, NSError};
use objc2_screen_capture_kit::{
    SCContentFilter, SCStream, SCStreamConfiguration, SCStreamOutput, SCStreamOutputType, SCWindow,
};

use beamlink_media::audio::{
    AAC_FRAMES_PER_PACKET, AAC_MIN_MAXIMUM_PACKET_SIZE, AAC_OUTPUT_PACKET_CAPACITY,
    AUDIO_CAPTURE_QUEUE_DEPTH, AUDIO_CAPTURE_VIDEO_SIZE, AudioCaptureConfig,
    AudioPacketDescription, effective_audio_encoder_config, split_audio_packets,
};
use beamlink_media::{EncodedAudioPacket, MediaError};

use super::capture::{MainThreadFree, STOP_WAIT_LIMIT, shareable_content, wait_for, wall_clock_us};
use super::cg;
use crate::audio::{
    AudioBackend, AudioCaptureSession, AudioEncoder, AudioMuteDevice, AudioSampleSink,
    CapturedAudioSample, mute_output, restore_output,
};
use crate::capture::timestamp_us;
use crate::config::AudioEncoderConfig;

type OsStatus = i32;

const fn four_cc(code: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*code)
}

// ---------------------------------------------------------------- CoreAudio HAL

#[repr(C)]
struct AudioObjectPropertyAddress {
    selector: u32,
    scope: u32,
    element: u32,
}

const SYSTEM_OBJECT: u32 = 1;
const HARDWARE_DEFAULT_OUTPUT_DEVICE: u32 = four_cc(b"dOut");
const SCOPE_GLOBAL: u32 = four_cc(b"glob");
const SCOPE_OUTPUT: u32 = four_cc(b"outp");
const DEVICE_MUTE: u32 = four_cc(b"mute");
/// `kAudioObjectPropertyElementMain`(= 옛 `…Master`, 둘 다 0). 최소 macOS 14 라
/// `SystemAudioMute.swift:90-95` 의 분기는 필요 없다.
const ELEMENT_MAIN: u32 = 0;

#[link(name = "CoreAudio", kind = "framework")]
unsafe extern "C" {
    fn AudioObjectHasProperty(object: u32, address: *const AudioObjectPropertyAddress) -> u8;
    fn AudioObjectGetPropertyData(
        object: u32,
        address: *const AudioObjectPropertyAddress,
        qualifier_size: u32,
        qualifier: *const c_void,
        io_size: *mut u32,
        out_data: *mut c_void,
    ) -> OsStatus;
    fn AudioObjectSetPropertyData(
        object: u32,
        address: *const AudioObjectPropertyAddress,
        qualifier_size: u32,
        qualifier: *const c_void,
        data_size: u32,
        data: *const c_void,
    ) -> OsStatus;
}

const fn mute_address() -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        selector: DEVICE_MUTE,
        scope: SCOPE_OUTPUT,
        element: ELEMENT_MAIN,
    }
}

/// [`AudioMuteDevice`] 의 CoreAudio HAL 구현. 실제 기본 출력 장치를 바꾸므로 시험은 쓰지
/// 않는다.
#[derive(Debug, Default, Clone, Copy)]
pub struct MacMuteDevice;

impl AudioMuteDevice for MacMuteDevice {
    fn default_output_device(&self) -> Option<u32> {
        let address = AudioObjectPropertyAddress {
            selector: HARDWARE_DEFAULT_OUTPUT_DEVICE,
            scope: SCOPE_GLOBAL,
            element: ELEMENT_MAIN,
        };
        let mut device: u32 = 0;
        let mut size = size_of::<u32>() as u32;
        // SAFETY: 시스템 객체의 u32 속성을 u32 칸에 읽는다.
        let status = unsafe {
            AudioObjectGetPropertyData(
                SYSTEM_OBJECT,
                &address,
                0,
                ptr::null(),
                &mut size,
                (&raw mut device).cast(),
            )
        };
        (status == 0).then_some(device)
    }

    fn has_mute_property(&self, device: u32) -> bool {
        let address = mute_address();
        // SAFETY: 주소 질의.
        unsafe { AudioObjectHasProperty(device, &address) != 0 }
    }

    fn read_mute(&self, device: u32) -> Option<bool> {
        let address = mute_address();
        let mut muted: u32 = 0;
        let mut size = size_of::<u32>() as u32;
        // SAFETY: 장치의 u32 속성을 u32 칸에 읽는다.
        let status = unsafe {
            AudioObjectGetPropertyData(
                device,
                &address,
                0,
                ptr::null(),
                &mut size,
                (&raw mut muted).cast(),
            )
        };
        (status == 0).then_some(muted != 0)
    }

    fn set_mute(&self, device: u32, muted: bool) {
        let address = mute_address();
        let value: u32 = u32::from(muted);
        // SAFETY: u32 값 쓰기. 실패(속성 없는 장치)는 무시한다(`SystemAudioMute.swift:70-78`).
        let _ = unsafe {
            AudioObjectSetPropertyData(
                device,
                &address,
                0,
                ptr::null(),
                size_of::<u32>() as u32,
                (&raw const value).cast(),
            )
        };
    }
}

// ---------------------------------------------------------------- AudioToolbox

/// CoreAudio `AudioStreamBasicDescription`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AudioStreamBasicDescription {
    pub sample_rate: f64,
    pub format_id: u32,
    pub format_flags: u32,
    pub bytes_per_packet: u32,
    pub frames_per_packet: u32,
    pub bytes_per_frame: u32,
    pub channels_per_frame: u32,
    pub bits_per_channel: u32,
    pub reserved: u32,
}

pub const FORMAT_LINEAR_PCM: u32 = four_cc(b"lpcm");
pub const FORMAT_MPEG4_AAC: u32 = four_cc(b"aac ");
pub const FORMAT_FLAG_IS_FLOAT: u32 = 1 << 0;
pub const FORMAT_FLAG_IS_PACKED: u32 = 1 << 3;
pub const FORMAT_FLAG_IS_NON_INTERLEAVED: u32 = 1 << 5;

impl AudioStreamBasicDescription {
    /// Float32 비인터리브 PCM(ScreenCaptureKit 오디오 탭이 주는 모양과 같은 꼴, 합성 시험용).
    pub fn float32_non_interleaved(sample_rate: f64, channels: u32) -> Self {
        Self {
            sample_rate,
            format_id: FORMAT_LINEAR_PCM,
            format_flags: FORMAT_FLAG_IS_FLOAT
                | FORMAT_FLAG_IS_PACKED
                | FORMAT_FLAG_IS_NON_INTERLEAVED,
            bytes_per_packet: 4,
            frames_per_packet: 1,
            bytes_per_frame: 4,
            channels_per_frame: channels,
            bits_per_channel: 32,
            reserved: 0,
        }
    }

    fn is_non_interleaved(&self) -> bool {
        self.format_flags & FORMAT_FLAG_IS_NON_INTERLEAVED != 0
    }

    /// PCM 버퍼 수: 비인터리브면 채널 수, 아니면 1(`AVAudioPCMBuffer` 와 같음).
    pub fn buffer_count(&self) -> usize {
        if self.is_non_interleaved() {
            self.channels_per_frame as usize
        } else {
            1
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AudioBuffer {
    number_channels: u32,
    data_byte_size: u32,
    data: *mut c_void,
}

/// `AudioBufferList`(가변 길이) 중 버퍼 2개까지 — 캡처 채널은 1~2 로 clamp 된다.
#[repr(C)]
struct AudioBufferList2 {
    number_buffers: u32,
    buffers: [AudioBuffer; 2],
}

const MAX_PCM_BUFFERS: usize = 2;

impl AudioBufferList2 {
    fn empty() -> Self {
        let buffer = AudioBuffer {
            number_channels: 0,
            data_byte_size: 0,
            data: ptr::null_mut(),
        };
        Self {
            number_buffers: 0,
            buffers: [buffer; 2],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct AudioStreamPacketDescription {
    start_offset: i64,
    variable_frames_in_packet: u32,
    data_byte_size: u32,
}

type AudioConverterRef = *mut c_void;

type InputDataProc = unsafe extern "C" fn(
    converter: AudioConverterRef,
    io_number_data_packets: *mut u32,
    io_data: *mut AudioBufferList2,
    out_packet_descriptions: *mut *mut AudioStreamPacketDescription,
    user_data: *mut c_void,
) -> OsStatus;

const CONVERTER_ENCODE_BIT_RATE: u32 = four_cc(b"brat");
const CONVERTER_MAXIMUM_OUTPUT_PACKET_SIZE: u32 = four_cc(b"xops");
/// 입력 콜백이 "지금은 더 없음"을 알리는 자체 상태(`AVAudioConverterInputStatus.noDataNow`
/// 상당). 변환기는 이 값을 그대로 돌려주고, 이미 만든 패킷은 출력에 남는다.
const NO_DATA_NOW: OsStatus = four_cc(b"bnd!") as OsStatus;

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn AudioConverterNew(
        source: *const AudioStreamBasicDescription,
        destination: *const AudioStreamBasicDescription,
        out_converter: *mut AudioConverterRef,
    ) -> OsStatus;
    fn AudioConverterDispose(converter: AudioConverterRef) -> OsStatus;
    fn AudioConverterSetProperty(
        converter: AudioConverterRef,
        property: u32,
        size: u32,
        data: *const c_void,
    ) -> OsStatus;
    fn AudioConverterGetProperty(
        converter: AudioConverterRef,
        property: u32,
        io_size: *mut u32,
        out_data: *mut c_void,
    ) -> OsStatus;
    fn AudioConverterFillComplexBuffer(
        converter: AudioConverterRef,
        input_proc: InputDataProc,
        user_data: *mut c_void,
        io_output_packet_size: *mut u32,
        out_output_data: *mut AudioBufferList2,
        out_packet_descriptions: *mut AudioStreamPacketDescription,
    ) -> OsStatus;
}

#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {
    fn CMSampleBufferGetFormatDescription(sample: *const c_void) -> *const c_void;
    fn CMAudioFormatDescriptionGetStreamBasicDescription(
        description: *const c_void,
    ) -> *const AudioStreamBasicDescription;
    fn CMSampleBufferGetNumSamples(sample: *const c_void) -> isize;
    fn CMSampleBufferCopyPCMDataIntoAudioBufferList(
        sample: *const c_void,
        frame_offset: i32,
        num_frames: i32,
        buffer_list: *mut AudioBufferList2,
    ) -> OsStatus;
}

struct Converter {
    raw: AudioConverterRef,
    input: AudioStreamBasicDescription,
    maximum_packet_size: u32,
}

impl Drop for Converter {
    fn drop(&mut self) {
        // SAFETY: AudioConverterNew 가 만든 변환기, 한 번만 정리.
        unsafe { AudioConverterDispose(self.raw) };
    }
}

/// 입력 콜백 상태: 한 번 PCM 을 주고 그다음은 [`NO_DATA_NOW`](`OpusEncoder.swift:33-43`).
struct InputState {
    supplied: bool,
    buffers: *mut Vec<u8>,
    buffer_count: usize,
    channels_per_buffer: u32,
    frames: u32,
}

unsafe extern "C" fn supply_input(
    _converter: AudioConverterRef,
    io_number_data_packets: *mut u32,
    io_data: *mut AudioBufferList2,
    _out_packet_descriptions: *mut *mut AudioStreamPacketDescription,
    user_data: *mut c_void,
) -> OsStatus {
    // SAFETY: user_data 는 FillComplexBuffer 동안 살아 있는 InputState, io_* 는 변환기 소유.
    unsafe {
        let state = &mut *user_data.cast::<InputState>();
        if state.supplied {
            *io_number_data_packets = 0;
            return NO_DATA_NOW;
        }
        state.supplied = true;
        let list = &mut *io_data;
        let count = (list.number_buffers as usize).min(state.buffer_count);
        let first = (&raw mut list.buffers).cast::<AudioBuffer>();
        for index in 0..count {
            let source = &mut *state.buffers.add(index);
            let target = &mut *first.add(index);
            target.number_channels = state.channels_per_buffer;
            target.data_byte_size = source.len() as u32;
            target.data = source.as_mut_ptr().cast();
        }
        *io_number_data_packets = state.frames;
        0
    }
}

/// AAC 인코더(Swift `OpusEncoder` — opus 요청도 aac).
pub struct AacEncoder {
    config: AudioEncoderConfig,
    converter: Option<Converter>,
    /// 직전 변환에 준 PCM. 변환기가 다음 변환까지 입력 포인터를 붙잡는 경우에 대비해 한 번 더
    /// 살려 둔다(방어, 실측 없음).
    previous_input: Vec<Vec<u8>>,
}

// SAFETY: 변환기는 이 값만 쓰고(작업 스레드 하나), 동시에 부르지 않는다.
unsafe impl Send for AacEncoder {}

impl AacEncoder {
    pub fn new(config: AudioEncoderConfig) -> Self {
        Self {
            config: effective_audio_encoder_config(config),
            converter: None,
            previous_input: Vec::new(),
        }
    }

    pub fn config(&self) -> AudioEncoderConfig {
        self.config
    }

    /// 출력 형식: AAC, 설정의 샘플레이트·채널(`OpusEncoder.swift:79-84`).
    pub fn output_format(&self) -> AudioStreamBasicDescription {
        AudioStreamBasicDescription {
            sample_rate: self.config.sample_rate,
            format_id: FORMAT_MPEG4_AAC,
            frames_per_packet: AAC_FRAMES_PER_PACKET as u32,
            channels_per_frame: self.config.channels,
            ..AudioStreamBasicDescription::default()
        }
    }

    /// 입력 형식이 바뀔 때만 변환기를 새로 만든다(`OpusEncoder.swift:76-95`).
    fn ensure_converter(
        &mut self,
        input: &AudioStreamBasicDescription,
    ) -> Result<&Converter, MediaError> {
        if self
            .converter
            .as_ref()
            .is_some_and(|converter| converter.input == *input)
        {
            return self
                .converter
                .as_ref()
                .ok_or(MediaError::AudioFormatUnavailable);
        }
        self.converter = None;
        let output = self.output_format();
        let mut raw: AudioConverterRef = ptr::null_mut();
        // SAFETY: 두 형식 설명과 출력 칸.
        let status = unsafe { AudioConverterNew(input, &output, &mut raw) };
        if status != 0 || raw.is_null() {
            return Err(MediaError::AudioFormatUnavailable);
        }
        let bitrate = self.config.bitrate_bps as u32;
        // SAFETY: u32 속성 쓰기. Swift `converter.bitRate = …` 처럼 실패는 무시한다.
        let _ = unsafe {
            AudioConverterSetProperty(
                raw,
                CONVERTER_ENCODE_BIT_RATE,
                size_of::<u32>() as u32,
                (&raw const bitrate).cast(),
            )
        };
        let mut maximum: u32 = 0;
        let mut size = size_of::<u32>() as u32;
        // SAFETY: u32 속성 읽기.
        let status = unsafe {
            AudioConverterGetProperty(
                raw,
                CONVERTER_MAXIMUM_OUTPUT_PACKET_SIZE,
                &mut size,
                (&raw mut maximum).cast(),
            )
        };
        if status != 0 {
            maximum = 0;
        }
        self.converter = Some(Converter {
            raw,
            input: *input,
            maximum_packet_size: maximum.max(AAC_MIN_MAXIMUM_PACKET_SIZE),
        });
        self.converter
            .as_ref()
            .ok_or(MediaError::AudioFormatUnavailable)
    }

    /// PCM 한 덩어리를 변환한다(`OpusEncoder.swift:23-51`). `buffers` 는 형식의 버퍼 수만큼,
    /// 각 `frames × bytes_per_frame` 바이트. 변환기가 1024 프레임이 모일 때까지 출력이
    /// 없을 수 있다(빈 목록).
    pub fn encode_pcm(
        &mut self,
        format: &AudioStreamBasicDescription,
        mut buffers: Vec<Vec<u8>>,
        frames: u32,
        packet_id: u64,
        timestamp_us: u64,
    ) -> Result<Vec<EncodedAudioPacket>, MediaError> {
        if buffers.len() != format.buffer_count() || buffers.len() > MAX_PCM_BUFFERS {
            return Err(MediaError::AudioFormatUnavailable);
        }
        let channels_per_buffer = if format.is_non_interleaved() {
            1
        } else {
            format.channels_per_frame
        };
        let (raw, maximum_packet_size) = {
            let converter = self.ensure_converter(format)?;
            (converter.raw, converter.maximum_packet_size)
        };
        let capacity = AAC_OUTPUT_PACKET_CAPACITY as usize * maximum_packet_size as usize;
        let mut output = vec![0u8; capacity];
        let mut descriptions =
            vec![AudioStreamPacketDescription::default(); AAC_OUTPUT_PACKET_CAPACITY as usize];
        let mut output_list = AudioBufferList2::empty();
        output_list.number_buffers = 1;
        output_list.buffers[0] = AudioBuffer {
            number_channels: self.config.channels,
            data_byte_size: capacity as u32,
            data: output.as_mut_ptr().cast(),
        };
        let mut state = InputState {
            supplied: false,
            buffers: buffers.as_mut_ptr(),
            buffer_count: buffers.len(),
            channels_per_buffer,
            frames,
        };
        let mut packets = AAC_OUTPUT_PACKET_CAPACITY;
        // SAFETY: 변환기·콜백 상태·출력 버퍼·설명 배열 모두 이 호출 동안 살아 있다.
        let status = unsafe {
            AudioConverterFillComplexBuffer(
                raw,
                supply_input,
                (&raw mut state).cast(),
                &mut packets,
                &mut output_list,
                descriptions.as_mut_ptr(),
            )
        };
        // 변환기가 붙잡았을 수 있는 입력을 다음 변환까지 살린다.
        self.previous_input = buffers;
        if status != 0 && status != NO_DATA_NOW {
            return Err(MediaError::AudioEncodeFailed(format!(
                "AAC encode failed ({status})"
            )));
        }
        let byte_length = (output_list.buffers[0].data_byte_size as usize).min(capacity);
        let descriptions: Vec<AudioPacketDescription> = descriptions
            .iter()
            .take(packets as usize)
            .map(|description| AudioPacketDescription {
                start_offset: description.start_offset,
                data_byte_size: description.data_byte_size,
            })
            .collect();
        Ok(split_audio_packets(
            &output[..byte_length],
            Some(&descriptions),
            packet_id,
            timestamp_us,
            &self.config,
        ))
    }
}

/// SCK 가 준 오디오 샘플(retain).
pub struct MacAudioSample(CFRetained<CMSampleBuffer>);

// SAFETY: CMSampleBuffer 는 CF 객체라 스레드 간에 넘겨도 되고, 여기서는 읽기만 한다.
unsafe impl Send for MacAudioSample {}

impl MacAudioSample {
    /// PCM 형식과 버퍼(`OpusEncoder.swift:102-124` `makePCMBuffer`).
    fn copy_pcm(&self) -> Result<(AudioStreamBasicDescription, Vec<Vec<u8>>, u32), MediaError> {
        let sample: *const c_void = (&raw const *self.0).cast();
        // SAFETY: 유효한 샘플 버퍼에 대한 질의. 형식 설명은 샘플이 사는 동안 유효하다.
        let format = unsafe {
            let description = CMSampleBufferGetFormatDescription(sample);
            if description.is_null() {
                return Err(MediaError::AudioFormatUnavailable);
            }
            let asbd = CMAudioFormatDescriptionGetStreamBasicDescription(description);
            if asbd.is_null() {
                return Err(MediaError::AudioFormatUnavailable);
            }
            *asbd
        };
        // SAFETY: 위와 같다.
        let frames = unsafe { CMSampleBufferGetNumSamples(sample) }.max(0) as u32;
        let count = format.buffer_count();
        if count == 0 || count > MAX_PCM_BUFFERS {
            return Err(MediaError::AudioFormatUnavailable);
        }
        let channels_per_buffer = if format.is_non_interleaved() {
            1
        } else {
            format.channels_per_frame
        };
        let bytes = frames as usize * format.bytes_per_frame as usize;
        let mut buffers = vec![vec![0u8; bytes]; count];
        let mut list = AudioBufferList2::empty();
        list.number_buffers = count as u32;
        for (index, buffer) in buffers.iter_mut().enumerate() {
            list.buffers[index] = AudioBuffer {
                number_channels: channels_per_buffer,
                data_byte_size: bytes as u32,
                data: buffer.as_mut_ptr().cast(),
            };
        }
        // SAFETY: 목록의 버퍼가 frames × bytes_per_frame 바이트씩 잡혀 있다.
        let status = unsafe {
            CMSampleBufferCopyPCMDataIntoAudioBufferList(sample, 0, frames as i32, &mut list)
        };
        if status != 0 {
            return Err(MediaError::AudioBufferCopyFailed(status));
        }
        Ok((format, buffers, frames))
    }
}

impl AudioEncoder for AacEncoder {
    fn encode(
        &mut self,
        sample: &CapturedAudioSample,
        packet_id: u64,
        timestamp_us: u64,
    ) -> Result<Vec<EncodedAudioPacket>, MediaError> {
        let sample = sample
            .buffer
            .downcast_ref::<MacAudioSample>()
            .ok_or(MediaError::AudioFormatUnavailable)?;
        let (format, buffers, frames) = sample.copy_pcm()?;
        self.encode_pcm(&format, buffers, frames, packet_id, timestamp_us)
    }
}

// ---------------------------------------------------------------- ScreenCaptureKit

/// 캡처 시작 실패 문구. Swift 는 `AudioCaptureEngineError`(LocalizedError 아님)의 Foundation
/// 일반 문구를 찍었다 — 종류가 보이는 문구로 바꿨다.
pub const AUDIO_PERMISSION_DENIED_MESSAGE: &str = "Screen recording permission denied.";
pub const AUDIO_NO_DISPLAY_MESSAGE: &str = "No display available for audio capture.";

/// 캡처한 샘플을 받는 곳(송출 파이프라인의 [`AudioSampleSink`] 또는 [`SystemAudioTap`] 의 콜백).
type SampleFn = Arc<dyn Fn(CapturedAudioSample) + Send + Sync>;

struct AudioInner {
    /// 지금 스트림 표식(0 = 없음). 콜백은 자기 표식이 현재일 때만 넘긴다.
    token: u64,
    next_token: u64,
    next_packet_id: u64,
    sink: Option<SampleFn>,
}

struct AudioShared {
    inner: Mutex<AudioInner>,
}

impl AudioShared {
    fn inner(&self) -> MutexGuard<'_, AudioInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

struct ActiveAudioStream {
    stream: Retained<SCStream>,
    _output: Retained<AudioOutput>,
}

/// [`AudioCaptureSession`] 의 ScreenCaptureKit 구현(`AudioCaptureEngine.swift`).
pub struct ScreenCaptureKitAudio {
    config: AudioCaptureConfig,
    shared: Arc<AudioShared>,
    queue: DispatchRetained<DispatchQueue>,
    stream: Option<MainThreadFree<ActiveAudioStream>>,
}

// SAFETY: 디스패치 큐는 스레드 안전, 스트림은 MainThreadFree 로 감쌌다.
unsafe impl Send for ScreenCaptureKitAudio {}

impl ScreenCaptureKitAudio {
    pub fn new(config: AudioCaptureConfig) -> Self {
        // Swift `DispatchQueue(label: "beamlink.audio-capture.samples", qos: .userInteractive)`.
        // QoS 는 큐 속성으로 생성 때 준다(활성 큐에 floor 를 걸면 libdispatch 가 멈춘다).
        let attr = DispatchQueueAttr::with_qos_class(
            DispatchQueueAttr::SERIAL,
            DispatchQoS::UserInteractive,
            0,
        );
        let queue = DispatchQueue::new("beamlink.audio-capture.samples", Some(&attr));
        Self {
            config,
            shared: Arc::new(AudioShared {
                inner: Mutex::new(AudioInner {
                    token: 0,
                    next_token: 0,
                    next_packet_id: 1,
                    sink: None,
                }),
            }),
            queue,
            stream: None,
        }
    }
}

fn ns_error_message(error: &NSError) -> String {
    error.localizedDescription().to_string()
}

impl AudioCaptureSession for ScreenCaptureKitAudio {
    /// `AudioCaptureEngine.start()`(`AudioCaptureEngine.swift:52-82`).
    fn start(&mut self, samples: AudioSampleSink) -> Result<(), String> {
        self.start_with(Arc::new(move |sample| samples.deliver(sample)))
    }

    fn stop(&mut self) {
        self.halt();
    }
}

impl ScreenCaptureKitAudio {
    /*
     * 샘플 받는 곳 일반화
     *
     * 변경 전 정책 - 캡처 샘플은 송출 파이프라인의 AudioSampleSink 로만 넘겼다.
     * 변경 후 정책 - 받는 곳을 함수로 받는다. 송출 파이프라인은 그 함수 안에서 전처럼 deliver 하고(동작 같음),
     *   노트 실시간 전사는 [`SystemAudioTap`] 으로 같은 캡처를 PCM 콜백으로 받는다.
     * 변경 이유 - 시스템 소리(회의·영상) 전사에 검증된 SCK 오디오 캡처(권한 확인·자기 앱 소리 제외·정지 대기)를
     *   그대로 쓴다.
     * 영향 범위 - 오디오 캡처 시작 경로. 송출 쪽 샘플 순서·packetID·표식 규칙은 그대로.
     */
    fn start_with(&mut self, samples: SampleFn) -> Result<(), String> {
        if self.stream.is_some() {
            return Err("Audio capture is already running.".into());
        }
        if !cg::ensure_screen_capture_access() {
            return Err(AUDIO_PERMISSION_DENIED_MESSAGE.into());
        }
        let content =
            shareable_content().ok_or_else(|| AUDIO_PERMISSION_DENIED_MESSAGE.to_string())?;
        // SAFETY: 유효한 공유 콘텐츠의 디스플레이 목록.
        let displays = unsafe { content.0.displays() };
        let display = displays
            .firstObject()
            .ok_or_else(|| AUDIO_NO_DISPLAY_MESSAGE.to_string())?;
        let token = {
            let mut inner = self.shared.inner();
            inner.next_token += 1;
            inner.next_token
        };
        // SAFETY: SCK 객체 생성과 설정 setter.
        let stream = unsafe {
            let filter = SCContentFilter::initWithDisplay_excludingWindows(
                SCContentFilter::alloc(),
                &display,
                &NSArray::<SCWindow>::new(),
            );
            let configuration = SCStreamConfiguration::new();
            configuration.setWidth(AUDIO_CAPTURE_VIDEO_SIZE);
            configuration.setHeight(AUDIO_CAPTURE_VIDEO_SIZE);
            configuration.setQueueDepth(AUDIO_CAPTURE_QUEUE_DEPTH);
            configuration.setCapturesAudio(true);
            configuration.setExcludesCurrentProcessAudio(true);
            configuration.setSampleRate(self.config.sample_rate as isize);
            configuration.setChannelCount(self.config.channels as isize);
            SCStream::initWithFilter_configuration_delegate(
                SCStream::alloc(),
                &filter,
                &configuration,
                None,
            )
        };
        let output = AudioOutput::new(Arc::downgrade(&self.shared), token);
        // SAFETY: 유효한 스트림·출력·큐.
        unsafe {
            stream.addStreamOutput_type_sampleHandlerQueue_error(
                ProtocolObject::from_ref(&*output),
                SCStreamOutputType::Audio,
                Some(&self.queue),
            )
        }
        .map_err(|error| ns_error_message(&error))?;

        // 시작 전에 표식·싱크를 둔다 — 시작 완료 전에 오는 샘플도 받는다(Swift 는
        // `install(stream:)` 이 시작 뒤라 그 사이 샘플을 버렸다, `AudioCaptureEngine.swift:80-81,94`).
        {
            let mut inner = self.shared.inner();
            inner.token = token;
            inner.next_packet_id = 1;
            inner.sink = Some(samples);
        }
        let (sender, receiver) = mpsc::channel();
        let sender = Mutex::new(sender);
        let handler = RcBlock::new(move |error: *mut NSError| {
            // SAFETY: SCK 가 넘긴 오류(없을 수 있다)를 retain 해 넘긴다.
            let error = unsafe { Retained::retain(error) }.map(MainThreadFree);
            let _ = sender
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .send(error);
        });
        // SAFETY: 유효한 스트림과 완료 블록.
        unsafe { stream.startCaptureWithCompletionHandler(Some(&handler)) };
        if let Some(Some(error)) = wait_for(&receiver) {
            let mut inner = self.shared.inner();
            inner.token = 0;
            inner.sink = None;
            return Err(ns_error_message(&error.0));
        }
        self.stream = Some(MainThreadFree(ActiveAudioStream {
            stream,
            _output: output,
        }));
        Ok(())
    }

    /// `AudioCaptureEngine.stop()`: 표식을 지워 늦은 콜백을 버리고 정지 완료를 기다린다
    /// (최대 [`STOP_WAIT_LIMIT`]).
    fn halt(&mut self) {
        {
            let mut inner = self.shared.inner();
            inner.token = 0;
            inner.sink = None;
        }
        let Some(active) = self.stream.take() else {
            return;
        };
        let (done, wait) = mpsc::channel::<()>();
        let done = Mutex::new(done);
        let handler = RcBlock::new(move |_error: *mut NSError| {
            let _ = done.lock().unwrap_or_else(PoisonError::into_inner).send(());
        });
        // SAFETY: 유효한 스트림과 완료 블록.
        unsafe {
            active
                .0
                .stream
                .stopCaptureWithCompletionHandler(Some(&handler))
        };
        let _ = wait.recv_timeout(STOP_WAIT_LIMIT);
    }
}

impl Drop for ScreenCaptureKitAudio {
    fn drop(&mut self) {
        self.halt();
    }
}

struct AudioOutputIvars {
    shared: std::sync::Weak<AudioShared>,
    token: u64,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "BeamLinkAudioCaptureOutput"]
    #[ivars = AudioOutputIvars]
    struct AudioOutput;

    unsafe impl NSObjectProtocol for AudioOutput {}

    unsafe impl SCStreamOutput for AudioOutput {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn stream_did_output_sample_buffer(
            &self,
            _stream: &SCStream,
            sample_buffer: &CMSampleBuffer,
            output_type: SCStreamOutputType,
        ) {
            self.handle_sample(sample_buffer, output_type);
        }
    }
);

impl AudioOutput {
    fn new(shared: std::sync::Weak<AudioShared>, token: u64) -> Retained<Self> {
        let this = Self::alloc().set_ivars(AudioOutputIvars { shared, token });
        // SAFETY: NSObject 의 init.
        unsafe { msg_send![super(this), init] }
    }

    /// `AudioCaptureEngine.swift:90-105`: 오디오 출력이고 데이터가 준비됐고 지금 스트림이면
    /// packetID(1부터)를 매기고 PTS µs(무효면 벽시계)로 넘긴다.
    fn handle_sample(&self, sample: &CMSampleBuffer, output_type: SCStreamOutputType) {
        if output_type != SCStreamOutputType::Audio {
            return;
        }
        // SAFETY: 콜백 동안 유효한 샘플 버퍼에 대한 읽기 질의.
        if !unsafe { sample.data_is_ready() } {
            return;
        }
        let Some(shared) = self.ivars().shared.upgrade() else {
            return;
        };
        let (packet_id, sink) = {
            let mut inner = shared.inner();
            if inner.token == 0 || inner.token != self.ivars().token {
                return;
            }
            let Some(sink) = inner.sink.clone() else {
                return;
            };
            let packet_id = inner.next_packet_id;
            inner.next_packet_id += 1;
            (packet_id, sink)
        };
        // SAFETY: 위와 같다.
        let pts = unsafe { sample.presentation_time_stamp() };
        let seconds = pts
            .flags
            .contains(CMTimeFlags::Valid)
            // SAFETY: CMTimeGetSeconds 는 값 계산.
            .then(|| unsafe { pts.seconds() });
        // SAFETY: 콜백이 준 유효한 CF 객체를 retain 한다.
        let retained = unsafe { CFRetained::retain(NonNull::from(sample)) };
        sink(CapturedAudioSample {
            packet_id,
            timestamp_us: timestamp_us(seconds, wall_clock_us()),
            buffer: Box::new(MacAudioSample(retained)),
        });
    }
}

// ---------------------------------------------------------------- backend

/// [`AudioBackend`] 의 macOS 구현.
#[derive(Debug, Default, Clone, Copy)]
pub struct MacAudioBackend;

impl AudioBackend for MacAudioBackend {
    fn make_capture(&self, config: AudioCaptureConfig) -> Box<dyn AudioCaptureSession> {
        Box::new(ScreenCaptureKitAudio::new(config))
    }

    fn make_encoder(&self, config: AudioEncoderConfig) -> Box<dyn AudioEncoder> {
        Box::new(AacEncoder::new(config))
    }

    fn mute_host_output(&self) -> Option<bool> {
        mute_output(&MacMuteDevice)
    }

    fn restore_host_output(&self, previous: Option<bool>) {
        restore_output(&MacMuteDevice, previous);
    }
}

// ---------------------------------------------------------------- system audio tap

/// 이 Mac 의 시스템 소리(다른 앱 출력)를 f32 mono 로 받는 탭 — 노트 실시간 전사용. BeamLink 자신의 소리는
/// 빠진다. 화면 기록 권한이 필요하다(송출과 같은 SCK 캡처). 버리면 멈춘다.
pub struct SystemAudioTap {
    /// 쥐고만 있다 — 버리면 `Drop` 이 캡처를 멈춘다.
    _capture: ScreenCaptureKitAudio,
}

impl SystemAudioTap {
    /// 시작한다. `on_pcm(표본, 표본률)` 은 SCK 오디오 큐에서 불린다(가볍게).
    pub fn start(on_pcm: impl Fn(&[f32], f64) + Send + Sync + 'static) -> Result<Self, String> {
        let mut audio = ScreenCaptureKitAudio::new(AudioCaptureConfig::new(48_000, 1));
        audio.start_with(Arc::new(move |sample: CapturedAudioSample| {
            let Some(mac) = sample.buffer.downcast_ref::<MacAudioSample>() else {
                return;
            };
            if let Ok((format, buffers, frames)) = mac.copy_pcm() {
                let mono = pcm_to_mono_f32(&format, &buffers, frames);
                if !mono.is_empty() {
                    on_pcm(&mono, format.sample_rate);
                }
            }
        }))?;
        Ok(Self { _capture: audio })
    }
}

/// PCM 버퍼(Float32 또는 Int16, 인터리브·비인터리브)를 채널 평균 mono f32 로. 모르는 형식이면 빈 값.
fn pcm_to_mono_f32(
    format: &AudioStreamBasicDescription,
    buffers: &[Vec<u8>],
    frames: u32,
) -> Vec<f32> {
    let frames = frames as usize;
    let channels = format.channels_per_frame.max(1) as usize;
    let float = format.format_flags & FORMAT_FLAG_IS_FLOAT != 0;
    let sample = |bytes: &[u8], i: usize| -> Option<f32> {
        match (float, format.bits_per_channel) {
            (true, 32) => bytes
                .get(i * 4..i * 4 + 4)
                .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])),
            (false, 16) => bytes
                .get(i * 2..i * 2 + 2)
                .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0),
            _ => None,
        }
    };
    let mut out = vec![0.0f32; frames];
    if format.is_non_interleaved() {
        let used = buffers.len().min(channels).max(1);
        for buffer in buffers.iter().take(used) {
            for (i, o) in out.iter_mut().enumerate() {
                let Some(s) = sample(buffer, i) else {
                    return Vec::new();
                };
                *o += s / used as f32;
            }
        }
    } else {
        let Some(buffer) = buffers.first() else {
            return Vec::new();
        };
        for (i, o) in out.iter_mut().enumerate() {
            for c in 0..channels {
                let Some(s) = sample(buffer, i * channels + c) else {
                    return Vec::new();
                };
                *o += s / channels as f32;
            }
        }
    }
    out
}

#[cfg(test)]
mod system_audio_tests {
    use super::*;

    #[test]
    fn float_non_interleaved_channels_are_averaged() {
        let format = AudioStreamBasicDescription::float32_non_interleaved(48_000.0, 2);
        let left: Vec<u8> = [0.5f32, -0.5]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        let right: Vec<u8> = [0.1f32, 0.3].iter().flat_map(|s| s.to_le_bytes()).collect();
        let mono = pcm_to_mono_f32(&format, &[left, right], 2);
        assert!(
            (mono[0] - 0.3).abs() < 1e-6 && (mono[1] + 0.1).abs() < 1e-6,
            "{mono:?}"
        );
    }

    #[test]
    fn int16_interleaved_and_unknown_formats() {
        let format = AudioStreamBasicDescription {
            sample_rate: 16_000.0,
            format_id: FORMAT_LINEAR_PCM,
            format_flags: FORMAT_FLAG_IS_PACKED,
            bytes_per_packet: 4,
            frames_per_packet: 1,
            bytes_per_frame: 4,
            channels_per_frame: 2,
            bits_per_channel: 16,
            reserved: 0,
        };
        let bytes: Vec<u8> = [16_384i16, 0, -16_384, -16_384]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        let mono = pcm_to_mono_f32(&format, &[bytes.clone()], 2);
        assert_eq!(mono, vec![0.25, -0.5]);
        // 짧은 버퍼·모르는 비트 수는 빈 값(잘못된 소리를 넘기지 않는다).
        assert!(pcm_to_mono_f32(&format, &[bytes[..4].to_vec()], 2).is_empty());
        let odd = AudioStreamBasicDescription {
            bits_per_channel: 24,
            ..format
        };
        assert!(pcm_to_mono_f32(&odd, &[bytes], 2).is_empty());
    }
}
