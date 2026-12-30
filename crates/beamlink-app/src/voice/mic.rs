//! 마이크 녹음: AVAudioEngine 입력 노드에 탭을 걸어 mono f32 를 모은다. 멈추면 16kHz 로 바꿔 돌려준다.
//!
//! 권한: Info.plist `NSMicrophoneUsageDescription` + 서명 권한 `com.apple.security.device.audio-input`. 처음 시작할 때
//! macOS 가 묻는다. 거절돼 있으면 탭에는 0 만 들어온다 — [`Recording::stop`] 이 그 경우를 알린다.

use std::ptr::NonNull;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use objc2::rc::Retained;
use objc2_avf_audio::{AVAudioEngine, AVAudioPCMBuffer, AVAudioTime};

/// 녹음 상한(10분) — 넘으면 더 모으지 않는다.
const MAX_SECONDS: f64 = 600.0;

struct Captured {
    samples: Vec<f32>,
    rate: f64,
    /// 0 이 아닌 표본을 한 번이라도 받았나(권한 거절 감지).
    heard: bool,
}

/// 진행 중인 녹음. AVAudioEngine 을 쥐므로 메인 스레드에 둔다.
pub struct Recording {
    engine: Retained<AVAudioEngine>,
    captured: Arc<Mutex<Captured>>,
    level: Arc<AtomicU32>,
}

/// 녹음을 멈춘 결과.
pub enum Stopped {
    /// 16kHz mono.
    Audio(Vec<f32>),
    /// 표본이 전부 0 — 마이크 권한이 없거나 입력 장치가 막혔다.
    NoInput,
}

/// 흘려보내기 녹음의 받는 곳: (mono 표본, 표본률). 오디오 스레드에서 불린다.
pub type PcmFn = std::sync::Arc<dyn Fn(&[f32], f64) + Send + Sync>;

impl Recording {
    /// 기본 입력 장치로 녹음을 시작한다(멈출 때 한꺼번에 받는다).
    pub fn start() -> Result<Self, String> {
        Self::start_with(None)
    }

    /// 흘려보내기: 표본을 모으지 않고 `on_pcm` 으로 바로 넘긴다(노트 실시간 전사).
    pub fn start_streaming(on_pcm: PcmFn) -> Result<Self, String> {
        Self::start_with(Some(on_pcm))
    }

    fn start_with(on_pcm: Option<PcmFn>) -> Result<Self, String> {
        // SAFETY: AVAudioEngine 생성·입력 노드 조회는 인자 없는 호출. 탭 블록은 엔진이 복사해 쥐고, 블록이 닿는
        // 공유 버퍼는 Arc 로 엔진보다 오래 산다.
        unsafe {
            let engine = AVAudioEngine::new();
            let input = engine.inputNode();
            let format = input.outputFormatForBus(0);
            let rate = format.sampleRate();
            let channels = format.channelCount().max(1) as usize;
            if rate <= 0.0 {
                return Err("no input device".into());
            }
            let captured = Arc::new(Mutex::new(Captured {
                samples: Vec::with_capacity((rate * 30.0) as usize),
                rate,
                heard: false,
            }));
            let level = Arc::new(AtomicU32::new(0));
            let (sink, meter) = (captured.clone(), level.clone());
            let block = block2::RcBlock::new(
                move |buffer: NonNull<AVAudioPCMBuffer>, _when: NonNull<AVAudioTime>| {
                    let buffer = buffer.as_ref();
                    let frames = buffer.frameLength() as usize;
                    let data = buffer.floatChannelData();
                    if data.is_null() || frames == 0 {
                        return;
                    }
                    // 입력 노드 형식은 채널별로 떨어진(deinterleaved) float32 — 채널 평균으로 mono.
                    let mut mono = vec![0.0f32; frames];
                    for c in 0..channels {
                        let channel = std::slice::from_raw_parts((*data.add(c)).as_ptr(), frames);
                        for (m, s) in mono.iter_mut().zip(channel) {
                            *m += s / channels as f32;
                        }
                    }
                    let rms = (mono.iter().map(|s| s * s).sum::<f32>() / frames as f32).sqrt();
                    meter.store(rms.to_bits(), Ordering::Relaxed);
                    if let Ok(mut c) = sink.lock() {
                        c.heard |= mono.iter().any(|s| *s != 0.0);
                        if on_pcm.is_none() && (c.samples.len() as f64) < c.rate * MAX_SECONDS {
                            c.samples.extend_from_slice(&mono);
                        }
                    }
                    if let Some(on_pcm) = &on_pcm {
                        on_pcm(&mono, rate);
                    }
                },
            );
            input.installTapOnBus_bufferSize_format_block(
                0,
                4096,
                Some(&format),
                block2::RcBlock::as_ptr(&block),
            );
            engine.prepare();
            if let Err(error) = engine.startAndReturnError() {
                input.removeTapOnBus(0);
                return Err(error.localizedDescription().to_string());
            }
            Ok(Self {
                engine,
                captured,
                level,
            })
        }
    }

    /// 지금 입력 크기(RMS, 대략 0.0~0.3).
    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }

    /// 녹음한 길이(초).
    pub fn seconds(&self) -> f64 {
        self.captured
            .lock()
            .map_or(0.0, |c| c.samples.len() as f64 / c.rate)
    }

    /// 멈추고 16kHz mono 로 돌려준다.
    pub fn stop(self) -> Stopped {
        self.halt();
        let Ok(captured) = self.captured.lock() else {
            return Stopped::NoInput;
        };
        if !captured.heard {
            return Stopped::NoInput;
        }
        Stopped::Audio(super::resample_to_16k(&captured.samples, captured.rate))
    }

    fn halt(&self) {
        // SAFETY: 시작할 때 건 탭을 떼고 엔진을 멈춘다(버스 0·인자 없는 호출, 두 번 불러도 무해).
        unsafe {
            self.engine.inputNode().removeTapOnBus(0);
            self.engine.stop();
        }
    }
}

/// 멈추지 않고 버려져도(녹음 중 창 닫힘) 마이크를 놓는다.
impl Drop for Recording {
    fn drop(&mut self) {
        self.halt();
    }
}
