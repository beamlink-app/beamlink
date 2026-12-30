//! QR 페어링 페이로드와 터미널 QR 출력(`--terminal-qr`).
//!
//! 근거: GUI `Sources/BeamLinkApp/QRCodeGenerator.swift` `connectionPayload`, CLI
//! `Sources/BeamLinkHost/TerminalPairingQR.swift`. 둘 다 sortedKeys JSON 이고 필드도
//! 같지만 **`port` 의 타입이 다르다** — GUI 는 문자열(`String(port)`), CLI 는 숫자. 출시 폰이
//! 둘 다 읽으므로 그대로 둔다(바이트가 바뀌면 안 되는 대상).
//!
//! QR 의 연결 정보(주소·지문)는 신뢰를 주지 않는다 — 폰이 지문을 사용자에게 확인시킨 뒤
//! PAIRING_REQUEST 로 이어진다. GUI QR 에만 실리는 `pairing_secret`(1회용·10분)은 "이 Mac 화면
//! 앞에 있었다"는 증거다: 폰이 PAIRING_REQUEST 에 그대로 돌려주면 Host 가 승인 알럿 없이 승인한다
//! ([`crate::seams::SharedPairingInbox::set_offer`]).
//!
//! 시스템 조회(네트워크 인터페이스·Mac 이름·QR 모듈 생성)는 [`PairingEnvironment`]
//! seam 뒤에 있고 macOS 구현은 [`crate::macos::MacPairingEnvironment`] 다. 고르는 규칙은
//! 여기 순수 함수로 두고 시험한다.

use beamlink_protocol::Json;

/// QR 페이로드의 `protocol` 값.
pub const QR_PROTOCOL_NAME: &str = "beamlink";
/// QR 페이로드의 `version` 값.
pub const QR_PAYLOAD_VERSION: i64 = 1;
/// 로컬 IPv4 가 없을 때 쓰는 주소.
pub const QR_FALLBACK_HOST: &str = "127.0.0.1";
/// 터미널 QR 이 그리는 바깥 여백(모듈 수).
pub const TERMINAL_QR_QUIET_ZONE: i64 = 2;

/// QR 에 싣는 연결 정보.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionPayload {
    pub name: String,
    pub host: String,
    pub tailscale_host: Option<String>,
    pub port: i64,
    pub fingerprint: String,
    /// 1회용 페어링 비밀(base64url). GUI QR 에만 있고, 없으면 키째 뺀다(옛 QR 과 같은 바이트).
    pub pairing_secret: Option<String>,
}

/// `port` 를 어떤 JSON 타입으로 쓰는지.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QrPortEncoding {
    /// GUI(`QRCodeGenerator`): `"port":"8484"`.
    String,
    /// CLI(`TerminalPairingQR`): `"port":8484`.
    Number,
}

impl ConnectionPayload {
    /*
     * 페어링 QR 의 1회용 비밀
     *
     * 변경 전 정책 - QR 은 연결 정보(이름·주소·포트·지문)만 실었고, 모든 QR 페어링이 Mac 승인 알럿을 거쳤다.
     * 변경 후 정책 - `pairing_secret` 이 있으면 정렬 순서대로(`name` 과 `port` 사이) 싣는다. 없으면 키째 빼서
     *   지금까지와 같은 바이트를 낸다(`tailscale_host` 와 같은 규칙).
     * 변경 이유 - QR 을 스캔한 폰이 화면 앞에 있었다는 증거로 알럿 없이 페어링하게(QR 한 번으로 끝).
     * 영향 범위 - GUI 페어링 QR. 옛 폰은 모르는 키를 무시하고 지금처럼 알럿 경로로 간다. CLI QR 은 비밀 없음.
     */
    /// Swift `JSONEncoder` + `.sortedKeys` 와 같은 바이트. `tailscale_host`·`pairing_secret` 이
    /// 없으면 키째 뺀다(encodeIfPresent).
    pub fn to_json(&self, port: QrPortEncoding) -> String {
        let port = match port {
            QrPortEncoding::String => Json::String(self.port.to_string()),
            QrPortEncoding::Number => Json::Number(self.port.to_string()),
        };
        // 키 알파벳 순.
        let mut fields = vec![
            (
                "fingerprint".to_string(),
                Json::String(self.fingerprint.clone()),
            ),
            ("host".to_string(), Json::String(self.host.clone())),
            ("name".to_string(), Json::String(self.name.clone())),
        ];
        if let Some(secret) = &self.pairing_secret {
            fields.push(("pairing_secret".to_string(), Json::String(secret.clone())));
        }
        fields.extend([
            ("port".to_string(), port),
            (
                "protocol".to_string(),
                Json::String(QR_PROTOCOL_NAME.to_string()),
            ),
        ]);
        if let Some(tailscale) = &self.tailscale_host {
            fields.push((
                "tailscale_host".to_string(),
                Json::String(tailscale.clone()),
            ));
        }
        fields.push((
            "version".to_string(),
            Json::Number(QR_PAYLOAD_VERSION.to_string()),
        ));
        Json::Object(fields).to_compact_string()
    }

