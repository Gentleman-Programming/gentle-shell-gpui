//! `gentle-shell-server secret --json -`: `gentle-secret` for the agents
//! this server starts, on a machine where no app runs. Every agent finds it
//! on its PATH as `gentle-secret`, a shim in `<state>/bin` ([`install_shim`],
//! put last on the agent's PATH by [`add_to_path`], so a `gentle-secret`
//! the app gave the agent with its toolchain comes first and is the one
//! run). It speaks the app's `--secret` contract: the request (JSON, never
//! a secret) on stdin, the answer printed once on stdout as one line,
//! `{"ok": …}` with exit 0 (a cancel or a rejection too) or
//! `{"error":{"kind","message"}}` with exit 1: `bad_request`, `no_app`,
//! `no_session`, `busy`, `closed`, `timeout`.
//!
//! The request goes to the server that started the agent, presenting the
//! token it gave it (`GENTLE_SHELL_SERVER_SECRET`, `<session>:<token>`) at
//! the endpoint it named (`GENTLE_SHELL_SERVER_ENDPOINT`), as the app's
//! command does under a served agent: the server shows it to the owner's
//! clients attached to that session taking secrets (the app, the phone, a
//! paired device, the owner over the tailnet) and sends back the first
//! answer; until one attaches it waits, and so does this command, telling
//! the server every [`KEEPALIVE`] it is still there. The request is checked
//! only as far as this crate can without the app's rules (a JSON object
//! with an `op`, at most [`wire::SECRET_LIMIT`] bytes): the client that
//! shows it checks the rest. The answer is read into a buffer of ours,
//! wiped once parsed and printed, and never logged.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use pi_rpc::remote::local::{LocalStream, connect_endpoint};
use pi_rpc::remote::relay as wire;
use serde_json::{Value, json};

const USAGE: &str = "usage: gentle-secret --json - (the request, JSON, on stdin)";

/// The id this command asks under: its connection is its own.
const ID: &str = "1";

/// How often the command tells its server it is still there while the
/// user takes their time: the server closes a connection silent for 45 s.
const KEEPALIVE: Duration = Duration::from_secs(15);

/// How long `capabilities` (answered without the user) and the server's
/// `hello` may take.
const QUICK: Duration = Duration::from_secs(10);

/// What `gentle-secret`'s `capabilities` answers, from the server at once
/// whoever shows the session: what the desktop dialog answers
/// (`gentle_core::secret::capabilities`, which this crate can't depend on).
pub(crate) fn capabilities() -> Value {
    json!({"ok": {"version": 1, "ops": ["ask", "confirm"], "toggles": true}})
}

/// The shim's file name.
pub const SHIM: &str = if cfg!(windows) {
    "gentle-secret.cmd"
} else {
    "gentle-secret"
};

/// The server that started this command's agent, and what it gave it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Server {
    endpoint: PathBuf,
    session: String,
    token: String,
}

/// `gentle-shell-server secret <args>`: the exit code, 1 for an error.
pub fn run(args: &[String]) -> u8 {
    let server = server(
        std::env::var_os(wire::SERVER_SECRET_ENV),
        std::env::var_os(wire::SERVER_ENDPOINT_ENV),
    );
    run_with(
        args,
        std::io::stdin().lock(),
        &mut std::io::stdout().lock(),
        |request| ask(&server?, request),
    )
}

/// [`run`] with its stdin, stdout and the server (`ask`: the checked
/// request to its answer, or the `{"error"}` to print) passed in.
fn run_with(
    args: &[String],
    stdin: impl Read,
    out: &mut impl Write,
    ask: impl FnOnce(&Value) -> Result<Value, Value>,
) -> u8 {
    let mut answer = request(args, stdin)
        .and_then(|request| ask(&request))
        .unwrap_or_else(|e| e);
    let failed = answer.get("error").is_some();
    let line = answer_line(&answer);
    let _ = out.write_all(&line).and_then(|()| out.flush());
    if let Some(Value::String(value)) = answer.pointer_mut("/ok/value") {
        wipe_bytes(std::mem::take(value).into_bytes());
    }
    wipe_bytes(line);
    u8::from(failed)
}

