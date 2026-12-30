//! 앱 메인 실행 파일의 `--terminal-host` 모드 — Swift
//! `Sources/BeamLinkTerminal/TerminalRuntimeHost.swift` 의 `runIfRequested`·`run`·`bundledRuntime`.
//!
//! 데몬을 띄우는 쪽([`super::connect`]·`cli::services::daemon_launcher_for`)은 번들 메인 실행
//! 파일을 이 플래그로 책임 분리(disclaim) 실행한다. 이 모듈은 그렇게 실행된 쪽이다: 같은 번들의
//! 런타임만 자식으로 띄우고 끝날 때까지 기다린 뒤 그 종료 코드로 끝난다. AppKit·GPUI 를 시작하기
//! 전에 불러야 하며, 이 모드의 프로세스는 메뉴바 앱이 되지 않는다.
//!
//! - 호출자가 고른 프로그램은 절대 실행하지 않는다(앱 권한을 물려받기 때문) — 같은 번들의
//!   `Contents/Resources/bin/beamlink-terminal-runtime` 만.
//! - SIGHUP·SIGTERM·SIGINT 는 spawn 전에 무시하고(자식은 SETSIGDEF 로 기본값), SIGTERM·SIGINT 는
//!   받는 대로 자식에게 전달한다. Swift 의 `DispatchSource` 신호 소스는 kqueue `EVFILT_SIGNAL` 로
//!   옮겼다 — 무시된 신호도 kqueue 에는 보인다.

use std::path::{Path, PathBuf};

use crate::macos::{signals, spawn};

use super::connect::RUNTIME_RESOURCE_PATH;

/// 메인 실행 파일을 런타임 host 로 띄울 때의 첫 인자. 런타임 자신의 인자가 뒤따른다.
pub const TERMINAL_HOST_FLAG: &str = "--terminal-host";

/// `<sysexits.h>` — Swift 원본이 쓰는 값.
pub const EX_UNAVAILABLE: i32 = 69;
pub const EX_SOFTWARE: i32 = 70;
pub const EX_OSERR: i32 = 71;

/// `arguments`(argv 전체)가 host 모드 요청이면 런타임에 넘길 인자.
pub fn requested_runtime_arguments(arguments: &[String]) -> Option<&[String]> {
    (arguments.len() >= 2 && arguments[1] == TERMINAL_HOST_FLAG).then(|| &arguments[2..])
}

/// `Contents/MacOS/<exe>` → `Contents/Resources/bin/beamlink-terminal-runtime`.
pub fn bundled_runtime(main_executable: &Path) -> PathBuf {
    let contents = main_executable
        .parent()
        .and_then(Path::parent)
        .unwrap_or(Path::new("/"));
    contents.join("Resources").join(RUNTIME_RESOURCE_PATH)
}

/// Swift `currentExecutableURL`: 심볼릭 링크를 푼 현재 실행 파일.
pub fn current_executable() -> Option<PathBuf> {
    let executable = std::env::current_exe().ok()?;
    Some(std::fs::canonicalize(&executable).unwrap_or(executable))
}

/// 프로세스 진입점 맨 앞에서 부른다. host 모드가 아니면 곧바로 돌아오고, host 모드면 런타임이
/// 끝날 때 그 종료 코드로 프로세스를 끝낸다(돌아오지 않는다).
pub fn run_if_requested() {
    let arguments: Vec<String> = std::env::args().collect();
    let Some(runtime_arguments) = requested_runtime_arguments(&arguments) else {
        return;
    };
    let Some(executable) = current_executable() else {
        std::process::exit(EX_SOFTWARE);
    };
    std::process::exit(run(runtime_arguments, &executable, true));
}

/// 번들 런타임을 띄우고 끝날 때까지 기다린다. 종료 코드(신호로 끝났으면 128+신호).
pub fn run(runtime_arguments: &[String], main_executable: &Path, forward_signals: bool) -> i32 {
    let runtime = bundled_runtime(main_executable);
    if !is_executable(&runtime) {
        return EX_UNAVAILABLE;
    }
    let forwarded = [libc::SIGTERM, libc::SIGINT];
    let mut signal_queue = None;
    if forward_signals {
        // spawn 사이에 어떤 신호도 host 를 죽이지 못하게 먼저 무시한다. 개발 빌드를 띄운 터미널이
        // 닫혀도(SIGHUP) 세션이 끝나면 안 된다 — 종료 경로는 runtime.shutdown 이나 SIGTERM 이다.
        signals::ignore(&[libc::SIGHUP]);
        signals::ignore(&forwarded);
        signal_queue = signals::SignalForwarder::watch(&forwarded).ok();
    }
    let pid = match spawn::spawn_inheriting_stdio(&runtime, runtime_arguments) {
        Ok(pid) => pid,
        Err(_) => return EX_OSERR,
    };
    if let Some(queue) = signal_queue {
        queue.forward_to(pid);
    }
    spawn::wait_for_exit(pid)
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    #[test]
    fn only_the_first_argument_selects_host_mode() {
        let host = strings(&[
            "/A.app/Contents/MacOS/BeamLinkApp",
            "--terminal-host",
            "daemon",
            "--x",
        ]);
        assert_eq!(requested_runtime_arguments(&host), Some(&host[2..]));
        assert_eq!(
            requested_runtime_arguments(&strings(&["app", "--terminal-host"])),
            Some(&[][..])
        );
        assert_eq!(requested_runtime_arguments(&strings(&["app"])), None);
        assert_eq!(
            requested_runtime_arguments(&strings(&["app", "-x", "--terminal-host"])),
            None
        );
    }

    #[test]
    fn runtime_sits_in_the_same_bundle() {
        assert_eq!(
            bundled_runtime(Path::new(
                "/Applications/BeamLink.app/Contents/MacOS/BeamLinkApp"
            )),
            PathBuf::from(
                "/Applications/BeamLink.app/Contents/Resources/bin/beamlink-terminal-runtime"
            )
        );
    }

    #[test]
    fn runs_the_bundled_runtime_and_returns_its_exit_code() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("bl-runtime-host-{}", std::process::id()));
        let main = root.join("T.app/Contents/MacOS/BeamLinkApp");
        let runtime = bundled_runtime(&main);
        std::fs::create_dir_all(runtime.parent().unwrap()).unwrap();
        std::fs::write(
            &runtime,
            "#!/bin/sh\n[ \"$1\" = daemon ] && exit 7\nexit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o755)).unwrap();
        let status = run(&["daemon".to_string()], &main, false);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(status, 7);
    }

    #[test]
    fn missing_runtime_is_unavailable() {
        let main = Path::new("/nonexistent/X.app/Contents/MacOS/BeamLinkApp");
        assert_eq!(run(&[], main, false), EX_UNAVAILABLE);
    }
}
