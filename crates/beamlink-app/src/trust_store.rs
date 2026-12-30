//! 신뢰 기기 저장(Swift `TrustStore`). `trusted_devices.json` 의 쓰기 소유자다.
//! Host CLI 는 같은 파일을 읽기만 한다(`beamlink_host::TrustedDeviceStore`).
//!
//! 쓰기 형식은 Swift `JSONEncoder(.iso8601, [.prettyPrinted, .sortedKeys])` 와 바이트까지 같다 —
//! 2026-12-02 swiftc 로 뽑은 골든(테스트의 `SWIFT_GOLDEN`)으로 확인했다: 들여쓰기 2칸,
//! `"key" : value`, `/` 는 `\/`, 제어문자는 `\b \f \n \r \t` 또는 소문자 `\u00xx`, 그 밖(비 ASCII,
//! U+007F, U+2028)은 그대로, 날짜는 초 단위 UTC(`Z`, 소수 초는 버림), 빈 배열은 `[\n\n  ]`,
//! 끝 줄바꿈 없음. `lastConnectedAt` 은 늘 쓰고(없으면 null), `tokenHash` 는 있을 때만 쓴다.

use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use beamlink_protocol::{Json, parse_json};

pub const LEGACY_DEFAULTS_KEY: &str = "beamlink.trustedDevices";

/// 파일 항목 하나. 날짜는 읽은 문자열 그대로 두고, 쓸 때 [`normalized_date`] 로 Swift 형식에 맞춘다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredDevice {
    pub id: String,
    pub name: String,
    pub fingerprint: String,
    pub blocked: bool,
    pub added_at: String,
    pub last_connected_at: Option<String>,
    pub token_hash: Option<String>,
    /// 기기 종류(선택). `"mac"` = 워크스페이스에 접근한 Mac 클라이언트. 없으면 폰(옛 파일).
    pub kind: Option<String>,
}

/// [`StoredDevice::kind`] 의 Mac 클라이언트 값.
pub const DEVICE_KIND_MAC: &str = "mac";

#[derive(Debug)]
pub struct TrustStore {
    path: PathBuf,
    devices: Vec<StoredDevice>,
    /// 파일은 있는데 통째로 읽지 못했다. 다음 저장 전에 옆으로 옮겨 보존한다.
    unreadable: bool,
}

impl TrustStore {
    /*
     * 신뢰 기기 파일 읽기
     *
     * 변경 전 정책 - Swift 는 엄격하게 디코드해 항목 하나만 깨져도 목록 전체를 비웠고, 그 뒤 아무
     *   변경이 일어나면 빈 목록을 저장해 모든 기기가 사라졌다.
     * 변경 후 정책 - 항목 단위로 읽어 모양이 다른 항목만 건너뛴다. 파일 전체를 못 읽으면 빈 목록으로
     *   시작하되, 첫 저장 전에 원본을 `trusted_devices.json.unreadable-<초>` 로 옮겨 보존한다.
     * 변경 이유 - 이 결함은 외부 계약이 아니고, 페어링 정보 유실은 재페어링을 강요한다.
     * 영향 범위 - 손상된 파일에서만 다르다. 정상 파일의 읽기 결과는 Swift 와 같다.
     */
    pub fn load(path: PathBuf, legacy: impl FnOnce() -> Option<Vec<u8>>) -> (Self, bool) {
        let mut store = Self {
            path,
            devices: Vec::new(),
            unreadable: false,
        };
        let mut migrated = false;
        match std::fs::read(&store.path) {
            Ok(bytes) => match parse_devices(&bytes) {
                Some(devices) => store.devices = devices,
                None => store.unreadable = true,
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if let Some(devices) = legacy().and_then(|data| migrate_legacy(&data)) {
                    store.devices = devices;
                    store.sort();
                    migrated = store.save().is_ok();
                }
            }
            Err(_) => store.unreadable = true,
        }
        store.sort();
        (store, migrated)
    }

    pub fn default_path() -> Option<PathBuf> {
        beamlink_host::TrustedDeviceStore::default_path()
    }

    pub fn devices(&self) -> &[StoredDevice] {
        &self.devices
    }

