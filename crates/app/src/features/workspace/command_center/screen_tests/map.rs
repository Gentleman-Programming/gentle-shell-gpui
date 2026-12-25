//! The map of the Command center: what it shows of each session, how it
//! folds, finds and chooses them, and that nothing moves under the pointer.

use gpui_kit::{Bounds, Pixels, ScrollDelta, ScrollEvent, point};

use super::super::tests::{change_saved, saved_agent};
use super::*;

impl Home {
    /// Workspace A with `count` more tabs, not built, called "Quiet 0" on.
    pub(super) fn with_quiet(cx: &mut TestAppContext, count: usize) -> Self {
        let mut home = Self::new(cx);
        act(&home.workspace, &mut home.cx, |ws, _, cx| {
            for n in 0..count {
                ws.spaces[0].tabs.push(saved_agent(100 + n));
                change_saved(ws, 100 + n, |pane| pane.title = Some(format!("Quiet {n}")));
            }
            cx.notify();
        });
        home
    }

    /// `n`'s subagents, as its agent reports them: id, label and status.
    fn subagents(&mut self, n: usize, subagents: &[(&str, &str, &str)]) {
        let tasks: Vec<Value> = subagents
            .iter()
            .map(|(id, label, status)| {
                json!({"summary": {"id": id, "agent": "explore", "label": label,
                    "status": status, "lastStep": format!("reading {id}.ts")}})
            })
            .collect();
        let activity = json!({"schema": "gentle-agents.activity/v1", "summary": {},
            "tasks": tasks});
        let widget = UiMethod::SetWidget {
            key: "gentle-agents".into(),
            lines: Some(vec![activity.to_string()]),
            placement: None,
        };
        self.ask(n, "a", widget);
        self.redraw();
    }

    pub(super) fn redraw(&mut self) {
        act(&self.workspace, &mut self.cx, |_, _, cx| cx.notify());
    }

    /// What a screen reader hears of the map's rows whose id has `kind`, and
    /// whether each is selected.
    pub(super) fn heard_of(&mut self, kind: &str) -> Vec<(String, bool)> {
        let nodes = nodes(kind, &mut self.cx).into_iter();
        let mut heard: Vec<_> = nodes
            .map(|node| {
                let label = node["aria"]["label"].as_str().unwrap().to_owned();
                (label, node["aria"]["selected"] == json!(true))
            })
            .collect();
        heard.sort();
        heard
    }

    /// The card a screen reader finds as selected.
    fn selected(&mut self) -> Vec<String> {
        let cards = self.heard_of("command-center-card").into_iter();
        cards
            .filter(|(_, selected)| *selected)
            .map(|(label, _)| label)
            .collect()
    }

    #[track_caller]
    pub(super) fn bounds(&mut self, part: &'static str) -> Bounds<Pixels> {
        let bounds = self.cx.debug_bounds(part);
        bounds.unwrap_or_else(|| panic!("no {part}"))
    }

    pub(super) fn point_at(&mut self, part: &'static str) {
        let at = self.bounds(part).center();
        self.cx
            .simulate_mouse_move(at, None::<gpui_kit::MouseButton>, Modifiers::none());
        self.redraw();
    }

    /// The row the arrows are on, as a screen reader hears it.
    fn active(&mut self) -> String {
        let tree: Value = serde_json::from_str(&self.heard()).unwrap();
        let at = tree["active_descendant_focus"].as_str().unwrap_or_default();
        let label = &tree["nodes"][at]["aria"]["label"];
        label.as_str().unwrap_or_default().to_owned()
    }

    fn titled(&mut self, n: usize, title: &str) {
        let agent = self.agents[n].clone();
        let title = title.to_owned();
        self.cx.update(|_, cx| {
            agent.update(cx, |agent, cx| agent.set_restored_title(Some(title), cx))
        });
        self.redraw();
    }

    /// The last thing `n`'s session said.
    pub(super) fn said(&mut self, n: usize, text: &str) {
        let message = |kind: &str, content: Value| {
            event(json!({"type": kind, "message": {"role": "assistant", "content": content}}))
        };
        let text = json!([{"type": "text", "text": text}]);
        self.feed(
            n,
            [
                message("message_start", json!([])),
                message("message_end", text),
            ],
        );
        self.redraw();
    }

    /// Whether all of `part` is in sight in the map.
    fn in_sight(&mut self, part: &'static str) -> bool {
        let map = self.bounds("command-center-map-rows").dilate(px(1.));
        let part = self.cx.debug_bounds(part);
        part.is_some_and(|part| part.top() >= map.top() && part.bottom() <= map.bottom())
    }

    /// Who the message goes to.
    pub(super) fn talks_to(&mut self) -> String {
        let nodes = nodes("command-center-target", &mut self.cx);
        nodes[0]["aria"]["label"].as_str().unwrap().to_owned()
    }

    pub(super) fn wheel(&mut self, part: &'static str, y: f32) {
        let position = self.bounds(part).center();
        self.cx.simulate_event(ScrollEvent {
            position,
            delta: ScrollDelta::Pixels(point(px(0.), px(y))),
            ..Default::default()
        });
        self.redraw();
    }
}

