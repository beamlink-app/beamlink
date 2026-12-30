//! 사람·에이전트용 평문 CLI: `BeamLinkApp status` · `qr` · `help`.
//!
//! 실행 중인 앱(GUI)이 상태가 바뀔 때와 30초마다 상태 폴더에 [`STATUS_FILE`] 을 쓰고, CLI 는 그 파일을 읽어
//! `Key: Value` 줄로 보인다. 권한은 앱 자신이 확인한 값이다 — 터미널에서 띄운 CLI 가 직접 물으면 macOS 는
//! 그 터미널 앱의 권한을 돌려준다. 파일에는 페어링 QR 에 원래 실리는 값(이름·주소·포트·인증서 지문)만 있고
//! 페어링 토큰은 없다.

use std::path::PathBuf;
use std::time::Duration;

use beamlink_protocol::{Json, parse_json};
use gpui::{App, AsyncApp, Global};

use crate::host_state::HostState;

/// 상태 폴더(`~/Library/Application Support/BeamLink`) 안의 상태 파일.
pub const STATUS_FILE: &str = "app-status.json";
/// 권한처럼 `HostState` 가 모르는 값을 다시 확인하는 주기.
const REFRESH: Duration = Duration::from_secs(30);

const HELP: &str = "\
Usage: BeamLinkApp <command>

Commands:
  status   Print app, listener, pairing and permission state (Key: Value lines)
  qr       Print the pairing QR code in the terminal (the listener must be on)
  help     Show this help

Exit codes: 0 = ok, 1 = BeamLink is not running or the listener is off.
";

/// 앱이 남기는 상태 한 장.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub version: String,
    pub pid: u32,
    pub name: String,
    pub address: String,
    pub port: u16,
    pub listening: bool,
    pub connected: bool,
    /// 페어링 QR 페이로드(JSON). 수신 중이 아니면 빈 문자열.
    pub pairing_payload: String,
    pub screen_recording: bool,
    pub accessibility: bool,
    pub paired_devices: usize,
    pub web_enabled: bool,
    pub web_port: u16,
    pub approved_browsers: usize,
    pub error: Option<String>,
}

/// 앱이 확인한 권한.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Permissions {
    pub screen_recording: bool,
    pub accessibility: bool,
}

impl Snapshot {
    /// 앱 상태에서 만든다(순수).
    pub fn from_state(
        state: &HostState,
        permissions: Permissions,
        web_port: u16,
        version: &str,
        pid: u32,
    ) -> Self {
        Self {
            version: version.to_string(),
            pid,
            name: state.host_name.clone(),
            address: state.host_address.clone(),
            port: state.port,
            listening: state.is_listening,
            connected: state.connection_active,
            pairing_payload: if state.is_listening {
                state.pairing_payload.clone()
            } else {
                String::new()
            },
            screen_recording: permissions.screen_recording,
            accessibility: permissions.accessibility,
            paired_devices: state.devices.iter().filter(|d| !d.blocked).count(),
            web_enabled: state.web_enabled,
            web_port,
            approved_browsers: state.browsers.len(),
            error: state.error_message.clone().filter(|e| !e.is_empty()),
        }
    }

    pub fn to_json(&self) -> String {
        let text = |s: &str| Json::String(s.to_string());
        let number = |n: u64| Json::Number(n.to_string());
        let mut fields = vec![
            ("version".to_string(), text(&self.version)),
            ("pid".to_string(), number(u64::from(self.pid))),
            ("name".to_string(), text(&self.name)),
            ("address".to_string(), text(&self.address)),
            ("port".to_string(), number(u64::from(self.port))),
            ("listening".to_string(), Json::Bool(self.listening)),
            ("connected".to_string(), Json::Bool(self.connected)),
            ("pairingPayload".to_string(), text(&self.pairing_payload)),
            (
                "screenRecording".to_string(),
                Json::Bool(self.screen_recording),
            ),
            ("accessibility".to_string(), Json::Bool(self.accessibility)),
            (
                "pairedDevices".to_string(),
                number(self.paired_devices as u64),
            ),
            ("webEnabled".to_string(), Json::Bool(self.web_enabled)),
            ("webPort".to_string(), number(u64::from(self.web_port))),
            (
                "approvedBrowsers".to_string(),
                number(self.approved_browsers as u64),
            ),
        ];
        if let Some(error) = &self.error {
            fields.push(("error".to_string(), text(error)));
        }
        Json::Object(fields).to_compact_string()
    }

