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
        command
    }

    /// A client through `stdio`, past `hello`.
    fn client(&self) -> Connection {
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
        connection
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
    // the list.
    second.send(&relay::close(&session)).unwrap();
    assert_eq!(next(&second, "detached")["session"], session);
    loop {
        if next(&second, "sessions")["sessions"]
            .as_array()
            .unwrap()
            .is_empty()
        {
            break;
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
    let connection = pi_rpc::remote::ssh::connect("me@box", Some(2222)).unwrap();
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

/// The tailnet listener with a stand-in `tailscale` CLI that puts this
/// machine's tailnet address on loopback and names each caller from
/// `whois.json`: the owner gets in, another user is refused with why, and
/// a tagged machine won't listen unless told whom to let in.
#[test]
fn the_tailnet_listener_lets_in_the_machine_owner_only() {
    let scratch = Scratch::new("tailnet");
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
    let status = |tags: Value| {
        let status = json!({
            "BackendState": "Running",
            "Self": {"UserID": 7, "Tags": tags, "TailscaleIPs": ["127.0.0.1"]},
            "User": {"7": {"ID": 7, "LoginName": "me@example.com"}}
        });
        std::fs::write(scratch.0.join("status.json"), status.to_string()).unwrap();
    };
    let whois = |user: i64| {
        let whois = json!({
            "Node": {"ComputedName": "laptop"},
            "UserProfile": {"ID": user, "LoginName": format!("user{user}@example.com")}
        });
        std::fs::write(scratch.0.join("whois.json"), whois.to_string()).unwrap();
    };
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
    let dial = || {
        let socket = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let connection = Connection::plain(Stream::Tcp(socket), "test".into()).unwrap();
        let greeted = plain::greet(&connection, Duration::from_secs(10));
        (connection, greeted)
    };

    status(json!(["tag:server"]));
    let refused = start(&[]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("stopped at once"));
    let log = std::fs::read_to_string(scratch.0.join("state/server.log")).unwrap();
    assert!(log.contains("tagged in Tailscale"), "{log}");

    status(json!(null));
    assert!(start(&[]).status.success());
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
/// those out for port 0), so a parallel test can't take it first.
fn free_port() -> u16 {
    let start = (std::process::id() % 10_000) as u16;
    (0..10_000)
        .map(|step| 20_000 + (start + step * 7) % 10_000)
        .find(|port| std::net::TcpStream::connect(("127.0.0.1", *port)).is_err())
        .expect("a free port")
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
    let phone = pi_rpc::remote::pair(&link, "Phone", &identity).unwrap();

    // This machine is told the new device.
    let devices = relay::parse_devices(&next(&client, "devices"));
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
    assert!(pi_rpc::remote::pair(&shown, "Late", &late).is_err());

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