/// Whether the two touch, a pixel apart at most.
fn touch(a: Bounds<Pixels>, b: Bounds<Pixels>) -> bool {
    let a = a.dilate(px(1.));
    a.intersects(&b)
}

/// S3: each session under its workspace and machine, with its state in
/// words, its number in the list, its question, its tasks and its subagents.
/// Lines join each one to the one it belongs to, and nothing else.
#[gpui::test]
fn the_map_shows_every_session_and_its_subagents(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.ask(TWO, "t", confirm());
    home.ask(ONE, "o", select(&["Here", "There"]));
    home.said(THREE, "The installer\n\nis ready");
    let agent = home.agents[THREE].clone();
    act(&home.workspace, &mut home.cx, |_, _, cx| {
        agent.update(cx, |agent, cx| {
            let task = |title: &str, status: &str| gentle_core::tools::TodoTask {
                title: title.into(),
                status: status.into(),
                note: None,
            };
            agent.apply_todo(vec![task("Build", "done"), task("Ship", "pending")], cx);
        })
    });
    home.subagents(
        THREE,
        &[
            ("a", "Map auth", "running"),
            ("b", "Old one", "completed"),
            ("c", "Broken", "failed"),
        ],
    );
    let parents = home.heard_of("command-center-map-parent");
    let parents: Vec<_> = parents.iter().map(|(label, _)| label.as_str()).collect();
    assert_eq!(
        parents,
        ["A, 2 sessions", "B, 1 session", "This computer, 3 sessions"]
    );
    let cards = home.heard_of("command-center-card");
    let cards: Vec<_> = cards.iter().map(|(label, _)| label.as_str()).collect();
    assert_eq!(
        cards,
        [
            "1. Two, needs you, Push?",
            "2. One, needs you, Deploy: Where to?",
            "Three, 1 subagent working, 1/2 tasks, The installer is ready",
        ]
    );
    let agents = home.heard_of("command-center-map-agent");
    let agents: Vec<_> = agents.iter().map(|(label, _)| label.as_str()).collect();
    assert_eq!(
        agents,
        [
            "Broken, failed, reading c.ts · explore",
            "Map auth, working, reading a.ts · explore",
            "Old one, finished, reading b.ts · explore",
        ]
    );
    let order = [
        "command-center-card-0",
        "command-center-card-1",
        "command-center-card-2",
    ]
    .map(|card| home.bounds(card).top());
    assert!(order.is_sorted(), "{order:?}");

    // Beside its card, and under it in a narrow map: joined all the way.
    for width in [1500., 700.] {
        home.cx.simulate_resize(size(px(width), px(2000.)));
        home.redraw();
        home.redraw();
        let card = home.bounds("command-center-card-2");
        let trunk = home.bounds("command-center-line-agents-2");
        for (agent, line) in [
            ("command-center-agent-2-0", "command-center-line-agent-2-0"),
            ("command-center-agent-2-2", "command-center-line-agent-2-2"),
        ] {
            let (agent, line) = (home.bounds(agent), home.bounds(line));
            assert!(touch(line, agent), "{width}: {line:?} {agent:?}");
            assert!(touch(trunk, line), "{width}: {trunk:?} {line:?}");
        }
        let stub = home.cx.debug_bounds("command-center-line-stub-2");
        let joined = stub.unwrap_or(trunk);
        assert!(touch(joined, card), "{width}: {joined:?} {card:?}");
        for (card, line) in [
            ("command-center-card-0", "command-center-line-card-0"),
            ("command-center-card-1", "command-center-line-card-1"),
        ] {
            let (card, line) = (home.bounds(card), home.bounds(line));
            assert!(touch(line, card), "{width}: {line:?} {card:?}");
        }
    }
    let alone = home
        .cx
        .debug_bounds("command-center-line-agents-0")
        .is_none();
    assert!(alone, "it has no subagents");
}

/// S4: a big group folds the ones with nothing urgent in one line, which
/// says how many there are of each. It unfolds and folds again by mouse, and
/// stays so while the screen lives.
#[gpui::test]
fn a_big_group_folds_and_unfolds(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 5);
    home.ask(ONE, "o", confirm());
    home.feed(TWO, [event(json!({"type": "agent_start"}))]);
    let working = "Two, working".to_string();
    let titles = |home: &mut Home| -> Vec<String> {
        let cards = home.heard_of("command-center-card").into_iter();
        cards.map(|(label, _)| label).collect()
    };
    assert_eq!(titles(&mut home).len(), 3, "{:?}", titles(&mut home));
    assert!(titles(&mut home).contains(&working), "at work, it stays");
    let fold = home.heard_of("command-center-fold");
    assert_eq!(fold[0].0, "Show 5 not opened yet");
    home.point_at("command-center-fold-A");
    let line = home.bounds("command-center-fold-A").top();
    home.click("command-center-fold-A");
    home.redraw();
    assert_eq!(titles(&mut home).len(), 8);
    assert_eq!(home.bounds("command-center-fold-A").top(), line);
    assert_eq!(
        home.heard_of("command-center-fold")[0].0,
        "Fold 5 not opened yet"
    );
    home.at_tab(11);
    home.back_home();
    assert_eq!(titles(&mut home).len(), 8, "it stays");
    // The second click of a double one doesn't undo the first.
    home.double_click("command-center-fold-A");
    assert_eq!(titles(&mut home).len(), 3);
    home.feed(TWO, [Incoming::Exited(Some(1))]);
    home.redraw();
    let shown = titles(&mut home);
    assert!(shown.contains(&"Two, failed".into()), "{shown:?}");
}

