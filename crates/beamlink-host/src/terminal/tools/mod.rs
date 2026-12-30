//! 터미널 호스트 도구 17개 명령 — Swift `TerminalHostTools`(`Sources/BeamLinkHost/TerminalHostTools.swift`)
//! 와 `TerminalIntegrations`(`Sources/BeamLinkHost/TerminalIntegrations.swift`) 를 옮겼다.
//!
//! - 루트 범위(14개, 루트는 브리지가 런타임 `terminal.context` 로 받은 cwd): `terminal.file.*` 9개
//!   ([`files`]), `terminal.git.*` 5개([`git`]).
//! - 전역(3개, 루트는 홈): `terminal.integrations.list`([`integrations`]), `push.register`·
//!   `push.unregister`([`push`]).
//!
//! 외부에 닿는 것은 전부 seam 뒤에 있다: git 실행([`GitRunner`], 실구현 `/usr/bin/git`), 휴지통
//! ([`FileVolumes`]), 실행 파일 탐색([`BinaryLocator`], 실구현 `/usr/bin/which`), 현재 인증 기기 id·
//! 벽시계(함수). 시험은 가짜 실행기·임시 git 저장소·임시 홈만 쓴다.
//!
//! 응답 JSON 은 Swift 가 `JSONSerialization` 으로 왕복한 값과 같다. 객체 키 순서는 Swift 쪽에서
//! 정해져 있지 않아(값만 계약) 원본 코드에 적힌 순서로 낸다.

mod files;
mod git;
mod integrations;
mod push;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use base64::Engine as _;
use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use beamlink_protocol::Json;

use super::bridge::{HostToolError, TerminalHostTools};
use super::json::field;
use super::paths::{resolved_root, tool_error};
use crate::files::FileVolumes;

pub use git::{GIT_PATH, GIT_TIMEOUT, GitOutput, GitRunner, ProcessGitRunner};
pub use integrations::{BinaryLocator, WhichLocator, cleaned_title, ms_from_iso};
pub use push::{PushTarget, PushTargetStore, iso8601_utc};

/// Swift `maxInlineTextBytes`: 읽기·쓰기·업로드 조각 한 번의 상한.
pub const MAX_INLINE_TEXT_BYTES: usize = 128 * 1024;
/// Swift `maxUploadBytes`.
pub const MAX_UPLOAD_BYTES: i64 = 64 * 1024 * 1024;
/// Swift `maxGitOutputBytes`: git stdout 상한이자 diff 응답 상한.
pub const MAX_GIT_OUTPUT_BYTES: usize = 192 * 1024;
/// Swift `maxGitChanges`.
pub const MAX_GIT_CHANGES: usize = 400;

/// 현재 연결이 증명한 신뢰 기기 id(Swift `currentDeviceID`).
pub type DeviceIdProvider = Arc<dyn Fn() -> Option<String> + Send + Sync>;
/// 벽시계(`push.register` 의 `updatedAt`).
pub type WallClock = Arc<dyn Fn() -> SystemTime + Send + Sync>;

/// [`HostTools`] 설정.
#[derive(Clone)]
pub struct HostToolsConfig {
    pub current_device_id: DeviceIdProvider,
    /// Swift `PushTargetStore.defaultFileURL`(신뢰 파일과 같은 폴더의 `push_targets.json`).
    pub push_targets_path: PathBuf,
    /// Swift `TrustedDeviceStore.defaultFileURL`.
    pub trust_store_path: PathBuf,
    pub git: Arc<dyn GitRunner>,
    /// `terminal.file.operation` DELETE 의 휴지통 이동.
    pub volumes: Arc<dyn FileVolumes>,
    /// Swift `NSHomeDirectory()`: 통합 목록이 읽는 홈이자 cwd 를 모르는 세션의 cwd.
    pub process_home: String,
    pub binaries: Arc<dyn BinaryLocator>,
    pub wall_clock: WallClock,
}

