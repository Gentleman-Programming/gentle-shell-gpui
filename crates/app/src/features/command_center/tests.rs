use std::collections::HashMap;

use super::{CommandCenter, Note, SessionEntry, SessionKey, SessionState, SessionView, Site};
use gpui_kit::{AppContext as _, Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use pi_rpc::{Incoming, UiMethod, UiRequest};
use serde_json::json;

fn rooted(cx: &mut TestAppContext) -> (Entity<CommandCenter>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let mut built = None;
    let (_root, cx) = cx.add_window_view(|window, cx| {
        let center = cx.new(|cx| CommandCenter::new(window, cx));
        built = Some(center.clone());
        gpui_kit::base::Root::new(center, window, cx)
    });
    let center = built.expect("the Command center was built");
    cx.simulate_resize(size(px(1500.), px(1000.)));
    (center, cx)
}

fn question() -> UiRequest {
    UiRequest {
        id: "confirm".into(),
        timeout: None,
        method: UiMethod::Confirm {
            title: "Deploy?".into(),
            message: "Deploy to staging".into(),
        },
    }
}

#[gpui::test]
fn hidden_notice_stays_unread_until_the_panel_shows_it(cx: &mut TestAppContext) {
    let (center, cx) = rooted(cx);
    let [one, two] = cx.update(|window, cx| {
        [1, 2].map(|_| cx.new(|cx| SessionView::new(std::env::temp_dir(), None, window, cx, false)))
    });
    let a = SessionKey::Pane(1);
    let b = SessionKey::Pane(2);
    center.update_in(cx, |center, window, cx| {
        let workspace = Site::folder("a".into(), "A".into(), "/a");
        let entries = [(a.clone(), "One"), (b.clone(), "Two")].map(|(key, title)| SessionEntry {
            key,
            title: title.into(),
            machine: None,
            workspace: workspace.clone(),
            state: SessionState::Working,
            failure: None,
            running_subagents: 0,
            subagents: 0,
            asked_at: None,
            since: None,
            about: vec![],
        });
        center.sync(
            entries.into(),
            HashMap::from([(a.clone(), one.downgrade()), (b.clone(), two.downgrade())]),
            HashMap::new(),
            (vec![workspace], 0),
            vec![],
            cx,
        );
        center.choose(Some(a.clone()), window, cx);
    });
    cx.run_until_parked();
    let drawer = cx.debug_bounds("command-center-drawer").unwrap();
    cx.simulate_click(drawer.center(), Modifiers::none());
    cx.run_until_parked();
    assert!(!center.read_with(cx, |center, _| center.panel_visible()));
    let card = cx.debug_bounds("command-center-card-0").unwrap();
    center.update_in(cx, |center, window, cx| {
        let tool = "orchestrator_send_message";
        let events = ["s2", "s3"].into_iter().flat_map(|id| {
            let about = json!({"messageId": id, "senderSessionId": "s1",
                "recipientSessionId": id, "message": "Ready"});
            [
                Incoming::Event(json!({"type": "tool_execution_start", "toolCallId": id,
                    "toolName": tool, "args": {"recipient_session_id": id, "message": "Ready"}})),
                Incoming::Event(json!({"type": "tool_execution_end", "toolCallId": id,
                    "toolName": tool, "isError": false, "result": {"content": [],
                    "details": {"gentleAgents": about}}})),
            ]
        });
        one.update(cx, |agent, cx| agent.handle_batch(events, window, cx));
        assert!(!center.notices_on_cards(cx).contains_key(&a));
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(cx.debug_bounds("command-center-card-0"), Some(card));
    center.update_in(cx, |center, window, cx| {
        center.choose(Some(b.clone()), window, cx);
        assert_eq!(
            center.notices_on_cards(cx).get(&a).map(String::as_str),
            Some("Told 2")
        );
    });
    cx.run_until_parked();
    center.update_in(cx, |center, window, cx| {
        // A question lets the panel show the conversation without starting a backend.
        one.update(cx, |agent, cx| {
            agent.handle_batch([Incoming::Ui(question())], window, cx);
        });
        center.choose(Some(a.clone()), window, cx);
        assert!(center.panel_visible());
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("command-center-notice-to-0").is_some());
    assert!(cx.debug_bounds("command-center-notice-to-1").is_some());
    center.update_in(cx, |center, window, cx| {
        center.choose(Some(b), window, cx);
        assert!(!center.notices_on_cards(cx).contains_key(&a));
    });
}

#[gpui::test]
fn answer_reopens_hidden_context_and_focuses_the_question(cx: &mut TestAppContext) {
    let (center, cx) = rooted(cx);
    let agent = cx.update(|window, cx| {
        cx.new(|cx| SessionView::new(std::env::temp_dir(), None, window, cx, false))
    });
    let key = SessionKey::Pane(1);
    center.update_in(cx, |center, window, cx| {
        let workspace = Site::folder("a".into(), "A".into(), "/a");
        center.sync(
            vec![SessionEntry {
                key: key.clone(),
                title: "One".into(),
                machine: None,
                workspace: workspace.clone(),
                state: SessionState::NeedsYou,
                failure: None,
                running_subagents: 0,
                subagents: 0,
                asked_at: None,
                since: None,
                about: vec![],
            }],
            HashMap::from([(key.clone(), agent.downgrade())]),
            HashMap::new(),
            (vec![workspace], 0),
            vec![],
            cx,
        );
        center.choose(Some(key.clone()), window, cx);
        let question = question();
        agent.update(cx, |agent, cx| {
            agent.handle_batch([Incoming::Ui(question)], window, cx);
        });
        center.note = Some(Note {
            to: Some(key),
            ..Note::said("Sent".into())
        });
    });
    cx.run_until_parked();
    let drawer = cx.debug_bounds("command-center-drawer").unwrap();
    cx.simulate_click(drawer.center(), Modifiers::none());
    cx.run_until_parked();
    assert!(!center.read_with(cx, |center, _| center.panel_visible()));
    let answer = cx.debug_bounds("command-center-sent-answer").unwrap();
    cx.simulate_click(answer.center(), Modifiers::none());
    cx.run_until_parked();
    assert!(cx.debug_bounds("command-center-yes").is_some());
    center.update_in(cx, |center, window, _| {
        assert!(center.panel_focus.is_focused(window));
    });
}
