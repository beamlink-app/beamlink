// Derived from herdr v0.9.5 (2ecf19a) src/pty/backend/unix.rs (+ src/pty/backend.rs dispatch), Apache-2.0.
// Modified by BeamLink: unix path only; the Linux /proc fd test is reworked for macOS (isatty scan).

use std::os::fd::{FromRawFd, OwnedFd};

use portable_pty::{native_pty_system, Child, CommandBuilder, PtySize};

use crate::fd;

pub(crate) struct SpawnedPty {
    pub master_fd: OwnedFd,
    pub child: Box<dyn Child + Send + Sync>,
}

pub(crate) fn spawn_with_portable_pty(
    rows: u16,
    cols: u16,
    cmd: CommandBuilder,
) -> std::io::Result<SpawnedPty> {
    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|err| std::io::Error::other(err.to_string()))?;
    let master_fd = pair
        .master
        .as_raw_fd()
        .ok_or_else(|| std::io::Error::other("pty master fd is unavailable"))?;
    let actor_fd = fd::duplicate_cloexec_fd(master_fd)?;
    let actor_fd = unsafe { OwnedFd::from_raw_fd(actor_fd) };
    let child = pair
        .slave
        .spawn_command(cmd)
        .map_err(|err| std::io::Error::other(err.to_string()))?;
    drop(pair);

    Ok(SpawnedPty {
        master_fd: actor_fd,
        child,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsRawFd;

    // BeamLink: herdr counted /dev/pts links in /proc/self/fd (Linux only)
    // before and after the spawn. macOS has no /proc, so look for every parent
    // descriptor that refers to this pair's master or slave device instead;
    // other tests opening PTYs in parallel cannot disturb that.
    fn char_device(fd: i32) -> Option<libc::dev_t> {
        let mut stat: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstat(fd, &mut stat) } != 0 {
            return None;
        }
        (stat.st_mode & libc::S_IFMT == libc::S_IFCHR).then_some(stat.st_rdev)
    }

    fn slave_device(master_fd: i32) -> libc::dev_t {
        // <sys/ttycom.h>: TIOCPTYGNAME = _IOC(IOC_OUT, 't', 83, 128).
        const TIOCPTYGNAME: libc::c_ulong = 0x4080_7453;
        let mut name = [0 as libc::c_char; 128];
        assert_eq!(
            unsafe { libc::ioctl(master_fd, TIOCPTYGNAME, name.as_mut_ptr()) },
            0
        );
        let mut stat: libc::stat = unsafe { std::mem::zeroed() };
        assert_eq!(unsafe { libc::stat(name.as_ptr(), &mut stat) }, 0);
        stat.st_rdev
    }

    fn parent_pty_fd_targets(master_fd: i32) -> Vec<i32> {
        let pair = [
            char_device(master_fd).expect("pty master is a character device"),
            slave_device(master_fd),
        ];
        let max = unsafe { libc::getdtablesize() };
        (0..max)
            .filter(|fd| char_device(*fd).is_some_and(|device| pair.contains(&device)))
            .collect()
    }

    #[test]
    fn portable_pty_setup_leaves_one_parent_pty_fd() {
        let mut cmd = CommandBuilder::new("/bin/cat");
        cmd.env_clear();

        let mut spawned =
            spawn_with_portable_pty(24, 80, cmd).expect("portable pty setup succeeds");
        let master_fd = spawned.master_fd.as_raw_fd();

        assert_eq!(
            parent_pty_fd_targets(master_fd),
            vec![master_fd],
            "portable-pty setup should leave only the BeamLink-owned master fd in the parent"
        );
        assert_ne!(
            unsafe { libc::fcntl(master_fd, libc::F_GETFD) } & libc::FD_CLOEXEC,
            0,
            "the actor's master fd must not leak into later children"
        );

        let _ = spawned.child.kill();
        let _ = spawned.child.wait();
        drop(spawned.master_fd);
    }
}
