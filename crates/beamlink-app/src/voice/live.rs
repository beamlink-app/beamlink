//! 노트 실시간 전사.
//!
//! - 소리: 마이크·시스템 소리(회의·영상, BeamLink 자신 제외)·둘 다. 각자 16kHz 로 바꿔 [`Mixer`] 가 섞는다.
//! - 구간 전사(Whisper·Qwen3-ASR): [`Segmenter`] 가 말 멈춤(0.7초)에서 끊고, 말하는 동안 1초마다 지금 구간을 다시
//!   전사해 임시 글로 보인다. 끊긴 구간은 확정 글에 붙인다(직전 확정 글을 다음 구간의 문맥으로 준다).
//! - 스트리밍(Voxtral Realtime): 모델의 확정·임시 글을 그대로 쓴다.
//! - 작업 스레드 하나가 모델을 읽고 0.2초마다 소리를 가져간다. 일시정지 중 소리는 버린다.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::mic::Recording;
use super::{ModelSpec, clean, model_path, resample_to_16k};

const RATE: usize = 16_000;
/// 100ms 판정 단위.
const FRAME: usize = RATE / 10;
/// 이보다 크면 말소리(RMS).
const SPEECH_RMS: f32 = 0.008;
/// 이만큼 조용하면 구간을 끊는다.
const END_SILENCE: usize = RATE * 7 / 10;
/// 이보다 짧은 소리는 잡음으로 버린다.
const MIN_SPEECH: usize = RATE * 3 / 10;
/// 말 앞에 남겨 두는 소리(첫 음절 잘림 방지).
const PRE_ROLL: usize = RATE * 3 / 10;
/// 구간 최대 길이 — 넘으면 말 중간이라도 끊는다.
const MAX_SEGMENT: usize = RATE * 25;
/// 구간 사이가 이만큼 조용했으면 줄을 바꾼다.
const LINE_GAP: usize = RATE * 2;
/// 임시 글 갱신 간격.
const PARTIAL_EVERY: usize = RATE;
/// 한쪽 소리가 이만큼 앞서면 늦은 쪽을 무음으로 채워 섞는다.
const MAX_DRIFT: usize = RATE;

/// 들을 소리.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Mic,
    System,
    Both,
}

impl Source {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "mic" => Some(Self::Mic),
            "system" => Some(Self::System),
            "both" => Some(Self::Both),
            _ => None,
        }
    }

    fn mic(self) -> bool {
        matches!(self, Self::Mic | Self::Both)
    }

    fn system(self) -> bool {
        matches!(self, Self::System | Self::Both)
    }
}

/// 두 소리를 16kHz mono 로 맞춰 섞는다.
#[derive(Default)]
pub struct Mixer {
    mic: Vec<f32>,
    system: Vec<f32>,
    use_mic: bool,
    use_system: bool,
}

impl Mixer {
    pub fn new(source: Source) -> Self {
        Self {
            use_mic: source.mic(),
            use_system: source.system(),
            ..Self::default()
        }
    }

    pub fn push_mic(&mut self, pcm: &[f32], rate: f64) {
        if self.use_mic {
            self.mic.extend(resample_to_16k(pcm, rate));
        }
    }

    pub fn push_system(&mut self, pcm: &[f32], rate: f64) {
        if self.use_system {
            self.system.extend(resample_to_16k(pcm, rate));
        }
    }

    /// 지금까지 섞을 수 있는 만큼 꺼낸다. 둘 다면 같은 길이까지 더하고(한쪽이 1초 넘게 늦으면 무음으로 채운다),
    /// 하나면 그대로.
    pub fn take(&mut self) -> Vec<f32> {
        match (self.use_mic, self.use_system) {
            (true, false) => std::mem::take(&mut self.mic),
            (false, true) => std::mem::take(&mut self.system),
            (false, false) => Vec::new(),
            (true, true) => {
                let (a, b) = (self.mic.len(), self.system.len());
                if a.abs_diff(b) > MAX_DRIFT {
                    let n = a.max(b);
                    self.mic.resize(n, 0.0);
                    self.system.resize(n, 0.0);
                }
                let n = self.mic.len().min(self.system.len());
                let out = self.mic[..n]
                    .iter()
                    .zip(&self.system[..n])
                    .map(|(m, s)| (m + s).clamp(-1.0, 1.0))
                    .collect();
                self.mic.drain(..n);
                self.system.drain(..n);
                out
            }
        }
    }
}

