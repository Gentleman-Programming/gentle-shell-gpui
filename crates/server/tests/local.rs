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

fn relay_client(state: &State) -> (Connection, serde_json::Value) {
    let bridge = state
        .command("stdio")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let client = Connection::plain(Stream::Child(bridge), "test".into()).unwrap();
    let hello = plain::greet(&client, DEADLINE).unwrap().unwrap();
    (client, hello)
}

fn receive(client: &Connection) -> serde_json::Value {
    plain::first_message(client, DEADLINE).expect("relay response")
}

fn request(client: &Connection, message: serde_json::Value) -> serde_json::Value {
    client.send(&message).unwrap();
    receive(client)
}

#[test]
fn terminal_sessions_are_unavailable_by_default() {
    let state = State::new("term-off");
    let (client, hello) = relay_client(&state);
    assert!(hello.get("terminalSessions").is_none(), "{hello}");
    for message in [
        json!({"type":"terminal_list", "id":"list"}),
        json!({"type":"terminal_open", "id":"open", "cwd":state.0, "rows":24, "cols":80}),
        json!({"type":"terminal_attach", "id":"attach", "terminal":"missing"}),
        json!({"type":"terminal_input", "id":"input", "terminal":"missing", "data":"Cg=="}),
        json!({"type":"terminal_resize", "id":"resize", "terminal":"missing", "rows":30, "cols":90}),
        json!({"type":"terminal_close", "id":"close", "terminal":"missing"}),
    ] {
        let id = message["id"].clone();
        assert_eq!(
            request(&client, message),
            json!({"type":"error", "id":id, "message":"terminal sessions are unavailable"})
        );
    }
    assert_eq!(
        request(&client, json!({"type":"list"})),
        json!({"type":"sessions", "sessions":[]})
    );
}

#[cfg(target_os = "linux")]
fn terminal_output_until(client: &Connection, terminal: &str, marker: &[u8]) -> Vec<u8> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    let until = std::time::Instant::now() + DEADLINE;
    let mut output = Vec::new();
    while !output.windows(marker.len()).any(|window| window == marker) {
        let record = plain::first_message(
            client,
            until.saturating_duration_since(std::time::Instant::now()),
        )
        .unwrap_or_else(|| panic!("missing {marker:?}: {:?}", String::from_utf8_lossy(&output)));
        assert_eq!(record["type"], "terminal_output", "{record}");
        assert_eq!(record["terminal"], terminal);
        output.extend(STANDARD.decode(record["data"].as_str().unwrap()).unwrap());
    }
    output
}

#[cfg(target_os = "linux")]
fn terminal_child(client: &Connection, terminal: &str) -> PathBuf {
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    client.send(&json!({"type":"terminal_input", "id":"pid", "terminal":terminal, "data":STANDARD.encode("printf '\\nchild-%s-end\\n' \"$$\"\n")})).unwrap();
    let output = terminal_output_until(client, terminal, b"-end\r\n");
    let output = String::from_utf8_lossy(&output);
    let pid = output
        .lines()
        .find_map(|line| {
            line.strip_prefix("child-")?
                .strip_suffix("-end")?
                .parse::<u32>()
                .ok()
        })
        .expect("child PID");
    let process = PathBuf::from(format!("/proc/{pid}"));
    assert!(process.exists(), "shell did not start: {pid}");
    process
}