    /*
     * 페어링 승인 기록
     *
     * 변경 전 정책 - 같은 id 또는 (빈 값이 아닌) 같은 지문 항목을 모두 지우고 새 항목을 넣었다. 다시 페어링한
     *   기기는 처음 등록한 날짜(addedAt)와 종류(kind: Mac 클라이언트·웹)를 잃었다.
     * 변경 후 정책 - 같은 기기(id 가 같거나, 빈 값이 아닌 지문이 같은 항목)가 있으면 첫 항목을 제자리에서 갱신한다:
     *   id·이름·지문(새 값이 있을 때)·토큰 해시·마지막 연결 시각만 바꾸고 addedAt·kind·blocked 는 지킨다. 같은
     *   기기의 나머지 중복 항목은 지운다. 없으면 새로 넣는다.
     * 변경 이유 - 다시 페어링해도 기기 기록이 덮어써져 정보가 사라지지 않게.
     * 영향 범위 - 승인 결과 저장만. 파일 형식·정렬·Host 의 읽기는 그대로. 차단된 기기는 Host 가 승인 전에
     *   거절하므로 이 경로로 오지 않는다(오더라도 차단은 풀지 않는다).
     */
    pub fn add_paired_device(
        &mut self,
        id: &str,
        name: &str,
        fingerprint: &str,
        token_hash: &str,
    ) -> std::io::Result<()> {
        let name = name.trim();
        if id.is_empty() || token_hash.is_empty() {
            return Ok(());
        }
        let same = |d: &StoredDevice| {
            d.id == id || (!fingerprint.is_empty() && d.fingerprint == fingerprint)
        };
        let now = iso8601(now_seconds());
        let name = if name.is_empty() { "Phone" } else { name }.to_string();
        match self.devices.iter().position(same) {
            Some(at) => {
                let mut device = self.devices.remove(at);
                self.devices.retain(|d| !same(d));
                device.id = id.to_string();
                device.name = name;
                if !fingerprint.is_empty() {
                    device.fingerprint = fingerprint.to_string();
                }
                device.token_hash = Some(token_hash.to_string());
                device.last_connected_at = Some(now);
                self.devices.push(device);
            }
            None => self.devices.push(StoredDevice {
                id: id.to_string(),
                name,
                fingerprint: fingerprint.to_string(),
                blocked: false,
                added_at: now.clone(),
                last_connected_at: Some(now),
                token_hash: Some(token_hash.to_string()),
                kind: None,
            }),
        }
        self.sort();
        self.save()
    }

    /// 기기 종류를 기록한다. 없는 id 거나 이미 같은 값이면 쓰지 않고 false.
    pub fn set_kind(&mut self, id: &str, kind: &str) -> std::io::Result<bool> {
        let Some(device) = self.devices.iter_mut().find(|d| d.id == id) else {
            return Ok(false);
        };
        if device.kind.as_deref() == Some(kind) {
            return Ok(false);
        }
        device.kind = Some(kind.to_string());
        self.save().map(|()| true)
    }

    pub fn remove_device(&mut self, id: &str) -> std::io::Result<()> {
        self.devices.retain(|d| d.id != id);
        self.save()
    }

    /// 새 차단 상태. 없는 id 면 false(저장 안 함).
    pub fn toggle_blocked(&mut self, id: &str) -> std::io::Result<bool> {
        let Some(device) = self.devices.iter_mut().find(|d| d.id == id) else {
            return Ok(false);
        };
        device.blocked = !device.blocked;
        let blocked = device.blocked;
        self.save().map(|()| blocked)
    }

    pub fn record_connection(&mut self, id: &str) -> std::io::Result<()> {
        let Some(device) = self.devices.iter_mut().find(|d| d.id == id) else {
            return Ok(());
        };
        device.last_connected_at = Some(iso8601(now_seconds()));
        self.sort();
        self.save()
    }

    pub fn clear_all(&mut self) -> std::io::Result<()> {
        self.devices.clear();
        self.save()
    }

    /// 마지막 접속 내림차순, 없거나 못 읽는 날짜는 가장 오래된 것으로.
    fn sort(&mut self) {
        self.devices.sort_by_key(|d| {
            std::cmp::Reverse(
                d.last_connected_at
                    .as_deref()
                    .and_then(parse_iso8601)
                    .unwrap_or(i64::MIN),
            )
        });
    }

    /// 폴더 0700(새로 만들 때만), 같은 폴더 임시 파일에 쓴 뒤 rename, 0600.
    fn save(&mut self) -> std::io::Result<()> {
        let dir = self.path.parent().unwrap_or(Path::new("."));
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        if self.unreadable {
            let kept = self
                .path
                .with_extension(format!("json.unreadable-{}", now_seconds()));
            std::fs::rename(&self.path, kept)?;
            self.unreadable = false;
        }
        let tmp = dir.join(format!(".trusted_devices.json.{}.tmp", std::process::id()));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(encode(&self.devices).as_bytes())?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, &self.path)?;
        std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(0o600))
    }
}

/// 앱 전체가 공유하는 저장소(gpui Global). 바꾼 뒤에는 [`sync_host_state`] 로 화면 목록을 맞춘다.
pub struct Trusted(pub TrustStore);

impl gpui::Global for Trusted {}

/// 시작 때 한 번(Swift HostController 가 TrustStore 를 만드는 시점). 이관했으면 옛 키를 지운다.
pub fn init(cx: &mut gpui::App) {
    let Some(path) = TrustStore::default_path() else {
        return;
    };
    let store = load_with_defaults(path, &crate::macos::UserDefaults::standard());
    cx.set_global(Trusted(store));
    sync_host_state(cx);
}

/// 파일을 읽고, 파일이 없으면 옛 UserDefaults 키를 이관한 뒤 그 키를 지운다. defaults 를 받는
/// 것은 상태 왕복 하네스가 시험 전용 도메인을 넣기 위해서다(앱은 늘 standard).
pub fn load_with_defaults(path: PathBuf, defaults: &crate::macos::UserDefaults) -> TrustStore {
    let (store, migrated) = TrustStore::load(path, || defaults.data(LEGACY_DEFAULTS_KEY));
    if migrated {
        defaults.remove(LEGACY_DEFAULTS_KEY);
    }
    store
}

