//! Connection(SSH 접속 목록) — 원격지에 아무것도 설치하지 않고 시스템 `ssh` 만 쓴다.
//!
//! Connection 은 접속 북마크일 뿐이다. 누르면 이 Mac 의 런타임이 만든 새 페인에서 `ssh -t …` 를 실행한다
//! (`terminal.create {command}`). 호스트 키 검증·인증은 ssh(known_hosts·agent·키)에 맡긴다. 이 모듈은 인자를
//! 검사·따옴표 처리만 한다.

use super::machines::{SshConnection, valid_identity_file, valid_ssh_target, valid_ssh_user};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SshError {
    InvalidConnection,
}

impl std::fmt::Display for SshError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidConnection => f.write_str("invalid connection"),
        }
    }
}

/// POSIX sh 따옴표: 어떤 바이트든 한 인자로 그대로 전달된다.
pub fn sh_quote(text: &str) -> String {
    if !text.is_empty()
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"@%+=:,./_-".contains(&b))
    {
        return text.to_string();
    }
    format!("'{}'", text.replace('\'', "'\\''"))
}

/*
 * SSH 인자
 *
 * 변경 전 정책 - 파일·git 용 비대화형 호출(BatchMode)과 원격 폴더로 들어가는 셸 명령도 함께 만들었고, 같은 호스트의
 *   탭이 ControlMaster(ControlPath = <Caches>/com.getbeamlink/ssh/%C, 10분 유지)를 나눠 썼다.
 * 변경 후 정책 - 대화형 터미널 접속 인자만 만든다. ControlMaster 는 쓰지 않는다 — 탭마다 ssh 하나. 사용자·포트·
 *   신원 파일은 검사한 값만 옵션으로 넣고, 대상은 `--` 뒤에 둬 옵션으로 해석되지 않게 한다. keepalive 15초×3, `-t`.
 * 변경 이유 - Connection 은 SSH 접속 목록(북마크)일 뿐이다(사용자 정정 2026-12-12) — 파일·git·폴더 기능 제거. VM 실접속
 *   시험(2026-12-12)에서 ControlPath 가 소켓 경로 한도(104바이트)를 넘어(`unix_listener: … too long`, 홈 49자 + 해시
 *   40자 + ssh 임시 접미사 17자) 접속이 실패했다. 터미널만 여는 지금은 공유 이득(다음 탭의 빠른 접속)보다 경로
 *   한도·10분 남는 마스터 프로세스의 비용이 커서 뺀다.
 * 영향 범위 - 사이드바 Connection 을 눌러 여는 ssh 탭의 명령만. 사용자 ~/.ssh/config 의 ControlMaster 설정은 ssh 가
 *   그대로 따른다.
 */
fn base_args(connection: &SshConnection) -> Result<Vec<String>, SshError> {
    if !valid_ssh_target(&connection.target)
        || connection
            .user
            .as_deref()
            .is_some_and(|u| !valid_ssh_user(u))
        || connection
            .identity_file
            .as_deref()
            .is_some_and(|p| !valid_identity_file(p))
        || connection.port == Some(0)
    {
        return Err(SshError::InvalidConnection);
    }
    let mut args: Vec<String> = Vec::new();
    let mut option = |value: String| {
        args.push("-o".into());
        args.push(value);
    };
    option("ServerAliveInterval=15".into());
    option("ServerAliveCountMax=3".into());
    if let Some(identity) = &connection.identity_file {
        option("IdentitiesOnly=yes".into());
        args.push("-i".into());
        args.push(identity.clone());
    }
    if let Some(port) = connection.port {
        args.push("-p".into());
        args.push(port.to_string());
    }
    if let Some(user) = &connection.user {
        args.push("-l".into());
        args.push(user.clone());
    }
    args.push("-t".into());
    args.push("--".into());
    args.push(connection.target.trim().to_string());
    Ok(args)
}

/// 런타임이 pane 마다 넣는 상태 신호 토큰 env(blt-runtime `STATUS_TOKEN_ENV`).
const STATUS_TOKEN_ENV: &str = "LC_BEAMLINK_STATUS_TOKEN";

/// 원격에서 토큰 env 다음에 실행할 부분: 그 계정의 로그인 셸로 바꾼다. `/bin/sh -c` 를 거쳐 원격 로그인
/// 셸이 fish·tcsh 여도 같은 뜻으로 풀린다. 로컬 큰따옴표 안에 들어가므로 `"`·`$` 는 `\"`·`\$` 로 적는다.
const REMOTE_LOGIN_SHELL: &str = r#"/bin/sh -c 'exec \"\${SHELL:-/bin/sh}\" -l'"#;

