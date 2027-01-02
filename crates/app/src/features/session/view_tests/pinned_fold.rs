//! A session too narrow for the conversation and the pinned panel: the panel
//! folds to a button that opens it over the conversation.

use gentle_core::todo_view::TodoStyle;
use gentle_core::transcript::{Block, Item, ToolStatus};
use gpui_kit::base::TextSelection;
use gpui_kit::{
    Entity, Modifiers, Pixels, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point,
    px,
};
use serde_json::{Value, json};

use super::super::SessionView;
use super::pinned_width::{bounds, data_dir, resize, settings, settle, start};
use super::{SizedSession, click, drawn, press_escape};

const PANEL: &str = "genui-pinned";
const TOGGLE: &str = "genui-pinned-toggle";
const CHAT: &str = super::super::view::DROP_TARGET;

/// A narrow session (500 px) with a long checklist and a second surface
/// pinned, the escape key bound as in the app.
fn narrow<'a>(
    cx: &'a mut TestAppContext,
    dir: &std::path::Path,
) -> (
    Entity<SizedSession>,
    Entity<SessionView>,
    &'a mut VisualTestContext,
) {
    let (root, cx) = start(cx, dir, 500.);
    let view = root.read_with(cx, |root, _| root.session.clone());
    let items: Vec<Value> = (0..60)
        .map(|i| json!({"id": format!("i{i}"), "text": format!("Item {i}")}))
        .collect();
    cx.update(|_, cx| {
        cx.bind_keys([gpui_kit::KeyBinding::new(
            "escape",
            super::super::Abort,
            Some(super::super::CONTEXT),
        )])
    });
    view.update(cx, |view, cx| {
        for (id, items) in [("plan", json!(items)), ("other", json!(["Two"]))] {
            view.transcript.items.push(Item::Tool {
                call_id: format!("call-{id}-2"),
                name: gentle_core::genui::TOOL.into(),
                args: json!({"action": "show", "id": id, "kind": "checklist"}),
                status: ToolStatus::Done,
                output: String::new(),
                images: Vec::new(),
                details: json!({"id": id, "version": 2, "kind": "checklist",
                    "title": id, "spec": {"items": items}}),
                duration_ms: None,
            });
        }
        view.transcript.touch_all();
        view.sync_view(cx);
        view.genui.pin("other", true, None, cx);
        view.genui.pin("plan", true, None, cx);
        cx.notify();
    });
    settle(cx);
    (root, view, cx)
}

fn give_a_task(view: &Entity<SessionView>, cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| {
        view.apply_todo(
            vec![gentle_core::tools::TodoTask {
                title: "A task".into(),
                status: "pending".into(),
                note: None,
            }],
            cx,
        )
    });
}

fn wheel(cx: &mut VisualTestContext, at: gpui_kit::Point<Pixels>, y: f32) {
    cx.simulate_event(ScrollEvent {
        position: at,
        delta: ScrollDelta::Pixels(point(px(0.), px(y))),
        ..Default::default()
    });
    settle(cx);
}

/// `key` pressed and let go, which is what clicks a focused button.
fn press(cx: &mut VisualTestContext, key: &'static str) {
    cx.simulate_keystrokes(key);
    cx.simulate_event(gpui_kit::KeyUpEvent {
        keystroke: gpui_kit::Keystroke::parse(key).unwrap(),
    });
    settle(cx);
}

