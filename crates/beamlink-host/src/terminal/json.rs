//! 터미널 브리지가 쓰는 JSON 조립 도구. 값 타입은 `beamlink-protocol` 의 [`Json`] 을
//! 그대로 쓴다(Swift `JSONValue`·`JSONSerialization` 자리).

use beamlink_protocol::Json;

/// 키 순서를 지키는 객체. 같은 키를 다시 넣으면 값만 바꾼다(Swift 사전 대입).
#[derive(Debug, Clone, Default)]
pub struct JsonObject {
    fields: Vec<(String, Json)>,
}

impl JsonObject {
    pub fn new() -> Self {
        Self::default()
    }

    /// 객체 [`Json`] 의 필드로 시작한다(객체가 아니면 `None`).
    pub fn from_json(value: Json) -> Option<Self> {
        match value {
            Json::Object(fields) => {
                let mut object = Self::new();
                for (key, value) in fields {
                    // 중복 키는 첫 값(리더 규칙).
                    if object.get(&key).is_none() {
                        object.fields.push((key, value));
                    }
                }
                Some(object)
            }
            _ => None,
        }
    }

    pub fn get(&self, key: &str) -> Option<&Json> {
        self.fields.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub fn set(&mut self, key: &str, value: Json) {
        match self.fields.iter_mut().find(|(k, _)| k == key) {
            Some(slot) => slot.1 = value,
            None => self.fields.push((key.to_string(), value)),
        }
    }

    pub fn remove(&mut self, key: &str) {
        self.fields.retain(|(k, _)| k != key);
    }

    pub fn fields(&self) -> &[(String, Json)] {
        &self.fields
    }

    pub fn into_fields(self) -> Vec<(String, Json)> {
        self.fields
    }

    pub fn into_json(self) -> Json {
        Json::Object(self.fields)
    }
}

/// 정수 [`Json`].
pub fn number(value: i64) -> Json {
    Json::Number(value.to_string())
}

/// 필드 목록에서 키 하나.
pub fn field<'a>(fields: &'a [(String, Json)], key: &str) -> Option<&'a Json> {
    fields.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

/// Swift `String.jsonEscaped`(TerminalBridge): `\` `"` 줄바꿈·CR·탭만 이스케이프한다. 그
/// 밖의 제어 문자는 그대로 둔다 — 봉투 바이트를 Swift 와 맞추려고 같은 규칙을 쓴다.
pub fn swift_json_escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}
