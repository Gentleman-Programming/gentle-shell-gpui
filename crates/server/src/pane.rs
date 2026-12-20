//! `gentle-shell-server pane …`, which `gentle-pane` (written by the server
//! in its state folder's `bin`, first on each agent's PATH) runs: the
//! session's agent asks the server on this machine for the panes of the tab
//! that shows its session ([`pi_rpc::remote::pane`]): split it, list, read,
//! wait for, type into or close them. It proves which session it is with
//! the id and token the server gave its agent (`GENTLE_SHELL_SESSION`,
//! `GENTLE_SHELL_PANE_TOKEN`).
//!
//! What it prints on success: `split`, one line ending in the new pane's
//! id (`Opened a terminal pane (right) in /w/app: p7`); `list`, a table
//! (`ID  KIND  MACHINE  FOLDER`, `*` after the agent's own id) or, with
//! `--json`, the app's `panes` array on one line; `read`, the text exactly
//! as the app sent it; `wait`, `run`, `keys` and `close`, nothing.

use std::io::{ErrorKind, Write as _};
use std::process::ExitCode;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use pi_rpc::remote::pane::{self, PaneOp, Parsed};
use pi_rpc::remote::relay;
use serde_json::Value;

use crate::paths::Paths;

const NOT_RUNNING: &str = "gentle-shell-server is not running on this machine";

/// What the server tells every agent it starts about `gentle-pane`
/// (appended to its system prompt), wherever the app showing it runs.
pub const GUIDANCE: &str = "\
- Panes beside the conversation (`gentle-pane`): you can open, read, type into and close the panes \
of the tab that shows this conversation, on your own machine, without moving the user's focus. \
When the user asks you to open a terminal, a shell or another agent, or to run something (a dev \
server, tests) beside or below this conversation, run `gentle-pane split --terminal` (or `--agent`) \
yourself; the user doesn't have to name the command. Add `--right` or `--down` only when the user \
says where (otherwise the app picks), `--cwd <dir>` only when they name another folder (it opens in \
your current folder), and `-- <command>` to run a command in the new terminal (`-- 'npm run dev'`); \
on Windows, pass the whole command as one line (`-- \"npm run dev\"`), as with `run`. \
It prints one line ending in the new pane's id (like `p7`). When it says `in a tab of its own`, \
that pane is outside your tab, so its id can't be used with read, run, keys or close.
  - `gentle-pane list` shows the tab's panes (id, kind, machine, folder; `*` marks yours); use it \
to find ids. Pane ids come from `list` and `split` and expire: when one is `no longer valid`, run \
`gentle-pane list` again.
  - `gentle-pane read <pane> [--lines N]` prints a terminal's last lines (default 50): use it to see \
what a command printed.
  - `gentle-pane wait <pane> <text> [--timeout <s>]` returns once the terminal shows the text \
