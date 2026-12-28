//! A remote ask's first prompt (Architecture docs on another machine): the
//! machine holds it from its session's `opened` until the session's tab
//! takes it, and the tab sends it once its first snapshot is shown. The
//! other machine's server is played by the test, as in `sleep`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use pi_rpc::Incoming;
use pi_rpc::remote::relay as wire;
use pi_rpc::remote::{Connection, RemoteSession, Stream};
use serde_json::{Value, json};

use super::super::SessionView;
use super::super::state::{BackendStatus, Link};
use super::{composer_text, warnings};
use crate::features::remote::{self, SavedMachine, SessionRef};

const KEY: &str = "ssh://me@studio";
const MACHINE: &str = "studio";
/// The session the machine opens for the ask.
const SESSION: &str = "s7";
const FOLDER: &str = "/srv/app";
const PROMPT: &str = "/skill:architecture-docs document";

/// How long a played exchange may take before the test fails.
const DEADLINE: Duration = Duration::from_secs(10);

/// A loopback pair: the app's end, and the other machine's.
fn pair() -> (Connection, Connection) {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    let (host, _) = listener.accept().unwrap();
    (
        Connection::plain(Stream::Tcp(app), MACHINE.into()).unwrap(),
        Connection::plain(Stream::Tcp(host), "app".into()).unwrap(),
    )
}

fn at() -> SessionRef {
    SessionRef {
        machine: KEY.into(),
        machine_name: MACHINE.into(),
        session: SESSION.into(),
        title: "agent".into(),
    }
}

/// [`MACHINE`]'s server as the app reaches it: what the app sends arrives on
/// `incoming`, and what `far` sends the app reads.
struct Machine {
    far: Connection,
    incoming: async_channel::Receiver<Value>,
    _placeholder: Connection,
    _dir: Scratch,
}

/// A fresh folder for the machines this computer keeps, removed after.
struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "gentle-first-prompt-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The app paired with [`MACHINE`], connected and read as its own loop
/// reads it, and a window in front.
fn connected(cx: &mut TestAppContext) -> (Machine, &mut VisualTestContext) {
    let dir = Scratch::new();
    // The machine's connection is read on its own thread, as in the app.
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
        remote::load(None, Some(dir.0.clone()), false, cx);
    });
    let saved = SavedMachine {
        name: MACHINE.into(),
        host: "studio".into(),
        port: 22,
        fingerprint: KEY.into(),
    };
    let hello = json!({"type": "hello", "version": 1});
    let (placeholder, _placeholder) = pair();
    let (app, far) = pair();
    cx.update(|cx| {
        remote::serve_machine(saved, placeholder, &hello, Vec::new(), cx);
        remote::reconnect(KEY, Some(app), &hello, cx);
    });
    let incoming = far.incoming();
    let machine = Machine {
        far,
        incoming,
        _placeholder,
        _dir: dir,
    };
    // The window in front, where an opened session goes and a refusal is
    // said.
    let (_, cx) = cx.add_window_view(|window, cx| {
        gpui_kit::base::Root::new(cx.new(|_| gpui::EmptyView), window, cx)
    });
    (machine, cx)
}

