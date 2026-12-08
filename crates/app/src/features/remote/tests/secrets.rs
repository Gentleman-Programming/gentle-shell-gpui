//! `gentle-secret` requests a server routes by the asking agent's token
//! (T10a; another machine's, T10d): which tabs take them, how one reaches
//! the window and how its answer goes back. The servers are played by the
//! test over socket pairs.
#![cfg(unix)]

use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use gentle_core::remote_machines::{self, Machine as Saved, THIS_MACHINE};
use gentle_core::secret::{Request, answered};
use gpui_kit::TestAppContext;
use pi_rpc::remote::Connection;
use pi_rpc::remote::relay as wire;
use serde_json::{Value, json};

use super::super::{SessionRef, machines, route_secrets};
use super::Scratch;
use crate::platform::instance::Incoming;

/// A server's connection whose other end records what the app sends.
fn recorded() -> (Connection, Receiver<Value>) {
    use std::io::BufRead as _;

    let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
    let connection = Connection::plain(pi_rpc::remote::Stream::Unix(ours), "here".into()).unwrap();
    let (sent, received) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(theirs).lines() {
            let Ok(line) = line else { break };
            if let Ok(message) = serde_json::from_str(&line) {
                let _ = sent.send(message);
            }
        }
    });
    (connection, received)
}

/// The next message of `kind` the app sent; `None` when none comes soon.
fn sent(received: &Receiver<Value>, kind: &str) -> Option<Value> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        match received.recv_timeout(left) {
            Ok(message) if message["type"] == kind => return Some(message),
            Ok(_) => {}
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => break,
        }
    }
    None
}

/// The app with this machine's server, and another machine's, connected
/// over recorded connections; what each is sent comes on its receiver.
fn two_servers(
    scratch: &Scratch,
    cx: &mut TestAppContext,
) -> (Receiver<Value>, Saved, Receiver<Value>) {
    scratch.start(cx);
    let (here, from_here) = recorded();
    cx.update(|cx| super::super::serve_this_machine(here, Vec::new(), cx));
    let address = remote_machines::SshAddress::parse("me@studio").unwrap();
    let other = Saved::over_ssh(&address);
    let (there, from_there) = recorded();
    let hello = json!({"type": "hello", "version": 1, "closeUndo": true});
    cx.update(|cx| super::super::serve_machine(other.clone(), there, &hello, Vec::new(), cx));
    (from_here, other, from_there)
}

fn at(machine: &str, session: &str) -> SessionRef {
    SessionRef {
        machine: machine.to_string(),
        machine_name: "m".into(),
        session: session.to_string(),
        title: "t".into(),
    }
}

/// A6, T10d D1: a tab of this machine's server takes its secrets, and so
/// does a tab following another machine's session (over SSH, the tailnet
/// or a pairing link): every attach says so, a reattach after the machine
/// came back too.
#[gpui_kit::test]
fn every_tab_following_a_servers_session_takes_its_secrets(cx: &mut TestAppContext) {
    let scratch = Scratch::new("secrets-take");
    let (from_here, other, from_there) = two_servers(&scratch, cx);
    let (_here, _) = cx
        .update(|cx| machines::follow(&at(THIS_MACHINE, "s1"), cx))
        .unwrap();
    assert_eq!(
        sent(&from_here, "attach"),
        Some(wire::attach_taking_secrets("s1"))
    );
    let (_there, _incoming) = cx
        .update(|cx| machines::follow(&at(&other.fingerprint, "s1"), cx))
        .unwrap();
    assert_eq!(
        sent(&from_there, "attach"),
        Some(wire::attach_taking_secrets("s1"))
    );
    let (there, from_there) = recorded();
    let hello = json!({"type": "hello", "version": 1, "closeUndo": true});
    cx.update(|cx| machines::reconnect(&other.fingerprint, Some(there), &hello, cx));
    assert_eq!(
        sent(&from_there, "attach"),
        Some(wire::attach_taking_secrets("s1"))
    );
}

