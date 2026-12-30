//! 페어링 승인(Swift `HostController` 의 pendingPairingRequest 흐름).
//!
//! CLI 가 `beamlink_pairing_request` 를 내면 메인 창에 승인 시트를 띄우고 30초를 센다.
//! 만료나 응답 없이 닫기는 CLI 에 아무것도 보내지 않는다 — CLI 자체 30초 만료가 거절한다.

use beamlink_protocol::Json;
use gpui::{App, AsyncApp, Global};
use std::time::Duration;

use crate::app_log;
use crate::host_controller::{CommandValue, bool_value, send_command, string_value};
use crate::host_state::LogLevel;

const TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, PartialEq)]
struct Pending {
    id: String,
    device_name: String,
}

#[derive(Default)]
pub struct PairingState {
    pending: Option<Pending>,
}

impl Global for PairingState {}

fn pending(cx: &App) -> Option<Pending> {
    cx.try_global::<PairingState>()
        .and_then(|state| state.pending.clone())
}

/// `beamlink_pairing_request` 의 필수 필드(requestId·deviceName·fingerprint). 하나라도 없으면 None.
/// 폰이 스스로 밝힌 지문은 있는지만 본다 — 보여 주지도 믿지도 않는다.
fn parse_request(json: &Json) -> Option<Pending> {
    let id = string_value(json.get("requestId"))?;
    let device_name = string_value(json.get("deviceName"))?;
    string_value(json.get("fingerprint"))?;
    Some(Pending { id, device_name })
}

/// 승인된 `beamlink_pairing_result` 에서 신뢰 목록에 쓸 값(id, 이름, 지문, tokenHash). tokenHash 가
/// 없으면 쓰지 않는다 — Host 가 연결마다 토큰 해시로 확인하므로 해시 없는 항목은 쓸모가 없다.
#[derive(Debug, PartialEq)]
struct ApprovedDevice {
    id: String,
    name: String,
    fingerprint: String,
    token_hash: String,
}

fn approved_device(json: &Json) -> Option<ApprovedDevice> {
    if !bool_value(json.get("approved")) {
        return None;
    }
    Some(ApprovedDevice {
        id: string_value(json.get("deviceId"))?,
        token_hash: string_value(json.get("tokenHash"))?,
        name: string_value(json.get("deviceName")).unwrap_or_else(|| "Unknown device".into()),
        fingerprint: string_value(json.get("fingerprint")).unwrap_or_default(),
    })
}

/// 응답·만료가 지금 대기 중인 요청에 해당하는지 — 이미 다른 요청으로 바뀌었으면 늦은 것은 버린다.
fn is_current(pending: Option<&Pending>, id: &str) -> bool {
    pending.is_some_and(|p| p.id == id)
}

pub fn request(cx: &mut App, json: &Json) {
    let Some(Pending { id, device_name }) = parse_request(json) else {
        app_log::add(
            cx,
            LogLevel::Warning,
            "Pairing request event missing fields — ignored",
        );
        return;
    };
    // 이전 요청의 시트가 남아 있으면 닫는다(응답 없음).
    cancel_pending(cx);
    cx.set_global(PairingState {
        pending: Some(Pending {
            id: id.clone(),
            device_name: device_name.clone(),
        }),
    });
    app_log::add(
        cx,
        LogLevel::Info,
        format!("Pairing request from {device_name} — awaiting user decision (30s)"),
    );
    let alert = crate::alerts::pair_request(&device_name);
    let app = cx.to_async();
    let answered_id = id.clone();
    crate::shell::with_main_window(cx, move |window, _| {
        alert.show(window, move |choice| {
            let id = answered_id.clone();
            let _ = app.update(|cx| {
                // 만료·새 요청으로 이미 바뀌었으면 늦은 응답은 버린다.
                if is_current(pending(cx).as_ref(), &id) {
                    respond(cx, choice == 0);
                }
            });
        });
    });
    crate::shell::show_main(cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        cx.background_executor().timer(TIMEOUT).await;
        let _ = cx.update(|cx| timeout(cx, &id));
    })
    .detach();
}

fn timeout(cx: &mut App, id: &str) {
    let current = pending(cx);
    if !is_current(current.as_ref(), id) {
        return;
    }
    let Some(request) = current else { return };
    cancel_pending(cx);
    app_log::add(
        cx,
        LogLevel::Warning,
        format!("Pairing request from {} timed out", request.device_name),
    );
}

