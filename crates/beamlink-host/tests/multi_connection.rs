//! Host 다중 연결 시험(원격 머신 계획 2단계): 연결별 인증·control 응답, 미인증 연결의 격리,
//! 화면 소유 이전, 연결별 터미널 라우팅, 같은 기기 재접속 정리, 인증 연결 상한.
//! 기록 전송·수동 시계만 쓴다(실제 QUIC·화면·입력 없음).

mod common;

use std::time::Duration;

use beamlink_host::{ConnectionEvent, ConnectionEvents, DeviceToken, auth_reason};
use beamlink_protocol::{ControlMessage, ControlMessageType as T, InputEventType};
use beamlink_quic::ConnectionId;
use common::{
    Rig, SESSION, device_auth, disconnect, hello, input, ping, start_video, terminal_request,
    trust_entry, trust_file, video_config,
};

const PHONE: ConnectionId = ConnectionId::new(1);
const MAC: ConnectionId = ConnectionId::new(2);
const STRANGER: ConnectionId = ConnectionId::new(3);
const PHONE_AGAIN: ConnectionId = ConnectionId::new(4);

struct Multi {
    rig: Rig,
    events: ConnectionEvents,
    phone_token: String,
    mac_token: String,
}

/// 페어링된 폰(phone-1)과 다른 Mac(mac-1)이 신뢰 파일에 있는 게이트 모드.
fn multi() -> Multi {
    let rig = Rig::gated();
    let phone = DeviceToken::from_random_bytes(&[9; 32]);
    let mac = DeviceToken::from_random_bytes(&[7; 32]);
    rig.write_trust(&trust_file(&[
        trust_entry("phone-1", "Pixel", "AA", false, Some(&phone.hash)),
        trust_entry("mac-1", "Studio", "CC", false, Some(&mac.hash)),
    ]));
    Multi {
        rig,
        events: ConnectionEvents::new(),
        phone_token: phone.token,
        mac_token: mac.token,
    }
}

impl Multi {
    fn poll(&mut self) {
        self.rig.session.poll_once(&self.events).expect("poll");
    }

    fn open(&mut self, connection: ConnectionId) {
        self.events.push(ConnectionEvent::Opened {
            connection,
            remote_address: Some("192.168.0.20:50000".into()),
        });
        self.poll();
    }

    fn close(&mut self, connection: ConnectionId, reason: &str) {
        self.events.push(ConnectionEvent::Closed {
            connection,
            reason: reason.into(),
        });
        self.poll();
    }

    fn send(&mut self, connection: ConnectionId, message: ControlMessage) {
        self.rig.recorder.push_inbound_from(connection, message);
        self.poll();
    }

    fn authorize(&mut self, connection: ConnectionId, token: &str) {
        self.send(connection, device_auth(token));
        assert!(
            self.rig.session.is_connection_authorized(connection),
            "{connection} must be authorized"
        );
    }

    fn types_to(&self, connection: ConnectionId) -> Vec<&'static str> {
        self.rig
            .recorder
            .sent_to(connection)
            .iter()
            .map(|message| message.message_type.as_str())
            .collect()
    }

    fn calls(&self) -> Vec<String> {
        self.rig.recorder.calls()
    }

    fn clear(&self) {
        self.rig.recorder.clear_calls();
        self.rig.recorder.take_sent();
        self.rig.recorder.take_events();
    }

    /// 폰을 붙여 인증하고 화면을 시작한 뒤 기록을 비운다.
    fn phone_streaming(&mut self) {
        self.open(PHONE);
        let token = self.phone_token.clone();
        self.authorize(PHONE, &token);
        self.send(PHONE, hello());
        self.send(PHONE, start_video(Some(SESSION)));
        assert_eq!(self.rig.session.screen_connection(), Some(PHONE));
        assert!(self.rig.session.is_running());
        self.clear();
    }
}

