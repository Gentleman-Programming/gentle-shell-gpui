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
/// `crash` by exiting with 3, and an Agent UI event with the outcome
/// widget, its `reply` back.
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
        // (`GENTLE_UI_MODE`…), which the stand-in would answer with.
        for key in relay::LAUNCH_ENV {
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

/// The phone's dictation goes to this machine's own: with no model chosen
/// it says so (502, the engine didn't run), for a preload and for exactly
/// five minutes of audio, which passes the size limit; a sample more is
/// refused by its length.
#[test]
fn phone_dictation_reaches_this_machines_dictation() {
    use pi_rpc::remote::dictation::encode_pcm16;
    let scratch = Scratch::new("webdictation");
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
    let phone = (port, web.prefix.as_str());
    let none = json!({"error": "choose a dictation model first"});
    assert_eq!(
        http(
            phone,
            "POST",
            "/api/transcribe/preload",
            None,
            Some(&json!({}))
        ),
        (502, none.clone())
    );
    let five = json!({"audio": encode_pcm16(&vec![0; 4_800_000])});
    assert_eq!(
        http(phone, "POST", "/api/transcribe", None, Some(&five)),
        (502, none)
    );
    let more = json!({"audio": encode_pcm16(&vec![0; 4_800_001])});
    assert_eq!(
        http(phone, "POST", "/api/transcribe", None, Some(&more)),
        (
            400,
            json!({"error": "audio must be at most 5 minutes (4800000 samples at 16 kHz)"})
        )
    );
}

/// The next `dictation` status, read.
fn dictation_of(connection: &Connection) -> pi_rpc::remote::dictation::DictationStatus {
    relay::parse_dictation_status(&next(connection, "dictation")).unwrap()
}

/// Dictation, asked by this machine's clients: its whole state in one
/// reply, a change kept and told to every local client, an invalid change
/// that leaves the file as it was, the catalog, and requests it can't act
/// on refused with why (a transcription's with its `id`).
#[test]
fn dictation_answers_this_machines_clients_and_keeps_what_they_set() {
    let scratch = Scratch::new("dictation");
    let local = scratch.client();
    local.send(&relay::dictation()).unwrap();
    let defaults = pi_rpc::remote::dictation::DictationSettings::default().to_json();
    let mut status = next(&local, "dictation");
    status.as_object_mut().unwrap().remove("type");
    assert_eq!(
        status,
        json!({
            "settings": defaults, "state": "unloaded", "error": null, "installed": [],
            "download": null, "loaded": null, "devices": [], "capabilities": null,
            "langid": {"id": "lang-id-voxlingua107-ecapa-q8_0", "installed": false,
                "bytes": 26_693_632, "error": null},
        })
    );

    // A change is kept and told to every local client, this one included.
    let other = scratch.client();
    local
        .send(&relay::set_dictation(
            json!({"unloadAfter": "1h", "language": "es"}),
        ))
        .unwrap();
    for client in [&local, &other] {
        let told = dictation_of(client);
        assert_eq!(told.settings.language.as_deref(), Some("es"));
        assert_eq!(told.state, pi_rpc::remote::dictation::EngineState::Unloaded);
    }
    let file = scratch.0.join("state/dictation.json");
    let kept = std::fs::read_to_string(&file).unwrap();
    assert!(kept.contains("\"1h\""), "{kept}");
    use std::os::unix::fs::PermissionsExt as _;
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );

    // An invalid change keeps nothing, and its refusal carries its id.
    let mut invalid = relay::set_dictation(json!({"unloadAfter": "2m", "style": "pretty"}));
    invalid["id"] = json!("dictation:change");
    local.send(&invalid).unwrap();
    let error = next(&local, "error");
    assert_eq!(error["message"], "style must be verbatim or clean");
    assert_eq!(error["id"], "dictation:change");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), kept);

    local.send(&relay::dictation_action("catalog")).unwrap();
    let models = relay::parse_dictation_catalog(&next(&local, "dictation_catalog")).unwrap();
    assert_eq!(models.len(), 6);
    let base = models
        .iter()
        .find(|model| model.id == "whisper-base-q5_k_m")
        .unwrap();
    assert!(base.language_hint && base.language_id);

    // Refused, with why; a transcription's refusal carries its id.
    let transcribe = |audio: Value| json!({"type": "dictation", "action": "transcribe", "id": "t1", "audio": audio});
    for (message, reason) in [
        (
            transcribe(json!("not base64!")),
            "audio must be base64 text",
        ),
        (
            transcribe(json!("AAEC")),
            "audio must be 16-bit samples: an even number of bytes",
        ),
        (
            transcribe(json!("A".repeat(12_800_004))),
            "audio must be at most 5 minutes (4800000 samples at 16 kHz)",
        ),
        (
            relay::dictation_transcribe(Some("t1"), &[0; 1600], None),
            "choose a dictation model first",
        ),
        // Exactly five minutes passes the limit; one sample more doesn't.
        (
            relay::dictation_transcribe(Some("t1"), &vec![0; 4_800_000], None),
            "choose a dictation model first",
        ),
        (
            relay::dictation_transcribe(Some("t1"), &vec![0; 4_800_001], None),
            "audio must be at most 5 minutes (4800000 samples at 16 kHz)",
        ),
        (
            relay::dictation_transcribe(Some("t1"), &[], None),
            "no audio to transcribe",
        ),
    ] {
        local.send(&message).unwrap();
        let error = next(&local, "error");
        assert_eq!(error["message"], reason);
        assert_eq!(error["id"], "t1");
    }
    // Each refusal carries the id its request had, and none without one;
    // a delete's is told at once (only why its file couldn't go comes from
    // its own thread).
    for (message, reason) in [
        (
            relay::dictation_action("preload"),
            "choose a dictation model first",
        ),
        (
            relay::dictation_download("whisper-tiny"),
            "whisper-tiny is not a dictation model",
        ),
        (
            relay::dictation_delete("whisper-tiny"),
            "whisper-tiny is not a dictation model",
        ),
        (
            relay::dictation_action("dance"),
            "unknown dictation action \"dance\"",
        ),
    ] {
        local.send(&message).unwrap();
        let error = next(&local, "error");
        assert_eq!(error["message"], reason);
        assert!(error.get("id").is_none(), "{error}");
        let mut asked = message.clone();
        asked["id"] = json!("dictation:7");
        local.send(&asked).unwrap();
        let error = next(&local, "error");
        assert_eq!(error["message"], reason, "{asked}");
        assert_eq!(error["id"], "dictation:7", "{asked}");
    }
    // Nothing above changed what is kept.
    assert_eq!(std::fs::read_to_string(&file).unwrap(), kept);
}

