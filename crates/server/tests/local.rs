//! The server's local endpoint on every system (a socket on Unix, a
//! loopback port with a token on Windows): `start`, a client through
//! `stdio`, `status`, `stop`. No agent is started.

use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use pi_rpc::remote::{Connection, Stream, plain};
use serde_json::json;

const SERVER: &str = env!("CARGO_BIN_EXE_gentle-shell-server");

/// How long one command may take to end and close its output. One that
/// doesn't (a server it started holding that output open, say) fails the
/// test instead of hanging it.
const DEADLINE: Duration = Duration::from_secs(30);

/// `command`'s output, or `None` when it isn't all in within [`DEADLINE`].
fn finish(mut command: Command) -> Option<Output> {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || sender.send(command.output()));
    receiver.recv_timeout(DEADLINE).ok().map(Result::unwrap)
}

struct State(PathBuf);

impl State {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("gss-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Self(dir)
    }

    fn command(&self, arg: &str) -> Command {
        let mut command = Command::new(SERVER);
        command.arg(arg).env("GENTLE_SHELL_SERVER_DIR", &self.0);
        command
    }

    fn output(&self, arg: &str) -> String {
        let output = finish(self.command(arg))
            .unwrap_or_else(|| panic!("{arg}: its output did not close within {DEADLINE:?}"));
        assert!(output.status.success(), "{arg}: {output:?}");
        String::from_utf8_lossy(&output.stdout).into_owned()
    }
}

impl Drop for State {
    fn drop(&mut self) {
        let _ = finish(self.command("stop"));
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_local_server_starts_answers_and_stops() {
    let state = State::new("local");
    assert!(state.output("status").starts_with("not running"));
    assert!(state.output("start").starts_with("started"));
    assert!(state.output("start").starts_with("already running"));

    let bridge = state
        .command("stdio")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let client = Connection::plain(Stream::Child(bridge), "test".into()).unwrap();
    let hello = plain::greet(&client, Duration::from_secs(10)).unwrap();
    assert_eq!(hello.unwrap()["server"], env!("CARGO_PKG_VERSION"));
    client.send(&json!({"type": "list"})).unwrap();
    let listed = plain::first_message(&client, Duration::from_secs(10)).unwrap();
    assert_eq!(listed["sessions"], json!([]));
    drop(client);

    assert!(state.output("status").contains("0 session(s)"));
    assert_eq!(state.output("stop").trim(), "stopped");
    assert!(state.output("status").starts_with("not running"));
}

/// Windows: another account can reach the loopback port, but without the
/// token in the account's `server.port` it is never served.
#[cfg(windows)]
#[test]
fn without_the_token_the_port_serves_nothing() {
    use std::io::{Read as _, Write as _};

    let state = State::new("token");
    state.output("start");
    let record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(state.0.join("server.port")).unwrap())
            .unwrap();
    let port = record["port"].as_u64().unwrap() as u16;
    let mut socket = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(15)))
        .unwrap();
    let wrong = json!({"type": "local", "token": "0".repeat(64)});
    socket
        .write_all(format!("{wrong}\n{}\n{}\n", plain::hello(), json!({"type": "list"})).as_bytes())
        .unwrap();
    let mut answer = Vec::new();
    let _ = socket.read_to_end(&mut answer);
    let answer = String::from_utf8_lossy(&answer);
    assert!(
        !answer.contains("hello") && !answer.contains("sessions"),
        "{answer}"
    );
}
