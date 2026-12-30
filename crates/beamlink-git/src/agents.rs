//! 에이전트 시작 프리셋(현행 `AgentPreset`).
//!
//! PATH(+Homebrew·로컬 보조 경로)에 실행 파일이 있는 것만 보인다([`crate::run::locate`]). 고르면 그
//! 폴더에서 `command` 로 새 세션을 열고 라벨은 프리셋 이름이다(화면 쪽 일).

use crate::run::locate;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentPreset {
    pub title: &'static str,
    pub command: &'static str,
}

/* 에이전트 시작 프리셋 목록
 * - 변경 전 정책: Claude Code·Codex·OpenCode·Xal 네 가지를 설치된 것만 보여 줬다.
 * - 변경 후 정책: Xal 을 빼고 Xita(`xita`)를 넣는다. 순서는 Claude Code·Codex·OpenCode·Xita.
 * - 변경 이유: 프로젝트에서 바로 띄울 에이전트로 Xal 대신 Xita 를 쓴다.
 * - 영향 범위: 사이드바 프로젝트 우클릭 '에이전트 시작' 메뉴만. 실행 중인 xal 세션 감지·이름 표시는 그대로.
 */
pub const PRESETS: &[AgentPreset] = &[
    AgentPreset {
        title: "Claude Code",
        command: "claude",
    },
    AgentPreset {
        title: "Codex",
        command: "codex",
    },
    AgentPreset {
        title: "OpenCode",
        command: "opencode",
    },
    AgentPreset {
        title: "Xita",
        command: "xita",
    },
];

/// `exists` 가 참인 것만, 순서 그대로.
pub fn available(exists: impl Fn(&str) -> bool) -> Vec<AgentPreset> {
    PRESETS
        .iter()
        .copied()
        .filter(|p| exists(p.command))
        .collect()
}

/// 이 Mac 에 설치된 것만.
pub fn available_now() -> Vec<AgentPreset> {
    available(|command| locate(command).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_installed_presets_survive_in_order() {
        let none = available(|_| false);
        assert!(none.is_empty());
        let only = available(|command| command == "codex" || command == "opencode");
        let titles: Vec<&str> = only.iter().map(|p| p.title).collect();
        assert_eq!(titles, ["Codex", "OpenCode"]);
        let commands: Vec<&str> = PRESETS.iter().map(|p| p.command).collect();
        assert_eq!(commands, ["claude", "codex", "opencode", "xita"]);
    }
}
