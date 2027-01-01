//! 실행 중인 에이전트 프로세스에서 어느 터미널이 어느 세션인지 알아낸다.
//!
//! 런타임은 pane 마다 환경에 `BEAMLINK_TERMINAL_ID` 를 넣는다. 에이전트 프로세스의 환경에서 그 값만 꺼내고(나머지는
//! 버린다), 세션은 Claude Code 는 `~/.claude/sessions/<pid>.json`, XITA 는 실행 인자(`-s <세션>`)로 안다.

use std::collections::HashMap;
use std::path::Path;

use beamlink_protocol::{Json, parse_json};

use super::subagents::is_session_id;

const TERMINAL_ENV: &[u8] = b"BEAMLINK_TERMINAL_ID=";
/// 프로세스 기록 파일 한도.
const RECORD_LIMIT: u64 = 256 * 1024;

struct Process {
    args: Vec<String>,
    /// 이 프로세스가 도는 BeamLink 터미널.
    terminal: Option<String>,
}

/// `KERN_PROCARGS2` 의 내용: 인자 수(i32), 실행 경로, 0 채움, 인자들, 환경 변수들(모두 0 으로 끝남).
fn parse_process(buffer: &[u8]) -> Option<Process> {
    let count = i32::from_ne_bytes(buffer.get(..4)?.try_into().ok()?);
    let rest = &buffer[4..];
    let path_end = rest.iter().position(|b| *b == 0)?;
    let args_at = path_end + rest[path_end..].iter().position(|b| *b != 0)?;
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    let mut strings = rest[args_at..].split(|b| *b == 0);
    let args = strings
        .by_ref()
        .take(usize::try_from(count).ok()?)
        .map(text)
        .collect();
    let terminal = strings
        .take_while(|s| !s.is_empty())
        .find_map(|s| s.strip_prefix(TERMINAL_ENV))
        .filter(|id| !id.is_empty())
        .map(text);
    Some(Process { args, terminal })
}

#[allow(unsafe_code)]
fn process(pid: i32) -> Option<Process> {
    let mut name = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let mut size: libc::size_t = 0;
    // SAFETY: 세 칸짜리 이름과 크기 칸만 넘긴다. 첫 부름은 크기를 묻고, 둘째는 그 크기의 버퍼에 쓴다.
    unsafe {
        let null = std::ptr::null_mut();
        if libc::sysctl(name.as_mut_ptr(), 3, null, &mut size, null, 0) != 0 || size == 0 {
            return None;
        }
        let mut buffer = vec![0u8; size];
        let out = buffer.as_mut_ptr().cast();
        if libc::sysctl(name.as_mut_ptr(), 3, out, &mut size, null, 0) != 0 {
            return None;
        }
        buffer.truncate(size);
        parse_process(&buffer)
    }
}

/// 이름이 `wanted` 인 프로세스들.
#[allow(unsafe_code)]
fn pids_named(wanted: &str) -> Vec<i32> {
    // SAFETY: 버퍼와 그 바이트 수를 넘긴다. 돌아오는 값은 채운 개수(이름은 글자 수)이고 버퍼를 넘지 않게 자른다.
    unsafe {
        let count = libc::proc_listallpids(std::ptr::null_mut(), 0);
        let Ok(count) = usize::try_from(count) else {
            return Vec::new();
        };
        // 묻는 사이에 늘어난 것까지.
        let mut pids = vec![0i32; count + 64];
        let bytes = std::mem::size_of_val(pids.as_slice()) as libc::c_int;
        let filled = libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes);
        pids.truncate(usize::try_from(filled).unwrap_or(0));
        pids.retain(|pid| {
            let mut name = [0u8; 64];
            let length = libc::proc_name(*pid, name.as_mut_ptr().cast(), name.len() as u32);
            let length = usize::try_from(length).unwrap_or(0).min(name.len());
            *pid > 0 && &name[..length] == wanted.as_bytes()
        });
        pids
    }
}

/// 터미널에서 도는 Claude Code 세션.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeSession {
    pub session: String,
    /// 기록 폴더를 정하는 작업 폴더.
    pub cwd: String,
}

/// 기록 한 건: (pid, 시작 시각, 세션). 다른 프로그램이 부린 것(`sdk-…`)은 그 터미널의 에이전트가 아니다.
fn claude_record(record: &Json) -> Option<(i32, i128, ClaudeSession)> {
    let text = |key: &str| record.get(key).and_then(Json::as_str);
    if text("entrypoint").is_some_and(|by| by.starts_with("sdk")) {
        return None;
    }
    let session = text("sessionId").filter(|id| {
        !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })?;
    let pid = record.get("pid").and_then(Json::integer)?;
    Some((
        i32::try_from(pid).ok().filter(|pid| *pid > 0)?,
        record
            .get("startedAt")
            .and_then(Json::integer)
            .unwrap_or_default(),
        ClaudeSession {
            session: session.to_string(),
            cwd: text("cwd")?.to_string(),
        },
    ))
}

