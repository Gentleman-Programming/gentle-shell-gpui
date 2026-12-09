//! The server end to end, as Gentle Shell Desktop reaches it over SSH: a
//! client runs `gentle-shell-server stdio` (here directly, as ssh would on
//! the other machine), which starts the server, and drives an agent through
//! it. The agent is a stand-in script named by `GENTLE_SHELL_BIN`.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use pi_rpc::remote::relay;
use pi_rpc::remote::{Connection, Stream, plain};
use serde_json::{Value, json};

const SERVER: &str = env!("CARGO_BIN_EXE_gentle-shell-server");

/// A stand-in for `gentle-shell --mode rpc`: it answers every command with
/// success, `get_messages` with one message ("hello", or `$GENTLE_UI_MODE`
/// when set, with ` prompt=<file>` when started with
/// `--append-system-prompt <file>`, or "resumed <file>" when started with
/// `--session <file>`), `get_state` naming its conversation file
/// `conversation.jsonl` in its folder, `ask` with a confirm dialog whose id
/// is the command's `tag`, `run` and `settle` with a run's start and end,
/// `crash` by exiting with 3, `pid` with its own process id, `env` with the
/// server's variables it got (`endpoint`, `secret`), `which` with where
/// `gentle-secret` is on its PATH (`path`, and the whole `PATH`),
/// `gentle_secret` by running `gentle-secret --json -` in the background
/// as an extension would, asking `{"op":"<op>","title":"Secret requested"}`
/// (what it prints in `secret-<tag>.out`, its stderr in `.err`, its exit
/// code in `.code` once it ends), `bridge` by running `<server> stdio` in
/// the background on the FIFOs `<dir>/in` and `<dir>/out` (a client of the
/// server's endpoint the agent started), and an Agent UI event with the
/// outcome widget, its `reply` back.
const STAND_IN: &str = r#"#!/bin/sh
message=${GENTLE_UI_MODE:-hello}
prev=
for arg; do
  [ "$prev" = --append-system-prompt ] && message="$message prompt=$arg"
  [ "$prev" = --session ] && message="resumed $arg"
  prev=$arg
done
touch conversation.jsonl
while IFS= read -r line; do
  case "$line" in *extension_ui_response*) continue ;; esac
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  tag=$(printf '%s' "$line" | sed -n 's/.*"tag":"\([^"]*\)".*/\1/p')
  data='{}'
  case "$line" in
    *'"type":"get_messages"'*) data="{\"messages\":[{\"role\":\"user\",\"content\":\"$message\"}]}" ;;
    *'"type":"get_state"'*) data="{\"isStreaming\":false,\"sessionFile\":\"$PWD/conversation.jsonl\"}" ;;
    *'"type":"ask"'*) printf '{"type":"extension_ui_request","id":"%s","method":"confirm","title":"Go?","message":"Sure?"}\n' "$tag" ;;
    *'"type":"run"'*) printf '{"type":"agent_start"}\n' ;;
    *'"type":"settle"'*) printf '{"type":"agent_settled","aborted":false}\n' ;;
    *'"type":"pid"'*) data="{\"pid\":$$}" ;;
    *'"type":"env"'*) data="{\"endpoint\":\"$GENTLE_SHELL_SERVER_ENDPOINT\",\"secret\":\"$GENTLE_SHELL_SERVER_SECRET\"}" ;;
    *'"type":"which"'*) data="{\"path\":\"$(command -v gentle-secret)\",\"PATH\":\"$PATH\"}" ;;
    *'"type":"gentle_secret"'*)
      op=$(printf '%s' "$line" | sed -n 's/.*"op":"\([^"]*\)".*/\1/p')
      (
        printf '{"op":"%s","title":"Secret requested"}' "$op" | gentle-secret --json - >"secret-$tag.out" 2>"secret-$tag.err"
        echo $? >"secret-$tag.code.tmp"
        mv "secret-$tag.code.tmp" "secret-$tag.code"
      ) </dev/null >/dev/null 2>&1 &
      ;;
    *'"type":"bridge"'*)
      server=$(printf '%s' "$line" | sed -n 's/.*"server":"\([^"]*\)".*/\1/p')
      dir=$(printf '%s' "$line" | sed -n 's/.*"dir":"\([^"]*\)".*/\1/p')
      GENTLE_SHELL_SERVER_DIR=$(dirname "$GENTLE_SHELL_SERVER_ENDPOINT") "$server" stdio <"$dir/in" >"$dir/out" 2>"$dir/err" &
      ;;
    *gentle:desktop*)
      request=$(printf '%s' "$line" | sed -n 's/.*\\"requestId\\":\\"\([^\\]*\)\\".*/\1/p')
      printf '{"type":"extension_ui_request","id":"d","method":"setWidget","widgetKey":"gentle-desktop-rpc","widgetLines":["{\\"requestId\\":\\"%s\\",\\"ok\\":true,\\"data\\":{\\"jobs\\":[]}}"]}\n' "$request" ;;
    *gentle-ui:event*)
      reply=$(printf '%s' "$line" | sed -n 's/.*\\"reply\\":\\"\(relay-[0-9]*-\)\\".*/\1/p')
      printf '{"type":"extension_ui_request","id":"w","method":"setWidget","widgetKey":"gentle-ui.outcome","widgetLines":["{\\"id\\":\\"s\\",\\"ok\\":true,\\"reply\\":\\"%s\\"}"]}\n' "$reply" ;;
    *'"type":"crash"'*) exit 3 ;;
  esac
  printf '{"type":"response","id":"%s","command":"x","success":true,"data":%s}\n' "$id" "$data"
done
"#;

/// A temporary home for the server's state, the stand-in and a project;
/// the server is stopped and the folder removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        // Short: the socket path must fit in sun_path.
        let dir = std::env::temp_dir().join(format!("gss-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("project")).unwrap();
        let agent = dir.join("gentle-shell");
        std::fs::write(&agent, STAND_IN).unwrap();
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self(dir)
    }

    fn command(&self, arg: &str) -> Command {
        let mut command = Command::new(SERVER);
        command
            .arg(arg)
            .env("GENTLE_SHELL_SERVER_DIR", self.0.join("state"))
            .env("GENTLE_SHELL_BIN", self.0.join("gentle-shell"));
        // A run from inside an agent tab inherits the tab's launch variables
        // (`GENTLE_UI_MODE`…), which the stand-in would answer with, and
        // the server variables of the agent it runs under.
        let server = [relay::SERVER_ENDPOINT_ENV, relay::SERVER_SECRET_ENV];
        for key in relay::LAUNCH_ENV.into_iter().chain(server) {
            command.env_remove(key);
        }
        command
    }

    /// A client through `stdio`, past `hello`.
    fn client(&self) -> Connection {
        self.client_greeted().0
    }

    /// [`Self::client`], with the server's `hello`.
    fn client_greeted(&self) -> (Connection, Value) {
        let child = self
            .command("stdio")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let connection = Connection::plain(Stream::Child(child), "test".into()).unwrap();
        connection.send(&plain::hello()).unwrap();
        let hello = plain::first_message(&connection, Duration::from_secs(20)).expect("hello");
        plain::check_hello(&hello).unwrap();
        assert_eq!(hello["server"], env!("CARGO_PKG_VERSION"));
        assert!(plain::closes_with_undo(&hello), "{hello}");
        (connection, hello)
    }

    fn project(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = self.command("stop").output();
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The next message of `kind` (others skipped), within ten seconds.
fn next(connection: &Connection, kind: &str) -> Value {
    loop {
        let message = plain::first_message(connection, Duration::from_secs(10))
            .unwrap_or_else(|| panic!("no {kind} came"));
        if message["type"] == kind {
            return message;
        }
    }
}

#[test]
fn a_session_started_over_stdio_outlives_its_client_and_answers_the_next() {
    let scratch = Scratch::new("life");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();

    let first = scratch.client();
    first
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let listed = next(&first, "sessions");
    assert_eq!(listed["sessions"][0]["title"], "project");
    assert_eq!(listed["sessions"][0]["cwd"], project.to_str().unwrap());
    let opened = next(&first, "opened");
    assert_eq!(opened["id"], "o1");
    let session = opened["session"].as_str().unwrap().to_string();

    first.send(&relay::attach(&session)).unwrap();
    let snapshot = next(&first, "snapshot");
    assert_eq!(snapshot["messages"][0]["content"], "hello");
    assert_eq!(snapshot["state"]["isStreaming"], false);

    // A request comes back under the client's own id.
    let prompt = json!({"type": "prompt", "message": "hi"});
    first
        .send(&relay::request(&session, "mine-1", prompt))
        .unwrap();
    let response = next(&first, "response");
    assert_eq!(response["id"], "mine-1");
    assert_eq!(response["record"]["id"], "mine-1");

    // The client disconnects; the session keeps running for the next one,
    // which finds the question the agent asked meanwhile in its snapshot.
    first
        .send(&relay::request(
            &session,
            "mine-2",
            json!({"type": "ask", "tag": "q1"}),
        ))
        .unwrap();
    next(&first, "response");
    drop(first);

    let second = scratch.client();
    second.send(&json!({"type": "list"})).unwrap();
    assert_eq!(next(&second, "sessions")["sessions"][0]["id"], session);
    second.send(&relay::attach(&session)).unwrap();
    let snapshot = next(&second, "snapshot");
    assert_eq!(snapshot["questions"][0]["id"], "q1");

    // An answer that doesn't fit is refused; one that does resolves it once.
    let wrong = relay::answer_to(&session, "q1", &pi_rpc::UiAnswer::Value("x".into()));
    second.send(&wrong).unwrap();
    assert_eq!(
        next(&second, "error")["message"],
        "that answer does not fit the question"
    );
    let right = relay::answer_to(&session, "q1", &pi_rpc::UiAnswer::Confirmed(true));
    second.send(&right).unwrap();
    assert_eq!(next(&second, "resolved")["id"], "q1");
    second.send(&right).unwrap();
    assert_eq!(
        next(&second, "error")["message"],
        "that question was already answered, or it expired"
    );

    // Closing it stops the agent: attached clients are told, and it leaves
    // the list. Either may come first: the server says each from its own
    // thread (the attachment's forwarder, the session's follower).
    second.send(&relay::close(&session)).unwrap();
    let (mut detached, mut unlisted) = (false, false);
    while !(detached && unlisted) {
        let message = plain::first_message(&second, Duration::from_secs(10))
            .unwrap_or_else(|| panic!("closed, detached: {detached}, unlisted: {unlisted}"));
        match message["type"].as_str() {
            Some("detached") => {
                assert_eq!(message["session"], session);
                detached = true;
            }
            Some("sessions") => unlisted |= message["sessions"] == json!([]),
            _ => {}
        }
    }
}

#[test]
fn browsing_lists_a_folder_and_says_why_it_cant() {
    let scratch = Scratch::new("browse");
    let project = scratch.project().join("project");
    std::fs::create_dir_all(project.join("app/.git")).unwrap();
    std::fs::create_dir_all(project.join("notes")).unwrap();
    std::fs::write(project.join("readme.md"), "hi").unwrap();
    let client = scratch.client();
    client
        .send(&relay::browse("b1", project.to_str().unwrap()))
        .unwrap();
    let folder = next(&client, "folder");
    assert_eq!(folder["id"], "b1");
    let (path, mut entries) = relay::parse_folder(&folder).unwrap();
    assert_eq!(
        Path::new(&path),
        project.canonicalize().unwrap(),
        "the absolute path"
    );
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    let seen: Vec<(&str, bool, bool)> = entries
        .iter()
        .map(|e| (e.name.as_str(), e.dir, e.repo))
        .collect();
    assert_eq!(
        seen,
        [
            ("app", true, true),
            ("notes", true, false),
            ("readme.md", false, false)
        ]
    );

    client
        .send(&relay::browse("b2", "/definitely/not/here/gentle"))
        .unwrap();
    let error = next(&client, "error");
    assert_eq!(error["id"], "b2");
}

#[test]
fn opening_a_folder_that_is_not_there_says_why() {
    let scratch = Scratch::new("missing");
    let client = scratch.client();
    client
        .send(&relay::open("o1", "/definitely/not/here/gentle"))
        .unwrap();
    let error = next(&client, "error");
    assert_eq!(error["id"], "o1");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .starts_with("/definitely/not/here/gentle:")
    );
}

#[test]
fn stop_ends_the_server_and_its_sessions() {
    let scratch = Scratch::new("stop");
    let project = scratch.project().join("project");
    let client = scratch.client();
    client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&client, "opened")["session"].clone();
    client
        .send(&relay::attach(session.as_str().unwrap()))
        .unwrap();
    next(&client, "snapshot");

    let stopped = scratch.command("stop").output().unwrap();
    assert!(stopped.status.success());
    assert_eq!(String::from_utf8_lossy(&stopped.stdout).trim(), "stopped");
    let detached = next(&client, "detached");
    assert_eq!(detached["reason"], "the server stopped");
    let status = scratch.command("status").output().unwrap();
    assert!(String::from_utf8_lossy(&status.stdout).starts_with("not running"));
}

/// `pi_rpc::remote::ssh::connect` as the app runs it, with a stand-in
/// `ssh` found first on the search PATH: it logs its arguments and runs the
/// remote command in `sh`, as sshd would in the login shell, on the PATH
/// given. The command must find the server there, or say it isn't
/// installed; a refused login must say so.
#[test]
fn the_app_reaches_the_server_through_ssh_and_says_why_when_it_cant() {
    let scratch = Scratch::new("ssh");
    let bin = scratch.0.join("bin");
    let empty = scratch.0.join("empty");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&empty).unwrap();
    std::os::unix::fs::symlink(SERVER, bin.join("gentle-shell-server")).unwrap();
    let fake_ssh = |body: &str| {
        let ssh = empty.join("ssh");
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{log}'\n{body}\n",
            log = scratch.0.join("ssh.log").display()
        );
        std::fs::write(&ssh, script).unwrap();
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    pi_rpc::set_extra_path(vec![empty.clone()]);
    let remote = |path: &Path| {
        format!(
            "for last; do :; done\n\
             export HOME='{home}' PATH='{path}':/usr/bin:/bin \
             GENTLE_SHELL_SERVER_DIR='{state}' GENTLE_SHELL_BIN='{agent}'\n\
             exec sh -c \"$last\"",
            home = scratch.0.display(),
            path = path.display(),
            state = scratch.0.join("state").display(),
            agent = scratch.0.join("gentle-shell").display(),
        )
    };

    fake_ssh(&remote(&bin));
    let (connection, hello) = pi_rpc::remote::ssh::connect("me@box", Some(2222)).unwrap();
    assert!(plain::closes_with_undo(&hello), "{hello}");
    assert_eq!(connection.peer_key(), "ssh://me@box");
    connection.send(&json!({"type": "list"})).unwrap();
    assert_eq!(next(&connection, "sessions")["sessions"], json!([]));
    let args = std::fs::read_to_string(scratch.0.join("ssh.log")).unwrap();
    let args: Vec<&str> = args.lines().collect();
    assert!(args.contains(&"BatchMode=yes"));
    let dashes = args.iter().position(|arg| *arg == "--").unwrap();
    assert_eq!(&args[dashes - 2..dashes], ["-p", "2222"]);
    assert_eq!(args[dashes + 1], "me@box");
    drop(connection);

    fake_ssh(&remote(&empty));
    let missing = pi_rpc::remote::ssh::connect("box", None).err().unwrap();
    assert!(
        missing.to_string().contains("is not installed on box"),
        "{missing:#}"
    );

    fake_ssh("echo 'me@box: Permission denied (publickey).' >&2; exit 255");
    let denied = pi_rpc::remote::ssh::connect("me@box", None).err().unwrap();
    assert!(
        denied.to_string().contains("without a prompt"),
        "{denied:#}"
    );
}