    /// 모양이 어긋나면 None.
    pub fn from_json(bytes: &[u8]) -> Option<Self> {
        let root = parse_json(bytes).ok()?;
        let text = |key: &str| root.get(key).and_then(Json::as_str).map(str::to_string);
        let flag = |key: &str| matches!(root.get(key), Some(Json::Bool(true)));
        let number = |key: &str| root.get(key).and_then(Json::double);
        Some(Self {
            version: text("version")?,
            pid: number("pid").filter(|n| *n >= 1.0 && *n <= f64::from(u32::MAX))? as u32,
            name: text("name").unwrap_or_default(),
            address: text("address").unwrap_or_default(),
            port: number("port").and_then(|n| u16::try_from(n as i64).ok())?,
            listening: flag("listening"),
            connected: flag("connected"),
            pairing_payload: text("pairingPayload").unwrap_or_default(),
            screen_recording: flag("screenRecording"),
            accessibility: flag("accessibility"),
            paired_devices: number("pairedDevices").unwrap_or(0.0).max(0.0) as usize,
            web_enabled: flag("webEnabled"),
            web_port: number("webPort")
                .and_then(|n| u16::try_from(n as i64).ok())
                .unwrap_or(0),
            approved_browsers: number("approvedBrowsers").unwrap_or(0.0).max(0.0) as usize,
            error: text("error"),
        })
    }

