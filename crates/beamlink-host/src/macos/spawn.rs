//! 터미널 런타임 데몬 spawn — Swift `ProcessSpawner.spawn`(`Sources/BeamLinkTerminal/TerminalRuntimeHost.swift`)
//! 의 posix_spawn 조립을 옮겼다. `TerminalAgent.launchDaemon` 이 쓰는 갈래(로그 파일 출력)만 있다.
//!
//! - 속성: `POSIX_SPAWN_SETPGROUP | SETSIGDEF | SETSIGMASK | CLOEXEC_DEFAULT`, 프로세스 그룹 0(새
//!   그룹), 신호 기본값은 전부(`sigfillset`), 신호 마스크는 비움(`sigemptyset`).
//! - 책임 분리(disclaim): 원본처럼 macOS 비공개 심볼 `responsibility_spawnattrs_setdisclaim` 를
//!   실행 중에 `dlsym(RTLD_DEFAULT, …)` 로 찾아 `(attr, 1)` 로 부르고 결과는 버린다. 심볼이 없으면
//!   그냥 부르지 않는다(자식은 계속 우리 책임).
//! - 파일 동작: stdin `/dev/null`(O_RDONLY), stdout 로그 파일(`O_WRONLY|O_CREAT|O_TRUNC`, 0600),
//!   stderr 는 stdout 복제.
//! - 환경은 부모 그대로(`environ`).

use std::ffi::{CString, c_char, c_int};
use std::io;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// 원본이 찾는 심볼 이름.
pub const DISCLAIM_SYMBOL: &str = "responsibility_spawnattrs_setdisclaim";

/// 원본 `spawn` 의 플래그(`closeOtherDescriptors: true`).
pub const DETACHED_SPAWN_FLAGS: c_int = libc::POSIX_SPAWN_SETPGROUP
    | libc::POSIX_SPAWN_SETSIGDEF
    | libc::POSIX_SPAWN_SETSIGMASK
    | libc::POSIX_SPAWN_CLOEXEC_DEFAULT;

/// 한 번의 spawn 에 쓸 값(Swift `spawn(executable:arguments:output: .file(log),
/// disclaimResponsibility:closeOtherDescriptors: true)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnPlan {
    pub flags: c_int,
    /// `posix_spawnattr_setpgroup` 값(0 = 자식이 새 그룹의 리더).
    pub process_group: libc::pid_t,
    pub disclaim_responsibility: bool,
    /// stdout·stderr 가 갈 로그 파일(매번 비운다, 0600).
    pub log: PathBuf,
}

impl SpawnPlan {
    pub fn detached_daemon(log: PathBuf, disclaim_responsibility: bool) -> Self {
        Self {
            flags: DETACHED_SPAWN_FLAGS,
            process_group: 0,
            disclaim_responsibility,
            log,
        }
    }
}

type DisclaimFunction = unsafe extern "C" fn(*mut libc::posix_spawnattr_t, c_int) -> c_int;

fn disclaim_function() -> Option<DisclaimFunction> {
    static FUNCTION: OnceLock<Option<usize>> = OnceLock::new();
    let address = *FUNCTION.get_or_init(|| {
        let name = CString::new(DISCLAIM_SYMBOL).ok()?;
        // SAFETY: 이름은 NUL 로 끝나는 C 문자열이고, RTLD_DEFAULT 조회는 아무것도 적재하지 않는다.
        let symbol = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
        (!symbol.is_null()).then_some(symbol as usize)
    });
    // SAFETY: libsystem 이 내보내는 함수 주소다. 서명은 원본의 `@convention(c)
    // (UnsafeMutablePointer<posix_spawnattr_t?>, Int32) -> Int32` 와 같다.
    address.map(|address| unsafe { std::mem::transmute::<usize, DisclaimFunction>(address) })
}

/// Swift `ProcessSpawner.canDisclaimResponsibility`.
pub fn can_disclaim_responsibility() -> bool {
    disclaim_function().is_some()
}

