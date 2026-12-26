//! What a process of this computer is doing now, read from the system.

#[cfg(unix)]
use std::os::fd::RawFd;
use std::path::PathBuf;

/// The folder process `pid` works in now (a shell's, after its `cd`), as
/// the system tells it: Linux's `/proc/<pid>/cwd`, macOS's `proc_pidinfo`.
/// `None` when it can't be read (the process is gone or another user's),
/// when that folder was deleted (macOS still gives its old path), and on
/// every other system, where callers keep the folder it started in.
pub fn process_cwd(pid: u32) -> Option<PathBuf> {
    cwd(pid).filter(|path| path.is_absolute() && path.is_dir())
}

/// The folder of the program in the foreground of the terminal whose master
/// side is `master`: the one the terminal's foreground process group runs
/// (`tcgetpgrp`); when no group can be read, or once the group's leader
/// has exited and only other members remain (its folder can no longer be
/// read), process `shell`, the shell typed into. `None` when neither's
/// folder can be read, as for [`process_cwd`].
#[cfg(unix)]
pub fn foreground_cwd(master: RawFd, shell: u32) -> Option<PathBuf> {
    process_cwd(foreground(master, shell)).or_else(|| process_cwd(shell))
}

/// The process of the terminal's foreground process group, or the shell's.
#[cfg(unix)]
fn foreground(master: RawFd, shell: u32) -> u32 {
    // SAFETY: `tcgetpgrp` only reads the group of `master`'s terminal.
    let group = unsafe { libc::tcgetpgrp(master) };
    u32::try_from(group).unwrap_or(shell)
}

/// Linux names a deleted folder `<path> (deleted)`: no folder to show.
#[cfg(target_os = "linux")]
fn cwd(pid: u32) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt as _;

    let path = std::fs::read_link(format!("/proc/{pid}/cwd")).ok()?;
    (!path.as_os_str().as_bytes().ends_with(b" (deleted)")).then_some(path)
}