/// 런타임 페인에서 돌릴 ssh 명령 한 줄(로컬 셸이 해석). 원격 홈의 로그인 셸로 접속만 한다.
/*
 * 변경 전 정책 - 접속 인자만 넘겼다(원격에 BeamLink 정보 없음). 잠시 `SendEnv` 로 토큰을 보냈지만 LC_* 를
 *   이름별로만 받는 서버(페도라·RHEL 계열 등)에서는 넘어가지 않았다.
 * 변경 후 정책 - 대상 뒤에 원격 명령 `env LC_BEAMLINK_STATUS_TOKEN=<로컬 pane 토큰> /bin/sh -c 'exec
 *   "${SHELL:-/bin/sh}" -l'` 을 붙인다. 토큰 값은 로컬 pane 셸이 자기 env 에서 펼친다(앱은 값을 모른다).
 *   원격은 그 계정의 로그인 셸(-l, 프로필 읽음)로 바뀌고 토큰 env 를 가진다. sshd 설정과 무관하다.
 * 변경 이유 - SSH 탭 안 에이전트 hook 이 어떤 서버에서든 상태를 알리게(2026-12-13 사용자 요청 "B 구현").
 * 영향 범위 - Connection 으로 여는 ssh 탭의 명령 줄. 명령을 주고 접속하므로 sshd 의 MOTD·마지막 로그인
 *   안내가 나오지 않고, 그 호스트에 ~/.ssh/config RemoteCommand 가 있으면 ssh 가 둘을 함께 쓰지 못한다.
 *   토큰은 원격 프로세스 목록에 보인다(새어도 그 탭의 상태 표시를 바꾸는 정도). 연결 시험(probe)은 그대로.
 */
pub fn terminal_command(connection: &SshConnection) -> Result<String, SshError> {
    let mut parts = vec!["ssh".to_string()];
    parts.extend(base_args(connection)?);
    let mut line = parts
        .iter()
        .map(|p| sh_quote(p))
        .collect::<Vec<_>>()
        .join(" ");
    // 큰따옴표 안: 로컬 셸이 토큰만 펼치고 나머지는 그대로 한 인자로 넘긴다.
    line.push_str(&format!(
        " \"env {STATUS_TOKEN_ENV}=${STATUS_TOKEN_ENV} {REMOTE_LOGIN_SHELL}\""
    ));
    Ok(line)
}

/// 폼의 '연결 시험' 결과.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SshProbe {
    /// 접속·로그인까지 됐다(키·agent 로).
    Ok,
    /// 처음 보는 호스트 — 터미널에서 한 번 열어 호스트 키를 받아야 한다.
    HostKeyUnknown,
    /// known_hosts 의 키와 다르다(위험 — 확인 필요).
    HostKeyChanged,
    /// 서버엔 닿았지만 비대화식 로그인이 안 됨(암호·키 필요 — 터미널에서는 물어본다).
    AuthNeeded,
    /// 닿지 않음(이름 풀이·거절·시간 초과 등) — ssh 가 남긴 첫 줄.
    Unreachable(String),
}

/*
 * SSH 연결 시험 (사용자 요청 2026-12-12)
 *
 * 변경 전 정책 - (없음) 저장한 뒤 눌러서 열어 봐야 됐는지 알 수 있었다.
 * 변경 후 정책 - 폼 값으로 `ssh -o BatchMode=yes -o ConnectTimeout=5 [같은 옵션] -- 대상 true` 를 돌린다. 묻지
 *   않으므로(BatchMode) 암호가 필요하면 실패로 끝나고, 결과를 접속 성공·처음 보는 호스트·바뀐 호스트 키·로그인
 *   필요·닿지 않음으로 나눠 보인다. 호스트 키를 자동으로 받지 않는다(known_hosts 를 바꾸지 않음).
 * 변경 이유 - 추가하기 전에 주소·사용자·키가 맞는지 확인하고 싶다.
 * 영향 범위 - 폼의 '연결 시험' 버튼만. 저장·터미널 접속 명령은 그대로.
 */
