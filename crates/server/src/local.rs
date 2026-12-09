//! The server's endpoint on its own machine, which `stdio`, `status` and
//! `stop` join.
//!
//! - Unix: a socket in the 0700 state folder; who can open it is the owner.
//! - Windows (no Unix sockets for us to rely on): a TCP listener on
//!   `127.0.0.1`, any free port, and a random 256-bit token. Both go in
//!   `server.port` in the state folder (`%LOCALAPPDATA%`, which only the
//!   account can read), and a client's first line must carry that token,
//!   `{"type":"local","token":"…"}`, or it is dropped: another account on
//!   the machine can reach the port but can't read the token.
//!
//! Clients join it with `pi_rpc::remote::local::connect_endpoint`, which
//! the app's commands use too.
//!
//! On Linux and macOS the server also learns which process connected
//! ([`peer`]), so a program one of its agents started ([`descends_from`])
//! is told apart from the owner's: it may not take or answer secrets.
//! That narrows who can, it doesn't close the door: a process that left
//! the agent's tree before connecting (its parent exited and it was
//! reparented, a double fork, `setsid` under a service manager) looks like
//! any other of the owner's. Nor can the walk read past another account's
//! process where `/proc` is mounted with `hidepid`: there a program of the
//! owner's started through `sudo`, `doas` or `pkexec` (another account's
//! process in its line) counts as the owner's. Windows' loopback port
//! doesn't say who connected, nor does a Linux architecture [`peer`]
//! doesn't know, so there every client counts as the owner's, as before.

use std::io::Write as _;
use std::path::Path;

use anyhow::{Context as _, Result, bail};
pub use pi_rpc::remote::local::{LocalStream, relay_stream};

use crate::paths::Paths;

/// The listening endpoint; dropping it removes its socket or port file.
pub struct Listener {
    #[cfg(unix)]
    inner: std::os::unix::net::UnixListener,
    #[cfg(not(unix))]
    inner: std::net::TcpListener,
    /// What clients must present first (Windows).
    token: Option<String>,
    endpoint: std::path::PathBuf,
}

impl Listener {
    /// Listen at `paths`' endpoint, replacing one a server that is gone left
    /// behind; refused while a server answers there.
    pub fn bind(paths: &Paths) -> Result<Self> {
        if connect(paths).is_ok() {
            bail!("a server already listens at {}", paths.endpoint.display());
        }
        let _ = std::fs::remove_file(&paths.endpoint);
        #[cfg(unix)]
        {
            let inner = std::os::unix::net::UnixListener::bind(&paths.endpoint)
                .with_context(|| format!("could not listen on {}", paths.endpoint.display()))?;
            Ok(Self {
                inner,
                token: None,
                endpoint: paths.endpoint.clone(),
            })
        }
        #[cfg(not(unix))]
        {
            let inner = std::net::TcpListener::bind(("127.0.0.1", 0))
                .context("could not listen on a loopback port")?;
            let token = token()?;
            let record = serde_json::json!({"port": inner.local_addr()?.port(), "token": token});
            write_atomically(&paths.endpoint, record.to_string().as_bytes())?;
            Ok(Self {
                inner,
                token: Some(token),
                endpoint: paths.endpoint.clone(),
            })
        }
    }

    pub fn accept(&self) -> std::io::Result<LocalStream> {
        self.inner.accept().map(|(stream, _)| stream)
    }

    /// What a client's first line must carry, on Windows.
    pub fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    /// Where it listens, for the log.
    pub fn describe(&self) -> String {
        #[cfg(not(unix))]
        if let Ok(address) = self.inner.local_addr() {
            return format!("{address} ({})", self.endpoint.display());
        }
        self.endpoint.display().to_string()
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.endpoint);
    }
}

/// Join the server at `paths`' endpoint. On Windows the token line is
/// already sent: what follows is the relay.
pub fn connect(paths: &Paths) -> std::io::Result<LocalStream> {
    pi_rpc::remote::local::connect_endpoint(&paths.endpoint)
}

/// Whether `message`, a local client's first, carries `token`.
#[cfg_attr(unix, allow(dead_code))]
pub fn presents(message: &serde_json::Value, token: &str) -> bool {
    use subtle::ConstantTimeEq as _;
    message["type"] == "local"
        && message["token"]
            .as_str()
            .is_some_and(|given| given.as_bytes().ct_eq(token.as_bytes()).into())
}

/// How many ancestors [`descends_from`] looks at before it gives up.
const DEPTH: usize = 64;

