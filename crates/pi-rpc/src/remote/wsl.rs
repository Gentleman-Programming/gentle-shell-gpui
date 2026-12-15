//! Reaching the server inside a WSL distro, the one that owns the agents of
//! the tabs that run there: this computer runs `wsl.exe -d <distro>` with
//! `gentle-shell-server stdio`, which joins the person's server in the
//! distro (starting it when none runs) and passes bytes both ways, as over
//! SSH but without it. The bridge joins the server's owner-only local
//! socket, so the server counts this app as a client on its own machine
//! and lets it choose how an agent starts.
//!
//! Both ends open with the same `hello` as a paired host ([`super::plain`]).

use super::connection::Stream;
use super::plain::{check_hello, first_message, hello};
use super::ssh::SERVER_PROGRAM;
use super::{Connection, Unreachable};
use anyhow::{Result, anyhow, bail};
use serde_json::Value;
use std::io::Read as _;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The command run in the distro: the bridge from the PATH, else from
/// `~/.local/bin`, where its installer puts it (a non-login `sh` often
/// lacks it on its PATH).
///
/// It runs with no controlling terminal (`setsid -w`, where the system has
/// it), as `gentle_core::backend::path_probe` does: `wsl.exe --exec` leaves
/// one, and the server's PATH probe (an interactive login shell) would
/// fight the bridge for it until Linux stops both. `-w` waits, so the
/// bridge keeps this stdin and stdout.
const BRIDGE: &str = "if setsid -w true </dev/null >/dev/null 2>&1; then s='setsid -w'; else s=; fi; \
                      command -v gentle-shell-server >/dev/null 2>&1 && exec $s gentle-shell-server \
                      stdio || exec $s \"$HOME/.local/bin/gentle-shell-server\" stdio";

/// How long starting the distro, the server and its `hello` may take.
pub const HELLO_DEADLINE: Duration = Duration::from_secs(30);

/// The most of the bridge's stderr kept to say why it failed.
const STDERR_LIMIT: usize = 8 * 1024;

/// The argv that runs the bridge in `distro`.
pub fn argv(distro: &str) -> Vec<String> {
    ["wsl.exe", "-d", distro, "--exec", "sh", "-c", BRIDGE]
        .map(str::to_string)
        .to_vec()
}

/// What names the distro's server in the app: its connection's label and
/// the machine its sessions belong to.
pub fn label(distro: &str) -> String {
    format!("wsl://{distro}")
}

/// Connect to the server in WSL `distro`, with the server's `hello`.
pub fn connect(distro: &str) -> Result<(Connection, Value)> {
    if distro.is_empty() || distro.starts_with('-') {
        bail!("{distro:?} is not a WSL distro");
    }
    let argv = argv(distro);
    let mut command = crate::command(&argv[0]);
    command
        .args(&argv[1..])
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
    let mut child = command.spawn().map_err(|error| {
        anyhow!(Unreachable(format!(
            "could not start wsl.exe for {distro}: {error}"
        )))
    })?;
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
    let connection = Connection::plain(Stream::Child(child), label(distro))?;
    let reply = connection
        .send(&hello())
        .ok()
        .and_then(|()| first_message(&connection, HELLO_DEADLINE));
    match reply {
        Some(reply) => {
            check_hello(&reply)?;
            Ok((connection, reply))
        }
        None => {
            // Kills wsl.exe, so its stderr ends.
            drop(connection);
            if let Some(stderr) = stderr {
                let _ = stderr.join();
            }
            let said = said.lock().unwrap().trim().to_string();
            Err(failure(distro, &said))
        }
    }
}

/// Why the bridge in `distro` ended before the server said `hello`, from
/// what `wsl.exe` and the distro's shell wrote to stderr.
fn failure(distro: &str, said: &str) -> anyhow::Error {
    // wsl.exe writes UTF-16 to a pipe: its NULs are dropped to read it.
    let said = said.replace('\0', "");
    let last = said.lines().last().unwrap_or_default();
    if ["not found", "No such file"]
        .iter()
        .any(|sign| said.contains(sign))
    {
        return anyhow!(Unreachable(format!(
            "{SERVER_PROGRAM} is not installed in WSL {distro}, or not on its PATH nor in \
             ~/.local/bin"
        )));
    }
    if said.is_empty() {
        anyhow!(Unreachable(format!(
            "WSL {distro} did not answer as a {SERVER_PROGRAM} within {HELLO_DEADLINE:?}"
        )))
    } else {
        anyhow!(Unreachable(format!(
            "could not reach the {SERVER_PROGRAM} in WSL {distro}: {last}"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bridge_runs_in_the_distro_without_a_login_shell() {
        let argv = argv("Ubuntu-26.04");
        assert_eq!(
            argv[..6],
            ["wsl.exe", "-d", "Ubuntu-26.04", "--exec", "sh", "-c"]
        );
        assert!(argv[6].contains("$HOME/.local/bin/gentle-shell-server\" stdio"));
        assert_eq!(label("Ubuntu-26.04"), "wsl://Ubuntu-26.04");
    }

    #[test]
    fn the_bridge_runs_without_a_controlling_terminal_where_setsid_exists() {
        let script = &argv("Ubuntu")[6];
        // `wsl.exe --exec` leaves a terminal the server's PATH probe would
        // fight the bridge for: `setsid -w` drops it and keeps stdio.
        assert!(script.contains("if setsid -w true </dev/null >/dev/null 2>&1"));
        assert!(script.contains("exec $s gentle-shell-server stdio"));
        assert!(script.contains("exec $s \"$HOME/.local/bin/gentle-shell-server\" stdio"));
    }

    #[test]
    fn wsl_failures_say_why_in_plain_words() {
        let missing = failure(
            "Ubuntu",
            "sh: 1: exec: /home/me/.local/bin/gentle-shell-server: not found",
        );
        assert!(missing.is::<Unreachable>());
        assert!(
            missing
                .to_string()
                .contains("is not installed in WSL Ubuntu")
        );
        // wsl.exe's own message, in UTF-16 as it reaches a pipe.
        let utf16 = "There is no distribution with the supplied name."
            .chars()
            .flat_map(|c| [c, '\0'])
            .collect::<String>();
        let unknown = failure("Nope", &utf16);
        assert!(
            unknown
                .to_string()
                .ends_with("There is no distribution with the supplied name.")
        );
        assert!(failure("Ubuntu", "").to_string().contains("did not answer"));
    }

    #[test]
    fn an_option_is_never_taken_for_a_distro() {
        assert!(connect("-d").is_err());
        assert!(connect("").is_err());
    }
}