pub fn probe_args(connection: &SshConnection) -> Result<Vec<String>, SshError> {
    let mut args: Vec<String> = ["-o", "BatchMode=yes", "-o", "ConnectTimeout=5"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    args.extend(base_args(connection)?.into_iter().filter(|a| a != "-t"));
    args.push("true".into());
    Ok(args)
}

/// ssh 종료 결과 → 시험 결과(문구는 OpenSSH 의 고정 메시지).
pub fn classify_probe(success: bool, stderr: &str) -> SshProbe {
    if success {
        return SshProbe::Ok;
    }
    if stderr.contains("REMOTE HOST IDENTIFICATION HAS CHANGED") {
        SshProbe::HostKeyChanged
    } else if stderr.contains("Host key verification failed")
        || stderr.contains("No ED25519 host key is known")
        || stderr.contains("host key is known for")
    {
        SshProbe::HostKeyUnknown
    } else if stderr.contains("Permission denied") {
        SshProbe::AuthNeeded
    } else {
        let first = stderr
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with("Warning:"))
            .unwrap_or("ssh failed");
        SshProbe::Unreachable(first.chars().take(160).collect())
    }
}

/// 시험을 돌린다(블로킹 — UI 스레드에서 부르지 말 것).
pub fn probe(connection: &SshConnection) -> Result<SshProbe, SshError> {
    let args = probe_args(connection)?;
    let output = std::process::Command::new("/usr/bin/ssh")
        .args(&args)
        .stdin(std::process::Stdio::null())
        .output();
    Ok(match output {
        Ok(out) => classify_probe(out.status.success(), &String::from_utf8_lossy(&out.stderr)),
        Err(e) => SshProbe::Unreachable(e.to_string()),
    })
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    #[test]
    fn probe_is_batch_mode_without_a_tty_and_runs_true() {
        let args = probe_args(&connection()).unwrap();
        assert_eq!(
            args.join(" "),
            "-o BatchMode=yes -o ConnectTimeout=5 -o ServerAliveInterval=15 -o ServerAliveCountMax=3 -p 2222 -l me -- dev-box true"
        );
        let mut bad = connection();
        bad.target = "-oProxyCommand=sh".into();
        assert_eq!(probe_args(&bad), Err(SshError::InvalidConnection));
    }

    #[test]
    fn probe_results_follow_openssh_messages() {
        assert_eq!(classify_probe(true, ""), SshProbe::Ok);
        assert_eq!(
            classify_probe(false, "Host key verification failed.\r\n"),
            SshProbe::HostKeyUnknown
        );
        assert_eq!(
            classify_probe(
                false,
                "@@@@\n@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @\nHost key verification failed."
            ),
            SshProbe::HostKeyChanged
        );
        assert_eq!(
            classify_probe(false, "me@dev-box: Permission denied (publickey,password)."),
            SshProbe::AuthNeeded
        );
        assert_eq!(
            classify_probe(
                false,
                "ssh: connect to host 10.0.0.9 port 22: Operation timed out\n"
            ),
            SshProbe::Unreachable(
                "ssh: connect to host 10.0.0.9 port 22: Operation timed out".into()
            )
        );
    }

    use super::*;

    fn connection() -> SshConnection {
        SshConnection {
            id: "C1".into(),
            name: "Server".into(),
            target: "dev-box".into(),
            user: Some("me".into()),
            port: Some(2222),
            identity_file: None,
            added_at: 0.0,
        }
    }

    fn shell_echo(shell: &str, quoted: &str) -> String {
        let out = Command::new(shell)
            .arg("-c")
            .arg(format!("printf '%s' {quoted}"))
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    }

    /// 따옴표 처리한 문자열을 실제 sh·zsh 로 풀어 원래 인자와 같은지 본다.
    #[test]
    fn quoting_survives_a_real_shell() {
        for text in [
            "plain",
            "with space",
            "it's",
            "$(rm -rf ~)",
            "`id`",
            "a;b|c&d",
            "한글 폴더",
            "'",
            "",
            "--option",
        ] {
            assert_eq!(shell_echo("/bin/sh", &sh_quote(text)), text, "{text}");
            // 터미널 명령은 페인의 대화형 셸(macOS 기본 zsh)이 해석한다.
            if std::path::Path::new("/bin/zsh").exists() {
                assert_eq!(shell_echo("/bin/zsh", &sh_quote(text)), text, "zsh {text}");
            }
        }
    }

    #[test]
    fn terminal_command_puts_the_target_last_after_double_dash() {
        let line = terminal_command(&connection()).unwrap();
        assert_eq!(
            line,
            "ssh -o ServerAliveInterval=15 -o ServerAliveCountMax=3 -p 2222 -l me -t -- dev-box \"env LC_BEAMLINK_STATUS_TOKEN=$LC_BEAMLINK_STATUS_TOKEN /bin/sh -c 'exec \\\"\\${SHELL:-/bin/sh}\\\" -l'\""
        );
        // 소켓 경로 한도에 걸리던 ControlMaster 는 쓰지 않는다(VM 실접속 시험 2026-12-12).
        assert!(!line.contains("ControlMaster") && !line.contains("ControlPath"));
        assert!(!line.contains("BatchMode"), "interactive keeps prompts");

        let mut bad = connection();
        bad.target = "-oProxyCommand=sh".into();
        assert_eq!(terminal_command(&bad), Err(SshError::InvalidConnection));
        let mut bad = connection();
        bad.user = Some("-oX".into());
        assert_eq!(terminal_command(&bad), Err(SshError::InvalidConnection));
        let mut odd = connection();
        odd.identity_file = Some("/Users/me/my keys/id's".into());
        // 공백·따옴표가 든 신원 파일도 실제 셸에서 한 인자로 풀린다.
        let line = terminal_command(&odd).unwrap();
        for shell in ["/bin/sh", "/bin/zsh"] {
            if !std::path::Path::new(shell).exists() {
                continue;
            }
            let out = Command::new(shell)
                .arg("-c")
                .arg(format!(
                    "set -- {line}; for a in \"$@\"; do printf '%s\\n' \"$a\"; done"
                ))
                .output()
                .unwrap();
            let words: Vec<String> = String::from_utf8(out.stdout)
                .unwrap()
                .lines()
                .map(str::to_string)
                .collect();
            assert_eq!(words.first().map(String::as_str), Some("ssh"), "{shell}");
            assert!(
                words.iter().any(|w| w == "/Users/me/my keys/id's"),
                "{shell}: {words:?}"
            );
            assert_eq!(
                words.iter().rev().nth(1).map(String::as_str),
                Some("dev-box"),
                "{shell}"
            );
        }
    }

    /// 로컬 pane 셸이 토큰을 펼쳐 원격 명령 한 인자로 넘기고, 원격 로그인 셸이 무엇이든 그 명령이 토큰
    /// env 를 둔 채 `$SHELL -l` 로 바뀌는지 실제 셸로 본다(원격 셸 대신 이 Mac 의 셸들로).
    #[test]
    fn the_remote_command_carries_the_pane_token_into_the_login_shell() {
        let line = terminal_command(&connection()).unwrap();
        let dir = std::env::temp_dir().join(format!("blssh{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // 원격 계정의 로그인 셸 자리: 받은 토큰과 인자를 찍는다.
        let login = dir.join("login-shell");
        std::fs::write(&login, "#!/bin/sh\nprintf 'token=%s args=%s\\n' \"$LC_BEAMLINK_STATUS_TOKEN\" \"$*\"\n").unwrap();
        let _ = Command::new("chmod").arg("+x").arg(&login).status();
        for local in ["/bin/sh", "/bin/zsh"] {
            if !std::path::Path::new(local).exists() {
                continue;
            }
            let out = Command::new(local)
                .arg("-c")
                .arg(format!(
                    "set -- {line}; for a in \"$@\"; do last=$a; done; printf %s \"$last\""
                ))
                .env("LC_BEAMLINK_STATUS_TOKEN", "c0ffee12")
                .output()
                .unwrap();
            let remote = String::from_utf8(out.stdout).unwrap();
            assert_eq!(
                remote,
                "env LC_BEAMLINK_STATUS_TOKEN=c0ffee12 /bin/sh -c 'exec \"${SHELL:-/bin/sh}\" -l'",
                "{local}"
            );
            // sshd 는 이 문자열을 원격 계정의 셸에 `-c` 로 넘긴다.
            for remote_shell in ["/bin/sh", "/bin/zsh", "/bin/bash", "/opt/homebrew/bin/fish"] {
                if !std::path::Path::new(remote_shell).exists() {
                    continue;
                }
                let ran = Command::new(remote_shell)
                    .arg("-c")
                    .arg(&remote)
                    .env("SHELL", &login)
                    .env_remove("LC_BEAMLINK_STATUS_TOKEN")
                    .output()
                    .unwrap();
                assert_eq!(
                    String::from_utf8_lossy(&ran.stdout),
                    "token=c0ffee12 args=-l\n",
                    "{local} -> {remote_shell}"
                );
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
