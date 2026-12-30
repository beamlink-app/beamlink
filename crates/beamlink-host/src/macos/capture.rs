//! ScreenCaptureKit 화면 캡처 + CoreGraphics 폴링 폴백 — Swift
//! `Sources/BeamLinkCapture/ScreenCaptureEngine.swift` 를 옮긴 것.
//!
//! 규칙(설정 clamp·디스플레이 선택·frameID·폴백 판정·타임스탬프·합성 배치·오류)은
//! [`crate::capture`] 에 있고, 여기는 SCK·CG 호출과 스레드만 다룬다. 이 구현은 실제 실행
//! (`ServiceMode::Mac`)에서만 만든다 — 시험은 부르지 않는다(화면 기록 권한 프롬프트 없음).

use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use block2::RcBlock;
use dispatch2::{DispatchQoS, DispatchQueue, DispatchQueueAttr, DispatchRetained};
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AllocAnyThread, DefinedClass, define_class, msg_send};
use objc2_core_media::{CMSampleBuffer, CMTime, CMTimeFlags};
use objc2_foundation::{NSArray, NSError};
use objc2_screen_capture_kit::{
    SCContentFilter, SCDisplay, SCShareableContent, SCStream, SCStreamConfiguration,
    SCStreamOutput, SCStreamOutputType, SCWindow,
};

use super::cg;
use super::encoder::MacPixelBuffer;
use crate::capture::{
    BGRA_PIXEL_FORMAT, CaptureEngineError, CaptureSettings, CaptureState, CaptureTarget,
    FALLBACK_FIRST_FIRE, FallbackSource, choose_capture_target, fallback_source, timestamp_us,
};
use crate::config::VideoEncoderConfig;
use crate::monitors::DisplaySelection;
use crate::seams::{CaptureStartError, CapturedFrame, ScreenCapture};
use crate::video::FrameSink;

/// 캡처 시작 때 지금 모니터 선택을 읽는다(Swift `displaySelection`).
pub type DisplaySelectionSource = Arc<dyn Fn() -> DisplaySelection + Send + Sync>;

/// 정지 완료를 기다리는 상한. 넘으면 기다림만 접는다(스트림 정지는 SCK 가 계속한다).
pub const STOP_WAIT_LIMIT: Duration = Duration::from_secs(5);

/// objc2 객체를 Mutex 안에 두기 위한 감싸개.
pub(super) struct MainThreadFree<T>(pub(super) T);

// SAFETY: SCStream·출력 객체는 SCK 가 어느 스레드에서든 부르는 객체다(Swift 도 폴 큐·Task·
// 샘플 큐에서 같은 객체를 썼다). 여기서는 잠금 아래에서 옮기고 부르기만 한다.
unsafe impl<T> Send for MainThreadFree<T> {}

struct ActiveStream {
    stream: Retained<SCStream>,
    /// 출력 객체는 스트림이 사는 동안 여기서도 잡아 둔다(Swift 는 엔진 자신이 출력이었다).
    _output: Retained<FrameOutput>,
}

struct EngineInner {
    state: CaptureState,
    /// 시작·정지마다 1씩. 비동기 시작과 폴백 스레드가 자기가 아직 현재인지 본다.
    generation: u64,
    starting: bool,
    settings: Option<CaptureSettings>,
    sink: Option<FrameSink>,
    stream: Option<MainThreadFree<ActiveStream>>,
    next_stream_token: u64,
}

struct EngineShared {
    inner: Mutex<EngineInner>,
    origin: Instant,
    queue: DispatchRetained<DispatchQueue>,
}

impl EngineShared {
    fn inner(&self) -> MutexGuard<'_, EngineInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn now(&self) -> Duration {
        self.origin.elapsed()
    }

    /// 시작이 늦게 실패했다 — 아직 이 세대면 파이프라인에 알린다.
    fn fail(&self, generation: u64, error: CaptureStartError) {
        let mut inner = self.inner();
        if inner.generation != generation {
            return;
        }
        inner.starting = false;
        if let Some(sink) = inner.sink.as_ref() {
            sink.start_failed(error);
        }
    }
}

pub(super) fn wall_clock_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_micros() as u64)
}

/// [`ScreenCapture`] 의 macOS 구현.
pub struct ScreenCaptureKitCapture {
    selection: DisplaySelectionSource,
    shared: Arc<EngineShared>,
}