/// FRAME_ACK 를 켠 폰이 끊긴 뒤 HELLO 도 FRAME_ACK 선언도 없는 연결(브라우저 화면 보기)이 화면을 시작하면, 폰의
/// 선언을 물려받지 않는다. 물려받으면 오지 않을 ACK 를 기다리며 처음 몇 장 뒤로 영상이 멈춘다.
#[test]
fn a_connection_without_hello_does_not_inherit_the_previous_frame_ack() {
    let mut multi = multi();
    multi.phone_streaming();
    let mut declared = start_video(Some(SESSION));
    declared.frame_ack = Some(true);
    multi.send(PHONE, declared);
    assert!(multi.rig.session.client_supports_frame_ack());
    multi.close(PHONE, "transport_shutdown");

    multi.open(MAC);
    let token = multi.mac_token.clone();
    multi.authorize(MAC, &token);
    multi.clear();
    multi.send(MAC, video_config(1920, 1080, None));
    multi.send(MAC, start_video(None));
    assert_eq!(multi.rig.session.screen_connection(), Some(MAC));
    assert!(!multi.rig.session.client_supports_frame_ack());
    assert_eq!(
        multi.rig.session.video_config().keyframe_interval_seconds,
        2
    );
    // 두 메시지가 와도 초기화는 연결마다 한 번이다.
    let resets = multi
        .calls()
        .iter()
        .filter(|call| *call == "video.reset_flow")
        .count();
    assert_eq!(resets, 1);
}

/// 폰이 화면을 보는 중에 다른 연결이 넘겨받아도 같다. 폰이 되찾으면 폰의 새 선언을 쓴다.
#[test]
fn taking_the_screen_over_drops_the_other_connections_frame_ack() {
    let mut multi = multi();
    multi.phone_streaming();
    let mut declared = start_video(Some(SESSION));
    declared.frame_ack = Some(true);
    multi.send(PHONE, declared.clone());

    multi.open(MAC);
    let token = multi.mac_token.clone();
    multi.authorize(MAC, &token);
    multi.send(MAC, start_video(None));
    assert_eq!(multi.rig.session.screen_connection(), Some(MAC));
    assert!(!multi.rig.session.client_supports_frame_ack());
    assert_eq!(
        multi.rig.session.video_config().keyframe_interval_seconds,
        2
    );

    multi.send(PHONE, declared);
    assert_eq!(multi.rig.session.screen_connection(), Some(PHONE));
    assert!(multi.rig.session.client_supports_frame_ack());
}

/// 두 연결이 동시에 붙어 각자 인증하고, 각자의 PING 에 자기 연결로 PONG 을 받는다.
#[test]
fn two_connections_get_their_own_control_replies() {
    let mut multi = multi();
    multi.open(PHONE);
    multi.open(MAC);
    assert_eq!(multi.rig.session.connection_count(), 2);
    let (phone, mac) = (multi.phone_token.clone(), multi.mac_token.clone());
    multi.authorize(PHONE, &phone);
    multi.authorize(MAC, &mac);
    multi.clear();

    multi.send(PHONE, ping(1));
    multi.send(MAC, ping(2));
    let phone_pongs = multi.rig.recorder.sent_to(PHONE);
    let mac_pongs = multi.rig.recorder.sent_to(MAC);
    assert_eq!(phone_pongs.len(), 1);
    assert_eq!(mac_pongs.len(), 1);
    assert_eq!(phone_pongs[0].message_type, T::Pong);
    assert_eq!(phone_pongs[0].sequence, Some(1));
    assert_eq!(mac_pongs[0].sequence, Some(2));
    // 먼저 인증한 폰이 주 연결이다.
    assert_eq!(multi.rig.session.primary_connection(), Some(PHONE));
}