(default 30 s, at most 300; exits 1 if it doesn't): use it to wait for a server to come up.
  - `gentle-pane run <pane> -- <command>` types a command and Enter into an existing terminal; \
`gentle-pane keys <pane> ctrl-c` stops what runs there (keys: enter, tab, esc, backspace, up, down, \
left, right, ctrl-<letter>; `--text <text>` types text).
  - `gentle-pane close <pane>` closes a pane. Never close your own pane (the one `list` marks with \
`*`).
  It acts only within your own tab. `read`, `wait`, `run`, `keys` and `close` reach the panes of \
your tab on your own machine; a pane that `list` shows on another machine is refused unless the \
person turns on Configuration → Remote access → Agents reach other machines' panes, so tell the \
person instead of retrying. It exits 1 with the reason (for example, no Gentle Shell Desktop \
is showing this session, or no such pane) and 2 for a usage mistake. Run `gentle-pane --help` when \
unsure.
";

/// Run `pane` with the words after it: 0 once the app did it, 2 for a
/// usage mistake, 1 for anything else, with why on stderr.
pub fn main(args: &[String]) -> ExitCode {
    let (op, json) = match pane::parse(args) {
        Ok(Parsed::Help) => {
            println!("{}", pane::HELP);
            return ExitCode::SUCCESS;
        }
        Ok(Parsed::Op { op, json }) => (op, json),
        Err(message) => {
            eprintln!("Error: {message}");
            return ExitCode::from(2);
        }
    };
    match run(op, json) {
        Ok(output) => {
            let mut stdout = std::io::stdout().lock();
            // A closed stdout loses only what it would have shown.
            let _ = stdout.write_all(output.as_bytes());
            let _ = stdout.flush();
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("Error: {message}");
            ExitCode::FAILURE
        }
    }
}

/// Ask the server to do `op` on this session's tab; what to print (`json`:
/// a list as JSON), or why it wasn't done.
fn run(mut op: PaneOp, json: bool) -> Result<String, String> {
    let given = |name: &str| {
        std::env::var(name)
            .ok()
            .filter(|value| !value.is_empty())
            .ok_or_else(|| format!("not inside a Gentle Shell session ({name} is not set)"))
    };
    let session = given("GENTLE_SHELL_SESSION")?;
    let token = given("GENTLE_SHELL_PANE_TOKEN")?;
    if let PaneOp::Split(split) = &mut op {
        let here =
            std::env::current_dir().map_err(|error| format!("no current folder: {error}"))?;
        let cwd = match split.cwd.take() {
            Some(dir) => here.join(dir),
            None => here,
        };
        if !cwd.is_dir() {
            return Err(format!("{} is not a folder", cwd.display()));
        }
        split.cwd = Some(dunce::canonicalize(&cwd).map_err(|error| format!("{error}"))?);
    }
    let ok = ask(&session, &token, &op)?;
    output(&op, json, &ok)
}

/// What to print for `op` done, given the app's `ok`, or why it failed: a
/// `wait` whose text wasn't found, or an `ok` that isn't what the op answers.
fn output(op: &PaneOp, json: bool, ok: &Value) -> Result<String, String> {
    if let PaneOp::Wait {
        pane,
        text,
        timeout_secs,
    } = op
        && ok["found"] != true
    {
        return Err(format!(
            "{text} didn't appear in {pane} within {timeout_secs} seconds"
        ));
    }
    printed(op, json, ok).ok_or_else(|| format!("the app answered {ok}"))
}

/// What to print for `op` done, given the app's `ok`; `None` when it
/// isn't what the op answers.
fn printed(op: &PaneOp, json: bool, ok: &Value) -> Option<String> {
    Some(match op {
        PaneOp::Split(split) => {
            let id = ok["pane"].as_str().filter(|id| pane::is_pane_id(id))?;
            let direction = serde_json::from_value(ok["direction"].clone()).ok()?;
            let cwd = split.cwd.as_deref()?;
            format!("{}\n", pane::success_line(split, direction, cwd, id))
        }
        PaneOp::List if json => format!("{}\n", Value::Array(ok["panes"].as_array()?.clone())),
        PaneOp::List => list_table(ok["panes"].as_array()?)?,
        PaneOp::Read { .. } => ok["text"].as_str()?.to_string(),
        PaneOp::Wait { .. } | PaneOp::Run { .. } | PaneOp::Keys { .. } | PaneOp::Close { .. } => {
            String::new()
        }
    })
}

/// The tab's panes as a table, `*` after the asking agent's own id; `None`
/// when one lacks a field.
fn list_table(panes: &[Value]) -> Option<String> {
    let mut rows = vec![["ID", "KIND", "MACHINE", "FOLDER"].map(String::from)];
    for pane in panes {
        let text = |field: &str| pane[field].as_str().map(str::to_string);
        let marker = if pane["self"].as_bool()? { "*" } else { "" };
        rows.push([
            format!("{}{marker}", text("id")?),
            text("kind")?,
            text("machine")?,
            text("cwd")?,
        ]);
    }
    let mut widths = [0; 4];
    for row in &rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell.chars().count());
        }
    }
    let mut table = String::new();
    for row in &rows {
        let [id, kind, machine, folder] = row;
        let [w0, w1, w2, _] = widths;
        table.push_str(&format!("{id:w0$}  {kind:w1$}  {machine:w2$}  {folder}\n"));
    }
    Some(table)
}