/// [`TerminalHostTools`] 의 구현(Swift `TerminalHostTools`).
pub struct HostTools {
    config: HostToolsConfig,
    uploads: Mutex<HashMap<String, files::Upload>>,
    push_lock: Mutex<()>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl HostTools {
    pub fn new(config: HostToolsConfig) -> Self {
        Self {
            config,
            uploads: Mutex::new(HashMap::new()),
            push_lock: Mutex::new(()),
        }
    }

    /// 조립된 설정(시험·진단).
    pub fn config(&self) -> &HostToolsConfig {
        &self.config
    }

    /// 진행 중인 업로드 수(시험·진단).
    pub fn uploads_in_progress(&self) -> usize {
        lock(&self.uploads).len()
    }
}

impl TerminalHostTools for HostTools {
    /*
     * 변경 전 정책 - Host 는 호스트 도구를 갖지 않아 브리지가 17개 명령에 TOOL_UNAVAILABLE 로
     *   답했다(README S1 마무리 ⑥).
     * 변경 후 정책 - Swift `TerminalHostTools.handle` 과 같은 분기: `push.*` 는 루트 없이 먼저
     *   처리하고, 나머지는 루트(디렉터리가 아니면 NO_CWD)를 먼저 해석한 뒤 명령별로 나눈다.
     *   모르는 명령은 INVALID_REQUEST.
     * 변경 이유 - S1: 폰 터미널 화면의 파일·git·통합 목록·푸시 등록이 Rust Host 에서도 동작해야
     *   한다.
     * 영향 범위 - TERMINAL_REQUEST 의 HOST_TOOL_COMMANDS·HOST_GLOBAL_TOOL_COMMANDS 만. PTY
     *   입력·런타임 전달 명령·화면 연결 FILE_* 는 그대로.
     */
    fn handle(
        &self,
        command: &str,
        terminal_id: &str,
        root_directory: &str,
        fields: &[(String, Json)],
    ) -> Result<Json, HostToolError> {
        self.handle_as(None, command, terminal_id, root_directory, fields)
    }

    /// `push.*` 는 요청한 연결의 기기 id 로 등록한다(없으면 현재 인증 연결의 id).
    fn handle_as(
        &self,
        device_id: Option<&str>,
        command: &str,
        _terminal_id: &str,
        root_directory: &str,
        fields: &[(String, Json)],
    ) -> Result<Json, HostToolError> {
        if command == "push.register" || command == "push.unregister" {
            return push::update_push_target(self, command == "push.register", fields, device_id);
        }
        let root = resolved_root(root_directory)?;
        match command {
            "terminal.file.list" => files::list(fields, &root),
            "terminal.file.read" => files::read(fields, &root),
            "terminal.file.write" => files::write(fields, &root, false),
            "terminal.file.create" => files::write(fields, &root, true),
            "terminal.file.operation" => files::operate(self, fields, &root),
            "terminal.file.upload.begin" => files::begin_upload(self, fields, &root),
            "terminal.file.upload.chunk" => files::append_upload(self, fields),
            "terminal.file.upload.finish" => files::finish_upload(self, fields),
            "terminal.file.upload.abort" => files::abort_upload(self, fields),
            "terminal.git.status" => git::status(self, &root),
            "terminal.git.worktrees" => git::worktrees(self, &root),
            "terminal.git.repos" => git::repos(self, &root),
            "terminal.git.log" => git::log(self, fields, &root),
            "terminal.git.diff" => git::diff(self, fields, &root),
            "terminal.integrations.list" => Ok(integrations::list(
                &self.config.process_home,
                self.config.binaries.as_ref(),
            )),
            other => Err(tool_error(
                "INVALID_REQUEST",
                format!("unknown terminal host tool {other}"),
            )),
        }
    }
}

// MARK: - 필드 해석(Swift `JSONValue` 의 stringValue·intValue·arrayValue)

fn string_value<'a>(fields: &'a [(String, Json)], key: &str) -> Option<&'a str> {
    field(fields, key).and_then(Json::as_str)
}

/// Swift `intValue`: 정수는 그대로, 실수는 `Int64(value)`(0 쪽 절삭). Swift 는 Int64 범위를
/// 넘는 실수에서 trap 하지만 여기서는 포화한다.
fn int_value(value: &Json) -> Option<i64> {
    if let Some(integer) = value.integer() {
        return Some(integer.clamp(i64::MIN as i128, i64::MAX as i128) as i64);
    }
    value.double().map(|double| double as i64)
}

fn int_field(fields: &[(String, Json)], key: &str) -> Option<i64> {
    field(fields, key).and_then(int_value)
}

/// Swift `requiredString`: 문자열이고 비어 있지 않아야 한다.
fn required_string<'a>(fields: &'a [(String, Json)], key: &str) -> Result<&'a str, HostToolError> {
    string_value(fields, key)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| tool_error("INVALID_REQUEST", format!("{key} is required")))
}

