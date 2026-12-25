//! The switch that links two machines' agents, against servers that answer
//! as `gentle-shell-server` does.

use std::cell::RefCell;
use std::net::{IpAddr, Ipv4Addr};
use std::time::{Duration, Instant};

use gentle_core::intercom::{Failure, Link, Side};
use gentle_core::remote_machines::{Machine as Saved, SshAddress, THIS_MACHINE};
use gpui_kit::TestAppContext;
use pi_rpc::remote::intercom::{self as wire, Ask, LinkState, State};
use pi_rpc::remote::{Connection, Stream};
use serde_json::{Value, json};

use super::Scratch;
use crate::features::remote::{
    Again, AgentsRow, Trouble, Why, Work, agents_row, own_agents, reconnect, remove_machine,
    serve_machine, try_again, turn_agents_off, turn_agents_on,
};

/// One machine's server: its half, what it was asked and what it refuses.
struct Server {
    key: String,
    connection: Connection,
    state: State,
    asked: Vec<String>,
    /// The step it fails, and with which code.
    fails: Option<(&'static str, &'static str)>,
    /// The step it never answers.
    mute: Option<&'static str>,
}

const SECRET: &str = "gss_topsecret";

fn pair() -> (Connection, Connection) {
    let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let far = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (near, _) = listener.accept().unwrap();
    let plain = |socket, name: &str| Connection::plain(Stream::Tcp(socket), name.into()).unwrap();
    (plain(near, "server"), plain(far, "app"))
}

fn hello() -> Value {
    json!({"type": "hello", "version": 1, "exec": true, "intercom": true})
}

impl Server {
    fn new(saved: Saved, address: &str, cx: &mut TestAppContext) -> Self {
        let key = saved.fingerprint.clone();
        let (placeholder, _) = pair();
        cx.update(|cx| serve_machine(saved, placeholder, &hello(), Vec::new(), cx));
        let mut server = Self {
            key,
            connection: pair().0,
            state: State {
                address: Some(address.parse().unwrap()),
                port: 47473,
                name: address.replace('.', "-"),
                tailnet: Some("tail1.ts.net".into()),
                receives: true,
                ..State::default()
            },
            asked: Vec::new(),
            fails: None,
            mute: None,
        };
        server.connect(&hello(), cx);
        server
    }

    fn connect(&mut self, hello: &Value, cx: &mut TestAppContext) {
        let (near, far) = pair();
        self.connection = far;
        cx.update(|cx| reconnect(&self.key, Some(near), hello, cx));
    }

    fn leave(&self, cx: &mut TestAppContext) {
        cx.update(|cx| reconnect(&self.key, None, &hello(), cx));
    }

    fn set(&mut self, address: IpAddr, state: Option<LinkState>) {
        self.state.links.retain(|link| link.address != address);
        let link = state.map(|state| wire::Link { address, state });
        self.state.links.extend(link);
    }

    /// Answer what arrived.
    fn answer(&mut self) {
        let incoming = self.connection.incoming();
        while let Ok(message) = incoming.try_recv() {
            if message["type"] != "intercom" {
                continue;
            }
            let id = message["id"].as_str().unwrap();
            let step = message["do"].as_str().unwrap().to_string();
            self.asked.push(step.clone());
            if self.mute == Some(step.as_str()) {
                continue;
            }
            if let Some((_, code)) = self.fails.filter(|(fails, _)| *fails == step) {
                self.connection
                    .send(&wire::failed(id, code, "why"))
                    .unwrap();
                continue;
            }
            let mut told = json!({});
            match Ask::parse(&message).unwrap() {
                Ask::State | Ask::Start => {}
                Ask::Invite { address, .. } => {
                    self.set(address, Some(LinkState::Unfinished));
                    told = json!({"token": SECRET, "fingerprint": "abc"});
                }
                Ask::Accept { address, token, .. } => {
                    assert_eq!(token.reveal(), SECRET);
                    self.set(address, Some(LinkState::Unfinished));
                }
                Ask::Finish { address } => self.set(address, Some(LinkState::On)),
                Ask::Stop { address } => self.set(address, None),
            }
            let mut answer = self.state.message();
            answer["id"] = json!(id);
            if told["token"].is_string() {
                answer["token"] = told["token"].clone();
                answer["fingerprint"] = told["fingerprint"].clone();
            }
            self.connection.send(&answer).unwrap();
        }
    }

    fn say(&self) {
        self.connection.send(&self.state.message()).unwrap();
    }
}