fn error(kind: &str, message: impl Into<String>) -> Value {
    json!({"error": {"kind": kind, "message": message.into()}})
}

/// The request on stdin, as `args` say it is (`--json -`, nothing else): a
/// JSON object with an `op`, at most [`wire::SECRET_LIMIT`] bytes; else the
/// `bad_request` to print.
fn request(args: &[String], stdin: impl Read) -> Result<Value, Value> {
    let bad = |why: String| error("bad_request", why);
    if !matches!(args, [flag, dash] if flag == "--json" && dash == "-") {
        return Err(bad(USAGE.into()));
    }
    let mut text = Vec::new();
    let read = stdin
        .take(wire::SECRET_LIMIT as u64 + 1)
        .read_to_end(&mut text);
    let parsed = match read {
        Err(e) => Err(bad(format!("can't read stdin: {e}"))),
        Ok(_) if text.len() > wire::SECRET_LIMIT => Err(bad(format!(
            "the request is longer than {} bytes",
            wire::SECRET_LIMIT
        ))),
        Ok(_) => serde_json::from_slice::<Value>(&text).map_err(|e| bad(e.to_string())),
    };
    wipe_bytes(text);
    let request = parsed?;
    if !request.is_object() || !request["op"].is_string() {
        return Err(bad(
            "the request must be a JSON object with an \"op\"".into()
        ));
    }
    Ok(request)
}

/// The server to ask, from `GENTLE_SHELL_SERVER_SECRET` (`secret`) and
/// `GENTLE_SHELL_SERVER_ENDPOINT` (`endpoint`); the `no_app` to print when
/// they don't name one: the command runs under no agent a server started.
fn server(secret: Option<OsString>, endpoint: Option<OsString>) -> Result<Server, Value> {
    let unnamed = || {
        error(
            "no_app",
            format!(
                "gentle-secret works only under an agent a gentle-shell-server or the Gentle \
                 Shell app started: {} and {} don't name its server",
                wire::SERVER_SECRET_ENV,
                wire::SERVER_ENDPOINT_ENV
            ),
        )
    };
    let secret = secret.filter(|secret| !secret.is_empty());
    let endpoint = endpoint.filter(|endpoint| !endpoint.is_empty());
    let (Some(secret), Some(endpoint)) = (secret, endpoint) else {
        return Err(unnamed());
    };
    let (session, token) = secret
        .to_str()
        .and_then(wire::server_secret)
        .ok_or_else(unnamed)?;
    Ok(Server {
        endpoint: endpoint.into(),
        session: session.to_string(),
        token: token.to_string(),
    })
}

/// Ask `at` for `request` (already checked) and wait for its answer: as
/// long as the user takes for anything but `capabilities`. A failure is
/// the `{"error"}` to print: `no_app` when the server can't be reached,
/// the server's `kind` when it refuses the request ([`wait`]), `closed`
/// when it closes before answering, `timeout` when `capabilities` takes
/// too long. An answer the server makes itself (the agent that asked
/// stopped or restarted first: `closed`; too many waiting: `busy`) is an
/// `{"error"}` answer too.
fn ask(at: &Server, request: &Value) -> Result<Value, Value> {
    let mut stream = connect_endpoint(&at.endpoint).map_err(|e| {
        error(
            "no_app",
            format!("this agent's gentle-shell-server isn't running: {e}"),
        )
    })?;
    let unreached = |e: std::io::Error| error("no_app", format!("the server didn't answer: {e}"));
    let _ = stream.set_read_timeout(Some(QUICK));
    send(&mut stream, &pi_rpc::remote::plain::hello()).map_err(unreached)?;
    let mut line = Vec::with_capacity(4096);
    let hello = next_message(&mut stream, &mut line).map_err(unreached)?;
    if hello["type"] != "hello" || hello["version"] != pi_rpc::remote::PROTOCOL_VERSION {
        return Err(error("no_app", format!("the server refused: {hello}")));
    }
    let asked = wire::secret_ask(&at.session, &at.token, ID, request);
    send(&mut stream, &asked).map_err(unreached)?;
    // Only `capabilities` answers without the user.
    let quick = request["op"] == "capabilities";
    let _ = stream.set_read_timeout(quick.then_some(QUICK));
    let alive = keep_alive(&stream);
    let answer = wait(&mut stream, &mut line);
    alive.store(false, Ordering::SeqCst);
    wipe_bytes(line);
    answer
}

