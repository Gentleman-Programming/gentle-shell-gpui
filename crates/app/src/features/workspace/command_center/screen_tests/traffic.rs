//! What the sessions, their subagents and the user tell each other: S28, a
//! light for each message, and S25, arrows between the sessions that wrote to
//! each other.

use pi_rpc::remote::SNAPSHOT;

use super::*;

impl Home {
    /// Things move, as without the reduced motion of these tests.
    pub(super) fn moving(&mut self) {
        self.cx.update(|_, cx| cx.set_reduce_motion(false));
        self.redraw();
        // Until what came on screen with the change settles.
        self.after(5000);
        self.frames();
    }

    pub(super) fn after(&mut self, millis: u64) {
        let executor = self.cx.executor();
        executor.advance_clock(Duration::from_millis(millis));
        self.cx.run_until_parked();
        self.redraw();
    }

    /// How many frames the window asks for as it is drawn now, once the ones
    /// asked for before came.
    pub(super) fn frames(&mut self) -> usize {
        let next = |home: &mut Self| home.cx.update(|window, cx| window.simulate_next_frame(cx));
        next(self);
        self.redraw();
        next(self)
    }

    /// `n`'s agent calls a tool, or gets what it gave back.
    fn calls(&mut self, n: usize, tool: &str, args: Value) {
        let call = json!({"type": "tool_execution_start", "toolCallId": tool, "toolName": tool,
            "args": args});
        self.feed(n, [event(call)]);
    }

    fn gets(&mut self, n: usize, tool: &str, about: Value) {
        let end = json!({"type": "tool_execution_end", "toolCallId": tool, "toolName": tool,
            "isError": false, "result": {"content": [{"type": "text", "text": "ok"}],
            "details": {"gentleAgents": about}}});
        self.feed(n, [event(end)]);
    }

    /// A message Gentle Shell puts in `n`'s conversation.
    fn hears(&mut self, n: usize, kind: &str, text: &str, about: Value) {
        let message = json!({"role": "custom", "customType": kind, "content": text,
            "details": {"gentleAgents": about}});
        self.feed(
            n,
            [event(json!({"type": "message_end", "message": message}))],
        );
    }

    /// `n`'s conversation comes whole, as Pi's session `id`.
    fn attached_to(&mut self, n: usize, id: &str, messages: Value) {
        let snapshot = json!({"type": SNAPSHOT, "messages": messages, "state": {"sessionId": id}});
        self.feed(n, [event(snapshot)]);
    }

    /// The last message, as a screen reader hears it.
    #[track_caller]
    fn latest(&mut self) -> String {
        self.redraw();
        self.labels("command-center-latest").remove(0)
    }

    /// ONE and TWO are Pi's sessions "s1" and "s2".
    fn pair(cx: &mut TestAppContext) -> Self {
        let mut home = Self::new(cx);
        home.attached_to(ONE, "s1", json!([]));
        home.attached_to(TWO, "s2", json!([]));
        home.titled(ONE, "One");
        home.titled(TWO, "Two");
        home
    }

    fn writes(&mut self, text: &str, to: &str, id: &str) {
        self.calls(ONE, "orchestrator_send_message", json!({"message": text}));
        let about = json!({"messageId": id, "senderSessionId": "s1", "recipientSessionId": to,
            "message": text, "recipientLabel": "Far away"});
        self.gets(ONE, "orchestrator_send_message", about);
        self.redraw();
    }
}

