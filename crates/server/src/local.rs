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

use std::io::{BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use pi_rpc::remote::{Stream, plain};

use crate::paths::Paths;

/// How long a local liveness probe waits for the server to answer `hello`.
pub(crate) const PROBE_DEADLINE: Duration = Duration::from_secs(2);

/// How long quick endpoint reachability and accept-loop wake probes wait.
const REACHABLE_DEADLINE: Duration = Duration::from_millis(200);

/// Maximum `hello` reply size accepted when probing a local server.
const PROBE_LINE_LIMIT: usize = 64 * 1024;

#[cfg(unix)]
pub type LocalStream = std::os::unix::net::UnixStream;
#[cfg(not(unix))]
pub type LocalStream = std::net::TcpStream;

/// Where the running server holds its OS-enforced single-instance lock.
pub fn lock_path(paths: &Paths) -> PathBuf {
    paths.dir.join("server.lock")
}

/// Where the lock holder records its identity so lifecycle commands can tell
/// which instance owns the state folder and which options it started with.
fn pid_path(paths: &Paths) -> PathBuf {
    paths.dir.join("server.pid")
}

/// Metadata recorded in `<state>/server.pid` while a server holds
/// `<state>/server.lock`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockOwner {
    pub pid: u32,
    pub instance: String,
    pub args: Vec<String>,
}

/// An exclusive OS lock on `<state>/server.lock`, held while a server owns and
/// can write the state folder so two servers never run against it at once.
pub struct InstanceLock {
    file: std::fs::File,
    pid_path: PathBuf,
    #[cfg(test)]
    instance: String,
}

impl InstanceLock {
    /// Acquire `<state>/server.lock` exclusively with a fresh instance ID and
    /// empty startup options; fails if another server instance already holds
    /// the lock.
    #[cfg(test)]
    pub fn acquire(paths: &Paths) -> Result<Self> {
        let instance = token()?;
        Self::acquire_for_server(paths, &instance, &[])
    }

    /// Acquire `<state>/server.lock` exclusively and record `instance` and
    /// `args` alongside this process's PID; fails if another server instance
    /// already holds the exclusive lock.
    pub fn acquire_for_server(paths: &Paths, instance: &str, args: &[String]) -> Result<Self> {
        let path = lock_path(paths);
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let file = options
            .open(&path)
            .with_context(|| format!("could not open {}", path.display()))?;
        let deadline = Instant::now() + PROBE_DEADLINE;
        loop {
            match file.try_lock() {
                Ok(()) => {
                    let pid_path = pid_path(paths);
                    // Clear any leftover file from a crashed predecessor before
                    // publishing our metadata so concurrent readers never see a
                    // stale owner while our exclusive lock is held.
                    let _ = std::fs::remove_file(&pid_path);
                    let record = serde_json::json!({
                        "pid": std::process::id(),
                        "instance": instance,
                        "args": args,
                    });
                    write_atomically(&pid_path, format!("{record}\n").as_bytes())?;
                    return Ok(Self {
                        file,
                        pid_path,
                        #[cfg(test)]
                        instance: instance.to_string(),
                    });
                }
                Err(std::fs::TryLockError::WouldBlock) => {
                    // Distinguish exclusive server ownership from transient
                    // shared-lock probes (`is_locked`): an exclusive owner also
                    // blocks `try_lock_shared()`, whereas shared probes allow it.
                    match file.try_lock_shared() {
                        Ok(()) => {
                            let _ = file.unlock();
                            if Instant::now() < deadline {
                                std::thread::yield_now();
                                std::thread::sleep(Duration::from_millis(2));
                                continue;
                            }
                            bail!(
                                "could not acquire {} within {:?} while lock probes were active",
                                path.display(),
                                PROBE_DEADLINE
                            );
                        }
                        Err(std::fs::TryLockError::WouldBlock) => {
                            bail!("a server already listens at {}", paths.endpoint.display());
                        }
                        Err(std::fs::TryLockError::Error(err)) => {
                            return Err(err)
                                .with_context(|| format!("could not lock {}", path.display()));
                        }
                    }
                }
                Err(std::fs::TryLockError::Error(err)) => {
                    return Err(err).with_context(|| format!("could not lock {}", path.display()));
                }
            }
        }
    }

