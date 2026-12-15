//! The TCP ports processes on this machine listen on, for the local ports
//! panel. Windows only for now: elsewhere the panel says it is unavailable.

#[cfg(windows)]
use gentle_core::ports;
use gentle_core::ports::{Ancestry, Listener, Process};
use std::collections::BTreeMap;
use std::io;
#[cfg(windows)]
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};

/// Whether this system can list its listening ports.
pub const SUPPORTED: bool = cfg!(windows);

/// The listener table kept growing between reads; the view words it from
/// the catalogs, apart from native OS errors.
#[derive(Debug)]
pub struct TableKeptChanging;

impl std::fmt::Display for TableKeptChanging {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the TCP table kept changing size")
    }
}

impl std::error::Error for TableKeptChanging {}

/// The panel's rows: every listening socket, named by its process. Blocking;
/// call it off the main thread.
#[cfg(windows)]
fn listeners() -> io::Result<Vec<Listener>> {
    read_listeners(ProcessRefreshKind::new()).map(|(rows, _)| rows)
}

#[cfg(windows)]
fn read_listeners(refresh: ProcessRefreshKind) -> io::Result<(Vec<Listener>, System)> {
    let sockets = sockets()?;
    let mut system = System::new();
    system.refresh_processes_specifics(ProcessesToUpdate::All, refresh);
    let rows = ports::listeners(&sockets, |pid| {
        system
            .process(sysinfo::Pid::from_u32(pid))
            .map(|process| process.name().to_string_lossy().into_owned())
    });
    Ok((rows, system))
}

pub struct Snapshot {
    pub rows: Vec<Listener>,
    pub ancestry: BTreeMap<u32, Ancestry>,
    /// Resident memory in bytes, keyed by listener PID when available.
    pub memory_by_pid: BTreeMap<u32, u64>,
    captured_at: Option<u64>,
}

impl Snapshot {
    pub fn uptime_seconds(&self, pid: u32) -> Option<u64> {
        // Windows creation and capture times count 100-nanosecond ticks.
        const TICKS_PER_SECOND: u64 = 10_000_000;
        let started = self.ancestry.get(&pid)?.started;
        Some(self.captured_at?.checked_sub(started)? / TICKS_PER_SECOND)
    }
}

/// Read listeners, resident memory and ancestry together, off the main thread.
/// A process created during the scan might have reused a PID from either table.
#[cfg(windows)]
pub fn snapshot() -> io::Result<Snapshot> {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};
    const WINDOWS_EPOCH_OFFSET: Duration = Duration::from_secs(11_644_473_600);
    let cutoff = SystemTime::now()
        .duration_since(UNIX_EPOCH - WINDOWS_EPOCH_OFFSET)
        .ok()
        .and_then(|elapsed| u64::try_from(elapsed.as_nanos() / 100).ok());
    let (rows, system) = read_listeners(ProcessRefreshKind::new().with_memory())?;
    let memory_by_pid = rows
        .iter()
        .filter_map(|row| {
            let process = system.process(sysinfo::Pid::from_u32(row.pid))?;
            Some((row.pid, process.memory()))
        })
        .collect();
    let ancestry = system
        .processes()
        .iter()
        .filter_map(|(pid, process)| {
            let cutoff = cutoff?;
            let pid = pid.as_u32();
            let started = creation_time(pid)?;
            (started < cutoff).then_some((
                pid,
                Ancestry {
                    parent: process.parent().map(sysinfo::Pid::as_u32),
                    started,
                },
            ))
        })
        .collect();
    Ok(Snapshot {
        rows,
        ancestry,
        memory_by_pid,
        captured_at: cutoff,
    })
}

#[cfg(not(windows))]
pub fn snapshot() -> io::Result<Snapshot> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(windows)]
pub use windows_stop::creation_time;

/// The process and ports actually described by a confirmation dialog.
#[derive(Clone)]
pub struct Target {
    pub process: Process,
    #[cfg(windows)]
    identity: windows_stop::Identity,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    Graceful,
    Force,
}

pub enum Outcome {
    Changed,
    Stopped,
    /// Keep the confirmed target until a refresh can tell whether it still listens.
    Pending(Option<io::Error>),
    NoGracefulStop,
    PortsChanged,
}

#[cfg(windows)]
pub use windows_stop::{current, prepare, stop};