/// This computer and another machine, both with their servers.
struct Two {
    scratch: Scratch,
    here: RefCell<Server>,
    there: RefCell<Server>,
    key: String,
}

fn studio() -> Saved {
    Saved::over_ssh(&SshAddress::parse("me@studio").unwrap())
}

impl Two {
    fn new(test: &str, cx: &mut TestAppContext) -> Self {
        cx.executor().allow_parking();
        let scratch = Scratch::new(&format!("agents-{test}"));
        scratch.start(cx);
        let here = Server::new(Saved::this_machine(), "100.64.0.1", cx);
        let there = Server::new(studio(), "100.64.0.2", cx);
        let key = there.key.clone();
        Self {
            scratch,
            here: RefCell::new(here),
            there: RefCell::new(there),
            key,
        }
    }

    fn until(
        &self,
        what: &str,
        cx: &mut TestAppContext,
        holds: impl Fn(&mut TestAppContext) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            cx.run_until_parked();
            self.here.borrow_mut().answer();
            self.there.borrow_mut().answer();
            if holds(cx) {
                return;
            }
            assert!(Instant::now() < deadline, "{what}: {:?}", self.row(cx));
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn row(&self, cx: &mut TestAppContext) -> Option<AgentsRow> {
        cx.update(|cx| agents_row(&self.key, cx))
    }

    /// The link once nothing is under way, both servers saying it.
    fn settles(&self, wanted: Link, cx: &mut TestAppContext) {
        self.until("settles", cx, |cx| {
            matches!(self.row(cx), Some(AgentsRow::Known { link, now: true, work: None, .. })
                if link == wanted)
        });
    }

    fn turn_on(&self, cx: &mut TestAppContext) {
        self.settles(Link::Off, cx);
        cx.update(|cx| turn_agents_on(&self.key, cx));
    }

    fn trouble(&self, cx: &mut TestAppContext) -> Option<Trouble> {
        match self.row(cx) {
            Some(AgentsRow::Known { trouble, .. }) => trouble,
            _ => None,
        }
    }
}

#[gpui::test]
fn both_servers_are_asked_in_order_and_neither_keeps_the_credential(cx: &mut TestAppContext) {
    let two = Two::new("on", cx);
    two.settles(Link::Off, cx);
    assert!(matches!(
        two.row(cx),
        Some(AgentsRow::Known {
            first: true,
            open: true,
            ..
        })
    ));
    for server in [&two.here, &two.there] {
        assert_eq!(
            server.borrow().asked,
            ["state"],
            "looking asks nothing more"
        );
        server.borrow_mut().asked.clear();
    }
    cx.update(|cx| turn_agents_on(&two.key, cx));
    assert!(matches!(
        two.row(cx),
        Some(AgentsRow::Known {
            work: Some(Work::Preparing(Side::Here)),
            open: false,
            ..
        })
    ));
    two.settles(Link::On, cx);
    assert_eq!(
        two.here.borrow().asked,
        ["start", "accept", "invite", "finish"]
    );
    assert_eq!(
        two.there.borrow().asked,
        ["start", "invite", "accept", "finish"]
    );
    let kept = std::fs::read_dir(two.scratch.0.join("remote")).unwrap();
    for file in kept
        .map(|file| file.unwrap().path())
        .filter(|path| path.is_file())
    {
        let kept = std::fs::read(&file).unwrap();
        assert!(
            !String::from_utf8_lossy(&kept).contains("topsecret"),
            "{file:?}"
        );
    }
    // Off in both, and it isn't the first time any more.
    cx.update(|cx| turn_agents_off(&two.key, cx));
    two.settles(Link::Off, cx);
    assert!(matches!(
        two.row(cx),
        Some(AgentsRow::Known { first: false, .. })
    ));
}

#[gpui::test]
fn a_step_that_fails_leaves_both_off_and_says_where(cx: &mut TestAppContext) {
    let two = Two::new("fails", cx);
    // Nothing gets to the other machine: the one to look at is that one.
    two.here.borrow_mut().fails = Some(("accept", "firewall"));
    two.turn_on(cx);
    two.until("fails", cx, |cx| two.trouble(cx).is_some());
    assert_eq!(
        two.trouble(cx),
        Some(Trouble {
            on: Side::There,
            why: Why::Failed(Failure::Firewall),
            again: Again::TurnOn
        })
    );
    two.settles(Link::Off, cx);
    for server in [&two.here, &two.there] {
        assert_eq!(server.borrow().asked.last().unwrap(), "stop");
        assert!(server.borrow().state.links.is_empty());
    }
    two.here.borrow_mut().fails = None;
    cx.update(|cx| try_again(&two.key, Again::TurnOn, cx));
    two.settles(Link::On, cx);
    assert_eq!(two.trouble(cx), None);
}

#[gpui::test]
fn what_one_side_started_stops_when_the_other_cannot(cx: &mut TestAppContext) {
    let two = Two::new("no-tailnet", cx);
    two.there.borrow_mut().state.address = None;
    two.there.borrow_mut().fails = Some(("start", "no_tailnet"));
    two.turn_on(cx);
    two.until("fails", cx, |cx| two.trouble(cx).is_some());
    let trouble = two.trouble(cx).unwrap();
    assert_eq!(
        (trouble.on, trouble.why),
        (Side::There, Why::Failed(Failure::NoTailnet))
    );
    assert_eq!(two.here.borrow().asked, ["state", "start", "stop"]);
}

#[gpui::test]
fn machines_on_two_tailnets_are_not_linked(cx: &mut TestAppContext) {
    let two = Two::new("tailnets", cx);
    two.there.borrow_mut().state.tailnet = Some("other.ts.net".into());
    two.turn_on(cx);
    two.until("fails", cx, |cx| two.trouble(cx).is_some());
    assert_eq!(two.trouble(cx).unwrap().why, Why::OtherTailnet);
    assert!(!two.there.borrow().asked.contains(&"invite".to_string()));
}

#[gpui::test]
fn windows_is_linked_to_write_and_not_to_be_written_to(cx: &mut TestAppContext) {
    let two = Two::new("windows", cx);
    two.there.borrow_mut().state.receives = false;
    two.turn_on(cx);
    two.settles(Link::On, cx);
    assert_eq!(
        two.here.borrow().asked,
        ["state", "start", "invite", "finish"]
    );
    assert_eq!(
        two.there.borrow().asked,
        ["state", "start", "accept", "finish"]
    );
}

#[gpui::test]
fn off_while_the_other_is_away_closes_this_side_and_the_other_once_back(cx: &mut TestAppContext) {
    let two = Two::new("away", cx);
    two.turn_on(cx);
    two.settles(Link::On, cx);
    two.there.borrow().leave(cx);
    // As last known, and still to be turned off.
    assert!(matches!(
        two.row(cx),
        Some(AgentsRow::Known {
            link: Link::On,
            now: false,
            open: true,
            ..
        })
    ));
    cx.update(|cx| turn_agents_off(&two.key, cx));
    two.until("here", cx, |cx| {
        matches!(
            two.row(cx),
            Some(AgentsRow::Known {
                link: Link::OnlyOn(Side::There),
                work: None,
                trouble: None,
                ..
            })
        )
    });
    assert!(two.here.borrow().state.links.is_empty());
    assert_eq!(two.there.borrow().state.links.len(), 1);
    two.there.borrow_mut().connect(&hello(), cx);
    two.settles(Link::Off, cx);
    assert!(two.there.borrow().state.links.is_empty());
}

#[gpui::test]
fn a_try_that_failed_while_it_was_away_does_not_keep_the_other_side_on(cx: &mut TestAppContext) {
    let two = Two::new("away-try", cx);
    two.turn_on(cx);
    two.settles(Link::On, cx);
    two.there.borrow().leave(cx);
    cx.update(|cx| turn_agents_off(&two.key, cx));
    two.until("here", cx, |_| two.here.borrow().state.links.is_empty());
    two.until("ended", cx, |cx| {
        matches!(two.row(cx), Some(AgentsRow::Known { work: None, .. }))
    });
    cx.update(|cx| turn_agents_on(&two.key, cx));
    two.until("fails", cx, |cx| two.trouble(cx).is_some());
    let trouble = two.trouble(cx).unwrap();
    assert_eq!((trouble.why, trouble.again), (Why::Silent, Again::TurnOn));
    assert_eq!(two.there.borrow().state.links.len(), 1);
    two.there.borrow_mut().connect(&hello(), cx);
    two.settles(Link::Off, cx);
    assert!(two.there.borrow().state.links.is_empty());
}

#[gpui::test]
fn a_restarted_app_can_turn_off_what_it_cannot_reach(cx: &mut TestAppContext) {
    let two = Two::new("restart", cx);
    two.turn_on(cx);
    two.settles(Link::On, cx);
    // The app starts again and only this computer's server answers.
    two.scratch.start(cx);
    let (near, _) = pair();
    cx.update(|cx| {
        serve_machine(Saved::this_machine(), pair().0, &hello(), Vec::new(), cx);
        serve_machine(studio(), near, &hello(), Vec::new(), cx);
    });
    two.there.borrow().leave(cx);
    two.here.borrow_mut().connect(&hello(), cx);
    two.until("known", cx, |cx| {
        matches!(
            two.row(cx),
            Some(AgentsRow::Known {
                link: Link::On,
                now: false,
                open: true,
                ..
            })
        )
    });
    cx.update(|cx| turn_agents_off(&two.key, cx));
    two.until("off", cx, |_| two.here.borrow().state.links.is_empty());
}

#[gpui::test]
fn a_link_another_computer_is_making_is_left_alone(cx: &mut TestAppContext) {
    let two = Two::new("other-app", cx);
    two.settles(Link::Off, cx);
    let (here, there) = ("100.64.0.1".parse().unwrap(), "100.64.0.2".parse().unwrap());
    two.there
        .borrow_mut()
        .set(here, Some(LinkState::Unfinished));
    two.here.borrow_mut().set(there, Some(LinkState::On));
    two.there.borrow().say();
    two.settles(Link::Unfinished, cx);
    two.here.borrow().say();
    std::thread::sleep(Duration::from_millis(50));
    two.settles(Link::Unfinished, cx);
    assert!(!two.here.borrow().asked.contains(&"stop".to_string()));
    // It finishes there too: this app sees it on.
    two.there.borrow_mut().set(here, Some(LinkState::On));
    two.there.borrow().say();
    two.settles(Link::On, cx);
}

#[gpui::test]
fn a_server_that_leaves_midway_is_said_and_leaves_nothing_here(cx: &mut TestAppContext) {
    let two = Two::new("midway", cx);
    two.there.borrow_mut().mute = Some("invite");
    two.turn_on(cx);
    two.until("invited", cx, |_| {
        two.there.borrow().asked.contains(&"invite".to_string())
    });
    two.there.borrow().leave(cx);
    two.until("said", cx, |cx| two.trouble(cx).is_some());
    let trouble = two.trouble(cx).unwrap();
    assert_eq!((trouble.on, trouble.why), (Side::There, Why::Silent));
    assert_eq!(two.here.borrow().asked.last().unwrap(), "stop");
}

#[gpui::test]
fn a_machine_removed_from_the_list_is_unlinked_first(cx: &mut TestAppContext) {
    let two = Two::new("removed", cx);
    two.turn_on(cx);
    two.settles(Link::On, cx);
    cx.update(|cx| remove_machine(&two.key, cx));
    two.until("unlinked", cx, |_| {
        two.here.borrow().state.links.is_empty() && two.there.borrow().state.links.is_empty()
    });
    let kept = two.scratch.0.join("remote/machines-agents.json");
    assert!(!std::fs::read_to_string(kept).unwrap().contains(&two.key));
}

#[gpui::test]
fn an_old_server_a_device_and_an_intercom_that_stopped_are_told_apart(cx: &mut TestAppContext) {
    let two = Two::new("says", cx);
    two.settles(Link::Off, cx);
    let old = json!({"type": "hello", "version": 1, "exec": true});
    two.there.borrow_mut().connect(&old, cx);
    assert_eq!(two.row(cx), Some(AgentsRow::Old(Side::There)));
    let device = json!({"type": "hello", "version": 1});
    two.there.borrow_mut().connect(&device, cx);
    assert_eq!(two.row(cx), None);

    two.here.borrow_mut().state.failed = Some("not_running".into());
    two.here.borrow().say();
    let own = |cx: &mut TestAppContext| cx.update(|cx| own_agents(THIS_MACHINE, cx)).unwrap();
    two.until("said", cx, |cx| own(cx).0.failed.is_some());
    // Starting it fails for another reason, which replaces the first.
    two.here.borrow_mut().fails = Some(("start", "port_taken"));
    cx.update(|cx| try_again(THIS_MACHINE, Again::Start, cx));
    two.until("fails", cx, |cx| own(cx).1.is_some());
    assert_eq!(own(cx).1.unwrap().why, Why::Failed(Failure::PortTaken));
    two.here.borrow_mut().fails = None;
    two.here.borrow_mut().state.failed = None;
    cx.update(|cx| try_again(THIS_MACHINE, Again::Start, cx));
    two.until("runs", cx, |cx| {
        own(cx) == (two.here.borrow().state.clone(), None)
    });
}
