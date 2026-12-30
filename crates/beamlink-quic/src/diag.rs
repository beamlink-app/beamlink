//! stderr 한 줄 JSON 진단. 이벤트 이름·필드는 Swift 와 같다.
//!
//! - [`Diagnostics::always`]: verbose 와 무관한 줄(스트림 분류, 프레임 드롭,
//!   송신 스트림 없음, 영상·파일·터미널 스트림 개설/ready).
//! - [`Diagnostics::verbose`]: Swift `logControlTransport` — verbose 일 때만.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::ffi::{QuicStatus, status_hex};

/// 진단 한 줄(줄바꿈 제외)을 받는 출력처. 기본은 stderr.
pub type DiagnosticSink = Arc<dyn Fn(&str) + Send + Sync>;

pub(crate) struct Diagnostics {
    verbose: AtomicBool,
    sink: DiagnosticSink,
}

impl Diagnostics {
    pub(crate) fn new(verbose: bool, sink: Option<DiagnosticSink>) -> Self {
        Self {
            verbose: AtomicBool::new(verbose),
            sink: sink.unwrap_or_else(|| Arc::new(write_stderr)),
        }
    }

    pub(crate) fn set_verbose(&self, enabled: bool) {
        self.verbose.store(enabled, Ordering::Relaxed);
    }

    pub(crate) fn is_verbose(&self) -> bool {
        self.verbose.load(Ordering::Relaxed)
    }

    pub(crate) fn always(&self, line: &str) {
        (self.sink)(line);
    }

    /// Swift `writeDiagnostic(event:status:)`.
    pub(crate) fn status(&self, event: &str, status: QuicStatus) {
        self.always(&format!(
            "{{\"event\":\"{event}\",\"status\":\"{}\"}}",
            status_hex(status)
        ));
    }

    /// Swift `logControlTransport(event:fields:)` — 값은 전부 문자열.
    pub(crate) fn verbose(&self, event: &str, fields: &[(&str, String)]) {
        if !self.is_verbose() {
            return;
        }
        self.always(&render_fields(event, fields));
    }
}

pub(crate) fn render_fields(event: &str, fields: &[(&str, String)]) -> String {
    let body: Vec<String> = fields
        .iter()
        .map(|(key, value)| format!("\"{key}\":\"{}\"", escape_json_string(value)))
        .collect();
    if body.is_empty() {
        format!("{{\"event\":\"{event}\"}}")
    } else {
        format!("{{\"event\":\"{event}\",{}}}", body.join(","))
    }
}

/// Swift `escapeJSONString`: `\` `"` `\n` `\r` 만 이스케이프한다.
pub(crate) fn escape_json_string(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

fn write_stderr(line: &str) {
    use std::io::Write;
    let mut stderr = std::io::stderr().lock();
    let _ = writeln!(stderr, "{line}");
}

#[cfg(test)]
pub(crate) mod capture {
    use std::sync::{Arc, Mutex};

    use super::DiagnosticSink;

    /// 테스트용: 진단 줄을 모아 둔다.
    pub(crate) fn sink() -> (DiagnosticSink, Arc<Mutex<Vec<String>>>) {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let target = Arc::clone(&lines);
        let sink: DiagnosticSink = Arc::new(move |line: &str| {
            target.lock().unwrap().push(line.to_string());
        });
        (sink, lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verbose_lines_are_suppressed_by_default() {
        let (sink, lines) = capture::sink();
        let diagnostics = Diagnostics::new(false, Some(sink));
        diagnostics.verbose(
            "beamlink_msquic_control_send_start",
            &[("type", "PING".into())],
        );
        assert!(lines.lock().unwrap().is_empty());
        diagnostics.set_verbose(true);
        diagnostics.verbose(
            "beamlink_msquic_control_send_start",
            &[("type", "PING".into())],
        );
        assert_eq!(
            lines.lock().unwrap().as_slice(),
            [r#"{"event":"beamlink_msquic_control_send_start","type":"PING"}"#]
        );
    }

    #[test]
    fn status_line_uses_unpadded_lowercase_hex() {
        let (sink, lines) = capture::sink();
        let diagnostics = Diagnostics::new(false, Some(sink));
        diagnostics.status(
            "beamlink_msquic_video_stream_opened",
            crate::ffi::QUIC_STATUS_PENDING,
        );
        diagnostics.status("beamlink_msquic_video_stream_ready", 0);
        assert_eq!(
            lines.lock().unwrap().as_slice(),
            [
                r#"{"event":"beamlink_msquic_video_stream_opened","status":"0xfffffffe"}"#,
                r#"{"event":"beamlink_msquic_video_stream_ready","status":"0x0"}"#,
            ]
        );
    }

    #[test]
    fn escaping_matches_swift_four_characters_only() {
        assert_eq!(
            escape_json_string("a\\b\"c\nd\re\tf/"),
            "a\\\\b\\\"c\\nd\\re\tf/"
        );
        assert_eq!(render_fields("x", &[]), r#"{"event":"x"}"#);
    }
}