/// The next item the window was handed, within a few seconds.
fn handed(requests: &async_channel::Receiver<Incoming>) -> Incoming {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(item) = requests.try_recv() {
            return item;
        }
        assert!(Instant::now() < deadline, "nothing reached the window");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A6: a request this machine's server routes reaches the window under an
/// id of the app's own, with the machine and session it is for; the
/// dialog's answer goes back to the server under the server's id. A request
/// it says is gone closes its dialog, and so does losing the server; one
/// that isn't one never reaches the window.
#[gpui_kit::test]
fn a_routed_secret_reaches_the_window_and_its_answer_goes_back(cx: &mut TestAppContext) {
    let scratch = Scratch::new("secrets-route");
    let (from_here, _other, from_there) = two_servers(&scratch, cx);
    let (to_window, requests) = async_channel::unbounded();
    cx.update(|cx| route_secrets(to_window, cx));
    let request = json!({"op": "ask", "title": "Secret requested"});

    cx.update(|cx| machines::route(THIS_MACHINE, &wire::secret("s1", "secret-7", &request), cx));
    let (first, reply) = match handed(&requests) {
        Incoming::ServedSecret {
            id,
            machine,
            session,
            request: asked,
            reply,
        } => {
            assert_eq!((machine.as_str(), session.as_str()), (THIS_MACHINE, "s1"));
            assert_eq!(asked, Request::parse(&request.to_string()).unwrap());
            (id, reply)
        }
        _ => panic!("expected a routed secret request"),
    };
    reply.send(answered("CANARY-A6", false)).unwrap();
    let answer = sent(&from_here, "secret_answer").expect("the answer goes back");
    assert_eq!(
        answer,
        wire::secret_answer_by(
            "s1",
            "secret-7",
            &answered("CANARY-A6", false),
            wire::BY_THIS_COMPUTER
        )
    );

    cx.update(|cx| machines::route(THIS_MACHINE, &wire::secret("s1", "secret-8", &request), cx));
    let (second, _reply) = match handed(&requests) {
        Incoming::ServedSecret { id, reply, .. } => (id, reply),
        _ => panic!("expected a routed secret request"),
    };
    assert_ne!(second, first);
    cx.update(|cx| machines::route(THIS_MACHINE, &wire::secret_gone("s1", "secret-8"), cx));
    assert!(matches!(handed(&requests), Incoming::SecretGone { id } if id == second));

    cx.update(|cx| machines::route(THIS_MACHINE, &wire::secret("s1", "secret-9", &request), cx));
    let (third, _reply) = match handed(&requests) {
        Incoming::ServedSecret { id, reply, .. } => (id, reply),
        _ => panic!("expected a routed secret request"),
    };
    cx.update(|cx| machines::reconnect(THIS_MACHINE, None, &json!({}), cx));
    assert!(matches!(handed(&requests), Incoming::SecretGone { id } if id == third));

    // Not one: answered by the app itself, never shown.
    let (here, from_here) = recorded();
    cx.update(|cx| super::super::serve_this_machine(here, Vec::new(), cx));
    let bad = json!({"type": "secret", "session": "s1", "id": "secret-10",
        "request": {"op": "eval"}});
    cx.update(|cx| machines::route(THIS_MACHINE, &bad, cx));
    let refused = sent(&from_here, "secret_answer").expect("a bad request is answered");
    assert_eq!(refused["id"], "secret-10");
    assert_eq!(refused["answer"]["error"]["kind"], "bad_request");
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        requests.try_recv().is_err(),
        "nothing else reached the window"
    );
    assert!(from_there.try_iter().all(|m| m["type"] != "secret_answer"));
}

/// This computer's name as the app gives it to another machine's server:
/// its host name, without its domain.
fn this_computers_name() -> String {
    let name = sysinfo::System::host_name().unwrap_or_default();
    let name = name.split('.').next().unwrap_or_default().to_string();
    if name.is_empty() {
        wire::BY_THIS_COMPUTER.to_string()
    } else {
        name
    }
}

