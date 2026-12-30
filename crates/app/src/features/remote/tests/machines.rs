//! Machines this computer reaches: added from Add a machine's one field (a
//! pairing link or a server's address), saved, kept connected, renamed and
//! removed. The other machine is a host in this test
//! process, over 127.0.0.1.

use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use gentle_core::remote_machines::{self, Machine as Saved};
use gpui_kit::TestAppContext;
use pi_rpc::remote::{CODE_LIFETIME, Connection, Host, Identity, Listener, PairingLink};
use serde_json::json;

use super::super::{MachineState, Remote, add_machine, get, remove_machine, rename_machine};
use super::{Scratch, free_port};

/// Another machine hosting, with its own identity and devices.
pub(super) struct Other {
    pub(super) host: Arc<Host>,
    port: u16,
    listener: Option<Listener>,
    /// Its owner confirms every device that asks to pair.
    confirms: bool,
}

impl Other {
    pub(super) fn new(scratch: &Scratch, name: &str) -> Self {
        Self::owned(scratch, name, true)
    }

    /// One whose owner answers by hand ([`Host::decide`]).
    fn asking(scratch: &Scratch, name: &str) -> Self {
        Self::owned(scratch, name, false)
    }

    fn owned(scratch: &Scratch, name: &str, confirms: bool) -> Self {
        let host = Host::open(&scratch.0.join(name)).unwrap();
        let port = free_port();
        let mut other = Self {
            host,
            port,
            listener: None,
            confirms,
        };
        other.listen();
        other
    }

    pub(super) fn listen(&mut self) {
        let address = (Ipv4Addr::LOCALHOST, self.port).into();
        let listener = self.host.listen(address).unwrap();
        if self.confirms {
            let (owner, requests) = (self.host.clone(), listener.requests());
            std::thread::spawn(move || {
                while requests.recv_blocking().is_ok() {
                    if let Some(request) = owner.request() {
                        owner.decide(&request.key, true);
                    }
                }
            });
        }
        self.listener = Some(listener);
    }

    /// Stop hosting: the listener goes, and connections it had not handed
    /// over with it.
    pub(super) fn stop(&mut self) {
        self.listener = None;
    }

    fn link_issued(&self, issued: SystemTime) -> String {
        self.host
            .pairing_link("127.0.0.1", self.port, issued)
            .unwrap()
            .to_string()
    }

    pub(super) fn link(&self) -> String {
        self.link_issued(SystemTime::now())
    }

    /// The next connection this machine admits.
    pub(super) fn admitted(&self, cx: &mut TestAppContext) -> Connection {
        let connections = self.listener.as_ref().unwrap().connections();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(connection) = connections.try_recv() {
                return connection;
            }
            assert!(Instant::now() < deadline, "nothing connected");
            tick(cx);
        }
    }
}

/// Run the app a little, past its reconnect timers too, while the
/// network's threads work.
fn tick(cx: &mut TestAppContext) {
    cx.executor().advance_clock(Duration::from_millis(250));
    cx.run_until_parked();
    std::thread::sleep(Duration::from_millis(5));
}

fn wait_for(cx: &mut TestAppContext, what: &str, done: impl Fn(&Remote) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        tick(cx);
        if cx.update(|cx| done(get(cx).unwrap())) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
    }
}

fn start(scratch: &Scratch, cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    scratch.start(cx);
}

fn states(cx: &mut TestAppContext) -> Vec<MachineState> {
    cx.update(|cx| {
        get(cx)
            .unwrap()
            .machines()
            .iter()
            .map(|machine| machine.state.clone())
            .collect()
    })
}

fn saved(scratch: &Scratch) -> Vec<Saved> {
    std::fs::read_to_string(scratch.0.join("remote/machines.json"))
        .map(|text| remote_machines::parse(&text).unwrap())
        .unwrap_or_default()
}

fn add_error(cx: &mut TestAppContext) -> Option<String> {
    cx.update(|cx| get(cx).unwrap().add_machine_error().map(str::to_string))
}

/// Add `link` and wait for the attempt to end; its error, if any.
fn add(link: &str, cx: &mut TestAppContext) -> Option<String> {
    cx.update(|cx| add_machine(link, "laptop", cx));
    wait_for(cx, "the pairing", |remote| !remote.adding_machine());
    add_error(cx)
}

fn connected(cx: &mut TestAppContext) {
    wait_for(cx, "connected", |remote| {
        remote
            .machines()
            .iter()
            .all(|machine| machine.state == MachineState::Connected)
    });
}

#[gpui_kit::test]
fn adding_a_machine_pairs_saves_it_and_reconnects_at_the_next_start(cx: &mut TestAppContext) {
    let scratch = Scratch::new("machines-add");
    start(&scratch, cx);
    let other = Other::new(&scratch, "studio");

    assert_eq!(add(&other.link(), cx), None);
    connected(cx);
    let fingerprint = other.host.identity().fingerprint();
    let expected = Saved {
        name: "127.0.0.1".into(),
        host: "127.0.0.1".into(),
        port: other.port,
        fingerprint: fingerprint.clone(),
    };
    assert_eq!(saved(&scratch), std::slice::from_ref(&expected));
    // The other machine knows this computer by the name given and by the
    // identity next to the machine list.
    let me = Identity::load_or_create(&scratch.0.join("remote")).unwrap();
    let devices = other.host.devices().unwrap();
    assert_eq!(devices.len(), 1);
    assert_eq!(
        (devices[0].name.as_str(), devices[0].key.as_str()),
        ("laptop", me.public_key().as_str())
    );

    // The next start reads the list and connects without pairing again.
    scratch.start(cx);
    cx.update(|cx| {
        let machines = get(cx).unwrap().machines();
        assert_eq!(machines.len(), 1);
        assert_eq!(machines[0].saved, expected);
    });
    connected(cx);
}

/// The other machine's owner sees this computer ask, with the code it shows
/// here, and confirms it; or declines it, and nothing is saved.
#[gpui_kit::test]
fn this_computer_shows_the_code_the_other_machines_owner_confirms(cx: &mut TestAppContext) {
    let scratch = Scratch::new("machines-confirm");
    start(&scratch, cx);
    let other = Other::asking(&scratch, "studio");
    cx.update(|cx| add_machine(&other.link(), "laptop", cx));
    wait_for(cx, "the code", |remote| remote.confirming().is_some());
    let request = other.host.request().unwrap();
    let shown = cx.update(|cx| get(cx).unwrap().confirming().map(str::to_string));
    assert_eq!(shown.as_deref(), Some(request.code.as_str()));
    assert_eq!(request.name, "laptop");
    assert!(cx.update(|cx| get(cx).unwrap().adding_machine()));
    assert!(saved(&scratch).is_empty());

    assert!(other.host.decide(&request.key, true));
    wait_for(cx, "the pairing", |remote| !remote.adding_machine());
    cx.update(|cx| {
        let remote = get(cx).unwrap();
        assert_eq!(remote.add_machine_error(), None);
        assert_eq!(remote.confirming(), None);
    });
    assert_eq!(saved(&scratch).len(), 1);

    // Declined: nothing saved, and why.
    let declining = Other::asking(&scratch, "attic");
    cx.update(|cx| add_machine(&declining.link(), "laptop", cx));
    wait_for(cx, "the code", |remote| remote.confirming().is_some());
    let request = declining.host.request().unwrap();
    assert!(declining.host.decide(&request.key, false));
    wait_for(cx, "the refusal", |remote| !remote.adding_machine());
    let error = add_error(cx).unwrap();
    assert!(error.contains("declined"), "{error}");
    cx.update(|cx| assert_eq!(get(cx).unwrap().confirming(), None));
    assert_eq!(saved(&scratch).len(), 1);
}

#[gpui_kit::test]
fn a_bad_link_is_refused_in_plain_words_and_nothing_is_saved(cx: &mut TestAppContext) {
    let scratch = Scratch::new("machines-bad-link");
    start(&scratch, cx);
    cx.update(|cx| add_machine("gentle-shell://pair?code=x", "laptop", cx));
    assert_eq!(
        add_error(cx).as_deref(),
        Some(
            "That isn't a pairing link. Copy the whole link the other machine shows, \
             starting with gentle-shell://pair."
        )
    );
    cx.update(|cx| assert!(get(cx).unwrap().machines().is_empty()));
    assert!(saved(&scratch).is_empty());
}

#[gpui_kit::test]
fn an_expired_code_is_refused_in_plain_words(cx: &mut TestAppContext) {
    let scratch = Scratch::new("machines-expired");
    start(&scratch, cx);
    let other = Other::new(&scratch, "studio");
    let stale = other.link_issued(SystemTime::now() - CODE_LIFETIME - Duration::from_secs(1));
    assert_eq!(
        add(&stale, cx).as_deref(),
        Some(
            "The pairing code is wrong, expired or already used. Create a new code on \
             the other machine and paste its link."
        )
    );
    assert!(saved(&scratch).is_empty());
    assert!(other.host.devices().unwrap().is_empty());
}

#[gpui_kit::test]
fn an_unreachable_machine_is_refused_in_plain_words(cx: &mut TestAppContext) {
    let scratch = Scratch::new("machines-unreachable");
    start(&scratch, cx);
    let mut other = Other::new(&scratch, "studio");
    let link = other.link();
    other.stop();
    let error = add(&link, cx).expect("an error");
    assert!(
        error.starts_with(&format!(
            "Couldn't reach 127.0.0.1:{}. Check that the other machine is on, hosting \
             and reachable from this network.",
            other.port
        )),
        "{error}"
    );
    assert!(saved(&scratch).is_empty());
}

#[test]
fn a_protocol_error_reports_the_reply_not_an_unreachable_machine() {
    let target = Saved {
        name: "Studio".into(),
        host: "studio.test".into(),
        port: 4321,
        fingerprint: String::new(),
    };
    for (pairing, reason) in [
        (false, "the host speaks protocol version 2"),
        (true, "the host sent an unexpected reply"),
    ] {
        let error = anyhow::anyhow!(reason);
        assert_eq!(
            super::super::machines::failure(&error, &target, pairing),
            MachineState::Refused(format!("Couldn't connect to studio.test:4321: {reason}."))
        );
    }
}

#[gpui_kit::test]
fn another_key_than_the_links_is_refused_in_plain_words(cx: &mut TestAppContext) {
    let scratch = Scratch::new("machines-wrong-key");
    start(&scratch, cx);
    let other = Other::new(&scratch, "studio");
    let impostor = Identity::load_or_create(&scratch.0.join("impostor")).unwrap();
    let mut link = PairingLink::parse(&other.link()).unwrap();
    link.fingerprint = impostor.fingerprint();
    assert_eq!(
        add(&link.to_string(), cx).as_deref(),
        Some(
            "The machine that answered isn't the one that made this link: its key doesn't \
             match. Nothing was saved."
        )
    );
    assert!(saved(&scratch).is_empty());
    assert!(other.host.devices().unwrap().is_empty());
}

#[gpui_kit::test]
fn a_machine_that_no_longer_knows_this_computer_shows_refused(cx: &mut TestAppContext) {
    let scratch = Scratch::new("machines-revoked");
    start(&scratch, cx);
    let other = Other::new(&scratch, "studio");
    assert_eq!(add(&other.link(), cx), None);
    connected(cx);

    let me = Identity::load_or_create(&scratch.0.join("remote")).unwrap();
    other.host.revoke(&me.public_key()).unwrap();
    wait_for(cx, "refused", |remote| {
        matches!(remote.machines()[0].state, MachineState::Refused(_))
    });
    assert_eq!(
        states(cx),
        [MachineState::Refused(
            "The other machine refused: this device is not paired with this host.".into()
        )]
    );
}

#[gpui_kit::test]
fn a_refused_admission_shows_its_reason_and_is_tried_again(cx: &mut TestAppContext) {
    let scratch = Scratch::new("machines-refused");
    start(&scratch, cx);
    let other = Other::new(&scratch, "studio");
    cx.update(|cx| add_machine(&other.link(), "laptop", cx));
    // As the relay does when it can't read its device list.
    let first = other.admitted(cx);
    first
        .send(&json!({"type": "refused", "reason": "try again"}))
        .unwrap();
    first.finish();
    wait_for(cx, "refused", |remote| {
        remote.machines().first().map(|machine| &machine.state)
            == Some(&MachineState::Refused(
                "The other machine refused: try again.".into(),
            ))
    });
    // Retryable: it connects again by itself.
    let _second = other.admitted(cx);
    connected(cx);
}

#[gpui_kit::test]
fn a_machine_follows_its_host_going_away_and_coming_back(cx: &mut TestAppContext) {
    let scratch = Scratch::new("machines-live");
    start(&scratch, cx);
    let mut other = Other::new(&scratch, "studio");
    cx.update(|cx| add_machine(&other.link(), "laptop", cx));
    let connection = other.admitted(cx);
    connected(cx);

    other.stop();
    drop(connection);
    wait_for(cx, "unreachable", |remote| {
        matches!(remote.machines()[0].state, MachineState::Unreachable(_))
    });

    other.listen();
    connected(cx);
}

#[gpui_kit::test]
fn removing_a_machine_forgets_it_and_closes_its_connection(cx: &mut TestAppContext) {
    let scratch = Scratch::new("machines-remove");
    start(&scratch, cx);
    let other = Other::new(&scratch, "studio");
    cx.update(|cx| add_machine(&other.link(), "laptop", cx));
    let connection = other.admitted(cx);
    connected(cx);

    let fingerprint = other.host.identity().fingerprint();
    cx.update(|cx| remove_machine(&fingerprint, cx));
    cx.update(|cx| {
        let remote = get(cx).unwrap();
        assert!(remote.machines().is_empty());
        assert_eq!(remote.machines_error(), None);
    });
    assert!(saved(&scratch).is_empty());
    let incoming = connection.incoming();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !incoming.is_closed() {
        let _ = incoming.try_recv();
        assert!(Instant::now() < deadline, "the connection stayed open");
        tick(cx);
    }
    // Gone after a restart too.
    scratch.start(cx);
    cx.update(|cx| assert!(get(cx).unwrap().machines().is_empty()));
}

/// A machine removed here and added again is no longer one removed here:
/// gone later from the host's list only, what was kept for it stays.
#[gpui_kit::test]
fn re_adding_a_removed_machine_ends_its_removal(cx: &mut TestAppContext) {
    let scratch = Scratch::new("machines-readd");
    start(&scratch, cx);
    let other = Other::new(&scratch, "studio");
    assert_eq!(add(&other.link(), cx), None);
    connected(cx);
    let fingerprint = other.host.identity().fingerprint();
    cx.update(|cx| remove_machine(&fingerprint, cx));
    cx.update(|cx| assert!(get(cx).unwrap().forgot_machine(&fingerprint)));

    assert_eq!(add(&other.link(), cx), None);
    connected(cx);
    // Dropped from the list without a removal here, as the host's list
    // leaving it out does.
    cx.update(|cx| {
        cx.global_mut::<Remote>()
            .machines
            .list
            .retain(|machine| machine.saved.fingerprint != fingerprint);
        assert!(!get(cx).unwrap().forgot_machine(&fingerprint));
    });
}

/// A removal is saved with it: after a restart the machine is still one
/// removed here, so what was kept for it goes even when the app stopped
/// before forgetting it; added again, it no longer is, after a restart too.
#[gpui_kit::test]
fn a_removal_outlives_a_restart_until_the_machine_is_added_again(cx: &mut TestAppContext) {
    let scratch = Scratch::new("machines-removal-saved");
    start(&scratch, cx);
    let other = Other::new(&scratch, "studio");
    assert_eq!(add(&other.link(), cx), None);
    connected(cx);
    let fingerprint = other.host.identity().fingerprint();
    cx.update(|cx| remove_machine(&fingerprint, cx));

    scratch.start(cx);
    cx.update(|cx| assert!(get(cx).unwrap().forgot_machine(&fingerprint)));

    assert_eq!(add(&other.link(), cx), None);
    connected(cx);
    scratch.start(cx);
    cx.update(|cx| {
        cx.global_mut::<Remote>()
            .machines
            .list
            .retain(|machine| machine.saved.fingerprint != fingerprint);
        assert!(!get(cx).unwrap().forgot_machine(&fingerprint));
    });
}

/// A removal whose record can't be saved doesn't happen: the machine stays
/// listed and saved, and the list says why.
#[gpui_kit::test]
fn a_removal_that_cant_be_recorded_keeps_the_machine(cx: &mut TestAppContext) {
    let scratch = Scratch::new("machines-removal-unsaved");
    start(&scratch, cx);
    let other = Other::new(&scratch, "studio");
    assert_eq!(add(&other.link(), cx), None);
    connected(cx);
    let fingerprint = other.host.identity().fingerprint();
    // A folder where the record goes: it can't be written over.
    std::fs::create_dir_all(scratch.0.join("remote/machines-removed.json/x")).unwrap();

    cx.update(|cx| remove_machine(&fingerprint, cx));
    cx.update(|cx| {
        let remote = get(cx).unwrap();
        assert_eq!(remote.machines().len(), 1);
        assert!(!remote.forgot_machine(&fingerprint));
        assert!(remote.machines_error().is_some());
    });
    assert_eq!(saved(&scratch).len(), 1);
}

#[gpui_kit::test]
fn renaming_a_machine_saves_its_new_name(cx: &mut TestAppContext) {
    let scratch = Scratch::new("machines-rename");
    start(&scratch, cx);
    let other = Other::new(&scratch, "studio");
    assert_eq!(add(&other.link(), cx), None);
    let fingerprint = other.host.identity().fingerprint();

    cx.update(|cx| rename_machine(&fingerprint, "  Studio  ", cx))
        .unwrap();
    assert_eq!(
        cx.update(|cx| rename_machine(&fingerprint, " ", cx)),
        Err("Enter a name.")
    );
    cx.update(|cx| assert_eq!(get(cx).unwrap().machines()[0].saved.name, "Studio"));
    assert_eq!(saved(&scratch)[0].name, "Studio");
}

#[gpui_kit::test]
fn adding_a_server_already_listed_says_so_and_keeps_one(cx: &mut TestAppContext) {
    let scratch = Scratch::new("machines-server-again");
    let listed = gentle_core::remote_machines::ServerAddress::parse("tailscale://build-box")
        .unwrap()
        .machine();
    std::fs::create_dir_all(scratch.0.join("remote")).unwrap();
    std::fs::write(
        scratch.0.join("remote/machines.json"),
        remote_machines::to_text(std::slice::from_ref(&listed)),
    )
    .unwrap();
    start(&scratch, cx);
    let before = cx.update(|cx| get(cx).unwrap().adds());

    // The same server, its default port spelled out this time, in the
    // field a pairing link also goes in.
    cx.update(|cx| add_machine("tailscale://build-box:47471", "laptop", cx));
    cx.update(|cx| {
        let remote = get(cx).unwrap();
        assert!(!remote.adding_machine());
        assert_eq!(remote.add_machine_error(), None);
        assert_eq!(
            remote.added_machine(),
            Some("build-box is already in your machines.")
        );
        assert_eq!(remote.adds(), before + 1);
        assert_eq!(remote.machines().len(), 1);
    });
    assert_eq!(saved(&scratch), vec![listed]);
}