/// S28: the light goes down the line that joins a session and its subagent,
/// and there it says who and what. Then nothing asks for a frame, and the last
/// message stays written.
#[gpui::test]
fn a_light_goes_with_what_a_session_tells_its_subagent(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.moving();
    assert_eq!(home.frames(), 0);
    home.calls(
        THREE,
        "subagent_run",
        json!({"agent": "explore", "task": "Look at the parser"}),
    );
    home.redraw();
    assert!(!home.shows("command-center-light-0"), "nobody has it yet");
    home.subagents(THREE, &[("a", "Parser", "completed")]);
    // Its session is a card for it: choosing it.
    home.target("command-center-target-2");
    home.redraw();
    let from = home.bounds("command-center-light-0").center();
    let card = home.bounds("command-center-card-2");
    let agent = home.bounds("command-center-agent-2-0");
    assert!(
        (from.y - card.bottom()).abs() <= px(1.),
        "{from:?} {card:?}"
    );
    assert!(home.frames() > 0);
    home.after(300);
    let there = home.bounds("command-center-light-0").center();
    assert!(there.y > from.y && there.y <= agent.center().y + px(1.));
    assert!(!home.shows("command-center-told-0"));
    home.after(130);
    assert!(!home.shows("command-center-light-0"));
    let shines = home.bounds("command-center-shine-0");
    assert_eq!(shines, agent);
    assert!(home.shows("command-center-told-0"));
    assert_eq!(home.latest(), "Three to Explore: Look at the parser");
    home.after(230);
    assert!(!home.shows("command-center-shine-0"));
    assert!(home.shows("command-center-told-0"), "to be read");
    assert_eq!(home.frames(), 0, "and nothing moves");
    home.after(2400);
    assert!(!home.shows("command-center-told-0"));
    assert_eq!(home.latest(), "Three to Explore: Look at the parser");
    // The last one leads to who got it.
    home.click("command-center-latest");
    home.redraw();
    assert_eq!(home.talks_to(), "Three ↳ Explore");
}

/// Every direction: what the user sends or answers, and what a subagent asks
/// and ends with. With reduced motion it says the same at once, and nothing
/// moves.
#[gpui::test]
fn every_message_is_told_without_motion_too(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.target("command-center-target-0");
    home.types("fix the build");
    home.keys("enter");
    assert_eq!(home.latest(), "You to One: fix the build");
    assert!(home.shows("command-center-told-0"));
    assert!(!home.shows("command-center-light-0"));
    assert_eq!(home.frames(), 0);

    home.ask(ONE, "o", select(&["Here", "There"]));
    home.keys("escape");
    home.click("command-center-row-1");
    home.click("command-center-option-0");
    assert_eq!(home.latest(), "You to One: Here");

    home.works(THREE);
    home.subagents(THREE, &[("a", "Parser", "running")]);
    let asks = json!({"taskId": "a", "agent": "explore", "kind": "query", "requestId": "q"});
    let text = "Subagent explore asks:\nTask ID: a\nRequest ID: q\nQuestion: Which parser?";
    home.hears(THREE, "gentle-agents.message", text, asks);
    assert_eq!(home.latest(), "Explore to Three: Which parser?");
    home.calls(
        THREE,
        "subagent_reply",
        json!({"task_id": "a", "request_id": "q", "message": "The new one"}),
    );
    home.gets(THREE, "subagent_reply", json!(null));
    assert_eq!(home.latest(), "Three to Explore: The new one");
    let ends = |status: &str| json!({"taskId": "a", "agent": "explore", "status": status});
    let text = "Subagent explore (task a, \"Parser\") finished.\n\nAll 12 pass";
    home.hears(THREE, "gentle-agents.result", text, ends("completed"));
    assert_eq!(home.latest(), "Explore to Three: All 12 pass");
}

/// Nothing comes from a conversation that is loaded, nor again once it
/// reconnects, and a session that only read another told it nothing.
#[gpui::test]
fn history_lights_nothing(cx: &mut TestAppContext) {
    let mut home = Home::pair(cx);
    let args = json!({"task_id": "a", "message": "Go on"});
    let past = json!([
        {"role": "assistant", "content": [{"type": "toolCall", "id": "c",
            "name": "subagent_send_message", "arguments": args}]},
        {"role": "toolResult", "toolCallId": "c", "toolName": "subagent_send_message",
            "content": [{"type": "text", "text": "ok"}]},
        {"role": "custom", "customType": "gentle-agents.result", "content": "All pass",
            "details": {"gentleAgents": {"taskId": "a", "status": "completed"}}},
    ]);
    home.attached_to(THREE, "s3", past);
    home.subagents(THREE, &[("a", "Parser", "completed")]);
    home.calls(
        ONE,
        "orchestrator_consult",
        json!({"recipient_session_id": "s2"}),
    );
    home.gets(
        ONE,
        "orchestrator_consult",
        json!({"senderSessionId": "s1"}),
    );
    // Launched before the connection went, and there after it.
    home.calls(
        TWO,
        "subagent_run",
        json!({"agent": "explore", "task": "Look"}),
    );
    home.attached_to(TWO, "s2", json!([]));
    home.subagents(TWO, &[("b", "Look", "running")]);
    home.redraw();
    assert!(!home.shows("command-center-latest"));
    assert!(!home.shows("command-center-told-0"));
}