/// S4: the search finds a session by its name, folded or not, without taking
/// the keyboard from the message when the screen shows. With none it says so
/// and offers all of them again.
#[gpui::test]
fn a_session_is_found_by_its_name(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 5);
    home.types("for the message");
    assert_eq!(home.message(), "for the message");
    let cards = home.heard_of("command-center-card");
    assert_eq!(cards, [("Three, idle".to_string(), false)], "A is folded");
    home.click("command-center-find");
    home.types("quiet 3");
    home.redraw();
    let cards = home.heard_of("command-center-card");
    assert_eq!(cards, [("Quiet 3, not opened yet".to_string(), false)]);
    assert!(home.heard_of("command-center-fold").is_empty());
    // A digit is text there too.
    home.ask(ONE, "o", confirm());
    home.types("1");
    assert!(home.shows("command-center-row-1"), "still the list");
    home.redraw();
    assert!(home.heard_of("command-center-card").is_empty());
    home.says("No session is called “quiet 31”");
    home.click("command-center-find-clear");
    home.redraw();
    home.quiet_about("No session is called");
    assert_eq!(
        home.heard_of("command-center-card").len(),
        2,
        "One and Three"
    );
    assert_eq!(home.message(), "for the message");
    // The keyboard stays in the search, to look for another one.
    home.types("two");
    home.redraw();
    assert_eq!(home.heard_of("command-center-card").len(), 1);
    home.says("Two, idle");
}

/// S3, S6: choosing a card is choosing the session, for the map, the list
/// and the message alike, by mouse, by keyboard and by assistive technology.
/// It sends nothing, and a second click changes nothing.
#[gpui::test]
fn a_card_chooses_its_session(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.all_ask(|| select(&["Yes, go", "No"]));
    assert!(home.selected().is_empty());
    home.double_click("command-center-card-1");
    home.says("2 of 3 for you");
    assert_eq!(home.talks_to(), "Two");
    assert_eq!(
        home.selected(),
        ["2. Two, needs you, Deploy: Where to?".to_string()]
    );
    home.activate("command-center-card-2");
    assert_eq!(home.talks_to(), "Three");
    assert_eq!(home.selected().len(), 1);
    // Chosen in the list or the menu, it is selected in the map.
    home.click("command-center-see-all");
    assert!(home.selected().is_empty());
    home.keys("1");
    home.redraw();
    assert!(home.selected()[0].starts_with("1. One"));
    home.target("command-center-target-1");
    home.redraw();
    assert!(home.selected()[0].starts_with("2. Two"));
    for n in [ONE, TWO, THREE] {
        assert!(home.sent(n, 0).is_empty());
    }
}

/// S3: the map is one stop of the Tab key, and arrows go through it. Enter
/// chooses, or unfolds a line; right and left show and hide too.
#[gpui::test]
fn the_keyboard_goes_through_the_map(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 40);
    home.ask(ONE, "o", select(&["Here", "There"]));
    let agents: Vec<String> = (0..7).map(|n| format!("s{n}")).collect();
    let agents: Vec<_> = agents
        .iter()
        .map(|id| (id.as_str(), "Look", "running"))
        .collect();
    home.subagents(THREE, &agents);
    // From the message: who it goes to, Send, the search and the map.
    home.keys("tab tab tab tab");
    assert!(home.active().starts_with("1. One"));
    home.keys("down");
    assert_eq!(home.active(), "Show 1 idle · 40 not opened yet");
    home.keys("enter");
    home.redraw();
    home.keys("down");
    assert_eq!(home.active(), "Two, idle");
    home.keys("end");
    home.redraw();
    assert!(home.active().starts_with("Three"), "{}", home.active());
    assert!(home.in_sight("command-center-card-42"));
    // Its subagents over a few are a count.
    let count = |home: &mut Home| home.heard_of("command-center-map-agent").len();
    assert_eq!(count(&mut home), 3);
    home.says("4 more subagents");
    home.keys("right");
    home.redraw();
    assert_eq!(count(&mut home), 7);
    home.keys("left");
    home.redraw();
    assert_eq!(count(&mut home), 3);
    home.click("command-center-agents-more-42");
    home.redraw();
    assert_eq!(count(&mut home), 7);
    home.says("Show fewer");
    assert_eq!(home.talks_to(), "New session in A", "nothing was chosen");
    home.keys("up");
    home.redraw();
    assert!(home.active().starts_with("Quiet 39"));
    home.keys("home enter");
    home.says("1 of 1 for you");
    assert_eq!(home.talks_to(), "One");
    // The keyboard is on its panel, to answer.
    home.keys("tab tab enter");
    assert_eq!(home.sent(ONE, 1), [json!(["o", "Here"])]);
}

