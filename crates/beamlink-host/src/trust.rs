//! 신뢰 기기 파일 읽기(Host 쪽) — Swift `TrustedDeviceStore.load`·
//! `FingerprintFormatter.normalized`·`PinVerifier.verify`.
//!
//! 파일 소유는 GUI 다. Host 는 **읽기만** 하고, 어떤 실패(파일 없음·JSON 아님·
//! 모양이 다름)든 빈 목록으로 본다. 쓰기 형식은 앱이 정한다.
//!
//! 관용 규칙(Swift `JSONSerialization` + `as?` 캐스트를 이번 세션에 swiftc 로
//! 직접 돌려 확인한 동작):
//! - 루트가 객체가 아니거나 `devices` 가 객체 배열이 아니면(원소 하나라도 객체가
//!   아니면) 빈 목록.
//! - `name`·`fingerprint` 가 문자열이 아니거나 비면 그 항목만 건너뛴다.
//! - `id`·`addedAt` 은 문자열이 아니면 `""`, `lastConnectedAt`·`tokenHash` 는
//!   문자열이 아니면 없음.
//! - `blocked` 는 `true`/`false` 또는 값이 정확히 0·1 인 숫자(`1.0` 포함)만
//!   Bool 로 읽고, 그 밖은 `false`.
//! - 중복 키는 첫 값, UTF-8 BOM 허용(프로토콜 JSON 리더와 같은 규칙).

use std::path::{Path, PathBuf};

use beamlink_protocol::{Json, parse_json};
use thiserror::Error;

use crate::token::{DeviceToken, constant_time_eq};

/// 신뢰 파일의 항목 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedDevice {
    pub id: String,
    pub name: String,
    pub fingerprint: String,
    pub blocked: bool,
    pub added_at: String,
    pub last_connected_at: Option<String>,
    /// 페어링 때 발급한 토큰의 SHA-256 hex. 토큰 도입 전 항목은 없음(그 기기는
    /// 더 이상 연결할 수 없다).
    pub token_hash: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrustedDeviceStore {
    pub devices: Vec<TrustedDevice>,
}

impl TrustedDeviceStore {
    pub const FILE_NAME: &'static str = "trusted_devices.json";

    /// `~/Library/Application Support/BeamLink/trusted_devices.json`.
    /// 홈 폴더를 모르면 `None`.
    pub fn default_path() -> Option<PathBuf> {
        let home = std::env::home_dir()?;
        Some(
            home.join("Library")
                .join("Application Support")
                .join("BeamLink")
                .join(Self::FILE_NAME),
        )
    }

    /// 파일을 읽는다. 실패는 전부 빈 목록. 쓰지 않는다.
    pub fn load(path: &Path) -> Self {
        match std::fs::read(path) {
            Ok(bytes) => Self::parse(&bytes),
            Err(_) => Self::default(),
        }
    }

    /// 이미 읽은 바이트를 같은 관용 규칙으로 해석한다.
    pub fn parse(bytes: &[u8]) -> Self {
        let Ok(root @ Json::Object(_)) = parse_json(bytes) else {
            return Self::default();
        };
        let Some(Json::Array(entries)) = root.get("devices") else {
            return Self::default();
        };
        if !entries.iter().all(|entry| matches!(entry, Json::Object(_))) {
            return Self::default();
        }
        let devices = entries.iter().filter_map(device_from_entry).collect();
        Self { devices }
    }

    /// 지문이 같은(정규화 비교) 첫 항목.
    pub fn device_matching_fingerprint(&self, fingerprint: &str) -> Option<&TrustedDevice> {
        let wanted = normalized_or_uppercased(fingerprint);
        self.devices
            .iter()
            .find(|device| normalized_or_uppercased(&device.fingerprint) == wanted)
    }

    /// `token` 을 발급받은 항목(차단된 것 포함 — 호출자가 "차단"과 "미페어링"을
    /// 구분한다). 해시는 길이가 같을 때만 상수 시간으로 비교한다.
    pub fn device_presenting(&self, token: &str) -> Option<&TrustedDevice> {
        let hash = DeviceToken::hash(token);
        self.devices.iter().find(|device| {
            device
                .token_hash
                .as_deref()
                .is_some_and(|stored| constant_time_eq(stored.as_bytes(), hash.as_bytes()))
        })
    }

