//! 노트 글쓰기 도우미 — 메모 하나를 두고 에이전트와 대화하고, 에이전트가 쓰는 요약을 메모에 기록한다.
//!
//! 흐름:
//! - `helper.start`: 실행 id(무작위 32자)를 만들고 `~/.local/share/deck/run/`(0700) 아래에 요약 초안 `thread-<id>.md`·
//!   하트비트 `hb-<id>` 를 0600 으로 만든 뒤, 워치독이 붙은 에이전트 명령을 앱 안에 두고 일회용 토큰을 돌려준다
//!   (세션 열기는 위임과 같은 `deck.startAgent`). 에이전트에게는 답할 때마다 요약 초안을 덮어쓰라고 지시한다.
//! - 세션 셸은 자기 PID 를 `helper-<id>.pid` 에 적고, 하트비트가 3분 넘게 그대로면(탭을 닫았거나 페이지가 죽음)
//!   에이전트와 셸을 스스로 끝내는 워치독을 띄운다(셸이 먼저 없어지면 워치독도 끝난다).
//! - `helper.tick`(페이지가 몇 초마다): 하트비트를 갱신하고 요약 초안·세션 생존을 돌려준다. 메모 저장은 페이지가 한다.
//! - `helper.end`: 세션(에이전트와 셸)을 끝내고 마지막 요약을 돌려준 뒤 실행 파일을 지운다.
//!
//! 실행 id 로만 파일을 찾으므로 페이지가 임의 경로·PID 를 넘길 수 없다.

use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use beamlink_git::delegate;
use beamlink_protocol::Json;

use super::bridge::BridgeError;
use super::delegate_api::{Launch, keep, new_token, resolve, stored_agents};

/// 요약 초안 읽기 한도.
const SUMMARY_LIMIT: u64 = 64 * 1024;
/// 페이지가 넘기는 메모·이전 요약 한도(프롬프트가 너무 커지지 않게).
const TEXT_LIMIT: usize = 32 * 1024;

fn s(text: &str) -> Json {
    Json::String(text.to_string())
}

fn text_of(value: &Json, key: &str) -> String {
    value
        .get(key)
        .and_then(Json::as_str)
        .unwrap_or_default()
        .to_string()
}

fn io(error: std::io::Error) -> BridgeError {
    BridgeError::new("io-failed", error.to_string())
}

/// 한 실행의 파일들.
struct RunPaths {
    dir: PathBuf,
    draft: PathBuf,
    heartbeat: PathBuf,
    pid: PathBuf,
}

fn run_paths(home: &Path, run: &str) -> Result<RunPaths, BridgeError> {
    if run.len() != 32 || !run.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(BridgeError::bad_args("run is invalid"));
    }
    let dir = home.join(".local/share/deck/run");
    Ok(RunPaths {
        draft: dir.join(format!("thread-{run}.md")),
        heartbeat: dir.join(format!("hb-{run}")),
        pid: dir.join(format!("helper-{run}.pid")),
        dir,
    })
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<(), BridgeError> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(io)?;
    file.write_all(bytes).map_err(io)
}

