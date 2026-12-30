//! Host CLI 의 진단·verbose 로그 한 줄. Swift 는 세 가지 모양을 썼다:
//!
//! - [`JsonLogLine`]: `BeamLinkDiagnostics.JSONLogLine` — 값은 전부 문자열, `\` 와 `"` 만
//!   이스케이프한다(줄바꿈은 그대로 — Swift 원본 그대로).
//! - [`raw_event_line`]: `printRawEvent` — 값을 이미 JSON 으로 만든 조각을 그대로 잇는다.
//!   문자열 값은 [`json_string`](`jsonString`: `\`·`"`·`\n`·`\r` 이스케이프)으로 감싼다.
//! - 전송 계층 stderr 진단(`beamlink_msquic_*`)은 beamlink-quic 이 이미 낸다.
//!
//! 출력처는 [`LogOutput`] 으로 주입한다 — 기본은 stdout(줄마다 flush), 시험은 메모리나
//! 임시 폴더 파일을 쓴다.

use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// Swift `JSONLogLine`: `{"event":"…","k":"v",…}` — 필드 순서는 넘긴 순서 그대로.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonLogLine<'a> {
    pub event: &'a str,
    pub fields: Vec<(&'a str, String)>,
}

impl<'a> JsonLogLine<'a> {
    pub fn new(event: &'a str, fields: Vec<(&'a str, String)>) -> Self {
        Self { event, fields }
    }

    pub fn render(&self) -> String {
        let mut out = String::from("{\"event\":\"");
        out.push_str(&escape_log(self.event));
        out.push('"');
        for (key, value) in &self.fields {
            out.push_str(",\"");
            out.push_str(&escape_log(key));
            out.push_str("\":\"");
            out.push_str(&escape_log(value));
            out.push('"');
        }
        out.push('}');
        out
    }
}

/// `JSONLogLine.escape`: `\` → `\\`, `"` → `\"` 만.
fn escape_log(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Swift `RealQuicListenerWaitMode.escapeJSONString`: `\`·`"`·LF·CR 만 이스케이프.
pub fn escape_json_string(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

/// Swift `jsonString`: [`escape_json_string`] 을 따옴표로 감싼다.
pub fn json_string(value: &str) -> String {
    format!("\"{}\"", escape_json_string(value))
}

/// Swift `printRawEvent`: 값 조각(이미 JSON)을 그대로 잇는다. 필드가 없으면
/// `{"event":"…"}`.
pub fn raw_event_line(event: &str, raw_fields: &[(&str, String)]) -> String {
    if raw_fields.is_empty() {
        return format!("{{\"event\":\"{event}\"}}");
    }
    let body = raw_fields
        .iter()
        .map(|(key, value)| format!("\"{key}\":{value}"))
        .collect::<Vec<_>>()
        .join(",");
    format!("{{\"event\":\"{event}\",{body}}}")
}

/// 로그 한 줄(줄바꿈 제외)을 받는 곳.
pub type LineSink = Arc<dyn Fn(&str) + Send + Sync>;

/// stdout(또는 주입한 곳)으로 한 줄씩 낸다. 복제본끼리 같은 출력처를 쓴다.
#[derive(Clone)]
pub struct LogOutput {
    sink: LineSink,
}

impl LogOutput {
    /// Swift `print` + `fflush(stdout)`.
    pub fn stdout() -> Self {
        Self::from_sink(Arc::new(|line: &str| {
            let mut stdout = std::io::stdout().lock();
            let _ = writeln!(stdout, "{line}");
            let _ = stdout.flush();
        }))
    }

    /// stderr 한 줄(`TerminalPairingQR` 출력처).
    pub fn stderr() -> Self {
        Self::from_sink(Arc::new(|line: &str| {
            let mut stderr = std::io::stderr().lock();
            let _ = writeln!(stderr, "{line}");
        }))
    }

    pub fn from_sink(sink: LineSink) -> Self {
        Self { sink }
    }

    /// 파일 끝에 덧붙인다(로그 위치 주입). 폴더는 호출자가 만든다.
    pub fn append_to_file(path: &Path) -> std::io::Result<Self> {
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        let file: Mutex<File> = Mutex::new(file);
        Ok(Self::from_sink(Arc::new(move |line: &str| {
            let mut file = file.lock().unwrap_or_else(PoisonError::into_inner);
            let _ = writeln!(file, "{line}");
            let _ = file.flush();
        })))
    }

    /// 메모리에 모은다(시험용). 두 번째 값으로 모인 줄을 읽는다.
    pub fn memory() -> (Self, Arc<Mutex<Vec<String>>>) {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let sink_lines = lines.clone();
        let output = Self::from_sink(Arc::new(move |line: &str| {
            sink_lines
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(line.to_string());
        }));
        (output, lines)
    }

    pub fn line(&self, line: &str) {
        (self.sink)(line);
    }

    /// Swift `log(event, fields:)`.
    pub fn log(&self, event: &str, fields: Vec<(&str, String)>) {
        self.line(&JsonLogLine::new(event, fields).render());
    }

    /// Swift `printRawEvent`.
    pub fn raw(&self, event: &str, raw_fields: &[(&str, String)]) {
        self.line(&raw_event_line(event, raw_fields));
    }
}

/// Swift `CLIVerboseState`: `--verbose` 와 stdin `setVerbose` 가 함께 바꾸는 값.
#[derive(Debug, Clone, Default)]
pub struct VerboseState(Arc<AtomicBool>);

impl VerboseState {
    pub fn new(enabled: bool) -> Self {
        Self(Arc::new(AtomicBool::new(enabled)))
    }

    pub fn value(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    pub fn set(&self, enabled: bool) {
        self.0.store(enabled, Ordering::SeqCst);
    }
}

/// 폴 루프 오류는 내용이 바뀔 때만 한 줄(`beamlink_real_msquic_poll_error`) — 같은
/// 조건이 5ms 마다 되풀이돼 수천 줄이 쌓이던 것을 막은 Swift 규칙(main.swift:3997-4009).
#[derive(Debug, Default)]
pub struct PollErrorLog {
    last: Option<String>,
}

impl PollErrorLog {
    /// 새 내용이면 true(호출자가 한 줄 낸다), 직전과 같으면 false.
    pub fn should_log(&mut self, description: &str) -> bool {
        if self.last.as_deref() == Some(description) {
            return false;
        }
        self.last = Some(description.to_string());
        true
    }
}
