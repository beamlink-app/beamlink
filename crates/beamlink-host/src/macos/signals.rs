//! Host CLI 의 SIGINT 처리. Swift 는 `signal(SIGINT, SIG_IGN)` 뒤
//! `DispatchSource` 로 받아 종료 플래그만 세웠다 — 폴 루프가 그 플래그를 보고 정리한 뒤
//! 끝난다. 여기서는 시그널 처리기가 원자 플래그만 세운다(async-signal-safe).

use std::sync::atomic::{AtomicBool, Ordering};

static SIGINT_RECEIVED: AtomicBool = AtomicBool::new(false);

extern "C" fn on_sigint(_signal: libc::c_int) {
    SIGINT_RECEIVED.store(true, Ordering::SeqCst);
}

/// SIGINT 처리기를 단다. 이후 [`sigint_received`] 가 true 가 된다.
pub fn install_sigint_handler() {
    let handler: extern "C" fn(libc::c_int) = on_sigint;
    // SAFETY: 처리기는 원자 store 하나만 한다(async-signal-safe). `signal` 은 프로세스
    // 전역 처리기를 바꾸며, Host CLI 진입점에서 한 번 부른다.
    unsafe {
        libc::signal(libc::SIGINT, handler as libc::sighandler_t);
    }
}

/// SIGINT 를 받았는지.
pub fn sigint_received() -> bool {
    SIGINT_RECEIVED.load(Ordering::SeqCst)
}

/// 자식에게 SIGINT(Swift `Process.interrupt()`) — GUI 가 Host CLI 를 멈출 때.
pub fn send_sigint(child: &std::process::Child) {
    if let Ok(pid) = libc::pid_t::try_from(child.id()) {
        // SAFETY: 이 프로세스가 띄우고 아직 거두지 않은 자식 pid 에 시그널만 보낸다.
        unsafe { libc::kill(pid, libc::SIGINT) };
    }
}

/// 프로세스에 SIGTERM — 가리기 세션의 Dock 재시작(Swift `kill(dock.processIdentifier, SIGTERM)`).
/// launchd 가 Dock 을 바로 다시 띄운다.
pub fn send_sigterm_to(pid: i32) {
    // SAFETY: 시그널만 보낸다. pid 는 호출자가 방금 조회한 실행 중 앱이다.
    unsafe { libc::kill(pid, libc::SIGTERM) };
}

/// 신호들을 무시(SIG_IGN)한다 — 앱의 `--terminal-host` 모드가 런타임을 띄우기 전에.
pub fn ignore(signals: &[libc::c_int]) {
    for &signal in signals {
        // SAFETY: 처리기를 SIG_IGN 으로 바꾸기만 한다.
        unsafe {
            libc::signal(signal, libc::SIG_IGN);
        }
    }
}

/// 신호 몇 개를 지켜보다가 자식에게 그대로 보내는 kqueue(Swift `DispatchSource.makeSignalSource`).
/// `EVFILT_SIGNAL` 은 무시(SIG_IGN)된 신호도 알린다.
pub struct SignalForwarder(libc::c_int);

impl SignalForwarder {
    /// 지켜보기 시작한다. 이 시점 이후의 신호부터 [`Self::forward_to`] 가 전달한다.
    pub fn watch(signals: &[libc::c_int]) -> std::io::Result<Self> {
        // SAFETY: 인자 없는 시스템 호출이다.
        let queue = unsafe { libc::kqueue() };
        if queue < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let changes: Vec<libc::kevent> = signals
            .iter()
            .map(|&signal| libc::kevent {
                ident: signal as libc::uintptr_t,
                filter: libc::EVFILT_SIGNAL,
                flags: libc::EV_ADD,
                fflags: 0,
                data: 0,
                udata: std::ptr::null_mut(),
            })
            .collect();
        let count = libc::c_int::try_from(changes.len())
            .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
        // SAFETY: changes 는 이 호출 동안 살아 있고, 이벤트를 받지 않으니 출력 버퍼는 비운다.
        let result = unsafe {
            libc::kevent(
                queue,
                changes.as_ptr(),
                count,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
            )
        };
        if result < 0 {
            let error = std::io::Error::last_os_error();
            // SAFETY: 방금 연 descriptor 다.
            unsafe { libc::close(queue) };
            return Err(error);
        }
        Ok(Self(queue))
    }

    /// 받는 신호를 `pid` 에 보내는 스레드를 띄운다. 쓰는 쪽(host 모드)은 자식이 끝나면 곧
    /// 프로세스를 끝내므로 스레드는 따로 멈추지 않는다.
    pub fn forward_to(self, pid: libc::pid_t) {
        let queue = self.0;
        std::thread::spawn(move || {
            loop {
                let mut event = libc::kevent {
                    ident: 0,
                    filter: 0,
                    flags: 0,
                    fflags: 0,
                    data: 0,
                    udata: std::ptr::null_mut(),
                };
                // SAFETY: 이벤트 하나를 지역 변수로 받는다.
                let received = unsafe {
                    libc::kevent(queue, std::ptr::null(), 0, &mut event, 1, std::ptr::null())
                };
                if received < 0 {
                    if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                        continue;
                    }
                    return;
                }
                if received == 1 && event.filter == libc::EVFILT_SIGNAL {
                    let Ok(signal) = libc::c_int::try_from(event.ident) else {
                        continue;
                    };
                    // SAFETY: 포인터를 받지 않는다. pid 는 아직 거두지 않은 호출자의 자식이다.
                    unsafe { libc::kill(pid, signal) };
                }
            }
        });
    }
}

/// Swift `Process.terminate()` 처럼 자식에게 SIGTERM 을 보낸다(터미널 호스트 도구의 git 시간
/// 초과). 이미 끝난 자식이면 아무 일도 하지 않는다.
pub(crate) fn terminate(child: &std::process::Child) {
    let Ok(pid) = libc::pid_t::try_from(child.id()) else {
        return;
    };
    // SAFETY: `kill` 은 포인터를 받지 않는다. pid 는 아직 거두지 않은(`Child` 가 살아 있는)
    // 우리 자식이라 다른 프로세스로 재사용되지 않았다.
    unsafe {
        libc::kill(pid, libc::SIGTERM);
    }
}
