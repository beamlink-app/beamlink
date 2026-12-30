//! 오디오 스트리밍 — Swift `CLIStreamingSession` 의
//! `startAudioStreaming`·`stopAudioStreaming`·`encodeAndSendAudio`(`main.swift:1896-2011`)와
//! `SystemAudioMute`(`SystemAudioMute.swift`)의 규칙.
//!
//! - [`AudioDatagramSender`]: 인코딩한 패킷의 datagram 송신과 통계(W5).
//! - [`AudioStreamingPipeline`]: [`AudioPipeline`] 의 실제 구현. 캡처·인코더·호스트 mute 는
//!   [`AudioBackend`] seam 뒤에 있다 — macOS 구현은 `macos::MacAudioBackend`
//!   (ScreenCaptureKit·AudioToolbox·CoreAudio HAL), 시험은 기록 fake.
//! - [`mute_output`]·[`restore_output`]: `SystemAudioMute` 의 mute·복원 규칙(장치는
//!   [`AudioMuteDevice`] seam).

use std::any::Any;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use beamlink_media::EncodedAudioPacket;
use beamlink_media::MediaError;
use beamlink_media::audio::AudioCaptureConfig;
use beamlink_protocol::{AudioDatagram, Uuid};
use beamlink_quic::TransportError;

use crate::config::AudioEncoderConfig;
use crate::events::HostEvent;
use crate::seams::{AudioDatagramSink, AudioPipeline, SharedEventSink, emit_shared};
use crate::stats::StatsHandle;
use crate::token::uuid_string;

/// 인코딩한 오디오 패킷을 datagram 으로 보내고 [`StatsHandle`] 에 센다.
#[derive(Clone)]
pub struct AudioDatagramSender {
    sink: Arc<dyn AudioDatagramSink>,
    stats: StatsHandle,
}

impl AudioDatagramSender {
    pub fn new(sink: Arc<dyn AudioDatagramSink>, stats: StatsHandle) -> Self {
        Self { sink, stats }
    }

    /// 패킷마다 `still_running` 을 확인하고(정지 뒤 남은 패킷은 버린다) 보낸다. 보낸
    /// 수를 돌려준다. 송신이 실패하면 거기서 멈춘다 — 호출자는 running 일 때만
    /// `beamlink_real_msquic_audio_datagram_send_failed` 경고를 낸다.
    pub fn send(
        &self,
        packets: &[EncodedAudioPacket],
        still_running: impl Fn() -> bool,
    ) -> Result<usize, TransportError> {
        let mut sent = 0;
        for packet in packets {
            if !still_running() {
                break;
            }
            let datagram =
                AudioDatagram::new(packet.packet_id, packet.timestamp_us, packet.data.clone());
            self.sink.send_audio_datagram(&datagram)?;
            self.stats
                .record_audio_datagram_sent(datagram.payload.len());
            sent += 1;
        }
        Ok(sent)
    }
}

/// 캡처한 오디오 샘플 하나(Swift `CapturedAudioSample`). `buffer` 는 플랫폼 샘플
/// (macOS 는 `CMSampleBuffer`) — 인코더 구현이 자기 형식으로 꺼낸다.
pub struct CapturedAudioSample {
    /// 스트림마다 1부터(`AudioCaptureEngine.swift:98-110`). 송출 packetID 는 이 값이 아니라
    /// 파이프라인이 인코딩한 패킷 수로 매긴다(`main.swift:1978,1989`).
    pub packet_id: u64,
    pub timestamp_us: u64,
    pub buffer: Box<dyn Any + Send>,
}

/// 캡처 세션 하나(Swift `AudioCaptureEngine` 한 개). `start`·`stop` 은 끝날 때까지 막는다
/// (Swift `await`) — 파이프라인의 작업 스레드에서만 부른다.
pub trait AudioCaptureSession: Send {
    /// 권한·디스플레이·스트림 시작. 실패 문구는 `beamlink_real_msquic_audio_stream_unavailable`
    /// 의 `message` 가 된다.
    fn start(&mut self, samples: AudioSampleSink) -> Result<(), String>;
    fn stop(&mut self);
}