impl Machine {
    /// The `open` the app sent, once it arrives.
    fn open_sent(&self, cx: &mut VisualTestContext) -> Value {
        let deadline = Instant::now() + DEADLINE;
        loop {
            cx.run_until_parked();
            while let Ok(message) = self.incoming.try_recv() {
                if message["type"] == "open" {
                    return message;
                }
            }
            assert!(Instant::now() < deadline, "no open reached the machine");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Answer `open` with `reply` and wait until the app took it.
    fn answer(&self, reply: Value, cx: &mut VisualTestContext) {
        self.far.send(&reply).unwrap();
        let deadline = Instant::now() + DEADLINE;
        while cx.update(|_, cx| remote::opening_session(KEY, cx)) {
            assert!(Instant::now() < deadline, "the app never took the answer");
            std::thread::sleep(Duration::from_millis(5));
            cx.run_until_parked();
        }
    }

    /// Ask for a session in [`FOLDER`], `prompt` first when some, and the
    /// machine opens it as [`SESSION`].
    fn opened(&self, prompt: Option<&str>, cx: &mut VisualTestContext) {
        cx.update(|_, cx| match prompt {
            Some(prompt) => remote::open_session_with_prompt(KEY, FOLDER, prompt.into(), cx),
            None => remote::open_session(KEY, FOLDER, cx),
        })
        .unwrap();
        let open = self.open_sent(cx);
        assert_eq!(open["cwd"], FOLDER);
        self.answer(wire::opened(open["id"].as_str().unwrap(), SESSION), cx);
    }
}

fn take(cx: &mut VisualTestContext) -> Option<String> {
    cx.update(|_, cx| remote::take_first_prompt(&at(), cx))
}

#[gpui_kit::test]
fn an_opened_ask_holds_its_prompt_for_one_tab(cx: &mut TestAppContext) {
    let (machine, cx) = connected(cx);
    machine.opened(Some(PROMPT), cx);
    assert_eq!(take(cx).as_deref(), Some(PROMPT));
    assert_eq!(take(cx), None, "a second tab sent it again");
}

#[gpui_kit::test]
fn a_session_opened_without_a_prompt_holds_none(cx: &mut TestAppContext) {
    let (machine, cx) = connected(cx);
    machine.opened(None, cx);
    assert_eq!(take(cx), None);
}

#[gpui_kit::test]
fn an_open_the_machine_refuses_drops_its_prompt(cx: &mut TestAppContext) {
    let (machine, cx) = connected(cx);
    cx.update(|_, cx| remote::open_session_with_prompt(KEY, FOLDER, PROMPT.into(), cx))
        .unwrap();
    let open = machine.open_sent(cx);
    machine.answer(wire::error(&open, "no such folder"), cx);
    assert_eq!(take(cx), None);
}

/// The connection drops before the machine answers: the person is told, and
/// nothing asks again once it is back.
#[gpui_kit::test]
fn an_open_lost_with_its_connection_says_its_prompt_was_not_sent(cx: &mut TestAppContext) {
    let (machine, cx) = connected(cx);
    cx.update(|_, cx| remote::open_session_with_prompt(KEY, FOLDER, PROMPT.into(), cx))
        .unwrap();
    machine.open_sent(cx);
    // Outside the window's own update, as the connection's loop does it.
    let hello = json!({"type": "hello", "version": 1});
    cx.cx.update(|cx| remote::reconnect(KEY, None, &hello, cx));
    assert_eq!(warnings(cx), 1);
    assert!(!cx.update(|_, cx| remote::opening_session(KEY, cx)));

    let (app, far) = pair();
    cx.cx
        .update(|cx| remote::reconnect(KEY, Some(app), &hello, cx));
    let incoming = far.incoming();
    std::thread::sleep(Duration::from_millis(50));
    cx.run_until_parked();
    let sent: Vec<Value> = std::iter::from_fn(|| incoming.try_recv().ok()).collect();
    assert!(sent.iter().all(|sent| sent["type"] != "open"), "{sent:?}");
    assert_eq!(warnings(cx), 1, "said once");
}

/// Two asked before the machine answers either: each session gets its own.
#[gpui_kit::test]
fn overlapping_opens_keep_their_own_prompts(cx: &mut TestAppContext) {
    let (machine, cx) = connected(cx);
    let [first, second] = ["first", "second"].map(|prompt| {
        cx.update(|_, cx| remote::open_session_with_prompt(KEY, FOLDER, prompt.into(), cx))
            .unwrap();
        machine.open_sent(cx)["id"].as_str().unwrap().to_string()
    });
    machine.far.send(&wire::opened(&first, "s1")).unwrap();
    machine.answer(wire::opened(&second, "s2"), cx);
    for (session, prompt) in [("s1", "first"), ("s2", "second")] {
        let session = session.to_string();
        let at = SessionRef { session, ..at() };
        let taken = cx.update(|_, cx| remote::take_first_prompt(&at, cx));
        assert_eq!(taken.as_deref(), Some(prompt));
    }
}

#[gpui_kit::test]
fn a_held_prompt_goes_with_its_machines_connection(cx: &mut TestAppContext) {
    let (machine, cx) = connected(cx);
    machine.opened(Some(PROMPT), cx);
    cx.update(|_, cx| remote::reconnect(KEY, None, &json!({"type": "hello"}), cx));
    assert_eq!(take(cx), None);
}

#[gpui_kit::test]
fn a_held_prompt_goes_with_its_machine(cx: &mut TestAppContext) {
    let (machine, cx) = connected(cx);
    machine.opened(Some(PROMPT), cx);
    cx.update(|_, cx| remote::remove_machine(KEY, cx));
    assert_eq!(take(cx), None);
}

/// What the tab sent on its session.
struct Played {
    session: Arc<RemoteSession>,
    items: async_channel::Receiver<Incoming>,
    host: async_channel::Receiver<Value>,
    sent: Vec<Value>,
    _host: Connection,
}

impl Played {
    /// Hand the tab what its host sent and collect what it sends, until
    /// nothing moves.
    fn settle(&mut self, view: &Entity<SessionView>, cx: &mut VisualTestContext) {
        let deadline = Instant::now() + DEADLINE;
        loop {
            cx.run_until_parked();
            let mut moved = false;
            while let Ok(message) = self.host.try_recv() {
                moved = true;
                self.sent.push(message);
            }
            let items: Vec<Incoming> = std::iter::from_fn(|| self.items.try_recv().ok()).collect();
            if !items.is_empty() {
                moved = true;
                view.update_in(cx, |view, window, cx| view.handle_batch(items, window, cx));
            }
            if !moved && self.quiet(cx) {
                return;
            }
            assert!(Instant::now() < deadline, "the played exchange never ended");
        }
    }

    /// Whether the connection stays quiet for a moment: what the tab sends
    /// crosses a writer thread and a loopback pair.
    fn quiet(&self, cx: &mut VisualTestContext) -> bool {
        for _ in 0..3 {
            std::thread::sleep(Duration::from_millis(5));
            cx.run_until_parked();
            if !self.host.is_empty() {
                return false;
            }
        }
        true
    }

    /// The host's snapshot of the conversation, `messages`, as every
    /// attachment gets.
    fn snapshot(&self, messages: Value) {
        self.session.deliver(&wire::snapshot(
            SESSION,
            messages,
            json!({"isStreaming": false}),
            Vec::new(),
        ));
    }

    /// How many times the tab prompted the agent with [`PROMPT`].
    fn prompted(&self) -> usize {
        self.sent
            .iter()
            .filter(|message| {
                message["type"] == "request"
                    && message["command"]["type"] == "prompt"
                    && message["command"]["message"] == PROMPT
            })
            .count()
    }
}

/// The tab of the session opened for [`PROMPT`], following it through its own
/// attachment, whose first snapshot hasn't come.
fn followed(
    cx: &mut TestAppContext,
) -> (Machine, Entity<SessionView>, Played, &mut VisualTestContext) {
    let (machine, cx) = connected(cx);
    machine.opened(Some(PROMPT), cx);
    let (app, host) = pair();
    let (session, items) = RemoteSession::new(SESSION);
    session.attach(Arc::new(app));
    let attached = session.clone();
    let view = cx.update(|window, cx| {
        cx.new(|cx| {
            let mut view = SessionView::new_remote(std::env::temp_dir(), at(), window, cx);
            view.backend.started = true;
            view.backend.status = BackendStatus::Ready(Link::Remote(attached));
            view
        })
    });
    let played = Played {
        session,
        items,
        host: host.incoming(),
        sent: Vec::new(),
        _host: host,
    };
    (machine, view, played, cx)
}

#[gpui_kit::test]
fn the_tab_sends_the_first_prompt_once_after_its_first_snapshot(cx: &mut TestAppContext) {
    let (_machine, view, mut played, cx) = followed(cx);
    assert_eq!(take(cx), None, "the tab didn't take its prompt");
    played.settle(&view, cx);
    assert_eq!(played.prompted(), 0, "sent before the session was shown");

    played.snapshot(json!([]));
    played.settle(&view, cx);
    assert_eq!(played.prompted(), 1, "{:?}", played.sent);

    // Reattaching gives a fresh snapshot: the prompt isn't sent again.
    played.snapshot(json!([]));
    played.settle(&view, cx);
    assert_eq!(played.prompted(), 1, "{:?}", played.sent);
}

/// Lost with the connection before the agent answered, it goes by what the
/// conversation shows once it is back, and is never sent again on its own.
#[gpui_kit::test]
fn a_first_prompt_lost_in_flight_returns_only_if_it_did_not_arrive(cx: &mut TestAppContext) {
    for (messages, left) in [
        (json!([]), PROMPT),
        (json!([{"role": "user", "content": PROMPT}]), ""),
    ] {
        let (_machine, view, mut played, cx) = followed(cx);
        played.snapshot(json!([]));
        played.settle(&view, cx);
        assert_eq!(played.prompted(), 1);

        played.session.lost();
        played.settle(&view, cx);
        let (app, host) = pair();
        played.host = host.incoming();
        played._host = host;
        played.session.attach(Arc::new(app));
        played.snapshot(messages);
        played.settle(&view, cx);
        assert_eq!(composer_text(&view, cx), left);
        assert_eq!(warnings(cx), usize::from(!left.is_empty()));
        assert_eq!(played.prompted(), 1, "{:?}", played.sent);
    }
}