    /// GUI 페어링 시트 QR(`port` 문자열).
    pub fn gui_json(&self) -> String {
        self.to_json(QrPortEncoding::String)
    }

    /// Host CLI `--terminal-qr`(`port` 숫자).
    pub fn cli_json(&self) -> String {
        self.to_json(QrPortEncoding::Number)
    }
}

/// IPv4 인터페이스 하나(`getifaddrs` 의 AF_INET 항목).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ipv4Interface {
    pub name: String,
    /// `ifa_flags`.
    pub flags: u32,
    pub address: String,
}

/// `<net/if.h>` 값(macOS).
pub const IFF_UP: u32 = 0x1;
pub const IFF_LOOPBACK: u32 = 0x8;
pub const IFF_RUNNING: u32 = 0x40;

const EXCLUDED_INTERFACE_PREFIXES: [&str; 8] =
    ["lo", "awdl", "llw", "utun", "p2p", "gif", "stf", "anpi"];

/// UP·RUNNING 이고 loopback 이 아니면 쓸 수 있다.
pub fn is_usable_network_address(flags: u32) -> bool {
    flags & IFF_UP != 0 && flags & IFF_RUNNING != 0 && flags & IFF_LOOPBACK == 0
}

/// 가상·터널 인터페이스 접두를 빼고 [`is_usable_network_address`].
pub fn is_usable_interface(name: &str, flags: u32) -> bool {
    if EXCLUDED_INTERFACE_PREFIXES
        .iter()
        .any(|prefix| name.starts_with(prefix))
    {
        return false;
    }
    is_usable_network_address(flags)
}

/// Tailscale CGNAT 대역 100.64.0.0/10: 네 조각이 모두 정수이고 첫 조각 100, 둘째 64~127.
pub fn is_tailscale_ipv4_address(address: &str) -> bool {
    let octets: Vec<i64> = address
        .split('.')
        .filter(|piece| !piece.is_empty())
        .filter_map(swift_int)
        .collect();
    octets.len() == 4 && octets[0] == 100 && (64..=127).contains(&octets[1])
}

/// Swift `Int(String)`: 선택적 `+`/`-` 하나 뒤 ASCII 숫자만, 범위 안.
fn swift_int(text: &str) -> Option<i64> {
    let digits = text
        .strip_prefix('+')
        .or_else(|| text.strip_prefix('-'))
        .unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse::<i64>().ok()
}

/// 로컬 IPv4: 쓸 수 있는 인터페이스 중 `en*` 이 있으면 그 첫 주소, 없으면 처음 만난 것.
pub fn preferred_local_ipv4(interfaces: &[Ipv4Interface]) -> Option<String> {
    let mut fallback: Option<&str> = None;
    for interface in interfaces {
        if !is_usable_interface(&interface.name, interface.flags) {
            continue;
        }
        if interface.name.starts_with("en") {
            return Some(interface.address.clone());
        }
        fallback = fallback.or(Some(interface.address.as_str()));
    }
    fallback.map(str::to_string)
}

/// 인터페이스 목록의 첫 Tailscale 주소(접두 제외 없이 flags 만 본다).
pub fn tailscale_ipv4_from_interfaces(interfaces: &[Ipv4Interface]) -> Option<String> {
    interfaces
        .iter()
        .find(|interface| {
            is_usable_network_address(interface.flags)
                && is_tailscale_ipv4_address(&interface.address)
        })
        .map(|interface| interface.address.clone())
}

/// `/sbin/ifconfig` 출력에서 공백류로 자른 첫 Tailscale 주소.
pub fn tailscale_ipv4_from_ifconfig(output: &str) -> Option<String> {
    output
        .split(char::is_whitespace)
        .filter(|piece| !piece.is_empty())
        .find(|piece| is_tailscale_ipv4_address(piece))
        .map(str::to_string)
}

/// QR 모듈 격자. `dark[y * width + x]`, y=0 이 위.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrMatrix {
    pub width: usize,
    pub height: usize,
    pub dark: Vec<bool>,
}

impl QrMatrix {
    fn is_dark(&self, x: i64, y: i64) -> bool {
        if x < 0 || y < 0 || x >= self.width as i64 || y >= self.height as i64 {
            return false;
        }
        self.dark[y as usize * self.width + x as usize]
    }
}