/// T9s.8: the language identification model is listed in the status and
/// deleted through the relay by its id, clearing the preferred languages
/// with it; every local client is told. No model is chosen, so nothing is
/// fetched.
#[test]
fn dictation_deletes_the_language_id_model_through_the_relay() {
    const LANGID: &str = "lang-id-voxlingua107-ecapa-q8_0";
    let scratch = Scratch::new("dictlangid");
    let local = scratch.client();
    local
        .send(&relay::set_dictation(
            json!({"preferredLanguages": ["es", "en"]}),
        ))
        .unwrap();
    assert_eq!(
        dictation_of(&local).settings.preferred_languages,
        ["es", "en"]
    );
    let file = scratch
        .0
        .join(format!("state/dictation/models/{LANGID}.gguf"));
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::File::create(&file)
        .unwrap()
        .set_len(26_693_632)
        .unwrap();
    local.send(&relay::dictation()).unwrap();
    let langid = dictation_of(&local).langid.unwrap();
    assert_eq!((langid.id.as_str(), langid.installed), (LANGID, true));
    let other = scratch.client();
    local.send(&relay::dictation_delete(LANGID)).unwrap();
    for client in [&local, &other] {
        let told = dictation_of(client);
        assert!(told.settings.preferred_languages.is_empty(), "{told:?}");
        assert!(!told.langid.unwrap().installed);
    }
    assert!(!file.exists());
    let kept = std::fs::read_to_string(scratch.0.join("state/dictation.json")).unwrap();
    assert!(kept.contains("\"preferredLanguages\":[]"), "{kept}");
}

/// Settings kept that the server can't read are never overwritten.
#[test]
fn dictation_settings_that_cannot_be_read_refuse_a_change() {
    let scratch = Scratch::new("dictread");
    let file = scratch.0.join("state/dictation.json");
    std::fs::create_dir_all(&file).unwrap();
    let local = scratch.client();
    local
        .send(&relay::set_dictation(json!({"language": "es"})))
        .unwrap();
    let why = next(&local, "error")["message"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        why.starts_with(&format!("could not read {}", file.display())),
        "{why}"
    );
    assert!(file.is_dir());
}