/// T10d D1: another machine's routed request reaches the window naming
/// that machine, under an id of the app's own that never matches one of
/// this machine's, even when both servers number it the same; its answer
/// goes back over that machine's connection alone, naming this computer
/// by its host name ("this computer" would name the other machine there).
/// That machine saying it's gone closes its dialog only, and so does losing
/// that machine: this machine's dialog stays.
#[gpui_kit::test]
fn another_machines_secret_shows_here_and_its_answer_goes_back_there(cx: &mut TestAppContext) {
    let scratch = Scratch::new("secrets-there");
    let (from_here, other, from_there) = two_servers(&scratch, cx);
    let (to_window, requests) = async_channel::unbounded();
    cx.update(|cx| route_secrets(to_window, cx));
    let request = json!({"op": "ask", "title": "Secret requested"});
    let shown = |requests: &async_channel::Receiver<Incoming>| match handed(requests) {
        Incoming::ServedSecret {
            id,
            machine,
            session,
            reply,
            ..
        } => (id, machine, session, reply),
        _ => panic!("expected a routed secret request"),
    };

    let asked = wire::secret("s1", "secret-7", &request);
    cx.update(|cx| machines::route(&other.fingerprint, &asked, cx));
    let (theirs, machine, session, reply) = shown(&requests);
    assert_eq!((machine, session), (other.fingerprint.clone(), "s1".into()));
    cx.update(|cx| machines::route(THIS_MACHINE, &asked, cx));
    let (ours, machine, _, _ours_reply) = shown(&requests);
    assert_eq!(machine, THIS_MACHINE);
    assert_ne!(
        theirs, ours,
        "one id per dialog, whatever the servers call them"
    );

    reply.send(answered("CANARY-T10D", false)).unwrap();
    let answer = sent(&from_there, "secret_answer").expect("the answer goes back there");
    assert_eq!(
        answer,
        wire::secret_answer_by(
            "s1",
            "secret-7",
            &answered("CANARY-T10D", false),
            &this_computers_name()
        )
    );
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        from_here.try_iter().all(|m| m["type"] != "secret_answer"),
        "nothing went to this machine's server"
    );

    // Gone there: only that machine's dialog closes.
    cx.update(|cx| machines::route(&other.fingerprint, &asked, cx));
    let (again, _, _, _reply) = shown(&requests);
    let gone = wire::secret_gone("s1", "secret-7");
    cx.update(|cx| machines::route(&other.fingerprint, &gone, cx));
    assert!(matches!(handed(&requests), Incoming::SecretGone { id } if id == again));

    // That machine lost: its dialogs close, this machine's stays.
    cx.update(|cx| machines::route(&other.fingerprint, &asked, cx));
    let (last, _, _, _reply) = shown(&requests);
    cx.update(|cx| machines::reconnect(&other.fingerprint, None, &json!({}), cx));
    assert!(matches!(handed(&requests), Incoming::SecretGone { id } if id == last));
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        requests.try_recv().is_err(),
        "this machine's dialog ({ours}) stays"
    );
    // Still this machine's to close.
    cx.update(|cx| machines::route(THIS_MACHINE, &gone, cx));
    assert!(matches!(handed(&requests), Incoming::SecretGone { id } if id == ours));
}

/// T10d D1: who answered another machine's request shown here reaches the
/// tab following that machine's session, never this machine's tab of a
/// session with the same id; a request of the same id this machine's
/// server showed doesn't make that machine's note reach a tab.
#[gpui_kit::test]
fn who_answered_another_machines_secret_reaches_its_tab_alone(cx: &mut TestAppContext) {
    let scratch = Scratch::new("secrets-there-answered");
    let (from_here, other, from_there) = two_servers(&scratch, cx);
    let (to_window, requests) = async_channel::unbounded();
    cx.update(|cx| route_secrets(to_window, cx));
    let (_here_tab, here) = cx
        .update(|cx| machines::follow(&at(THIS_MACHINE, "s1"), cx))
        .unwrap();
    let (_there_tab, there) = cx
        .update(|cx| machines::follow(&at(&other.fingerprint, "s1"), cx))
        .unwrap();
    sent(&from_here, "attach").expect("the tab here attaches");
    sent(&from_there, "attach").expect("the tab there attaches");
    let snapshot = wire::snapshot("s1", json!([]), json!({}), vec![], None);
    cx.update(|cx| machines::route(THIS_MACHINE, &snapshot, cx));
    cx.update(|cx| machines::route(&other.fingerprint, &snapshot, cx));
    let request = json!({"op": "ask", "title": "Secret requested"});

    // Shown from this machine only: that machine's note of the same id
    // isn't one of ours.
    let asked = wire::secret("s1", "secret-1", &request);
    cx.update(|cx| machines::route(THIS_MACHINE, &asked, cx));
    let _shown_here = handed(&requests);
    let elsewhere = wire::secret_answered("s1", "secret-1", "Phone");
    cx.update(|cx| machines::route(&other.fingerprint, &elsewhere, cx));
    assert!(told(&there).is_empty());
    assert!(told(&here).is_empty());

    // Shown from that machine too, answered elsewhere: its tab hears who.
    cx.update(|cx| machines::route(&other.fingerprint, &asked, cx));
    let _shown_there = handed(&requests);
    let pixel = wire::secret_answered("s1", "secret-1", "Pixel 8");
    cx.update(|cx| machines::route(&other.fingerprint, &pixel, cx));
    assert_eq!(told(&there), [json!("Pixel 8")]);
    assert!(told(&here).is_empty());
}