/// 구간 나누기 결과.
#[derive(Debug, PartialEq)]
pub enum Step {
    /// 말하는 중인 구간 전체(임시 글용).
    Partial(Vec<f32>),
    /// 끝난 구간(확정 글용)과, 그 앞에서 말이 멈춰 있던 길이(표본 수).
    Final(Vec<f32>, usize),
}

/// 말 멈춤으로 구간을 나눈다(에너지 기준, 100ms 단위).
#[derive(Default)]
pub struct Segmenter {
    buf: Vec<f32>,
    /// 아직 100ms 가 안 찬 나머지.
    pending: Vec<f32>,
    speech: usize,
    silence: usize,
    since_partial: usize,
    /// 앞 구간이 끝난 뒤 지금까지의 조용한 길이(버린 잡음 포함).
    gap: usize,
}

impl Segmenter {
    pub fn push(&mut self, pcm: &[f32]) -> Vec<Step> {
        self.pending.extend_from_slice(pcm);
        let mut steps = Vec::new();
        let whole = self.pending.len() / FRAME * FRAME;
        let frames: Vec<f32> = self.pending.drain(..whole).collect();
        for frame in frames.chunks(FRAME) {
            let rms = (frame.iter().map(|s| s * s).sum::<f32>() / frame.len() as f32).sqrt();
            let voiced = rms >= SPEECH_RMS;
            self.buf.extend_from_slice(frame);
            if self.speech == 0 && !voiced {
                // 말 전: 앞쪽 일부만 남긴다.
                self.gap += frame.len();
                if self.buf.len() > PRE_ROLL {
                    self.buf.drain(..self.buf.len() - PRE_ROLL);
                }
                continue;
            }
            if voiced {
                self.speech += frame.len();
                self.silence = 0;
            } else {
                self.silence += frame.len();
            }
            self.since_partial += frame.len();
            if self.silence >= END_SILENCE || self.buf.len() >= MAX_SEGMENT {
                if let Some(step) = self.close() {
                    steps.push(step);
                }
                continue;
            }
            // 말 멈춤 중에는 임시 글을 다시 만들지 않는다(같은 글을 또 전사하는 일).
            if voiced && self.since_partial >= PARTIAL_EVERY && self.speech >= MIN_SPEECH {
                self.since_partial = 0;
                steps.push(Step::Partial(self.buf.clone()));
            }
        }
        steps
    }

    /// 지금 구간을 닫는다(멈출 때). 말이 너무 짧으면 버린다.
    pub fn close(&mut self) -> Option<Step> {
        let enough = self.speech >= MIN_SPEECH;
        let mut buf = std::mem::take(&mut self.buf);
        // 끝의 긴 무음은 0.2초만 남긴다.
        let keep_tail = RATE / 5;
        if self.silence > keep_tail {
            buf.truncate(buf.len().saturating_sub(self.silence - keep_tail));
        }
        // 버린 잡음은 멈춤에 더하고, 남긴 구간이면 그 끝의 무음부터 다시 센다.
        let gap = self.gap;
        self.gap = if enough {
            self.silence
        } else {
            gap + self.speech + self.silence
        };
        self.speech = 0;
        self.silence = 0;
        self.since_partial = 0;
        enough.then_some(Step::Final(buf, gap))
    }
}

/// 화면에 보낼 바뀐 글.
#[derive(Debug, Clone, PartialEq)]
pub enum Update {
    /// 확정 글 전체와 임시 글.
    Text {
        committed: String,
        tentative: String,
    },
    /// 소리가 전혀 들어오지 않는다(권한 문제일 가능성).
    NoInput,
    Error(String),
    /// 멈춤 처리(남은 구간 확정)까지 끝났다.
    Finished,
}

/// 진행 중인 실시간 전사. 마이크(AVAudioEngine)를 쥐므로 메인 스레드에 둔다.
pub struct Live {
    _mic: Option<Recording>,
    _system: Option<beamlink_host::macos::SystemAudioTap>,
    paused: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    updates: mpsc::Receiver<Update>,
}

