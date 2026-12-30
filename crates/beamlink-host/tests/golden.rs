//! Swift 원본에서 만든 골든(`tools/parity/host-session-golden`)과의 비교.
//!
//! - E/X: Host 송신 메시지를 Rust 생성 함수로, 그리고 일부는 세션 코어를 실제로
//!   돌려 만든 바이트가 Swift 와 같아야 한다.
//! - I: Swift 가 인코딩한 폰 메시지를 디코드해 세션에 먹인다.
//! - K/S/N/M/R/Q/P/L: 토큰·해시·지문·PIN·신뢰 파일·입력 지연 통계 값.

mod common;

use std::collections::BTreeMap;
use std::time::Duration;

use beamlink_host::testing::ScriptedRandom;
use beamlink_host::{
    CaptureStartError, DeviceToken, FingerprintError, HostEvent, InputLatencySample,
    InputLatencyStats, TrustedDeviceStore, VideoCodec, VideoEncoderConfig, audio_config_message,
    normalized_fingerprint, pairing_reject_message, pairing_response_message, pong_message,
    reject_reason, telemetry_echo_message, verify_pin, video_config_message,
};
use beamlink_protocol::{
    ControlCodec, ControlMessage, ControlMessageType as T, ErrorCode, InputEventType,
};
use common::{Rig, SESSION, TempDir};

const GOLDEN: &str = include_str!("golden/host_session_v1.txt");

struct Golden {
    records: BTreeMap<(char, String), Vec<String>>,
}

impl Golden {
    fn load() -> Self {
        let mut records = BTreeMap::new();
        for line in GOLDEN.lines().filter(|line| !line.starts_with('#')) {
            let mut fields = line.split(' ');
            let kind = fields.next().unwrap().chars().next().unwrap();
            let id = fields.next().unwrap().to_string();
            let rest: Vec<String> = fields.map(str::to_string).collect();
            assert!(
                records.insert((kind, id.clone()), rest).is_none(),
                "duplicate golden {kind} {id}"
            );
        }
        Self { records }
    }

    fn get(&self, kind: char, id: &str) -> &[String] {
        self.records
            .get(&(kind, id.to_string()))
            .unwrap_or_else(|| panic!("missing golden {kind} {id}"))
    }

    fn ids(&self, kind: char) -> Vec<String> {
        self.records
            .keys()
            .filter(|(k, _)| *k == kind)
            .map(|(_, id)| id.clone())
            .collect()
    }

    fn encoded(&self, id: &str) -> Vec<u8> {
        unhex(&self.get('E', id)[0])
    }

    fn inbound(&self, id: &str) -> ControlMessage {
        ControlCodec::decode(&unhex(&self.get('I', id)[0])).expect("Swift-encoded inbound decodes")
    }
}

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&text[index..index + 2], 16).unwrap())
        .collect()
}

