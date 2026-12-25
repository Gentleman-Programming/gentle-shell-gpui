//! S1, S6: a machine that drops out of reach keeps what was known of its
//! sessions, and nobody can answer them or write to them until it is back.

use pi_rpc::remote::relay::{self, Activity};
use pi_rpc::remote::{Connection, Stream, plain};

use super::super::super::all_sessions::tests::{Served, listed, opened, serve};
use super::traffic::FAR;
use super::*;
use crate::features::remote::{self, MachineState};

impl Home {
    /// The machine of `served` drops out of reach.
    fn loses(&mut self, served: &Served) {
        let machine = served.1.fingerprint.as_str();
        let why = MachineState::Unreachable("no route".into());
        self.cx.update(|_, cx| {
            remote::reconnect(machine, None, &plain::hello(), cx);
            remote::set_machine_state(machine, why, cx);
        });
        self.redraw();
    }

    /// How many sessions the sidebar's entry says need the user.
    fn counts(&mut self) -> String {
        super::super::tests::entry(&mut self.cx).0
    }
}

/// Its sessions stay in its box, which says that it is out of reach. None of
/// them needs the user, and none takes a message. Back, what it lists takes
/// their place, and once it is removed they go.
#[gpui::test]
fn a_machine_out_of_reach_keeps_its_sessions(cx: &mut TestAppContext) {
    let mut home = Home::pair(cx);
    let there = vec![
        listed("asks", Activity::Waiting, Some("/srv/app")),
        listed("works", Activity::Working, Some("/srv/app")),
    ];
    let served = serve(Vec::new(), there, &mut home.cx);
    home.redraw();
    home.says("5 sessions · 2 machines");
    assert_eq!(home.counts(), "Command center · 1 session needs you");

    home.loses(&served);
    home.says("5 sessions · 2 machines");
    let boxes = home.labels("command-center-machine");
    assert!(
        boxes
            .iter()
            .any(|label| label.ends_with("2 sessions, Not reachable")),
        "{boxes:?}"
    );
    assert_eq!(home.counts(), "Command center");
    home.says("No open session needs you");
    home.says("3 idle · 2 not reachable");
    home.quiet_about("not opened yet");
    home.quiet_about("aren't open");
    home.click("command-center-fold-box");
    home.redraw();
    home.says("asks, not reachable, ");
    home.click("command-center-pill-3");
    home.types("for far away");
    home.keys("enter");
    home.redraw();
    home.says("Its machine is out of reach. Your message is still here.");
    assert_eq!(home.message(), "for far away");
    home.quiet_about("This session closed");

    let machine = served.1.fingerprint.as_str();
    let (app, server) = std::os::unix::net::UnixStream::pair().unwrap();
    let app = Connection::plain(Stream::Unix(app), "server".into()).unwrap();
    let server = Connection::plain(Stream::Unix(server), "app".into()).unwrap();
    home.cx
        .update(|_, cx| remote::reconnect(machine, Some(app), &plain::hello(), cx));
    let now = [listed("asks", Activity::Idle, Some("/srv/app"))];
    server.send(&relay::sessions(&now)).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !home.heard().contains("4 sessions · 2 machines") {
        assert!(std::time::Instant::now() < deadline, "{}", home.heard());
        std::thread::sleep(Duration::from_millis(5));
        home.redraw();
    }
    home.quiet_about("ot reachable");

    home.loses(&served);
    home.says("4 sessions · 2 machines");
    home.cx.update(|_, cx| remote::remove_machine(machine, cx));
    home.redraw();
    home.says("3 sessions");
    home.quiet_about("machines\"");
}

/// The question of a session open here stays to be read: it says that its
/// machine is out of reach, nothing answers it, and what was written stays.
#[gpui::test]
fn a_question_out_of_reach_takes_no_answer(cx: &mut TestAppContext) {
    let mut home = Home::pair(cx);
    let there = vec![listed("far", Activity::Idle, Some("/srv/app"))];
    let served = serve(Vec::new(), there, &mut home.cx);
    let key = super::super::super::SessionKey::Detached {
        machine: served.1.fingerprint.clone(),
        session: "far".into(),
    };
    let far = opened(&key, &home.workspace, &mut home.cx);
    home.agents.push(far);
    for (id, method, option) in [
        ("yes", confirm(), "command-center-yes"),
        (
            "pick",
            select(&["Here", "Type something."]),
            "command-center-option-0",
        ),
    ] {
        home.attached_to(FAR, "s4", json!([]));
        home.ask(FAR, id, method);
        home.redraw();
        assert_eq!(home.counts(), "Command center · 1 session needs you");
        home.click("command-center-row-1");
        home.click("command-center-message");
        home.types("on the moon");
        home.feed(FAR, [event(json!({"type": pi_rpc::remote::RECONNECTING}))]);
        home.loses(&served);

        assert_eq!(home.counts(), "Command center", "{id}");
        let doing = home.workspace.read_with(&home.cx, |ws, cx| {
            let of = |space| ws.space_activity(space, cx).needs_you;
            ws.spaces.iter().map(of).sum::<usize>()
        });
        assert_eq!(doing, 0, "{id}: its tab says the same");
        home.says("Its machine is out of reach.\"");
        home.says("far, not reachable, ");
        // Pressed, it isn't even refused.
        home.click(option);
        home.redraw();
        home.quiet_about("couldn't take");
        home.quiet_about("Your message is still here");
        home.click("command-center-send");
        home.redraw();
        home.says("Its machine is out of reach. Your message is still here.");
        assert_eq!(home.message(), "on the moon");
        // The same question once it is back.
        let machine = served.1.fingerprint.as_str();
        home.cx
            .update(|_, cx| remote::set_machine_state(machine, MachineState::Connected, cx));
        home.keys(SELECT_ALL);
        home.keys("backspace");
        home.keys("escape");
    }
}
