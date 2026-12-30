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
    let mux = mux_options(destination);
    let reused = mux.is_some();
    match run_ssh(destination, port, remote, mux)? {
        Ok(reached) => Ok(Ok(reached)),
        // A control master hides what the proxy said: OpenSSH drops
        // `ProxyCommand`'s stderr once it persists a connection, so a jump
        // host that refuses reads "Connection closed by UNKNOWN port 65535"
        // instead of "Connection refused", and [`failure`] can no longer say
        // what went wrong. One plain ssh, only when the connection didn't
        // work and left nothing to explain it, brings the diagnosis back.
        Err(said) if reused && needs_plain_retry(&said) => run_ssh(destination, port, remote, None),
        Err(said) => Ok(Err(said)),
    }
}

/// Run `remote` over ssh: the connection past `hello`, or what ssh and the
/// remote shell wrote to stderr when it ended first.
fn run_ssh(
    destination: &str,
    port: Option<u16>,
    remote: &str,
    mux: Option<Vec<String>>,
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
    if let Some(mux) = mux {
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

/// How long an idle OpenSSH control master stays behind after the last
/// connection it carried, in seconds. A machine's first ssh in this window
/// logs in and runs the key exchange; every later one (another terminal, a
/// terminal list while typing) rides its socket instead of paying that
/// again over a high-latency link.
const MUX_PERSIST_SECS: u32 = 600;

/// A short, stable name for `destination` as it was typed, part of the
/// control socket's file name. `%C` hashes the host, port and user ssh
/// resolves, so two `Host` aliases with the same `HostName` and user but
/// different `ProxyCommand` routes would share one master: this keeps them
/// apart while repeated connections to the same destination still meet.
fn destination_tag(destination: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in destination.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// The `-o` pairs that reuse one ssh connection per machine. They come after
/// the app's own options and before the destination, so they decide only
/// `ControlMaster`, `ControlPath` and `ControlPersist`: the person's keys,
/// agent, `known_hosts`, `ProxyJump` and the rest of their ssh config still
/// apply, and nothing outside this app is touched.
fn mux_options_for(dir: &Path, destination: &str) -> Vec<String> {
    let socket = dir.join(format!("{}-%C", destination_tag(destination)));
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
fn mux_options(destination: &str) -> Option<Vec<String>> {
    let setting = std::env::var("GENTLE_SHELL_SSH_MUX").ok();
    if !mux_enabled(setting.as_deref()) {
        return None;
    }
    Some(mux_options_for(&mux_socket_dir()?, destination))
}

/// Windows' OpenSSH has no control master: there, every attempt is plain ssh.
#[cfg(not(unix))]
fn mux_options(_destination: &str) -> Option<Vec<String>> {
    None
}

/// The directory, private to this user, where the control sockets live.
/// `/tmp` and not the user's cache: ssh refuses a control socket whose path
/// is longer than a Unix socket allows, and `~` paths here are long while
/// the socket's name adds `%C`'s 40-character hash.
#[cfg(unix)]
fn mux_socket_dir() -> Option<std::path::PathBuf> {
    prepare_socket_dir(Path::new("/tmp"))
}

/// `base/gentle-ssh-<uid>`, created and checked to be this user's private
/// directory, or none when that path is not ours to use (plain ssh then).
#[cfg(unix)]
fn prepare_socket_dir(base: &Path) -> Option<std::path::PathBuf> {
    use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, PermissionsExt as _};
    // Safe: geteuid has no preconditions and cannot fail.
    let uid = unsafe { libc::geteuid() };
    let dir = base.join(format!("gentle-ssh-{uid}"));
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

/// What ssh says when the machine cannot be reached at all.
const UNREACHABLE_SIGNS: [&str; 6] = [
    "Could not resolve hostname",
    "Connection refused",
    "Connection timed out",
    "No route to host",
    "Network is unreachable",
    "Operation timed out",
];

/// What ssh says when it reached the machine and could not log in.
const LOGIN_SIGNS: [&str; 2] = ["Permission denied", "Host key verification failed"];

/// Whether ssh's stderr says what happened in words [`failure`] turns into a
/// diagnosis.
fn explained(said: &str) -> bool {
    UNREACHABLE_SIGNS.iter().any(|sign| said.contains(sign))
        || LOGIN_SIGNS.iter().any(|sign| said.contains(sign))
        || missed(said)
}

/// Whether a connection that didn't work left nothing [`failure`] can
/// explain, so an ssh without a control master might say more. Silence (no
/// answer within [`HELLO_DEADLINE`]) doesn't qualify: retrying would only
/// wait the same time again.
fn needs_plain_retry(said: &str) -> bool {
    !said.trim().is_empty() && !explained(said)
}

/// Why ssh to `destination` ended before the server said `hello`, from what
/// ssh and the remote shell wrote to stderr.
fn failure(destination: &str, said: &str) -> anyhow::Error {
    let last = said.lines().last().unwrap_or_default();
    if UNREACHABLE_SIGNS.iter().any(|sign| said.contains(sign)) {
        return anyhow!(Unreachable(format!(
            "could not reach {destination}: {last}"
        )));
    }
    if LOGIN_SIGNS.iter().any(|sign| said.contains(sign)) {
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
        let dir = Path::new("/tmp/gentle-ssh-501");
        let tag = destination_tag("dev");
        assert_eq!(
            mux_options_for(dir, "dev"),
            vec![
                "-o".to_string(),
                "ControlMaster=auto".to_string(),
                "-o".to_string(),
                format!("ControlPath={}", dir.join(format!("{tag}-%C")).display()),
                "-o".to_string(),
                "ControlPersist=600".to_string(),
            ]
        );
        // Two aliases that resolve to the same host and user but take
        // different proxy routes never share a master, and the same
        // destination always gets the same socket back.
        let socket = |destination: &str| mux_options_for(dir, destination)[3].clone();
        assert_ne!(socket("dev"), socket("dev-via-other-jump"));
        assert_eq!(socket("dev"), socket("dev"));
        // Bounded, whatever the destination is called: the whole path stays
        // well inside what a Unix socket allows.
        let longest = socket(&"a".repeat(300));
        assert!(longest.len() < 100, "{longest}");
    }

    #[test]
    fn an_unexplained_failure_tries_plain_ssh_again_for_a_diagnosis() {
        // What a persistent master leaves when the jump host refuses: not a
        // word [`failure`] can turn into a diagnosis.
        assert!(needs_plain_retry("Connection closed by UNKNOWN port 65535"));
        // Silent (no answer within the deadline) does not: a second ssh
        // would only wait again.
        assert!(!needs_plain_retry(""));
        assert!(!needs_plain_retry("  \n"));
        // Already explained, so there is nothing to gain.
        for said in [
            "ssh: connect to host box port 22: Connection refused",
            "me@box: Permission denied (publickey).",
            "sh: 1: exec: gentle-shell-server: not found",
        ] {
            assert!(!needs_plain_retry(said), "{said}");
        }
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
        let base = scratch_dir("private");

        // Created, and only this user can enter it.
        let dir = prepare_socket_dir(&base).expect("socket directory");
        let mode = |path: &Path| {
            std::fs::symlink_metadata(path)
                .expect("metadata")
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!(mode(&dir), 0o700);

        // A directory of ours that was left too open is tightened back.
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        assert_eq!(prepare_socket_dir(&base), Some(dir.clone()));
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(prepare_socket_dir(&base), Some(dir));

        // A symlink under our name, and a plain file under our name, are
        // never ours to use: plain ssh then.
        let uid = unsafe { libc::geteuid() };
        let ours = base.join(format!("gentle-ssh-{uid}"));
        std::fs::remove_dir_all(&base).expect("clear");
        std::fs::create_dir_all(&base).expect("base");
        let elsewhere = base.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).expect("target");
        std::os::unix::fs::symlink(&elsewhere, &ours).expect("symlink");
        assert_eq!(prepare_socket_dir(&base), None);

        std::fs::remove_file(&ours).expect("clear symlink");
        std::fs::write(&ours, b"not a directory").expect("file");
        assert_eq!(prepare_socket_dir(&base), None);

        std::fs::remove_dir_all(&base).expect("cleanup");
    }

    /// An empty scratch base under the system's temporary directory, safe
    /// to create files in whatever `/tmp/gentle-ssh-<uid>` looks like.
    #[cfg(unix)]
    fn scratch_dir(name: &str) -> std::path::PathBuf {
        let base =
            std::env::temp_dir().join(format!("gentle-ssh-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).expect("scratch base");
        base
    }

    #[test]
    fn an_option_is_never_taken_for_a_destination() {
        assert!(connect("-oProxyCommand=touch x", None).is_err());
        assert!(connect("", None).is_err());
    }
}
