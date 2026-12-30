//! 세션 코어 상태 전이 시험. 테스트 이름 앞의 `par_1_6xx` 는 검증 번호다.
//! 시간은 수동 시계로만 움직인다(실제 대기 없음).

mod common;

use std::time::Duration;

use beamlink_host::testing::ScriptedRandom;
use beamlink_host::{
    AuthorizedDevice, ConnectionEvent, ConnectionEvents, DeviceToken, FlowStats, HostEvent,
    HostResources, QualityDecision, VideoCodec, VideoEncoderConfig, reject_reason,
};
use beamlink_protocol::{ControlMessage, ControlMessageType as T, InputEventType, Uuid};
use beamlink_quic::TransportError;
use common::{
    DEVICE, Rig, SESSION, WALL_START_US, device_auth, disconnect, hello, input, pairing_request,
    ping, start_video, telemetry, terminal_request, trust_entry, trust_file, video_config,
};

fn reject_reason_of(rig: &Rig) -> Option<String> {
    rig.recorder
        .sent()
        .iter()
        .rev()
        .find(|message| message.message_type == T::PairingReject)
        .and_then(|message| message.reason.clone())
}

fn pairing_request_id(rig: &Rig) -> String {
    rig.events()
        .iter()
        .find_map(|event| match event {
            HostEvent::PairingRequest { request_id, .. } => Some(request_id.clone()),
            _ => None,
        })
        .expect("pairing request event")
}

fn issued_token(rig: &Rig) -> String {
    rig.recorder
        .sent()
        .iter()
        .find(|message| message.message_type == T::PairingResponse)
        .and_then(|message| message.auth_token.clone())
        .expect("pairing response with token")
}

fn count(calls: &[String], name: &str) -> usize {
    calls.iter().filter(|call| call.as_str() == name).count()
}

// MARK: - 페어링

/// 게이트 없는 CLI: 즉시 자동 승인, 토큰은 해시만 이벤트로.
#[test]
fn par_1_619_open_cli_auto_approves() {
    let mut rig = Rig::open();
    rig.connect();
    rig.feed(pairing_request("AA:BB"));
    assert_eq!(rig.sent_types(), ["PAIRING_RESPONSE",]);
    let token = issued_token(&rig);
    let events = rig.events();
    let HostEvent::PairingResult {
        approved,
        reason,
        device_id,
        token_hash,
        ..
    } = &events[0]
    else {
        panic!("pairing result first: {events:?}");
    };
    assert!(approved);
    assert_eq!(reason, "approved");
    assert_eq!(
        device_id.as_deref(),
        Some("AABBCCDD-1122-3344-5566-778899AABBCC")
    );
    assert_eq!(
        token_hash.as_deref(),
        Some(DeviceToken::hash(&token).as_str())
    );
    assert_ne!(
        token_hash.as_deref(),
        Some(token.as_str()),
        "raw token never leaves"
    );
    assert!(
        rig.recorder
            .calls()
            .contains(&"monitors.send_list".to_string())
    );
    assert!(rig.session.is_current_connection_authorized());
}

// MARK: - 페어링 QR 1회용 비밀(offer)

const OFFER_SECRET: &str = "qr-secret-0123456789abcdefghijklmnopqrstuv";

fn pairing_request_with_secret(fingerprint: &str, secret: &str) -> ControlMessage {
    ControlMessage {
        pairing_secret: Some(secret.into()),
        ..pairing_request(fingerprint)
    }
}

fn open_offer(rig: &Rig) {
    rig.inbox
        .set_offer(&DeviceToken::hash(OFFER_SECRET), Duration::from_secs(600));
}

/// QR 비밀이 맞으면 알럿(PairingRequest 이벤트) 없이 바로 승인하고 offer 를 태운다. 같은 비밀은 두 번 못 쓴다.
#[test]
fn offer_secret_pairs_without_the_prompt_once() {
    let mut rig = Rig::gated();
    open_offer(&rig);
    rig.connect();
    rig.feed(pairing_request_with_secret("AA:BB", OFFER_SECRET));
    assert_eq!(rig.sent_types(), ["PAIRING_RESPONSE"]);
    assert!(!rig.session.is_pairing_pending());
    assert!(rig.session.is_current_connection_authorized());
    let events = rig.events();
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, HostEvent::PairingRequest { .. })),
        "no prompt: {events:?}"
    );
    let token = issued_token(&rig);
    assert!(events.iter().any(|event| matches!(
        event,
        HostEvent::PairingResult { approved: true, reason, token_hash: Some(hash), .. }
            if reason == "offer" && *hash == DeviceToken::hash(&token)
    )));
    assert!(!rig.inbox.has_offer(), "burned before anything is stored");

    // 같은 비밀로 다른 연결이 오면 지금처럼 알럿을 거친다.
    rig.connect();
    rig.feed(pairing_request_with_secret("CC:DD", OFFER_SECRET));
    assert!(rig.session.is_pairing_pending());
    assert!(rig.recorder.sent().is_empty());
    pairing_request_id(&rig);
}

/// 틀린 비밀은 알럿으로 가고 offer 는 남는다(화면 앞의 폰이 이어서 쓸 수 있다). 만료된 offer 도 알럿.
#[test]
fn wrong_or_expired_offer_secret_falls_back_to_the_prompt() {
    let mut rig = Rig::gated();
    open_offer(&rig);
    rig.connect();
    rig.feed(pairing_request_with_secret("AA:BB", "not-the-secret"));
    assert!(rig.session.is_pairing_pending());
    pairing_request_id(&rig);
    assert!(rig.inbox.has_offer());

    let mut rig = Rig::gated();
    open_offer(&rig);
    rig.advance(Duration::from_secs(601));
    assert!(!rig.inbox.has_offer());
    rig.connect();
    rig.feed(pairing_request_with_secret("AA:BB", OFFER_SECRET));
    assert!(rig.session.is_pairing_pending(), "expired offer → prompt");
    pairing_request_id(&rig);
}

/// 차단된 기기는 비밀이 맞아도 거절하고, offer 는 태우지 않는다.
#[test]
fn blocked_device_is_rejected_even_with_the_offer_secret() {
    let mut rig = Rig::gated();
    rig.write_trust(&trust_file(&[trust_entry(
        "X",
        "Lost phone",
        "AA:BB",
        true,
        None,
    )]));
    open_offer(&rig);
    rig.connect();
    rig.feed(pairing_request_with_secret("AA:BB", OFFER_SECRET));
    assert_eq!(rig.sent_types(), ["PAIRING_REJECT"]);
    assert_eq!(
        reject_reason_of(&rig).as_deref(),
        Some(reject_reason::BLOCKED)
    );
    assert!(rig.inbox.has_offer());
}

/// 승인 대기 → Mac 승인 → 응답·인증.
#[test]
fn par_1_619_gated_request_waits_for_mac_approval() {
    let mut rig = Rig::gated();
    rig.connect();
    rig.feed(pairing_request("AA:BB"));
    assert!(rig.session.is_pairing_pending());
    assert!(rig.recorder.sent().is_empty());
    let request_id = pairing_request_id(&rig);
    assert_eq!(request_id.len(), 36);
    assert_eq!(request_id, request_id.to_uppercase());

    rig.advance(Duration::from_secs(29));
    assert!(rig.session.is_pairing_pending());
    assert!(rig.inbox.respond(&request_id, true));
    rig.session.tick();
    assert!(!rig.session.is_pairing_pending());
    assert_eq!(rig.sent_types(), ["PAIRING_RESPONSE"]);
    assert!(rig.session.is_current_connection_authorized());
    assert!(!rig.inbox.respond(&request_id, true), "waiter is gone");
}

#[test]
fn par_1_619_mac_rejects() {
    let mut rig = Rig::gated();
    rig.connect();
    rig.feed(pairing_request("AA:BB"));
    let request_id = pairing_request_id(&rig);
    assert!(rig.inbox.respond(&request_id, false));
    rig.session.tick();
    assert_eq!(
        reject_reason_of(&rig).as_deref(),
        Some(reject_reason::REJECTED)
    );
    assert!(rig.events().contains(&HostEvent::PairingResult {
        device_name: "Galaxy S25".into(),
        approved: false,
        reason: "rejected".into(),
        device_id: None,
        fingerprint: None,
        token_hash: None,
    }));
    assert!(!rig.session.is_current_connection_authorized());
}

/// 30초 안에 답이 없으면 timeout 거절. 마감 뒤 도착한 답은 쓰지 않는다.
#[test]
fn par_1_619_approval_times_out_after_thirty_seconds() {
    let mut rig = Rig::gated();
    rig.connect();
    rig.feed(pairing_request("AA:BB"));
    rig.advance(Duration::from_millis(29_999));
    assert!(rig.session.is_pairing_pending());
    rig.advance(Duration::from_millis(1));
    assert!(!rig.session.is_pairing_pending());
    assert_eq!(
        reject_reason_of(&rig).as_deref(),
        Some(reject_reason::TIMED_OUT)
    );

    let mut late = Rig::gated();
    late.connect();
    late.feed(pairing_request("AA:BB"));
    let request_id = pairing_request_id(&late);
    late.clock.advance(Duration::from_secs(31));
    assert!(
        late.inbox.respond(&request_id, true),
        "still registered until tick"
    );
    late.session.tick();
    assert_eq!(
        reject_reason_of(&late).as_deref(),
        Some(reject_reason::TIMED_OUT)
    );
    assert!(!late.session.is_current_connection_authorized());
}

