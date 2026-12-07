//! `gentle-shell-server stdio`: what SSH runs for Gentle Shell Desktop. It
//! joins the account's server ([`local::connect`]), starting the server in
//! the background when none answers, and passes bytes both ways until
//! either side closes. It never reads the relay itself: the Desktop and the
//! server talk through it as if it weren't there.

use std::io::{BufRead as _, Read, Write};
use std::net::Shutdown;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};

use crate::host::Options;
use crate::local::{self, LocalStream};
use crate::paths::Paths;
use crate::service;

/// How long a server started here may take to listen.
const START_DEADLINE: Duration = Duration::from_secs(10);

pub fn stdio(paths: &Paths) -> Result<()> {
    let socket = reach(paths)?;
    let mut to_server = socket.try_clone()?;
    // Run by sshd: after its client's first line (its hello), the server
    // hears where that SSH client connects from (`SSH_CONNECTION` is
    // "client-ip client-port server-ip server-port"), and lists it so.
    // Before hello, a server from before this would refuse the client.
    let ssh = std::env::var("SSH_CONNECTION").ok();
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        if let Some(ssh) = ssh {
            let mut first = Vec::new();
            let _ = stdin.read_until(b'\n', &mut first);
            let mut note =
                pi_rpc::remote::relay::came_by_ssh(ssh.split_whitespace().next()).to_string();
            note.push('\n');
            if to_server.write_all(&first).is_err() || to_server.write_all(note.as_bytes()).is_err()
            {
                return;
            }
        }
        let _ = copy(&mut stdin, &mut to_server);
        // The Desktop (or ssh) closed: the server sees it and lets go.
        let _ = to_server.shutdown(Shutdown::Write);
    });
    let mut from_server = socket;
    let mut stdout = std::io::stdout().lock();
    let _ = copy(&mut from_server, &mut stdout);
    Ok(())
}

/// Join the account's server, starting it in the background when none
/// answers (`stdio`, `rpc`).
pub fn reach(paths: &Paths) -> Result<LocalStream> {
    match local::connect(paths) {
        Ok(socket) => Ok(socket),
        Err(_) => {
            // A server SSH starts on demand listens on its endpoint only.
            service::start(paths, &Options::default())?;
            wait_for(paths, START_DEADLINE)
        }
    }
}

/// Connect to the server once it listens, within `deadline`.
pub fn wait_for(paths: &Paths, deadline: Duration) -> Result<LocalStream> {
    let until = Instant::now() + deadline;
    loop {
        match local::connect(paths) {
            Ok(socket) => return Ok(socket),
            Err(error) if Instant::now() >= until => {
                return Err(error).with_context(|| {
                    format!(
                        "the server did not start listening at {}; see {}",
                        paths.endpoint.display(),
                        paths.log.display()
                    )
                });
            }
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// Copy until `from` ends, flushing after each read: the relay's messages
/// go out as they come instead of waiting in a buffer.
fn copy(from: &mut impl Read, to: &mut impl Write) -> std::io::Result<()> {
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let read = match from.read(&mut chunk) {
            Ok(0) => return Ok(()),
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        to.write_all(&chunk[..read])?;
        to.flush()?;
    }
}