const ENTER: &str = "Paste a machine's pairing link, or enter its SSH address (user@host) \
                     or tailnet address (tailscale://host).";

#[gpui_kit::test]
fn the_add_field_refuses_empty_or_garbage_text_and_saves_nothing(cx: &mut TestAppContext) {
    let scratch = Scratch::new("machines-garbage");
    start(&scratch, cx);
    let before = cx.update(|cx| get(cx).unwrap().adds());
    for text in ["", "  ", "hello world", "https://example.com/pair?code=x"] {
        cx.update(|cx| add_machine(text, "laptop", cx));
        cx.update(|cx| {
            let remote = get(cx).unwrap();
            assert!(!remote.adding_machine(), "{text:?}");
            assert_eq!(remote.add_machine_error(), Some(ENTER), "{text:?}");
            assert_eq!(remote.added_machine(), None, "{text:?}");
            assert_eq!(remote.adds(), before, "{text:?}");
            assert!(remote.machines().is_empty(), "{text:?}");
        });
    }
    assert!(saved(&scratch).is_empty());
}

/// The field has one outcome line: the last add's, whichever kind it was.
#[gpui_kit::test]
fn the_last_add_replaces_the_outcome_before_it(cx: &mut TestAppContext) {
    let scratch = Scratch::new("machines-one-outcome");
    let listed = gentle_core::remote_machines::ServerAddress::parse("tailscale://build-box")
        .unwrap()
        .machine();
    std::fs::create_dir_all(scratch.0.join("remote")).unwrap();
    std::fs::write(
        scratch.0.join("remote/machines.json"),
        remote_machines::to_text(std::slice::from_ref(&listed)),
    )
    .unwrap();
    start(&scratch, cx);
    let outcome = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            let remote = get(cx).unwrap();
            (
                remote.add_machine_error().map(str::to_string),
                remote.added_machine().map(str::to_string),
            )
        })
    };

    cx.update(|cx| add_machine("ts://build-box", "laptop", cx));
    let added = Some("build-box is already in your machines.".to_string());
    assert_eq!(outcome(cx), (None, added.clone()));
    cx.update(|cx| add_machine("gentle-shell://pair?code=x", "laptop", cx));
    assert_eq!(
        outcome(cx),
        (
            Some(
                "That isn't a pairing link. Copy the whole link the other machine shows, \
                 starting with gentle-shell://pair."
                    .to_string()
            ),
            None
        )
    );
    cx.update(|cx| add_machine("tailscale://build-box:47471", "laptop", cx));
    assert_eq!(outcome(cx), (None, added));
    cx.update(|cx| add_machine("", "laptop", cx));
    assert_eq!(outcome(cx), (Some(ENTER.to_string()), None));
}

/// Make host: the machine list kept by one machine, read and changed
/// through it. Its servers are played by the test over socket pairs.
mod host_role {
    use super::super::super::make_host;
    use super::*;

