//! 음성 입력 엔진.
//!
//! - 엔진: transcribe.cpp(Rust 바인딩 `transcribe-cpp`, Metal). 작업 스레드 하나가 모델을 한 번 읽어 두고 전사 요청을
//!   차례로 처리한다(모델이 바뀌면 그때 다시 읽는다).
//! - 모델: 앱에 넣지 않는다. 처음 쓸 때 상태 폴더의 `voice-models/` 로 내려받는다(macOS 기본 curl, `.part` 에 받고
//!   크기·SHA-256 을 확인한 뒤 이름을 바꾼다). 주소는 저장소 커밋에 고정한다.
//! - 마이크: [`mic`]. 노트 실시간 전사(마이크·시스템 소리): [`live`].

pub mod live;
// AVAudioEngine FFI(objc2) — 이 crate 에서 unsafe 를 허용하는 모듈(`macos`·`ext::surface` 와 같은 규칙).
#[allow(unsafe_code)]
pub mod mic;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// 받을 수 있는 모델 하나.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelSpec {
    /// 저장 키·설정 값.
    pub id: &'static str,
    /// 메뉴에 띄우는 이름(고유명사라 지역화하지 않는다).
    pub title: &'static str,
    pub file: &'static str,
    pub url: &'static str,
    pub size: u64,
    pub sha256: &'static str,
    /// 이 모델을 권하는 최소 메모리(GB) — 메뉴의 안내에만 쓴다.
    pub min_memory_gb: u64,
}

/*
 * 기본 음성 모델을 Cohere Transcribe 2 nano 로 (2026-12-16)
 *
 * 변경 전 정책 - 모델을 고른 적이 없으면 Whisper large-v3 turbo(620MB)를 썼다. 모르는 id 도 배열 첫 항목(Whisper)으로 갔다.
 * 변경 후 정책 - 고른 적이 없거나 모르는 id 면 Cohere Transcribe 2 nano(386MB)를 쓴다. 이미 고른 모델은 그대로.
 * 변경 이유 - 더 작으면서 한국어 정확도가 같거나 낫다(공표 CER 2.67%, 2026-12-16 실측 전사 정확·2.07s).
 * 영향 범위 - 음성 입력·노트 실시간 전사에서 모델을 고른 적 없는 사용자. 처음 쓸 때 nano 를 새로 내려받는다.
 *   nano 는 스트리밍이 없어 실시간 전사는 말 멈춤 단위 전사로 돈다(기존 Whisper 와 같은 경로).
 */
/// 기본 모델(1회·실시간 모두).
pub const DEFAULT_MODEL: &str = "cohere-transcribe-2-nano";

/*
 * Cohere Transcribe 2 모델 2종 추가 (2026-12-16)
 *
 * 변경 전 정책 - 고를 수 있는 모델은 Whisper turbo·Qwen3-ASR·Voxtral Realtime 3종이었다.
 * 변경 후 정책 - Cohere Transcribe 2 nano(Q5_K_M 386MB, 8GB+)와 일반판(Q4_K_M 1.40GB, 16GB+)을 더한다. 둘 다
 *   스트리밍이 없어 노트 실시간 전사는 기존 말 멈춤 단위 전사(`live::run_segments`)로 돈다.
 * 변경 이유 - 한국어 정확도가 높으면서(공표 CER 일반 2.28%·nano 2.67%) nano 는 기본 모델보다 작다.
 * 영향 범위 - 음성 모델 메뉴 항목 2개와 내려받기 대상. 엔진은 transcribe-cpp 0.6.0 이 필요하다.
 */