/// A stand-in `tailscale` CLI in `scratch` that puts this machine's
/// tailnet address on loopback, answering `status` with `status.json` and
/// `whois` with `whois.json` ([`tailnet_status`], [`tailnet_caller`]).
fn stand_in_tailscale(scratch: &Scratch) -> PathBuf {
    let tailscale = scratch.0.join("tailscale");
    std::fs::write(
        &tailscale,
        format!(
            "#!/bin/sh\ncase \"$1\" in status) cat '{dir}/status.json' ;; whois) cat '{dir}/whois.json' ;; esac\n",
            dir = scratch.0.display()
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(&tailscale, std::fs::Permissions::from_mode(0o755)).unwrap();
    tailscale
}

/// This machine, as the stand-in `tailscale status` says: owned by user 7
/// unless `tags`, at 127.0.0.1, named box.tail1234.ts.net.
fn tailnet_status(scratch: &Scratch, tags: Value) {
    let status = json!({
        "BackendState": "Running",
        "Self": {"UserID": 7, "Tags": tags, "TailscaleIPs": ["127.0.0.1"],
            "DNSName": "box.tail1234.ts.net."},
        "User": {"7": {"ID": 7, "LoginName": "me@example.com"}}
    });
    std::fs::write(scratch.0.join("status.json"), status.to_string()).unwrap();
}

/// Who calls, as the stand-in `tailscale whois` says: `user` on laptop.
fn tailnet_caller(scratch: &Scratch, user: i64) {
    let whois = json!({
        "Node": {"ComputedName": "laptop"},
        "UserProfile": {"ID": user, "LoginName": format!("user{user}@example.com")}
    });
    std::fs::write(scratch.0.join("whois.json"), whois.to_string()).unwrap();
}

/// Dial the tailnet listener on loopback `port` and say `hello`.
fn dial_tailnet(port: u16) -> std::io::Result<(Connection, anyhow::Result<Option<Value>>)> {
    let socket = std::net::TcpStream::connect(("127.0.0.1", port))?;
    let connection = Connection::plain(Stream::Tcp(socket), "test".into()).unwrap();
    let greeted = plain::greet(&connection, Duration::from_secs(10));
    Ok((connection, greeted))
}

/// The tailnet listener with a stand-in `tailscale` CLI that puts this
/// machine's tailnet address on loopback and names each caller from
/// `whois.json`: the owner gets in, another user is refused with why, and
/// a tagged machine won't listen unless told whom to let in.
#[test]
fn the_tailnet_listener_lets_in_the_machine_owner_only() {
    let scratch = Scratch::new("tailnet");
    let tailscale = stand_in_tailscale(&scratch);
    let status = |tags: Value| tailnet_status(&scratch, tags);
    let whois = |user: i64| tailnet_caller(&scratch, user);
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let start = |extra: &[&str]| {
        scratch
            .command("start")
            .arg(format!("--tailnet={port}"))
            .args(extra)
            .env("GENTLE_SHELL_TAILSCALE", &tailscale)
            .output()
            .unwrap()
    };
    let dial = || dial_tailnet(port).unwrap();

    status(json!(["tag:server"]));
    let refused = start(&[]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("stopped at once"));
    let log = std::fs::read_to_string(scratch.0.join("state/server.log")).unwrap();
    assert!(log.contains("tagged in Tailscale"), "{log}");

    status(json!(null));
    assert!(start(&[]).status.success());
    // This machine's clients are told where the tailnet reaches it: the
    // address alone, for a QR code another device of the owner scans.
    let local = scratch.client();
    local.send(&relay::host(None)).unwrap();
    assert_eq!(
        relay::parse_hosting(&next(&local, "hosting"))
            .unwrap()
            .tailnet
            .and_then(|tailnet| tailnet.address),
        Some(format!("tailscale://box.tail1234.ts.net:{port}"))
    );
    whois(7);
    let (owner, greeted) = dial();
    assert!(greeted.unwrap().is_some());
    owner.send(&json!({"type": "list"})).unwrap();
    assert_eq!(next(&owner, "sessions")["sessions"], json!([]));
    // How an agent starts is for this machine's own programs to choose.
    let launch = relay::Launch {
        env: vec![("GENTLE_UI_MODE".into(), "full".into())],
        ..relay::Launch::default()
    };
    owner
        .send(&relay::open_with(
            "o1",
            scratch.project().to_str().unwrap(),
            &launch,
            None,
        ))
        .unwrap();
    assert_eq!(
        next(&owner, "error")["message"],
        "only a client on this machine may choose how an agent starts"
    );

    whois(8);
    let (_, greeted) = dial();
    assert_eq!(
        greeted.unwrap_err().to_string(),
        "the server refused: user8@example.com is not this machine's owner in Tailscale"
    );
}

/// The next `hosting`, read.
fn hosting_of(connection: &Connection) -> relay::Hosting {
    relay::parse_hosting(&next(connection, "hosting")).unwrap()
}

/// Reachable from the tailnet, switched from this machine: on and off at
/// once, by the same owner-only policy as `--tailnet`, and kept across a
/// restart, on the port it listened on.
#[test]
fn the_tailnet_switch_listens_and_stops_at_once_and_is_kept_across_a_restart() {
    let scratch = Scratch::new("tswitch");
    let tailscale = stand_in_tailscale(&scratch);
    tailnet_status(&scratch, json!(null));
    tailnet_caller(&scratch, 7);
    let port = free_port();
    let start = |extra: &[String]| {
        let started = scratch
            .command("start")
            .args(extra)
            .env("GENTLE_SHELL_TAILSCALE", &tailscale)
            .output()
            .unwrap();
        assert!(started.status.success(), "{started:?}");
    };
    let address = format!("tailscale://box.tail1234.ts.net:{port}");
    // Listening there, reached at that address.
    let listening = Some(relay::TailnetStatus {
        address: Some(address.clone()),
        error: None,
    });

    // Started with --tailnet: the switch says on.
    start(&[format!("--tailnet={port}")]);
    let local = scratch.client();
    local.send(&relay::tailnet(None)).unwrap();
    assert_eq!(hosting_of(&local).tailnet, listening);
    let (owner, greeted) = dial_tailnet(port).unwrap();
    assert!(greeted.unwrap().is_some());

    // Only this machine's own programs switch it.
    owner.send(&relay::tailnet(Some(false))).unwrap();
    assert!(
        next(&owner, "error")["message"]
            .as_str()
            .unwrap()
            .contains("only a client on this machine"),
    );

    // Off: nothing listens, and who came in that way is let go, promptly.
    let asked = std::time::Instant::now();
    local.send(&relay::tailnet(Some(false))).unwrap();
    assert_eq!(hosting_of(&local).tailnet, None);
    assert!(asked.elapsed() < Duration::from_secs(1));
    assert!(
        dial_tailnet(port).is_err(),
        "the tailnet port still answers"
    );
    let gone = owner.incoming();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while gone.recv_blocking().is_ok() {
        assert!(
            std::time::Instant::now() < deadline,
            "the tailnet client stayed"
        );
    }

    // On again, at once.
    local.send(&relay::tailnet(Some(true))).unwrap();
    assert_eq!(hosting_of(&local).tailnet, listening);
    assert!(dial_tailnet(port).unwrap().1.unwrap().is_some());

    // A restart without --tailnet listens again, on the same port.
    assert!(scratch.command("stop").output().unwrap().status.success());
    drop(local);
    start(&[]);
    let local = scratch.client();
    local.send(&relay::tailnet(None)).unwrap();
    assert_eq!(hosting_of(&local).tailnet, listening);
    assert!(dial_tailnet(port).unwrap().1.unwrap().is_some());

    // Switched off, a restart stays off.
    local.send(&relay::tailnet(Some(false))).unwrap();
    hosting_of(&local);
    assert!(scratch.command("stop").output().unwrap().status.success());
    drop(local);
    start(&[]);
    let local = scratch.client();
    local.send(&relay::tailnet(None)).unwrap();
    assert_eq!(hosting_of(&local).tailnet, None);
    assert!(dial_tailnet(port).is_err());

    // A tagged machine refuses, saying why, as --tailnet does.
    tailnet_status(&scratch, json!(["tag:server"]));
    local.send(&relay::tailnet(Some(true))).unwrap();
    let tagged = hosting_of(&local).tailnet.expect("switched on");
    assert_eq!(tagged.address, None);
    let why = tagged.error.unwrap_or_default();
    assert!(why.contains("tagged in Tailscale"), "{why}");
    assert!(dial_tailnet(port).is_err());
}

/// `--tailnet=PORT` keeps its port: switched on later from this machine,
/// after a restart without it, the server listens there again.
#[test]
fn the_tailnet_port_given_at_start_is_the_one_switched_on_later() {
    let scratch = Scratch::new("tport");
    let tailscale = stand_in_tailscale(&scratch);
    tailnet_status(&scratch, json!(null));
    tailnet_caller(&scratch, 7);
    let port = free_port();
    let start = |extra: &[String]| {
        let started = scratch
            .command("start")
            .args(extra)
            .env("GENTLE_SHELL_TAILSCALE", &tailscale)
            .output()
            .unwrap();
        assert!(started.status.success(), "{started:?}");
    };
    start(&[format!("--tailnet={port}")]);
    assert!(scratch.command("stop").output().unwrap().status.success());

    start(&[]);
    let local = scratch.client();
    local.send(&relay::tailnet(None)).unwrap();
    assert_eq!(hosting_of(&local).tailnet, None);
    local.send(&relay::tailnet(Some(true))).unwrap();
    let address = hosting_of(&local)
        .tailnet
        .and_then(|tailnet| tailnet.address);
    assert_eq!(
        address,
        Some(format!("tailscale://box.tail1234.ts.net:{port}"))
    );
    assert!(dial_tailnet(port).unwrap().1.unwrap().is_some());
}

/// Switched on, but Tailscale isn't running yet when the server starts:
/// it says why, keeps trying in the background, and listens once
/// Tailscale runs, telling this machine's clients.
#[test]
fn a_switched_on_tailnet_listens_once_tailscale_runs_after_the_server_started() {
    let scratch = Scratch::new("tretry");
    let tailscale = stand_in_tailscale(&scratch);
    tailnet_status(&scratch, json!(null));
    tailnet_caller(&scratch, 7);
    let port = free_port();
    let start = |extra: &[String]| {
        let started = scratch
            .command("start")
            .args(extra)
            .env("GENTLE_SHELL_TAILSCALE", &tailscale)
            .output()
            .unwrap();
        assert!(started.status.success(), "{started:?}");
    };
    // Switched on, on this port.
    start(&[format!("--tailnet={port}")]);
    let local = scratch.client();
    local.send(&relay::tailnet(Some(true))).unwrap();
    hosting_of(&local);
    assert!(scratch.command("stop").output().unwrap().status.success());
    drop(local);

    // Tailscale isn't up yet when the server starts.
    let stopped = json!({"BackendState": "Stopped", "Self": {}});
    std::fs::write(scratch.0.join("status.json"), stopped.to_string()).unwrap();
    start(&[]);
    let local = scratch.client();
    local.send(&relay::tailnet(None)).unwrap();
    let waiting = hosting_of(&local).tailnet.expect("switched on");
    assert_eq!(waiting.address, None);
    let why = waiting.error.unwrap_or_default();
    assert!(why.contains("tailscale up"), "{why}");
    assert!(dial_tailnet(port).is_err());

    // Tailscale comes up: the server listens without being asked again.
    tailnet_status(&scratch, json!(null));
    let address = format!("tailscale://box.tail1234.ts.net:{port}");
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let tailnet = hosting_of(&local).tailnet.expect("switched on");
        if tailnet.address.as_deref() == Some(address.as_str()) {
            assert_eq!(tailnet.error, None);
            break;
        }
        assert!(std::time::Instant::now() < deadline, "never listened");
    }
    assert!(dial_tailnet(port).unwrap().1.unwrap().is_some());
}

/// The machine list is written only by this machine's own programs or by
/// its owner over the tailnet: someone let in only by
/// `--tailnet-allow-identified` reads it but can't change it.
#[test]
fn only_the_owner_writes_the_machine_list_from_the_tailnet() {
    let scratch = Scratch::new("towner");
    let tailscale = stand_in_tailscale(&scratch);
    tailnet_status(&scratch, json!(null));
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--tailnet={port}"))
        .arg("--tailnet-allow-identified")
        .env("GENTLE_SHELL_TAILSCALE", &tailscale)
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let local = scratch.client();
    let studio = machine("studio", "ssh://me@studio");
    local
        .send(&relay::make_host(std::slice::from_ref(&studio)))
        .unwrap();
    assert!(machines_of(&local).host);

    tailnet_caller(&scratch, 8);
    let (stranger, greeted) = dial_tailnet(port).unwrap();
    assert!(greeted.unwrap().is_some());
    stranger.send(&relay::machines()).unwrap();
    assert_eq!(
        machines_of(&stranger).machines,
        std::slice::from_ref(&studio)
    );
    for (message, what) in [
        (relay::make_host(&[]), "make this machine the host"),
        (relay::put_machines(&[]), "change the machine list"),
        (
            relay::step_down("ssh://me@vps"),
            "change which machine is the host",
        ),
        (relay::notify(), "change its notifications"),
        (relay::set_ntfy(None), "change its notifications"),
        (
            relay::notify_test(relay::NotifyChannel::Ntfy),
            "change its notifications",
        ),
    ] {
        stranger.send(&message).unwrap();
        assert_eq!(
            next(&stranger, "error")["message"],
            format!("only this machine's owner may {what}")
        );
    }
    local.send(&relay::machines()).unwrap();
    assert_eq!(machines_of(&local).machines, [studio]);

    // Its owner may.
    tailnet_caller(&scratch, 7);
    let (owner, greeted) = dial_tailnet(port).unwrap();
    assert!(greeted.unwrap().is_some());
    owner.send(&relay::put_machines(&[])).unwrap();
    assert!(machines_of(&owner).machines.is_empty());
    owner.send(&relay::notify()).unwrap();
    assert!(relay::parse_notify_status(&next(&owner, "notify")).is_some());
}

/// ntfy is kept owner-only, its token never comes back, and a test that
/// doesn't go says why.
#[test]
fn ntfy_is_set_kept_owner_only_and_a_test_says_why_it_did_not_go() {
    let scratch = Scratch::new("ntfy");
    let local = scratch.client();
    local.send(&relay::notify()).unwrap();
    assert_eq!(
        relay::parse_notify_status(&next(&local, "notify")),
        Some(relay::NotifyStatus::default())
    );

    // Nothing listens there: the test fails, and says so.
    let url = format!("https://127.0.0.1:{}/gentle-x1", free_port());
    let ntfy = relay::NtfySetting {
        url: url.clone(),
        token: Some(Some("tk_secret".into())),
    };
    local.send(&relay::set_ntfy(Some(&ntfy))).unwrap();
    let told = next(&local, "notify");
    assert!(!told.to_string().contains("tk_secret"), "{told}");
    assert_eq!(
        relay::parse_notify_status(&told),
        Some(relay::NotifyStatus {
            ntfy: Some(relay::NtfyStatus {
                url,
                token_set: true
            }),
            push_phones: 0,
        })
    );
    let kept = scratch.0.join("state/notify.json");
    use std::os::unix::fs::PermissionsExt as _;
    let mode = std::fs::metadata(&kept).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    local
        .send(&relay::notify_test(relay::NotifyChannel::Ntfy))
        .unwrap();
    let (channel, outcome) = relay::parse_notify_tested(&next(&local, "notify_tested")).unwrap();
    assert_eq!(channel, relay::NotifyChannel::Ntfy);
    let why = outcome.unwrap_err();
    assert!(why.starts_with("could not reach ntfy"), "{why}");

    // No phone subscribed: a Web Push test says so.
    local
        .send(&relay::notify_test(relay::NotifyChannel::Push))
        .unwrap();
    let (_, outcome) = relay::parse_notify_tested(&next(&local, "notify_tested")).unwrap();
    assert!(outcome.unwrap_err().starts_with("no phone is subscribed"));

    // Off.
    local.send(&relay::set_ntfy(None)).unwrap();
    assert_eq!(
        relay::parse_notify_status(&next(&local, "notify")),
        Some(relay::NotifyStatus::default())
    );
}

fn machine(name: &str, fingerprint: &str) -> Value {
    json!({"name": name, "host": name, "port": 22, "fingerprint": fingerprint})
}

/// The next `machines`, read.
fn machines_of(connection: &Connection) -> relay::MachineList {
    relay::parse_machine_list(&next(connection, "machines")).unwrap()
}

/// Make host: the server keeps the machine list, owner only, across a
/// restart, and every client hears it; once another machine is the host it
/// says where the host moved.
#[test]
fn the_host_keeps_the_machine_list_and_says_where_the_host_moved() {
    let scratch = Scratch::new("hostrole");
    let (first, hello) = scratch.client_greeted();
    assert_eq!(plain::server_os(&hello), Some(std::env::consts::OS));
    assert!(!plain::is_host(&hello));
    first.send(&relay::machines()).unwrap();
    assert_eq!(machines_of(&first), relay::MachineList::default());
    let studio = machine("studio", "ssh://me@studio");
    first
        .send(&relay::put_machines(std::slice::from_ref(&studio)))
        .unwrap();
    assert_eq!(
        next(&first, "error")["message"],
        "this machine isn't the host"
    );

    // Made host: it keeps the list, and every client hears it.
    let other = scratch.client();
    first
        .send(&relay::make_host(std::slice::from_ref(&studio)))
        .unwrap();
    let host = relay::MachineList {
        host: true,
        moved: None,
        machines: vec![studio.clone()],
    };
    assert_eq!(machines_of(&first), host);
    assert_eq!(machines_of(&other), host);
    let file = scratch.0.join("state/machines.json");
    use std::os::unix::fs::PermissionsExt as _;
    let mode = std::fs::metadata(&file).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    // Read and replaced on the host.
    let vps = machine("vps", "tailscale://vps:47471");
    first
        .send(&relay::put_machines(&[studio.clone(), vps.clone()]))
        .unwrap();
    assert_eq!(machines_of(&other).machines, [studio.clone(), vps.clone()]);
    other.send(&relay::machines()).unwrap();
    assert_eq!(machines_of(&other).machines, [studio.clone(), vps.clone()]);

    // Kept across a restart, and said in hello.
    assert!(scratch.command("stop").output().unwrap().status.success());
    drop((first, other));
    let (client, hello) = scratch.client_greeted();
    assert!(plain::is_host(&hello));
    client.send(&relay::machines()).unwrap();
    assert_eq!(machines_of(&client).machines, [studio.clone(), vps.clone()]);

    // Stepped down: it forgets the list and says where the host moved.
    client
        .send(&relay::step_down("tailscale://vps:47471"))
        .unwrap();
    let moved = relay::MachineList {
        host: false,
        moved: Some("tailscale://vps:47471".into()),
        machines: Vec::new(),
    };
    assert_eq!(machines_of(&client), moved);
    let (late, hello) = scratch.client_greeted();
    assert!(!plain::is_host(&hello));
    assert_eq!(hello["hostMoved"], "tailscale://vps:47471");
    late.send(&relay::machines()).unwrap();
    assert_eq!(machines_of(&late), moved);
    late.send(&relay::put_machines(&[])).unwrap();
    assert_eq!(
        next(&late, "error")["message"],
        "this machine isn't the host; the host is tailscale://vps:47471"
    );

    // Made host again, it is the host and moved nowhere.
    late.send(&relay::make_host(&[vps])).unwrap();
    let again = machines_of(&late);
    assert!(again.host);
    assert_eq!(again.moved, None);
}

/// The next `sessions` whose first entry is in `state`.
fn listed_as(connection: &Connection, state: &str) -> Value {
    loop {
        let listed = next(connection, "sessions");
        if listed["sessions"][0]["state"] == state {
            return listed["sessions"][0].clone();
        }
    }
}

#[test]
fn the_list_says_what_each_agent_does_and_keeps_one_that_failed() {
    let scratch = Scratch::new("state");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let started = listed_as(&client, "idle");
    assert!(started["since"].as_u64().is_some());
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    client.send(&relay::attach(&session)).unwrap();
    next(&client, "snapshot");
    let send =
        |id: &str, command: Value| client.send(&relay::request(&session, id, command)).unwrap();

    send("1", json!({"type": "run"}));
    let working = listed_as(&client, "working");
    send("2", json!({"type": "ask", "tag": "q1"}));
    let waiting = listed_as(&client, "waiting");
    assert!(waiting["since"].as_u64() >= working["since"].as_u64());
    // Answered, the run goes on.
    let answer = relay::answer_to(&session, "q1", &pi_rpc::UiAnswer::Confirmed(true));
    client.send(&answer).unwrap();
    listed_as(&client, "working");
    send("3", json!({"type": "settle"}));
    listed_as(&client, "idle");

    // An agent that fails stays listed, with why, and can't be attached.
    send("4", json!({"type": "crash"}));
    let failed = listed_as(&client, "error");
    assert_eq!(failed["id"], session.as_str());
    assert_eq!(failed["error"], "the agent exited with code 3");
    let second = scratch.client();
    second.send(&relay::attach(&session)).unwrap();
    let refused = next(&second, "error");
    assert!(
        refused["message"]
            .as_str()
            .unwrap()
            .starts_with("that session's agent stopped"),
        "{refused}"
    );
    // Closing it only unlists it.
    second.send(&relay::close(&session)).unwrap();
    loop {
        let listed = next(&second, "sessions");
        if listed["sessions"].as_array().unwrap().is_empty() {
            break;
        }
    }
}

/// The next `sessions`, its first entry once it matches `holds`.
fn listed_where(connection: &Connection, holds: impl Fn(&Value) -> bool) -> Value {
    loop {
        let listed = next(connection, "sessions");
        if holds(&listed) {
            return listed;
        }
    }
}

#[test]
fn a_session_closed_with_undo_runs_hidden_until_attached_again_or_its_time_ends() {
    let scratch = Scratch::new("undo");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    let saved = scratch.0.join("state").join("sessions.json");

    // Closed with an undo window: its agent keeps running, listed as
    // closed (out of every sidebar), and no longer saved for a restart.
    // A long window: the attach below lands within it however slow the
    // machine.
    client.send(&relay::close_undoable(&session, 60)).unwrap();
    let hidden = listed_where(&client, |l| l["sessions"][0]["closed"] == true);
    assert_eq!(hidden["sessions"][0]["id"], session.as_str());
    assert_eq!(hidden["sessions"][0]["state"], "idle");
    assert!(
        !std::fs::read_to_string(&saved)
            .unwrap_or_default()
            .contains(&session)
    );

    // Attached again within the window: the same agent, the close undone.
    // The list and the snapshot come from threads of their own.
    client.send(&relay::attach(&session)).unwrap();
    let (mut snapshot, mut listed) = (None, None);
    while snapshot.is_none() || listed.is_none() {
        let message = plain::first_message(&client, Duration::from_secs(10))
            .unwrap_or_else(|| panic!("attached: {snapshot:?}, listed: {listed:?}"));
        match message["type"].as_str() {
            Some("snapshot") => snapshot = Some(message),
            Some("sessions") if message["sessions"][0].get("closed").is_none() => {
                listed = Some(message);
            }
            _ => {}
        }
    }
    assert_eq!(snapshot.unwrap()["messages"][0]["content"], "hello");
    assert_eq!(listed.unwrap()["sessions"][0]["id"], session.as_str());
    assert!(std::fs::read_to_string(&saved).unwrap().contains(&session));

    // Closed again and left alone: once the window ends its agent stops.
    client.send(&relay::detach(&session)).unwrap();
    next(&client, "detached");
    client.send(&relay::close_undoable(&session, 1)).unwrap();
    listed_where(&client, |l| l["sessions"][0]["closed"] == true);
    listed_where(&client, |l| l["sessions"] == json!([]));
    client.send(&relay::attach(&session)).unwrap();
    assert_eq!(
        next(&client, "error")["message"],
        "there is no such session"
    );

    // A window longer than the server keeps closed sessions is refused.
    client
        .send(&relay::open("o2", project.to_str().unwrap()))
        .unwrap();
    let other = next(&client, "opened")["session"].clone();
    client
        .send(&json!({"type": "close", "session": other, "undo": 601}))
        .unwrap();
    assert_eq!(
        next(&client, "error")["message"],
        "undo must be a whole number of seconds from 1 to 600"
    );
}

#[test]
fn an_attach_or_a_restart_within_the_undo_window_keeps_the_agent_past_its_end() {
    let scratch = Scratch::new("kept");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let cwd = project.to_str().unwrap();
    let client = scratch.client();
    let open = |id: &str| {
        client.send(&relay::open(id, cwd)).unwrap();
        next(&client, "opened")["session"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let (attached, restarted) = (open("o1"), open("o2"));
    // Each undo goes right behind its close: the server reads them one
    // after the other, well within the window, whatever the test's pace.
    client.send(&relay::close_undoable(&attached, 2)).unwrap();
    client.send(&relay::attach(&attached)).unwrap();
    client.send(&relay::close_undoable(&restarted, 2)).unwrap();
    client
        .send(&relay::restart(&restarted, cwd, None, None))
        .unwrap();
    next(&client, "snapshot");
    // Past the first window's end: neither agent was stopped by it.
    std::thread::sleep(Duration::from_millis(2_500));
    // The lists announced so far, out of the way.
    while client.incoming().try_recv().is_ok() {}
    client.send(&json!({"type": "list"})).unwrap();
    let listed = next(&client, "sessions");
    let sessions = listed["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 2, "{listed}");
    assert!(
        sessions.iter().all(|s| s.get("closed").is_none()),
        "{listed}"
    );
    // Both saved again for the server's next run.
    let saved = std::fs::read_to_string(scratch.0.join("state").join("sessions.json")).unwrap();
    assert!(
        saved.contains(&attached) && saved.contains(&restarted),
        "{saved}"
    );
    client.send(&relay::attach(&restarted)).unwrap();
    next(&client, "snapshot");
    for (id, session) in [("a", &attached), ("r", &restarted)] {
        client
            .send(&relay::request(session, id, json!({"type": "get_state"})))
            .unwrap();
        let response = next(&client, "response");
        assert_eq!(response["id"], id);
        assert_eq!(response["record"]["success"], true);
    }
}

/// A close with undo from one client while another follows the session
/// only lets go of the closing client: the agent keeps running, listed,
/// for the other, past the window.
#[test]
fn a_close_with_undo_while_another_client_follows_only_detaches_the_closing_one() {
    let scratch = Scratch::new("shared");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let (closing, other) = (scratch.client(), scratch.client());
    closing
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&closing, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    for client in [&closing, &other] {
        client.send(&relay::attach(&session)).unwrap();
        next(client, "snapshot");
    }

    closing.send(&relay::close_undoable(&session, 1)).unwrap();
    // Past the window: the agent still runs, listed and not closed.
    std::thread::sleep(Duration::from_millis(1_500));
    while other.incoming().try_recv().is_ok() {}
    other.send(&json!({"type": "list"})).unwrap();
    let listed = next(&other, "sessions");
    assert_eq!(listed["sessions"][0]["id"], session.as_str(), "{listed}");
    assert!(listed["sessions"][0].get("closed").is_none(), "{listed}");
    other
        .send(&relay::request(&session, "s", json!({"type": "get_state"})))
        .unwrap();
    assert_eq!(next(&other, "response")["record"]["success"], true);
    // The closing client was let go of.
    assert_eq!(next(&closing, "detached")["session"], session.as_str());
}

#[test]
fn a_restarted_server_brings_its_sessions_back_with_their_ids_and_conversations() {
    let scratch = Scratch::new("restore");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let gone = scratch.project().join("gone");
    std::fs::create_dir_all(&gone).unwrap();
    let client = scratch.client();
    let open = |id: &str, folder: &Path| {
        client
            .send(&relay::open(id, folder.to_str().unwrap()))
            .unwrap();
        next(&client, "opened")["session"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let session = open("o1", &project);
    open("o2", &gone);
    assert_eq!(session.len(), 16, "{session}");
    // Its conversation file is saved once the agent names it.
    let saved = scratch.0.join("state").join("sessions.json");
    let conversation = project.join("conversation.jsonl");
    for _ in 0..200 {
        let text = std::fs::read_to_string(&saved).unwrap_or_default();
        if text.matches("conversation.jsonl").count() == 2 {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    assert!(scratch.command("stop").output().unwrap().status.success());
    drop(client);
    std::fs::remove_dir_all(&gone).unwrap();

    // Started again: the same id, its conversation resumed, said to be
    // restored until it runs; the one whose folder is gone is dropped.
    let client = scratch.client();
    client.send(&json!({"type": "list"})).unwrap();
    let listed = next(&client, "sessions");
    let entries = listed["sessions"].as_array().unwrap();
    assert_eq!(entries.len(), 1, "{listed}");
    assert_eq!(entries[0]["id"], session.as_str());
    assert_eq!(entries[0]["title"], "project");
    assert_eq!(entries[0]["restored"], true);
    client.send(&relay::attach(&session)).unwrap();
    let snapshot = next(&client, "snapshot");
    assert_eq!(
        snapshot["messages"][0]["content"],
        format!("resumed {}", conversation.display())
    );
    client
        .send(&relay::request(&session, "1", json!({"type": "run"})))
        .unwrap();
    let working = listed_as(&client, "working");
    assert_eq!(working.get("restored"), None);

    // A new session never gets an id used before.
    client
        .send(&relay::open("o3", project.to_str().unwrap()))
        .unwrap();
    let fresh = next(&client, "opened")["session"].clone();
    assert_ne!(fresh, session.as_str());
}

#[test]
fn a_local_client_chooses_how_an_agent_starts_and_restarts_it_under_the_same_id() {
    let scratch = Scratch::new("launch");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    let prompt = scratch.0.join("instructions.md");
    let launch = relay::Launch {
        env: vec![("GENTLE_UI_MODE".into(), "chosen".into())],
        system_prompt: Some(prompt.to_string_lossy().into_owned()),
        ..relay::Launch::default()
    };
    client
        .send(&relay::open_with(
            "o1",
            project.to_str().unwrap(),
            &launch,
            None,
        ))
        .unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    client.send(&relay::attach(&session)).unwrap();
    // The server's own gentle-shell, with the tab's variable and the app's
    // instructions.
    assert_eq!(
        next(&client, "snapshot")["messages"][0]["content"],
        format!("chosen prompt={}", prompt.display())
    );

    // A server has no window: Agent UI events reach the agent.
    let event = json!({"type": "prompt", "message": "/gentle-ui:event {}"});
    client.send(&relay::request(&session, "e1", event)).unwrap();
    assert_eq!(next(&client, "response")["record"]["success"], true);

    // Started again, the same way, resuming its conversation: the client is
    // told, attaches again and gets the new agent.
    let conversation = project.join("conversation.jsonl");
    client
        .send(&relay::restart(
            &session,
            project.to_str().unwrap(),
            None,
            conversation.to_str(),
        ))
        .unwrap();
    assert_eq!(
        next(&client, "detached")["reason"],
        "the session's agent restarted"
    );
    client.send(&relay::attach(&session)).unwrap();
    assert_eq!(
        next(&client, "snapshot")["messages"][0]["content"],
        format!("resumed {}", conversation.display())
    );
    client.send(&json!({"type": "list"})).unwrap();
    let listed = next(&client, "sessions");
    assert_eq!(listed["sessions"].as_array().unwrap().len(), 1, "{listed}");
    assert_eq!(listed["sessions"][0]["id"], session.as_str());
    assert_eq!(listed["sessions"][0]["state"], "idle");
    // The launch is saved, for a restart of the server.
    let saved = std::fs::read_to_string(scratch.0.join("state").join("sessions.json")).unwrap();
    assert!(saved.contains("GENTLE_UI_MODE"), "{saved}");
}

/// The pid of `session`'s agent, as the stand-in says it, asked by `client`
/// (attached to it) with request `id`.
fn agent_pid(client: &Connection, session: &str, id: &str) -> Value {
    client
        .send(&relay::request(session, id, json!({"type": "pid"})))
        .unwrap();
    let pid = next(client, "response")["record"]["data"]["pid"].clone();
    assert!(pid.as_u64().is_some_and(|pid| pid > 0), "{pid}");
    pid
}

/// A client on this machine (the app, whose `gentle-secret`
/// looks for the tab whose agent a command runs under) is told the pid of
/// the session's agent in each snapshot, the new agent's after a restart;
/// a client over the tailnet, even the machine's owner, never is.
#[test]
fn only_this_machines_clients_learn_the_agent_pid_and_a_restart_gives_the_new_one() {
    let scratch = Scratch::new("pid");
    let tailscale = stand_in_tailscale(&scratch);
    tailnet_status(&scratch, json!(null));
    tailnet_caller(&scratch, 7);
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--tailnet={port}"))
        .env("GENTLE_SHELL_TAILSCALE", &tailscale)
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let local = scratch.client();
    local
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&local, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    local.send(&relay::attach(&session)).unwrap();
    let first = next(&local, "snapshot")["pid"].clone();
    assert_eq!(first, agent_pid(&local, &session, "p1"));

    local
        .send(&relay::restart(
            &session,
            project.to_str().unwrap(),
            None,
            None,
        ))
        .unwrap();
    next(&local, "detached");
    local.send(&relay::attach(&session)).unwrap();
    let second = next(&local, "snapshot")["pid"].clone();
    assert_eq!(second, agent_pid(&local, &session, "p2"));
    assert_ne!(second, first, "the restarted agent is another process");

    let (owner, greeted) = dial_tailnet(port).unwrap();
    assert!(greeted.unwrap().is_some());
    owner.send(&relay::attach(&session)).unwrap();
    let snapshot = next(&owner, "snapshot");
    assert_eq!(snapshot["messages"][0]["content"], "hello");
    assert_eq!(snapshot.get("pid"), None, "{snapshot}");
}

#[test]
fn a_paired_device_never_learns_the_agent_pid() {
    use pi_rpc::remote::{Identity, PairingLink};

    let scratch = Scratch::new("paired-pid");
    let client = scratch.client();
    let setting = relay::HostSetting {
        enabled: true,
        address: "127.0.0.1".parse().unwrap(),
        port: free_port(),
    };
    client.send(&relay::host(Some(&setting))).unwrap();
    let hosting = relay::parse_hosting(&next(&client, "hosting")).unwrap();
    assert_eq!(hosting.error, None);
    client.send(&relay::pair("p1", "localhost")).unwrap();
    let link = PairingLink::parse(next(&client, "pairing")["link"].as_str().unwrap()).unwrap();
    let identity = Identity::load_or_create(&scratch.0.join("device")).unwrap();
    let (_shown, device) = pairing_in_background(&link, "Laptop", &identity);
    let request = asked(&client);
    client.send(&relay::confirm(&request.key)).unwrap();
    let device = device
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();

    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let cwd = project.to_str().unwrap();
    client.send(&relay::open("o1", cwd)).unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    client.send(&relay::attach(&session)).unwrap();
    assert!(next(&client, "snapshot")["pid"].as_u64().is_some());
    device.send(&relay::attach(&session)).unwrap();
    let snapshot = next(&device, "snapshot");
    assert_eq!(snapshot["messages"][0]["content"], "hello");
    assert_eq!(snapshot.get("pid"), None, "{snapshot}");

    client
        .send(&relay::restart(&session, cwd, None, None))
        .unwrap();
    next(&device, "detached");
    device.send(&relay::attach(&session)).unwrap();
    let snapshot = next(&device, "snapshot");
    assert_eq!(snapshot.get("pid"), None, "{snapshot}");
}

/// The server's variables `session`'s agent got, as the stand-in says
/// them, asked by `client` (attached to it) with request `id`.
fn agent_env(client: &Connection, session: &str, id: &str) -> (String, String) {
    client
        .send(&relay::request(session, id, json!({"type": "env"})))
        .unwrap();
    let data = next(client, "response")["record"]["data"].clone();
    let text = |field: &str| data[field].as_str().unwrap_or_default().to_string();
    (text("endpoint"), text("secret"))
}

/// A session opened by `client` in the scratch project, attached to it
/// (taking secrets or not); its id.
fn opened_and_attached(scratch: &Scratch, client: &Connection, secrets: bool) -> String {
    let project = scratch.project().join("project");
    client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    attach(client, &session, secrets);
    session
}

/// `client` attaches to `session`, taking secrets or not, and has its
/// snapshot.
fn attach(client: &Connection, session: &str, secrets: bool) {
    let attach = if secrets {
        relay::attach_taking_secrets(session)
    } else {
        relay::attach(session)
    };
    client.send(&attach).unwrap();
    next(client, "snapshot");
}

/// A `gentle-secret` command: a client of the server's local endpoint, as
/// the agent's variables name it, past `hello`.
fn asker(endpoint: &str) -> Connection {
    let socket = std::os::unix::net::UnixStream::connect(endpoint).unwrap();
    let connection = Connection::plain(Stream::Unix(socket), "asker".into()).unwrap();
    plain::greet(&connection, Duration::from_secs(10))
        .unwrap()
        .expect("hello");
    connection
}

/// Every message `client` gets until the response to a request it sends
/// now to `session` (which it follows): what came before it.
fn until_answered(client: &Connection, session: &str, id: &str) -> Vec<Value> {
    client
        .send(&relay::request(session, id, json!({"type": "ping"})))
        .unwrap();
    let mut seen = Vec::new();
    loop {
        let message = plain::first_message(client, Duration::from_secs(10)).expect("no answer");
        if message["type"] == "response" && message["id"] == id {
            return seen;
        }
        seen.push(message);
    }
}

/// Every message `asker` gets until the answer to a `list` it sends now.
fn until_listed(asker: &Connection) -> Vec<Value> {
    asker.send(&json!({"type": "list"})).unwrap();
    let mut seen = Vec::new();
    loop {
        let message = plain::first_message(asker, Duration::from_secs(10)).expect("no list");
        if message["type"] == "sessions" {
            return seen;
        }
        seen.push(message);
    }
}

const SECRET_REQUEST: &str = r#"{"op":"ask","title":"Secret requested"}"#;

/// An agent the server starts gets the server's endpoint and
/// `<session>:<token>`, a new token each time its agent starts again; the
/// old agent's token asks nothing any more.
#[test]
fn an_agent_gets_its_servers_endpoint_and_a_token_renewed_on_restart() {
    let scratch = Scratch::new("secret-env");
    let client = scratch.client();
    let session = opened_and_attached(&scratch, &client, false);
    let (endpoint, secret) = agent_env(&client, &session, "e1");
    assert_eq!(
        Path::new(&endpoint),
        scratch.0.join("state").join("server.sock")
    );
    let (named, token) = relay::server_secret(&secret).expect("<session>:<token>");
    assert_eq!(named, session);
    assert_eq!(token.len(), 64, "{token}");
    assert!(token.chars().all(|c| c.is_ascii_hexdigit()), "{token}");

    let project = scratch.project().join("project");
    client
        .send(&relay::restart(
            &session,
            project.to_str().unwrap(),
            None,
            None,
        ))
        .unwrap();
    next(&client, "detached");
    attach(&client, &session, true);
    let (again, renewed) = agent_env(&client, &session, "e2");
    assert_eq!(again, endpoint);
    let (named, new_token) = relay::server_secret(&renewed).unwrap();
    assert_eq!(named, session);
    assert_ne!(new_token, token, "a restart renews the token");

    let old = asker(&endpoint);
    let request: Value = serde_json::from_str(SECRET_REQUEST).unwrap();
    old.send(&relay::secret_ask(&session, token, "1", &request))
        .unwrap();
    assert_eq!(next(&old, "error")["id"], "1");
    let seen = until_answered(&client, &session, "p1");
    assert!(seen.iter().all(|m| m["type"] != "secret"), "{seen:?}");
}

/// A request with the agent's token reaches only the
/// attachments of its session that take secrets; the first answer goes to
/// the asker alone and the others are told it's gone; a later answer is
/// dropped; a wrong token, or another session's, shows nothing. The answer
/// never reaches another client, the log or the server's files.
#[test]
fn a_secret_reaches_only_attachments_taking_secrets_and_its_first_answer_only_the_asker() {
    const CANARY: &str = "CANARY-ROUTE-zq8";
    let scratch = Scratch::new("secret-route");
    let first = scratch.client();
    let session = opened_and_attached(&scratch, &first, true);
    let second = scratch.client();
    attach(&second, &session, true);
    let watcher = scratch.client();
    attach(&watcher, &session, false);
    // Another session, followed by a client that takes secrets.
    let elsewhere = scratch.client();
    let other = opened_and_attached(&scratch, &elsewhere, true);
    let (endpoint, secret) = agent_env(&first, &session, "e1");
    let (_, token) = relay::server_secret(&secret).unwrap();
    let request: Value = serde_json::from_str(SECRET_REQUEST).unwrap();

    let wrong = asker(&endpoint);
    let last = if token.ends_with('0') { "1" } else { "0" };
    let forged = format!("{}{last}", &token[..63]);
    wrong
        .send(&relay::secret_ask(&session, &forged, "w1", &request))
        .unwrap();
    assert_eq!(next(&wrong, "error")["id"], "w1");
    wrong
        .send(&relay::secret_ask(&other, token, "w2", &request))
        .unwrap();
    assert_eq!(next(&wrong, "error")["id"], "w2");
    for (client, followed) in [(&first, &session), (&elsewhere, &other)] {
        let seen = until_answered(client, followed, "p0");
        assert!(seen.iter().all(|m| m["type"] != "secret"), "{seen:?}");
    }

    let asking = asker(&endpoint);
    asking
        .send(&relay::secret_ask(&session, token, "1", &request))
        .unwrap();
    let shown = next(&first, "secret");
    assert_eq!(shown["session"], session.as_str());
    assert_eq!(shown["request"], request);
    let id = shown["id"].as_str().unwrap().to_string();
    assert_eq!(next(&second, "secret")["id"], id.as_str());

    let answer = json!({"ok": {"value": CANARY, "toggle": false}});
    first
        .send(&relay::secret_answer(&session, &id, &answer))
        .unwrap();
    let answered = next(&asking, "secret_answer");
    assert_eq!(answered["id"], "1");
    assert_eq!(answered["answer"], answer);
    assert_eq!(next(&second, "secret_gone")["id"], id.as_str());

    // A second answer is dropped: the asker hears nothing more of it.
    let late = json!({"ok": {"value": "late", "toggle": false}});
    second
        .send(&relay::secret_answer(&session, &id, &late))
        .unwrap();
    let after = until_listed(&asking);
    assert!(
        after.iter().all(|m| m["type"] != "secret_answer"),
        "{after:?}"
    );

    // Nobody else saw the question or the answer.
    for (client, followed) in [(&watcher, &session), (&elsewhere, &other)] {
        let seen = until_answered(client, followed, "p1");
        assert!(seen.iter().all(|m| m["type"] != "secret"), "{seen:?}");
        assert!(!format!("{seen:?}").contains(CANARY), "{seen:?}");
    }
    // Nor the server's log and files.
    drop((first, second, watcher, elsewhere, asking));
    let _ = scratch.command("stop").output();
    let mut folders = vec![scratch.0.join("state")];
    while let Some(dir) = folders.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else if let Ok(bytes) = std::fs::read(&path) {
                let text = String::from_utf8_lossy(&bytes);
                assert!(
                    !text.contains(CANARY),
                    "{} holds the answer",
                    path.display()
                );
            }
        }
    }
}

/// An asker that leaves ends the request for every
/// attachment asked; a request whose every attachment asked leaves keeps
/// waiting (the session reads `waiting`) and is shown again to the next
/// one taking secrets, whose answer goes to the asker.
#[test]
fn a_secret_ends_when_its_asker_goes_and_waits_when_everyone_asked_leaves() {
    let scratch = Scratch::new("secret-end");
    let client = scratch.client();
    let session = opened_and_attached(&scratch, &client, false);
    let (endpoint, secret) = agent_env(&client, &session, "e1");
    let (_, token) = relay::server_secret(&secret).unwrap();
    let request: Value = serde_json::from_str(SECRET_REQUEST).unwrap();

    // The asker goes: the attachment asked is told.
    let shower = scratch.client();
    attach(&shower, &session, true);
    let leaving = asker(&endpoint);
    leaving
        .send(&relay::secret_ask(&session, token, "2", &request))
        .unwrap();
    let id = next(&shower, "secret")["id"].clone();
    listed_as(&client, "waiting");
    drop(leaving);
    assert_eq!(next(&shower, "secret_gone")["id"], id);
    listed_as(&client, "idle");

    // Every attachment asked leaves: it is gone for them, and waits.
    let asking = asker(&endpoint);
    asking
        .send(&relay::secret_ask(&session, token, "3", &request))
        .unwrap();
    let id = next(&shower, "secret")["id"].clone();
    listed_as(&client, "waiting");
    shower.send(&relay::detach(&session)).unwrap();
    assert_eq!(next(&shower, "secret_gone")["id"], id);
    let after = until_listed(&asking);
    assert!(
        after.iter().all(|m| m["type"] != "secret_answer"),
        "{after:?}"
    );
    asking.send(&json!({"type": "list"})).unwrap();
    let listed = next(&asking, "sessions");
    assert_eq!(listed["sessions"][0]["state"], "waiting", "{listed}");

    // Back, it is shown it again, and its answer goes to the asker.
    attach(&shower, &session, true);
    let shown = next(&shower, "secret");
    assert_eq!(shown["request"], request);
    let answer = json!({"ok": {"cancelled": true}});
    shower
        .send(&relay::secret_answer(
            &session,
            shown["id"].as_str().unwrap(),
            &answer,
        ))
        .unwrap();
    let answered = next(&asking, "secret_answer");
    assert_eq!(
        (&answered["id"], &answered["answer"]),
        (&json!("3"), &answer)
    );
    listed_as(&client, "idle");
}

/// With no client taking secrets attached, a request waits
/// instead of failing: the session reads `waiting` (over a run: it comes
/// back to `working` once the request ends), `capabilities` still answers
/// at once, and the request is shown to each client that attaches taking
/// secrets while it waits, whose answer reaches the asker.
#[test]
fn a_secret_nobody_shows_waits_reads_waiting_and_is_shown_to_whoever_attaches() {
    let (scratch, client, session, endpoint, token, request) = ready_to_ask("secret-wait");
    client
        .send(&relay::request(&session, "r1", json!({"type": "run"})))
        .unwrap();
    listed_as(&client, "working");

    let asking = asker(&endpoint);
    asking
        .send(&relay::secret_ask(&session, &token, "1", &request))
        .unwrap();
    let waiting = listed_as(&client, "waiting");
    assert_eq!(waiting["id"], session.as_str());
    let before = until_listed(&asking);
    assert!(
        before.iter().all(|m| m["type"] != "secret_answer"),
        "{before:?}"
    );

    // `capabilities` never waits, and isn't something to wait for.
    let probing = asker(&endpoint);
    probing
        .send(&relay::secret_ask(
            &session,
            &token,
            "c1",
            &json!({"op": "capabilities"}),
        ))
        .unwrap();
    let answered = next(&probing, "secret_answer");
    assert_eq!(answered["id"], "c1");
    assert_eq!(
        answered["answer"],
        json!({"ok": {"version": 1, "ops": ["ask", "confirm"], "toggles": true}})
    );

    // Whoever attaches taking secrets is shown it, after its snapshot; a
    // client that doesn't take them never is.
    let watcher = scratch.client();
    attach(&watcher, &session, false);
    let first = scratch.client();
    attach(&first, &session, true);
    let shown = next(&first, "secret");
    assert_eq!(shown["session"], session.as_str());
    assert_eq!(shown["request"], request);
    let id = shown["id"].as_str().unwrap().to_string();
    let second = scratch.client();
    attach(&second, &session, true);
    assert_eq!(next(&second, "secret")["id"], id.as_str());

    // A later opt-in's answer counts.
    let answer = json!({"ok": {"value": "LATE-OPT-IN", "toggle": false}});
    second
        .send(&relay::secret_answer(&session, &id, &answer))
        .unwrap();
    let answered = next(&asking, "secret_answer");
    assert_eq!(
        (&answered["id"], &answered["answer"]),
        (&json!("1"), &answer)
    );
    assert_eq!(next(&first, "secret_gone")["id"], id.as_str());
    listed_as(&client, "working");
    let seen = until_answered(&watcher, &session, "p1");
    assert!(
        seen.iter()
            .all(|m| !m["type"].as_str().unwrap().starts_with("secret")),
        "{seen:?}"
    );
}

/// A request waiting for nobody ends when its asker leaves: the
/// session reads what it did before, and a client attaching later isn't
/// shown it.
#[test]
fn a_secret_waiting_for_nobody_ends_when_its_asker_leaves() {
    let (scratch, client, session, endpoint, token, request) = ready_to_ask("secret-left");
    let asking = asker(&endpoint);
    asking
        .send(&relay::secret_ask(&session, &token, "1", &request))
        .unwrap();
    listed_as(&client, "waiting");
    drop(asking);
    listed_as(&client, "idle");
    let late = scratch.client();
    attach(&late, &session, true);
    let seen = until_answered(&late, &session, "p1");
    assert!(seen.iter().all(|m| m["type"] != "secret"), "{seen:?}");
}

/// What `client` hears of secret `id` until it is gone: the
/// `secret_answered` that came before its `secret_gone`, if one did.
fn answered_then_gone(client: &Connection, id: &str) -> Option<Value> {
    let mut answered = None;
    loop {
        let m = plain::first_message(client, Duration::from_secs(10)).expect("no secret_gone");
        if m["id"] != id {
            continue;
        }
        match m["type"].as_str() {
            Some("secret_answered") => answered = Some(m),
            Some("secret_gone") => return answered,
            _ => {}
        }
    }
}

/// Whether nothing of a secret reached `client` (following `session`) by
/// the time a request it sends now is answered.
fn heard_no_secret(client: &Connection, session: &str, id: &str) -> Vec<Value> {
    until_answered(client, session, id)
        .into_iter()
        .filter(|m| m["type"].as_str().unwrap_or_default().starts_with("secret"))
        .collect()
}

/// Over the tailnet only the machine's owner takes and
/// answers a session's secrets. Someone let in by
/// `--tailnet-allow-identified` is never shown one, even asking to, and its
/// answer is refused naming only the session and id. The owner's answer
/// reaches the asker, and the session's other clients taking secrets are
/// told it was answered from the owner's machine as Tailscale names it
/// (whatever the client calls itself), never what; the owner is told when
/// this computer answered.
#[test]
fn over_the_tailnet_only_the_owner_takes_and_answers_secrets() {
    const CANARY: &str = "CANARY-TAILNET-tn4";
    let scratch = Scratch::new("secret-tailnet");
    let tailscale = stand_in_tailscale(&scratch);
    tailnet_status(&scratch, json!(null));
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--tailnet={port}"))
        .arg("--tailnet-allow-identified")
        .env("GENTLE_SHELL_TAILSCALE", &tailscale)
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    let session = opened_and_attached(&scratch, &client, false);
    let (endpoint, secret) = agent_env(&client, &session, "e1");
    let (_, token) = relay::server_secret(&secret).unwrap();
    let request: Value = serde_json::from_str(SECRET_REQUEST).unwrap();
    let desk = scratch.client();
    attach(&desk, &session, true);
    tailnet_caller(&scratch, 7);
    let (owner, greeted) = dial_tailnet(port).unwrap();
    assert!(greeted.unwrap().is_some());
    attach(&owner, &session, true);
    tailnet_caller(&scratch, 8);
    let (stranger, greeted) = dial_tailnet(port).unwrap();
    assert!(greeted.unwrap().is_some(), "let in as identified");
    attach(&stranger, &session, true);

    let asking = asker(&endpoint);
    asking
        .send(&relay::secret_ask(&session, token, "1", &request))
        .unwrap();
    let shown = next(&owner, "secret");
    assert_eq!(shown["request"], request);
    let id = shown["id"].as_str().unwrap().to_string();
    assert_eq!(next(&desk, "secret")["id"], id.as_str());
    let heard = heard_no_secret(&stranger, &session, "p1");
    assert!(heard.is_empty(), "{heard:?}");

    // The stranger's answer, to a request it never saw, is refused.
    let forged = json!({"ok": {"value": CANARY, "toggle": false}});
    stranger
        .send(&relay::secret_answer_by(
            &session,
            &id,
            &forged,
            relay::BY_THIS_COMPUTER,
        ))
        .unwrap();
    assert_eq!(
        next(&stranger, "error"),
        json!({"type": "error", "session": session, "id": id,
            "message": "only this machine's owner may answer a secret"})
    );
    let after = until_listed(&asking);
    assert!(
        after.iter().all(|m| m["type"] != "secret_answer"),
        "{after:?}"
    );

    // The owner's answer reaches the asker; the app hears who answered.
    let answer = json!({"ok": {"value": CANARY, "toggle": true}});
    owner
        .send(&relay::secret_answer_by(
            &session,
            &id,
            &answer,
            relay::BY_PHONE,
        ))
        .unwrap();
    let answered = next(&asking, "secret_answer");
    assert_eq!(
        (&answered["id"], &answered["answer"]),
        (&json!("1"), &answer)
    );
    assert_eq!(
        answered_then_gone(&desk, &id),
        Some(relay::secret_answered(&session, &id, "laptop"))
    );
    let heard = heard_no_secret(&owner, &session, "p2");
    assert!(heard.is_empty(), "the one who answered: {heard:?}");
    let heard = heard_no_secret(&stranger, &session, "p3");
    assert!(heard.is_empty(), "{heard:?}");

    // This computer answers: the owner hears it, the stranger nothing.
    asking
        .send(&relay::secret_ask(&session, token, "2", &request))
        .unwrap();
    let id = next(&owner, "secret")["id"].as_str().unwrap().to_string();
    assert_eq!(next(&desk, "secret")["id"], id.as_str());
    let cancelled = json!({"ok": {"cancelled": true}});
    desk.send(&relay::secret_answer(&session, &id, &cancelled))
        .unwrap();
    assert_eq!(next(&asking, "secret_answer")["answer"], cancelled);
    assert_eq!(
        answered_then_gone(&owner, &id),
        Some(relay::secret_answered(
            &session,
            &id,
            relay::BY_THIS_COMPUTER
        ))
    );
    let heard = heard_no_secret(&stranger, &session, "p4");
    assert!(heard.is_empty(), "{heard:?}");
    let heard = heard_no_secret(&client, &session, "p5");
    assert!(heard.is_empty(), "not taking secrets: {heard:?}");
}

/// A client of the server's endpoint that `session`'s agent started (it
/// descends from the agent), past `hello`: the stand-in runs
/// `gentle-shell-server stdio` on two FIFOs, which a `sh` this test starts
/// passes bytes to and from. `owner` follows `session`.
fn started_by_the_agent(scratch: &Scratch, owner: &Connection, session: &str) -> Connection {
    let dir = scratch.0.join("fifo");
    std::fs::create_dir_all(&dir).unwrap();
    let (input, output) = (dir.join("in"), dir.join("out"));
    let made = Command::new("mkfifo")
        .arg(&input)
        .arg(&output)
        .status()
        .unwrap();
    assert!(made.success());
    let bridge = json!({"type": "bridge", "server": SERVER, "dir": dir});
    owner
        .send(&relay::request(session, "bridge", bridge))
        .unwrap();
    assert_eq!(next(owner, "response")["id"], "bridge");
    // A background job's stdin is /dev/null unless redirected: fd 3 keeps
    // this test's pipe for it.
    let child = Command::new("sh")
        .args(["-c", r#"exec 3<&0; cat <&3 >"$1" & exec cat <"$2""#, "sh"])
        .arg(&input)
        .arg(&output)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let connection = Connection::plain(Stream::Child(child), "agent's".into()).unwrap();
    connection.send(&plain::hello()).unwrap();
    let hello = plain::first_message(&connection, Duration::from_secs(20)).expect("hello");
    plain::check_hello(&hello).unwrap();
    connection
}

/// A program one of the server's agents started may follow
/// a session but never take or answer its secrets: its `"secrets": true`
/// is refused with why (nothing attached), a request is never shown to it,
/// and its answer, even with the right id, is refused naming only the
/// session and id, so the asker never hears it. The app's client still
/// takes the request and its answer reaches the asker.
#[test]
fn a_program_an_agent_started_never_takes_or_answers_a_secret() {
    const CANARY: &str = "CANARY-AGENT-ag7";
    let scratch = Scratch::new("secret-agent");
    let desk = scratch.client();
    let session = opened_and_attached(&scratch, &desk, true);
    let (endpoint, secret) = agent_env(&desk, &session, "e1");
    let (_, token) = relay::server_secret(&secret).unwrap();
    let request: Value = serde_json::from_str(SECRET_REQUEST).unwrap();
    let spawned = started_by_the_agent(&scratch, &desk, &session);

    // Its offer is refused, not its attach: it follows the session without
    // secrets, told why right after its snapshot.
    spawned
        .send(&relay::attach_taking_secrets(&session))
        .unwrap();
    loop {
        let m = plain::first_message(&spawned, Duration::from_secs(10)).expect("no snapshot");
        assert_ne!(m["type"], "error", "{m}");
        if m["type"] == "snapshot" {
            break;
        }
    }
    assert_eq!(
        next(&spawned, "secrets_refused"),
        json!({"type": "secrets_refused", "session": session,
            "reason": "a process started by an agent may not take secrets"})
    );

    let asking = asker(&endpoint);
    asking
        .send(&relay::secret_ask(&session, token, "1", &request))
        .unwrap();
    let id = next(&desk, "secret")["id"].as_str().unwrap().to_string();
    let heard = heard_no_secret(&spawned, &session, "p1");
    assert!(heard.is_empty(), "{heard:?}");

    let forged = json!({"ok": {"approved": true, "value": CANARY}});
    spawned
        .send(&relay::secret_answer(&session, &id, &forged))
        .unwrap();
    let refused = next(&spawned, "error");
    assert_eq!(
        refused,
        json!({"type": "error", "session": session, "id": id,
            "message": "a process started by an agent may not answer a secret"})
    );
    let after = until_listed(&asking);
    assert!(
        after.iter().all(|m| m["type"] != "secret_answer"),
        "{after:?}"
    );

    let answer = json!({"ok": {"cancelled": true}});
    desk.send(&relay::secret_answer(&session, &id, &answer))
        .unwrap();
    assert_eq!(next(&asking, "secret_answer")["answer"], answer);
    let heard = heard_no_secret(&spawned, &session, "p2");
    assert!(heard.is_empty(), "{heard:?}");
}

/// A client that can't show a request (its dialog busy with another, no
/// tab for the session, its dialog dropped) answers it with an `{"error"}`:
/// that client declining, not the answer. It hears the request is gone,
/// the asker keeps waiting and the others still show it, whose answer
/// counts; when the last client showing it declines, that answer ends it.
/// A `bad_request` (the request itself is wrong, by the rules every client
/// checks) is the answer.
#[test]
fn a_clients_error_answer_declines_while_others_show_it_and_the_last_ones_ends_it() {
    let (scratch, client, session, endpoint, token, request) = ready_to_ask("secret-decline");
    let busy = scratch.client();
    attach(&busy, &session, true);
    let other = scratch.client();
    attach(&other, &session, true);
    let asking = asker(&endpoint);
    asking
        .send(&relay::secret_ask(&session, &token, "1", &request))
        .unwrap();
    let id = next(&busy, "secret")["id"].as_str().unwrap().to_string();
    assert_eq!(next(&other, "secret")["id"], id.as_str());

    let declined = json!({"error": {"kind": "busy", "message": "a dialog is already open"}});
    busy.send(&relay::secret_answer(&session, &id, &declined))
        .unwrap();
    assert_eq!(next(&busy, "secret_gone")["id"], id.as_str());
    let after = until_listed(&asking);
    assert!(
        after.iter().all(|m| m["type"] != "secret_answer"),
        "{after:?}"
    );
    let heard = heard_no_secret(&other, &session, "p1");
    assert!(heard.is_empty(), "the others still show it: {heard:?}");
    // The client that declined can't answer it any more.
    let late = json!({"ok": {"value": "FROM-THE-DECLINER", "toggle": false}});
    busy.send(&relay::secret_answer(&session, &id, &late))
        .unwrap();
    let after = until_listed(&asking);
    assert!(
        after.iter().all(|m| m["type"] != "secret_answer"),
        "{after:?}"
    );
    let answer = json!({"ok": {"value": "FROM-THE-OTHER", "toggle": false}});
    other
        .send(&relay::secret_answer(&session, &id, &answer))
        .unwrap();
    let answered = next(&asking, "secret_answer");
    assert_eq!(
        (&answered["id"], &answered["answer"]),
        (&json!("1"), &answer)
    );

    // The only client showing it declines: that answer ends it, or the
    // command would wait for a dialog nobody will show. Both clients leave
    // first and a fresh one attaches, so no other client is still there
    // to offer the request again to.
    busy.send(&relay::detach(&session)).unwrap();
    next(&busy, "detached");
    other.send(&relay::detach(&session)).unwrap();
    next(&other, "detached");
    let next_one = scratch.client();
    attach(&next_one, &session, true);
    asking
        .send(&relay::secret_ask(&session, &token, "2", &request))
        .unwrap();
    let id = next(&next_one, "secret")["id"]
        .as_str()
        .unwrap()
        .to_string();
    let closed = json!({"error": {"kind": "closed", "message": "the dialog was dropped"}});
    next_one
        .send(&relay::secret_answer(&session, &id, &closed))
        .unwrap();
    let answered = next(&asking, "secret_answer");
    assert_eq!(
        (&answered["id"], &answered["answer"]),
        (&json!("2"), &closed)
    );

    // A malformed request is everyone's `bad_request`: that is the answer.
    attach(&other, &session, true);
    asking
        .send(&relay::secret_ask(&session, &token, "3", &request))
        .unwrap();
    let id = next(&next_one, "secret")["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(next(&other, "secret")["id"], id.as_str());
    let wrong = json!({"error": {"kind": "bad_request", "message": "rows must be a list"}});
    next_one
        .send(&relay::secret_answer(&session, &id, &wrong))
        .unwrap();
    let answered = next(&asking, "secret_answer");
    assert_eq!(
        (&answered["id"], &answered["answer"]),
        (&json!("3"), &wrong)
    );
    assert_eq!(next(&other, "secret_gone")["id"], id.as_str());
    listed_as(&client, "idle");
}

/// A session holds at most four requests waiting: a fifth is answered
/// `busy` at once and shown to nobody; once one ends, another may wait.
#[test]
fn a_session_holds_at_most_four_waiting_secret_requests() {
    let (scratch, client, session, endpoint, token, request) = ready_to_ask("secret-cap");
    let mut askers = Vec::new();
    for n in 1..=4 {
        let asking = asker(&endpoint);
        asking
            .send(&relay::secret_ask(
                &session,
                &token,
                &n.to_string(),
                &request,
            ))
            .unwrap();
        // Its `list` is answered after its ask: the ask waits now.
        let seen = until_listed(&asking);
        assert!(
            seen.iter().all(|m| m["type"] != "secret_answer"),
            "{seen:?}"
        );
        askers.push(asking);
    }
    listed_as(&client, "waiting");
    let fifth = asker(&endpoint);
    fifth
        .send(&relay::secret_ask(&session, &token, "5", &request))
        .unwrap();
    let refused = next(&fifth, "secret_answer");
    assert_eq!(refused["id"], "5");
    assert_eq!(refused["answer"]["error"]["kind"], "busy", "{refused}");

    let shower = scratch.client();
    attach(&shower, &session, true);
    let mut shown = Vec::new();
    for _ in 0..4 {
        shown.push(next(&shower, "secret")["id"].as_str().unwrap().to_string());
    }
    let heard = heard_no_secret(&shower, &session, "p1");
    assert!(heard.is_empty(), "a fifth was shown: {heard:?}");
    // One ends: another may wait, and is shown.
    drop(askers.remove(0));
    assert_eq!(next(&shower, "secret_gone")["id"], shown[0].as_str());
    fifth
        .send(&relay::secret_ask(&session, &token, "6", &request))
        .unwrap();
    let again = next(&shower, "secret");
    assert!(!shown.contains(&again["id"].as_str().unwrap().to_string()));
}

/// A device the owner paired takes and answers a session's
/// secrets. The app is told it answered under the name it paired with
/// (whatever it calls itself), and the device is told when this computer
/// answered, by the name the app gave itself, made plain and short.
#[test]
fn a_paired_device_takes_and_answers_secrets_named_as_it_paired() {
    use pi_rpc::remote::{Identity, PairingLink};

    let scratch = Scratch::new("secret-named");
    let client = scratch.client();
    let setting = relay::HostSetting {
        enabled: true,
        address: "127.0.0.1".parse().unwrap(),
        port: free_port(),
    };
    client.send(&relay::host(Some(&setting))).unwrap();
    let hosting = relay::parse_hosting(&next(&client, "hosting")).unwrap();
    assert_eq!(hosting.error, None);
    client.send(&relay::pair("p1", "localhost")).unwrap();
    let link = PairingLink::parse(next(&client, "pairing")["link"].as_str().unwrap()).unwrap();
    let identity = Identity::load_or_create(&scratch.0.join("device")).unwrap();
    let (_shown, device) = pairing_in_background(&link, "Pixel 8", &identity);
    let request = asked(&client);
    client.send(&relay::confirm(&request.key)).unwrap();
    let device = device
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();

    let session = opened_and_attached(&scratch, &client, false);
    let (endpoint, secret) = agent_env(&client, &session, "e1");
    let (_, token) = relay::server_secret(&secret).unwrap();
    let request: Value = serde_json::from_str(SECRET_REQUEST).unwrap();
    let desk = scratch.client();
    attach(&desk, &session, true);
    attach(&device, &session, true);

    let asking = asker(&endpoint);
    asking
        .send(&relay::secret_ask(&session, token, "1", &request))
        .unwrap();
    let id = next(&device, "secret")["id"].as_str().unwrap().to_string();
    assert_eq!(next(&desk, "secret")["id"], id.as_str());
    let answer = json!({"ok": {"value": "CANARY-PAIRED-pd2", "toggle": false}});
    device
        .send(&relay::secret_answer_by(
            &session,
            &id,
            &answer,
            relay::BY_THIS_COMPUTER,
        ))
        .unwrap();
    let answered = next(&asking, "secret_answer");
    assert_eq!(
        (&answered["id"], &answered["answer"]),
        (&json!("1"), &answer)
    );
    assert_eq!(
        answered_then_gone(&desk, &id),
        Some(relay::secret_answered(&session, &id, "Pixel 8"))
    );

    asking
        .send(&relay::secret_ask(&session, token, "2", &request))
        .unwrap();
    let id = next(&device, "secret")["id"].as_str().unwrap().to_string();
    assert_eq!(next(&desk, "secret")["id"], id.as_str());
    let cancelled = json!({"ok": {"cancelled": true}});
    let named = "\u{202e}My desk\n\u{1b}[31m app, with a name far too long to show";
    desk.send(&relay::secret_answer_by(&session, &id, &cancelled, named))
        .unwrap();
    assert_eq!(next(&asking, "secret_answer")["answer"], cancelled);
    assert_eq!(
        answered_then_gone(&device, &id),
        Some(relay::secret_answered(
            &session,
            &id,
            "My desk [31m app, with a name far too lo"
        ))
    );
    let heard = heard_no_secret(&client, &session, "p1");
    assert!(heard.is_empty(), "not taking secrets: {heard:?}");
}

#[test]
fn an_agent_ui_outcome_reaches_only_the_client_whose_event_it_answers() {
    let scratch = Scratch::new("uievent");
    let project = scratch.project().join("project");
    let sender = scratch.client();
    sender
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&sender, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    sender.send(&relay::attach(&session)).unwrap();
    next(&sender, "snapshot");
    let other = scratch.client();
    other.send(&relay::attach(&session)).unwrap();
    next(&other, "snapshot");

    let event =
        json!({"type": "prompt", "message": "/gentle-ui:event {\"id\":\"s\",\"version\":1}"});
    sender.send(&relay::request(&session, "e1", event)).unwrap();
    let outcome = next(&sender, "event");
    assert_eq!(outcome["record"]["widgetKey"], "gentle-ui.outcome");
    let line: Value =
        serde_json::from_str(outcome["record"]["widgetLines"][0].as_str().unwrap()).unwrap();
    assert_eq!(line, json!({"id": "s", "ok": true}));

    // The other client gets its own answer, and never the outcome before.
    other
        .send(&relay::request(&session, "p1", json!({"type": "ping"})))
        .unwrap();
    loop {
        let message = plain::first_message(&other, Duration::from_secs(10)).expect("no answer");
        assert_ne!(message["type"], "event", "{message}");
        if message["type"] == "response" {
            break;
        }
    }
}

#[test]
fn a_bridge_ends_when_its_client_goes_while_attached_to_a_quiet_agent() {
    let scratch = Scratch::new("bridge");
    let project = scratch.project().join("project");
    let first = scratch.client();
    first
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&first, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();

    // A Desktop that crashed: its bridge's input ends while it follows an
    // agent that says nothing more.
    let mut bridge = scratch
        .command("stdio")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    {
        use std::io::{BufRead as _, Write as _};
        let mut input = bridge.stdin.take().unwrap();
        let mut output = std::io::BufReader::new(bridge.stdout.take().unwrap());
        writeln!(input, "{}", plain::hello()).unwrap();
        writeln!(input, "{}", relay::attach(&session)).unwrap();
        let mut line = String::new();
        while !line.contains("\"snapshot\"") {
            line.clear();
            assert!(output.read_line(&mut line).unwrap() > 0, "no snapshot");
        }
        drop(input);
        // Read on, so the bridge never waits on a full pipe.
        std::thread::spawn(move || while output.read_line(&mut line).is_ok_and(|n| n > 0) {});
    }
    let mut ended = None;
    for _ in 0..100 {
        ended = bridge.try_wait().unwrap();
        if ended.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if ended.is_none() {
        let _ = bridge.kill();
    }
    assert!(ended.is_some(), "the bridge outlived its client");
}

/// A loopback port nothing listens on, from 20000-29999 (no system hands
/// those out for port 0), so a parallel test can't take it first; each
/// call starts further on, so two tests of this run get different ones.
fn free_port() -> u16 {
    static CALLS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let call = CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let start = ((std::process::id() + call * 101) % 10_000) as u16;
    (0..10_000)
        .map(|step| 20_000 + (start + step * 7) % 10_000)
        .find(|port| std::net::TcpStream::connect(("127.0.0.1", *port)).is_err())
        .expect("a free port")
}

/// Pair `identity` with `link` on its own thread: the code the device shows
/// comes on the first receiver, the outcome on the second.
fn pairing_in_background(
    link: &pi_rpc::remote::PairingLink,
    name: &str,
    identity: &pi_rpc::remote::Identity,
) -> (
    std::sync::mpsc::Receiver<String>,
    std::sync::mpsc::Receiver<anyhow::Result<Connection>>,
) {
    let (shown, code) = std::sync::mpsc::channel();
    let (done, outcome) = std::sync::mpsc::channel();
    let (link, name, identity) = (link.clone(), name.to_string(), identity.clone());
    std::thread::spawn(move || {
        let paired = pi_rpc::remote::pair(&link, &name, &identity, move |code| {
            let _ = shown.send(code.to_string());
        });
        let _ = done.send(paired);
    });
    (code, outcome)
}

/// The device asking to pair, as the next `hosting` naming one says.
fn asked(client: &Connection) -> pi_rpc::remote::PairingRequest {
    loop {
        if let Some(request) = relay::parse_hosting(&next(client, "hosting"))
            .unwrap()
            .request
        {
            return request;
        }
    }
}

#[test]
fn a_device_pairs_with_the_server_and_only_this_machine_manages_pairing() {
    use pi_rpc::remote::{Identity, PairingLink};

    let scratch = Scratch::new("pairing");
    let client = scratch.client();
    let setting = relay::HostSetting {
        enabled: true,
        address: "127.0.0.1".parse().unwrap(),
        port: free_port(),
    };
    client.send(&relay::host(Some(&setting))).unwrap();
    let hosting = relay::parse_hosting(&next(&client, "hosting")).unwrap();
    assert_eq!(hosting.error, None);
    assert_eq!(hosting.listening.map(|a| a.port()), Some(setting.port));

    client.send(&relay::pair("p1", "localhost")).unwrap();
    let pairing = next(&client, "pairing");
    assert_eq!(pairing["id"], "p1");
    let link = PairingLink::parse(pairing["link"].as_str().unwrap()).unwrap();
    let identity = Identity::load_or_create(&scratch.0.join("phone")).unwrap();
    let (shown, phone) = pairing_in_background(&link, "Phone", &identity);

    // This machine is asked about the device, with the code the device
    // shows, and confirms it.
    let request = asked(&client);
    let code = shown.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(
        request,
        pi_rpc::remote::PairingRequest {
            name: "Phone".into(),
            key: identity.public_key(),
            code,
        }
    );
    client
        .send(&relay::confirm(&identity.public_key()))
        .unwrap();
    let phone = phone
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();
    // Told the new device, and no longer asked about it, in either order.
    let (mut devices, mut answered) = (Vec::new(), false);
    while devices.is_empty() || !answered {
        let message = plain::first_message(&client, Duration::from_secs(10)).expect("news");
        match message["type"].as_str() {
            Some("devices") => devices = relay::parse_devices(&message),
            Some("hosting") => answered = relay::parse_hosting(&message).unwrap().request.is_none(),
            _ => {}
        }
    }
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].name, "Phone");
    assert_eq!(devices[0].key, identity.public_key());

    // The device drives sessions like any client, but can't pair others,
    // change the host, or stop the server.
    phone.send(&json!({"type": "list"})).unwrap();
    next(&phone, "sessions");
    for message in [
        relay::pair("p2", "localhost"),
        relay::host(None),
        json!({"type": "devices"}),
        relay::revoke(&devices[0].key),
        relay::confirm(&devices[0].key),
        relay::deny(&devices[0].key),
    ] {
        phone.send(&message).unwrap();
        let error = next(&phone, "error");
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .contains("only a client on this machine"),
            "{error}"
        );
    }
    phone.send(&json!({"type": "stop_server"})).unwrap();
    phone.send(&json!({"type": "list"})).unwrap();
    next(&phone, "sessions");
    // Nor make a machine the host, or read or change its machine list.
    for message in [
        relay::make_host(&[]),
        relay::machines(),
        relay::put_machines(&[]),
        relay::step_down("ssh://me@vps"),
    ] {
        phone.send(&message).unwrap();
        let error = next(&phone, "error");
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .starts_with("a paired device may not"),
            "{error}"
        );
    }
    client.send(&relay::machines()).unwrap();
    assert!(!machines_of(&client).host);

    // The same setting again (the app sends it whenever it connects): the
    // device stays connected, and a code minted before can't pair.
    client.send(&relay::pair("p3", "localhost")).unwrap();
    let shown = next(&client, "pairing");
    let shown = PairingLink::parse(shown["link"].as_str().unwrap()).unwrap();
    client.send(&relay::host(Some(&setting))).unwrap();
    next(&client, "hosting");
    phone.send(&json!({"type": "list"})).unwrap();
    next(&phone, "sessions");
    let late = Identity::load_or_create(&scratch.0.join("late")).unwrap();
    assert!(pi_rpc::remote::pair(&shown, "Late", &late, |_| {}).is_err());

    // A device this machine denies is refused and not listed; confirming
    // one nobody asked for says so.
    client.send(&relay::pair("p4", "localhost")).unwrap();
    let fresh = PairingLink::parse(next(&client, "pairing")["link"].as_str().unwrap()).unwrap();
    let (_, stranger) = pairing_in_background(&fresh, "Stranger", &late);
    let request = asked(&client);
    client.send(&relay::deny(&request.key)).unwrap();
    let refused = stranger.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(
        format!("{:#}", refused.err().unwrap()).contains("declined"),
        "the denied device paired"
    );
    client.send(&relay::confirm(&request.key)).unwrap();
    assert_eq!(
        next(&client, "error")["message"],
        "no device is asking to pair with that key"
    );
    client.send(&json!({"type": "devices"})).unwrap();
    assert_eq!(relay::parse_devices(&next(&client, "devices")).len(), 1);

    // A restarted server listens again, and knows the device.
    assert!(scratch.command("stop").output().unwrap().status.success());
    drop((client, phone));
    let client = scratch.client();
    client.send(&relay::host(None)).unwrap();
    let hosting = relay::parse_hosting(&next(&client, "hosting")).unwrap();
    assert_eq!(hosting.listening.map(|a| a.port()), Some(setting.port));
    let phone =
        pi_rpc::remote::connect("127.0.0.1", setting.port, &link.fingerprint, &identity).unwrap();

    // Revoked, its connection closes.
    client.send(&relay::revoke(&identity.public_key())).unwrap();
    // (Its connecting sent the list too.)
    while !relay::parse_devices(&next(&client, "devices")).is_empty() {}
    let incoming = phone.incoming();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while incoming.recv_blocking().is_ok() {
        assert!(std::time::Instant::now() < deadline, "still open");
    }

    // Off, it stops listening.
    let off = relay::HostSetting {
        enabled: false,
        ..setting
    };
    client.send(&relay::host(Some(&off))).unwrap();
    let hosting = relay::parse_hosting(&next(&client, "hosting")).unwrap();
    assert_eq!(hosting.listening, None);
    assert!(
        pi_rpc::remote::connect("127.0.0.1", setting.port, &link.fingerprint, &identity).is_err()
    );
}

/// `gentle-shell-server list` as a person or a script runs it.
fn list(scratch: &Scratch, json: bool) -> std::process::Output {
    let mut command = scratch.command("list");
    if json {
        command.arg("--json");
    }
    command.output().unwrap()
}

#[test]
fn list_names_this_machines_sessions_and_fails_when_no_server_answers() {
    let scratch = Scratch::new("list");
    let none = list(&scratch, false);
    assert!(!none.status.success());
    let said = String::from_utf8_lossy(&none.stderr);
    assert!(said.contains("no server runs here"), "{said}");
    // It doesn't start one to answer.
    let status = scratch.command("status").output().unwrap();
    assert!(String::from_utf8_lossy(&status.stdout).starts_with("not running"));

    let client = scratch.client();
    let empty = list(&scratch, true);
    assert!(empty.status.success());
    assert_eq!(String::from_utf8_lossy(&empty.stdout).trim(), "[]");

    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let cwd = project.to_str().unwrap();
    client.send(&relay::open("o1", cwd)).unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    let listed = list(&scratch, true);
    assert!(listed.status.success());
    let listed: Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(
        listed,
        json!([{"id": session, "state": "idle", "title": "project", "cwd": cwd}])
    );
    let table = list(&scratch, false);
    assert!(table.status.success());
    let table = String::from_utf8_lossy(&table.stdout);
    let row = table.lines().find(|line| line.starts_with(&session));
    let row = row.unwrap_or_else(|| panic!("no row for {session}: {table}"));
    let columns: Vec<&str> = row.split_whitespace().collect();
    assert_eq!(columns, [session.as_str(), "idle", "project", cwd]);
}

/// `gentle-shell-server rpc <session>` as a Pi RPC client runs it: lines go
/// to its stdin, and each line of its stdout must be a JSON record.
struct Bridge {
    child: std::process::Child,
    input: Option<std::process::ChildStdin>,
    lines: std::sync::mpsc::Receiver<Value>,
}

impl Bridge {
    fn start(scratch: &Scratch, session: &str) -> Self {
        let mut child = scratch
            .command("rpc")
            .arg(session)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take();
        let output = std::io::BufReader::new(child.stdout.take().unwrap());
        let (sent, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            use std::io::BufRead as _;
            for line in output.lines() {
                let line = line.unwrap();
                let record = serde_json::from_str(&line)
                    .unwrap_or_else(|_| panic!("not a JSON record: {line}"));
                if sent.send(record).is_err() {
                    return;
                }
            }
        });
        Self {
            child,
            input,
            lines,
        }
    }

    fn send(&mut self, line: &str) {
        use std::io::Write as _;
        writeln!(self.input.as_mut().unwrap(), "{line}").unwrap();
    }

    /// The next line it writes, within ten seconds.
    fn next(&self) -> Value {
        self.lines
            .recv_timeout(Duration::from_secs(10))
            .expect("no line came")
    }

    fn close_input(&mut self) {
        drop(self.input.take());
    }

    /// How it ended, within ten seconds, and what it said on stderr.
    fn wait(mut self) -> (std::process::ExitStatus, String) {
        let mut status = None;
        for _ in 0..100 {
            status = self.child.try_wait().unwrap();
            if status.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let Some(status) = status else {
            let _ = self.child.kill();
            panic!("the bridge did not end");
        };
        let mut said = String::new();
        use std::io::Read as _;
        self.child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut said)
            .unwrap();
        (status, said)
    }
}

#[test]
fn rpc_speaks_pi_rpc_for_one_session_as_one_more_attachment() {
    let scratch = Scratch::new("rpc");
    let project = scratch.project().join("project");
    let first = scratch.client();
    first
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&first, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    first.send(&relay::attach(&session)).unwrap();
    next(&first, "snapshot");
    let ask = json!({"type": "ask", "tag": "q1"});
    first.send(&relay::request(&session, "r1", ask)).unwrap();
    next(&first, "response");

    let mut bridge = Bridge::start(&scratch, &session);
    // The question already open comes first, as Pi asks it; the
    // conversation doesn't (a client asks with get_messages).
    let asked = bridge.next();
    assert_eq!(asked["type"], "extension_ui_request", "{asked}");
    assert_eq!(asked["id"], "q1");
    assert_eq!(asked["method"], "confirm");

    // A command comes back under the client's own id.
    bridge.send(r#"{"id":"a","type":"get_state"}"#);
    let state = bridge.next();
    assert_eq!(state["type"], "response", "{state}");
    assert_eq!(state["id"], "a");
    assert_eq!(state["success"], true);
    assert_eq!(state["data"]["isStreaming"], false);

    // A line that isn't JSON gets Pi's parse error, and the bridge goes on.
    bridge.send("not json");
    let refused = bridge.next();
    assert_eq!(refused["type"], "response", "{refused}");
    assert_eq!(refused["command"], "parse");
    assert_eq!(refused["success"], false);
    assert!(refused.get("id").is_none(), "{refused}");
    assert!(
        refused["error"]
            .as_str()
            .unwrap()
            .starts_with("Failed to parse command: "),
        "{refused}"
    );
    // A command the server refuses is a failed response, under its id.
    bridge.send(r#"{"id":"c","type":"prompt","message":"/gentle:desktop {}"}"#);
    let refused = bridge.next();
    assert_eq!(refused["type"], "response", "{refused}");
    assert_eq!(refused["id"], "c");
    assert_eq!(refused["command"], "prompt");
    assert_eq!(refused["success"], false);
    assert_eq!(
        refused["error"],
        "Desktop channel requests are sent as desktop messages"
    );

    // The agent's records go out as it writes them.
    bridge.send(r#"{"id":"b","type":"ask","tag":"q2"}"#);
    let asked = bridge.next();
    assert_eq!(asked["type"], "extension_ui_request", "{asked}");
    assert_eq!(asked["id"], "q2");
    assert_eq!(bridge.next()["id"], "b");

    // Its answer to a question is the relay's answer: every client sees it
    // resolved.
    bridge.send(r#"{"type":"extension_ui_response","id":"q1","confirmed":true}"#);
    assert_eq!(next(&first, "resolved")["id"], "q1");

    // Its input ends: it detaches, and the agent runs on for the others.
    bridge.close_input();
    let (status, said) = bridge.wait();
    assert!(status.success(), "{status}: {said}");
    let listed: Value = serde_json::from_slice(&list(&scratch, true).stdout).unwrap();
    assert_eq!(listed[0]["id"], session.as_str(), "{listed}");
    first
        .send(&relay::request(
            &session,
            "r2",
            json!({"type": "get_state"}),
        ))
        .unwrap();
    assert_eq!(next(&first, "response")["id"], "r2");

    // Interrupted, it detaches too. Only the question still open comes.
    // Unix only: Windows has no SIGINT for it to catch.
    #[cfg(unix)]
    {
        let bridge = Bridge::start(&scratch, &session);
        assert_eq!(bridge.next()["id"], "q2");
        let interrupted = Command::new("kill")
            .args(["-INT", &bridge.child.id().to_string()])
            .status()
            .unwrap();
        assert!(interrupted.success());
        let (status, said) = bridge.wait();
        assert!(status.success(), "{status}: {said}");
    }

    // Input that ends right after a command still gets its response.
    let mut bridge = Bridge::start(&scratch, &session);
    bridge.send(r#"{"id":"d","type":"get_state"}"#);
    bridge.close_input();
    assert_eq!(bridge.next()["id"], "q2");
    assert_eq!(bridge.next()["id"], "d");
    let (status, said) = bridge.wait();
    assert!(status.success(), "{status}: {said}");

    // A session that ends ends its bridge, which says so.
    let bridge = Bridge::start(&scratch, &session);
    assert_eq!(bridge.next()["id"], "q2");
    first.send(&relay::close(&session)).unwrap();
    let (status, said) = bridge.wait();
    assert!(!status.success());
    assert!(
        said.contains(&format!(
            "session {session} ended: the session's agent stopped"
        )),
        "{said}"
    );
}

#[test]
fn rpc_to_a_session_that_is_not_there_fails_after_starting_the_server() {
    let scratch = Scratch::new("rpcx");
    let output = scratch.command("rpc").arg("nope").output().unwrap();
    assert!(!output.status.success());
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(said.contains("there is no such session"), "{said}");
    assert!(output.stdout.is_empty());
    let status = scratch.command("status").output().unwrap();
    assert!(String::from_utf8_lossy(&status.stdout).starts_with("running"));
}

/// A request to phone access on loopback `port` under `prefix`, as `tailscale serve`
/// forwards one when `login` is given: its status and JSON body (null when
/// it isn't JSON).
fn http(
    (port, prefix): (u16, &str),
    method: &str,
    target: &str,
    login: Option<&str>,
    body: Option<&Value>,
) -> (u16, Value) {
    use std::io::{Read as _, Write as _};
    let mut socket = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(40)))
        .unwrap();
    // As the client sends it.
    let kind = if body.is_some() {
        "Content-Type: application/json\r\n"
    } else {
        ""
    };
    let body = body.map(Value::to_string).unwrap_or_default();
    let login = login
        .map(|login| format!("Tailscale-User-Login: {login}\r\n"))
        .unwrap_or_default();
    write!(
        socket,
        "{method} /{prefix}{target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{login}{kind}\
         Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut answer = String::new();
    socket.read_to_string(&mut answer).unwrap();
    let (head, body) = answer.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    if target.starts_with("/api/") {
        assert!(head.contains("Cache-Control: no-store"), "{head}");
    }
    assert!(!head.contains("Access-Control"), "{head}");
    (status, serde_json::from_str(body).unwrap_or(Value::Null))
}

/// `request` as sent to phone access on loopback `port`: the answer, as
/// much of it as came within five seconds (empty when the connection was
/// closed or reset first).
fn raw(port: u16, request: &str) -> String {
    use std::io::{Read as _, Write as _};
    let mut socket = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let _ = socket.write_all(request.as_bytes());
    let mut answer = Vec::new();
    let _ = socket.read_to_end(&mut answer);
    String::from_utf8_lossy(&answer).into_owned()
}

/// A Server-Sent Events stream of phone access.
struct Events(std::io::BufReader<std::net::TcpStream>);

impl Events {
    fn open((port, prefix): (u16, &str), target: &str) -> Self {
        use std::io::{BufRead as _, Write as _};
        let mut socket = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        write!(
            socket,
            "GET /{prefix}{target} HTTP/1.1\r\nHost: localhost:{port}\r\n\r\n"
        )
        .unwrap();
        let mut reader = std::io::BufReader::new(socket);
        let mut head = String::new();
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" {
                break;
            }
            head.push_str(&line);
        }
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        assert!(head.contains("Content-Type: text/event-stream"), "{head}");
        Self(reader)
    }

    /// The next event's name and data.
    fn next(&mut self) -> (String, Value) {
        use std::io::BufRead as _;
        let (mut name, mut data) = (String::new(), Value::Null);
        loop {
            let mut line = String::new();
            assert!(self.0.read_line(&mut line).unwrap() > 0, "the stream ended");
            let line = line.trim_end_matches('\n');
            if let Some(event) = line.strip_prefix("event: ") {
                name = event.to_string();
            } else if let Some(json) = line.strip_prefix("data: ") {
                data = serde_json::from_str(json).unwrap();
            } else if line.is_empty() && !name.is_empty() {
                return (name, data);
            }
        }
    }

    /// The next event called `name`, others skipped.
    fn next_of(&mut self, name: &str) -> Value {
        loop {
            let (event, data) = self.next();
            if event == name {
                return data;
            }
        }
    }

    /// [`Self::next_of`], failing once `within` has passed without it:
    /// keep-alives (every 15 seconds) don't keep it waiting.
    fn next_of_within(&mut self, name: &str, within: Duration) -> Value {
        use std::io::BufRead as _;
        let until = std::time::Instant::now() + within;
        let (mut event, mut data) = (String::new(), Value::Null);
        loop {
            assert!(
                std::time::Instant::now() < until,
                "no {name} came within {within:?}"
            );
            let mut line = String::new();
            assert!(self.0.read_line(&mut line).unwrap() > 0, "the stream ended");
            let line = line.trim_end_matches('\n');
            if let Some(named) = line.strip_prefix("event: ") {
                event = named.to_string();
            } else if let Some(json) = line.strip_prefix("data: ") {
                data = serde_json::from_str(json).unwrap();
            } else if line.is_empty() && !event.is_empty() {
                if event == name {
                    return data;
                }
                event.clear();
            }
        }
    }
}

/// How phone access stands, from the next `hosting`.
fn web_of(connection: &Connection) -> relay::WebStatus {
    relay::WebStatus::parse(&next(connection, "hosting")).expect("hosting says web")
}

/// Phone access on the host: the machines with their sessions, a session's
/// snapshot then its records, commands and answers through the hub, and
/// starting a session in a folder browsed there.
#[test]
fn phone_access_streams_machines_and_sessions_and_drives_them() {
    let scratch = Scratch::new("web");
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .arg("--web-local")
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    let web = web_of(&client);
    assert_eq!((web.on, web.port, web.error), (true, port, None));
    let port = (port, web.prefix.as_str());
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let project = project.to_str().unwrap();
    client.send(&relay::open("o1", project)).unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();

    // The client.
    let (status, _) = http(port, "GET", "/", None, None);
    assert_eq!(status, 200);

    // This machine, the host, with its session.
    let mut events = Events::open(port, "/api/events");
    let this = loop {
        let machines = events.next_of("machines");
        let this = machines[0].clone();
        if this["sessions"][0]["id"] == session.as_str() {
            break this;
        }
    };
    assert_eq!(this["id"], "this");
    assert_eq!(
        (&this["host"], &this["status"], &this["os"]),
        (
            &json!(true),
            &json!("connected"),
            &json!(std::env::consts::OS)
        )
    );
    assert!(this["lastSeen"].is_u64(), "{this}");
    let listed = &this["sessions"][0];
    assert_eq!(
        (&listed["title"], &listed["cwd"], &listed["state"]),
        (&json!("project"), &json!(project), &json!("idle"))
    );
    assert_eq!(
        (&listed["error"], &listed["restored"]),
        (&json!(null), &json!(false))
    );
    assert!(listed["since"].is_u64());

    // Its snapshot, then its records.
    let mut viewing = Events::open(
        port,
        &format!("/api/session?machine=this&session={session}"),
    );
    let snapshot = viewing.next_of("snapshot");
    assert_eq!(snapshot["messages"][0]["content"], "hello");
    assert_eq!(snapshot["questions"], json!([]));
    assert_eq!(snapshot["state"]["isStreaming"], false);
    // The hub reaches this machine's sessions as a local client, but
    // the phone never learns an agent's pid.
    assert_eq!(snapshot.get("pid"), None, "{snapshot}");

    let command = |command: Value| {
        let body = json!({"machine": "this", "session": session, "command": command});
        http(port, "POST", "/api/command", None, Some(&body))
    };
    let (status, state) = command(json!({"type": "get_state"}));
    assert_eq!(status, 200);
    assert_eq!(state["success"], true);
    assert!(
        state["data"]["sessionFile"]
            .as_str()
            .unwrap()
            .ends_with("conversation.jsonl")
    );
    assert_eq!(command(json!({"type": "run"})).1["success"], true);
    assert_eq!(viewing.next_of("record")["type"], "agent_start");
    // The machines say it works.
    loop {
        if events.next_of("machines")[0]["sessions"][0]["state"] == "working" {
            break;
        }
    }

    // A question, answered from the phone.
    assert_eq!(
        command(json!({"type": "ask", "tag": "q1"})).1["success"],
        true
    );
    let asked = viewing.next_of("record");
    assert_eq!(
        (&asked["type"], &asked["id"]),
        (&json!("extension_ui_request"), &json!("q1"))
    );
    let answer = |answer: Value| {
        let mut body = json!({"machine": "this", "session": session, "id": "q1"});
        body.as_object_mut()
            .unwrap()
            .extend(answer.as_object().unwrap().clone());
        http(port, "POST", "/api/answer", None, Some(&body))
    };
    assert_eq!(
        answer(json!({"value": "x"})),
        (
            200,
            json!({"error": "that answer does not fit the question"})
        )
    );
    assert_eq!(
        answer(json!({"confirmed": true})),
        (200, json!({"ok": true}))
    );
    assert_eq!(viewing.next_of("resolved"), json!({"id": "q1"}));

    // A command with no stream open attaches for itself.
    drop(viewing);
    assert_eq!(command(json!({"type": "get_state"})).1["success"], true);
    // A refusal is a failed response.
    let refused = command(json!({"type": "prompt", "message": "/gentle:desktop {}"}));
    assert_eq!((refused.0, &refused.1["success"]), (200, &json!(false)));

    // A Desktop request, answered by the session's extension; only those
    // offered to the phone.
    let desktop = |method: &str, params: Value| {
        let body =
            json!({"machine": "this", "session": session, "method": method, "params": params});
        http(port, "POST", "/api/desktop", None, Some(&body))
    };
    let (status, jobs) = desktop("list_jobs", json!({}));
    assert_eq!(status, 200, "{jobs}");
    assert_eq!(
        (&jobs["ok"], &jobs["data"]["jobs"]),
        (&json!(true), &json!([]))
    );
    assert_eq!(desktop("set_config", json!({})).0, 403);

    // Notifications: the key to subscribe with, a subscription kept and
    // dropped, and a yes/no question approved from a notification.
    let (status, push) = http(port, "GET", "/api/push", None, None);
    assert_eq!(status, 200, "{push}");
    let key = push["key"].as_str().unwrap().to_string();
    assert_eq!((key.len(), push["subscribed"].clone()), (87, json!(false)));
    let subscription = json!({"endpoint": "https://push.invalid/send/1", "keys": {
        "p256dh": key, "auth": "BTBZMqHH6r4Tts7J_aSIgg"}});
    let body = json!({"subscribe": subscription});
    assert_eq!(
        http(port, "POST", "/api/push", None, Some(&body)).1,
        json!({"ok": true})
    );
    let kept = http(
        port,
        "GET",
        "/api/push?endpoint=https%3A%2F%2Fpush.invalid%2Fsend%2F1",
        None,
        None,
    )
    .1;
    assert_eq!(kept["subscribed"], true);
    let body = json!({"subscribe": {"endpoint": "http://push.invalid/x", "keys": {}}});
    assert_eq!(http(port, "POST", "/api/push", None, Some(&body)).0, 400);
    let body = json!({"unsubscribe": "https://push.invalid/send/1"});
    assert_eq!(
        http(port, "POST", "/api/push", None, Some(&body)).1,
        json!({"ok": true})
    );
    let approve = |id: &str, confirmed: bool| {
        let body = json!({"machine": "this", "session": session, "id": id, "confirmed": confirmed});
        http(port, "POST", "/api/approve", None, Some(&body))
    };
    let stale = json!({"error": "that question was answered or replaced; open the session"});
    assert_eq!(approve("q1", true).1, stale);
    // A test goes to the phone that asked only, and says when it failed.
    let body = json!({"test": "https://push.invalid/send/1"});
    assert_eq!(
        http(port, "POST", "/api/push", None, Some(&body)).1["error"],
        "this phone isn't subscribed"
    );
    assert_eq!(
        command(json!({"type": "ask", "tag": "q9"})).1["success"],
        true
    );
    loop {
        if events.next_of("machines")[0]["sessions"][0]["state"] == "waiting" {
            break;
        }
    }
    // Only the question the notification named: never another one.
    assert_eq!(approve("q8", true).1, stale);
    assert_eq!(approve("q9", false), (200, json!({"ok": true})));
    assert_eq!(approve("q9", false).1, stale, "answered once");
    assert_eq!(desktop("get_config", json!({"store": "settings"})).0, 403);

    // A message with an image may be larger than any other request.
    let image = "A".repeat(1_200_000);
    let sent = command(
        json!({"type": "prompt", "message": "look", "images": [{"type": "image", "mimeType": "image/png", "data": image}]}),
    );
    assert_eq!((sent.0, &sent.1["success"]), (200, &json!(true)));
    // Anywhere else, a body that large is refused before it is read.
    {
        use std::io::{Read as _, Write as _};
        let mut socket = std::net::TcpStream::connect(("127.0.0.1", port.0)).unwrap();
        write!(
            socket,
            "POST /{}/api/open HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\n\
             Content-Length: 2000000\r\n\r\n",
            port.1, port.0
        )
        .unwrap();
        let mut answer = String::new();
        let _ = socket.read_to_string(&mut answer);
        assert!(answer.starts_with("HTTP/1.1 413"), "{answer}");
    }

    // A folder, and a session started there.
    let (status, folder) = http(
        port,
        "GET",
        &format!(
            "/api/browse?machine=this&path={}",
            project.replace('/', "%2F")
        ),
        None,
        None,
    );
    assert_eq!(status, 200);
    assert_eq!(
        (&folder["type"], &folder["path"]),
        (&json!("folder"), &json!(project))
    );
    let (status, opened) = http(
        port,
        "POST",
        "/api/open",
        None,
        Some(&json!({"machine": "this", "cwd": project})),
    );
    assert_eq!(status, 200);
    let second = opened["session"].as_str().unwrap().to_string();
    assert_ne!(second, session);
    loop {
        let machines = events.next_of("machines");
        let sessions = machines[0]["sessions"].as_array().unwrap().clone();
        if sessions.iter().any(|s| s["id"] == second.as_str()) {
            break;
        }
    }

    // What isn't there says so.
    let (status, missing) = http(port, "GET", "/api/browse?machine=nope", None, None);
    assert_eq!(status, 404);
    assert!(missing["error"].is_string());
    let mut gone = Events::open(port, "/api/session?machine=this&session=nope");
    assert_eq!(gone.next_of("ended")["reason"], "there is no such session");
    assert_eq!(http(port, "GET", "/nothing", None, None).0, 404);
    assert_eq!(http(port, "GET", "/api/command", None, None).0, 405);

    // Closed from the phone while the phone still reads it: its agent
    // stops and it leaves the list.
    let mut reading = Events::open(port, &format!("/api/session?machine=this&session={second}"));
    reading.next_of("snapshot");
    let target = json!({"machine": "this", "session": second});
    assert_eq!(
        http(port, "POST", "/api/close", None, Some(&target)),
        (200, json!({"ok": true}))
    );
    assert!(reading.next_of("ended")["reason"].is_string());
    for _ in 0..50 {
        let machines = events.next_of("machines");
        let sessions = machines[0]["sessions"].as_array().unwrap().clone();
        if sessions.iter().all(|s| s["id"] != second.as_str()) {
            return;
        }
    }
    panic!("the closed session is still listed");
}

/// Every event `events` gets until its next `record`: their names and data.
fn until_record(events: &mut Events) -> Vec<(String, Value)> {
    let mut seen = Vec::new();
    loop {
        let (name, data) = events.next();
        if name == "record" {
            return seen;
        }
        seen.push((name, data));
    }
}

/// A phone following a session through the hub is shown
/// that session's `gentle-secret` requests, and only that phone: its
/// answers reach the asking command with the JSON the desktop dialog
/// gives; the hub answers `capabilities` itself and refuses an op the phone
/// can't show; a request answered elsewhere or whose asker left is gone
/// from the phone. The answer reaches no other client, log or file.
#[test]
fn phone_access_answers_a_secret_only_for_the_session_it_follows() {
    const CANARY: &str = "CANARY-PHONE-ph9";
    // A phone's secret events come at once, or never.
    const PHONE_WAIT: Duration = Duration::from_secs(20);
    let scratch = Scratch::new("web-secret");
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .arg("--web-local")
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    let web = web_of(&client);
    let port = (port, web.prefix.as_str());
    let session = opened_and_attached(&scratch, &client, false);
    let elsewhere = scratch.client();
    let other = opened_and_attached(&scratch, &elsewhere, false);
    // This machine's app shows the session's secrets too.
    let desk = scratch.client();
    attach(&desk, &session, true);

    let mut phone = Events::open(
        port,
        &format!("/api/session?machine=this&session={session}"),
    );
    phone.next_of("snapshot");
    let mut other_phone = Events::open(port, &format!("/api/session?machine=this&session={other}"));
    other_phone.next_of("snapshot");
    let (endpoint, secret) = agent_env(&client, &session, "e1");
    let (_, token) = relay::server_secret(&secret).unwrap();
    let answer = |id: &str, answer: Value| {
        let mut body = json!({"machine": "this", "session": session, "id": id});
        body.as_object_mut()
            .unwrap()
            .extend(answer.as_object().unwrap().clone());
        http(port, "POST", "/api/secret", None, Some(&body))
    };
    let asking = asker(&endpoint);
    let ask = |id: &str, request: &Value| {
        asking
            .send(&relay::secret_ask(&session, token, id, request))
            .unwrap();
    };

    // `capabilities` needs nobody: the server answers it, as the desktop
    // dialog would; an op the phone can't show is refused by the hub.
    ask("c1", &json!({"op": "capabilities"}));
    let answered = loop {
        let answered = next(&asking, "secret_answer");
        // This machine's app may answer it as well; the first wins.
        if answered["id"] == "c1" {
            break answered;
        }
    };
    assert_eq!(
        answered["answer"],
        json!({"ok": {"version": 1, "ops": ["ask", "confirm"], "toggles": true}})
    );
    // Only the phone takes this one: the app's attachment leaves first.
    desk.send(&relay::detach(&session)).unwrap();
    next(&desk, "detached");
    ask("b1", &json!({"op": "eval", "title": "x"}));
    let refused = next(&asking, "secret_answer");
    assert_eq!(refused["id"], "b1");
    assert_eq!(refused["answer"]["error"]["kind"], "bad_request");

    // A masked value: the phone sees the request as asked, under the
    // server's id, never the token.
    let request = json!({"op": "ask", "title": "Secret requested",
        "rows": [{"label": "Name", "value": "prod-db"},
            {"label": "Command that will receive this secret on stdin",
             "value": "  ssh host \\\n    ./tool create-tenant", "block": true}],
        "fieldLabel": "Secret:",
        "toggle": {"label": "Also save to the vault as \"prod-db\"", "suggested": true}});
    ask("1", &request);
    let shown = phone.next_of_within("secret", PHONE_WAIT);
    assert_eq!(shown["request"], request);
    let id = shown["id"].as_str().unwrap().to_string();
    assert_eq!(shown, json!({"id": id, "request": request}));
    assert!(!shown.to_string().contains(token));
    // An answer that doesn't fit an `ask`, or names another session, goes
    // nowhere.
    assert_eq!(answer(&id, json!({"approved": true})).0, 400);
    assert_eq!(answer(&id, json!({"value": 7})).0, 400);
    let body = json!({"machine": "this", "session": other, "id": id, "value": "x"});
    let (status, wrong) = http(port, "POST", "/api/secret", None, Some(&body));
    assert_eq!(status, 200);
    assert!(wrong["error"].is_string(), "{wrong}");
    assert_eq!(
        answer(&id, json!({"value": CANARY, "toggle": true})),
        (200, json!({"ok": true}))
    );
    let answered = next(&asking, "secret_answer");
    assert_eq!(answered["id"], "1");
    assert_eq!(
        answered["answer"],
        json!({"ok": {"value": CANARY, "toggle": true}})
    );
    let (status, again) = answer(&id, json!({"value": "late"}));
    assert_eq!(status, 200);
    assert!(again["error"].is_string(), "{again}");
    assert!(!again.to_string().contains("late"), "{again}");

    // An empty value, or Cancel, is `cancelled`.
    for (n, given) in [
        json!({"value": "", "toggle": true}),
        json!({"cancelled": true}),
    ]
    .into_iter()
    .enumerate()
    {
        let asked = format!("x{n}");
        ask(&asked, &request);
        let id = phone.next_of_within("secret", PHONE_WAIT)["id"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(answer(&id, given), (200, json!({"ok": true})));
        let answered = next(&asking, "secret_answer");
        assert_eq!(answered["id"], asked.as_str());
        assert_eq!(answered["answer"], json!({"ok": {"cancelled": true}}));
    }

    // Running a command with a stored secret: approve or reject.
    let confirm = json!({"op": "confirm", "title": "Run with vault secret",
        "rows": [{"label": "Command", "value": "deploy --env prod", "block": true}],
        "question": "Run this command with the vault secret on its stdin?",
        "approveLabel": "Run", "rejectLabel": "Reject", "defaultAnswer": "approve"});
    for approved in [false, true] {
        ask("2", &confirm);
        let shown = phone.next_of_within("secret", PHONE_WAIT);
        assert_eq!(shown["request"], confirm);
        let id = shown["id"].as_str().unwrap().to_string();
        assert_eq!(answer(&id, json!({"value": "x"})).0, 400);
        assert_eq!(
            answer(&id, json!({"approved": approved})),
            (200, json!({"ok": true}))
        );
        let answered = next(&asking, "secret_answer");
        assert_eq!(answered["answer"], json!({"ok": {"approved": approved}}));
    }

    // An ask that offers no checkbox: whatever the phone says, `toggle` is
    // false.
    let bare = json!({"op": "ask", "title": "Secret requested", "fieldLabel": "Secret:"});
    ask("t1", &bare);
    let id = phone.next_of_within("secret", PHONE_WAIT)["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        answer(&id, json!({"value": "NO-BOX", "toggle": true})),
        (200, json!({"ok": true}))
    );
    let answered = next(&asking, "secret_answer");
    assert_eq!(answered["id"], "t1");
    assert_eq!(
        answered["answer"],
        json!({"ok": {"value": "NO-BOX", "toggle": false}})
    );

    // Answered on the computer: gone from the phone.
    attach(&desk, &session, true);
    ask("3", &request);
    let id = phone.next_of_within("secret", PHONE_WAIT)["id"]
        .as_str()
        .unwrap()
        .to_string();
    let on_desk = next(&desk, "secret")["id"].as_str().unwrap().to_string();
    let cancelled = json!({"ok": {"cancelled": true}});
    desk.send(&relay::secret_answer(&session, &on_desk, &cancelled))
        .unwrap();
    // The phone hears who answered, before the card goes.
    assert_eq!(
        phone.next_of_within("secret_answered", PHONE_WAIT),
        json!({"id": id, "by": "this computer"})
    );
    assert_eq!(
        phone.next_of_within("secret_gone", PHONE_WAIT),
        json!({"id": id})
    );
    assert_eq!(next(&asking, "secret_answer")["answer"], cancelled);
    // Answered on the phone: gone from the computer, and from another tab
    // of the phone following the same session, which has its own id for it.
    let mut tab = Events::open(
        port,
        &format!("/api/session?machine=this&session={session}"),
    );
    tab.next_of("snapshot");
    ask("4", &request);
    let id = phone.next_of_within("secret", PHONE_WAIT)["id"]
        .as_str()
        .unwrap()
        .to_string();
    let on_desk = next(&desk, "secret")["id"].as_str().unwrap().to_string();
    let in_tab = tab.next_of_within("secret", PHONE_WAIT)["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(in_tab, id);
    assert_eq!(
        answer(&in_tab, json!({"cancelled": true})),
        (200, json!({"ok": true}))
    );
    // The computer and the phone's other tab hear it was the phone.
    assert_eq!(
        answered_then_gone(&desk, &on_desk),
        Some(relay::secret_answered(&session, &on_desk, "Phone"))
    );
    assert_eq!(
        phone.next_of_within("secret_answered", PHONE_WAIT),
        json!({"id": id, "by": "Phone"})
    );
    assert_eq!(
        phone.next_of_within("secret_gone", PHONE_WAIT),
        json!({"id": id})
    );
    assert!(answer(&id, json!({"cancelled": true})).1["error"].is_string());
    next(&asking, "secret_answer");
    drop(tab);
    // Its asker gone: gone from the phone, and answering it does nothing.
    let leaving = asker(&endpoint);
    leaving
        .send(&relay::secret_ask(&session, token, "5", &request))
        .unwrap();
    let id = phone.next_of_within("secret", PHONE_WAIT)["id"]
        .as_str()
        .unwrap()
        .to_string();
    drop(leaving);
    assert_eq!(
        phone.next_of_within("secret_gone", PHONE_WAIT),
        json!({"id": id})
    );
    assert!(answer(&id, json!({"cancelled": true})).1["error"].is_string());

    // Its session restarted: the server ends the phone's attachment, and the
    // request is gone from the phone before its stream ends.
    ask("6", &request);
    let id = phone.next_of_within("secret", PHONE_WAIT)["id"]
        .as_str()
        .unwrap()
        .to_string();
    let project = scratch.project().join("project");
    client
        .send(&relay::restart(
            &session,
            project.to_str().unwrap(),
            None,
            None,
        ))
        .unwrap();
    let mut gone = false;
    loop {
        let (name, data) = phone.next();
        gone |= name == "secret_gone" && data == json!({"id": id});
        if name == "ended" {
            break;
        }
    }
    assert!(
        gone,
        "the phone never heard the restarted session's request is gone"
    );
    let answered = next(&asking, "secret_answer");
    assert_eq!(answered["id"], "6");
    assert_eq!(answered["answer"]["error"]["kind"], "closed");

    // The phone following the other session saw none of it.
    let run = json!({"machine": "this", "session": other, "command": {"type": "run"}});
    assert_eq!(http(port, "POST", "/api/command", None, Some(&run)).0, 200);
    let seen = until_record(&mut other_phone);
    assert!(
        seen.iter().all(|(name, _)| !name.starts_with("secret")),
        "{seen:?}"
    );
    assert!(!format!("{seen:?}").contains(CANARY), "{seen:?}");

    // Nor the server's log and files.
    drop((phone, other_phone, client, elsewhere, desk, asking));
    let _ = scratch.command("stop").output();
    let mut folders = vec![scratch.0.join("state")];
    while let Some(dir) = folders.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else if let Ok(bytes) = std::fs::read(&path) {
                let text = String::from_utf8_lossy(&bytes);
                assert!(
                    !text.contains(CANARY),
                    "{} holds the answer",
                    path.display()
                );
            }
        }
    }
}

/// A request asked while no phone has the session open (its
/// screen off) waits: the machines the phone and its notifications read
/// say the session is `waiting`, with nothing of the request; once the
/// phone opens the session, the request comes after its snapshot, and the
/// phone's answer reaches the asker; the session reads `idle` again.
#[test]
fn phone_access_shows_a_secret_that_waited_once_the_phone_opens_the_session() {
    const PHONE_WAIT: Duration = Duration::from_secs(20);
    const TITLE: &str = "REQ-CANARY-WAIT";
    let scratch = Scratch::new("web-secret-wait");
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .arg("--web-local")
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    let web = web_of(&client);
    let port = (port, web.prefix.as_str());
    let session = opened_and_attached(&scratch, &client, false);
    let (endpoint, secret) = agent_env(&client, &session, "e1");
    let (_, token) = relay::server_secret(&secret).unwrap();
    let mut events = Events::open(port, "/api/events");
    let state_of = |machines: &Value| {
        machines[0]["sessions"]
            .as_array()
            .and_then(|sessions| sessions.iter().find(|s| s["id"] == session.as_str()))
            .map(|s| s["state"].clone())
    };
    while state_of(&events.next_of_within("machines", PHONE_WAIT)) != Some(json!("idle")) {}

    let request = json!({"op": "ask", "title": TITLE, "fieldLabel": "Secret:"});
    let asking = asker(&endpoint);
    asking
        .send(&relay::secret_ask(&session, token, "1", &request))
        .unwrap();
    let waiting = loop {
        let machines = events.next_of_within("machines", PHONE_WAIT);
        if state_of(&machines) == Some(json!("waiting")) {
            break machines;
        }
    };
    assert!(!waiting.to_string().contains(TITLE), "{waiting}");
    let before = until_listed(&asking);
    assert!(
        before.iter().all(|m| m["type"] != "secret_answer"),
        "{before:?}"
    );

    let mut phone = Events::open(
        port,
        &format!("/api/session?machine=this&session={session}"),
    );
    phone.next_of("snapshot");
    let shown = phone.next_of_within("secret", PHONE_WAIT);
    assert_eq!(shown["request"], request);
    let id = shown["id"].as_str().unwrap().to_string();
    let body =
        json!({"machine": "this", "session": session, "id": id, "value": "PHONE", "toggle": false});
    assert_eq!(
        http(port, "POST", "/api/secret", None, Some(&body)),
        (200, json!({"ok": true}))
    );
    let answered = next(&asking, "secret_answer");
    assert_eq!(answered["id"], "1");
    assert_eq!(
        answered["answer"],
        json!({"ok": {"value": "PHONE", "toggle": false}})
    );
    while state_of(&events.next_of_within("machines", PHONE_WAIT)) != Some(json!("idle")) {}
}

/// Through `tailscale serve`, only this machine's owner in Tailscale gets
/// in; without its header, nobody unless `--web-local`; never a page that
/// names another host.
#[test]
fn phone_access_lets_in_only_the_owner_through_tailscale_serve() {
    let scratch = Scratch::new("webauth");
    let tailscale = stand_in_tailscale(&scratch);
    tailnet_status(&scratch, json!(null));
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .env("GENTLE_SHELL_TAILSCALE", &tailscale)
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    let web = web_of(&client);
    assert_eq!(web.error, None);
    let phone = (port, web.prefix.as_str());

    // The API without the prefix: nothing there, even for the owner.
    let owner = Some("me@example.com");
    let (status, _) = http((port, "api"), "GET", "/browse", owner, None);
    assert_eq!(status, 404);
    let browse = "/api/browse?machine=this";
    let (status, refused) = http(phone, "GET", browse, Some("user8@example.com"), None);
    assert_eq!(status, 403);
    assert_eq!(
        refused["error"],
        "user8@example.com is not this machine's owner in Tailscale"
    );
    let (status, _) = http(phone, "GET", browse, None, None);
    assert_eq!(status, 403);
    assert_eq!(http(phone, "GET", "/", None, None).0, 403);
    let (status, folder) = http(phone, "GET", browse, Some("me@example.com"), None);
    assert_eq!((status, &folder["type"]), (200, &json!("folder")));

    // A page elsewhere renamed to loopback is not this machine.
    use std::io::{Read as _, Write as _};
    let mut socket = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(
        socket,
        "GET /{}{browse} HTTP/1.1\r\nHost: evil.example:{port}\r\n\
         Tailscale-User-Login: me@example.com\r\n\r\n",
        web.prefix
    )
    .unwrap();
    let mut answer = String::new();
    socket.read_to_string(&mut answer).unwrap();
    assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");

    // Named as this machine on its tailnet, as tailscale serve does: in;
    // as another machine of the tailnet: not.
    let named = |host: &str| {
        raw(
            port,
            &format!(
                "GET /{}{browse} HTTP/1.1\r\nHost: {host}\r\n\
                 Tailscale-User-Login: me@example.com\r\n\r\n",
                web.prefix
            ),
        )
    };
    let answer = named("box.tail1234.ts.net");
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    let answer = named("other.tail1234.ts.net");
    assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");
}

/// A request a page of another site could send is refused before it does
/// anything: a body that isn't JSON, or another site's `Origin` or
/// `Sec-Fetch-Site`; a body is read only once the head is let in, and only
/// with a `Content-Length`.
#[test]
fn phone_access_refuses_what_a_page_elsewhere_sends_and_reads_a_body_only_once_let_in() {
    let scratch = Scratch::new("webcsrf");
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .arg("--web-local")
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    let web = web_of(&client);
    assert_eq!(web.error, None);
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let body = json!({"machine": "this", "cwd": project}).to_string();
    let open = |headers: &str| {
        raw(
            port,
            &format!(
                "POST /{}/api/open HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{headers}\
                 Content-Length: {}\r\n\r\n{body}",
                web.prefix,
                body.len()
            ),
        )
    };
    let started = || {
        let listed = list(&scratch, true);
        assert!(listed.status.success(), "{listed:?}");
        serde_json::from_slice::<Value>(&listed.stdout).unwrap()
    };
    let json = "Content-Type: application/json\r\n";

    // A form's text/plain, which a page elsewhere sends without asking.
    let answer = open("Content-Type: text/plain\r\n");
    assert!(answer.starts_with("HTTP/1.1 415"), "{answer}");
    let answer = open("");
    assert!(answer.starts_with("HTTP/1.1 415"), "{answer}");
    // Another site's page.
    let answer = open(&format!("{json}Origin: https://evil.example\r\n"));
    assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");
    let answer = open(&format!("{json}Sec-Fetch-Site: cross-site\r\n"));
    assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");
    assert_eq!(started(), json!([]), "no agent started");
    // A link from elsewhere still opens the app: a GET changes nothing.
    let page = raw(
        port,
        &format!(
            "GET /{}/ HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nSec-Fetch-Site: cross-site\r\n\r\n",
            web.prefix
        ),
    );
    assert!(page.starts_with("HTTP/1.1 200"), "{page}");

    // A body sent in chunks, with no Content-Length.
    let answer = raw(
        port,
        &format!(
            "POST /{}/api/open HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{json}\
             Transfer-Encoding: chunked\r\n\r\n{:x}\r\n{body}\r\n0\r\n\r\n",
            web.prefix,
            body.len()
        ),
    );
    assert!(answer.starts_with("HTTP/1.1 411"), "{answer}");
    // Refused from its head: its body, never sent, isn't waited for.
    let answer = raw(
        port,
        &format!(
            "POST /{}/api/open HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{json}\
             Tailscale-User-Login: you@example.com\r\nContent-Length: 1000\r\n\r\n",
            web.prefix
        ),
    );
    assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");
    assert_eq!(started(), json!([]), "no agent started");

    // Its own page.
    let answer = open(&format!("{json}Origin: http://127.0.0.1:{port}\r\n"));
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert_eq!(started().as_array().unwrap().len(), 1);
}

/// A request must arrive whole within the deadline, however slowly it
/// trickles, and only so many connections are served at once.
#[test]
fn phone_access_drops_a_request_that_trickles_and_caps_its_connections() {
    use std::io::Write as _;
    let scratch = Scratch::new("webcap");
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .arg("--web-local")
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    let web = web_of(&client);
    assert_eq!(web.error, None);
    let get = format!(
        "GET /{}/ HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n",
        web.prefix
    );

    // 64 connections that say nothing hold every place: one more is closed.
    let held: Vec<std::net::TcpStream> = (0..64)
        .map(|_| std::net::TcpStream::connect(("127.0.0.1", port)).unwrap())
        .collect();
    let answer = raw(port, &get);
    assert!(!answer.starts_with("HTTP/1.1 200"), "{answer}");
    drop(held);
    let mut tries = 0;
    while !raw(port, &get).starts_with("HTTP/1.1 200") {
        tries += 1;
        assert!(tries < 100, "served again once they left");
        std::thread::sleep(Duration::from_millis(100));
    }

    // A head sent a header a second never completes in time.
    let mut socket = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let head = format!(
        "GET /{}/ HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n",
        web.prefix
    );
    let _ = socket.write_all(head.as_bytes());
    for n in 0..12 {
        std::thread::sleep(Duration::from_secs(1));
        let _ = socket.write_all(format!("X-Slow: {n}\r\n").as_bytes());
    }
    let _ = socket.write_all(b"\r\n");
    let mut answer = Vec::new();
    let _ = std::io::Read::read_to_end(&mut socket, &mut answer);
    let answer = String::from_utf8_lossy(&answer);
    assert!(!answer.starts_with("HTTP/1.1 200"), "{answer}");
}

/// `gentle-shell-server phone-url` says how the phone reaches this machine
/// (the `tailscale serve` command with the secret prefix, then the address
/// to open), or why it can't; `status` only says that it serves, never the
/// prefix.
#[test]
fn phone_url_says_how_the_phone_reaches_this_machine_or_why_not() {
    let scratch = Scratch::new("phoneurl");
    let tailscale = stand_in_tailscale(&scratch);
    tailnet_status(&scratch, json!(null));
    let phone_url = || {
        scratch
            .command("phone-url")
            .env("GENTLE_SHELL_TAILSCALE", &tailscale)
            .output()
            .unwrap()
    };
    let status = || {
        let status = scratch.command("status").output().unwrap();
        assert!(status.status.success(), "{status:?}");
        String::from_utf8_lossy(&status.stdout).into_owned()
    };
    let refused = |output: std::process::Output, why: &str| {
        assert!(!output.status.success(), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(said.contains(why), "{said}");
    };

    // No server: it says so and doesn't start one.
    refused(phone_url(), "no server runs here");
    assert!(status().starts_with("not running"));

    // Switched on, but this machine isn't the host.
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    refused(
        phone_url(),
        "phone access is not serving: this machine isn't the host",
    );
    assert!(
        status().contains("\nphone access: not serving (this machine isn't the host"),
        "{}",
        status()
    );

    // The host serves it: the command with the prefix, then the address.
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    let prefix = web_of(&client).prefix;
    assert_eq!(prefix.len(), 64);
    let url = phone_url();
    assert!(url.status.success(), "{url:?}");
    assert_eq!(
        String::from_utf8_lossy(&url.stdout),
        format!(
            "Run this once on this machine:\n  \
             tailscale serve --bg http://127.0.0.1:{port}/{prefix}\n\
             Then open https://box.tail1234.ts.net/ on your phone, on the same tailnet, \
             signed in to Tailscale as this machine's owner.\n"
        )
    );
    let said = status();
    assert!(
        said.contains(
            "\nphone access: serving; `gentle-shell-server phone-url` says how to reach it\n"
        ),
        "{said}"
    );
    assert!(!said.contains(&prefix), "{said}");

    // Switched off.
    client.send(&relay::web(Some(false))).unwrap();
    web_of(&client);
    refused(phone_url(), "phone access is off");
    assert!(!status().contains("phone access"));
}

/// A stand-in `ssh` in `scratch`'s `bin` that notes each call in
/// `bin/ssh.log` and fails, with the login shell the server reads its
/// search PATH from: the `bin` folder.
fn failing_ssh(scratch: &Scratch) -> PathBuf {
    let bin = scratch.0.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let ssh = bin.join("ssh");
    std::fs::write(
        &ssh,
        format!(
            "#!/bin/sh\necho \"$*\" >> '{}'\nexit 255\n",
            bin.join("ssh.log").display()
        ),
    )
    .unwrap();
    let shell = bin.join("login-shell");
    std::fs::write(
        &shell,
        format!(
            "#!/bin/sh\nprintf '__GENTLE_PATH_START__%s__GENTLE_PATH_END__' '{}:/usr/bin:/bin'\n",
            bin.display()
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt as _;
    for script in [&ssh, &shell] {
        std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    bin
}

/// Phone access whose port is taken says why and connects no machine;
/// once the port is free, it serves within its retry.
#[test]
fn phone_access_with_its_port_taken_says_why_and_serves_once_it_is_free() {
    let scratch = Scratch::new("webtaken");
    let bin = failing_ssh(&scratch);
    let port = free_port();
    let taken = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .arg("--web-local")
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("SHELL", bin.join("login-shell"))
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    let entry = json!({"name": "box", "host": "me@box", "port": 22, "fingerprint": "ssh://me@box"});
    client.send(&relay::make_host(&[entry])).unwrap();
    let web = web_of(&client);
    assert!((web.on, web.prefix.as_str()) == (true, ""), "{web:?}");
    let error = web.error.unwrap_or_default();
    assert!(
        error.contains(&format!("could not listen on 127.0.0.1 port {port}")),
        "{error}"
    );
    // Not serving, the hub connects nothing.
    client.send(&relay::web(None)).unwrap();
    assert!(web_of(&client).error.is_some());
    assert!(!bin.join("ssh.log").exists(), "the hub reached a machine");

    drop(taken);
    let prefix = loop {
        let hosting = plain::first_message(&client, Duration::from_secs(45))
            .expect("phone access tried again within its retry");
        if let Some(web) = relay::WebStatus::parse(&hosting)
            && !web.prefix.is_empty()
        {
            assert_eq!(web.error, None);
            break web.prefix;
        }
    };
    assert_eq!(http((port, &prefix), "GET", "/", None, None).0, 200);
    // Serving, its hub follows the list.
    let mut tries = 0;
    while !bin.join("ssh.log").exists() {
        tries += 1;
        assert!(tries < 100, "the hub follows the list once it serves");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Phone access serves only while this machine is the host, and says why
/// not; switched from this machine, it is kept across a restart.
#[test]
fn phone_access_is_off_while_this_machine_is_not_the_host_and_says_why() {
    let scratch = Scratch::new("webhost");
    let port = free_port();
    let start = |extra: &[String]| {
        let started = scratch.command("start").args(extra).output().unwrap();
        assert!(started.status.success(), "{started:?}");
    };
    start(&[format!("--web={port}"), "--web-local".into()]);
    let client = scratch.client();
    client.send(&relay::web(None)).unwrap();
    let off = relay::WebStatus {
        on: true,
        port,
        error: Some("this machine isn't the host: make it the host to serve phone access".into()),
        prefix: String::new(),
    };
    assert_eq!(web_of(&client), off);
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err());

    client.send(&relay::make_host(&[])).unwrap();
    let prefix = web_of(&client).prefix;
    assert_eq!(http((port, &prefix), "GET", "/", None, None).0, 200);
    // The prefix without its slash moves to it, so relative URLs resolve.
    use std::io::{Read as _, Write as _};
    let mut socket = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(
        socket,
        "GET /{prefix} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
    )
    .unwrap();
    let mut answer = String::new();
    socket.read_to_string(&mut answer).unwrap();
    assert!(answer.starts_with("HTTP/1.1 308"), "{answer}");
    assert!(
        answer.contains(&format!("\r\nLocation: /{prefix}/\r\n")),
        "{answer}"
    );

    // Stepped down: off again, saying why.
    client
        .send(&relay::step_down("tailscale://vps:47471"))
        .unwrap();
    assert_eq!(web_of(&client), off);
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err());

    // Switched off from this machine, kept owner-only across a restart.
    client.send(&relay::web(Some(false))).unwrap();
    assert_eq!(
        web_of(&client),
        relay::WebStatus {
            on: false,
            port,
            error: None,
            prefix: String::new()
        }
    );
    use std::os::unix::fs::PermissionsExt as _;
    let mode = std::fs::metadata(scratch.0.join("state/web.json"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    assert!(scratch.command("stop").output().unwrap().status.success());
    drop(client);
    start(&["--web-local".into()]);
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    assert!(!web_of(&client).on);
    client.send(&relay::web(Some(true))).unwrap();
    assert_eq!(web_of(&client).prefix, prefix, "kept across a restart");
    assert_eq!(http((port, &prefix), "GET", "/", None, None).0, 200);
}

/// The host follows a machine of its list over SSH as the app reaches it,
/// through a stand-in `ssh` on its PATH: its sessions, commands to them,
/// and when it goes, the last known list, never working, with when it was
/// last seen. An entry that reaches this very server is not listed twice.
#[test]
fn the_host_follows_its_machines_over_ssh_and_keeps_the_last_known_when_one_goes() {
    let other = Scratch::new("hubbox");
    let host = Scratch::new("hubhost");
    let bin = host.0.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::os::unix::fs::symlink(SERVER, bin.join("gentle-shell-server")).unwrap();
    let ssh = bin.join("ssh");
    std::fs::write(
        &ssh,
        format!(
            "#!/bin/sh\necho \"$*\" >> '{log}'\nfor last; do :; done\n\
             case \"$*\" in *me@self*) state='{host}' ;; *) state='{other}' ;; esac\n\
             export GENTLE_SHELL_SERVER_DIR=\"$state\" GENTLE_SHELL_BIN='{agent}'\n\
             exec sh -c \"$last\"\n",
            log = bin.join("ssh.log").display(),
            host = host.0.join("state").display(),
            other = other.0.join("state").display(),
            agent = other.0.join("gentle-shell").display(),
        ),
    )
    .unwrap();
    // The login shell the server reads its search PATH from.
    let shell = bin.join("login-shell");
    std::fs::write(
        &shell,
        format!(
            "#!/bin/sh\nprintf '__GENTLE_PATH_START__%s__GENTLE_PATH_END__' '{}:/usr/bin:/bin'\n",
            bin.display()
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt as _;
    for script in [&ssh, &shell] {
        std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let box_client = other.client();
    let project = other.project().join("project");
    box_client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&box_client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    drop(box_client);

    let port = free_port();
    let mut start = host.command("start");
    start.arg(format!("--web={port}")).arg("--web-local");
    // The stand-in ssh first.
    start.env("PATH", format!("{}:/usr/bin:/bin", bin.display()));
    start.env("SHELL", &shell);
    let started = start.output().unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = host.client();
    let entry = |name: &str| {
        json!({"name": name, "host": format!("me@{name}"), "port": 22,
            "fingerprint": format!("ssh://me@{name}")})
    };
    client
        .send(&relay::make_host(&[entry("box"), entry("self")]))
        .unwrap();
    let web = web_of(&client);
    assert_eq!(web.error, None);
    let port = (port, web.prefix.as_str());
    let mut events = Events::open(port, "/api/events");
    let machines = loop {
        let machines = events.next_of("machines");
        let ids: Vec<&Value> = machines
            .as_array()
            .unwrap()
            .iter()
            .map(|m| &m["id"])
            .collect();
        if ids == [&json!("this"), &json!("ssh://me@box")]
            && machines[1]["sessions"][0]["id"] == session.as_str()
        {
            break machines;
        }
    };
    let found = &machines[1];
    assert_eq!(
        (
            &found["name"],
            &found["status"],
            &found["host"],
            &found["os"]
        ),
        (
            &json!("box"),
            &json!("connected"),
            &json!(false),
            &json!(std::env::consts::OS)
        )
    );

    // Driven through the host.
    let body = json!({"machine": "ssh://me@box", "session": session,
        "command": {"type": "run"}});
    let (status, response) = http(port, "POST", "/api/command", None, Some(&body));
    assert_eq!((status, &response["success"]), (200, &json!(true)));
    loop {
        let machines = events.next_of("machines");
        if machines[1]["sessions"][0]["state"] == "working" {
            break;
        }
    }

    // The phone following the other machine's session doesn't take its
    // secrets: the request waits for a client of that machine.
    let mut phone = Events::open(
        port,
        &format!("/api/session?machine=ssh%3A%2F%2Fme%40box&session={session}"),
    );
    phone.next_of("snapshot");
    let box_client = other.client();
    attach(&box_client, &session, false);
    let (endpoint, secret) = agent_env(&box_client, &session, "e1");
    let (_, token) = relay::server_secret(&secret).unwrap();
    let asking = asker(&endpoint);
    let request: Value = serde_json::from_str(SECRET_REQUEST).unwrap();
    asking
        .send(&relay::secret_ask(&session, token, "1", &request))
        .unwrap();
    let seen = until_listed(&asking);
    assert!(
        seen.iter().all(|m| m["type"] != "secret_answer"),
        "{seen:?}"
    );
    let settle = json!({"machine": "ssh://me@box", "session": session,
        "command": {"type": "settle"}});
    assert_eq!(
        http(port, "POST", "/api/command", None, Some(&settle)).0,
        200
    );
    let heard = until_record(&mut phone);
    assert!(
        heard.iter().all(|(name, _)| !name.starts_with("secret")),
        "{heard:?}"
    );
    let shower = other.client();
    attach(&shower, &session, true);
    assert_eq!(next(&shower, "secret")["request"], request);
    drop((phone, asking, shower, box_client));

    // It goes: what it listed stays, none of it working.
    assert!(other.command("stop").output().unwrap().status.success());
    let gone = loop {
        let machines = events.next_of("machines");
        if machines[1]["status"] == "unreachable" {
            break machines[1].clone();
        }
    };
    assert!(gone["lastSeen"].is_u64(), "{gone}");
    assert_eq!(gone["sessions"][0]["id"], session.as_str());
    assert_eq!(gone["sessions"][0]["state"], "idle");

    // Tried again: its server comes back with the session restored.
    loop {
        let machines = events.next_of("machines");
        if machines[1]["status"] == "connected" && machines[1]["sessions"][0]["restored"] == true {
            break;
        }
    }
    drop(events);
    // Phone access off: the hub stops and lets go of its connection, with
    // no retry left waiting, so a machine stopped stays stopped.
    client.send(&relay::web(Some(false))).unwrap();
    assert!(!web_of(&client).on);
    let calls = || std::fs::read_to_string(bin.join("ssh.log")).unwrap();
    let before = calls();
    assert!(other.command("stop").output().unwrap().status.success());
    let status = other.command("status").output().unwrap();
    assert!(String::from_utf8_lossy(&status.stdout).starts_with("not running"));
    assert_eq!(calls(), before, "the hub reached the machine again");
}

/// A session opened in a fresh scratch `name`, followed by the returned
/// client (not taking secrets), with its agent's endpoint and token and a
/// request to ask.
fn ready_to_ask(name: &str) -> (Scratch, Connection, String, String, String, Value) {
    let scratch = Scratch::new(name);
    let client = scratch.client();
    let session = opened_and_attached(&scratch, &client, false);
    let (endpoint, secret) = agent_env(&client, &session, "e1");
    let (_, token) = relay::server_secret(&secret).unwrap();
    let token = token.to_string();
    let request: Value = serde_json::from_str(SECRET_REQUEST).unwrap();
    (scratch, client, session, endpoint, token, request)
}

/// Whether `client` hears request `id` is gone before its attachment ends.
fn gone_before_detached(client: &Connection, id: &Value) -> bool {
    let mut gone = false;
    loop {
        let m = plain::first_message(client, Duration::from_secs(15)).expect("detached");
        gone |= m["type"] == "secret_gone" && m["id"] == *id;
        if m["type"] == "detached" {
            return gone;
        }
    }
}

/// An attachment the server ends while a request waits hears it's gone.
#[test]
fn a_secret_shown_to_an_attachment_the_server_ends_is_gone_for_it() {
    let (scratch, client, session, endpoint, token, request) = ready_to_ask("secret-gone");
    let shower = scratch.client();
    attach(&shower, &session, true);
    let asking = asker(&endpoint);
    asking
        .send(&relay::secret_ask(&session, &token, "1", &request))
        .unwrap();
    let id = next(&shower, "secret")["id"].clone();
    let project = scratch.project().join("project");
    client
        .send(&relay::restart(
            &session,
            project.to_str().unwrap(),
            None,
            None,
        ))
        .unwrap();
    let mut gone = false;
    loop {
        let m = plain::first_message(&shower, Duration::from_secs(15)).expect("detached");
        gone |= m["type"] == "secret_gone" && m["id"] == id;
        if m["type"] == "detached" {
            break;
        }
    }
    assert!(
        gone,
        "the restarted session's attachment never heard secret_gone"
    );
}

/// The only client a request was shown to disconnects: the
/// request keeps waiting for the next client that takes secrets.
#[test]
fn a_secret_shown_only_to_a_client_that_disconnects_keeps_waiting() {
    let (scratch, client, session, endpoint, token, request) = ready_to_ask("secret-drop");
    let shower = scratch.client();
    attach(&shower, &session, true);
    let asking = asker(&endpoint);
    asking
        .send(&relay::secret_ask(&session, &token, "1", &request))
        .unwrap();
    next(&shower, "secret");
    drop(shower);
    let after = until_listed(&asking);
    assert!(
        after.iter().all(|m| m["type"] != "secret_answer"),
        "{after:?}"
    );
    listed_as(&client, "waiting");
    let back = scratch.client();
    attach(&back, &session, true);
    assert_eq!(next(&back, "secret")["request"], request);
}

/// A request waiting when its agent restarts answers `closed`, and
/// a late answer from the attachment it was shown to goes nowhere.
#[test]
fn a_secret_waiting_when_its_agent_restarts_answers_closed_and_drops_a_late_answer() {
    let (scratch, client, session, endpoint, token, request) = ready_to_ask("secret-restart");
    let shower = scratch.client();
    attach(&shower, &session, true);
    let asking = asker(&endpoint);
    asking
        .send(&relay::secret_ask(&session, &token, "1", &request))
        .unwrap();
    let id = next(&shower, "secret")["id"].clone();
    let project = scratch.project().join("project");
    client
        .send(&relay::restart(
            &session,
            project.to_str().unwrap(),
            None,
            None,
        ))
        .unwrap();
    let answered = next(&asking, "secret_answer");
    assert_eq!(answered["answer"]["error"]["kind"], "closed");
    assert!(gone_before_detached(&shower, &id));
    let late = json!({"ok": {"value": "x"}});
    shower
        .send(&relay::secret_answer(&session, id.as_str().unwrap(), &late))
        .unwrap();
    let after = until_listed(&asking);
    assert!(
        after.iter().all(|m| m["type"] != "secret_answer"),
        "{after:?}"
    );
}

/// A request waiting when its agent crashes answers `closed`, and
/// the attachment it was shown to hears it's gone.
#[test]
fn a_secret_waiting_when_its_agent_crashes_answers_closed() {
    let (scratch, client, session, endpoint, token, request) = ready_to_ask("secret-crash");
    let shower = scratch.client();
    attach(&shower, &session, true);
    let asking = asker(&endpoint);
    asking
        .send(&relay::secret_ask(&session, &token, "1", &request))
        .unwrap();
    let id = next(&shower, "secret")["id"].clone();
    client
        .send(&relay::request(&session, "c1", json!({"type": "crash"})))
        .unwrap();
    let answered = next(&asking, "secret_answer");
    assert_eq!(answered["answer"]["error"]["kind"], "closed");
    assert!(gone_before_detached(&shower, &id));
}

/// A request waiting when its session closes answers `closed`, and
/// the attachment it was shown to hears it's gone.
#[test]
fn a_secret_waiting_when_its_session_closes_answers_closed() {
    let (scratch, client, session, endpoint, token, request) = ready_to_ask("secret-close");
    let shower = scratch.client();
    attach(&shower, &session, true);
    let asking = asker(&endpoint);
    asking
        .send(&relay::secret_ask(&session, &token, "1", &request))
        .unwrap();
    let id = next(&shower, "secret")["id"].clone();
    client.send(&relay::close(&session)).unwrap();
    let answered = next(&asking, "secret_answer");
    assert_eq!(answered["answer"]["error"]["kind"], "closed");
    assert!(gone_before_detached(&shower, &id));
}

/// An asker that also follows the session taking
/// secrets is never asked its own request, not even when it attaches again
/// while it waits: with nobody else, the request waits.
#[test]
fn a_secret_is_never_shown_to_its_own_asker() {
    let (_scratch, client, session, endpoint, token, request) = ready_to_ask("secret-self");
    let asking = asker(&endpoint);
    attach(&asking, &session, true);
    asking
        .send(&relay::secret_ask(&session, &token, "1", &request))
        .unwrap();
    listed_as(&client, "waiting");
    asking.send(&relay::detach(&session)).unwrap();
    loop {
        let m = plain::first_message(&asking, Duration::from_secs(10)).expect("no detached");
        assert_ne!(m["type"], "secret", "shown its own request: {m}");
        if m["type"] == "detached" {
            break;
        }
    }
    attach(&asking, &session, true);
    let seen = until_listed(&asking);
    assert!(
        seen.iter()
            .all(|m| m["type"] != "secret" && m["type"] != "secret_answer"),
        "{seen:?}"
    );
}

/// The only client shown a request can't take it (a tab already showing a
/// dialog says `busy`): its answer ends the request, so the command isn't
/// left waiting for a dialog nobody will show, and nobody hears it was
/// answered.
#[test]
fn the_last_client_declining_a_secret_ends_it_with_that_answer() {
    let (scratch, client, session, endpoint, token, request) = ready_to_ask("secret-busy");
    let shower = scratch.client();
    attach(&shower, &session, true);
    let asking = asker(&endpoint);
    asking
        .send(&relay::secret_ask(&session, &token, "1", &request))
        .unwrap();
    let id = next(&shower, "secret")["id"].as_str().unwrap().to_string();
    let busy = json!({"error": {"kind": "busy", "message": "a secret dialog is already open"}});
    shower
        .send(&relay::secret_answer(&session, &id, &busy))
        .unwrap();
    assert_eq!(next(&asking, "secret_answer")["answer"], busy);
    for (follower, ping) in [(&shower, "p1"), (&client, "p2")] {
        let heard = heard_no_secret(follower, &session, ping);
        assert!(
            heard.iter().all(|m| m["type"] != "secret_answered"),
            "a declined request was announced as answered: {heard:?}"
        );
    }
}

/// A tab declines a request (`busy`) while another client (a phone) still
/// shows it; when the phone leaves (its screen goes off), nobody shows it
/// any more, so it is offered again to the tab, still attached. Free by
/// then, the tab's answer reaches the asker; still busy, it declines again,
/// and the request goes on waiting for the phone that left, which is shown
/// it again when it comes back and answers it.
#[test]
fn a_secret_nobody_shows_any_more_is_offered_again_and_waits_for_the_one_that_left() {
    let (scratch, _client, session, endpoint, token, request) = ready_to_ask("secret-again");
    let tab = scratch.client();
    attach(&tab, &session, true);
    let phone = scratch.client();
    let asking = asker(&endpoint);
    let busy = json!({"error": {"kind": "busy", "message": "a dialog is already open"}});
    let free = json!({"ok": {"value": "FROM-THE-TAB", "toggle": false}});
    let from_phone = json!({"ok": {"value": "FROM-THE-PHONE", "toggle": false}});
    for (ask, again, answer) in [("1", &free, &free), ("2", &busy, &from_phone)] {
        attach(&phone, &session, true);
        asking
            .send(&relay::secret_ask(&session, &token, ask, &request))
            .unwrap();
        let id = next(&tab, "secret")["id"].as_str().unwrap().to_string();
        assert_eq!(next(&phone, "secret")["id"], id.as_str());
        tab.send(&relay::secret_answer(&session, &id, &busy))
            .unwrap();
        assert_eq!(next(&tab, "secret_gone")["id"], id.as_str());

        phone.send(&relay::detach(&session)).unwrap();
        next(&phone, "detached");
        let offered = next(&tab, "secret");
        assert_eq!(
            (&offered["id"], &offered["request"]),
            (&json!(id), &request)
        );
        tab.send(&relay::secret_answer(&session, &id, again))
            .unwrap();
        if again == &busy {
            assert_eq!(next(&tab, "secret_gone")["id"], id.as_str());
            let waiting = until_listed(&asking);
            assert!(
                waiting.iter().all(|m| m["type"] != "secret_answer"),
                "a request the phone left ended: {waiting:?}"
            );
            attach(&phone, &session, true);
            assert_eq!(next(&phone, "secret")["id"], id.as_str());
            phone
                .send(&relay::secret_answer(&session, &id, answer))
                .unwrap();
        }
        let answered = next(&asking, "secret_answer");
        assert_eq!(
            (&answered["id"], &answered["answer"]),
            (&json!(ask), answer)
        );
    }
}

/// An answer from a client the request wasn't shown to (one not
/// taking secrets, attached before or after the ask), or naming another
/// session, is dropped.
#[test]
fn a_secret_takes_an_answer_only_from_a_client_it_was_shown_to() {
    let (scratch, client, session, endpoint, token, request) = ready_to_ask("secret-shown");
    let shower = scratch.client();
    attach(&shower, &session, true);
    let asking = asker(&endpoint);
    asking
        .send(&relay::secret_ask(&session, &token, "1", &request))
        .unwrap();
    let id = next(&shower, "secret")["id"].as_str().unwrap().to_string();
    let late = scratch.client();
    attach(&late, &session, false);
    let forged = json!({"ok": {"value": "FORGED", "toggle": false}});
    client
        .send(&relay::secret_answer(&session, &id, &forged))
        .unwrap();
    late.send(&relay::secret_answer(&session, &id, &forged))
        .unwrap();
    shower
        .send(&relay::secret_answer("other-session", &id, &forged))
        .unwrap();
    let before = until_listed(&asking);
    assert!(
        before.iter().all(|m| m["type"] != "secret_answer"),
        "{before:?}"
    );
    let real = json!({"ok": {"value": "REAL", "toggle": false}});
    shower
        .send(&relay::secret_answer(&session, &id, &real))
        .unwrap();
    assert_eq!(next(&asking, "secret_answer")["answer"], real);
    let seen = until_answered(&late, &session, "p9");
    assert!(
        seen.iter()
            .all(|m| m["type"] != "secret" && m["type"] != "secret_gone"),
        "{seen:?}"
    );
}

/// Refusing a wrong token, or another session's, never echoes the
/// token or the request.
#[test]
fn a_refused_secret_ask_never_echoes_the_token_or_the_request() {
    let (_scratch, _client, session, endpoint, token, _request) = ready_to_ask("secret-token");
    let asking = asker(&endpoint);
    let request = json!({"op": "ask", "title": "REQ-CANARY"});
    let forged = format!("{}X", &token[..63]);
    asking
        .send(&relay::secret_ask(&session, &forged, "1", &request))
        .unwrap();
    let error = next(&asking, "error");
    // The kind `gentle-secret` prints.
    assert_eq!(
        (&error["id"], &error["kind"]),
        (&json!("1"), &json!("no_session"))
    );
    let error = error.to_string();
    assert!(
        !error.contains(&token[..60]) && !error.contains("REQ-CANARY"),
        "{error}"
    );
    asking
        .send(&relay::secret_ask("nope", &token, "2", &request))
        .unwrap();
    let error = next(&asking, "error");
    assert_eq!(error["kind"], "no_session", "{error}");
    assert!(!error.to_string().contains(&token[..60]), "{error}");
    // A request that isn't a JSON object: `bad_request`.
    let mut malformed = relay::secret_ask(&session, &token, "3", &request);
    malformed["request"] = json!("REQ-CANARY");
    asking.send(&malformed).unwrap();
    let error = next(&asking, "error");
    assert_eq!(
        (&error["id"], &error["kind"]),
        (&json!("3"), &json!("bad_request"))
    );
    let error = error.to_string();
    assert!(
        !error.contains(&token[..60]) && !error.contains("REQ-CANARY"),
        "{error}"
    );
}

/// A paired device, one of the owner's,
/// takes a session's secrets (shown a request that waited), but it may
/// not ask for one.
#[test]
fn a_paired_device_takes_secrets_but_may_not_ask_for_one() {
    use pi_rpc::remote::{Identity, PairingLink, PairingRequest};
    let scratch = Scratch::new("secret-paired");
    let client = scratch.client();
    let setting = relay::HostSetting {
        enabled: true,
        address: "127.0.0.1".parse().unwrap(),
        port: free_port(),
    };
    client.send(&relay::host(Some(&setting))).unwrap();
    let _ = next(&client, "hosting");
    client.send(&relay::pair("p1", "localhost")).unwrap();
    let link = PairingLink::parse(next(&client, "pairing")["link"].as_str().unwrap()).unwrap();
    let identity = Identity::load_or_create(&scratch.0.join("device")).unwrap();
    let (_shown, device) = pairing_in_background(&link, "Laptop", &identity);
    let PairingRequest { key: device_id, .. } = asked(&client);
    client.send(&relay::confirm(&device_id)).unwrap();
    let device = device
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();
    let session = opened_and_attached(&scratch, &client, false);
    let (endpoint, secret) = agent_env(&client, &session, "e1");
    let (_, token) = relay::server_secret(&secret).unwrap();
    let ask: Value = serde_json::from_str(SECRET_REQUEST).unwrap();
    let asking = asker(&endpoint);
    asking
        .send(&relay::secret_ask(&session, token, "1", &ask))
        .unwrap();
    listed_as(&client, "waiting");
    attach(&device, &session, true);
    assert_eq!(next(&device, "secret")["request"], ask);
    device
        .send(&relay::secret_ask(&session, token, "d1", &ask))
        .unwrap();
    let refused = next(&device, "error");
    assert!(
        refused["message"]
            .as_str()
            .unwrap()
            .contains("only a client on this machine"),
        "{refused}"
    );
}

/// The server stopping while a request waits lets its asker go:
/// its connection ends, so the command never hangs.
#[test]
fn a_secret_asker_is_let_go_when_the_server_stops() {
    let (scratch, _client, session, endpoint, token, request) = ready_to_ask("secret-stop");
    let shower = scratch.client();
    attach(&shower, &session, true);
    let asking = asker(&endpoint);
    asking
        .send(&relay::secret_ask(&session, &token, "1", &request))
        .unwrap();
    next(&shower, "secret");
    let started = std::time::Instant::now();
    let stopped = scratch.command("stop").output().unwrap();
    assert!(stopped.status.success(), "{stopped:?}");
    // Read until its connection ends, within 20 s however much comes.
    let deadline = started + Duration::from_secs(20);
    while let Some(left) = deadline.checked_duration_since(std::time::Instant::now()) {
        if plain::first_message(&asking, left).is_none() {
            break;
        }
    }
    assert!(started.elapsed() < Duration::from_secs(20));
}

// ---- Probes from the independent verification ----

/// Every file under `dir` whose bytes hold `needle`, and every folder or
/// file there that couldn't be read (so a check never passes for want of
/// reading).
fn files_holding(dir: &Path, needle: &[u8]) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let (mut hits, mut unread) = (Vec::new(), Vec::new());
    let mut folders = vec![dir.to_path_buf()];
    while let Some(at) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(&at) else {
            unread.push(at);
            continue;
        };
        for entry in entries {
            let Ok(entry) = entry else {
                unread.push(at.clone());
                continue;
            };
            let (path, Ok(kind)) = (entry.path(), entry.file_type()) else {
                unread.push(entry.path());
                continue;
            };
            if kind.is_dir() {
                folders.push(path);
            } else if kind.is_file() {
                match std::fs::read(&path) {
                    Ok(bytes) if bytes.windows(needle.len()).any(|w| w == needle) => {
                        hits.push(path);
                    }
                    Ok(_) => {}
                    Err(_) => unread.push(path),
                }
            }
        }
    }
    (hits, unread)
}

/// A request waiting for nobody is shown to the owner
/// who attaches over the tailnet, never to someone let in by
/// `--tailnet-allow-identified` who attached first; the stranger's answer
/// is refused without echoing it, and the owner's reaches the asker.
#[test]
fn a_waiting_secret_is_never_shown_to_a_non_owner_who_attaches_later() {
    const CANARY: &str = "CANARY-WAIT-wt3";
    let scratch = Scratch::new("secret-wait-tn");
    let tailscale = stand_in_tailscale(&scratch);
    tailnet_status(&scratch, json!(null));
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--tailnet={port}"))
        .arg("--tailnet-allow-identified")
        .env("GENTLE_SHELL_TAILSCALE", &tailscale)
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    let session = opened_and_attached(&scratch, &client, false);
    let (endpoint, secret) = agent_env(&client, &session, "e1");
    let (_, token) = relay::server_secret(&secret).unwrap();
    let request: Value = serde_json::from_str(SECRET_REQUEST).unwrap();
    let asking = asker(&endpoint);
    asking
        .send(&relay::secret_ask(&session, token, "1", &request))
        .unwrap();
    listed_as(&client, "waiting");

    tailnet_caller(&scratch, 8);
    let (stranger, greeted) = dial_tailnet(port).unwrap();
    assert!(greeted.unwrap().is_some(), "let in as identified");
    attach(&stranger, &session, true);
    let heard = heard_no_secret(&stranger, &session, "p1");
    assert!(heard.is_empty(), "{heard:?}");

    tailnet_caller(&scratch, 7);
    let (owner, greeted) = dial_tailnet(port).unwrap();
    assert!(greeted.unwrap().is_some());
    attach(&owner, &session, true);
    let id = next(&owner, "secret")["id"].as_str().unwrap().to_string();

    let forged = json!({"ok": {"value": CANARY, "toggle": false}});
    stranger
        .send(&relay::secret_answer(&session, &id, &forged))
        .unwrap();
    let refused = next(&stranger, "error").to_string();
    assert!(!refused.contains(CANARY), "{refused}");
    let after = until_listed(&asking);
    assert!(
        after.iter().all(|m| m["type"] != "secret_answer"),
        "{after:?}"
    );

    let answer = json!({"ok": {"cancelled": true}});
    owner
        .send(&relay::secret_answer(&session, &id, &answer))
        .unwrap();
    assert_eq!(next(&asking, "secret_answer")["answer"], answer);
    let heard = heard_no_secret(&stranger, &session, "p2");
    assert!(heard.is_empty(), "{heard:?}");
}

/// A client that detaches while a request waits hears
/// it's gone before `detached`; attaching again shows it the same request,
/// under the same id, and its answer reaches the asker.
#[test]
fn a_waiting_secret_is_gone_on_detach_and_shown_again_on_reattach() {
    let (scratch, _client, session, endpoint, token, request) = ready_to_ask("secret-reatt");
    let shower = scratch.client();
    attach(&shower, &session, true);
    let asking = asker(&endpoint);
    asking
        .send(&relay::secret_ask(&session, &token, "1", &request))
        .unwrap();
    let id = next(&shower, "secret")["id"].clone();
    shower.send(&relay::detach(&session)).unwrap();
    assert!(gone_before_detached(&shower, &id));
    attach(&shower, &session, true);
    assert_eq!(next(&shower, "secret")["id"], id);
    let answer = json!({"ok": {"value": "REATTACHED", "toggle": false}});
    shower
        .send(&relay::secret_answer(
            &session,
            id.as_str().unwrap(),
            &answer,
        ))
        .unwrap();
    assert_eq!(next(&asking, "secret_answer")["answer"], answer);
}

/// A session asking for a secret with one of its agent's dialogs
/// also open stays `waiting` once the secret is answered, and works on
/// once the dialog is answered too.
#[test]
fn a_session_keeps_waiting_on_its_dialog_after_its_secret_is_answered() {
    let (scratch, client, session, endpoint, token, request) = ready_to_ask("secret-question");
    let send = |id: &str, command: Value| {
        client.send(&relay::request(&session, id, command)).unwrap();
    };
    send("r1", json!({"type": "run"}));
    listed_as(&client, "working");
    let asking = asker(&endpoint);
    asking
        .send(&relay::secret_ask(&session, &token, "1", &request))
        .unwrap();
    listed_as(&client, "waiting");
    send("r2", json!({"type": "ask", "tag": "q1"}));
    // The dialog is open before the secret is answered.
    while next(&client, "event")["record"]["id"] != "q1" {}
    let shower = scratch.client();
    attach(&shower, &session, true);
    let id = next(&shower, "secret")["id"].as_str().unwrap().to_string();
    let cancelled = json!({"ok": {"cancelled": true}});
    shower
        .send(&relay::secret_answer(&session, &id, &cancelled))
        .unwrap();
    next(&asking, "secret_answer");
    let mut seen = until_answered(&client, &session, "p1");
    client.send(&json!({"type": "list"})).unwrap();
    seen.push(next(&client, "sessions"));
    let lists: Vec<&Value> = seen.iter().filter(|m| m["type"] == "sessions").collect();
    assert!(!lists.is_empty(), "{seen:?}");
    assert!(
        lists.iter().all(|m| m["sessions"][0]["state"] == "waiting"),
        "{seen:?}"
    );
    let answer = relay::answer_to(&session, "q1", &pi_rpc::UiAnswer::Confirmed(true));
    client.send(&answer).unwrap();
    listed_as(&client, "working");
}

/// An answer's canary (answered by a client it was shown to,
/// dropped from one it wasn't, refused when malformed) reaches no other
/// client and none of the server's files or its log.
#[test]
fn an_answered_secret_reaches_no_file_or_log() {
    const CANARY: &str = "CANARY-FILES-fl7";
    const DROPPED: &str = "CANARY-DROPPED-dq2";
    let (scratch, client, session, endpoint, token, request) = ready_to_ask("secret-canary");
    let shower = scratch.client();
    attach(&shower, &session, true);
    let asking = asker(&endpoint);
    asking
        .send(&relay::secret_ask(&session, &token, "1", &request))
        .unwrap();
    let id = next(&shower, "secret")["id"].as_str().unwrap().to_string();
    let answer = json!({"ok": {"value": CANARY, "toggle": true}});
    // Not shown to the client following without taking secrets: dropped.
    let dropped = json!({"ok": {"value": DROPPED, "toggle": false}});
    client
        .send(&relay::secret_answer(&session, &id, &dropped))
        .unwrap();
    let mut malformed = relay::secret_answer(&session, &id, &answer);
    malformed["by"] = json!(7);
    shower.send(&malformed).unwrap();
    let refused = next(&shower, "error").to_string();
    assert!(!refused.contains(CANARY), "{refused}");
    shower
        .send(&relay::secret_answer_by(&session, &id, &answer, "desk"))
        .unwrap();
    assert_eq!(next(&asking, "secret_answer")["answer"], answer);
    let seen = until_answered(&client, &session, "p1");
    assert!(!format!("{seen:?}").contains(CANARY), "{seen:?}");
    drop(asking);
    // Stopped, so no file it still writes is scanned half-written.
    let stopped = scratch.command("stop").output().unwrap();
    assert!(stopped.status.success(), "stop failed: {stopped:?}");
    for needle in [CANARY, DROPPED] {
        let (hits, unread) = files_holding(&scratch.0, needle.as_bytes());
        assert!(hits.is_empty(), "{needle}: {hits:?}");
        assert!(unread.is_empty(), "couldn't read {unread:?}");
    }
}

/// A `gentle-secret` under an agent the server is stopping to
/// restart it asks with the old token while that agent still runs: it is
/// answered `closed`, like a request that waited when the restart began,
/// and never outlives the restart.
#[test]
fn a_secret_asked_while_its_agent_restarts_is_closed_and_never_outlives_it() {
    let scratch = Scratch::new("secret-rrace");
    // An agent slow to stop: it ignores SIGTERM and runs on until the
    // server closes its input, the stop's grace (5 s) over.
    let slow = STAND_IN.replacen("#!/bin/sh\n", "#!/bin/sh\ntrap '' TERM\n", 1);
    std::fs::write(scratch.0.join("gentle-shell"), slow).unwrap();
    let client = scratch.client();
    let session = opened_and_attached(&scratch, &client, false);
    let (endpoint, secret) = agent_env(&client, &session, "e1");
    let (_, token) = relay::server_secret(&secret).unwrap();
    let request: Value = serde_json::from_str(SECRET_REQUEST).unwrap();
    // A request waiting when the restart begins is answered `closed` as the
    // server starts stopping the old agent: from then on, until the new
    // one runs, the old token asks nothing.
    let before = asker(&endpoint);
    before
        .send(&relay::secret_ask(&session, token, "0", &request))
        .unwrap();
    let seen = until_listed(&before);
    assert!(
        seen.iter().all(|m| m["type"] != "secret_answer"),
        "{seen:?}"
    );
    let project = scratch.project().join("project");
    client
        .send(&relay::restart(
            &session,
            project.to_str().unwrap(),
            None,
            None,
        ))
        .unwrap();
    let closed = next(&before, "secret_answer");
    assert_eq!(closed["answer"]["error"]["kind"], "closed", "{closed}");
    let asking = asker(&endpoint);
    asking
        .send(&relay::secret_ask(&session, token, "1", &request))
        .unwrap();
    let answered = next(&asking, "secret_answer");
    assert_eq!(answered["id"], "1");
    assert_eq!(answered["answer"]["error"]["kind"], "closed", "{answered}");
    next(&client, "detached");
    let late = scratch.client();
    attach(&late, &session, true);
    let heard = heard_no_secret(&late, &session, "p1");
    assert!(
        heard.is_empty(),
        "the old agent's request after the restart: {heard:?}"
    );
}

// ---- A headless machine's own `gentle-secret` ----

/// Start the server with none of this account's PATH, home or login shell,
/// so its agents' `gentle-secret` is only the one the server gives them (or
/// a launch's): `args` and `tailscale` as `start` takes them.
fn start_bare(scratch: &Scratch, args: &[String], tailscale: Option<&Path>) {
    let home = scratch.0.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let mut command = scratch.command("start");
    command
        .args(args)
        .env("HOME", &home)
        .env("SHELL", "/bin/sh")
        .env("PATH", "/usr/bin:/bin");
    if let Some(tailscale) = tailscale {
        command.env("GENTLE_SHELL_TAILSCALE", tailscale);
    }
    let started = command.output().unwrap();
    assert!(started.status.success(), "{started:?}");
}

/// Where `session`'s agent finds `gentle-secret`, and its whole PATH, asked
/// by `client` (attached to it) with request `id`.
fn agent_finds_gentle_secret(client: &Connection, session: &str, id: &str) -> (String, String) {
    client
        .send(&relay::request(session, id, json!({"type": "which"})))
        .unwrap();
    let data = next(client, "response")["record"]["data"].clone();
    let text = |field: &str| data[field].as_str().unwrap_or_default().to_string();
    (text("path"), text("PATH"))
}

/// `session`'s agent runs `gentle-secret --json -` asking `op`, under
/// `tag`, as an extension would; `client` (attached, not taking secrets)
/// asks it to and has its response.
fn agent_asks(client: &Connection, session: &str, tag: &str, op: &str) {
    let id = format!("g-{tag}");
    let command = json!({"type": "gentle_secret", "op": op, "tag": tag});
    client.send(&relay::request(session, &id, command)).unwrap();
    loop {
        let message = next(client, "response");
        if message["id"] == id.as_str() {
            return;
        }
    }
}

/// What the agent's `gentle-secret` under `tag` printed on stdout and
/// stderr, and its exit code, once it ended (within 20 s).
fn agent_got(scratch: &Scratch, tag: &str) -> (i32, String, String) {
    let project = scratch.project().join("project");
    let file = |ext: &str| project.join(format!("secret-{tag}.{ext}"));
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while !file("code").exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "the agent's gentle-secret {tag} never ended"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let read = |ext: &str| std::fs::read_to_string(file(ext)).unwrap_or_default();
    let code = read("code").trim().parse().expect("an exit code");
    (code, read("out"), read("err"))
}

/// An agent on a machine where no app runs finds `gentle-secret`
/// on its PATH: the server's own (`<state>/bin`, last on the PATH), which
/// runs this server's `secret`. When the app started the agent with its
/// toolchain (a local tab's `launch`), the app's `gentle-secret` comes
/// first: the server's never shadows it.
#[test]
fn a_headless_agent_has_the_servers_gentle_secret_unless_the_app_gave_its_own() {
    let scratch = Scratch::new("secret-shim");
    start_bare(&scratch, &[], None);
    let client = scratch.client();
    let session = opened_and_attached(&scratch, &client, false);
    let shims = scratch.0.join("state").join("bin");
    let (found, path) = agent_finds_gentle_secret(&client, &session, "w1");
    assert_eq!(Path::new(&found), shims.join("gentle-secret"), "{path}");
    assert_eq!(
        std::env::split_paths(&path).last().as_deref(),
        Some(shims.as_path()),
        "{path}"
    );
    let shim = std::fs::read_to_string(&found).unwrap();
    assert!(shim.starts_with("#!/bin/sh\nexec "), "{shim}");
    assert!(shim.ends_with(" secret \"$@\"\n"), "{shim}");

    // The app's toolchain, with its own `gentle-secret`, as a local tab's
    // launch gives it.
    let app = scratch.0.join("app-toolchain");
    std::fs::create_dir_all(&app).unwrap();
    let theirs = app.join("gentle-secret");
    std::fs::write(&theirs, "#!/bin/sh\necho app\n").unwrap();
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(&theirs, std::fs::Permissions::from_mode(0o755)).unwrap();
    let launch = relay::Launch {
        path: vec![app.to_string_lossy().into_owned()],
        ..Default::default()
    };
    let project = scratch.project().join("project");
    client
        .send(&relay::open_with(
            "o2",
            project.to_str().unwrap(),
            &launch,
            None,
        ))
        .unwrap();
    let launched = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    attach(&client, &launched, false);
    let (found, path) = agent_finds_gentle_secret(&client, &launched, "w2");
    assert_eq!(Path::new(&found), theirs, "{path}");
    assert!(
        std::env::split_paths(&path).any(|dir| dir == shims),
        "still there after it: {path}"
    );
}

/// `gentle-secret` run by an agent on a machine where no app
/// runs (the server's own) reaches the client attached taking secrets and
/// prints its answer once, exit 0, with nothing on stderr; a cancel is an
/// answer too, and `capabilities` is answered by the server at once.
#[test]
fn a_headless_agents_gentle_secret_reaches_an_attached_client_and_prints_its_answer() {
    const CANARY: &str = "CANARY-HEADLESS-hd1";
    let scratch = Scratch::new("secret-headless");
    start_bare(&scratch, &[], None);
    let client = scratch.client();
    let session = opened_and_attached(&scratch, &client, false);
    let desk = scratch.client();
    attach(&desk, &session, true);

    agent_asks(&client, &session, "a1", "ask");
    let shown = next(&desk, "secret");
    assert_eq!(
        shown["request"],
        json!({"op": "ask", "title": "Secret requested"})
    );
    let id = shown["id"].as_str().unwrap().to_string();
    let answer = json!({"ok": {"value": CANARY, "toggle": true}});
    desk.send(&relay::secret_answer(&session, &id, &answer))
        .unwrap();
    assert_eq!(
        agent_got(&scratch, "a1"),
        (0, format!("{answer}\n"), String::new())
    );

    agent_asks(&client, &session, "a2", "confirm");
    let id = next(&desk, "secret")["id"].as_str().unwrap().to_string();
    let cancelled = json!({"ok": {"cancelled": true}});
    desk.send(&relay::secret_answer(&session, &id, &cancelled))
        .unwrap();
    assert_eq!(
        agent_got(&scratch, "a2"),
        (0, format!("{cancelled}\n"), String::new())
    );

    agent_asks(&client, &session, "a3", "capabilities");
    let (code, printed, said) = agent_got(&scratch, "a3");
    assert_eq!((code, said.as_str()), (0, ""), "{printed}");
    let printed: Value = serde_json::from_str(&printed).unwrap();
    assert_eq!(printed["ok"]["ops"], json!(["ask", "confirm"]), "{printed}");
    let heard = heard_no_secret(&desk, &session, "p1");
    assert!(heard.is_empty(), "capabilities is the server's: {heard:?}");
}

/// The whole way from a headless agent to the owner's other
/// devices: its `gentle-secret` reaches the owner attached over the tailnet
/// and a device the owner paired, and whichever answers, the agent's
/// command prints that answer. Who answered is named as the server knows
/// them (the tailnet machine, the paired name), whatever they call
/// themselves.
#[test]
fn a_headless_agents_gentle_secret_is_answered_from_the_tailnet_or_a_paired_device() {
    use pi_rpc::remote::{Identity, PairingLink};

    let scratch = Scratch::new("secret-devices");
    let tailscale = stand_in_tailscale(&scratch);
    tailnet_status(&scratch, json!(null));
    tailnet_caller(&scratch, 7);
    let port = free_port();
    start_bare(&scratch, &[format!("--tailnet={port}")], Some(&tailscale));
    let client = scratch.client();
    let setting = relay::HostSetting {
        enabled: true,
        address: "127.0.0.1".parse().unwrap(),
        port: free_port(),
    };
    client.send(&relay::host(Some(&setting))).unwrap();
    let hosting = relay::parse_hosting(&next(&client, "hosting")).unwrap();
    assert_eq!(hosting.error, None);
    client.send(&relay::pair("p1", "localhost")).unwrap();
    let link = PairingLink::parse(next(&client, "pairing")["link"].as_str().unwrap()).unwrap();
    let identity = Identity::load_or_create(&scratch.0.join("device")).unwrap();
    let (_shown, device) = pairing_in_background(&link, "Pixel 8", &identity);
    let request = asked(&client);
    client.send(&relay::confirm(&request.key)).unwrap();
    let device = device
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();

    let session = opened_and_attached(&scratch, &client, false);
    let (owner, greeted) = dial_tailnet(port).unwrap();
    assert!(greeted.unwrap().is_some());
    attach(&owner, &session, true);
    attach(&device, &session, true);

    // The owner over the tailnet answers.
    agent_asks(&client, &session, "t1", "ask");
    let id = next(&owner, "secret")["id"].as_str().unwrap().to_string();
    assert_eq!(next(&device, "secret")["id"], id.as_str());
    let answer = json!({"ok": {"value": "CANARY-HEADLESS-tn1", "toggle": false}});
    owner
        .send(&relay::secret_answer_by(&session, &id, &answer, "studio"))
        .unwrap();
    assert_eq!(
        agent_got(&scratch, "t1"),
        (0, format!("{answer}\n"), String::new())
    );
    assert_eq!(
        answered_then_gone(&device, &id),
        Some(relay::secret_answered(&session, &id, "laptop"))
    );

    // The paired device answers.
    agent_asks(&client, &session, "d1", "confirm");
    let id = next(&device, "secret")["id"].as_str().unwrap().to_string();
    assert_eq!(next(&owner, "secret")["id"], id.as_str());
    let approved = json!({"ok": {"approved": true}});
    device
        .send(&relay::secret_answer_by(&session, &id, &approved, "studio"))
        .unwrap();
    assert_eq!(
        agent_got(&scratch, "d1"),
        (0, format!("{approved}\n"), String::new())
    );
    assert_eq!(
        answered_then_gone(&owner, &id),
        Some(relay::secret_answered(&session, &id, "Pixel 8"))
    );
}

/// `gentle-shell-server secret` with `args`, `stdin` and, when given, the
/// server variables an agent gets (`endpoint`, `<session>:<token>`): its
/// exit code, stdout and stderr.
fn secret_command(
    scratch: &Scratch,
    args: &[&str],
    stdin: &[u8],
    server: Option<(&str, &str)>,
) -> (i32, String, String) {
    use std::io::Write as _;
    let mut command = scratch.command("secret");
    command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Without them, none of the runner's own (a run under a served agent):
    // the command must not reach the developer's real server.
    match server {
        Some((endpoint, secret)) => command
            .env(relay::SERVER_ENDPOINT_ENV, endpoint)
            .env(relay::SERVER_SECRET_ENV, secret),
        None => command
            .env_remove(relay::SERVER_ENDPOINT_ENV)
            .env_remove(relay::SERVER_SECRET_ENV),
    };
    let mut child = command.spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    let _ = input.write_all(stdin);
    drop(input);
    let out = child.wait_with_output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

/// The kind of the one `{"error"}` line `printed`.
fn error_kind(printed: &str) -> String {
    assert_eq!(printed.lines().count(), 1, "{printed:?}");
    let printed: Value = serde_json::from_str(printed).unwrap();
    assert!(printed["error"]["message"].is_string(), "{printed}");
    printed["error"]["kind"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

/// The server's `gentle-secret` fails as the app's does: one
/// `{"error":{kind,message}}` line on stdout, exit 1, nothing on stderr.
/// `bad_request` for anything but a JSON object with an `op` on stdin
/// (`--json -`), within the size limit, checked before any server is
/// reached; `no_app` outside an agent a server started or when its server
/// isn't there; `no_session` for a token the server refuses; `closed` when
/// the server goes before an answer.
#[test]
fn the_servers_gentle_secret_fails_as_the_apps_does() {
    const ASK: &str = r#"{"op":"ask","title":"Secret requested"}"#;
    let (scratch, _client, session, endpoint, token, _) = ready_to_ask("secret-cli");
    let nowhere = scratch.0.join("nowhere.sock");
    let nowhere = nowhere.to_str().unwrap();
    let ours = format!("{session}:{token}");
    let stdin = ["--json", "-"];

    let (code, printed, said) = secret_command(&scratch, &stdin, ASK.as_bytes(), None);
    assert_eq!(
        (code, error_kind(&printed), said),
        (1, "no_app".into(), "".into())
    );

    let big = format!(
        r#"{{"op":"ask","title":"{}"}}"#,
        "x".repeat(relay::SECRET_LIMIT)
    );
    for (args, input) in [
        (&[][..], ASK),
        (&["--json"][..], ASK),
        (&["--json", ASK][..], ""),
        (&["--json", "-", "extra"][..], ASK),
        (&["--yaml", "-"][..], ASK),
        (&stdin[..], "not json"),
        (&stdin[..], "[1]"),
        (&stdin[..], r#"{"title":"no op"}"#),
        (&stdin[..], r#"{"op":7}"#),
        (&stdin[..], big.as_str()),
    ] {
        let (code, printed, said) =
            secret_command(&scratch, args, input.as_bytes(), Some((nowhere, &ours)));
        let what = format!("{args:?} {}", &input[..input.len().min(40)]);
        assert_eq!(code, 1, "{what}");
        assert_eq!(error_kind(&printed), "bad_request", "{what}: {printed}");
        assert_eq!(said, "", "{what}");
    }

    let (code, printed, _) =
        secret_command(&scratch, &stdin, ASK.as_bytes(), Some((nowhere, &ours)));
    assert_eq!((code, error_kind(&printed)), (1, "no_app".into()));
    let (code, printed, _) = secret_command(
        &scratch,
        &stdin,
        ASK.as_bytes(),
        Some((&endpoint, "not-a-token")),
    );
    assert_eq!((code, error_kind(&printed)), (1, "no_app".into()));
    let forged = format!("{session}:{}", "0".repeat(64));
    let (code, printed, _) =
        secret_command(&scratch, &stdin, ASK.as_bytes(), Some((&endpoint, &forged)));
    assert_eq!((code, error_kind(&printed)), (1, "no_session".into()));

    // Waiting on the user when the server stops: `closed`.
    let shower = scratch.client();
    attach(&shower, &session, true);
    let mut command = scratch.command("secret");
    command
        .args(stdin)
        .env(relay::SERVER_ENDPOINT_ENV, &endpoint)
        .env(relay::SERVER_SECRET_ENV, &ours)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut asking = command.spawn().unwrap();
    {
        use std::io::Write as _;
        let mut input = asking.stdin.take().unwrap();
        input.write_all(ASK.as_bytes()).unwrap();
    }
    next(&shower, "secret");
    let _ = scratch.command("stop").output();
    let out = asking.wait_with_output().unwrap();
    let printed = String::from_utf8(out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(1), "{printed}");
    assert_eq!(error_kind(&printed), "closed");
    assert_eq!(String::from_utf8(out.stderr).unwrap(), "");
}
