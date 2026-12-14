//! `gentle-secret` under an agent this machine's `gentle-shell-server`
//! started: the request goes to that server, presenting the token it gave
//! the agent (`GENTLE_SHELL_SERVER_SECRET`, `<session>:<token>`), at the
//! endpoint it named (`GENTLE_SHELL_SERVER_ENDPOINT`). The server hands it
//! to the apps showing that session and sends back the first answer. A
//! client that can't show it (`{"error"}`, say `busy`) declines: the others
//! still showing it keep it, and when the last one declines the server
//! offers it again to the session's other clients still there taking
//! secrets, or, with none, sends that client's error back as the answer
//! (unless the clients that showed it had left: then it goes on waiting).
//! With none showing it right now, the request waits for one (the session
//! reads `waiting`, so the phone is notified), and so does this command: it
//! has no "nobody to ask" shortcut and no time limit of its own besides
//! `capabilities`, which the server answers at once. The answer line is
//! read into a buffer of ours, wiped once parsed.

use std::ffi::OsString;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gentle_core::secret::{error, read_line_wiped, wipe_bytes};
use pi_rpc::remote::local::{LocalStream, connect_endpoint};
use pi_rpc::remote::relay as wire;
use serde_json::Value;

use crate::platform::instance;

/// The id this command asks under: its connection is its own.
const ID: &str = "1";

/// How often the command tells its server it is still there while the
/// user takes their time: the server closes a connection silent for 45 s.
const KEEPALIVE: Duration = Duration::from_secs(15);

/// How long `capabilities` (answered without the user) and the server's
/// `hello` may take.
const QUICK: Duration = Duration::from_secs(10);

/// The server that started this command's agent, and what it gave it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    pub endpoint: PathBuf,
    pub session: String,
    pub token: String,
}

/// Where a command's request goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    /// The app the agent belongs to, over the instance record (no server
    /// started the agent).
    Instance,
    /// The `gentle-shell-server` that started the agent.
    Server(Server),
    /// A server started the agent but its variables can't be read: this
    /// `{"error"}` is printed, and the command never falls back to the app.
    Refused(Value),
}

impl Route {
    /// The route this process's environment names.
    pub fn from_env() -> Self {
        Self::from_vars(
            std::env::var_os(wire::SERVER_SECRET_ENV),
            std::env::var_os(wire::SERVER_ENDPOINT_ENV),
        )
    }

    /// The route `GENTLE_SHELL_SERVER_SECRET` (`secret`) and
    /// `GENTLE_SHELL_SERVER_ENDPOINT` (`endpoint`) name: the app's own
    /// without the first (or with it empty, as a terminal's shell gets it).
    pub fn from_vars(secret: Option<OsString>, endpoint: Option<OsString>) -> Self {
        let Some(secret) = secret.filter(|secret| !secret.is_empty()) else {
            return Route::Instance;
        };
        let secret = secret.to_str().and_then(wire::server_secret);
        let endpoint = endpoint.filter(|endpoint| !endpoint.is_empty());
        match (secret, endpoint) {
            (Some((session, token)), Some(endpoint)) => Route::Server(Server {
                endpoint: endpoint.into(),
                session: session.to_string(),
                token: token.to_string(),
            }),
            _ => Route::Refused(error(
                "no_app",
                format!(
                    "{} and {} don't name this agent's gentle-shell-server",
                    wire::SERVER_SECRET_ENV,
                    wire::SERVER_ENDPOINT_ENV
                ),
            )),
        }
    }

    /// Ask for `request` (already checked) this way: the answer to print,
    /// or the `{"error"}` to print instead.
    pub fn ask(&self, request: &Value) -> Result<Value, Value> {
        match self {
            Route::Instance => instance::secret(request),
            Route::Server(at) => ask(at, request),
            Route::Refused(refused) => Err(refused.clone()),
        }
    }
}

