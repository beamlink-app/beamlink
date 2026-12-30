//! HTTP — `/usr/bin/curl`을 고정 argv 로 실행하고 url·method·header·data 는 stdin 의 curl config 로만 넘긴다.
//!
//! 그래서 토큰·키가 프로세스 목록(argv)에 나타나지 않는다. 응답 끝에 `--write-out`으로
//! `\n<HTTP 코드> <retry-after>`를 붙여 상태를 읽는다.
//!
//! 판정:
//! - 429: retry-after(초, 또는 HTTP 날짜, 없거나 0 이하면 5분)까지 그 host 를 다시 부르지 않는다.
//!   쿨다운 중에는 curl 을 실행하지 않고 바로 [`HttpError::RateLimited`]를 돌려준다.
//! - 401·403: [`HttpError::Auth`] — 제공자가 "Sign in to …"로 보여 준다.
//! - 그 밖의 2xx 가 아닌 코드·curl 실패·JSON 아님: [`HttpError::Failed`].
//!
//! 오류 값에는 문장을 넣지 않는다 — 요청 내용(비밀 포함)이 오류·로그로 새지 않게 한다.

use beamlink_protocol::{Json, parse_json};

use crate::sys::Sys;
use crate::time;
use crate::values::js_number_str;

/// curl 경로.
pub const CURL: &str = "/usr/bin/curl";

/// curl argv(바뀌지 않는다 — 요청마다 달라지는 값은 모두 stdin config).
pub const CURL_ARGV: [&str; 10] = [
    CURL,
    "--silent",
    "--show-error",
    "--location",
    "--max-time",
    "20",
    "--write-out",
    "\n%{http_code} %header{retry-after}",
    "--config",
    "-",
];

/// curl 실행 제한 시간(ms). `--max-time 20`보다 길게 둔다.
pub const HTTP_TIMEOUT_MS: u64 = 25_000;

/// retry-after 가 없을 때의 기본 쿨다운.
pub const DEFAULT_RATE_LIMIT_MS: i64 = 5 * 60 * 1000;

/// 요청 하나.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

impl Request {
    pub fn get(url: impl Into<String>) -> Self {
        Request {
            url: url.into(),
            method: "GET".to_string(),
            headers: Vec::new(),
            body: None,
        }
    }

    pub fn post(url: impl Into<String>, body: impl Into<String>) -> Self {
        Request {
            url: url.into(),
            method: "POST".to_string(),
            headers: Vec::new(),
            body: Some(body.into()),
        }
    }

    pub fn header(mut self, key: &str, value: impl Into<String>) -> Self {
        self.headers.push((key.to_string(), value.into()));
        self
    }
}

/// 요청 실패의 종류.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HttpError {
    /// 429 — 이 시각(ms)까지 기다린다.
    RateLimited { until_ms: i64 },
    /// 401·403.
    Auth,
    /// 그 밖의 실패.
    Failed,
}