/// Errors told later carry the id of the request they answer: a download
/// that failed (the engine's and the model's), and a list of devices that
/// couldn't be made. The engine's failure is in the status too. Nothing is
/// fetched: the folder downloads go to is a file.
#[test]
fn dictation_errors_told_later_carry_the_request_id() {
    let scratch = Scratch::new("dictid");
    std::fs::create_dir_all(scratch.0.join("state")).unwrap();
    std::fs::write(scratch.0.join("state/dictation"), "not a folder").unwrap();
    let local = scratch.client();
    let mut download = relay::dictation_download("whisper-base-q5_k_m");
    download["id"] = json!("dictation:download");
    local.send(&download).unwrap();
    let engine = next(&local, "error");
    assert_eq!(engine["id"], "dictation:download");
    let engine = engine["message"].as_str().unwrap().to_string();
    assert!(
        engine.starts_with("could not download the transcribe.cpp engine: "),
        "{engine}"
    );
    let model = next(&local, "error");
    assert_eq!(model["id"], "dictation:download");
    assert!(
        model["message"]
            .as_str()
            .unwrap()
            .starts_with("could not download Whisper base (Q5_K_M): "),
        "{model}"
    );
    local.send(&relay::dictation()).unwrap();
    assert_eq!(
        dictation_of(&local).state,
        pi_rpc::remote::dictation::EngineState::Failed(engine.clone())
    );
    let mut devices = relay::dictation_action("devices");
    devices["id"] = json!("dictation:devices");
    local.send(&devices).unwrap();
    let error = next(&local, "error");
    assert_eq!(error["id"], "dictation:devices");
    assert_eq!(error["message"], engine.as_str());
}

/// Dictation is this machine's alone: its owner over the tailnet is
/// refused every dictation request, before it is read (malformed audio,
/// an unknown action), with the request's id, and nothing it sent is kept.
#[test]
fn dictation_refuses_a_client_from_another_machine() {
    let scratch = Scratch::new("dictnet");
    let tailscale = stand_in_tailscale(&scratch);
    tailnet_status(&scratch, json!(null));
    tailnet_caller(&scratch, 7);
    let port = free_port();
    let mut start = scratch.command("start");
    start.arg(format!("--tailnet={port}"));
    start.env("GENTLE_SHELL_TAILSCALE", &tailscale);
    let started = start.output().unwrap();
    assert!(started.status.success(), "{started:?}");
    let (owner, greeted) = dial_tailnet(port).unwrap();
    assert!(greeted.unwrap().is_some());
    for message in [
        relay::dictation(),
        relay::set_dictation(json!({"language": "es"})),
        relay::dictation_action("preload"),
        relay::dictation_action("catalog"),
        relay::dictation_action("devices"),
        relay::dictation_action("cancel"),
        relay::dictation_download("whisper-base-q5_k_m"),
        relay::dictation_delete("whisper-base-q5_k_m"),
        relay::dictation_action("unload"),
        relay::dictation_action("dance"),
        relay::dictation_transcribe(Some("t1"), &[0; 16], None),
        json!({"type": "dictation", "action": "transcribe", "audio": "not base64!"}),
    ] {
        let mut message = message;
        message["id"] = json!("dictation:9");
        owner.send(&message).unwrap();
        let error = next(&owner, "error");
        assert_eq!(
            error["message"], "only a client on this machine may use this machine's dictation",
            "{message}"
        );
        assert_eq!(error["id"], "dictation:9", "{message}");
    }
    assert!(!scratch.0.join("state/dictation.json").exists());
}

