//! `gentle-shell-server pane …`, which `gentle-pane` (written by the server
//! in its state folder's `bin`, first on each agent's PATH) runs: the
//! session's agent asks the server on this machine to split the pane that
//! shows its session ([`pi_rpc::remote::pane`]). It proves which session it
//! is with the id and token the server gave its agent
//! (`GENTLE_SHELL_SESSION`, `GENTLE_SHELL_PANE_TOKEN`).

use std::io::ErrorKind;
use std::process::ExitCode;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use pi_rpc::remote::pane::{self, PaneSplit, Parsed};
use pi_rpc::remote::relay;
use serde_json::Value;

use crate::paths::Paths;

const NOT_RUNNING: &str = "gentle-shell-server is not running on this machine";

/// What the server tells every agent it starts about `gentle-pane`
/// (appended to its system prompt), wherever the app showing it runs.
pub const GUIDANCE: &str = "\
- Panes beside the conversation: when the user asks you to open a terminal, a shell or another agent, \
or to run something (a dev server, tests) in a pane beside or below this conversation, run \
`gentle-pane split --terminal` (or `--agent`) yourself; the user doesn't have to name the command. \
Add `--right` or `--down` only when the user says where (otherwise the app picks), `--cwd <dir>` only \
when they name another folder (it opens in your current folder), and `-- <command>` to run a command \
in the new terminal (`-- 'npm run dev'`). It opens on your own machine, beside the pane that shows \
this conversation, without moving the user's focus, and prints one line when it opened; it exits 1 \
with the reason (for example, no Gentle Shell Desktop is showing this session) and 2 for a usage \
mistake. Run `gentle-pane --help` when unsure.
";

/// Run `pane` with the words after it: 0 once the pane opened, 2 for a
/// usage mistake, 1 for anything else, with why on stderr.
pub fn main(args: &[String]) -> ExitCode {
    let split = match pane::parse(args) {
        Ok(Parsed::Help) => {
            println!("{}", pane::HELP);
            return ExitCode::SUCCESS;
        }
        Ok(Parsed::Split(split)) => split,
        Err(message) => {
            eprintln!("Error: {message}");
            return ExitCode::from(2);
        }
    };
    match split_pane(split) {
        Ok(line) => {
            println!("{line}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("Error: {message}");
            ExitCode::FAILURE
        }
    }
}

/// Ask the server to split this session's pane as `split` says; the line
/// that says where it opened, or why it didn't.
fn split_pane(mut split: PaneSplit) -> Result<String, String> {
    let given = |name: &str| {
        std::env::var(name)
            .ok()
            .filter(|value| !value.is_empty())
            .ok_or_else(|| format!("not inside a Gentle Shell session ({name} is not set)"))
    };
    let session = given("GENTLE_SHELL_SESSION")?;
    let token = given("GENTLE_SHELL_PANE_TOKEN")?;
    let here = std::env::current_dir().map_err(|error| format!("no current folder: {error}"))?;
    let cwd = match split.cwd.take() {
        Some(dir) => here.join(dir),
        None => here,
    };
    if !cwd.is_dir() {
        return Err(format!("{} is not a folder", cwd.display()));
    }
    let cwd = dunce::canonicalize(&cwd).map_err(|error| format!("{error}"))?;
    split.cwd = Some(cwd.clone());

    let paths = Paths::resolve().map_err(|error| format!("{error:#}"))?;
    let socket = crate::local::connect(&paths).map_err(|error| connect_failed(&error))?;
    let connection = crate::service::join(socket).map_err(|_| NOT_RUNNING)?;
    connection
        .send(&relay::pane_split("cli", &session, &token, &split))
        .map_err(|_| NOT_RUNNING)?;
    // The server's own deadline, and a margin for it to say so.
    let until = Instant::now() + Duration::from_millis(relay::PANE_TIMEOUT_MS + 5_000);
    let timed_out = format!(
        "the app didn't answer within {} seconds",
        relay::PANE_TIMEOUT_MS / 1000
    );
    // One reader for the whole wait: a closed connection ends it, apart
    // from the deadline passing.
    let incoming = connection.incoming();
    let (sent, received) = mpsc::channel();
    std::thread::Builder::new()
        .name("pane-answer".into())
        .spawn(move || {
            while let Ok(message) = incoming.recv_blocking() {
                if sent.send(message).is_err() {
                    break;
                }
            }
        })
        .map_err(|error| format!("could not wait for the server: {error}"))?;
    loop {
        let left = until.saturating_duration_since(Instant::now());
        // Other messages (the session list, how it hosts) may come first.
        let message: Value = match received.recv_timeout(left) {
            Ok(message) => message,
            Err(RecvTimeoutError::Timeout) => return Err(timed_out),
            Err(RecvTimeoutError::Disconnected) => {
                return Err("gentle-shell-server stopped before answering".into());
            }
        };
        if message["id"] != "cli" {
            continue;
        }
        match message["type"].as_str() {
            Some("pane_opened") => {
                let direction = serde_json::from_value(message["direction"].clone())
                    .map_err(|_| format!("the server answered {message}"))?;
                return Ok(pane::success_line(&split, direction, &cwd));
            }
            Some("error") => {
                return Err(message["message"]
                    .as_str()
                    .unwrap_or("the server refused it")
                    .to_string());
            }
            _ => {}
        }
    }
}

/// Why connecting to the server on this machine failed: no endpoint, or
/// one nobody listens on, is a server that isn't running.
fn connect_failed(error: &std::io::Error) -> String {
    match error.kind() {
        ErrorKind::NotFound | ErrorKind::ConnectionRefused => NOT_RUNNING.into(),
        _ => format!("could not reach gentle-shell-server: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Error, ErrorKind};

    /// No endpoint, or one nobody listens on, is a server that isn't
    /// running; anything else says what kept the command from it.
    #[test]
    fn a_failed_connect_says_whether_the_server_runs() {
        for kind in [ErrorKind::NotFound, ErrorKind::ConnectionRefused] {
            assert_eq!(
                connect_failed(&Error::from(kind)),
                "gentle-shell-server is not running on this machine"
            );
        }
        assert_eq!(
            connect_failed(&Error::new(ErrorKind::PermissionDenied, "denied")),
            "could not reach gentle-shell-server: denied"
        );
    }
}
