//! 시스템 경계 — 환경 변수, 파일, 외부 프로그램 실행, 지금 시각을 [`Sys`] 하나로 모은다.
//!
//! 수집 로직은 이 트레이트만 거치므로 시험에서는 가짜([`crate::fake::FakeSys`])로 바꿔 끼운다.
//! 외부 프로그램은 절대 경로 argv 로만 실행하고, 비밀값(토큰·키)은 argv 에 넣지 않고 stdin 으로만
//! 넘긴다. 실행 결과의 stderr 는 버린다 — 오류 문장에 자격증명이 섞여 들어오지 않게 한다.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use beamlink_protocol::parse_json;

use crate::values::V;

/// 외부 프로그램 실행 결과.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunOutput {
    /// 종료 코드(신호로 끝나면 -1).
    pub status: i32,
    pub stdout: String,
}

impl RunOutput {
    pub fn ok(stdout: impl Into<String>) -> Self {
        RunOutput {
            status: 0,
            stdout: stdout.into(),
        }
    }

    pub fn fail() -> Self {
        RunOutput {
            status: 1,
            stdout: String::new(),
        }
    }
}

/// host 별 429 쿨다운(그 시각 전에는 같은 host 를 부르지 않는다). 같은 [`Sys`]를 쓰는 수집끼리 공유한다.
#[derive(Debug, Default)]
pub struct Cooldowns(Mutex<HashMap<String, i64>>);

impl Cooldowns {
    /// 그 host 의 쿨다운 끝 시각(ms). 없으면 `None`.
    pub fn until(&self, host: &str) -> Option<i64> {
        self.0.lock().ok()?.get(host).copied()
    }

    pub fn set(&self, host: &str, until_ms: i64) {
        if let Ok(mut map) = self.0.lock() {
            map.insert(host.to_string(), until_ms);
        }
    }
}

/// 수집 로직이 쓰는 시스템 기능.
pub trait Sys: Send + Sync {
    /// 환경 변수(비어 있으면 `None`).
    fn env(&self, key: &str) -> Option<String>;
    /// 파일 전체를 UTF-8 로 읽는다(없거나 못 읽으면 `None`).
    fn read_file(&self, path: &str) -> Option<String>;
    /// 폴더를 만든다(`mkdir -p`). `mode`가 있으면 그 권한으로 맞춘다.
    fn ensure_dir(&self, path: &str, mode: Option<u32>) -> std::io::Result<()>;
    /// 원자적 쓰기: 같은 폴더의 `<path>.tmp`에 쓰고 `path`로 이름을 바꾼다. `mode`가 있으면 내용을
    /// 쓰기 전에 tmp 파일을 그 권한으로 맞춘다(비밀이 넓은 권한으로 디스크에 닿는 순간이 없게).
    fn write_file_atomic(
        &self,
        path: &str,
        contents: &str,
        mode: Option<u32>,
    ) -> std::io::Result<()>;
    /// PATH 와 흔한 설치 위치에서 CLI 실행 파일의 절대 경로를 찾는다(셸 실행 없음).
    fn find_bin(&self, name: &str) -> Option<String>;
    /// 외부 프로그램을 실행한다. 제한 시간을 넘기면 끝내고 `None`.
    fn run(&self, argv: &[&str], stdin: Option<&str>, timeout_ms: u64) -> Option<RunOutput>;
    /// stdio JSON-RPC CLI 에 요청 줄을 보내고 `expect_id` 응답 줄을 받으면 프로세스를 종료한다.
    fn run_jsonrpc(
        &self,
        argv: &[&str],
        requests: &[&str],
        expect_id: u64,
        timeout_ms: u64,
    ) -> Option<String>;
    /// 지금 시각(epoch ms).
    fn now_ms(&self) -> i64;
    /// 그 순간의 지역 UTC 오프셋(초). `HH:MM` 표시에만 쓴다.
    fn utc_offset_secs(&self, at_ms: i64) -> i32;
    /// host 별 429 쿨다운 저장소.
    fn cooldowns(&self) -> &Cooldowns;
}

/// 실제 시스템. 앱은 하나를 만들어 팝오버 수집과 백그라운드 갱신이 함께 쓰게 한다(쿨다운 공유).
#[derive(Debug, Default)]
pub struct RealSys {
    home: Option<String>,
    cooldowns: Cooldowns,
}

impl RealSys {
    /// 프로세스 환경의 `HOME`을 쓴다.
    pub fn new() -> Self {
        RealSys::default()
    }