    /// A server's connection whose other end records what the app sends.
    fn recorded() -> (Connection, std::sync::mpsc::Receiver<serde_json::Value>) {
        use std::io::BufRead as _;

        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let theirs = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (ours, _) = listener.accept().unwrap();
        let connection =
            Connection::plain(pi_rpc::remote::Stream::Tcp(ours), "here".into()).unwrap();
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
    fn sent(
        received: &std::sync::mpsc::Receiver<serde_json::Value>,
        kind: &str,
    ) -> Option<serde_json::Value> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match received.recv_timeout(left) {
                Ok(message) if message["type"] == kind => return Some(message),
                Ok(_) => {}
                Err(_) => break,
            }
        }
        None
    }

    /// The server at ssh://me@`name`, connected, its `hello` saying it runs on
    /// `os`; what the app sends it comes on the receiver.
    fn server(
        name: &str,
        os: &str,
        cx: &mut TestAppContext,
    ) -> (Saved, std::sync::mpsc::Receiver<serde_json::Value>) {
        let address = remote_machines::SshAddress::parse(&format!("me@{name}")).unwrap();
        let saved = Saved::over_ssh(&address);
        let (connection, received) = recorded();
        let hello = json!({"type": "hello", "version": 1, "os": os});
        cx.update(|cx| {
            super::super::super::serve_machine(saved.clone(), connection, &hello, Vec::new(), cx)
        });
        (saved, received)
    }

    /// Save `list` as this computer's machines, as an add would have.
    fn save_machines(scratch: &Scratch, list: &[Saved]) {
        std::fs::create_dir_all(scratch.0.join("remote")).unwrap();
        std::fs::write(
            scratch.0.join("remote/machines.json"),
            remote_machines::to_text(list),
        )
        .unwrap();
    }

    fn host(cx: &mut TestAppContext) -> Option<String> {
        cx.update(|cx| get(cx).unwrap().host().map(str::to_string))
    }

    /// `saved`'s server says `answer` to the app.
    fn answer(saved: &Saved, answer: serde_json::Value, cx: &mut TestAppContext) {
        cx.update(|cx| super::super::super::machines::route(&saved.fingerprint, &answer, cx));
    }

    #[gpui_kit::test]
    fn windows_first_host_preserves_legacy_promotion_and_transfer(cx: &mut TestAppContext) {
        let scratch = Scratch::new("machines-make-host");
        start(&scratch, cx);
        let (alpha, from_alpha) = server("alpha", "linux", cx);
        let (beta, from_beta) = server("beta", "macos", cx);
        save_machines(&scratch, &[alpha.clone(), beta.clone()]);
        let list = serde_json::to_value([&alpha, &beta]).unwrap();

        cx.update(|cx| make_host(&beta.fingerprint, cx)).unwrap();
        let made = sent(&from_beta, "make_host").expect("make_host to beta");
        assert_eq!(made["machines"], list);
        // The host once its server says it keeps the list.
        assert_eq!(host(cx), None);
        let kept = json!({"type": "machines", "host": true, "machines": list});
        answer(&beta, kept.clone(), cx);
        assert_eq!(host(cx), Some(beta.fingerprint.clone()));

        // Another one made host: beta steps down, pointing to it.
        cx.update(|cx| make_host(&alpha.fingerprint, cx)).unwrap();
        assert_eq!(
            sent(&from_alpha, "make_host").expect("make_host to alpha")["machines"],
            list
        );
        answer(&alpha, kept, cx);
        let step_down = sent(&from_beta, "step_down").expect("step_down to beta");
        assert_eq!(step_down["host"], "ssh://me@alpha");
        assert_eq!(host(cx), Some(alpha.fingerprint.clone()));

        // Beta refusing to step down is said, not dropped.
        let why = "unknown message type \"step_down\"";
        answer(
            &beta,
            json!({"type": "error", "id": step_down["id"], "message": why}),
            cx,
        );
        let error = cx.update(|cx| get(cx).unwrap().machines_error().map(str::to_string));
        assert_eq!(
            error,
            Some(format!("beta didn't step down as the host: {why}"))
        );
    }

    /// This machine made host while it has no address the other computers
    /// reach (not on the tailnet): the previous host isn't sent a bare
    /// host name to step down to, and the person is told why.
    #[cfg(unix)]
    #[gpui_kit::test]
    fn this_machine_made_host_off_the_tailnet_says_the_previous_host_stays(
        cx: &mut TestAppContext,
    ) {
        let scratch = Scratch::new("machines-host-here");
        start(&scratch, cx);
        let (here, from_here) = recorded();
        cx.update(|cx| super::super::super::serve_this_machine(here, Vec::new(), cx));
        let (beta, from_beta) = server("beta", "linux", cx);
        save_machines(&scratch, std::slice::from_ref(&beta));
        cx.update(|cx| make_host(&beta.fingerprint, cx)).unwrap();
        let made = sent(&from_beta, "make_host").expect("make_host to beta");
        let kept = json!({"type": "machines", "host": true, "machines": made["machines"]});
        answer(&beta, kept.clone(), cx);

        let here = remote_machines::THIS_MACHINE;
        cx.update(|cx| make_host(here, cx)).unwrap();
        sent(&from_here, "make_host").expect("make_host to this machine");
        cx.update(|cx| super::super::super::machines::route(here, &kept, cx));
        assert_eq!(host(cx).as_deref(), Some(here));
        assert_eq!(sent(&from_beta, "step_down"), None);
        let error = cx.update(|cx| get(cx).unwrap().machines_error().map(str::to_string));
        assert_eq!(
            error,
            Some(
                "beta wasn't told to step down: this machine has no tailnet address your \
                 other computers reach it at. Switch on Reachable from the tailnet, then \
                 Make host again."
                    .to_string()
            )
        );
    }

    /// A computer with its own machines takes a host another computer made
    /// (its `hello` says so): its machines stay, and the host gets the
    /// union.
    #[gpui_kit::test]
    fn a_computer_that_takes_a_host_keeps_its_machines_and_the_host_gets_them(
        cx: &mut TestAppContext,
    ) {
        let scratch = Scratch::new("machines-take-host");
        start(&scratch, cx);
        let (home, _) = server("home", "linux", cx);
        let mine = Saved {
            name: "mine".into(),
            host: "127.0.0.1".into(),
            port: free_port(),
            fingerprint: "SHA256:mine".into(),
        };
        save_machines(&scratch, &[home.clone(), mine.clone()]);
        assert_eq!(host(cx), None);

        let (connection, from_home) = recorded();
        let hello = json!({"type": "hello", "version": 1, "os": "linux", "host": true});
        cx.update(|cx| {
            super::super::super::machines::reconnect(
                &home.fingerprint,
                Some(connection),
                &hello,
                cx,
            )
        });
        assert_eq!(host(cx), Some(home.fingerprint.clone()));
        sent(&from_home, "machines").expect("the host asked for its list");
        let far = Saved {
            name: "far".into(),
            host: "127.0.0.1".into(),
            port: free_port(),
            fingerprint: "SHA256:far".into(),
        };
        let theirs = serde_json::to_value([&home, &far]).unwrap();
        answer(
            &home,
            json!({"type": "machines", "host": true, "machines": theirs}),
            cx,
        );
        let union = [home.clone(), far.clone(), mine.clone()];
        assert_eq!(saved(&scratch), union);
        let put = sent(&from_home, "put_machines").expect("the union to the host");
        assert_eq!(put["machines"], serde_json::to_value(&union).unwrap());
    }

    /// A machine added while the host is unreachable reaches the host once
    /// it is back, instead of being dropped by the list it sends.
    #[gpui_kit::test]
    fn an_add_made_while_the_host_is_unreachable_reaches_it_on_reconnect(cx: &mut TestAppContext) {
        let scratch = Scratch::new("machines-add-offline");
        start(&scratch, cx);
        let (home, from_home) = server("home", "linux", cx);
        save_machines(&scratch, std::slice::from_ref(&home));
        cx.update(|cx| make_host(&home.fingerprint, cx)).unwrap();
        let made = sent(&from_home, "make_host").expect("make_host");
        let theirs = json!({"type": "machines", "host": true, "machines": made["machines"]});
        answer(&home, theirs.clone(), cx);
        assert_eq!(host(cx), Some(home.fingerprint.clone()));

        // The host is unreachable while a machine is added here.
        let hello = json!({"type": "hello", "version": 1, "os": "linux", "host": true});
        cx.update(|cx| {
            super::super::super::machines::reconnect(&home.fingerprint, None, &hello, cx)
        });
        let other = Other::new(&scratch, "studio");
        assert_eq!(add(&other.link(), cx), None);
        let studio = saved(&scratch)[1].clone();
        assert_eq!(studio.fingerprint, other.host.identity().fingerprint());

        // Back: its list lacks the new machine, which stays and is sent.
        let (connection, from_home) = recorded();
        cx.update(|cx| {
            super::super::super::machines::reconnect(
                &home.fingerprint,
                Some(connection),
                &hello,
                cx,
            )
        });
        sent(&from_home, "machines").expect("the host asked for its list");
        answer(&home, theirs, cx);
        assert_eq!(saved(&scratch), [home.clone(), studio.clone()]);
        let put = sent(&from_home, "put_machines").expect("the add to the host");
        assert_eq!(
            put["machines"],
            serde_json::to_value([&home, &studio]).unwrap()
        );
    }

    #[gpui_kit::test]
    fn a_server_that_refuses_make_host_leaves_the_host_and_says_why(cx: &mut TestAppContext) {
        let scratch = Scratch::new("machines-host-refused");
        start(&scratch, cx);
        let (alpha, from_alpha) = server("alpha", "linux", cx);
        let (beta, from_beta) = server("beta", "macos", cx);
        save_machines(&scratch, &[alpha.clone(), beta.clone()]);
        cx.update(|cx| make_host(&alpha.fingerprint, cx)).unwrap();
        let made = sent(&from_alpha, "make_host").expect("make_host to alpha");
        let kept = json!({"type": "machines", "host": true, "machines": made["machines"]});
        answer(&alpha, kept, cx);
        assert_eq!(host(cx), Some(alpha.fingerprint.clone()));

        // An older server doesn't know Make host.
        cx.update(|cx| make_host(&beta.fingerprint, cx)).unwrap();
        let made = sent(&from_beta, "make_host").expect("make_host to beta");
        let why = "unknown message type \"make_host\"";
        answer(
            &beta,
            json!({"type": "error", "id": made["id"], "message": why}),
            cx,
        );
        assert_eq!(host(cx), Some(alpha.fingerprint.clone()));
        assert_eq!(sent(&from_alpha, "step_down"), None);
        let error = cx.update(|cx| get(cx).unwrap().machines_error().map(str::to_string));
        assert_eq!(error, Some(format!("beta couldn't become the host: {why}")));
    }

    #[gpui_kit::test]
    fn once_a_machine_is_host_the_list_is_read_and_written_through_it(cx: &mut TestAppContext) {
        use pi_rpc::remote::relay::{self as wire, MachineList};

        let scratch = Scratch::new("machines-through-host");
        start(&scratch, cx);
        let (home, from_home) = server("home", "linux", cx);
        save_machines(&scratch, std::slice::from_ref(&home));
        cx.update(|cx| make_host(&home.fingerprint, cx)).unwrap();
        sent(&from_home, "make_host").expect("make_host");

        // Another computer added a machine there: it shows and is kept here.
        let far = Saved {
            name: "far".into(),
            host: "127.0.0.1".into(),
            port: free_port(),
            fingerprint: "SHA256:far".into(),
        };
        let listed = |machines: &[&Saved]| {
            wire::machine_list(&MachineList {
                host: true,
                moved: None,
                machines: machines
                    .iter()
                    .map(|saved| serde_json::to_value(saved).unwrap())
                    .collect(),
            })
        };
        cx.update(|cx| {
            super::super::super::machines::route(&home.fingerprint, &listed(&[&home, &far]), cx)
        });
        let names = |cx: &mut TestAppContext| {
            cx.update(|cx| {
                let machines = get(cx).unwrap().machines();
                machines
                    .iter()
                    .map(|m| m.saved.name.clone())
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(names(cx), ["home", "far"]);
        assert_eq!(saved(&scratch), [home.clone(), far.clone()]);

        // A change here goes to the host.
        cx.update(|cx| rename_machine(&far.fingerprint, "Far", cx))
            .unwrap();
        let put = sent(&from_home, "put_machines").expect("put_machines to the host");
        assert_eq!(put["machines"][1]["name"], "Far");

        // Gone from the host's list: gone here too.
        cx.update(|cx| {
            super::super::super::machines::route(&home.fingerprint, &listed(&[&home]), cx)
        });
        assert_eq!(names(cx), ["home"]);
        assert_eq!(saved(&scratch), [home]);
    }

    /// The removals recorded here, as saved.
    fn removals(scratch: &Scratch) -> Vec<String> {
        std::fs::read_to_string(scratch.0.join("remote/machines-removed.json"))
            .map(|text| serde_json::from_str(&text).unwrap())
            .unwrap_or_default()
    }

    /// A removal recorded for a machine still in the saved list (the app
    /// stopped between the two saves) doesn't stand: dropped at start, and
    /// the record saved without it, so that machine dropping out of the
    /// host's list later forgets nothing. A machine removed and no longer
    /// listed stays one removed here.
    #[gpui_kit::test]
    fn a_removal_of_a_machine_still_listed_is_dropped_at_start(cx: &mut TestAppContext) {
        let scratch = Scratch::new("machines-removal-stale");
        let kept = Saved {
            name: "kept".into(),
            host: "127.0.0.1".into(),
            port: free_port(),
            fingerprint: "SHA256:kept".into(),
        };
        save_machines(&scratch, std::slice::from_ref(&kept));
        std::fs::write(
            scratch.0.join("remote/machines-removed.json"),
            json!(["SHA256:kept", "SHA256:gone"]).to_string(),
        )
        .unwrap();

        start(&scratch, cx);
        assert_eq!(removals(&scratch), ["SHA256:gone"]);
        cx.update(|cx| {
            assert!(get(cx).unwrap().forgot_machine("SHA256:gone"));
            cx.global_mut::<Remote>()
                .machines
                .list
                .retain(|machine| machine.saved.fingerprint != kept.fingerprint);
            assert!(!get(cx).unwrap().forgot_machine(&kept.fingerprint));
        });
    }

    /// A machine removed here that the host's list brings back (added again
    /// elsewhere) is no longer one removed here, nor saved as one.
    #[gpui_kit::test]
    fn the_hosts_list_bringing_a_machine_back_ends_its_removal(cx: &mut TestAppContext) {
        use pi_rpc::remote::relay::{self as wire, MachineList};

        let scratch = Scratch::new("machines-removal-adopted");
        let far = Saved {
            name: "far".into(),
            host: "127.0.0.1".into(),
            port: free_port(),
            fingerprint: "SHA256:far".into(),
        };
        std::fs::create_dir_all(scratch.0.join("remote")).unwrap();
        std::fs::write(
            scratch.0.join("remote/machines-removed.json"),
            json!([far.fingerprint]).to_string(),
        )
        .unwrap();
        start(&scratch, cx);
        cx.update(|cx| assert!(get(cx).unwrap().forgot_machine(&far.fingerprint)));
        let (home, from_home) = server("home", "linux", cx);
        save_machines(&scratch, std::slice::from_ref(&home));
        cx.update(|cx| make_host(&home.fingerprint, cx)).unwrap();
        sent(&from_home, "make_host").expect("make_host");

        let listed = wire::machine_list(&MachineList {
            host: true,
            moved: None,
            machines: [&home, &far]
                .iter()
                .map(|saved| serde_json::to_value(saved).unwrap())
                .collect(),
        });
        cx.update(|cx| super::super::super::machines::route(&home.fingerprint, &listed, cx));
        assert_eq!(saved(&scratch), [home, far.clone()]);
        assert!(removals(&scratch).is_empty());
        cx.update(|cx| {
            cx.global_mut::<Remote>()
                .machines
                .list
                .retain(|machine| machine.saved.fingerprint != far.fingerprint);
            assert!(!get(cx).unwrap().forgot_machine(&far.fingerprint));
        });
    }

    /// A removal that ended while its record couldn't be saved leaves no
    /// record: the machine dropping out of the host's list, with saving
    /// still failing, isn't taken at the next start for one removed here.
    #[gpui_kit::test]
    fn an_ended_removal_that_couldnt_be_saved_leaves_no_record(cx: &mut TestAppContext) {
        use pi_rpc::remote::relay::{self as wire, MachineList};

        let scratch = Scratch::new("machines-removal-retry");
        let far = Saved {
            name: "far".into(),
            host: "127.0.0.1".into(),
            port: free_port(),
            fingerprint: "SHA256:far".into(),
        };
        let remote = scratch.0.join("remote");
        std::fs::create_dir_all(&remote).unwrap();
        std::fs::write(
            remote.join("machines-removed.json"),
            json!([far.fingerprint]).to_string(),
        )
        .unwrap();
        start(&scratch, cx);
        let (home, from_home) = server("home", "linux", cx);
        save_machines(&scratch, std::slice::from_ref(&home));
        cx.update(|cx| make_host(&home.fingerprint, cx)).unwrap();
        sent(&from_home, "make_host").expect("make_host");
        let hear = |machines: &[&Saved], cx: &mut TestAppContext| {
            let listed = wire::machine_list(&MachineList {
                host: true,
                moved: None,
                machines: machines
                    .iter()
                    .map(|saved| serde_json::to_value(saved).unwrap())
                    .collect(),
            });
            cx.update(|cx| super::super::super::machines::route(&home.fingerprint, &listed, cx));
        };
        // A folder where the record is written first: it can't be saved.
        let blocked = remote.join(format!(".machines-removed.json.{}.tmp", std::process::id()));
        std::fs::create_dir(&blocked).unwrap();
        hear(&[&home, &far], cx);
        assert!(removals(&scratch).is_empty());
        cx.update(|cx| assert!(get(cx).unwrap().machines_error().is_some()));

        hear(&[&home], cx);
        assert_eq!(saved(&scratch), std::slice::from_ref(&home));
        std::fs::remove_dir(&blocked).unwrap();
        scratch.start(cx);
        cx.update(|cx| assert!(!get(cx).unwrap().forgot_machine(&far.fingerprint)));
    }

    #[gpui_kit::test]
    fn windows_first_host_action_sends_only_without_other_servers(cx: &mut TestAppContext) {
        let scratch = Scratch::new("windows-first-host-action");
        start(&scratch, cx);
        let (connection, from_windows) = recorded();
        let hello =
            json!({"type": "hello", "version": 1, "os": "windows", "firstHostRecovery": true});
        let key = remote_machines::THIS_MACHINE;
        cx.update(|cx| {
            super::super::super::serve_machine(
                Saved::this_machine(),
                connection,
                &hello,
                Vec::new(),
                cx,
            )
        });
        let offline = Saved::over_ssh(&remote_machines::SshAddress::parse("me@offline").unwrap());
        save_machines(&scratch, std::slice::from_ref(&offline));
        assert_eq!(
            cx.update(|cx| make_host(key, cx)).unwrap_err(),
            "This Windows PC can become the first host only when no other host or server is configured."
        );
        assert_eq!(sent(&from_windows, "first_host_apply"), None);
        assert_eq!(saved(&scratch), vec![offline.clone()]);

        save_machines(&scratch, &[]);
        let remembered = scratch.0.join("remote/machines-host");
        std::fs::write(&remembered, &offline.fingerprint).unwrap();
        assert_eq!(
            cx.update(|cx| make_host(key, cx)).unwrap_err(),
            "This Windows PC can become the first host only when no other host or server is configured."
        );
        assert_eq!(sent(&from_windows, "first_host_apply"), None);
        assert_eq!(
            std::fs::read_to_string(&remembered).unwrap(),
            offline.fingerprint
        );
        std::fs::remove_file(remembered).unwrap();

        let list = scratch.0.join("remote/machines.json");
        std::fs::write(&list, "invalid JSON").unwrap();
        assert_eq!(
            cx.update(|cx| make_host(key, cx)).unwrap_err(),
            "Could not verify that this Windows PC can become the first host. Finish any pending machine setup and try again."
        );
        assert_eq!(sent(&from_windows, "first_host_apply"), None);
        assert_eq!(std::fs::read_to_string(&list).unwrap(), "invalid JSON");
        save_machines(&scratch, &[]);

        cx.update(|cx| make_host(key, cx)).unwrap();
        let request = sent(&from_windows, "first_host_apply").expect("first host request");
        assert_eq!(request["machines"], json!([]));
    }

    #[gpui_kit::test]
    fn windows_first_host_rejects_invalid_wire_payload_before_pending(cx: &mut TestAppContext) {
        let scratch = Scratch::new("windows-first-host-wire-limits");
        start(&scratch, cx);
        let (connection, peer) = recovery_peer();
        let hello = json!({"type":"hello", "version":1, "os":"windows", "firstHostRecovery":true});
        cx.update(|cx| {
            super::super::super::serve_machine(
                Saved::this_machine(),
                connection,
                &hello,
                Vec::new(),
                cx,
            )
        });
        let source = cx.update(|cx| {
            super::super::super::machines::test_connection(remote_machines::THIS_MACHINE, cx)
        });
        let incoming = peer.incoming();
        let marker = json!({"type":"test_marker"});
        let drain_to_marker = |cx: &mut TestAppContext, setup: bool| {
            source.send(&marker).unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                if let Ok(message) = incoming.try_recv() {
                    if message == marker {
                        break;
                    }
                    assert!(setup, "unexpected outbound request: {message}");
                }
                assert!(Instant::now() < deadline, "marker not received");
                tick(cx);
            }
        };
        drain_to_marker(cx, true);
        let machine = Saved {
            name: "ok".into(),
            host: "host".into(),
            port: 1,
            fingerprint: "paired".into(),
        };
        let oversized = format!("{}x", "é".repeat(128));
        for list in [
            vec![Saved {
                name: String::new(),
                ..machine.clone()
            }],
            vec![Saved {
                fingerprint: String::new(),
                ..machine.clone()
            }],
            vec![Saved {
                name: oversized.clone(),
                ..machine.clone()
            }],
            vec![Saved {
                host: oversized.clone(),
                ..machine.clone()
            }],
            vec![Saved {
                fingerprint: oversized,
                ..machine.clone()
            }],
            vec![
                Saved {
                    name: "ok".into(),
                    ..machine.clone()
                };
                257
            ],
        ] {
            save_machines(&scratch, &list);
            let path = scratch.0.join("remote/machines.json");
            let before = std::fs::read(&path).unwrap();
            assert_eq!(
                cx.update(|cx| make_host(remote_machines::THIS_MACHINE, cx))
                    .unwrap_err(),
                "The machine list cannot be sent. Check that every machine has a name and fingerprint, shorten any long fields, or remove machines, then try again."
            );
            assert_eq!(saved(&scratch), list);
            assert_eq!(std::fs::read(&path).unwrap(), before);
            drain_to_marker(cx, false);
        }
        let valid = Saved {
            name: "é".repeat(128),
            ..machine
        };
        let list = vec![valid; 256];
        save_machines(&scratch, &list);
        cx.update(|cx| make_host(remote_machines::THIS_MACHINE, cx))
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(message) = incoming.try_recv() {
                assert_eq!(message["type"], "first_host_apply");
                assert_eq!(message["id"], "host-1");
                assert_eq!(message["machines"], serde_json::to_value(&list).unwrap());
                break;
            }
            assert!(Instant::now() < deadline);
            tick(cx);
        }
        assert_eq!(saved(&scratch), list);
    }

    #[gpui_kit::test]
    fn windows_first_host_advertised_epoch_keys_and_reconnect(cx: &mut TestAppContext) {
        let scratch = Scratch::new("windows-recovery-epoch");
        start(&scratch, cx);
        let epoch = "0123456789abcdef0123456789abcdef";
        let hello = json!({"type":"hello", "version":1, "os":"windows", "firstHostRecovery":true, "firstHostRecoveryEpoch":epoch});
        let (connection, requests) = recorded();
        cx.update(|cx| {
            super::super::super::serve_machine(
                Saved::this_machine(),
                connection,
                &hello,
                Vec::new(),
                cx,
            )
        });
        save_machines(&scratch, &[]);
        cx.update(|cx| make_host(remote_machines::THIS_MACHINE, cx))
            .unwrap();
        let apply = sent(&requests, "first_host_apply").unwrap();
        let key = apply["key"].as_str().unwrap();
        assert_eq!(
            pi_rpc::remote::relay::first_host_recovery_key_epoch(key),
            Some(epoch)
        );
        let next = json!({"type":"hello", "version":1, "os":"windows", "firstHostRecovery":true, "firstHostRecoveryEpoch":"fedcba9876543210fedcba9876543210"});
        let (connection, requests) = recorded();
        cx.update(|cx| {
            super::super::super::machines::reconnect(
                remote_machines::THIS_MACHINE,
                Some(connection),
                &next,
                cx,
            )
        });
        assert_eq!(sent(&requests, "first_host_resolve").unwrap()["key"], key);
        assert_eq!(sent(&requests, "first_host_apply"), None);
    }

    #[gpui_kit::test]
    fn windows_first_host_non_string_epoch_is_rejected(cx: &mut TestAppContext) {
        let scratch = Scratch::new("windows-invalid-recovery-number");
        start(&scratch, cx);
        let hello = json!({"type":"hello", "version":1, "os":"windows", "firstHostRecovery":true, "firstHostRecoveryEpoch":42});
        let (connection, requests) = recorded();
        cx.update(|cx| {
            super::super::super::serve_machine(
                Saved::this_machine(),
                connection,
                &hello,
                Vec::new(),
                cx,
            )
        });
        save_machines(&scratch, &[]);
        assert!(
            cx.update(|cx| make_host(remote_machines::THIS_MACHINE, cx))
                .is_err()
        );
        assert_eq!(sent(&requests, "first_host_apply"), None);
        assert!(saved(&scratch).is_empty());
    }

    #[gpui_kit::test]
    fn windows_first_host_malformed_epoch_is_rejected(cx: &mut TestAppContext) {
        let scratch = Scratch::new("windows-invalid-recovery-epoch");
        start(&scratch, cx);
        let hello = json!({"type":"hello", "version":1, "os":"windows", "firstHostRecovery":true, "firstHostRecoveryEpoch":"not-an-epoch"});
        let (connection, requests) = recorded();
        cx.update(|cx| {
            super::super::super::serve_machine(
                Saved::this_machine(),
                connection,
                &hello,
                Vec::new(),
                cx,
            )
        });
        save_machines(&scratch, &[]);
        assert!(
            cx.update(|cx| make_host(remote_machines::THIS_MACHINE, cx))
                .is_err()
        );
        assert_eq!(sent(&requests, "first_host_apply"), None);
        assert!(saved(&scratch).is_empty());
    }

    /// A lost request is indistinguishable from one still executing: a
    /// non-host hello cannot authorize another promotion.
    #[gpui_kit::test]
    fn windows_first_host_recovery_lost_before_processing_stays_guarded(cx: &mut TestAppContext) {
        let scratch = Scratch::new("windows-recovery-before");
        start(&scratch, cx);
        let key = remote_machines::THIS_MACHINE;
        let hello =
            json!({"type": "hello", "version": 1, "os": "windows", "firstHostRecovery": true});
        let (connection, requests) = recorded();
        cx.update(|cx| {
            super::super::super::serve_machine(
                Saved::this_machine(),
                connection,
                &hello,
                Vec::new(),
                cx,
            )
        });
        save_machines(&scratch, &[]);
        cx.update(|cx| make_host(key, cx)).unwrap();
        sent(&requests, "first_host_apply").expect("first request");
        let (connection, again) = recorded();
        cx.update(|cx| super::super::super::machines::reconnect(key, Some(connection), &hello, cx));
        assert_eq!(host(cx), None);
        assert!(cx.update(|cx| make_host(key, cx)).is_err());
        assert_eq!(sent(&again, "first_host_apply"), None);
        assert!(saved(&scratch).is_empty());
    }

    /// A bidirectional peer delivers replies through the app's receive loop.
    fn recovery_peer() -> (Connection, Connection) {
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let peer = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (app, _) = listener.accept().unwrap();
        (
            Connection::plain(pi_rpc::remote::Stream::Tcp(app), "here".into()).unwrap(),
            Connection::plain(pi_rpc::remote::Stream::Tcp(peer), "server".into()).unwrap(),
        )
    }

    fn recovery_message(
        peer: &Connection,
        kind: &str,
        cx: &mut TestAppContext,
    ) -> serde_json::Value {
        let incoming = peer.incoming();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(message) = incoming.try_recv() {
                assert_ne!(message["type"], "first_host_apply", "promotion resent");
                if message["type"] == kind {
                    return message;
                }
            }
            assert!(Instant::now() < deadline, "no {kind} request");
            tick(cx);
        }
    }

    fn assert_no_recovery_requests(
        source: &Connection,
        peer: &Connection,
        cx: &mut TestAppContext,
    ) {
        static NEXT_MARKER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let marker = json!({"type":"test_marker", "id": NEXT_MARKER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)});
        source.send(&marker).unwrap();
        let incoming = peer.incoming();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(message) = incoming.try_recv() {
                if message == marker {
                    break;
                }
                assert_ne!(message["type"], "machines", "unexpected refresh");
                assert_ne!(message["type"], "put_machines", "unexpected write");
                assert_ne!(message["type"], "first_host_resolve", "unexpected retry");
                assert_ne!(message["type"], "first_host_apply", "promotion resent");
            }
            assert!(Instant::now() < deadline, "marker not received");
            tick(cx);
        }
    }

    fn recovery_guarded(cx: &mut TestAppContext, before: u64) {
        cx.update(|cx| add_machine("me@known", "laptop", cx));
        assert_eq!(
            add_error(cx).as_deref(),
            Some("Wait for Windows host setup to finish before adding another server.")
        );
        assert_eq!(cx.update(|cx| get(cx).unwrap().adds()), before);
    }

    #[gpui_kit::test]
    fn windows_first_host_stopped_remote_host_cannot_take_authority(cx: &mut TestAppContext) {
        let scratch = Scratch::new("windows-stopped-remote-host");
        start(&scratch, cx);
        let key = remote_machines::THIS_MACHINE;
        let hello = json!({"type":"hello", "version":1, "os":"windows", "firstHostRecovery":true});
        let (initial, requests) = recorded();
        cx.update(|cx| {
            super::super::super::serve_machine(
                Saved::this_machine(),
                initial,
                &hello,
                Vec::new(),
                cx,
            )
        });
        save_machines(&scratch, &[]);
        cx.update(|cx| make_host(key, cx)).unwrap();
        sent(&requests, "first_host_apply").unwrap();
        let (connection, peer) = recovery_peer();
        cx.update(|cx| super::super::super::machines::reconnect(key, Some(connection), &hello, cx));
        let resolve = recovery_message(&peer, "first_host_resolve", cx);
        cx.update(super::super::super::machines::stop_waiting_first_host);
        let added = Saved::over_ssh(&remote_machines::SshAddress::parse("me@new").unwrap());
        let identity = Identity::load_or_create(&scratch.0.join("remote")).unwrap();
        let (connection, remote_peer) = recovery_peer();
        let remote_hello = json!({"type":"hello", "version":1, "os":"linux", "host":true});
        cx.update(|cx| {
            super::super::super::machines::added(
                added.clone(),
                identity,
                Ok((connection, remote_hello.clone())),
                cx,
            )
        });
        wait_for(cx, "remote connected", |remote| {
            remote
                .machines()
                .iter()
                .any(|m| m.saved == added && m.state == MachineState::Connected)
        });
        let session = pi_rpc::remote::relay::SessionInfo::named("s1", "Remote session");
        remote_peer
            .send(&pi_rpc::remote::relay::sessions(std::slice::from_ref(
                &session,
            )))
            .unwrap();
        wait_for(cx, "remote session", |remote| {
            remote.machines().iter().any(|m| {
                m.saved == added
                    && m.sessions
                        .iter()
                        .any(|s| s.id == "s1" && s.title == "Remote session")
            })
        });
        assert_eq!(saved(&scratch), vec![added.clone()]);
        assert_eq!(host(cx), None);
        let source = cx.update(|cx| super::super::super::machines::test_connection(key, cx));
        cx.update(|cx| super::super::super::machines::test_first_host_result(key, &source, &json!({"type":"first_host_result", "id":resolve["id"], "key":resolve["key"], "outcome":"unknown"}), cx));
        assert!(cx.update(|cx| super::super::super::machines::can_retry_first_host(cx)));
        assert!(cx.update(|cx| make_host(key, cx)).is_err());
        let (connection, _remote_peer2) = recovery_peer();
        cx.update(|cx| {
            super::super::super::machines::reconnect(
                &added.fingerprint,
                Some(connection),
                &remote_hello,
                cx,
            )
        });
        assert_eq!(host(cx), None);
        let source = cx.update(|cx| super::super::super::machines::test_connection(key, cx));
        cx.update(|cx| super::super::super::machines::test_first_host_result(key, &source, &json!({"type":"first_host_result", "id":resolve["id"], "key":resolve["key"], "outcome":"applied", "role":{"type":"machines", "host":true, "hostMoved":null, "machines":[]}}), cx));
        assert_eq!(host(cx).as_deref(), Some(key));
        assert_eq!(saved(&scratch), vec![added]);
        assert!(!cx.update(|cx| super::super::super::machines::can_retry_first_host(cx)));
        recovery_message(&peer, "machines", cx);
        cx.update(super::super::super::retry_first_host);
        assert_no_recovery_requests(&source, &peer, cx);
    }

    #[gpui_kit::test]
    fn windows_first_host_cancelled_allows_remote_host_on_next_hello(cx: &mut TestAppContext) {
        let scratch = Scratch::new("windows-cancelled-remote-host");
        start(&scratch, cx);
        let key = remote_machines::THIS_MACHINE;
        let hello = json!({"type":"hello", "version":1, "os":"windows", "firstHostRecovery":true});
        let (initial, requests) = recorded();
        cx.update(|cx| {
            super::super::super::serve_machine(
                Saved::this_machine(),
                initial,
                &hello,
                Vec::new(),
                cx,
            )
        });
        save_machines(&scratch, &[]);
        cx.update(|cx| make_host(key, cx)).unwrap();
        sent(&requests, "first_host_apply").unwrap();
        let (connection, peer) = recovery_peer();
        cx.update(|cx| super::super::super::machines::reconnect(key, Some(connection), &hello, cx));
        let resolve = recovery_message(&peer, "first_host_resolve", cx);
        cx.update(super::super::super::machines::stop_waiting_first_host);
        let (other, _) = server("other", "linux", cx);
        let host_hello = json!({"type":"hello", "version":1, "os":"linux", "host":true});
        let (connection, _remote_peer) = recovery_peer();
        cx.update(|cx| {
            super::super::super::machines::reconnect(
                &other.fingerprint,
                Some(connection),
                &host_hello,
                cx,
            )
        });
        assert_eq!(host(cx), None);
        let source = cx.update(|cx| super::super::super::machines::test_connection(key, cx));
        cx.update(|cx| super::super::super::machines::test_first_host_result(key, &source, &json!({"type":"first_host_result", "id":resolve["id"], "key":resolve["key"], "outcome":"cancelled"}), cx));
        assert!(!cx.update(|cx| super::super::super::machines::can_retry_first_host(cx)));
        let (connection, _remote_peer2) = recovery_peer();
        cx.update(|cx| {
            super::super::super::machines::reconnect(
                &other.fingerprint,
                Some(connection),
                &host_hello,
                cx,
            )
        });
        assert_eq!(host(cx), Some(other.fingerprint));
    }

    #[gpui_kit::test]
    fn windows_first_host_stop_waiting_allows_add_but_keeps_promotion_guarded(
        cx: &mut TestAppContext,
    ) {
        let scratch = Scratch::new("windows-stop-waiting");
        start(&scratch, cx);
        let key = remote_machines::THIS_MACHINE;
        let hello = json!({"type":"hello", "version":1, "os":"windows", "firstHostRecovery":true});
        let (initial, requests) = recorded();
        cx.update(|cx| {
            super::super::super::serve_machine(
                Saved::this_machine(),
                initial,
                &hello,
                Vec::new(),
                cx,
            )
        });
        save_machines(&scratch, &[]);
        cx.update(|cx| make_host(key, cx)).unwrap();
        let apply = sent(&requests, "first_host_apply").expect("first request");
        let (connection, peer) = recovery_peer();
        cx.update(|cx| super::super::super::machines::reconnect(key, Some(connection), &hello, cx));
        let resolve = recovery_message(&peer, "first_host_resolve", cx);
        peer.send(&json!({"type":"first_host_result", "id":resolve["id"], "key":resolve["key"], "outcome":"unknown"})).unwrap();
        for _ in 0..20 {
            tick(cx);
        }
        let (known, _) = server("known", "linux", cx);
        let before = cx.update(|cx| get(cx).unwrap().adds());
        recovery_guarded(cx, before);
        cx.update(super::super::super::machines::stop_waiting_first_host);
        cx.update(|cx| add_machine("me@known", "laptop", cx));
        cx.update(|cx| {
            let remote = get(cx).unwrap();
            assert_eq!(remote.add_machine_error(), None);
            assert_eq!(
                remote.added_machine(),
                Some("known is already in your machines.")
            );
            assert_eq!(remote.adds(), before + 1);
        });
        assert!(saved(&scratch).is_empty());
        assert!(cx.update(|cx| make_host(key, cx)).is_err());
        cx.update(super::super::super::retry_first_host);
        let retry = recovery_message(&peer, "first_host_resolve", cx);
        assert_eq!(retry["key"], apply["key"]);
        assert_ne!(retry["id"], resolve["id"]);
        peer.send(&json!({"type":"first_host_result", "id":retry["id"], "key":retry["key"], "outcome":"cancelled"})).unwrap();
        for _ in 0..20 {
            tick(cx);
        }
        peer.send(&json!({"type":"first_host_result", "id":retry["id"], "key":retry["key"], "outcome":"applied", "role":{"type":"machines", "host":true, "hostMoved":null, "machines":[]}})).unwrap();
        for _ in 0..20 {
            tick(cx);
        }
        assert_eq!(host(cx), None);
        assert!(saved(&scratch).is_empty());
        cx.update(|cx| make_host(key, cx)).unwrap();
        let incoming = peer.incoming();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(message) = incoming.try_recv() {
                if message["type"] == "first_host_apply" {
                    assert_ne!(message["key"], apply["key"]);
                    break;
                }
                assert_ne!(message["type"], "machines");
            }
            assert!(Instant::now() < deadline, "no new promotion");
            tick(cx);
        }
        assert_eq!(known.name, "known");
    }

    #[gpui_kit::test]
    fn partial_publication_interrupted_before_local_rename_replays_host_addition(
        cx: &mut TestAppContext,
    ) {
        let scratch = Scratch::new("partial-interrupted-adoption");
        start(&scratch, cx);
        let (home, requests) = server("home", "linux", cx);
        save_machines(&scratch, std::slice::from_ref(&home));
        cx.update(|cx| make_host(&home.fingerprint, cx)).unwrap();
        sent(&requests, "make_host").unwrap();
        answer(
            &home,
            json!({"type":"machines", "host":true, "machines":[home]}),
            cx,
        );
        let far = Saved::over_ssh(&remote_machines::SshAddress::parse("me@far").unwrap());
        let dir = scratch.0.join("remote");
        std::fs::write(
            dir.join(".machines-adopt-123.tmp"),
            remote_machines::to_text(&[home.clone(), far.clone()]),
        )
        .unwrap();
        std::fs::write(
            dir.join("machines-shared-pending.json"),
            json!({"stage":"123", "base":[home], "heard":[home, far]}).to_string(),
        )
        .unwrap();
        scratch.start(cx);
        let (connection, _) = recorded();
        let hello = json!({"type":"hello", "version":1, "os":"linux", "host":true});
        cx.update(|cx| {
            super::super::super::machines::reconnect(
                &home.fingerprint,
                Some(connection),
                &hello,
                cx,
            )
        });
        answer(
            &home,
            json!({"type":"machines", "host":true, "machines":[home, far]}),
            cx,
        );
        assert_eq!(saved(&scratch), [home, far]);
    }

    #[gpui_kit::test]
    fn partial_publication_file_failure_retries_never_adopted_machine(cx: &mut TestAppContext) {
        let scratch = Scratch::new("partial-file-failure");
        start(&scratch, cx);
        let (home, requests) = server("home", "linux", cx);
        save_machines(&scratch, std::slice::from_ref(&home));
        cx.update(|cx| make_host(&home.fingerprint, cx)).unwrap();
        sent(&requests, "make_host").unwrap();
        answer(
            &home,
            json!({"type":"machines", "host":true, "machines":[home]}),
            cx,
        );
        let far = Saved::over_ssh(&remote_machines::SshAddress::parse("me@far").unwrap());
        let publication = json!({"type":"machines", "host":true, "machines":[home, far]});
        let blocked = scratch
            .0
            .join("remote")
            .join(format!(".machines.json.{}.tmp", std::process::id()));
        std::fs::create_dir(&blocked).unwrap();
        answer(&home, publication.clone(), cx);
        assert_eq!(saved(&scratch), std::slice::from_ref(&home));
        assert!(cx.update(|cx| get(cx).unwrap().machines_error().is_some()));
        std::fs::remove_dir(&blocked).unwrap();
        answer(&home, publication, cx);
        assert_eq!(saved(&scratch), [home, far.clone()]);
        assert!(cx.update(|cx| {
            get(cx)
                .unwrap()
                .machines()
                .iter()
                .any(|m| m.saved.fingerprint == far.fingerprint)
        }));
    }

    #[gpui_kit::test]
    fn partial_publication_local_readd_survives_replay(cx: &mut TestAppContext) {
        let scratch = Scratch::new("partial-local-readd");
        start(&scratch, cx);
        let (home, requests) = server("home", "linux", cx);
        save_machines(&scratch, std::slice::from_ref(&home));
        cx.update(|cx| make_host(&home.fingerprint, cx)).unwrap();
        sent(&requests, "make_host").unwrap();
        answer(
            &home,
            json!({"type":"machines", "host":true, "machines":[home]}),
            cx,
        );
        let other = Other::new(&scratch, "readd-peer");
        let far = Saved {
            name: "127.0.0.1".into(),
            host: "127.0.0.1".into(),
            port: other.port,
            fingerprint: other.host.identity().fingerprint(),
        };
        let publication = json!({"type":"machines", "host":true, "machines":[home, far]});
        let blocked = scratch
            .0
            .join("remote")
            .join(format!(".machines-shared.json.{}.tmp", std::process::id()));
        std::fs::create_dir(&blocked).unwrap();
        answer(&home, publication.clone(), cx);
        assert_eq!(saved(&scratch), [home.clone(), far.clone()]);
        assert!(cx.update(|cx| get(cx).unwrap().machines_error().is_some()));
        cx.update(|cx| remove_machine(&far.fingerprint, cx));
        assert!(cx.update(|cx| get(cx).unwrap().forgot_machine(&far.fingerprint)));
        assert_eq!(saved(&scratch), std::slice::from_ref(&home));
        assert_eq!(add(&other.link(), cx), None);
        assert_eq!(saved(&scratch), [home.clone(), far.clone()]);
        cx.update(|cx| {
            let remote = get(cx).unwrap();
            assert!(!remote.forgot_machine(&far.fingerprint));
            assert_eq!(
                remote
                    .machines()
                    .iter()
                    .filter(|m| m.saved.fingerprint == far.fingerprint)
                    .count(),
                1
            );
        });
        std::fs::remove_dir(&blocked).unwrap();
        answer(&home, publication, cx);
        assert_eq!(saved(&scratch), [home, far.clone()]);
        cx.update(|cx| {
            let remote = get(cx).unwrap();
            assert!(!remote.forgot_machine(&far.fingerprint));
            assert_eq!(
                remote
                    .machines()
                    .iter()
                    .filter(|m| m.saved.fingerprint == far.fingerprint)
                    .count(),
                1
            );
        });
    }

    #[gpui_kit::test]
    fn partial_publication_transfer_preserves_removal_and_accepts_new_entry(
        cx: &mut TestAppContext,
    ) {
        let scratch = Scratch::new("partial-transfer");
        start(&scratch, cx);
        let (home, from_home) = server("home", "linux", cx);
        let (next, from_next) = server("next", "linux", cx);
        save_machines(&scratch, &[home.clone(), next.clone()]);
        cx.update(|cx| make_host(&home.fingerprint, cx)).unwrap();
        sent(&from_home, "make_host").unwrap();
        answer(
            &home,
            json!({"type":"machines", "host":true, "machines":[home, next]}),
            cx,
        );
        assert_eq!(host(cx), Some(home.fingerprint.clone()));
        let far = Saved::over_ssh(&remote_machines::SshAddress::parse("me@far").unwrap());
        let added = Saved::over_ssh(&remote_machines::SshAddress::parse("me@added").unwrap());
        let dir = scratch.0.join("remote");
        let blocked = dir.join(format!(".machines-shared.json.{}.tmp", std::process::id()));
        std::fs::create_dir(&blocked).unwrap();
        answer(
            &home,
            json!({"type":"machines", "host":true, "machines":[home, next, far]}),
            cx,
        );
        assert_eq!(saved(&scratch), [home.clone(), next.clone(), far.clone()]);
        assert!(dir.join("machines-shared-pending.json").is_file());
        cx.update(|cx| remove_machine(&far.fingerprint, cx));
        assert_eq!(saved(&scratch), [home.clone(), next.clone()]);
        assert!(cx.update(|cx| get(cx).unwrap().forgot_machine(&far.fingerprint)));
        answer(
            &home,
            json!({"type":"machines", "host":false, "hostMoved":"ssh://me@next", "machines":[]}),
            cx,
        );
        assert_eq!(host(cx), Some(next.fingerprint.clone()));
        sent(&from_next, "machines").expect("new host asked for its list");
        assert!(dir.join("machines-shared-pending.json").is_file());
        std::fs::remove_dir(&blocked).unwrap();
        answer(
            &next,
            json!({"type":"machines", "host":true, "machines":[home, next, far, added]}),
            cx,
        );
        assert_eq!(saved(&scratch), [home.clone(), next.clone(), added.clone()]);
        assert!(cx.update(|cx| get(cx).unwrap().forgot_machine(&far.fingerprint)));
        let put = sent(&from_next, "put_machines").expect("merged list to new host");
        assert_eq!(
            put["machines"],
            serde_json::to_value([home, next, added]).unwrap()
        );
    }

    #[cfg(windows)]
    #[gpui_kit::test]
    fn partial_publication_blocked_destination_renames_restore_pending_and_replay(
        cx: &mut TestAppContext,
    ) {
        use std::os::windows::fs::OpenOptionsExt;

        for blocked_name in ["machines-shared-pending.json", "machines.json"] {
            let scratch = Scratch::new("partial-blocked-destination");
            start(&scratch, cx);
            let (home, requests) = server("home", "linux", cx);
            save_machines(&scratch, std::slice::from_ref(&home));
            cx.update(|cx| make_host(&home.fingerprint, cx)).unwrap();
            sent(&requests, "make_host").unwrap();
            answer(
                &home,
                json!({"type":"machines", "host":true, "machines":[home]}),
                cx,
            );
            let far = Saved::over_ssh(&remote_machines::SshAddress::parse("me@far").unwrap());
            let added = Saved::over_ssh(&remote_machines::SshAddress::parse("me@added").unwrap());
            let dir = scratch.0.join("remote");
            let shared = dir.join(format!(".machines-shared.json.{}.tmp", std::process::id()));
            std::fs::create_dir(&shared).unwrap();
            answer(
                &home,
                json!({"type":"machines", "host":true, "machines":[home, far]}),
                cx,
            );
            assert_eq!(saved(&scratch), [home.clone(), far.clone()]);
            cx.update(|cx| remove_machine(&far.fingerprint, cx));
            assert_eq!(saved(&scratch), std::slice::from_ref(&home));
            assert!(cx.update(|cx| get(cx).unwrap().forgot_machine(&far.fingerprint)));
            let pending = dir.join("machines-shared-pending.json");
            let previous = std::fs::read(&pending).unwrap();
            let locked = std::fs::OpenOptions::new()
                .read(true)
                .share_mode(1 | 2)
                .open(dir.join(blocked_name))
                .unwrap();
            let publication =
                json!({"type":"machines", "host":true, "machines":[home, far, added]});
            answer(&home, publication.clone(), cx);
            assert!(cx.update(|cx| get(cx).unwrap().machines_error().is_some()));
            assert_eq!(saved(&scratch), std::slice::from_ref(&home));
            assert_eq!(std::fs::read(&pending).unwrap(), previous, "{blocked_name}");
            assert!(cx.update(|cx| get(cx).unwrap().forgot_machine(&far.fingerprint)));
            drop(locked);
            std::fs::remove_dir(&shared).unwrap();
            answer(&home, publication, cx);
            assert_eq!(saved(&scratch), [home.clone(), added.clone()]);
            assert!(cx.update(|cx| get(cx).unwrap().forgot_machine(&far.fingerprint)));
        }
    }

    #[gpui_kit::test]
    fn partial_publication_rename_and_remote_addition_survive_pending_baseline(
        cx: &mut TestAppContext,
    ) {
        let scratch = Scratch::new("partial-rename-add");
        start(&scratch, cx);
        let (home, requests) = server("home", "linux", cx);
        save_machines(&scratch, std::slice::from_ref(&home));
        cx.update(|cx| make_host(&home.fingerprint, cx)).unwrap();
        sent(&requests, "make_host").unwrap();
        answer(
            &home,
            json!({"type":"machines", "host":true, "machines":[home]}),
            cx,
        );
        let far = Saved::over_ssh(&remote_machines::SshAddress::parse("me@far").unwrap());
        let added = Saved::over_ssh(&remote_machines::SshAddress::parse("me@added").unwrap());
        let blocked = scratch
            .0
            .join("remote")
            .join(format!(".machines-shared.json.{}.tmp", std::process::id()));
        std::fs::create_dir(&blocked).unwrap();
        answer(
            &home,
            json!({"type":"machines", "host":true, "machines":[home, far]}),
            cx,
        );
        assert_eq!(saved(&scratch), [home.clone(), far.clone()]);
        cx.update(|cx| rename_machine(&far.fingerprint, "Renamed", cx))
            .unwrap();
        let mut renamed = far.clone();
        renamed.name = "Renamed".into();
        let first = sent(&requests, "put_machines").expect("rename sent");
        assert_eq!(
            first["machines"],
            serde_json::to_value([&home, &renamed]).unwrap()
        );
        std::fs::remove_dir(&blocked).unwrap();
        answer(
            &home,
            json!({"type":"machines", "host":true, "machines":[home, far, added]}),
            cx,
        );
        assert_eq!(
            saved(&scratch),
            [home.clone(), renamed.clone(), added.clone()]
        );
        let put = sent(&requests, "put_machines").expect("merged list sent");
        assert_eq!(
            put["machines"],
            serde_json::to_value([home, renamed, added]).unwrap()
        );
    }

    #[gpui_kit::test]
    fn partial_publication_both_baseline_writes_fail_without_resurrection(cx: &mut TestAppContext) {
        let scratch = Scratch::new("partial-both-baselines");
        start(&scratch, cx);
        let (home, requests) = server("home", "linux", cx);
        save_machines(&scratch, std::slice::from_ref(&home));
        cx.update(|cx| make_host(&home.fingerprint, cx)).unwrap();
        sent(&requests, "make_host").unwrap();
        answer(
            &home,
            json!({"type":"machines", "host":true, "machines":[home]}),
            cx,
        );
        let far = Saved::over_ssh(&remote_machines::SshAddress::parse("me@far").unwrap());
        let publication = json!({"type":"machines", "host":true, "machines":[home, far]});
        let dir = scratch.0.join("remote");
        let shared = dir.join(format!(".machines-shared.json.{}.tmp", std::process::id()));
        let pending = dir.join(format!(
            ".machines-shared-pending.json.{}.tmp",
            std::process::id()
        ));
        std::fs::create_dir(&shared).unwrap();
        std::fs::create_dir(&pending).unwrap();
        answer(&home, publication.clone(), cx);
        assert!(cx.update(|cx| get(cx).unwrap().machines_error().is_some()));
        std::fs::remove_dir(&shared).unwrap();
        std::fs::remove_dir(&pending).unwrap();
        if saved(&scratch)
            .iter()
            .any(|m| m.fingerprint == far.fingerprint)
        {
            cx.update(|cx| remove_machine(&far.fingerprint, cx));
            assert!(cx.update(|cx| get(cx).unwrap().forgot_machine(&far.fingerprint)));
            answer(&home, publication, cx);
            assert!(
                saved(&scratch)
                    .iter()
                    .all(|m| m.fingerprint != far.fingerprint),
                "replayed publication resurrected removed machine"
            );
            if let Some(put) = sent(&requests, "put_machines") {
                assert!(
                    put["machines"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .all(|m| m["fingerprint"] != far.fingerprint)
                );
            }
        } else {
            assert_eq!(saved(&scratch), [home]);
            assert_eq!(sent(&requests, "put_machines"), None);
        }
    }

    #[gpui_kit::test]
    fn partial_publication_preserves_local_removal_across_restart(cx: &mut TestAppContext) {
        let scratch = Scratch::new("windows-first-host-partial-removal");
        start(&scratch, cx);
        let key = remote_machines::THIS_MACHINE;
        let hello = json!({"type":"hello", "version":1, "os":"windows", "firstHostRecovery":true});
        let (initial, requests) = recorded();
        cx.update(|cx| {
            super::super::super::serve_machine(
                Saved::this_machine(),
                initial,
                &hello,
                Vec::new(),
                cx,
            )
        });
        save_machines(&scratch, &[]);
        cx.update(|cx| make_host(key, cx)).unwrap();
        sent(&requests, "first_host_apply").unwrap();
        let (connection, peer) = recovery_peer();
        let host_hello = json!({"type":"hello", "version":1, "os":"windows", "host":true, "firstHostRecovery":true});
        cx.update(|cx| {
            super::super::super::machines::reconnect(key, Some(connection), &host_hello, cx)
        });
        let resolve = recovery_message(&peer, "first_host_resolve", cx);
        recovery_message(&peer, "machines", cx);
        cx.update(super::super::super::machines::stop_waiting_first_host);
        recovery_message(&peer, "machines", cx);
        let source = cx.update(|cx| super::super::super::machines::test_connection(key, cx));
        cx.update(|cx| {
            super::super::super::machines::test_first_host_result(key, &source, &json!({"type":"first_host_result", "id":resolve["id"], "key":resolve["key"], "outcome":"applied", "role":{"type":"machines", "host":true, "hostMoved":null, "machines":[]}}), cx);
        });
        recovery_message(&peer, "machines", cx);

        let far = Saved::over_ssh(&remote_machines::SshAddress::parse("me@far").unwrap());
        let publication =
            json!({"type":"machines", "host":true, "hostMoved":null, "machines":[far]});
        let blocked = scratch
            .0
            .join("remote")
            .join(format!(".machines-shared.json.{}.tmp", std::process::id()));
        std::fs::create_dir(&blocked).unwrap();
        cx.update(|cx| {
            super::super::super::machines::test_route_from(key, &publication, &source, cx)
        });
        assert!(cx.update(|cx| get(cx).unwrap().machines_error().is_some()));
        assert_eq!(saved(&scratch), std::slice::from_ref(&far));
        cx.update(|cx| remove_machine(&far.fingerprint, cx));
        assert!(saved(&scratch).is_empty());
        cx.update(|cx| assert!(get(cx).unwrap().forgot_machine(&far.fingerprint)));
        assert_eq!(removals(&scratch), std::slice::from_ref(&far.fingerprint));
        let pending = scratch.0.join("remote/machines-shared-pending.json");
        let pending_saved = std::fs::read(&pending).unwrap();
        std::fs::write(&pending, "invalid JSON").unwrap();
        cx.update(|cx| {
            super::super::super::machines::test_route_from(key, &publication, &source, cx)
        });
        assert!(saved(&scratch).is_empty());
        cx.update(|cx| {
            let remote = get(cx).unwrap();
            assert!(remote.forgot_machine(&far.fingerprint));
            assert!(remote.machines_error().is_some());
            assert!(
                remote
                    .machines()
                    .iter()
                    .all(|m| m.saved.fingerprint != far.fingerprint)
            );
        });
        std::fs::write(&pending, pending_saved).unwrap();
        for _ in 0..2 {
            cx.update(|cx| {
                super::super::super::machines::test_route_from(key, &publication, &source, cx)
            });
            assert!(saved(&scratch).is_empty());
            assert_eq!(removals(&scratch), std::slice::from_ref(&far.fingerprint));
            cx.update(|cx| assert!(get(cx).unwrap().forgot_machine(&far.fingerprint)));
        }

        // Reload from the same directory into a fresh Machines instance while
        // the shared-list write is still blocked.
        scratch.start(cx);
        assert!(saved(&scratch).is_empty());
        assert_eq!(removals(&scratch), std::slice::from_ref(&far.fingerprint));
        cx.update(|cx| assert!(get(cx).unwrap().forgot_machine(&far.fingerprint)));
        let (connection, peer) = recovery_peer();
        cx.update(|cx| {
            super::super::super::serve_machine(
                Saved::this_machine(),
                connection,
                &host_hello,
                Vec::new(),
                cx,
            )
        });
        let source = cx.update(|cx| super::super::super::machines::test_connection(key, cx));
        cx.update(|cx| {
            super::super::super::machines::test_route_from(key, &publication, &source, cx)
        });
        assert!(saved(&scratch).is_empty());
        assert_eq!(removals(&scratch), std::slice::from_ref(&far.fingerprint));
        cx.update(|cx| assert!(get(cx).unwrap().forgot_machine(&far.fingerprint)));

        std::fs::remove_dir(&blocked).unwrap();
        cx.update(|cx| {
            super::super::super::machines::test_route_from(key, &publication, &source, cx)
        });
        assert!(
            saved(&scratch).is_empty(),
            "replayed publication resurrected removed machine"
        );
        cx.update(|cx| {
            let remote = get(cx).unwrap();
            assert!(
                remote
                    .machines()
                    .iter()
                    .all(|machine| machine.saved.fingerprint != far.fingerprint)
            );
            assert!(remote.forgot_machine(&far.fingerprint));
        });
        assert_eq!(removals(&scratch), std::slice::from_ref(&far.fingerprint));
        let incoming = peer.incoming();
        let marker = json!({"type":"test_marker"});
        source.send(&marker).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut omitted = false;
        loop {
            if let Ok(message) = incoming.try_recv() {
                if message == marker {
                    break;
                }
                if message["type"] == "put_machines" {
                    assert!(
                        !message["machines"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|machine| machine["fingerprint"] == far.fingerprint)
                    );
                    omitted = true;
                }
            }
            assert!(Instant::now() < deadline, "marker not received");
            tick(cx);
        }
        assert!(omitted, "the host never received the removal");
        let empty = json!({"type":"machines", "host":true, "hostMoved":null, "machines":[]});
        cx.update(|cx| super::super::super::machines::test_route_from(key, &empty, &source, cx));
        cx.update(|cx| {
            super::super::super::machines::test_route_from(key, &publication, &source, cx)
        });
        assert_eq!(saved(&scratch), std::slice::from_ref(&far));
        assert!(removals(&scratch).is_empty());
        cx.update(|cx| assert!(!get(cx).unwrap().forgot_machine(&far.fingerprint)));
    }

    #[gpui_kit::test]
    fn windows_first_host_failed_publication_retries_only_after_local_edit(
        cx: &mut TestAppContext,
    ) {
        let scratch = Scratch::new("windows-first-host-publication-retry");
        start(&scratch, cx);
        let key = remote_machines::THIS_MACHINE;
        let hello = json!({"type":"hello", "version":1, "os":"windows", "firstHostRecovery":true});
        let (initial, requests) = recorded();
        cx.update(|cx| {
            super::super::super::serve_machine(
                Saved::this_machine(),
                initial,
                &hello,
                Vec::new(),
                cx,
            )
        });
        save_machines(&scratch, &[]);
        cx.update(|cx| make_host(key, cx)).unwrap();
        sent(&requests, "first_host_apply").unwrap();
        let (connection, peer) = recovery_peer();
        let host_hello = json!({"type":"hello", "version":1, "os":"windows", "host":true, "firstHostRecovery":true});
        cx.update(|cx| {
            super::super::super::machines::reconnect(key, Some(connection), &host_hello, cx)
        });
        let resolve = recovery_message(&peer, "first_host_resolve", cx);
        recovery_message(&peer, "machines", cx);
        cx.update(super::super::super::machines::stop_waiting_first_host);
        recovery_message(&peer, "machines", cx);
        let source = cx.update(|cx| super::super::super::machines::test_connection(key, cx));
        cx.update(|cx| {
            super::super::super::machines::test_first_host_result(key, &source, &json!({"type":"first_host_result", "id":resolve["id"], "key":resolve["key"], "outcome":"applied", "role":{"type":"machines", "host":true, "hostMoved":null, "machines":[]}}), cx);
        });
        recovery_message(&peer, "machines", cx);
        assert!(!cx.update(|cx| super::super::super::machines::can_stop_waiting_first_host(cx)));

        let far = Saved::over_ssh(&remote_machines::SshAddress::parse("me@far").unwrap());
        let newer = Saved::over_ssh(&remote_machines::SshAddress::parse("me@newer").unwrap());
        let publication =
            json!({"type":"machines", "host":true, "hostMoved":null, "machines":[far]});
        let blocked = scratch
            .0
            .join("remote")
            .join(format!(".machines-shared.json.{}.tmp", std::process::id()));
        std::fs::create_dir(&blocked).unwrap();
        let incoming = peer.incoming();
        let check_messages = |expected_refreshes: usize, cx: &mut TestAppContext| {
            let marker = json!({"type":"test_marker"});
            source.send(&marker).unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut refreshes = 0;
            loop {
                if let Ok(message) = incoming.try_recv() {
                    if message == marker {
                        break;
                    }
                    assert_ne!(message["type"], "put_machines", "sharing before adoption");
                    if message["type"] == "machines" {
                        refreshes += 1;
                    }
                }
                assert!(Instant::now() < deadline, "marker not received");
                tick(cx);
            }
            assert_eq!(refreshes, expected_refreshes);
        };
        for _ in 0..2 {
            cx.update(|cx| {
                super::super::super::machines::test_route_from(key, &publication, &source, cx)
            });
            assert!(cx.update(|cx| get(cx).unwrap().machines_error().is_some()));
            check_messages(0, cx);
        }
        assert_eq!(saved(&scratch), vec![far.clone()]);
        cx.update(|cx| rename_machine(&far.fingerprint, "renamed", cx))
            .unwrap();
        let mut renamed = far.clone();
        renamed.name = "renamed".into();
        assert_eq!(saved(&scratch), vec![renamed.clone()]);
        check_messages(1, cx);

        // A failed response to that refresh must not start a retry loop.
        cx.update(|cx| {
            super::super::super::machines::test_route_from(key, &publication, &source, cx)
        });
        check_messages(0, cx);
        std::fs::remove_dir(&blocked).unwrap();
        let fresh =
            json!({"type":"machines", "host":true, "hostMoved":null, "machines":[far, newer]});
        cx.update(|cx| super::super::super::machines::test_route_from(key, &fresh, &source, cx));
        let put = recovery_message(&peer, "put_machines", cx);
        assert_eq!(put["machines"], json!([renamed, newer]));
        assert_eq!(saved(&scratch), vec![renamed.clone(), newer.clone()]);
        cx.update(|cx| rename_machine(&renamed.fingerprint, "shared", cx))
            .unwrap();
        renamed.name = "shared".into();
        let put = recovery_message(&peer, "put_machines", cx);
        assert_eq!(put["machines"], json!([renamed, newer]));
    }

    #[gpui_kit::test]
    fn windows_first_host_stopped_add_waits_for_current_publication(cx: &mut TestAppContext) {
        let scratch = Scratch::new("windows-stopped-publication");
        start(&scratch, cx);
        let key = remote_machines::THIS_MACHINE;
        let hello = json!({"type":"hello", "version":1, "os":"windows", "firstHostRecovery":true});
        let (initial, requests) = recorded();
        cx.update(|cx| {
            super::super::super::serve_machine(
                Saved::this_machine(),
                initial,
                &hello,
                Vec::new(),
                cx,
            )
        });
        save_machines(&scratch, &[]);
        cx.update(|cx| make_host(key, cx)).unwrap();
        sent(&requests, "first_host_apply").unwrap();
        let retired = cx.update(|cx| super::super::super::machines::test_connection(key, cx));
        let (connection, peer) = recovery_peer();
        let host_hello = json!({"type":"hello", "version":1, "os":"windows", "host":true, "firstHostRecovery":true});
        cx.update(|cx| {
            super::super::super::machines::reconnect(key, Some(connection), &host_hello, cx)
        });
        let resolve = recovery_message(&peer, "first_host_resolve", cx);
        recovery_message(&peer, "machines", cx);
        let source = cx.update(|cx| super::super::super::machines::test_connection(key, cx));
        cx.update(|cx| {
            super::super::super::machines::test_route_from(key, &json!({"type":"machines", "host":true, "hostMoved":null, "machines":[]}), &source, cx);
            super::super::super::machines::test_route_from(key, &json!({"type":"first_host_result", "id":resolve["id"], "key":resolve["key"], "outcome":"unknown"}), &source, cx);
        });
        cx.update(super::super::super::machines::stop_waiting_first_host);
        recovery_message(&peer, "machines", cx);
        let added = remote_machines::SshAddress::parse("me@new").unwrap();
        let added = Saved::over_ssh(&added);
        let identity = Identity::load_or_create(&scratch.0.join("remote")).unwrap();
        let (connection, _peer) = recovery_peer();
        cx.update(|cx| {
            super::super::super::machines::added(
                added.clone(),
                identity,
                Ok((connection, json!({"type":"hello", "version":1}))),
                cx,
            )
        });
        assert_eq!(saved(&scratch), vec![added.clone()]);
        let source = cx.update(|cx| super::super::super::machines::test_connection(key, cx));
        let marker = json!({"type":"test_marker"});
        source.send(&marker).unwrap();
        let incoming = peer.incoming();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(message) = incoming.try_recv() {
                if message == marker {
                    break;
                }
                assert_ne!(message["type"], "put_machines", "premature put");
            }
            assert!(Instant::now() < deadline);
            tick(cx);
        }
        peer.send(&json!({"type":"first_host_result", "id":resolve["id"], "key":resolve["key"], "outcome":"applied", "role":{"type":"machines", "host":true, "hostMoved":null, "machines":[]}})).unwrap();
        recovery_message(&peer, "machines", cx);
        assert_eq!(saved(&scratch), vec![added.clone()]);
        let far = Saved::over_ssh(&remote_machines::SshAddress::parse("me@far").unwrap());
        cx.update(|cx| {
            super::super::super::machines::test_route_from(
                key,
                &json!({"type":"machines", "host":true, "hostMoved":null, "machines":[far, {}]}),
                &source,
                cx,
            )
        });
        assert_eq!(
            saved(&scratch),
            vec![added.clone()],
            "malformed publication changed the list"
        );
        cx.update(|cx| rename_machine(&added.fingerprint, "renamed", cx))
            .unwrap();
        let mut added = added;
        added.name = "renamed".into();
        source.send(&marker).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(message) = incoming.try_recv() {
                if message == marker {
                    break;
                }
                assert_ne!(
                    message["type"], "put_machines",
                    "malformed publication released sharing"
                );
            }
            assert!(Instant::now() < deadline);
            tick(cx);
        }
        let publication =
            json!({"type":"machines", "host":true, "hostMoved":null, "machines":[far]});
        cx.update(|cx| {
            super::super::super::machines::test_route_from(key, &publication, &retired, cx)
        });
        assert_eq!(
            saved(&scratch),
            vec![added.clone()],
            "retired publication changed the list"
        );
        source.send(&marker).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(message) = incoming.try_recv() {
                if message == marker {
                    break;
                }
                assert_ne!(
                    message["type"], "put_machines",
                    "retired publication released sharing"
                );
            }
            assert!(Instant::now() < deadline);
            tick(cx);
        }

        // A failed shared-baseline write must not release sharing either.
        let shared = scratch.0.join("remote/machines-shared.json");
        let baseline = std::fs::read(&shared).unwrap();
        std::fs::remove_file(&shared).unwrap();
        std::fs::create_dir(&shared).unwrap();
        cx.update(|cx| {
            super::super::super::machines::test_route_from(key, &publication, &source, cx)
        });
        assert!(cx.update(|cx| get(cx).unwrap().machines_error().is_some()));
        source.send(&marker).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(message) = incoming.try_recv() {
                if message == marker {
                    break;
                }
                assert_ne!(
                    message["type"], "put_machines",
                    "failed adoption released sharing"
                );
            }
            assert!(Instant::now() < deadline);
            tick(cx);
        }
        std::fs::remove_dir(&shared).unwrap();
        std::fs::write(&shared, baseline).unwrap();
        peer.send(&publication).unwrap();
        let put = recovery_message(&peer, "put_machines", cx);
        assert_eq!(put["machines"], json!([far, added]));
        assert_eq!(saved(&scratch), vec![far, added]);
    }

    #[gpui_kit::test]
    fn windows_first_host_send_failure_resolves_same_key_while_connected(cx: &mut TestAppContext) {
        let scratch = Scratch::new("windows-send-failure");
        start(&scratch, cx);
        let key = remote_machines::THIS_MACHINE;
        let hello = json!({"type":"hello", "version":1, "os":"windows", "firstHostRecovery":true});
        let (initial, _) = recorded();
        let (connection, peer) = recovery_peer();
        cx.update(|cx| {
            super::super::super::serve_machine(
                Saved::this_machine(),
                initial,
                &hello,
                Vec::new(),
                cx,
            );
            super::super::super::machines::reconnect(key, Some(connection), &hello, cx);
            super::super::super::machines::fail_first_host_apply_once();
        });
        save_machines(&scratch, &[]);
        assert!(cx.update(|cx| make_host(key, cx)).is_err());
        let incoming = peer.incoming();
        let deadline = Instant::now() + Duration::from_secs(5);
        let apply = loop {
            if let Ok(message) = incoming.try_recv()
                && message["type"] == "first_host_apply"
            {
                break message;
            }
            assert!(Instant::now() < deadline, "no apply sent");
            tick(cx);
        };
        let before = cx.update(|cx| get(cx).unwrap().adds());
        recovery_guarded(cx, before);
        let resolve = recovery_message(&peer, "first_host_resolve", cx);
        assert_eq!(resolve["key"], apply["key"]);
        assert_ne!(resolve["id"], apply["id"]);
        assert_eq!(host(cx), None);
        assert!(saved(&scratch).is_empty());
        peer.send(&json!({"type":"first_host_result", "id":resolve["id"], "key":resolve["key"], "outcome":"unknown"})).unwrap();
        for _ in 0..20 {
            tick(cx);
        }
        recovery_guarded(cx, before);
        cx.update(super::super::super::retry_first_host);
        let retry = recovery_message(&peer, "first_host_resolve", cx);
        assert_eq!(retry["key"], apply["key"]);
        assert_ne!(retry["id"], resolve["id"]);
        peer.send(&json!({"type":"first_host_result", "id":resolve["id"], "key":resolve["key"], "outcome":"cancelled"})).unwrap();
        peer.send(&json!({"type":"first_host_result", "id":retry["id"], "key":"wrong", "outcome":"cancelled"})).unwrap();
        for _ in 0..20 {
            tick(cx);
        }
        recovery_guarded(cx, before);
        assert!(saved(&scratch).is_empty());
        peer.send(&json!({"type":"first_host_result", "id":retry["id"], "key":retry["key"], "outcome":"cancelled"})).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            tick(cx);
            cx.update(|cx| add_machine("me@known", "laptop", cx));
            if add_error(cx).as_deref()
                != Some("Wait for Windows host setup to finish before adding another server.")
            {
                break;
            }
            assert!(Instant::now() < deadline, "retry did not settle");
        }
    }

    #[gpui_kit::test]
    fn windows_first_host_failed_resolve_can_be_retried(cx: &mut TestAppContext) {
        let scratch = Scratch::new("windows-resolve-failure");
        start(&scratch, cx);
        let key = remote_machines::THIS_MACHINE;
        let hello = json!({"type":"hello", "version":1, "os":"windows", "firstHostRecovery":true});
        let (initial, _) = recorded();
        let (connection, peer) = recovery_peer();
        cx.update(|cx| {
            super::super::super::serve_machine(
                Saved::this_machine(),
                initial,
                &hello,
                Vec::new(),
                cx,
            );
            super::super::super::machines::reconnect(key, Some(connection), &hello, cx);
            super::super::super::machines::fail_first_host_apply_once();
            super::super::super::machines::fail_first_host_resolve_once();
        });
        save_machines(&scratch, &[]);
        assert!(cx.update(|cx| make_host(key, cx)).is_err());
        let incoming = peer.incoming();
        let deadline = Instant::now() + Duration::from_secs(5);
        let apply = loop {
            if let Ok(message) = incoming.try_recv()
                && message["type"] == "first_host_apply"
            {
                break message;
            }
            assert!(Instant::now() < deadline, "no apply sent");
            tick(cx);
        };
        for _ in 0..20 {
            tick(cx);
        }
        while let Ok(message) = incoming.try_recv() {
            assert_ne!(message["type"], "first_host_apply");
            assert_ne!(message["type"], "first_host_resolve");
        }
        let before = cx.update(|cx| get(cx).unwrap().adds());
        recovery_guarded(cx, before);
        assert_eq!(host(cx), None);
        assert!(saved(&scratch).is_empty());
        cx.update(super::super::super::retry_first_host);
        let retry = recovery_message(&peer, "first_host_resolve", cx);
        assert_eq!(retry["key"], apply["key"]);
        assert_ne!(retry["id"], apply["id"]);
        peer.send(&json!({"type":"first_host_result", "id":retry["id"], "key":retry["key"], "outcome":"cancelled"})).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            tick(cx);
            cx.update(|cx| add_machine("me@known", "laptop", cx));
            if add_error(cx).as_deref()
                != Some("Wait for Windows host setup to finish before adding another server.")
            {
                break;
            }
            assert!(Instant::now() < deadline, "retry did not settle");
        }
    }

    /// Even a positive hello is not a keyed receipt; only a terminal result
    /// from the current connection releases the public add-server guard.
    #[gpui_kit::test]
    fn windows_first_host_recovery_persisted_promotion_lost_reply(cx: &mut TestAppContext) {
        let scratch = Scratch::new("windows-recovery-persisted");
        start(&scratch, cx);
        let key = remote_machines::THIS_MACHINE;
        let hello =
            json!({"type": "hello", "version": 1, "os": "windows", "firstHostRecovery": true});
        let (connection, requests) = recorded();
        cx.update(|cx| {
            super::super::super::serve_machine(
                Saved::this_machine(),
                connection,
                &hello,
                Vec::new(),
                cx,
            )
        });
        save_machines(&scratch, &[]);
        cx.update(|cx| make_host(key, cx)).unwrap();
        let apply = sent(&requests, "first_host_apply").expect("first request");
        assert_eq!(apply["machines"], json!([]));
        assert!(apply["key"].as_str().is_some_and(|key| !key.is_empty()));
        let (known, _messages) = server("known", "linux", cx);
        let before = cx.update(|cx| get(cx).unwrap().adds());
        recovery_guarded(cx, before);

        // A non-host hello also leaves the attempt pending and resolves it.
        let (connection, retired) = recovery_peer();
        cx.update(|cx| super::super::super::machines::reconnect(key, Some(connection), &hello, cx));
        let old = recovery_message(&retired, "first_host_resolve", cx);
        let retired_source =
            cx.update(|cx| super::super::super::machines::test_connection(key, cx));
        assert_eq!(old["key"], apply["key"]);
        assert_ne!(old["id"], apply["id"]);
        recovery_guarded(cx, before);

        let (connection, current) = recovery_peer();
        let host_hello = json!({"type": "hello", "version": 1, "os": "windows", "host": true, "firstHostRecovery": true});
        cx.update(|cx| {
            super::super::super::machines::reconnect(key, Some(connection), &host_hello, cx)
        });
        let resolve = recovery_message(&current, "first_host_resolve", cx);
        assert_eq!(resolve["key"], apply["key"]);
        assert_ne!(resolve["id"], old["id"]);
        assert_eq!(host(cx).as_deref(), Some(key));
        recovery_guarded(cx, before);
        recovery_message(&current, "machines", cx); // The host hello's initial request.

        // Deliver a complete matching result through the actual source gate,
        // retaining the old connection even when reconnect closes its transport.
        let current_source =
            cx.update(|cx| super::super::super::machines::test_connection(key, cx));
        let valid = json!({"type":"first_host_result", "id":resolve["id"], "key":resolve["key"], "outcome":"applied", "role":{"type":"machines","host":true,"hostMoved":null,"machines":[]}});
        cx.update(|cx| {
            super::super::super::machines::test_first_host_result(key, &retired_source, &valid, cx)
        });
        assert_eq!(
            add_error(cx).as_deref(),
            Some("Wait for Windows host setup to finish before adding another server.")
        );
        cx.update(|cx| super::super::super::machines::test_first_host_result(key, &current_source, &json!({"type":"first_host_result", "id":resolve["id"], "key":resolve["key"], "outcome":"unknown"}), cx));
        assert_eq!(
            add_error(cx).as_deref(),
            Some("Wait for Windows host setup to finish before adding another server.")
        );
        recovery_guarded(cx, before);
        assert!(saved(&scratch).is_empty());
        assert_no_recovery_requests(&current_source, &current, cx);
        for response in [
            json!({"type":"first_host_result", "id":resolve["id"], "key":resolve["key"], "outcome":"unknown"}),
            json!({"type":"first_host_result", "id":resolve["id"], "key":resolve["key"], "outcome":"applied"}),
            json!({"type":"first_host_result", "id":resolve["id"], "key":resolve["key"], "outcome":"applied", "role":{"type":"machines","host":true,"hostMoved":null,"machines":[{}]}}),
            json!({"type":"first_host_result", "id":resolve["id"], "key":resolve["key"], "outcome":"applied", "extra":true}),
            json!({"type":"first_host_result", "id":old["id"], "key":old["key"], "outcome":"applied"}),
            json!({"type":"first_host_result", "id":resolve["id"], "key":"wrong", "outcome":"cancelled"}),
        ] {
            current.send(&response).unwrap();
            for _ in 0..20 {
                tick(cx);
            }
            recovery_guarded(cx, before);
            assert!(saved(&scratch).is_empty());
        }
        assert!(cx.update(|cx| make_host(key, cx)).is_err());
        for _ in 0..20 {
            tick(cx);
        }
        while let Ok(message) = current.incoming().try_recv() {
            assert_ne!(message["type"], "first_host_apply", "promotion resent");
        }

        // A local change made before synchronization must survive the snapshot.
        save_machines(&scratch, std::slice::from_ref(&known));
        cx.update(|cx| {
            super::super::super::machines::test_first_host_result(key, &current_source, &valid, cx)
        });
        recovery_message(&current, "machines", cx);
        assert_eq!(host(cx).as_deref(), Some(key));
        assert_eq!(
            add_error(cx),
            None,
            "applied settlement must clear the wait notice"
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            tick(cx);
            cx.update(|cx| add_machine("me@known", "laptop", cx));
            if cx.update(|cx| get(cx).unwrap().adds()) == before + 1 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "terminal receipt did not release guard"
            );
        }
        assert_eq!(add_error(cx), None);
        assert_eq!(
            cx.update(|cx| get(cx).unwrap().added_machine().map(str::to_string)),
            Some("known is already in your machines.".to_string())
        );
        assert_eq!(saved(&scratch), vec![known]);
    }

    #[gpui_kit::test]
    fn windows_first_host_current_receipt_without_list_is_adopted(cx: &mut TestAppContext) {
        let scratch = Scratch::new("windows-first-host-current-receipt");
        start(&scratch, cx);
        let key = remote_machines::THIS_MACHINE;
        let hello = json!({"type":"hello", "version":1, "os":"windows", "firstHostRecovery":true});
        let (initial, requests) = recorded();
        cx.update(|cx| {
            super::super::super::serve_machine(
                Saved::this_machine(),
                initial,
                &hello,
                Vec::new(),
                cx,
            )
        });
        save_machines(&scratch, &[]);
        cx.update(|cx| make_host(key, cx)).unwrap();
        let apply = sent(&requests, "first_host_apply").unwrap();
        let (connection, peer) = recovery_peer();
        cx.update(|cx| super::super::super::machines::reconnect(key, Some(connection), &hello, cx));
        let resolve = recovery_message(&peer, "first_host_resolve", cx);
        assert_eq!(resolve["key"], apply["key"]);
        let other = Other::new(&scratch, "receipt-far");
        let far = Saved {
            name: "far".into(),
            host: "127.0.0.1".into(),
            port: other.port,
            fingerprint: other.host.identity().fingerprint(),
        };
        peer.send(&json!({"type":"first_host_result", "id":resolve["id"], "key":resolve["key"], "outcome":"applied", "role":{"type":"machines", "host":true, "hostMoved":null, "machines":[far]}})).unwrap();
        recovery_message(&peer, "machines", cx);
        assert_eq!(saved(&scratch), vec![far]);
    }

    /// An applied receipt is historical evidence, not a current role snapshot.
    #[gpui_kit::test]
    fn windows_first_host_applied_before_role_sync_does_not_allow_another_promotion(
        cx: &mut TestAppContext,
    ) {
        let scratch = Scratch::new("windows-first-host-ordering");
        start(&scratch, cx);
        let key = remote_machines::THIS_MACHINE;
        let hello =
            json!({"type": "hello", "version": 1, "os": "windows", "firstHostRecovery": true});
        let (connection, requests) = recorded();
        cx.update(|cx| {
            super::super::super::serve_machine(
                Saved::this_machine(),
                connection,
                &hello,
                Vec::new(),
                cx,
            )
        });
        save_machines(&scratch, &[]);
        cx.update(|cx| make_host(key, cx)).unwrap();
        let apply = sent(&requests, "first_host_apply").expect("first apply");
        let (connection, peer) = recovery_peer();
        cx.update(|cx| super::super::super::machines::reconnect(key, Some(connection), &hello, cx));
        let resolve = recovery_message(&peer, "first_host_resolve", cx);
        assert_eq!(resolve["key"], apply["key"]);
        peer.send(&json!({"type":"first_host_result", "id":resolve["id"], "key":resolve["key"], "outcome":"applied"})).unwrap();
        for _ in 0..50 {
            tick(cx);
        }
        assert_eq!(
            host(cx),
            None,
            "receipt alone must not establish current role"
        );
        assert!(
            cx.update(|cx| make_host(key, cx)).is_err(),
            "promotion allowed before role synchronization"
        );
        for _ in 0..20 {
            tick(cx);
        }
        while let Ok(message) = peer.incoming().try_recv() {
            assert_ne!(message["type"], "first_host_apply", "promotion resent");
        }
        assert!(saved(&scratch).is_empty());
        peer.send(&json!({"type":"first_host_result", "id":resolve["id"], "key":resolve["key"], "outcome":"applied", "role":{"type":"machines","host":true,"hostMoved":null,"machines":[]}})).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while host(cx).as_deref() != Some(key) {
            tick(cx);
            assert!(Instant::now() < deadline, "snapshot did not establish host");
        }
        let before = cx.update(|cx| get(cx).unwrap().adds());
        cx.update(|cx| add_machine("me@known", "laptop", cx));
        assert_ne!(
            add_error(cx).as_deref(),
            Some("Wait for Windows host setup to finish before adding another server.")
        );
        assert!(cx.update(|cx| get(cx).unwrap().adds()) >= before);
    }

    #[gpui_kit::test]
    fn windows_first_host_refreshes_after_applied(cx: &mut TestAppContext) {
        for resolve in [false, true] {
            let scratch = Scratch::new("windows-first-host-refresh");
            start(&scratch, cx);
            let key = remote_machines::THIS_MACHINE;
            let hello =
                json!({"type":"hello", "version":1, "os":"windows", "firstHostRecovery":true});
            let (initial, _) = recorded();
            let (connection, mut peer) = recovery_peer();
            cx.update(|cx| {
                super::super::super::serve_machine(
                    Saved::this_machine(),
                    initial,
                    &hello,
                    Vec::new(),
                    cx,
                );
                super::super::super::machines::reconnect(key, Some(connection), &hello, cx);
            });
            save_machines(&scratch, &[]);
            cx.update(|cx| make_host(key, cx)).unwrap();
            let incoming = peer.incoming();
            let deadline = Instant::now() + Duration::from_secs(5);
            let apply = loop {
                if let Ok(message) = incoming.try_recv()
                    && message["type"] == "first_host_apply"
                {
                    break message;
                }
                assert!(Instant::now() < deadline);
                tick(cx);
            };
            let request = if resolve {
                let (connection, next) = recovery_peer();
                cx.update(|cx| {
                    super::super::super::machines::reconnect(key, Some(connection), &hello, cx)
                });
                peer = next;
                recovery_message(&peer, "first_host_resolve", cx)
            } else {
                apply
            };
            let other = Other::new(&scratch, "refresh-far");
            let far = Saved {
                name: "far".into(),
                host: "127.0.0.1".into(),
                port: other.port,
                fingerprint: other.host.identity().fingerprint(),
            };
            let list = json!({"type":"machines", "host":true, "hostMoved":null, "machines":[far]});
            // FIFO on the peer delivers the early publication before the stale receipt.
            peer.send(&list).unwrap();
            peer.send(&json!({"type":"first_host_result", "id":request["id"], "key":request["key"], "outcome":"applied", "role":{"type":"machines", "host":true, "hostMoved":null, "machines":[]}})).unwrap();
            // A second client edits the authoritative peer state before the refresh.
            let mut state = vec![far.clone()];
            state[0].name = "Far edited".into();
            recovery_message(&peer, "machines", cx);
            let current_source =
                cx.update(|cx| super::super::super::machines::test_connection(key, cx));
            assert_no_recovery_requests(&current_source, &peer, cx);
            peer.send(&json!({"type":"machines", "host":true, "hostMoved":null, "machines":state}))
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while saved(&scratch).is_empty() {
                tick(cx);
                assert!(Instant::now() < deadline, "refreshed list not adopted");
            }
            let mut expected = far;
            expected.name = "Far edited".into();
            assert_eq!(saved(&scratch), vec![expected]);
            assert_eq!(host(cx).as_deref(), Some(key));
            assert_eq!(
                std::fs::read_to_string(scratch.0.join("remote/machines-host")).unwrap(),
                key
            );
        }
    }

    #[gpui_kit::test]
    fn windows_first_host_newer_list_survives_stale_receipt(cx: &mut TestAppContext) {
        for replace_connection in [false, true] {
            let scratch = Scratch::new("windows-first-host-newer-list");
            start(&scratch, cx);
            let key = remote_machines::THIS_MACHINE;
            let hello =
                json!({"type":"hello", "version":1, "os":"windows", "firstHostRecovery":true});
            let (connection, requests) = recorded();
            cx.update(|cx| {
                super::super::super::serve_machine(
                    Saved::this_machine(),
                    connection,
                    &hello,
                    Vec::new(),
                    cx,
                )
            });
            save_machines(&scratch, &[]);
            cx.update(|cx| make_host(key, cx)).unwrap();
            let apply = sent(&requests, "first_host_apply").unwrap();
            let (connection, peer) = recovery_peer();
            let host_hello = json!({"type":"hello", "version":1, "os":"windows", "host":true, "firstHostRecovery":true});
            cx.update(|cx| {
                super::super::super::machines::reconnect(key, Some(connection), &host_hello, cx)
            });
            let resolve = recovery_message(&peer, "first_host_resolve", cx);
            assert_eq!(resolve["key"], apply["key"]);
            recovery_message(&peer, "machines", cx);
            let other = Other::new(&scratch, "newer-list-far");
            let far = Saved {
                name: "far".into(),
                host: "127.0.0.1".into(),
                port: other.port,
                fingerprint: other.host.identity().fingerprint(),
            };
            let removed = Saved {
                name: "removed".into(),
                host: "127.0.0.1".into(),
                port: other.port,
                fingerprint: "removed".into(),
            };
            peer.send(&json!({"type":"machines", "host":true, "hostMoved":null, "machines":[far]}))
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while saved(&scratch) != vec![far.clone()] {
                tick(cx);
                assert!(Instant::now() < deadline, "newer list not adopted");
            }
            cx.update(super::super::super::retry_first_host);
            let same_connection_retry = recovery_message(&peer, "first_host_resolve", cx);
            assert_eq!(same_connection_retry["key"], resolve["key"]);
            let retired_source =
                cx.update(|cx| super::super::super::machines::test_connection(key, cx));
            let (current, retry) = if replace_connection {
                let (connection, current) = recovery_peer();
                cx.update(|cx| {
                    super::super::super::machines::reconnect(key, Some(connection), &host_hello, cx)
                });
                let retry = recovery_message(&current, "first_host_resolve", cx);
                assert_eq!(retry["key"], same_connection_retry["key"]);
                recovery_message(&current, "machines", cx);
                (current, retry)
            } else {
                (peer, same_connection_retry)
            };
            let receipt = json!({"type":"first_host_result", "id":retry["id"], "key":retry["key"], "outcome":"applied", "role":{"type":"machines", "host":true, "hostMoved":null, "machines":[removed]}});
            if replace_connection {
                cx.update(|cx| {
                    super::super::super::machines::test_first_host_result(
                        key,
                        &retired_source,
                        &receipt,
                        cx,
                    )
                });
                assert_eq!(saved(&scratch), vec![far.clone()]);
            }
            let before = cx.update(|cx| get(cx).unwrap().adds());
            recovery_guarded(cx, before);
            current.send(&receipt).unwrap();
            recovery_message(&current, "machines", cx);
            assert_eq!(
                saved(&scratch),
                vec![far.clone()],
                "stale receipt replaced newer list before refresh"
            );
            cx.update(|cx| rename_machine(&far.fingerprint, "edited", cx))
                .unwrap();
            let put = recovery_message(&current, "put_machines", cx);
            let mut edited = far;
            edited.name = "edited".into();
            assert_eq!(put["machines"], json!([edited]));
        }
    }

    #[gpui_kit::test]
    fn windows_first_host_newer_publication_survives_non_host_receipt(cx: &mut TestAppContext) {
        let scratch = Scratch::new("windows-first-host-newer-non-host");
        start(&scratch, cx);
        let key = remote_machines::THIS_MACHINE;
        let hello = json!({"type":"hello", "version":1, "os":"windows", "firstHostRecovery":true});
        let (connection, requests) = recorded();
        cx.update(|cx| {
            super::super::super::serve_machine(
                Saved::this_machine(),
                connection,
                &hello,
                Vec::new(),
                cx,
            )
        });
        save_machines(&scratch, &[]);
        cx.update(|cx| make_host(key, cx)).unwrap();
        let apply = sent(&requests, "first_host_apply").unwrap();
        let (connection, peer) = recovery_peer();
        let host_hello = json!({"type":"hello", "version":1, "os":"windows", "host":true, "firstHostRecovery":true});
        cx.update(|cx| {
            super::super::super::machines::reconnect(key, Some(connection), &host_hello, cx)
        });
        let resolve = recovery_message(&peer, "first_host_resolve", cx);
        assert_eq!(resolve["key"], apply["key"]);
        recovery_message(&peer, "machines", cx);
        let source = cx.update(|cx| super::super::super::machines::test_connection(key, cx));
        let far = Saved::over_ssh(&remote_machines::SshAddress::parse("me@far").unwrap());
        let newer = Saved::over_ssh(&remote_machines::SshAddress::parse("me@newer").unwrap());
        cx.update(|cx| {
            super::super::super::machines::test_route_from(
                key,
                &json!({"type":"machines", "host":true, "hostMoved":null, "machines":[far]}),
                &source,
                cx,
            );
        });
        assert_eq!(saved(&scratch), vec![far.clone()]);
        assert_eq!(host(cx).as_deref(), Some(key));
        cx.update(|cx| {
            super::super::super::machines::test_first_host_result(key, &source, &json!({"type":"first_host_result", "id":resolve["id"], "key":resolve["key"], "outcome":"applied", "role":{"type":"machines", "host":false, "hostMoved":null, "machines":[]}}), cx);
        });
        assert_eq!(
            saved(&scratch),
            vec![far.clone()],
            "stale receipt replaced newer list"
        );
        assert_eq!(
            host(cx).as_deref(),
            Some(key),
            "stale receipt revoked newer host authority"
        );
        cx.update(|cx| {
            super::super::super::machines::test_route_from(
                key,
                &json!({"type":"machines", "host":false, "hostMoved":null, "machines":[]}),
                &source,
                cx,
            );
        });
        assert_eq!(host(cx).as_deref(), Some(key), "queued list revoked host");
        let confirmation = recovery_message(&peer, "first_host_resolve", cx);
        assert_eq!(confirmation["key"], resolve["key"]);
        assert_ne!(confirmation["id"], resolve["id"]);
        cx.update(|cx| rename_machine(&far.fingerprint, "Far edited", cx))
            .unwrap();
        assert_no_recovery_requests(&source, &peer, cx);
        cx.update(|cx| {
            super::super::super::machines::test_first_host_result(key, &source, &json!({"type":"first_host_result", "id":resolve["id"], "key":resolve["key"], "outcome":"applied", "role":{"type":"machines", "host":false, "hostMoved":null, "machines":[]}}), cx);
        });
        assert_eq!(host(cx).as_deref(), Some(key));
        assert_no_recovery_requests(&source, &peer, cx);
        cx.update(|cx| {
            super::super::super::machines::test_first_host_result(key, &source, &json!({"type":"first_host_result", "id":confirmation["id"], "key":confirmation["key"], "outcome":"applied", "role":{"type":"machines", "host":true, "hostMoved":null, "machines":[far, newer]}}), cx);
        });
        let mut edited = far.clone();
        edited.name = "Far edited".into();
        assert_eq!(saved(&scratch), vec![edited.clone()]);
        assert_no_recovery_requests(&source, &peer, cx);
        cx.update(super::super::super::machines::retry_first_host);
        let retry = recovery_message(&peer, "first_host_resolve", cx);
        assert_ne!(retry["id"], confirmation["id"]);
        cx.update(|cx| {
            super::super::super::machines::test_first_host_result(key, &source, &json!({"type":"first_host_result", "id":retry["id"], "key":retry["key"], "outcome":"applied", "role":{"type":"machines", "host":true, "hostMoved":null, "machines":[far, newer]}}), cx);
        });
        assert_eq!(
            saved(&scratch),
            vec![edited.clone(), newer.clone()],
            "subsequent host publication was not accepted"
        );
        let put = recovery_message(&peer, "put_machines", cx);
        assert_eq!(put["machines"], json!([edited, newer]));
        assert_no_recovery_requests(&source, &peer, cx);
        assert_eq!(host(cx).as_deref(), Some(key));
        // Confirmation first, then a newer ordinary publication.
        let latest = Saved::over_ssh(&remote_machines::SshAddress::parse("me@latest").unwrap());
        cx.update(|cx| {
            super::super::super::machines::test_route_from(key, &json!({"type":"machines", "host":true, "hostMoved":null, "machines":[edited, newer, latest]}), &source, cx);
        });
        assert_eq!(saved(&scratch), vec![edited, newer, latest]);
        assert_no_recovery_requests(&source, &peer, cx);
    }

    #[gpui_kit::test]
    fn windows_first_host_conflict_host_publication_during_confirmation_stays_guarded(
        cx: &mut TestAppContext,
    ) {
        let scratch = Scratch::new("windows-confirmation-racing-publication");
        start(&scratch, cx);
        let key = remote_machines::THIS_MACHINE;
        let hello = json!({"type":"hello", "version":1, "os":"windows", "firstHostRecovery":true});
        let (connection, requests) = recorded();
        cx.update(|cx| {
            super::super::super::serve_machine(
                Saved::this_machine(),
                connection,
                &hello,
                Vec::new(),
                cx,
            )
        });
        save_machines(&scratch, &[]);
        cx.update(|cx| make_host(key, cx)).unwrap();
        sent(&requests, "first_host_apply").unwrap();
        let (connection, peer) = recovery_peer();
        let host_hello = json!({"type":"hello", "version":1, "os":"windows", "host":true, "firstHostRecovery":true});
        cx.update(|cx| {
            super::super::super::machines::reconnect(key, Some(connection), &host_hello, cx)
        });
        let resolve = recovery_message(&peer, "first_host_resolve", cx);
        recovery_message(&peer, "machines", cx);
        let source = cx.update(|cx| super::super::super::machines::test_connection(key, cx));
        let far = Saved::over_ssh(&remote_machines::SshAddress::parse("me@far").unwrap());
        let newer = Saved::over_ssh(&remote_machines::SshAddress::parse("me@newer").unwrap());
        cx.update(|cx| {
            super::super::super::machines::test_route_from(key, &json!({"type":"machines", "host":true, "hostMoved":null, "machines":[far]}), &source, cx);
            super::super::super::machines::test_first_host_result(key, &source, &json!({"type":"first_host_result", "id":resolve["id"], "key":resolve["key"], "outcome":"applied", "role":{"type":"machines", "host":false, "hostMoved":null, "machines":[]}}), cx);
        });
        let confirmation = recovery_message(&peer, "first_host_resolve", cx);
        cx.update(|cx| {
            super::super::super::machines::test_route_from(key, &json!({"type":"machines", "host":true, "hostMoved":null, "machines":[far, newer]}), &source, cx);
            super::super::super::machines::test_first_host_result(key, &source, &json!({"type":"first_host_result", "id":confirmation["id"], "key":confirmation["key"], "outcome":"applied", "role":{"type":"machines", "host":true, "hostMoved":null, "machines":[far]}}), cx);
        });
        assert_eq!(host(cx).as_deref(), Some(key));
        assert!(cx.update(|cx| make_host(key, cx)).is_err());
        cx.update(|cx| rename_machine(&far.fingerprint, "edited", cx))
            .unwrap();
        assert_no_recovery_requests(&source, &peer, cx);
        let stale = json!({"type":"first_host_result", "id":confirmation["id"], "key":confirmation["key"], "outcome":"applied", "role":{"type":"machines", "host":true, "hostMoved":null, "machines":[far]}});
        cx.update(|cx| {
            super::super::super::machines::test_first_host_result(key, &source, &stale, cx)
        });
        assert_no_recovery_requests(&source, &peer, cx);
        cx.update(super::super::super::machines::retry_first_host);
        let retry = recovery_message(&peer, "first_host_resolve", cx);
        assert_eq!(retry["key"], confirmation["key"]);
        assert_ne!(retry["id"], confirmation["id"]);
        cx.update(|cx| {
            super::super::super::machines::test_first_host_result(key, &source, &stale, cx);
            super::super::super::machines::test_first_host_result(key, &source, &json!({"type":"first_host_result", "id":retry["id"], "key":retry["key"], "outcome":"applied", "role":{"type":"machines", "host":true, "hostMoved":null, "machines":[far, newer]}}), cx);
        });
        let mut edited = far;
        edited.name = "edited".into();
        assert_eq!(saved(&scratch), vec![edited.clone(), newer.clone()]);
        assert_eq!(
            recovery_message(&peer, "put_machines", cx)["machines"],
            json!([edited, newer])
        );
        assert_no_recovery_requests(&source, &peer, cx);
    }

    #[gpui_kit::test]
    fn windows_first_host_nonhost_publication_during_confirmation_guards_demotion(
        cx: &mut TestAppContext,
    ) {
        let scratch = Scratch::new("windows-confirmation-racing-demotion");
        start(&scratch, cx);
        let key = remote_machines::THIS_MACHINE;
        let hello = json!({"type":"hello", "version":1, "os":"windows", "firstHostRecovery":true});
        let (connection, requests) = recorded();
        cx.update(|cx| {
            super::super::super::serve_machine(
                Saved::this_machine(),
                connection,
                &hello,
                Vec::new(),
                cx,
            )
        });
        save_machines(&scratch, &[]);
        cx.update(|cx| make_host(key, cx)).unwrap();
        sent(&requests, "first_host_apply").unwrap();
        let (connection, peer) = recovery_peer();
        let host_hello = json!({"type":"hello", "version":1, "os":"windows", "host":true, "firstHostRecovery":true});
        cx.update(|cx| {
            super::super::super::machines::reconnect(key, Some(connection), &host_hello, cx)
        });
        let resolve = recovery_message(&peer, "first_host_resolve", cx);
        recovery_message(&peer, "machines", cx);
        let source = cx.update(|cx| super::super::super::machines::test_connection(key, cx));
        let far = Saved::over_ssh(&remote_machines::SshAddress::parse("me@far").unwrap());
        cx.update(|cx| {
            super::super::super::machines::test_route_from(key, &json!({"type":"machines", "host":true, "hostMoved":null, "machines":[far]}), &source, cx);
            super::super::super::machines::test_first_host_result(key, &source, &json!({"type":"first_host_result", "id":resolve["id"], "key":resolve["key"], "outcome":"applied", "role":{"type":"machines", "host":false, "hostMoved":null, "machines":[]}}), cx);
        });
        let confirmation = recovery_message(&peer, "first_host_resolve", cx);
        let stale = json!({"type":"first_host_result", "id":confirmation["id"], "key":confirmation["key"], "outcome":"applied", "role":{"type":"machines", "host":true, "hostMoved":null, "machines":[far]}});
        cx.update(|cx| {
            super::super::super::machines::test_route_from(
                key,
                &json!({"type":"machines", "host":false, "hostMoved":null, "machines":[]}),
                &source,
                cx,
            );
            super::super::super::machines::test_first_host_result(key, &source, &stale, cx);
        });
        cx.update(|cx| rename_machine(&far.fingerprint, "edited", cx))
            .unwrap();
        let mut edited = far.clone();
        edited.name = "edited".into();
        assert_eq!(saved(&scratch), vec![edited.clone()]);
        assert_eq!(host(cx).as_deref(), Some(key));
        assert_eq!(
            std::fs::read_to_string(scratch.0.join("remote/machines-host")).unwrap(),
            key
        );
        assert_no_recovery_requests(&source, &peer, cx);
        cx.update(super::super::super::machines::retry_first_host);
        let retry = recovery_message(&peer, "first_host_resolve", cx);
        assert_ne!(retry["id"], confirmation["id"]);
        cx.update(|cx| {
            super::super::super::machines::test_first_host_result(key, &source, &stale, cx);
            super::super::super::machines::test_first_host_result(key, &source, &json!({"type":"first_host_result", "id":retry["id"], "key":retry["key"], "outcome":"applied", "role":{"type":"machines", "host":false, "hostMoved":null, "machines":[]}}), cx);
        });
        assert_eq!(host(cx), None);
        assert!(!scratch.0.join("remote/machines-host").exists());
        assert!(!scratch.0.join("remote/machines-shared.json").exists());
        assert_eq!(saved(&scratch), vec![edited]);
        assert_no_recovery_requests(&source, &peer, cx);
    }

    #[gpui_kit::test]
    fn windows_first_host_confirmation_stop_reconnect_rejects_obsolete_source(
        cx: &mut TestAppContext,
    ) {
        let scratch = Scratch::new("windows-confirmation-stop-reconnect");
        start(&scratch, cx);
        let key = remote_machines::THIS_MACHINE;
        let hello = json!({"type":"hello", "version":1, "os":"windows", "firstHostRecovery":true});
        let (connection, requests) = recorded();
        cx.update(|cx| {
            super::super::super::serve_machine(
                Saved::this_machine(),
                connection,
                &hello,
                Vec::new(),
                cx,
            )
        });
        save_machines(&scratch, &[]);
        cx.update(|cx| make_host(key, cx)).unwrap();
        sent(&requests, "first_host_apply").unwrap();
        let (connection, peer) = recovery_peer();
        let host_hello = json!({"type":"hello", "version":1, "os":"windows", "host":true, "firstHostRecovery":true});
        cx.update(|cx| {
            super::super::super::machines::reconnect(key, Some(connection), &host_hello, cx)
        });
        let resolve = recovery_message(&peer, "first_host_resolve", cx);
        recovery_message(&peer, "machines", cx);
        let old = cx.update(|cx| super::super::super::machines::test_connection(key, cx));
        let far = Saved::over_ssh(&remote_machines::SshAddress::parse("me@far").unwrap());
        cx.update(|cx| {
            super::super::super::machines::test_route_from(key, &json!({"type":"machines", "host":true, "hostMoved":null, "machines":[far]}), &old, cx);
            super::super::super::machines::test_first_host_result(key, &old, &json!({"type":"first_host_result", "id":resolve["id"], "key":resolve["key"], "outcome":"applied", "role":{"type":"machines", "host":false, "hostMoved":null, "machines":[]}}), cx);
        });
        let confirmation = recovery_message(&peer, "first_host_resolve", cx);
        cx.update(super::super::super::machines::stop_waiting_first_host);
        recovery_message(&peer, "machines", cx);
        cx.update(|cx| rename_machine(&far.fingerprint, "edited", cx))
            .unwrap();
        assert_no_recovery_requests(&old, &peer, cx);
        let (connection, current) = recovery_peer();
        cx.update(|cx| {
            super::super::super::machines::reconnect(key, Some(connection), &host_hello, cx)
        });
        let fresh = recovery_message(&current, "first_host_resolve", cx);
        recovery_message(&current, "machines", cx);
        let source = cx.update(|cx| super::super::super::machines::test_connection(key, cx));
        for id in [&confirmation["id"], &fresh["id"]] {
            cx.update(|cx| super::super::super::machines::test_route_from(key, &json!({"type":"first_host_result", "id":id, "key":fresh["key"], "outcome":"applied", "role":{"type":"machines", "host":false, "hostMoved":null, "machines":[]}}), &old, cx));
        }
        let mut edited = far.clone();
        edited.name = "edited".into();
        assert_eq!(saved(&scratch), vec![edited.clone()]);
        assert_eq!(host(cx).as_deref(), Some(key));
        assert!(cx.update(|cx| make_host(key, cx)).is_err());
        assert_no_recovery_requests(&source, &current, cx);
        cx.update(|cx| super::super::super::machines::test_first_host_result(key, &source, &json!({"type":"first_host_result", "id":fresh["id"], "key":fresh["key"], "outcome":"applied", "role":{"type":"machines", "host":true, "hostMoved":null, "machines":[far]}}), cx));
        assert_eq!(saved(&scratch), vec![edited.clone()]);
        assert_eq!(
            recovery_message(&current, "put_machines", cx)["machines"],
            json!([edited])
        );
        assert_no_recovery_requests(&source, &current, cx);
    }

    #[gpui_kit::test]
    fn windows_first_host_conflict_confirmed_host_failed_save_retries_on_edit(
        cx: &mut TestAppContext,
    ) {
        let scratch = Scratch::new("windows-first-host-conflict-save-retry");
        start(&scratch, cx);
        let key = remote_machines::THIS_MACHINE;
        let hello = json!({"type":"hello", "version":1, "os":"windows", "firstHostRecovery":true});
        let (connection, requests) = recorded();
        cx.update(|cx| {
            super::super::super::serve_machine(
                Saved::this_machine(),
                connection,
                &hello,
                Vec::new(),
                cx,
            )
        });
        save_machines(&scratch, &[]);
        cx.update(|cx| make_host(key, cx)).unwrap();
        let apply = sent(&requests, "first_host_apply").unwrap();
        let (connection, peer) = recovery_peer();
        let host_hello = json!({"type":"hello", "version":1, "os":"windows", "host":true, "firstHostRecovery":true});
        cx.update(|cx| {
            super::super::super::machines::reconnect(key, Some(connection), &host_hello, cx)
        });
        let resolve = recovery_message(&peer, "first_host_resolve", cx);
        assert_eq!(resolve["key"], apply["key"]);
        recovery_message(&peer, "machines", cx);
        let source = cx.update(|cx| super::super::super::machines::test_connection(key, cx));
        let far = Saved::over_ssh(&remote_machines::SshAddress::parse("me@far").unwrap());
        let publication =
            json!({"type":"machines", "host":true, "hostMoved":null, "machines":[far]});
        cx.update(|cx| {
            super::super::super::machines::test_route_from(key, &publication, &source, cx)
        });
        cx.update(|cx| super::super::super::machines::test_first_host_result(key, &source, &json!({"type":"first_host_result", "id":resolve["id"], "key":resolve["key"], "outcome":"applied", "role":{"type":"machines", "host":false, "hostMoved":null, "machines":[]}}), cx));
        let confirmation = recovery_message(&peer, "first_host_resolve", cx);
        assert_eq!(confirmation["key"], resolve["key"]);
        assert_ne!(confirmation["id"], resolve["id"]);
        let blocked = scratch
            .0
            .join("remote")
            .join(format!(".machines-shared.json.{}.tmp", std::process::id()));
        std::fs::create_dir(&blocked).unwrap();
        cx.update(|cx| {
            super::super::super::machines::test_first_host_result(key, &source, &json!({"type":"first_host_result", "id":confirmation["id"], "key":confirmation["key"], "outcome":"applied", "role":publication}), cx)
        });
        assert!(cx.update(|cx| get(cx).unwrap().machines_error().is_some()));
        assert_no_recovery_requests(&source, &peer, cx);
        cx.update(|cx| rename_machine(&far.fingerprint, "edited", cx))
            .unwrap();
        recovery_message(&peer, "machines", cx);
        assert_eq!(host(cx).as_deref(), Some(key));
        std::fs::remove_dir(&blocked).unwrap();
    }

    #[gpui_kit::test]
    fn windows_first_host_applied_non_host_snapshot_settles_attempt(cx: &mut TestAppContext) {
        let scratch = Scratch::new("windows-first-host-applied-non-host");
        start(&scratch, cx);
        let key = remote_machines::THIS_MACHINE;
        let hello = json!({"type":"hello", "version":1, "os":"windows", "firstHostRecovery":true});
        let (connection, requests) = recorded();
        cx.update(|cx| {
            super::super::super::serve_machine(
                Saved::this_machine(),
                connection,
                &hello,
                Vec::new(),
                cx,
            )
        });
        save_machines(&scratch, &[]);
        cx.update(|cx| make_host(key, cx)).unwrap();
        let apply = sent(&requests, "first_host_apply").unwrap();
        let (connection, peer) = recovery_peer();
        let host_hello = json!({"type":"hello", "version":1, "os":"windows", "host":true, "firstHostRecovery":true});
        cx.update(|cx| {
            super::super::super::machines::reconnect(key, Some(connection), &host_hello, cx)
        });
        let resolve = recovery_message(&peer, "first_host_resolve", cx);
        assert_eq!(resolve["key"], apply["key"]);
        assert_eq!(host(cx).as_deref(), Some(key));
        recovery_guarded(cx, cx.update(|cx| get(cx).unwrap().adds()));
        recovery_message(&peer, "machines", cx); // Host hello's initial list request.
        let source = cx.update(|cx| super::super::super::machines::test_connection(key, cx));
        cx.update(|cx| {
            super::super::super::machines::test_route_from(key, &json!({"type":"machines", "host":true, "hostMoved":null, "machines":[]}), &source, cx);
            super::super::super::machines::test_first_host_result(key, &source, &json!({"type":"first_host_result", "id":resolve["id"], "key":resolve["key"], "outcome":"applied", "role":{"type":"machines", "host":false, "hostMoved":null, "machines":[]}}), cx);
        });
        assert_eq!(host(cx).as_deref(), Some(key));
        assert_eq!(add_error(cx), None);
        let confirmation = recovery_message(&peer, "first_host_resolve", cx);
        assert_eq!(confirmation["key"], resolve["key"]);
        assert_ne!(confirmation["id"], resolve["id"]);
        assert_no_recovery_requests(&source, &peer, cx);
        cx.update(|cx| {
            super::super::super::machines::test_first_host_result(key, &source, &json!({"type":"first_host_result", "id":resolve["id"], "key":resolve["key"], "outcome":"applied", "role":{"type":"machines", "host":false, "hostMoved":null, "machines":[]}}), cx);
        });
        assert_eq!(host(cx).as_deref(), Some(key));
        cx.update(|cx| {
            super::super::super::machines::test_first_host_result(key, &source, &json!({"type":"first_host_result", "id":confirmation["id"], "key":confirmation["key"], "outcome":"applied", "role":{"type":"machines", "host":false, "hostMoved":null, "machines":[]}}), cx);
        });
        assert_eq!(host(cx), None);
        cx.update(|cx| make_host(key, cx))
            .expect("confirmed non-host must allow a new attempt");
        let incoming = peer.incoming();
        let deadline = Instant::now() + Duration::from_secs(5);
        let next = loop {
            if let Ok(message) = incoming.try_recv() {
                assert_ne!(message["type"], "machines", "unexpected refresh");
                if message["type"] == "first_host_apply" {
                    break message;
                }
            }
            assert!(
                Instant::now() < deadline,
                "no new promotion after settlement"
            );
            tick(cx);
        };
        assert_ne!(next["key"], apply["key"]);
        assert_eq!(host(cx), None);
        assert!(saved(&scratch).is_empty());
    }

    #[gpui_kit::test]
    fn windows_first_host_unrelated_error_survives_settlement_and_stop(cx: &mut TestAppContext) {
        for stop in [false, true] {
            for identical in [false, true] {
                let scratch = Scratch::new("windows-first-host-unrelated-error");
                start(&scratch, cx);
                let key = remote_machines::THIS_MACHINE;
                let hello =
                    json!({"type":"hello", "version":1, "os":"windows", "firstHostRecovery":true});
                let (connection, requests) = recorded();
                cx.update(|cx| {
                    super::super::super::serve_machine(
                        Saved::this_machine(),
                        connection,
                        &hello,
                        Vec::new(),
                        cx,
                    )
                });
                save_machines(&scratch, &[]);
                cx.update(|cx| make_host(key, cx)).unwrap();
                let apply = sent(&requests, "first_host_apply").unwrap();
                let source =
                    cx.update(|cx| super::super::super::machines::test_connection(key, cx));
                let error = if identical {
                    "Wait for Windows host setup to finish before adding another server."
                } else {
                    "An unrelated error"
                };
                cx.update(|cx| {
                    cx.global_mut::<Remote>().machines.add_error = Some(super::super::super::machines::AddMachineError::Other(error.into()));
                    if stop {
                        super::super::super::machines::stop_waiting_first_host(cx);
                    } else {
                        super::super::super::machines::test_first_host_result(key, &source, &json!({"type":"first_host_result", "id":apply["id"], "key":apply["key"], "outcome":"cancelled"}), cx);
                    }
                });
                assert_eq!(add_error(cx).as_deref(), Some(error));
                if !stop {
                    cx.update(|cx| make_host(key, cx))
                        .expect("cancellation must settle");
                }
            }
        }
    }

    #[gpui_kit::test]
    fn windows_first_host_conflicting_snapshot_stays_guarded(cx: &mut TestAppContext) {
        let scratch = Scratch::new("windows-first-host-conflict");
        start(&scratch, cx);
        let key = remote_machines::THIS_MACHINE;
        let hello = json!({"type":"hello", "version":1, "os":"windows", "firstHostRecovery":true});
        let (connection, requests) = recorded();
        cx.update(|cx| {
            super::super::super::serve_machine(
                Saved::this_machine(),
                connection,
                &hello,
                Vec::new(),
                cx,
            )
        });
        save_machines(&scratch, &[]);
        cx.update(|cx| make_host(key, cx)).unwrap();
        let apply = sent(&requests, "first_host_apply").unwrap();
        let (connection, peer) = recovery_peer();
        cx.update(|cx| super::super::super::machines::reconnect(key, Some(connection), &hello, cx));
        let resolve = recovery_message(&peer, "first_host_resolve", cx);
        assert_eq!(resolve["key"], apply["key"]);
        let (other, _) = server("other", "linux", cx);
        save_machines(&scratch, std::slice::from_ref(&other));
        // The local host can legitimately announce that the role moved elsewhere.
        let host_hello = json!({"type":"hello", "version":1, "os":"windows", "host":true, "firstHostRecovery":true});
        let (connection, peer) = recovery_peer();
        cx.update(|cx| {
            super::super::super::machines::reconnect(key, Some(connection), &host_hello, cx)
        });
        let resolve = recovery_message(&peer, "first_host_resolve", cx);
        recovery_message(&peer, "machines", cx);
        let source = cx.update(|cx| super::super::super::machines::test_connection(key, cx));
        cx.update(|cx| super::super::super::machines::test_route_from(key, &json!({"type":"machines", "host":false, "hostMoved":"ssh://me@other", "machines":[]}), &source, cx));
        assert_eq!(host(cx), Some(other.fingerprint.clone()));
        let before = cx.update(|cx| get(cx).unwrap().adds());
        let source = cx.update(|cx| super::super::super::machines::test_connection(key, cx));
        let result = json!({"type":"first_host_result", "id":resolve["id"], "key":resolve["key"], "outcome":"applied", "role":{"type":"machines", "host":true, "hostMoved":null, "machines":[]}});
        cx.update(|cx| {
            super::super::super::machines::test_first_host_result(key, &source, &result, cx)
        });
        recovery_guarded(cx, before);
        assert!(cx.update(|cx| make_host(key, cx)).is_err());
        assert_eq!(host(cx), Some(other.fingerprint.clone()));
        assert_eq!(saved(&scratch), vec![other]);
        assert_no_recovery_requests(&source, &peer, cx);
    }

    #[gpui_kit::test]
    fn windows_first_host_cancelled_allows_retry(cx: &mut TestAppContext) {
        let scratch = Scratch::new("windows-first-host-cancelled");
        start(&scratch, cx);
        let key = remote_machines::THIS_MACHINE;
        let hello = json!({"type":"hello", "version":1, "os":"windows", "firstHostRecovery":true});
        let (connection, requests) = recorded();
        cx.update(|cx| {
            super::super::super::serve_machine(
                Saved::this_machine(),
                connection,
                &hello,
                Vec::new(),
                cx,
            )
        });
        save_machines(&scratch, &[]);
        cx.update(|cx| make_host(key, cx)).unwrap();
        let apply = sent(&requests, "first_host_apply").unwrap();
        let (connection, peer) = recovery_peer();
        cx.update(|cx| super::super::super::machines::reconnect(key, Some(connection), &hello, cx));
        let resolve = recovery_message(&peer, "first_host_resolve", cx);
        assert_eq!(resolve["key"], apply["key"]);
        recovery_guarded(cx, cx.update(|cx| get(cx).unwrap().adds()));
        let source = cx.update(|cx| super::super::super::machines::test_connection(key, cx));
        cx.update(|cx| super::super::super::machines::test_first_host_result(key, &source, &json!({"type":"first_host_result", "id":resolve["id"], "key":resolve["key"], "outcome":"cancelled"}), cx));
        assert_eq!(add_error(cx), None, "settlement must clear the wait notice");
        cx.update(|cx| make_host(key, cx))
            .expect("cancellation must allow retry");
        let incoming = peer.incoming();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(message) = incoming.try_recv() {
                assert_ne!(message["type"], "machines", "cancelled attempt refreshed");
                if message["type"] == "first_host_apply" {
                    break;
                }
            }
            assert!(
                Instant::now() < deadline,
                "no new promotion after cancellation"
            );
            tick(cx);
        }
        assert!(saved(&scratch).is_empty());
    }

    #[gpui_kit::test]
    fn windows_first_host_unsupported_server_never_sends_apply(cx: &mut TestAppContext) {
        let scratch = Scratch::new("windows-first-host-unsupported");
        start(&scratch, cx);
        let (connection, requests) = recorded();
        let hello =
            json!({"type": "hello", "version": 1, "os": "windows", "firstHostRecovery": false});
        cx.update(|cx| {
            super::super::super::serve_machine(
                Saved::this_machine(),
                connection,
                &hello,
                Vec::new(),
                cx,
            )
        });
        save_machines(&scratch, &[]);
        assert!(
            cx.update(|cx| make_host(remote_machines::THIS_MACHINE, cx))
                .is_err()
        );
        assert_eq!(sent(&requests, "first_host_apply"), None);
        assert!(saved(&scratch).is_empty());
    }

    /// The app seam cannot schedule the old server request against hello:
    /// route has no connection identity. Model the unordered hello, then the
    /// observed host role, without treating that hello as a final refusal.
    #[gpui_kit::test]
    fn windows_first_host_recovery_reconnect_before_old_request_executes(cx: &mut TestAppContext) {
        let scratch = Scratch::new("windows-recovery-race");
        start(&scratch, cx);
        let key = remote_machines::THIS_MACHINE;
        let hello =
            json!({"type": "hello", "version": 1, "os": "windows", "firstHostRecovery": true});
        let (connection, requests) = recorded();
        cx.update(|cx| {
            super::super::super::serve_machine(
                Saved::this_machine(),
                connection,
                &hello,
                Vec::new(),
                cx,
            )
        });
        save_machines(&scratch, &[]);
        cx.update(|cx| make_host(key, cx)).unwrap();
        sent(&requests, "first_host_apply").expect("old request");
        let (connection, again) = recorded();
        cx.update(|cx| super::super::super::machines::reconnect(key, Some(connection), &hello, cx));
        assert!(cx.update(|cx| make_host(key, cx)).is_err());
        assert_eq!(sent(&again, "first_host_apply"), None);
        let (connection, last) = recorded();
        let host_hello = json!({"type": "hello", "version": 1, "os": "windows", "host": true, "firstHostRecovery": true});
        cx.update(|cx| {
            super::super::super::machines::reconnect(key, Some(connection), &host_hello, cx)
        });
        assert_eq!(host(cx).as_deref(), Some(key));
        assert_eq!(sent(&last, "first_host_apply"), None);
        assert!(saved(&scratch).is_empty());
    }

    #[gpui_kit::test]
    fn a_windows_machine_is_not_offered_as_host(cx: &mut TestAppContext) {
        let scratch = Scratch::new("machines-windows-host");
        start(&scratch, cx);
        let (pc, from_pc) = server("pc", "windows", cx);
        save_machines(&scratch, std::slice::from_ref(&pc));
        cx.update(|cx| {
            assert_eq!(
                get(cx).unwrap().machines()[0].host_offer(),
                remote_machines::HostOffer::Windows
            )
        });
        assert!(cx.update(|cx| make_host(&pc.fingerprint, cx)).is_err());
        assert_eq!(sent(&from_pc, "make_host"), None);
        assert_eq!(host(cx), None);
    }
}

