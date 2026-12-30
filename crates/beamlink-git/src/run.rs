//! 하위 프로세스 실행기(현행 Swift `ProcessRunner`)와 git 실행 규칙(Swift `GitClient.run`).
//!
//! - 셸을 거치지 않는다: 인자는 실행 파일에 그대로 간다.
//! - 입력이 없으면 표준 입력은 닫힌 장치(null)다. 입력이 있으면 별도 스레드가 쓰고 닫는다.
//! - 시간 제한을 넘기면 프로세스를 끝내고 [`GitError::TimedOut`]. 자식이 끝났어도 손자 프로세스가
//!   출력 파이프를 붙잡고 있으면 같은 마감 시각까지만 기다린다(창이 멈추지 않게).
//! - 환경은 부모 환경 위에 덮어쓴다.

use std::ffi::OsStr;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// 로컬 명령 기본 시간 제한(Swift `GitClient.run` 기본값).
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
/// 원격과 통신하는 명령(push·pull·fetch)과 워크트리 추가·삭제.
pub const REMOTE_TIMEOUT: Duration = Duration::from_secs(120);
/// 저장소 위치 조회(`rev-parse --show-toplevel`)·무시 판정.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(10);

/// 끝난 하위 프로세스 하나의 결과.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    /// 종료 코드. 시그널로 끝났으면 시그널 번호(Swift `terminationStatus`).
    pub status: i32,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

impl Output {
    /// 표준 출력을 UTF-8 로(잘못된 바이트는 대체 문자).
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    pub fn succeeded(&self) -> bool {
        self.status == 0
    }
}

/// Swift `ProcessRunnerError` 의 세 갈래 + 실행 전에 거절한 입력.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitError {
    /// 실행 파일을 띄우지 못함: `"<실행 파일>: <이유>"`.
    LaunchFailed(String),
    /// 시간 제한 초과: 실행한 명령 줄.
    TimedOut(String),
    /// 0 이 아닌 종료 코드.
    Failed {
        command: String,
        status: i32,
        stderr: String,
    },
    /// git 에 넘기지 않고 거절한 입력(옵션으로 읽힐 이름, 해시가 아닌 값 등): 이유 문장.
    Rejected(String),
}

/// 화면에 보일 문장(Swift `GitPanelModel.describe`): git 이 남긴 오류가 있으면 그것, 없으면 명령 이름.
impl std::fmt::Display for GitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GitError::LaunchFailed(message) | GitError::Rejected(message) => f.write_str(message),
            GitError::TimedOut(command) => write!(f, "{command} 시간 초과"),
            GitError::Failed {
                command, stderr, ..
            } => {
                if stderr.is_empty() {
                    write!(f, "{command} 실패")
                } else {
                    f.write_str(stderr)
                }
            }
        }
    }
}

impl std::error::Error for GitError {}

fn command_line<S: AsRef<OsStr>>(head: &str, args: &[S]) -> String {
    std::iter::once(head.to_string())
        .chain(
            args.iter()
                .map(|a| a.as_ref().to_string_lossy().into_owned()),
        )
        .collect::<Vec<_>>()
        .join(" ")
}

/// 명령 하나를 실행하고 출력을 모은다(종료 코드는 판단하지 않는다).
pub fn run_process<S: AsRef<OsStr>>(
    executable: &Path,
    args: &[S],
    dir: Option<&Path>,
    input: Option<&[u8]>,
    env: &[(String, String)],
    timeout: Duration,
) -> Result<Output, GitError> {
    let deadline = Instant::now() + timeout;
    let mut command = Command::new(executable);
    command
        .args(args)
        .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = dir {
        command.current_dir(dir);
    }
    /* 띄우기 직렬화
     * 변경 전 정책: 스레드마다 바로 spawn 했다.
     * 변경 후 정책: 이 모듈의 spawn 은 프로세스 전체 잠금(SPAWN) 안에서 한 번에 하나씩 한다.
     * 변경 이유: macOS 표준 라이브러리는 pipe() 뒤에 FD_CLOEXEC 를 따로 건다. 그 사이 다른 스레드가 자식을
     *   띄우면 입력 파이프 쓰기 끝이 그 자식에 새어, 입력을 받는 자식(cat 등)이 EOF 를 못 받고 시간 제한까지
     *   멈췄다(전체 시험에서 collects_output_and_feeds_input 이 5초 제한으로 실패, 2026-12-06 재현).
     * 영향 범위: run_process 로 띄우는 모든 git·도구 명령의 시작 순간만 직렬화(실행·대기는 병렬 그대로).
     *   이 모듈 밖의 spawn 과의 경합은 막지 못한다. */
    static SPAWN: Mutex<()> = Mutex::new(());
    let mut child = {
        let _guard = SPAWN
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        command.spawn()
    }
    .map_err(|e| GitError::LaunchFailed(format!("{}: {e}", executable.display())))?;

    // 출력 두 줄기를 각자 끝까지 읽는다(한쪽이 가득 차 자식이 멈추지 않게).
    let (tx, rx) = mpsc::channel::<(bool, Vec<u8>)>();
    for (is_out, pipe) in [
        (
            true,
            child
                .stdout
                .take()
                .map(|p| Box::new(p) as Box<dyn Read + Send>),
        ),
        (
            false,
            child
                .stderr
                .take()
                .map(|p| Box::new(p) as Box<dyn Read + Send>),
        ),
    ] {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut buf);
            }
            let _ = tx.send((is_out, buf));
        });
    }
    drop(tx);
    if let (Some(bytes), Some(mut stdin)) = (input, child.stdin.take()) {
        let bytes = bytes.to_vec();
        std::thread::spawn(move || {
            let _ = stdin.write_all(&bytes);
        });
    }

    let timed_out = || GitError::TimedOut(command_line(&executable.display().to_string(), args));
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(GitError::LaunchFailed(format!(
                    "{}: {e}",
                    executable.display()
                )));
            }
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(timed_out());
        }
        std::thread::sleep(Duration::from_millis(5));
    };

    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    for _ in 0..2 {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok((true, bytes)) => stdout = bytes,
            Ok((false, bytes)) => stderr = bytes,
            Err(mpsc::RecvTimeoutError::Timeout) => return Err(timed_out()),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    use std::os::unix::process::ExitStatusExt;
    Ok(Output {
        status: status.code().or(status.signal()).unwrap_or(-1),
        stdout,
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    })
}

