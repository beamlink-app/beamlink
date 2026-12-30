//! W8 단위·이관 시험: Bonjour 광고, QR·터미널 QR, 진단 로그,
//! Host CLI 인자·stdin·stdout 이벤트·종료 코드, `--real-quic-smoke` 출력.
//!
//! - Swift `Tests/BeamLinkTransportTests/BonjourAdvertiserTests.swift` 6개와
//!   `Tests/BeamLinkDiagnosticsTests/BeamLinkDiagnosticsTests.swift` 의 JSONLogLine 1개를
//!   `swift_` 접두로 1:1 옮겼다.
//! - mDNS 는 기록 fake 등록기만 쓴다(실제 등록 없음). 파일은 임시 폴더에만 쓴다.

mod common;

use std::sync::{Arc, Mutex};

use beamlink_host::HostEvent;
use beamlink_host::bonjour::{
    BONJOUR_SERVICE_TYPE, BonjourAdvertiser, BonjourError, RecordingRegistrar,
    bonjour_normalized_fingerprint, bonjour_service_name, txt_record,
};
use beamlink_host::cli::events::StdoutEventSink;
use beamlink_host::cli::options::{HostOptions, help_line, parse, supported_flags};
use beamlink_host::cli::services::{ServiceMode, TerminalRuntimeLocation, bundle_host_executable};
use beamlink_host::cli::stdin::{CommandBuffer, StdinCommand, parse_command_line};
use beamlink_host::cli::{
    CliEnvironment, VirtualDisplaySetup, load_certificate, run, sha256_fingerprint,
};
use beamlink_host::diag::{
    JsonLogLine, LogOutput, PollErrorLog, VerboseState, json_string, raw_event_line,
};
use beamlink_host::pairing_qr::{
    IFF_LOOPBACK, IFF_RUNNING, IFF_UP, Ipv4Interface, PairingEnvironment, QrMatrix,
    is_tailscale_ipv4_address, is_usable_interface, preferred_local_ipv4, render_terminal_qr,
    tailscale_ipv4_from_ifconfig, tailscale_ipv4_from_interfaces, terminal_pairing_text,
};
use beamlink_host::seams::HostEventSink;
use beamlink_host::terminal::runtime_socket_path;
use beamlink_protocol::Uuid;
use beamlink_protocol::{ControlMessage, ControlMessageType, InputEventType};
use common::TempDir;

/// Swift testCLIListenModeLogsInputEventDetails: 입력 제어 줄에 종류·좌표·버튼과
/// 입력 글자 수를 남기되, 입력한 글자 자체는 남기지 않는다.
#[test]
fn control_log_names_the_input_without_its_text() {
    let (output, lines) = LogOutput::memory();
    let mut click = ControlMessage::new(ControlMessageType::InputEvent);
    click.event_type = Some(InputEventType::MouseDown);
    click.x = Some(0.5);
    click.y = Some(0.25);
    click.button = Some(0);
    beamlink_host::cli::log_control_message(&output, &click, 1);
    let mut typed = ControlMessage::new(ControlMessageType::InputEvent);
    typed.event_type = Some(InputEventType::TextInput);
    typed.text = Some("pass한글".into());
    beamlink_host::cli::log_control_message(&output, &typed, 2);
    let lines = lines.lock().unwrap().clone();
    assert_eq!(lines.len(), 2);
    for key in [
        "\"event_type\":\"mouse_down\"",
        "\"x\":",
        "\"y\":",
        "\"button\":",
    ] {
        assert!(lines[0].contains(key), "{key} in {}", lines[0]);
    }
    assert!(
        lines[1].contains("\"event_type\":\"text_input\""),
        "{}",
        lines[1]
    );
    assert!(lines[1].contains("\"text_length\":"), "{}", lines[1]);
    assert!(
        !lines[1].contains("pass"),
        "typed text leaked: {}",
        lines[1]
    );
}

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|value| value.to_string()).collect()
}

// MARK: - Swift BonjourAdvertiserTests 1:1

#[test]
fn swift_test_txt_record_encodes_length_prefixed_key_value_pairs() {
    let data = txt_record(&[("fp", "AABB"), ("v", "2")]);
    assert_eq!(data, "\u{07}fp=AABB\u{03}v=2".as_bytes());
}

#[test]
fn swift_test_txt_record_drops_entries_exceeding_the_single_string_limit() {
    let oversized = "a".repeat(256);
    let data = txt_record(&[("fp", &oversized), ("v", "2")]);
    assert_eq!(data, "\u{03}v=2".as_bytes());
}

#[test]
fn swift_test_normalized_fingerprint_strips_separators_and_uppercases() {
    assert_eq!(bonjour_normalized_fingerprint("aa:bb-cc dd"), "AABBCCDD");
}

#[test]
fn swift_test_service_name_falls_back_when_name_is_blank() {
    assert_eq!(bonjour_service_name("   "), "BeamLink");
}

#[test]
fn swift_test_service_name_truncates_to_bonjour_byte_limit_on_character_boundary() {
    let name = "한".repeat(40);
    let service_name = bonjour_service_name(&name);
    assert!(service_name.len() <= 63);
    assert_eq!(service_name, "한".repeat(21));
}

#[test]
fn swift_test_service_name_keeps_names_within_the_limit() {
    assert_eq!(
        bonjour_service_name("Sample MacBook Pro"),
        "Sample MacBook Pro"
    );
}

// MARK: - Swift BeamLinkDiagnosticsTests

#[test]
fn swift_test_deterministic_json_log_rendering() {
    let log = JsonLogLine::new(
        "test_event",
        vec![("alpha", "1".into()), ("beta", "two".into())],
    );
    assert_eq!(
        log.render(),
        r#"{"event":"test_event","alpha":"1","beta":"two"}"#
    );
}

// MARK: - Bonjour 광고기(fake 등록기)