/// T2u.5 (R3-004): a client that leaves frees the places its
/// transcriptions held in dictation's queue at once, through the host.
/// The load never ends: the engine library is a FIFO nothing writes to, so
/// the worker blocks opening it. One client's transcriptions fill the
/// queue (the rest of them, and another client's, are told dictation is
/// busy); once that client goes, the other's are let in. However the test
/// ends, the FIFO is opened for writing before the server is stopped, so
/// a worker still blocked on it goes on (and fails to load) instead of
/// staying behind.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn a_client_that_leaves_frees_the_places_its_transcriptions_held() {
    const BUSY: &str = "dictation is busy, try again";
    let scratch = Scratch::new("dictleft");
    let dictation = scratch.0.join("state/dictation");
    let native = dictation.join("native-0.6.0-linux-x86_64-cpu-vulkan");
    std::fs::create_dir_all(&native).unwrap();
    std::fs::create_dir_all(dictation.join("models")).unwrap();
    std::fs::write(native.join("contract.json"), "{}").unwrap();
    assert!(
        Command::new("mkfifo")
            .arg(native.join("libtranscribe.so"))
            .status()
            .unwrap()
            .success()
    );
    // Dropped before `scratch`, which stops the server.
    let _unblock = Unblock(native.join("libtranscribe.so"));
    std::fs::File::create(dictation.join("models/whisper-base-q5_k_m.gguf"))
        .unwrap()
        .set_len(63_786_048)
        .unwrap();
    let leaving = scratch.client();
    leaving
        .send(&relay::set_dictation(
            json!({"model": "whisper-base-q5_k_m"}),
        ))
        .unwrap();
    assert_eq!(
        dictation_of(&leaving).installed,
        vec!["whisper-base-q5_k_m".to_string()]
    );
    // Six asked: four wait for the load, two are told it is busy.
    for n in 0..6 {
        let id = format!("a{n}");
        leaving
            .send(&relay::dictation_transcribe(Some(&id), &[0; 16], None))
            .unwrap();
    }
    for _ in 0..2 {
        assert_eq!(next(&leaving, "error")["message"], BUSY);
    }
    let staying = scratch.client();
    // The error answering `id`, if one comes within `wait`.
    let refusal = |id: &str, wait: Duration| {
        let until = std::time::Instant::now() + wait;
        loop {
            let left = until.saturating_duration_since(std::time::Instant::now());
            let message = plain::first_message(&staying, left)?;
            if message["type"] == "error" && message["id"] == id {
                return Some(message["message"].as_str().unwrap_or_default().to_string());
            }
        }
    };
    staying
        .send(&relay::dictation_transcribe(Some("b0"), &[0; 16], None))
        .unwrap();
    assert_eq!(
        refusal("b0", Duration::from_secs(10)).as_deref(),
        Some(BUSY)
    );
    drop(leaving);
    let until = std::time::Instant::now() + Duration::from_secs(10);
    for attempt in 1.. {
        let id = format!("b{attempt}");
        staying
            .send(&relay::dictation_transcribe(Some(&id), &[0; 16], None))
            .unwrap();
        match refusal(&id, Duration::from_millis(500)) {
            None => break,
            Some(why) => assert_eq!(why, BUSY),
        }
        assert!(
            std::time::Instant::now() < until,
            "the leaving client's transcriptions still hold the queue"
        );
    }
}

/// Opens the FIFO it holds for writing, without waiting, when dropped: a
/// worker blocked opening it to read goes on; with none, nothing.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
struct Unblock(std::path::PathBuf);

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
impl Drop for Unblock {
    fn drop(&mut self) {
        use std::os::unix::fs::OpenOptionsExt;
        // Linux's O_NONBLOCK: opening a FIFO nobody reads fails at once.
        const O_NONBLOCK: i32 = 0o4000;
        let _ = std::fs::OpenOptions::new()
            .write(true)
            .custom_flags(O_NONBLOCK)
            .open(&self.0);
    }
}

/// T2w.4 (R3-deferred-devices-error-host-untested): devices a client asks
/// for while the model loads are listed once that load fails, and why that
/// listing failed reaches that client, with its request's id, through the
/// host; the status keeps the load's failure alone (T2w.1). The engine
/// library is a FIFO the loading worker blocks opening; once the devices
/// were put off, a file that is no library takes its name and the FIFO is
/// opened for writing, so the load fails, and so does the listing after
/// it.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn devices_asked_for_during_a_load_that_fails_tell_why_with_the_request_id() {
    use pi_rpc::remote::dictation::EngineState;
    let scratch = Scratch::new("dictrelist");
    let dictation = scratch.0.join("state/dictation");
    let native = dictation.join("native-0.6.0-linux-x86_64-cpu-vulkan");
    std::fs::create_dir_all(&native).unwrap();
    std::fs::create_dir_all(dictation.join("models")).unwrap();
    std::fs::write(native.join("contract.json"), "{}").unwrap();
    let library = native.join("libtranscribe.so");
    let fifo = native.join("blocked.fifo");
    assert!(
        Command::new("mkfifo")
            .arg(&library)
            .status()
            .unwrap()
            .success()
    );
    // Dropped before `scratch`, which stops the server: whichever name the
    // FIFO has, a worker blocked on it goes on.
    let _unblock = (Unblock(library.clone()), Unblock(fifo.clone()));
    std::fs::File::create(dictation.join("models/whisper-base-q5_k_m.gguf"))
        .unwrap()
        .set_len(63_786_048)
        .unwrap();
    let local = scratch.client();
    local
        .send(&relay::set_dictation(
            json!({"model": "whisper-base-q5_k_m"}),
        ))
        .unwrap();
    assert_eq!(dictation_of(&local).state, EngineState::Unloaded);
    local.send(&relay::dictation_action("preload")).unwrap();
    // The reply and the load's own word, in either order.
    for _ in 0..2 {
        assert_eq!(dictation_of(&local).state, EngineState::Loading);
    }
    let mut devices = relay::dictation_action("devices");
    devices["id"] = json!("dictation:devices");
    local.send(&devices).unwrap();
    // Put off: the reply is how it stands, still loading.
    assert_eq!(dictation_of(&local).state, EngineState::Loading);
    std::fs::rename(&library, &fifo).unwrap();
    std::fs::write(&library, "not a library").unwrap();
    drop(Unblock(fifo.clone()));
    // The load's failure is told first; then why the listing failed.
    let mut failed = None;
    let error = loop {
        let message =
            plain::first_message(&local, Duration::from_secs(10)).expect("no message came");
        if let Some(status) = relay::parse_dictation_status(&message) {
            if matches!(status.state, EngineState::Failed(_)) && failed.is_none() {
                failed = Some(status.state);
            }
        } else if message["type"] == "error" {
            break message;
        }
    };
    assert_eq!(error["id"], "dictation:devices", "{error}");
    assert!(!error["message"].as_str().unwrap().is_empty(), "{error}");
    let Some(EngineState::Failed(load)) = failed else {
        panic!("the load's failure wasn't told first: {failed:?}");
    };
    local.send(&relay::dictation()).unwrap();
    let status = dictation_of(&local);
    assert_eq!(status.state, EngineState::Failed(load));
    assert!(status.devices.is_empty());
}