/// 오디오 인코더(Swift `OpusEncoder` — 실체는 AAC).
pub trait AudioEncoder: Send {
    fn encode(
        &mut self,
        sample: &CapturedAudioSample,
        packet_id: u64,
        timestamp_us: u64,
    ) -> Result<Vec<EncodedAudioPacket>, MediaError>;
}

/// 캡처·인코더 생성과 호스트 출력 mute.
pub trait AudioBackend: Send + Sync {
    fn make_capture(&self, config: AudioCaptureConfig) -> Box<dyn AudioCaptureSession>;
    fn make_encoder(&self, config: AudioEncoderConfig) -> Box<dyn AudioEncoder>;
    /// 기본 출력을 mute 하고 직전 상태를 돌려준다([`mute_output`]).
    fn mute_host_output(&self) -> Option<bool>;
    /// [`Self::mute_host_output`] 이 돌려준 값으로 복원한다([`restore_output`]).
    fn restore_host_output(&self, previous: Option<bool>);
}

/// 기본 출력 장치의 mute 속성(CoreAudio HAL).
pub trait AudioMuteDevice {
    fn default_output_device(&self) -> Option<u32>;
    fn has_mute_property(&self, device: u32) -> bool;
    /// 읽기 실패면 `None`.
    fn read_mute(&self, device: u32) -> Option<bool>;
    /// 실패(속성 없는 장치 등)는 조용히 무시한다.
    fn set_mute(&self, device: u32, muted: bool);
}

/// `SystemAudioMute.mute()`(`SystemAudioMute.swift:13-21,50-61`): 기본 출력이 없으면
/// `None`. 직전 상태는 mute 속성이 없거나 읽기 실패면 `None` — 그래도 `true` 가 아니면
/// mute 를 써 본다(실패는 무시).
pub fn mute_output(device: &dyn AudioMuteDevice) -> Option<bool> {
    let id = device.default_output_device()?;
    let previous = if device.has_mute_property(id) {
        device.read_mute(id)
    } else {
        None
    };
    if previous != Some(true) {
        device.set_mute(id, true);
    }
    previous
}

/// `SystemAudioMute.restore(previous:)`(`SystemAudioMute.swift:24-27`): 직전 상태가 있을
/// 때만, 지금 기본 출력에 쓴다.
pub fn restore_output(device: &dyn AudioMuteDevice, previous: Option<bool>) {
    let Some(previous) = previous else {
        return;
    };
    if let Some(id) = device.default_output_device() {
        device.set_mute(id, previous);
    }
}

/// 캡처 세션이 샘플을 넘기는 곳. 다른 시작의 샘플은 파이프라인이 버린다.
#[derive(Clone)]
pub struct AudioSampleSink {
    commands: Sender<Command>,
    generation: u64,
}

impl AudioSampleSink {
    pub fn deliver(&self, sample: CapturedAudioSample) {
        let _ = self.commands.send(Command::Sample {
            generation: self.generation,
            sample,
        });
    }
}

enum Command {
    Start {
        session_id: Uuid,
        generation: u64,
    },
    Stop,
    Sample {
        generation: u64,
        sample: CapturedAudioSample,
    },
    AttachStats(StatsHandle),
    Sync(Sender<()>),
    Shutdown,
}