#[cfg(not(windows))]
pub fn prepare(_: Process) -> io::Result<Option<Target>> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(not(windows))]
pub fn current(_: &Target) -> io::Result<bool> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(not(windows))]
pub fn stop(_: &Target, _: Stop) -> io::Result<Outcome> {
    // The unsupported dock never offers a stop action.
    let _ = (
        Outcome::Changed,
        Outcome::Stopped,
        Outcome::Pending(None),
        Outcome::NoGracefulStop,
        Outcome::PortsChanged,
    );
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(windows)]
fn sockets() -> std::io::Result<Vec<ports::Socket>> {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
    use windows::Win32::NetworkManagement::IpHelper::{
        MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID,
    };
    use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6};

    // The port sits in the low 16 bits, in network byte order.
    let port = |raw: u32| u16::from_be(raw as u16);
    let mut sockets: Vec<ports::Socket> = table::<MIB_TCPROW_OWNER_PID>(AF_INET.0)?
        .into_iter()
        .map(|row| ports::Socket {
            address: IpAddr::V4(Ipv4Addr::from(row.dwLocalAddr.to_ne_bytes())),
            port: port(row.dwLocalPort),
            pid: row.dwOwningPid,
        })
        .collect();
    sockets.extend(
        table::<MIB_TCP6ROW_OWNER_PID>(AF_INET6.0)?
            .into_iter()
            .map(|row| ports::Socket {
                address: IpAddr::V6(Ipv6Addr::from(row.ucLocalAddr)),
                port: port(row.dwLocalPort),
                pid: row.dwOwningPid,
            }),
    );
    Ok(sockets)
}

/// The listening rows of one address family's TCP table: a `u32` count
/// followed by the rows (`MIB_TCPTABLE_OWNER_PID` / `MIB_TCP6TABLE_OWNER_PID`).
#[cfg(windows)]
fn table<Row: Copy>(family: u16) -> std::io::Result<Vec<Row>> {
    use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR};
    use windows::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, TCP_TABLE_OWNER_PID_LISTENER,
    };

    let mut size = 0u32;
    // The table can grow between asking its size and reading it; ask again.
    for _ in 0..4 {
        // u64 words keep the rows aligned.
        let mut buffer = vec![0u64; (size as usize).div_ceil(8).max(1)];
        let status = unsafe {
            GetExtendedTcpTable(
                Some(buffer.as_mut_ptr().cast()),
                &mut size,
                false,
                u32::from(family),
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            )
        };
        if status == ERROR_INSUFFICIENT_BUFFER.0 {
            continue;
        }
        if status != NO_ERROR.0 {
            return Err(std::io::Error::from_raw_os_error(status as i32));
        }
        let base = buffer.as_ptr().cast::<u8>();
        let count = unsafe { base.cast::<u32>().read() } as usize;
        // The rows start after the count, at the rows' own alignment.
        let offset = std::mem::size_of::<u32>().next_multiple_of(std::mem::align_of::<Row>());
        let available = (buffer.len() * 8).saturating_sub(offset) / std::mem::size_of::<Row>();
        let rows = unsafe { base.add(offset).cast::<Row>() };
        return Ok((0..count.min(available))
            .map(|i| unsafe { rows.add(i).read() })
            .collect());
    }
    Err(std::io::Error::other(TableKeptChanging))
}

