//! AI 커밋 메시지: 가짜 claude·codex 스크립트로 인자·표준 입력·결과 다듬기·실패·자동
//! 스테이지를 확인한다. 사용자 git 설정은 임시 폴더로 떼어 낸다.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use beamlink_git::ai::{Agent, COMMIT_PROMPT};
use beamlink_git::{Git, GitError};

struct Sandbox {
    dir: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("bl-ai-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("repo")).unwrap();
        std::fs::create_dir_all(dir.join("home")).unwrap();
        let dir = dir.canonicalize().unwrap();
        std::fs::write(
            dir.join("gitconfig"),
            "[user]\n\tname = T\n\temail = t@example.com\n[init]\n\tdefaultBranch = main\n",
        )
        .unwrap();
        Self { dir }
    }

    fn git(&self) -> Git {
        let git = Git::new(self.dir.join("repo"))
            .with_env("HOME", self.dir.join("home").to_str().unwrap())
            .with_env(
                "GIT_CONFIG_GLOBAL",
                self.dir.join("gitconfig").to_str().unwrap(),
            )
            .with_env("GIT_CONFIG_NOSYSTEM", "1");
        git.run(&["init", "-q"]).unwrap();
        std::fs::write(self.dir.join("repo/f.txt"), "one\n").unwrap();
        git.stage_all().unwrap();
        git.commit("init").unwrap();
        git
    }

    /// 실행할 수 있는 가짜 CLI.
    fn script(&self, name: &str, body: &str) -> PathBuf {
        let path = self.dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.join(name)).unwrap()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn change(sb: &Sandbox) {
    std::fs::write(sb.dir.join("repo/f.txt"), "one\nTWO\n").unwrap();
}

#[test]
fn claude_gets_the_prompt_and_the_diff_on_stdin() {
    let sb = Sandbox::new("claude");
    let git = sb.git();
    change(&sb);
    let out = sb.dir.join("args.txt");
    let stdin = sb.dir.join("stdin.txt");
    let claude = sb.script(
        "claude",
        &format!(
            "printf '%s|%s' \"$1\" \"$2\" > '{}'\ncat > '{}'\npwd >> '{}'\nprintf '  Add TWO\\n\\nExplain it.  \\n\\n'",
            out.display(),
            stdin.display(),
            out.display()
        ),
    );
    let message = git
        .generate_commit_message_with(Some(Agent::Claude(claude)))
        .unwrap();
    assert_eq!(message, "Add TWO\n\nExplain it.", "앞뒤 공백 정리");
    let args = sb.read("args.txt");
    assert!(args.starts_with(&format!("-p|{COMMIT_PROMPT}")));
    assert!(
        args.trim_end().ends_with("/repo"),
        "저장소 폴더에서 실행: {args}"
    );
    let diff = sb.read("stdin.txt");
    assert!(diff.starts_with("diff --git a/f.txt b/f.txt") && diff.contains("+TWO"));
    assert_eq!(
        git.status(false).unwrap().staged().len(),
        1,
        "스테이지된 게 없으면 전부 스테이지"
    );
}

#[test]
fn codex_gets_prompt_and_diff_in_one_argument() {
    let sb = Sandbox::new("codex");
    let git = sb.git();
    change(&sb);
    let out = sb.dir.join("args.txt");
    let codex = sb.script(
        "codex",
        &format!(
            "printf '%s|%s' \"$1\" \"$2\" > '{}'\necho 'Fix f'",
            out.display()
        ),
    );
    let message = git
        .generate_commit_message_with(Some(Agent::Codex(codex)))
        .unwrap();
    assert_eq!(message, "Fix f");
    let args = sb.read("args.txt");
    assert!(args.starts_with(&format!("exec|{COMMIT_PROMPT}\n\ndiff --git a/f.txt")));
}

#[test]
fn failures_and_missing_pieces() {
    let sb = Sandbox::new("fail");
    let git = sb.git();
    // 변경 없음.
    assert_eq!(
        git.generate_commit_message_with(Some(Agent::Claude(PathBuf::from("/bin/false")))),
        Err(GitError::LaunchFailed("커밋할 변경이 없어요".into()))
    );
    change(&sb);
    // CLI 없음.
    let err = git.generate_commit_message_with(None).unwrap_err();
    assert_eq!(err.to_string(), "claude 또는 codex CLI를 찾지 못했어요");
    // CLI 실패: 명령 이름과 stderr.
    let broken = sb.script("claude", "cat >/dev/null\necho 'not logged in' >&2\nexit 2");
    match git.generate_commit_message_with(Some(Agent::Claude(broken))) {
        Err(GitError::Failed {
            command,
            status,
            stderr,
            ..
        }) => {
            assert_eq!((command.as_str(), status), ("claude", 2));
            assert_eq!(stderr.trim(), "not logged in");
        }
        other => panic!("{other:?}"),
    }
    // 실행 파일이 아님.
    assert!(matches!(
        git.generate_commit_message_with(Some(Agent::Codex(
            Path::new("/nonexistent/codex").into()
        ))),
        Err(GitError::LaunchFailed(_))
    ));
}