/// 초기화된 spawn 속성 하나(끝나면 destroy).
struct Attributes(libc::posix_spawnattr_t);

impl Attributes {
    /// 원본과 같은 순서로 속성을 채운다. disclaim 함수를 불렀으면 그 반환값.
    fn assemble(plan: &SpawnPlan) -> io::Result<(Self, Option<c_int>)> {
        let mut raw: libc::posix_spawnattr_t = std::ptr::null_mut();
        // SAFETY: out 포인터는 지역 변수다. 성공하면 Drop 에서 destroy 한다.
        check(unsafe { libc::posix_spawnattr_init(&mut raw) })?;
        let mut attributes = Self(raw);
        let flags = libc::c_short::try_from(plan.flags)
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        // SAFETY: 아래 호출은 전부 초기화된 속성과 지역 sigset 만 쓴다.
        unsafe {
            check(libc::posix_spawnattr_setflags(&mut attributes.0, flags))?;
            check(libc::posix_spawnattr_setpgroup(
                &mut attributes.0,
                plan.process_group,
            ))?;
            let mut default_signals: libc::sigset_t = std::mem::zeroed();
            libc::sigfillset(&mut default_signals);
            check(libc::posix_spawnattr_setsigdefault(
                &mut attributes.0,
                &default_signals,
            ))?;
            let mut no_signals: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut no_signals);
            check(libc::posix_spawnattr_setsigmask(
                &mut attributes.0,
                &no_signals,
            ))?;
        }
        let mut disclaim_result = None;
        if plan.disclaim_responsibility
            && let Some(disclaim) = disclaim_function()
        {
            // 심볼이 없으면 자식은 그냥 우리 책임으로 남는다(원본과 같다). 결과는 원본처럼 버린다.
            // SAFETY: 초기화된 속성의 포인터다.
            disclaim_result = Some(unsafe { disclaim(&mut attributes.0, 1) });
        }
        Ok((attributes, disclaim_result))
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: init 이 성공한 속성만 이 타입이 된다.
        unsafe {
            libc::posix_spawnattr_destroy(&mut self.0);
        }
    }
}

fn check(code: c_int) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code))
    }
}

/// 조립된 속성을 다시 읽은 값(시험 — 자식을 띄우지 않는다).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssembledAttributes {
    pub flags: c_int,
    pub process_group: libc::pid_t,
    /// 신호 기본값에 1..32 가 전부 들어 있는지.
    pub every_signal_defaulted: bool,
    /// 신호 마스크가 비었는지.
    pub signal_mask_empty: bool,
    /// disclaim 함수를 불렀으면 그 반환값(심볼이 없거나 끄면 `None`).
    pub disclaim_result: Option<c_int>,
}

/// [`spawn`] 이 쓰는 속성을 만들어 다시 읽고 버린다. 프로세스를 띄우지 않는다.
pub fn assemble_attributes(plan: &SpawnPlan) -> io::Result<AssembledAttributes> {
    let (attributes, disclaim_result) = Attributes::assemble(plan)?;
    let mut flags: libc::c_short = 0;
    let mut process_group: libc::pid_t = -1;
    // SAFETY: 초기화된 속성에서 지역 변수로 읽는다.
    let (defaults, mask) = unsafe {
        check(libc::posix_spawnattr_getflags(&attributes.0, &mut flags))?;
        check(libc::posix_spawnattr_getpgroup(
            &attributes.0,
            &mut process_group,
        ))?;
        let mut defaults: libc::sigset_t = std::mem::zeroed();
        check(libc::posix_spawnattr_getsigdefault(
            &attributes.0,
            &mut defaults,
        ))?;
        let mut mask: libc::sigset_t = std::mem::zeroed();
        check(libc::posix_spawnattr_getsigmask(&attributes.0, &mut mask))?;
        (defaults, mask)
    };
    // SAFETY: 지역 sigset 을 읽기만 한다.
    let member =
        |set: &libc::sigset_t, signal: c_int| unsafe { libc::sigismember(set, signal) == 1 };
    Ok(AssembledAttributes {
        flags: c_int::from(flags) & 0xffff,
        process_group,
        every_signal_defaulted: (1..32).all(|signal| member(&defaults, signal)),
        signal_mask_empty: (1..32).all(|signal| !member(&mask, signal)),
        disclaim_result,
    })
}