#[cfg(windows)]
mod windows_stop {
    use super::*;
    use gentle_core::ports::matching_row;
    use std::os::windows::io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle};
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, WPARAM};
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_ACCESS_RIGHTS, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
        TerminateProcess,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowThreadProcessId, PostMessageW, WM_CLOSE,
    };
    use windows::core::BOOL;

    #[derive(Clone)]
    pub(super) struct Identity {
        // Retaining the queried process object also keeps its PID from being
        // recycled while the confirmation, action, or follow-up is in flight.
        _process: Arc<OwnedHandle>,
        started: u64,
        created: u64,
    }

    fn open(pid: u32, access: PROCESS_ACCESS_RIGHTS) -> io::Result<OwnedHandle> {
        let handle = unsafe { OpenProcess(access, false, pid) }.map_err(io_error)?;
        // SAFETY: OpenProcess transferred ownership of a valid handle to us.
        Ok(unsafe { OwnedHandle::from_raw_handle(handle.0) })
    }

    fn handle(process: &OwnedHandle) -> HANDLE {
        HANDLE(process.as_raw_handle())
    }

    fn io_error(error: windows::core::Error) -> io::Error {
        let code = error.code();
        if (code.0 as u32) >> 16 == 0x8007 {
            io::Error::from_raw_os_error(code.0 & 0xffff)
        } else {
            io::Error::other(error)
        }
    }

    fn created(process: &OwnedHandle) -> io::Result<u64> {
        pi_rpc::windows_process_start_time(process.as_handle()).map_err(io_error)
    }

    pub fn creation_time(pid: u32) -> Option<u64> {
        let process = open(pid, PROCESS_QUERY_LIMITED_INFORMATION).ok()?;
        created(&process).ok().filter(|&time| time != 0)
    }

    fn started(pid: u32) -> Option<u64> {
        let mut system = System::new();
        let pid = sysinfo::Pid::from_u32(pid);
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            ProcessRefreshKind::new(),
        );
        system.process(pid).map(sysinfo::Process::start_time)
    }

    pub fn prepare(process: Process) -> io::Result<Option<Target>> {
        if !ports::can_stop(&process, std::process::id()) || !matching_row(&process, &listeners()?)
        {
            return Ok(None);
        }
        let Some(started) = started(process.pid) else {
            return Ok(None);
        };
        let pin = open(process.pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
        let created = created(&pin)?;
        let target = Target {
            process,
            identity: Identity {
                _process: Arc::new(pin),
                started,
                created,
            },
        };
        Ok(current(&target)?.then_some(target))
    }

    pub fn current(target: &Target) -> io::Result<bool> {
        Ok(current_rows(target)?.is_some())
    }

    fn current_rows(target: &Target) -> io::Result<Option<Vec<Listener>>> {
        let process = &target.process;
        if !ports::can_stop(process, std::process::id()) {
            return Ok(None);
        }
        let rows = listeners()?;
        Ok((ports::still_listening(process.pid, &rows)
            && ports::same_identity(Some(target.identity.started), started(process.pid)))
        .then_some(rows))
    }

    pub fn stop(target: &Target, mode: Stop) -> io::Result<Outcome> {
        if !current(target)?
            || (mode == Stop::Graceful && !matching_row(&target.process, &listeners()?))
        {
            return Ok(Outcome::Changed);
        }
        let request = match dispatch(target, mode) {
            Ok(false) if mode == Stop::Graceful => return Ok(Outcome::NoGracefulStop),
            Ok(false) => return Ok(Outcome::PortsChanged),
            result => result.map(drop),
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            // A TCP-table read error is not proof that the listener went away.
            if matches!(current(target), Ok(false)) {
                return Ok(Outcome::Stopped);
            }
            let wait = deadline.saturating_duration_since(Instant::now());
            if wait.is_zero() {
                return Ok(Outcome::Pending(request.err()));
            }
            std::thread::sleep(wait.min(Duration::from_millis(250)));
        }
    }

    fn dispatch(target: &Target, mode: Stop) -> io::Result<bool> {
        match mode {
            Stop::Graceful => close_windows(target.process.pid),
            Stop::Force => force(target),
        }
    }

    fn force(target: &Target) -> io::Result<bool> {
        let process = open(
            target.process.pid,
            PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
        )?;
        if created(&process)? != target.identity.created {
            return Err(io::ErrorKind::NotFound.into());
        }
        let rows = current_rows(target)?.ok_or(io::ErrorKind::NotFound)?;
        if !ports::confirmed_ports_match(&target.process, &rows) {
            return Ok(false);
        }
        unsafe { TerminateProcess(handle(&process), 1) }.map_err(io_error)?;
        Ok(true)
    }

    fn close_windows(pid: u32) -> io::Result<bool> {
        struct Search {
            pid: u32,
            windows: Vec<HWND>,
        }
        unsafe extern "system" fn collect(window: HWND, context: LPARAM) -> BOOL {
            // SAFETY: EnumWindows calls synchronously with our live Search pointer.
            let search = unsafe { &mut *(context.0 as *mut Search) };
            // Hidden windows too, as `taskkill` without /F does: a tray app's
            // only top-level window is often hidden.
            if window_pid(window) == search.pid {
                search.windows.push(window);
            }
            true.into()
        }
        let mut search = Search {
            pid,
            windows: Vec::new(),
        };
        unsafe { EnumWindows(Some(collect), LPARAM(&mut search as *mut Search as isize)) }
            .map_err(io_error)?;
        let mut sent = false;
        let mut error = None;
        for window in search.windows {
            if window_pid(window) == pid {
                match unsafe { PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)) } {
                    Ok(()) => sent = true,
                    Err(failure) => error = Some(io_error(failure)),
                }
            }
        }
        error.map_or(Ok(sent), Err)
    }

    fn window_pid(window: HWND) -> u32 {
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
        pid
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr, TcpListener};
    use std::os::windows::process::CommandExt as _;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};
    use windows::Win32::System::Threading::DETACHED_PROCESS;

    #[test]
    #[ignore = "spawned as an isolated child by the ports stop tests"]
    fn detached_listener_entry() {
        if std::env::var_os("GENTLE_PORTS_TEST_LISTENER").is_none() {
            return;
        }
        let _listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        // Self-expire even if the parent test never reaches cleanup.
        std::thread::sleep(Duration::from_secs(30));
    }

    struct Fixture(Child);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn listener_child() -> (Fixture, Process, u64) {
        let mut child = Fixture(
            Command::new(std::env::current_exe().unwrap())
                .args([
                    "--ignored",
                    "--exact",
                    "platform::ports::tests::detached_listener_entry",
                ])
                .env("GENTLE_PORTS_TEST_LISTENER", "1")
                .creation_flags(DETACHED_PROCESS.0)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let pid = child.0.id();
        let deadline = Instant::now() + Duration::from_secs(10);
        let process = loop {
            if let Some(process) =
                ports::processes(&listeners().unwrap())
                    .into_iter()
                    .find(|process| {
                        process.pid == pid && process.addresses == [IpAddr::V4(Ipv4Addr::LOCALHOST)]
                    })
            {
                break process;
            }
            assert!(
                child.0.try_wait().unwrap().is_none(),
                "fixture exited before binding"
            );
            assert!(Instant::now() < deadline, "fixture did not bind a port");
            std::thread::sleep(Duration::from_millis(50));
        };
        use std::os::windows::io::AsHandle as _;
        let started = pi_rpc::windows_process_start_time(child.0.as_handle()).unwrap();
        (child, process, started)
    }

    #[test]
    fn force_refuses_a_process_whose_confirmed_ports_changed() {
        let (mut child, process, _) = listener_child();
        let mut confirmed = process.clone();
        confirmed.ports.insert(0, 1);
        let target = prepare(confirmed).unwrap().unwrap();
        assert!(matches!(
            stop(&target, Stop::Force).unwrap(),
            Outcome::PortsChanged
        ));
        assert!(child.0.try_wait().unwrap().is_none());
    }

    #[test]
    fn graceful_then_force_releases_only_its_child_port() {
        let (_child, process, started) = listener_child();
        let pid = process.pid;
        let snapshot = snapshot().unwrap();
        assert!(ports::still_listening(pid, &snapshot.rows));
        assert_eq!(snapshot.ancestry[&pid].started, started);

        let port = process.ports[0];
        let target = prepare(process).unwrap().unwrap();
        assert!(matches!(
            stop(&target, Stop::Graceful).unwrap(),
            Outcome::NoGracefulStop
        ));
        assert!(current(&target).unwrap());
        assert!(matches!(
            stop(&target, Stop::Force).unwrap(),
            Outcome::Stopped
        ));
        assert!(TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok());
        assert!(matches!(
            stop(&target, Stop::Force).unwrap(),
            Outcome::Changed
        ));
    }

    #[test]
    fn snapshot_includes_working_set_and_uptime_of_the_listener() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        let pid = std::process::id();
        let snapshot = snapshot().unwrap();
        assert!(
            snapshot
                .rows
                .iter()
                .any(|row| row.pid == pid && row.port == port)
        );
        assert!(snapshot.memory_by_pid[&pid] > 0);
        assert!(snapshot.uptime_seconds(pid).is_some());
    }

    #[test]
    fn lists_a_port_this_process_listens_on() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        let rows = listeners().unwrap();
        let row = rows
            .iter()
            .find(|row| row.port == port)
            .expect("the test's own port is listed");
        assert_eq!(row.pid, std::process::id());
        assert_eq!(
            row.addresses,
            vec!["127.0.0.1".parse::<std::net::IpAddr>().unwrap()]
        );
        assert!(row.name.is_some());
        assert!(!row.system);
    }
}