/// 차단 지문은 알럿 없이 거절. 신뢰 파일은 요청마다 다시 읽는다.
#[test]
fn par_1_619_blocked_fingerprint_is_rejected_and_trust_is_reread() {
    let mut rig = Rig::gated();
    rig.write_trust(&trust_file(&[trust_entry(
        "p", "Pixel", "AA:BB", true, None,
    )]));
    rig.connect();
    rig.feed(pairing_request("aa-bb"));
    assert!(!rig.session.is_pairing_pending());
    assert_eq!(
        reject_reason_of(&rig).as_deref(),
        Some(reject_reason::BLOCKED)
    );

    // GUI 가 차단을 풀었다 → 같은 리스너의 다음 요청은 알럿으로 간다.
    rig.write_trust(&trust_file(&[trust_entry(
        "p", "Pixel", "AA:BB", false, None,
    )]));
    rig.recorder.take_events();
    rig.feed(pairing_request("aa-bb"));
    assert!(rig.session.is_pairing_pending());
}

/// 이전에 접속한(신뢰·미차단) 폰도 자동 승인 없이 Mac 알럿을 거친다.
#[test]
fn par_1_619_previously_paired_phone_still_needs_the_alert() {
    let mut rig = Rig::gated();
    rig.write_trust(&trust_file(&[trust_entry(
        "p",
        "Galaxy S25",
        "AA:BB",
        false,
        Some("00"),
    )]));
    rig.connect();
    rig.feed(pairing_request("AA:BB"));
    assert!(rig.session.is_pairing_pending());
    assert!(rig.recorder.sent().is_empty());
}

#[test]
fn par_1_619_expected_pin_mismatch_is_rejected() {
    let mut rig = Rig::with(
        |config| config.expected_pin = Some("AA:BB".into()),
        ScriptedRandom::new(0..=255),
    );
    rig.connect();
    rig.feed(pairing_request("AA:BC"));
    assert_eq!(
        reject_reason_of(&rig).as_deref(),
        Some(reject_reason::PIN_MISMATCH)
    );
    assert!(matches!(
        &rig.events()[0],
        HostEvent::PairingResult { approved: false, reason, .. } if reason == "pinMismatch"
    ));
    // 정규화 일치면 통과(게이트 없음 → 자동 승인).
    rig.feed(pairing_request("aa-bb"));
    assert_eq!(rig.sent_types().last(), Some(&"PAIRING_RESPONSE"));
    // 빈 expected-pin 은 검사하지 않는다.
    let mut empty = Rig::with(
        |config| config.expected_pin = Some(String::new()),
        ScriptedRandom::new(0..=255),
    );
    empty.connect();
    empty.feed(pairing_request("zz"));
    assert_eq!(empty.sent_types(), ["PAIRING_RESPONSE"]);
}

/// 필드가 빠진 요청(검증 전 경로)은 "Invalid pairing request".
#[test]
fn par_1_619_invalid_request_is_rejected() {
    let mut rig = Rig::gated();
    rig.connect();
    rig.feed(ControlMessage {
        device_name: Some("x".into()),
        ..ControlMessage::new(T::PairingRequest)
    });
    assert_eq!(
        reject_reason_of(&rig).as_deref(),
        Some(reject_reason::INVALID_REQUEST)
    );
    assert!(!rig.session.is_pairing_pending());
}

/// Mac 이름이 없으면 PAIRING_RESPONSE 를 못 만들어 인증도 하지 않는다.
#[test]
fn par_1_619_missing_host_name_fails_the_response() {
    let mut rig = Rig::with(
        |config| config.host_name = None,
        ScriptedRandom::new(0..=255),
    );
    rig.connect();
    rig.feed(pairing_request("AA"));
    assert!(rig.recorder.sent().is_empty());
    assert!(!rig.session.is_current_connection_authorized());
    assert!(matches!(
        &rig.events()[0],
        HostEvent::Warning {
            event: "beamlink_real_msquic_pairing_response_send_failed",
            ..
        }
    ));
}

/// 난수 실패: 토큰을 발급하지 않는다.
#[test]
fn par_1_619_random_failure_issues_no_token() {
    let mut rig = Rig::with(|_| {}, ScriptedRandom::failing());
    rig.connect();
    rig.feed(pairing_request("AA"));
    assert!(rig.recorder.sent().is_empty());
    assert!(!rig.session.is_current_connection_authorized());
}

/// 승인 대기 중에도 PING 에는 바로 PONG 으로 답하고(폰 링크 stall 방지), 그 밖의
/// control 은 보관했다가 결정 뒤 순서대로 처리한다.
#[test]
fn par_1_619_poll_loop_answers_pings_and_holds_others_while_approval_is_pending() {
    let mut rig = Rig::gated();
    let events = ConnectionEvents::new();
    events.push(ConnectionEvent::Accepted {
        remote_address: None,
    });
    rig.recorder.push_inbound(pairing_request("AA:BB"));
    rig.recorder.push_inbound(ping(1));
    rig.recorder.push_inbound(hello());
    rig.recorder.push_inbound(ping(2));
    assert_eq!(rig.session.poll_once(&events).unwrap(), 4);
    assert!(rig.session.is_pairing_pending());
    assert_eq!(rig.recorder.inbound_len(), 0);
    assert_eq!(
        rig.sent_types(),
        ["PONG", "PONG"],
        "PINGs answered while pending"
    );

    let request_id = pairing_request_id(&rig);
    rig.inbox.respond(&request_id, true);
    rig.session.poll_once(&events).unwrap();
    let sent = rig.sent_types();
    assert_eq!(sent[..3], ["PONG", "PONG", "PAIRING_RESPONSE"]);
    assert!(
        sent[3..].contains(&"VIDEO_CONFIG"),
        "held HELLO replays after approval: {sent:?}"
    );
}

/// 대기 중 새 연결이 채택되면 결정을 옛 연결에 돌려줄 수 없어 버린다(Swift 와
/// 다름: Swift 는 새 연결에 응답·인증했다).
#[test]
fn par_1_619_decision_for_a_replaced_connection_is_abandoned() {
    let mut rig = Rig::gated();
    rig.connect();
    rig.feed(pairing_request("AA:BB"));
    let request_id = pairing_request_id(&rig);
    rig.session.note_client_connected(None);
    rig.inbox.respond(&request_id, true);
    rig.session.tick();
    assert!(rig.recorder.sent().is_empty());
    assert!(!rig.session.is_current_connection_authorized());
    assert!(rig.events().contains(&HostEvent::PairingAbandoned {
        request_id,
        device_name: "Galaxy S25".into(),
    }));
}

// MARK: - 토큰 왕복

/// 승인으로 받은 토큰을 GUI 가 해시로 저장 → 다음 연결 DEVICE_AUTH 로 인증.
#[test]
fn par_1_620_issued_token_authenticates_the_next_connection() {
    let mut rig = Rig::gated();
    rig.connect();
    rig.feed(pairing_request("AA:BB"));
    rig.inbox.respond(&pairing_request_id(&rig), true);
    rig.session.tick();
    let token = issued_token(&rig);
    let hash = rig
        .events()
        .iter()
        .find_map(|event| match event {
            HostEvent::PairingResult { token_hash, .. } => token_hash.clone(),
            _ => None,
        })
        .unwrap();
    let device_id = DEVICE
        .hyphenated()
        .encode_upper(&mut Uuid::encode_buffer())
        .to_string();
    rig.write_trust(&trust_file(&[trust_entry(
        &device_id,
        "Galaxy S25",
        "AA:BB",
        false,
        Some(&hash),
    )]));

    rig.connect();
    assert!(
        !rig.session.is_current_connection_authorized(),
        "auth is per connection"
    );
    rig.feed(device_auth(&token));
    assert!(rig.session.is_current_connection_authorized());
    assert_eq!(
        rig.session.current_authorized_device_id(),
        Some(device_id.as_str())
    );
    assert!(rig.events().contains(&HostEvent::DeviceAuthenticated {
        device_id,
        device_name: "Galaxy S25".into(),
    }));
}

// MARK: - 인증 게이트

fn paired_rig() -> (Rig, String) {
    let rig = Rig::gated();
    let token = DeviceToken::from_random_bytes(&[9; 32]);
    rig.write_trust(&trust_file(&[
        trust_entry("phone-1", "Pixel", "AA", false, Some(&token.hash)),
        trust_entry(
            "phone-2",
            "Galaxy",
            "BB",
            true,
            Some(&DeviceToken::hash("blocked-token")),
        ),
    ]));
    (rig, token.token)
}

/// 호스트 도구(`push.*`)가 읽는 인증 기기 칸: 인증하면 id, 철회·새 연결이면 비운다
/// (Swift `setDeviceIDProvider { currentAuthorizedDeviceID }`).
#[test]
fn authorized_device_cell_follows_the_current_connection() {
    let (mut rig, token) = paired_rig();
    let cell = AuthorizedDevice::new();
    rig.session.publish_authorized_device(cell.clone());
    assert_eq!(cell.current(), None);
    rig.connect();
    assert_eq!(cell.current(), None, "before DEVICE_AUTH");
    rig.feed(device_auth(&token));
    assert_eq!(cell.current().as_deref(), Some("phone-1"));
    rig.connect();
    assert_eq!(
        cell.current(),
        None,
        "a new connection is not authorized yet"
    );
    rig.feed(device_auth(&token));
    assert_eq!(cell.current().as_deref(), Some("phone-1"));
    rig.session.revoke_device("phone-1", "device_revoked");
    assert_eq!(cell.current(), None, "revoked");
}