/// The server's answer to this command's request: its `secret_answer`, or
/// why there is none. A refusal (`error`) prints the `kind` the server
/// gives it, `no_session` when it gives none fit to print.
fn wait(stream: &mut LocalStream, line: &mut Vec<u8>) -> Result<Value, Value> {
    loop {
        let mut message = match next_message(stream, line) {
            Ok(message) => message,
            Err(e) if timed_out(e.kind()) => {
                return Err(error("timeout", "the server didn't answer in time"));
            }
            Err(_) => {
                return Err(error(
                    "closed",
                    "the server closed before the user answered",
                ));
            }
        };
        if message["id"] != ID {
            continue;
        }
        match message["type"].as_str() {
            Some("secret_answer") if message["answer"].is_object() => {
                return Ok(message["answer"].take());
            }
            Some("error") => {
                let why = message["message"].as_str().unwrap_or("the server refused");
                return Err(error(refusal_kind(&message), why));
            }
            _ => {}
        }
    }
}

/// The kind a server's `error` gives (`relay::error_with_kind`): a short
/// lower-case word, else `no_session`, what an older server's refusals
/// meant.
fn refusal_kind(error: &Value) -> &str {
    error["kind"]
        .as_str()
        .filter(|kind| {
            (1..=32).contains(&kind.len())
                && kind.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
        })
        .unwrap_or("no_session")
}

/// The next message on `stream`, keepalives skipped, read into `line`
/// (wiped before each read); an error once the stream ends or fails.
fn next_message(stream: &mut LocalStream, line: &mut Vec<u8>) -> std::io::Result<Value> {
    loop {
        let read = read_line_wiped(stream, line)?;
        if read == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        if let Ok(message) = serde_json::from_slice(line) {
            return Ok(message);
        }
    }
}

