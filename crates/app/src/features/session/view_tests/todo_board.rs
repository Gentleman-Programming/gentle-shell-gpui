//! The Todos island's "Show as board": the agent's list as a read-only
//! board pinned to the side panel, beside "Show as checklist".

use gentle_core::tools::TodoTask;
use gpui_kit::{
    Entity, Focusable as _, Keystroke, Modifiers, TestAppContext, VisualTestContext, px,
};
use serde_json::{Value, json};

use super::super::SessionView;
use super::{SizedSession, click, composer_text, drawn, rooted_tab, tab};
use crate::features::genui::StoreDir;

fn task(title: &str, status: &str) -> TodoTask {
    TodoTask {
        title: title.into(),
        status: status.into(),
        note: None,
    }
}

fn tasks(view: &Entity<SessionView>, cx: &mut VisualTestContext, tasks: Vec<TodoTask>) {
    view.update(cx, |view, cx| {
        view.apply_todo(tasks, cx);
        cx.notify();
    });
    cx.run_until_parked();
}

/// What a screen reader gets for the control `id`.
fn aria(cx: &mut VisualTestContext, id: &str) -> Option<Value> {
    cx.simulate_accessibility_activation();
    cx.run_until_parked();
    let tree: Value = cx
        .update(|window, _| window.debug_a11y_tree_json())
        .and_then(|json| serde_json::from_str(&json).ok())
        .expect("an accessibility tree");
    let element = format!("Name(\"{id}\")");
    let nodes = tree["nodes"].as_object()?;
    let node = nodes.values().find(|node| node["element_id"] == *element)?;
    Some(node["aria"].clone())
}

fn island_open(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> bool {
    view.read_with(cx, |view, _| view.todo.open)
}

#[gpui::test]
fn the_island_opens_the_board_at_the_side(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    cx.simulate_resize(gpui_kit::size(px(1400.), px(800.)));
    assert!(!drawn(cx, "todo-island-board"), "no tasks, no button");
    tasks(
        &view,
        cx,
        vec![task("Ship", "pending"), task("Read", "done")],
    );
    assert_eq!(
        aria(cx, "todo-island-board"),
        Some(json!({"role": "Button", "label": "Show as board", "on_action": ["Click", "Focus"]}))
    );

    let at = cx.debug_bounds("todo-island-board").unwrap().center();
    cx.simulate_mouse_move(at, None, Modifiers::none());
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(2));
    assert!(drawn(cx, "todo-island-board-tip"));

    click(cx, "todo-island-board");
    assert!(drawn(cx, "genui-pinned-tab-app:todo-board"));
    assert!(drawn(cx, "genui-card-ship") && drawn(cx, "genui-card-read"));
    assert!(!island_open(&view, cx), "the island stays folded");
    assert!(drawn(cx, "todo-island-board"), "the conversation stays");

    // Live while it is open.
    tasks(&view, cx, vec![task("Ship", "in_progress")]);
    let column = cx.debug_bounds("genui-column-in_progress").unwrap();
    let card = cx.debug_bounds("genui-card-ship").unwrap();
    assert!(column.contains(&card.center()));
    assert!(!drawn(cx, "genui-card-read"));

    // Behind another pinned surface, the button brings it to the front.
    view.update(cx, |view, cx| {
        view.transcript
            .items
            .push(gentle_core::transcript::Item::Custom {
                kind: gentle_core::genui::EVENT_MESSAGE.into(),
                text: String::new(),
                details: json!({"id": "list", "version": 1, "kind": "checklist", "title": "List",
                "spec": {"items": [{"id": "a", "label": "A"}]}, "inserted": true}),
            });
        view.transcript.touch_all();
        view.sync_view(cx);
        view.genui.pin("list", true, None, cx);
        cx.notify();
    });
    assert!(drawn(cx, "genui-item-a"));
    assert!(!drawn(cx, "genui-card-ship"));
    click(cx, "todo-island-board");
    assert!(drawn(cx, "genui-card-ship"));
    assert!(!drawn(cx, "genui-item-a"));

    // The list would stay at the side of the expanded board.
    view.update(cx, |view, cx| {
        view.genui.pin("list", false, None, cx);
        cx.notify();
    });
    // Expanded over the conversation, back, asked about and unpinned.
    click(cx, "genui-panel-expand");
    assert!(!drawn(cx, "todo-island-board"), "over the conversation");
    assert!(drawn(cx, "genui-card-ship"));
    click(cx, "genui-panel-expand");
    assert!(drawn(cx, "todo-island-board") && drawn(cx, "genui-card-ship"));
    click(cx, "genui-card-ship");
    click(cx, "genui-card-ask");
    assert_eq!(
        composer_text(&view, cx),
        "About the card “Ship” (ship) in the “Todos” board (app:todo-board): "
    );
    view.update(cx, |view, cx| {
        view.genui.pin("list", true, None, cx);
        cx.notify();
    });
    click(cx, "genui-unpin-app:todo-board");
    assert!(!drawn(cx, "genui-pinned-tab-app:todo-board"));
    assert!(drawn(cx, "genui-pinned-tab-list"));

    // Without tasks the button goes with the island.
    tasks(&view, cx, Vec::new());
    assert!(!drawn(cx, "todo-island-board"));
}

