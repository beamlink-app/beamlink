//! 폰 호환 E2E 대체 시험(W8): 실제 `BeamLinkHost` 바이너리를 자식 프로세스로 띄워
//! beamlink-quic 루프백 클라이언트(폰 역할)로 붙는다. 실제 폰 E2E 는 미검증으로 남는다.
//!
//! 흐름: `--listen --require-pairing-approval --fingerprint-out --terminal-qr` → stdout
//! `listener_started` 에서 포트를 읽음 → 1) PAIRING_REQUEST → stdout `pairing_request` →
//! stdin `pairingRespond` 승인 → PAIRING_RESPONSE(토큰)·stdout `pairing_result`(tokenHash)
//! 2) GUI 처럼 신뢰 파일에 해시 저장 → 새 연결 HELLO·DEVICE_AUTH·PING → VIDEO_CONFIG·
//! AUDIO_CONFIG·PONG, stdout `device_authenticated` → 폰 DISCONNECT → stdout
//! `client_disconnected` 3) 새 연결 인증 뒤 stdin `disconnectClient` → 폰이 DISCONNECT 를
//! 받음 4) stdin `setVerbose` → `verbose_changed` 5) stdin 닫기 → `stdin_closed`·
//! `listener_stopped`(exit_reason sigint), 종료 코드 0.
//!
//! 안전: 리스너는 127.0.0.1 의 OS 가 고른 포트(디버그 빌드 전용 환경 변수), Bonjour 광고는
//! 그 모드에서 건너뛴다. 인증서·신뢰 파일·HOME·작업 폴더는 모두 시험이 만든 임시 폴더다.
//! 루프백 모드의 바이너리는 입력·클립보드·모니터·파일·터미널 seam 을 빈 구현으로 채우므로
//! (`ServiceMode::Inert`) 이 Mac 의 화면·입력·클립보드·터미널 런타임에 닿지 않는다. SKIP 없음.

mod common;
#[path = "../../beamlink-quic/tests/support/mod.rs"]
mod support;

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use beamlink_host::DeviceToken;
use beamlink_protocol::ControlMessageType as T;
use beamlink_quic::DEFAULT_LISTEN_PORT;
use common::{
    DEVICE, SESSION, TempDir, device_auth, disconnect, hello, pairing_request, ping, trust_entry,
    trust_file,
};
use support::{LoopbackClient, library_path, test_identity};

const LINE_TIMEOUT: Duration = Duration::from_secs(10);

struct Host {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    seen: Vec<String>,
}

impl Host {
    fn spawn(dir: &TempDir) -> Self {
        Self::spawn_with(dir, &[])
    }