/*
 * 터미널마다의 에이전트 세션
 *
 * 변경 전 정책 - Claude Code 는 터미널의 작업 폴더에서 가장 최근 세션을 그 터미널의 것으로 보았다. 같은 폴더에 Claude
 *   터미널이 둘 이상이면 가릴 수 없어 하위 작업을 보이지 않았다. XITA 는 보이는 화면의 세션 id 로만 알았다.
 * 변경 후 정책 - 실행 중인 프로세스의 터미널과 세션을 그대로 쓴다. 알 수 없을 때만(기록을 남기지 않는 옛 Claude Code)
 *   예전 규칙으로 돌아간다. XITA 는 화면에서 못 찾았을 때 실행 인자의 세션을 쓴다.
 * 변경 이유 - 같은 폴더에서 에이전트를 여럿 돌리는 일이 흔하다.
 * 영향 범위 - Agents 섹션과 폰의 하위 작업이 어느 터미널 밑에 나오는지만. 파일과 프로세스는 읽기만 한다.
 */
/// 터미널 id → 거기서 도는 Claude Code 세션(둘이면 나중에 시작한 것).
pub fn claude_sessions(home: &str) -> HashMap<String, ClaudeSession> {
    let Ok(entries) = std::fs::read_dir(Path::new(home).join(".claude/sessions")) else {
        return HashMap::new();
    };
    let mut found: Vec<(i128, String, ClaudeSession)> = entries
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|e| e == "json"))
        .filter(|entry| entry.metadata().is_ok_and(|m| m.len() <= RECORD_LIMIT))
        .filter_map(|entry| {
            let record = parse_json(&std::fs::read(entry.path()).ok()?).ok()?;
            let (pid, started, session) = claude_record(&record)?;
            // 끝난 프로세스가 남긴 기록은 여기서 걸러진다.
            Some((started, process(pid)?.terminal?, session))
        })
        .collect();
    found.sort_by_key(|(started, ..)| *started);
    found.into_iter().map(|(_, id, s)| (id, s)).collect()
}

/// `-s <세션>` 으로 시작한 XITA 의 세션.
fn xita_session(args: &[String]) -> Option<&str> {
    args.windows(2)
        .find(|pair| matches!(pair[0].as_str(), "-s" | "--session"))
        .map(|pair| pair[1].as_str())
        .filter(|id| is_session_id(id))
}

/// 터미널 id → 거기서 도는 XITA 를 시작할 때의 세션.
pub fn xita_sessions() -> HashMap<String, String> {
    pids_named("xita")
        .into_iter()
        .filter_map(|pid| {
            let process = process(pid)?;
            Some((process.terminal?, xita_session(&process.args)?.to_string()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_tells_its_arguments_and_terminal() {
        let mut raw = 3i32.to_ne_bytes().to_vec();
        raw.extend_from_slice(b"/bin/xita\0\0\0\0xita\0-s\01a242a57e1c-b60d02\0A=1\0");
        let with = [raw.as_slice(), b"BEAMLINK_TERMINAL_ID=w5\0B=2\0\0"].concat();
        let found = parse_process(&with).unwrap();
        assert_eq!(found.terminal.as_deref(), Some("w5"));
        assert_eq!(xita_session(&found.args), Some("1a242a57e1c-b60d02"));
        assert!(parse_process(&raw).unwrap().terminal.is_none());
        assert!(parse_process(b"").is_none() && parse_process(&raw[..8]).is_none());
        let plain = ["xita", "-s", "../x"].map(String::from);
        assert_eq!(xita_session(&plain), None);
    }

    #[test]
    fn this_process_can_be_read() {
        let own = process(std::process::id() as i32).unwrap();
        assert_eq!(own.args, std::env::args().collect::<Vec<_>>());
        assert!(process(-1).is_none());
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("60")
            .spawn()
            .unwrap();
        // 자식은 잠깐 부모의 이름으로 보인다.
        let found = (0..100).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(20));
            pids_named("sleep").contains(&(child.id() as i32))
        });
        let _ = child.kill();
        let _ = child.wait();
        assert!(found);
    }

    #[test]
    fn a_claude_record_names_its_session() {
        let read = |text: &str| claude_record(&parse_json(text.as_bytes()).unwrap());
        let (pid, started, session) = read(
            r#"{"pid":41,"sessionId":"83fcade5-077c","cwd":"/p","startedAt":7,"entrypoint":"cli"}"#,
        )
        .unwrap();
        assert_eq!((pid, started), (41, 7));
        assert_eq!(
            (session.session.as_str(), session.cwd.as_str()),
            ("83fcade5-077c", "/p")
        );
        for bad in [
            r#"{"pid":41,"sessionId":"a","cwd":"/p","entrypoint":"sdk-cli"}"#,
            r#"{"pid":41,"sessionId":"../a","cwd":"/p"}"#,
            r#"{"pid":0,"sessionId":"a","cwd":"/p"}"#,
            r#"{"sessionId":"a","cwd":"/p"}"#,
        ] {
            assert!(read(bad).is_none(), "{bad}");
        }
    }
}