/// A state that changes moves neither the card under the pointer nor the
/// chosen one, and folds neither.
#[gpui::test]
fn nothing_moves_under_the_pointer(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 30);
    // Three is under all of A.
    home.point_at("command-center-card-32");
    let under = home.bounds("command-center-card-32");
    home.ask(ONE, "o", write("Name it"));
    home.redraw();
    assert_eq!(home.bounds("command-center-card-32"), under, "one opened");
    home.ask(TWO, "t", write("Name it"));
    home.redraw();
    assert_eq!(home.bounds("command-center-card-32"), under, "and another");
    home.answered_there(TWO, "t", "x");
    home.answered_there(ONE, "o", "x");
    home.redraw();
    assert_eq!(home.bounds("command-center-card-32"), under, "both folded");

    // What the pointer is on doesn't fold under it; once it leaves, it does.
    home.point_at("command-center-message");
    home.ask(ONE, "o", write("Name it"));
    home.redraw();
    home.point_at("command-center-card-0");
    let under = home.bounds("command-center-card-0");
    let map = home.bounds("command-center-map-rows");
    assert!(under.top() > map.top(), "in sight: {under:?} in {map:?}");
    home.answered_there(ONE, "o", "x");
    home.redraw();
    let now = home.bounds("command-center-card-0");
    assert_eq!(now.origin, under.origin);
    home.says("One, idle");
    home.point_at("command-center-message");
    home.redraw();
    assert!(!home.shows("command-center-card-0"));

    // Nor does the chosen one, wherever the pointer is.
    home.ask(ONE, "o", write("Name it"));
    home.redraw();
    home.click("command-center-card-0");
    home.point_at("command-center-message");
    home.answered_there(ONE, "o", "x");
    home.redraw();
    assert!(home.selected()[0].starts_with("One, idle"));
    // Nor when it is chosen from elsewhere, folded.
    home.target("command-center-target-1");
    home.redraw();
    assert!(home.selected()[0].starts_with("Two, idle"));
    assert!(!home.shows("command-center-card-0"), "it folded at last");
}

/// Only what is in sight is drawn, however many there are, and the wheel
/// scrolls the map alone.
#[gpui::test]
fn many_sessions_draw_only_what_is_in_sight(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 200);
    home.click("command-center-fold-A");
    home.redraw();
    let cards = home.heard_of("command-center-card").len();
    assert!((5..60).contains(&cards), "{cards} cards drawn");
    let talk = home.bounds("command-center-talk");
    let before = home.bounds("command-center-card-0").top();
    home.wheel("command-center-map-rows", -100.);
    assert_eq!(
        before - home.bounds("command-center-card-0").top(),
        px(100.)
    );
    for _ in 0..40 {
        home.wheel("command-center-map-rows", -900.);
    }
    assert!(home.shows("command-center-card-202"), "the very last one");
    assert_eq!(home.bounds("command-center-talk"), talk);
    let cards = home.heard_of("command-center-card").len();
    assert!((5..60).contains(&cards), "{cards} cards drawn");
}

/// Narrow, the map comes after the field and the answers, in one column that
/// is never wider than the screen. Choosing goes up to the answers.
#[gpui::test]
fn a_narrow_map_comes_after_the_answers(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 30);
    home.ask(ONE, "o", select(&["Here", "There"]));
    home.subagents(THREE, &[("a", &"a long name ".repeat(9), "running")]);
    for (width, scale) in [
        (1000., 1.),
        (640., 1.),
        (640., 0.8),
        (640., 1.5),
        (1400., 1.5),
        (1500., 1.),
        (1500., 0.8),
    ] {
        let what = format!("{width} px at {scale}");
        home.cx.simulate_resize(size(px(width), px(900.)));
        home.cx
            .update(|_, cx| gpui_kit::component::Theme::global_mut(cx).font_size = px(16. * scale));
        for _ in 0..3 {
            home.redraw();
        }
        let screen = home.bounds("command-center");
        let (map, panel) = (
            home.bounds("command-center-map"),
            home.bounds("command-center-panel"),
        );
        let narrow = screen.size.width < px(880. * scale);
        if narrow {
            assert!(panel.bottom() <= map.top(), "{what}: {panel:?} {map:?}");
        } else {
            assert!(map.right() <= panel.left(), "{what}: {panel:?} {map:?}");
        }
        for part in [
            "command-center-find",
            "command-center-card-0",
            "command-center-card-32",
            "command-center-fold-A",
            "command-center-agent-32-0",
        ] {
            let bounds = home.bounds(part);
            assert!(
                bounds.left() >= screen.left() && bounds.right() <= screen.right(),
                "{what}: {part} {bounds:?} in {screen:?}"
            );
            assert!(bounds.size.width > px(60. * scale), "{what}: {part}");
        }
        assert!(home.shows("command-center-send"), "{what}");
    }

    home.cx.simulate_resize(size(px(700.), px(400.)));
    for _ in 0..3 {
        home.redraw();
    }
    home.wheel("command-center-panel", -2000.);
    home.redraw();
    let scrolled = home.bounds("command-center-panel").top();
    assert!(scrolled < home.bounds("command-center").top());
    home.click("command-center-card-0");
    home.redraw();
    let (screen, panel) = (
        home.bounds("command-center"),
        home.bounds("command-center-panel"),
    );
    assert!(panel.top() > screen.top(), "{panel:?} in {screen:?}");
}