/// Who the tab following the session was told answered its secrets.
fn told(incoming: &async_channel::Receiver<pi_rpc::Incoming>) -> Vec<Value> {
    std::iter::from_fn(|| incoming.try_recv().ok())
        .filter_map(|item| match item {
            pi_rpc::Incoming::Event(event) if event["type"] == pi_rpc::remote::SECRET_ANSWERED => {
                Some(event["by"].clone())
            }
            _ => None,
        })
        .collect()
}

/// T10b B2: the app's answer names this computer. Who answered a request
/// this app showed reaches the tab following its session when another
/// client answered it; once this app answered it itself, or for a request
/// it never showed, nothing does.
#[gpui_kit::test]
fn who_answered_reaches_the_tab_only_when_another_client_answered(cx: &mut TestAppContext) {
    let scratch = Scratch::new("secrets-answered");
    let (from_here, _other, _from_there) = two_servers(&scratch, cx);
    let (to_window, requests) = async_channel::unbounded();
    cx.update(|cx| route_secrets(to_window, cx));
    let (_tab, incoming) = cx
        .update(|cx| machines::follow(&at(THIS_MACHINE, "s1"), cx))
        .unwrap();
    sent(&from_here, "attach").expect("the tab attaches");
    let snapshot = wire::snapshot("s1", json!([]), json!({}), vec![], None);
    cx.update(|cx| machines::route(THIS_MACHINE, &snapshot, cx));
    assert!(told(&incoming).is_empty());
    let request = json!({"op": "ask", "title": "Secret requested"});

    // Shown here, answered elsewhere: the tab hears who.
    cx.update(|cx| machines::route(THIS_MACHINE, &wire::secret("s1", "secret-1", &request), cx));
    let (shown, _reply) = match handed(&requests) {
        Incoming::ServedSecret { id, reply, .. } => (id, reply),
        _ => panic!("expected a routed secret request"),
    };
    let elsewhere = wire::secret_answered("s1", "secret-1", "Phone");
    cx.update(|cx| machines::route(THIS_MACHINE, &elsewhere, cx));
    cx.update(|cx| machines::route(THIS_MACHINE, &wire::secret_gone("s1", "secret-1"), cx));
    assert!(matches!(handed(&requests), Incoming::SecretGone { id } if id == shown));
    assert_eq!(told(&incoming), [json!("Phone")]);

    // Answered here: named this computer, and nothing for the tab.
    cx.update(|cx| machines::route(THIS_MACHINE, &wire::secret("s1", "secret-2", &request), cx));
    let reply = match handed(&requests) {
        Incoming::ServedSecret { reply, .. } => reply,
        _ => panic!("expected a routed secret request"),
    };
    reply.send(answered("CANARY-B2", false)).unwrap();
    let answer = sent(&from_here, "secret_answer").expect("the answer goes back");
    assert_eq!(answer["by"], wire::BY_THIS_COMPUTER);
    let ours = wire::secret_answered("s1", "secret-2", wire::BY_THIS_COMPUTER);
    cx.update(|cx| machines::route(THIS_MACHINE, &ours, cx));
    // Never shown here.
    let unseen = wire::secret_answered("s1", "secret-3", "Phone");
    cx.update(|cx| machines::route(THIS_MACHINE, &unseen, cx));
    assert!(told(&incoming).is_empty());
}
