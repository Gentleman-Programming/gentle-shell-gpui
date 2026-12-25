//! S27: a subagent can be chosen, to know what it needs, what it was asked,
//! what it did and what came of it, and to write about it to its session.

use super::*;

impl Home {
    /// `n`'s subagents, whole: what the widget says of each one.
    fn agents_say(&mut self, n: usize, tasks: Value) {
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

    /// The subagent a screen reader finds as chosen in the map.
    fn chosen_agent(&mut self) -> Vec<String> {
        let agents = self.heard_of("command-center-map-agent").into_iter();
        let chosen = agents.filter(|(_, chosen)| *chosen);
        chosen.map(|(label, _)| label).collect()
    }
}

fn tool(name: &str, args: Value, running: bool) -> Value {
    json!({"kind": "tool", "name": name, "args": args.to_string(), "running": running,
        "isError": false, "output": ""})
}

/// Two workers, the older one waiting for its session, and one that failed.
fn three() -> Value {
    let question = "Which of the two parsers do I keep?";
    json!([
        {"summary": {"id": "b", "agent": "worker", "label": "Write the tests",
            "prompt": "Write the tests of the parser", "status": "completed", "createdAt": 20},
         "thread": {"dropped": 0, "items": [
            tool("edit", json!({"path": "parser.rs"}), false),
            tool("bash", json!({"command": "cargo test"}), false),
            {"kind": "text", "text": "All **12** pass."},
         ]}},
        {"summary": {"id": "a", "agent": "worker", "label": "Compare the parsers",
            "prompt": "Compare both parsers and say which one to keep", "status": "waiting",
            "createdAt": 10},
         "thread": {"dropped": 3, "items": [
            tool("read", json!({"path": "old.rs"}), false),
            tool("subagent_parent_message", json!({"kind": "query", "message": question}), true),
         ]}},
        {"summary": {"id": "c", "agent": "verify", "status": "failed", "prompt": "Check it all",
            "createdAt": 30, "error": "529 overloaded"},
         "thread": {"dropped": 0, "items": []}},
    ])
}

/// A click on a subagent chooses it, for the map, the menu and the field, and
/// its panel tells what it is about. Its session is a click away.
#[gpui::test]
fn a_subagent_tells_what_it_is_about(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.works(THREE);
    home.agents_say(THREE, three());
    home.types("half a thought");
    home.click("command-center-agent-2-1");
    home.redraw();
    assert_eq!(home.message(), "half a thought");
    assert_eq!(home.talks_to(), "Three ↳ worker 1");
    assert_eq!(home.chosen_agent().len(), 1);
    assert!(home.chosen_agent()[0].starts_with("worker 1, Compare the parsers"));
    home.says("Tell Three something about this subagent");
    home.says("Subagent of Three");
    home.says("It asked Three and waits for the answer");
    home.says("Which of the two parsers do I keep?");
    home.says("Compare both parsers and say which one to keep");
    home.says("Read old.rs");
    home.says("Only its latest steps are here");
    home.quiet_about("Its result");

    home.click("command-center-agent-2-0");
    home.redraw();
    assert_eq!(home.talks_to(), "Three ↳ worker 2");
    home.says("Nothing. It finished.");
    home.says("Edit parser.rs");
    home.says("Its result");
    home.says("All 12 pass.");

    home.click("command-center-agent-2-2");
    home.redraw();
    assert_eq!(home.talks_to(), "Three ↳ verify");
    home.says("Why it failed");
    home.says("529 overloaded");
    home.says("There is nothing to read of what it did");
    home.click("command-center-see-session");
    home.redraw();
    assert_eq!(home.talks_to(), "Three");
    assert!(home.chosen_agent().is_empty());
    home.quiet_about("Why it failed");
}

/// The menu has them under their session, and choosing one shows it in the
/// map even among the ones its card counts. The chosen one again leaves it.
#[gpui::test]
fn the_menu_and_the_map_choose_the_same_subagent(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    let ids: Vec<String> = (0..9).map(|n| format!("s{n}")).collect();
    let agents: Vec<_> = ids
        .iter()
        .map(|id| (id.as_str(), id.as_str(), "running"))
        .collect();
    home.subagents(THREE, &agents);
    home.target("command-center-target-2-7");
    home.redraw();
    assert_eq!(home.talks_to(), "Three ↳ explore 8");
    assert!(home.chosen_agent()[0].starts_with("explore 8, s7"));
    home.click("command-center-agent-2-7");
    home.redraw();
    assert_eq!(home.talks_to(), "New session in A");
    // By the keys, which stay on it.
    home.click("command-center-message");
    home.keys("tab tab tab tab home down down enter");
    home.redraw();
    assert_eq!(home.talks_to(), "Three ↳ explore 2");
    assert!(
        home.active().starts_with("explore 2, s1"),
        "{}",
        home.active()
    );
    home.keys("escape");
    assert_eq!(home.talks_to(), "New session in A");
}

/// What is written goes to its session, naming it, which the screen says
/// before and after. It never answers what that session asks.
#[gpui::test]
fn writing_about_a_subagent_goes_to_its_session(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.works(THREE);
    home.agents_say(THREE, three());
    home.click("command-center-agent-2-1");
    home.redraw();
    home.says("It only listens to Three");
    home.types("keep the new one");
    home.keys("enter");
    let about = "About your subagent worker 1 (Compare the parsers): keep the new one";
    assert_eq!(home.sent(THREE, 1), [json!(about)]);
    home.says("Sent to Three, about worker 1");
    assert_eq!(home.message(), "");

    home.ask(THREE, "w", write("Name it"));
    home.redraw();
    home.says("doesn't answer the question Three has for you");
    home.types("and hurry");
    home.keys("enter");
    let sent = home.sent(THREE, 2);
    let about = "About your subagent worker 1 (Compare the parsers): and hurry";
    assert_eq!(sent[1..], [json!(about)]);
    home.says("Its question still waits for your answer");
    home.click("command-center-sent-answer");
    home.types("Rosa");
    home.keys("enter");
    assert_eq!(home.sent(THREE, 3)[2..], [json!(["w", "Rosa"])]);
}

/// One that its session no longer lists stays, with the last that was known.
#[gpui::test]
fn a_subagent_that_goes_is_still_read(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.works(THREE);
    home.agents_say(THREE, three());
    home.click("command-center-agent-2-0");
    // A session keeps the last 50 that finished.
    let ids: Vec<String> = (0..55).map(|n| format!("s{n}")).collect();
    let agents: Vec<_> = ids
        .iter()
        .map(|id| (id.as_str(), id.as_str(), "completed"))
        .collect();
    home.subagents(THREE, &agents);
    home.says("Three no longer lists this subagent");
    home.says("worker 2, Write the tests");
    assert_eq!(home.talks_to(), "Three ↳ worker 2");
}