/// 인증 전 메시지는 보관했다가 인증 뒤 순서대로 재생한다.
#[test]
fn par_1_621_held_messages_replay_in_order() {
    let (mut rig, token) = paired_rig();
    rig.connect();
    rig.feed(hello());
    rig.feed(video_config(1920, 1080, Some(true)));
    rig.feed(ping(1));
    assert_eq!(rig.sent_types(), ["PONG"], "PING passes the gate");
    assert!(!rig.session.client_supports_frame_ack());

    rig.feed(device_auth(&token));
    assert!(rig.session.client_supports_frame_ack());
    assert_eq!(
        rig.sent_types(),
        ["PONG", "VIDEO_CONFIG", "AUDIO_CONFIG"],
        "HELLO replayed before VIDEO_CONFIG"
    );
    assert_eq!(rig.session.video_config().width, 1920);
}

/// 64개까지 보관, 65번째에서 pairing_required 로 Host 주도 종료.
#[test]
fn par_1_621_sixty_fifth_held_message_rejects() {
    let (mut rig, _) = paired_rig();
    rig.connect();
    for _ in 0..64 {
        rig.feed(telemetry(None, None));
    }
    assert!(
        !rig.recorder
            .calls()
            .iter()
            .any(|call| call.starts_with("transport.disconnect_client"))
    );
    rig.feed(telemetry(None, None));
    assert!(
        rig.recorder
            .calls()
            .contains(&"transport.disconnect_client pairing_required".to_string())
    );
    assert!(rig.events().contains(&HostEvent::DeviceAuthFailed {
        reason: "pairing_required".into()
    }));
}

/// 첫 보관 메시지부터 10초: 인증도 페어링 요청도 없으면 거절.
#[test]
fn par_1_621_ten_second_deadline_rejects_silent_connections() {
    let (mut rig, _) = paired_rig();
    rig.connect();
    rig.feed(hello());
    rig.advance(Duration::from_millis(9_999));
    assert!(
        rig.recorder
            .calls()
            .iter()
            .all(|call| !call.starts_with("transport.disconnect"))
    );
    rig.advance(Duration::from_millis(1));
    assert!(
        rig.recorder
            .calls()
            .contains(&"transport.disconnect_client pairing_required".to_string())
    );
}

/// 마감은 인증된 연결·페어링 요청한 연결·바뀐 연결에는 적용되지 않는다.
#[test]
fn par_1_621_deadline_spares_authorized_pairing_and_replaced_connections() {
    let (mut rig, token) = paired_rig();
    rig.connect();
    rig.feed(hello());
    rig.feed(device_auth(&token));
    rig.advance(Duration::from_secs(11));
    assert!(
        !rig.recorder
            .calls()
            .iter()
            .any(|call| call.starts_with("transport.disconnect"))
    );

    let (mut pairing, _) = paired_rig();
    pairing.connect();
    pairing.feed(hello());
    pairing.feed(pairing_request("CC"));
    pairing.advance(Duration::from_secs(11));
    assert!(
        pairing.session.is_pairing_pending(),
        "approval wait is exempt"
    );
    assert!(
        !pairing
            .recorder
            .calls()
            .iter()
            .any(|call| call.starts_with("transport.disconnect"))
    );

    let (mut replaced, _) = paired_rig();
    replaced.connect();
    replaced.feed(hello());
    replaced.session.note_client_connected(None);
    replaced.advance(Duration::from_secs(11));
    assert!(
        !replaced
            .recorder
            .calls()
            .iter()
            .any(|call| call.starts_with("transport.disconnect"))
    );
}

#[test]
fn par_1_621_blocked_and_unknown_tokens_are_rejected() {
    let (mut rig, _) = paired_rig();
    rig.connect();
    rig.feed(device_auth("blocked-token"));
    assert!(
        rig.recorder
            .calls()
            .contains(&"transport.disconnect_client device_blocked".to_string())
    );

    let (mut unknown, _) = paired_rig();
    unknown.connect();
    unknown.feed(device_auth("nope"));
    assert!(
        unknown
            .recorder
            .calls()
            .contains(&"transport.disconnect_client pairing_required".to_string())
    );

    let (mut empty, _) = paired_rig();
    empty.connect();
    empty.feed(ControlMessage::new(T::DeviceAuth));
    assert!(
        empty
            .recorder
            .calls()
            .contains(&"transport.disconnect_client pairing_required".to_string())
    );
    assert!(!empty.session.is_current_connection_authorized());
}

/// 거절은 Host 주도 종료: 잠그지 않고, 보관 메시지는 버린다.
#[test]
fn par_1_621_rejection_is_host_initiated_without_lock() {
    let (mut rig, token) = paired_rig();
    rig.connect();
    rig.feed(hello());
    rig.feed(device_auth("nope"));
    let calls = rig.recorder.calls();
    assert!(!calls.contains(&"display.lock_screen".to_string()));
    assert!(rig.events().contains(&HostEvent::HostDisconnectedClient {
        reason: "pairing_required".into()
    }));
    // 같은 연결에서 뒤늦게 인증돼도 버린 HELLO 는 재생하지 않는다.
    rig.recorder.take_sent();
    rig.feed(device_auth(&token));
    assert!(rig.recorder.sent().is_empty());
}

/// 게이트를 끈 CLI 는 아무것도 보관하지 않는다; DEVICE_AUTH 는 무시.
#[test]
fn par_1_621_open_cli_has_no_gate() {
    let mut rig = Rig::open();
    rig.connect();
    rig.feed(hello());
    assert_eq!(rig.sent_types(), ["VIDEO_CONFIG", "AUDIO_CONFIG"]);
    rig.feed(device_auth("whatever"));
    assert!(
        !rig.recorder
            .calls()
            .iter()
            .any(|call| call.starts_with("transport.disconnect"))
    );
}

/// Mac 이 철회한 기기가 연결 중이면 끊는다(다른 기기면 무시).
#[test]
fn revoke_drops_only_the_current_device() {
    let (mut rig, token) = paired_rig();
    rig.connect();
    rig.feed(device_auth(&token));
    rig.session.revoke_device("phone-2", "revoked");
    assert!(rig.session.is_current_connection_authorized());
    rig.session.revoke_device("phone-1", "revoked");
    assert!(!rig.session.is_current_connection_authorized());
    assert!(
        rig.recorder
            .calls()
            .contains(&"transport.disconnect_client revoked".to_string())
    );
}

// MARK: - HELLO

/// HELLO 에 HELLO 로 답하지 않는다. 송신 순서: VIDEO_CONFIG → AUDIO_CONFIG →
/// 클립보드 → MONITOR_LIST.
#[test]
fn par_1_623_hello_order() {
    let mut rig = Rig::open();
    rig.connect();
    rig.feed(hello());
    assert_eq!(
        rig.recorder.calls(),
        [
            "video.reset_flow",
            "clipboard.stop",
            "audio.stop",
            "video.stop_capture_and_wait",
            "monitors.reset_selection",
            "send VIDEO_CONFIG",
            "send AUDIO_CONFIG",
            "clipboard.start",
            "monitors.send_list",
        ]
    );
    let sent = rig.recorder.sent();
    assert_eq!(sent[0].session_id, Some(SESSION));
    assert_eq!(sent[0].frame_ack, Some(true));
}

/// HELLO 의 비동기 구간 전에 STOP 이 처리되면(세대 증가) 디스플레이 선택 리셋만
/// 건너뛰고 송신은 그대로 한다.
#[test]
fn par_1_623_stop_before_the_deferred_reset_skips_the_display_reset() {
    let mut rig = Rig::open();
    rig.connect();
    rig.session.handle(hello());
    rig.session.handle(ControlMessage::new(T::StopVideo));
    rig.recorder.clear_calls();
    rig.session.run_deferred();
    let calls = rig.recorder.calls();
    assert!(!calls.contains(&"monitors.reset_selection".to_string()));
    assert!(calls.contains(&"send VIDEO_CONFIG".to_string()));
    assert!(calls.contains(&"monitors.send_list".to_string()));
}

/// HELLO 는 이전 폰의 FRAME_ACK 선언을 지운다.
#[test]
fn par_1_623_hello_clears_frame_ack() {
    let mut rig = Rig::open();
    rig.connect();
    rig.feed(video_config(1280, 720, Some(true)));
    assert!(rig.session.client_supports_frame_ack());
    rig.feed(hello());
    assert!(!rig.session.client_supports_frame_ack());
}

// MARK: - VIDEO_CONFIG

#[test]
fn par_1_624_video_config_sets_idr_interval_by_frame_ack() {
    let mut rig = Rig::open();
    rig.connect();
    rig.feed(video_config(1920, 1080, Some(true)));
    assert_eq!(rig.session.video_config().keyframe_interval_seconds, 3_600);
    rig.feed(video_config(1920, 1080, Some(false)));
    assert_eq!(rig.session.video_config().keyframe_interval_seconds, 2);
    // frame_ack 키가 없으면 앞 선언을 유지한다.
    rig.feed(video_config(1920, 1080, Some(true)));
    rig.feed(video_config(1280, 720, None));
    assert_eq!(rig.session.video_config().keyframe_interval_seconds, 3_600);
    assert_eq!(count(&rig.recorder.calls(), "quality.reset"), 4);
}

#[test]
fn par_1_624_codec_falls_back_to_the_current_one() {
    let mut rig = Rig::open();
    rig.connect();
    let mut message = video_config(1280, 720, None);
    message.codec = Some("hevc".into());
    rig.feed(message.clone());
    assert_eq!(rig.session.video_config().codec, VideoCodec::Hevc);
    message.codec = Some("HEVC".into());
    rig.feed(message.clone());
    assert_eq!(
        rig.session.video_config().codec,
        VideoCodec::Hevc,
        "case-sensitive, unknown keeps"
    );
    message.codec = Some("h264".into());
    rig.feed(message);
    assert_eq!(rig.session.video_config().codec, VideoCodec::H264);
}