/// The process that connected `stream`, as the kernel says (Linux
/// `SO_PEERCRED`, macOS `LOCAL_PEERPID`): its id when it connected. None
/// where it can't be told (Windows' loopback port, another system).
pub fn peer(stream: &LocalStream) -> Option<std::io::Result<u32>> {
    #[cfg(all(
        target_os = "linux",
        any(
            target_arch = "x86_64",
            target_arch = "x86",
            target_arch = "aarch64",
            target_arch = "arm",
            target_arch = "riscv64",
            target_arch = "loongarch64",
            target_arch = "s390x"
        )
    ))]
    {
        // <sys/socket.h> on these architectures (others number them
        // differently).
        const SOL_SOCKET: std::ffi::c_int = 1;
        const SO_PEERCRED: std::ffi::c_int = 17;
        // `struct ucred`.
        #[repr(C)]
        #[derive(Default)]
        struct Credentials {
            pid: i32,
            uid: u32,
            gid: u32,
        }
        let mut credentials = Credentials::default();
        let read = socket_option(stream, SOL_SOCKET, SO_PEERCRED, &mut credentials);
        Some(read.map(|()| credentials.pid.max(0) as u32))
    }
    #[cfg(target_os = "macos")]
    {
        // <sys/un.h>.
        const SOL_LOCAL: std::ffi::c_int = 0;
        const LOCAL_PEERPID: std::ffi::c_int = 0x002;
        let mut pid: i32 = 0;
        let read = socket_option(stream, SOL_LOCAL, LOCAL_PEERPID, &mut pid);
        Some(read.map(|()| pid.max(0) as u32))
    }
    #[cfg(not(any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(
                target_arch = "x86_64",
                target_arch = "x86",
                target_arch = "aarch64",
                target_arch = "arm",
                target_arch = "riscv64",
                target_arch = "loongarch64",
                target_arch = "s390x"
            )
        )
    )))]
    {
        let _ = stream;
        None
    }
}

/// Read socket option `name` at `level` of `stream` into `value`, which
/// must be the option's C type. (Unused on a Linux architecture [`peer`]
/// doesn't know.)
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[allow(dead_code)]
fn socket_option<T>(
    stream: &LocalStream,
    level: std::ffi::c_int,
    name: std::ffi::c_int,
    value: &mut T,
) -> std::io::Result<()> {
    use std::ffi::{c_int, c_void};
    use std::os::fd::AsRawFd as _;
    unsafe extern "C" {
        fn getsockopt(
            socket: c_int,
            level: c_int,
            name: c_int,
            value: *mut c_void,
            length: *mut u32,
        ) -> c_int;
    }
    let mut length = std::mem::size_of::<T>() as u32;
    // SAFETY: the descriptor stays open while `stream` is borrowed, and
    // `value` is writable for `length` bytes, the size of the C type the
    // option fills.
    let read = unsafe {
        getsockopt(
            stream.as_raw_fd(),
            level,
            name,
            (value as *mut T).cast(),
            &mut length,
        )
    };
    if read == -1 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// What [`parent`] says of a process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    not(any(target_os = "linux", target_os = "macos")),
    allow(dead_code)
)]
pub enum Up {
    /// Its parent's id; 0 above the first process.
    Parent(u32),
    /// It can't be read and belongs to another account: it is there, but
    /// this account may not signal it (Linux's `/proc` mounted with
    /// `hidepid` hides other accounts' processes).
    Foreign,
    /// It can't be read otherwise: gone, or the system doesn't say.
    Unknown,
}

/// Where a process's line of parents leads ([`descends_from`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// To one of the agents: it is one, or one of them started it.
    Agent,
    /// To no agent.
    Owner,
    /// Nobody can tell: it counts as an agent's.
    Unknown,
}

/// A process's parent: Linux's `/proc/<pid>/stat`, macOS's `ps`.
pub fn parent(pid: u32) -> Up {
    #[cfg(target_os = "linux")]
    {
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            return unreadable(pid);
        };
        // "pid (comm) state ppid …"; comm may hold spaces and parentheses.
        let ppid = stat
            .rfind(')')
            .and_then(|end| stat[end + 1..].split_whitespace().nth(1))
            .and_then(|ppid| ppid.parse().ok());
        ppid.map_or(Up::Unknown, Up::Parent)
    }
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("/bin/ps")
            .args(["-o", "ppid=", "-p", &pid.to_string()])
            .output();
        let ppid = out
            .ok()
            .and_then(|out| String::from_utf8_lossy(&out.stdout).trim().parse().ok());
        ppid.map_or_else(|| unreadable(pid), Up::Parent)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        Up::Unknown
    }
}