/*
 * 변경 전 정책 - Swift 는 오디오 시작(`Task` 의 `await start()` 뒤 mute)과 정지(`Task` 의
 *   `await stop()` 뒤 복원)를 서로 다른 Task 로 돌리고, 정지 중(`isStoppingAudio`)에 다시
 *   시작하면 인코더를 두지 않은 채 캡처만 시작했다. 두 번 시작하면 첫 엔진을 놓쳤다.
 *   송신 가드는 세션 `running` 이었다.
 * 변경 후 정책 - 시작·정지·샘플 인코딩을 작업 스레드 하나에서 받은 순서대로 처리한다(정지가
 *   끝난 뒤 다음 시작). 이미 돌고 있으면 시작을 무시한다. 송신 가드는 이 시작이 아직
 *   현재인지(정지를 부르면 곧바로 거짓)다. 협상 값·mute/복원·비fatal 의미는 같다.
 * 변경 이유 - 외부 계약이 아닌 경합은 재현하지 않는다.
 * 영향 범위 - AUDIO 선호 토글·START/STOP_VIDEO·세션 종료 때의 오디오 시작/정지 순서.
 *   와이어(AUDIO_CONFIG·20B datagram)는 그대로.
 */
/// [`AudioPipeline`] 실제 구현. 작업 스레드 하나가 Swift 의 시작/정지 Task 와
/// `audioEncodeQueue`(직렬)를 맡는다.
pub struct AudioStreamingPipeline {
    commands: Sender<Command>,
    /// 지금 시작의 세대(0 = 꺼짐). 송신 가드가 읽는다.
    active: Arc<AtomicU64>,
    next_generation: u64,
    worker: Option<thread::JoinHandle<()>>,
}

impl AudioStreamingPipeline {
    pub fn new(
        backend: Arc<dyn AudioBackend>,
        sink: Arc<dyn AudioDatagramSink>,
        events: SharedEventSink,
    ) -> std::io::Result<Self> {
        let (commands, receiver) = mpsc::channel();
        let active = Arc::new(AtomicU64::new(0));
        let worker = Worker {
            backend,
            sink,
            events,
            stats: StatsHandle::new(),
            active: Arc::clone(&active),
            commands: commands.clone(),
            capture: None,
            encoder: None,
            generation: 0,
            next_packet_id: 1,
            mute_before: None,
        };
        let handle = thread::Builder::new()
            .name("beamlink-audio".into())
            .spawn(move || worker.run(receiver))?;
        Ok(Self {
            commands,
            active,
            next_generation: 0,
            worker: Some(handle),
        })
    }

    /// 앞서 보낸 명령·샘플이 다 처리될 때까지 기다린다(시험용).
    pub fn sync(&self) {
        let (done, wait) = mpsc::channel();
        if self.commands.send(Command::Sync(done)).is_ok() {
            let _ = wait.recv();
        }
    }
}

impl AudioPipeline for AudioStreamingPipeline {
    fn start(&mut self, session_id: Uuid) {
        self.next_generation += 1;
        let _ = self.commands.send(Command::Start {
            session_id,
            generation: self.next_generation,
        });
    }

    fn stop(&mut self) {
        self.active.store(0, Ordering::SeqCst);
        let _ = self.commands.send(Command::Stop);
    }

    fn attach_stats(&mut self, stats: StatsHandle) {
        let _ = self.commands.send(Command::AttachStats(stats));
    }
}