pub const MODELS: [ModelSpec; 5] = [
    ModelSpec {
        id: "whisper-turbo",
        title: "Whisper large-v3 turbo",
        file: "whisper-large-v3-turbo-Q5_K_M.gguf",
        url: "https://huggingface.co/handy-computer/whisper-large-v3-turbo-gguf/resolve/18ada752005f5fddef499256f9a458d0b37a203a/whisper-large-v3-turbo-Q5_K_M.gguf",
        size: 619_628_096,
        sha256: "06fc9923c09fb3ae878ea12c34d1be3ed18fad039ab14b4b045c7b6c40af56b2",
        min_memory_gb: 8,
    },
    ModelSpec {
        id: "qwen3-asr-1.7b",
        title: "Qwen3-ASR 1.7B",
        file: "Qwen3-ASR-1.7B-Q4_K_M.gguf",
        url: "https://huggingface.co/handy-computer/Qwen3-ASR-1.7B-gguf/resolve/0e0a596e3959c3f3f2ab7d443a5b6f0f4a4bba6f/Qwen3-ASR-1.7B-Q4_K_M.gguf",
        size: 1_319_830_496,
        sha256: "b7afe3674f653fa84f712ed2440353c6e7cf7f93697fef76b05a26538b24844e",
        min_memory_gb: 16,
    },
    ModelSpec {
        id: "cohere-transcribe-2-nano",
        title: "Cohere Transcribe 2 nano",
        file: "cohere-transcribe-2.0-nano-Q5_K_M.gguf",
        url: "https://huggingface.co/handy-computer/cohere-transcribe-2.0-nano-gguf/resolve/e964315c3683c5c767418452ccce0819f455ac11/cohere-transcribe-2.0-nano-Q5_K_M.gguf",
        size: 385_788_960,
        sha256: "b4777c482d026ef4f9b9df26692e41abf0a214cf4324ebbee86756e97c16286f",
        min_memory_gb: 8,
    },
    ModelSpec {
        id: "cohere-transcribe-2",
        title: "Cohere Transcribe 2",
        file: "cohere-transcribe-2.0-Q4_K_M.gguf",
        url: "https://huggingface.co/handy-computer/cohere-transcribe-2.0-gguf/resolve/c5ee570b152bafdede71a08da15a10526d889209/cohere-transcribe-2.0-Q4_K_M.gguf",
        size: 1_404_711_296,
        sha256: "27ce7f9d9a69bf00353e8d69a17a4a79f070fad993a3e836ab76514589da8890",
        min_memory_gb: 16,
    },
    ModelSpec {
        id: "voxtral-realtime",
        title: "Voxtral Realtime 4B",
        file: "Voxtral-Mini-4B-Realtime-2602-Q4_K_M.gguf",
        url: "https://huggingface.co/handy-computer/Voxtral-Mini-4B-Realtime-2602-gguf/resolve/7fd3d424fc558edca2c53808578b0541ef52a81a/Voxtral-Mini-4B-Realtime-2602-Q4_K_M.gguf",
        size: 2_830_493_984,
        sha256: "39dc1f65539373a406edea7490505822d77c12edff521744678717eef4da4723",
        min_memory_gb: 32,
    },
];

/// id 로 모델(모르는 id 면 기본 모델).
pub fn spec(id: &str) -> &'static ModelSpec {
    MODELS
        .iter()
        .find(|m| m.id == id)
        .or_else(|| MODELS.iter().find(|m| m.id == DEFAULT_MODEL))
        .unwrap_or(&MODELS[0])
}

/// 모델 폴더: 워크스페이스 상태 폴더(시험 격리 변수를 따른다) 아래 `voice-models`.
pub fn models_dir() -> Option<PathBuf> {
    crate::workspace::state_directory().map(|dir| dir.join("voice-models"))
}

pub fn model_path(spec: &ModelSpec) -> Option<PathBuf> {
    models_dir().map(|dir| dir.join(spec.file))
}

/// 받아 둔 모델인가(크기가 맞으면 — SHA-256 은 받을 때 확인했다).
pub fn is_downloaded(spec: &ModelSpec) -> bool {
    model_path(spec)
        .and_then(|p| std::fs::metadata(p).ok())
        .is_some_and(|m| m.len() == spec.size)
}

/// 받아 둔 모델을 지운다(받는 중인 `.part` 도).
pub fn delete_model(spec: &ModelSpec) {
    if let Some(path) = model_path(spec) {
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(part_path(&path));
    }
    engine().forget(spec);
}

fn part_path(path: &std::path::Path) -> PathBuf {
    path.with_extension("gguf.part")
}

/// 내려받기 하나(뒤 스레드). 진행률은 천분율.
pub struct Download {
    pub spec: &'static ModelSpec,
    permille: Arc<AtomicU32>,
    cancel: Arc<AtomicBool>,
    result: Arc<Mutex<Option<Result<(), String>>>>,
}

impl Download {
    /// 진행률 0.0~1.0.
    pub fn progress(&self) -> f32 {
        self.permille.load(Ordering::Relaxed) as f32 / 1000.0
    }

