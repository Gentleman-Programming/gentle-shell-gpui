//! S46: the question of a session whose tab isn't built, as after the app
//! opens again: shown and answered from what its machine's server lists,
//! with no tab built and no agent started.

use gentle_core::remote_machines::THIS_MACHINE;
use pi_rpc::remote::Connection;
use pi_rpc::remote::relay::{self, Activity, Question, SessionInfo};

use super::super::super::all_sessions::tests::{Served, listed, serve};
use super::super::tests::change_saved;
use super::*;

fn asks(id: &str, question: Value) -> SessionInfo {
    SessionInfo {
        question: Some(Question::parse(&question).unwrap()),
        ..listed(id, Activity::Waiting, Some("/srv/app"))
    }
}

fn choice(id: &str) -> Value {
    json!({"id": id, "method": "select", "title": "Deploy: Where to?",
        "options": ["Here", "There", "Type something."], "asked": 7})
}

fn line(id: &str) -> Value {
    json!({"id": id, "method": "input", "title": "Deploy: Where to?", "asked": 8})
}

impl Home {
    /// The app opened again: tab 11 isn't built, and this computer's server
    /// still runs its session `s`. The machine `box` lists `far`.
    fn reopened(cx: &mut TestAppContext, far: Vec<SessionInfo>) -> (Self, Served) {
        let (workspace, mut cx, started) = launched(cx);
        cx.simulate_resize(size(px(1500.), px(1000.)));
        let served = serve(Vec::new(), far, &mut cx);
        act(&workspace, &mut cx, |ws, _, cx| {
            change_saved(ws, 11, |pane| pane.served = Some("s".into()));
            cx.notify();
        });
        let home = Self {
            workspace,
            cx,
            agents: Vec::new(),
            dir: crate::TestDir::new(),
            started,
            marks: 0,
        };
        (home, served)
    }