impl ScreenCaptureKitCapture {
    pub fn new(selection: DisplaySelectionSource) -> Self {
        // Swift `DispatchQueue(label: "beamlink.screen-capture.frames", qos: .userInitiated)`.
        // QoS 는 큐 속성으로 생성 때 준다 — 이미 활성인 큐에 `set_qos_class_floor` 를 걸면
        // libdispatch 가 프로세스를 멈춘다(2026-12-01 VM 크래시 리포트, brk 1).
        let attr = DispatchQueueAttr::with_qos_class(
            DispatchQueueAttr::SERIAL,
            DispatchQoS::UserInitiated,
            0,
        );
        let queue = DispatchQueue::new("beamlink.screen-capture.frames", Some(&attr));
        Self {
            selection,
            shared: Arc::new(EngineShared {
                inner: Mutex::new(EngineInner {
                    state: CaptureState::new(),
                    generation: 0,
                    starting: false,
                    settings: None,
                    sink: None,
                    stream: None,
                    next_stream_token: 0,
                }),
                origin: Instant::now(),
                queue,
            }),
        }
    }

    /// 상태를 비우고 떼어 낸 스트림을 돌려준다(`takeActiveStream`).
    fn take_active(&self) -> Option<MainThreadFree<ActiveStream>> {
        let mut inner = self.shared.inner();
        inner.generation = inner.generation.wrapping_add(1);
        inner.starting = false;
        inner.state.stop();
        inner.sink = None;
        inner.settings = None;
        inner.stream.take()
    }
}

impl ScreenCapture for ScreenCaptureKitCapture {
    fn start(
        &mut self,
        config: &VideoEncoderConfig,
        frames: FrameSink,
    ) -> Result<(), CaptureStartError> {
        let settings = CaptureSettings::for_encoder(config, (self.selection)());
        let generation = {
            let mut inner = self.shared.inner();
            if inner.state.is_active() || inner.starting {
                return Err(CaptureEngineError::AlreadyRunning.start_error());
            }
            inner.generation = inner.generation.wrapping_add(1);
            inner.starting = true;
            inner.settings = Some(settings);
            inner.sink = Some(frames);
            inner.generation
        };
        // Swift 는 시작을 Task 로 돌렸다(`main.swift:1874-1887`) — 권한 질의·SCK 완료 대기가
        // 폴 루프를 막지 않게 전용 스레드에서 한다. 실패는 FrameSink::start_failed 로.
        let shared = Arc::clone(&self.shared);
        thread::Builder::new()
            .name("beamlink-capture-start".into())
            .spawn(move || {
                if let Err(error) = start_async(&shared, generation, settings) {
                    shared.fail(generation, error);
                }
            })
            .map(|_| ())
            .map_err(|error| CaptureStartError {
                message: error.to_string(),
                code: None,
            })
    }

    fn stop(&mut self) {
        if let Some(active) = self.take_active() {
            // SAFETY: 유효한 스트림, 완료 핸들러 없음.
            unsafe { active.0.stream.stopCaptureWithCompletionHandler(None) };
        }
    }

    fn stop_and_wait(&mut self) {
        let Some(active) = self.take_active() else {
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

/// SCK 콜백을 한 번 기다린다(Swift `await`).
pub(super) fn wait_for<T>(receiver: &mpsc::Receiver<T>) -> Option<T> {
    receiver.recv().ok()
}

/// 권한 → 공유 가능한 디스플레이 → 방식 선택 → 스트림 시작(`ScreenCaptureEngine.swift:84-145`).
fn start_async(
    shared: &Arc<EngineShared>,
    generation: u64,
    settings: CaptureSettings,
) -> Result<(), CaptureStartError> {
    if !cg::ensure_screen_capture_access() {
        return Err(CaptureEngineError::ScreenRecordingPermissionDenied.start_error());
    }
    let content = shareable_content()
        .ok_or_else(|| CaptureEngineError::ScreenRecordingPermissionDenied.start_error())?;
    // SAFETY: 유효한 공유 콘텐츠의 디스플레이 목록.
    let displays: Vec<Retained<SCDisplay>> = unsafe { content.0.displays() }.to_vec();
    // SAFETY: 디스플레이 id 질의.
    let ids: Vec<u32> = displays
        .iter()
        .map(|display| unsafe { display.displayID() })
        .collect();
    match choose_capture_target(&ids, settings.selection, cg::main_display_id()) {
        CaptureTarget::Polling {
            display_id,
            probe_all,
        } => start_polling(shared, generation, settings, display_id, probe_all),
        CaptureTarget::Stream { display_id } => {
            let display = displays
                .iter()
                // SAFETY: 디스플레이 id 질의.
                .find(|display| unsafe { display.displayID() } == display_id)
                .ok_or_else(|| CaptureEngineError::NoDisplayAvailable.start_error())?;
            start_stream(shared, generation, settings, display, display_id)
        }
    }
}

pub(super) fn shareable_content() -> Option<MainThreadFree<Retained<SCShareableContent>>> {
    let (sender, receiver) = mpsc::channel();
    let sender = Mutex::new(sender);
    let handler = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            // SAFETY: SCK 가 넘긴 객체(없을 수 있다)를 retain 해 넘긴다.
            let content = (error.is_null())
                .then(|| unsafe { Retained::retain(content) })
                .flatten()
                .map(MainThreadFree);
            let _ = sender
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .send(content);
        },
    );
    // SAFETY: 완료 블록은 위에서 만든 것. 창 목록 옵션은 Swift 값 그대로(false, true).
    unsafe {
        SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
            false, true, &handler,
        );
    }
    wait_for(&receiver).flatten()
}