    /// 끝났으면 결과(한 번만 꺼낸다).
    pub fn take_result(&self) -> Option<Result<(), String>> {
        self.result.lock().ok()?.take()
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/*
 * 모델 내려받기
 *
 * 변경 전 정책 - (없음) 앱에 음성 모델이 없었다.
 * 변경 후 정책 - macOS 기본 `/usr/bin/curl` 로 커밋에 고정한 주소에서 `.part` 파일에 받는다(이어받기·3회 재시도,
 *   https 만). 끝나면 크기와 SHA-256 을 확인하고 이름을 바꾼다. 다르면 `.part` 를 지우고 실패로 끝낸다. 취소하면
 *   curl 을 끝내고 `.part` 는 남겨 다음에 이어받는다.
 * 변경 이유 - 모델(0.6~2.8GB)을 설치 파일에 넣지 않고 기기에 맞춰 받는다(2026-12-15).
 * 영향 범위 - 상태 폴더 `voice-models/` 만 쓴다. 바깥으로 보내는 것은 고정 주소로의 GET 뿐.
 */
pub fn download(spec: &'static ModelSpec) -> Download {
    match model_path(spec) {
        Some(target) => download_at(spec, target),
        None => {
            let done = download_at(spec, PathBuf::new());
            if let Ok(mut slot) = done.result.lock() {
                *slot = Some(Err("no state folder".into()));
            }
            done
        }
    }
}

/// 정해진 자리로 받는다(시험은 임시 폴더를 준다).
fn download_at(spec: &'static ModelSpec, target: PathBuf) -> Download {
    let permille = Arc::new(AtomicU32::new(0));
    let cancel = Arc::new(AtomicBool::new(false));
    let result = Arc::new(Mutex::new(None));
    if target.as_os_str().is_empty() {
        return Download {
            spec,
            permille,
            cancel,
            result,
        };
    }
    let (p, c, r) = (permille.clone(), cancel.clone(), result.clone());
    std::thread::spawn(move || {
        let outcome = run_download(spec, &target, &p, &c);
        if let Ok(mut slot) = r.lock() {
            *slot = Some(outcome);
        }
    });
    Download {
        spec,
        permille,
        cancel,
        result,
    }
}

fn run_download(
    spec: &ModelSpec,
    target: &std::path::Path,
    permille: &AtomicU32,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let dir = target.parent().ok_or("no state folder")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let part = part_path(target);
    let mut child = std::process::Command::new("/usr/bin/curl")
        .args([
            "-fsSL", "--proto", "=https", "--retry", "3", "-C", "-", "-o",
        ])
        .arg(&part)
        .arg(spec.url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let status = loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("cancelled".into());
        }
        let have = std::fs::metadata(&part).map_or(0, |m| m.len());
        permille.store(fraction(have, spec.size), Ordering::Relaxed);
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => std::thread::sleep(Duration::from_millis(200)),
            Err(e) => return Err(e.to_string()),
        }
    };
    if !status.success() {
        return Err(format!("curl exit {}", status.code().unwrap_or(-1)));
    }
    let have = std::fs::metadata(&part).map_or(0, |m| m.len());
    if have != spec.size || !sha256_matches(&part, spec.sha256) {
        let _ = std::fs::remove_file(&part);
        return Err("checksum mismatch".into());
    }
    std::fs::rename(&part, target).map_err(|e| e.to_string())?;
    permille.store(1000, Ordering::Relaxed);
    Ok(())
}

fn fraction(have: u64, total: u64) -> u32 {
    if total == 0 {
        return 0;
    }
    ((have.min(total) as u128 * 1000) / total as u128) as u32
}

fn sha256_matches(path: &std::path::Path, expected: &str) -> bool {
    use std::io::Read as _;
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut context = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf = vec![0u8; 1 << 20];
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => context.update(&buf[..n]),
            Err(_) => return false,
        }
    }
    let hex: String = context
        .finish()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    hex == expected
}

/// 전사 작업 스레드.
pub struct Engine {
    jobs: mpsc::Sender<Job>,
}

enum Job {
    Transcribe {
        model: PathBuf,
        pcm: Vec<f32>,
        reply: mpsc::Sender<Result<String, String>>,
    },
    Forget(PathBuf),
}

/// 앱 전체에서 하나.
pub fn engine() -> &'static Engine {
    static ENGINE: OnceLock<Engine> = OnceLock::new();
    ENGINE.get_or_init(|| {
        let (jobs, rx) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("voice-engine".into())
            .spawn(move || work(rx))
            .expect("voice engine thread");
        Engine { jobs }
    })
}

