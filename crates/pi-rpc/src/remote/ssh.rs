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
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The server's program, on the remote PATH or where its installers put
/// it: `~/.local/bin`, or on Windows
/// `%LOCALAPPDATA%\Programs\gentle-shell-server`.
pub const SERVER_PROGRAM: &str = "gentle-shell-server";

/// The remote commands tried in turn, each only when the remote shell
/// couldn't run the one before ([`missed`]):
///
/// 1. For sh, bash, zsh and fish: the bridge from the PATH, else from
///    `~/.local/bin` (a non-interactive SSH shell often lacks it on its
///    PATH).
/// 2. For Windows' OpenSSH, whose shell is cmd or PowerShell: from the PATH
///    (`install.ps1` adds it to the account's).
/// 3. For cmd: from where `install.ps1` puts it.
const REMOTE_COMMANDS: [&str; 3] = [
    "command -v gentle-shell-server >/dev/null 2>&1 && exec gentle-shell-server stdio || \
     exec \"$HOME/.local/bin/gentle-shell-server\" stdio",
    "gentle-shell-server stdio",
    "\"%LOCALAPPDATA%\\Programs\\gentle-shell-server\\gentle-shell-server.exe\" stdio",
];

/// How long logging in and the server's `hello` may take. Starting the
/// server on first use is part of it.
const HELLO_DEADLINE: Duration = Duration::from_secs(30);

/// The most of ssh's stderr kept to say why it failed.
const STDERR_LIMIT: usize = 8 * 1024;

/// How long an idle OpenSSH control master stays behind after the last
/// connection it carried, in seconds. A machine's first ssh this window
/// logs in and runs the key exchange; every later one (another terminal, a
/// terminal list while typing) rides its socket instead of paying that
/// again over a high-latency link.

/// Connect to the server of the SSH login `destination` (`[user@]host`, or
/// a `Host` of the person's ssh config) on `port` (ssh's own choice when
/// `None`), with the server's `hello`.
pub fn connect(destination: &str, port: Option<u16>) -> Result<(Connection, Value)> {
    if destination.is_empty() || destination.starts_with('-') {
        bail!("{destination:?} is not an SSH destination");
    }
    // What the first command's shell said: the others are guesses at
    // another shell, whose complaints say little when they miss too.
    let mut first = None;
    for remote in REMOTE_COMMANDS {
        match attempt(destination, port, remote)? {
            Ok(reached) => return Ok(reached),
            Err(said) if first.is_none() && !missed(&said) => {
                return Err(failure(destination, &said));
            }
            Err(said) => {
                first.get_or_insert(said);
            }
        }
    }
    Err(failure(destination, &first.unwrap_or_default()))
}

/// Whether the remote shell could not run the command (it isn't there, or
/// the shell doesn't speak its syntax), so the next one may work.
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
    if let Some(mux) = mux_options() {
        command.args(mux);
    }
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

const MUX_PERSIST_SECS: u32 = 600;

/// The `-o` pairs that reuse one ssh connection per machine. They come after
/// the app's own options and before the destination, so they decide only
/// `ControlMaster`, `ControlPath` and `ControlPersist`: the person's keys,
/// agent, `known_hosts`, `ProxyJump` and the rest of their ssh config still
/// apply, and nothing outside this app is touched.
fn mux_options_for(dir: &Path) -> Vec<String> {
    let socket = dir.join("%C");
    vec![
        "-o".into(),
        "ControlMaster=auto".into(),
        "-o".into(),
        format!("ControlPath={}", socket.display()),
        "-o".into(),
        format!("ControlPersist={MUX_PERSIST_SECS}"),
    ]
}

/// Whether the person left connection reuse on: only an explicit false word
/// turns it off (`GENTLE_SHELL_SSH_MUX=0`).
fn mux_enabled(setting: Option<&str>) -> bool {
    !matches!(
        setting
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("0" | "false" | "off" | "no")
    )
}

/// The options for this ssh, or none when the socket directory is unusable
/// (plain ssh then, as before).
#[cfg(unix)]
fn mux_options() -> Option<Vec<String>> {
    let setting = std::env::var("GENTLE_SHELL_SSH_MUX").ok();
    if !mux_enabled(setting.as_deref()) {
        return None;
    }
    Some(mux_options_for(&mux_socket_dir()?))
}

/// Windows' OpenSSH has no control master: there, every attempt is plain ssh.
#[cfg(not(unix))]
fn mux_options() -> Option<Vec<String>> {
    None
}

/// The directory, private to this user, where the control sockets live.
/// `/tmp` and not the user's cache: ssh refuses a control socket whose path
/// is longer than a Unix socket allows, and `~` paths here are long while
/// `%C` adds a 40-character hash.
#[cfg(unix)]
fn mux_socket_dir() -> Option<std::path::PathBuf> {
    use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, PermissionsExt as _};
    // Safe: geteuid has no preconditions and cannot fail.
    let uid = unsafe { libc::geteuid() };
    let dir = std::path::PathBuf::from("/tmp").join(format!("gentle-ssh-{uid}"));
    match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(_) => return None,
    }
    // Anybody else's directory under our name, or a symlink, is never ours
    // to use: plain ssh instead.
    let meta = std::fs::symlink_metadata(&dir).ok()?;
    if !meta.is_dir() || meta.uid() != uid {
        return None;
    }
    if meta.permissions().mode() & 0o077 != 0
        && std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).is_err()
    {
        return None;
    }
    Some(dir)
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
    fn the_app_reuses_one_ssh_connection_per_machine() {
        assert_eq!(
            mux_options_for(Path::new("/tmp/gentle-ssh-501")),
            vec![
                "-o",
                "ControlMaster=auto",
                "-o",
                "ControlPath=/tmp/gentle-ssh-501/%C",
                "-o",
                "ControlPersist=600",
            ]
        );
    }

    #[test]
    fn only_an_explicit_false_word_turns_the_reuse_off() {
        for off in ["0", "false", "off", "no", " OFF ", "False"] {
            assert!(!mux_enabled(Some(off)), "{off}");
        }
        for on in [None, Some(""), Some("1"), Some("true"), Some("yes")] {
            assert!(mux_enabled(on), "{on:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_control_sockets_live_in_a_directory_only_this_user_enters() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = mux_socket_dir().expect("socket directory");
        let mode = std::fs::symlink_metadata(&dir)
            .expect("metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[test]
    fn an_option_is_never_taken_for_a_destination() {
        assert!(connect("-oProxyCommand=touch x", None).is_err());
        assert!(connect("", None).is_err());
    }
}