/// In one column, what the panel over the map comes to say moves nothing
/// under the pointer either.
#[gpui::test]
fn a_panel_that_grows_moves_nothing_under_the_pointer(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.cx.simulate_resize(size(px(700.), px(700.)));
    for _ in 0..3 {
        home.redraw();
    }
    home.click("command-center-card-0");
    home.redraw();
    home.wheel("command-center-panel", -60.);
    home.point_at("command-center-card-2");
    let under = home.bounds("command-center-card-2");
    home.ask(ONE, "o", confirm());
    home.redraw();
    home.says("It has a question for you now");
    assert_eq!(home.bounds("command-center-card-2").top(), under.top());
}

/// In one column the wheel over the map scrolls it, and the column once the
/// map is at its end.
#[gpui::test]
fn the_wheel_scrolls_the_map_and_then_the_column(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 30);
    home.click("command-center-fold-A");
    home.cx.simulate_resize(size(px(700.), px(600.)));
    for _ in 0..3 {
        home.redraw();
    }
    let map = home.bounds("command-center-map-rows");
    let panel = home.bounds("command-center-panel");
    let position = point(map.center().x, map.top() + px(10.));
    let wheel = |home: &mut Home, y: f32| {
        home.cx.simulate_event(ScrollEvent {
            position,
            delta: ScrollDelta::Pixels(point(px(0.), px(y))),
            ..Default::default()
        });
        home.redraw();
    };
    wheel(&mut home, -200.);
    assert_eq!(home.bounds("command-center-panel"), panel);
    assert!(!home.shows("command-center-card-32"), "not at the end");
    for _ in 0..9 {
        wheel(&mut home, -900.);
    }
    assert!(home.shows("command-center-card-32"));
    assert!(home.bounds("command-center-panel").top() < panel.top());
}

/// S4: a name is found however its accents are written.
#[gpui::test]
fn a_session_is_found_with_or_without_accents(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    let mut missed = Vec::new();
    for (title, query) in [
        ("Sesión única", "sesion unica"),
        ("Sesio\u{301}n", "sesión"),
        ("ÁRBOL", "árbol"),
        ("Arbol", "árbol"),
    ] {
        home.titled(ONE, title);
        home.click("command-center-find");
        home.types(query);
        home.redraw();
        if home.heard_of("command-center-card").len() != 1 {
            missed.push((title, query));
        }
        home.keys("cmd-a backspace");
        home.redraw();
        assert_eq!(home.heard_of("command-center-card").len(), 3);
    }
    assert!(missed.is_empty(), "{missed:?}");
}

/// The Tab key coming back to the map shows the row the arrows are on, also
/// when the only column has to scroll to it.
#[gpui::test]
fn coming_back_to_the_map_shows_where_the_arrows_are(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 60);
    home.click("command-center-fold-A");
    home.redraw();
    home.click("command-center-message");
    home.keys("tab tab tab tab end");
    home.redraw();
    for width in [1500., 700.] {
        home.cx.simulate_resize(size(px(width), px(600.)));
        home.redraw();
        home.redraw();
        home.click("command-center-message");
        for _ in 0..20 {
            home.wheel("command-center-map-rows", 900.);
        }
        home.click("command-center-message");
        assert!(!home.in_sight("command-center-card-62"), "{width}");
        home.keys("tab tab tab tab");
        home.redraw();
        assert!(home.in_sight("command-center-card-62"), "{width}");
        let (screen, card) = (
            home.bounds("command-center"),
            home.bounds("command-center-card-62"),
        );
        assert!(card.bottom() <= screen.bottom(), "{width}: {card:?}");
    }
    home.keys("enter");
    assert_eq!(home.talks_to(), "Three");
}

/// A long text is cut before it is drawn or read out, also one with no
/// spaces to cut it at, as Chinese or Japanese have.
#[gpui::test]
fn a_long_text_is_cut(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    for said in ["word ".repeat(20_000), "漢字".repeat(10_000)] {
        home.said(THREE, &said);
        home.subagents(THREE, &[("a", &said, "running")]);
        for kind in ["command-center-card", "command-center-map-agent"] {
            let heard = home.heard_of(kind).into_iter();
            let most = heard.map(|(label, _)| label.chars().count()).max();
            assert!(most.is_some_and(|most| most < 1000), "{kind}: {most:?}");
        }
        home.target("command-center-target-2");
        let heard = home.heard().chars().count();
        assert!(heard < 60_000, "{heard} letters in all");
        home.click("command-center-see-all");
    }
}

