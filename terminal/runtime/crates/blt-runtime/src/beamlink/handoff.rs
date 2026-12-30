//! 런타임 무중단 교체.
//!
//! 실행 중인 런타임이 새 바이너리로 `exec` 한다. pid 가 그대로라 pane 의 자식(셸)은 계속 이 프로세스의 자식이다.
//! 넘기는 것:
//! - runtime.sock·gui.sock 리슨 fd(인자 `--inherit-listen`·`--inherit-gui`, CLOEXEC 를 풀어 둔다),
//! - 터미널마다 PTY 마스터 복제 fd·자식 pid·상태 토큰·칸 픽셀·크기와 이름·명령·폴더·터미널 상태(파일 `--handoff`).
//!
//! 연결돼 있던 클라이언트 소켓은 exec 때 닫힌다(CLOEXEC) — 앱·Host 는 런타임이 바뀌었을 때처럼 다시 붙고, 리슨
//! 소켓이 살아 있어 바로 붙는다. exec 가 실패하면 fd 를 다시 CLOEXEC 로 돌리고 옛 런타임이 그대로 계속 돈다.
//! 새 런타임의 터미널(ghostty)은 새로 만든다. 모드(대체 화면·마우스·붙여넣기·키보드 …)는 프로그램이 시작할 때 한 번만
//! 켜므로 글자열로 넘겨 먼저 켜 둔다. 전체 화면 프로그램은 화면 내용도 넘긴다(바뀐 칸만 그리는 프로그램은 빈 화면을
//! 채우지 않는다). 본 화면의 줄은 저장된 스크롤백으로 돌아온다. 그림은 넘기지 않는다. 마지막에 SIGWINCH 로 다시
//! 그리게 한다.

use std::io;
use std::os::fd::RawFd;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// 인계 파일 형식 판(바뀌면 새 런타임이 옛 파일을 읽지 않고 복원으로 넘어간다).
pub const HANDOFF_VERSION: u32 = 1;

/// 인계 파일 이름(state dir 안).
const HANDOFF_FILE: &str = "handoff.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffTerminal {
    pub id: String,
    pub label: String,
    pub command: Option<String>,
    pub cwd: String,
    pub cols: u16,
    pub rows: u16,
    pub master_fd: RawFd,
    pub child_pid: u32,
    pub status_token: String,
    pub cell_px: (u32, u32),
    /// 터미널 상태(VT 글자열, `PaneTerminal::handoff_state_ansi`). 이 칸이 없던 런타임이 쓴 파일이면 비어 있다.
    #[serde(default)]
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffFile {
    pub version: u32,
    /// 넘기기 전 런타임의 pid(같은 프로세스인지 확인용 — exec 는 pid 를 바꾸지 않는다).
    pub pid: u32,
    pub terminals: Vec<HandoffTerminal>,
}

pub fn handoff_path(state_dir: &Path) -> PathBuf {
    state_dir.join(HANDOFF_FILE)
}

/// 파일을 원자적으로 쓴다(임시 파일 → 이름 바꾸기).
pub fn write(state_dir: &Path, file: &HandoffFile) -> io::Result<PathBuf> {
    let path = handoff_path(state_dir);
    let tmp = state_dir.join(format!("{HANDOFF_FILE}.tmp"));
    let bytes = serde_json::to_vec(file).map_err(io::Error::other)?;
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, &path)?;
    Ok(path)
}

/// 읽고 지운다. 이 프로세스가 넘긴 것이 아니면(pid 다름·판 다름) 버린다.
pub fn take(path: &Path) -> Option<HandoffFile> {
    let bytes = std::fs::read(path).ok();
    let _ = std::fs::remove_file(path);
    let file: HandoffFile = serde_json::from_slice(&bytes?).ok()?;
    (file.version == HANDOFF_VERSION && file.pid == std::process::id()).then_some(file)
}

/// fd 들을 다음 exec 에 넘기거나(true) 다시 닫히게(false) 한다. 실패한 fd 는 건너뛰고 개수를 돌려준다.
pub fn set_inheritable(fds: &[RawFd], inheritable: bool) -> usize {
    fds.iter()
        .filter(|fd| blt_pty::set_fd_inheritable(**fd, inheritable).is_ok())
        .count()
}