    /// The unique instance ID recorded for this lock holder.
    #[cfg(test)]
    pub fn instance(&self) -> &str {
        &self.instance
    }
}

impl Drop for InstanceLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.pid_path);
        // Explicitly unlock before closing so a sibling thread mid-`fork()`
        // on Unix cannot briefly retain the OS lock before `O_CLOEXEC`.
        let _ = self.file.unlock();
    }
}

/// Whether a server currently holds `<state>/server.lock`.
pub fn is_locked(paths: &Paths) -> bool {
    let path = lock_path(paths);
    let Ok(file) = std::fs::OpenOptions::new().read(true).open(&path) else {
        return false;
    };
    match file.try_lock_shared() {
        Ok(()) => {
            let _ = file.unlock();
            false
        }
        Err(std::fs::TryLockError::WouldBlock) => true,
        Err(std::fs::TryLockError::Error(_)) => false,
    }
}

/// Identity recorded in `<state>/server.pid` while a server holds
/// `<state>/server.lock`.
pub fn lock_owner(paths: &Paths) -> Option<LockOwner> {
    match lock_state(paths) {
        LockState::Owned(owner) => Some(owner),
        LockState::Unlocked | LockState::Unknown => None,
    }
}

/// The owner recorded in `server.pid` text, if it parses.
fn parse_owner(text: &str) -> Option<LockOwner> {
    let record: serde_json::Value = serde_json::from_str(text.trim()).ok()?;
    let pid = record["pid"].as_u64().and_then(|p| u32::try_from(p).ok())?;
    let instance = record["instance"].as_str()?.to_string();
    let args = record["args"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    Some(LockOwner {
        pid,
        instance,
        args,
    })
}

/// Who owns the state folder according to `<state>/server.lock`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LockState {
    /// No server holds the lock: none runs, or one that predates the lock.
    Unlocked,
    /// A server holds the lock and has published its identity.
    Owned(LockOwner),
    /// A server holds the lock but its identity can't be read: it has not
    /// published `server.pid` yet, or already removed it on its way out.
    Unknown,
}

/// The current [`LockState`] of `paths`' state folder, read in one pass: the
/// lock is held both before and after `server.pid` is read, so the identity
/// read belongs to the holder seen, and a server that only takes the lock
/// midway reads as `Unlocked`, never as an unknown holder.
pub fn lock_state(paths: &Paths) -> LockState {
    if !is_locked(paths) {
        return LockState::Unlocked;
    }
    let text = std::fs::read_to_string(pid_path(paths)).ok();
    if !is_locked(paths) {
        return LockState::Unlocked;
    }
    match text.as_deref().and_then(parse_owner) {
        Some(owner) => LockState::Owned(owner),
        None => LockState::Unknown,
    }
}

/// PID recorded in `<state>/server.pid` while a server holds `<state>/server.lock`.
pub fn lock_owner_pid(paths: &Paths) -> Option<u32> {
    lock_owner(paths).map(|owner| owner.pid)
}

/// The listening endpoint; dropping it removes its socket or port file and
/// then releases its handle to the single-instance lock.
pub struct Listener {
    #[cfg(unix)]
    inner: std::os::unix::net::UnixListener,
    #[cfg(not(unix))]
    inner: std::net::TcpListener,
    /// What clients must present first (Windows).
    token: Option<String>,
    endpoint: PathBuf,
    /// Held last so `Drop` removes the endpoint and closes `inner` before
    /// releasing this handle to `<state>/server.lock`.
    _lock: Arc<InstanceLock>,
}

impl Listener {
    /// Acquire the single-instance lock and listen at `paths`' endpoint,
    /// replacing one a server that is gone left behind; refused while a
    /// server holds the lock or answers there.
    #[cfg(test)]
    pub fn bind(paths: &Paths) -> Result<Self> {
        let lock = Arc::new(InstanceLock::acquire(paths)?);
        Self::bind_with_lock(paths, lock)
    }