/// Where a remote tab's Git runs: on its machine, in its session's folder
/// there, only when that machine's server says it runs exec and listed the
/// folder; an older server keeps the tab conversation-only.
#[cfg(unix)]
#[gpui_kit::test]
fn a_remote_tabs_git_runs_on_its_machine_only_when_its_server_runs_exec(cx: &mut TestAppContext) {
    use super::super::{SessionRef, serve_machine, session_folder};
    use pi_rpc::remote::relay::SessionInfo;

    let scratch = Scratch::new("machines-exec");
    start(&scratch, cx);
    let mut app = SessionInfo::named("s1", "app");
    app.cwd = Some("/home/me/app".into());
    let unlisted = SessionInfo::named("s2", "new");
    let served = |host: &str, hello: serde_json::Value, cx: &mut TestAppContext| {
        let address = remote_machines::SshAddress::parse(&format!("me@{host}")).unwrap();
        let saved = Saved::over_ssh(&address);
        let (ours, _theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let connection = Connection::plain(pi_rpc::remote::Stream::Unix(ours), "here".into());
        let sessions = vec![app.clone(), unlisted.clone()];
        let kept = saved.clone();
        cx.update(|cx| serve_machine(kept, connection.unwrap(), &hello, sessions, cx));
        saved
    };
    let new = served(
        "new",
        json!({"type": "hello", "version": 1, "exec": true}),
        cx,
    );
    let old = served("old", json!({"type": "hello", "version": 1}), cx);
    let at = |saved: &Saved, session: &str| SessionRef {
        machine: saved.fingerprint.clone(),
        machine_name: saved.name.clone(),
        session: session.into(),
        title: session.into(),
    };
    cx.update(|cx| {
        let there = session_folder(&at(&new, "s1"), cx).expect("its machine runs it");
        assert_eq!(there.path(), std::path::Path::new("/home/me/app"));
        let machine = there.machine().unwrap();
        assert_eq!(machine.fingerprint(), new.fingerprint);
        assert_eq!(machine.name(), new.name);
        assert_eq!(
            session_folder(&at(&new, "s2"), cx),
            None,
            "no folder listed"
        );
        assert_eq!(
            session_folder(&at(&old, "s1"), cx),
            None,
            "a server without exec"
        );
    });
}

/// A remote tab's git after its machine reconnects goes over the new
/// connection and gets its answer; when that connection drops too, a git
/// still waiting fails at once saying so, never waiting out its time.
#[cfg(unix)]
#[gpui_kit::test]
fn a_remote_tabs_git_after_a_reconnect_is_answered_and_fails_at_once_when_it_drops(
    cx: &mut TestAppContext,
) {
    use super::super::machines::reconnect;
    use super::super::{SessionRef, serve_machine, session_folder};
    use pi_rpc::remote::Stream;
    use pi_rpc::remote::relay::{self as wire, ExecOutput, SessionInfo};
    use std::os::unix::net::UnixStream;

    let scratch = Scratch::new("machines-exec-reconnect");
    start(&scratch, cx);
    let saved = Saved::over_ssh(&remote_machines::SshAddress::parse("me@studio").unwrap());
    let mut app = SessionInfo::named("s1", "app");
    app.cwd = Some("/home/me/app".into());
    let hello = json!({"type": "hello", "version": 1, "exec": true});
    let (ours, _theirs) = UnixStream::pair().unwrap();
    let first = Connection::plain(Stream::Unix(ours), "here".into()).unwrap();
    cx.update(|cx| serve_machine(saved.clone(), first, &hello, vec![app], cx));

    // Its connection drops, and it is back over another one.
    let (ours, theirs) = UnixStream::pair().unwrap();
    let again = Connection::plain(Stream::Unix(ours), "studio".into()).unwrap();
    let far = Connection::plain(Stream::Unix(theirs), "app".into()).unwrap();
    cx.update(|cx| reconnect(&saved.fingerprint, Some(again), &hello, cx));
    let at = SessionRef {
        machine: saved.fingerprint.clone(),
        machine_name: saved.name.clone(),
        session: "s1".into(),
        title: "app".into(),
    };
    let there = cx
        .update(|cx| session_folder(&at, cx))
        .expect("its machine runs git");
    let git = |there: &crate::features::backend::Folder| {
        let there = there.clone();
        std::thread::spawn(move || crate::features::git::run(&there, &["status"]))
    };
    let incoming = far.incoming();
    let exec_sent = || {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(message) = incoming.try_recv()
                && message["type"] == "exec"
            {
                return message["id"].as_str().unwrap().to_string();
            }
            assert!(Instant::now() < deadline, "no exec reached the machine");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let ended = |running: std::thread::JoinHandle<Result<String, String>>,
                 cx: &mut TestAppContext| {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !running.is_finished() {
            assert!(Instant::now() < deadline, "git got no answer in 5 s");
            tick(cx);
        }
        running.join().unwrap()
    };

    let running = git(&there);
    let id = exec_sent();
    let clean = ExecOutput {
        code: Some(0),
        stdout: "clean\n".into(),
        stderr: String::new(),
        truncated: false,
    };
    far.send(&wire::exec_result(&id, &clean)).unwrap();
    assert_eq!(ended(running, cx), Ok("clean\n".to_string()));

    // The exec reached the machine; then this connection drops too.
    let running = git(&there);
    exec_sent();
    drop(incoming);
    drop(far);
    assert_eq!(
        ended(running, cx),
        Err(format!(
            "{}: the connection to the machine was lost",
            saved.name
        ))
    );
}