/// 해상도 필드가 없으면 인코더 설정·품질은 그대로, 선호만 반영.
#[test]
fn par_1_624_preferences_apply_without_dimensions() {
    let mut rig = Rig::open();
    rig.connect();
    rig.feed(ControlMessage {
        privacy_enabled: Some(true),
        frame_ack: Some(true),
        ..ControlMessage::new(T::VideoConfig)
    });
    assert_eq!(rig.session.video_config(), VideoEncoderConfig::default());
    assert!(rig.session.client_supports_frame_ack());
    assert_eq!(count(&rig.recorder.calls(), "quality.reset"), 0);
    assert_eq!(
        rig.events(),
        [HostEvent::PrivacyModeRequested { enabled: true }]
    );
}

/// 폰 맞춤 요청은 바뀔 때만, 화면 숨기기 요청보다 먼저 알린다. 키가 없으면(옛 폰) 아무것도 없다.
#[test]
fn display_fit_is_reported_before_privacy_and_only_on_change() {
    let mut rig = Rig::open();
    rig.connect();
    let fit = |enabled: bool, w: u16, h: u16| ControlMessage {
        privacy_enabled: Some(true),
        fit_display: Some(enabled),
        fit_width: Some(w),
        fit_height: Some(h),
        ..ControlMessage::new(T::VideoConfig)
    };
    rig.feed(fit(true, 1080, 2340));
    rig.feed(fit(true, 1080, 2340));
    rig.feed(fit(true, 2340, 1080));
    rig.feed(fit(false, 2340, 1080));
    // 너무 작은 크기는 맞추지 않는다(끔과 같음 — 이미 끔이라 알림 없음).
    rig.feed(fit(true, 100, 100));
    assert_eq!(
        rig.events(),
        [
            HostEvent::DisplayFitRequested {
                width: 1080,
                height: 2340
            },
            HostEvent::PrivacyModeRequested { enabled: true },
            HostEvent::DisplayFitRequested {
                width: 2340,
                height: 1080
            },
            HostEvent::DisplayFitRequested {
                width: 0,
                height: 0
            },
        ]
    );
    // 옛 폰: fit 키 없음 → 맞춤 이벤트 없음.
    rig.connect();
    rig.feed(ControlMessage {
        privacy_enabled: Some(true),
        ..ControlMessage::new(T::VideoConfig)
    });
    assert_eq!(
        rig.events(),
        [HostEvent::PrivacyModeRequested { enabled: true }]
    );
}

/// 오디오·프라이버시 선호는 바뀔 때만 알리고, 오디오는 세션 중 바로 켜고 끈다.
#[test]
fn par_1_624_live_audio_and_privacy_toggles() {
    let mut rig = Rig::open();
    rig.connect();
    rig.feed(start_video(Some(SESSION)));
    rig.recorder.clear_calls();
    let toggle = |audio: bool, privacy: bool| ControlMessage {
        audio_enabled: Some(audio),
        privacy_enabled: Some(privacy),
        ..ControlMessage::new(T::VideoConfig)
    };
    rig.feed(toggle(true, true));
    rig.feed(toggle(true, true));
    rig.feed(toggle(false, true));
    assert_eq!(
        rig.recorder.calls(),
        [format!("audio.start {SESSION}"), "audio.stop".to_string()]
    );
    assert_eq!(
        rig.events(),
        [
            HostEvent::AudioPreferenceChanged { enabled: true },
            HostEvent::PrivacyModeRequested { enabled: true },
            HostEvent::AudioPreferenceChanged { enabled: false },
        ]
    );
    // 새 연결은 프라이버시 선택을 잊는다 → 같은 요청이 다시 알려진다.
    rig.connect();
    rig.feed(toggle(false, true));
    assert_eq!(
        rig.events(),
        [HostEvent::PrivacyModeRequested { enabled: true }]
    );
}

/// 적용 중인(적응형 반영) 설정으로 VIDEO_CONFIG 를 보낸다.
#[test]
fn par_1_624_host_video_config_uses_the_effective_config() {
    let mut rig = Rig::open();
    rig.connect();
    let effective = VideoEncoderConfig {
        width: 960,
        height: 540,
        frames_per_second: 30,
        target_bitrate_bps: 2_000_000,
        keyframe_interval_seconds: 2,
        codec: VideoCodec::H264,
    };
    rig.recorder.set_effective_config(Some(effective));
    rig.feed(hello());
    let sent = &rig.recorder.sent()[0];
    assert_eq!(
        (
            sent.default_width,
            sent.default_height,
            sent.target_bitrate_bps
        ),
        (Some(960), Some(540), Some(2_000_000))
    );
}

/// 깨우기 주소를 알면 VIDEO_CONFIG 에 `wake_mac` 을 싣고, 모르면 키 자체를 싣지 않는다(옛 바이트 그대로).
#[test]
fn video_config_carries_wake_macs_only_when_known() {
    let mut rig = Rig::open();
    rig.connect();
    rig.feed(hello());
    assert_eq!(rig.recorder.sent()[0].wake_mac, None);
    let bytes = beamlink_protocol::ControlCodec::encode(&rig.recorder.sent()[0]).unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains("wake_mac"));

    let macs = vec![
        "aa:bb:cc:00:11:22".to_string(),
        "aa:bb:cc:00:11:33".to_string(),
    ];
    let expected = macs.clone();
    let mut rig = Rig::with(
        move |config| config.wake_macs = macs,
        ScriptedRandom::new(0..=255),
    );
    rig.connect();
    rig.feed(hello());
    let sent = &rig.recorder.sent()[0];
    assert_eq!(sent.message_type, T::VideoConfig);
    assert_eq!(sent.wake_mac.as_ref(), Some(&expected));
}

/// GUI `setVideoConfig`(Swift `applyVideoConfigCommand`): 잘못된 값은 아무것도 바꾸지 않고, 맞으면 프리셋을
/// 바꾸고 품질을 되돌린 뒤 VIDEO_CONFIG, 캡처 중이면 스트림을 다시 시작한다. IDR 간격은 그대로.
#[test]
fn set_video_config_command_replaces_the_preset_and_restarts_a_live_stream() {
    let mut rig = Rig::open();
    rig.connect();
    let before = rig.session.video_config();
    for (codec, w, h, fps, bps) in [
        ("vp9", 1920, 1080, 60, 8_000_000),
        ("h264", 1, 1080, 60, 8_000_000),
        ("h264", 1920, 4321, 60, 8_000_000),
        ("h264", 1920, 1080, 121, 8_000_000),
        ("h264", 1920, 1080, 60, 0),
    ] {
        assert!(
            rig.session
                .apply_video_config_command(codec, w, h, fps, bps)
                .is_err()
        );
    }
    assert_eq!(rig.session.video_config(), before);

    // 폰이 없으면(control 스트림 없음 — 앱 시작 때 GUI 가 보내는 설정) 프리셋만 바꾸고 보내지 않는다.
    rig.recorder.set_control_ready(false);
    rig.recorder.clear_calls();
    rig.session
        .apply_video_config_command("hevc", 1280, 720, 30, 4_000_000)
        .unwrap();
    assert_eq!(rig.recorder.calls(), ["quality.reset".to_string()]);
    assert_eq!(rig.session.video_config().width, 1280);
    rig.recorder.set_control_ready(true);

    // 캡처 전: 설정만 바뀌고 VIDEO_CONFIG(세션 없음)만 나간다.
    rig.recorder.clear_calls();
    let applied = rig
        .session
        .apply_video_config_command("h264", 1920, 1080, 60, 8_000_000)
        .unwrap();
    assert_eq!(
        (
            applied.width,
            applied.height,
            applied.frames_per_second,
            applied.target_bitrate_bps
        ),
        (1920, 1080, 60, 8_000_000)
    );
    assert_eq!(
        applied.keyframe_interval_seconds,
        before.keyframe_interval_seconds
    );
    assert_eq!(
        rig.recorder.calls(),
        ["quality.reset".to_string(), "send VIDEO_CONFIG".to_string()]
    );

    // 캡처 중: VIDEO_CONFIG 뒤 스트림을 다시 시작한다.
    rig.feed(start_video(Some(SESSION)));
    rig.recorder.clear_calls();
    rig.session
        .apply_video_config_command("h264", 1280, 720, 30, 4_000_000)
        .unwrap();
    let calls = rig.recorder.calls();
    assert_eq!(&calls[..2], ["quality.reset", "send VIDEO_CONFIG"]);
    assert!(
        calls
            .iter()
            .any(|c| c.starts_with(&format!("video.restart_capture {SESSION}"))),
        "{calls:?}"
    );
    assert!(rig.session.is_running());
}

// MARK: - START_VIDEO·STOP_VIDEO

#[test]
fn par_1_625_start_video_order_and_wake() {
    let mut rig = Rig::open();
    rig.connect();
    let mut message = start_video(Some(SESSION));
    message.default_width = Some(1920);
    message.default_height = Some(1080);
    message.default_fps = Some(60);
    message.target_bitrate_bps = Some(8_000_000);
    message.frame_ack = Some(true);
    rig.feed(message);
    assert_eq!(
        rig.recorder.calls(),
        [
            "display.begin_assertion".to_string(),
            "quality.reset".to_string(),
            "send VIDEO_CONFIG".to_string(),
            "send AUDIO_CONFIG".to_string(),
            "clipboard.start".to_string(),
            "monitors.send_list".to_string(),
            format!("video.start_capture {SESSION} 1920x1080@60 h264"),
        ]
    );
    assert!(rig.session.client_supports_frame_ack());
    // 화면 깨우기: 0·0.5·…·2.5초 6회.
    rig.advance(Duration::ZERO);
    rig.advance(Duration::from_millis(2_500));
    assert_eq!(
        count(&rig.recorder.calls(), "display.declare_user_activity"),
        6
    );
}