    fn spawn_with(dir: &TempDir, extra: &[&str]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_BeamLinkHost"))
            .args([
                "--listen",
                "--require-pairing-approval",
                "--fingerprint-out",
                "--terminal-qr",
            ])
            .args(extra)
            .current_dir(dir.path())
            .env("HOME", dir.path())
            .env("BEAMLINK_CERT_DIR", dir.path())
            .env("BEAMLINK_HOST_LOOPBACK_EPHEMERAL", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn BeamLinkHost");
        let stdout = child.stdout.take().unwrap();
        let (sender, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    return;
                }
            }
        });
        let stdin = child.stdin.take();
        Self {
            child,
            stdin,
            lines,
            seen: Vec::new(),
        }
    }

    /// `event` 이름의 다음 stdout 줄(앞선 다른 줄은 `seen` 에 남긴다).
    fn wait_for(&mut self, event: &str) -> String {
        let needle = format!("{{\"event\":\"{event}\"");
        let deadline = Instant::now() + LINE_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(remaining) {
                Ok(line) => {
                    self.seen.push(line.clone());
                    if line.starts_with(&needle) {
                        return line;
                    }
                }
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {
                    panic!("no {event} line; stdout so far: {:#?}", self.seen)
                }
            }
        }
    }

    fn command(&mut self, json: &str) {
        let stdin = self.stdin.as_mut().expect("stdin open");
        stdin.write_all(json.as_bytes()).unwrap();
        stdin.write_all(b"\n").unwrap();
        stdin.flush().unwrap();
    }

    fn close_stdin(&mut self) {
        self.stdin.take();
    }

    fn wait_exit(&mut self) -> i32 {
        let deadline = Instant::now() + LINE_TIMEOUT;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status.code().expect("exit code");
            }
            assert!(Instant::now() < deadline, "host did not exit");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn stderr(&mut self) -> String {
        let mut text = String::new();
        if let Some(mut stderr) = self.child.stderr.take() {
            stderr.read_to_string(&mut text).unwrap();
        }
        text
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        // 실패한 시험이 남긴 자기 자식만 정리한다.
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// `"key":"value"` 의 값.
fn field(line: &str, key: &str) -> String {
    let marker = format!("\"{key}\":\"");
    let start = line
        .find(&marker)
        .unwrap_or_else(|| panic!("{key} in {line}"))
        + marker.len();
    line[start..].split('"').next().unwrap().to_string()
}

fn write_certificate(dir: &TempDir) -> String {
    let identity = test_identity();
    std::fs::write(dir.file("host_cert.der"), &identity.certificate_der).unwrap();
    std::fs::write(
        dir.file("host_key.bin"),
        identity.private_key_representation.unwrap(),
    )
    .unwrap();
    beamlink_host::cli::sha256_fingerprint(&identity.certificate_der)
}

#[test]
fn host_binary_pairs_authenticates_round_trips_and_disconnects_like_a_phone() {
    let library = library_path();
    assert!(
        library.exists(),
        "E2E needs libmsquic 2.6.4 at {}",
        library.display()
    );
    let dir = TempDir::new("w8-e2e");
    let fingerprint = write_certificate(&dir);
    let mut host = Host::spawn(&dir);

    let warning = host.wait_for("beamlink_bonjour_unavailable");
    assert_eq!(field(&warning, "level"), "warning");
    let started = host.wait_for("beamlink_real_msquic_listener_started");
    assert_eq!(field(&started, "duration"), "indefinite");
    assert_eq!(field(&started, "fingerprint"), fingerprint);
    let port: u16 = field(&started, "listen_port").parse().unwrap();
    assert_ne!(port, 0);
    assert_ne!(port, DEFAULT_LISTEN_PORT, "never the live host port");

    // 1) QR 페어링 → GUI 승인(stdin) → 토큰.
    let first = LoopbackClient::connect(&library, port).expect("phone connects");
    let control = first.server_control_stream();
    let accepted = host.wait_for("beamlink_real_msquic_connection_accepted");
    assert_eq!(field(&accepted, "listen_port"), port.to_string());
    first.send_control(control, &pairing_request("AA:BB"));
    let request = host.wait_for("beamlink_pairing_request");
    assert_eq!(field(&request, "deviceName"), "Galaxy S25");
    assert_eq!(field(&request, "fingerprint"), "AA:BB");
    let request_id = field(&request, "requestId");
    host.command(&format!(
        r#"{{"command":"pairingRespond","requestId":"{request_id}","approve":true}}"#
    ));
    let replies = first.wait_for_control(control, 1);
    assert_eq!(replies[0].message_type, T::PairingResponse);
    assert_eq!(replies[0].accepted, Some(true));
    assert_eq!(
        replies[0].device_name.as_deref().map(str::is_empty),
        Some(false)
    );
    let token = replies[0].auth_token.clone().expect("issued token");
    host.wait_for("beamlink_real_msquic_pairing_accepted");
    let result = host.wait_for("beamlink_pairing_result");
    assert!(result.contains(r#""approved":true"#), "{result}");
    let token_hash = field(&result, "tokenHash");
    assert_eq!(DeviceToken::hash(&token), token_hash);
    let device_id = field(&result, "deviceId");
    assert_eq!(device_id, DEVICE.hyphenated().to_string().to_uppercase());
    first.close();

    // GUI 가 결과 이벤트로 신뢰 파일에 해시를 저장한다(임시 폴더).
    std::fs::write(
        dir.file("trusted_devices.json"),
        trust_file(&[trust_entry(
            &device_id,
            "Galaxy S25",
            "AA:BB",
            false,
            Some(&token_hash),
        )]),
    )
    .unwrap();

    // 2) 자동 재연결: DEVICE_AUTH 앞의 HELLO 는 보관 후 재생 → control 왕복 → 폰 DISCONNECT.
    let second = LoopbackClient::connect(&library, port).expect("phone reconnects");
    let control = second.server_control_stream();
    second.send_control(control, &hello());
    second.send_control(control, &device_auth(&token));
    second.send_control(control, &ping(9));
    let authenticated = host.wait_for("beamlink_device_authenticated");
    assert_eq!(field(&authenticated, "deviceId"), device_id);
    let replies = second.wait_for_control(control, 3);
    let types: Vec<&str> = replies
        .iter()
        .map(|message| message.message_type.as_str())
        .collect();
    assert_eq!(types, ["VIDEO_CONFIG", "AUDIO_CONFIG", "PONG"]);
    assert_eq!(replies[0].session_id, Some(SESSION));
    assert_eq!(replies[0].frame_ack, Some(true));
    assert_eq!(
        (replies[2].sequence, replies[2].timestamp_us),
        (Some(9), Some(1_009))
    );
    second.send_control(control, &disconnect(Some(false), Some(false)));
    host.wait_for("beamlink_real_msquic_client_disconnected");
    let disconnected = host.wait_for("beamlink_client_disconnected");
    assert_eq!(
        disconnected,
        format!(
            r#"{{"event":"beamlink_client_disconnected","session_id":"{}","reason":"user"}}"#,
            SESSION.hyphenated().to_string().to_uppercase()
        )
    );
    second.close();

    // 3) Host 주도 끊기(stdin disconnectClient) — 폰이 DISCONNECT 를 받고 연결이 끝난다.
    let third = LoopbackClient::connect(&library, port).expect("phone connects again");
    let control = third.server_control_stream();
    third.send_control(control, &device_auth(&token));
    third.send_control(control, &ping(10));
    host.wait_for("beamlink_device_authenticated");
    assert_eq!(third.wait_for_control(control, 1)[0].message_type, T::Pong);
    host.command(r#"{"command":"disconnectClient","reason":"local_input"}"#);
    let stopped = host.wait_for("beamlink_client_disconnected");
    assert_eq!(
        stopped,
        r#"{"event":"beamlink_client_disconnected","reason":"local_input"}"#
    );
    let replies = third.wait_for_control(control, 2);
    let last = replies.last().unwrap();
    assert_eq!(last.message_type, T::Disconnect);
    assert_eq!(last.reason.as_deref(), Some("local_input"));
    // grace 뒤 Host 는 silent shutdown 으로 연결을 놓는다 — 폰에는 종료 통지가
    // 가지 않으므로 여기서는 DISCONNECT 수신까지만 본다.
    third.close();

    // 4) 런타임 verbose 토글.
    host.command(r#"{"command":"setVerbose","enabled":true}"#);
    assert_eq!(
        host.wait_for("beamlink_verbose_changed"),
        r#"{"event":"beamlink_verbose_changed","enabled":true}"#
    );

    // 5) GUI 가 사라짐(stdin EOF) → 정리 후 종료 코드 0.
    host.close_stdin();
    assert_eq!(
        host.wait_for("beamlink_stdin_closed"),
        r#"{"event":"beamlink_stdin_closed","action":"shutting_down"}"#
    );
    let stopped = host.wait_for("beamlink_real_msquic_listener_stopped");
    assert_eq!(field(&stopped, "exit_reason"), "sigint");
    assert_eq!(field(&stopped, "listen_port"), port.to_string());
    // PAIRING_REQUEST 1 + HELLO·DEVICE_AUTH·PING·DISCONNECT 4 + DEVICE_AUTH·PING 2.
    assert_eq!(field(&stopped, "control_received"), "7");
    assert_eq!(host.wait_exit(), 0);

    let stderr = host.stderr();
    assert!(
        stderr.contains("BeamLink Android QR "),
        "terminal QR on stderr"
    );
    assert!(stderr.contains(&format!(":{port}\n")));
}

/// 인증서 폴더가 비어 있으면 Swift `currentOrCreate` 처럼 만들어 저장하고 그 인증서로
/// 리슨한다 — 폰 역할 클라이언트의 TLS 핸드셰이크·연결 채택까지 확인한다. 다시 띄우면 같은
/// 파일을 읽어 지문이 그대로다(임시 폴더만).
#[test]
fn host_binary_creates_missing_certificate_and_reuses_it() {
    let library = library_path();
    assert!(library.exists(), "E2E needs libmsquic 2.6.4");
    let dir = TempDir::new("w8-e2e-certificate");
    assert!(!dir.file("host_cert.der").exists());
    let mut host = Host::spawn(&dir);
    let started = host.wait_for("beamlink_real_msquic_listener_started");
    let fingerprint = field(&started, "fingerprint");
    let der = std::fs::read(dir.file("host_cert.der")).expect("certificate saved");
    let key = std::fs::read(dir.file("host_key.bin")).expect("key saved");
    assert_eq!(beamlink_host::cli::sha256_fingerprint(&der), fingerprint);
    assert_eq!(key.len(), 97, "SecKey x963 representation 04|X|Y|d");
    assert_eq!(key[0], 0x04);

    let port: u16 = field(&started, "listen_port").parse().unwrap();
    assert_ne!(port, DEFAULT_LISTEN_PORT, "never the live host port");
    let phone = LoopbackClient::connect(&library, port).expect("TLS with the new certificate");
    host.wait_for("beamlink_real_msquic_connection_accepted");
    assert!(phone.is_connected());
    host.close_stdin();
    host.wait_for("beamlink_real_msquic_listener_stopped");
    assert_eq!(host.wait_exit(), 0);

    let mut again = Host::spawn(&dir);
    let restarted = again.wait_for("beamlink_real_msquic_listener_started");
    assert_eq!(field(&restarted, "fingerprint"), fingerprint);
    assert_eq!(std::fs::read(dir.file("host_cert.der")).unwrap(), der);
    again.close_stdin();
    assert_eq!(again.wait_exit(), 0);
}

/// `--duration` 이 지나면 스스로 끝난다(exit_reason duration_elapsed).
#[test]
fn host_binary_stops_after_duration() {
    let dir = TempDir::new("w8-e2e-duration");
    write_certificate(&dir);
    let mut child = Command::new(env!("CARGO_BIN_EXE_BeamLinkHost"))
        .args(["--listen", "--duration", "1"])
        .current_dir(dir.path())
        .env("HOME", dir.path())
        .env("BEAMLINK_CERT_DIR", dir.path())
        .env("BEAMLINK_HOST_LOOPBACK_EPHEMERAL", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn BeamLinkHost");
    let stdin = child.stdin.take();
    let output = child.wait_with_output().expect("host exits");
    drop(stdin);
    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stopped = stdout
        .lines()
        .find(|line| line.starts_with(r#"{"event":"beamlink_real_msquic_listener_stopped""#))
        .expect("listener_stopped");
    assert_eq!(field(stopped, "exit_reason"), "duration_elapsed");
    assert_eq!(field(stopped, "control_received"), "0");
}

/// Swift `testMsQuicTransportLoggingIsVerboseOnlyByDefault` 의
/// `verboseTransportLogging: options.verbose` grep 을 동작으로: Host `--verbose` 일 때만
/// 전송 계층 verbose 줄(stderr 의 `beamlink_msquic_control_send_start`)이 나온다.
#[test]
fn host_verbose_flag_turns_on_transport_verbose_logging() {
    let library = library_path();
    assert!(
        library.exists(),
        "E2E needs libmsquic 2.6.4 at {}",
        library.display()
    );
    let transport_lines = |verbose: bool| {
        let dir = TempDir::new("w8-e2e-verbose");
        write_certificate(&dir);
        let mut host = Host::spawn_with(&dir, if verbose { &["--verbose"] } else { &[] });
        let started = host.wait_for("beamlink_real_msquic_listener_started");
        let port: u16 = field(&started, "listen_port").parse().unwrap();
        let phone = LoopbackClient::connect(&library, port).expect("phone connects");
        let control = phone.server_control_stream();
        phone.send_control(control, &ping(3));
        let replies = phone.wait_for_control(control, 1);
        assert_eq!(replies[0].message_type, T::Pong);
        phone.close();
        host.close_stdin();
        assert_eq!(host.wait_exit(), 0);
        host.stderr()
            .lines()
            .filter(|line| line.starts_with(r#"{"event":"beamlink_msquic_control_send_start""#))
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    assert_eq!(transport_lines(false), Vec::<String>::new());
    let verbose = transport_lines(true);
    assert!(
        verbose.iter().any(|line| line.contains(r#""type":"PONG""#)),
        "{verbose:#?}"
    );
}

/// 화면 QR 의 1회용 비밀: GUI 처럼 stdin `pairingOffer` 로 해시를 넘기면, 그 비밀을 실은 PAIRING_REQUEST 는
/// 승인 알럿(stdout `pairing_request`) 없이 토큰을 받는다. 같은 비밀로 다시 오면 알럿 경로로 간다.
#[test]
fn host_binary_pairs_a_qr_secret_without_the_prompt_once() {
    let library = library_path();
    assert!(
        library.exists(),
        "E2E needs libmsquic 2.6.4 at {}",
        library.display()
    );
    let dir = TempDir::new("w8-e2e-offer");
    write_certificate(&dir);
    let mut host = Host::spawn(&dir);
    let started = host.wait_for("beamlink_real_msquic_listener_started");
    let port: u16 = field(&started, "listen_port").parse().unwrap();
    let secret = DeviceToken::from_random_bytes(&[0x5A; 32]);
    host.command(&format!(
        r#"{{"command":"pairingOffer","secretHash":"{}","ttlMs":600000}}"#,
        secret.hash
    ));
    let with_secret = |fingerprint: &str| beamlink_protocol::ControlMessage {
        pairing_secret: Some(secret.token.clone()),
        ..pairing_request(fingerprint)
    };

    let phone = LoopbackClient::connect(&library, port).expect("phone connects");
    let control = phone.server_control_stream();
    phone.send_control(control, &with_secret("AA:BB"));
    let replies = phone.wait_for_control(control, 1);
    assert_eq!(replies[0].message_type, T::PairingResponse);
    assert_eq!(replies[0].accepted, Some(true));
    let issued = replies[0].auth_token.clone().expect("issued token");
    let result = host.wait_for("beamlink_pairing_result");
    assert!(result.contains(r#""approved":true"#), "{result}");
    assert_eq!(field(&result, "reason"), "offer");
    assert_eq!(field(&result, "tokenHash"), DeviceToken::hash(&issued));
    assert!(
        !host
            .seen
            .iter()
            .any(|line| line.starts_with(r#"{"event":"beamlink_pairing_request""#)),
        "no approval prompt: {:#?}",
        host.seen
    );
    assert!(
        !host.seen.iter().any(|line| line.contains(&secret.token)),
        "the secret never reaches the log"
    );
    phone.close();

    // 쓰인 비밀은 다시 못 쓴다: 다음 요청은 지금처럼 승인 알럿을 거친다.
    let again = LoopbackClient::connect(&library, port).expect("second phone connects");
    let control = again.server_control_stream();
    again.send_control(control, &with_secret("CC:DD"));
    let request = host.wait_for("beamlink_pairing_request");
    assert_eq!(field(&request, "fingerprint"), "CC:DD");
    again.close();
    host.close_stdin();
    assert_eq!(host.wait_exit(), 0);
    assert!(
        !host.stderr().contains(&secret.token),
        "the secret never reaches stderr"
    );
}