/// 먼저 대기를 지우고(시트 닫힘) 결정을 CLI 에 보낸다.
fn respond(cx: &mut App, approve: bool) {
    let Some(request) = pending(cx) else {
        return;
    };
    cancel_pending(cx);
    send_command(
        cx,
        &[
            ("command", CommandValue::Text("pairingRespond")),
            ("requestId", CommandValue::Text(&request.id)),
            ("approve", CommandValue::Bool(approve)),
        ],
    );
    app_log::add(
        cx,
        LogLevel::Info,
        format!(
            "Pairing {} by user: {}",
            if approve { "approved" } else { "rejected" },
            request.device_name
        ),
    );
}

/// CLI 에 결정을 보내지 않고 대기만 지운다. 떠 있는 시트도 닫는다.
pub fn cancel_pending(cx: &mut App) {
    if pending(cx).is_none() {
        return;
    }
    cx.set_global(PairingState::default());
    crate::shell::with_main_window(cx, |window, _| crate::macos::end_sheet(window));
}

/// Host 가 화면 QR 의 1회용 비밀로 승인했다는 결과 사유.
const OFFER_REASON: &str = "offer";

/// 대기 취소는 **이름**이 같을 때만(Swift 와 같은 의미론). QR 비밀로 끝난 승인이면 화면 QR 을 새
/// 비밀로 바꾼다(그 비밀은 Host 가 이미 태웠다).
pub fn result(cx: &mut App, json: &Json) {
    let device_name =
        string_value(json.get("deviceName")).unwrap_or_else(|| "Unknown device".into());
    let reason = string_value(json.get("reason")).unwrap_or_else(|| "unknown".into());
    if bool_value(json.get("approved")) && reason == OFFER_REASON {
        crate::host_controller::renew_pairing_offer(cx);
    }
    if bool_value(json.get("approved")) {
        if let Some(device) = approved_device(json) {
            crate::trust_store::add_paired(
                cx,
                &device.id,
                &device.name,
                &device.fingerprint,
                &device.token_hash,
            );
            cx.global_mut::<crate::host_state::HostState>()
                .connected_device_id = Some(device.id);
        }
        app_log::add(
            cx,
            LogLevel::Success,
            format!("Pairing approved: {device_name} ({reason})"),
        );
    } else {
        app_log::add(
            cx,
            LogLevel::Warning,
            format!("Pairing not approved: {device_name} reason={reason}"),
        );
    }
    if pending(cx).is_some_and(|p| p.device_name == device_name) {
        cancel_pending(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use beamlink_protocol::parse_json;

    fn json(text: &str) -> Json {
        parse_json(text.as_bytes()).unwrap()
    }

    /// testPairingApprovalFlow(GUI 쪽): 요청은 requestId·deviceName·fingerprint 가 다 있어야 받고,
    /// 승인 알럿은 Approve/Reject, 30초 뒤 지금 요청이면 닫힌다. 승인 결과는 tokenHash 와 함께
    /// 신뢰 목록에 쓴다(쓰기 자체는 `trust_store` 시험이 단정).
    #[test]
    fn pairing_request_alert_expiry_and_approved_record() {
        let request = parse_request(&json(
            r#"{"event":"beamlink_pairing_request","requestId":"r1","deviceName":"Pixel 8","fingerprint":"AB:CD"}"#,
        ))
        .unwrap();
        assert_eq!(
            request,
            Pending {
                id: "r1".into(),
                device_name: "Pixel 8".into()
            }
        );
        assert_eq!(
            parse_request(&json(r#"{"requestId":"r1","deviceName":"Pixel 8"}"#)),
            None,
            "지문 없는 요청은 버린다"
        );
        let alert = crate::alerts::pair_request(&request.device_name);
        assert_eq!(alert.buttons, &[("Approve", false), ("Reject", true)]);
        assert!(alert.message.contains("30 seconds"));
        assert_eq!(TIMEOUT, Duration::from_secs(30));
        assert!(is_current(Some(&request), "r1"));
        assert!(
            !is_current(Some(&request), "r0"),
            "옛 요청의 만료·응답은 버린다"
        );
        assert!(!is_current(None, "r1"));

        let approved = approved_device(&json(
            r#"{"event":"beamlink_pairing_result","approved":true,"deviceId":"d1","deviceName":"Pixel 8","fingerprint":"AB:CD","tokenHash":"h1","reason":"user_approved"}"#,
        ));
        assert_eq!(
            approved,
            Some(ApprovedDevice {
                id: "d1".into(),
                name: "Pixel 8".into(),
                fingerprint: "AB:CD".into(),
                token_hash: "h1".into(),
            })
        );
        assert_eq!(
            approved_device(&json(r#"{"approved":true,"deviceId":"d1"}"#)),
            None,
            "tokenHash 없는 승인은 기록하지 않는다"
        );
        assert_eq!(
            approved_device(&json(
                r#"{"approved":false,"deviceId":"d1","tokenHash":"h1"}"#
            )),
            None
        );
    }
}