fn advertiser() -> (BonjourAdvertiser, RecordingRegistrar) {
    let registrar = RecordingRegistrar::new();
    (
        BonjourAdvertiser::new(Arc::new(registrar.clone())),
        registrar,
    )
}

#[test]
fn advertiser_registers_service_type_name_port_and_txt() {
    let (advertiser, registrar) = advertiser();
    advertiser
        .start("  Sample MacBook Pro ", 8484, "ab:cd", 3)
        .unwrap();
    let registered = registrar.registrations();
    assert_eq!(registered.len(), 1);
    assert_eq!(registered[0].service_type, BONJOUR_SERVICE_TYPE);
    assert_eq!(registered[0].service_name, "Sample MacBook Pro");
    assert_eq!(registered[0].port, 8484);
    // TXT name 은 자르지 않은 원래 이름이다(Swift start() 그대로).
    assert_eq!(
        registered[0].txt,
        txt_record(&[
            ("fp", "ABCD"),
            ("name", "  Sample MacBook Pro "),
            ("v", "3")
        ])
    );
    assert_eq!(registrar.active(), 1);
    assert!(advertiser.is_advertising());
}

#[test]
fn advertiser_rejects_out_of_range_ports_without_registering() {
    let (advertiser, registrar) = advertiser();
    for port in [0, -1, 65_536] {
        assert_eq!(
            advertiser.start("Mac", port, "ab", 3),
            Err(BonjourError::PortOutOfRange(port))
        );
    }
    assert_eq!(
        BonjourError::PortOutOfRange(0).to_string(),
        "bonjour listen port 0 is out of range"
    );
    assert!(registrar.registrations().is_empty());
}

#[test]
fn advertiser_start_is_a_no_op_while_running_and_stop_releases() {
    let (advertiser, registrar) = advertiser();
    advertiser.start("Mac", 8484, "ab", 3).unwrap();
    advertiser.start("Other", 9000, "cd", 3).unwrap();
    assert_eq!(registrar.registrations().len(), 1);
    advertiser.stop();
    assert_eq!(registrar.active(), 0);
    assert!(!advertiser.is_advertising());
    advertiser.stop();
    assert_eq!(registrar.active(), 0);
}

#[test]
fn advertiser_readvertise_replaces_the_registration() {
    let (advertiser, registrar) = advertiser();
    advertiser.start("Mac", 8484, "ab", 3).unwrap();
    advertiser.readvertise("Mac Studio", 8485, "cd", 3).unwrap();
    let registered = registrar.registrations();
    assert_eq!(registered.len(), 2);
    assert_eq!(registered[1].service_name, "Mac Studio");
    assert_eq!(registered[1].port, 8485);
    assert_eq!(registrar.active(), 1);
}

#[test]
fn advertiser_reports_register_failure_and_daemon_callbacks() {
    let (advertiser, registrar) = advertiser();
    registrar.fail_next("DNSServiceRegister failed with status -65540");
    assert_eq!(
        advertiser.start("Mac", 8484, "ab", 3),
        Err(BonjourError::Register(
            "DNSServiceRegister failed with status -65540".into()
        ))
    );
    assert!(!advertiser.is_advertising());

    let registered = Arc::new(Mutex::new(Vec::new()));
    let failures = Arc::new(Mutex::new(Vec::new()));
    let registered_sink = registered.clone();
    advertiser.set_on_registered(Some(Arc::new(move |name: &str| {
        registered_sink.lock().unwrap().push(name.to_string())
    })));
    let failure_sink = failures.clone();
    advertiser.set_on_failure(Some(Arc::new(move |message: &str| {
        failure_sink.lock().unwrap().push(message.to_string())
    })));
    advertiser.start("Mac", 8484, "ab", 3).unwrap();
    registrar.complete_last(Ok("Mac (2)".into()));
    registrar.complete_last(Err("bonjour registration failed with status -65548".into()));
    assert_eq!(*registered.lock().unwrap(), ["Mac (2)"]);
    assert_eq!(
        *failures.lock().unwrap(),
        ["bonjour registration failed with status -65548"]
    );
}

#[test]
fn advertiser_drop_releases_the_registration() {
    let (advertiser, registrar) = advertiser();
    advertiser.start("Mac", 8484, "ab", 3).unwrap();
    drop(advertiser);
    assert_eq!(registrar.active(), 0);
}

// MARK: - 진단 로그

#[test]
fn raw_event_and_json_string_follow_swift_print_raw_event() {
    assert_eq!(
        raw_event_line(
            "beamlink_pairing_result",
            &[
                ("deviceName", json_string("A \"B\"\n\\")),
                ("approved", "false".into())
            ]
        ),
        r#"{"event":"beamlink_pairing_result","deviceName":"A \"B\"\n\\","approved":false}"#
    );
    assert_eq!(raw_event_line("e", &[]), r#"{"event":"e"}"#);
}

#[test]
fn poll_errors_are_logged_only_when_the_description_changes() {
    let mut log = PollErrorLog::default();
    assert!(log.should_log("a"));
    assert!(!log.should_log("a"));
    assert!(!log.should_log("a"));
    assert!(log.should_log("b"));
    assert!(log.should_log("a"));
}

#[test]
fn log_output_writes_to_an_injected_file() {
    let dir = TempDir::new("w8-log");
    let path = dir.file("host.log");
    let output = LogOutput::append_to_file(&path).unwrap();
    output.log(
        "beamlink_stdin_closed",
        vec![("action", "shutting_down".into())],
    );
    output.raw("beamlink_verbose_changed", &[("enabled", "true".into())]);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "{\"event\":\"beamlink_stdin_closed\",\"action\":\"shutting_down\"}\n\
         {\"event\":\"beamlink_verbose_changed\",\"enabled\":true}\n"
    );
}