impl Live {
    /*
     * 노트 실시간 전사 시작
     *
     * 변경 전 정책 - (없음) 노트에 음성 전사가 없었다.
     * 변경 후 정책 - 고른 소리(마이크·시스템 소리·둘 다)를 받아 기기 안에서 전사한다. 스트리밍 모델이면 모델의 확정·임시
     *   글을, 아니면 말 멈춤 구간 전사 + 1초 임시 글을 낸다. 일시정지 중 소리는 버리고, 멈추면 남은 구간을 확정한 뒤
     *   Finished 를 낸다. 시스템 소리는 화면 기록 권한이 필요하고 BeamLink 자신의 소리는 빠진다.
     * 변경 이유 - 사용자 요청: 노트에서 회의·내부 사운드를 실시간 전사하고 일시정지할 수 있게.
     * 영향 범위 - 마이크·시스템 소리 캡처(쓰는 동안만), 모델 메모리. 소리와 글은 기기 밖으로 나가지 않는다.
     */
    pub fn start(spec: &'static ModelSpec, source: Source) -> Result<Self, String> {
        let path = model_path(spec).ok_or("no state folder")?;
        let mixer = Arc::new(Mutex::new(Mixer::new(source)));
        let mic = if source.mic() {
            let m = mixer.clone();
            Some(Recording::start_streaming(Arc::new(move |pcm, rate| {
                if let Ok(mut mixer) = m.lock() {
                    mixer.push_mic(pcm, rate);
                }
            }))?)
        } else {
            None
        };
        let system = if source.system() {
            let m = mixer.clone();
            Some(beamlink_host::macos::SystemAudioTap::start(
                move |pcm, rate| {
                    if let Ok(mut mixer) = m.lock() {
                        mixer.push_system(pcm, rate);
                    }
                },
            )?)
        } else {
            None
        };
        let paused = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, updates) = mpsc::channel();
        let (p, s) = (paused.clone(), stop.clone());
        std::thread::Builder::new()
            .name("voice-live".into())
            .spawn(move || run(&path, &mixer, &p, &s, &tx))
            .map_err(|e| e.to_string())?;
        Ok(Self {
            _mic: mic,
            _system: system,
            paused,
            stop,
            updates,
        })
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
    }

    pub fn paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    /// 멈춤을 알린다. 마이크·시스템 소리는 이 값을 버릴 때 놓는다. 남은 글은 [`Update::Finished`] 전까지 온다.
    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    /// 쌓인 바뀐 글(막지 않는다).
    pub fn drain(&self) -> Vec<Update> {
        self.updates.try_iter().collect()
    }
}

fn run(
    path: &std::path::Path,
    mixer: &Mutex<Mixer>,
    paused: &AtomicBool,
    stop: &AtomicBool,
    tx: &mpsc::Sender<Update>,
) {
    transcribe_cpp::disable_logging();
    let model = match transcribe_cpp::Model::load(path) {
        Ok(model) => model,
        Err(e) => {
            let _ = tx.send(Update::Error(e.to_string()));
            let _ = tx.send(Update::Finished);
            return;
        }
    };
    let streaming = model.capabilities().is_ok_and(|c| c.supports_streaming);
    let outcome = match model.session() {
        Ok(mut session) if streaming => run_streaming(&mut session, mixer, paused, stop, tx),
        Ok(mut session) => run_segments(&model, &mut session, mixer, paused, stop, tx),
        Err(e) => Err(e.to_string()),
    };
    if let Err(e) = outcome {
        let _ = tx.send(Update::Error(e));
    }
    let _ = tx.send(Update::Finished);
}

fn language() -> Option<String> {
    crate::l10n::is_korean().then(|| "ko".to_string())
}