/// 미인증 연결은 인증된 화면 연결을 끊거나 대체하지 못한다: 잘못된 인증·보관 마감·DISCONNECT
/// 모두 그 연결만 정리한다.
#[test]
fn unauthenticated_connection_cannot_disconnect_or_replace_an_authenticated_one() {
    let mut multi = multi();
    multi.phone_streaming();

    // 붙기만 해도, 인증 전 메시지를 보내도 화면 연결은 그대로.
    multi.open(STRANGER);
    multi.send(STRANGER, hello());
    multi.send(STRANGER, input(InputEventType::MouseDown, 1));
    multi.send(STRANGER, start_video(None));
    assert_eq!(multi.rig.session.screen_connection(), Some(PHONE));
    assert!(multi.rig.session.is_running());
    assert!(
        !multi
            .calls()
            .iter()
            .any(|call| call.starts_with("input.inject")),
        "held messages are never injected: {:?}",
        multi.calls()
    );

    // 10초 보관 마감: 미인증 연결만 끊긴다.
    multi.rig.advance(Duration::from_secs(11));
    let calls = multi.calls();
    assert!(
        calls.contains(&format!(
            "transport.disconnect_connection {STRANGER} {}",
            auth_reason::PAIRING_REQUIRED
        )),
        "{calls:?}"
    );
    for forbidden in [
        format!(
            "transport.disconnect_connection {PHONE} {}",
            auth_reason::PAIRING_REQUIRED
        ),
        "video.stop_capture".to_string(),
        "input.reset_state".to_string(),
        "display.end_assertion".to_string(),
        "router.cancel_downloads".to_string(),
        "clipboard.stop".to_string(),
    ] {
        assert!(
            !calls.contains(&forbidden),
            "{forbidden} must not run: {calls:?}"
        );
    }
    assert!(multi.rig.session.is_running());
    assert!(multi.rig.session.is_connection_authorized(PHONE));

    // 다른 미인증 연결: 틀린 토큰은 그 연결만 끊고, DISCONNECT 는 화면을 잠그지 않는다.
    multi.clear();
    multi.open(ConnectionId::new(9));
    multi.send(ConnectionId::new(9), device_auth("wrong-token"));
    multi.open(ConnectionId::new(10));
    multi.send(ConnectionId::new(10), disconnect(Some(true), Some(true)));
    let calls = multi.calls();
    assert!(calls.contains(&format!(
        "transport.disconnect_connection 9 {}",
        auth_reason::PAIRING_REQUIRED
    )));
    assert!(
        !calls.contains(&"display.lock_screen".to_string()),
        "{calls:?}"
    );
    assert!(
        !calls.contains(&"video.stop_capture".to_string()),
        "{calls:?}"
    );
    assert_eq!(multi.rig.session.screen_connection(), Some(PHONE));
    assert!(multi.rig.session.is_running());

    // 링크 끊김으로 닫혀도 마찬가지다.
    multi.open(STRANGER);
    multi.close(STRANGER, "transport_shutdown");
    assert!(multi.rig.session.is_running());
    assert!(!multi.calls().contains(&"video.stop_capture".to_string()));
}

/// 새 START_VIDEO 는 화면을 넘겨받는다. 이전 화면 연결은 화면 기능만 잃고 연결은 유지된다.
#[test]
fn start_video_moves_the_screen_to_the_new_connection() {
    let mut multi = multi();
    multi.phone_streaming();
    multi.open(MAC);
    let mac = multi.mac_token.clone();
    multi.authorize(MAC, &mac);
    multi.clear();

    // 화면 연결이 따로 있으면 다른 연결의 입력·화면 설정은 받지 않는다.
    let before = multi.rig.session.video_config();
    multi.send(MAC, input(InputEventType::MouseDown, 1));
    multi.send(MAC, video_config(640, 480, None));
    assert!(
        !multi
            .calls()
            .iter()
            .any(|call| call.starts_with("input.inject"))
    );
    assert_eq!(
        multi.rig.session.video_config(),
        before,
        "non-owner VIDEO_CONFIG is ignored"
    );

    multi.send(MAC, start_video(Some(SESSION)));
    assert_eq!(multi.rig.session.screen_connection(), Some(MAC));
    assert_eq!(multi.rig.session.primary_connection(), Some(MAC));
    let calls = multi.calls();
    assert!(
        calls.contains(&"input.reset_state".to_string()),
        "previous screen input released"
    );
    assert!(
        calls
            .iter()
            .any(|call| call.starts_with("video.restart_capture")),
        "capture moves to the new owner: {calls:?}"
    );
    assert!(
        !calls
            .iter()
            .any(|call| call.starts_with("transport.disconnect_connection")),
        "no connection is dropped: {calls:?}"
    );
    let to_mac = multi.types_to(MAC);
    assert!(to_mac.contains(&"VIDEO_CONFIG"), "{to_mac:?}");
    assert!(to_mac.contains(&"AUDIO_CONFIG"), "{to_mac:?}");

    // 이제 폰의 입력은 무시되고 Mac 의 입력만 주입된다. 폰 연결은 여전히 control 에 답한다.
    multi.clear();
    multi.send(PHONE, input(InputEventType::MouseDown, 2));
    assert!(
        !multi
            .calls()
            .iter()
            .any(|call| call.starts_with("input.inject"))
    );
    multi.send(MAC, input(InputEventType::MouseDown, 3));
    assert!(
        multi
            .calls()
            .iter()
            .any(|call| call.starts_with("input.inject"))
    );
    multi.send(PHONE, ping(5));
    assert_eq!(multi.types_to(PHONE), ["PONG"]);
    assert!(multi.rig.session.is_connection_authorized(PHONE));
}

