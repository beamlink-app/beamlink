//! 통합 시험 공용 도우미 — 가짜 시스템, curl 응답 라우터, 인코딩 도구.
#![allow(dead_code)]

use beamlink_usage::fake::{FakeSys, config_url, http_reply};
use beamlink_usage::http::CURL;
use beamlink_usage::sys::RunOutput;
use beamlink_usage::time::utc_ms;

pub const HOME: &str = "/tmp/home";

/// 시험 기준 시각(2026-06-04 12:00:00 UTC, 목요일).
pub fn now() -> i64 {
    utc_ms(2026, 6, 4, 12, 0, 0, 0)
}

pub fn sys() -> FakeSys {
    FakeSys::new(HOME, now())
}

pub fn home(rel: &str) -> String {
    format!("{HOME}/{rel}")
}

pub fn data_dir() -> String {
    home("Library/Application Support/BeamLink/ai-usage")
}

/// curl 요청은 URL 에 `needle`이 든 첫 경로로 답하고(없으면 500), 그 밖의 실행은 실패.
pub fn router(
    routes: Vec<(&'static str, String, u16)>,
) -> impl Fn(&[&str], Option<&str>) -> Option<RunOutput> + Send + Sync + 'static {
    move |argv, stdin| {
        if argv.first() == Some(&CURL) {
            let url = config_url(stdin.unwrap_or_default()).unwrap_or_default();
            for (needle, body, status) in &routes {
                if url.contains(needle) {
                    return http_reply(body, *status);
                }
            }
            return http_reply("{}", 500);
        }
        Some(RunOutput::fail())
    }
}

/// 200 응답 경로.
pub fn ok(needle: &'static str, body: &str) -> (&'static str, String, u16) {
    (needle, body.to_string(), 200)
}

/// 기록된 모든 argv 에 비밀이 없음을 확인한다.
pub fn assert_no_secret_in_argv(sys: &FakeSys, secrets: &[&str]) {
    for call in sys.calls() {
        let joined = call.argv.join(" ");
        for secret in secrets {
            assert!(
                !joined.contains(secret),
                "secret leaked into argv: {joined}"
            );
        }
        assert!(
            call.argv[0].starts_with('/'),
            "relative binary: {}",
            call.argv[0]
        );
    }
}

/// 표준 base64 인코딩(시험 입력 만들기용).
pub fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for index in 0..4 {
            if index <= chunk.len() {
                out.push(TABLE[((n >> (18 - 6 * index)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// `%XX` 디코딩(`decodeURIComponent`).
pub fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' && at + 3 <= bytes.len() {
            out.push(u8::from_str_radix(&text[at + 1..at + 3], 16).unwrap());
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(out).unwrap()
}
