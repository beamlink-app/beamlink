//! 페이지↔앱 브리지 형식. WebKit 없이 시험한다.
//!
//! 페이지(`bridge.js`)는 `{"id":n,"verb":"a.b","args":…}` JSON 문자열을 보내고, 앱은 `{"ok":true,"value":…}` 또는
//! `{"ok":false,"error":{"code":…,"message":…}}` JSON 문자열로 답한다. 이벤트는 앱이
//! `window.__beamlinkEvent(name, payload)` 를 부르는 스크립트로 밀어 넣는다.
//!
//! 외부 확장을 지원하지 않으므로 표면은 우리가 쓴 내장 페이지뿐이다 — 외부 API
//! 모양을 맞출 필요가 없고, verb 는 그 기능을 만들 때 하나씩 더한다.

use beamlink_protocol::Json;

use super::rules::MAX_MESSAGE_BYTES;

/// 문서 시작 때 페이지에 넣는 스크립트.
pub const BRIDGE_JS: &str = include_str!("bridge.js");

/// 페이지 요청 하나.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub id: u64,
    pub verb: String,
    pub args: Json,
}

/// 답할 수 없는 요청·실패한 요청.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeError {
    pub code: &'static str,
    pub message: String,
}

impl BridgeError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn unknown_verb(verb: &str) -> Self {
        Self::new("unknown-verb", format!("unknown verb {verb}"))
    }

    pub fn bad_args(message: impl Into<String>) -> Self {
        Self::new("bad-args", message)
    }
}

/// verb 이름: 점으로 나눈 조각마다 영문 소문자로 시작하는 영문·숫자, 전체 64자까지.
pub fn valid_verb(verb: &str) -> bool {
    verb.len() <= 64
        && verb.split('.').all(|part| {
            let mut bytes = part.bytes();
            bytes.next().is_some_and(|b| b.is_ascii_lowercase())
                && bytes.all(|b| b.is_ascii_alphanumeric())
        })
}

/// 메시지 본문(JSON 문자열) → 요청. 크기·형식·verb 이름을 검사한다.
pub fn parse_request(body: &str) -> Result<Request, BridgeError> {
    if body.len() > MAX_MESSAGE_BYTES {
        return Err(BridgeError::new(
            "too-large",
            format!("message exceeds {MAX_MESSAGE_BYTES} bytes"),
        ));
    }
    let json = beamlink_protocol::parse_json(body.as_bytes())
        .map_err(|_| BridgeError::new("bad-message", "message is not JSON"))?;
    let id = json
        .get("id")
        .and_then(Json::integer)
        .and_then(|id| u64::try_from(id).ok())
        .ok_or_else(|| BridgeError::new("bad-message", "id must be a non-negative integer"))?;
    let verb = json
        .get("verb")
        .and_then(Json::as_str)
        .filter(|verb| valid_verb(verb))
        .ok_or_else(|| BridgeError::new("bad-message", "verb is missing or malformed"))?
        .to_string();
    let args = json.get("args").cloned().unwrap_or(Json::Null);
    Ok(Request { id, verb, args })
}

/// 성공 답.
pub fn reply_ok(value: &Json) -> String {
    Json::Object(vec![
        ("ok".into(), Json::Bool(true)),
        ("value".into(), value.clone()),
    ])
    .to_compact_string()
}

/// 실패 답.
pub fn reply_err(error: &BridgeError) -> String {
    Json::Object(vec![
        ("ok".into(), Json::Bool(false)),
        (
            "error".into(),
            Json::Object(vec![
                ("code".into(), Json::String(error.code.into())),
                ("message".into(), Json::String(error.message.clone())),
            ]),
        ),
    ])
    .to_compact_string()
}

/// 결과 하나를 답 문자열로.
pub fn reply(result: &Result<Json, BridgeError>) -> String {
    match result {
        Ok(value) => reply_ok(value),
        Err(error) => reply_err(error),
    }
}

/// 이벤트를 페이지에 밀어 넣는 스크립트(이름·내용은 JSON 으로 이스케이프). 브리지가 없으면 아무 일도 없다.
pub fn event_script(name: &str, payload: &Json) -> String {
    format!(
        "window.__beamlinkEvent && window.__beamlinkEvent({}, {});",
        Json::String(name.into()).to_compact_string(),
        payload.to_compact_string()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_parse_and_reject_bad_shapes() {
        let ok = parse_request(r#"{"id":7,"verb":"storage.get","args":{"key":"draft"}}"#).unwrap();
        assert_eq!(ok.id, 7);
        assert_eq!(ok.verb, "storage.get");
        assert_eq!(ok.args.get("key").and_then(Json::as_str), Some("draft"));
        let no_args = parse_request(r#"{"id":1,"verb":"host.info"}"#).unwrap();
        assert_eq!(no_args.args, Json::Null);
        for bad in [
            "not json",
            r#"{"verb":"host.info"}"#,
            r#"{"id":-1,"verb":"host.info"}"#,
            r#"{"id":1}"#,
            r#"{"id":1,"verb":"Host.info"}"#,
            r#"{"id":1,"verb":"host..info"}"#,
            r#"{"id":1,"verb":"host.info()"}"#,
        ] {
            assert_eq!(parse_request(bad).unwrap_err().code, "bad-message", "{bad}");
        }
        let huge = format!(
            r#"{{"id":1,"verb":"a","args":"{}"}}"#,
            "x".repeat(MAX_MESSAGE_BYTES)
        );
        assert_eq!(parse_request(&huge).unwrap_err().code, "too-large");
    }

    #[test]
    fn replies_and_events_are_escaped_json() {
        assert_eq!(
            reply_ok(&Json::String("a\"b".into())),
            r#"{"ok":true,"value":"a\"b"}"#
        );
        assert_eq!(
            reply_err(&BridgeError::unknown_verb("x.y")),
            r#"{"ok":false,"error":{"code":"unknown-verb","message":"unknown verb x.y"}}"#
        );
        // 이름은 JSON 문자열 하나로만 들어간다(따옴표·`/` 이스케이프 — 앱 JSON 은 `/` 를 `\/` 로 쓴다).
        let script = event_script("theme.changed\");alert(1);//", &Json::Null);
        assert_eq!(
            script,
            r#"window.__beamlinkEvent && window.__beamlinkEvent("theme.changed\");alert(1);\/\/", null);"#
        );
        assert!(BRIDGE_JS.contains("messageHandlers.beamlink"));
    }
}