/// 16 kHz mono 16-bit PCM from a WAV file.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn wav_samples(path: &Path) -> Vec<i16> {
    let bytes = std::fs::read(path).unwrap();
    let word = |at: usize| u16::from_le_bytes([bytes[at], bytes[at + 1]]);
    let long = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    assert_eq!(&bytes[..4], b"RIFF");
    assert_eq!((word(22), long(24), word(34)), (1, 16_000, 16));
    let mut at = 12;
    while &bytes[at..at + 4] != b"data" {
        at += 8 + long(at + 4) as usize;
    }
    let size = long(at + 4) as usize;
    bytes[at + 8..at + 8 + size]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&sample| i16::from_le_bytes(sample))
        .collect()
}

/// The whole way with the real engine: a state folder holding the engine
/// and whisper base where the server downloads them, a local client that
/// chooses the model, preloads it and transcribes a WAV over the relay.
/// Needs an extracted transcribe.cpp 0.6.0 bundle for this platform
/// (`GSS_TRANSCRIBE_NATIVE`), whisper-base-Q5_K_M.gguf
/// (`GSS_TRANSCRIBE_MODEL`) and a 16 kHz mono 16-bit WAV
/// (`GSS_TRANSCRIBE_AUDIO`). With `GSS_TRANSCRIBE_LANGID`
/// (lang-id-voxlingua107-ecapa-Q8_0.gguf) and English speech, it then
/// prefers Spanish and English and is told the take was in English.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
#[ignore = "needs GSS_TRANSCRIBE_NATIVE, GSS_TRANSCRIBE_MODEL and GSS_TRANSCRIBE_AUDIO"]
fn the_real_engine_transcribes_through_the_relay() {
    use pi_rpc::remote::dictation::EngineState;
    let (Some(native), Some(model), Some(audio)) = (
        std::env::var_os("GSS_TRANSCRIBE_NATIVE"),
        std::env::var_os("GSS_TRANSCRIBE_MODEL"),
        std::env::var_os("GSS_TRANSCRIBE_AUDIO"),
    ) else {
        eprintln!("skipped: GSS_TRANSCRIBE_NATIVE, _MODEL and _AUDIO are not all set");
        return;
    };
    let scratch = Scratch::new("dictreal");
    let dictation = scratch.0.join("state/dictation");
    std::fs::create_dir_all(dictation.join("models")).unwrap();
    std::os::unix::fs::symlink(
        native,
        dictation.join("native-0.6.0-linux-x86_64-cpu-vulkan"),
    )
    .unwrap();
    std::os::unix::fs::symlink(model, dictation.join("models/whisper-base-q5_k_m.gguf")).unwrap();
    let local = scratch.client();
    local
        .send(&relay::set_dictation(
            json!({"model": "whisper-base-q5_k_m"}),
        ))
        .unwrap();
    let chosen = dictation_of(&local);
    assert_eq!(chosen.installed, vec!["whisper-base-q5_k_m".to_string()]);
    let asked = std::time::Instant::now();
    local.send(&relay::dictation_action("preload")).unwrap();
    // Loading may take most of a minute on a cold GPU driver cache.
    let loaded = loop {
        let message = plain::first_message(&local, Duration::from_secs(300)).expect("no status");
        if let Some(status) = relay::parse_dictation_status(&message) {
            match status.state {
                EngineState::Loaded => break status,
                EngineState::Failed(why) => panic!("the model did not load: {why}"),
                _ => {}
            }
        }
    };
    eprintln!("loaded in {:?}: {:?}", asked.elapsed(), loaded.loaded);
    assert!(loaded.loaded.is_some());
    assert!(!loaded.devices.is_empty());
    let samples = wav_samples(Path::new(&audio));
    local
        .send(&relay::dictation_transcribe(Some("real"), &samples, None))
        .unwrap();
    let reply = loop {
        let message = plain::first_message(&local, Duration::from_secs(120)).expect("no text");
        if message["type"] == "error" {
            panic!("transcription failed: {message}");
        }
        if let Some(text) = relay::parse_dictation_text(&message) {
            break text;
        }
    };
    eprintln!(
        "text {:?} in {} ms for {} ms of audio",
        reply.text, reply.ms, reply.audio_ms
    );
    assert_eq!(reply.id.as_deref(), Some("real"));
    assert!(reply.text.to_lowercase().contains("dictation"), "{reply:?}");
    assert_eq!(reply.audio_ms, samples.len() as u64 * 1000 / 16_000);
    if let Some(langid) = std::env::var_os("GSS_TRANSCRIBE_LANGID") {
        use pi_rpc::remote::dictation::LanguageAbilities;
        std::os::unix::fs::symlink(
            langid,
            dictation.join("models/lang-id-voxlingua107-ecapa-q8_0.gguf"),
        )
        .unwrap();
        local
            .send(&relay::set_dictation(
                json!({"preferredLanguages": ["es", "en"]}),
            ))
            .unwrap();
        let told = dictation_of(&local);
        assert_eq!(told.settings.preferred_languages, ["es", "en"]);
        assert_eq!(
            told.capabilities,
            Some(LanguageAbilities {
                language_hint: true,
                language_id: true,
            })
        );
        local
            .send(&relay::dictation_transcribe(
                Some("preferred"),
                &samples,
                None,
            ))
            .unwrap();
        let preferred = loop {
            let message = plain::first_message(&local, Duration::from_secs(120)).expect("no text");
            if message["type"] == "error" {
                panic!("transcription failed: {message}");
            }
            if let Some(text) = relay::parse_dictation_text(&message) {
                break text;
            }
        };
        eprintln!("preferring es, en: {preferred:?}");
        assert_eq!(preferred.id.as_deref(), Some("preferred"));
        assert_eq!(preferred.language.as_deref(), Some("en"));
    }
    // A loaded model isn't deleted; unloaded, it is.
    local
        .send(&relay::dictation_delete("whisper-base-q5_k_m"))
        .unwrap();
    assert_eq!(
        next(&local, "error")["message"],
        "Whisper base (Q5_K_M) is loaded; unload it first"
    );
    local.send(&relay::dictation_action("unload")).unwrap();
    while dictation_of(&local).state != EngineState::Unloaded {}
}

