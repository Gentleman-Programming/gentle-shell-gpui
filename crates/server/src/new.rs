//! `gentle-shell-server new`: open one empty session through the same relay as
//! Desktop. Dropping this client leaves the session running, even if its agent
//! hasn't finished starting.
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail, ensure};
use pi_rpc::remote::{Connection, plain, relay};
use serde_json::{Value, json};

use crate::{bridge, host::is_question, paths::Paths, service};

const USAGE: &str = "usage: gentle-shell-server new --cwd <folder> [--title <title>] --json";
const QUESTION: &str = "its agent asks a question first; answer it in the app";
/// How long the session may take once the server has answered.
const DEADLINE: Duration = Duration::from_secs(30);

pub fn create(paths: &Paths, args: &[String]) -> Result<()> {
    let (mut cwd, mut title, mut json) = (None, None, false);
    let mut args = args.iter().map(String::as_str);
    while let Some(flag) = args.next() {
        let slot = match flag {
            "--cwd" if cwd.is_none() => &mut cwd,
            "--title" if title.is_none() => &mut title,
            "--json" if !json => {
                json = true;
                continue;
            }
            _ => bail!(USAGE),
        };
        let value = args.next().context(USAGE)?;
        ensure!(!value.starts_with("--") && !value.trim().is_empty(), USAGE);
        *slot = Some(value);
    }
    ensure!(json, USAGE);
    // Relative to the caller, not the background server.
    let folder = cwd.context(USAGE)?;
    let path = dunce::canonicalize(folder).with_context(|| format!("cannot open {folder}"))?;
    ensure!(path.is_dir(), "{folder} is not a folder");
    let cwd = path.to_str().context("the folder path is not UTF-8")?;

    let connection = service::join(bridge::reach(paths)?)?;
    let deadline = Instant::now() + DEADLINE;
    connection.send(&relay::open("new", cwd))?;
    let opened = receive(&connection, deadline, |msg| {
        msg["type"] == "opened" && msg["id"] == "new"
    })
    .context("check 'gentle-shell-server list' before trying again")?;
    let session = opened["session"]
        .as_str()
        .filter(|s| !s.is_empty())
        .context("missing session id; check 'gentle-shell-server list' before trying again")?;
    let (pi, asks) = identify(&connection, deadline, session).with_context(|| {
        format!("created session {session}; inspect it with 'gentle-shell-server rpc {session}'")
    })?;
    if let Some(title) = title {
        let named = if asks {
            Err(anyhow!(QUESTION))
        } else {
            rename(&connection, deadline, session, title.trim())
        };
        named.with_context(|| {
            format!("created session {session} (Pi session {pi}), but its title is not confirmed")
        })?;
    }
    println!("{}", json!({"id": session, "piSessionId": pi}));
    Ok(())
}

/// Its agent's Pi session id, and whether it waits for the user's answer.
fn identify(connection: &Connection, deadline: Instant, session: &str) -> Result<(String, bool)> {
    connection.send(&relay::attach(session))?;
    let snapshot = receive(connection, deadline, |msg| {
        msg["type"] == "snapshot" && msg["session"] == session
    })?;
    let pi = snapshot["state"]["sessionId"]
        .as_str()
        .filter(|s| !s.is_empty())
        .context("the agent did not report a Pi session id")?;
    let asks = snapshot["questions"]
        .as_array()
        .is_some_and(|questions| !questions.is_empty());
    Ok((pi.to_owned(), asks))
}

// An agent that asks whether to trust the folder takes no name until the user
// answers, which may be never.
fn rename(connection: &Connection, deadline: Instant, session: &str, title: &str) -> Result<()> {
    let command = json!({"type": "set_session_name", "name": title});
    connection.send(&relay::request(session, "title", command))?;
    let reply = receive(connection, deadline, |msg| {
        msg["session"] == session
            && (msg["type"] == "response" && msg["id"] == "title"
                || msg["type"] == "event" && is_question(&msg["record"]))
    })?;
    ensure!(reply["type"] == "response", QUESTION);
    let record = &reply["record"];
    ensure!(
        record["success"] == true,
        "{}",
        record["error"]
            .as_str()
            .unwrap_or("could not set the title")
    );
    Ok(())
}

// Lists and agent events may arrive between replies. They must not extend
// the deadline, and a question is for the user, never for this command.
fn receive(
    connection: &Connection,
    deadline: Instant,
    matches: impl Fn(&Value) -> bool,
) -> Result<Value> {
    loop {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .context("server timed out")?;
        let msg = plain::first_message(connection, remaining)
            .context("server disconnected or timed out")?;
        match msg["type"].as_str() {
            Some("error") => bail!("{}", msg["message"].as_str().unwrap_or("request refused")),
            Some("detached") => bail!("{}", msg["reason"].as_str().unwrap_or("session ended")),
            _ if matches(&msg) => return Ok(msg),
            _ => {}
        }
    }
}