fn utf8(text: &str) -> String {
    String::from_utf8(unhex(text)).unwrap()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn encode(message: &ControlMessage) -> Vec<u8> {
    ControlCodec::encode(message).expect("encodes")
}

fn ascending_token() -> String {
    let bytes: [u8; 32] = std::array::from_fn(|index| index as u8);
    DeviceToken::from_random_bytes(&bytes).token
}

// MARK: - 송신 바이트(함수 단위)

/// PAIRING_RESPONSE(Mac 이름 3종) + 이름 없음/빈 이름은 생성 실패.
#[test]
fn par_2_618_pairing_response_bytes_match_swift() {
    let golden = Golden::load();
    for (id, name) in [
        ("plain", "MacBook Pro"),
        ("korean", "회의실의 MacBook Pro"),
        ("escape", "Mac \"mini\"/2\n"),
    ] {
        let message = pairing_response_message(Some(name), &ascending_token()).unwrap();
        assert_eq!(
            encode(&message),
            golden.encoded(&format!("H.pairing_response.{id}")),
            "{id}"
        );
    }
    for id in ["no_name", "empty_name"] {
        assert_eq!(
            golden.get('X', &format!("H.pairing_response.{id}")),
            ["ERR"]
        );
    }
    assert!(pairing_response_message(None, "t").is_err());
    assert!(pairing_response_message(Some(""), "t").is_err());
}

/// PAIRING_REJECT 사유 5종 원문.
#[test]
fn par_2_619_pairing_reject_reasons_match_swift() {
    let golden = Golden::load();
    for (id, reason) in [
        ("invalid", reject_reason::INVALID_REQUEST),
        ("pin", reject_reason::PIN_MISMATCH),
        ("blocked", reject_reason::BLOCKED),
        ("rejected", reject_reason::REJECTED),
        ("timeout", reject_reason::TIMED_OUT),
    ] {
        assert_eq!(
            encode(&pairing_reject_message(reason)),
            golden.encoded(&format!("H.pairing_reject.{id}")),
            "{id}"
        );
    }
}

/// VIDEO_CONFIG(Mac→폰) — frame_ack:true 항상, session_id 유무, 경계값.
#[test]
fn par_2_623_host_video_config_bytes_match_swift() {
    let golden = Golden::load();
    let default = VideoEncoderConfig::default();
    let hevc = VideoEncoderConfig {
        width: 1920,
        height: 1080,
        frames_per_second: 60,
        target_bitrate_bps: 8_000_000,
        keyframe_interval_seconds: 3_600,
        codec: VideoCodec::Hevc,
    };
    let max = VideoEncoderConfig {
        width: 65_535,
        height: 2,
        frames_per_second: 120,
        target_bitrate_bps: 4_294_967_295,
        keyframe_interval_seconds: 2,
        codec: VideoCodec::H264,
    };
    for (id, session, config) in [
        ("default.nil", None, default),
        ("default.session", Some(SESSION), default),
        ("hevc", Some(SESSION), hevc),
        ("max", Some(SESSION), max),
    ] {
        let message = video_config_message(session, &config).unwrap();
        assert_eq!(
            encode(&message),
            golden.encoded(&format!("H.video_config.{id}")),
            "{id}"
        );
    }
    // Swift 는 UInt16/UInt32 로 못 줄이면 trap 한다 — 여기서는 송신 실패로 본다.
    let too_wide = VideoEncoderConfig {
        width: 65_536,
        ..default
    };
    assert!(video_config_message(None, &too_wide).is_err());
    let zero = VideoEncoderConfig {
        width: 0,
        ..default
    };
    assert!(video_config_message(None, &zero).is_err());
}

/// AUDIO_CONFIG aac·48000·2·96000.
#[test]
fn par_2_624_audio_config_bytes_match_swift() {
    let golden = Golden::load();
    assert_eq!(
        encode(&audio_config_message(None)),
        golden.encoded("H.audio_config.nil")
    );
    assert_eq!(
        encode(&audio_config_message(Some(SESSION))),
        golden.encoded("H.audio_config.session")
    );
}

/// PONG 은 PING 의 session_id·timestamp_us·sequence 를 그대로.
#[test]
fn par_2_628_pong_bytes_match_swift() {
    let golden = Golden::load();
    let cases = [
        ("full", Some(SESSION), Some(1_234_567), Some(42)),
        ("no_session", None, Some(u64::MAX), Some(0)),
        ("empty", None, None, None),
    ];
    for (id, session_id, timestamp_us, sequence) in cases {
        let ping = ControlMessage {
            session_id,
            timestamp_us,
            sequence,
            ..ControlMessage::new(T::Ping)
        };
        assert_eq!(
            encode(&pong_message(&ping)),
            golden.encoded(&format!("H.pong.{id}")),
            "{id}"
        );
    }
}

/// TELEMETRY 에코는 session_id·timestamp_us 만.
#[test]
fn par_2_627_telemetry_echo_bytes_match_swift() {
    let golden = Golden::load();
    let full = ControlMessage {
        session_id: Some(SESSION),
        timestamp_us: Some(555_000),
        rtt_ms: Some(30),
        packet_loss_percent: Some(1.5),
        ..ControlMessage::new(T::TelemetryReport)
    };
    assert_eq!(
        encode(&telemetry_echo_message(&full).unwrap()),
        golden.encoded("H.telemetry_echo.session")
    );
    let bare = ControlMessage {
        timestamp_us: Some(1),
        ..ControlMessage::new(T::TelemetryReport)
    };
    assert_eq!(
        encode(&telemetry_echo_message(&bare).unwrap()),
        golden.encoded("H.telemetry_echo.no_session")
    );
    assert!(
        telemetry_echo_message(&ControlMessage::new(T::TelemetryReport)).is_none(),
        "no timestamp, no echo"
    );
}

/// 인증 거절 DISCONNECT 의 모양(beamlink-quic `disconnect_client`
/// 가 만드는 것과 같은 필드).
#[test]
fn host_disconnect_reason_bytes_match_swift() {
    let golden = Golden::load();
    for reason in ["pairing_required", "device_blocked", "local_input"] {
        let message = ControlMessage {
            reason: Some(reason.to_string()),
            ..ControlMessage::new(T::Disconnect)
        };
        assert_eq!(
            encode(&message),
            golden.encoded(&format!("H.disconnect.{reason}"))
        );
    }
}

// MARK: - 송신 바이트(세션 코어를 실제로 돌려서)

/// HELLO → VIDEO_CONFIG·AUDIO_CONFIG, PING → PONG, TELEMETRY → 에코, 포커스 변화
/// → TEXT_FOCUS_CHANGED, 캡처 실패 → ERROR 가 Swift 골든과 같은 바이트다.
#[test]
fn session_emits_swift_identical_bytes() {
    let golden = Golden::load();
    let mut rig = Rig::open();
    rig.connect();

    rig.feed(golden.inbound("I.hello"));
    let sent = rig.recorder.take_sent();
    assert_eq!(
        encode(&sent[0]),
        golden.encoded("H.video_config.default.session")
    );
    assert_eq!(encode(&sent[1]), golden.encoded("H.audio_config.session"));

    rig.feed(golden.inbound("I.ping"));
    assert_eq!(
        encode(&rig.recorder.take_sent()[0]),
        golden.encoded("H.pong.full")
    );

    rig.feed(golden.inbound("I.telemetry"));
    assert_eq!(
        encode(&rig.recorder.take_sent()[0]),
        golden.encoded("H.telemetry_echo.session")
    );

    rig.recorder.set_text_focused(true);
    rig.feed(common::input(
        InputEventType::MouseUp,
        common::WALL_START_US,
    ));
    rig.advance(Duration::from_millis(80));
    assert_eq!(
        encode(&rig.recorder.take_sent()[0]),
        golden.encoded("H.text_focus.true")
    );
    rig.recorder.set_text_focused(false);
    rig.feed(common::input(InputEventType::KeyUp, common::WALL_START_US));
    rig.advance(Duration::from_millis(80));
    assert_eq!(
        encode(&rig.recorder.take_sent()[0]),
        golden.encoded("H.text_focus.false")
    );

    rig.session.capture_start_failed(
        SESSION,
        CaptureStartError {
            message: "Mac Screen Recording permission is required.".into(),
            code: Some(ErrorCode::ScreenRecordingPermissionDenied),
        },
    );
    rig.session.capture_start_failed(
        SESSION,
        CaptureStartError {
            message: "No Mac display is available for capture.".into(),
            code: None,
        },
    );
    let errors = rig.recorder.take_sent();
    assert_eq!(
        encode(&errors[0]),
        golden.encoded("H.error.capture_permission")
    );
    assert_eq!(encode(&errors[1]), golden.encoded("H.error.capture_plain"));
}

/// Swift 가 인코딩한 PAIRING_REQUEST 를 받아 자동 승인하면
/// PAIRING_RESPONSE 바이트가 골든과 같다(토큰 난수 0..31 고정).
#[test]
fn par_2_617_pairing_request_from_swift_yields_golden_response() {
    let golden = Golden::load();
    let mut rig = Rig::with(
        |config| config.host_name = Some("MacBook Pro".into()),
        ScriptedRandom::new(0..=255),
    );
    rig.connect();
    rig.feed(golden.inbound("I.pairing_request"));
    let sent = rig.recorder.take_sent();
    assert_eq!(encode(&sent[0]), golden.encoded("H.pairing_response.plain"));
    let token = ascending_token();
    assert!(rig.events().contains(&HostEvent::PairingResult {
        device_name: "Galaxy S25".into(),
        approved: true,
        reason: "approved".into(),
        device_id: Some("AABBCCDD-1122-3344-5566-778899AABBCC".into()),
        fingerprint: Some("AA:BB:CC:DD".into()),
        token_hash: Some(DeviceToken::hash(&token)),
    }));
}

/// Swift 가 인코딩한 DEVICE_AUTH 가 해시 일치로 인증된다.
#[test]
fn par_2_620_device_auth_from_swift_authenticates() {
    let golden = Golden::load();
    let mut rig = Rig::gated();
    let hash = DeviceToken::hash(&ascending_token());
    rig.write_trust(&common::trust_file(&[common::trust_entry(
        "phone-1",
        "Pixel",
        "AA",
        false,
        Some(&hash),
    )]));
    rig.connect();
    rig.feed(golden.inbound("I.device_auth"));
    assert!(rig.session.is_current_connection_authorized());
    assert_eq!(rig.session.current_authorized_device_id(), Some("phone-1"));
}

/// Swift 인코딩 HELLO·VIDEO_CONFIG·START_VIDEO·FRAME_ACK
/// 를 받아 같은 상태 전이를 한다.
#[test]
fn par_2_621_622_625_626_inbound_from_swift_drive_the_session() {
    let golden = Golden::load();
    let mut rig = Rig::open();
    rig.connect();

    rig.feed(golden.inbound("I.hello"));
    assert!(
        !rig.sent_types().contains(&"HELLO"),
        "Host never answers HELLO"
    );

    rig.feed(golden.inbound("I.video_config.ack"));
    assert!(rig.session.client_supports_frame_ack());
    let config = rig.session.video_config();
    assert_eq!(
        (
            config.width,
            config.height,
            config.codec,
            config.keyframe_interval_seconds
        ),
        (1920, 1080, VideoCodec::Hevc, 3_600)
    );
    rig.feed(golden.inbound("I.video_config.noack"));
    assert_eq!(
        rig.session.video_config().codec,
        VideoCodec::Hevc,
        "codec absent keeps current"
    );

    rig.feed(golden.inbound("I.start_video"));
    assert!(rig.session.is_running());
    assert_eq!(rig.session.active_session_id(), Some(SESSION));

    rig.recorder.clear_calls();
    rig.feed(golden.inbound("I.frame_ack"));
    assert_eq!(rig.recorder.calls(), ["video.frame_acked 4242"]);

    rig.feed(golden.inbound("I.disconnect"));
    assert!(rig.events().contains(&HostEvent::ClientDisconnected {
        session_id: Some(SESSION),
        reason: Some("user".into()),
    }));

    // session_id 없는 START_VIDEO: Host 가 v4 UUID 를 만들어 쓴다.
    rig.connect();
    rig.feed(golden.inbound("I.start_video.no_session"));
    let generated = rig
        .session
        .active_session_id()
        .expect("fallback session id");
    assert_eq!(generated.get_version_num(), 4);
    assert_eq!(rig.recorder.sent()[0].session_id, Some(generated));
}

// MARK: - 토큰·해시·지문·PIN

#[test]
fn token_from_random_bytes_matches_swift() {
    let golden = Golden::load();
    let ids = golden.ids('K');
    assert_eq!(ids.len(), 5);
    for id in ids {
        let fields = golden.get('K', &id);
        let bytes: [u8; 32] = unhex(&fields[0]).try_into().unwrap();
        let issued = DeviceToken::from_random_bytes(&bytes);
        assert_eq!(issued.token, fields[1], "{id} token");
        assert_eq!(issued.hash, fields[2], "{id} hash");
    }
}

#[test]
fn token_hash_matches_swift() {
    let golden = Golden::load();
    for id in golden.ids('S') {
        let fields = golden.get('S', &id);
        assert_eq!(DeviceToken::hash(&utf8(&fields[0])), fields[1], "{id}");
    }
}

#[test]
fn fingerprint_normalization_matches_swift() {
    let golden = Golden::load();
    let ids = golden.ids('N');
    assert_eq!(ids.len(), 14);
    for id in ids {
        let fields = golden.get('N', &id);
        let actual = normalized_fingerprint(&utf8(&fields[0])).unwrap_or_else(|_| "ERR".into());
        assert_eq!(actual, fields[1], "{id}");
    }
}

#[test]
fn pin_verification_matches_swift() {
    let golden = Golden::load();
    for id in golden.ids('M') {
        let fields = golden.get('M', &id);
        let outcome = match verify_pin(&utf8(&fields[0]), &utf8(&fields[1])) {
            Ok(()) => "OK",
            Err(FingerprintError::PinMismatch { .. }) => "MISMATCH",
            Err(FingerprintError::Invalid(_)) => "INVALID",
        };
        assert_eq!(outcome, fields[2], "{id}");
    }
}

// MARK: - 신뢰 파일

fn summary(store: &TrustedDeviceStore) -> String {
    store
        .devices
        .iter()
        .map(|device| {
            [
                device.id.as_str(),
                device.name.as_str(),
                device.fingerprint.as_str(),
                if device.blocked { "1" } else { "0" },
                device.added_at.as_str(),
                device.last_connected_at.as_deref().unwrap_or("~"),
                device.token_hash.as_deref().unwrap_or("~"),
            ]
            .join("\t")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 손상·누락·부분 항목·타입 불일치·BOM·중복 키에서 Swift 와 같은 목록.
/// 파일은 임시 폴더에 써서 `load` 경로로 읽는다.
#[test]
fn par_1_622_trust_file_parsing_matches_swift() {
    let golden = Golden::load();
    let dir = TempDir::new("golden-trust");
    let ids = golden.ids('R');
    assert_eq!(ids.len(), 13);
    for id in ids {
        let fields = golden.get('R', &id);
        let store = if fields[0] == "-" {
            TrustedDeviceStore::load(&dir.file("missing.json"))
        } else {
            let path = dir.file(&format!("{id}.json"));
            std::fs::write(&path, unhex(&fields[0])).unwrap();
            let loaded = TrustedDeviceStore::load(&path);
            assert_eq!(loaded, TrustedDeviceStore::parse(&unhex(&fields[0])));
            loaded
        };
        assert_eq!(hex(summary(&store).as_bytes()), fields[1], "{id}");
    }
}

#[test]
fn trust_lookups_match_swift() {
    let golden = Golden::load();
    let store_for = |name: &str| TrustedDeviceStore::parse(&unhex(&golden.get('R', name)[0]));
    for id in golden.ids('Q') {
        let fields = golden.get('Q', &id);
        let store = store_for(&fields[0]);
        let fingerprint = utf8(&fields[1]);
        assert_eq!(
            (
                store.is_trusted(&fingerprint),
                store.is_blocked(&fingerprint)
            ),
            (fields[2] == "1", fields[3] == "1"),
            "{id}"
        );
    }
    for id in golden.ids('P') {
        let fields = golden.get('P', &id);
        let store = store_for(&fields[0]);
        let found = store
            .device_presenting(&utf8(&fields[1]))
            .map_or("~".to_string(), |device| hex(device.id.as_bytes()));
        assert_eq!(found, fields[2], "{id}");
    }
}

// MARK: - 입력 지연 통계

#[test]
fn par_1_651_input_latency_stats_match_swift_bit_for_bit() {
    let golden = Golden::load();
    let ids = golden.ids('L');
    assert_eq!(ids.len(), 8);
    for id in ids {
        let fields = golden.get('L', &id);
        let window: usize = fields[0].parse().unwrap();
        let values: Vec<f64> = if fields[1] == "-" {
            Vec::new()
        } else {
            fields[1]
                .split(',')
                .map(|bits| f64::from_bits(u64::from_str_radix(bits, 16).unwrap()))
                .collect()
        };
        let mut stats = InputLatencyStats::new(window);
        for value in values {
            stats.record(&InputLatencySample {
                event_type: "mouse_move".into(),
                latency_ms: value,
                send_time_us: 0,
                receive_time_us: 0,
                inject_time_us: 0,
            });
        }
        assert_eq!(stats.count().to_string(), fields[2], "{id} count");
        assert_eq!(
            format!("{:x}", stats.average_ms().to_bits()),
            fields[3],
            "{id} avg"
        );
        assert_eq!(
            format!("{:x}", stats.p95_ms().to_bits()),
            fields[4],
            "{id} p95"
        );
    }
}

/// 골든 파일의 모든 기록이 위 테스트 어딘가에서 쓰인다.
#[test]
fn every_golden_record_is_covered() {
    let golden = Golden::load();
    let mut counts: BTreeMap<char, usize> = BTreeMap::new();
    for (kind, _) in golden.records.keys() {
        *counts.entry(*kind).or_default() += 1;
    }
    let expected: BTreeMap<char, usize> = [
        ('E', 26),
        ('X', 2),
        ('I', 11),
        ('K', 5),
        ('S', 5),
        ('N', 14),
        ('M', 4),
        ('R', 13),
        ('Q', 8),
        ('P', 5),
        ('L', 8),
    ]
    .into_iter()
    .collect();
    assert_eq!(counts, expected);
}
