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
//! Windows' loopback port doesn't say, so there every client counts as the
//! owner's, as before.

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

/// A process's parent: Linux's `/proc/<pid>/stat`, macOS's `ps`. `Some(0)`
/// above the first process; None when it can't be read (the process is
/// gone, or the system doesn't say).
pub fn parent(pid: u32) -> Option<u32> {
    #[cfg(target_os = "linux")]
    {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // "pid (comm) state ppid …"; comm may hold spaces and parentheses.
        let rest = &stat[stat.rfind(')')? + 1..];
        rest.split_whitespace().nth(1)?.parse().ok()
    }
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("/bin/ps")
            .args(["-o", "ppid=", "-p", &pid.to_string()])
            .output()
            .ok()?;
        String::from_utf8_lossy(&out.stdout).trim().parse().ok()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        None
    }
}

/// Whether process `pid` is one of `agents` or descends from one, going
/// up through `parent` until the first process (whose parent is 0). Fails
/// closed: a process that can't be told (id 0, an ancestor that can't be
/// read, a line deeper than [`DEPTH`]) counts as an agent's.
pub fn descends_from(pid: u32, agents: &[u32], parent: impl Fn(u32) -> Option<u32>) -> bool {
    if pid == 0 {
        return true;
    }
    let mut current = pid;
    for _ in 0..DEPTH {
        if agents.contains(&current) {
            return true;
        }
        match parent(current) {
            Some(0) => return false,
            Some(up) => current = up,
            None => return true,
        }
    }
    true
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

    /// A fake process table: each pid's parent.
    fn table(pairs: &[(u32, u32)]) -> impl Fn(u32) -> Option<u32> + '_ {
        |pid| {
            pairs
                .iter()
                .find(|(child, _)| *child == pid)
                .map(|(_, up)| *up)
        }
    }

    #[test]
    fn an_agent_and_what_it_started_descend_from_it_and_nothing_else_does() {
        // 1 ← 10 (the app) ← 20 (the server) ← 30 (an agent) ← 40 ← 50
        let processes = [(1, 0), (10, 1), (20, 10), (30, 20), (40, 30), (50, 40)];
        let parent = table(&processes);
        let agents = [30, 99];
        assert!(descends_from(30, &agents, &parent), "the agent itself");
        assert!(descends_from(40, &agents, &parent));
        assert!(descends_from(50, &agents, &parent), "its grandchild");
        assert!(!descends_from(20, &agents, &parent), "the server (the hub)");
        assert!(!descends_from(10, &agents, &parent), "the app");
        assert!(!descends_from(1, &agents, &parent));
        assert!(!descends_from(40, &[], &parent), "no agents");
    }

    #[test]
    fn a_process_that_cant_be_told_counts_as_an_agents() {
        let processes = [(1, 0), (10, 1), (40, 77)];
        let parent = table(&processes);
        assert!(descends_from(0, &[30], &parent), "no id");
        assert!(descends_from(5, &[30], &parent), "gone");
        assert!(descends_from(40, &[30], &parent), "an ancestor is gone");
        assert!(!descends_from(10, &[30], &parent));
        // A loop (pids reused while walking) ends, failing closed.
        let looped = [(60, 61), (61, 60)];
        assert!(descends_from(60, &[30], table(&looped)));
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn the_kernel_names_the_process_that_connected_and_its_parent() {
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let me = std::process::id();
        assert_eq!(peer(&ours).unwrap().unwrap(), me);
        assert_eq!(peer(&theirs).unwrap().unwrap(), me);
        let up = parent(me).expect("this test's parent");
        assert_ne!(up, me);
        assert!(!descends_from(me, &[], parent));
        assert!(descends_from(me, &[up], parent));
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