    /// 지문이 있고 차단되지 않았다.
    pub fn is_trusted(&self, fingerprint: &str) -> bool {
        self.device_matching_fingerprint(fingerprint)
            .is_some_and(|device| !device.blocked)
    }

    pub fn is_blocked(&self, fingerprint: &str) -> bool {
        self.device_matching_fingerprint(fingerprint)
            .is_some_and(|device| device.blocked)
    }
}

fn device_from_entry(entry: &Json) -> Option<TrustedDevice> {
    let name = non_empty_string(entry.get("name"))?;
    let fingerprint = non_empty_string(entry.get("fingerprint"))?;
    Some(TrustedDevice {
        id: string(entry.get("id")).unwrap_or_default(),
        name,
        fingerprint,
        blocked: bridged_bool(entry.get("blocked")).unwrap_or(false),
        added_at: string(entry.get("addedAt")).unwrap_or_default(),
        last_connected_at: string(entry.get("lastConnectedAt")),
        token_hash: string(entry.get("tokenHash")),
    })
}

fn string(value: Option<&Json>) -> Option<String> {
    match value {
        Some(Json::String(text)) => Some(text.clone()),
        _ => None,
    }
}

fn non_empty_string(value: Option<&Json>) -> Option<String> {
    string(value).filter(|text| !text.is_empty())
}