#[test]
fn stdout_sink_serializes_events_like_swift_and_gates_verbose_logs() {
    let (output, lines) = LogOutput::memory();
    let verbose = VerboseState::new(false);
    let mut sink = StdoutEventSink::new(output, verbose.clone(), 8484);
    sink.emit(HostEvent::ConnectionAccepted {
        remote_address: Some("127.0.0.1:5000".into()),
    });
    sink.emit(HostEvent::PairingResult {
        device_name: "S25".into(),
        approved: true,
        reason: "approved".into(),
        device_id: Some("ID".into()),
        fingerprint: Some("AA".into()),
        token_hash: Some("HH".into()),
    });
    sink.emit(HostEvent::PairingResult {
        device_name: "S25".into(),
        approved: false,
        reason: "timeout".into(),
        device_id: None,
        fingerprint: None,
        token_hash: None,
    });
    sink.emit(HostEvent::DeviceAuthFailed {
        reason: "pairing_required".into(),
    });
    sink.emit(HostEvent::ClientDisconnected {
        session_id: Some(Uuid::from_u128(0xabc)),
        reason: None,
    });
    sink.emit(HostEvent::verbose_log(
        "beamlink_x",
        vec![("a", "1".into())],
    ));
    verbose.set(true);
    sink.emit(HostEvent::verbose_log(
        "beamlink_x",
        vec![("a", "2".into())],
    ));
    sink.emit(HostEvent::Warning {
        event: "beamlink_real_msquic_pong_send_failed",
        message: "m".into(),
    });
    let lines = lines.lock().unwrap().clone();
    assert_eq!(
        lines,
        [
            r#"{"event":"beamlink_real_msquic_connection_accepted","listen_port":"8484","remote_address":"127.0.0.1:5000","device_name":"","tls_handshake":"complete"}"#,
            r#"{"event":"beamlink_real_msquic_pairing_accepted","device_name":"S25"}"#,
            r#"{"event":"beamlink_pairing_result","deviceName":"S25","approved":true,"reason":"approved","deviceId":"ID","fingerprint":"AA","tokenHash":"HH"}"#,
            r#"{"event":"beamlink_pairing_result","deviceName":"S25","approved":false,"reason":"timeout"}"#,
            r#"{"event":"beamlink_device_auth_rejected","reason":"pairing_required"}"#,
            r#"{"event":"beamlink_device_auth_failed","reason":"pairing_required"}"#,
            r#"{"event":"beamlink_real_msquic_client_disconnected","session_id":"00000000-0000-0000-0000-000000000ABC","reason":""}"#,
            r#"{"event":"beamlink_client_disconnected","session_id":"00000000-0000-0000-0000-000000000ABC","reason":""}"#,
            r#"{"event":"beamlink_x","a":"2"}"#,
            r#"{"event":"beamlink_real_msquic_pong_send_failed","level":"warning","message":"m"}"#,
        ]
    );
}

// MARK: - QR 주소 고르기·터미널 렌더

fn interface(name: &str, flags: u32, address: &str) -> Ipv4Interface {
    Ipv4Interface {
        name: name.into(),
        flags,
        address: address.into(),
    }
}

const ACTIVE: u32 = IFF_UP | IFF_RUNNING;

#[test]
fn local_ipv4_prefers_en_interfaces_and_skips_virtual_ones() {
    let interfaces = [
        interface("lo0", ACTIVE | IFF_LOOPBACK, "127.0.0.1"),
        interface("utun3", ACTIVE, "100.80.1.2"),
        interface("bridge0", ACTIVE, "10.0.0.1"),
        interface("en0", IFF_UP, "192.168.0.9"),
        interface("en1", ACTIVE, "192.168.0.10"),
    ];
    assert_eq!(
        preferred_local_ipv4(&interfaces).as_deref(),
        Some("192.168.0.10")
    );
    assert_eq!(
        preferred_local_ipv4(&interfaces[..4]).as_deref(),
        Some("10.0.0.1")
    );
    assert_eq!(preferred_local_ipv4(&interfaces[..2]), None);
    for prefix in ["lo", "awdl", "llw", "utun", "p2p", "gif", "stf", "anpi"] {
        assert!(!is_usable_interface(&format!("{prefix}0"), ACTIVE));
    }
}

#[test]
fn tailscale_addresses_come_from_interfaces_then_ifconfig() {
    assert!(is_tailscale_ipv4_address("100.64.0.1"));
    assert!(is_tailscale_ipv4_address("100.127.255.255"));
    assert!(!is_tailscale_ipv4_address("100.128.0.1"));
    assert!(!is_tailscale_ipv4_address("100.63.0.1"));
    assert!(!is_tailscale_ipv4_address("100.64.0"));
    assert!(is_tailscale_ipv4_address("+100.64.0.1"));
    let interfaces = [
        interface("en0", ACTIVE, "192.168.0.10"),
        interface("utun4", ACTIVE, "100.101.102.103"),
    ];
    assert_eq!(
        tailscale_ipv4_from_interfaces(&interfaces).as_deref(),
        Some("100.101.102.103")
    );
    assert_eq!(
        tailscale_ipv4_from_ifconfig("utun4: flags\n\tinet 100.70.1.2 --> 100.70.1.2").as_deref(),
        Some("100.70.1.2")
    );
    assert_eq!(tailscale_ipv4_from_ifconfig("en0 inet 10.0.0.1"), None);
}

#[test]
fn terminal_qr_render_uses_half_blocks_with_white_quiet_zone() {
    let matrix = QrMatrix {
        width: 1,
        height: 1,
        dark: vec![true],
    };
    // y = -1(여백) 과 0(어두운 모듈)이 한 칸: 위 흰 전경 + 아래 검정 배경. y = 1 은 여백 둘.
    let white = "\u{1b}[37;47m\u{2580}\u{1b}[0m";
    let bottom_dark = "\u{1b}[37;40m\u{2580}\u{1b}[0m";
    assert_eq!(
        render_terminal_qr(&matrix, 1),
        format!("{white}{bottom_dark}{white}\n{white}{white}{white}")
    );
}

