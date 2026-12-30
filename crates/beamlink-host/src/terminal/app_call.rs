//! `app.call` 중개(원격 머신 3단계 C): Host 가 원격 연결의 앱 소유 기능 요청을 부모 앱(Host CLI 를 자식으로 띄운
//! BeamLink 앱)에 stdout 줄 이벤트로 넘기고, 앱이 stdin 줄 명령 `appCallReply` 로 답하면 기다리던 요청을 깨운다.
//!
//! - 넘기는 줄: `{"event":"beamlink_app_call","callId":…,"deviceId":…,"method":…,"params":{…}}`.
//! - 답: `{"command":"appCallReply","callId":…,"ok":true,"data":…}` 또는 `{…"ok":false,"code":…,"message":…}`.
//! - 시한 [`APP_CALL_TIMEOUT`](30초) 안에 답이 없으면 `API_TIMEOUT`. 늦게 온 답은 버린다.
//! - 대기 수는 연결마다 브리지가 [`super::MAX_APP_CALLS_PER_LINK`] 로 막는다(이 중개기는 그 합만큼만 쥔다).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use beamlink_protocol::Json;

use super::bridge::{AppCallError, AppCallHandler, success_envelope};

/// 부모 앱의 답을 기다리는 시한.
pub const APP_CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// stdout 줄 이벤트 이름.
pub const APP_CALL_EVENT: &str = "beamlink_app_call";
/// stdin 답 명령 이름.
pub const APP_CALL_REPLY_COMMAND: &str = "appCallReply";

/// 한 줄을 부모 앱으로 내보내는 곳(stdout).
pub type LineOutput = Arc<dyn Fn(String) + Send + Sync>;

/// Host 프로세스 하나의 `app.call` 중개기.
pub struct AppCallBroker {
    output: LineOutput,
    timeout: Duration,
    next: AtomicU64,
    pending: Mutex<HashMap<String, SyncSender<String>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl AppCallBroker {
    pub fn new(output: LineOutput) -> Self {
        Self::with_timeout(output, APP_CALL_TIMEOUT)
    }

    /// 시한을 정해 만든다(시험).
    pub fn with_timeout(output: LineOutput, timeout: Duration) -> Self {
        Self {
            output,
            timeout,
            next: AtomicU64::new(1),
            pending: Mutex::new(HashMap::new()),
        }
    }

    /// 앱의 답(TERMINAL_RESPONSE 봉투 원문)을 기다리던 호출에 넘긴다. 기다리는 호출이 없으면(늦은 답) false.
    pub fn reply(&self, call_id: &str, envelope: String) -> bool {
        match lock(&self.pending).remove(call_id) {
            Some(waiter) => waiter.try_send(envelope).is_ok(),
            None => false,
        }
    }

    /// 기다리는 호출 수(시험·진단).
    pub fn pending(&self) -> usize {
        lock(&self.pending).len()
    }
}

/// 부모 앱으로 내보내는 줄.
pub fn call_line(call_id: &str, device_id: Option<&str>, method: &str, params: &Json) -> String {
    let text = |value: &str| Json::String(value.to_string());
    Json::Object(vec![
        ("event".into(), text(APP_CALL_EVENT)),
        ("callId".into(), text(call_id)),
        ("deviceId".into(), device_id.map_or(Json::Null, text)),
        ("method".into(), text(method)),
        ("params".into(), params.clone()),
    ])
    .to_compact_string()
}

/// 기기 종류 알림 줄 이벤트 이름(B5).
pub const DEVICE_KIND_EVENT: &str = "beamlink_device_kind";

/// `{"event":"beamlink_device_kind","deviceId":…,"kind":…}` — 답을 기다리지 않는 알림.
pub fn device_kind_line(device_id: &str, kind: &str) -> String {
    let text = |value: &str| Json::String(value.to_string());
    Json::Object(vec![
        ("event".into(), text(DEVICE_KIND_EVENT)),
        ("deviceId".into(), text(device_id)),
        ("kind".into(), text(kind)),
    ])
    .to_compact_string()
}

/// stdin `appCallReply` 줄(JSON 객체) → (callId, 응답 봉투). 형식이 틀리면 `None`.
pub fn reply_from_command(command: &Json) -> Option<(String, String)> {
    let call_id = command
        .get("callId")
        .and_then(Json::as_str)
        .filter(|id| !id.is_empty())?
        .to_string();
    let ok = match command.get("ok")? {
        Json::Bool(ok) => *ok,
        _ => return None,
    };
    let envelope = if ok {
        success_envelope(command.get("data").unwrap_or(&Json::Null))
    } else {
        let text = |key: &str, default: &str| {
            Json::String(
                command
                    .get(key)
                    .and_then(Json::as_str)
                    .filter(|value| !value.is_empty())
                    .unwrap_or(default)
                    .to_string(),
            )
        };
        Json::Object(vec![
            ("ok".into(), Json::Bool(false)),
            (
                "error".into(),
                Json::Object(vec![
                    ("code".into(), text("code", "APP_ERROR")),
                    (
                        "message".into(),
                        text("message", "the app could not answer"),
                    ),
                ]),
            ),
        ])
        .to_compact_string()
    };
    Some((call_id, envelope))
}

impl AppCallHandler for AppCallBroker {
    fn call(
        &self,
        device_id: Option<&str>,
        method: &str,
        params: &Json,
    ) -> Result<String, AppCallError> {
        let call_id = format!("call-{}", self.next.fetch_add(1, Ordering::Relaxed));
        let (sender, receiver) = mpsc::sync_channel(1);
        lock(&self.pending).insert(call_id.clone(), sender);
        (self.output)(call_line(&call_id, device_id, method, params));
        match receiver.recv_timeout(self.timeout) {
            Ok(envelope) => Ok(envelope),
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {
                // 막 도착한 답이 이긴다.
                if lock(&self.pending).remove(&call_id).is_none()
                    && let Ok(envelope) = receiver.try_recv()
                {
                    return Ok(envelope);
                }
                Err(AppCallError::Timeout)
            }
        }
    }