/// Ask the server to do `op` for `session` (proved with `token`); the
/// app's `ok`, or why not.
fn ask(session: &str, token: &str, op: &PaneOp) -> Result<Value, String> {
    let paths = Paths::resolve().map_err(|error| format!("{error:#}"))?;
    let socket = crate::local::connect(&paths).map_err(|error| connect_failed(&error))?;
    let connection = crate::service::join(socket).map_err(|_| NOT_RUNNING)?;
    connection
        .send(&relay::pane("cli", session, token, op))
        .map_err(|_| NOT_RUNNING)?;
    // The server's own deadline, and a margin for it to say so.
    let waits = relay::pane_wait(op);
    let until = Instant::now() + waits + Duration::from_secs(5);
    let timed_out = format!("the app didn't answer within {} seconds", waits.as_secs());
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
            Some("pane_done") => return Ok(message["ok"].clone()),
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
    use serde_json::json;
    use std::io::{Error, ErrorKind};

    /// `list` lines the panes up under their headers, `*` after the
    /// agent's own id; `--json` prints the app's array as it sent it.
    #[test]
    fn list_prints_a_table_or_the_json() {
        let ok = json!({"panes": [
            {"id": "p1", "kind": "agent", "machine": "this computer", "cwd": "/w/app", "self": true},
            {"id": "p12", "kind": "terminal", "machine": "marsmini", "cwd": "/w", "self": false},
        ]});
        assert_eq!(
            output(&PaneOp::List, false, &ok).unwrap(),
            "ID   KIND      MACHINE        FOLDER\n\
             p1*  agent     this computer  /w/app\n\
             p12  terminal  marsmini       /w\n"
        );
        assert_eq!(
            output(&PaneOp::List, true, &ok).unwrap(),
            format!("{}\n", ok["panes"])
        );
        let missing = json!({"panes": [{"id": "p1", "kind": "agent", "cwd": "/w", "self": true}]});
        assert_eq!(
            output(&PaneOp::List, false, &missing),
            Err(format!("the app answered {missing}"))
        );
        assert_eq!(
            output(&PaneOp::List, true, &json!({})),
            Err("the app answered {}".into())
        );
    }

    /// `read` prints the text exactly; the ops that only act print nothing.
    #[test]
    fn read_prints_the_text_and_the_others_nothing() {
        let read = PaneOp::Read {
            pane: "p3".into(),
            lines: 50,
        };
        assert_eq!(
            output(&read, false, &json!({"text": "a\n  b"})).unwrap(),
            "a\n  b"
        );
        assert_eq!(
            output(&read, false, &json!({})),
            Err("the app answered {}".into())
        );
        assert_eq!(
            output(&PaneOp::Close { pane: "p3".into() }, false, &json!({})).unwrap(),
            ""
        );
    }

    /// `wait` succeeds, printing nothing, only when the app found the
    /// text; any other answer says it didn't appear.
    #[test]
    fn wait_succeeds_only_when_the_text_was_found() {
        let wait = PaneOp::Wait {
            pane: "p2".into(),
            text: "ready".into(),
            timeout_secs: 30,
        };
        assert_eq!(output(&wait, false, &json!({"found": true})).unwrap(), "");
        for ok in [json!({"found": false}), json!({}), json!({"found": "yes"})] {
            assert_eq!(
                output(&wait, false, &ok),
                Err("ready didn't appear in p2 within 30 seconds".into()),
                "{ok}"
            );
        }
    }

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