#[gpui::test]
fn the_panel_folds_only_under_both_minimums(cx: &mut TestAppContext) {
    let dir = data_dir("fold", Some(r#"{"genuiPinnedWidth": 760}"#));
    let (root, cx) = start(cx, &dir, 1400.);
    // Within a pixel: layout lands on whole ones.
    for scale in [0.8, 1., 1.5] {
        cx.update(|window, _| window.set_rem_size(px(16. * scale)));
        for width in [900., 619., 620., 400., 621., 618.] {
            resize(&root, cx, width * scale);
            let chat = bounds(cx, CHAT).size.width.as_f32();
            if width < 620. {
                assert!(!drawn(cx, PANEL), "{width} at {scale}: no panel beside");
                assert!((chat - width * scale).abs() < 1., "{chat}: all the width");
                assert!(drawn(cx, TOGGLE), "{width} at {scale}: the button");
            } else {
                let panel = bounds(cx, PANEL).size.width.as_f32();
                assert!((panel - (width - 320.) * scale).abs() < 1., "{panel}");
                assert!((chat - 320. * scale).abs() < 1., "{chat}");
                assert!(!drawn(cx, TOGGLE), "{width} at {scale}: no button");
            }
        }
    }
    assert_eq!(settings(&dir), Some(json!({"genuiPinnedWidth": 760})));
    let _ = std::fs::remove_dir_all(dir);
}

/// The button is clear of the messages, the composer and the task island,
/// says what it does and how many surfaces there are, and the keyboard
/// reaches it.
#[gpui::test]
fn the_button_covers_nothing_and_answers_the_keyboard(cx: &mut TestAppContext) {
    let dir = data_dir("button", None);
    let (root, view, cx) = narrow(cx, &dir);
    give_a_task(&view, cx);
    cx.update(|_, cx| super::super::todo_style::set_test_style(TodoStyle::Island, cx));
    for (scale, width) in [(1., 500.), (1., 320.), (1.5, 320.), (0.8, 400.)] {
        cx.update(|window, _| window.set_rem_size(px(16. * scale)));
        resize(&root, cx, width);
        let toggle = bounds(cx, TOGGLE);
        let chat = bounds(cx, CHAT);
        assert!(toggle.right() <= chat.right() && toggle.left() > chat.center().x);
        let island = bounds(cx, "todo-island");
        let messages = bounds(cx, "transcript-area").top();
        assert!(messages >= island.bottom(), "{width} at {scale}");
        if width / scale >= 400. {
            // One strip holds both.
            assert!(messages - chat.top() < px(60. * scale), "{messages:?}");
        }
        let others = ["transcript-area", "composer-box"].map(|name| bounds(cx, name));
        for other in others.into_iter().chain([island]) {
            assert!(
                !toggle.intersects(&other),
                "{width} at {scale}: {toggle:?} is over {other:?}"
            );
        }
    }
    cx.update(|window, _| window.set_rem_size(px(16.)));
    resize(&root, cx, 500.);

    // Tab reaches it, Enter opens and closes, the focus staying on it.
    let focused = |cx: &mut VisualTestContext| {
        view.update_in(cx, |view, window, _| view.genui.toggle_focused(window))
    };
    for _ in 0..40 {
        if focused(cx) {
            break;
        }
        cx.update(|window, cx| window.focus_next(cx));
        settle(cx);
    }
    assert!(focused(cx), "Tab never reached the button");
    press(cx, "enter");
    assert!(drawn(cx, PANEL));
    assert!(focused(cx));
    press(cx, "enter");
    assert!(!drawn(cx, PANEL));

    // What a screen reader gets, with the surfaces' own rows scrolled away:
    // two pinned ones on screen share an id (`genui-unpin-here`), which a
    // debug build stops on.
    view.update(cx, |view, cx| {
        view.transcript.items.push(Item::Assistant {
            blocks: vec![Block::Text("the end of it ".repeat(400))],
            streaming: false,
            error: None,
        });
        view.transcript.touch_all();
        view.sync_view(cx);
        cx.notify();
    });
    assert!(!drawn(cx, "genui-unpin-here"));
    cx.simulate_accessibility_activation();
    settle(cx);
    let node = |cx: &mut VisualTestContext| {
        let tree: Value = cx
            .update(|window, _| window.debug_a11y_tree_json())
            .and_then(|json| serde_json::from_str(&json).ok())
            .expect("an accessibility tree");
        let nodes = tree["nodes"].as_object().unwrap().clone();
        let named = |id: &str| {
            let element = format!("Name(\"{id}\")");
            nodes.values().find(|node| node["element_id"] == *element)
        };
        assert_eq!(
            named(PANEL).is_some() || nodes.values().any(|n| n["aria"]["label"] == "Item 0"),
            nodes
                .values()
                .any(|n| n["aria"]["label"] == "Hide what's pinned (2)"),
            "a folded panel is not there for a screen reader"
        );
        named(TOGGLE).expect("the button's node")["aria"].clone()
    };
    let aria = node(cx);
    assert_eq!(aria["role"], "Button");
    assert_eq!(aria["label"], "Show what's pinned (2)");
    assert_eq!(aria["expanded"], false);
    assert!(drawn(cx, "genui-pinned-count"));

    click(cx, TOGGLE);
    assert_eq!(node(cx)["expanded"], true);
    click(cx, TOGGLE);
    assert_eq!(node(cx)["expanded"], false);

    // One surface needs no count.
    view.update(cx, |view, cx| {
        view.genui.pin("other", false, None, cx);
        cx.notify();
    });
    assert!(!drawn(cx, "genui-pinned-count"));
    assert_eq!(node(cx)["label"], "Show what's pinned");
    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
fn the_button_escape_or_a_click_outside_close_it(cx: &mut TestAppContext) {
    let dir = data_dir("close", None);
    let (_root, view, cx) = narrow(cx, &dir);
    view.update(cx, |view, cx| {
        view.transcript.running = true;
        view.sync_view(cx);
    });
    let at = bounds(cx, TOGGLE).center();
    click(cx, TOGGLE);
    let (panel, chat) = (bounds(cx, PANEL), bounds(cx, CHAT));
    assert_eq!(
        chat.size.width,
        px(500.),
        "the conversation keeps its place"
    );
    assert_eq!((panel.right(), panel.size.width), (px(500.), px(300.)));
    assert!(!drawn(cx, "genui-pinned-resize"), "no divider");
    assert!(bounds(cx, TOGGLE).contains(&at), "the button stays put");
    click(cx, TOGGLE);
    assert!(!drawn(cx, PANEL));

    // Esc closes it, and only that, though a turn runs.
    let stop_armed = |cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| view.live.escape_stop.armed().is_some())
    };
    click(cx, TOGGLE);
    press_escape(cx);
    assert!(!drawn(cx, PANEL));
    assert!(!stop_armed(cx), "closing arms no stop");
    view.update(cx, |view, _| view.live.escape_closed = None);
    press_escape(cx);
    assert!(stop_armed(cx), "closed, Esc means what it meant");

    // A surface's own Esc goes first: it clears its selection.
    click(cx, TOGGLE);
    click(cx, "genui-item-i1");
    press_escape(cx);
    assert!(drawn(cx, PANEL), "the first Esc was the surface's");
    press_escape(cx);
    assert!(!drawn(cx, PANEL));
    assert!(!stop_armed(cx));
    view.update_in(cx, |view, window, cx| {
        let target = view.keyboard_target(cx);
        assert!(target.is_focused(window), "the keyboard is back");
    });

    click(cx, TOGGLE);
    let check = bounds(cx, "genui-item-check-i1").center();
    cx.simulate_click(point(px(60.), px(300.)), Modifiers::none());
    assert!(!drawn(cx, PANEL));

    // Folded, nothing of it answers: not the pointer, not the keyboard.
    cx.simulate_click(check, Modifiers::none());
    for _ in 0..40 {
        cx.update(|window, cx| window.focus_next(cx));
        press(cx, "space");
        view.update_in(cx, |view, window, cx| {
            assert!(!view.genui.pinned_has_focus(window, cx));
            view.genui.set_pinned_open(false);
            cx.notify();
        });
    }
    click(cx, TOGGLE);
    assert!(!drawn(cx, "genui-panel-send"), "nothing was checked");
    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
fn what_happens_inside_stays_inside(cx: &mut TestAppContext) {
    let dir = data_dir("inside", None);
    let (_root, view, cx) = narrow(cx, &dir);
    click(cx, TOGGLE);
    let answer = |cx: &mut VisualTestContext| cx.debug_bounds("answer-0-0").map(|b| b.origin);
    let before = answer(cx);
    // The tabs' blank end, over a line of the answer.
    let blank = point(bounds(cx, PANEL).left() + px(4.), px(300.));
    cx.simulate_click(blank, Modifiers::none());
    wheel(cx, blank, 80.);
    let row = bounds(cx, "genui-item-i1").center();
    wheel(cx, row, -80.);
    assert!(drawn(cx, PANEL), "a click inside doesn't close it");
    assert_eq!(answer(cx), before, "the conversation didn't scroll");
    assert!(bounds(cx, "genui-item-i1").center().y < row.y, "it did");
    let selected = cx.update(TextSelection::selected_text);
    assert_eq!(selected.trim(), "");
    // Beside it the conversation still answers the wheel.
    wheel(cx, point(px(60.), px(300.)), 80.);
    assert_ne!(answer(cx), before);

    click(cx, "genui-pinned-tab-other");
    assert!(drawn(cx, PANEL) && !drawn(cx, "genui-item-i1"));
    // Expanded, a surface takes the conversation's place: nothing over it.
    view.update(cx, |view, cx| {
        view.genui.set_expanded(Some("other".into()), cx);
        cx.notify();
    });
    assert!(!drawn(cx, PANEL) && !drawn(cx, TOGGLE));
    view.update(cx, |view, cx| {
        view.genui.set_expanded(None, cx);
        cx.notify();
    });
    assert!(!drawn(cx, PANEL) && drawn(cx, TOGGLE));

    click(cx, TOGGLE);
    click(cx, "genui-unpin-other");
    assert!(drawn(cx, PANEL), "one is left");
    click(cx, "genui-unpin-plan");
    assert!(!drawn(cx, PANEL) && !drawn(cx, TOGGLE));
    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
fn pinning_opens_it_and_restoring_pins_does_not(cx: &mut TestAppContext) {
    let dir = data_dir("pinning", None);
    let (_root, view, cx) = narrow(cx, &dir);
    let file = dir.join("session.jsonl");
    std::fs::write(&file, "").unwrap();
    view.update(cx, |view, cx| {
        view.genui.pin("other", false, Some(&file), cx);
        view.genui.pin("plan", false, Some(&file), cx);
        cx.notify();
    });
    assert!(!drawn(cx, TOGGLE));
    click(cx, "genui-pin");
    assert!(drawn(cx, PANEL), "what was pinned is in sight");
    click(cx, TOGGLE);

    let pins = json!({"sessions": {file.to_str().unwrap(): ["plan"]}});
    std::fs::write(dir.join("genui-pins.json"), pins.to_string()).unwrap();
    view.update(cx, |view, cx| {
        view.genui.restore_pins(Some(&dir.join("other.jsonl")), cx);
        assert!(view.genui.pins().is_empty());
        view.genui.restore_pins(Some(&file), cx);
        assert_eq!(view.genui.pins(), ["plan"]);
        cx.notify();
    });
    assert!(!drawn(cx, PANEL) && drawn(cx, TOGGLE));
    let _ = std::fs::remove_dir_all(dir);
}

/// The open panel is the shown conversation's: another one starts folded,
/// though it has a pinned surface too and no frame is drawn between them.
#[gpui::test]
fn another_conversation_starts_with_the_panel_folded(cx: &mut TestAppContext) {
    let dir = data_dir("switch", None);
    let (_root, view, cx) = narrow(cx, &dir);
    let messages = |text: &str| {
        let details = json!({"id": "plan", "version": 1, "kind": "checklist",
            "title": "Plan", "spec": {"items": ["One"]}});
        vec![
            json!({"role": "user", "content": text}),
            json!({"role": "assistant", "stopReason": "toolUse", "content": [
                {"type": "toolCall", "id": "c", "name": gentle_core::genui::TOOL,
                 "arguments": {"action": "show", "id": "plan", "kind": "checklist"}}]}),
            json!({"role": "toolResult", "toolCallId": "c", "details": details,
                "content": [{"type": "text", "text": "shown"}]}),
            json!({"role": "user", "content": "thanks"}),
        ]
    };
    // A server's snapshot brings the whole conversation at once.
    let snapshot = |cx: &mut VisualTestContext, session: &str, messages: &[Value]| {
        let event = json!({"type": pi_rpc::remote::SNAPSHOT, "messages": messages,
            "state": {"sessionId": session}});
        view.update_in(cx, |view, window, cx| {
            view.handle_batch([pi_rpc::Incoming::Event(event)], window, cx);
        });
        settle(cx);
    };
    let mut shown = messages("hello");
    snapshot(cx, "a", &shown);
    click(cx, TOGGLE);
    shown.push(json!({"role": "user", "content": "and more"}));
    snapshot(cx, "a", &shown);
    assert!(drawn(cx, PANEL), "the same one, further on");
    snapshot(cx, "b", &messages("bye"));
    assert!(drawn(cx, TOGGLE));
    assert!(!drawn(cx, PANEL), "another session's snapshot");

    // A switch asked here: its file and messages are two answers.
    let file = dir.join("other.jsonl");
    std::fs::write(&file, "").unwrap();
    let pins = json!({"sessions": {file.to_str().unwrap(): ["plan"]}});
    std::fs::write(dir.join("genui-pins.json"), pins.to_string()).unwrap();
    for frame_between in [true, false] {
        click(cx, TOGGLE);
        assert!(drawn(cx, PANEL));
        if frame_between {
            view.update(cx, |view, cx| {
                view.reset_conversation();
                view.sync_view(cx);
                cx.notify();
            });
            settle(cx);
        }
        view.update(cx, |view, cx| {
            if !frame_between {
                view.reset_conversation();
            }
            view.session_file = Some(file.clone());
            view.transcript.load_messages(&messages("switched"));
            view.sync_view(cx);
            cx.notify();
        });
        settle(cx);
        assert!(drawn(cx, TOGGLE));
        assert!(!drawn(cx, PANEL), "a frame between: {frame_between}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// Folding takes the keyboard from the surface the panel showed, which isn't
/// the tab last chosen while that one is expanded or the agent closed it.
#[gpui::test]
fn folding_gives_the_keyboard_back_whichever_surface_had_it(cx: &mut TestAppContext) {
    let dir = data_dir("keyboard", None);
    let (root, view, cx) = narrow(cx, &dir);
    let composer_focused = |cx: &mut VisualTestContext| {
        settle(cx);
        view.update_in(cx, |view, window, cx| {
            view.keyboard_target(cx).is_focused(window)
        })
    };
    let expand = |cx: &mut VisualTestContext, id: Option<&str>| {
        view.update(cx, |view, cx| {
            view.genui.set_expanded(id.map(str::to_string), cx);
            cx.notify();
        });
        settle(cx);
    };
    // "plan" beside the expanded "other", as the chosen tab or in its place.
    for chosen in ["plan", "other"] {
        resize(&root, cx, 1000.);
        view.update(cx, |view, cx| view.genui.pin(chosen, true, None, cx));
        expand(cx, Some("other"));
        click(cx, "genui-item-i1");
        assert!(!composer_focused(cx));
        resize(&root, cx, 500.);
        assert!(composer_focused(cx), "{chosen} chosen, other expanded");
        expand(cx, None);
    }

    // The expanded surface itself is in sight: it keeps the keyboard.
    resize(&root, cx, 1000.);
    view.update(cx, |view, cx| view.genui.pin("plan", true, None, cx));
    expand(cx, Some("plan"));
    click(cx, "genui-item-i1");
    let focused = cx.update(|window, cx| window.focused(cx));
    resize(&root, cx, 500.);
    assert!(focused.is_some());
    assert_eq!(cx.update(|window, cx| window.focused(cx)), focused);
    expand(cx, None);

    // The agent closes the chosen tab: the other one takes its place.
    resize(&root, cx, 1000.);
    view.update(cx, |view, cx| {
        view.genui.pin("other", true, None, cx);
        view.transcript.items.push(Item::Tool {
            call_id: "call-close".into(),
            name: gentle_core::genui::TOOL.into(),
            args: json!({"action": "close", "id": "other"}),
            status: ToolStatus::Done,
            output: String::new(),
            images: Vec::new(),
            details: json!({"id": "other", "version": 3, "kind": "checklist",
                "title": "other", "spec": null, "closed": true}),
            duration_ms: None,
        });
        view.transcript.touch_all();
        view.sync_view(cx);
        cx.notify();
    });
    click(cx, "genui-item-i1");
    assert!(!composer_focused(cx));
    resize(&root, cx, 500.);
    assert!(composer_focused(cx), "the chosen tab closed");
    let _ = std::fs::remove_dir_all(dir);
}

/// Folding, opening and going back beside the conversation move the same
/// live view: its scroll, its selection and its unsent edits stay.
#[gpui::test]
fn the_surfaces_keep_their_state_as_the_session_resizes(cx: &mut TestAppContext) {
    let dir = data_dir("state", Some(r#"{"genuiPinnedWidth": 400}"#));
    let (root, view, cx) = narrow(cx, &dir);
    resize(&root, cx, 1000.);
    click(cx, "genui-item-check-i1");
    let row = bounds(cx, "genui-item-i1").center();
    wheel(cx, row, -200.);
    let scrolled = |cx: &mut VisualTestContext| {
        let panel = bounds(cx, PANEL);
        bounds(cx, "genui-item-i9").top() - panel.top()
    };
    let before = scrolled(cx);
    assert!(drawn(cx, "genui-panel-send"), "an edit waits to be sent");

    for _ in 0..2 {
        resize(&root, cx, 500.);
        assert!(!drawn(cx, PANEL));
        click(cx, TOGGLE);
        // The strip that holds the button is a little taller than the tabs.
        let open = scrolled(cx);
        assert!((open - before).abs() < px(24.), "{open:?} was {before:?}");
        assert!(drawn(cx, "genui-panel-send"));
        // Room again, the panel open: one place, and folded the next time.
        resize(&root, cx, 1000.);
        assert_eq!(scrolled(cx), before);
        assert!(!drawn(cx, TOGGLE));
        assert_eq!(bounds(cx, PANEL).left(), bounds(cx, CHAT).right());
    }
    resize(&root, cx, 500.);
    assert!(!drawn(cx, PANEL), "not left open for the next time");
    view.read_with(cx, |view, _| {
        assert_eq!(view.genui.pins(), ["plan", "other"])
    });
    assert_eq!(settings(&dir), Some(json!({"genuiPinnedWidth": 400})));
    let _ = std::fs::remove_dir_all(dir);
}

/// The task list's column yields to the panel, as it did: the session folds
/// by its own width, the same whichever way it gets there.
#[gpui::test]
fn the_task_column_does_not_fold_the_panel(cx: &mut TestAppContext) {
    let dir = data_dir("column", None);
    let (root, view, cx) = narrow(cx, &dir);
    give_a_task(&view, cx);
    cx.update(|_, cx| {
        super::super::todo_style::set_test_style(TodoStyle::Panel, cx);
        super::super::chat_width::set_test_width(gentle_core::chat_width::ChatWidth::Full, cx);
    });
    for width in [500., 900., 1500., 900., 700., 500., 1500., 619., 620.] {
        resize(&root, cx, width);
        let folded = width < 620.;
        assert_eq!(drawn(cx, PANEL), !folded, "{width}");
        assert_eq!(drawn(cx, TOGGLE), folded, "{width}");
        assert_eq!(drawn(cx, "todo-panel"), width >= 1500., "{width}");
        assert!(bounds(cx, CHAT).size.width >= px(320.), "{width}");
    }
    let _ = std::fs::remove_dir_all(dir);
}