impl Drop for AudioStreamingPipeline {
    fn drop(&mut self) {
        self.active.store(0, Ordering::SeqCst);
        let _ = self.commands.send(Command::Shutdown);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct Worker {
    backend: Arc<dyn AudioBackend>,
    sink: Arc<dyn AudioDatagramSink>,
    events: SharedEventSink,
    stats: StatsHandle,
    active: Arc<AtomicU64>,
    commands: Sender<Command>,
    capture: Option<Box<dyn AudioCaptureSession>>,
    encoder: Option<Box<dyn AudioEncoder>>,
    generation: u64,
    next_packet_id: u64,
    /// 시작 성공 뒤 mute 하기 전 상태(`hostAudioMuteBeforeStream`).
    mute_before: Option<Option<bool>>,
}

impl Worker {
    fn run(mut self, receiver: Receiver<Command>) {
        while let Ok(command) = receiver.recv() {
            match command {
                Command::Start {
                    session_id,
                    generation,
                } => self.start(session_id, generation),
                Command::Stop => self.stop(),
                Command::Sample { generation, sample } => self.encode_and_send(generation, &sample),
                Command::AttachStats(stats) => self.stats = stats,
                Command::Sync(done) => {
                    let _ = done.send(());
                }
                Command::Shutdown => break,
            }
        }
        self.stop();
    }

    /// `startAudioStreaming`(`main.swift:1899-1939`).
    fn start(&mut self, session_id: Uuid, generation: u64) {
        if self.capture.is_some() {
            return;
        }
        let config = AudioEncoderConfig::DEFAULT;
        let capture_config = AudioCaptureConfig::for_encoder(&config);
        let mut capture = self.backend.make_capture(capture_config);
        self.encoder = Some(self.backend.make_encoder(config));
        self.next_packet_id = 1;
        self.generation = generation;
        // 뒤에 정지 명령이 와 있으면 그 처리에서 캡처를 멈춘다(명령은 순서대로).
        self.active.store(generation, Ordering::SeqCst);
        let samples = AudioSampleSink {
            commands: self.commands.clone(),
            generation,
        };
        match capture.start(samples) {
            Ok(()) => {
                // ScreenCaptureKit 오디오 탭은 호스트 스피커를 끄지 않는다 — 이중 재생 방지
                // (`main.swift:1918-1921`).
                self.mute_before = Some(self.backend.mute_host_output());
                self.capture = Some(capture);
                self.emit(HostEvent::verbose_log(
                    "beamlink_real_msquic_audio_stream_started",
                    vec![
                        ("session_id", uuid_string(session_id)),
                        ("sample_rate", (config.sample_rate as i64).to_string()),
                        ("channels", config.channels.to_string()),
                    ],
                ));
            }
            Err(message) => {
                self.encoder = None;
                let _ =
                    self.active
                        .compare_exchange(generation, 0, Ordering::SeqCst, Ordering::SeqCst);
                self.emit(HostEvent::log(
                    "beamlink_real_msquic_audio_stream_unavailable",
                    vec![
                        ("level", "warning".into()),
                        ("session_id", uuid_string(session_id)),
                        ("message", message),
                    ],
                ));
            }
        }
    }

    /// `stopAudioStreaming`(`main.swift:1941-1961`): 캡처 정지 → mute 복원.
    fn stop(&mut self) {
        self.encoder = None;
        self.next_packet_id = 1;
        if let Some(mut capture) = self.capture.take() {
            capture.stop();
        }
        if let Some(previous) = self.mute_before.take() {
            self.backend.restore_host_output(previous);
        }
    }

    fn is_current(&self, generation: u64) -> bool {
        generation != 0 && self.active.load(Ordering::SeqCst) == generation
    }

    /// `encodeAndSendAudio`(`main.swift:1969-2011`): 인코더 base packetID 는 이제까지 낸
    /// 패킷 수로 이어지고, 패킷마다 현재 시작인지 보고 보낸다.
    fn encode_and_send(&mut self, generation: u64, sample: &CapturedAudioSample) {
        if generation != self.generation || !self.is_current(generation) {
            return;
        }
        let Some(encoder) = self.encoder.as_mut() else {
            return;
        };
        let base = self.next_packet_id;
        let result = match encoder.encode(sample, base, sample.timestamp_us) {
            Ok(packets) => {
                self.next_packet_id = base + packets.len() as u64;
                let active = Arc::clone(&self.active);
                AudioDatagramSender::new(Arc::clone(&self.sink), self.stats.clone())
                    .send(&packets, || active.load(Ordering::SeqCst) == generation)
                    .map(|_| ())
                    .map_err(|error| error.to_string())
            }
            Err(error) => Err(error.to_string()),
        };
        if let Err(message) = result
            && self.is_current(generation)
        {
            self.emit(HostEvent::log(
                "beamlink_real_msquic_audio_datagram_send_failed",
                vec![("level", "warning".into()), ("message", message)],
            ));
        }
    }

    fn emit(&self, event: HostEvent) {
        emit_shared(&self.events, event);
    }
}