/// 다른 연결이 화면을 쓰는 동안의 HELLO 는 캡처를 멈추지 않고 설정만 그 연결에 알린다.
#[test]
fn hello_from_a_second_connection_leaves_the_screen_alone() {
    let mut multi = multi();
    multi.phone_streaming();
    multi.open(MAC);
    let mac = multi.mac_token.clone();
    multi.authorize(MAC, &mac);
    multi.clear();

    multi.send(MAC, hello());
    let calls = multi.calls();
    for forbidden in [
        "video.stop_capture_and_wait",
        "clipboard.stop",
        "monitors.reset_selection",
    ] {
        assert!(
            !calls.contains(&forbidden.to_string()),
            "{forbidden}: {calls:?}"
        );
    }
    assert_eq!(multi.types_to(MAC), ["VIDEO_CONFIG", "AUDIO_CONFIG"]);
    assert!(multi.types_to(PHONE).is_empty());
    assert!(multi.rig.session.is_running());
}

/// 터미널 메시지는 연결별 링크로 가고, 한 연결이 끝나면 그 연결의 링크만 끝난다.
#[test]
fn terminal_messages_are_routed_per_connection() {
    let mut multi = multi();
    multi.open(PHONE);
    multi.open(MAC);
    let (phone, mac) = (multi.phone_token.clone(), multi.mac_token.clone());
    multi.authorize(PHONE, &phone);
    multi.authorize(MAC, &mac);
    multi.clear();

    multi.send(PHONE, terminal_request());
    multi.send(MAC, terminal_request());
    multi.send(PHONE, terminal_request());
    assert_eq!(
        multi.calls(),
        [
            "terminal.took_over 1",
            "terminal.handle TERMINAL_REQUEST from 1",
            "terminal.took_over 2",
            "terminal.handle TERMINAL_REQUEST from 2",
            "terminal.handle TERMINAL_REQUEST from 1",
        ]
    );

    multi.clear();
    multi.close(MAC, "transport_shutdown");
    let calls = multi.calls();
    assert!(
        calls.contains(&"terminal.session_ended 2".to_string()),
        "{calls:?}"
    );
    assert!(
        !calls.contains(&"terminal.session_ended 1".to_string()),
        "{calls:?}"
    );
    multi.send(PHONE, terminal_request());
    assert!(
        multi
            .calls()
            .contains(&"terminal.handle TERMINAL_REQUEST from 1".to_string())
    );
}

/// 폰이 다시 붙으면 옛 연결은 새 연결이 **인증된 뒤에야** 닫히고, 화면은 새 연결로 넘어간다.
#[test]
fn same_device_reconnect_closes_the_old_connection_only_after_authentication() {
    let mut multi = multi();
    multi.phone_streaming();
    multi.open(PHONE_AGAIN);
    assert!(
        !multi
            .calls()
            .contains(&format!("transport.close_connection {PHONE}")),
        "accepting alone never drops the old connection"
    );
    let token = multi.phone_token.clone();
    multi.authorize(PHONE_AGAIN, &token);
    let calls = multi.calls();
    assert!(
        calls.contains(&format!("transport.close_connection {PHONE}")),
        "{calls:?}"
    );
    assert_eq!(multi.rig.session.screen_connection(), Some(PHONE_AGAIN));
    assert_eq!(multi.rig.session.connection_count(), 1);
    // 옛 연결은 잠금·정리 없이 조용히 닫힌다(옛 정책의 대체와 같다).
    assert!(!calls.contains(&"display.lock_screen".to_string()));
}

/// 인증 연결 상한이면 새로 인증하려는 연결만 `too_many_connections` 로 끊긴다.
#[test]
fn authentication_over_the_connection_cap_is_refused() {
    let mut multi = multi();
    multi.phone_streaming();
    multi.open(MAC);
    multi.rig.recorder.refuse_authentication(MAC);
    let mac = multi.mac_token.clone();
    multi.send(MAC, device_auth(&mac));
    assert!(!multi.rig.session.is_connection_authorized(MAC));
    let calls = multi.calls();
    assert!(
        calls.contains(&format!(
            "transport.disconnect_connection {MAC} {}",
            auth_reason::TOO_MANY_CONNECTIONS
        )),
        "{calls:?}"
    );
    assert!(multi.rig.session.is_running());
    assert_eq!(multi.rig.session.screen_connection(), Some(PHONE));
}

