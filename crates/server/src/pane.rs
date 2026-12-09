//! `gentle-shell-server pane …`, which `gentle-pane` (written by the server
//! in its state folder's `bin`, first on each agent's PATH) runs: the
//! session's agent asks the server on this machine to split the pane that
//! shows its session ([`pi_rpc::remote::pane`]). It proves which session it
//! is with the id and token the server gave its agent
//! (`GENTLE_SHELL_SESSION`, `GENTLE_SHELL_PANE_TOKEN`).

use std::process::ExitCode;
use std::time::{Duration, Instant};

use pi_rpc::remote::pane::{self, PaneSplit, Parsed};
use pi_rpc::remote::{plain, relay};
use serde_json::Value;

use crate::paths::Paths;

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

    const NOT_RUNNING: &str = "gentle-shell-server is not running on this machine";
    let paths = Paths::resolve().map_err(|error| format!("{error:#}"))?;
    let socket = crate::local::connect(&paths).map_err(|_| NOT_RUNNING)?;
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
    loop {
        let left = until.saturating_duration_since(Instant::now());
        // Other messages (the session list, how it hosts) may come first.
        let message: Value =
            plain::first_message(&connection, left).ok_or_else(|| timed_out.clone())?;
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