/// 이 런타임 실행 파일의 정체(경로·크기·수정 시각) — 시작할 때 한 번 잰다. 앱이 번들 런타임 파일과 비교해
/// 다르면 교체를 요청한다(crate 버전은 릴리스마다 바뀌지 않을 수 있어 파일로 본다).
pub fn binary_identity() -> &'static Value {
    static IDENTITY: OnceLock<Value> = OnceLock::new();
    IDENTITY.get_or_init(|| {
        let Ok(path) = std::env::current_exe() else {
            return Value::Null;
        };
        let Ok(meta) = std::fs::metadata(&path) else {
            return json!({ "path": path.display().to_string() });
        };
        json!({
            "path": path.display().to_string(),
            "size": meta.len(),
            "mtime": mtime_secs(&meta),
        })
    })
}

fn mtime_secs(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs())
}

/// 교체 대상 바이너리 확인: 절대 경로의 실행 파일이고 `--help` 로 실제로 뜨는지(서명·아키텍처 문제를 exec 전에 거른다).
pub fn check_binary(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    if !path.is_absolute() {
        return Err("binary must be an absolute path".to_owned());
    }
    let meta = std::fs::metadata(path).map_err(|err| format!("binary unavailable: {err}"))?;
    if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
        return Err("binary is not an executable file".to_owned());
    }
    let mut child = std::process::Command::new(path)
        .arg("--help")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|err| format!("binary does not start: {err}"))?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => return Err(format!("binary --help failed ({status})")),
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("binary --help did not finish".to_owned());
            }
            Err(err) => return Err(format!("binary check failed: {err}")),
        }
    }
}

/// exec 에 줄 인자: 지금 인자에서 이전 인계 인자를 빼고 새 인계 인자를 붙인다.
pub fn exec_args(
    current: &[String],
    handoff: &Path,
    listen_fd: Option<RawFd>,
    gui_fd: Option<RawFd>,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut skip = false;
    for arg in current {
        if skip {
            skip = false;
            continue;
        }
        if matches!(arg.as_str(), "--handoff" | "--inherit-listen" | "--inherit-gui") {
            skip = true;
            continue;
        }
        out.push(arg.clone());
    }
    out.push("--handoff".to_owned());
    out.push(handoff.display().to_string());
    if let Some(fd) = listen_fd {
        out.push("--inherit-listen".to_owned());
        out.push(fd.to_string());
    }
    if let Some(fd) = gui_fd {
        out.push("--inherit-gui".to_owned());
        out.push(fd.to_string());
    }
    out
}

/*
 * 안전장치: 인계 없이 다시 시작될 때 에이전트 이어 하기
 *
 * 변경 전 정책 - 재부팅·인계 실패로 새 셸만 복원되면, 저장한 실행 명령이 없는 터미널은 빈 셸로 돌아왔고 그 안에서
 *   돌던 에이전트 대화는 끝났다.
 * 변경 후 정책 - 저장할 때 돌던 에이전트가 claude·codex·xita 면 그 CLI 의 이어 하기 명령을 넣는다:
 *   claude --continue(그 폴더의 최근 대화), codex resume --last(최근 세션), xita -s <그 폴더에서 가장 최근에 쓴 세션>.
 *   그 밖의 에이전트·찾을 수 없는 XITA 세션은 지금처럼 빈 셸.
 * 변경 이유 - 업데이트·재시작 뒤에도 하던 작업으로 바로 돌아오게(2026-12-16).
 * 영향 범위 - 인계로 이어받지 못한 복원 터미널 중 실행 명령이 없는 것만.
 */
pub fn agent_resume_command(agent: &str, cwd: &str, home: Option<&str>) -> Option<String> {
    match agent {
        "claude" => Some("claude --continue".to_owned()),
        "codex" => Some("codex resume --last".to_owned()),
        "xita" => latest_xita_session(Path::new(home?).join(".xita/sessions").as_path(), cwd)
            .map(|id| format!("xita -s {id}")),
        _ => None,
    }
}

