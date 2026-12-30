//! 원격 머신·Connection 목록(`workspace-machines.json`).
//!
//! - Machine: BeamLink 가 깔린 다른 Mac(QUIC Host). 주소·포트·서버 인증서 지문만 파일에 둔다. 그 Mac 이
//!   페어링 때 발급한 토큰은 Keychain(서비스 [`TOKEN_SERVICE`], 계정 = 머신 id)에만 둔다.
//! - Connection: BeamLink 없는 원격지(순수 SSH). ssh 대상(별칭·호스트)과 선택 값만 둔다 — 인증은 시스템
//!   ssh(agent·키·known_hosts)가 한다.
//! - 이 Mac 의 클라이언트 신원(device id·식별 지문): 상대 Mac 의 신뢰 기기 목록에서 이 Mac 을 가리키는
//!   값이다. 비밀이 아니다(토큰이 비밀).
//!
//! 설정(테마·글꼴 등)은 이 파일에 없다 — 머신마다 따로 둔다.

use std::path::Path;

use beamlink_protocol::Json;

pub const FILE_NAME: &str = "workspace-machines.json";
/// Keychain 서비스 이름(계정 = 머신 id).
pub const TOKEN_SERVICE: &str = "com.getbeamlink.machine-token";
/// 기본 Host 포트(폰과 같다).
pub const DEFAULT_PORT: u16 = 8484;

#[derive(Debug, Clone, PartialEq)]
pub struct Machine {
    /// 이 앱이 붙인 id(UUID 대문자). 토큰 Keychain 계정 이름.
    pub id: String,
    pub name: String,
    /// IP 또는 호스트 이름(Tailscale 이름 포함).
    pub host: String,
    pub port: u16,
    /// 서버 인증서 DER SHA-256 (`AB:CD:…`).
    pub fingerprint: String,
    pub added_at: f64,
    pub last_connected_at: Option<f64>,
    /// 같은 LAN 에서 붙었을 때 ARP 표로 알아 둔 하드웨어 주소(잠든 Mac 깨우기용). 모르면 비어 있다.
    pub wake_macs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SshConnection {
    pub id: String,
    pub name: String,
    /// `~/.ssh/config` 별칭 또는 호스트 이름.
    pub target: String,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub identity_file: Option<String>,
    pub added_at: f64,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct MachineBook {
    /// 이 Mac 의 클라이언트 device id(UUID 대문자). 처음 쓸 때 만든다.
    pub client_id: String,
    /// 이 Mac 의 클라이언트 식별 지문(32바이트 hex, `:` 구분). 처음 쓸 때 만든다.
    pub client_fingerprint: String,
    pub machines: Vec<Machine>,
    pub connections: Vec<SshConnection>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BookError {
    InvalidHost,
    InvalidPort,
    InvalidFingerprint,
    InvalidTarget,
    Duplicate,
}

impl std::fmt::Display for BookError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::InvalidHost => "invalid address",
            Self::InvalidPort => "invalid port",
            Self::InvalidFingerprint => "invalid fingerprint",
            Self::InvalidTarget => "invalid SSH host",
            Self::Duplicate => "already added",
        })
    }
}

fn text(value: &str) -> Json {
    Json::String(value.to_string())
}

fn number(value: impl std::fmt::Display) -> Json {
    Json::Number(value.to_string())
}

fn object(fields: Vec<(&str, Json)>) -> Json {
    Json::Object(
        fields
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    )
}

fn str_field(value: &Json, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Json::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
}

fn port_field(value: &Json, key: &str) -> Option<u16> {
    value
        .get(key)
        .and_then(Json::integer)
        .and_then(|v| u16::try_from(v).ok())
        .filter(|v| *v != 0)
}

fn time_field(value: &Json, key: &str) -> Option<f64> {
    value
        .get(key)
        .and_then(Json::double)
        .filter(|v| v.is_finite())
}

/// 주소: 공백·제어 문자·`/`·`@` 없이 1~253자. IPv6 는 대괄호 없이.
pub fn valid_host(host: &str) -> bool {
    let host = host.trim();
    !host.is_empty()
        && host.len() <= 253
        && !host.starts_with('-')
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '_' | '%'))
}