/// 제거(저장소 부분). 연결 중이던 기기면 연결 표시를 지운다.
pub fn remove(cx: &mut gpui::App, id: &str) {
    if !cx.has_global::<Trusted>() {
        return;
    }
    let name = cx
        .global::<Trusted>()
        .0
        .devices()
        .iter()
        .find(|d| d.id == id)
        .map(|d| d.name.clone())
        .unwrap_or_default();
    if let Err(error) = cx.global_mut::<Trusted>().0.remove_device(id) {
        eprintln!("[TrustStore] Failed to save devices: {error}");
    }
    // 지운 폰은 더 받지 않는다 — 다음 페어링에서 다시 등록한다.
    crate::push_alerts::forget(cx, id);
    // 청취 중이면 CLI 가 그 기기의 현재 연결을 끊는다.
    crate::host_controller::send_command(
        cx,
        &[
            (
                "command",
                crate::host_controller::CommandValue::Text("revokeDevice"),
            ),
            ("deviceId", crate::host_controller::CommandValue::Text(id)),
            (
                "reason",
                crate::host_controller::CommandValue::Text("device_revoked"),
            ),
        ],
    );
    let state = cx.global_mut::<crate::host_state::HostState>();
    if state.connected_device_id.as_deref() == Some(id) {
        state.connected_device_id = None;
    }
    sync_host_state(cx);
    crate::app_log::add(
        cx,
        crate::host_state::LogLevel::Info,
        format!("Removed {name}; it must pair again to connect"),
    );
    cx.refresh_windows();
}

fn with_store(cx: &mut gpui::App, f: impl FnOnce(&mut TrustStore) -> std::io::Result<()>) {
    if !cx.has_global::<Trusted>() {
        return;
    }
    if let Err(error) = f(&mut cx.global_mut::<Trusted>().0) {
        eprintln!("[TrustStore] Failed to save devices: {error}");
    }
    sync_host_state(cx);
}

/// 승인 결과 저장.
pub fn add_paired(cx: &mut gpui::App, id: &str, name: &str, fingerprint: &str, token_hash: &str) {
    with_store(cx, |s| {
        s.add_paired_device(id, name, fingerprint, token_hash)
    });
}

/// 브라우저 화면 보기가 이 Mac 의 Host 에 붙을 때 쓰는 항목(웹 접속의 확장). 기기 목록에는 보이지 않는다.
pub const WEB_SCREEN_DEVICE_ID: &str = "beamlink-web-screen";
pub const DEVICE_KIND_WEB: &str = "web";
/// 그 항목의 지문 자리 표식. Host 는 지문이 빈 항목을 읽지 않으므로 비울 수 없고, 실제 기기 지문(hex)과 겹치지 않는 값이다.
pub const WEB_SCREEN_FINGERPRINT: &str = "BEAMLINK-WEB-SCREEN";

/*
 * 브라우저 화면 보기 토큰
 *
 * 변경 전 정책 - 신뢰 저장소에는 페어링을 승인한 폰·Mac 만 있었다.
 * 변경 후 정책 - 웹 접속이 이 Mac 의 Host 에 화면 연결로 붙을 수 있게, 앱이 시작할 때마다 새 토큰을 만들어 그 해시를
 *   `beamlink-web-screen`(종류 web) 항목으로 넣는다(앞 토큰은 바로 무효). 이 항목은 기기 목록·승인 기기 수에서 뺀다.
 * 변경 이유 - 승인된 브라우저가 Tailscale HTTPS 로 Mac 화면을 보게 한다(사용자 요청 2026-12-14). 같은 Mac 의
 *   앱만 토큰을 알고, Host 가 사설망·loopback 접속만 받으므로 밖에서 쓸 수 없다.
 * 영향 범위 - trusted_devices.json 에 항목 하나. 인증서를 바꾸면(전체 삭제) 다음 시작 때 다시 생긴다.
 */
pub fn register_web_screen(cx: &mut gpui::App, token_hash: &str) {
    with_store(cx, |s| {
        s.add_paired_device(
            WEB_SCREEN_DEVICE_ID,
            "Browser screen (this Mac)",
            WEB_SCREEN_FINGERPRINT,
            token_hash,
        )?;
        s.set_kind(WEB_SCREEN_DEVICE_ID, DEVICE_KIND_WEB)
            .map(|_| ())
    });
}

/// 인증서 교체: 모든 기기 등록 삭제(전부 재페어링).
pub fn clear_all(cx: &mut gpui::App) {
    with_store(cx, TrustStore::clear_all);
}