/// GUI 가 남은 연결을 알아 폰 화면 세션을 지키도록, 수락·종료 줄 바로 앞에 다른 연결 수를 낸다.
#[test]
fn peers_count_precedes_accept_and_shutdown_lines() {
    use beamlink_host::HostEvent;
    let peers_before = |events: &[HostEvent], target: fn(&HostEvent) -> bool| -> Vec<usize> {
        events
            .windows(2)
            .filter(|pair| target(&pair[1]))
            .map(|pair| match pair[0] {
                HostEvent::ConnectionPeers { others } => others,
                ref other => panic!("no peers line before {:?}: {other:?}", pair[1]),
            })
            .collect()
    };
    let mut multi = multi();
    multi.open(PHONE);
    let phone_token = multi.phone_token.clone();
    multi.authorize(PHONE, &phone_token);
    multi.open(MAC);
    let mac_token = multi.mac_token.clone();
    multi.authorize(MAC, &mac_token);
    let accepted = |e: &HostEvent| matches!(e, HostEvent::ConnectionAccepted { .. });
    assert_eq!(peers_before(&multi.rig.events(), accepted), vec![0, 1]);

    // 다른 Mac 이 끊겨도 폰이 남아 있다(1) → GUI 는 화면 세션을 정리하지 않는다.
    multi.close(MAC, "transport_shutdown");
    let shutdown = |e: &HostEvent| matches!(e, HostEvent::QuicShutdown { .. });
    assert_eq!(peers_before(&multi.rig.events(), shutdown), vec![1]);
    // 마지막 연결이 끊기면 0.
    multi.close(PHONE, "transport_shutdown");
    assert_eq!(peers_before(&multi.rig.events(), shutdown), vec![1, 0]);
}

/// 혼자 붙은 폰은 옛 단일 연결과 같은 정리를 한다: 링크가 끊기면 전체 정리·캡처 정지.
#[test]
fn sole_phone_cleanup_matches_the_single_connection_policy() {
    let mut multi = multi();
    multi.phone_streaming();
    multi.close(PHONE, "transport_shutdown");
    let calls = multi.calls();
    let expected = [
        "router.cancel_downloads",
        "transport.close_file_stream",
        "router.discard_uploads",
        "input.reset_state",
        "display.end_assertion",
        "terminal.session_ended 1",
    ];
    let positions: Vec<usize> = expected
        .iter()
        .map(|name| {
            calls
                .iter()
                .position(|call| call == name)
                .unwrap_or_else(|| panic!("{name} missing: {calls:?}"))
        })
        .collect();
    assert!(
        positions.windows(2).all(|pair| pair[0] < pair[1]),
        "{calls:?}"
    );
    assert!(calls.contains(&"video.stop_capture".to_string()));
    assert!(!multi.rig.session.is_running());
    assert_eq!(multi.rig.session.connection_count(), 0);
}

/// 원격 Mac 연결이 남아 있어도 화면 세션 주인(폰)이 끊기면 ScreenSessionEnded 가 발행되고,
/// 원격 Mac 만 끊길 때는 발행되지 않는다.
#[test]
fn screen_session_ended_fires_when_screen_owner_leaves_with_other_peer_alive() {
    use beamlink_host::HostEvent;
    let mut multi = multi();
    multi.open(MAC);
    let mac_token = multi.mac_token.clone();
    multi.authorize(MAC, &mac_token);
    multi.phone_streaming();

    // 원격 Mac 이 먼저 끊겨도 화면 세션은 살아 있다.
    multi.close(MAC, "transport_shutdown");
    assert!(
        !multi
            .rig
            .events()
            .iter()
            .any(|e| matches!(e, HostEvent::ScreenSessionEnded)),
        "비화면 연결 종료는 ScreenSessionEnded 를 내면 안 된다"
    );
    multi.clear();

    // 원격 Mac 이 다시 붙은 상태에서 폰(화면 주인)이 끊기면 즉시 ScreenSessionEnded 를 낸다.
    multi.open(MAC);
    multi.authorize(MAC, &mac_token);
    multi.clear();
    multi.close(PHONE, "transport_shutdown");
    assert!(
        multi
            .rig
            .events()
            .iter()
            .any(|e| matches!(e, HostEvent::ScreenSessionEnded)),
        "화면 세션 주인이 끊기면 다른 연결이 남아 있어도 ScreenSessionEnded 를 내야 한다"
    );
    assert_eq!(multi.rig.session.connection_count(), 1);
}