fn start_polling(
    shared: &Arc<EngineShared>,
    generation: u64,
    settings: CaptureSettings,
    display_id: Option<u32>,
    probe_all: bool,
) -> Result<(), CaptureStartError> {
    let probe = if probe_all {
        cg::desktop_composite_image()
    } else {
        cg::display_image(display_id.unwrap_or_else(cg::main_display_id))
    };
    if probe.is_none() {
        return Err(CaptureEngineError::NoDisplayAvailable.start_error());
    }
    {
        let mut inner = shared.inner();
        if inner.generation != generation {
            return Ok(());
        }
        inner.starting = false;
        inner.state.install_polling(display_id);
    }
    spawn_fallback_timer(shared, generation, settings);
    Ok(())
}

fn start_stream(
    shared: &Arc<EngineShared>,
    generation: u64,
    settings: CaptureSettings,
    display: &SCDisplay,
    display_id: u32,
) -> Result<(), CaptureStartError> {
    let token = {
        let mut inner = shared.inner();
        inner.next_stream_token = inner.next_stream_token.wrapping_add(1);
        inner.next_stream_token
    };
    let (interval_value, interval_scale) = settings.minimum_frame_interval();
    // SAFETY: SCK 객체 생성과 설정 setter, CMTimeMake.
    let stream = unsafe {
        let filter = SCContentFilter::initWithDisplay_excludingWindows(
            SCContentFilter::alloc(),
            display,
            &NSArray::<SCWindow>::new(),
        );
        let configuration = SCStreamConfiguration::new();
        configuration.setWidth(settings.width as usize);
        configuration.setHeight(settings.height as usize);
        configuration.setMinimumFrameInterval(CMTime::new(interval_value, interval_scale));
        configuration.setQueueDepth(settings.queue_depth as isize);
        configuration.setCapturesAudio(false);
        configuration.setPixelFormat(BGRA_PIXEL_FORMAT);
        SCStream::initWithFilter_configuration_delegate(
            SCStream::alloc(),
            &filter,
            &configuration,
            None,
        )
    };
    let output = FrameOutput::new(Arc::downgrade(shared), token);
    // SAFETY: 유효한 스트림·출력·큐.
    unsafe {
        stream.addStreamOutput_type_sampleHandlerQueue_error(
            ProtocolObject::from_ref(&*output),
            SCStreamOutputType::Screen,
            Some(&shared.queue),
        )
    }
    .map_err(|error| ns_error_start_error(&error))?;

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
        return Err(ns_error_start_error(&error.0));
    }

    let mut inner = shared.inner();
    if inner.generation != generation {
        // 시작을 기다리는 동안 멈췄다 — 이 스트림을 남기지 않는다.
        drop(inner);
        // SAFETY: 유효한 스트림, 완료 핸들러 없음.
        unsafe { stream.stopCaptureWithCompletionHandler(None) };
        return Ok(());
    }
    inner.starting = false;
    inner.state.install_stream(token, display_id);
    inner.stream = Some(MainThreadFree(ActiveStream {
        stream,
        _output: output,
    }));
    drop(inner);
    spawn_fallback_timer(shared, generation, settings);
    Ok(())
}

/// SCK 오류(Swift 는 `localizedDescription` 을 보냈다, `main.swift:3761-3762`).
fn ns_error_start_error(error: &NSError) -> CaptureStartError {
    CaptureStartError {
        message: error.localizedDescription().to_string(),
        code: None,
    }
}