    /// Listen at `paths`' endpoint while holding an already-acquired `lock`.
    pub fn bind_with_lock(paths: &Paths, lock: Arc<InstanceLock>) -> Result<Self> {
        ensure_available(paths)?;
        let _ = std::fs::remove_file(&paths.endpoint);
        #[cfg(unix)]
        {
            let inner = std::os::unix::net::UnixListener::bind(&paths.endpoint)
                .with_context(|| format!("could not listen on {}", paths.endpoint.display()))?;
            Ok(Self {
                inner,
                token: None,
                endpoint: paths.endpoint.clone(),
                _lock: lock,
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
                _lock: lock,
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

/// Refuse an endpoint still served by an older server that ignores the lock.
pub fn ensure_available(paths: &Paths) -> Result<()> {
    if is_reachable(paths) {
        bail!("a server already listens at {}", paths.endpoint.display());
    }
    Ok(())
}

/// Join the server at `paths`' endpoint. On Windows the token line is
/// already sent: what follows is the relay.
pub fn connect(paths: &Paths) -> std::io::Result<LocalStream> {
    connect_with_timeout(paths, PROBE_DEADLINE)
}

pub(crate) fn connect_with_timeout(
    paths: &Paths,
    timeout: Duration,
) -> std::io::Result<LocalStream> {
    #[cfg(unix)]
    {
        unix_connect_with_timeout(&paths.endpoint, timeout)
    }
    #[cfg(not(unix))]
    {
        let (port, token) = read_endpoint(&paths.endpoint)?;
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        let timeout = timeout.max(Duration::from_millis(1));
        // On Windows, connecting to a stale closed loopback port retries SYN
        // for ~2s before ECONNREFUSED; cap the loopback handshake so lifecycle
        // retries against a stale server.port never stall for seconds.
        let connect_timeout = timeout.min(REACHABLE_DEADLINE);
        let mut stream = LocalStream::connect_timeout(&addr, connect_timeout)?;
        stream.set_write_timeout(Some(timeout))?;
        let line = serde_json::json!({"type": "local", "token": token});
        stream.write_all(format!("{line}\n").as_bytes())?;
        stream.flush()?;
        stream.set_write_timeout(None)?;
        Ok(stream)
    }
}

#[cfg(unix)]
fn unix_connect_with_timeout(path: &Path, timeout: Duration) -> std::io::Result<LocalStream> {
    use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
    use std::os::unix::ffi::OsStrExt as _;

    if timeout.is_zero() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "unix connect timed out",
        ));
    }

    let bytes = path.as_os_str().as_bytes();
    if bytes.contains(&0) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "socket path contains interior NUL",
        ));
    }
    // SAFETY: `libc::sockaddr_un` is a C POD struct where all-zero is valid.
    let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    if bytes.len() >= addr.sun_path.len() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "socket path is too long",
        ));
    }
    addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
    for (dst, &src) in addr.sun_path.iter_mut().zip(bytes.iter()) {
        *dst = src as libc::c_char;
    }
    let addr_len =
        (std::mem::offset_of!(libc::sockaddr_un, sun_path) + bytes.len() + 1) as libc::socklen_t;

    #[cfg(target_os = "linux")]
    let sock_type = libc::SOCK_STREAM | libc::SOCK_CLOEXEC;
    #[cfg(not(target_os = "linux"))]
    let sock_type = libc::SOCK_STREAM;
    // SAFETY: `socket` creates a new AF_UNIX stream descriptor; checked for `< 0` below.
    let raw_fd = unsafe { libc::socket(libc::AF_UNIX, sock_type, 0) };
    if raw_fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `raw_fd` is a freshly created, unowned valid file descriptor.
    let fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };

    #[cfg(not(target_os = "linux"))]
    {
        // SAFETY: reading FD flags on our owned open descriptor.
        let fd_flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFD) };
        if fd_flags < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: setting FD_CLOEXEC on our owned open descriptor.
        if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, fd_flags | libc::FD_CLOEXEC) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    // SAFETY: reading status flags on our owned open descriptor.
    let status_flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFL) };
    if status_flags < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: enabling O_NONBLOCK on our owned open descriptor.
    if unsafe {
        libc::fcntl(
            fd.as_raw_fd(),
            libc::F_SETFL,
            status_flags | libc::O_NONBLOCK,
        )
    } < 0
    {
        return Err(std::io::Error::last_os_error());
    }

    let deadline = Instant::now() + timeout;
    loop {
        // SAFETY: `fd` is open and `addr` is a valid `sockaddr_un` of length `addr_len`.
        let rc = unsafe {
            libc::connect(
                fd.as_raw_fd(),
                (&raw const addr).cast::<libc::sockaddr>(),
                addr_len,
            )
        };
        if rc == 0 {
            break;
        }
        let err = std::io::Error::last_os_error();
        let raw = err.raw_os_error();
        if raw == Some(libc::EISCONN) {
            break;
        }
        if raw == Some(libc::EINTR) {
            if Instant::now() >= deadline {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "unix connect timed out",
                ));
            }
            continue;
        }
        if raw == Some(libc::EAGAIN) || raw == Some(libc::EWOULDBLOCK) {
            // On Linux, a non-blocking AF_UNIX connect returns EAGAIN when the
            // listener's accept queue is full. Retry until the deadline passes.
            let Some(remaining) = deadline
                .checked_duration_since(Instant::now())
                .filter(|dur| !dur.is_zero())
            else {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "unix connect timed out",
                ));
            };
            std::thread::sleep(remaining.min(Duration::from_millis(5)));
            // No retry once the budget is spent, even after the last sleep.
            if Instant::now() >= deadline {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "unix connect timed out",
                ));
            }
            continue;
        }
        if raw == Some(libc::EINPROGRESS) || raw == Some(libc::EALREADY) {
            loop {
                let Some(remaining) = deadline
                    .checked_duration_since(Instant::now())
                    .filter(|dur| !dur.is_zero())
                else {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "unix connect timed out",
                    ));
                };
                let poll_ms = i32::try_from(remaining.as_millis().max(1)).unwrap_or(i32::MAX);
                let mut pfd = libc::pollfd {
                    fd: fd.as_raw_fd(),
                    events: libc::POLLOUT,
                    revents: 0,
                };
                // SAFETY: `pfd` points to a valid single `pollfd` element.
                let ready = unsafe { libc::poll(&raw mut pfd, 1, poll_ms) };
                if ready < 0 {
                    let poll_err = std::io::Error::last_os_error();
                    if poll_err.kind() == std::io::ErrorKind::Interrupted {
                        continue;
                    }
                    return Err(poll_err);
                }
                if ready == 0 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "unix connect timed out",
                    ));
                }
                let mut so_error: libc::c_int = 0;
                let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
                // SAFETY: `so_error` and `len` are valid out-pointers for SO_ERROR.
                let opt = unsafe {
                    libc::getsockopt(
                        fd.as_raw_fd(),
                        libc::SOL_SOCKET,
                        libc::SO_ERROR,
                        (&raw mut so_error).cast::<libc::c_void>(),
                        &raw mut len,
                    )
                };
                if opt < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if so_error != 0 {
                    return Err(std::io::Error::from_raw_os_error(so_error));
                }
                break;
            }
            break;
        }
        return Err(err);
    }

    // Restore blocking mode to match `UnixStream::connect`.
    // SAFETY: restoring original status flags on our owned open descriptor.
    if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, status_flags) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(LocalStream::from(fd))
}

