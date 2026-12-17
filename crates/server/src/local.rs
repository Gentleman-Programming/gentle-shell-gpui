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

/// Where the lock holder records its PID so concurrent `start` calls can tell
/// which spawned child won.
fn pid_path(paths: &Paths) -> PathBuf {
    paths.dir.join("server.pid")
}

/// An exclusive OS lock on `<state>/server.lock`, held while a server owns and
/// can write the state folder so two servers never run against it at once.
pub struct InstanceLock {
    file: std::fs::File,
    pid_path: PathBuf,
}

impl InstanceLock {
    /// Acquire `<state>/server.lock` exclusively and record this process's PID;
    /// fails if another server instance already holds the lock.
    pub fn acquire(paths: &Paths) -> Result<Self> {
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
        // Retry briefly in case a concurrent `is_locked` probe transiently
        // took a shared lock on the exact same instant.
        for attempt in 0..3 {
            match file.try_lock() {
                Ok(()) => {
                    let pid_path = pid_path(paths);
                    write_atomically(&pid_path, format!("{}\n", std::process::id()).as_bytes())?;
                    return Ok(Self { file, pid_path });
                }
                Err(std::fs::TryLockError::WouldBlock) => {
                    if attempt < 2 {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                }
                Err(std::fs::TryLockError::Error(err)) => {
                    return Err(err).with_context(|| format!("could not lock {}", path.display()));
                }
            }
        }
        bail!("a server already listens at {}", paths.endpoint.display());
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

/// PID recorded in `<state>/server.pid` while a server holds `<state>/server.lock`.
pub fn lock_owner_pid(paths: &Paths) -> Option<u32> {
    if !is_locked(paths) {
        return None;
    }
    std::fs::read_to_string(pid_path(paths))
        .ok()?
        .trim()
        .parse()
        .ok()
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
        let _ = timeout;
        LocalStream::connect(&paths.endpoint)
    }
    #[cfg(not(unix))]
    {
        let (port, token) = read_endpoint(&paths.endpoint)?;
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        let timeout = timeout.max(Duration::from_millis(1));
        let mut stream = LocalStream::connect_timeout(&addr, timeout)?;
        stream.set_write_timeout(Some(timeout))?;
        let line = serde_json::json!({"type": "local", "token": token});
        stream.write_all(format!("{line}\n").as_bytes())?;
        stream.flush()?;
        stream.set_write_timeout(None)?;
        Ok(stream)
    }
}

/// Wake a stopping server's blocked accept loop without waiting for `hello`.
pub fn wake(paths: &Paths) {
    let _ = connect(paths);
}

/// Whether a listener currently accepts connections at `paths`' endpoint,
/// without requiring a `hello` reply.
pub fn is_reachable(paths: &Paths) -> bool {
    connect(paths).is_ok()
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
}