#[gpui::test]
fn the_board_button_answers_the_keyboard(cx: &mut TestAppContext) {
    let (view, cx) = rooted_tab(cx);
    cx.simulate_resize(gpui_kit::size(px(1400.), px(800.)));
    tasks(&view, cx, vec![task("Ship", "pending")]);
    let composer = view.read_with(cx, |view, _| view.composer.clone());
    cx.update(|window, cx| window.focus(&composer.focus_handle(cx), cx));

    // A click leaves the keyboard in the composer.
    click(cx, "todo-island-board");
    assert!(drawn(cx, "genui-card-ship"));
    assert!(cx.update(|window, cx| composer.focus_handle(cx).is_focused(window)));
    click(cx, "genui-unpin-app:todo-board");

    // Focused with the keyboard, Enter and Space press it, and the island
    // it sits on stays folded.
    for key in ["enter", "space"] {
        view.update_in(cx, |view, window, cx| {
            window.focus(&view.focus_handle, cx);
        });
        // Tab goes through the tab's controls until it reaches the button.
        let mut pressed = false;
        for _ in 0..40 {
            cx.simulate_keystrokes("tab");
            cx.run_until_parked();
            let keystroke = Keystroke::parse(key).unwrap();
            if aria_focused(cx, "todo-island-board") {
                cx.simulate_event(gpui_kit::KeyDownEvent {
                    keystroke: keystroke.clone(),
                    is_held: false,
                    prefer_character_input: false,
                });
                cx.simulate_event(gpui_kit::KeyUpEvent { keystroke });
                cx.run_until_parked();
                pressed = true;
                break;
            }
        }
        assert!(pressed, "Tab reaches the button");
        assert!(drawn(cx, "genui-card-ship"), "{key} opens the board");
        assert!(!island_open(&view, cx));
        click(cx, "genui-unpin-app:todo-board");
    }
}

/// Whether the control `id` has the keyboard.
fn aria_focused(cx: &mut VisualTestContext, id: &str) -> bool {
    cx.simulate_accessibility_activation();
    cx.run_until_parked();
    let tree: Value = cx
        .update(|window, _| window.debug_a11y_tree_json())
        .and_then(|json| serde_json::from_str(&json).ok())
        .expect("an accessibility tree");
    let element = format!("Name(\"{id}\")");
    let focus = tree["gpui_focus"].to_string();
    tree["nodes"].as_object().is_some_and(|nodes| {
        nodes
            .iter()
            .any(|(key, node)| node["element_id"] == *element && focus.contains(key.as_str()))
    })
}

