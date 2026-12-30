//! 시험용 가짜 [`Sys`] — 파일은 메모리에 두고, 외부 프로그램 실행은 넘겨받은 처리기로 답하며,
//! 모든 argv·stdin·쓰기를 기록해 시험이 "비밀이 argv 에 없다"·"어떤 경로를 읽었다"를 확인하게 한다.
//! 앱의 화면 시험에서도 실제 네트워크 없이 수집 결과를 만들 때 쓸 수 있다.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

use crate::sys::{Cooldowns, RunOutput, Sys};

/// 외부 프로그램 처리기: (argv, stdin) → 결과. `None`이면 시간 초과처럼 다룬다.
pub type RunHandler = Box<dyn Fn(&[&str], Option<&str>) -> Option<RunOutput> + Send + Sync>;

/// 기록된 실행 한 번.
#[derive(Clone, Debug)]
pub struct Call {
    pub argv: Vec<String>,
    pub stdin: Option<String>,
}

/// 기록된 원자적 쓰기 한 번.
#[derive(Clone, Debug)]
pub struct Written {
    pub path: String,
    pub contents: String,
    pub mode: Option<u32>,
}

/// 가짜 시스템.
pub struct FakeSys {
    env: HashMap<String, String>,
    bins: HashMap<String, String>,
    files: Mutex<HashMap<String, String>>,
    dirs: Mutex<Vec<(String, Option<u32>)>>,
    writes: Mutex<Vec<Written>>,
    reads: Mutex<Vec<String>>,
    calls: Mutex<Vec<Call>>,
    handler: RunHandler,
    now: AtomicI64,
    offset_secs: i32,
    fail_writes: AtomicBool,
    cooldowns: Cooldowns,
}

impl FakeSys {
    /// `HOME`과 지금 시각만 정한 가짜. 외부 프로그램은 모두 실패한다.
    pub fn new(home: &str, now_ms: i64) -> Self {
        let mut env = HashMap::new();
        env.insert("HOME".to_string(), home.to_string());
        FakeSys {
            env,
            bins: HashMap::new(),
            files: Mutex::new(HashMap::new()),
            dirs: Mutex::new(Vec::new()),
            writes: Mutex::new(Vec::new()),
            reads: Mutex::new(Vec::new()),
            calls: Mutex::new(Vec::new()),
            handler: Box::new(|_, _| Some(RunOutput::fail())),
            now: AtomicI64::new(now_ms),
            offset_secs: 0,
            fail_writes: AtomicBool::new(false),
            cooldowns: Cooldowns::default(),
        }
    }

    pub fn env(mut self, key: &str, value: &str) -> Self {
        self.env.insert(key.to_string(), value.to_string());
        self
    }

    pub fn bin(mut self, name: &str, path: &str) -> Self {
        self.bins.insert(name.to_string(), path.to_string());
        self
    }

    pub fn without_env(mut self, key: &str) -> Self {
        self.env.remove(key);
        self
    }

    pub fn file(self, path: &str, contents: &str) -> Self {
        self.put_file(path, contents);
        self
    }

    pub fn offset(mut self, secs: i32) -> Self {
        self.offset_secs = secs;
        self
    }

    pub fn on_run(
        mut self,
        handler: impl Fn(&[&str], Option<&str>) -> Option<RunOutput> + Send + Sync + 'static,
    ) -> Self {
        self.handler = Box::new(handler);
        self
    }

    pub fn put_file(&self, path: &str, contents: &str) {
        if let Ok(mut files) = self.files.lock() {
            files.insert(path.to_string(), contents.to_string());
        }
    }

    pub fn file_text(&self, path: &str) -> Option<String> {
        self.files.lock().ok()?.get(path).cloned()
    }

    pub fn set_now(&self, now_ms: i64) {
        self.now.store(now_ms, Ordering::SeqCst);
    }

    /// 이후 쓰기를 모두 실패시킨다.
    pub fn fail_writes(&self, fail: bool) {
        self.fail_writes.store(fail, Ordering::SeqCst);
    }

    pub fn calls(&self) -> Vec<Call> {
        self.calls
            .lock()
            .map(|calls| calls.clone())
            .unwrap_or_default()
    }

