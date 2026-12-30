//! The program a person sees in a terminal pane, for default session names.

/*
 * 중첩 터미널 안쪽 프로그램까지 따라가기
 *
 * 변경 전 정책 - 세션 셸의 포그라운드 작업 리더 이름만 봤다. kiro-cli 셸 통합처럼
 *   셸을 별도 pty 안에서 다시 띄우는 래퍼가 있으면 바깥 tty의 포그라운드는 늘 래퍼라,
 *   vim·top·ssh를 실행해도 이름이 계속 "zsh"였다.
 * 변경 후 정책 - 포그라운드 리더의 자식 중 다른 tty에 붙은 프로세스가 있으면 그것을
 *   안쪽 터미널로 보고, 그 tty의 포그라운드 리더를 다시 찾는다(최대 4단계). 래퍼가
 *   없으면 이전과 같다. top·sudo처럼 root 권한(setuid) 프로그램은 상세 정보가 막혀서
 *   간단 정보(PROC_PIDT_SHORTBSDINFO)의 이름으로 대신한다.
 * 변경 이유 - 탭 이름이 실제로 실행 중인 프로그램을 따라가야 한다는 요구.
 * 영향 범위 - 상태 폴링의 process 값만. 단계마다 자식 목록·프로세스 정보 조회가
 *   몇 번 늘어난다. macOS 외에서는 안쪽을 따라가지 않는다.
 */

/// Wrapper inside wrapper is already rare; bounded so a cycle cannot spin.
const MAX_NESTING: usize = 4;

/// Name of the foreground program for the pane whose shell is `shell_pid`,
/// looking through nested terminals.
pub(crate) fn foreground_program(shell_pid: u32) -> Option<String> {
    let mut pid = shell_pid;
    let mut name = None;
    for _ in 0..MAX_NESTING {
        let Some(job) = blt_detect::platform::foreground_job(pid) else {
            // Every member hidden (a setuid program like top): name the
            // foreground group's leader from the short info that stays readable.
            name = foreground_leader_short_name(pid).or(name);
            break;
        };
        let Some(leader) = job
            .processes
            .iter()
            .find(|process| process.pid == job.process_group_id)
            .or_else(|| job.processes.first())
        else {
            break;
        };
        name = program_name(leader.argv0.as_deref(), &leader.name).or(name);
        match nested_terminal_child(leader.pid) {
            Some(inner) => pid = inner,
            None => break,
        }
    }
    name
}

/*
 * herdr 에이전트 탐지가 셸 래퍼 안쪽 셸을 보게 하기
 *
 * 변경 전 정책 - herdr의 에이전트 탐지는 pane 프로세스가 붙은 tty의 포그라운드 그룹만 봤다.
 *   kiro-cli 셸 통합은 셸을 자기 pty 안에서 다시 띄우므로 바깥 tty의 포그라운드는 늘 래퍼다.
 *   그 안에서 claude·codex·xita를 실행해도 herdr는 에이전트를 몰랐고, 끝남·입력 필요 알림도
 *   없었다(2026-11-11 이 Mac의 BeamLink 터미널에서 확인).
 * 변경 후 정책 - pane 프로세스가 자기 tty의 포그라운드를 쥔 채(래퍼가 안쪽 셸을 기다리는 모양)
 *   다른 tty에 붙은 자식을 두고 있으면 그 자식을 사용자가 입력하는 셸로 본다(최대 4단계).
 *   다른 프로그램이 포그라운드를 쥐고 있으면 내려가지 않는다 — 에이전트가 도구 실행용으로 연
 *   pty 안으로 들어가지 않기 위해서다. 래퍼가 없으면 pane 프로세스 그대로다.
 * 변경 이유 - xita 작업이 끝나도 폰 알림이 오지 않았다. 원인이 셸 래퍼였다.
 * 영향 범위 - herdr 탐지 루프가 쓰는 셸 pid(포그라운드 그룹·프로세스 탐색의 기준)만.
 *   macOS 외에서는 pane 프로세스 그대로다.
 */
/// The shell a person types into in the pane whose process is `pane_pid`: the
/// pane process itself, or — when it is a shell wrapper running the shell on
/// a pty of its own (kiro-cli shell integration) — the shell on that pty.
/// The detection loop uses this; the runtime wires it once the detector lands.
#[allow(dead_code)]
pub(crate) fn interactive_shell_pid(pane_pid: u32) -> u32 {
    let mut pid = pane_pid;
    if pid == 0 {
        return pid;
    }
    for _ in 0..MAX_NESTING {
        // Only a process holding its terminal's foreground itself is waiting on
        // an inner shell; a program in the foreground keeps its own ptys.
        if blt_detect::platform::foreground_process_group_id(pid) != Some(pid) {
            break;
        }
        match nested_terminal_child(pid) {
            Some(inner) => pid = inner,
            None => break,
        }
    }
    pid
}

