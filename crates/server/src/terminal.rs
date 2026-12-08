//! Linux PTYs owned by the relay. The pump never waits for a peer or a PTY;
//! it services bounded batches so a busy shell doesn't starve other terminals.

use std::collections::VecDeque;
use std::ffi::{CStr, OsStr};
use std::fs::File;
use std::io::{self, Read as _, Write as _};
use std::os::fd::{AsRawFd as _, FromRawFd as _};
use std::os::unix::{ffi::OsStrExt as _, process::CommandExt as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use pi_rpc::remote::{Connection, relay::DeviceMessage};
use serde_json::{Value, json};

const MAX_TERMINALS: usize = 8;
const MAX_INPUT: usize = 16 * 1024;
const MAX_PENDING: usize = 64 * 1024;
const RECENT: usize = 64 * 1024;
const CHUNK: usize = 4096;

pub struct Terminals {
    // None once shutdown starts, so already admitted clients can't spawn more.
    sessions: Arc<Mutex<Option<Vec<Terminal>>>>,
    pump: thread::Thread,
}

impl Terminals {
    pub fn start() -> io::Result<Self> {
        let sessions = Arc::new(Mutex::new(Some(Vec::<Terminal>::new())));
        let shared = sessions.clone();
        let pump = thread::Builder::new()
            .name("terminal-pump".into())
            .spawn(move || {
                loop {
                    let active = {
                        let mut shared = shared.lock().unwrap();
                        let Some(sessions) = shared.as_mut() else {
                            return;
                        };
                        sessions.retain_mut(Terminal::pump);
                        !sessions.is_empty()
                    };
                    if active {
                        thread::park_timeout(Duration::from_millis(10));
                    } else {
                        thread::park();
                    }
                }
            })?;
        Ok(Self {
            sessions,
            pump: pump.thread().clone(),
        })
    }

    pub fn act(
        &self,
        number: u64,
        connection: &Arc<Connection>,
        message: DeviceMessage,
    ) -> Result<Option<Value>, String> {
        // Resolve paths before taking the PTY lock (the folder can be on a mount).
        let cwd = match &message {
            DeviceMessage::TerminalOpen { cwd, .. } => Some(super::host::folder(cwd)?),
            _ => None,
        };
        let mut state = self.sessions.lock().unwrap();
        let sessions = state.as_mut().ok_or("terminal sessions are unavailable")?;
        let controller = || Controller {
            number,
            connection: connection.clone(),
        };
        match message {
            DeviceMessage::TerminalList { id } => {
                let list: Vec<_> = sessions
                    .iter()
                    .map(|t| json!({"terminal": t.id, "cwd": t.cwd.display().to_string()}))
                    .collect();
                Ok(Some(json!({"type":"terminals", "id":id, "terminals":list})))
            }
            DeviceMessage::TerminalOpen { id, rows, cols, .. } => {
                if sessions.len() >= MAX_TERMINALS {
                    return Err("too many terminal sessions".into());
                }
                let mut terminal = Terminal::open(cwd.unwrap(), rows, cols)
                    .map_err(|error| format!("could not open terminal: {error}"))?;
                if let Err(error) = terminal.attach(controller(), "terminal_opened", &id) {
                    // Finish cleanup before shutdown can take the registry.
                    terminal.end();
                    return Err(error);
                }
                sessions.push(terminal);
                self.pump.unpark();
                Ok(None)
            }
            DeviceMessage::TerminalAttach { id, terminal } => {
                find(sessions, &terminal)?.attach(controller(), "terminal_attached", &id)?;
                Ok(None)
            }
            DeviceMessage::TerminalInput { terminal, data, .. } => {
                let terminal = find(sessions, &terminal)?;
                terminal.check_controller(number)?;
                terminal.input(&data)?;
                self.pump.unpark();
                Ok(None)
            }
            DeviceMessage::TerminalResize {
                terminal,
                rows,
                cols,
                ..
            } => {
                let terminal = find(sessions, &terminal)?;
                terminal.check_controller(number)?;
                resize(&terminal.master, rows, cols)
                    .map_err(|error| format!("could not resize terminal: {error}"))?;
                Ok(None)
            }
            DeviceMessage::TerminalClose { id, terminal } => {
                let index = sessions
                    .iter()
                    .position(|t| t.id == terminal)
                    .ok_or(NO_TERMINAL)?;
                let mut closing = sessions.remove(index);
                let other = closing.controller.take().filter(|c| c.number != number);
                // The registry lock keeps shutdown from missing this child
                // between removal and reaping.
                closing.end();
                drop(state);
                if let Some(other) = other {
                    tell_exit(&other.connection, &terminal);
                }
                Ok(Some(
                    json!({"type":"terminal_closed", "id":id, "terminal":terminal}),
                ))
            }
            _ => unreachable!("only terminal requests reach the PTY manager"),
        }
    }

    pub fn detach(&self, number: u64) {
        if let Some(sessions) = self.sessions.lock().unwrap().as_mut() {
            for terminal in sessions {
                if terminal.controlled_by(number) {
                    terminal.detach();
                }
            }
        }
    }

    pub fn stop(&self) {
        let sessions = self.sessions.lock().unwrap().take();
        self.pump.unpark();
        for terminal in sessions.into_iter().flatten() {
            terminal.end();
        }
    }
}

impl Drop for Terminals {
    fn drop(&mut self) {
        self.stop();
    }
}

const NO_TERMINAL: &str = "there is no such terminal";

fn find<'a>(sessions: &'a mut [Terminal], id: &str) -> Result<&'a mut Terminal, String> {
    sessions
        .iter_mut()
        .find(|t| t.id == id)
        .ok_or_else(|| NO_TERMINAL.into())
}