/// `as? Bool`: JSON bool, 또는 값이 정확히 0·1 인 숫자.
fn bridged_bool(value: Option<&Json>) -> Option<bool> {
    match value? {
        Json::Bool(flag) => Some(*flag),
        number @ Json::Number(_) => match number.double()? {
            0.0 => Some(false),
            1.0 => Some(true),
            _ => None,
        },
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum FingerprintError {
    /// Swift `BeamLinkSecurityError.invalidFingerprint`.
    #[error("invalid fingerprint: {0}")]
    Invalid(String),
    /// Swift `BeamLinkSecurityError.pinMismatch` (코드 `PIN_MISMATCH`).
    #[error("PIN mismatch: expected {expected}, actual {actual}")]
    PinMismatch { expected: String, actual: String },
}

/// Swift `CharacterSet.whitespacesAndNewlines` 와 같은 집합. 이번 세션에 swiftc 로
/// U+0000~U+10FFFF 전 범위를 돌려 뽑은 26개다: Unicode White_Space(Rust
/// `char::is_whitespace`) 25개 + U+200B(zero-width space).
pub(crate) fn is_swift_whitespace(scalar: char) -> bool {
    scalar.is_whitespace() || scalar == '\u{200B}'
}

/// 구분자(`:`·`-`·공백)를 지우고 hex 를 대문자로. hex 가 아닌 글자가 있거나,
/// 비었거나, 홀수 길이면 오류.
pub fn normalized_fingerprint(value: &str) -> Result<String, FingerprintError> {
    let mut result = String::with_capacity(value.len());
    for scalar in value.chars() {
        if scalar == ':' || scalar == '-' || is_swift_whitespace(scalar) {
            continue;
        }
        if !scalar.is_ascii_hexdigit() {
            return Err(FingerprintError::Invalid(value.to_string()));
        }
        result.push(scalar.to_ascii_uppercase());
    }
    if result.is_empty() || !result.len().is_multiple_of(2) {
        return Err(FingerprintError::Invalid(value.to_string()));
    }
    Ok(result)
}

/// 신뢰 목록 비교용: 정규화가 실패하면 대문자 원문으로 비교한다.
fn normalized_or_uppercased(value: &str) -> String {
    normalized_fingerprint(value).unwrap_or_else(|_| value.to_uppercase())
}

/// `--expected-pin` 검증: 양쪽을 정규화해 같아야 한다.
pub fn verify_pin(expected: &str, actual: &str) -> Result<(), FingerprintError> {
    let expected = normalized_fingerprint(expected)?;
    let actual = normalized_fingerprint(actual)?;
    if expected != actual {
        return Err(FingerprintError::PinMismatch { expected, actual });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridged_bool_accepts_only_zero_and_one() {
        let store = TrustedDeviceStore::parse(
            br#"{"devices":[
                {"name":"a","fingerprint":"AA","blocked":1},
                {"name":"b","fingerprint":"BB","blocked":1.0},
                {"name":"c","fingerprint":"CC","blocked":2},
                {"name":"d","fingerprint":"DD","blocked":"true"},
                {"name":"e","fingerprint":"EE","blocked":0}
            ]}"#,
        );
        let blocked: Vec<bool> = store.devices.iter().map(|d| d.blocked).collect();
        assert_eq!(blocked, [true, true, false, false, false]);
    }

    #[test]
    fn one_non_object_entry_empties_the_list() {
        let store =
            TrustedDeviceStore::parse(br#"{"devices":[{"name":"a","fingerprint":"AA"},5]}"#);
        assert!(store.devices.is_empty());
        assert!(
            TrustedDeviceStore::parse(br#"[{"devices":[]}]"#)
                .devices
                .is_empty()
        );
    }

    #[test]
    fn duplicate_keys_keep_the_first_value_and_bom_is_accepted() {
        let store = TrustedDeviceStore::parse(
            "\u{FEFF}{\"devices\":[{\"name\":\"a\",\"name\":\"b\",\"fingerprint\":\"AA\",\"id\":5}],\"devices\":[]}"
                .as_bytes(),
        );
        assert_eq!(store.devices.len(), 1);
        assert_eq!(store.devices[0].name, "a");
        assert_eq!(store.devices[0].id, "");
    }

    /// B5: 앱이 더한 선택 키 `kind` 가 있어도 Host 는 그 항목을 그대로 읽는다(모르는 키 무시).
    #[test]
    fn device_kind_key_is_ignored_by_the_host() {
        let store = TrustedDeviceStore::parse(
            br#"{"devices":[{"id":"D","name":"m","fingerprint":"AA","kind":"mac","tokenHash":"h"}]}"#,
        );
        assert_eq!(store.devices.len(), 1);
        assert_eq!(store.devices[0].id, "D");
        assert_eq!(store.devices[0].token_hash.as_deref(), Some("h"));
    }

    #[test]
    fn invalid_fingerprints_fall_back_to_upper_case_comparison() {
        let store =
            TrustedDeviceStore::parse(br#"{"devices":[{"name":"a","fingerprint":"zz:1"}]}"#);
        assert!(store.is_trusted("ZZ:1"));
        assert!(!store.is_trusted("zz1"));
    }

    #[test]
    fn token_hash_of_other_length_never_matches() {
        let issued = DeviceToken::from_random_bytes(&[7; 32]);
        let json = format!(
            r#"{{"devices":[{{"name":"a","fingerprint":"AA","tokenHash":"{}0"}},{{"name":"b","fingerprint":"BB","tokenHash":"{}"}}]}}"#,
            issued.hash, issued.hash
        );
        let store = TrustedDeviceStore::parse(json.as_bytes());
        assert_eq!(
            store
                .device_presenting(&issued.token)
                .map(|d| d.name.as_str()),
            Some("b")
        );
    }

    /// swiftc 로 뽑은 `CharacterSet.whitespacesAndNewlines` 전체(26개)와 같다.
    #[test]
    fn whitespace_set_equals_the_measured_swift_set() {
        const SWIFT: [u32; 26] = [
            0x0009, 0x000A, 0x000B, 0x000C, 0x000D, 0x0020, 0x0085, 0x00A0, 0x1680, 0x2000, 0x2001,
            0x2002, 0x2003, 0x2004, 0x2005, 0x2006, 0x2007, 0x2008, 0x2009, 0x200A, 0x200B, 0x2028,
            0x2029, 0x202F, 0x205F, 0x3000,
        ];
        let measured: Vec<u32> = (0..=0x10FFFF)
            .filter_map(char::from_u32)
            .filter(|scalar| is_swift_whitespace(*scalar))
            .map(u32::from)
            .collect();
        assert_eq!(measured, SWIFT);
    }

    #[test]
    fn pin_verification_normalizes_both_sides() {
        assert!(verify_pin("aa:bb", "AA-BB").is_ok());
        assert!(matches!(
            verify_pin("aa:bb", "AA:BC"),
            Err(FingerprintError::PinMismatch { .. })
        ));
        assert!(matches!(
            verify_pin("aa:b", "AA:B"),
            Err(FingerprintError::Invalid(_))
        ));
    }
}