/// PATH 와 흔한 설치 위치(Homebrew·로컬)에서 실행 파일을 찾는다(Swift `ProcessRunner.locate`).
/// GUI 앱은 아주 짧은 PATH 로 뜨기 때문이다.
pub fn locate(name: &str) -> Option<PathBuf> {
    let home = std::env::var("HOME").unwrap_or_default();
    let path = std::env::var("PATH").unwrap_or_default();
    let mut dirs: Vec<String> = path
        .split(':')
        .filter(|d| !d.is_empty())
        .map(str::to_string)
        .collect();
    dirs.extend(
        ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"]
            .iter()
            .map(|d| d.to_string()),
    );
    dirs.extend(
        [".local/bin", ".cargo/bin", ".bun/bin"]
            .iter()
            .map(|d| format!("{home}/{d}")),
    );
    dirs.into_iter()
        .map(|d| Path::new(&d).join(name))
        .find(|candidate| is_executable(candidate))
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// 쓸 git(한 번 찾고 기억). 못 찾으면 `/usr/bin/git`.
pub fn git_path() -> &'static Path {
    static GIT: OnceLock<PathBuf> = OnceLock::new();
    GIT.get_or_init(|| locate("git").unwrap_or_else(|| PathBuf::from("/usr/bin/git")))
}

/// 저장소 하나에 대한 git 실행기(Swift `GitClient`).
#[derive(Debug, Clone)]
pub struct Git {
    root: PathBuf,
    git: PathBuf,
    env: Vec<(String, String)>,
}

impl Git {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            git: git_path().to_path_buf(),
            // 앱 안에서는 절대 묻지 않는다(자격 증명 도우미·편집기).
            env: vec![
                ("GIT_TERMINAL_PROMPT".into(), "0".into()),
                ("GIT_EDITOR".into(), "true".into()),
                ("GIT_OPTIONAL_LOCKS".into(), "0".into()),
            ],
        }
    }

    /// 환경 변수 하나를 더한다(시험에서 사용자 git 설정을 떼어낼 때).
    pub fn with_env(mut self, key: &str, value: &str) -> Self {
        self.env.retain(|(k, _)| k != key);
        self.env.push((key.to_string(), value.to_string()));
        self
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 이 실행기가 하위 프로세스에 덧씌우는 환경(묻지 않음 3종 + 시험용 격리).
    pub(crate) fn env(&self) -> &[(String, String)] {
        &self.env
    }

    /// 실행하고 종료 코드를 판단하지 않는다(`diff --no-index` 처럼 1 이 정상인 명령).
    pub fn run_unchecked<S: AsRef<OsStr>>(
        &self,
        args: &[S],
        input: Option<&[u8]>,
        timeout: Duration,
    ) -> Result<Output, GitError> {
        run_process(&self.git, args, Some(&self.root), input, &self.env, timeout)
    }

    /// 실행하고 0 이 아니면 [`GitError::Failed`](명령 줄은 `git …`, 오류는 앞뒤 공백을 뗀 stderr).
    pub fn run_with<S: AsRef<OsStr>>(
        &self,
        args: &[S],
        input: Option<&[u8]>,
        timeout: Duration,
    ) -> Result<Output, GitError> {
        let output = self.run_unchecked(args, input, timeout)?;
        if output.succeeded() {
            Ok(output)
        } else {
            Err(GitError::Failed {
                command: command_line("git", args),
                status: output.status,
                stderr: output.stderr.trim().to_string(),
            })
        }
    }

    /// 입력 없이, 기본 시간 제한으로.
    pub fn run<S: AsRef<OsStr>>(&self, args: &[S]) -> Result<Output, GitError> {
        self.run_with(args, None, DEFAULT_TIMEOUT)
    }
}

