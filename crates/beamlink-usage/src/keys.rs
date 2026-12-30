/*
 * AI 사용량 API 키 직접 입력 대상 확장
 * - 변경 전 정책: OpenRouter·Z.ai·MiniMax 3개만 직접 입력받고, 나머지 제공자는 키체인·sqlite·외부 CLI 자격 파일을 읽었다.
 * - 변경 후 정책: 사용량 조회 CLI 가 없는 제공자(Amp CLI 미설치 시 포함)는 모두 이 Mac 전용 `api-keys.json` 에 직접 입력한 키만 사용한다.
 * - 변경 이유: 키체인·외부 자격 파일·DB 등 개인정보 접근을 완전히 제거하기 위해.
 * - 영향 범위: `keys::FORM`, 사용량 팝오버 키 입력 UI, `providers::collect`.
 */
//! API 키 저장 — 사용량 조회 CLI 가 없는 제공자의 키를 이 Mac 에만 둔다.
//!
//! 위치: `~/Library/Application Support/BeamLink/ai-usage/api-keys.json`(`{"version":1,"keys":{…}}`),
//! 폴더 700·파일 600. 쓰기는 직접 파일 API 로 tmp 를 0600 으로 만든 뒤 내용을 쓰고 이름을 바꾼다 —
//! 키가 argv·stdout·로그에 나타나지 않는다. 저장한 키는 그 제공자의 사용량 엔드포인트로만 보낸다.

use beamlink_protocol::{Json, parse_json};

use crate::sys::Sys;
use crate::values::{V, non_empty};
use crate::{data_dir, jsonw};

/// 키 입력 칸 정의(화면이 버튼·입력란을 만든다).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyForm {
    pub id: &'static str,
    pub label: &'static str,
    pub placeholder: &'static str,
    /// 키를 보내는 유일한 host.
    pub host: &'static str,
}

/// 키를 받는 제공자(CLI 사용량 명령이 없거나 미설치 시 직접 입력).
pub const FORM: [KeyForm; 9] = [
    KeyForm {
        id: "amp",
        label: "Amp API key",
        placeholder: "Amp API key",
        host: "ampcode.com",
    },
    KeyForm {
        id: "cursor",
        label: "Cursor access token",
        placeholder: "Cursor access token",
        host: "api2.cursor.sh",
    },
    KeyForm {
        id: "devin",
        label: "Devin API key",
        placeholder: "Devin API key",
        host: "server.codeium.com",
    },
    KeyForm {
        id: "factory",
        label: "Factory API key",
        placeholder: "Factory API key",
        host: "api.factory.ai",
    },
    KeyForm {
        id: "grok",
        label: "Grok API key",
        placeholder: "xai-…",
        host: "cli-chat-proxy.grok.com",
    },
    KeyForm {
        id: "openrouter",
        label: "OpenRouter API key",
        placeholder: "sk-or-v1-…",
        host: "openrouter.ai",
    },
    KeyForm {
        id: "kimi",
        label: "Kimi API key",
        placeholder: "Kimi access token",
        host: "api.kimi.com",
    },
    KeyForm {
        id: "minimax",
        label: "MiniMax API key",
        placeholder: "MiniMax API key",
        host: "api.minimax.io",
    },
    KeyForm {
        id: "zai",
        label: "Z.ai API key",
        placeholder: "Z.ai API key",
        host: "api.z.ai",
    },
];

/// 파일 이름.
pub const FILE_NAME: &str = "api-keys.json";

/// 저장된 키(FORM 순서). `Debug`는 값을 가린다.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ApiKeys {
    entries: Vec<(String, String)>,
}

impl std::fmt::Debug for ApiKeys {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_map()
            .entries(self.entries.iter().map(|(id, key)| (id, mask(key))))
            .finish()
    }
}

impl ApiKeys {
    /// 그 제공자의 키.
    pub fn get(&self, id: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|(entry, _)| entry == id)
            .map(|(_, key)| key.as_str())
    }

    /// 키를 넣거나(앞뒤 공백 제거) 빈 값이면 지운다. FORM 에 없는 id 는 무시한다.
    pub fn set(&mut self, id: &str, key: &str) {
        if !FORM.iter().any(|form| form.id == id) {
            return;
        }
        let value = non_empty(key);
        let mut next = Vec::new();
        for form in &FORM {
            let current = if form.id == id {
                value.clone()
            } else {
                self.get(form.id).map(str::to_string)
            };
            if let Some(current) = current {
                next.push((form.id.to_string(), current));
            }
        }
        self.entries = next;
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 파일 내용(`{"version":1,"keys":{…}}`).
    pub fn to_json(&self) -> String {
        let keys = Json::Object(
            self.entries
                .iter()
                .map(|(id, key)| (id.clone(), jsonw::s(key.as_str())))
                .collect(),
        );
        jsonw::compact(&jsonw::obj(vec![
            ("version", jsonw::n(1.0)),
            ("keys", keys),
        ]))
    }
}

