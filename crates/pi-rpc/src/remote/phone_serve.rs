//! Bounded, read-only query of the local Tailscale Serve configuration.

use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const ARGS: [&str; 3] = ["serve", "status", "--json"];
const LIMIT: usize = 256 * 1024;
const TIMEOUT: Duration = Duration::from_secs(3);

/// Probe and verify synchronously. Call from a background executor, not a UI thread.
pub fn probe(verify: impl FnOnce(&str) -> Option<String>) -> Option<String> {
    let program = std::env::var_os("GENTLE_SHELL_TAILSCALE")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| crate::find_program("tailscale"))
        .or_else(|| {
            let app = PathBuf::from("/Applications/Tailscale.app/Contents/MacOS/Tailscale");
            app.is_file().then_some(app)
        })?;
    probe_with(|args| read_status(Command::new(program).args(args)), verify)
}

/// Execute the status query through a caller-supplied runner and verify the response.
pub fn probe_with(
    run: impl FnOnce(&[&str]) -> Option<String>,
    verify: impl FnOnce(&str) -> Option<String>,
) -> Option<String> {
    let status = run(&ARGS)?;
    (status.len() <= LIMIT).then(|| verify(&status)).flatten()
}

fn read_status(command: &mut Command) -> Option<String> {
    let deadline = Instant::now() + TIMEOUT;
    let mut child = command
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    crate::job::contain(&child);
    let result = (|| {
        let stdout = child.stdout.take()?;
        let (sender, receiver) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .spawn(move || {
                let mut buffer = Vec::new();
                let status = stdout
                    .take((LIMIT + 1) as u64)
                    .read_to_end(&mut buffer)
                    .ok()
                    .filter(|&len| len <= LIMIT)
                    .and_then(|_| String::from_utf8(buffer).ok());
                let _ = sender.send(status);
            })
            .ok()?;
        let status = receiver
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .ok()??;
        loop {
            if let Some(exit) = child.try_wait().ok()? {
                return exit.success().then_some(status);
            }
            let remaining = deadline.checked_duration_since(Instant::now())?;
            std::thread::sleep(remaining.min(Duration::from_millis(10)));
        }
    })();
    if result.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}