/// `sessions/<id>/cwd` 가 `cwd` 인 세션 가운데 기록(`session.v1.jsonl`)을 가장 최근에 쓴 것.
fn latest_xita_session(sessions: &Path, cwd: &str) -> Option<String> {
    let wanted = cwd.trim_end_matches('/');
    std::fs::read_dir(sessions)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let dir = entry.path();
            let id = dir.file_name()?.to_str()?.to_owned();
            // 셸에 넣는 글자라 id 모양만 받는다(16진 11자 `-` 16진 6자).
            let shaped = id.len() == 18
                && id.char_indices().all(|(i, c)| if i == 11 { c == '-' } else { c.is_ascii_hexdigit() });
            if !shaped {
                return None;
            }
            let saved = std::fs::read_to_string(dir.join("cwd")).ok()?;
            if saved.trim().trim_end_matches('/') != wanted {
                return None;
            }
            let written = std::fs::metadata(dir.join("session.v1.jsonl")).ok()?.modified().ok()?;
            Some((written, id))
        })
        .max()
        .map(|(_, id)| id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agents_resume_with_their_own_continue_commands() {
        assert_eq!(agent_resume_command("claude", "/p", None).as_deref(), Some("claude --continue"));
        assert_eq!(agent_resume_command("codex", "/p", None).as_deref(), Some("codex resume --last"));
        assert_eq!(agent_resume_command("kiro", "/p", None), None);
        assert_eq!(agent_resume_command("xita", "/p", None), None, "no home, no session");

        let home = std::env::temp_dir().join(format!("bl-resume-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let session = |id: &str, cwd: &str| {
            let dir = home.join(".xita/sessions").join(id);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("cwd"), cwd).unwrap();
            std::fs::write(dir.join("session.v1.jsonl"), "{}").unwrap();
            std::thread::sleep(std::time::Duration::from_millis(1100));
        };
        session("1a242a57e1c-b60d02", "/work/app\n");
        session("1a242a57e1c-b60d03", "/other");
        session("1a242a57e1c-b60d04", "/work/app/");
        session("not-an-id", "/work/app");
        let home_str = home.to_str().unwrap();
        assert_eq!(
            agent_resume_command("xita", "/work/app", Some(home_str)).as_deref(),
            Some("xita -s 1a242a57e1c-b60d04"),
            "the newest session of that folder"
        );
        assert_eq!(agent_resume_command("xita", "/nowhere", Some(home_str)), None);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn exec_args_replace_the_previous_handoff() {
        let current: Vec<String> = [
            "--state-dir", "/s", "--ipc", "socket", "--socket-path", "/s/runtime.sock",
            "--handoff", "/old", "--inherit-listen", "3", "--inherit-gui", "4",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(
            exec_args(&current, Path::new("/s/handoff.json"), Some(5), None),
            [
                "--state-dir", "/s", "--ipc", "socket", "--socket-path", "/s/runtime.sock",
                "--handoff", "/s/handoff.json", "--inherit-listen", "5",
            ]
        );
    }

    #[test]
    fn a_handoff_file_is_read_once_and_only_by_the_same_process() {
        let dir = std::env::temp_dir().join(format!("bl-handoff-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = HandoffFile {
            version: HANDOFF_VERSION,
            pid: std::process::id(),
            terminals: vec![HandoffTerminal {
                id: "w1".into(),
                label: "dev".into(),
                command: Some("ssh dev".into()),
                cwd: "/tmp".into(),
                cols: 120,
                rows: 30,
                master_fd: 9,
                child_pid: 4242,
                status_token: "ab".into(),
                cell_px: (16, 34),
                state: "\x1b[?1049h\x1b[?1003h\x1b[>1u".into(),
            }],
        };
        let path = write(&dir, &file).unwrap();
        assert_eq!(take(&path), Some(file.clone()));
        assert!(!path.exists(), "read once");
        // `state` 를 모르던 런타임이 쓴 파일도 읽는다 — 버리면 살아 있는 셸을 모두 잃는다.
        let mut old = serde_json::to_value(&file).unwrap();
        old["terminals"][0].as_object_mut().unwrap().remove("state");
        std::fs::write(&path, old.to_string()).unwrap();
        let read = take(&path).expect("older handoff file");
        assert_eq!(read.terminals[0].child_pid, 4242);
        assert_eq!(read.terminals[0].state, "");
        let other = HandoffFile { pid: file.pid + 1, ..file };
        let path = write(&dir, &other).unwrap();
        assert_eq!(take(&path), None, "another process's handoff is ignored");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_an_absolute_runnable_binary_passes() {
        assert!(check_binary(Path::new("relative/bin")).is_err());
        assert!(check_binary(Path::new("/nonexistent/beamlink-terminal-runtime")).is_err());
        assert!(check_binary(Path::new("/etc/hosts")).is_err(), "not executable");
        assert!(check_binary(Path::new("/usr/bin/false")).is_err(), "--help fails");
        assert!(check_binary(Path::new("/bin/echo")).is_ok());
    }
}