/// 침묵 감시 폴백 타이머(`ScreenCaptureEngine.swift:195-246`): 첫 발화 0.3초 뒤,
/// `max(1/fps, 1/120)` 마다. 세대가 바뀌면 끝난다.
fn spawn_fallback_timer(shared: &Arc<EngineShared>, generation: u64, settings: CaptureSettings) {
    let shared = Arc::downgrade(shared);
    let _ = thread::Builder::new()
        .name("beamlink-capture-fallback".into())
        .spawn(move || {
            thread::sleep(FALLBACK_FIRST_FIRE);
            let interval = settings.fallback_interval();
            loop {
                let Some(shared) = shared.upgrade() else {
                    return;
                };
                if !emit_fallback_frame(&shared, generation, settings) {
                    return;
                }
                drop(shared);
                thread::sleep(interval);
            }
        });
}

/// 폴백 프레임 하나. 세대가 지났으면 false(타이머 끝).
fn emit_fallback_frame(shared: &EngineShared, generation: u64, settings: CaptureSettings) -> bool {
    let source = {
        let inner = shared.inner();
        if inner.generation != generation {
            return false;
        }
        if !inner.state.fallback_due(shared.now()) {
            return true;
        }
        fallback_source(
            settings.selection,
            inner.state.display_id(),
            cg::main_display_id(),
        )
    };
    let image = match source {
        FallbackSource::Composite => cg::desktop_composite_image(),
        FallbackSource::Display(id) => cg::display_image(id),
    };
    let Some(image) = image else {
        return true;
    };
    let Some(buffer) = fallback_pixel_buffer(&image, &settings) else {
        return true;
    };
    let (frame_id, sink) = {
        let mut inner = shared.inner();
        if inner.generation != generation {
            return false;
        }
        let Some(frame_id) = inner.state.fallback_frame_id() else {
            return true;
        };
        (frame_id, inner.sink.clone())
    };
    if let Some(sink) = sink {
        sink.deliver(CapturedFrame {
            frame_id,
            timestamp_us: wall_clock_us(),
            image: buffer.into_frame_image(),
        });
    }
    true
}

/// CGImage 를 목표 크기 BGRA 화소 버퍼로(`ScreenCaptureEngine.swift:321-353`).
fn fallback_pixel_buffer(
    image: &cg::CgImage,
    settings: &CaptureSettings,
) -> Option<MacPixelBuffer> {
    let width = settings.width as usize;
    let height = settings.height as usize;
    let buffer = MacPixelBuffer::create_bgra(width, height).ok()?;
    let drawn = buffer
        .with_base_address(|base, bytes_per_row| {
            cg::draw_image_stretched(image, base, width, height, bytes_per_row)
        })
        .ok()?;
    drawn.then_some(buffer)
}

/// SCK 출력 객체의 상태.
struct OutputIvars {
    shared: Weak<EngineShared>,
    token: u64,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "BeamLinkScreenCaptureOutput"]
    #[ivars = OutputIvars]
    struct FrameOutput;

    unsafe impl NSObjectProtocol for FrameOutput {}

    unsafe impl SCStreamOutput for FrameOutput {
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

impl FrameOutput {
    fn new(shared: Weak<EngineShared>, token: u64) -> Retained<Self> {
        let this = Self::alloc().set_ivars(OutputIvars { shared, token });
        // SAFETY: NSObject 의 init.
        unsafe { msg_send![super(this), init] }
    }

    /// SCK 프레임(`ScreenCaptureEngine.swift:153-174`): 화면 출력이고 데이터가 준비됐고 화소
    /// 버퍼가 있을 때, 지금 스트림의 것이면 frameID 를 매겨 넘긴다.
    fn handle_sample(&self, sample: &CMSampleBuffer, output_type: SCStreamOutputType) {
        if output_type != SCStreamOutputType::Screen {
            return;
        }
        // SAFETY: 콜백 동안 유효한 샘플 버퍼에 대한 읽기 질의.
        if !unsafe { sample.data_is_ready() } {
            return;
        }
        // SAFETY: 위와 같다.
        let Some(image) = (unsafe { sample.image_buffer() }) else {
            return;
        };
        let Some(shared) = self.ivars().shared.upgrade() else {
            return;
        };
        let (frame_id, sink) = {
            let mut inner = shared.inner();
            let Some(frame_id) = inner.state.stream_frame(self.ivars().token, shared.now()) else {
                return;
            };
            (frame_id, inner.sink.clone())
        };
        // SAFETY: 위와 같다.
        let pts = unsafe { sample.presentation_time_stamp() };
        let seconds = pts
            .flags
            .contains(CMTimeFlags::Valid)
            // SAFETY: CMTimeGetSeconds 는 값 계산.
            .then(|| unsafe { pts.seconds() });
        if let Some(sink) = sink {
            sink.deliver(CapturedFrame {
                frame_id,
                timestamp_us: timestamp_us(seconds, wall_clock_us()),
                image: MacPixelBuffer::from_retained(image).into_frame_image(),
            });
        }
    }
}
