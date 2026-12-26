//! The folded task island floats over the top of the conversation, which
//! leaves it room there: at its start, nothing is under it.

use gentle_core::tools::TodoTask;
use gpui_kit::{
    Entity, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point, px, size,
};

use super::super::SessionView;
use super::{drawn, tab};

const ISLAND: &str = "todo-island";
const FIRST: &str = "user-text-0";

fn tasks(view: &Entity<SessionView>, cx: &mut VisualTestContext, titles: &[&str]) {
    let tasks = titles
        .iter()
        .map(|title| TodoTask {
            title: title.to_string(),
            status: "pending".into(),
            note: None,
        })
        .collect();
    view.update(cx, |view, cx| {
        view.apply_todo(tasks, cx);
        cx.notify();
    });
}

/// Frames until the conversation has the room the island asks for.
fn settle(cx: &mut VisualTestContext) {
    for _ in 0..4 {
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx));
    }
}

#[gpui::test]
fn the_first_message_starts_under_the_task_island(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    cx.simulate_resize(size(px(700.), px(800.)));
    view.update(cx, |view, cx| {
        // Ready: no "Starting" line pushes the first message down.
        view.enable_test_composer(cx);
        view.transcript.load_messages(&[
            serde_json::json!({"role": "user", "content": "plan it"}),
            serde_json::json!({"role": "assistant", "stopReason": "stop",
                "content": [{"type": "text", "text": "Done."}]}),
        ]);
        view.sync_view(cx);
        cx.notify();
    });
    settle(cx);
    let top = |cx: &mut VisualTestContext| cx.debug_bounds(FIRST).expect("a message").top();
    let before = top(cx);
    assert!(!drawn(cx, ISLAND));

    tasks(&view, cx, &["Ship", "Read"]);
    settle(cx);
    let island = cx.debug_bounds(ISLAND).expect("the island");
    assert!(
        top(cx) >= island.bottom(),
        "{:?} is under the island, which ends at {:?}",
        top(cx),
        island.bottom()
    );

    // Without the island the room goes with it.
    tasks(&view, cx, &[]);
    settle(cx);
    assert!(!drawn(cx, ISLAND));
    assert_eq!(top(cx), before);
}

/// Whoever is at the start already when the tasks arrive sees the first
/// message too, with no scrolling.
#[gpui::test]
fn the_room_shows_at_the_start_of_a_long_conversation(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    cx.simulate_resize(size(px(700.), px(800.)));
    view.update(cx, |view, cx| {
        view.enable_test_composer(cx);
        let messages: Vec<_> = (0..40)
            .map(|n| serde_json::json!({"role": "user", "content": format!("message {n}")}))
            .collect();
        view.transcript.load_messages(&messages);
        view.sync_view(cx);
        cx.notify();
    });
    settle(cx);
    for _ in 0..20 {
        cx.simulate_event(ScrollEvent {
            position: point(px(350.), px(300.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(2000.))),
            ..Default::default()
        });
        settle(cx);
    }
    let before = cx.debug_bounds(FIRST).expect("the start").top();
    tasks(&view, cx, &["Ship", "Read"]);
    settle(cx);
    let island = cx.debug_bounds(ISLAND).expect("the island").bottom();
    let first = cx.debug_bounds(FIRST).expect("the first message").top();
    assert!(
        first >= island,
        "{first:?} is under the island, which ends at {island:?}"
    );
    // The room goes with the tasks, and the start stays in view.
    tasks(&view, cx, &[]);
    settle(cx);
    assert_eq!(
        cx.debug_bounds(FIRST).expect("the first message").top(),
        before
    );
}