impl Engine {
    /// 16kHz mono 를 글자로(이 스레드를 막는다 — UI 스레드에서 부르지 않는다).
    pub fn transcribe(&self, spec: &ModelSpec, pcm: Vec<f32>) -> Result<String, String> {
        let model = model_path(spec).ok_or("no state folder")?;
        self.transcribe_at(model, pcm)
    }

    /// 정해진 모델 파일로 전사한다(시험은 임시 폴더의 파일을 준다).
    fn transcribe_at(&self, model: PathBuf, pcm: Vec<f32>) -> Result<String, String> {
        let (reply, rx) = mpsc::channel();
        self.jobs
            .send(Job::Transcribe { model, pcm, reply })
            .map_err(|_| "voice engine stopped".to_string())?;
        rx.recv().map_err(|_| "voice engine stopped".to_string())?
    }

    /// 읽어 둔 모델을 놓는다(지우거나 바꿀 때).
    pub fn forget(&self, spec: &ModelSpec) {
        if let Some(path) = model_path(spec) {
            let _ = self.jobs.send(Job::Forget(path));
        }
    }
}

fn work(rx: mpsc::Receiver<Job>) {
    transcribe_cpp::disable_logging();
    let mut loaded: Option<(PathBuf, transcribe_cpp::Session, transcribe_cpp::Model)> = None;
    for job in rx {
        match job {
            Job::Forget(path) => {
                if loaded.as_ref().is_some_and(|(p, _, _)| *p == path) {
                    loaded = None;
                }
            }
            Job::Transcribe { model, pcm, reply } => {
                if loaded.as_ref().is_none_or(|(p, _, _)| *p != model) {
                    loaded = None;
                    let made = transcribe_cpp::Model::load(&model)
                        .and_then(|m| m.session().map(|s| (model.clone(), s, m)));
                    match made {
                        Ok(set) => loaded = Some(set),
                        Err(e) => {
                            let _ = reply.send(Err(e.to_string()));
                            continue;
                        }
                    }
                }
                let Some((_, session, _)) = loaded.as_mut() else {
                    continue;
                };
                let _ = reply.send(run(session, &pcm));
            }
        }
    }
}

fn run(session: &mut transcribe_cpp::Session, pcm: &[f32]) -> Result<String, String> {
    if is_silent(pcm) {
        return Ok(String::new());
    }
    let options = transcribe_cpp::RunOptions {
        // 한국어 화면이면 한국어로 고정(짧은 말의 언어 오판 방지), 아니면 모델이 고른다.
        language: crate::l10n::is_korean().then(|| "ko".to_string()),
        ..Default::default()
    };
    let text = session.run(pcm, &options).map_err(|e| e.to_string())?.text;
    Ok(clean(&text))
}

/// 거의 소리가 없는 녹음(RMS 0.003 미만)은 전사하지 않는다 — 무음에서 문장을 지어내는 것을 막는다.
pub fn is_silent(pcm: &[f32]) -> bool {
    if pcm.len() < 16_000 / 4 {
        return true;
    }
    let energy = pcm.iter().map(|s| s * s).sum::<f32>() / pcm.len() as f32;
    energy.sqrt() < 0.003
}

/// 앞뒤 공백을 걷고, 무음·잡음에서 모델이 흔히 지어내는 문장 하나뿐이면 버린다.
pub fn clean(text: &str) -> String {
    const INVENTED: [&str; 6] = [
        "시청해 주셔서 감사합니다",
        "시청해주셔서 감사합니다",
        "구독과 좋아요 부탁드립니다",
        "MBC 뉴스",
        "Thank you for watching",
        "Thanks for watching",
    ];
    let trimmed = text.trim();
    let bare = trimmed.trim_end_matches(['.', '!', '。', ' ']);
    if INVENTED.iter().any(|p| bare.eq_ignore_ascii_case(p)) {
        return String::new();
    }
    trimmed.to_string()
}