/// argv[0] first: shell integrations rewrite the kernel name, which is also
/// cut at 16 bytes ("zsh (kiro-cli-t"). Login shells start with '-'.
fn program_name(argv0: Option<&str>, kernel_name: &str) -> Option<String> {
    let raw = argv0
        .filter(|value| !value.is_empty())
        .unwrap_or(kernel_name);
    let base = raw.rsplit('/').next().unwrap_or(raw);
    let name = base
        .trim_start_matches('-')
        .split(" (")
        .next()
        .unwrap_or_default()
        .trim();
    (!name.is_empty()).then(|| name.to_owned())
}

/// A child of `pid` attached to a different terminal: the session leader of
/// a pty that `pid` hosts (kiro-cli, script, screen …).
#[cfg(target_os = "macos")]
fn nested_terminal_child(pid: u32) -> Option<u32> {
    let own_tty = controlling_tty(pid)?;
    child_pids(pid)
        .into_iter()
        .find(|child| controlling_tty(*child).is_some_and(|tty| tty != own_tty))
}

#[cfg(not(target_os = "macos"))]
fn nested_terminal_child(_pid: u32) -> Option<u32> {
    None
}

#[cfg(not(target_os = "macos"))]
fn foreground_leader_short_name(_pid: u32) -> Option<String> {
    None
}

#[cfg(target_os = "macos")]
fn bsd_info(pid: u32) -> Option<libc::proc_bsdinfo> {
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: `info` is a properly sized, writable proc_bsdinfo.
    let read = unsafe {
        libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDTBSDINFO,
            0,
            &mut info as *mut _ as *mut libc::c_void,
            size,
        )
    };
    (read == size).then_some(info)
}

/// Device of the process's controlling terminal; None without one.
#[cfg(target_os = "macos")]
fn controlling_tty(pid: u32) -> Option<u32> {
    let info = bsd_info(pid)?;
    // NODEV (all ones) and 0 both mean "no terminal".
    (info.e_tdev != 0 && info.e_tdev != u32::MAX).then_some(info.e_tdev)
}

/// sys/proc_info.h `struct proc_bsdshortinfo` (64 bytes); libc lacks it.
#[cfg(target_os = "macos")]
#[repr(C)]
struct ProcBsdShortInfo {
    pid: u32,
    ppid: u32,
    pgid: u32,
    status: u32,
    comm: [u8; 16],
    flags: u32,
    uid: u32,
    gid: u32,
    ruid: u32,
    rgid: u32,
    svuid: u32,
    svgid: u32,
    rfu: u32,
}

/// Name of the leader of `pid`'s terminal foreground group, read through
/// the short info that setuid processes still expose.
#[cfg(target_os = "macos")]
fn foreground_leader_short_name(pid: u32) -> Option<String> {
    /// sys/proc_info.h PROC_PIDT_SHORTBSDINFO.
    const PROC_PIDT_SHORTBSDINFO: libc::c_int = 13;
    let leader = bsd_info(pid)?.e_tpgid;
    if leader == 0 {
        return None;
    }
    let mut info: ProcBsdShortInfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<ProcBsdShortInfo>() as libc::c_int;
    // SAFETY: `info` is a properly sized, writable proc_bsdshortinfo.
    let read = unsafe {
        libc::proc_pidinfo(
            leader as libc::c_int,
            PROC_PIDT_SHORTBSDINFO,
            0,
            &mut info as *mut _ as *mut libc::c_void,
            size,
        )
    };
    if read != size {
        return None;
    }
    let end = info
        .comm
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(info.comm.len());
    program_name(None, &String::from_utf8_lossy(&info.comm[..end]))
}

#[cfg(target_os = "macos")]
fn child_pids(pid: u32) -> Vec<u32> {
    /// sys/proc_info.h: list processes whose parent is `typeinfo`.
    const PROC_PPID_ONLY: u32 = 6;
    let mut pids = vec![0 as libc::pid_t; 256];
    // SAFETY: the buffer is writable for the byte size passed.
    let bytes = unsafe {
        libc::proc_listpids(
            PROC_PPID_ONLY,
            pid,
            pids.as_mut_ptr() as *mut libc::c_void,
            (pids.len() * std::mem::size_of::<libc::pid_t>()) as libc::c_int,
        )
    };
    if bytes <= 0 {
        return Vec::new();
    }
    let count = (bytes as usize / std::mem::size_of::<libc::pid_t>()).min(pids.len());
    pids.into_iter()
        .take(count)
        .filter(|child| *child > 0)
        .map(|child| child as u32)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::program_name;

    #[test]
    fn names_come_from_argv0_without_login_dash_or_wrapper_suffix() {
        assert_eq!(program_name(Some("-zsh"), "zsh"), Some("zsh".into()));
        assert_eq!(
            program_name(Some("/usr/bin/vim"), "vim"),
            Some("vim".into())
        );
        assert_eq!(program_name(None, "zsh (kiro-cli-t"), Some("zsh".into()));
        assert_eq!(program_name(Some(""), "top"), Some("top".into()));
        assert_eq!(program_name(None, ""), None);
    }
}
