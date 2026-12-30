//! AI 커밋 메시지(현행 `GitPanelModel.generateMessage` 그대로).
//!
//! 스테이지된 것이 없으면 먼저 전부 스테이지하고, 스테이지된 diff(6만 자 상한)를 로컬 코딩 에이전트
//! CLI 에 넘긴다: `claude -p <프롬프트>`(diff 는 표준 입력, 120초), 없으면 `codex exec <프롬프트\n\ndiff>`
//! (180초). 결과는 앞뒤 공백을 뗀다. 프롬프트 문구는 현행과 같다.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::run::{Git, GitError, locate, run_process};

/// 현행 프롬프트(바꾸지 않는다).
pub const COMMIT_PROMPT: &str = "Write a concise git commit message for the following staged diff. \
First line under 72 characters in the imperative mood, then a blank line and a short body if useful. \
Output only the message, no code fences.";

pub const CLAUDE_TIMEOUT: Duration = Duration::from_secs(120);
pub const CODEX_TIMEOUT: Duration = Duration::from_secs(180);

/// 메시지를 써 줄 CLI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Agent {
    Claude(PathBuf),
    Codex(PathBuf),
}

/// PATH·흔한 설치 위치에서 claude, 없으면 codex.
pub fn find_agent() -> Option<Agent> {
    pick_agent(locate("claude"), locate("codex"))
}

fn pick_agent(claude: Option<PathBuf>, codex: Option<PathBuf>) -> Option<Agent> {
    claude.map(Agent::Claude).or(codex.map(Agent::Codex))
}

impl Git {
    /// 찾은 CLI 로 커밋 메시지를 만든다.
    pub fn generate_commit_message(&self) -> Result<String, GitError> {
        self.generate_commit_message_with(find_agent())
    }

    /// `agent` 로 커밋 메시지를 만든다(None 이면 CLI 를 못 찾은 오류).
    pub fn generate_commit_message_with(&self, agent: Option<Agent>) -> Result<String, GitError> {
        if self.status(false)?.staged().is_empty() {
            self.stage_all()?;
        }
        let diff = self.staged_diff()?;
        if diff.is_empty() {
            return Err(GitError::LaunchFailed("커밋할 변경이 없어요".into()));
        }
        let (name, output) = match agent {
            Some(Agent::Claude(path)) => (
                "claude",
                self.agent_run(
                    &path,
                    &["-p", COMMIT_PROMPT],
                    Some(diff.as_bytes()),
                    CLAUDE_TIMEOUT,
                )?,
            ),
            Some(Agent::Codex(path)) => {
                let request = format!("{COMMIT_PROMPT}\n\n{diff}");
                (
                    "codex",
                    self.agent_run(&path, &["exec", request.as_str()], None, CODEX_TIMEOUT)?,
                )
            }
            None => {
                return Err(GitError::LaunchFailed(
                    "claude 또는 codex CLI를 찾지 못했어요".into(),
                ));
            }
        };
        if !output.succeeded() {
            return Err(GitError::Failed {
                command: name.into(),
                status: output.status,
                stderr: output.stderr,
            });
        }
        Ok(output.text().trim().to_string())
    }

    /// 에이전트 CLI 는 저장소 폴더에서, 앱 환경 그대로(현행처럼 git 환경을 덧씌우지 않는다).
    fn agent_run(
        &self,
        cli: &Path,
        args: &[&str],
        input: Option<&[u8]>,
        timeout: Duration,
    ) -> Result<crate::run::Output, GitError> {
        run_process(cli, args, Some(self.root()), input, &[], timeout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_wins_over_codex() {
        let c = PathBuf::from("/x/claude");
        let x = PathBuf::from("/x/codex");
        assert_eq!(
            pick_agent(Some(c.clone()), Some(x.clone())),
            Some(Agent::Claude(c))
        );
        assert_eq!(pick_agent(None, Some(x.clone())), Some(Agent::Codex(x)));
        assert_eq!(pick_agent(None, None), None);
    }

    #[test]
    fn prompt_is_the_current_text() {
        assert!(COMMIT_PROMPT.starts_with(
            "Write a concise git commit message for the following staged diff. First line under 72"
        ));
        assert!(COMMIT_PROMPT.ends_with("if useful. Output only the message, no code fences."));
    }
}