/// curl config 문자열: `url`·`request`·`header`·`data`를 따옴표 안에 이스케이프해 넣는다.
pub fn curl_config(request: &Request) -> String {
    let mut lines = vec![
        format!("url = \"{}\"", escape(&request.url)),
        format!("request = \"{}\"", escape(&request.method)),
    ];
    for (key, value) in &request.headers {
        lines.push(format!(
            "header = \"{}\"",
            escape(&format!("{key}: {value}"))
        ));
    }
    if let Some(body) = &request.body {
        lines.push(format!("data = \"{}\"", escape(body)));
    }
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

/// curl config 따옴표 문자열 이스케이프: `\`·`"`·줄바꿈(`\n`·`\r`) — 값이 config 줄을 끊고 다른 옵션을
/// 끼워 넣지 못하게 한다.
pub fn escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

/// URL 의 host(`https://host/…`의 세 번째 조각).
pub fn host_of(url: &str) -> String {
    url.split('/')
        .nth(2)
        .filter(|host| !host.is_empty())
        .unwrap_or(url)
        .to_string()
}

/// retry-after 값 → 기다릴 밀리초. 양수 초, 미래의 HTTP 날짜, 아니면 5분.
pub fn retry_after_ms(value: &str, now_ms: i64) -> i64 {
    let value = value.trim();
    if !value.is_empty()
        && let Some(seconds) = js_number_str(value)
        && seconds > 0.0
    {
        return (seconds * 1000.0) as i64;
    }
    if let Some(at) = time::parse_date_text(value)
        && at > now_ms
    {
        return at - now_ms;
    }
    DEFAULT_RATE_LIMIT_MS
}

/// curl 출력(바디 + `\n<코드> <retry-after>`)을 판정한다. 429 면 쿨다운 끝 시각을 담는다.
pub fn parse_output(stdout: &str, now_ms: i64) -> Result<Json, HttpError> {
    let trimmed = stdout.trim_end();
    let split = trimmed.rfind('\n').ok_or(HttpError::Failed)?;
    let tail = trimmed[split + 1..].trim();
    let (status_text, retry_after) = tail
        .split_once(char::is_whitespace)
        .map_or((tail, ""), |(code, rest)| (code, rest.trim()));
    let status: u32 = status_text.parse().map_err(|_| HttpError::Failed)?;
    if status == 429 {
        return Err(HttpError::RateLimited {
            until_ms: now_ms + retry_after_ms(retry_after, now_ms),
        });
    }
    if status == 401 || status == 403 {
        return Err(HttpError::Auth);
    }
    if !(200..300).contains(&status) {
        return Err(HttpError::Failed);
    }
    let body = &trimmed[..split];
    let body = if body.is_empty() { "{}" } else { body };
    parse_json(body.as_bytes()).map_err(|_| HttpError::Failed)
}

/// 요청을 보내고 JSON 바디를 돌려준다. host 쿨다운을 지킨다.
pub fn send(sys: &dyn Sys, request: &Request) -> Result<Json, HttpError> {
    let host = host_of(&request.url);
    let now = sys.now_ms();
    if let Some(until) = sys.cooldowns().until(&host)
        && now < until
    {
        return Err(HttpError::RateLimited { until_ms: until });
    }
    let output = sys
        .run(&CURL_ARGV, Some(&curl_config(request)), HTTP_TIMEOUT_MS)
        .ok_or(HttpError::Failed)?;
    if output.status != 0 {
        return Err(HttpError::Failed);
    }
    let result = parse_output(&output.stdout, now);
    if let Err(HttpError::RateLimited { until_ms }) = result {
        sys.cooldowns().set(&host, until_ms);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_escapes_quotes_backslashes_and_newlines() {
        let request = Request::post("https://example.test/a?b=\"c\"", "{\"k\":\"v\\n\"}")
            .header("Authorization", "Bearer x\ny");
        assert_eq!(
            curl_config(&request),
            "url = \"https://example.test/a?b=\\\"c\\\"\"\nrequest = \"POST\"\nheader = \"Authorization: Bearer x\\ny\"\ndata = \"{\\\"k\\\":\\\"v\\\\n\\\"}\"\n"
        );
        assert_eq!(
            curl_config(&Request::get("https://h/x")),
            "url = \"https://h/x\"\nrequest = \"GET\"\n"
        );
    }

    #[test]
    fn output_status_rules() {
        let now = 1_000_000;
        assert_eq!(
            parse_output("{\"a\":1}\n200 ", now)
                .unwrap()
                .get("a")
                .and_then(Json::integer),
            Some(1)
        );
        assert_eq!(parse_output("\n204", now), Ok(Json::Object(Vec::new())));
        assert_eq!(
            parse_output("{}\n429 238", now),
            Err(HttpError::RateLimited {
                until_ms: now + 238_000
            })
        );
        assert_eq!(
            parse_output("{}\n429 ", now),
            Err(HttpError::RateLimited {
                until_ms: now + DEFAULT_RATE_LIMIT_MS
            })
        );
        assert_eq!(
            parse_output("{}\n429 0", now),
            Err(HttpError::RateLimited {
                until_ms: now + DEFAULT_RATE_LIMIT_MS
            })
        );
        assert_eq!(parse_output("{}\n401", now), Err(HttpError::Auth));
        assert_eq!(parse_output("{}\n403", now), Err(HttpError::Auth));
        assert_eq!(parse_output("{}\n500", now), Err(HttpError::Failed));
        assert_eq!(parse_output("not json\n200", now), Err(HttpError::Failed));
        assert_eq!(parse_output("200", now), Err(HttpError::Failed));
    }

    #[test]
    fn retry_after_accepts_http_dates() {
        let now = time::utc_ms(2015, 10, 21, 7, 0, 0, 0);
        assert_eq!(
            retry_after_ms("Wed, 21 Oct 2015 07:28:00 GMT", now),
            28 * 60_000
        );
        assert_eq!(
            retry_after_ms("Wed, 21 Oct 2015 06:28:00 GMT", now),
            DEFAULT_RATE_LIMIT_MS
        );
        assert_eq!(retry_after_ms("1.5", now), 1500);
        assert_eq!(
            host_of("https://api.anthropic.com/api/oauth/usage"),
            "api.anthropic.com"
        );
    }
}