struct FakePairing {
    interfaces: Vec<Ipv4Interface>,
    ifconfig: Option<String>,
    qr: bool,
    payloads: Mutex<Vec<String>>,
}

impl PairingEnvironment for FakePairing {
    fn device_name(&self) -> String {
        "Test Mac".into()
    }

    fn ipv4_interfaces(&self) -> Vec<Ipv4Interface> {
        self.interfaces.clone()
    }

    fn ifconfig_output(&self) -> Option<String> {
        self.ifconfig.clone()
    }

    fn qr_matrix(&self, payload: &str) -> Option<QrMatrix> {
        self.payloads.lock().unwrap().push(payload.to_string());
        self.qr.then(|| QrMatrix {
            width: 1,
            height: 2,
            dark: vec![true, false],
        })
    }
}

#[test]
fn terminal_pairing_text_shows_visible_address_and_cli_payload() {
    let fake = FakePairing {
        interfaces: vec![interface("en0", ACTIVE, "192.168.0.10")],
        ifconfig: Some("inet 100.90.0.5".into()),
        qr: true,
        payloads: Mutex::new(Vec::new()),
    };
    let text = terminal_pairing_text(&fake, 8484, "AA:BB");
    assert!(text.starts_with("\nBeamLink Android QR 100.90.0.5:8484\n"));
    assert!(text.ends_with('\n'));
    assert_eq!(
        fake.payloads.lock().unwrap()[0],
        r#"{"fingerprint":"AA:BB","host":"192.168.0.10","name":"Test Mac","port":8484,"protocol":"beamlink","tailscale_host":"100.90.0.5","version":1}"#
    );

    let unavailable = FakePairing {
        interfaces: Vec::new(),
        ifconfig: None,
        qr: false,
        payloads: Mutex::new(Vec::new()),
    };
    assert_eq!(
        terminal_pairing_text(&unavailable, 8484, "AA"),
        "BeamLink terminal QR unavailable\n"
    );
    assert!(unavailable.payloads.lock().unwrap()[0].contains(r#""host":"127.0.0.1""#));
}

// MARK: - CLI 인자

#[test]
fn options_parse_every_flag_like_swift() {
    let options = parse(&args(&[
        "--listen",
        "--listen-port",
        "49200",
        "--duration",
        "3",
        "--output",
        "out.json",
        "--expected-pin",
        "AA:BB",
        "--fingerprint-out",
        "--terminal-qr",
        "--virtual-displays",
        "4",
        "--require-pairing-approval",
        "--verbose",
        "-h",
    ]))
    .unwrap();
    assert_eq!(
        options,
        HostOptions {
            listen: true,
            listen_port: 49200,
            duration_seconds: 3,
            output_path: Some("out.json".into()),
            expected_pin: Some("AA:BB".into()),
            fingerprint_out: true,
            terminal_qr: true,
            virtual_displays: 4,
            require_pairing_approval: true,
            verbose: true,
            show_help: true,
            ..HostOptions::default()
        }
    );
    assert_eq!(HostOptions::default().listen_port, 8484);
    let debug = parse(&args(&[
        "--fake-send",
        "--capture-smoke",
        "--real-quic-smoke",
    ]));
    if cfg!(debug_assertions) {
        let debug = debug.unwrap();
        assert!(debug.fake_send && debug.capture_smoke && debug.real_quic_smoke);
    } else {
        assert_eq!(debug, Err("unsupported flag: --fake-send".into()));
    }
}

#[test]
fn options_reject_bad_values_with_swift_messages() {
    let cases: [(&[&str], &str); 11] = [
        (
            &["--listen-port"],
            "--listen-port requires a value between 1 and 65535",
        ),
        (
            &["--listen-port", "0"],
            "--listen-port requires a value between 1 and 65535",
        ),
        (
            &["--listen-port", "65536"],
            "--listen-port requires a value between 1 and 65535",
        ),
        (
            &["--listen-port", "8e3"],
            "--listen-port requires a value between 1 and 65535",
        ),
        (
            &["--duration", "-1"],
            "--duration requires a non-negative second value",
        ),
        (&["--output", ""], "--output requires a non-empty path"),
        (
            &["--expected-pin"],
            "--expected-pin requires a non-empty value",
        ),
        (
            &["--virtual-displays", "5"],
            "--virtual-displays requires a value between 0 and 4",
        ),
        (
            &["--virtual-displays", "-1"],
            "--virtual-displays requires a value between 0 and 4",
        ),
        (&["--nope"], "unsupported flag: --nope"),
        (&["listen"], "unsupported flag: listen"),
    ];
    for (list, message) in cases {
        assert_eq!(parse(&args(list)), Err(message.to_string()), "{list:?}");
    }
    assert_eq!(
        parse(&args(&["--listen-port", "+8484"]))
            .unwrap()
            .listen_port,
        8484
    );
}

#[test]
fn help_lists_supported_flags_in_swift_order() {
    let help = help_line();
    assert!(help.starts_with(
        r#"{"event":"beamlink_host_help","supported_flags":["--listen","--listen-port 49200","#
    ));
    assert!(help.ends_with("]}"));
    assert_eq!(
        supported_flags().len(),
        if cfg!(debug_assertions) { 14 } else { 11 }
    );
}

// MARK: - stdin 명령

#[test]
fn stdin_commands_parse_like_swift_and_ignore_bad_lines() {
    let parsed = |line: &str| parse_command_line(line.as_bytes());
    assert_eq!(
        parsed(r#"  {"command":"setVerbose","enabled":true} "#),
        Some(StdinCommand::SetVerbose { enabled: true })
    );
    assert_eq!(
        parsed(r#"{"command":"pairingRespond","requestId":"R","approve":false}"#),
        Some(StdinCommand::PairingRespond {
            request_id: "R".into(),
            approve: false
        })
    );
    // 페어링 offer: 해시는 소문자 hex 64자만, 수명은 1초~1시간(없으면 10분).
    let hash = "0123456789abcdef".repeat(4);
    assert_eq!(
        parsed(&format!(
            r#"{{"command":"pairingOffer","secretHash":"{hash}","ttlMs":600000}}"#
        )),
        Some(StdinCommand::PairingOffer {
            secret_hash: hash.clone(),
            lifetime_ms: 600_000
        })
    );
    assert_eq!(
        parsed(&format!(
            r#"{{"command":"pairingOffer","secretHash":"{hash}"}}"#
        )),
        Some(StdinCommand::PairingOffer {
            secret_hash: hash.clone(),
            lifetime_ms: 600_000
        })
    );
    assert_eq!(
        parsed(&format!(
            r#"{{"command":"pairingOffer","secretHash":"{hash}","ttlMs":99999999}}"#
        )),
        Some(StdinCommand::PairingOffer {
            secret_hash: hash.clone(),
            lifetime_ms: 3_600_000
        })
    );
    for bad in [hash.to_uppercase(), hash[..63].to_string(), String::new()] {
        assert_eq!(
            parsed(&format!(
                r#"{{"command":"pairingOffer","secretHash":"{bad}"}}"#
            )),
            None,
            "{bad:?}"
        );
    }
    assert_eq!(
        parsed(r#"{"command":"setVirtualDisplays","count":9}"#),
        Some(StdinCommand::SetVirtualDisplays {
            count: 4,
            size: None
        })
    );
    assert_eq!(
        parsed(r#"{"command":"setVirtualDisplays","count":-3}"#),
        Some(StdinCommand::SetVirtualDisplays {
            count: 0,
            size: None
        })
    );
    // 폰 맞춤 크기: 둘 다 있고 짝수·320~4096 일 때만.
    assert_eq!(
        parsed(r#"{"command":"setVirtualDisplays","count":1,"width":1080,"height":2340}"#),
        Some(StdinCommand::SetVirtualDisplays {
            count: 1,
            size: Some((1080, 2340))
        })
    );
    for bad in [
        r#"{"command":"setVirtualDisplays","count":1,"width":1080}"#,
        r#"{"command":"setVirtualDisplays","count":1,"width":1081,"height":2340}"#,
        r#"{"command":"setVirtualDisplays","count":1,"width":100,"height":2340}"#,
        r#"{"command":"setVirtualDisplays","count":1,"width":9000,"height":2340}"#,
    ] {
        assert_eq!(
            parsed(bad),
            Some(StdinCommand::SetVirtualDisplays {
                count: 1,
                size: None
            }),
            "{bad}"
        );
    }
    assert_eq!(
        parsed(r#"{"command":"disconnectClient"}"#),
        Some(StdinCommand::DisconnectClient {
            reason: "host_requested".into()
        })
    );
    assert_eq!(
        parsed(r#"{"command":"revokeDevice","deviceId":"D"}"#),
        Some(StdinCommand::RevokeDevice {
            device_id: "D".into(),
            reason: "device_revoked".into()
        })
    );
    assert_eq!(
        parsed(r#"{"command":"reloadCertificate"}"#),
        Some(StdinCommand::ReloadCertificate)
    );
    // 원격 머신 3단계 C: 부모 앱의 app.call 답.
    assert_eq!(
        parsed(r#"{"command":"appCallReply","callId":"call-1","ok":true,"data":{"a":1}}"#),
        Some(StdinCommand::AppCallReply {
            call_id: "call-1".into(),
            envelope: r#"{"ok":true,"data":{"a":1}}"#.into()
        })
    );
    assert_eq!(parsed(r#"{"command":"appCallReply","ok":true}"#), None);
    // 웹 접속 주소: http(s) 이고 공백 없는 항목만, 빈 배열은 꺼짐, 배열이 아니면 버린다.
    assert_eq!(
        parsed(
            r#"{"command":"setWebUrls","urls":["http://100.64.0.10:8485","ftp://x","http://a b",7,"https://mac.local:8485"]}"#
        ),
        Some(StdinCommand::SetWebUrls {
            urls: vec![
                "http://100.64.0.10:8485".into(),
                "https://mac.local:8485".into()
            ]
        })
    );
    // 앱은 `/` 를 `\/` 로 적어 보낸다(Foundation 표기).
    assert_eq!(
        parsed(r#"{"command":"setWebUrls","urls":["http:\/\/mac.local:8485"]}"#),
        Some(StdinCommand::SetWebUrls {
            urls: vec!["http://mac.local:8485".into()]
        })
    );
    assert_eq!(
        parsed(r#"{"command":"setWebUrls","urls":[]}"#),
        Some(StdinCommand::SetWebUrls { urls: Vec::new() })
    );
    assert_eq!(
        parsed(r#"{"command":"setWebUrls","urls":"http://x"}"#),
        None
    );
    assert_eq!(parsed(r#"{"command":"setWebUrls"}"#), None);
    assert_eq!(
        parsed(
            r#"{"command":"setVideoConfig","codec":"h264","width":1280,"height":720,"fps":60,"bitrateBps":8000000}"#
        ),
        Some(StdinCommand::SetVideoConfig {
            codec: "h264".into(),
            width: 1280,
            height: 720,
            fps: 60,
            bitrate_bps: 8_000_000
        })
    );
    for bad in [
        "",
        "   ",
        "not json",
        "[1,2]",
        r#"{"command":7}"#,
        r#"{"command":"unknown"}"#,
        r#"{"command":"setVerbose"}"#,
        r#"{"command":"setVerbose","enabled":1}"#,
        r#"{"command":"revokeDevice","deviceId":""}"#,
        r#"{"command":"pairingRespond","requestId":"R"}"#,
        r#"{"command":"setVideoConfig","codec":"h264","width":1280}"#,
    ] {
        assert_eq!(parsed(bad), None, "{bad:?}");
    }
}

#[test]
fn stdin_buffer_keeps_partial_lines_until_newline() {
    let mut buffer = CommandBuffer::default();
    assert!(buffer.push(br#"{"command":"setVer"#).is_empty());
    assert_eq!(
        buffer.push(b"bose\",\"enabled\":false}\r\ngarbage\n{\"command\":\"reloadCertificate\"}"),
        [StdinCommand::SetVerbose { enabled: false }]
    );
    assert_eq!(buffer.push(b"\n"), [StdinCommand::ReloadCertificate]);
}

// MARK: - run(): 종료 코드·stdout(프로세스 안, 임시 폴더만)

fn environment(dir: &TempDir) -> (CliEnvironment, Arc<Mutex<Vec<String>>>) {
    let (stdout, lines) = LogOutput::memory();
    let (stderr, _) = LogOutput::memory();
    let environment = CliEnvironment {
        stdout,
        stderr,
        cert_dir: dir.path().to_path_buf(),
        trust_store_path: dir.file("trusted_devices.json"),
        msquic_library: Some(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../third_party/msquic/install/lib/libmsquic.dylib"),
        ),
        loopback_ephemeral: true,
        // 시험은 이 Mac 의 입력·클립보드·디스플레이·파일·터미널 런타임에 닿지 않는다.
        services: ServiceMode::Inert,
        registrar: Arc::new(RecordingRegistrar::new()),
        pairing: Box::new(FakePairing {
            interfaces: Vec::new(),
            ifconfig: None,
            qr: false,
            payloads: Mutex::new(Vec::new()),
        }),
        stdin: None,
        sigint: Arc::new(|| false),
        // 헬퍼를 찾지 않는다 — 시험은 가상 디스플레이를 만들지 않는다.
        virtual_displays: VirtualDisplaySetup::disabled(),
        // 실제 화면을 캡처하지 않는다 — 스모크 시험(s2d)이 가짜를 따로 넣는다.
        capture_smoke: Arc::new(|_| panic!("capture smoke is not expected in this test")),
    };
    (environment, lines)
}

/// 시험 전용 인증서를 임시 폴더에 Swift `FileCertificateStore` 형식으로 쓴다.
fn write_test_certificate(dir: &TempDir) -> String {
    let text = include_str!("../../beamlink-quic/tests/fixtures/test_identity.txt");
    let field = |name: &str| {
        let line = text
            .lines()
            .find(|line| line.starts_with(&format!("{name} ")))
            .unwrap();
        let hex = &line[name.len() + 1..];
        (0..hex.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).unwrap())
            .collect::<Vec<u8>>()
    };
    let der = field("cert");
    std::fs::write(dir.file("host_cert.der"), &der).unwrap();
    std::fs::write(dir.file("host_key.bin"), field("key")).unwrap();
    sha256_fingerprint(&der)
}

#[test]
fn run_prints_help_and_errors_with_swift_exit_codes() {
    let dir = TempDir::new("w8-run");
    let (environment_help, lines) = environment(&dir);
    assert_eq!(run(&args(&["--help"]), environment_help), 0);
    assert_eq!(lines.lock().unwrap().clone(), [help_line()]);

    let (environment_bad, lines) = environment(&dir);
    assert_eq!(run(&args(&["--listen-port", "x"]), environment_bad), 2);
    assert_eq!(
        lines.lock().unwrap().clone(),
        [
            r#"{"event":"beamlink_host_error","message":"--listen-port requires a value between 1 and 65535"}"#
        ]
    );

    // 인증서를 저장할 수 없으면(폴더 자리에 파일) Swift 처럼
    // `certificateStorageFailed("…")` + 2.
    let blocked = dir.file("not-a-directory");
    std::fs::write(&blocked, b"x").unwrap();
    let (mut environment_blocked, lines) = environment(&dir);
    environment_blocked.cert_dir = blocked.join("BeamLink");
    assert_eq!(run(&args(&["--fingerprint-out"]), environment_blocked), 2);
    let line = lines.lock().unwrap()[0].clone();
    assert!(
        line.starts_with(
            r#"{"event":"beamlink_host_error","message":"certificateStorageFailed(\""#
        ),
        "{line}"
    );
}

/// 터미널 런타임 위치는 주입한 홈 아래(Swift `TerminalSessionState.defaultStateDirectory`)이고,
/// 만들기만 해서는 파일·소켓에 닿지 않는다.
#[test]
fn terminal_runtime_location_stays_under_the_given_home() {
    let home = TempDir::new("w8-runtime-home");
    let location = TerminalRuntimeLocation::for_process(home.path());
    assert_eq!(
        location.state_directory,
        home.path()
            .join("Library/Application Support/BeamLink/terminal")
    );
    assert_eq!(
        runtime_socket_path(&location.state_directory),
        home.path()
            .join("Library/Application Support/BeamLink/terminal/runtime.sock")
    );
    assert!(location.binary.configured.is_none());
    assert!(location.binary.main_executable.is_some());
    assert!(!home.file("Library").exists(), "nothing created");
}

/// Swift `TerminalRuntimeHost.hostExecutable(containing:)`: `.app` 안의 실행 파일이면 그 앱의
/// 메인 실행 파일(번들에 런타임이 있을 때만), 밖이면 없음. 임시 폴더의 가짜 번들만 읽는다.
#[test]
fn bundle_host_executable_matches_swift_rules() {
    use std::os::unix::fs::PermissionsExt;
    let root = TempDir::new("w8-bundle");
    let contents = root.file("BeamLink.app/Contents");
    std::fs::create_dir_all(contents.join("MacOS")).unwrap();
    std::fs::create_dir_all(contents.join("Helpers")).unwrap();
    std::fs::write(
        contents.join("Info.plist"),
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>BeamLink</string>
<key>CFBundleIdentifier</key><string>test.beamlink.host-executable</string>
<key>CFBundlePackageType</key><string>APPL</string>
</dict></plist>
"#,
    )
    .unwrap();
    let executable = |path: &std::path::Path| {
        std::fs::write(path, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    let main = contents.join("MacOS/BeamLink");
    let helper = contents.join("Helpers/BeamLinkHost");
    executable(&main);
    executable(&helper);

    // 번들에 런타임이 없으면 없음.
    assert_eq!(bundle_host_executable(&helper), None);
    std::fs::create_dir_all(contents.join("Resources/bin")).unwrap();
    executable(&contents.join("Resources/bin/beamlink-terminal-runtime"));
    let found = bundle_host_executable(&helper).expect("main executable");
    assert_eq!(
        std::fs::canonicalize(found).unwrap(),
        std::fs::canonicalize(&main).unwrap()
    );
    // 번들 밖.
    let loose = root.file("BeamLinkHost");
    executable(&loose);
    assert_eq!(bundle_host_executable(&loose), None);
}

/// Swift `currentOrCreate`: 인증서가 없으면 만들어 저장하고 이어 간다(종료 코드 0), 다시
/// 부르면 같은 파일을 읽는다. 폴더는 중간 폴더까지 만든다.
#[test]
fn run_creates_missing_certificate_and_reuses_it() {
    let dir = TempDir::new("w8-create");
    let (mut first, lines) = environment(&dir);
    first.cert_dir = dir.file("nested/BeamLink");
    assert_eq!(run(&args(&["--fingerprint-out"]), first), 0);
    let created = load_certificate(&dir.file("nested/BeamLink"))
        .unwrap()
        .expect("saved");
    let fingerprint = sha256_fingerprint(&created.certificate_der);
    assert!(lines.lock().unwrap()[0].ends_with(&format!(r#""fingerprint":"{fingerprint}"}}"#)));

    let (mut second, lines) = environment(&dir);
    second.cert_dir = dir.file("nested/BeamLink");
    assert_eq!(run(&args(&["--fingerprint-out"]), second), 0);
    assert!(lines.lock().unwrap()[0].ends_with(&format!(r#""fingerprint":"{fingerprint}"}}"#)));
    assert_eq!(
        load_certificate(&dir.file("nested/BeamLink")).unwrap(),
        Some(created)
    );
}

#[test]
fn run_without_listen_prints_host_started_fields_in_swift_order() {
    let dir = TempDir::new("w8-started");
    let fingerprint = write_test_certificate(&dir);
    assert_eq!(
        load_certificate(dir.path())
            .unwrap()
            .map(|cert| sha256_fingerprint(&cert.certificate_der)),
        Some(fingerprint.clone())
    );
    let (environment, lines) = environment(&dir);
    assert_eq!(
        run(
            &args(&[
                "--fingerprint-out",
                "--expected-pin",
                "AA",
                "--duration",
                "7"
            ]),
            environment
        ),
        0
    );
    assert_eq!(
        lines.lock().unwrap().clone(),
        [format!(
            r#"{{"event":"beamlink_host_started","protocol_version":"3","listen_port":"8484","listen":"false","fake_send":"false","capture_smoke":"false","duration":"7","expected_pin":"AA","fingerprint":"{fingerprint}"}}"#
        )]
    );
}

#[test]
fn run_fake_send_reports_fake_transport_counts() {
    if !cfg!(debug_assertions) {
        return;
    }
    let dir = TempDir::new("w8-fake");
    let (environment, lines) = environment(&dir);
    assert_eq!(run(&args(&["--fake-send"]), environment), 0);
    let line = lines.lock().unwrap()[0].clone();
    assert!(
        line.ends_with(r#","transport":"fake","control_sent":"1","datagrams_sent":"1"}"#),
        "{line}"
    );
}

/// `--capture-smoke`(디버그): 주입한 스모크를 `--duration 0` → 3초로 부르고, `--output`
/// 에 결과 JSON 을 중간 폴더까지 만들어 쓰며(끝 LF 없음), `beamlink_host_started` 끝에
/// `capture_result`·`frame_count`·`error_code` 를 붙인다(`main.swift:272-280`). 실제 화면은 쓰지 않는다.
#[test]
fn run_capture_smoke_writes_the_result_and_reports_fields() {
    if !cfg!(debug_assertions) {
        return;
    }
    let dir = TempDir::new("w8-capture-smoke");
    let (mut environment, lines) = environment(&dir);
    let durations = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&durations);
    environment.capture_smoke = Arc::new(move |duration| {
        recorded.lock().unwrap().push(duration);
        beamlink_host::capture_smoke::CaptureSmokeResult::permission_denied()
    });
    let output = dir.file("evidence/nested/capture.json");
    assert_eq!(
        run(
            &args(&["--capture-smoke", "--output", output.to_str().unwrap()]),
            environment
        ),
        0
    );
    assert_eq!(*durations.lock().unwrap(), [3]);
    assert_eq!(
        std::fs::read_to_string(&output).unwrap(),
        r#"{"datagram_count":0,"encoded_bytes":0,"error_code":"SCREEN_RECORDING_PERMISSION_DENIED","frame_count":0,"result":"permission_denied"}"#
    );
    let line = lines.lock().unwrap()[0].clone();
    assert!(
        line.ends_with(r#","capture_smoke":"true","duration":"0","expected_pin":"","capture_result":"permission_denied","frame_count":"0","error_code":"SCREEN_RECORDING_PERMISSION_DENIED"}"#),
        "{line}"
    );

    // `--output` 없고 길이를 준 경우: 그 길이 그대로, 파일 없음, 없는 error_code 는 빈 문자열.
    let (mut environment, lines) = environment_for(&dir);
    environment.capture_smoke = Arc::new(|duration| {
        assert_eq!(duration, 5);
        beamlink_host::capture_smoke::CaptureSmokeResult::no_frames()
    });
    assert_eq!(
        run(&args(&["--capture-smoke", "--duration", "5"]), environment),
        0
    );
    let line = lines.lock().unwrap()[0].clone();
    assert!(
        line.ends_with(r#","capture_result":"no_frames","frame_count":"0","error_code":""}"#),
        "{line}"
    );
}

fn environment_for(dir: &TempDir) -> (CliEnvironment, Arc<Mutex<Vec<String>>>) {
    environment(dir)
}

/// W6 의 `--real-quic-smoke` 를 Host CLI 출력으로 잇는다: `m2_real_msquic_*` 4줄 + 판정이
/// 붙은 `beamlink_host_started`. 실제 msquic, 127.0.0.1 임의 포트, SKIP 없음.
#[test]
fn run_real_quic_smoke_prints_m2_lines_and_pass_verdicts() {
    if !cfg!(debug_assertions) {
        return;
    }
    let dir = TempDir::new("w8-smoke");
    let fingerprint = write_test_certificate(&dir);
    let (environment, lines) = environment(&dir);
    assert!(
        environment.msquic_library.as_ref().unwrap().exists(),
        "smoke needs the pinned libmsquic"
    );
    assert_eq!(run(&args(&["--real-quic-smoke"]), environment), 0);
    let lines = lines.lock().unwrap().clone();
    let events: Vec<String> = lines
        .iter()
        .map(|line| line.split('"').nth(3).unwrap().to_string())
        .collect();
    assert_eq!(
        events,
        [
            "m2_real_msquic_listener_started",
            "m2_real_msquic_connection_accepted",
            "m2_real_msquic_control_round_trip",
            "m2_real_msquic_video_datagram_round_trip",
            "m2_real_msquic_disconnect",
            "beamlink_host_started",
        ]
    );
    assert!(lines[0].ends_with(&format!(r#""fingerprint":"{fingerprint}"}}"#)));
    assert!(!lines[0].contains(r#""listen_port":"8484""#));
    assert_eq!(
        lines[2].split_once(",\"server_sent").unwrap().1,
        r#"":"HELLO","client_received":"HELLO","client_sent":"START_VIDEO","server_received":"START_VIDEO","result":"PASS"}"#
    );
    assert_eq!(
        lines[3],
        r#"{"event":"m2_real_msquic_video_datagram_round_trip","frame_id":"1","payload_bytes":"37","client_received":"true","result":"PASS"}"#
    );
    assert_eq!(
        lines[4],
        r#"{"event":"m2_real_msquic_disconnect","client_sent":"DISCONNECT","server_received":"DISCONNECT","clean":"true"}"#
    );
    assert!(lines[5].ends_with(
        r#","transport":"msquic","real_quic_result":"PASS","control_round_trip":"PASS","datagram_round_trip":"PASS"}"#
    ));
}

// MARK: - --virtual-displays·stdin setVirtualDisplays → 헬퍼(가짜) → stdout

/// 리스너(127.0.0.1:0)를 프로세스 안에서 돌리며 `--virtual-displays 0` 시작 줄, stdin
/// `setVirtualDisplays` 로 가짜 헬퍼 실행(크기는 1080p 대체), 정리 때 헬퍼 종료를 본다.
#[test]
fn listener_applies_virtual_display_requests_through_the_helper() {
    use beamlink_host::virtual_display::{
        ManagerConfig, ManagerTiming, NoPhysicalDisplays, ProcessHelperLauncher,
    };
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new("s2c-cli");
    write_test_certificate(&dir);
    let helper = dir.write(
        "VirtualDisplayHelper",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{args}'\necho $$ > '{pid}'\nwhile [ $# -gt 0 ]; do [ \"$1\" = --state-file ] && state=\"$2\"; shift; done\nprintf '41\\n42' > \"$state.tmp\" && mv \"$state.tmp\" \"$state\"\nexec sleep 30\n",
            args = dir.file("args").display(),
            pid = dir.file("pid").display()
        ),
    );
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
    let states = dir.file("states");
    std::fs::create_dir_all(&states).unwrap();

    let (mut environment, lines) = environment(&dir);
    environment.virtual_displays = VirtualDisplaySetup {
        manager: ManagerConfig {
            locate_helper: Arc::new(move || Some(helper.clone())),
            launcher: Arc::new(ProcessHelperLauncher),
            temporary_directory: states,
            timing: ManagerTiming {
                poll_interval: std::time::Duration::from_millis(10),
                ..ManagerTiming::SWIFT
            },
        },
        physical: Arc::new(NoPhysicalDisplays),
    };
    // stdin 은 한 줄 뒤 EOF — 리스너는 EOF 로 끝나고 정리에서 헬퍼를 끝낸다.
    environment.stdin = Some(Box::new(std::io::Cursor::new(
        b"{\"command\":\"setVirtualDisplays\",\"count\":2}\n".to_vec(),
    )));
    assert_eq!(
        run(
            &args(&["--listen", "--virtual-displays", "0", "--duration", "3"]),
            environment
        ),
        0
    );
    let lines = lines.lock().unwrap().clone();
    let virtual_lines: Vec<&String> = lines
        .iter()
        .filter(|line| line.contains("beamlink_virtual_displays_"))
        .collect();
    assert_eq!(
        virtual_lines,
        [
            r#"{"event":"beamlink_virtual_displays_changed","count":"0","display_ids":""}"#,
            r#"{"event":"beamlink_virtual_displays_changed","count":"2","display_ids":"41,42"}"#,
        ],
        "{lines:?}"
    );
    let recorded = std::fs::read_to_string(dir.file("args")).unwrap();
    let recorded: Vec<&str> = recorded.lines().collect();
    assert_eq!(
        recorded[..4],
        ["--count", "2", "--sizes", "1920x1080,1920x1080"]
    );
    // 리스너 정리 때 헬퍼를 끝낸다.
    let pid = std::fs::read_to_string(dir.file("pid")).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::process::Command::new("/bin/kill")
        .args(["-0", pid.trim()])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
    {
        assert!(std::time::Instant::now() < deadline, "helper still alive");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}