/// 0.2초마다 소리를 가져온다(일시정지 중이면 버린다)와 멈춤 요청 여부. 멈춤이어도 이미 들어온 소리는 돌려준다 —
/// 부르는 쪽이 그것까지 처리한 뒤 끝낸다(멈춤 직전 말이 사라지지 않게).
fn next_audio(mixer: &Mutex<Mixer>, paused: &AtomicBool, stop: &AtomicBool) -> (Vec<f32>, bool) {
    std::thread::sleep(Duration::from_millis(200));
    let stopping = stop.load(Ordering::Relaxed);
    let audio = mixer.lock().map(|mut m| m.take()).unwrap_or_default();
    if paused.load(Ordering::Relaxed) {
        (Vec::new(), stopping)
    } else {
        (audio, stopping)
    }
}

fn run_segments(
    model: &transcribe_cpp::Model,
    session: &mut transcribe_cpp::Session,
    mixer: &Mutex<Mixer>,
    paused: &AtomicBool,
    stop: &AtomicBool,
    tx: &mpsc::Sender<Update>,
) -> Result<(), String> {
    let whisper = model.arch() == "whisper";
    let context = model.supports(transcribe_cpp::Feature::ContextPrompt);
    let mut committed = String::new();
    let mut segmenter = Segmenter::default();
    let mut heard_anything = false;
    let mut waited = 0u32;
    let mut transcribe = |pcm: &[f32], committed: &str| -> Result<String, String> {
        // 직전 확정 글 끝부분을 문맥으로 준다(고유명사·문체를 이어 간다).
        let tail: String = committed
            .chars()
            .rev()
            .take(200)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(|c| if c == '\n' { ' ' } else { c })
            .collect();
        let prompt = (!tail.is_empty()).then_some(tail);
        let mut options = transcribe_cpp::RunOptions {
            language: language(),
            ..Default::default()
        };
        if whisper {
            options.family = Some(transcribe_cpp::RunExtension::Whisper(
                transcribe_cpp::WhisperRunOptions {
                    initial_prompt: prompt,
                    ..Default::default()
                },
            ));
        } else if context {
            options.prompt = prompt;
        }
        session
            .run(pcm, &options)
            .map(|t| clean(&t.text))
            .map_err(|e| e.to_string())
    };
    loop {
        let (audio, stopping) = next_audio(mixer, paused, stop);
        heard_anything |= audio.iter().any(|s| *s != 0.0);
        if !paused.load(Ordering::Relaxed) && !heard_anything {
            waited += 1;
            // 3초 동안 표본이 전부 0 이면 알린다(한 번).
            if waited == 15 {
                let _ = tx.send(Update::NoInput);
            }
        }
        for step in segmenter.push(&audio) {
            match step {
                Step::Partial(pcm) => {
                    let tentative = transcribe(&pcm, &committed)?;
                    let _ = tx.send(Update::Text {
                        committed: committed.clone(),
                        tentative,
                    });
                }
                Step::Final(pcm, gap) => {
                    let piece = transcribe(&pcm, &committed)?;
                    append(&mut committed, &piece, gap);
                    let _ = tx.send(Update::Text {
                        committed: committed.clone(),
                        tentative: String::new(),
                    });
                }
            }
        }
        if stopping {
            if let Some(Step::Final(pcm, gap)) = segmenter.close() {
                let piece = transcribe(&pcm, &committed)?;
                append(&mut committed, &piece, gap);
            }
            let _ = tx.send(Update::Text {
                committed,
                tentative: String::new(),
            });
            return Ok(());
        }
    }
}

fn run_streaming(
    session: &mut transcribe_cpp::Session,
    mixer: &Mutex<Mixer>,
    paused: &AtomicBool,
    stop: &AtomicBool,
    tx: &mpsc::Sender<Update>,
) -> Result<(), String> {
    let run = transcribe_cpp::RunOptions {
        language: language(),
        ..Default::default()
    };
    let options = transcribe_cpp::StreamOptions {
        commit_policy: transcribe_cpp::CommitPolicy::Auto,
        ..Default::default()
    };
    let mut stream = session.stream(&run, &options).map_err(|e| e.to_string())?;
    let mut heard_anything = false;
    let mut waited = 0u32;
    loop {
        let (audio, stopping) = next_audio(mixer, paused, stop);
        heard_anything |= audio.iter().any(|s| *s != 0.0);
        if !paused.load(Ordering::Relaxed) && !heard_anything {
            waited += 1;
            if waited == 15 {
                let _ = tx.send(Update::NoInput);
            }
        }
        if !audio.is_empty() {
            let update = stream.feed(&audio).map_err(|e| e.to_string())?;
            if update.committed_changed || update.tentative_changed {
                let text = stream.text();
                let _ = tx.send(Update::Text {
                    committed: text.committed.trim().to_string(),
                    tentative: text.tentative.trim().to_string(),
                });
            }
        }
        if stopping {
            stream.finalize().map_err(|e| e.to_string())?;
            let text = stream.text();
            let _ = tx.send(Update::Text {
                committed: clean(&text.full),
                tentative: String::new(),
            });
            return Ok(());
        }
    }
}