#[cfg(target_os = "linux")]
#[test]
fn terminal_sessions_survive_disconnect_and_end_on_close_exit_or_stop() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use std::time::Instant;

    let state = State::new("term-life");
    std::fs::create_dir(&state.0).unwrap();
    let mut start = state.command("start");
    start
        .arg("--terminal-sessions")
        .env("SHELL", "/bin/sh")
        .env("HOME", &state.0)
        .env_remove("ENV");
    let started = finish(start).expect("start returned");
    assert!(started.status.success(), "{started:?}");
    assert!(String::from_utf8_lossy(&started.stdout).starts_with("started; endpoint "));
    assert!(started.stderr.is_empty(), "{started:?}");

    let (first, hello) = relay_client(&state);
    assert_eq!(hello["terminalSessions"], true);
    let list = |client: &Connection| request(client, json!({"type":"terminal_list", "id":"list"}));
    let empty = json!({"type":"terminals", "id":"list", "terminals":[]});
    assert_eq!(list(&first), empty);
    let error = |id: &str, message: &str| json!({"type":"error", "id":id, "message":message});
    let open = |client: &Connection, cwd: &std::path::Path| {
        request(
            client,
            json!({"type":"terminal_open", "id":"open", "cwd":cwd, "rows":24, "cols":80}),
        )
    };
    assert_eq!(
        open(&first, std::path::Path::new("relative")),
        error(
            "open",
            "relative is not an absolute folder (start it with / or ~)"
        )
    );
    assert_eq!(list(&first), empty);
    let opened = open(&first, &state.0);
    let terminal = opened["terminal"].as_str().expect("terminal id");
    assert_eq!(
        opened,
        json!({"type":"terminal_opened", "id":"open", "terminal":terminal})
    );
    let cwd = state.0.canonicalize().unwrap();
    let (second, _) = relay_client(&state);
    assert_eq!(
        list(&second),
        json!({"type":"terminals", "id":"list", "terminals":[{"terminal":terminal,"cwd":cwd}]})
    );
    let attach = |client: &Connection| {
        request(
            client,
            json!({"type":"terminal_attach", "id":"attach", "terminal":terminal}),
        )
    };
    assert_eq!(
        attach(&second),
        error("attach", "that terminal already has a controller")
    );
    let input = |terminal: &str, data: &str| json!({"type":"terminal_input", "id":"input", "terminal":terminal, "data":STANDARD.encode(data)});
    let resize = |rows, cols| json!({"type":"terminal_resize", "id":"resize", "terminal":terminal, "rows":rows, "cols":cols});
    assert_eq!(
        request(&second, input(terminal, "exit\n")),
        error("input", "this client is not attached to that terminal")
    );
    assert_eq!(
        request(&second, resize(4, 9)),
        error("resize", "this client is not attached to that terminal")
    );
    first
        .send(&input(
            terminal,
            "stty size; pwd; printf 'initial-%s\\n' done\n",
        ))
        .unwrap();
    let initial = terminal_output_until(&first, terminal, b"initial-done\r\n");
    assert!(String::from_utf8_lossy(&initial).contains(&format!("24 80\r\n{}\r\n", cwd.display())));
    first.send(&resize(32, 99)).unwrap();
    first
        .send(&input(terminal, "stty size; printf 'resized-%s\\n' done\n"))
        .unwrap();
    let resized = terminal_output_until(&first, terminal, b"resized-done\r\n");
    assert!(resized.windows(7).any(|window| window == b"32 99\r\n"));
    drop(first);

    let until = Instant::now() + DEADLINE;
    let attached = loop {
        let reply = attach(&second);
        if reply != error("attach", "that terminal already has a controller") {
            break reply;
        }
        assert!(Instant::now() < until, "EOF did not release control");
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(
        attached,
        json!({"type":"terminal_attached", "id":"attach", "terminal":terminal})
    );
    terminal_output_until(&second, terminal, b"resized-done\r\n");
    second
        .send(&input(terminal, "printf 'attached-%s\\n' done\n"))
        .unwrap();
    terminal_output_until(&second, terminal, b"attached-done\r\n");
    let closed_child = terminal_child(&second, terminal);
    second
        .send(&json!({"type":"terminal_close", "id":"close", "terminal":terminal}))
        .unwrap();
    loop {
        let record = receive(&second);
        if record["type"] != "terminal_output" {
            assert_eq!(
                record,
                json!({"type":"terminal_closed", "id":"close", "terminal":terminal})
            );
            break;
        }
        assert_eq!(record["terminal"], terminal);
    }
    assert!(
        !closed_child.exists(),
        "shell was not reaped before terminal_closed: {closed_child:?}"
    );
    assert_eq!(list(&second), empty);
    assert_eq!(
        attach(&second),
        error("attach", "there is no such terminal")
    );

    let exiting = open(&second, &cwd);
    let terminal = exiting["terminal"].as_str().unwrap();
    second.send(&input(terminal, "exit 7\n")).unwrap();
    loop {
        let record = receive(&second);
        if record["type"] != "terminal_output" {
            assert_eq!(record, json!({"type":"terminal_exit", "terminal":terminal}));
            break;
        }
        assert_eq!(record["terminal"], terminal);
    }
    assert_eq!(list(&second), empty);

    let running = open(&second, &cwd);
    let terminal = running["terminal"].as_str().unwrap();
    let stopped_child = terminal_child(&second, terminal);
    assert_eq!(state.output("stop").trim(), "stopped");
    assert!(
        !stopped_child.exists(),
        "shell was not reaped: {stopped_child:?}"
    );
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