    /// 페어링 페이로드의 Tailscale 주소(있을 때만).
    fn tailscale_host(&self) -> Option<String> {
        parse_json(self.pairing_payload.as_bytes())
            .ok()?
            .get("tailscale_host")
            .and_then(Json::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    }
}

/// `status` 출력과 종료 코드(순수). `running` 은 상태 파일을 쓴 앱 프로세스가 살아 있는가.
pub fn status_report(
    snapshot: Option<&Snapshot>,
    running: bool,
    cli_version: &str,
) -> (String, i32) {
    let mut lines = Vec::new();
    let Some(s) = snapshot.filter(|_| running) else {
        lines.push(format!("BeamLink: {cli_version}"));
        lines.push("App: not running".to_string());
        lines.push("Hint: open -a BeamLink".to_string());
        return (lines.join("\n") + "\n", 1);
    };
    lines.push(format!("BeamLink: {}", s.version));
    lines.push(format!("App: running (pid {})", s.pid));
    if s.listening {
        lines.push(format!("Listener: on (UDP {})", s.port));
    } else {
        lines.push("Listener: off".to_string());
        lines.push("Hint: menu bar icon > Start Listener".to_string());
    }
    lines.push(format!("Name: {}", s.name));
    if !s.address.is_empty() {
        lines.push(format!("LAN: {}:{}", s.address, s.port));
    }
    if let Some(tailscale) = s.tailscale_host() {
        lines.push(format!("Tailscale: {tailscale}:{}", s.port));
    }
    lines.push(format!(
        "Phone: {}",
        if s.connected {
            "connected"
        } else {
            "not connected"
        }
    ));
    lines.push(format!("Paired devices: {}", s.paired_devices));
    lines.push(format!(
        "Screen Recording: {}",
        grant(s.screen_recording, "Screen Recording")
    ));
    lines.push(format!(
        "Accessibility: {}",
        grant(s.accessibility, "Accessibility")
    ));
    lines.push(if s.web_enabled {
        format!(
            "Web access: on (TCP {}, {} approved browser{})",
            s.web_port,
            s.approved_browsers,
            if s.approved_browsers == 1 { "" } else { "s" }
        )
    } else {
        "Web access: off".to_string()
    });
    if let Some(error) = &s.error {
        lines.push(format!("Error: {error}"));
    }
    let code = if s.listening { 0 } else { 1 };
    (lines.join("\n") + "\n", code)
}

fn grant(granted: bool, pane: &str) -> String {
    if granted {
        "granted".to_string()
    } else {
        format!("missing (System Settings > Privacy & Security > {pane} > BeamLink)")
    }
}

/// 앱 실행 파일이 CLI 명령으로 불렸으면 처리하고 종료한다. 아니면 그대로 돌아간다(AppKit 시작 전).
pub fn run_if_requested() {
    let Some(command) = std::env::args().nth(1) else {
        return;
    };
    let code = match command.as_str() {
        "status" => {
            let (text, code) =
                status_report(read_snapshot().as_ref(), snapshot_running(), &cli_version());
            print!("{text}");
            code
        }
        "qr" => print_qr(),
        "help" | "--help" | "-h" => {
            print!("{HELP}");
            0
        }
        _ => return,
    };
    std::process::exit(code);
}

fn cli_version() -> String {
    crate::macos::bundle_version()
}

fn status_path() -> Option<PathBuf> {
    crate::trust_store::TrustStore::default_path()
        .and_then(|p| p.parent().map(|d| d.join(STATUS_FILE)))
}

fn read_snapshot() -> Option<Snapshot> {
    std::fs::read(status_path()?)
        .ok()
        .and_then(|bytes| Snapshot::from_json(&bytes))
}

/// 상태 파일을 쓴 프로세스가 아직 BeamLink 앱인가(앱이 끝나면 파일은 남고 pid 는 죽는다).
fn snapshot_running() -> bool {
    let Some(snapshot) = read_snapshot() else {
        return false;
    };
    std::process::Command::new("/bin/ps")
        .args(["-p", &snapshot.pid.to_string(), "-o", "comm="])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .is_some_and(|out| {
            String::from_utf8_lossy(&out.stdout)
                .trim_end()
                .ends_with("BeamLinkApp")
        })
}

fn print_qr() -> i32 {
    let snapshot = read_snapshot().filter(|_| snapshot_running());
    let Some(s) = snapshot else {
        eprintln!("BeamLink is not running. Open it first: open -a BeamLink");
        return 1;
    };
    if !s.listening || s.pairing_payload.is_empty() {
        eprintln!("The listener is off. Start it from the menu bar icon > Start Listener.");
        return 1;
    }
    use beamlink_host::pairing_qr::{
        PairingEnvironment, TERMINAL_QR_QUIET_ZONE, render_terminal_qr,
    };
    let Some(matrix) = beamlink_host::macos::MacPairingEnvironment.qr_matrix(&s.pairing_payload)
    else {
        eprintln!("Could not draw the QR code. Use the QR in the BeamLink window instead.");
        return 1;
    };
    println!("Scan with the BeamLink Android app, then approve the phone on the Mac.");
    println!("{}", render_terminal_qr(&matrix, TERMINAL_QR_QUIET_ZONE));
    if !s.address.is_empty() {
        println!("LAN: {}:{}", s.address, s.port);
    }
    if let Some(tailscale) = s.tailscale_host() {
        println!("Tailscale: {tailscale}:{}", s.port);
    }
    0
}

// ---- 앱 쪽: 상태 파일 쓰기 -------------------------------------------------------------------

/// 마지막으로 쓴 내용과 마지막으로 확인한 권한.
struct StatusWriter {
    written: String,
    permissions: Permissions,
}

impl Global for StatusWriter {}

/*
 * 앱 상태 파일 쓰기
 *
 * 변경 전 정책 - (없음) 앱 밖에서 앱 상태(수신·페어링·권한)를 알 방법이 없었다.
 * 변경 후 정책 - `HostState` 가 바뀔 때와 30초마다(권한 다시 확인) 상태 폴더에 `app-status.json` 을 0600 으로
 *   원자적으로 쓴다. 내용이 같으면 쓰지 않는다. 토큰·기기 목록은 담지 않고 개수만 담는다.
 * 변경 이유 - 사람과 코딩 에이전트가 `BeamLinkApp status`·`qr` 로 설치·페어링 상태를 확인하게 한다.
 * 영향 범위 - 상태 폴더의 파일 하나. 앱 동작·연결에는 영향이 없다.
 */
pub fn start_writer(cx: &mut App) {
    cx.set_global(StatusWriter {
        written: String::new(),
        permissions: check_permissions(),
    });
    write_now(cx);
    cx.observe_global::<HostState>(write_now).detach();
    cx.spawn(async move |cx: &mut AsyncApp| {
        loop {
            cx.background_executor().timer(REFRESH).await;
            let alive = cx
                .update(|cx| {
                    cx.global_mut::<StatusWriter>().permissions = check_permissions();
                    write_now(cx);
                })
                .is_ok();
            if !alive {
                break;
            }
        }
    })
    .detach();
}

fn check_permissions() -> Permissions {
    Permissions {
        screen_recording: beamlink_host::macos::screen_capture_preflight(),
        accessibility: beamlink_host::macos::accessibility_trusted(),
    }
}

fn write_now(cx: &mut App) {
    let permissions = cx.global::<StatusWriter>().permissions;
    let json = Snapshot::from_state(
        cx.global::<HostState>(),
        permissions,
        crate::web_access::port(),
        &crate::macos::bundle_version(),
        std::process::id(),
    )
    .to_json();
    if cx.global::<StatusWriter>().written == json {
        return;
    }
    if write_file(&json).is_ok() {
        cx.global_mut::<StatusWriter>().written = json;
    }
}

fn write_file(json: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let path = status_path().ok_or_else(|| std::io::Error::other("no state folder"))?;
    let dir = path
        .parent()
        .ok_or_else(|| std::io::Error::other("no state folder"))?;
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".{STATUS_FILE}.{}.tmp", std::process::id()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)?;
    file.write_all(json.as_bytes())?;
    drop(file);
    std::fs::rename(&tmp, &path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Snapshot {
        Snapshot {
            version: "0.12.0-beta.52".into(),
            pid: 4242,
            name: "Demo Mac".into(),
            address: "192.168.0.10".into(),
            port: 8484,
            listening: true,
            connected: false,
            pairing_payload: r#"{"fingerprint":"AA:BB","host":"192.168.0.10","name":"Demo Mac","port":"8484","protocol":"beamlink","tailscale_host":"100.90.0.5","version":1}"#.into(),
            screen_recording: true,
            accessibility: false,
            paired_devices: 2,
            web_enabled: true,
            web_port: 8485,
            approved_browsers: 1,
            error: None,
        }
    }

    #[test]
    fn snapshot_round_trips_through_json() {
        let s = sample();
        assert_eq!(Snapshot::from_json(s.to_json().as_bytes()), Some(s.clone()));
        let with_error = Snapshot {
            error: Some("Port 8484 is in use".into()),
            ..s
        };
        assert_eq!(
            Snapshot::from_json(with_error.to_json().as_bytes()),
            Some(with_error)
        );
        assert_eq!(Snapshot::from_json(b"{not json"), None);
        assert_eq!(Snapshot::from_json(br#"{"version":"x"}"#), None);
    }

    #[test]
    fn status_lists_state_and_missing_permissions() {
        let (text, code) = status_report(Some(&sample()), true, "dev");
        assert_eq!(code, 0);
        assert_eq!(
            text,
            "BeamLink: 0.12.0-beta.52\n\
             App: running (pid 4242)\n\
             Listener: on (UDP 8484)\n\
             Name: Demo Mac\n\
             LAN: 192.168.0.10:8484\n\
             Tailscale: 100.90.0.5:8484\n\
             Phone: not connected\n\
             Paired devices: 2\n\
             Screen Recording: granted\n\
             Accessibility: missing (System Settings > Privacy & Security > Accessibility > BeamLink)\n\
             Web access: on (TCP 8485, 1 approved browser)\n"
        );
    }

    #[test]
    fn listener_off_and_app_gone_exit_with_one() {
        let off = Snapshot {
            listening: false,
            pairing_payload: String::new(),
            web_enabled: false,
            ..sample()
        };
        let (text, code) = status_report(Some(&off), true, "dev");
        assert_eq!(code, 1);
        assert!(text.contains("Listener: off\nHint: menu bar icon > Start Listener\n"));
        assert!(!text.contains("Tailscale:"));
        assert!(text.contains("Web access: off\n"));
        // 파일이 남아 있어도 그 프로세스가 없으면 실행 중이 아니다.
        let (gone, code) = status_report(Some(&sample()), false, "0.12.0-beta.52");
        assert_eq!(code, 1);
        assert_eq!(
            gone,
            "BeamLink: 0.12.0-beta.52\nApp: not running\nHint: open -a BeamLink\n"
        );
        assert_eq!(status_report(None, true, "dev").1, 1);
    }

    #[test]
    fn snapshot_hides_the_payload_and_blocked_devices() {
        let mut state = HostState::new("Demo Mac".into(), 8484);
        state.pairing_payload = "{\"stale\":true}".into();
        state.devices = vec![
            crate::host_state::TrustedDevice {
                id: "a".into(),
                name: "Phone".into(),
                blocked: false,
                is_mac: false,
                last_connected: None,
            },
            crate::host_state::TrustedDevice {
                id: "b".into(),
                name: "Old".into(),
                blocked: true,
                is_mac: false,
                last_connected: None,
            },
        ];
        let off = Snapshot::from_state(&state, Permissions::default(), 8485, "dev", 1);
        assert_eq!(off.pairing_payload, "", "no QR while the listener is off");
        assert_eq!(off.paired_devices, 1);
        state.is_listening = true;
        let on = Snapshot::from_state(&state, Permissions::default(), 8485, "dev", 1);
        assert_eq!(on.pairing_payload, "{\"stale\":true}");
    }
}