/// 깨우기 반복은 세션이 끝나면 멈춘다(끊은 뒤 화면을 다시 켜지 않는다).
#[test]
fn par_1_625_wake_stops_once_the_session_ends() {
    let mut rig = Rig::open();
    rig.connect();
    rig.feed(start_video(Some(SESSION)));
    rig.advance(Duration::from_millis(600));
    rig.session.connection_shutdown("transport_shutdown");
    rig.recorder.clear_calls();
    rig.advance(Duration::from_secs(3));
    assert_eq!(
        count(&rig.recorder.calls(), "display.declare_user_activity"),
        0
    );
}

/// 터미널 전용 연결은 화면을 깨우지 않는다(수락 때 사용자 활동 선언 1회뿐).
#[test]
fn par_1_625_terminal_only_connection_never_takes_the_display() {
    let mut rig = Rig::open();
    rig.session.note_client_connected(None);
    rig.feed(terminal_request());
    rig.advance(Duration::from_secs(3));
    let calls = rig.recorder.calls();
    assert_eq!(count(&calls, "display.declare_user_activity"), 1);
    assert_eq!(count(&calls, "display.begin_assertion"), 0);
}

#[test]
fn par_1_625_capture_failure_sends_fatal_error_and_stops() {
    let mut rig = Rig::open();
    rig.connect();
    rig.recorder
        .set_capture_error(Some(beamlink_host::CaptureStartError {
            message: "No Mac display is available for capture.".into(),
            code: None,
        }));
    rig.feed(start_video(Some(SESSION)));
    assert!(!rig.session.is_running());
    let error = rig.recorder.sent().last().cloned().unwrap();
    assert_eq!(error.message_type, T::Error);
    assert_eq!(error.fatal, Some(true));
    assert!(
        rig.recorder
            .calls()
            .ends_with(&["audio.stop".to_string(), "video.stop_capture".to_string()])
    );
}

/// 같은 연결의 두 번째 START_VIDEO 는 그대로 둔다. 옛 연결 소속 캡처가 남아
/// 있으면 재시작 체인으로 돌린다(0.4초 정리보다 먼저 재연결된 경우).
#[test]
fn par_1_625_zombie_capture_from_the_previous_connection_restarts() {
    let mut rig = Rig::open();
    rig.connect();
    rig.feed(start_video(Some(SESSION)));
    rig.recorder.clear_calls();
    rig.feed(start_video(Some(SESSION)));
    assert!(
        !rig.recorder
            .calls()
            .iter()
            .any(|call| call.starts_with("video."))
    );

    rig.session.connection_shutdown("peer_shutdown");
    rig.session.note_client_connected(None);
    let generation = rig.session.lifecycle_generation();
    rig.recorder.clear_calls();
    rig.feed(start_video(Some(SESSION)));
    assert!(
        rig.recorder
            .calls()
            .contains(&format!("video.restart_capture {SESSION} {generation}"))
    );
}

#[test]
fn par_1_626_stop_then_start_again() {
    let mut rig = Rig::open();
    rig.connect();
    rig.feed(start_video(Some(SESSION)));
    let before = rig.session.lifecycle_generation();
    rig.feed(ControlMessage::new(T::StopVideo));
    assert!(!rig.session.is_running());
    assert_eq!(rig.session.lifecycle_generation(), before + 1);
    assert_eq!(rig.session.active_session_id(), None);
    let calls = rig.recorder.calls();
    assert!(
        !calls.contains(&"clipboard.stop".to_string()),
        "STOP_VIDEO keeps clipboard sync"
    );
    rig.recorder.clear_calls();
    rig.feed(start_video(Some(SESSION)));
    assert!(rig.session.is_running());
    assert!(
        rig.recorder
            .calls()
            .iter()
            .any(|call| call.starts_with("video.start_capture"))
    );
}

/// 오디오 선호가 켜져 있으면 캡처 시작과 함께 오디오도 시작한다.
#[test]
fn par_1_626_audio_follows_capture_start() {
    let mut rig = Rig::open();
    rig.connect();
    let mut message = start_video(Some(SESSION));
    message.audio_enabled = Some(true);
    rig.feed(message);
    let calls = rig.recorder.calls();
    let start = calls
        .iter()
        .position(|call| call.starts_with("video.start_capture"))
        .unwrap();
    assert_eq!(calls[start + 1], format!("audio.start {SESSION}"));
}

// MARK: - REQUEST_KEYFRAME·FRAME_ACK

#[test]
fn par_1_627_request_keyframe_forces_an_idr() {
    let mut rig = Rig::open();
    rig.connect();
    rig.feed(ControlMessage {
        session_id: Some(SESSION),
        reason: Some("decoder_reset".into()),
        ..ControlMessage::new(T::RequestKeyframe)
    });
    assert_eq!(rig.recorder.calls(), ["video.force_next_keyframe"]);
}

#[test]
fn par_1_628_frame_ack_reaches_the_window_only_when_declared() {
    let mut rig = Rig::open();
    rig.connect();
    let ack = |frame_id| ControlMessage {
        session_id: Some(SESSION),
        frame_id: Some(frame_id),
        ..ControlMessage::new(T::FrameAck)
    };
    rig.feed(ack(3));
    assert!(rig.recorder.calls().is_empty());
    rig.feed(video_config(1280, 720, Some(true)));
    rig.recorder.clear_calls();
    rig.feed(ack(5));
    rig.feed(ack(9));
    assert_eq!(
        rig.recorder.calls(),
        ["video.frame_acked 5", "video.frame_acked 9"]
    );
}

// MARK: - TELEMETRY·PING

#[test]
fn par_1_629_telemetry_echo_needs_timestamp_and_control_stream() {
    let mut rig = Rig::open();
    rig.connect();
    rig.feed(telemetry(Some(77), None));
    rig.feed(telemetry(None, None));
    rig.recorder.set_control_ready(false);
    rig.feed(telemetry(Some(78), None));
    let sent = rig.recorder.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].timestamp_us, Some(77));
    assert_eq!(sent[0].rtt_ms, None, "echo carries the timestamp only");
}

/// 손실 ≥5% 는 keyframe 강제, 3초에 한 번.
#[test]
fn par_1_629_loss_keyframe_is_rate_limited_to_three_seconds() {
    let mut rig = Rig::open();
    rig.connect();
    rig.feed(telemetry(None, Some(4.99)));
    rig.feed(telemetry(None, Some(5.0)));
    rig.advance(Duration::from_millis(2_999));
    rig.feed(telemetry(None, Some(50.0)));
    rig.advance(Duration::from_millis(1));
    rig.feed(telemetry(None, Some(7.0)));
    assert_eq!(count(&rig.recorder.calls(), "video.force_next_keyframe"), 2);
}

/// 음수 손실(-1 = 모름)은 품질 표본에 넣지 않는다. 클라이언트 통계는 최신값.
#[test]
fn par_1_629_negative_loss_is_ignored_and_client_stats_keep_latest() {
    let mut rig = Rig::open();
    rig.connect();
    rig.feed(telemetry(None, Some(-1.0)));
    rig.feed(ControlMessage {
        jitter_ms: Some(4),
        rendered_fps: Some(59.5),
        ..telemetry(None, Some(2.0))
    });
    rig.feed(ControlMessage {
        decode_latency_ms: Some(9),
        ..telemetry(None, None)
    });
    assert_eq!(
        rig.recorder.quality_samples(),
        [(Some(40), None), (Some(40), Some(2.0)), (Some(40), None)]
    );
    let client = rig.session.stats_handle().client_stats();
    assert_eq!(client.jitter_ms, Some(4));
    assert_eq!(client.rendered_fps, Some(59.5));
    assert_eq!(client.decode_latency_ms, Some(9));
    assert_eq!(client.render_latency_ms, None, "never reported");
}

/// 품질 단계가 바뀌면 VIDEO_CONFIG 를 다시 보내고(세션 중이면) 파이프라인에 넘긴다.
#[test]
fn par_1_629_quality_change_resends_video_config() {
    let mut rig = Rig::open();
    rig.connect();
    rig.feed(start_video(Some(SESSION)));
    rig.recorder.clear_calls();
    rig.recorder.push_quality_decision(QualityDecision {
        level: "medium".into(),
        reason: "rtt".into(),
    });
    rig.feed(telemetry(None, Some(1.0)));
    assert_eq!(
        rig.recorder.calls(),
        [
            "quality.set_level medium".to_string(),
            "send VIDEO_CONFIG".to_string(),
            format!("video.apply_quality_change {SESSION} 1280x720 ack=false"),
        ]
    );
    assert!(matches!(
        &rig.events()[0],
        HostEvent::QualityChanged { level, .. } if level == "medium"
    ));
}

#[test]
fn ping_is_answered_with_pong_unless_the_control_stream_is_gone() {
    let mut rig = Rig::open();
    rig.connect();
    rig.feed(ping(7));
    let pong = &rig.recorder.sent()[0];
    assert_eq!(pong.message_type, T::Pong);
    assert_eq!(
        (pong.sequence, pong.timestamp_us, pong.session_id),
        (Some(7), Some(1_007), Some(SESSION))
    );
    rig.recorder.set_control_ready(false);
    rig.feed(ping(8));
    assert_eq!(rig.recorder.sent().len(), 1);
}