/// Ask `at` for `request` (already checked) and wait for its answer: as
/// long as the user takes for `ask` and `confirm`. `Ok` is what the user
/// answered (a value, a cancel, a confirm); every failure is the
/// `{"error"}` to print: `no_app` when the server can't be reached (or
/// this command couldn't keep its connection alive), the server's own
/// kind when it refuses the request (`no_session` when it names none),
/// `closed` when it closes before answering or ends the request itself
/// (the agent that asked stopped or restarted first), the last client's
/// own error when every client shown it declined and none had left (`busy`
/// from a lone tab already showing a dialog), `timeout` when `capabilities` takes too long.
pub fn ask(at: &Server, request: &Value) -> Result<Value, Value> {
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
    // Only `capabilities` answers without the user; anything else waits
    // on a connection kept alive, or isn't asked: the server would close a
    // silent one before the user answered.
    let quick = request["op"] == "capabilities";
    let alive = if quick {
        None
    } else {
        Some(keep_alive(stream.try_clone())?)
    };
    let asked = wire::secret_ask(&at.session, &at.token, ID, request);
    let answer = send(&mut stream, &asked).map_err(unreached).and_then(|()| {
        let _ = stream.set_read_timeout(quick.then_some(QUICK));
        wait(&mut stream, &mut line)
    });
    if let Some(alive) = alive {
        alive.store(false, Ordering::SeqCst);
    }
    wipe_bytes(line);
    answer
}

/// The server's answer to this command's request: its `secret_answer`, or
/// why there is none.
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
            // An `{"error"}` answer is an error, never the user's answer:
            // the server's own (the request ended unanswered) or the last
            // client's that declined it (a tab busy with another dialog).
            Some("secret_answer") if message["answer"].get("error").is_some() => {
                return Err(message["answer"].take());
            }
            Some("secret_answer") if message["answer"].is_object() => {
                return Ok(message["answer"].take());
            }
            Some("error") => {
                let why = message["message"].as_str().unwrap_or("the server refused");
                let kind = message["kind"]
                    .as_str()
                    .filter(|kind| !kind.is_empty())
                    .unwrap_or("no_session");
                return Err(error(kind, why));
            }
            _ => {}
        }
    }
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

fn send(stream: &mut LocalStream, message: &Value) -> std::io::Result<()> {
    let mut bytes = serde_json::to_vec(message)?;
    bytes.push(b'\n');
    stream.write_all(&bytes)
}

/// Send an empty line every [`KEEPALIVE`] on `copy` (a copy of the
/// connection's stream) until the flag returned is cleared or a write
/// fails. When it can't start (no copy, no thread), the `{"error"}` to
/// print: asking anyway could leave the user typing for a request the
/// server already dropped.
fn keep_alive(copy: std::io::Result<LocalStream>) -> Result<Arc<AtomicBool>, Value> {
    let unkept = |e: std::io::Error| {
        error(
            "no_app",
            format!("can't keep this command's connection to gentle-shell-server alive: {e}"),
        )
    };
    let mut copy = copy.map_err(unkept)?;
    let alive = Arc::new(AtomicBool::new(true));
    let flag = alive.clone();
    std::thread::Builder::new()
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
        })
        .map_err(unkept)?;
    Ok(alive)
}

/// Whether a read failed because its timeout ran out (`WouldBlock` on Unix,
/// `TimedOut` on Windows).
fn timed_out(kind: std::io::ErrorKind) -> bool {
    matches!(
        kind,
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    )
}

#[cfg(all(test, unix))]
mod tests {
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;

    use gentle_core::secret::{answered, error};
    use pi_rpc::remote::relay as wire;
    use serde_json::{Value, json};

    use super::{Server, ask, keep_alive};