/// The ones over the chosen one are answered elsewhere and fold: what is left
/// takes the map from its top, with no blank room the wheel can't take away.
#[gpui::test]
fn no_blank_room_stays_over_the_map(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 10);
    home.ask(ONE, "o", write("Name it"));
    home.ask(TWO, "t", write("Name it"));
    home.redraw();
    let map = home.bounds("command-center-map-rows");
    let top = |home: &mut Home| home.bounds("command-center-fold-A").top() - map.top();
    // The pointer is on it: it stays, until the wheel turns.
    home.click("command-center-card-12");
    let under = home.bounds("command-center-card-12").origin;
    home.answered_there(ONE, "o", "x");
    home.answered_there(TWO, "t", "x");
    home.redraw();
    assert_eq!(home.bounds("command-center-card-12").origin, under);
    home.wheel("command-center-map-rows", 100.);
    assert!(top(&mut home) < px(80.), "after the wheel");
    // The pointer is somewhere else.
    home.point_at("command-center-message");
    home.ask(ONE, "o2", write("Name it"));
    home.ask(TWO, "t2", write("Name it"));
    home.redraw();
    home.answered_there(ONE, "o2", "x");
    home.answered_there(TWO, "t2", "x");
    home.redraw();
    assert!(top(&mut home) < px(80.), "with the pointer away");
    // Over a row that is no session's, it goes as soon as the pointer does.
    home.click("command-center-see-all");
    home.ask(ONE, "o3", write("Name it"));
    home.ask(TWO, "t3", write("Name it"));
    home.redraw();
    let move_to = |home: &mut Home, at| {
        home.cx
            .simulate_mouse_move(at, None::<gpui_kit::MouseButton>, Modifiers::none());
        home.cx.run_until_parked();
    };
    let card = home.bounds("command-center-card-12");
    move_to(&mut home, card.origin + point(px(20.), px(-14.)));
    home.redraw();
    home.answered_there(ONE, "o3", "x");
    home.answered_there(TWO, "t3", "x");
    home.redraw();
    assert_eq!(home.bounds("command-center-card-12").origin, card.origin);
    let edge = home.bounds("command-center").origin + point(px(3.), px(3.));
    move_to(&mut home, edge);
    assert!(top(&mut home) < px(80.), "once the pointer left");
}

/// The row the arrows are on neither folds nor unfolds, so Enter chooses the
/// session it was on.
#[gpui::test]
fn the_row_of_the_arrows_does_not_fold(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 10);
    home.ask(ONE, "o", write("Name it"));
    home.ask(TWO, "t", write("Name it"));
    home.keys("tab tab tab tab down");
    home.answered_there(TWO, "t", "x");
    assert!(home.active().starts_with("Two, idle"), "{}", home.active());
    home.keys("enter");
    home.redraw();
    assert_eq!(home.talks_to(), "Two");
}

/// The arrows go through every subagent of a card that shows them all, and
/// back. Enter on one chooses its session, and on the last line folds them.
#[gpui::test]
fn the_arrows_reach_every_subagent(cx: &mut TestAppContext) {
    let ids: Vec<String> = (0..40).map(|n| format!("s{n}")).collect();
    let agents: Vec<_> = ids
        .iter()
        .map(|id| (id.as_str(), id.as_str(), "running"))
        .collect();
    for width in [1500., 700.] {
        let mut home = Home::new(cx);
        home.subagents(THREE, &agents);
        home.cx.simulate_resize(size(px(width), px(700.)));
        home.redraw();
        home.redraw();
        home.keys("tab tab tab tab end right");
        home.redraw();
        for id in &ids {
            home.keys("down");
            home.redraw();
            let active = home.active();
            assert!(active.starts_with(&format!("{id}, ")), "{id}: {active}");
        }
        assert!(home.in_sight("command-center-agent-2-39"), "{width}");
        home.keys("down");
        assert_eq!(home.active(), "Show fewer");
        home.keys("down up");
        assert!(home.active().starts_with("s39, "));
        // A change leaves it where it is.
        home.redraw();
        let last = home.bounds("command-center-agent-2-39");
        home.ask(ONE, "o", confirm());
        home.redraw();
        assert_eq!(home.bounds("command-center-agent-2-39"), last, "{width}");
        home.keys("end enter");
        home.redraw();
        assert!(!home.shows("command-center-agent-2-39"));
        assert!(home.active().starts_with("Three"), "{}", home.active());
        assert_eq!(home.talks_to(), "New session in A");
        home.keys("right end up enter");
        home.redraw();
        assert_eq!(home.talks_to(), "Three");
    }
}

/// Right on a card that already shows all its subagents does nothing, also
/// for when it has more of them.
#[gpui::test]
fn right_unfolds_only_what_is_folded(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    let agents = ["a", "b", "c", "d", "e", "f"].map(|id| (id, id, "running"));
    home.subagents(THREE, &agents[..4]);
    home.keys("tab tab tab tab end right");
    home.subagents(THREE, &agents);
    assert!(!home.shows("command-center-agent-2-5"), "nobody asked");
    home.keys("end right");
    home.redraw();
    assert!(home.shows("command-center-agent-2-5"));
}