struct Controller {
    number: u64,
    connection: Arc<Connection>,
}

struct Terminal {
    id: String,
    cwd: PathBuf,
    child: Child,
    master: File,
    recent: VecDeque<u8>,
    pending: VecDeque<u8>,
    controller: Option<Controller>,
}

impl Terminal {
    fn open(cwd: PathBuf, rows: u16, cols: u16) -> io::Result<Self> {
        let (master, slave) = open_pty()?;
        resize(&master, rows, cols)?;
        let mut command = Command::new(shell());
        command
            .arg("-i")
            .current_dir(&cwd)
            .env("TERM", "xterm-256color")
            .stdin(Stdio::from(slave.try_clone()?))
            .stdout(Stdio::from(slave.try_clone()?))
            .stderr(Stdio::from(slave));
        // SAFETY: between fork and exec, the hook only makes Linux syscalls
        // (setsid, ioctl) and reads errno on failure. No allocation, locks or
        // shared state. Command has already installed the slave as fd 0.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 || libc::ioctl(libc::STDIN_FILENO, libc::TIOCSCTTY, 0) == -1
                {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command.spawn()?;
        Ok(Self {
            id: crate::saved::new_id(),
            cwd,
            child,
            master,
            recent: VecDeque::new(),
            pending: VecDeque::new(),
            controller: None,
        })
    }

    fn attach(&mut self, controller: Controller, kind: &str, id: &str) -> Result<(), String> {
        if self.controller.is_some() {
            return Err("that terminal already has a controller".into());
        }
        let conn = &controller.connection;
        let result = conn
            .send(&json!({"type":kind, "id":id, "terminal":self.id}))
            .and_then(|()| {
                for data in self.recent.make_contiguous().chunks(CHUNK) {
                    send_output(conn, &self.id, data)?;
                }
                Ok(())
            });
        result.map_err(|_| "terminal connection is closed".to_string())?;
        self.controller = Some(controller);
        Ok(())
    }

    fn controlled_by(&self, number: u64) -> bool {
        self.controller.as_ref().is_some_and(|c| c.number == number)
    }

    fn check_controller(&self, number: u64) -> Result<(), String> {
        if self.controlled_by(number) {
            Ok(())
        } else {
            Err("this client is not attached to that terminal".into())
        }
    }

    fn detach(&mut self) {
        self.controller = None;
        self.pending.clear();
    }

    fn input(&mut self, data: &str) -> Result<(), String> {
        let too_large = "terminal input exceeds 16384 bytes";
        if data.len() > MAX_INPUT.div_ceil(3) * 4 {
            return Err(too_large.into());
        }
        let data = STANDARD
            .decode(data)
            .map_err(|_| "terminal input is not valid base64")?;
        if data.len() > MAX_INPUT {
            return Err(too_large.into());
        }
        if self.pending.len() + data.len() > MAX_PENDING {
            return Err("terminal input queue is full".into());
        }
        self.pending.extend(data);
        Ok(())
    }

    /// Drain a bounded chunk from the PTY even without a controller. Check
    /// the child independently of EOF: a descendant may still hold the slave.
    fn pump(&mut self) -> bool {
        let exited = !matches!(self.child.try_wait(), Ok(None));
        if !exited
            && !self.pending.is_empty()
            && let Ok(count) = self.master.write(self.pending.as_slices().0)
        {
            self.pending.drain(..count);
        }
        let mut bytes = [0; CHUNK];
        for _ in 0..4 {
            let Ok(size @ 1..) = self.master.read(&mut bytes) else {
                break;
            };
            let data = &bytes[..size];
            self.recent
                .drain(..(self.recent.len() + size).saturating_sub(RECENT));
            self.recent.extend(data);
            if let Some(controller) = &self.controller
                && send_output(&controller.connection, &self.id, data).is_err()
            {
                self.detach();
            }
        }
        if exited && let Some(controller) = &self.controller {
            tell_exit(&controller.connection, &self.id);
        }
        !exited
    }

    fn end(self) {
        let Self {
            master, mut child, ..
        } = self;
        drop(master); // Hang up the controlling terminal, including its foreground job.
        let _ = child.kill(); // An interactive shell may ignore hangup.
        let _ = child.wait();
    }
}

fn send_output(connection: &Connection, terminal: &str, data: &[u8]) -> anyhow::Result<()> {
    // The existing relay writer bounds queued bytes and closes a slow transport.
    connection
        .send(&json!({"type":"terminal_output", "terminal":terminal, "data":STANDARD.encode(data)}))
}

fn tell_exit(connection: &Connection, terminal: &str) {
    let _ = connection.send(&json!({"type":"terminal_exit", "terminal":terminal}));
}

fn open_pty() -> io::Result<(File, File)> {
    // SAFETY: newly opened descriptors are transferred to exactly one File
    // each, and open with CLOEXEC atomically (other relay threads can spawn).
    unsafe {
        let master =
            libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY | libc::O_NONBLOCK | libc::O_CLOEXEC);
        if master == -1 {
            return Err(io::Error::last_os_error());
        }
        let master = File::from_raw_fd(master);
        if libc::grantpt(master.as_raw_fd()) == -1 || libc::unlockpt(master.as_raw_fd()) == -1 {
            return Err(io::Error::last_os_error());
        }
        let slave = libc::ioctl(
            master.as_raw_fd(),
            libc::TIOCGPTPEER,
            libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC,
        );
        if slave == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok((master, File::from_raw_fd(slave)))
    }
}

fn resize(master: &File, rows: u16, cols: u16) -> io::Result<()> {
    let size = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: fd stays open and the ioctl reads one initialized winsize.
    if unsafe { libc::ioctl(master.as_raw_fd(), libc::TIOCSWINSZ, &size) } == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn shell() -> PathBuf {
    if let Some(shell) = std::env::var_os("SHELL")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        return shell;
    }
    // SAFETY: the reentrant lookup writes into this buffer; pw_shell, on a
    // successful lookup, is a NUL-terminated pointer valid within the buffer.
    unsafe {
        let mut entry = std::mem::MaybeUninit::<libc::passwd>::uninit();
        let mut buf = [0u8; 16 * 1024];
        let mut found = std::ptr::null_mut();
        if libc::getpwuid_r(
            libc::geteuid(),
            entry.as_mut_ptr(),
            buf.as_mut_ptr().cast(),
            buf.len(),
            &mut found,
        ) == 0
            && !found.is_null()
            && !(*found).pw_shell.is_null()
        {
            let path = Path::new(OsStr::from_bytes(
                CStr::from_ptr((*found).pw_shell).to_bytes(),
            ));
            if path.is_absolute() {
                return path.to_owned();
            }
        }
    }
    PathBuf::from("/bin/sh")
}