    /// A folder for one test's endpoint, removed when it ends.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("gs-secret-srv-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn endpoint(&self) -> PathBuf {
            self.0.join("server.sock")
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A server at `endpoint` that greets one client, checks the request
    /// it presents, says some things that aren't its answer, then does
    /// `then` with the connection.
    fn serve(
        endpoint: &std::path::Path,
        then: impl FnOnce(&mut std::os::unix::net::UnixStream) + Send + 'static,
    ) -> std::thread::JoinHandle<Value> {
        let listener = UnixListener::bind(endpoint).unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(&line).unwrap()["type"],
                "hello"
            );
            writeln!(stream, "{}", json!({"type": "hello", "version": 1})).unwrap();
            line.clear();
            reader.read_line(&mut line).unwrap();
            let asked: Value = serde_json::from_str(&line).unwrap();
            // What every local client hears, and a keepalive.
            writeln!(stream, "{}", wire::sessions(&[])).unwrap();
            writeln!(stream).unwrap();
            then(&mut stream);
            asked
        })
    }

    const ASK: &str = r#"{"op":"ask","title":"Secret requested"}"#;

    fn request() -> Value {
        serde_json::from_str(ASK).unwrap()
    }

    fn at(folder: &Folder) -> Server {
        Server {
            endpoint: folder.endpoint(),
            session: "s1".into(),
            token: "t0k".into(),
        }
    }

    /// The request goes with the agent's session and token, and the answer
    /// is the server's `secret_answer` for it, whatever else it says first.
    #[test]
    fn the_answer_is_the_servers_for_this_request() {
        let folder = Folder::new("answer");
        let answer = answered("canary", true);
        let given = answer.clone();
        let server = serve(&folder.endpoint(), move |stream| {
            let other = wire::secret_answer("s1", "someone-else", &answered("no", false));
            writeln!(stream, "{other}").unwrap();
            writeln!(stream, "{}", wire::secret_answer("s1", "1", &given)).unwrap();
        });
        assert_eq!(ask(&at(&folder), &request()), Ok(answer));
        let asked = server.join().unwrap();
        assert_eq!(asked, wire::secret_ask("s1", "t0k", "1", &request()));
    }

    /// Every way the server can't deliver an answer is a JSON error:
    /// its own answer (the agent that asked stopped first), it refuses the
    /// token, it closes, or none runs at the endpoint.
    #[test]
    fn a_request_the_server_cant_deliver_is_an_error() {
        let folder = Folder::new("none");
        let failed = wire::secret_failed("s1", "1", "closed", "the agent stopped");
        let server = serve(&folder.endpoint(), move |stream| {
            writeln!(stream, "{failed}").unwrap();
        });
        // An error, never passed off as the user's answer.
        let answer = ask(&at(&folder), &request()).unwrap_err();
        assert_eq!(answer, error("closed", "the agent stopped"));
        server.join().unwrap();

        let folder = Folder::new("refused");
        let server = serve(&folder.endpoint(), |stream| {
            let refused = json!({"type": "error", "session": "s1", "id": "1",
                "message": "that token is not one of this server's agents'"});
            writeln!(stream, "{refused}").unwrap();
        });
        let refused = ask(&at(&folder), &request()).unwrap_err();
        assert_eq!(
            refused,
            error(
                "no_session",
                "that token is not one of this server's agents'"
            )
        );
        server.join().unwrap();

        // The server's own kind, when it names one.
        let folder = Folder::new("kind");
        let server = serve(&folder.endpoint(), |stream| {
            let refused = json!({"type": "error", "session": "s1", "id": "1",
                "kind": "busy", "message": "too many requests wait"});
            writeln!(stream, "{refused}").unwrap();
        });
        let refused = ask(&at(&folder), &request()).unwrap_err();
        assert_eq!(refused, error("busy", "too many requests wait"));
        server.join().unwrap();

        let folder = Folder::new("closes");
        let server = serve(&folder.endpoint(), |_| {});
        let closed = ask(&at(&folder), &request()).unwrap_err();
        assert_eq!(closed["error"]["kind"], "closed");
        server.join().unwrap();

        let folder = Folder::new("nobody");
        let unreached = ask(&at(&folder), &request()).unwrap_err();
        assert_eq!(unreached["error"]["kind"], "no_app");
    }

    /// A keepalive that can't start is an error that says so.
    #[test]
    fn a_keepalive_that_cant_start_is_a_clear_error() {
        let refused = keep_alive(Err(std::io::Error::other("no copy"))).unwrap_err();
        assert_eq!(
            refused,
            error(
                "no_app",
                "can't keep this command's connection to gentle-shell-server alive: no copy"
            )
        );
    }
}

#[cfg(test)]
mod choice {
    use super::{Route, Server};

    /// Without the server's variable a command takes the app's own way
    /// (instance IPC); with it, the server's, and a variable that isn't
    /// `<session>:<token>` with an endpoint is an error, never the app's
    /// way.
    #[test]
    fn the_servers_variable_alone_chooses_the_server() {
        assert_eq!(Route::from_vars(None, None), Route::Instance);
        assert_eq!(
            Route::from_vars(Some("".into()), Some("/e".into())),
            Route::Instance
        );
        assert_eq!(
            Route::from_vars(Some("s1:t0k".into()), Some("/run/server.sock".into())),
            Route::Server(Server {
                endpoint: "/run/server.sock".into(),
                session: "s1".into(),
                token: "t0k".into(),
            })
        );
        for (secret, endpoint) in [("s1", Some("/e")), ("s1:t0k", None), ("s1:t0k", Some(""))] {
            let chosen = Route::from_vars(Some(secret.into()), endpoint.map(Into::into));
            let Route::Refused(refused) = &chosen else {
                panic!("{secret} {endpoint:?}: {chosen:?}");
            };
            assert_eq!(refused["error"]["kind"], "no_app");
            assert_eq!(chosen.ask(&serde_json::json!({})), Err(refused.clone()));
        }
    }
}