/*
 * 실시간 전사 줄바꿈
 *
 * 변경 전 정책 - 구간 사이를 늘 공백 하나로 이어, 긴 회의도 한 문단으로 붙었다.
 * 변경 후 정책 - 구간 사이에 [`LINE_GAP`] 이상 말이 없었으면 줄을 바꾸고, 짧은 숨이면 공백으로 잇는다. 길이 한도로
 *   말 중간에서 끊긴 구간은 공백으로 잇는다.
 * 변경 이유 - 말한 단위대로 읽히게.
 * 영향 범위 - 구간 전사 모델의 노트 실시간 전사. 스트리밍 모델은 모델이 준 글을 그대로 쓴다.
 */
/// 확정 글에 한 구간을 붙인다(빈 구간은 무시). `gap` 은 그 구간 앞의 조용한 길이.
fn append(committed: &mut String, piece: &str, gap: usize) {
    if piece.is_empty() {
        return;
    }
    if !committed.is_empty() {
        committed.push(if gap >= LINE_GAP { '\n' } else { ' ' });
    }
    committed.push_str(piece);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(seconds: f32, level: f32) -> Vec<f32> {
        (0..(seconds * RATE as f32) as usize)
            .map(|i| level * ((i as f32) * 0.05).sin())
            .collect()
    }

    #[test]
    fn segments_close_on_a_pause_and_partials_come_each_second() {
        let mut seg = Segmenter::default();
        let mut steps = seg.push(&tone(0.5, 0.0));
        steps.extend(seg.push(&tone(2.5, 0.1)));
        steps.extend(seg.push(&tone(1.0, 0.0)));
        let partials = steps
            .iter()
            .filter(|s| matches!(s, Step::Partial(_)))
            .count();
        let finals: Vec<usize> = steps
            .iter()
            .filter_map(|s| match s {
                Step::Final(pcm, _) => Some(pcm.len()),
                Step::Partial(_) => None,
            })
            .collect();
        assert_eq!(partials, 2, "{steps:?}");
        assert_eq!(finals.len(), 1);
        // 말 앞 0.3초 + 말 2.5초 + 끝 0.2초.
        assert_eq!(finals[0], PRE_ROLL + RATE * 5 / 2 + RATE / 5);
    }

    #[test]
    fn short_noise_is_dropped_and_long_speech_is_split() {
        let mut seg = Segmenter::default();
        let mut steps = seg.push(&tone(0.2, 0.1));
        steps.extend(seg.push(&tone(1.0, 0.0)));
        assert!(
            steps.iter().all(|s| !matches!(s, Step::Final(..))),
            "blip kept"
        );
        let mut seg = Segmenter::default();
        let steps = seg.push(&tone(30.0, 0.1));
        assert!(
            steps
                .iter()
                .any(|s| matches!(s, Step::Final(p, _) if p.len() == MAX_SEGMENT))
        );
        assert!(seg.close().is_some(), "the rest after the split is kept");
    }

    #[test]
    fn mixer_adds_both_sources_and_pads_a_stalled_one() {
        let mut mixer = Mixer::new(Source::Both);
        mixer.push_mic(&vec![0.25; 1_600], 16_000.0);
        mixer.push_system(&vec![0.5; 800], 16_000.0);
        let out = mixer.take();
        assert_eq!(out.len(), 800);
        assert!(out.iter().all(|s| (s - 0.75).abs() < 1e-6));
        // 시스템 소리가 멈춰도 1초 넘게 기다리지 않는다.
        mixer.push_mic(&vec![0.25; RATE * 2], 16_000.0);
        assert_eq!(mixer.take().len(), 800 + RATE * 2);
        let mut only_mic = Mixer::new(Source::Mic);
        only_mic.push_system(&[0.9; 100], 16_000.0);
        only_mic.push_mic(&[0.1; 160], 16_000.0);
        assert_eq!(only_mic.take(), vec![0.1; 160]);
        assert_eq!(Source::parse("both"), Some(Source::Both));
        assert_eq!(Source::parse("x"), None);
    }

    /// 실제 모델로 작업 스레드 경로를 돈다(손으로만). `BEAMLINK_VOICE_MODEL_FILE` = 모델 파일,
    /// `BEAMLINK_VOICE_SAMPLE_WAV` = 16kHz mono WAV. 소리 장치는 쓰지 않는다(권한 창 없음).
    #[test]
    #[ignore = "needs a downloaded model"]
    fn worker_transcribes_a_recording_for_real() {
        let (Some(model), Some(wav)) = (
            std::env::var_os("BEAMLINK_VOICE_MODEL_FILE"),
            std::env::var_os("BEAMLINK_VOICE_SAMPLE_WAV"),
        ) else {
            return;
        };
        let raw = std::fs::read(wav).unwrap();
        let at = raw.windows(4).position(|w| w == b"data").unwrap() + 8;
        let pcm: Vec<f32> = raw[at..]
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0)
            .collect();
        let mut mixer = Mixer::new(Source::Mic);
        mixer.push_mic(&pcm, 16_000.0);
        let mixer = Mutex::new(mixer);
        let (paused, stop) = (AtomicBool::new(false), AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let started = std::time::Instant::now();
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(500));
                stop.store(true, Ordering::Relaxed);
            });
            run(std::path::Path::new(&model), &mixer, &paused, &stop, &tx);
        });
        let updates: Vec<Update> = rx.try_iter().collect();
        let last = updates
            .iter()
            .rev()
            .find_map(|u| match u {
                Update::Text { committed, .. } => Some(committed.clone()),
                _ => None,
            })
            .unwrap();
        eprintln!(
            "{} updates in {:?}: {last}",
            updates.len(),
            started.elapsed()
        );
        assert_eq!(updates.last(), Some(&Update::Finished));
        assert!(
            !updates.iter().any(|u| matches!(u, Update::Error(_))),
            "{updates:?}"
        );
        assert!(last.contains("회의") && last.contains("질문"), "{last}");
    }

    #[test]
    fn pieces_join_with_a_space_or_a_new_line_after_a_long_pause() {
        let mut text = String::new();
        append(&mut text, "첫 문장.", LINE_GAP);
        append(&mut text, "", LINE_GAP);
        append(&mut text, "둘째.", RATE);
        append(&mut text, "새 줄.", LINE_GAP);
        assert_eq!(text, "첫 문장. 둘째.\n새 줄.");
    }

    /// 구간 앞의 조용한 길이: 짧은 숨은 짧게, 긴 멈춤은 길게, 사이의 잡음은 멈춤에 든다, 말 중간 분할은 0.
    #[test]
    fn the_pause_before_a_segment_is_measured() {
        let gaps = |parts: &[(f32, f32)]| {
            let mut seg = Segmenter::default();
            let mut steps = Vec::new();
            for (seconds, level) in parts {
                steps.extend(seg.push(&tone(*seconds, *level)));
            }
            steps.extend(seg.close());
            steps
                .into_iter()
                .filter_map(|s| match s {
                    Step::Final(_, gap) => Some(gap >= LINE_GAP),
                    Step::Partial(_) => None,
                })
                .collect::<Vec<_>>()
        };
        let speech = (1.0, 0.1);
        assert_eq!(gaps(&[speech, (1.0, 0.0), speech]), [false, false]);
        assert_eq!(gaps(&[speech, (3.0, 0.0), speech]), [false, true]);
        let noisy = [speech, (1.2, 0.0), (0.1, 0.1), (1.2, 0.0), speech];
        assert_eq!(gaps(&noisy), [false, true]);
        assert_eq!(gaps(&[(30.0, 0.1)]), [false, false]);
    }
}