/// 파일 동작 하나(끝나면 destroy).
struct FileActions(libc::posix_spawn_file_actions_t);

impl Drop for FileActions {
    fn drop(&mut self) {
        // SAFETY: init 이 성공한 값만 이 타입이 된다.
        unsafe {
            libc::posix_spawn_file_actions_destroy(&mut self.0);
        }
    }
}

fn c_string(bytes: &[u8]) -> io::Result<CString> {
    CString::new(bytes).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
}

/// `program` 을 `plan` 대로 띄운다(Swift `ProcessSpawner.spawn`). 자식 pid.
pub fn spawn(program: &Path, arguments: &[String], plan: &SpawnPlan) -> io::Result<libc::pid_t> {
    let (attributes, _) = Attributes::assemble(plan)?;
    let program_c = c_string(program.as_os_str().as_bytes())?;
    let log_c = c_string(plan.log.as_os_str().as_bytes())?;
    let dev_null = c_string(b"/dev/null")?;
    let mut raw_actions: libc::posix_spawn_file_actions_t = std::ptr::null_mut();
    // SAFETY: out 포인터는 지역 변수다. 성공하면 Drop 에서 destroy 한다.
    check(unsafe { libc::posix_spawn_file_actions_init(&mut raw_actions) })?;
    let mut actions = FileActions(raw_actions);
    // SAFETY: 경로 문자열은 이 함수가 끝날 때까지 살아 있다.
    unsafe {
        check(libc::posix_spawn_file_actions_addopen(
            &mut actions.0,
            libc::STDIN_FILENO,
            dev_null.as_ptr(),
            libc::O_RDONLY,
            0,
        ))?;
        check(libc::posix_spawn_file_actions_addopen(
            &mut actions.0,
            libc::STDOUT_FILENO,
            log_c.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC,
            0o600,
        ))?;
        check(libc::posix_spawn_file_actions_adddup2(
            &mut actions.0,
            libc::STDOUT_FILENO,
            libc::STDERR_FILENO,
        ))?;
    }
    let mut argv_owned = vec![program_c.clone()];
    for argument in arguments {
        argv_owned.push(c_string(argument.as_bytes())?);
    }
    let mut argv: Vec<*mut c_char> = argv_owned
        .iter()
        .map(|value| value.as_ptr().cast_mut())
        .collect();
    argv.push(std::ptr::null_mut());
    let mut pid: libc::pid_t = 0;
    // SAFETY: argv 는 NUL 로 끝나는 C 문자열 배열(마지막 null)이고 이 호출 동안 살아 있다.
    // environ 은 프로세스 환경(원본의 `environ`).
    let result = unsafe {
        libc::posix_spawn(
            &mut pid,
            program_c.as_ptr(),
            &actions.0,
            &attributes.0,
            argv.as_ptr(),
            *libc::_NSGetEnviron() as *const *mut c_char,
        )
    };
    check(result)?;
    Ok(pid)
}

/// 원본 `spawn` 의 플래그(`closeOtherDescriptors: false`) — 앱의 `--terminal-host` 모드가 런타임을
/// 띄울 때(`TerminalRuntimeHost.run`).
pub const INHERITING_SPAWN_FLAGS: c_int =
    libc::POSIX_SPAWN_SETPGROUP | libc::POSIX_SPAWN_SETSIGDEF | libc::POSIX_SPAWN_SETSIGMASK;

