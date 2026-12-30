//! `push.register`·`push.unregister` — Swift `TerminalHostTools.updatePushTarget` 와
//! `PushTargetStore`(`Sources/BeamLinkSecurity/PushTargetStore.swift`).
//!
//! 인증된(DEVICE_AUTH) 신뢰 기기의 푸시 중계 handle·32바이트 키를 `push_targets.json` 에 둔다.
//! 파일은 처음부터 0600 임시 파일로 쓰고 이름을 바꿔 통째로 교체한다. 내용 바이트는 Swift
//! `JSONSerialization`(`.prettyPrinted`·`.sortedKeys`) 출력과 같다(골든 `push_store`).

use std::fs::{DirBuilder, OpenOptions};
use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use beamlink_protocol::{Json, parse_json};

use super::{HostTools, decode_base64, encode_base64, lock, object, string_value};
use crate::terminal::bridge::HostToolError;
use crate::terminal::paths::tool_error;
use crate::token::{SystemRandom, random_uuid};
use crate::trust::TrustedDeviceStore;

/// 폰 한 대의 알림 수신 정보(Swift `PushTarget`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushTarget {
    /// 신뢰 기기 id.
    pub device_id: String,
    pub handle: String,
    /// 32바이트.
    pub key: Vec<u8>,
    pub updated_at: String,
}

/// `push_targets.json`(Swift `PushTargetStore`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PushTargetStore {
    pub targets: Vec<PushTarget>,
}

impl PushTargetStore {
    pub const FILE_NAME: &'static str = "push_targets.json";

    /// 없거나 깨진 파일은 빈 목록, 키가 틀린 항목은 건너뛴다.
    pub fn load(path: &Path) -> Self {
        std::fs::read(path)
            .map(|bytes| Self::parse(&bytes))
            .unwrap_or_default()
    }

    pub fn parse(bytes: &[u8]) -> Self {
        let Ok(root @ Json::Object(_)) = parse_json(bytes) else {
            return Self::default();
        };
        let Some(Json::Array(entries)) = root.get("targets") else {
            return Self::default();
        };
        // Swift `as? [[String: Any]]`: 원소 하나라도 객체가 아니면 전체가 빈 목록.
        if !entries.iter().all(|entry| matches!(entry, Json::Object(_))) {
            return Self::default();
        }
        let targets = entries
            .iter()
            .filter_map(|entry| {
                let text = |key: &str| entry.get(key).and_then(Json::as_str);
                let device_id = text("deviceId").filter(|value| !value.is_empty())?;
                let handle = text("handle").filter(|value| !value.is_empty())?;
                let key = decode_base64(text("key")?).filter(|key| key.len() == 32)?;
                Some(PushTarget {
                    device_id: device_id.to_string(),
                    handle: handle.to_string(),
                    key,
                    updated_at: text("updatedAt").unwrap_or("").to_string(),
                })
            })
            .collect();
        Self { targets }
    }

    pub fn target(&self, device_id: &str) -> Option<&PushTarget> {
        self.targets
            .iter()
            .find(|target| target.device_id == device_id)
    }

    pub fn upsert(&mut self, target: PushTarget) {
        self.targets
            .retain(|existing| existing.device_id != target.device_id);
        self.targets.push(target);
    }

    pub fn remove(&mut self, device_id: &str) -> bool {
        let before = self.targets.len();
        self.targets.retain(|target| target.device_id != device_id);
        self.targets.len() != before
    }

    /// 더 이상 페어링돼 있지 않은(또는 차단된) 폰을 뺀다.
    pub fn retain(&mut self, device_ids: &[String]) {
        self.targets
            .retain(|target| device_ids.contains(&target.device_id));
    }

