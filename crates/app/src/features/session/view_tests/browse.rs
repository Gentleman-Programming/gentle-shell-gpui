use super::*;
use pi_rpc::Incoming;

fn conversation(cx: &mut TestAppContext) -> (Entity<SessionView>, &mut VisualTestContext) {
    let (view, cx) = rooted_tab(cx);
    let messages = (0..100)
        .map(|n| json!({"role": "user", "content": format!("message {n}")}))
        .collect::<Vec<_>>();
    view.update_in(cx, |view, window, cx| {
        view.enable_test_composer(cx);
        view.transcript.load_messages(&messages);
        view.sync_view(cx);
        view.focus_composer(window, cx);
    });
    cx.run_until_parked();
    cx.simulate_input("draft");
    (view, cx)
}

#[gpui::test]
fn alt_v_browses_the_transcript_while_the_reply_streams(cx: &mut TestAppContext) {
    let (view, cx) = conversation(cx);
    let state = view.read_with(cx, |view, _| view.list.state());
    // A step can stay within a tall row or cross into another virtual row.
    let position = || {
        let top = state.logical_scroll_top();
        (top.item_ix, top.offset_in_item)
    };
    cx.simulate_keystrokes("alt-v");
    let start = position();
    cx.simulate_keystrokes("k");
    let earlier = position();
    assert!(earlier < start, "k must scroll toward older messages");

    view.update_in(cx, |view, window, cx| {
        let events = [
            json!({"type": "message_start", "message": {"role": "assistant", "content": []}}),
            json!({"type": "message_update", "assistantMessageEvent": {
                "type": "text_start", "contentIndex": 0
            }}),
            json!({"type": "message_update", "assistantMessageEvent": {
                "type": "text_delta", "contentIndex": 0, "delta": "new output\n".repeat(30)
            }}),
        ];
        view.handle_batch(events.into_iter().map(Incoming::Event), window, cx);
    });
    cx.run_until_parked();
    assert_eq!(position(), earlier, "output must not pull the reader down");
    cx.simulate_keystrokes("j");
    assert!(position() > earlier, "j must scroll toward newer messages");
}

#[gpui::test]
fn escape_from_browse_returns_typing_to_the_untouched_draft(cx: &mut TestAppContext) {
    let (view, cx) = conversation(cx);
    let composer = view.read_with(cx, |view, _| view.composer());
    let draft = |cx: &mut VisualTestContext| composer.read_with(cx, |c, _| c.value().to_string());

    cx.simulate_keystrokes("j k");
    assert_eq!(draft(cx), "draftjk");
    cx.simulate_keystrokes("alt-v k j");
    assert_eq!(draft(cx), "draftjk", "browse keys must not edit the draft");
    cx.simulate_keystrokes("escape k j");
    assert_eq!(draft(cx), "draftjkkj");
}

#[gpui::test]
fn browse_jumps_pages_and_returns_to_insert(cx: &mut TestAppContext) {
    let (view, cx) = conversation(cx);
    let state = view.read_with(cx, |view, _| view.list.state());
    cx.simulate_keystrokes("alt-v g g");
    assert!(drawn(cx, "browse-mode"));
    assert!(state.logical_scroll_top().item_ix <= 1);
    cx.simulate_keystrokes("pagedown");
    let page = state.logical_scroll_top().item_ix;
    assert!(page > 1);
    cx.simulate_keystrokes("pageup");
    assert!(state.logical_scroll_top().item_ix < page);
    cx.simulate_keystrokes("shift-g");
    assert!(state.is_following_tail());
    cx.simulate_keystrokes("i j");
    assert!(!drawn(cx, "browse-mode"));
    let composer = view.read_with(cx, |view, _| view.composer());
    assert_eq!(
        composer.read_with(cx, |c, _| c.value().to_string()),
        "draftj"
    );
}