#[test]
fn pong_send_failure_is_a_warning() {
    let mut rig = Rig::open();
    rig.connect();
    rig.recorder.set_fail_sends(true);
    rig.feed(ping(1));
    assert!(matches!(
        &rig.events()[0],
        HostEvent::Warning {
            event: "beamlink_real_msquic_pong_send_failed",
            ..
        }
    ));
}

// MARK: - 입력

/// 주입 → mouse_up/key_up 이면 80ms 뒤 포커스 검사(바뀔 때만 송신) → 지연 표본.
/// Swift `testTextFocusCheckIsDelayedAndRunsAfterMouseOrKeyboardFocusChanges` 의
/// 계약(80ms 지연, mouse_up·key_up, TEXT_FOCUS_CHANGED)을 동작으로 확인한다.
#[test]
fn d1_015_text_focus_check_is_delayed_and_deduplicated() {
    let mut rig = Rig::open();
    rig.connect();
    rig.recorder.set_text_focused(true);
    rig.feed(input(InputEventType::MouseDown, WALL_START_US));
    rig.advance(Duration::from_millis(100));
    assert!(
        rig.recorder.sent().is_empty(),
        "mouse_down does not check focus"
    );

    rig.feed(input(InputEventType::MouseUp, WALL_START_US));
    rig.advance(Duration::from_millis(79));
    assert!(rig.recorder.sent().is_empty());
    rig.advance(Duration::from_millis(1));
    assert_eq!(rig.sent_types(), ["TEXT_FOCUS_CHANGED"]);
    assert_eq!(rig.recorder.sent()[0].text_focused, Some(true));

    rig.feed(input(InputEventType::KeyUp, WALL_START_US));
    rig.advance(Duration::from_millis(80));
    assert_eq!(rig.recorder.sent().len(), 1, "same focus is not resent");

    rig.recorder.set_text_focused(false);
    rig.feed(input(InputEventType::KeyUp, WALL_START_US));
    rig.advance(Duration::from_millis(80));
    assert_eq!(rig.recorder.sent().len(), 2);
    assert_eq!(
        count(&rig.recorder.calls(), "input.inject mouse_up")
            + count(&rig.recorder.calls(), "input.inject key_up"),
        3
    );
}

/// 지연 표본: 주입 시각 − timestamp_us. 음수·60초 이상은 버린다.
#[test]
fn d1_015_latency_samples_drop_clock_domain_mismatches() {
    let mut rig = Rig::open();
    rig.connect();
    rig.feed(input(InputEventType::MouseMove, WALL_START_US - 12_000));
    rig.feed(input(InputEventType::MouseMove, WALL_START_US + 1));
    rig.feed(input(InputEventType::MouseMove, WALL_START_US - 60_000_000));
    rig.feed(input(InputEventType::MouseMove, WALL_START_US - 59_999_999));
    let latency = rig.session.stats_handle().input_latency();
    assert_eq!(latency.count(), 2);
    assert_eq!(latency.p95_ms(), 59_999.999);
}

/// Swift `testMsQuicTransportLoggingIsVerboseOnlyByDefault` 의 `input_latency_unavailable`
/// 단정: 지연 표본마다 verbose 전용 줄을 Swift 와 같은 이름·필드 순서로 낸다.
#[test]
fn d1_015_latency_lines_are_verbose_only_and_name_clock_domain_mismatches() {
    let mut rig = Rig::open();
    rig.connect();
    rig.feed(input(InputEventType::MouseMove, WALL_START_US - 12_000));
    rig.feed(input(InputEventType::KeyDown, WALL_START_US + 1));
    let lines: Vec<_> = rig
        .events()
        .into_iter()
        .filter_map(|event| match event {
            HostEvent::Log {
                event,
                verbose,
                fields,
            } if event.starts_with("input_latency") => Some((event, verbose, fields)),
            _ => None,
        })
        .collect();
    let now = WALL_START_US.to_string();
    assert_eq!(
        lines,
        vec![
            (
                "input_latency",
                true,
                vec![
                    ("latency_ms", "12.000".to_string()),
                    ("type", "mouse_move".to_string()),
                    ("send_time", (WALL_START_US - 12_000).to_string()),
                    ("receive_time", now.clone()),
                ],
            ),
            (
                "input_latency_unavailable",
                true,
                vec![
                    ("reason", "clock_domain_mismatch".to_string()),
                    ("type", "key_down".to_string()),
                    ("send_time", (WALL_START_US + 1).to_string()),
                    ("receive_time", now),
                ],
            ),
        ]
    );
}

/// 인증 게이트가 켜져 있으면 입력도 인증 뒤에 주입한다(Swift 와 다름 — Swift
/// 는 전송 계층이 게이트보다 먼저 주입했다).
#[test]
fn d1_015_input_is_injected_only_after_authentication() {
    let (mut rig, token) = paired_rig();
    rig.connect();
    rig.feed(input(InputEventType::MouseMove, WALL_START_US));
    assert!(
        !rig.recorder
            .calls()
            .iter()
            .any(|call| call.starts_with("input.inject"))
    );
    rig.feed(device_auth(&token));
    assert!(
        rig.recorder
            .calls()
            .contains(&"input.inject mouse_move".to_string())
    );
}

// MARK: - 수명주기·터미널 인수

/// 터미널 채널 인수는 새 연결의 첫 TERMINAL_* 에서 한 번. 미인증 연결의
/// TERMINAL_* 는 보관되므로 인수하지 않는다.
#[test]
fn par_1_648_terminal_takeover_is_first_message_of_each_connection() {
    let (mut rig, token) = paired_rig();
    rig.connect();
    rig.feed(terminal_request());
    assert!(
        !rig.recorder
            .calls()
            .contains(&"terminal.took_over".to_string()),
        "unauthenticated"
    );
    rig.feed(device_auth(&token));
    rig.feed(terminal_request());
    rig.feed(ControlMessage::new(T::TerminalStreamStart));
    assert_eq!(
        rig.recorder
            .calls()
            .iter()
            .filter(|call| call.starts_with("terminal."))
            .cloned()
            .collect::<Vec<_>>(),
        [
            "terminal.took_over",
            "terminal.handle TERMINAL_REQUEST",
            "terminal.handle TERMINAL_REQUEST",
            "terminal.handle TERMINAL_STREAM_START",
        ]
    );
    // 새 연결: 수락만으로는 인수하지 않는다.
    rig.connect();
    assert!(rig.recorder.calls().is_empty());
    rig.feed(device_auth(&token));
    rig.feed(ControlMessage::new(T::TerminalStreamStop));
    assert_eq!(
        rig.recorder.calls()[0..2],
        ["terminal.took_over", "terminal.handle TERMINAL_STREAM_STOP"]
    );
}

#[test]
fn par_1_648_accept_resets_per_connection_state() {
    let mut rig = Rig::open();
    let serial = rig.session.connection_serial();
    rig.session
        .note_client_connected(Some("10.0.0.2:4242".into()));
    assert_eq!(rig.session.connection_serial(), serial + 1);
    // 다중 연결(2026-12-12): 수락 줄 바로 앞에 다른 연결 수(혼자면 0)를 낸다. Swift 시절 줄은 그대로.
    assert_eq!(
        rig.events(),
        [
            HostEvent::ConnectionPeers { others: 0 },
            HostEvent::ConnectionAccepted {
                remote_address: Some("10.0.0.2:4242".into())
            }
        ]
    );
    assert_eq!(
        rig.recorder.calls(),
        ["display.declare_user_activity", "resources.reset"]
    );
    assert!(rig.session.stats_handle().is_session_active());
}

/// W6 소관 메시지는 라우터로 넘긴다.
#[test]
fn w6_messages_go_to_the_router() {
    let mut rig = Rig::open();
    rig.connect();
    for kind in [
        T::ClipboardGet,
        T::MonitorSelect,
        T::FileListRequest,
        T::HostWake,
    ] {
        rig.feed(ControlMessage::new(kind));
    }
    assert_eq!(
        rig.recorder.calls(),
        [
            "router.route CLIPBOARD_GET",
            "router.route MONITOR_SELECT",
            "router.route FILE_LIST_REQUEST",
            "router.route HOST_WAKE",
        ]
    );
}

/// 라우터가 선택을 받아들이면 세션이 MONITOR_SELECTED → VIDEO_CONFIG → LIST 를
/// 보내고, 캡처 중이면 정지를 기다린 뒤 새 디스플레이로 다시 시작한다(Swift
/// `handleMonitorSelect`, `main.swift:3309-3323`).
#[test]
fn d1_043_monitor_select_follow_up_while_streaming() {
    let mut rig = Rig::open();
    rig.connect();
    rig.feed(start_video(Some(SESSION)));
    assert!(rig.session.is_running());
    rig.recorder.clear_calls();
    rig.recorder.take_sent();

    rig.recorder
        .push_router_follow_up(beamlink_host::RouterFollowUp::MonitorSelected {
            monitor_id: "2".into(),
        });
    rig.feed(ControlMessage {
        monitor_id: Some("2".into()),
        ..ControlMessage::new(T::MonitorSelect)
    });
    let calls = rig.recorder.calls();
    assert_eq!(
        calls[..6],
        [
            "router.route MONITOR_SELECT",
            "send MONITOR_SELECTED",
            "send VIDEO_CONFIG",
            "monitors.send_list",
            "audio.stop",
            "video.stop_capture_and_wait",
        ],
        "{calls:?}"
    );
    assert!(
        calls[6].starts_with(&format!("video.start_capture {SESSION} ")),
        "{calls:?}"
    );
    assert!(rig.session.is_running());
    let sent = rig.recorder.take_sent();
    assert_eq!(sent[0].monitor_id.as_deref(), Some("2"));
    assert_eq!(sent[1].session_id, Some(SESSION));
}