    /// Swift `JSONSerialization.data(withJSONObject:options: [.prettyPrinted, .sortedKeys])`
    /// 의 바이트(키 이름순, 두 칸 들여쓰기, `" : "`, `/` 는 `\/`).
    pub fn encoded(&self) -> Vec<u8> {
        let entries: Vec<Json> = self
            .targets
            .iter()
            .map(|target| {
                object(vec![
                    ("deviceId", Json::String(target.device_id.clone())),
                    ("handle", Json::String(target.handle.clone())),
                    ("key", Json::String(encode_base64(&target.key))),
                    ("updatedAt", Json::String(target.updated_at.clone())),
                ])
            })
            .collect();
        let mut out = String::new();
        write_pretty(
            &object(vec![("targets", Json::Array(entries))]),
            0,
            &mut out,
        );
        out.into_bytes()
    }

    /// 0600 임시 파일 → fsync → rename. 폴더가 없으면 0700 으로 만든다.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let directory = path.parent().unwrap_or(Path::new("/"));
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(directory)?;
        let data = self.encoded();
        let temporary = directory.join(format!(
            ".{}.{}",
            Self::FILE_NAME,
            random_uuid(&mut SystemRandom).to_string().to_uppercase()
        ));
        let result = (|| {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&temporary)?;
            file.write_all(&data)?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&temporary, path)
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&temporary);
        }
        result
    }
}

/// Foundation pretty-print 의 문자열 이스케이프(`"`·`\`·`/`·제어 문자).
fn write_pretty_string(text: &str, out: &mut String) {
    out.push_str(&Json::String(text.to_string()).to_compact_string());
}

fn write_pretty(value: &Json, depth: usize, out: &mut String) {
    let indent = |depth: usize| "  ".repeat(depth);
    match value {
        Json::Object(fields) => {
            let mut sorted: Vec<&(String, Json)> = fields.iter().collect();
            sorted.sort_by(|a, b| a.0.cmp(&b.0));
            out.push_str("{\n");
            for (index, (key, value)) in sorted.into_iter().enumerate() {
                if index > 0 {
                    out.push_str(",\n");
                }
                out.push_str(&indent(depth + 1));
                write_pretty_string(key, out);
                out.push_str(" : ");
                write_pretty(value, depth + 1, out);
            }
            out.push('\n');
            out.push_str(&indent(depth));
            out.push('}');
        }
        Json::Array(items) => {
            out.push_str("[\n");
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push_str(",\n");
                }
                out.push_str(&indent(depth + 1));
                write_pretty(item, depth + 1, out);
            }
            out.push('\n');
            out.push_str(&indent(depth));
            out.push(']');
        }
        other => out.push_str(&other.to_compact_string()),
    }
}

/// Swift `ISO8601DateFormatter().string(from:)`(UTC, 초 단위, `Z`).
pub fn iso8601_utc(time: SystemTime) -> String {
    let seconds = match time.duration_since(UNIX_EPOCH) {
        Ok(since) => since.as_secs() as i64,
        Err(before) => {
            let back = before.duration();
            -(back.as_secs() as i64) - i64::from(back.subsec_nanos() > 0)
        }
    };
    let days = seconds.div_euclid(86_400);
    let of_day = seconds.rem_euclid(86_400);
    // 날짜 ← 1970-01-01 부터의 일수(그레고리력, proleptic).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        of_day / 3_600,
        of_day % 3_600 / 60,
        of_day % 60
    )
}

