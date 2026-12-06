//! Machines this computer reaches: added from a pairing link, saved, kept
//! connected, renamed and removed. The other machine is a host in this test
//! process, over 127.0.0.1.

use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use gentle_core::remote_machines::{self, Machine as Saved};
use gpui_kit::TestAppContext;
use pi_rpc::remote::{CODE_LIFETIME, Connection, Host, Identity, Listener, PairingLink};
use serde_json::json;

use super::super::{
    MachineState, Remote, add_machine, add_server, get, new_pairing, remove_machine,
    rename_machine, set,
};
use super::{Scratch, free_port, on, shown_link};

/// Another machine hosting, with its own identity and devices.
struct Other {
    host: Arc<Host>,
    port: u16,
    listener: Option<Listener>,
}

impl Other {
    fn new(scratch: &Scratch, name: &str) -> Self {
        let host = Host::open(&scratch.0.join(name)).unwrap();
        let port = free_port();
        let mut other = Self {
            host,
            port,
            listener: None,
        };
        other.listen();
        other
    }

    fn listen(&mut self) {
        let address = (Ipv4Addr::LOCALHOST, self.port).into();
        self.listener = Some(self.host.listen(address).unwrap());
    }

    /// Stop hosting: the listener goes, and connections it had not handed
    /// over with it.
    fn stop(&mut self) {
        self.listener = None;
    }

    fn link_issued(&self, issued: SystemTime) -> String {
        self.host
            .pairing_link("127.0.0.1", self.port, issued)
            .unwrap()
            .to_string()
    }

    fn link(&self) -> String {
        self.link_issued(SystemTime::now())
    }

    /// The next connection this machine admits.
    fn admitted(&self, cx: &mut TestAppContext) -> Connection {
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

#[gpui_kit::test]
fn a_bad_link_is_refused_in_plain_words_and_nothing_is_saved(cx: &mut TestAppContext) {
    let scratch = Scratch::new("machines-bad-link");
    start(&scratch, cx);
    cx.update(|cx| add_machine("https://example.com/pair?code=x", "laptop", cx));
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

    // The same server, its default port spelled out this time.
    cx.update(|cx| add_server("tailscale://build-box:47471", cx));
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

#[gpui_kit::test]
fn this_apps_own_host_can_be_added_as_a_machine(cx: &mut TestAppContext) {
    let scratch = Scratch::new("machines-self");
    start(&scratch, cx);
    cx.update(|cx| set(on(free_port()), cx));
    cx.update(new_pairing);
    let link = shown_link(cx);
    assert_eq!(add(&link, cx), None);
    connected(cx);
    wait_for(cx, "the host's own connection", |remote| {
        remote.connections() == 1
    });
}