/// 임의 표본률의 mono 를 16kHz 로(구간 평균 — 낮추는 방향은 간단한 저역 통과를 겸한다).
pub fn resample_to_16k(input: &[f32], rate: f64) -> Vec<f32> {
    if input.is_empty() || rate <= 0.0 {
        return Vec::new();
    }
    if (rate - 16_000.0).abs() < 0.5 {
        return input.to_vec();
    }
    let step = rate / 16_000.0;
    let out_len = (input.len() as f64 / step).floor() as usize;
    (0..out_len)
        .map(|i| {
            let start = i as f64 * step;
            if step >= 1.0 {
                let a = start.floor() as usize;
                let b = ((start + step).floor() as usize).clamp(a + 1, input.len());
                input[a..b].iter().sum::<f32>() / (b - a) as f32
            } else {
                // 올리는 방향: 선형 보간.
                let a = start.floor() as usize;
                let t = (start - a as f64) as f32;
                let x = input[a];
                let y = *input.get(a + 1).unwrap_or(&x);
                x + (y - x) * t
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_are_pinned_and_default_is_listed() {
        assert_eq!(spec(DEFAULT_MODEL).id, DEFAULT_MODEL);
        assert_eq!(spec("nope").id, DEFAULT_MODEL);
        for m in MODELS {
            assert!(m.url.starts_with("https://huggingface.co/"), "{}", m.id);
            assert!(
                !m.url.contains("/resolve/main/"),
                "{} must pin a commit",
                m.id
            );
            assert!(m.url.ends_with(m.file), "{}", m.id);
            assert_eq!(m.sha256.len(), 64, "{}", m.id);
        }
    }

    #[test]
    fn resampling_keeps_duration_and_level() {
        let one_second_48k = vec![0.5f32; 48_000];
        let out = resample_to_16k(&one_second_48k, 48_000.0);
        assert_eq!(out.len(), 16_000);
        assert!(out.iter().all(|s| (s - 0.5).abs() < 1e-6));
        assert_eq!(resample_to_16k(&[0.1; 160], 16_000.0).len(), 160);
        assert_eq!(resample_to_16k(&[0.1; 44_100], 44_100.0).len(), 16_000);
        assert_eq!(resample_to_16k(&[0.1; 8_000], 8_000.0).len(), 16_000);
        assert!(resample_to_16k(&[], 48_000.0).is_empty());
    }

    #[test]
    fn silence_and_invented_lines_are_dropped() {
        assert!(is_silent(&vec![0.0; 32_000]));
        assert!(is_silent(&[0.3; 100]), "too short to be speech");
        assert!(!is_silent(&vec![0.05; 32_000]));
        assert_eq!(clean("  시청해 주셔서 감사합니다. "), "");
        assert_eq!(clean("Thank you for watching!"), "");
        assert_eq!(clean(" 커밋 메시지 적어줘 "), "커밋 메시지 적어줘");
    }

    /// 실제 받기·전사 경로(네트워크·모델 필요 — 손으로만 돌린다). `BEAMLINK_VOICE_SEED_MODEL` = 받아 둔 기본 모델 파일,
    /// `BEAMLINK_VOICE_SAMPLE_WAV` = 16kHz mono 한국어 WAV. 임시 폴더에만 쓴다(실제 앱 상태 폴더를 건드리지 않음).
    /// 받기는 마지막 1MB 만 빠진 `.part` 를 두고 curl 이 이어받게 해 크기·SHA-256 확인·이름 바꾸기까지 지난다.
    #[test]
    #[ignore = "needs network and a downloaded model"]
    fn download_resume_and_transcribe_for_real() {
        let (Some(seed), Some(wav)) = (
            std::env::var_os("BEAMLINK_VOICE_SEED_MODEL"),
            std::env::var_os("BEAMLINK_VOICE_SAMPLE_WAV"),
        ) else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("beamlink-voice-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let spec = spec(DEFAULT_MODEL);
        let target = dir.join(spec.file);
        let bytes = std::fs::read(seed).unwrap();
        std::fs::write(part_path(&target), &bytes[..bytes.len() - (1 << 20)]).unwrap();
        let job = download_at(spec, target.clone());
        let outcome = loop {
            if let Some(result) = job.take_result() {
                break result;
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        assert_eq!(outcome, Ok(()));
        assert_eq!(std::fs::metadata(&target).unwrap().len(), spec.size);
        assert!(!part_path(&target).exists());
        let raw = std::fs::read(wav).unwrap();
        let at = raw.windows(4).position(|w| w == b"data").unwrap() + 8;
        let pcm: Vec<f32> = raw[at..]
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0)
            .collect();
        let started = std::time::Instant::now();
        let text = engine().transcribe_at(target.clone(), pcm).unwrap();
        eprintln!("transcribed in {:?}: {text}", started.elapsed());
        assert!(text.contains("회의"), "{text}");
        let _ = engine().jobs.send(Job::Forget(target));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn progress_fraction_is_clamped() {
        assert_eq!(fraction(0, 100), 0);
        assert_eq!(fraction(50, 100), 500);
        assert_eq!(fraction(200, 100), 1000);
        assert_eq!(fraction(5, 0), 0);
    }
}