    /// The next message `server` was sent, of `kind`.
    #[track_caller]
    fn asked(&mut self, server: &Connection, kind: &str) -> Value {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            self.cx.run_until_parked();
            if let Ok(message) = server.incoming().try_recv() {
                if message["type"] == kind {
                    return message;
                }
                continue;
            }
            assert!(Instant::now() < deadline, "no {kind} came");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// `server` says `message`, and the screen comes to say `text`.
    #[track_caller]
    fn told(&mut self, server: &Connection, message: &Value, text: &str) {
        server.send(message).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !self.heard().contains(text) {
            assert!(Instant::now() < deadline, "no {text:?} in {}", self.heard());
            std::thread::sleep(Duration::from_millis(2));
            self.redraw();
        }
    }

    #[track_caller]
    fn nothing_opened(&mut self) {
        assert_eq!(self.started.get(), 0, "an agent started");
        let built = self.workspace.read_with(&self.cx, |ws, _| ws.panes.len());
        assert_eq!(built, 0, "a tab was built");
    }
}

/// Its list names the question, and choosing it shows its options with what
/// the agent said, asked once of the server. An option answers that question
/// by its id. The next one it asks takes its place.
#[gpui::test]
fn a_question_shows_and_is_answered_before_its_tab_is_built(cx: &mut TestAppContext) {
    let (mut home, _served) = Home::reopened(cx, Vec::new());
    let server = home.answers(THIS_MACHINE, None, &[asks("s", choice("q1"))]);
    home.says("1. Deploy: Where to?");
    home.click("command-center-row-1");
    home.redraw();
    home.quiet_about("Open it to read it and answer");
    assert!(home.shows("command-center-option-1"));

    let details = home.asked(&server, "request");
    assert_eq!(details["command"]["type"], "get_session_details");
    let told = json!({"type": "response", "command": "get_session_details", "success": true,
        "data": {"question": {"id": "q1", "number": 1, "of": 2,
            "descriptions": {"Here": "This Mac"}, "context": {"risk": "It restarts"}}}});
    let told = relay::response("s", details["id"].as_str().unwrap(), told);
    home.told(&server, &told, "It restarts");
    home.says("Here, This Mac");
    home.redraw();
    assert!(server.incoming().try_recv().is_err(), "asked again");

    home.click("command-center-option-0");
    let answer = home.asked(&server, "answer");
    let here = UiAnswer::Value("Here".into());
    assert_eq!(answer, relay::answer_to("s", "q1", &here));
    // Still listed: it isn't asked twice.
    home.redraw();
    home.click("command-center-option-0");
    assert!(server.incoming().try_recv().is_err(), "answered twice");
    server.send(&relay::resolved("s", "q1")).unwrap();
    let next = asks(
        "s",
        json!({"id": "q2", "method": "confirm", "title": "Deploy: Sure?",
            "message": "It goes to main", "asked": 9}),
    );
    home.told(&server, &relay::sessions(&[next]), "It goes to main");
    home.click("command-center-no");
    let answer = home.asked(&server, "answer");
    let no = UiAnswer::Confirmed(false);
    assert_eq!(answer, relay::answer_to("s", "q2", &no));
    home.nothing_opened();
}

/// The user's own words for a list wait for the line it asks next, and what
/// is written for a line answers it, on any machine that is connected.
#[gpui::test]
fn own_words_reach_a_session_of_another_machine(cx: &mut TestAppContext) {
    let (mut home, served) = Home::reopened(cx, vec![asks("far", choice("q1"))]);
    let there = served.1.fingerprint.clone();
    // Its server doesn't say yet that it takes an answer from here: as before.
    home.click("command-center-row-1");
    home.redraw();
    home.says("Open it to read it and answer");
    home.click("command-center-see-all");
    let server = home.answers(&there, None, &[asks("far", choice("q1"))]);
    home.click("command-center-row-1");
    home.click("command-center-message");
    home.types("on the moon");
    home.keys("enter");
    let own = UiAnswer::Value("Type something.".into());
    let answer = home.asked(&server, "answer");
    assert_eq!(answer, relay::answer_to("far", "q1", &own));
    home.says("Passing on your words");
    server.send(&relay::resolved("far", "q1")).unwrap();
    let list = relay::sessions(&[asks("far", line("q2"))]);
    home.told(&server, &list, "Sent to far: on the moon");
    let words = UiAnswer::Value("on the moon".into());
    let answer = home.asked(&server, "answer");
    assert_eq!(answer, relay::answer_to("far", "q2", &words));
    home.nothing_opened();
}

/// L24: an answer goes to the question that was read, never to the one that
/// took its place; one its server couldn't give, or lost before it said so,
/// is told, and what was written comes back.
#[gpui::test]
fn an_answer_that_cannot_be_given_is_told_and_kept(cx: &mut TestAppContext) {
    let (mut home, _served) = Home::reopened(cx, Vec::new());
    let server = home.answers(THIS_MACHINE, None, &[asks("s", line("q1"))]);
    home.click("command-center-row-1");
    home.click("command-center-message");
    home.types("on the moon");
    let list = relay::sessions(&[asks("s", line("q2"))]);
    home.told(&server, &list, "it asks something else now");
    home.keys("enter");
    home.redraw();
    home.says("Nothing was sent");
    assert_eq!(home.message(), "on the moon");
    while let Ok(message) = server.incoming().try_recv() {
        assert_ne!(message["type"], "answer", "{message}");
    }

    home.click("command-center-see-question");
    home.keys("enter");
    let answer = home.asked(&server, "answer");
    assert_eq!(answer["id"], "q2");
    let no = relay::error(&answer, "its agent's input is closed");
    home.told(&server, &no, "couldn't take the answer");
    home.quiet_about("Sent to");
    assert!(home.heard().contains("on the moon"));

    // An option, and the connection goes before the server says anything.
    let list = relay::sessions(&[asks("s", choice("q3"))]);
    home.told(&server, &list, "Deploy: Where to?");
    home.click("command-center-row-1");
    home.redraw();
    home.click("command-center-option-1");
    assert_eq!(home.asked(&server, "answer")["id"], "q3");
    home.drops(THIS_MACHINE);
    home.redraw();
    home.says("lost before it said whether the answer arrived");
    home.nothing_opened();
}