/// What a process whose parent can't be read is: [`Up::Foreign`] when it
/// is there but another account's (signal 0 refused with `EPERM`), else
/// [`Up::Unknown`].
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn unreadable(pid: u32) -> Up {
    unsafe extern "C" {
        fn kill(pid: i32, signal: std::ffi::c_int) -> std::ffi::c_int;
    }
    // Same number on Linux and macOS.
    const EPERM: i32 = 1;
    let Some(pid) = i32::try_from(pid).ok().filter(|pid| *pid > 0) else {
        return Up::Unknown;
    };
    // SAFETY: signal 0 sends nothing; it only says whether the process is
    // there and this account may signal it.
    let sent = unsafe { kill(pid, 0) };
    if sent == -1 && std::io::Error::last_os_error().raw_os_error() == Some(EPERM) {
        Up::Foreign
    } else {
        Up::Unknown
    }
}

/// Where the line of process `pid` leads: to one of `agents` (it is one or
/// descends from one), going up through `parent`. It stops at the first
/// process (id 1, never read: under `hidepid` it can't be, and it is no
/// agent's), above it (parent 0), or at an ancestor that is another
/// account's ([`Up::Foreign`]): agents run as this account, so nothing
/// above that one is an agent's child line. Fails closed
/// ([`Origin::Unknown`]): `pid` 0, `pid` itself unreadable (gone, or
/// another account's), an ancestor that is gone or the system won't
/// describe, a line deeper than [`DEPTH`].
pub fn descends_from(pid: u32, agents: &[u32], parent: impl Fn(u32) -> Up) -> Origin {
    if pid == 0 {
        return Origin::Unknown;
    }
    let mut current = pid;
    for _ in 0..DEPTH {
        if agents.contains(&current) {
            return Origin::Agent;
        }
        if current == 1 {
            return Origin::Owner;
        }
        match parent(current) {
            Up::Parent(0) => return Origin::Owner,
            Up::Parent(up) => current = up,
            Up::Foreign if current != pid => return Origin::Owner,
            Up::Foreign | Up::Unknown => return Origin::Unknown,
        }
    }
    Origin::Unknown
}

/// 32 random bytes, in hex.
pub fn token() -> Result<String> {
    use ring::rand::SecureRandom as _;
    let mut bytes = [0u8; 32];
    ring::rand::SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| anyhow::anyhow!("the system gave no random bytes"))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Write `bytes` to `file` through a temporary file renamed over it, so a