/// The session the arrows are on closes: they go to the row that takes its
/// place, or to the one over it when it was the last, always in sight.
#[gpui::test]
fn the_arrows_go_to_the_row_that_takes_the_place(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 60);
    home.click("command-center-fold-A");
    home.click("command-center-message");
    home.keys("tab tab tab tab end up up up");
    home.redraw();
    assert_eq!(home.active(), "Quiet 57, not opened yet");
    let close = |home: &mut Home, space: usize, tab: usize| {
        act(&home.workspace, &mut home.cx, |ws, _, cx| {
            ws.spaces[space].tabs.remove(tab);
            cx.notify();
        });
    };
    close(&mut home, 0, 59);
    assert_eq!(home.active(), "Quiet 58, not opened yet");
    assert!(home.in_sight("command-center-card-59"));
    home.keys("end");
    assert_eq!(home.active(), "Three, idle");
    close(&mut home, 1, 0);
    assert_eq!(home.active(), "Quiet 59, not opened yet");
    assert!(home.in_sight("command-center-card-60"));
    home.keys("enter");
    home.redraw();
    assert_eq!(home.talks_to(), "Quiet 59");
}

/// The arrows stay on their subagent while others come and go. When it goes,
/// they are on the one that takes its place, never on "Show fewer".
#[gpui::test]
fn the_arrows_stay_on_their_subagent(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    let list = |home: &mut Home, ids: std::ops::Range<usize>, status: &str| {
        let ids: Vec<String> = ids.map(|n| format!("s{n}")).collect();
        let agents: Vec<_> = ids
            .iter()
            .map(|id| (id.as_str(), id.as_str(), status))
            .collect();
        home.subagents(THREE, &agents);
    };
    list(&mut home, 0..60, "running");
    home.keys("tab tab tab tab end right end up up");
    assert!(home.active().starts_with("s58, "), "{}", home.active());
    // The ones left out go to the end.
    list(&mut home, 5..60, "running");
    assert!(home.active().starts_with("s58, "), "{}", home.active());
    // Of the finished ones a session keeps 50.
    list(&mut home, 0..60, "completed");
    assert!(home.active().starts_with("s49, "), "{}", home.active());
    assert!(home.in_sight("command-center-agent-2-49"));
    list(&mut home, 0..60, "running");
    assert!(home.active().starts_with("s49, "), "{}", home.active());
    home.keys("end");
    assert_eq!(home.active(), "Show fewer");
    list(&mut home, 0..60, "completed");
    assert_eq!(home.active(), "Show fewer");
    // Another conversation has none: the card.
    home.attached(THREE, "other", "Three", false);
    assert!(home.active().starts_with("Three"), "{}", home.active());
}

/// Enter on "Show fewer" folds them, however long it is held.
#[gpui::test]
fn a_held_enter_only_folds_the_subagents(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    let ids: Vec<String> = (0..9).map(|n| format!("s{n}")).collect();
    let agents: Vec<_> = ids
        .iter()
        .map(|id| (id.as_str(), "Look", "running"))
        .collect();
    home.subagents(THREE, &agents);
    home.keys("tab tab tab tab end right end");
    assert_eq!(home.active(), "Show fewer");
    home.cx.simulate_keystrokes("enter");
    home.redraw();
    for _ in 0..3 {
        home.cx.simulate_event(gpui_kit::KeyDownEvent {
            keystroke: Keystroke::parse("enter").unwrap(),
            is_held: true,
            prefer_character_input: false,
        });
        home.redraw();
    }
    assert_eq!(home.talks_to(), "New session in A");
    assert_eq!(home.heard_of("command-center-map-agent").len(), 3);
}

/// L32: a session whose turn is over with subagents still at work says so,
/// not that it is idle.
#[gpui::test]
fn a_session_says_its_subagents_work(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    let two = [("a", "Map auth", "running"), ("b", "Look", "running")];
    home.subagents(THREE, &two);
    let card = |home: &mut Home| home.heard_of("command-center-card").pop().unwrap().0;
    home.target("command-center-target-2");
    assert_eq!(card(&mut home), "Two, idle");
    home.says("Three, 2 subagents working");
    let says = home.heard().matches("\"2 subagents working\"").count();
    assert!(says > 0, "its context says it too");
    home.feed(THREE, [event(json!({"type": "agent_start"}))]);
    home.redraw();
    home.says("Three, working");
}

