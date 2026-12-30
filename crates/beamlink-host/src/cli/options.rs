//! Host CLI 인자 — Swift `HostOptions`·`HostCLI.parse`·`helpLog`
//! (`Sources/BeamLinkHost/main.swift:79-218`).
//!
//! `--fake-send`·`--capture-smoke`·`--real-quic-smoke` 는 Swift 처럼 디버그 빌드에서만
//! 받는다(`#if DEBUG` ↔ `cfg(debug_assertions)`).

use beamlink_quic::DEFAULT_LISTEN_PORT;

/// Swift `HostOptions`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostOptions {
    pub fake_send: bool,
    pub capture_smoke: bool,
    pub real_quic_smoke: bool,
    pub listen: bool,
    pub listen_port: i64,
    pub duration_seconds: i64,
    pub expected_pin: Option<String>,
    pub fingerprint_out: bool,
    pub terminal_qr: bool,
    pub verbose: bool,
    pub output_path: Option<String>,
    pub virtual_displays: i64,
    pub require_pairing_approval: bool,
    pub show_help: bool,
}

impl Default for HostOptions {
    fn default() -> Self {
        Self {
            fake_send: false,
            capture_smoke: false,
            real_quic_smoke: false,
            listen: false,
            listen_port: i64::from(DEFAULT_LISTEN_PORT),
            duration_seconds: 0,
            expected_pin: None,
            fingerprint_out: false,
            terminal_qr: false,
            verbose: false,
            output_path: None,
            virtual_displays: 0,
            require_pairing_approval: false,
            show_help: false,
        }
    }
}

/// 디버그 전용 플래그를 받는 빌드인지.
pub const DEBUG_FLAGS_ENABLED: bool = cfg!(debug_assertions);

/// Swift `HostCLI.supportedFlags`(도움말에 그대로 나간다).
pub fn supported_flags() -> Vec<&'static str> {
    let mut flags = vec![
        "--listen",
        "--listen-port 49200",
        "--duration 3",
        "--output .sisyphus/evidence/task-10-capture.json",
        "--expected-pin",
        "--fingerprint-out",
        "--terminal-qr",
        "--virtual-displays 1",
        "--require-pairing-approval",
        "--verbose",
        "--help",
    ];
    if DEBUG_FLAGS_ENABLED {
        flags.extend(["--fake-send", "--capture-smoke", "--real-quic-smoke"]);
    }
    flags
}

/// Swift `helpLog`: `{"event":"beamlink_host_help","supported_flags":["…",…]}`(값은
/// 이스케이프 없이 그대로 감싼다 — 플래그 문자열에 따옴표·역슬래시가 없다).
pub fn help_line() -> String {
    let flags = supported_flags()
        .iter()
        .map(|flag| format!("\"{flag}\""))
        .collect::<Vec<_>>()
        .join(",");
    format!("{{\"event\":\"beamlink_host_help\",\"supported_flags\":[{flags}]}}")
}

/// Swift `Int(String)`: 선택적 부호 하나 뒤 ASCII 숫자만.
fn swift_int(text: &str) -> Option<i64> {
    let digits = text
        .strip_prefix('+')
        .or_else(|| text.strip_prefix('-'))
        .unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// Swift `HostCLI.parse`. 오류 문구는 Swift 그대로.
pub fn parse(arguments: &[String]) -> Result<HostOptions, String> {
    let mut options = HostOptions::default();
    let mut index = 0;
    while index < arguments.len() {
        let argument = arguments[index].as_str();
        match argument {
            "--fake-send" if DEBUG_FLAGS_ENABLED => options.fake_send = true,
            "--capture-smoke" if DEBUG_FLAGS_ENABLED => options.capture_smoke = true,
            "--real-quic-smoke" if DEBUG_FLAGS_ENABLED => options.real_quic_smoke = true,
            "--listen" => options.listen = true,
            "--listen-port" => {
                index += 1;
                match arguments.get(index).and_then(|value| swift_int(value)) {
                    Some(port) if (1..=65_535).contains(&port) => options.listen_port = port,
                    _ => return Err("--listen-port requires a value between 1 and 65535".into()),
                }
            }
            "--duration" => {
                index += 1;
                match arguments.get(index).and_then(|value| swift_int(value)) {
                    Some(duration) if duration >= 0 => options.duration_seconds = duration,
                    _ => return Err("--duration requires a non-negative second value".into()),
                }
            }
            "--output" => {
                index += 1;
                match arguments.get(index) {
                    Some(path) if !path.is_empty() => options.output_path = Some(path.clone()),
                    _ => return Err("--output requires a non-empty path".into()),
                }
            }
            "--expected-pin" => {
                index += 1;
                match arguments.get(index) {
                    Some(pin) if !pin.is_empty() => options.expected_pin = Some(pin.clone()),
                    _ => return Err("--expected-pin requires a non-empty value".into()),
                }
            }
            "--fingerprint-out" => options.fingerprint_out = true,
            "--terminal-qr" => options.terminal_qr = true,
            "--virtual-displays" => {
                index += 1;
                match arguments.get(index).and_then(|value| swift_int(value)) {
                    Some(count) if (0..=4).contains(&count) => options.virtual_displays = count,
                    _ => return Err("--virtual-displays requires a value between 0 and 4".into()),
                }
            }
            "--require-pairing-approval" => options.require_pairing_approval = true,
            "--verbose" => options.verbose = true,
            "--help" | "-h" => options.show_help = true,
            _ => return Err(format!("unsupported flag: {argument}")),
        }
        index += 1;
    }
    Ok(options)
}
