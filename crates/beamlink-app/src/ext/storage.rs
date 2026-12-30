//! 내장 기능 키-값 저장소.
//!
//! 주인마다 `<상태 폴더>/ext-storage/<주인>.json` 하나(JSON 객체). 값은 JSON 그대로 둔다.
//! 제한: 키 1~256자, 값 1 MiB(직렬화 길이), 주인 하나 전체 5 MiB, 8 MiB 를 넘는 파일은 읽지 않는다.
//! 쓰기는 같은 폴더 임시 파일 → 이름 바꾸기(원자적), 권한 0600.

use std::io::Write as _;
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};

use beamlink_protocol::Json;

use super::bridge::BridgeError;
use super::rules::valid_owner;

pub const MAX_KEY_CHARS: usize = 256;
pub const MAX_VALUE_BYTES: usize = 1024 * 1024;
pub const MAX_TOTAL_BYTES: usize = 5 * 1024 * 1024;
const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;

pub struct Storage {
    dir: PathBuf,
}

impl Storage {
    /// `dir` = 저장소 폴더(`<상태 폴더>/ext-storage`).
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// 기본 위치: 워크스페이스 상태 폴더 아래.
    pub fn default_location() -> Option<Self> {
        crate::workspace::state_directory().map(|dir| Self::new(dir.join("ext-storage")))
    }

    fn file(&self, owner: &str) -> Result<PathBuf, BridgeError> {
        if !valid_owner(owner) {
            return Err(BridgeError::new("bad-owner", "invalid owner"));
        }
        Ok(self.dir.join(format!("{owner}.json")))
    }

    fn load(&self, owner: &str) -> Result<Vec<(String, Json)>, BridgeError> {
        let path = self.file(owner)?;
        let Ok(meta) = std::fs::metadata(&path) else {
            return Ok(Vec::new());
        };
        if meta.len() > MAX_FILE_BYTES {
            return Err(BridgeError::new(
                "storage-corrupt",
                "storage file is too large",
            ));
        }
        let bytes =
            std::fs::read(&path).map_err(|err| BridgeError::new("storage-io", err.to_string()))?;
        match beamlink_protocol::parse_json(&bytes) {
            Ok(Json::Object(mut fields)) => {
                // 같은 키가 겹치면 처음 것(읽기 규칙과 같게).
                let mut seen = std::collections::HashSet::new();
                fields.retain(|(key, _)| seen.insert(key.clone()));
                Ok(fields)
            }
            _ => Err(BridgeError::new(
                "storage-corrupt",
                "storage file is not a JSON object",
            )),
        }
    }

    fn save(&self, owner: &str, fields: Vec<(String, Json)>) -> Result<(), BridgeError> {
        let path = self.file(owner)?;
        let text = Json::Object(fields).to_compact_string();
        if text.len() > MAX_TOTAL_BYTES {
            return Err(BridgeError::new("storage-full", "storage is over 5 MiB"));
        }
        write_atomic(&path, text.as_bytes())
            .map_err(|err| BridgeError::new("storage-io", err.to_string()))
    }

    /// 값(없으면 null).
    pub fn get(&self, owner: &str, key: &str) -> Result<Json, BridgeError> {
        check_key(key)?;
        Ok(self
            .load(owner)?
            .into_iter()
            .find(|(k, _)| k == key)
            .map_or(Json::Null, |(_, v)| v))
    }

    pub fn set(&self, owner: &str, key: &str, value: Json) -> Result<(), BridgeError> {
        check_key(key)?;
        if value.to_compact_string().len() > MAX_VALUE_BYTES {
            return Err(BridgeError::new("value-too-large", "value is over 1 MiB"));
        }
        let mut fields = self.load(owner)?;
        match fields.iter_mut().find(|(k, _)| k == key) {
            Some((_, slot)) => *slot = value,
            None => fields.push((key.to_string(), value)),
        }
        self.save(owner, fields)
    }

    /// 지웠으면 true.
    pub fn delete(&self, owner: &str, key: &str) -> Result<bool, BridgeError> {
        check_key(key)?;
        let mut fields = self.load(owner)?;
        let before = fields.len();
        fields.retain(|(k, _)| k != key);
        if fields.len() == before {
            return Ok(false);
        }
        self.save(owner, fields)?;
        Ok(true)
    }

    pub fn keys(&self, owner: &str) -> Result<Vec<String>, BridgeError> {
        Ok(self.load(owner)?.into_iter().map(|(k, _)| k).collect())
    }
}

fn check_key(key: &str) -> Result<(), BridgeError> {
    if key.is_empty() || key.chars().count() > MAX_KEY_CHARS {
        return Err(BridgeError::bad_args("key must be 1 to 256 characters"));
    }
    Ok(())
}

/// 같은 폴더의 임시 파일에 쓰고 이름을 바꾼다(0600).
pub(super) fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(
        ".{}.{}.tmp",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("storage"),
        std::process::id()
    ));
    {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_storage(tag: &str) -> (Storage, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "bl-ext-storage-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        (Storage::new(dir.clone()), dir)
    }

    #[test]
    fn values_round_trip_per_owner() {
        let (storage, dir) = temp_storage("rt");
        assert_eq!(storage.get("git", "draft").unwrap(), Json::Null);
        storage
            .set("git", "draft", Json::String("한글 메시지".into()))
            .unwrap();
        storage.set("git", "n", Json::Number("3".into())).unwrap();
        storage
            .set("git", "draft", Json::String("고침".into()))
            .unwrap();
        assert_eq!(
            storage.get("git", "draft").unwrap(),
            Json::String("고침".into())
        );
        assert_eq!(storage.keys("git").unwrap(), ["draft", "n"]);
        // 주인마다 다른 파일.
        assert_eq!(storage.get("deck", "draft").unwrap(), Json::Null);
        assert!(storage.delete("git", "n").unwrap());
        assert!(!storage.delete("git", "n").unwrap());
        assert_eq!(storage.keys("git").unwrap(), ["draft"]);
        let mode = std::fs::metadata(dir.join("git.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn limits_and_bad_files_are_errors() {
        let (storage, dir) = temp_storage("limits");
        assert_eq!(
            storage.set("git", "", Json::Null).unwrap_err().code,
            "bad-args"
        );
        assert_eq!(
            storage
                .set("git", &"k".repeat(257), Json::Null)
                .unwrap_err()
                .code,
            "bad-args"
        );
        let big = Json::String("x".repeat(MAX_VALUE_BYTES));
        assert_eq!(
            storage.set("git", "big", big).unwrap_err().code,
            "value-too-large"
        );
        // 값 하나 ≈ 1 MiB − 14 바이트: 다섯 개(≈ 5,242,841 바이트)는 5 MiB 안, 여섯 번째에서 넘친다.
        let chunk = Json::String("x".repeat(MAX_VALUE_BYTES - 16));
        for i in 0..5 {
            storage.set("git", &format!("c{i}"), chunk.clone()).unwrap();
        }
        assert_eq!(
            storage.set("git", "c5", chunk.clone()).unwrap_err().code,
            "storage-full"
        );
        assert_eq!(
            storage.keys("git").unwrap().len(),
            5,
            "full write kept nothing"
        );
        assert_eq!(storage.get("../x", "k").unwrap_err().code, "bad-owner");
        std::fs::write(dir.join("deck.json"), b"[1,2]").unwrap();
        assert_eq!(
            storage.get("deck", "k").unwrap_err().code,
            "storage-corrupt"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