fn clipped(text: &str) -> &str {
    if text.len() <= TEXT_LIMIT {
        return text;
    }
    let mut end = TEXT_LIMIT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// 에이전트가 읽는 지시(영어). 메모·이전 요약은 사용자가 쓴 글이라 그대로 넣는다.
pub fn helper_prompt(memo: &str, earlier: &str, draft: &Path, note: Option<&Path>) -> String {
    let mut out = vec![
        "You are my writing partner for a memo in my notes. We talk in this terminal: answer my messages normally, \
in the language I write in."
            .to_string(),
        format!(
            "After EVERY reply, overwrite this file with a short Markdown bullet summary of the whole conversation so far: {}",
            draft.display()
        ),
        "Use one bullet per point, starting with a label such as \"Discussed:\" for topics and \"Decided:\" for \
conclusions (write the labels in the conversation's language). Put nothing else in that file, and do not edit any \
other file unless I ask."
            .to_string(),
    ];
    let memo = clipped(memo.trim());
    if !memo.is_empty() {
        out.push(String::new());
        out.push("The memo we continue from:".into());
        out.push(memo.to_string());
    }
    let earlier = clipped(earlier.trim());
    if !earlier.is_empty() {
        out.push(String::new());
        out.push("Summary of our earlier conversation on this memo:".into());
        out.push(earlier.to_string());
    }
    if let Some(note) = note {
        out.push(String::new());
        out.push(format!(
            "The whole note is at {}; read it for context, but do not change it.",
            note.display()
        ));
    }
    out.push(String::new());
    out.push(if memo.is_empty() {
        "Start by asking what I want to think through.".into()
    } else {
        "Start by asking how I want to continue from the memo.".into()
    });
    out.join("\n")
}

/// 세션 셸에서 에이전트보다 먼저 돌릴 구문: PID 를 적고, 하트비트가 3분 넘게 그대로면 에이전트와 셸을 끝내는 워치독.
/// 워치독은 두 번 띄워(서브셸 안 백그라운드) 셸의 자식이 아니고 작업 줄도 찍히지 않는다. sh·bash·zsh 공통.
pub fn watchdog(heartbeat: &Path, pid: &Path) -> String {
    let hb = delegate::shell_quote(&heartbeat.display().to_string());
    let pid = delegate::shell_quote(&pid.display().to_string());
    format!(
        "{{ BL_HB={hb}; touch \"$BL_HB\"; echo $$ > {pid}; ( ( while sleep 15; do kill -0 $$ 2>/dev/null || exit; \
[ -n \"$(find \"$BL_HB\" -mmin -3 2>/dev/null)\" ] || {{ rm -f \"$BL_HB\"; pkill -TERM -P $$ 2>/dev/null; kill -HUP $$; exit; }}; \
done ) >/dev/null 2>&1 & ); }} &&"
    )
}

/// `config` = deck 저장소 `agents`, `root` = 세션을 열 폴더(그 deck 탭의 프로젝트).
pub fn start(root: &Path, home: &Path, config: &Json, args: &Json) -> Result<Json, BridgeError> {
    let id = text_of(args, "agent");
    let (label, template) =
        resolve(config, &id).ok_or_else(|| BridgeError::bad_args("unknown agent"))?;
    delegate::check_template(&template).map_err(|e| BridgeError::new("bad-agent", e))?;
    let note = match args.get("file").and_then(Json::as_str) {
        Some(file) if matches!(args.get("withNote"), Some(Json::Bool(true))) => {
            let root = super::deck_api::notes_root(&home.display().to_string());
            Some(root.join(super::notes::check_file(file)?))
        }
        _ => None,
    };
    let run = new_token();
    let paths = run_paths(home, &run)?;
    let earlier = text_of(args, "summary");
    let prompt = helper_prompt(
        &text_of(args, "memo"),
        &earlier,
        &paths.draft,
        note.as_deref(),
    );
    // 프롬프트·옵션 파일 키는 폴더가 아니라 실행 id(같은 프로젝트의 위임 실행과 겹치지 않게).
    let files = delegate::write_run_files(
        home,
        Path::new(&format!("helper-{run}")),
        &prompt,
        &text_of(args, "model"),
        &text_of(args, "effort"),
    )
    .map_err(io)?;
    write_private(&paths.draft, earlier.trim().as_bytes())?;
    write_private(&paths.heartbeat, b"")?;
    // 셸의 `echo $$ >` 는 있는 파일의 권한을 그대로 둔다 — 0600 빈 파일을 먼저 둔다(빈 파일 = 아직 시작 전, VM 에서 잡음).
    write_private(&paths.pid, b"")?;
    let command = delegate::launch_command_with(
        &template,
        root,
        &files,
        &watchdog(&paths.heartbeat, &paths.pid),
    );
    let dir = root.display().to_string();
    let token = keep(Launch {
        command,
        dir: dir.clone(),
        folder: dir.clone(),
        root: dir,
        label: label.clone(),
        tag: Some(run.clone()),
        issue: None,
    });
    Ok(Json::Object(vec![
        ("token".into(), s(&token)),
        ("run".into(), s(&run)),
        ("agent".into(), s(&label)),
    ]))
}

fn read_summary(path: &Path) -> Option<String> {
    let meta = path.metadata().ok()?;
    if meta.len() > SUMMARY_LIMIT {
        return None;
    }
    std::fs::read_to_string(path)
        .ok()
        .map(|t| t.trim().to_string())
}

fn read_pid(path: &Path) -> Option<u32> {
    let pid: u32 = std::fs::read_to_string(path).ok()?.trim().parse().ok()?;
    (pid > 1).then_some(pid)
}

fn alive(pid: u32) -> bool {
    std::process::Command::new("/bin/kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// 하트비트를 갱신하고 요약·생존을 알린다. `started` = 셸이 PID 를 적었나(아직이면 세션이 뜨는 중).
pub fn tick(home: &Path, args: &Json) -> Result<Json, BridgeError> {
    let paths = run_paths(home, &text_of(args, "run"))?;
    // 워치독이 하트비트를 지웠으면 이미 끝난 실행이다(다시 만들지 않는다).
    let beating = std::fs::OpenOptions::new()
        .write(true)
        .open(&paths.heartbeat)
        .and_then(|f| f.set_modified(SystemTime::now()))
        .is_ok();
    let pid = read_pid(&paths.pid);
    let is_alive = beating && pid.is_none_or(alive);
    Ok(Json::Object(vec![
        (
            "summary".into(),
            read_summary(&paths.draft).map_or(Json::Null, |t| s(&t)),
        ),
        ("started".into(), Json::Bool(pid.is_some())),
        ("alive".into(), Json::Bool(is_alive)),
    ]))
}

/// 세션을 끝내고(에이전트 → 셸) 마지막 요약을 돌려준 뒤 실행 파일을 지운다.
pub fn end(home: &Path, args: &Json) -> Result<Json, BridgeError> {
    let paths = run_paths(home, &text_of(args, "run"))?;
    let run = text_of(args, "run");
    // 하트비트가 남아 있을 때만 PID 를 믿는다(워치독이 끝낸 뒤면 그 번호는 남의 프로세스일 수 있다).
    if paths.heartbeat.exists()
        && let Some(pid) = read_pid(&paths.pid)
        && alive(pid)
    {
        let pid = pid.to_string();
        let _ = std::process::Command::new("/usr/bin/pkill")
            .args(["-TERM", "-P", &pid])
            .status();
        let _ = std::process::Command::new("/bin/kill")
            .args(["-HUP", &pid])
            .status();
    }
    let summary = read_summary(&paths.draft);
    let key = delegate::folder_key(&format!("helper-{run}"));
    for path in [
        paths.draft,
        paths.heartbeat,
        paths.pid,
        paths.dir.join(format!("task-{key}.md")),
        paths.dir.join(format!("opts-{key}")),
    ] {
        let _ = std::fs::remove_file(path);
    }
    Ok(Json::Object(vec![(
        "summary".into(),
        summary.map_or(Json::Null, |t| s(&t)),
    )]))
}

fn home() -> Result<PathBuf, BridgeError> {
    std::env::var("HOME")
        .ok()
        .filter(|h| h.starts_with('/'))
        .map(PathBuf::from)
        .ok_or_else(|| BridgeError::new("no-home", "HOME is not set"))
}

/// verb 하나(막는다 — 호스트가 백그라운드에서 부른다).
pub fn dispatch(root: &Path, verb: &str, args: &Json) -> Result<Json, BridgeError> {
    match verb {
        "helper.start" => start(root, &home()?, &stored_agents(), args),
        "helper.tick" => tick(&home()?, args),
        "helper.end" => end(&home()?, args),
        other => Err(BridgeError::unknown_verb(other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json(text: &str) -> Json {
        beamlink_protocol::parse_json(text.as_bytes()).unwrap()
    }

    struct Dir(PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn temp(tag: &str) -> Dir {
        let dir = std::env::temp_dir().join(format!("bl-helper-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Dir(dir.canonicalize().unwrap())
    }

    #[test]
    fn prompt_mentions_draft_memo_and_earlier_summary() {
        let text = helper_prompt("idea", "- Discussed: x", Path::new("/r/thread-1.md"), None);
        assert!(text.contains("overwrite this file") && text.contains("/r/thread-1.md"));
        assert!(
            text.contains("The memo we continue from:\nidea") && text.contains("- Discussed: x")
        );
        assert!(text.ends_with("continue from the memo.") && !text.contains("whole note"));
        let fresh = helper_prompt(" ", "", Path::new("/d"), Some(Path::new("/n.md")));
        assert!(fresh.contains("whole note is at /n.md") && fresh.ends_with("think through."));
        assert!(clipped(&"가".repeat(20000)).len() <= TEXT_LIMIT);
    }

    #[test]
    fn start_tick_end_with_a_real_shell_and_watchdog() {
        let dir = temp("run");
        let home = dir.0.join("home");
        let config = json(
            r#"{"custom":[{"id":"c-1","name":"Echo","command":"printf '%s|%s' \"$BL_MODEL\" \"$(head -c 40 {file})\" > out; sleep 30"}]}"#,
        );
        let args = json(r#"{"agent":"c-1","model":"m1","memo":"hello","summary":"- Decided: a"}"#);
        let started = start(&dir.0, &home, &config, &args).unwrap();
        let token = started
            .get("token")
            .and_then(Json::as_str)
            .unwrap()
            .to_string();
        let run = started
            .get("run")
            .and_then(Json::as_str)
            .unwrap()
            .to_string();
        let launch = super::super::delegate_api::take(&token).unwrap();
        assert_eq!(launch.label, "Echo");
        let run_args = json(&format!(r#"{{"run":"{run}"}}"#));
        // 셸이 뜨기 전: 하트비트는 있고 PID 는 아직.
        let before = tick(&home, &run_args).unwrap();
        assert_eq!(before.get("started"), Some(&Json::Bool(false)));
        assert_eq!(
            before.get("summary").and_then(Json::as_str),
            Some("- Decided: a")
        );
        // 세션 셸 대신 sh 로 명령을 돌린다(백그라운드).
        let mut child = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(&launch.command)
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !dir.0.join("out").exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let out = std::fs::read_to_string(dir.0.join("out")).unwrap();
        assert!(out.starts_with("m1|You are my writing partner"), "{out}");
        let paths = run_paths(&home, &run).unwrap();
        std::fs::write(&paths.draft, "- Discussed: b\n").unwrap();
        let during = tick(&home, &run_args).unwrap();
        assert_eq!(during.get("started"), Some(&Json::Bool(true)));
        assert_eq!(during.get("alive"), Some(&Json::Bool(true)));
        {
            use std::os::unix::fs::PermissionsExt as _;
            for path in [&paths.pid, &paths.heartbeat, &paths.draft] {
                let mode = std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o600, "{}", path.display());
            }
        }
        assert_eq!(
            during.get("summary").and_then(Json::as_str),
            Some("- Discussed: b")
        );
        let ended = end(&home, &run_args).unwrap();
        assert_eq!(
            ended.get("summary").and_then(Json::as_str),
            Some("- Discussed: b")
        );
        let status = child.wait().unwrap();
        assert!(!status.success(), "셸이 끝내졌다");
        assert!(!paths.heartbeat.exists() && !paths.pid.exists() && !paths.draft.exists());
        assert_eq!(
            std::fs::read_dir(&paths.dir).unwrap().count(),
            0,
            "실행 파일을 다 지운다"
        );
        // 끝난 실행: 살아 있지 않다.
        assert_eq!(
            tick(&home, &run_args).unwrap().get("alive"),
            Some(&Json::Bool(false))
        );
    }

    #[test]
    fn bad_input_is_refused() {
        let dir = temp("bad");
        for run in [r#"{"run":"../x"}"#, r#"{}"#, r#"{"run":"zz"}"#] {
            assert_eq!(tick(&dir.0, &json(run)).unwrap_err().code, "bad-args");
            assert_eq!(end(&dir.0, &json(run)).unwrap_err().code, "bad-args");
        }
        assert_eq!(
            start(&dir.0, &dir.0, &Json::Null, &json(r#"{"agent":"nope"}"#))
                .unwrap_err()
                .code,
            "bad-args"
        );
        let escape = json(r#"{"agent":"claude","file":"../../etc/x.md","withNote":true}"#);
        assert!(start(&dir.0, &dir.0, &Json::Null, &escape).is_err());
    }

    #[test]
    fn watchdog_text_quotes_paths() {
        let w = watchdog(Path::new("/h o/hb-1"), Path::new("/h o/p"));
        assert!(
            w.starts_with("{ BL_HB='/h o/hb-1';")
                && w.contains("echo $$ > '/h o/p';")
                && w.ends_with("} &&")
        );
        assert!(w.contains("-mmin -3") && w.contains("pkill -TERM -P $$"));
    }

    /// 하트비트가 끊기면 워치독이 에이전트와 셸을 끝낸다(간격만 15초 → 1초로 줄여 실제로 돌린다, sh·zsh).
    #[test]
    fn watchdog_ends_the_shell_when_the_heartbeat_stops() {
        let dir = temp("dog");
        let hb = dir.0.join("hb");
        let pid = dir.0.join("pid");
        for shell in ["/bin/sh", "/bin/zsh"] {
            let command = format!(
                "{} sleep 30",
                watchdog(&hb, &pid).replace("sleep 15", "sleep 1")
            );
            let mut child = std::process::Command::new(shell)
                .arg("-c")
                .arg(&command)
                .spawn()
                .unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !pid.exists() && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            // 10분 전에 마지막으로 뛴 것으로.
            let old = SystemTime::now() - std::time::Duration::from_secs(600);
            std::fs::OpenOptions::new()
                .write(true)
                .open(&hb)
                .unwrap()
                .set_modified(old)
                .unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
            let mut ended = false;
            while std::time::Instant::now() < deadline {
                if child.try_wait().unwrap().is_some() {
                    ended = true;
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            // 이미 끝났으면 kill 은 아무 일도 안 한다 — 어느 쪽이든 거둔다.
            let _ = child.kill();
            let _ = child.wait();
            assert!(ended, "{shell}: 워치독이 셸을 끝내야 한다");
            assert!(!hb.exists(), "{shell}: 하트비트를 지운다");
            let _ = std::fs::remove_file(&pid);
        }
    }
}