/// Wake a stopping server's blocked accept loop without waiting for `hello`.
pub fn wake(paths: &Paths) {
    let _ = connect_with_timeout(paths, REACHABLE_DEADLINE);
}

/// Whether a listener currently accepts connections at `paths`' endpoint,
/// without requiring a `hello` reply.
pub fn is_reachable(paths: &Paths) -> bool {
    match connect_with_timeout(paths, REACHABLE_DEADLINE) {
        Ok(_) => true,
        // On Unix, a saturated accept queue causes non-blocking AF_UNIX connect
        // to time out rather than return ENOENT/ECONNREFUSED, which still means
        // a live listener owns the socket.
        #[cfg(unix)]
        Err(err) if err.kind() == std::io::ErrorKind::TimedOut => true,
        Err(_) => false,
    }
}

/// Verify that a live server actually answers `hello` at `paths`' endpoint
/// (rather than merely accepting into a dying listen backlog).
#[cfg(test)]
pub fn is_alive(paths: &Paths) -> bool {
    probe_hello(paths, PROBE_DEADLINE).is_ok()
}

fn read_probe_line<R: std::io::Read>(
    reader: &mut BufReader<R>,
    deadline: Instant,
    set_timeout: impl FnMut(&R, Duration) -> std::io::Result<()>,
) -> std::io::Result<Vec<u8>> {
    read_probe_line_with_clock(reader, deadline, Instant::now, set_timeout)
}

