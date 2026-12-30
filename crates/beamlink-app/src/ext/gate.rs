//! 내장 기능의 확인 게이트.
//!
//! 내장 기능은 앱 코드라 신뢰한다 — 권한 목록·게이트 모델은 두지 않는다. 다만 파괴적이거나 바깥으로 보내는
//! 작업(에이전트 시작·브랜치 삭제·메시지 발송 등, 각 기능이 `Action` 으로 묻는다)은 현행처럼 사용자에게 확인한다.
//! 선택지는 이번만 허용·항상 허용·거부. "항상 허용"은 `주인:작업:대상` 키로 `<상태 폴더>/ext-grants.json`
//! (문자열 배열, 0600)에 기억한다. 확인을 거친 작업은 감사 기록에 남긴다(`audit`).

use std::collections::BTreeSet;
use std::path::PathBuf;

use beamlink_protocol::Json;

/// 확인이 필요한 작업 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Action {
    /// 주인(내장 기능) 이름.
    pub owner: String,
    /// 작업 종류(예: `branch.delete`, `agent.start`, `send.kakao`).
    pub kind: String,
    /// 기억 단위가 되는 대상(예: 저장소 경로·받는 곳). 비면 그 작업 전체.
    pub target: String,
    /// 확인 창에 보일 설명(사용자 언어로 이미 옮긴 문장).
    pub summary: String,
}

impl Action {
    fn key(&self) -> String {
        format!("{}:{}:{}", self.owner, self.kind, self.target)
    }
}

/// 사용자의 답.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    AllowOnce,
    AlwaysAllow,
    Deny,
}

impl Decision {
    pub fn allows(self) -> bool {
        !matches!(self, Decision::Deny)
    }

    pub fn label(self) -> &'static str {
        match self {
            Decision::AllowOnce => "allow-once",
            Decision::AlwaysAllow => "always-allow",
            Decision::Deny => "deny",
        }
    }
}

/// "항상 허용" 기억.
pub struct Grants {
    path: Option<PathBuf>,
    keys: BTreeSet<String>,
}

impl Grants {
    /// `path` 의 기억을 읽는다(없거나 깨졌으면 빈 기억 — 다시 묻는 쪽이 안전하다).
    pub fn load(path: Option<PathBuf>) -> Self {
        let keys = path
            .as_ref()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|bytes| beamlink_protocol::parse_json(&bytes).ok())
            .and_then(|json| match json {
                Json::Array(items) => Some(
                    items
                        .iter()
                        .filter_map(|item| item.as_str().map(str::to_string))
                        .collect(),
                ),
                _ => None,
            })
            .unwrap_or_default();
        Self { path, keys }
    }

    /// 기본 위치: 워크스페이스 상태 폴더 아래.
    pub fn default_path() -> Option<PathBuf> {
        crate::workspace::state_directory().map(|dir| dir.join("ext-grants.json"))
    }

    /// 묻지 않고 지나가나(이미 항상 허용).
    pub fn remembered(&self, action: &Action) -> bool {
        self.keys.contains(&action.key())
    }

    /// 답을 반영한다. 항상 허용이면 기억해 저장한다(저장 실패는 이번 허용을 막지 않는다).
    pub fn record(&mut self, action: &Action, decision: Decision) -> std::io::Result<()> {
        if decision != Decision::AlwaysAllow || !self.keys.insert(action.key()) {
            return Ok(());
        }
        let Some(path) = &self.path else {
            return Ok(());
        };
        let json = Json::Array(self.keys.iter().cloned().map(Json::String).collect());
        super::storage::write_atomic(path, json.to_compact_string().as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn action(target: &str) -> Action {
        Action {
            owner: "deck".into(),
            kind: "branch.delete".into(),
            target: target.into(),
            summary: "브랜치 feat/x 를 지울까요?".into(),
        }
    }

    #[test]
    fn always_allow_is_remembered_per_target_and_survives_reload() {
        let path = std::env::temp_dir().join(format!("bl-ext-grants-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut grants = Grants::load(Some(path.clone()));
        assert!(!grants.remembered(&action("/repo")));
        grants
            .record(&action("/repo"), Decision::AllowOnce)
            .unwrap();
        assert!(
            !grants.remembered(&action("/repo")),
            "once is not remembered"
        );
        grants.record(&action("/repo"), Decision::Deny).unwrap();
        assert!(!grants.remembered(&action("/repo")));
        grants
            .record(&action("/repo"), Decision::AlwaysAllow)
            .unwrap();
        assert!(grants.remembered(&action("/repo")));
        assert!(!grants.remembered(&action("/other")), "per target");
        let reloaded = Grants::load(Some(path.clone()));
        assert!(reloaded.remembered(&action("/repo")));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            r#"["deck:branch.delete:\/repo"]"#
        );
        std::fs::write(&path, b"{broken").unwrap();
        assert!(!Grants::load(Some(path.clone())).remembered(&action("/repo")));
        let _ = std::fs::remove_file(&path);
        assert!(Decision::AllowOnce.allows() && !Decision::Deny.allows());
    }
}