/// S25: an arrow joins two sessions that wrote to each other, which both have
/// a card, and says what. In one column their cards say it.
#[gpui::test]
fn an_arrow_joins_two_sessions_that_wrote(cx: &mut TestAppContext) {
    let mut home = Home::pair(cx);
    assert!(!home.shows("command-center-card-0"), "they are idle");
    home.writes("The memory code is yours", "s2", "m");
    // The other end tells the same.
    let about = json!({"senderSessionId": "s1", "recipientSessionId": "s2",
        "correlationId": "m", "message": "The memory code is yours"});
    home.hears(
        TWO,
        "gentle-agents.orchestrator-message",
        "Session message",
        about,
    );
    home.redraw();
    let (one, two) = (
        home.bounds("command-center-card-0"),
        home.bounds("command-center-card-1"),
    );
    let arrow = home.bounds("command-center-arrow-0");
    assert!(arrow.left() >= one.right() && arrow.right() <= two.left());
    assert!(!home.shows("command-center-arrow-1"));
    assert_eq!(
        home.labels("command-center-arrow"),
        ["One to Two: The memory code is yours"]
    );
    assert!(home.bounds("command-center-told-0").bottom() <= two.top());
    home.after(3000);
    assert!(!home.shows("command-center-told-0"), "it was one message");
    assert!(home.shows("command-center-arrow-0"), "it stays");
    // A new session gets its name later.
    home.titled(ONE, "First");
    assert_eq!(home.latest(), "First to Two: The memory code is yours");
    home.titled(ONE, "One");

    home.cx.simulate_resize(size(px(440.), px(2000.)));
    home.redraw();
    home.redraw();
    assert!(!home.shows("command-center-arrow-0"));
    home.says("One, idle, A, → Two: The memory code is yours");
    home.says("Two, idle, A, ← One: The memory code is yours");
}

/// Who isn't on the map gets no arrow and no light: the one that is says it.
#[gpui::test]
fn a_session_says_what_it_told_one_that_is_not_here(cx: &mut TestAppContext) {
    let mut home = Home::pair(cx);
    home.works(ONE);
    home.writes("Tell me when it ends", "s9", "m");
    assert!(!home.shows("command-center-arrow-0"));
    assert!(!home.shows("command-center-told-0"));
    home.says("One, working, A, → Far away: Tell me when it ends");
    assert_eq!(home.latest(), "One to Far away: Tell me when it ends");
}

/// With 40 quiet sessions and nothing told, the screen asks for no frame, and
/// a light moves nothing the user looks at.
#[gpui::test]
fn a_quiet_map_asks_for_no_frames(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 40);
    home.moving();
    let line = home.bounds("command-center-fold-here");
    home.unfold();
    // Even when the frames of what unfolds don't come.
    home.after(5000);
    assert_eq!(home.bounds("command-center-fold-here"), line);
    home.frames();
    assert_eq!(home.frames(), 0);
    home.cx.simulate_resize(size(px(1500.), px(600.)));
    home.wheel("command-center-map-rows", -200.);
    let at = home.bounds("command-center-pill-30");
    home.hears(
        THREE,
        "gentle-agents.orchestrator-message",
        "Session message",
        json!({"senderSessionId": "s9", "correlationId": "m", "message": "Hi"}),
    );
    home.after(100);
    assert_eq!(home.bounds("command-center-pill-30"), at);
}