/// Swift `requiredInt`.
fn required_int(fields: &[(String, Json)], key: &str) -> Result<i64, HostToolError> {
    int_field(fields, key)
        .ok_or_else(|| tool_error("INVALID_REQUEST", format!("{key} is required")))
}

/// Swift `stringArray`: 배열이어야 하고, 원소가 전부 문자열·1~100개.
fn string_array(fields: &[(String, Json)], key: &str) -> Result<Vec<String>, HostToolError> {
    let Some(Json::Array(values)) = field(fields, key) else {
        return Err(tool_error("INVALID_REQUEST", format!("{key} is required")));
    };
    let strings: Vec<String> = values
        .iter()
        .filter_map(|value| value.as_str().map(str::to_string))
        .collect();
    if strings.len() != values.len() || strings.is_empty() || strings.len() > 100 {
        return Err(tool_error("INVALID_REQUEST", format!("{key} is invalid")));
    }
    Ok(strings)
}

/// 표준 알파벳 인코더(패딩 있음)와, 패딩을 떼어 낸 데이터 문자만 푸는 디코더(남는 비트 허용).
const ENCODER: GeneralPurpose =
    GeneralPurpose::new(&alphabet::STANDARD, GeneralPurposeConfig::new());
const DATA_DECODER: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_allow_trailing_bits(true)
        .with_decode_padding_mode(DecodePaddingMode::RequireNone),
);

/// Foundation `Data(base64Encoded:)`(옵션 없음). 이 Mac 의 Foundation 이 받아들이는 형식을
/// 골든 `b64_*`·`B` 줄 40건으로 실측해 맞춘 규칙이다(원본 소스로 확인한 규칙은 아니다):
/// - 표준 알파벳과 `=` 밖의 문자(공백·줄바꿈·`-`·`_`)는 거절.
/// - `=` 는 데이터 문자 수가 0 이거나 4로 나눈 나머지가 1 인 자리에서 거절.
/// - 한 묶음이 `=` 로 채워져 닫힌 뒤(나머지 2·3 에 `=` 를 더해 4가 됐거나, 나머지 0 에서 `=`)
///   다시 데이터가 오면 거절. 묶음이 닫히기 전의 `=` 뒤 데이터는 받는다(`YW=I` → 2바이트).
/// - 끝에서 데이터 수 나머지가 1 이면 거절, 2·3 이면 `=` 가 (4 - 나머지)개 이상이어야 한다.
///   남는 비트는 허용(`YR==`).
pub(crate) fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let mut data = String::with_capacity(text.len());
    let mut padding = 0usize;
    let mut closed = false;
    for c in text.chars() {
        if c == '=' {
            let remainder = data.len() % 4;
            if data.is_empty() || remainder == 1 {
                return None;
            }
            padding += 1;
            if remainder == 0 || remainder + padding >= 4 {
                closed = true;
            }
        } else if c.is_ascii_alphanumeric() || c == '+' || c == '/' {
            if closed {
                return None;
            }
            data.push(c);
        } else {
            return None;
        }
    }
    match data.len() % 4 {
        1 => return None,
        remainder @ (2 | 3) if padding < 4 - remainder => return None,
        _ => {}
    }
    DATA_DECODER.decode(&data).ok()
}

pub(crate) fn encode_base64(bytes: &[u8]) -> String {
    ENCODER.encode(bytes)
}

// MARK: - JSON 조립

fn object(fields: Vec<(&str, Json)>) -> Json {
    Json::Object(
        fields
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    )
}

fn string(value: impl Into<String>) -> Json {
    Json::String(value.into())
}

fn number(value: impl ToString) -> Json {
    Json::Number(value.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn int_value_truncates_fractions_like_swift_int64() {
        let parse = |text: &str| beamlink_protocol::parse_json(text.as_bytes()).unwrap();
        assert_eq!(int_value(&parse("7")), Some(7));
        assert_eq!(int_value(&parse("1.0")), Some(1));
        assert_eq!(int_value(&parse("2.9")), Some(2));
        assert_eq!(int_value(&parse("-2.9")), Some(-2));
        assert_eq!(int_value(&parse("\"3\"")), None);
        assert_eq!(int_value(&parse("true")), None);
    }
}