/// Swift `spawn(executable:arguments:output: .inherit, disclaimResponsibility: false,
/// closeOtherDescriptors: false)`: 새 프로세스 그룹, 신호 기본값·빈 마스크, 파일 동작 없음(stdio 와
/// 다른 descriptor 를 그대로 물려준다), 책임 분리 없음. 자식 pid.
pub fn spawn_inheriting_stdio(program: &Path, arguments: &[String]) -> io::Result<libc::pid_t> {
    let plan = SpawnPlan {
        flags: INHERITING_SPAWN_FLAGS,
        process_group: 0,
        disclaim_responsibility: false,
        log: PathBuf::new(),
    };
    let (attributes, _) = Attributes::assemble(&plan)?;
    let program_c = c_string(program.as_os_str().as_bytes())?;
    let mut raw_actions: libc::posix_spawn_file_actions_t = std::ptr::null_mut();
    // SAFETY: out 포인터는 지역 변수다. 성공하면 Drop 에서 destroy 한다.
    check(unsafe { libc::posix_spawn_file_actions_init(&mut raw_actions) })?;
    let actions = FileActions(raw_actions);
    let mut argv_owned = vec![program_c.clone()];
    for argument in arguments {
        argv_owned.push(c_string(argument.as_bytes())?);
    }
    let mut argv: Vec<*mut c_char> = argv_owned
        .iter()
        .map(|value| value.as_ptr().cast_mut())
        .collect();
    argv.push(std::ptr::null_mut());
    let mut pid: libc::pid_t = 0;
    // SAFETY: argv 는 NUL 로 끝나는 C 문자열 배열(마지막 null)이고 이 호출 동안 살아 있다.
    let result = unsafe {
        libc::posix_spawn(
            &mut pid,
            program_c.as_ptr(),
            &actions.0,
            &attributes.0,
            argv.as_ptr(),
            *libc::_NSGetEnviron() as *const *mut c_char,
        )
    };
    check(result)?;
    Ok(pid)
}

/// 지금 프로세스의 실제 사용자 id(launchd `gui/<uid>` 도메인 이름에 쓴다).
pub fn current_user_id() -> u32 {
    // SAFETY: 인자 없는 libc 조회이고 실패하지 않는다.
    unsafe { libc::getuid() }
}

/// `<sysexits.h>` `EX_OSERR`(Swift 가 `waitpid` 실패 때 돌려준 값).
const EX_OSERR: c_int = 71;

/// Swift `exitCode(fromWaitStatus:)`.
fn exit_code(status: c_int) -> c_int {
    let signal = status & 0x7f;
    if signal == 0 {
        (status >> 8) & 0xff
    } else {
        128 + signal
    }
}

/// Swift `waitForExit`: 끝날 때까지 기다린다. 종료 코드 또는 128+신호.
pub fn wait_for_exit(pid: libc::pid_t) -> c_int {
    let mut status: c_int = 0;
    // SAFETY: out 포인터는 지역 변수다.
    while unsafe { libc::waitpid(pid, &mut status, 0) } < 0 {
        if io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
            return EX_OSERR;
        }
    }
    exit_code(status)
}

/// Swift `exitCodeIfExited`: 기다리지 않는다. 아직 돌면 `None`.
pub fn exit_code_if_exited(pid: libc::pid_t) -> Option<c_int> {
    let mut status: c_int = 0;
    // SAFETY: out 포인터는 지역 변수다.
    let result = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
    if result == pid {
        return Some(exit_code(status));
    }
    if result < 0 && io::Error::last_os_error().raw_os_error() == Some(libc::ECHILD) {
        return Some(EX_OSERR);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_status_maps_like_swift() {
        assert_eq!(exit_code(0), 0);
        assert_eq!(exit_code(3 << 8), 3);
        assert_eq!(exit_code(libc::SIGTERM), 128 + libc::SIGTERM);
    }
}