/// 지문을 `AB:CD:…` 대문자 형식으로. 32바이트 hex 가 아니면 None.
pub fn normalize_fingerprint(text: &str) -> Option<String> {
    let hex: String = text
        .chars()
        .filter(|c| !matches!(c, ':' | ' ' | '-'))
        .collect();
    if hex.len() != 64 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let upper = hex.to_ascii_uppercase();
    Some(
        upper
            .as_bytes()
            .chunks(2)
            .map(|pair| std::str::from_utf8(pair).unwrap_or_default())
            .collect::<Vec<_>>()
            .join(":"),
    )
}

/*
 * SSH 대상 검사
 *
 * 변경 전 정책 - (새 기능) SSH 연결이 없었다.
 * 변경 후 정책 - ssh 대상(별칭·호스트)·사용자는 영문·숫자·`.`·`-`·`_`(호스트는 `:`·`%` 도)만, `-` 로
 *   시작하면 거부한다. ssh 가 옵션으로 읽을 수 있는 값(`-oProxyCommand=…`)과 셸 메타 문자를 원천 차단한다.
 *   신원 파일 경로는 제어 문자 없이 `/` 또는 `~/` 로 시작해야 한다.
 * 변경 이유 - Connection 대상이 ssh 명령줄에 들어간다. 인자는 따로 넘기지만 옵션 해석은 막아야 한다.
 * 영향 범위 - Connection 추가·편집 입력.
 */
pub fn valid_ssh_target(target: &str) -> bool {
    let target = target.trim();
    !target.is_empty()
        && target.len() <= 253
        && !target.starts_with('-')
        && target
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '%'))
}

