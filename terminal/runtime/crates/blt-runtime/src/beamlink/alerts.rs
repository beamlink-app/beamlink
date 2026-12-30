//! herdr's semantic notifications, handed to the BeamLink Host.

/*
 * BeamLink: herdr 알림을 Host로 넘기는 통로
 *
 * 변경 전 정책 - herdr의 "끝남"·"입력 필요"·notification.show 알림은 herdr 화면 클라이언트
 *   (client shell)에만 갔다. BeamLink 런타임에는 그런 클라이언트가 없어(Mac 앱과 폰은 터미널을
 *   붙일 뿐이다) 알림이 모두 버려졌고, 폰 푸시는 Mac 앱이 상태 변화를 따로 계산해 보냈다.
 * 변경 후 정책 - herdr 서버가 알림을 만들면 publish()로 이 통로에 넣고, dispatcher가 받아
 *   pane을 BeamLink 터미널 id로 바꿔 `agent.alert` 이벤트로 Host·Mac 앱에 방송한다.
 *   듣는 쪽이 없으면(install 전) publish는 false를 돌려 herdr가 원래대로 판단한다.
 * 변경 이유 - 폰 푸시를 herdr의 알림 판정으로 보내라는 사용자 지시(2026-11-11).
 * 영향 범위 - 런타임 → Host 이벤트에 `agent.alert`가 추가된다. 모르는 이벤트를 무시하는
 *   예전 Host·폰은 영향 없다.
 */

use std::sync::mpsc::Sender;

use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertKind {
    /// An agent went from working (or blocked) to idle.
    Finished,
    /// An agent is waiting for the person (approval, question).
    NeedsAttention,
    /// `notification.show` from any program on the herdr socket.
    Custom,
}

impl AlertKind {
    pub fn wire(self) -> &'static str {
        match self {
            Self::Finished => "finished",
            Self::NeedsAttention => "needs_attention",
            Self::Custom => "custom",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alert {
    pub kind: AlertKind,
    /// herdr's public pane id. None for `notification.show`, which names no pane.
    pub pane_id: Option<String>,
    /// The agent label herdr uses for the pane (`claude`, `xita`, a hook-reported label).
    pub agent: Option<String>,
    pub title: String,
    pub body: Option<String>,
}

// The herdr server and the dispatcher share one process; tests get a sink per
// thread so parallel tests that expect "nobody listens" are not disturbed.
#[cfg(not(test))]
static SINK: std::sync::Mutex<Option<Sender<Alert>>> = std::sync::Mutex::new(None);

#[cfg(test)]
thread_local! {
    static SINK: std::cell::RefCell<Option<Sender<Alert>>> = const { std::cell::RefCell::new(None) };
}

fn with_sink<R>(f: impl FnOnce(&mut Option<Sender<Alert>>) -> R) -> R {
    #[cfg(not(test))]
    {
        let mut guard = SINK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        f(&mut guard)
    }
    #[cfg(test)]
    {
        SINK.with(|sink| f(&mut sink.borrow_mut()))
    }
}

/// The dispatcher starts listening. A later call replaces the receiver.
pub fn install(sender: Sender<Alert>) {
    with_sink(|sink| *sink = Some(sender));
}

/// Whether someone receives alerts (then `notification.show` has a target).
pub fn listening() -> bool {
    with_sink(|sink| sink.is_some())
}

/// Hands an alert to the dispatcher. False when nobody listens.
pub fn publish(alert: Alert) -> bool {
    with_sink(|sink| {
        let Some(sender) = sink.as_ref() else {
            return false;
        };
        if sender.send(alert).is_ok() {
            return true;
        }
        // The dispatcher is gone: stop claiming delivery.
        *sink = None;
        false
    })
}

/// The `agent.alert` event for the Host. `terminal_id` is the BeamLink terminal
/// the pane belongs to (None for a custom notification).
pub fn event_json(alert: &Alert, terminal_id: Option<&str>) -> Value {
    json!({
        "type": "agent.alert",
        "kind": alert.kind.wire(),
        "terminalId": terminal_id,
        "agent": alert.agent,
        "title": alert.title,
        "body": alert.body,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn finished() -> Alert {
        Alert {
            kind: AlertKind::Finished,
            pane_id: Some("w1-1".into()),
            agent: Some("xita".into()),
            title: "xita finished".into(),
            body: Some("project".into()),
        }
    }

    #[test]
    fn nothing_is_delivered_before_the_dispatcher_listens() {
        assert!(!listening());
        assert!(!publish(finished()));
    }

    #[test]
    fn an_installed_receiver_gets_each_alert() {
        let (tx, rx) = mpsc::channel();
        install(tx);
        assert!(listening());
        assert!(publish(finished()));
        assert_eq!(rx.try_recv().unwrap(), finished());
    }

    #[test]
    fn a_gone_receiver_stops_the_claim_of_delivery() {
        let (tx, rx) = mpsc::channel();
        install(tx);
        drop(rx);
        assert!(!publish(finished()));
        assert!(!listening());
    }

    #[test]
    fn the_event_names_the_terminal_and_keeps_title_and_body() {
        let event = event_json(&finished(), Some("ws-7"));
        assert_eq!(
            event,
            json!({
                "type": "agent.alert",
                "kind": "finished",
                "terminalId": "ws-7",
                "agent": "xita",
                "title": "xita finished",
                "body": "project",
            })
        );
        let custom = Alert {
            kind: AlertKind::Custom,
            pane_id: None,
            agent: None,
            title: "build failed".into(),
            body: None,
        };
        let event = event_json(&custom, None);
        assert_eq!(event["kind"], "custom");
        assert_eq!(event["terminalId"], Value::Null);
    }
}