/// client never reads half of it.
#[cfg_attr(unix, allow(dead_code))]
fn write_atomically(file: &Path, bytes: &[u8]) -> Result<()> {
    let temp = file.with_extension(format!("tmp-{}", std::process::id()));
    let written = std::fs::File::create(&temp)
        .and_then(|mut out| out.write_all(bytes).and_then(|()| out.sync_all()))
        .and_then(|()| std::fs::rename(&temp, file));
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written.with_context(|| format!("could not write {}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_the_right_token_opens_the_door() {
        let token = token().unwrap();
        assert_eq!(token.len(), 64);
        assert!(presents(&json!({"type": "local", "token": token}), &token));
        assert!(!presents(
            &json!({"type": "local", "token": "0".repeat(64)}),
            &token
        ));
        assert!(!presents(&json!({"type": "hello", "version": 1}), &token));
        assert!(!presents(&json!({"type": "local"}), &token));
    }

    /// A fake process table: what [`parent`] says of each pid (pids not
    /// listed are gone).
    fn table(rows: &[(u32, Up)]) -> impl Fn(u32) -> Up + '_ {
        |pid| {
            rows.iter()
                .find(|(child, _)| *child == pid)
                .map_or(Up::Unknown, |(_, up)| *up)
        }
    }

    /// Each pid's parent, every one readable.
    fn tree(pairs: &[(u32, u32)]) -> Vec<(u32, Up)> {
        pairs
            .iter()
            .map(|(pid, up)| (*pid, Up::Parent(*up)))
            .collect()
    }

    #[test]
    fn an_agent_and_what_it_started_descend_from_it_and_nothing_else_does() {
        // 1 ← 10 (the app) ← 20 (the server) ← 30 (an agent) ← 40 ← 50
        let processes = tree(&[(1, 0), (10, 1), (20, 10), (30, 20), (40, 30), (50, 40)]);
        let parent = table(&processes);
        let agents = [30, 99];
        let origin = |pid, agents: &[u32]| descends_from(pid, agents, &parent);
        assert_eq!(origin(30, &agents), Origin::Agent, "the agent itself");
        assert_eq!(origin(40, &agents), Origin::Agent);
        assert_eq!(origin(50, &agents), Origin::Agent, "its grandchild");
        assert_eq!(origin(20, &agents), Origin::Owner, "the server (the hub)");
        assert_eq!(origin(10, &agents), Origin::Owner, "the app");
        assert_eq!(origin(1, &agents), Origin::Owner);
        assert_eq!(origin(40, &[]), Origin::Owner, "no agents");
    }

    #[test]
    fn a_process_that_cant_be_told_counts_as_an_agents() {
        let processes = tree(&[(1, 0), (10, 1), (40, 77)]);
        let parent = table(&processes);
        let origin = |pid| descends_from(pid, &[30], &parent);
        assert_eq!(origin(0), Origin::Unknown, "no id");
        assert_eq!(origin(5), Origin::Unknown, "gone");
        assert_eq!(origin(40), Origin::Unknown, "an ancestor is gone");
        assert_eq!(origin(10), Origin::Owner);
        // A loop (pids reused while walking) ends, failing closed.
        let looped = tree(&[(60, 61), (61, 60)]);
        assert_eq!(descends_from(60, &[30], table(&looped)), Origin::Unknown);
    }

    /// On a host whose `/proc` hides other accounts' processes (`hidepid`),
    /// the line of an owner's program ends at the first process or at an
    /// ancestor of another account, never read: it is the owner's, not
    /// unknown. The process that connected must itself be readable.
    #[test]
    fn the_line_ends_at_the_first_process_or_at_another_accounts() {
        // 1 (never read) ← 10 (systemd --user) ← 20 (the app) ← 30 (an agent) ← 40
        let hidden = [
            (1, Up::Foreign),
            (10, Up::Parent(1)),
            (20, Up::Parent(10)),
            (30, Up::Parent(20)),
            (40, Up::Parent(30)),
        ];
        let parent = table(&hidden);
        let origin = |pid| descends_from(pid, &[30], &parent);
        assert_eq!(origin(20), Origin::Owner, "stops at 1, unread");
        assert_eq!(origin(10), Origin::Owner);
        assert_eq!(origin(1), Origin::Owner);
        assert_eq!(origin(40), Origin::Agent);
        // Under a login of another account (sshd as root, unreadable): the
        // line ends there.
        let login = [
            (500, Up::Foreign),
            (510, Up::Parent(500)),
            (520, Up::Parent(510)),
        ];
        let parent = table(&login);
        assert_eq!(descends_from(520, &[30], &parent), Origin::Owner);
        assert_eq!(descends_from(520, &[510], &parent), Origin::Agent);
        // The process that connected unreadable, another account's or gone:
        // nobody can tell.
        assert_eq!(descends_from(500, &[30], &parent), Origin::Unknown);
        assert_eq!(descends_from(600, &[30], &parent), Origin::Unknown);
        // An ancestor gone (not another account's) still fails closed.
        let gone = [(700, Up::Parent(710)), (710, Up::Unknown)];
        assert_eq!(descends_from(700, &[30], table(&gone)), Origin::Unknown);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn the_kernel_names_the_process_that_connected_and_its_parent() {
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let me = std::process::id();
        assert_eq!(peer(&ours).unwrap().unwrap(), me);
        assert_eq!(peer(&theirs).unwrap().unwrap(), me);
        let Up::Parent(up) = parent(me) else {
            panic!("this test's parent");
        };
        assert_ne!(up, me);
        assert_eq!(descends_from(me, &[], parent), Origin::Owner);
        assert_eq!(descends_from(me, &[up], parent), Origin::Agent);
        // Gone: no process has the largest id a pid can be.
        assert_eq!(parent(i32::MAX as u32), Up::Unknown);
    }

    /// The first process is root's: to any other account, signal 0 is
    /// refused, so it reads as foreign; a process that isn't there, or no
    /// pid, is unknown.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn another_accounts_process_that_cant_be_read_is_foreign() {
        unsafe extern "C" {
            fn kill(pid: i32, signal: std::ffi::c_int) -> std::ffi::c_int;
        }
        assert_eq!(unreadable(0), Up::Unknown);
        assert_eq!(unreadable(i32::MAX as u32), Up::Unknown, "gone");
        // SAFETY: signal 0 sends nothing; it only says whether this account
        // may signal the first process.
        if unsafe { kill(1, 0) } == 0 {
            // Root, or a rootless container or sandbox whose first process
            // is this account's: no other account's process to try.
            return;
        }
        assert_eq!(unreadable(1), Up::Foreign);
    }

    #[test]
    fn the_port_file_is_written_whole() {
        let dir = std::env::temp_dir().join(format!("gss-local-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("server.port");
        write_atomically(&file, br#"{"port":4242,"token":"ab"}"#).unwrap();
        write_atomically(&file, br#"{"port":4243,"token":"cd"}"#).unwrap();
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            r#"{"port":4243,"token":"cd"}"#
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