fn read_probe_line_with_clock<R: std::io::Read>(
    reader: &mut BufReader<R>,
    deadline: Instant,
    mut now: impl FnMut() -> Instant,
    mut set_timeout: impl FnMut(&R, Duration) -> std::io::Result<()>,
) -> std::io::Result<Vec<u8>> {
    let mut line = Vec::new();
    let mut total = 0usize;
    loop {
        let remaining = deadline
            .checked_duration_since(now())
            .filter(|dur| !dur.is_zero())
            .ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::TimedOut, "hello probe timed out")
            })?;
        set_timeout(reader.get_ref(), remaining.max(Duration::from_millis(1)))?;
        let available = match reader.fill_buf() {
            Ok(available) => available,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        };
        if available.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "server closed before hello",
            ));
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if total + take > PROBE_LINE_LIMIT {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "hello line too long",
                ));
            }
            line.extend_from_slice(&available[..take]);
            reader.consume(take);
            return Ok(line);
        }
        let len = available.len();
        if total + len > PROBE_LINE_LIMIT {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "hello line too long",
            ));
        }
        line.extend_from_slice(available);
        total += len;
        reader.consume(len);
    }
}

/// Probe `paths`' endpoint for a valid `hello` reply within `timeout`.
pub fn probe_hello(paths: &Paths, timeout: Duration) -> std::io::Result<()> {
    if timeout.is_zero() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "hello probe timed out",
        ));
    }
    let deadline = Instant::now() + timeout;
    let mut stream = connect_with_timeout(paths, timeout)?;
    let remaining = deadline
        .checked_duration_since(Instant::now())
        .filter(|dur| !dur.is_zero())
        .ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::TimedOut, "hello probe timed out")
        })?;
    let write_timeout = remaining.max(Duration::from_millis(1));
    stream.set_read_timeout(Some(write_timeout))?;
    stream.set_write_timeout(Some(write_timeout))?;
    let hello = plain::hello();
    stream.write_all(format!("{hello}\n").as_bytes())?;
    stream.flush()?;
    let mut reader = BufReader::new(stream);
    let line = read_probe_line(&mut reader, deadline, |stream, timeout| {
        stream.set_read_timeout(Some(timeout))
    })?;
    let reply: serde_json::Value = serde_json::from_slice(&line).map_err(|err| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("invalid hello reply: {err}"),
        )
    })?;
    plain::check_hello(&reply)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::ConnectionRefused, err.to_string()))
}