pub fn valid_ssh_user(user: &str) -> bool {
    !user.is_empty()
        && user.len() <= 64
        && !user.starts_with('-')
        && user
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

pub fn valid_identity_file(path: &str) -> bool {
    (path.starts_with('/') || path.starts_with("~/"))
        && path.len() <= 1024
        && !path.chars().any(char::is_control)
}

impl MachineBook {
    pub fn load(directory: &Path) -> Self {
        std::fs::read(directory.join(FILE_NAME))
            .ok()
            .map(|bytes| Self::from_json(&bytes))
            .unwrap_or_default()
    }

    pub fn save(&self, directory: &Path) {
        crate::workspace::write_state_file(directory, FILE_NAME, &self.to_json());
    }

    /// 클라이언트 신원이 없으면 만든다. 만들었으면 true(저장 필요).
    pub fn ensure_identity(&mut self, random: impl Fn(&mut [u8])) -> bool {
        let mut changed = false;
        if self.client_id.is_empty() {
            let mut bytes = [0u8; 16];
            random(&mut bytes);
            bytes[6] = (bytes[6] & 0x0f) | 0x40;
            bytes[8] = (bytes[8] & 0x3f) | 0x80;
            self.client_id = beamlink_protocol::Uuid::from_bytes(bytes)
                .to_string()
                .to_uppercase();
            changed = true;
        }
        if normalize_fingerprint(&self.client_fingerprint).is_none() {
            let mut bytes = [0u8; 32];
            random(&mut bytes);
            self.client_fingerprint = bytes
                .iter()
                .map(|b| format!("{b:02X}"))
                .collect::<Vec<_>>()
                .join(":");
            changed = true;
        }
        changed
    }

    pub fn machine(&self, id: &str) -> Option<&Machine> {
        self.machines.iter().find(|m| m.id == id)
    }

    pub fn connection(&self, id: &str) -> Option<&SshConnection> {
        self.connections.iter().find(|c| c.id == id)
    }

    /// 머신을 더한다. 같은 지문(= 같은 Mac 의 Host 인증서)이 이미 있으면 주소·이름만 갱신하고 그 id 를
    /// 돌려준다 — 같은 Mac 을 두 번 등록하지 않는다(토큰은 그대로).
    pub fn upsert_machine(
        &mut self,
        id: String,
        name: &str,
        host: &str,
        port: u16,
        fingerprint: &str,
        now: f64,
    ) -> Result<String, BookError> {
        if !valid_host(host) {
            return Err(BookError::InvalidHost);
        }
        if port == 0 {
            return Err(BookError::InvalidPort);
        }
        let fingerprint =
            normalize_fingerprint(fingerprint).ok_or(BookError::InvalidFingerprint)?;
        let name = name.trim();
        let name = if name.is_empty() { host.trim() } else { name };
        if let Some(existing) = self
            .machines
            .iter_mut()
            .find(|m| m.fingerprint == fingerprint)
        {
            existing.host = host.trim().to_string();
            existing.port = port;
            existing.name = name.to_string();
            return Ok(existing.id.clone());
        }
        self.machines.push(Machine {
            id: id.clone(),
            name: name.to_string(),
            host: host.trim().to_string(),
            port,
            fingerprint,
            added_at: now,
            last_connected_at: None,
            wake_macs: Vec::new(),
        });
        Ok(id)
    }

    /// 등록한 머신의 이름·주소·포트·지문을 고친다(id·토큰 그대로). 다른 머신과 지문이 겹치면 `Duplicate`.
    pub fn edit_machine(
        &mut self,
        id: &str,
        name: &str,
        host: &str,
        port: u16,
        fingerprint: &str,
    ) -> Result<(), BookError> {
        if !valid_host(host) {
            return Err(BookError::InvalidHost);
        }
        if port == 0 {
            return Err(BookError::InvalidPort);
        }
        let fingerprint =
            normalize_fingerprint(fingerprint).ok_or(BookError::InvalidFingerprint)?;
        if self
            .machines
            .iter()
            .any(|m| m.id != id && m.fingerprint == fingerprint)
        {
            return Err(BookError::Duplicate);
        }
        let machine = self
            .machines
            .iter_mut()
            .find(|m| m.id == id)
            .ok_or(BookError::InvalidHost)?;
        let host = host.trim();
        let name = name.trim();
        machine.name = if name.is_empty() { host } else { name }.to_string();
        machine.host = host.to_string();
        machine.port = port;
        machine.fingerprint = fingerprint;
        Ok(())
    }

    /// Connection 하나를 같은 id 로 바꾼다(검사는 [`Self::add_connection`] 과 같다). 실패하면 그대로 둔다.
    pub fn replace_connection(&mut self, connection: SshConnection) -> Result<(), BookError> {
        let Some(at) = self.connections.iter().position(|c| c.id == connection.id) else {
            return self.add_connection(connection);
        };
        let old = self.connections.remove(at);
        if let Err(error) = self.add_connection(connection) {
            self.connections.insert(at, old);
            return Err(error);
        }
        // 자리는 그대로(등록 순서 유지) — 방금 끝에 더한 것을 원래 자리로.
        let last = self.connections.len() - 1;
        let new = self.connections.remove(last);
        self.connections.insert(at, new);
        Ok(())
    }

    /// 목록에서 뺀다. 토큰 삭제는 호출자가 Keychain 에서 한다([`forget_token`]).
    pub fn remove_machine(&mut self, id: &str) -> bool {
        let before = self.machines.len();
        self.machines.retain(|m| m.id != id);
        before != self.machines.len()
    }

    pub fn rename_machine(&mut self, id: &str, name: &str) -> bool {
        let name = name.trim();
        match self.machines.iter_mut().find(|m| m.id == id) {
            Some(machine) if !name.is_empty() => {
                machine.name = name.to_string();
                true
            }
            _ => false,
        }
    }

    pub fn touch_machine(&mut self, id: &str, now: f64) {
        if let Some(machine) = self.machines.iter_mut().find(|m| m.id == id) {
            machine.last_connected_at = Some(now);
        }
    }

    /// 깨우기 주소를 그 머신에 남긴다. 바뀌었으면 true(저장할 때).
    pub fn set_wake_mac(&mut self, id: &str, mac: &str) -> bool {
        let Some(machine) = self.machines.iter_mut().find(|m| m.id == id) else {
            return false;
        };
        if machine.wake_macs.len() == 1 && machine.wake_macs[0] == mac {
            return false;
        }
        machine.wake_macs = vec![mac.to_string()];
        true
    }

    pub fn add_connection(&mut self, connection: SshConnection) -> Result<(), BookError> {
        if !valid_ssh_target(&connection.target) {
            return Err(BookError::InvalidTarget);
        }
        if connection
            .user
            .as_deref()
            .is_some_and(|u| !valid_ssh_user(u))
            || connection
                .identity_file
                .as_deref()
                .is_some_and(|p| !valid_identity_file(p))
        {
            return Err(BookError::InvalidTarget);
        }
        if connection.port == Some(0) {
            return Err(BookError::InvalidPort);
        }
        if self.connections.iter().any(|c| {
            c.target == connection.target && c.user == connection.user && c.port == connection.port
        }) {
            return Err(BookError::Duplicate);
        }
        self.connections.push(connection);
        Ok(())
    }

    pub fn remove_connection(&mut self, id: &str) -> bool {
        let before = self.connections.len();
        self.connections.retain(|c| c.id != id);
        before != self.connections.len()
    }

    pub fn to_json(&self) -> String {
        let machines = self
            .machines
            .iter()
            .map(|m| {
                let mut fields = vec![
                    ("id", text(&m.id)),
                    ("name", text(&m.name)),
                    ("host", text(&m.host)),
                    ("port", number(m.port)),
                    ("fingerprint", text(&m.fingerprint)),
                    ("addedAt", number(m.added_at)),
                ];
                if let Some(at) = m.last_connected_at {
                    fields.push(("lastConnectedAt", number(at)));
                }
                if !m.wake_macs.is_empty() {
                    fields.push((
                        "wakeMacs",
                        Json::Array(m.wake_macs.iter().map(|mac| text(mac)).collect()),
                    ));
                }
                object(fields)
            })
            .collect();
        let connections = self
            .connections
            .iter()
            .map(|c| {
                let mut fields = vec![
                    ("id", text(&c.id)),
                    ("name", text(&c.name)),
                    ("target", text(&c.target)),
                    ("addedAt", number(c.added_at)),
                ];
                if let Some(user) = &c.user {
                    fields.push(("user", text(user)));
                }
                if let Some(port) = c.port {
                    fields.push(("port", number(port)));
                }
                if let Some(path) = &c.identity_file {
                    fields.push(("identityFile", text(path)));
                }
                object(fields)
            })
            .collect();
        object(vec![
            ("version", number(1)),
            ("clientId", text(&self.client_id)),
            ("clientFingerprint", text(&self.client_fingerprint)),
            ("machines", Json::Array(machines)),
            ("connections", Json::Array(connections)),
        ])
        .to_compact_string()
    }

    /// 깨진 항목은 건너뛴다(검사를 통과하지 못한 값은 읽지 않는다).
    pub fn from_json(bytes: &[u8]) -> Self {
        let Ok(root) = beamlink_protocol::parse_json(bytes) else {
            return Self::default();
        };
        let list = |key: &str| match root.get(key) {
            Some(Json::Array(items)) => items.clone(),
            _ => Vec::new(),
        };
        let mut book = Self {
            client_id: str_field(&root, "clientId").unwrap_or_default(),
            client_fingerprint: str_field(&root, "clientFingerprint").unwrap_or_default(),
            ..Self::default()
        };
        for item in list("machines") {
            let (Some(id), Some(host), Some(fingerprint)) = (
                str_field(&item, "id"),
                str_field(&item, "host"),
                str_field(&item, "fingerprint").and_then(|f| normalize_fingerprint(&f)),
            ) else {
                continue;
            };
            if !valid_host(&host) || book.machines.iter().any(|m| m.id == id) {
                continue;
            }
            book.machines.push(Machine {
                name: str_field(&item, "name").unwrap_or_else(|| host.clone()),
                port: port_field(&item, "port").unwrap_or(DEFAULT_PORT),
                added_at: time_field(&item, "addedAt").unwrap_or(0.0),
                last_connected_at: time_field(&item, "lastConnectedAt"),
                // 형식이 맞는 주소만 읽는다(키가 없는 옛 파일은 빈 목록).
                wake_macs: match item.get("wakeMacs") {
                    Some(Json::Array(values)) => values
                        .iter()
                        .filter_map(Json::as_str)
                        .filter_map(super::wake::parse_mac)
                        .map(|bytes| super::wake::format_mac(&bytes))
                        .collect(),
                    _ => Vec::new(),
                },
                id,
                host,
                fingerprint,
            });
        }
        for item in list("connections") {
            let (Some(id), Some(target)) = (str_field(&item, "id"), str_field(&item, "target"))
            else {
                continue;
            };
            let connection = SshConnection {
                name: str_field(&item, "name").unwrap_or_else(|| target.clone()),
                user: str_field(&item, "user"),
                port: port_field(&item, "port"),
                identity_file: str_field(&item, "identityFile"),
                added_at: time_field(&item, "addedAt").unwrap_or(0.0),
                id,
                target,
            };
            if book.connections.iter().any(|c| c.id == connection.id) {
                continue;
            }
            // 검사 실패 값은 버린다(손으로 고친 파일 포함).
            let _ = book.add_connection(connection);
        }
        book
    }
}

/// Keychain 의 머신 토큰.
pub fn load_token(machine_id: &str) -> Option<String> {
    beamlink_host::macos::keychain::get_password(TOKEN_SERVICE, machine_id)
        .ok()
        .flatten()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .filter(|token| !token.is_empty())
}

pub fn store_token(machine_id: &str, token: &str) -> bool {
    beamlink_host::macos::keychain::set_password(TOKEN_SERVICE, machine_id, token.as_bytes())
        .is_ok()
}

pub fn forget_token(machine_id: &str) {
    let _ = beamlink_host::macos::keychain::delete_password(TOKEN_SERVICE, machine_id);
}

#[cfg(test)]
mod tests {
    use super::*;

    const FP: &str = "ab:cd:ef:01:23:45:67:89:ab:cd:ef:01:23:45:67:89:ab:cd:ef:01:23:45:67:89:ab:cd:ef:01:23:45:67:89";

    fn counter() -> impl Fn(&mut [u8]) {
        |bytes: &mut [u8]| {
            for (i, b) in bytes.iter_mut().enumerate() {
                *b = i as u8;
            }
        }
    }

    #[test]
    fn same_fingerprint_updates_instead_of_duplicating() {
        let mut book = MachineBook::default();
        let first = book
            .upsert_machine("M1".into(), "Studio", "192.168.0.9", 8484, FP, 1.0)
            .unwrap();
        let again = book
            .upsert_machine(
                "M2".into(),
                "Studio",
                "office.example.ts.net",
                8484,
                &FP.to_uppercase(),
                2.0,
            )
            .unwrap();
        assert_eq!(first, again);
        assert_eq!(book.machines.len(), 1);
        assert_eq!(book.machines[0].host, "office.example.ts.net");
        assert!(book.machines[0].fingerprint.starts_with("AB:CD"));
    }

    #[test]
    fn wake_address_round_trips_and_old_files_still_load() {
        let mut book = MachineBook::default();
        let id = book
            .upsert_machine("M1".into(), "Studio", "192.168.0.9", 8484, FP, 1.0)
            .unwrap();
        let plain = book.to_json();
        assert!(
            !plain.contains("wakeMacs"),
            "no key until an address is known"
        );
        assert!(
            MachineBook::from_json(plain.as_bytes()).machines[0]
                .wake_macs
                .is_empty()
        );

        assert!(book.set_wake_mac(&id, "00:1c:42:de:ad:01"));
        assert!(
            !book.set_wake_mac(&id, "00:1c:42:de:ad:01"),
            "same value is not a change"
        );
        let loaded = MachineBook::from_json(book.to_json().as_bytes());
        assert_eq!(loaded.machines[0].wake_macs, ["00:1c:42:de:ad:01"]);

        // 형식이 틀린 값은 읽지 않는다.
        let tampered = book.to_json().replace("00:1c:42:de:ad:01", "not-a-mac");
        assert!(
            MachineBook::from_json(tampered.as_bytes()).machines[0]
                .wake_macs
                .is_empty()
        );
        assert!(!book.set_wake_mac("missing", "00:1c:42:de:ad:01"));
    }

    #[test]
    fn bad_input_is_refused() {
        let mut book = MachineBook::default();
        assert_eq!(
            book.upsert_machine("M".into(), "", "-oProxy", 1, FP, 0.0),
            Err(BookError::InvalidHost)
        );
        assert_eq!(
            book.upsert_machine("M".into(), "", "host", 0, FP, 0.0),
            Err(BookError::InvalidPort)
        );
        assert_eq!(
            book.upsert_machine("M".into(), "", "host", 1, "AB:CD", 0.0),
            Err(BookError::InvalidFingerprint)
        );
        for target in ["-oProxyCommand=x", "a b", "a;b", "a`b", "", "$(x)"] {
            assert!(!valid_ssh_target(target), "{target}");
        }
        assert!(valid_ssh_target("dev-box"));
        assert!(valid_ssh_target("fd7a::1"));
        assert!(!valid_ssh_user("-l"));
        assert!(!valid_identity_file("key"));
        assert!(valid_identity_file("~/.ssh/id_ed25519"));
    }

    #[test]
    fn round_trips_and_drops_broken_entries() {
        let mut book = MachineBook::default();
        assert!(book.ensure_identity(counter()));
        assert!(!book.ensure_identity(counter()));
        assert_eq!(book.client_id.len(), 36);
        assert!(normalize_fingerprint(&book.client_fingerprint).is_some());
        book.upsert_machine("M1".into(), "Studio", "10.0.0.2", 9000, FP, 5.0)
            .unwrap();
        book.touch_machine("M1", 6.0);
        book.add_connection(SshConnection {
            id: "C1".into(),
            name: "Server".into(),
            target: "dev".into(),
            user: Some("me".into()),
            port: Some(2222),
            identity_file: Some("~/.ssh/id".into()),
            added_at: 1.0,
        })
        .unwrap();
        let back = MachineBook::from_json(book.to_json().as_bytes());
        assert_eq!(back, book);
        // 비밀은 파일에 없다.
        assert!(!book.to_json().to_lowercase().contains("token"));

        let junk = MachineBook::from_json(
            br#"{"machines":[{"id":"x","host":"a b","fingerprint":"zz"},{"id":"y"}],
                "connections":[{"id":"c","target":"-oProxyCommand=sh"}]}"#,
        );
        assert!(junk.machines.is_empty());
        assert!(junk.connections.is_empty());
        assert_eq!(MachineBook::from_json(b"nope"), MachineBook::default());
    }

    fn server() -> SshConnection {
        SshConnection {
            id: "C1".into(),
            name: "Server".into(),
            target: "dev".into(),
            user: None,
            port: None,
            identity_file: None,
            added_at: 1.0,
        }
    }

    /// 예전 판이 남긴 connections[].folders·sessions 는 읽기를 깨지 않고(모르는 키 무시), 다시 쓸 때는 빠진다.
    #[test]
    fn stale_folder_and_session_keys_are_ignored_and_not_written() {
        let old = MachineBook::from_json(
            br#"{"connections":[{"id":"C1","name":"Server","target":"dev","addedAt":1,
                "folders":["/srv/app"],"sessions":[{"id":"t1","folder":"/srv/app"}]}]}"#,
        );
        assert_eq!(old.connections, vec![server()]);
        let written = old.to_json();
        assert!(!written.contains("folders") && !written.contains("sessions"));
        assert_eq!(MachineBook::from_json(written.as_bytes()), old);

        // 편집은 같은 자리·같은 id 로 바뀐다.
        let mut book = old;
        let mut edited = server();
        edited.name = "Renamed".into();
        book.replace_connection(edited).unwrap();
        assert_eq!(book.connections[0].name, "Renamed");
        assert_eq!(book.connections.len(), 1);
    }
}