#[test]
fn d1_043_monitor_select_follow_up_while_idle_only_answers() {
    let mut rig = Rig::open();
    rig.connect();
    rig.recorder
        .push_router_follow_up(beamlink_host::RouterFollowUp::MonitorSelected {
            monitor_id: "ALL".into(),
        });
    rig.feed(ControlMessage {
        monitor_id: Some("ALL".into()),
        ..ControlMessage::new(T::MonitorSelect)
    });
    assert_eq!(
        rig.recorder.calls(),
        [
            "router.route MONITOR_SELECT",
            "send MONITOR_SELECTED",
            "send VIDEO_CONFIG",
            "monitors.send_list",
        ]
    );
    let sent = rig.recorder.take_sent();
    assert_eq!(sent[0].monitor_id.as_deref(), Some("ALL"));
    assert_eq!(sent[1].session_id, None);
}

/// GUI 의 가상 디스플레이가 바뀌어도 사용자 선택이 살아 있으면 아무것도 하지 않고, Host
/// 가 대상을 바꾸면 모니터를 고를 때와 같이 MONITOR_SELECTED → VIDEO_CONFIG(새 화면 비율) → 목록 →
/// 캡처 다시 시작 순서로 알린다(폰 맞춤 세로 화면이 연결 도중 생겨도 폰이 새 크기를 받는다).
#[test]
fn d1_043_virtual_display_change_retargets_only_when_monitors_say_so() {
    let mut rig = Rig::open();
    rig.connect();
    rig.feed(start_video(Some(SESSION)));
    rig.recorder.clear_calls();
    rig.recorder.take_sent();

    rig.session.virtual_displays_changed(&[7]);
    assert_eq!(
        rig.recorder.calls(),
        ["monitors.virtual_displays_changed [7]"]
    );

    rig.recorder.clear_calls();
    rig.recorder.set_virtual_retarget(Some(7));
    rig.session.virtual_displays_changed(&[7]);
    let calls = rig.recorder.calls();
    assert_eq!(calls[0], "monitors.virtual_displays_changed [7]");
    let at = |name: &str| {
        calls
            .iter()
            .position(|call| call.starts_with(name))
            .unwrap_or_else(|| panic!("no {name} in {calls:?}"))
    };
    assert!(
        at("send MONITOR_SELECTED") < at("send VIDEO_CONFIG")
            && at("send VIDEO_CONFIG") < at("monitors.send_list")
            && at("monitors.send_list") < at("video.restart_capture "),
        "{calls:?}"
    );
    let sent = rig.recorder.take_sent();
    assert_eq!(sent[0].monitor_id.as_deref(), Some("7"));
    assert_eq!(sent[1].message_type, T::VideoConfig);
    assert_eq!(
        sent[1].session_id,
        Some(SESSION),
        "the new size goes to the live session"
    );
    assert!(rig.events().iter().any(|event| matches!(
        event,
        HostEvent::Log {
            event: "beamlink_real_msquic_capture_retargeted",
            ..
        }
    )));
}

/// 폴 한 번은 control 을 다 꺼낸 뒤 업로드 청크를 처리하고(라우터 `poll`), 매 tick 마다
/// 클립보드 push 확인 시각을 넘긴다.
#[test]
fn w6_poll_drains_upload_chunks_and_tick_drives_clipboard() {
    let mut rig = Rig::open();
    rig.connect();
    let events = beamlink_host::ConnectionEvents::new();
    rig.recorder.push_inbound(ping(1));
    rig.recorder.push_inbound(ping(2));
    assert_eq!(rig.session.poll_once(&events).unwrap(), 2);
    assert_eq!(rig.recorder.router_polls(), 1);
    rig.session.poll_once(&events).unwrap();
    assert_eq!(rig.recorder.router_polls(), 2);

    let before = rig.recorder.clipboard_ticks().len();
    rig.advance(Duration::from_millis(250));
    assert!(rig.recorder.clipboard_ticks().len() > before);
}

/// 승인 대기 중에는 Swift 폴 루프처럼 업로드 청크를 처리하지 않는다.
#[test]
fn w6_upload_chunks_wait_while_pairing_is_pending() {
    let mut rig = Rig::gated();
    rig.connect();
    let events = beamlink_host::ConnectionEvents::new();
    rig.recorder.push_inbound(pairing_request("AA:BB"));
    rig.session.poll_once(&events).unwrap();
    assert!(rig.session.is_pairing_pending());
    assert_eq!(rig.recorder.router_polls(), 0);
}

// MARK: - 종료 3경로·잠금/슬립

fn lock_sleep_calls(rig: &Rig) -> Vec<String> {
    rig.recorder
        .calls()
        .into_iter()
        .filter(|call| call == "display.lock_screen" || call.starts_with("display.sleep_displays"))
        .collect()
}

/// DISCONNECT 명시값 4조합.
#[test]
fn par_1_649_disconnect_lock_sleep_combinations() {
    let cases = [
        (
            Some(true),
            Some(true),
            vec!["display.lock_screen", "display.sleep_displays locked=true"],
        ),
        (Some(true), Some(false), vec!["display.lock_screen"]),
        (
            Some(false),
            Some(true),
            vec!["display.sleep_displays locked=false"],
        ),
        (Some(false), Some(false), vec![]),
    ];
    for (lock, sleep, expected) in cases {
        let mut rig = Rig::open();
        rig.connect();
        rig.feed(disconnect(lock, sleep));
        assert_eq!(lock_sleep_calls(&rig), expected, "{lock:?} {sleep:?}");
    }
}

/// 우선순위: DISCONNECT 명시값 → VIDEO_CONFIG 기억값 → 기본 true/true.
#[test]
fn par_1_649_disconnect_falls_back_to_video_config_then_default() {
    let mut rig = Rig::open();
    rig.connect();
    rig.feed(ControlMessage {
        lock_screen: Some(false),
        ..ControlMessage::new(T::VideoConfig)
    });
    rig.feed(disconnect(None, None));
    assert_eq!(
        lock_sleep_calls(&rig),
        ["display.sleep_displays locked=false"]
    );

    let mut explicit = Rig::open();
    explicit.connect();
    explicit.feed(ControlMessage {
        lock_screen: Some(false),
        sleep_display: Some(false),
        ..ControlMessage::new(T::VideoConfig)
    });
    explicit.feed(disconnect(Some(true), None));
    assert_eq!(lock_sleep_calls(&explicit), ["display.lock_screen"]);

    let mut default = Rig::open();
    default.connect();
    default.feed(disconnect(None, None));
    assert_eq!(
        lock_sleep_calls(&default),
        ["display.lock_screen", "display.sleep_displays locked=true"]
    );
}

/// wake assertion 을 잠금·슬립보다 먼저 놓는다. 잠금이 실패하면 슬립이 잠금을 겸한다.
#[test]
fn par_1_649_assertion_is_released_before_locking() {
    let mut rig = Rig::open();
    rig.connect();
    rig.recorder.set_lock_succeeds(false);
    rig.feed(disconnect(None, None));
    let calls = rig.recorder.calls();
    let last_end = calls
        .iter()
        .rposition(|call| call == "display.end_assertion")
        .unwrap();
    let lock = calls
        .iter()
        .position(|call| call == "display.lock_screen")
        .unwrap();
    assert!(last_end < lock);
    assert_eq!(calls.last().unwrap(), "display.sleep_displays locked=false");
}

/// peer_shutdown: 0.4초 뒤 폰 주도 종료로 정리(잠금 기본값).
#[test]
fn par_1_649_peer_shutdown_waits_four_hundred_ms() {
    let mut rig = Rig::open();
    rig.connect();
    rig.session.connection_shutdown("peer_shutdown");
    assert!(rig.recorder.calls().is_empty());
    rig.advance(Duration::from_millis(399));
    assert!(lock_sleep_calls(&rig).is_empty());
    rig.advance(Duration::from_millis(1));
    assert_eq!(
        lock_sleep_calls(&rig),
        ["display.lock_screen", "display.sleep_displays locked=true"]
    );
    // 다중 연결(2026-12-12): 종료 줄 바로 앞에 다른 연결 수(혼자면 0).
    assert_eq!(
        rig.events(),
        [
            HostEvent::ConnectionPeers { others: 0 },
            HostEvent::QuicShutdown {
                reason: "peer_shutdown".into()
            }
        ]
    );
}

/// shutdown 콜백보다 늦게 온 DISCONNECT 의 선호가 이긴다; 잠금은 한 번만.
#[test]
fn par_1_649_late_disconnect_wins_and_locks_once() {
    let mut rig = Rig::open();
    rig.connect();
    rig.session.connection_shutdown("peer_shutdown");
    rig.advance(Duration::from_millis(100));
    rig.feed(disconnect(Some(false), Some(true)));
    rig.advance(Duration::from_millis(400));
    assert_eq!(
        lock_sleep_calls(&rig),
        ["display.sleep_displays locked=false"]
    );
    // 정리(noteClientDisconnected)는 두 경로 모두 한다.
    assert_eq!(count(&rig.recorder.calls(), "terminal.session_ended"), 2);
}