/// `path` 를 품은 저장소의 꼭대기(Swift `GitClient.repositoryRoot`, 10초). 저장소 밖이면 None.
pub fn repository_root(path: &Path) -> Option<PathBuf> {
    let output = Git::new(path)
        .run_with(&["rev-parse", "--show-toplevel"], None, LOOKUP_TIMEOUT)
        .ok()?;
    let text = output.text();
    let top = text.trim();
    (!top.is_empty()).then(|| PathBuf::from(top))
}

/// `parent` 저장소가 `path` 를 무시하는지(`check-ignore -q` 가 0). git 을 못 돌리거나 저장소가 아니면
/// 무시하지 않은 것으로 본다.
pub fn is_ignored(parent: &Path, path: &Path) -> bool {
    Git::new(parent)
        .run_with(
            &[
                OsStr::new("check-ignore"),
                OsStr::new("-q"),
                path.as_os_str(),
            ],
            None,
            LOOKUP_TIMEOUT,
        )
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collects_output_and_feeds_input() {
        let out = run_process(
            Path::new("/bin/cat"),
            &[] as &[&str],
            None,
            Some(b"hello\0world"),
            &[],
            Duration::from_secs(5),
        )
        .unwrap();
        assert!(out.succeeded());
        assert_eq!(out.stdout, b"hello\0world");
    }

    #[test]
    fn input_less_runs_get_a_closed_stdin() {
        // 입력이 없으면 cat 은 바로 EOF 를 보고 끝난다(기다리지 않는다).
        let started = Instant::now();
        let out = run_process(
            Path::new("/bin/cat"),
            &[] as &[&str],
            None,
            None,
            &[],
            Duration::from_secs(5),
        )
        .unwrap();
        assert!(out.stdout.is_empty());
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn times_out_and_kills() {
        let started = Instant::now();
        let err = run_process(
            Path::new("/bin/sleep"),
            &["5"],
            None,
            None,
            &[],
            Duration::from_millis(200),
        )
        .unwrap_err();
        assert_eq!(err, GitError::TimedOut("/bin/sleep 5".into()));
        assert_eq!(err.to_string(), "/bin/sleep 5 시간 초과");
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn a_grandchild_holding_the_pipe_does_not_hang_past_the_deadline() {
        // 자식 sh 는 바로 끝나지만 뒤로 돌린 sleep 이 출력 파이프를 쥐고 있다.
        let started = Instant::now();
        let err = run_process(
            Path::new("/bin/sh"),
            &["-c", "sleep 5 & exit 0"],
            None,
            None,
            &[],
            Duration::from_millis(300),
        )
        .unwrap_err();
        assert!(matches!(err, GitError::TimedOut(_)));
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn launch_failure_and_environment_and_exit_status() {
        let err = run_process(
            Path::new("/nonexistent/tool"),
            &[] as &[&str],
            None,
            None,
            &[],
            Duration::from_secs(1),
        )
        .unwrap_err();
        assert!(matches!(&err, GitError::LaunchFailed(m) if m.starts_with("/nonexistent/tool: ")));
        let out = run_process(
            Path::new("/bin/sh"),
            &["-c", "printf %s \"$BL_X\"; echo oops >&2; exit 3"],
            None,
            None,
            &[("BL_X".into(), "value".into())],
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(out.status, 3);
        assert_eq!(out.text(), "value");
        assert_eq!(out.stderr, "oops\n");
    }

    #[test]
    fn failure_text_follows_the_panel_rule() {
        let failed = |stderr: &str| GitError::Failed {
            command: "git push".into(),
            status: 1,
            stderr: stderr.into(),
        };
        assert_eq!(failed("").to_string(), "git push 실패");
        assert_eq!(failed("rejected").to_string(), "rejected");
        assert_eq!(GitError::LaunchFailed("x: y".into()).to_string(), "x: y");
    }

    #[test]
    fn finds_git_and_sets_the_no_prompt_environment() {
        assert!(is_executable(git_path()));
        let dir = std::env::temp_dir();
        let out = Git::new(&dir).run(&["var", "GIT_EDITOR"]).expect("git var");
        assert_eq!(out.text().trim(), "true");
        // 실패는 `git <인자>` 명령 줄과 다듬은 stderr.
        let err = Git::new(&dir)
            .run(&["definitely-not-a-command"])
            .unwrap_err();
        match err {
            GitError::Failed {
                command, stderr, ..
            } => {
                assert_eq!(command, "git definitely-not-a-command");
                assert!(!stderr.is_empty() && stderr == stderr.trim());
            }
            other => panic!("{other:?}"),
        }
    }
}