/// Read one line (up to and including `\n`, or to the end) into `line`,
/// wiped and emptied first; the bytes read, 0 at the end. Byte by byte, so
/// no reader buffer keeps part of an answer; when `line` must grow, the
/// buffer it leaves is zeroed.
fn read_line_wiped(reader: &mut impl Read, line: &mut Vec<u8>) -> std::io::Result<usize> {
    line.fill(0);
    line.clear();
    let mut byte = [0u8; 1];
    let read = loop {
        match reader.read(&mut byte) {
            Ok(0) => break Ok(line.len()),
            Ok(_) => {
                if line.len() == line.capacity() {
                    let mut bigger = Vec::with_capacity((line.capacity() * 2).max(256));
                    bigger.extend_from_slice(line);
                    wipe_bytes(std::mem::replace(line, bigger));
                }
                line.push(byte[0]);
                if byte[0] == b'\n' {
                    break Ok(line.len());
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => break Err(e),
        }
    };
    byte[0] = 0;
    std::hint::black_box(&mut byte);
    read
}

/// Overwrite `bytes` before their memory is freed (best effort).
pub(crate) fn wipe_bytes(mut bytes: Vec<u8>) {
    bytes.fill(0);
    std::hint::black_box(&mut bytes);
}

/// `answer` as one JSON line, serialized into a buffer reserved up front
/// for the longest form it could take, so writing it never reallocates and
/// leaves a copy of a value behind.
fn answer_line(answer: &Value) -> Vec<u8> {
    fn longest(value: &Value) -> usize {
        // Each byte of a string escapes to at most six (`\u001f`).
        let quoted = |text: &str| text.len() * 6 + 2;
        match value {
            Value::Null | Value::Bool(_) => 5,
            Value::Number(_) => 32,
            Value::String(text) => quoted(text),
            Value::Array(items) => 2 + items.iter().map(|v| longest(v) + 1).sum::<usize>(),
            Value::Object(map) => {
                2 + map
                    .iter()
                    .map(|(k, v)| quoted(k) + 1 + longest(v) + 1)
                    .sum::<usize>()
            }
        }
    }
    let mut line = Vec::with_capacity(longest(answer) + 1);
    // Writing a `Value` into a `Vec` can't fail.
    let _ = serde_json::to_writer(&mut line, answer);
    line.push(b'\n');
    line
}

fn send(stream: &mut LocalStream, message: &Value) -> std::io::Result<()> {
    let mut bytes = serde_json::to_vec(message)?;
    bytes.push(b'\n');
    stream.write_all(&bytes)
}

/// Send an empty line every [`KEEPALIVE`] on a copy of `stream` until the
/// flag returned is cleared or a write fails.
fn keep_alive(stream: &LocalStream) -> Arc<AtomicBool> {
    let alive = Arc::new(AtomicBool::new(true));
    if let Ok(mut copy) = stream.try_clone() {
        let flag = alive.clone();
        let _ = std::thread::Builder::new()
            .name("secret-keepalive".into())
            .spawn(move || {
                let step = Duration::from_millis(250);
                let mut waited = Duration::ZERO;
                while flag.load(Ordering::SeqCst) {
                    std::thread::sleep(step);
                    waited += step;
                    if waited >= KEEPALIVE {
                        waited = Duration::ZERO;
                        if copy.write_all(b"\n").is_err() {
                            return;
                        }
                    }
                }
            });
    }
    alive
}

/// Whether a read failed because its timeout ran out (`WouldBlock` on Unix,
/// `TimedOut` on Windows).
fn timed_out(kind: std::io::ErrorKind) -> bool {
    matches!(
        kind,
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    )
}

/// Write the `gentle-secret` shim in `dir`, running `exe secret` with the
/// arguments it gets; left alone when it already says that. Where it is.
pub fn install_shim(dir: &Path, exe: &Path) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(SHIM);
    let body = shim(exe);
    if std::fs::read_to_string(&path).ok().as_deref() != Some(body.as_str()) {
        std::fs::write(&path, &body)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(path)
}

#[cfg(unix)]
fn shim(exe: &Path) -> String {
    let exe = exe.to_string_lossy().replace('\'', "'\\''");
    format!("#!/bin/sh\nexec '{exe}' secret \"$@\"\n")
}

#[cfg(windows)]
fn shim(exe: &Path) -> String {
    // `%` would be expanded by cmd.exe; the exe path is the only place it
    // can appear here.
    let exe = exe.to_string_lossy().replace('%', "%%");
    format!("@echo off\r\n\"{exe}\" secret %*\r\n")
}

/// Put `dir` last on the PATH an agent gets in `env`, so a `gentle-secret`
/// earlier on it (the app's) is the one run; once only. That PATH is the
/// last one set there: the spawner always sets one (`pi_rpc`'s launch
/// spec carries the login shell's PATH merged ahead of this process's, the
/// app's toolchain first), and `dir` is only appended to it. With none set
/// the agent would inherit this process's, so that one is extended:
/// nothing the agent would have found is lost either way.
pub fn add_to_path(env: &mut Vec<(String, OsString)>, dir: &Path) {
    let is_path = |key: &str| {
        if cfg!(windows) {
            key.eq_ignore_ascii_case("PATH")
        } else {
            key == "PATH"
        }
    };
    let index = env.iter().rposition(|(key, _)| is_path(key));
    let current = match index {
        Some(index) => env[index].1.clone(),
        None => std::env::var_os("PATH").unwrap_or_default(),
    };
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&current)
        .filter(|entry| !entry.as_os_str().is_empty())
        .collect();
    if dirs.iter().any(|entry| entry == dir) {
        return;
    }
    dirs.push(dir.to_path_buf());
    let Ok(joined) = std::env::join_paths(dirs) else {
        return;
    };
    match index {
        Some(index) => env[index].1 = joined,
        None => env.push(("PATH".into(), joined)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    /// Run with `args` and `stdin`, the server answering `server`: the exit
    /// code, the printed line, and the request the server got.
    fn run(
        list: &[&str],
        stdin: &str,
        server: Result<Value, Value>,
    ) -> (u8, String, Option<Value>) {
        let mut out = Vec::new();
        let mut asked = None;
        let code = run_with(&args(list), stdin.as_bytes(), &mut out, |request| {
            asked = Some(request.clone());
            server
        });
        (code, String::from_utf8(out).unwrap(), asked)
    }

    const ASK: &str = r#"{"op":"ask","title":"Secret requested"}"#;

    /// An answer is printed once as one line, exit 0 whether a value, a
    /// cancel or a rejection; an error, the server's or ours, exit 1.
    #[test]
    fn answers_exit_zero_and_errors_exit_one() {
        for (server, code) in [
            (Ok(json!({"ok": {"value": "canary", "toggle": true}})), 0),
            (Ok(json!({"ok": {"cancelled": true}})), 0),
            (Ok(json!({"ok": {"approved": false}})), 0),
            (Ok(error("closed", "the agent stopped")), 1),
            (Err(error("no_session", "refused")), 1),
        ] {
            let expected = format!("{}\n", server.clone().unwrap_or_else(|e| e));
            let (exit, printed, asked) = run(&["--json", "-"], ASK, server);
            assert_eq!((exit, printed), (code, expected));
            assert_eq!(asked, Some(serde_json::from_str::<Value>(ASK).unwrap()));
        }
    }

    /// Only `--json -` with a JSON object that has an `op`, within the
    /// limit, reaches the server; anything else is `bad_request`.
    #[test]
    fn only_an_object_with_an_op_on_stdin_reaches_the_server() {
        let long = format!(r#"{{"op":"ask","t":"{}"}}"#, "x".repeat(wire::SECRET_LIMIT));
        for (list, stdin) in [
            (&[][..], ASK),
            (&["--json"][..], ASK),
            (&["--json", ASK][..], ""),
            (&["--json", "-", "-"][..], ASK),
            (&["-", "--json"][..], ASK),
            (&["--json", "-"][..], ""),
            (&["--json", "-"][..], "nope"),
            (&["--json", "-"][..], "\"ask\""),
            (&["--json", "-"][..], r#"{"op":null}"#),
            (&["--json", "-"][..], r#"{"title":"x"}"#),
            (&["--json", "-"][..], long.as_str()),
        ] {
            let (exit, printed, asked) = run(list, stdin, Ok(json!({"ok": {}})));
            assert_eq!(exit, 1, "{list:?}");
            assert!(asked.is_none(), "{list:?} reached the server");
            let printed: Value = serde_json::from_str(&printed).unwrap();
            assert_eq!(printed["error"]["kind"], "bad_request", "{list:?}");
        }
        let (_, printed, _) = run(&[], ASK, Ok(json!({"ok": {}})));
        assert_eq!(
            serde_json::from_str::<Value>(&printed).unwrap(),
            error("bad_request", USAGE)
        );
        // Opaque past its `op`: what the app checks isn't checked here.
        let odd = r#"{"op":"eval","rows":[1]}"#;
        let (exit, _, asked) = run(&["--json", "-"], odd, Ok(json!({"ok": {}})));
        assert_eq!((exit, asked), (0, Some(serde_json::from_str(odd).unwrap())));
    }

    /// A refusal from the server prints the kind it gives; one it doesn't
    /// give, or one unfit to print, is `no_session`, as older servers meant.
    #[cfg(unix)]
    #[test]
    fn a_refusal_prints_the_servers_kind() {
        for (refused, kind) in [
            (
                json!({"type": "error", "id": ID, "kind": "busy", "message": "m"}),
                "busy",
            ),
            (
                json!({"type": "error", "id": ID, "kind": "bad_request", "message": "m"}),
                "bad_request",
            ),
            (
                json!({"type": "error", "id": ID, "message": "m"}),
                "no_session",
            ),
            (
                json!({"type": "error", "id": ID, "kind": 7, "message": "m"}),
                "no_session",
            ),
            (
                json!({"type": "error", "id": ID, "kind": "", "message": "m"}),
                "no_session",
            ),
            (
                json!({"type": "error", "id": ID, "kind": "Evil\u{202e}", "message": "m"}),
                "no_session",
            ),
        ] {
            let (mut ours, mut theirs) = std::os::unix::net::UnixStream::pair().unwrap();
            // Another request's refusal first: not this command's.
            let other = json!({"type": "error", "id": "9", "kind": "closed", "message": "x"});
            for message in [&other, &refused] {
                theirs.write_all(format!("{message}\n").as_bytes()).unwrap();
            }
            let printed = wait(&mut ours, &mut Vec::new()).unwrap_err();
            assert_eq!(printed, error(kind, "m"), "{refused}");
        }
    }

    /// The server's variables name it, or the command says `no_app`.
    #[test]
    fn the_servers_variables_name_it_or_it_is_no_app() {
        assert_eq!(
            server(Some("s1:t0k".into()), Some("/run/server.sock".into())),
            Ok(Server {
                endpoint: "/run/server.sock".into(),
                session: "s1".into(),
                token: "t0k".into(),
            })
        );
        for (secret, endpoint) in [
            (None, Some("/e")),
            (Some(""), Some("/e")),
            (Some("s1"), Some("/e")),
            (Some(":t0k"), Some("/e")),
            (Some("s1:t0k"), None),
            (Some("s1:t0k"), Some("")),
        ] {
            let named = server(secret.map(Into::into), endpoint.map(Into::into));
            let refused = named.expect_err(&format!("{secret:?} {endpoint:?}"));
            assert_eq!(refused["error"]["kind"], "no_app");
        }
    }

    /// The shim runs this program's `secret` with the arguments it gets,
    /// quoted for its shell, and is rewritten only when it says otherwise.
    #[test]
    fn the_shim_runs_this_programs_secret() {
        let dir = std::env::temp_dir().join(format!("gss-shim-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let exe = Path::new(if cfg!(windows) {
            "C:\\it's 100%\\gentle-shell-server.exe"
        } else {
            "/opt/it's/gentle-shell-server"
        });
        let path = install_shim(&dir.join("bin"), exe).unwrap();
        assert_eq!(path, dir.join("bin").join(SHIM));
        let body = std::fs::read_to_string(&path).unwrap();
        if cfg!(windows) {
            assert_eq!(
                body,
                "@echo off\r\n\"C:\\it's 100%%\\gentle-shell-server.exe\" secret %*\r\n"
            );
        } else {
            assert_eq!(
                body,
                "#!/bin/sh\nexec '/opt/it'\\''s/gentle-shell-server' secret \"$@\"\n"
            );
        }
        install_shim(&dir.join("bin"), exe).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The shims' folder goes last on the agent's PATH, once, after what a
    /// launch put first; with no PATH set for it, after this process's.
    #[test]
    fn the_shims_go_last_on_the_agents_path() {
        let shims = std::env::temp_dir().join("state").join("bin");
        let app = std::env::temp_dir().join("app").join("bin");
        let usr = std::env::temp_dir().join("usr");
        let set = std::env::join_paths([&app, &usr]).unwrap();
        let mut env = vec![
            ("GENTLE_SHELL_INTERACTIVE_HOST".to_string(), "1".into()),
            ("PATH".to_string(), set),
        ];
        add_to_path(&mut env, &shims);
        add_to_path(&mut env, &shims);
        let path: Vec<PathBuf> = std::env::split_paths(&env[1].1).collect();
        assert_eq!(path, [app, usr, shims.clone()]);
        assert_eq!(env.len(), 2);

        // With none set, the PATH the agent would inherit, all of it, then
        // the shims.
        let mut bare = Vec::new();
        add_to_path(&mut bare, &shims);
        let (key, path) = &bare[0];
        assert_eq!(key, "PATH");
        let mut inherited: Vec<PathBuf> =
            std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
                .filter(|dir| !dir.as_os_str().is_empty())
                .collect();
        if !inherited.contains(&shims) {
            inherited.push(shims.clone());
        }
        assert_eq!(std::env::split_paths(path).collect::<Vec<_>>(), inherited);
    }
}