/// L46: after a restart only the step is left of a subagent, and it repeats
/// its state: the agent it is names it.
#[gpui::test]
fn a_subagent_is_never_called_by_its_state(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    let tasks = json!([
        {"summary": {"id": "a", "agent": "explore", "status": "completed", "lastStep": "completed"}},
        {"summary": {"id": "b", "agent": "worker", "label": "Map auth", "status": "running",
                     "lastStep": "running"}},
    ]);
    let activity = json!({"schema": "gentle-agents.activity/v1", "summary": {}, "tasks": tasks});
    let widget = UiMethod::SetWidget {
        key: "gentle-agents".into(),
        lines: Some(vec![activity.to_string()]),
        placement: None,
    };
    home.ask(THREE, "a", widget);
    home.redraw();
    let agents = home.heard_of("command-center-map-agent");
    let agents: Vec<_> = agents.iter().map(|(label, _)| label.as_str()).collect();
    assert_eq!(agents, ["Map auth, working, worker", "explore, finished"]);
}

/// L32: a card is as tall as its text. Under its question goes the last thing
/// its session said; with nothing said it has one line.
#[gpui::test]
fn a_card_has_no_empty_line_under_its_question(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.said(TWO, "Built it");
    home.ask(ONE, "o", confirm());
    home.ask(TWO, "t", confirm());
    home.redraw();
    let cards = home.heard_of("command-center-card");
    assert_eq!(cards[0].0, "1. One, needs you, Push?");
    assert_eq!(cards[1].0, "2. Two, needs you, Push?, Built it");
    let mut height = |card| home.bounds(card).size.height;
    let (one, two) = (
        height("command-center-card-0"),
        height("command-center-card-1"),
    );
    assert_eq!(two - one, px(16.), "a line less: {one:?} {two:?}");
}

/// Choosing a session elsewhere brings its card in sight.
#[gpui::test]
fn the_chosen_session_comes_in_sight(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 60);
    home.click("command-center-fold-A");
    home.redraw();
    assert!(!home.shows("command-center-card-62"));
    home.ask(THREE, "t", confirm());
    home.click("command-center-row-1");
    home.redraw();
    assert!(home.in_sight("command-center-card-62"));
}

/// A screen that closes over it gives the keyboard back to the map, where the
/// arrows were.
#[gpui::test]
fn the_map_gets_the_keyboard_back(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.keys("tab tab tab tab down");
    assert_eq!(home.active(), "Two, idle");
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        ws.open_explorer(window, cx)
    });
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        ws.close_overlay(window, cx)
    });
    home.keys("down");
    assert_eq!(home.active(), "Three, idle");
}

/// What the pointer held in its place is free once it leaves the map, or the
/// window, without waiting for anything else to change.
#[gpui::test]
fn a_row_is_free_once_the_pointer_leaves(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 10);
    let held = |home: &mut Home, id: &str| {
        home.ask(ONE, id, write("Name it"));
        home.redraw();
        home.point_at("command-center-card-0");
        home.answered_there(ONE, id, "x");
        home.redraw();
        assert!(home.shows("command-center-card-0"), "under the pointer");
    };
    held(&mut home, "o");
    let at = home.bounds("command-center-message").center();
    home.cx
        .simulate_mouse_move(at, None::<gpui_kit::MouseButton>, Modifiers::none());
    home.cx.run_until_parked();
    assert!(!home.shows("command-center-card-0"), "out of the map");

    held(&mut home, "o2");
    let position = home.bounds("command-center-card-0").center();
    home.cx.simulate_event(gpui_kit::MouseExitEvent {
        position,
        ..Default::default()
    });
    home.cx.run_until_parked();
    assert!(!home.shows("command-center-card-0"), "out of the window");
}

/// The second click of a double one on a card chooses nothing else, whatever
/// the first one brought under it.
#[gpui::test]
fn a_double_click_on_a_card_chooses_once(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 30);
    home.click("command-center-fold-A");
    home.cx.simulate_resize(size(px(700.), px(700.)));
    for _ in 0..3 {
        home.redraw();
    }
    home.wheel("command-center-panel", -100.);
    let at = home.bounds("command-center-card-6").center();
    home.double_click("command-center-card-6");
    home.redraw();
    assert_eq!(home.talks_to(), "Quiet 4");
    let others = [
        "command-center-card-1",
        "command-center-card-2",
        "command-center-card-3",
        "command-center-card-4",
        "command-center-card-5",
    ];
    let under = others.map(|card| home.bounds(card).contains(&at));
    assert!(under.contains(&true), "no other card came under it");
}

/// In one column, choosing a card shows the answers over the map, however
/// much room they take.
#[gpui::test]
fn choosing_in_a_column_goes_up_to_the_answers(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.said(TWO, &"A line\n".repeat(9));
    home.cx.simulate_resize(size(px(700.), px(700.)));
    for _ in 0..3 {
        home.redraw();
    }
    let talk = home.bounds("command-center-talk");
    home.click("command-center-card-1");
    home.redraw();
    home.redraw();
    assert_eq!(home.bounds("command-center-talk"), talk);
}

/// With no session there is only the field: no empty map.
#[gpui::test]
fn with_no_session_there_is_no_map(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    assert!(home.shows("command-center-map"));
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        for space in &mut ws.spaces {
            space.tabs.clear();
        }
        ws.show_command_center(window, cx);
    });
    home.redraw();
    assert!(!home.shows("command-center-map"));
    assert!(!home.shows("command-center-panel"));
    assert!(home.shows("command-center-message"));
}