/// T9t.2 (L51 R4-002, verify mxf1ani9) through the relay: a delete of the
/// language identification model whose file can't be removed answers why,
/// to who asked, and the preferred languages it cleared come back, kept
/// and told.
#[cfg(unix)]
#[test]
fn a_failed_delete_of_the_language_id_model_keeps_the_preferred_languages() {
    use std::os::unix::fs::PermissionsExt as _;
    const LANGID: &str = "lang-id-voxlingua107-ecapa-q8_0";
    let scratch = Scratch::new("langid-keep");
    let models = scratch.0.join("state/dictation/models");
    std::fs::create_dir_all(&models).unwrap();
    let file = models.join(format!("{LANGID}.gguf"));
    std::fs::File::create(&file)
        .unwrap()
        .set_len(26_693_632)
        .unwrap();
    let writable = |yes: bool| {
        let mode = if yes { 0o755 } else { 0o555 };
        std::fs::set_permissions(&models, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    writable(false);
    // Whoever may write anyway (root) can't make the removal fail.
    if std::fs::File::create(models.join("probe")).is_ok() {
        writable(true);
        eprintln!("skipped: this user writes into a read-only folder");
        return;
    }
    let local = scratch.client();
    local
        .send(&relay::set_dictation(
            json!({"preferredLanguages": ["es", "en"]}),
        ))
        .unwrap();
    assert_eq!(
        dictation_of(&local).settings.preferred_languages,
        ["es", "en"]
    );
    local.send(&relay::dictation_delete(LANGID)).unwrap();
    let error = next(&local, "error");
    writable(true);
    let message = error["message"].as_str().unwrap();
    assert!(
        message.starts_with(&format!("could not delete {}: ", file.display())),
        "{error}"
    );
    assert!(file.exists());
    local.send(&relay::dictation()).unwrap();
    assert_eq!(
        dictation_of(&local).settings.preferred_languages,
        ["es", "en"]
    );
    let kept: Value = serde_json::from_str(
        &std::fs::read_to_string(scratch.0.join("state/dictation.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(kept["preferredLanguages"], json!(["es", "en"]));
}

/// The verifier's real-engine probes of T9s (verify mxf1ani9), kept as
/// ignored tests. They need an extracted transcribe.cpp 0.6.0 bundle
/// (`GSS_TRANSCRIBE_NATIVE`), whisper-base-Q5_K_M.gguf
/// (`GSS_TRANSCRIBE_MODEL`), lang-id-voxlingua107-ecapa-Q8_0.gguf
/// (`GSS_TRANSCRIBE_LANGID`) and a 16 kHz mono 16-bit WAV of English
/// speech (`GSS_TRANSCRIBE_AUDIO`). Every wait on a connection fails the
/// test when it times out, so none leaves a reader behind that would take
/// a later message.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod t9s_probes {
    use super::*;
    use pi_rpc::remote::dictation::{DictationStatus, DictationText, EngineState};

    const LANGID: &str = "lang-id-voxlingua107-ecapa-q8_0";
    const WHISPER: &str = "whisper-base-q5_k_m";

    fn env(name: &str) -> PathBuf {
        let name = format!("GSS_TRANSCRIBE_{name}");
        PathBuf::from(std::env::var_os(&name).unwrap_or_else(|| panic!("{name} is not set")))
    }

    /// The engine and whisper base where the server keeps them; the
    /// models folder.
    fn setup(scratch: &Scratch) -> PathBuf {
        let dictation = scratch.0.join("state/dictation");
        std::fs::create_dir_all(dictation.join("models")).unwrap();
        std::os::unix::fs::symlink(
            env("NATIVE"),
            dictation.join("native-0.6.0-linux-x86_64-cpu-vulkan"),
        )
        .unwrap();
        std::os::unix::fs::symlink(
            env("MODEL"),
            dictation.join(format!("models/{WHISPER}.gguf")),
        )
        .unwrap();
        dictation.join("models")
    }

    fn langid_file(models: &Path) -> PathBuf {
        models.join(format!("{LANGID}.gguf"))
    }

    /// The first status that `holds`; a failed engine fails the test.
    fn wait(c: &Connection, holds: impl Fn(&DictationStatus) -> bool) -> DictationStatus {
        loop {
            let m = plain::first_message(c, Duration::from_secs(300)).expect("no status");
            if let Some(status) = relay::parse_dictation_status(&m) {
                if let EngineState::Failed(why) = &status.state {
                    panic!("failed: {why}");
                }
                if holds(&status) {
                    return status;
                }
            }
        }
    }

    fn loaded(c: &Connection) -> DictationStatus {
        c.send(&relay::dictation_action("preload")).unwrap();
        wait(c, |s| s.state == EngineState::Loaded)
    }

    fn unload(c: &Connection) {
        c.send(&relay::dictation_action("unload")).unwrap();
        wait(c, |s| s.state == EngineState::Unloaded);
    }

    /// (pid, arguments) of this scratch's dictation workers that load a
    /// model.
    fn workers(scratch: &Scratch) -> Vec<(u32, Vec<String>)> {
        let mark = scratch.0.to_string_lossy().to_string();
        let mut found = Vec::new();
        for entry in std::fs::read_dir("/proc").unwrap().flatten() {
            let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
                continue;
            };
            let Ok(raw) = std::fs::read(entry.path().join("cmdline")) else {
                continue;
            };
            let args: Vec<String> = raw
                .split(|&b| b == 0)
                .filter(|a| !a.is_empty())
                .map(|a| String::from_utf8_lossy(a).to_string())
                .collect();
            if args.iter().any(|a| a == "dictation-worker")
                && args.iter().any(|a| a == "--model")
                && args.iter().any(|a| a.contains(&mark))
            {
                found.push((pid, args));
            }
        }
        found
    }

    fn transcribe(c: &Connection, id: &str) -> Result<DictationText, Value> {
        let samples = wav_samples(&env("AUDIO"));
        c.send(&relay::dictation_transcribe(Some(id), &samples, None))
            .unwrap();
        loop {
            let m = plain::first_message(c, Duration::from_secs(120)).expect("no text");
            if m["type"] == "error" && m["id"] == id {
                return Err(m);
            }
            if let Some(t) = relay::parse_dictation_text(&m) {
                return Ok(t);
            }
        }
    }

    fn log(scratch: &Scratch) -> String {
        std::fs::read_to_string(scratch.0.join("state/server.log")).unwrap_or_default()
    }

    /// T9s.2/.5/.8: no `--langid` with none preferred; preferred set while
    /// a worker runs loads it at the next run, once; a delete is refused
    /// while a worker was given it; cleared, the next worker isn't given
    /// it, and the delete is accepted.
    #[test]
    #[ignore = "needs GSS_TRANSCRIBE_NATIVE, _MODEL, _LANGID and _AUDIO"]
    fn the_langid_model_is_given_only_while_languages_are_preferred() {
        let scratch = Scratch::new("t9s-a");
        let models = setup(&scratch);
        std::os::unix::fs::symlink(env("LANGID"), langid_file(&models)).unwrap();
        let c = scratch.client();
        c.send(&relay::set_dictation(json!({"model": WHISPER})))
            .unwrap();
        assert_eq!(dictation_of(&c).installed, vec![WHISPER.to_string()]);
        loaded(&c);
        let w = workers(&scratch);
        assert_eq!(w.len(), 1);
        assert!(
            !w[0].1.iter().any(|a| a == "--langid"),
            "--langid passed with none preferred"
        );
        let pid = w[0].0;
        c.send(&relay::set_dictation(
            json!({"preferredLanguages": ["es", "en"]}),
        ))
        .unwrap();
        assert_eq!(dictation_of(&c).state, EngineState::Loaded);
        let first = transcribe(&c, "one").unwrap();
        transcribe(&c, "two").unwrap();
        assert_eq!(
            workers(&scratch).iter().map(|w| w.0).collect::<Vec<_>>(),
            vec![pid]
        );
        assert_eq!(first.language.as_deref(), Some("en"));
        assert_eq!(
            log(&scratch)
                .matches("language identification loaded in")
                .count(),
            1
        );
        // Given by a run: refused.
        c.send(&relay::dictation_delete(LANGID)).unwrap();
        assert_eq!(
            next(&c, "error")["message"],
            "the language identification model is in use; unload the model first"
        );
        c.send(&relay::dictation()).unwrap();
        assert_eq!(dictation_of(&c).settings.preferred_languages, ["es", "en"]);
        assert!(langid_file(&models).exists());
        unload(&c);
        loaded(&c);
        assert!(workers(&scratch)[0].1.iter().any(|a| a == "--langid"));
        c.send(&relay::set_dictation(json!({"preferredLanguages": []})))
            .unwrap();
        assert_eq!(dictation_of(&c).state, EngineState::Loaded);
        unload(&c);
        loaded(&c);
        assert!(!workers(&scratch)[0].1.iter().any(|a| a == "--langid"));
        transcribe(&c, "three").unwrap();
        // Not given to this worker: deleted.
        c.send(&relay::dictation_delete(LANGID)).unwrap();
        wait(&c, |s| s.langid.as_ref().is_some_and(|l| !l.installed));
        assert!(std::fs::symlink_metadata(langid_file(&models)).is_err());
        // Deleting it again when it isn't there is no error: the status
        // comes, as after any delete.
        c.send(&relay::dictation_delete(LANGID)).unwrap();
        assert!(!dictation_of(&c).langid.unwrap().installed);
        unload(&c);
    }

    /// T9s.4: a damaged identification model is told (`languageId` false,
    /// `langid.error`), transcription goes on, and the next worker tries
    /// again.
    #[test]
    #[ignore = "needs GSS_TRANSCRIBE_NATIVE, _MODEL, _LANGID and _AUDIO"]
    fn a_damaged_langid_model_is_told_and_the_next_worker_tries_again() {
        let scratch = Scratch::new("t9s-b");
        let models = setup(&scratch);
        let file = langid_file(&models);
        std::fs::File::create(&file)
            .unwrap()
            .set_len(26_693_632)
            .unwrap();
        let c = scratch.client();
        c.send(&relay::set_dictation(
            json!({"model": WHISPER, "preferredLanguages": ["es", "en"]}),
        ))
        .unwrap();
        dictation_of(&c);
        let s = loaded(&c);
        assert!(!s.capabilities.unwrap().language_id);
        let langid = s.langid.unwrap();
        assert!(langid.error.is_some() && langid.installed);
        transcribe(&c, "c1").unwrap();
        // Given (if failed): refused.
        c.send(&relay::dictation_delete(LANGID)).unwrap();
        assert_eq!(
            next(&c, "error")["message"],
            "the language identification model is in use; unload the model first"
        );
        unload(&c);
        std::fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink(env("LANGID"), &file).unwrap();
        let s = loaded(&c);
        assert!(s.capabilities.unwrap().language_id);
        assert_eq!(s.langid.unwrap().error, None);
        assert_eq!(
            transcribe(&c, "c2").unwrap().language.as_deref(),
            Some("en")
        );
        unload(&c);
    }
}