/// 키 저장 실패.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyError {
    /// FORM 에 없는 제공자.
    Unsupported,
    /// HOME 을 모른다.
    NoHome,
    /// 폴더·파일 쓰기 실패(내용은 담지 않는다).
    Write,
}

impl std::fmt::Display for KeyError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            KeyError::Unsupported => "unsupported provider",
            KeyError::NoHome => "home folder unknown",
            KeyError::Write => "api key write failed",
        })
    }
}

impl std::error::Error for KeyError {}

/// 키 파일 경로.
pub fn path(sys: &dyn Sys) -> Option<String> {
    data_dir(sys).map(|dir| format!("{dir}/{FILE_NAME}"))
}

/// 파일 내용을 읽는다. 깨졌으면 빈 목록, FORM 에 없는 키·빈 값은 버린다.
pub fn parse(raw: &str) -> ApiKeys {
    let Ok(json) = parse_json(raw.as_bytes()) else {
        return ApiKeys::default();
    };
    let keys = V::of(&json).get("keys");
    let mut out = ApiKeys::default();
    if !keys.is_object() {
        return out;
    }
    for form in &FORM {
        if let Some(key) = keys.get(form.id).non_empty() {
            out.entries.push((form.id.to_string(), key));
        }
    }
    out
}

/// 저장된 키를 읽는다(없으면 빈 목록).
pub fn load(sys: &dyn Sys) -> ApiKeys {
    path(sys)
        .and_then(|path| sys.read_file(&path))
        .map(|raw| parse(&raw))
        .unwrap_or_default()
}

/// 키를 저장한다(빈 값이면 지운다). 폴더를 700 으로, 파일을 600 으로 맞춘 뒤 원자적으로 바꾼다.
pub fn save(sys: &dyn Sys, provider_id: &str, key: &str) -> Result<ApiKeys, KeyError> {
    if !FORM.iter().any(|form| form.id == provider_id) {
        return Err(KeyError::Unsupported);
    }
    let dir = data_dir(sys).ok_or(KeyError::NoHome)?;
    let file = format!("{dir}/{FILE_NAME}");
    let mut keys = sys
        .read_file(&file)
        .map(|raw| parse(&raw))
        .unwrap_or_default();
    keys.set(provider_id, key);
    sys.ensure_dir(&dir, Some(0o700))
        .map_err(|_| KeyError::Write)?;
    sys.write_file_atomic(&file, &keys.to_json(), Some(0o600))
        .map_err(|_| KeyError::Write)?;
    Ok(keys)
}

/// 화면 표시용 가림: 4 글자보다 길면 `••••` + 끝 4 글자, 아니면 `••••`.
pub fn mask(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    if chars.len() > 4 {
        format!(
            "••••{}",
            chars[chars.len() - 4..].iter().collect::<String>()
        )
    } else {
        "••••".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_keeps_known_providers_only() {
        let keys = parse(
            r#"{"version":1,"keys":{"minimax":" m ","codex":"x","zai":"","openrouter":"o"}}"#,
        );
        assert_eq!(keys.get("openrouter"), Some("o"));
        assert_eq!(keys.get("minimax"), Some("m"));
        assert_eq!(keys.get("zai"), None);
        assert_eq!(keys.get("codex"), None);
        assert!(parse("{").is_empty());
        assert!(parse(r#"{"keys":[]}"#).is_empty());
        assert_eq!(
            keys.to_json(),
            r#"{"version":1,"keys":{"openrouter":"o","minimax":"m"}}"#
        );
    }

    #[test]
    fn mask_and_debug_hide_secrets() {
        assert_eq!(mask("sk-or-v1-supersecret-1234"), "••••1234");
        assert_eq!(mask("abcd"), "••••");
        let keys = parse(r#"{"keys":{"zai":"zai-secret-9876"}}"#);
        let debug = format!("{keys:?}");
        assert!(!debug.contains("zai-secret"));
        assert!(debug.contains("9876"));
    }
}