/// 0.4초 안에 새 연결이 채택되면 옛 연결 정리는 폐기(새 세션을 잠그지 않음).
#[test]
fn par_1_649_reconnect_within_the_delay_discards_the_cleanup() {
    let mut rig = Rig::open();
    rig.connect();
    rig.session.connection_shutdown("peer_shutdown");
    rig.advance(Duration::from_millis(200));
    rig.session.note_client_connected(None);
    rig.advance(Duration::from_millis(400));
    assert!(lock_sleep_calls(&rig).is_empty());
    assert_eq!(count(&rig.recorder.calls(), "terminal.session_ended"), 0);
}

/// transport_shutdown(링크 끊김)은 잠그지 않고 즉시 정리만.
#[test]
fn par_1_649_transport_shutdown_never_locks() {
    let mut rig = Rig::open();
    rig.connect();
    rig.session.connection_shutdown("transport_shutdown");
    rig.advance(Duration::from_secs(1));
    assert!(lock_sleep_calls(&rig).is_empty());
    assert!(rig.recorder.calls().contains(&"clipboard.stop".to_string()));
    assert!(!rig.session.stats_handle().is_session_active());
}

/// Host 주도 종료(로컬 입력 등)는 잠그지 않고 DISCONNECT(reason) 를 보낸다.
#[test]
fn par_1_649_host_initiated_disconnect_never_locks() {
    let mut rig = Rig::open();
    rig.connect();
    rig.session.handle_host_initiated_disconnect("local_input");
    assert!(lock_sleep_calls(&rig).is_empty());
    assert!(
        rig.recorder
            .calls()
            .contains(&"transport.disconnect_client local_input".to_string())
    );
    // 다중 연결(2026-12-12): 종료 줄 바로 앞에 다른 연결 수(혼자면 0).
    assert_eq!(
        rig.events(),
        [
            HostEvent::ConnectionPeers { others: 0 },
            HostEvent::HostDisconnectedClient {
                reason: "local_input".into()
            }
        ]
    );
}

/// 같은 연결의 두 번째 종료 보고는 잠그지 않는다. 새 연결은 가드를 푼다.
#[test]
fn par_1_649_duplicate_teardown_guard_resets_on_accept() {
    let mut rig = Rig::open();
    rig.connect();
    rig.feed(disconnect(Some(true), Some(false)));
    rig.session.handle_client_initiated_disconnect(None, None);
    assert_eq!(lock_sleep_calls(&rig), ["display.lock_screen"]);
    rig.connect();
    rig.feed(disconnect(Some(true), Some(false)));
    assert_eq!(lock_sleep_calls(&rig), ["display.lock_screen"]);
}

/// unauthenticated 연결의 DISCONNECT 도 게이트를 지나 처리된다(Swift 와 같음).
#[test]
fn par_1_649_disconnect_passes_the_gate() {
    let (mut rig, _) = paired_rig();
    rig.connect();
    rig.feed(disconnect(Some(false), Some(false)));
    assert!(
        rig.events()
            .iter()
            .any(|event| matches!(event, HostEvent::ClientDisconnected { .. }))
    );
}

// MARK: - 끊김 정리

#[test]
fn par_1_650_disconnect_cleanup_order() {
    let mut rig = Rig::open();
    rig.connect();
    rig.session.note_client_disconnected();
    assert_eq!(
        rig.recorder.calls(),
        [
            "router.cancel_downloads",
            "transport.close_file_stream",
            "router.discard_uploads",
            "input.reset_state",
            "display.end_assertion",
            "terminal.session_ended",
        ]
    );
    assert!(!rig.session.stats_handle().is_session_active());
}

/// 끊겨도 터미널 인수 기록은 그대로 — 같은 연결이면 다시 인수하지 않는다.
#[test]
fn par_1_650_terminals_survive_and_next_connection_takes_over() {
    let mut rig = Rig::open();
    rig.connect();
    rig.feed(terminal_request());
    rig.session.connection_shutdown("transport_shutdown");
    rig.connect();
    rig.feed(terminal_request());
    assert_eq!(
        rig.recorder.calls(),
        ["terminal.took_over", "terminal.handle TERMINAL_REQUEST"]
    );
}

// MARK: - 통계

#[test]
fn par_1_651_stats_are_not_emitted_without_a_session() {
    let mut rig = Rig::open();
    rig.advance(Duration::from_secs(2));
    assert!(rig.events().is_empty());
    assert!(rig.session.emit_stats().is_none());
}

/// 2초마다: fps·bitrate 는 그 창의 송신, 창은 매번 0 으로. 클라이언트 통계는
/// 보고 전 None.
#[test]
fn par_1_651_stats_window_every_two_seconds() {
    let mut rig = Rig::open();
    rig.connect();
    let stats = rig.session.stats_handle();
    for _ in 0..120 {
        stats.record_video_frame_sent(960);
    }
    stats.record_audio_datagram_sent(80);
    rig.recorder.set_outstanding_datagrams(3);
    rig.recorder.set_dropped_frames(7);
    rig.recorder.set_smoothed(Some(41.5), Some(0.25));
    rig.recorder.set_resources(HostResources {
        cpu_percent: 12.5,
        memory_mb: 80.0,
    });
    rig.feed(ping(1));
    rig.advance(Duration::from_millis(1_999));
    assert!(rig.events().is_empty());
    rig.advance(Duration::from_millis(1));
    let HostEvent::Stats(snapshot) = rig.events().pop().unwrap() else {
        panic!("stats event");
    };
    assert_eq!(snapshot.fps, 60.0);
    assert_eq!(snapshot.video_bitrate_bps, 120 * 1_000 * 8 / 2);
    assert_eq!(snapshot.audio_bitrate_bps, 100 * 8 / 2);
    assert_eq!(snapshot.datagrams_sent, 121);
    assert_eq!(snapshot.datagrams_outstanding, 3);
    assert_eq!(snapshot.dropped_frames, 7);
    assert_eq!(snapshot.control_messages, 1);
    assert_eq!((snapshot.rtt_ms, snapshot.loss_pct), (41.5, 0.25));
    assert_eq!(snapshot.client.jitter_ms, None);
    assert_eq!(snapshot.host.cpu_percent, 12.5);
    assert_eq!(snapshot.quality, VideoEncoderConfig::default());

    rig.recorder.take_events();
    rig.advance(Duration::from_secs(2));
    let HostEvent::Stats(next) = rig.events().pop().unwrap() else {
        panic!("stats event");
    };
    assert_eq!(
        (next.fps, next.video_bitrate_bps, next.datagrams_sent),
        (0.0, 0, 121)
    );
}

/// flow bitrate 는 FRAME_ACK 폰일 때만, 평활값이 없으면 0.
#[test]
fn par_1_651_flow_bitrate_only_for_frame_ack_clients() {
    let mut rig = Rig::open();
    rig.connect();
    rig.recorder.set_flow_stats(FlowStats {
        frame_window: 4,
        frames_in_flight: 2,
        min_rtt_ms: Some(18.0),
        smoothed_rtt_ms: Some(22.0),
        flow_bitrate_bps: Some(3_000_000),
    });
    let without = rig.session.emit_stats().unwrap();
    assert_eq!(without.flow_bitrate_bps, None);
    assert!(!without.frame_ack);
    assert_eq!((without.rtt_ms, without.loss_pct), (0.0, 0.0));
    rig.feed(video_config(1280, 720, Some(true)));
    let with = rig.session.emit_stats().unwrap();
    assert_eq!(with.flow_bitrate_bps, Some(3_000_000));
    assert_eq!((with.frame_window, with.frames_in_flight), (4, 2));
    assert_eq!(with.frame_ack_min_rtt_ms, Some(18.0));
}

/// 새 연결은 메시지 수·지연·클라이언트 통계를 지우고, 누적 송신 수는 둔다.
#[test]
fn par_1_651_accept_resets_session_counters() {
    let mut rig = Rig::open();
    rig.connect();
    let stats = rig.session.stats_handle();
    stats.record_video_frame_sent(10);
    rig.feed(input(InputEventType::MouseMove, WALL_START_US - 5_000));
    rig.feed(ControlMessage {
        jitter_ms: Some(9),
        ..telemetry(None, None)
    });
    rig.connect();
    let snapshot = rig.session.emit_stats().unwrap();
    assert_eq!(snapshot.control_messages, 0);
    assert_eq!(snapshot.input_latency_count, 0);
    assert_eq!(snapshot.client.jitter_ms, None);
    assert_eq!(snapshot.datagrams_sent, 1);
}

// MARK: - 폴 루프 드라이버

/// 연결 이벤트를 먼저 적용하고 control 을 처리한다. 수신 오류는 그대로 돌려준다.
#[test]
fn poll_once_applies_connection_events_then_controls() {
    let mut rig = Rig::open();
    let events = ConnectionEvents::new();
    events.push(ConnectionEvent::Accepted {
        remote_address: Some("a".into()),
    });
    rig.recorder.push_inbound(hello());
    rig.recorder.push_inbound(ping(1));
    assert_eq!(rig.session.poll_once(&events).unwrap(), 2);
    assert_eq!(rig.session.connection_serial(), 1);
    assert_eq!(rig.sent_types(), ["VIDEO_CONFIG", "AUDIO_CONFIG", "PONG"]);

    events.push(ConnectionEvent::Shutdown {
        reason: "transport_shutdown".into(),
    });
    rig.recorder
        .push_inbound_error(TransportError::NotListening);
    assert_eq!(
        rig.session.poll_once(&events),
        Err(TransportError::NotListening)
    );
    assert!(!rig.session.stats_handle().is_session_active());
}