/// The relay's stream over a local connection.
pub fn relay_stream(stream: LocalStream) -> Stream {
    #[cfg(unix)]
    {
        Stream::Unix(stream)
    }
    #[cfg(not(unix))]
    {
        Stream::Tcp(stream)
    }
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

/// The port and token in a Windows `server.port`.
#[cfg_attr(unix, allow(dead_code))]
fn read_endpoint(file: &Path) -> std::io::Result<(u16, String)> {
    let text = std::fs::read_to_string(file)?;
    let record: serde_json::Value = serde_json::from_str(&text)?;
    let invalid = || std::io::Error::new(std::io::ErrorKind::InvalidData, "a damaged server.port");
    let port = record["port"]
        .as_u64()
        .and_then(|port| u16::try_from(port).ok())
        .ok_or_else(invalid)?;
    let token = record["token"].as_str().ok_or_else(invalid)?.to_string();
    Ok((port, token))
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

    #[test]
    fn the_port_file_round_trips_and_a_damaged_one_is_refused() {
        let dir = std::env::temp_dir().join(format!("gss-local-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("server.port");
        write_atomically(&file, br#"{"port":4242,"token":"ab"}"#).unwrap();
        assert_eq!(read_endpoint(&file).unwrap(), (4242, "ab".to_string()));
        write_atomically(&file, br#"{"port":70000,"token":"ab"}"#).unwrap();
        assert!(read_endpoint(&file).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn instance_lock_prevents_concurrent_bind_and_releases_on_drop() {
        let dir = std::env::temp_dir().join(format!("gss-lock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = Paths::in_dir(&dir);
        paths.create().unwrap();

        assert!(!is_locked(&paths));
        assert_eq!(lock_owner_pid(&paths), None);
        let first = Listener::bind(&paths).unwrap();
        assert!(is_locked(&paths));
        assert_eq!(lock_owner_pid(&paths), Some(std::process::id()));
        assert!(Listener::bind(&paths).is_err());

        drop(first);
        assert!(!is_locked(&paths));
        assert_eq!(lock_owner_pid(&paths), None);

        let second = Listener::bind(&paths).unwrap();
        assert!(is_locked(&paths));
        assert_eq!(lock_owner_pid(&paths), Some(std::process::id()));
        drop(second);
        assert!(!is_locked(&paths));
        assert_eq!(lock_owner_pid(&paths), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn is_alive_verifies_hello_and_rejects_a_dying_backlog() {
        use std::io::{BufRead as _, Write as _};
        let dir = std::env::temp_dir().join(format!("gss-probe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = Paths::in_dir(&dir);
        paths.create().unwrap();

        let listener = Listener::bind(&paths).unwrap();
        let token = listener.token().map(str::to_string);
        let server = std::thread::spawn(move || {
            // Connection 1: simulate a dying server that accepts and drops without hello.
            let dying = listener.accept().unwrap();
            drop(dying);
            // Connection 2: probe_hello succeeds with a real hello reply.
            let mut probe = listener.accept().unwrap();
            let mut lines = BufReader::new(probe.try_clone().unwrap()).lines();
            if token.is_some() {
                let _ = lines.next();
            }
            let _ = lines.next();
            writeln!(probe, "{}", plain::hello()).unwrap();
            probe.flush().unwrap();
        });

        assert!(!is_alive(&paths), "dying backlog must not look alive");
        assert!(
            is_alive(&paths),
            "live server answering hello must look alive"
        );
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bind_refuses_reachable_listener_without_hello_and_replaces_stale_endpoint() {
        let dir = std::env::temp_dir().join(format!("gss-reach-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = Paths::in_dir(&dir);
        paths.create().unwrap();

        // Simulate a legacy or slow listener (no `server.lock`) that accepts
        // connections into its listen backlog without answering `hello`.
        #[cfg(unix)]
        let raw_listener = std::os::unix::net::UnixListener::bind(&paths.endpoint).unwrap();
        #[cfg(not(unix))]
        let raw_listener = {
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let record = serde_json::json!({
                "port": listener.local_addr().unwrap().port(),
                "token": token().unwrap(),
            });
            write_atomically(&paths.endpoint, record.to_string().as_bytes()).unwrap();
            listener
        };

        assert!(is_reachable(&paths));
        assert!(probe_hello(&paths, Duration::from_millis(50)).is_err());
        assert!(
            Listener::bind(&paths).is_err(),
            "reachable listener must block a second bind even when hello times out"
        );
        assert!(
            paths.endpoint.exists(),
            "refused bind must not remove the live endpoint"
        );

        // Once the listener closes and only a stale endpoint remains, bind replaces it.
        drop(raw_listener);
        assert!(!is_reachable(&paths));
        let bound = Listener::bind(&paths).expect("stale endpoint must be replaced");
        drop(bound);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn probe_read_retries_interrupted_and_bounds_cumulative_time() {
        use std::cell::Cell;
        use std::rc::Rc;

        struct FlakyReader {
            interrupts_left: usize,
            payload: &'static [u8],
            pos: usize,
            clock: Rc<Cell<Instant>>,
            step_per_read: Duration,
            reads_attempted: Rc<Cell<usize>>,
        }

        impl std::io::Read for FlakyReader {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                self.reads_attempted.set(self.reads_attempted.get() + 1);
                if self.interrupts_left > 0 {
                    self.interrupts_left -= 1;
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::Interrupted,
                        "simulated EINTR",
                    ));
                }
                if !self.step_per_read.is_zero() {
                    self.clock.set(self.clock.get() + self.step_per_read);
                }
                if self.pos >= self.payload.len() {
                    return Ok(0);
                }
                buf[0] = self.payload[self.pos];
                self.pos += 1;
                Ok(1)
            }
        }

        let start = Instant::now();
        let interrupt_clock = Rc::new(Cell::new(start));
        let interrupt_reads = Rc::new(Cell::new(0));
        let mut reader = BufReader::new(FlakyReader {
            interrupts_left: 2,
            payload: b"{\"type\":\"hello\",\"version\":1}\n",
            pos: 0,
            clock: Rc::clone(&interrupt_clock),
            step_per_read: Duration::ZERO,
            reads_attempted: Rc::clone(&interrupt_reads),
        });
        let line = read_probe_line_with_clock(
            &mut reader,
            start + PROBE_DEADLINE,
            || interrupt_clock.get(),
            |_, _| Ok(()),
        )
        .expect("Interrupted must be retried");
        assert_eq!(line, b"{\"type\":\"hello\",\"version\":1}\n");

        let clock = Rc::new(Cell::new(start));
        let reads_attempted = Rc::new(Cell::new(0));
        let mut slow_reader = BufReader::new(FlakyReader {
            interrupts_left: 0,
            payload: b"{\"type\":\"hello\",\"version\":1}\n",
            pos: 0,
            clock: Rc::clone(&clock),
            step_per_read: Duration::from_millis(25),
            reads_attempted: Rc::clone(&reads_attempted),
        });
        let mut observed_timeouts = Vec::new();
        let err = read_probe_line_with_clock(
            &mut slow_reader,
            start + Duration::from_millis(60),
            || clock.get(),
            |_, timeout| {
                observed_timeouts.push(timeout);
                Ok(())
            },
        )
        .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
        assert_eq!(
            observed_timeouts,
            vec![
                Duration::from_millis(60),
                Duration::from_millis(35),
                Duration::from_millis(10),
            ]
        );
        assert!(observed_timeouts.windows(2).all(|pair| pair[1] < pair[0]));
        assert_eq!(
            reads_attempted.get(),
            3,
            "no further read may be attempted once the budget expires"
        );
    }

    #[test]
    fn acquire_waits_out_shared_lock_probes_but_refuses_exclusive_owner() {
        let dir = std::env::temp_dir().join(format!("gss-shared-probe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = Paths::in_dir(&dir);
        paths.create().unwrap();

        // Create server.lock and hold a shared lock longer than the old 20ms retry window.
        let lock_file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path(&paths))
            .unwrap();
        lock_file.try_lock_shared().unwrap();

        let (acquired_tx, acquired_rx) = std::sync::mpsc::channel();
        let probe = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            let _ = lock_file.unlock();
            drop(lock_file);
        });
        let paths_clone = paths.clone();
        let contender = std::thread::spawn(move || {
            let res = InstanceLock::acquire(&paths_clone);
            let _ = acquired_tx.send(res);
        });

        let lock = acquired_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("acquire should finish after shared probe releases")
            .expect("shared probe contention must not fail acquire");
        probe.join().unwrap();
        contender.join().unwrap();

        // While an exclusive owner holds the lock, a second acquire must fail immediately.
        let started = Instant::now();
        let err = InstanceLock::acquire(&paths)
            .err()
            .expect("exclusive lock must refuse a second acquire");
        assert!(
            format!("{err:#}").contains("a server already listens"),
            "unexpected error: {err:#}"
        );
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "exclusive refusal should not wait for probe deadline: {:?}",
            started.elapsed()
        );

        drop(lock);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lock_state_distinguishes_unlocked_owned_and_unknown_holders() {
        let dir = std::env::temp_dir().join(format!("gss-lock-state-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = Paths::in_dir(&dir);
        paths.create().unwrap();
        let pid_file = paths.dir.join("server.pid");

        assert_eq!(lock_state(&paths), LockState::Unlocked);
        // A leftover record means nothing while no server holds the lock.
        std::fs::write(&pid_file, r#"{"pid":999,"instance":"stale","args":[]}"#).unwrap();
        assert_eq!(lock_state(&paths), LockState::Unlocked);

        let lock = InstanceLock::acquire_for_server(&paths, "inst-1", &["--web".into()]).unwrap();
        let owner = LockOwner {
            pid: std::process::id(),
            instance: "inst-1".into(),
            args: vec!["--web".into()],
        };
        assert_eq!(lock_state(&paths), LockState::Owned(owner.clone()));
        assert_eq!(lock_owner(&paths), Some(owner));

        std::fs::remove_file(&pid_file).unwrap();
        assert_eq!(lock_state(&paths), LockState::Unknown);
        assert_eq!(lock_owner(&paths), None);
        std::fs::write(&pid_file, "{malformed").unwrap();
        assert_eq!(lock_state(&paths), LockState::Unknown);

        drop(lock);
        assert_eq!(lock_state(&paths), LockState::Unlocked);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn unix_connect_with_timeout_respects_deadline_on_saturated_backlog() {
        use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
        use std::os::unix::ffi::OsStrExt as _;

        // SAFETY: `libc::sockaddr_un` is a C POD struct where all-zero is valid.
        let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
        // The socket path must fit `sun_path`, so a long `TMPDIR` falls back
        // to `/tmp` instead of handing `bind` a truncated path.
        let name = format!("gss-unix-backlog-{}", std::process::id());
        let fits = |dir: &Path| Paths::in_dir(dir).endpoint.as_os_str().len() < addr.sun_path.len();
        let mut dir = std::env::temp_dir().join(&name);
        if !fits(&dir) {
            dir = Path::new("/tmp").join(&name);
        }
        let _ = std::fs::remove_dir_all(&dir);
        let paths = Paths::in_dir(&dir);
        paths.create().unwrap();

        // Bind a Unix listener with backlog=1 and never call accept().
        let bytes = paths.endpoint.as_os_str().as_bytes();
        assert!(
            bytes.len() < addr.sun_path.len(),
            "socket path {} ({} bytes) does not fit sun_path ({} bytes)",
            paths.endpoint.display(),
            bytes.len(),
            addr.sun_path.len()
        );
        addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
        for (dst, &src) in addr.sun_path.iter_mut().zip(bytes.iter()) {
            *dst = src as libc::c_char;
        }
        let addr_len = (std::mem::offset_of!(libc::sockaddr_un, sun_path) + bytes.len() + 1)
            as libc::socklen_t;
        let raw_fd = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0) };
        assert!(
            raw_fd >= 0,
            "socket failed: {}",
            std::io::Error::last_os_error()
        );
        let listener_fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };
        assert_eq!(
            unsafe {
                libc::bind(
                    listener_fd.as_raw_fd(),
                    (&raw const addr).cast::<libc::sockaddr>(),
                    addr_len,
                )
            },
            0,
            "bind failed: {}",
            std::io::Error::last_os_error()
        );
        assert_eq!(
            unsafe { libc::listen(listener_fd.as_raw_fd(), 1) },
            0,
            "listen failed: {}",
            std::io::Error::last_os_error()
        );

        // Fill the accept backlog until connect_with_timeout stops succeeding.
        let mut clients = Vec::new();
        let mut saturation_err = None;
        for _ in 0..64 {
            match connect_with_timeout(&paths, Duration::from_millis(30)) {
                Ok(stream) => {
                    if clients.is_empty() {
                        let fd_flags = unsafe { libc::fcntl(stream.as_raw_fd(), libc::F_GETFD) };
                        assert!(fd_flags >= 0 && (fd_flags & libc::FD_CLOEXEC) != 0);
                        let status_flags =
                            unsafe { libc::fcntl(stream.as_raw_fd(), libc::F_GETFL) };
                        assert!(status_flags >= 0 && (status_flags & libc::O_NONBLOCK) == 0);
                    }
                    clients.push(stream);
                }
                Err(err) => {
                    saturation_err = Some(err);
                    break;
                }
            }
        }
        let err = saturation_err.expect("backlog=1 listener should saturate within 64 connects");
        assert!(
            matches!(
                err.kind(),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::ConnectionRefused
            ),
            "unexpected saturation error: {err:?}"
        );

        // A probe against the saturated backlog must respect its deadline.
        let started = Instant::now();
        let probe_err = probe_hello(&paths, Duration::from_millis(80))
            .expect_err("saturated backlog must not answer hello");
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "probe exceeded deadline on saturated backlog: {:?}",
            started.elapsed()
        );
        if cfg!(target_os = "linux") {
            assert_eq!(
                probe_err.kind(),
                std::io::ErrorKind::TimedOut,
                "Linux saturated AF_UNIX backlog should return TimedOut, got: {probe_err:?}"
            );
            assert!(
                is_reachable(&paths),
                "saturated live Unix listener must still be treated as reachable"
            );
            assert!(
                Listener::bind(&paths).is_err(),
                "bind must not replace a live listener with a saturated backlog"
            );
        }

        drop(clients);
        drop(listener_fd);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