/// 차단 토글. 차단으로 바뀌었을 때만 청취 중인 CLI 에 알린다(해제는 CLI 가 연결마다
/// 파일을 다시 읽어 반영한다).
pub fn toggle_blocked(cx: &mut gpui::App, id: &str) {
    if !cx.has_global::<Trusted>() {
        return;
    }
    let store = &mut cx.global_mut::<Trusted>().0;
    let name = store
        .devices()
        .iter()
        .find(|d| d.id == id)
        .map(|d| d.name.clone())
        .unwrap_or_default();
    let blocked = store.toggle_blocked(id).unwrap_or_else(|error| {
        eprintln!("[TrustStore] Failed to save devices: {error}");
        false
    });
    sync_host_state(cx);
    if blocked {
        crate::host_controller::send_command(
            cx,
            &[
                (
                    "command",
                    crate::host_controller::CommandValue::Text("revokeDevice"),
                ),
                ("deviceId", crate::host_controller::CommandValue::Text(id)),
                (
                    "reason",
                    crate::host_controller::CommandValue::Text("device_blocked"),
                ),
            ],
        );
    }
    crate::app_log::add(
        cx,
        crate::host_state::LogLevel::Info,
        if blocked {
            format!("Blocked {name}")
        } else {
            format!("Unblocked {name}")
        },
    );
    cx.refresh_windows();
}

/// 인증 성공 시 마지막 접속 갱신.
pub fn record_connection(cx: &mut gpui::App, id: &str) {
    with_store(cx, |s| s.record_connection(id));
}

/// Host 줄 `{"event":"beamlink_device_kind","deviceId":…,"kind":…}` → (id, kind). 아는 종류("mac")만.
pub fn device_kind_from_event(json: &Json) -> Option<(String, String)> {
    let id = json
        .get("deviceId")
        .and_then(Json::as_str)
        .filter(|id| !id.is_empty())?;
    let kind = json
        .get("kind")
        .and_then(Json::as_str)
        .filter(|k| *k == DEVICE_KIND_MAC)?;
    Some((id.to_string(), kind.to_string()))
}

/// Host 줄 `beamlink_device_kind`(B5). 값이 바뀌었을 때만 저장하고 목록을 다시 그린다.
pub fn record_kind(cx: &mut gpui::App, id: &str, kind: &str) {
    if !cx.has_global::<Trusted>() {
        return;
    }
    match cx.global_mut::<Trusted>().0.set_kind(id, kind) {
        Ok(true) => {
            sync_host_state(cx);
            cx.refresh_windows();
        }
        Ok(false) => {}
        Err(error) => eprintln!("[TrustStore] Failed to save devices: {error}"),
    }
}

/// Devices 페이지가 읽는 `HostState.devices` 를 저장소 순서 그대로 다시 채운다.
pub fn sync_host_state(cx: &mut gpui::App) {
    let Some(trusted) = cx.try_global::<Trusted>() else {
        return;
    };
    let devices = trusted
        .0
        .devices()
        .iter()
        // 브라우저 화면 보기 전용 항목은 사람이 관리하는 기기가 아니다.
        .filter(|d| d.kind.as_deref() != Some(DEVICE_KIND_WEB))
        .map(|d| crate::host_state::TrustedDevice {
            id: d.id.clone(),
            name: d.name.clone(),
            blocked: d.blocked,
            is_mac: d.kind.as_deref() == Some(DEVICE_KIND_MAC),
            last_connected: d
                .last_connected_at
                .as_deref()
                .and_then(parse_iso8601)
                .and_then(|s| u64::try_from(s).ok())
                .map(|s| UNIX_EPOCH + std::time::Duration::from_secs(s)),
        })
        .collect();
    cx.global_mut::<crate::host_state::HostState>().devices = devices;
}

/// 항목 단위 관용 읽기. 루트가 `{"devices":[…]}` 가 아니면 None.
fn parse_devices(bytes: &[u8]) -> Option<Vec<StoredDevice>> {
    let root = parse_json(bytes).ok()?;
    let Some(Json::Array(entries)) = root.get("devices") else {
        return None;
    };
    Some(entries.iter().filter_map(device_from_entry).collect())
}

fn device_from_entry(entry: &Json) -> Option<StoredDevice> {
    let text = |key| entry.get(key).and_then(Json::as_str).map(str::to_string);
    Some(StoredDevice {
        id: text("id")?,
        name: text("name")?,
        fingerprint: text("fingerprint")?,
        blocked: matches!(entry.get("blocked"), Some(Json::Bool(true))),
        added_at: text("addedAt")?,
        last_connected_at: text("lastConnectedAt"),
        token_hash: text("tokenHash"),
        kind: text("kind"),
    })
}