    fn device_kind(&self, device_id: &str, kind: &str) {
        (self.output)(device_kind_line(device_id, kind));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use beamlink_protocol::parse_json;

    #[test]
    fn lines_and_replies_round_trip() {
        let lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let sink = Arc::clone(&lines);
        let broker = Arc::new(AppCallBroker::new(Arc::new(move |line| {
            lock(&sink).push(line)
        })));
        let calling = Arc::clone(&broker);
        let call = std::thread::spawn(move || {
            calling.call(
                Some("dev"),
                "sidebar.get",
                &parse_json(br#"{"x":1}"#).unwrap(),
            )
        });
        let mut line = None;
        for _ in 0..200 {
            line = lock(&lines).first().cloned();
            if line.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let event = parse_json(line.expect("call line").as_bytes()).unwrap();
        assert_eq!(
            event.get("event").and_then(Json::as_str),
            Some(APP_CALL_EVENT)
        );
        assert_eq!(event.get("deviceId").and_then(Json::as_str), Some("dev"));
        assert_eq!(
            event.get("method").and_then(Json::as_str),
            Some("sidebar.get")
        );
        assert_eq!(
            event
                .get("params")
                .and_then(|p| p.get("x"))
                .and_then(Json::integer),
            Some(1)
        );
        let call_id = event
            .get("callId")
            .and_then(Json::as_str)
            .unwrap()
            .to_string();
        let reply = parse_json(
            format!(
                r#"{{"command":"appCallReply","callId":"{call_id}","ok":true,"data":{{"a":2}}}}"#
            )
            .as_bytes(),
        )
        .unwrap();
        let (id, envelope) = reply_from_command(&reply).unwrap();
        assert!(broker.reply(&id, envelope));
        assert_eq!(
            call.join().unwrap(),
            Ok(r#"{"ok":true,"data":{"a":2}}"#.to_string())
        );
        assert_eq!(broker.pending(), 0);
        // 늦은 답은 버린다.
        assert!(!broker.reply(&id, "{}".into()));
    }

    #[test]
    fn unanswered_calls_time_out_and_errors_keep_codes() {
        let broker = AppCallBroker::with_timeout(Arc::new(|_| {}), Duration::from_millis(50));
        assert_eq!(
            broker.call(None, "sidebar.get", &Json::Object(Vec::new())),
            Err(AppCallError::Timeout)
        );
        assert_eq!(broker.pending(), 0);
        let failed = parse_json(
            br#"{"command":"appCallReply","callId":"c","ok":false,"code":"FORBIDDEN","message":"no \"x\""}"#,
        )
        .unwrap();
        let (_, envelope) = reply_from_command(&failed).unwrap();
        let parsed = parse_json(envelope.as_bytes()).unwrap();
        assert_eq!(
            parsed
                .get("error")
                .and_then(|e| e.get("code"))
                .and_then(Json::as_str),
            Some("FORBIDDEN")
        );
        assert_eq!(
            parsed
                .get("error")
                .and_then(|e| e.get("message"))
                .and_then(Json::as_str),
            Some("no \"x\"")
        );
        assert!(reply_from_command(&parse_json(br#"{"callId":"","ok":true}"#).unwrap()).is_none());
        assert!(reply_from_command(&parse_json(br#"{"callId":"c"}"#).unwrap()).is_none());
    }
}