/// A board pinned in a conversation is back in the next start of the app,
/// before its tasks are known; unpinned, it isn't.
#[gpui::test]
fn the_pinned_board_comes_back_with_the_session(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("session-todo-board-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let session = dir.join("session.jsonl");
    std::fs::write(&session, "").unwrap();
    cx.update(|cx| cx.set_global(StoreDir(dir.join("data"))));
    let start = |cx: &mut TestAppContext| {
        let (view, cx) = tab(cx);
        cx.simulate_resize(gpui_kit::size(px(1400.), px(800.)));
        view.update(cx, |view, cx| {
            view.session_file = Some(session.clone());
            view.transcript.touch_all();
            cx.notify();
        });
        cx.run_until_parked();
        view
    };
    {
        let view = start(cx);
        let cx = &mut VisualTestContext::from_window(cx.windows()[0], cx);
        tasks(&view, cx, vec![task("Ship", "pending")]);
        click(cx, "todo-island-board");
        assert!(drawn(cx, "genui-card-ship"));
    }
    {
        let view = start(cx);
        let cx = &mut VisualTestContext::from_window(cx.windows()[1], cx);
        assert!(drawn(cx, "genui-column-pending"), "back with no task yet");
        assert!(!drawn(cx, "todo-island-board"));
        tasks(&view, cx, vec![task("Ship", "done")]);
        assert!(drawn(cx, "genui-card-ship"));
        click(cx, "genui-pin");
        assert!(!drawn(cx, "genui-column-pending"));
    }
    start(cx);
    let cx = &mut VisualTestContext::from_window(cx.windows()[2], cx);
    assert!(!drawn(cx, "genui-column-pending"), "unpinned for good");
    let _ = std::fs::remove_dir_all(dir);
}

/// "Show as checklist" is as it was: over the conversation, live, with
/// nothing to pin or export, and it doesn't touch the pins.
#[gpui::test]
fn the_checklist_button_stays_as_it_is(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    cx.simulate_resize(gpui_kit::size(px(1400.), px(800.)));
    tasks(
        &view,
        cx,
        vec![task("Ship", "pending"), task("Old", "dropped")],
    );
    assert_eq!(
        aria(cx, "todo-island-checklist"),
        Some(json!({"role": "Button", "label": "Show as checklist", "on_action": ["Click"]}))
    );
    click(cx, "todo-island-checklist");
    assert!(!island_open(&view, cx));
    assert!(drawn(cx, "genui-item-ship") && drawn(cx, "genui-item-old"));
    assert!(!drawn(cx, "genui-pinned"));
    for tool in ["genui-pin", "genui-export", "genui-panel-add"] {
        assert_eq!(aria(cx, tool), None, "no {tool}");
    }
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.genui.expanded().map(|s| s.id(cx)).as_deref(),
            Some("app:todo")
        );
        assert!(view.genui.pins().is_empty());
    });
    tasks(&view, cx, vec![task("New", "pending")]);
    assert!(drawn(cx, "genui-item-new") && !drawn(cx, "genui-item-ship"));
}

/// The folded island keeps its count, its two buttons and its chevron
/// inside, in the narrowest pane too, at every interface size.
#[gpui::test]
fn the_folded_island_holds_both_buttons(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let (root, cx) = cx.add_window_view(|window, cx| {
        use gpui_kit::AppContext as _;
        let session = cx.new(|cx| {
            let mut view = SessionView::new(std::env::temp_dir(), None, window, cx, false);
            view.backend.started = true;
            let list = (0..13)
                .map(|n| task(&format!("Task {n}"), "done"))
                .collect();
            view.apply_todo(list, cx);
            view
        });
        SizedSession {
            session,
            width: 320.,
        }
    });
    for language in ["en", "es"] {
        cx.update(|_, cx| crate::shared::language::set_language(language, cx));
        for (rem, width) in [(12.8, 320.), (16., 320.), (24., 480.), (16., 1200.)] {
            cx.simulate_resize(gpui_kit::size(px(1300.), px(800.)));
            cx.update(|window, _| window.set_rem_size(px(rem)));
            root.update(cx, |root, cx| {
                root.width = width;
                cx.notify();
            });
            for _ in 0..4 {
                cx.update(|window, cx| window.simulate_next_frame(cx));
                cx.run_until_parked();
            }
            let island = cx.debug_bounds("todo-island").expect("the island");
            assert!(island.left() >= px(0.) && island.right() <= px(width));
            let end = cx.debug_bounds("todo-island-chevron").expect("a chevron");
            assert!(
                end.right() <= island.right() - px(rem * 11. / 16.),
                "{language} at rem {rem}, {width} px: {end:?} in {island:?}"
            );
        }
    }
}