    pub fn writes(&self) -> Vec<Written> {
        self.writes
            .lock()
            .map(|writes| writes.clone())
            .unwrap_or_default()
    }

    pub fn reads(&self) -> Vec<String> {
        self.reads
            .lock()
            .map(|reads| reads.clone())
            .unwrap_or_default()
    }

    pub fn dirs(&self) -> Vec<(String, Option<u32>)> {
        self.dirs
            .lock()
            .map(|dirs| dirs.clone())
            .unwrap_or_default()
    }

    /// 지금까지 curl 에 넘긴 config(stdin) 목록.
    pub fn curl_configs(&self) -> Vec<String> {
        self.calls()
            .into_iter()
            .filter(|call| call.argv.first().is_some_and(|p| p == crate::http::CURL))
            .filter_map(|call| call.stdin)
            .collect()
    }
}

impl Sys for FakeSys {
    fn env(&self, key: &str) -> Option<String> {
        self.env.get(key).filter(|value| !value.is_empty()).cloned()
    }

    fn read_file(&self, path: &str) -> Option<String> {
        if let Ok(mut reads) = self.reads.lock() {
            reads.push(path.to_string());
        }
        self.file_text(path)
    }

    fn ensure_dir(&self, path: &str, mode: Option<u32>) -> std::io::Result<()> {
        if self.fail_writes.load(Ordering::SeqCst) {
            return Err(std::io::Error::other("write disabled"));
        }
        if let Ok(mut dirs) = self.dirs.lock() {
            dirs.push((path.to_string(), mode));
        }
        Ok(())
    }

    fn write_file_atomic(
        &self,
        path: &str,
        contents: &str,
        mode: Option<u32>,
    ) -> std::io::Result<()> {
        if self.fail_writes.load(Ordering::SeqCst) {
            return Err(std::io::Error::other("write disabled"));
        }
        if let Ok(mut writes) = self.writes.lock() {
            writes.push(Written {
                path: path.to_string(),
                contents: contents.to_string(),
                mode,
            });
        }
        self.put_file(path, contents);
        Ok(())
    }

    fn find_bin(&self, name: &str) -> Option<String> {
        self.bins.get(name).cloned()
    }

    fn run(&self, argv: &[&str], stdin: Option<&str>, _timeout_ms: u64) -> Option<RunOutput> {
        if let Ok(mut calls) = self.calls.lock() {
            calls.push(Call {
                argv: argv.iter().map(|arg| arg.to_string()).collect(),
                stdin: stdin.map(str::to_string),
            });
        }
        (self.handler)(argv, stdin)
    }

    fn run_jsonrpc(
        &self,
        argv: &[&str],
        requests: &[&str],
        expect_id: u64,
        timeout_ms: u64,
    ) -> Option<String> {
        let payload = requests.join("\n");
        let output = self.run(argv, Some(&payload), timeout_ms)?;
        if output.status != 0 {
            return None;
        }
        output.stdout.lines().find_map(|line| {
            let json = beamlink_protocol::parse_json(line.as_bytes()).ok()?;
            (crate::values::V::of(&json).get("id").num() == Some(expect_id as f64))
                .then(|| line.to_string())
        })
    }

    fn now_ms(&self) -> i64 {
        self.now.load(Ordering::SeqCst)
    }

    fn utc_offset_secs(&self, _at_ms: i64) -> i32 {
        self.offset_secs
    }

    fn cooldowns(&self) -> &Cooldowns {
        &self.cooldowns
    }
}

/// curl config(stdin)에서 `url = "…"` 값을 꺼낸다.
pub fn config_url(config: &str) -> Option<String> {
    config
        .lines()
        .find_map(|line| line.strip_prefix("url = \""))
        .and_then(|rest| rest.strip_suffix('"'))
        .map(str::to_string)
}

/// curl `--write-out` 꼴 응답: 바디 + `\n<status>`.
pub fn http_reply(body: &str, status: u16) -> Option<RunOutput> {
    Some(RunOutput::ok(format!("{body}\n{status}")))
}