    /// `HOME`만 바꿔 쓴다(시험·격리용). 다른 환경 변수는 프로세스 것을 그대로 읽는다.
    pub fn with_home(home: impl Into<String>) -> Self {
        RealSys {
            home: Some(home.into()),
            cooldowns: Cooldowns::default(),
        }
    }
}

impl Sys for RealSys {
    fn env(&self, key: &str) -> Option<String> {
        if key == "HOME"
            && let Some(home) = &self.home
        {
            return Some(home.clone());
        }
        std::env::var(key).ok().filter(|value| !value.is_empty())
    }

    fn read_file(&self, path: &str) -> Option<String> {
        if path.is_empty() {
            return None;
        }
        let bytes = std::fs::read(path).ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }

    fn ensure_dir(&self, path: &str, mode: Option<u32>) -> std::io::Result<()> {
        std::fs::create_dir_all(path)?;
        if let Some(mode) = mode {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
        }
        Ok(())
    }

    fn write_file_atomic(
        &self,
        path: &str,
        contents: &str,
        mode: Option<u32>,
    ) -> std::io::Result<()> {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let tmp = format!("{path}.tmp");
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        if let Some(mode) = mode {
            options.mode(mode);
        }
        let result = (|| {
            let mut file = options.open(&tmp)?;
            if let Some(mode) = mode {
                // 이미 있던 tmp 는 open 의 mode 가 먹지 않으므로 내용을 쓰기 전에 다시 맞춘다.
                file.set_permissions(std::fs::Permissions::from_mode(mode))?;
            }
            file.write_all(contents.as_bytes())?;
            file.sync_all()?;
            std::fs::rename(&tmp, path)
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        result
    }

    fn find_bin(&self, name: &str) -> Option<String> {
        use std::os::unix::fs::PermissionsExt;
        let mut dirs: Vec<String> = self
            .env("PATH")
            .unwrap_or_default()
            .split(':')
            .filter(|dir| !dir.is_empty())
            .map(str::to_string)
            .collect();
        dirs.extend(
            ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"]
                .iter()
                .map(|dir| (*dir).to_string()),
        );
        if let Some(home) = self.env("HOME") {
            dirs.extend(
                [
                    ".local/bin",
                    ".bun/bin",
                    ".cargo/bin",
                    ".volta/bin",
                    ".npm-global/bin",
                    ".local/share/fnm/aliases/default/bin",
                    "Library/Application Support/fnm/aliases/default/bin",
                    ".nvm/current/bin",
                    ".local/share/mise/shims",
                    ".asdf/shims",
                    ".amp/bin",
                ]
                .iter()
                .map(|rel| format!("{home}/{rel}")),
            );
        }
        dirs.into_iter()
            .map(|dir| Path::new(&dir).join(name))
            .find(|path| {
                std::fs::metadata(path)
                    .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
            })
            .map(|path| path.to_string_lossy().into_owned())
    }

    fn run(&self, argv: &[&str], stdin: Option<&str>, timeout_ms: u64) -> Option<RunOutput> {
        let (program, args) = argv.split_first()?;
        let mut child = Command::new(program)
            .args(args)
            .env("PATH", child_path(program, self.env("PATH").as_deref()))
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
            let text = text.to_string();
            std::thread::spawn(move || {
                let _ = pipe.write_all(text.as_bytes());
            });
        }
        let mut stdout = child.stdout.take()?;
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut buffer = Vec::new();
            let _ = stdout.read_to_end(&mut buffer);
            let _ = sender.send(buffer);
        });
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
            }
        };
        // 자식이 끝났어도 손자 프로세스(로그인 셸이 띄운 것)가 stdout 을 잡고 있을 수 있어 끝까지 기다리지 않는다.
        let wait = deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(200));
        let bytes = receiver.recv_timeout(wait).ok()?;
        Some(RunOutput {
            status: status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&bytes).into_owned(),
        })
    }

    fn run_jsonrpc(
        &self,
        argv: &[&str],
        requests: &[&str],
        expect_id: u64,
        timeout_ms: u64,
    ) -> Option<String> {
        let (program, args) = argv.split_first()?;
        let mut child = Command::new(program)
            .args(args)
            .env("PATH", child_path(program, self.env("PATH").as_deref()))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut stdin = child.stdin.take()?;
        for req in requests {
            if stdin.write_all(req.as_bytes()).is_err() || stdin.write_all(b"\n").is_err() {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
        let _ = stdin.flush();
        let stdout = child.stdout.take()?;
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let mut found = None;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            match receiver.recv_timeout(left) {
                Ok(line) => {
                    if let Ok(json) = parse_json(line.as_bytes())
                        && V::of(&json).get("id").num() == Some(expect_id as f64)
                    {
                        found = Some(line);
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        drop(stdin);
        let _ = child.kill();
        let _ = child.wait();
        found
    }

    fn now_ms(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis() as i64)
    }

    fn utc_offset_secs(&self, at_ms: i64) -> i32 {
        // libc(unsafe) 대신 /bin/date 로 그 순간의 오프셋(+0900 꼴)을 읽는다. TZ 환경 변수도 따른다.
        let seconds = at_ms.div_euclid(1000).to_string();
        self.run(&["/bin/date", "-r", &seconds, "+%z"], None, 3000)
            .filter(|output| output.status == 0)
            .and_then(|output| parse_utc_offset(output.stdout.trim()))
            .unwrap_or(0)
    }

    fn cooldowns(&self) -> &Cooldowns {
        &self.cooldowns
    }
}

/*
 * CLI 를 실행할 때의 PATH
 * 변경 전 정책 - 앱의 PATH 를 그대로 물려줬다. Finder·Dock 으로 연 앱의 PATH 는 시스템 폴더뿐이라, `#!/usr/bin/env node`
 *   로 시작하는 CLI(npm 으로 깐 `bl` 등)는 실행 파일을 찾고도 `node` 를 못 찾아 실패했다("로그인 필요"로 보였다).
 * 변경 후 정책 - 실행 파일이 있는 폴더를 PATH 맨 앞에 더한다(npm 전역 CLI 옆에 그 node 가 있다). Homebrew 폴더도 뒤에 더한다.
 * 변경 이유 - 앱을 어떻게 열었든 사용량이 같은 결과로 보이게.
 * 영향 범위 - 사용량 수집이 부르는 외부 프로그램의 PATH 만.
 */
fn child_path(program: &str, inherited: Option<&str>) -> String {
    let own = Path::new(program)
        .parent()
        .map(|dir| dir.to_string_lossy().into_owned())
        .filter(|dir| !dir.is_empty());
    let inherited = inherited.unwrap_or("/usr/bin:/bin:/usr/sbin:/sbin");
    let mut dirs: Vec<&str> = Vec::new();
    for dir in own
        .as_deref()
        .into_iter()
        .chain(inherited.split(':'))
        .chain(["/opt/homebrew/bin", "/usr/local/bin"])
    {
        if !dir.is_empty() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs.join(":")
}

/// `+0900`·`-0330` 꼴 오프셋을 초로.
pub fn parse_utc_offset(text: &str) -> Option<i32> {
    let bytes = text.as_bytes();
    if bytes.len() != 5 || !bytes[1..].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let hours: i32 = text[1..3].parse().ok()?;
    let minutes: i32 = text[3..5].parse().ok()?;
    let total = hours * 3600 + minutes * 60;
    match bytes[0] {
        b'+' => Some(total),
        b'-' => Some(-total),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets_parse() {
        assert_eq!(parse_utc_offset("+0900"), Some(32_400));
        assert_eq!(parse_utc_offset("-0330"), Some(-12_600));
        assert_eq!(parse_utc_offset("0900"), None);
    }

    /// 앱처럼 짧은 PATH 에서도 옆에 있는 인터프리터를 찾는다(`#!/usr/bin/env node` 로 시작하는 CLI).
    #[test]
    fn a_script_finds_the_interpreter_next_to_it() {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            child_path("/n/bin/bl", Some("/usr/bin:/bin")),
            "/n/bin:/usr/bin:/bin:/opt/homebrew/bin:/usr/local/bin"
        );
        let dir = std::env::temp_dir().join(format!("bl-usage-path-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, text) in [
            ("bl-fake-node", "#!/bin/sh\necho ran\n"),
            ("bl-fake-cli", "#!/usr/bin/env bl-fake-node\n"),
        ] {
            let path = dir.join(name);
            std::fs::write(&path, text).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let cli = dir.join("bl-fake-cli").to_string_lossy().into_owned();
        let output = RealSys::new().run(&[&cli], None, 5_000).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!((output.status, output.stdout.trim()), (0, "ran"));
    }

    #[test]
    fn cooldowns_remember_per_host() {
        let cooldowns = Cooldowns::default();
        cooldowns.set("api.anthropic.com", 10);
        assert_eq!(cooldowns.until("api.anthropic.com"), Some(10));
        assert_eq!(cooldowns.until("chatgpt.com"), None);
    }
}