/// Swift `JSONDecoder` 기본값으로 쓴 옛 UserDefaults 배열(날짜 = 2001 기준 초). 하나라도
/// 모양이 다르면 Swift 처럼 통째로 이관하지 않는다. 새 항목은 토큰이 없어 재페어링이 필요하다.
fn migrate_legacy(data: &[u8]) -> Option<Vec<StoredDevice>> {
    const SECONDS_1970_TO_2001: f64 = 978_307_200.0;
    let Ok(Json::Array(entries)) = parse_json(data) else {
        return None;
    };
    let mut random = beamlink_host::SystemRandom;
    let devices = entries
        .iter()
        .map(|entry| {
            let name = entry.get("deviceName")?.as_str()?;
            let fingerprint = entry.get("fingerprint")?.as_str()?;
            let seconds = entry.get("lastConnectedAt")?.double()? + SECONDS_1970_TO_2001;
            let Json::Bool(blocked) = entry.get("isBlocked")? else {
                return None;
            };
            let date = iso8601(seconds.floor() as i64);
            Some(StoredDevice {
                id: beamlink_host::random_uuid(&mut random)
                    .to_string()
                    .to_uppercase(),
                name: name.to_string(),
                fingerprint: fingerprint.to_string(),
                blocked: *blocked,
                added_at: date.clone(),
                last_connected_at: Some(date),
                token_hash: None,
                kind: None,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    (!devices.is_empty()).then_some(devices)
}

/*
 * 신뢰 파일 쓰기
 *
 * 변경 전 정책 - 항목 키는 addedAt·blocked·fingerprint·id·lastConnectedAt·name·tokenHash 뿐이었다.
 * 변경 후 정책 - 선택 키 `kind`(예: "mac")를 값이 있을 때만 sortedKeys 순서(id 와 lastConnectedAt 사이)로 쓴다.
 * 변경 이유 - 워크스페이스에 접근한 Mac 클라이언트를 기기 목록에서 폰과 구분하기 위해(B5).
 * 영향 범위 - kind 가 기록된 항목만 바이트가 달라진다. kind 없는 파일은 Swift 골든과 바이트 그대로. Swift 판은
 *   모르는 키를 무시하고 읽으며(Codable 기본), Swift 판이 다시 저장하면 kind 만 빠진다(다음 워크스페이스 접속 때 다시 기록).
 */
pub fn encode(devices: &[StoredDevice]) -> String {
    if devices.is_empty() {
        return "{\n  \"devices\" : [\n\n  ]\n}".to_string();
    }
    let items: Vec<String> = devices
        .iter()
        .map(|d| {
            // sortedKeys: addedAt, blocked, fingerprint, id, kind, lastConnectedAt, name, tokenHash
            let mut fields = vec![
                ("addedAt", quoted(&normalized_date(&d.added_at))),
                ("blocked", d.blocked.to_string()),
                ("fingerprint", quoted(&d.fingerprint)),
                ("id", quoted(&d.id)),
            ];
            if let Some(kind) = &d.kind {
                fields.push(("kind", quoted(kind)));
            }
            fields.extend([
                (
                    "lastConnectedAt",
                    d.last_connected_at
                        .as_deref()
                        .map_or("null".to_string(), |v| quoted(&normalized_date(v))),
                ),
                ("name", quoted(&d.name)),
            ]);
            if let Some(hash) = &d.token_hash {
                fields.push(("tokenHash", quoted(hash)));
            }
            let body: Vec<String> = fields
                .iter()
                .map(|(k, v)| format!("      \"{k}\" : {v}"))
                .collect();
            format!("    {{\n{}\n    }}", body.join(",\n"))
        })
        .collect();
    format!("{{\n  \"devices\" : [\n{}\n  ]\n}}", items.join(",\n"))
}

/// Foundation JSON 문자열 표기(Host stdin 명령 줄도 같은 규칙으로 쓴다).
pub(crate) fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '/' => out.push_str("\\/"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// 읽을 수 있는 날짜는 Swift `.iso8601` 출력 형태(초 단위 UTC)로, 못 읽으면 원문 그대로.
fn normalized_date(text: &str) -> String {
    parse_iso8601(text).map_or_else(|| text.to_string(), iso8601)
}

fn now_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// `YYYY-MM-DDTHH:MM:SS[.f…](Z|±HH:MM)` → 유닉스 초(소수 버림). Swift `ISO8601DateFormatter`
/// `.withInternetDateTime`(소수 초 있음/없음)이 받는 형태.
pub fn parse_iso8601(text: &str) -> Option<i64> {
    let b = text.as_bytes();
    let num = |range: std::ops::Range<usize>| -> Option<i64> {
        let part = b.get(range)?;
        part.iter().all(u8::is_ascii_digit).then(|| {
            part.iter()
                .fold(0i64, |acc, d| acc * 10 + i64::from(d - b'0'))
        })
    };
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let (year, month, day) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (hour, minute, second) = (num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    let mut rest = &b[19..];
    if rest.first() == Some(&b'.') {
        let digits = rest[1..].iter().take_while(|c| c.is_ascii_digit()).count();
        if digits == 0 {
            return None;
        }
        rest = &rest[1 + digits..];
    }
    let offset = match rest {
        b"Z" => 0,
        [sign @ (b'+' | b'-'), h1, h2, b':', m1, m2] => {
            let hm = [*h1, *h2, *m1, *m2];
            if !hm.iter().all(u8::is_ascii_digit) {
                return None;
            }
            let v = |i: usize| i64::from(hm[i] - b'0');
            let minutes = (v(0) * 10 + v(1)) * 60 + v(2) * 10 + v(3);
            if *sign == b'+' {
                minutes * 60
            } else {
                -minutes * 60
            }
        }
        _ => return None,
    };
    Some(days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second - offset)
}

/// 유닉스 초 → `YYYY-MM-DDTHH:MM:SSZ`.
pub fn iso8601(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    let rem = seconds.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

// Howard Hinnant 의 civil 날짜 알고리즘(그레고리력, 1970-01-01 = 0일).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (
        if m <= 2 {
            yoe + era * 400 + 1
        } else {
            yoe + era * 400
        },
        m,
        d,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-02 swiftc 로 TrustStore.save 와 같은 인코더 설정에서 뽑은 출력(/tmp/bl-trust/golden.swift).
    const SWIFT_GOLDEN: &str = "{\n  \"devices\" : [\n    {\n      \"addedAt\" : \"2023-11-14T22:13:20Z\",\n      \"blocked\" : false,\n      \"fingerprint\" : \"AB:CD\",\n      \"id\" : \"a\\/b\",\n      \"lastConnectedAt\" : \"2025-12-02T10:06:40Z\",\n      \"name\" : \"Pixel \\\"8\\\" 한글 é\\t\",\n      \"tokenHash\" : \"00ff\"\n    },\n    {\n      \"addedAt\" : \"2023-11-14T22:13:20Z\",\n      \"blocked\" : true,\n      \"fingerprint\" : \"EF\",\n      \"id\" : \"\",\n      \"lastConnectedAt\" : null,\n      \"name\" : \"Phone\"\n    }\n  ]\n}";

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bl-trust-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn encodes_like_swift_and_round_trips() {
        let devices = parse_devices(SWIFT_GOLDEN.as_bytes()).unwrap();
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[0].name, "Pixel \"8\" 한글 é\t");
        assert_eq!(encode(&devices), SWIFT_GOLDEN);
    }

    #[test]
    fn empty_list_and_escapes_match_foundation() {
        assert_eq!(encode(&[]), "{\n  \"devices\" : [\n\n  ]\n}");
        // swiftc 실측: \u{1}·\u{1f} 는 소문자 \u00xx, \b \f \n \r 는 짧은 형태, U+007F·U+2028 은 그대로.
        assert_eq!(
            quoted("a\u{1}b\u{1f}c\\d\u{2028}e\u{7f}f\u{8}g\u{c}h\ni\rj😀"),
            "\"a\\u0001b\\u001fc\\\\d\u{2028}e\u{7f}f\\bg\\fh\\ni\\rj😀\""
        );
    }

    #[test]
    fn dates_normalize_to_whole_seconds_utc() {
        assert_eq!(
            normalized_date("2025-12-02T10:06:40.750Z"),
            "2025-12-02T10:06:40Z"
        );
        assert_eq!(
            normalized_date("2025-12-02T19:06:40+09:00"),
            "2025-12-02T10:06:40Z"
        );
        assert_eq!(normalized_date("nonsense"), "nonsense");
        assert_eq!(iso8601(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(parse_iso8601("2000-02-29T00:00:00Z"), Some(951_782_400));
    }

    #[test]
    fn pairing_replaces_same_phone_and_sorts_newest_first() {
        let dir = temp_dir("pair");
        let path = dir.join("trusted_devices.json");
        let (mut store, _) = TrustStore::load(path.clone(), || None);
        store.add_paired_device("P1", "  ", "AA", "h1").unwrap();
        store.add_paired_device("P2", "Two", "BB", "h2").unwrap();
        store.add_paired_device("P3", "Again", "AA", "h3").unwrap();
        store.add_paired_device("", "x", "CC", "h").unwrap();
        let ids: Vec<_> = store.devices().iter().map(|d| d.id.as_str()).collect();
        assert_eq!(ids.len(), 2);
        assert!(ids.contains(&"P3") && ids.contains(&"P2"));
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let dir_mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        // Host 가 같은 파일을 읽어 같은 기기를 본다.
        let host = beamlink_host::TrustedDeviceStore::load(&path);
        assert_eq!(host.devices.len(), 2);
        assert!(host.is_trusted("AA"));
        assert!(store.toggle_blocked("P3").unwrap());
        assert!(beamlink_host::TrustedDeviceStore::load(&path).is_blocked("AA"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 다시 페어링한 기기는 지우고 새로 넣지 않고 제자리 갱신한다: 처음 등록일·종류·차단은 남고 이름·토큰·연결
    /// 시각만 바뀐다. 같은 기기의 중복 항목은 하나로 합쳐진다.
    #[test]
    fn repairing_keeps_the_record_and_updates_only_the_pairing_fields() {
        let dir = temp_dir("repair");
        let path = dir.join("trusted_devices.json");
        let (mut store, _) = TrustStore::load(path.clone(), || None);
        store.add_paired_device("M1", "Studio", "AA", "h1").unwrap();
        assert!(store.set_kind("M1", DEVICE_KIND_MAC).unwrap());
        store.devices[0].added_at = "2026-01-02T03:04:05Z".into();
        store.devices.push(StoredDevice {
            id: "OLD".into(),
            name: "Stale".into(),
            fingerprint: "AA".into(),
            blocked: false,
            added_at: "2026-01-01T00:00:00Z".into(),
            last_connected_at: None,
            token_hash: Some("h0".into()),
            kind: None,
        });
        store
            .add_paired_device("M1", "Studio 2", "AA", "h2")
            .unwrap();
        assert_eq!(store.devices().len(), 1, "같은 기기 중복은 하나로");
        let device = &store.devices()[0];
        assert_eq!(device.id, "M1");
        assert_eq!(device.name, "Studio 2");
        assert_eq!(
            device.added_at, "2026-01-02T03:04:05Z",
            "처음 등록일은 지킨다"
        );
        assert_eq!(
            device.kind.as_deref(),
            Some(DEVICE_KIND_MAC),
            "종류도 지킨다"
        );
        assert_eq!(device.token_hash.as_deref(), Some("h2"));
        // 지문이 빈 승인은 id 로만 찾고 저장된 지문을 지우지 않는다.
        store.add_paired_device("M1", "Studio 3", "", "h3").unwrap();
        assert_eq!(store.devices()[0].fingerprint, "AA");
        assert_eq!(store.devices()[0].token_hash.as_deref(), Some("h3"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// B5: 옛 파일(kind 없음)은 폰으로 읽고 바이트 그대로 다시 쓴다. kind 는 sortedKeys 자리에 쓰이고 왕복·저장 뒤에도
    /// 남으며, 같은 값은 다시 쓰지 않는다. Host 는 그 파일을 그대로 읽는다.
    #[test]
    fn device_kind_round_trips_and_old_files_stay_phones() {
        let mut devices = parse_devices(SWIFT_GOLDEN.as_bytes()).unwrap();
        assert!(devices.iter().all(|d| d.kind.is_none()));
        devices[1].kind = Some(DEVICE_KIND_MAC.into());
        let text = encode(&devices);
        assert!(text.contains(
            "\"id\" : \"\",\n      \"kind\" : \"mac\",\n      \"lastConnectedAt\" : null"
        ));
        assert_eq!(parse_devices(text.as_bytes()).unwrap(), devices);

        let dir = temp_dir("kind");
        let path = dir.join("trusted_devices.json");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, SWIFT_GOLDEN).unwrap();
        let (mut store, _) = TrustStore::load(path.clone(), || None);
        assert!(store.set_kind("a/b", DEVICE_KIND_MAC).unwrap());
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        assert!(
            !store.set_kind("a/b", DEVICE_KIND_MAC).unwrap(),
            "same kind is not rewritten"
        );
        assert!(!store.set_kind("missing", DEVICE_KIND_MAC).unwrap());
        assert_eq!(
            std::fs::metadata(&path).unwrap().modified().unwrap(),
            modified
        );
        // 다른 변경으로 저장해도 kind 는 남는다.
        assert!(store.toggle_blocked("").is_ok());
        let (reloaded, _) = TrustStore::load(path.clone(), || None);
        let mac = reloaded.devices().iter().find(|d| d.id == "a/b").unwrap();
        assert_eq!(mac.kind.as_deref(), Some(DEVICE_KIND_MAC));
        assert_eq!(
            beamlink_host::TrustedDeviceStore::load(&path).devices.len(),
            2
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 화면 보기 항목: Host 가 읽어 그 토큰을 인정하고(지문이 비면 Host 가 항목을 버린다), 다시 등록하면 앞 토큰은
    /// 무효가 되며, 다른 기기는 그대로 남는다.
    #[test]
    fn web_screen_entry_is_read_by_the_host_and_replaced_on_rotation() {
        let dir = temp_dir("web-screen");
        let path = dir.join("trusted_devices.json");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, SWIFT_GOLDEN).unwrap();
        let (mut store, _) = TrustStore::load(path.clone(), || None);
        let first = beamlink_host::DeviceToken::from_random_bytes(&[1; 32]);
        let second = beamlink_host::DeviceToken::from_random_bytes(&[2; 32]);
        for issued in [&first, &second] {
            store
                .add_paired_device(
                    WEB_SCREEN_DEVICE_ID,
                    "Browser screen (this Mac)",
                    WEB_SCREEN_FINGERPRINT,
                    &issued.hash,
                )
                .unwrap();
            store
                .set_kind(WEB_SCREEN_DEVICE_ID, DEVICE_KIND_WEB)
                .unwrap();
        }
        let host = beamlink_host::TrustedDeviceStore::load(&path);
        assert_eq!(host.devices.len(), 3, "the two phones stay");
        assert_eq!(
            host.device_presenting(&second.token).map(|d| d.id.as_str()),
            Some(WEB_SCREEN_DEVICE_ID)
        );
        assert!(host.device_presenting(&first.token).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn device_kind_event_accepts_only_known_kinds() {
        let parse = |line: &str| device_kind_from_event(&parse_json(line.as_bytes()).unwrap());
        assert_eq!(
            parse(r#"{"event":"beamlink_device_kind","deviceId":"D","kind":"mac"}"#),
            Some(("D".into(), "mac".into()))
        );
        assert_eq!(
            parse(r#"{"event":"beamlink_device_kind","deviceId":"D","kind":"x"}"#),
            None
        );
        assert_eq!(
            parse(r#"{"event":"beamlink_device_kind","deviceId":"","kind":"mac"}"#),
            None
        );
        // Host 가 내는 줄 그대로 읽힌다.
        let line = beamlink_host::terminal::device_kind_line("D", "mac");
        assert_eq!(parse(&line), Some(("D".into(), "mac".into())));
    }

    #[test]
    fn sorts_by_last_connection_with_missing_last() {
        let mut devices = parse_devices(SWIFT_GOLDEN.as_bytes()).unwrap();
        devices.reverse();
        let mut store = TrustStore {
            path: PathBuf::new(),
            devices,
            unreadable: false,
        };
        store.sort();
        assert_eq!(store.devices()[0].id, "a/b");
    }

    #[test]
    fn unreadable_file_is_kept_aside_not_overwritten() {
        let dir = temp_dir("bad");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("trusted_devices.json");
        std::fs::write(&path, b"{not json").unwrap();
        let (mut store, _) = TrustStore::load(path.clone(), || None);
        assert!(store.devices().is_empty());
        store.add_paired_device("P1", "One", "AA", "h1").unwrap();
        let kept: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains("unreadable-"))
            .collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(std::fs::read(kept[0].path()).unwrap(), b"{not json");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// testTrustStorePersistsSharedJSONFile: 경로는 `~/Library/Application Support/BeamLink/
    /// trusted_devices.json`, 쓰기는 같은 폴더 임시 파일 → rename(CLI 가 반쯤 쓴 파일을 읽지 않게).
    /// testPairingApprovalFlow 의 `tokenHash` 저장, testConnectionLifecycleCleansUpLocalState 의
    /// `recordConnection`, 인증서 회전의 `clearAll` 도 파일로 단정한다.
    #[test]
    fn shared_file_path_atomic_writes_and_token_hash() {
        let home = std::env::home_dir().unwrap();
        assert_eq!(
            TrustStore::default_path().unwrap(),
            home.join("Library/Application Support/BeamLink/trusted_devices.json")
        );
        let dir = temp_dir("atomic");
        let path = dir.join("trusted_devices.json");
        let (mut store, _) = TrustStore::load(path.clone(), || None);
        store
            .add_paired_device("P1", "Pixel", "AA", "hash-1")
            .unwrap();
        let leftovers = |dir: &Path| -> Vec<String> {
            std::fs::read_dir(dir)
                .unwrap()
                .filter_map(Result::ok)
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|name| name != "trusted_devices.json")
                .collect()
        };
        assert!(leftovers(&dir).is_empty(), "임시 파일이 남으면 안 된다");
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(written.contains(r#""tokenHash" : "hash-1""#), "{written}");
        let host = beamlink_host::TrustedDeviceStore::load(&path);
        assert_eq!(host.devices.len(), 1);

        // 연결 기록: lastConnectedAt 을 지금으로 바꾼다(오래된 값으로 되돌려 놓고 확인).
        store.devices[0].last_connected_at = Some("2001-01-01T00:00:00Z".into());
        store.save().unwrap();
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("2001-01-01T00:00:00Z")
        );
        store.record_connection("P1").unwrap();
        let reloaded = std::fs::read_to_string(&path).unwrap();
        assert!(!reloaded.contains("2001-01-01T00:00:00Z"), "{reloaded}");
        assert!(leftovers(&dir).is_empty());

        // 인증서 회전: 모든 폰을 지운다.
        store.clear_all().unwrap();
        assert!(
            beamlink_host::TrustedDeviceStore::load(&path)
                .devices
                .is_empty()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn skips_only_malformed_entries() {
        let bytes = br#"{"devices":[{"id":"1","name":"A","fingerprint":"F","blocked":false,"addedAt":"2023-11-14T22:13:20Z","lastConnectedAt":null},{"name":3}]}"#;
        assert_eq!(parse_devices(bytes).unwrap().len(), 1);
    }

    #[test]
    fn migrates_legacy_defaults_once() {
        let dir = temp_dir("legacy");
        let path = dir.join("trusted_devices.json");
        let legacy = br#"[{"deviceName":"Old","fingerprint":"AB","lastConnectedAt":721692800.5,"isBlocked":true}]"#;
        let (store, migrated) = TrustStore::load(path.clone(), || Some(legacy.to_vec()));
        assert!(migrated);
        let device = &store.devices()[0];
        assert_eq!(
            device.last_connected_at.as_deref(),
            Some("2023-11-14T22:13:20Z")
        );
        assert!(device.blocked && device.token_hash.is_none());
        assert_eq!(device.id.len(), 36);
        assert!(path.exists());
        let (_, again) = TrustStore::load(path, || Some(legacy.to_vec()));
        assert!(!again);
        let bad = br#"[{"deviceName":"Old"}]"#;
        assert!(migrate_legacy(bad).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