#[cfg(target_os = "macos")]
fn cwd(pid: u32) -> Option<PathBuf> {
    use std::ffi::{CStr, OsStr, c_int, c_void};
    use std::os::unix::ffi::OsStrExt as _;

    unsafe extern "C" {
        /// `<libproc.h>`, in libSystem.
        fn proc_pidinfo(
            pid: c_int,
            flavor: c_int,
            arg: u64,
            buffer: *mut c_void,
            size: c_int,
        ) -> c_int;
    }
    // <sys/proc_info.h>: `struct proc_vnodepathinfo` is the working
    // folder's `vnode_info_path` (a 152-byte `vnode_info`, then its path,
    // `MAXPATHLEN` bytes ending in NUL), then the root folder's.
    const PROC_PIDVNODEPATHINFO: c_int = 9;
    const VNODE_INFO: usize = 152;
    const MAXPATHLEN: usize = 1024;
    const SIZE: usize = 2 * (VNODE_INFO + MAXPATHLEN);

    let pid = c_int::try_from(pid).ok()?;
    let mut info = [0u8; SIZE];
    // SAFETY: the call writes at most `SIZE` bytes into `info`.
    let written = unsafe {
        proc_pidinfo(
            pid,
            PROC_PIDVNODEPATHINFO,
            0,
            info.as_mut_ptr().cast(),
            SIZE as c_int,
        )
    };
    if usize::try_from(written).ok()? != SIZE {
        return None;
    }
    let path = CStr::from_bytes_until_nul(&info[VNODE_INFO..VNODE_INFO + MAXPATHLEN]).ok()?;
    Some(PathBuf::from(OsStr::from_bytes(path.to_bytes())))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn cwd(_: u32) -> Option<PathBuf> {
    None
}

/// Whether Windows' RedirectionGuard is on for this process
/// (`ProcessRedirectionTrustPolicy`, `EnforceRedirectionTrust`). It is
/// inherited: Inno Setup 6.7 turns it on for Setup unless the script says
/// otherwise, a per-user Setup passes it on to the app it starts at the end,
/// and the app to the server it starts and to every agent and tool in it
/// (as do other programs, a terminal started by its installer, PowerToys'
/// Command Palette). Such a process can't follow a junction or a symbolic
/// link a standard user made (error 448, "untrusted mount point"), which is
/// how pnpm lays out the self-contained install's `versions\<id>\node_modules`:
/// its launcher then finds no `gentle-pi` and says there is no active Gentle
/// Shell version. No process can turn it off for itself or for the ones it
/// starts. Always `false` elsewhere, and on a Windows too old to know the
/// policy.
pub fn redirection_guard() -> bool {
    #[cfg(windows)]
    {
        use windows::Win32::System::Threading::{
            GetCurrentProcess, GetProcessMitigationPolicy, ProcessRedirectionTrustPolicy,
        };
        // PROCESS_MITIGATION_REDIRECTION_TRUST_POLICY is one DWORD of flags:
        // EnforceRedirectionTrust is bit 0, AuditRedirectionTrust (it only
        // logs) bit 1.
        let mut flags = 0u32;
        // SAFETY: the pseudo handle of this process needs no closing, and
        // the buffer is `flags`, with its size.
        let read = unsafe {
            GetProcessMitigationPolicy(
                GetCurrentProcess(),
                ProcessRedirectionTrustPolicy,
                (&raw mut flags).cast(),
                size_of::<u32>(),
            )
        };
        read.is_ok() && flags & 1 != 0
    }
    #[cfg(not(windows))]
    false
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use std::io::{BufRead as _, BufReader};
    use std::process::{Command, Stdio};

    /// A shell that `cd`s reports its new folder, not the one it started in;
    /// once it is gone, nothing.
    #[test]
    fn a_process_reports_the_folder_it_moved_to() {
        let dir = std::env::temp_dir().join(format!("pi-rpc-cwd-{}", std::process::id()));
        let moved = dir.join("moved here");
        std::fs::create_dir_all(&moved).unwrap();
        let mut shell = Command::new("/bin/sh")
            .args(["-c", "cd \"$1\" && echo ready && exec sleep 30", "sh"])
            .arg(&moved)
            .current_dir(&dir)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(shell.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert_eq!(line, "ready\n");
        let pid = shell.id();
        let found = super::process_cwd(pid);
        let _ = shell.kill();
        let _ = shell.wait();
        let gone = super::process_cwd(pid);
        let expected = moved.canonicalize().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(found, Some(expected));
        assert_eq!(gone, None);
    }

    /// A terminal whose foreground process group can't be read (a master
    /// side that is no terminal) gives the shell's own folder.
    #[cfg(unix)]
    #[test]
    fn a_terminal_without_a_readable_group_gives_the_shells_folder() {
        let found = super::foreground_cwd(-1, std::process::id());
        assert_eq!(found, std::env::current_dir().unwrap().canonicalize().ok());
    }

    /// A shell whose folder was deleted works nowhere that can be shown:
    /// nothing is reported (Linux would read `<path> (deleted)`).
    #[test]
    fn a_deleted_folder_is_not_reported() {
        let dir = std::env::temp_dir().join(format!("pi-rpc-gone-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut shell = Command::new("/bin/sh")
            .args(["-c", "cd \"$1\" && echo ready && exec sleep 30", "sh"])
            .arg(&dir)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(shell.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        std::fs::remove_dir(&dir).unwrap();
        let found = super::process_cwd(shell.id());
        let _ = shell.kill();
        let _ = shell.wait();
        assert_eq!(found, None);
    }

    use std::ffi::CStr;
    use std::os::fd::{FromRawFd, OwnedFd};

    /// A pseudo-terminal: its master and slave ends.
    #[cfg(unix)]
    fn pty() -> Option<(OwnedFd, OwnedFd)> {
        // SAFETY: every call sets up the new pty and nothing else.
        unsafe {
            let master = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY);
            if master < 0 || libc::grantpt(master) != 0 || libc::unlockpt(master) != 0 {
                if master >= 0 {
                    libc::close(master);
                }
                return None;
            }
            #[cfg(target_os = "linux")]
            let name = {
                let mut buf = [0u8; 1024];
                if libc::ptsname_r(master, buf.as_mut_ptr().cast(), buf.len()) != 0 {
                    libc::close(master);
                    return None;
                }
                CStr::from_bytes_until_nul(&buf).ok()?.to_owned()
            };
            #[cfg(target_os = "macos")]
            let name = {
                let ptr = libc::ptsname(master);
                if ptr.is_null() {
                    libc::close(master);
                    return None;
                }
                CStr::from_ptr(ptr).to_owned()
            };
            let slave = libc::open(name.as_ptr(), libc::O_RDWR | libc::O_NOCTTY);
            if slave < 0 {
                libc::close(master);
                return None;
            }
            Some((OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)))
        }
    }

    /// A job whose leader has exited while its other processes remain (a
    /// pipeline such as `true | (cd x; long)`) is still the foreground group,
    /// but its folder can no longer be read: the shell's own folder is given
    /// then. Skipped without `/bin/bash`, the shell that runs a job with the
    /// terminal unattended.
    #[cfg(unix)]
    #[test]
    fn an_exited_group_leader_gives_the_shells_folder() {
        use std::ffi::CString;
        use std::os::fd::AsRawFd;
        use std::time::{Duration, Instant};

        if !std::path::Path::new("/bin/bash").exists() {
            eprintln!("skipped: no /bin/bash");
            return;
        }
        let dir = std::env::temp_dir().join(format!("pi-rpc-leader-{}", std::process::id()));
        let shell_dir = dir.join("shell here");
        let job_dir = dir.join("job here");
        std::fs::create_dir_all(&shell_dir).unwrap();
        std::fs::create_dir_all(&job_dir).unwrap();
        let program = CString::new("/bin/bash").unwrap();
        let args = [
            CString::new("bash").unwrap(),
            CString::new("-c").unwrap(),
            CString::new("set -m; true | (cd \"$1\" && echo ready && exec /bin/sleep 30)").unwrap(),
            CString::new("bash").unwrap(),
            CString::new(job_dir.to_str().unwrap()).unwrap(),
        ];
        let (master, slave) = pty().expect("a pty");
        let slave_fd = slave.as_raw_fd();
        let folder = CString::new(shell_dir.to_str().unwrap()).unwrap();
        let mut argv: Vec<*const libc::c_char> = args.iter().map(|a| a.as_ptr()).collect();
        argv.push(std::ptr::null());
        // SAFETY: the child makes the slave its controlling terminal and
        // runs bash; the parent keeps `pid`.
        let pid = unsafe { libc::fork() };
        assert!(pid >= 0, "fork");
        if pid == 0 {
            // SAFETY: a session of its own with the slave as its terminal,
            // then bash in the shell's folder. No allocation, no unwinding.
            unsafe {
                libc::setsid();
                libc::ioctl(slave_fd, libc::TIOCSCTTY as libc::c_ulong, 0);
                for fd in 0..=2 {
                    libc::dup2(slave_fd, fd);
                }
                libc::chdir(folder.as_ptr());
                libc::execv(program.as_ptr(), argv.as_ptr());
                libc::_exit(127);
            }
        }
        drop(slave);
        let master_fd = master.as_raw_fd();
        let mut output = Vec::new();
        let mut buf = [0u8; 1024];
        let deadline = Instant::now() + Duration::from_secs(20);
        while !output.windows(5).any(|w| w == b"ready") {
            assert!(
                Instant::now() < deadline,
                "no ready from the job: {:?}",
                String::from_utf8_lossy(&output)
            );
            let mut poller = libc::pollfd {
                fd: master_fd,
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: `poll` waits on the master alone.
            if unsafe { libc::poll(&mut poller, 1, 1000) } <= 0 {
                continue;
            }
            // SAFETY: reads what the job wrote, into `buf`.
            let read = unsafe { libc::read(master_fd, buf.as_mut_ptr().cast(), buf.len()) };
            assert!(
                read > 0,
                "the pty closed: {:?}",
                String::from_utf8_lossy(&output)
            );
            output.extend_from_slice(&buf[..read as usize]);
        }
        // SAFETY: reads the foreground group of the pty.
        let group = u32::try_from(unsafe { libc::tcgetpgrp(master_fd) }).unwrap();
        let shell = u32::try_from(pid).unwrap();
        assert_ne!(group, shell, "the job did not get the terminal");
        // The leader goes once bash reaps it.
        let deadline = Instant::now() + Duration::from_secs(10);
        while super::process_cwd(group).is_some() {
            assert!(
                Instant::now() < deadline,
                "the job's leader is still running"
            );
        }
        let found = super::foreground_cwd(master_fd, shell);
        // SAFETY: ends the job and the shell; their ids are ours.
        unsafe {
            libc::kill(-(group as i32), libc::SIGKILL);
            libc::kill(pid, libc::SIGKILL);
            let mut status = 0;
            libc::waitpid(pid, &mut status, 0);
        }
        drop(master);
        let expected = shell_dir.canonicalize().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(found, Some(expected));
    }
}
