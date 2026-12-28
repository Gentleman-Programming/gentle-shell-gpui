//! A running provider: its process group, the threads that read its stdout
//! and stderr, and the one that writes its stdin.

use std::io::{BufRead, BufReader, Write as _};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use gentle_core::extension_panel::{Panel, parse_provider_line};
use gentle_core::panel_provider::{self as core, ProviderConfig};

/// The longest stderr line read whole; a longer one is skipped.
const STDERR_LINE_MAX: usize = 64 * 1024;
/// How long an exit waits for the rest of stderr (a child it left may hold
/// the pipe open).
const STDERR_WAIT: Duration = Duration::from_millis(500);

/// What a provider's threads report.
#[derive(Debug)]
pub(super) enum Event {
    /// A valid panel line; invalid ones never get here.
    Panel(Panel),
    /// A stderr line, cleaned and bounded.
    Stderr(String),
    /// Its stdout closed and the process ended.
    Exited,
}

pub(super) struct Process {
    child: Arc<Mutex<Child>>,
    /// Lines for its stdin; dropping it closes stdin.
    input: Option<mpsc::Sender<String>>,
    stopping: Arc<AtomicBool>,
}

impl Process {
    /// Start `config`'s command in its own process group, with the app's
    /// child PATH, and its reader and writer threads.
    pub(super) fn spawn(
        config: &ProviderConfig,
        events: async_channel::Sender<Event>,
    ) -> Result<Self, String> {
        let (program, args) = config
            .command
            .split_first()
            .ok_or_else(|| "no command".to_string())?;
        let mut command = pi_rpc::command(program);
        command
            .args(args)
            .env("PATH", pi_rpc::child_path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(cwd) = &config.cwd {
            command.current_dir(cwd);
        }
        // Its own group, so stopping it also stops what it started.
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt as _;
            command.process_group(0);
        }
        let mut child = command
            .spawn()
            .map_err(|error| format!("{program}: {error}"))?;
        pi_rpc::contain(&child);
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            pi_rpc::kill_tree(&mut child);
            return Err(format!("{program}: no pipes"));
        };
        let child = Arc::new(Mutex::new(child));
        let stopping = Arc::new(AtomicBool::new(false));

        let (input, lines) = mpsc::channel::<String>();
        std::thread::Builder::new()
            .name("panel-provider-stdin".into())
            .spawn(move || {
                let mut stdin = stdin;
                for line in lines {
                    if stdin
                        .write_all(line.as_bytes())
                        .and_then(|()| stdin.flush())
                        .is_err()
                    {
                        return;
                    }
                }
            })
            .map_err(|error| error.to_string())?;
        // Closed once stderr is read to its end, so its last line is in
        // before the exit is reported.
        let (stderr_open, stderr_done) = mpsc::channel::<()>();
        {
            let events = events.clone();
            std::thread::Builder::new()
                .name("panel-provider-stderr".into())
                .spawn(move || {
                    let _open = stderr_open;
                    let mut reader = BufReader::new(stderr);
                    while let Ok(Some(line)) = next_line(&mut reader, STDERR_LINE_MAX) {
                        if let Some(line) = line.and_then(|line| core::stderr_line(&line)) {
                            let _ = events.send_blocking(Event::Stderr(line));
                        }
                    }
                })
                .map_err(|error| error.to_string())?;
        }
        {
            let child = child.clone();
            let stopping = stopping.clone();
            std::thread::Builder::new()
                .name("panel-provider-stdout".into())
                .spawn(move || {
                    let mut reader = BufReader::new(stdout);
                    while let Ok(Some(line)) = next_line(&mut reader, core::LINE_MAX) {
                        let panel = line
                            .as_deref()
                            .and_then(|line| std::str::from_utf8(line).ok())
                            .and_then(parse_provider_line);
                        if let Some(panel) = panel {
                            let _ = events.send_blocking(Event::Panel(panel));
                        }
                    }
                    // Its stdout is closed: wait for it to end, unless the
                    // app is stopping it.
                    while !stopping.load(Ordering::Relaxed) {
                        match child.lock().map(|mut child| child.try_wait()) {
                            Ok(Ok(None)) => std::thread::sleep(Duration::from_millis(50)),
                            _ => break,
                        }
                    }
                    let _ = stderr_done.recv_timeout(STDERR_WAIT);
                    let _ = events.send_blocking(Event::Exited);
                })
                .map_err(|error| error.to_string())?;
        }
        Ok(Self {
            child,
            input: Some(input),
            stopping,
        })
    }

    /// Queue `line` for its stdin.
    pub(super) fn send(&self, line: String) -> bool {
        self.input
            .as_ref()
            .is_some_and(|input| input.send(line).is_ok())
    }

    /// Close its stdin and stop its process group, waiting at most `grace`
    /// for it to exit on its own after SIGTERM (blocking).
    pub(super) fn stop(mut self, grace: Duration) {
        self.stopping.store(true, Ordering::Relaxed);
        self.input.take();
        if let Ok(mut child) = self.child.lock() {
            pi_rpc::stop_tree(&mut child, grace);
        }
    }
}

impl Drop for Process {
    /// One still running when its provider goes (a test's app ending) is
    /// killed with what it started; one that exited is left alone.
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Relaxed);
        self.input.take();
        if let Ok(mut child) = self.child.lock()
            && matches!(child.try_wait(), Ok(None))
        {
            pi_rpc::kill_tree(&mut child);
        }
    }
}

/// The next line of `reader` without its `\n`: `Ok(None)` at the end, and
/// `Some(None)` for a line longer than `max` bytes, which is read past
/// without keeping it.
pub(super) fn next_line(
    reader: &mut impl BufRead,
    max: usize,
) -> std::io::Result<Option<Option<Vec<u8>>>> {
    let mut line = Vec::new();
    let mut over = false;
    let mut read_any = false;
    loop {
        let buf = match reader.fill_buf() {
            Ok(buf) => buf,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        if buf.is_empty() {
            return Ok(read_any.then(|| (!over).then_some(line)));
        }
        read_any = true;
        let end = buf.iter().position(|b| *b == b'\n');
        let chunk = &buf[..end.unwrap_or(buf.len())];
        if !over {
            if line.len() + chunk.len() > max {
                over = true;
                line = Vec::new();
            } else {
                line.extend_from_slice(chunk);
            }
        }
        let used = end.map_or(buf.len(), |end| end + 1);
        reader.consume(used);
        if end.is_some() {
            return Ok(Some((!over).then_some(line)));
        }
    }
}