/// 터미널 QR: 세로 두 모듈을 반 블록(U+2580) 한 칸으로 — 위가 전경(30 검정/37 흰),
/// 아래가 배경(40/47). 바깥 `quiet_zone` 모듈은 흰색. 줄은 LF 로 잇고 끝 LF 는 없다.
pub fn render_terminal_qr(matrix: &QrMatrix, quiet_zone: i64) -> String {
    let width = matrix.width as i64;
    let height = matrix.height as i64;
    let mut lines = Vec::new();
    let mut y = -quiet_zone;
    while y < height + quiet_zone {
        let mut line = String::new();
        for x in -quiet_zone..width + quiet_zone {
            let foreground = if matrix.is_dark(x, y) { 30 } else { 37 };
            let background = if matrix.is_dark(x, y + 1) { 40 } else { 47 };
            line.push_str(&format!(
                "\u{1b}[{foreground};{background}m\u{2580}\u{1b}[0m"
            ));
        }
        lines.push(line);
        y += 2;
    }
    lines.join("\n")
}

/// 시스템 조회 seam.
pub trait PairingEnvironment {
    /// Swift `Host.current().localizedName ?? ProcessInfo.processInfo.hostName`.
    fn device_name(&self) -> String;
    /// AF_INET 인터페이스 목록(`getifaddrs` 순서).
    fn ipv4_interfaces(&self) -> Vec<Ipv4Interface>;
    /// `/sbin/ifconfig` 표준 출력(실패면 None).
    fn ifconfig_output(&self) -> Option<String>;
    /// CIQRCodeGenerator(오류 정정 M) 모듈 격자(실패면 None).
    fn qr_matrix(&self, payload: &str) -> Option<QrMatrix>;
    /// 잠든 Mac 을 깨울 수 있는 하드웨어 주소(`aa:bb:cc:dd:ee:ff`). 모르면 빈 목록.
    fn wake_mac_addresses(&self) -> Vec<String> {
        Vec::new()
    }
}

/// 한 번에 싣는 깨우기 주소 수의 상한.
pub const MAX_WAKE_MACS: usize = 4;

/// 링크 계층 주소 하나(`getifaddrs` 의 AF_LINK 항목).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkAddress {
    pub name: String,
    pub flags: u32,
    pub bytes: Vec<u8>,
}

/// 깨우기에 쓸 주소: 켜져 있는 `en*`(유선·Wi-Fi)의 6바이트 주소만, 중복 없이 순서대로, 최대 [`MAX_WAKE_MACS`].
pub fn wake_macs_from_links(links: &[LinkAddress]) -> Vec<String> {
    let mut result: Vec<String> = Vec::new();
    for link in links {
        if !link.name.starts_with("en")
            || !is_usable_network_address(link.flags)
            || link.bytes.len() != 6
            || link.bytes.iter().all(|b| *b == 0)
        {
            continue;
        }
        let text = link
            .bytes
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<Vec<_>>()
            .join(":");
        if !result.contains(&text) {
            result.push(text);
        }
        if result.len() == MAX_WAKE_MACS {
            break;
        }
    }
    result
}

/// Swift `TerminalPairingQR.print` 가 stderr 에 쓰는 글(끝 LF 포함).
pub fn terminal_pairing_text(
    environment: &dyn PairingEnvironment,
    listen_port: i64,
    fingerprint: &str,
) -> String {
    let interfaces = environment.ipv4_interfaces();
    let local = preferred_local_ipv4(&interfaces).unwrap_or_else(|| QR_FALLBACK_HOST.into());
    let tailscale = tailscale_ipv4_from_interfaces(&interfaces).or_else(|| {
        environment
            .ifconfig_output()
            .as_deref()
            .and_then(tailscale_ipv4_from_ifconfig)
    });
    let payload = ConnectionPayload {
        name: environment.device_name(),
        host: local.clone(),
        tailscale_host: tailscale.clone(),
        port: listen_port,
        fingerprint: fingerprint.to_string(),
        // CLI QR 은 GUI 가 없어 offer 를 열지 않는다 — 지금처럼 승인 알럿(또는 자동 승인 모드).
        pairing_secret: None,
    };
    let Some(matrix) = environment.qr_matrix(&payload.cli_json()) else {
        return "BeamLink terminal QR unavailable\n".to_string();
    };
    let qr = render_terminal_qr(&matrix, TERMINAL_QR_QUIET_ZONE);
    let visible = tailscale.unwrap_or(local);
    format!("\nBeamLink Android QR {visible}:{listen_port}\n{qr}\n")
}
