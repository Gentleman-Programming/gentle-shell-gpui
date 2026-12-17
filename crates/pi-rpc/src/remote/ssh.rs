//! Reaching a headless server (`gentle-shell-server`) over SSH, the way Rex
//! reaches its servers: this computer runs its own `ssh` (the person's keys,
//! agent, `~/.ssh/config` and `known_hosts`) with the remote command
//! `gentle-shell-server stdio`, which joins the person's server on that
//! machine (starting it when none runs) and passes bytes both ways. The
//! relay then runs in plain text over ssh's pipes: SSH already said who
//! this is and encrypts, and nothing listens on the network but sshd.
//!
//! Both ends open with the same `hello` as a paired host ([`super::plain`]);
//! the server's adds its version. ssh
//! runs in batch mode, so a key or an agent must log in without a prompt,
//! and it watches the link itself (`ServerAliveInterval`).

use super::connection::Stream;
use super::plain::{check_hello, first_message, hello};
use super::{Connection, Unreachable};
use anyhow::{Result, anyhow, bail};
use serde_json::Value;
use std::io::Read as _;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The server's program, on the remote PATH or where its installers put
/// it: `~/.local/bin`, or on Windows
/// `%LOCALAPPDATA%\Programs\gentle-shell-server` and beside the desktop
/// app in `%LOCALAPPDATA%\Programs\Gentle Shell`.
pub const SERVER_PROGRAM: &str = "gentle-shell-server";

/// The remote commands tried in turn, each when the one before didn't
/// reach a server:
///
/// 1. For sh, bash, zsh and fish: the bridge from the PATH, else from
///    `~/.local/bin` (a non-interactive SSH shell often lacks it on its
///    PATH).
/// 2. For Windows' OpenSSH, whose shell is cmd or PowerShell: from the PATH
///    (`install.ps1` adds it to the account's).
/// 3. For cmd: from where `install.ps1` puts it, and beside the desktop
///    app, whose installer ships its own copy there.
const REMOTE_COMMANDS: [&str; 4] = [
    "command -v gentle-shell-server >/dev/null 2>&1 && exec gentle-shell-server stdio || \
     exec \"$HOME/.local/bin/gentle-shell-server\" stdio",
    "gentle-shell-server stdio",
    "\"%LOCALAPPDATA%\\Programs\\gentle-shell-server\\gentle-shell-server.exe\" stdio",
    "\"%LOCALAPPDATA%\\Programs\\Gentle Shell\\gentle-shell-server.exe\" stdio",
];

/// How long logging in and the server's `hello` may take. Starting the
/// server on first use is part of it.
const HELLO_DEADLINE: Duration = Duration::from_secs(30);

/// The most of ssh's stderr kept to say why it failed.
const STDERR_LIMIT: usize = 8 * 1024;

/// Connect to the server of the SSH login `destination` (`[user@]host`, or
/// a `Host` of the person's ssh config) on `port` (ssh's own choice when
/// `None`), with the server's `hello`.
pub fn connect(destination: &str, port: Option<u16>) -> Result<(Connection, Value)> {
    if destination.is_empty() || destination.starts_with('-') {
        bail!("{destination:?} is not an SSH destination");
    }
    // The first command's shell is the one that says why it failed: the
    // others are guesses at another shell, whose complaints say little
    // when they miss too.
    match reach_first(
        REMOTE_COMMANDS
            .iter()
            .map(|&remote| attempt(destination, port, remote)),
    )? {
        Ok(reached) => Ok(reached),
        Err(said) => Err(failure(destination, &said)),
    }
}

/// The first attempt that reaches its server wins. Any other attempt moves
/// to the next candidate, whatever it said: the remote shell answers in
/// its own language, so its words must not decide this. When none reaches
/// a server, what the first attempt's shell said is kept for [`failure`];
/// an attempt that itself failed (`ssh` would not start, or the reply was
/// no `hello`) stops the search at once, as [`attempt`] reported it.
fn reach_first<T>(
    attempts: impl Iterator<Item = Result<std::result::Result<T, String>>>,
) -> Result<std::result::Result<T, String>> {
    let mut first = None;
    for attempt in attempts {
        match attempt? {
            Ok(reached) => return Ok(Ok(reached)),
            Err(said) => {
                first.get_or_insert(said);
            }
        }
    }
    Ok(Err(first.unwrap_or_default()))
}

/// Whether the remote shell's own words say it could not run the command
/// (it isn't there, or the shell doesn't speak its syntax). Only
/// [`failure`]'s wording for the final report reads this; it never decides
/// whether the next candidate is tried, because the words are in the
/// remote shell's language.
fn missed(said: &str) -> bool {
    [
        "not found",
        "No such file",
        "is not recognized",
        "The term",
        "is not a valid statement separator",
        "cannot find the path",
    ]
    .iter()
    .any(|sign| said.contains(sign))
}