fn valid_handle(handle: &str) -> bool {
    (1..=4096).contains(&handle.chars().count())
        && handle
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/*
 * 폰 푸시 등록 받기(Swift `updatePushTarget` 그대로)
 *
 * 변경 전 정책 - Rust Host 는 `push.register`·`push.unregister` 에 TOOL_UNAVAILABLE 로 답했다.
 * 변경 후 정책 - 이 연결을 인증한(DEVICE_AUTH) 신뢰 기기의 항목으로 저장·삭제한다. 인증되지
 *   않았거나 차단·삭제된 기기는 NOT_PAIRED, 형식이 틀린 handle·key 는 INVALID_REQUEST. 저장할 때
 *   신뢰 목록에서 빠진 기기의 항목도 함께 지운다.
 * 변경 이유 - S1: 폰 앱이 꺼져 있어도 에이전트 알림을 받기 위한 등록 단계를 Rust Host 도 받는다.
 * 영향 범위 - 두 명령과 신뢰 파일 옆 `push_targets.json` 만.
 */
/*
 * 요청한 연결의 기기로 등록(Host 다중 연결)
 *
 * 변경 전 정책 - 기기 id 는 Host 의 "현재 인증 연결" 하나에서 읽었다.
 * 변경 후 정책 - 요청을 보낸 연결이 증명한 기기 id(`requester`)를 쓴다. 모르면(옛 단일 연결
 *   경로) 전처럼 현재 인증 연결의 id.
 * 변경 이유 - Host 가 여러 연결을 받으면 "현재 연결"은 요청한 기기가 아닐 수 있다.
 * 영향 범위 - 원격 연결이 둘 이상일 때의 `push.*`. 혼자 붙은 폰은 같은 id 다.
 */
pub(super) fn update_push_target(
    tools: &HostTools,
    register: bool,
    fields: &[(String, Json)],
    requester: Option<&str>,
) -> Result<Json, HostToolError> {
    let device_id = requester
        .map(str::to_string)
        .or_else(|| (tools.config.current_device_id)());
    let Some(device_id) = device_id else {
        return Err(tool_error(
            "NOT_PAIRED",
            "push registration needs a paired, authenticated phone",
        ));
    };
    let trust = TrustedDeviceStore::load(&tools.config.trust_store_path);
    let allowed: Vec<String> = trust
        .devices
        .iter()
        .filter(|device| !device.blocked && !device.id.is_empty())
        .map(|device| device.id.clone())
        .collect();
    if !allowed.contains(&device_id) {
        return Err(tool_error(
            "NOT_PAIRED",
            "this phone is not paired with this Mac",
        ));
    }
    let mut target = None;
    if register {
        let handle = string_value(fields, "handle")
            .filter(|handle| valid_handle(handle))
            .ok_or_else(|| tool_error("INVALID_REQUEST", "handle must be a base64url string"))?;
        let key = string_value(fields, "key")
            .and_then(decode_base64)
            .filter(|key| key.len() == 32)
            .ok_or_else(|| tool_error("INVALID_REQUEST", "key must be 32 bytes, base64"))?;
        target = Some(PushTarget {
            device_id: device_id.clone(),
            handle: handle.to_string(),
            key,
            updated_at: iso8601_utc((tools.config.wall_clock)()),
        });
    }
    {
        let _guard = lock(&tools.push_lock);
        let path = &tools.config.push_targets_path;
        let mut store = PushTargetStore::load(path);
        store.retain(&allowed);
        match target {
            Some(target) => store.upsert(target),
            None => {
                store.remove(&device_id);
            }
        }
        store
            .save(path)
            .map_err(|error| HostToolError::Other(error.to_string()))?;
    }
    Ok(object(vec![("registered", Json::Bool(register))]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn iso8601_matches_foundation_format() {
        assert_eq!(iso8601_utc(UNIX_EPOCH), "1970-01-01T00:00:00Z");
        assert_eq!(
            iso8601_utc(UNIX_EPOCH + Duration::from_millis(951_782_400_999)),
            "2000-02-29T00:00:00Z"
        );
        assert_eq!(
            iso8601_utc(UNIX_EPOCH + Duration::from_secs(1_798_761_599)),
            "2026-12-31T23:59:59Z"
        );
    }

    #[test]
    fn handle_is_ascii_base64url_up_to_4096() {
        assert!(valid_handle("abc_DEF-123"));
        assert!(!valid_handle(""));
        assert!(!valid_handle("has spaces"));
        assert!(!valid_handle("한글"));
        assert!(valid_handle(&"a".repeat(4096)));
        assert!(!valid_handle(&"a".repeat(4097)));
    }
}