/// Run `remote` over ssh: the connection past `hello`, or what ssh and the
/// remote shell wrote to stderr when it ended first.
fn attempt(
    destination: &str,
    port: Option<u16>,
    remote: &str,
) -> Result<std::result::Result<(Connection, Value), String>> {
    let ssh = crate::find_program("ssh").unwrap_or_else(|| "ssh".into());
    let mut command = crate::command(ssh);
    command.args([
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        "ConnectTimeout=15",
        "-o",
        "ServerAliveInterval=15",
        "-o",
        "ServerAliveCountMax=3",
    ]);
    if let Some(port) = port {
        command.arg("-p").arg(port.to_string());
    }
    command
        .arg("--")
        .arg(destination)
        .arg(remote)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Out of the terminal's process group: Ctrl+C in a terminal that
    // started the app doesn't reach it.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
    }
    let mut child = command
        .spawn()
        .map_err(|error| anyhow!("could not start ssh: {error}"))?;
    let said = Arc::new(Mutex::new(String::new()));
    let stderr = child.stderr.take().map(|mut stderr| {
        let said = said.clone();
        std::thread::spawn(move || {
            let mut chunk = [0u8; 1024];
            while let Ok(read) = stderr.read(&mut chunk) {
                if read == 0 {
                    break;
                }
                let mut said = said.lock().unwrap();
                if said.len() < STDERR_LIMIT {
                    said.push_str(&String::from_utf8_lossy(&chunk[..read]));
                }
            }
        })
    });
    let connection = Connection::plain(Stream::Child(child), format!("ssh://{destination}"))?;
    let reply = connection
        .send(&hello())
        .ok()
        .and_then(|()| first_message(&connection, HELLO_DEADLINE));
    match reply {
        Some(reply) => {
            check_hello(&reply)?;
            Ok(Ok((connection, reply)))
        }
        None => {
            // Kills ssh, so its stderr ends.
            drop(connection);
            if let Some(stderr) = stderr {
                let _ = stderr.join();
            }
            let said = said.lock().unwrap().trim().to_string();
            Ok(Err(said))
        }
    }
}

/// Why ssh to `destination` ended before the server said `hello`, from what
/// ssh and the remote shell wrote to stderr.
fn failure(destination: &str, said: &str) -> anyhow::Error {
    let last = said.lines().last().unwrap_or_default();
    let unreachable = [
        "Could not resolve hostname",
        "Connection refused",
        "Connection timed out",
        "No route to host",
        "Network is unreachable",
        "Operation timed out",
    ];
    if unreachable.iter().any(|sign| said.contains(sign)) {
        return anyhow!(Unreachable(format!(
            "could not reach {destination}: {last}"
        )));
    }
    if said.contains("Permission denied") || said.contains("Host key verification failed") {
        return anyhow!(
            "ssh could not log in to {destination} without a prompt: {last}. Check that \
             `ssh {destination}` works with a key or an agent, and that the host is in \
             known_hosts"
        );
    }
    if missed(said) {
        return anyhow!(
            "{SERVER_PROGRAM} is not installed on {destination}, or not on its PATH nor where \
             its installer puts it"
        );
    }
    if said.is_empty() {
        anyhow!("{destination} did not answer as a {SERVER_PROGRAM} within {HELLO_DEADLINE:?}")
    } else {
        anyhow!("ssh to {destination} failed: {last}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_failures_say_why_in_plain_words() {
        let unreachable = failure(
            "box",
            "ssh: Could not resolve hostname box: nodename nor servname provided",
        );
        assert!(unreachable.is::<Unreachable>());
        let denied = failure("me@box", "me@box: Permission denied (publickey).");
        assert!(denied.to_string().contains("without a prompt"));
        let missing = failure(
            "box",
            "sh: 1: exec: /home/me/.local/bin/gentle-shell-server: not found",
        );
        assert!(missing.to_string().contains("is not installed on box"));
        // What cmd and Windows PowerShell say to the POSIX command: the
        // next command is tried.
        for windows in [
            "'command' is not recognized as an internal or external command,",
            "The token '&&' is not a valid statement separator in this version.",
            "The term 'gentle-shell-server' is not recognized as the name of a cmdlet",
        ] {
            assert!(missed(windows), "{windows}");
        }
        assert!(!missed("me@box: Permission denied (publickey)."));
    }

    #[test]
    fn a_candidate_that_says_nothing_in_english_is_still_skipped() {
        // Spanish cmd (#1169): no English phrase in `missed`, yet the next
        // candidate is tried just as after the English complaint.
        let spanish = "\"gentle-shell-server\" no se reconoce como un comando \
                       interno o externo, programa o archivo por lotes ejecutable.";
        assert!(!missed(spanish));
        let english = "'command' is not recognized as an internal or external command,";
        let reached = reach_first::<&str>(
            [
                Ok(Err(spanish.to_string())),
                Ok(Err(english.to_string())),
                Ok(Ok("desktop-app candidate")),
            ]
            .into_iter(),
        );
        assert!(matches!(reached, Ok(Ok("desktop-app candidate"))));
        // Every candidate missed: the first shell's words are the ones
        // reported, and they still surface through `failure`.
        let said = reach_first::<&str>(
            [
                Ok(Err(spanish.to_string())),
                Ok(Err("Permission denied (publickey).".to_string())),
            ]
            .into_iter(),
        );
        assert!(matches!(&said, Ok(Err(s)) if s == spanish));
        let reported = failure("box", &said.unwrap().unwrap_err());
        assert!(reported.to_string().contains("ssh to box failed"));
    }

    #[test]
    fn the_desktop_apps_own_server_is_a_candidate() {
        assert!(
            REMOTE_COMMANDS.iter().any(|remote| remote.contains(
                r#""%LOCALAPPDATA%\Programs\Gentle Shell\gentle-shell-server.exe" stdio"#
            ))
        );
    }

    #[test]
    fn an_option_is_never_taken_for_a_destination() {
        assert!(connect("-oProxyCommand=touch x", None).is_err());
        assert!(connect("", None).is_err());
    }
}
