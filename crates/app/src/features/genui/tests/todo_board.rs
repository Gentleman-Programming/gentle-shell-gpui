//! The agent's todo list as a board, the app's own surface: what the
//! conversation draws of it, live and read-only, and how its pin is kept.

use std::path::{Path, PathBuf};

use gentle_core::genui::kanban::Board;
use gentle_core::genui::live::Source;
use gentle_core::tools::TodoTask;
use gentle_core::transcript::{Item, ToolStatus};
// Not a glob: GPUI exports a `test` attribute that would shadow `#[test]`.
use gpui_kit::{
    Context, Entity, IntoElement, Modifiers, ParentElement as _, Render, Styled as _, Subscription,
    TestAppContext, VisualTestContext, Window, div, point, px, size,
};
use serde_json::{Value, json};

use super::super::diagram::DiagramEvent;
use super::super::panel::{Body, PanelView};
use super::super::store::{self, StoreDir};
use super::super::{GenUi, Surface, TODO_BOARD, todo_records};
use super::Seen;
use super::panels::{bounds, click, double_click, drag, open, pending};

/// The conversation: its pinned panel, or the expanded surface over it.
struct Talk {
    genui: GenUi,
    width: f32,
    seen: Vec<Seen>,
    subscriptions: Vec<Subscription>,
}

impl Render for Talk {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(self.width))
            .h_full()
            .flex()
            .children(match self.genui.expanded() {
                Some(surface) => Some(surface.view().into_any_element()),
                None => self.genui.render_pinned(cx),
            })
    }
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("genui-todo-board-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn talk(cx: &mut TestAppContext) -> (Entity<Talk>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        // Deterministic frames: no tweens or glides.
        cx.set_reduce_motion(true);
    });
    let (talk, cx) = cx.add_window_view(|_, _| Talk {
        genui: GenUi::default(),
        width: 1400.,
        seen: Vec::new(),
        subscriptions: Vec::new(),
    });
    cx.simulate_resize(size(px(1400.), px(900.)));
    (talk, cx)
}

fn task(title: &str, status: &str, note: Option<&str>) -> TodoTask {
    TodoTask {
        title: title.into(),
        status: status.into(),
        note: note.map(str::to_string),
    }
}

/// The agent's list is now `tasks`.
fn tasks(talk: &Entity<Talk>, tasks: &[TodoTask], cx: &mut VisualTestContext) {
    cx.update(|_, cx| {
        talk.update(cx, |talk, cx| {
            talk.genui.feed(Source::Todo, todo_records(tasks), cx);
            cx.notify();
        })
    });
    cx.run_until_parked();
}

/// The island's button; what the board asks the conversation is kept.
fn show(talk: &Entity<Talk>, session: Option<&Path>, cx: &mut VisualTestContext) {
    cx.update(|_, cx| {
        talk.update(cx, |talk, cx| {
            talk.genui.show_todo_board(session, cx);
            for surface in talk.genui.take_fresh() {
                if let Surface::Panel(view) = surface {
                    let seen =
                        cx.subscribe(&view, |talk: &mut Talk, _, event: &DiagramEvent, _| {
                            talk.seen.push(Seen::from(event))
                        });
                    talk.subscriptions.push(seen);
                }
            }
            cx.notify();
        })
    });
    cx.run_until_parked();
}

fn board_view(talk: &Entity<Talk>, cx: &mut VisualTestContext) -> Entity<PanelView> {
    talk.read_with(cx, |talk, cx| {
        talk.genui
            .panels()
            .find(|view| view.read(cx).id() == TODO_BOARD)
            .cloned()
            .expect("the board")
    })
}

fn board(talk: &Entity<Talk>, cx: &mut VisualTestContext) -> Board {
    board_view(talk, cx).read_with(cx, |view, _| match &view.body {
        Some(Body::Kanban(s)) => s.edits.working().clone(),
        _ => panic!("a board"),
    })
}

fn titles(board: &Board, column: &str) -> Vec<String> {
    board
        .cards
        .iter()
        .filter(|card| card.column == column)
        .map(|card| card.title.clone())
        .collect()
}

fn seen(talk: &Entity<Talk>, cx: &mut VisualTestContext) -> Vec<Seen> {
    talk.update(cx, |talk, _| std::mem::take(&mut talk.seen))
}

/// The ids of the controls on screen, as a screen reader gets them.
fn controls(cx: &mut VisualTestContext) -> String {
    cx.simulate_accessibility_activation();
    cx.run_until_parked();
    let tree: Value = cx
        .update(|window, _| window.debug_a11y_tree_json())
        .and_then(|json| serde_json::from_str(&json).ok())
        .expect("an accessibility tree");
    let nodes = tree["nodes"].as_object().expect("nodes");
    let ids: Vec<&str> = nodes
        .values()
        .filter_map(|node| node["element_id"].as_str())
        .collect();
    ids.join("\n")
}

fn has(controls: &str, id: &str) -> bool {
    controls.contains(&format!("Name(\"{id}\")"))
}

#[gpui::test]
fn the_board_follows_the_agents_todo_list(cx: &mut TestAppContext) {
    let (talk, cx) = talk(cx);
    // Shown before the list is known: the four columns, empty.
    show(&talk, None, cx);
    let columns = |board: &Board| {
        board
            .columns
            .iter()
            .map(|c| (c.id.clone(), c.label.clone()))
            .collect::<Vec<_>>()
    };
    let four: Vec<(String, String)> = [
        ("pending", "Pending"),
        ("in_progress", "In progress"),
        ("blocked", "Blocked"),
        ("done", "Done"),
    ]
    .map(|(id, label)| (id.into(), label.into()))
    .to_vec();
    assert_eq!(columns(&board(&talk, cx)), four);
    assert!(board(&talk, cx).cards.is_empty());
    let mut left = px(0.);
    for column in [
        "genui-column-pending",
        "genui-column-in_progress",
        "genui-column-blocked",
        "genui-column-done",
    ] {
        let at = bounds(cx, column).left();
        assert!(at > left, "{column} is drawn after the one before");
        left = at;
    }

    // Every status, in the list's order within its column, with its note.
    tasks(
        &talk,
        &[
            task("Ship", "pending", None),
            task("Write", "in_progress", Some("half way")),
            task("Deploy", "blocked", Some("waits for a key")),
            task("Read", "done", None),
            task("Old idea", "dropped", None),
            task("Announce", "pending", Some("  ")),
        ],
        cx,
    );
    let now = board(&talk, cx);
    assert_eq!(titles(&now, "pending"), ["Ship", "Announce"]);
    assert_eq!(titles(&now, "in_progress"), ["Write"]);
    assert_eq!(titles(&now, "blocked"), ["Deploy"]);
    assert_eq!(titles(&now, "done"), ["Read", "Old idea"]);
    let notes: Vec<Option<&str>> = now.cards.iter().map(|c| c.description.as_deref()).collect();
    assert_eq!(
        notes,
        [
            None,
            None,
            Some("half way"),
            Some("waits for a key"),
            None,
            None
        ]
    );
    let pending_column = bounds(cx, "genui-column-pending");
    assert!(pending_column.contains(&bounds(cx, "genui-card-ship").center()));
    assert!(bounds(cx, "genui-card-ship").top() < bounds(cx, "genui-card-announce").top());
    // A dropped task says so; a finished one has nothing to say.
    assert!(cx.debug_bounds("genui-card-tag-old-idea-0").is_some());
    assert!(cx.debug_bounds("genui-card-tag-read-0").is_none());

    // It moves on while the board is open.
    tasks(
        &talk,
        &[
            task("Ship", "in_progress", None),
            task("Write", "done", None),
        ],
        cx,
    );
    let now = board(&talk, cx);
    assert_eq!(titles(&now, "in_progress"), ["Ship"]);
    assert_eq!(titles(&now, "done"), ["Write"]);
    assert_eq!(now.cards.len(), 2);
    assert!(
        bounds(cx, "genui-column-in_progress").contains(&bounds(cx, "genui-card-ship").center())
    );

    // Another list in its place, then none.
    tasks(&talk, &[task("New plan", "pending", None)], cx);
    assert_eq!(titles(&board(&talk, cx), "pending"), ["New plan"]);
    assert_eq!(board(&talk, cx).cards.len(), 1);
    tasks(&talk, &[], cx);
    assert!(board(&talk, cx).cards.is_empty());
    assert_eq!(columns(&board(&talk, cx)), four);
}

#[gpui::test]
fn the_board_is_read_only_by_pointer_and_keyboard(cx: &mut TestAppContext) {
    let (talk, cx) = talk(cx);
    let list = [
        task("One", "pending", Some("a note")),
        task("Two", "pending", None),
        task("Three", "in_progress", None),
    ];
    tasks(&talk, &list, cx);
    show(&talk, None, cx);
    // Over the conversation, where the four columns are in view.
    talk.update(cx, |talk, cx| {
        talk.genui.set_expanded(Some(TODO_BOARD.into()), cx);
        cx.notify();
    });
    // The frames a board may ask for to fit its place.
    for _ in 0..4 {
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx));
    }
    let before = board(&talk, cx);
    let view = board_view(&talk, cx);
    // Nothing changed, nothing waits to be sent, no field is open and
    // nothing was asked of the conversation.
    let untouched = |what: &str, cx: &mut VisualTestContext| {
        cx.run_until_parked();
        assert_eq!(board(&talk, cx), before, "{what}");
        view.read_with(cx, |view, _| {
            let Some(Body::Kanban(s)) = &view.body else {
                panic!("a board")
            };
            assert_eq!(s.edits.pending(), 0, "{what}: nothing pending");
            assert!(s.editor.is_none(), "{what}: no editor");
            assert!(s.adding.is_none(), "{what}: no new card");
        });
        assert_eq!(seen(&talk, cx), [], "{what}");
    };

    // Dragged, a card stays put, on the way too, and opens nothing.
    let from = bounds(cx, "genui-card-one");
    let done = bounds(cx, "genui-column-done").center();
    cx.simulate_mouse_down(
        from.center(),
        gpui_kit::MouseButton::Left,
        Modifiers::none(),
    );
    cx.simulate_mouse_move(done, Some(gpui_kit::MouseButton::Left), Modifiers::none());
    assert_eq!(
        bounds(cx, "genui-card-one"),
        from,
        "it doesn't follow the pointer"
    );
    cx.simulate_mouse_up(done, gpui_kit::MouseButton::Left, Modifiers::none());
    untouched("a drag to another column", cx);
    let two = bounds(cx, "genui-card-two").center();
    drag(cx, from.center(), point(two.x, two.y + px(20.)));
    untouched("a drag in its column", cx);
    let shown = controls(cx);
    assert!(!has(&shown, "genui-card-ask"), "a drag isn't a click");

    double_click(cx, "genui-card-one");
    untouched("a double click", cx);

    // A click shows the card's details, where it can only be asked about.
    click(cx, "genui-card-one");
    let shown = controls(cx);
    assert!(has(&shown, "genui-card-ask"));
    for id in ["genui-card-edit", "genui-card-delete", "genui-card-stop"] {
        assert!(!has(&shown, id), "no {id}");
    }
    untouched("a click", cx);
    for keys in [
        "enter",
        "backspace",
        "delete",
        "alt-right",
        "alt-left",
        "alt-down",
        "alt-up",
        "cmd-z",
        "ctrl-z",
    ] {
        cx.simulate_keystrokes(keys);
        untouched(keys, cx);
    }

    // The header's and the columns' ways of changing a board aren't there;
    // called anyway, they do nothing.
    for id in [
        "genui-panel-add",
        "genui-panel-undo",
        "genui-export",
        "genui-panel-send",
        "genui-panel-discard",
        "genui-panel-note",
        "genui-add-card-pending",
        "genui-add-card-done",
    ] {
        assert!(!has(&shown, id), "no {id}");
    }
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.start_add_card(None, window, cx);
            view.start_edit_card("one", window, cx);
            view.send(cx);
        })
    });
    untouched("the calls themselves", cx);

    // Esc closes the details.
    cx.simulate_keystrokes("escape");
    let shown = controls(cx);
    assert!(!has(&shown, "genui-card-ask"));

    // What stays: Pin, Expand and Ask about this.
    click(cx, "genui-pin");
    assert_eq!(seen(&talk, cx), [Seen::Pin(false)]);
    assert!(has(&shown, "genui-panel-expand"));
    click(cx, "genui-card-one");
    click(cx, "genui-card-ask");
    assert_eq!(
        seen(&talk, cx),
        [Seen::Ask(
            "About the card “One” (one) in the “Todos” board (app:todo-board): ".into()
        )]
    );
}

/// An agent's board keeps every way of changing it.
#[gpui::test]
fn an_agents_board_is_still_edited(cx: &mut TestAppContext) {
    let (host, cx) = open(
        cx,
        "kanban",
        json!({
            "columns": [{"id": "todo", "label": "To do"}, {"id": "done", "label": "Done"}],
            "cards": [
                {"id": "a", "title": "Login", "column": "todo", "tags": ["dropped"]},
                {"id": "b", "title": "Signup", "column": "todo"},
                {"id": "c", "title": "Logout", "column": "todo"}
            ]
        }),
    );
    let shown = controls(cx);
    for id in [
        "genui-panel-add",
        "genui-panel-undo",
        "genui-pin",
        "genui-export",
        "genui-panel-expand",
        "genui-add-card-todo",
        "genui-add-card-done",
    ] {
        assert!(has(&shown, id), "{id}");
    }
    click(cx, "genui-panel-add");
    cx.simulate_input("New one");
    cx.simulate_keystrokes("enter escape");
    assert_eq!(pending(&host, cx), 1, "added from the header");
    double_click(cx, "genui-card-a");
    cx.simulate_input("Sign in");
    cx.simulate_keystrokes("enter");
    assert_eq!(pending(&host, cx), 2, "renamed by a double click");
    let shown = controls(cx);
    for id in ["genui-card-edit", "genui-card-ask", "genui-card-delete"] {
        assert!(has(&shown, id), "{id}");
    }
    click(cx, "genui-card-b");
    cx.simulate_keystrokes("backspace");
    assert_eq!(pending(&host, cx), 3, "deleted by a key");
    cx.simulate_keystrokes("secondary-z");
    assert_eq!(pending(&host, cx), 2, "undone");
    let card = bounds(cx, "genui-card-c").center();
    let done = bounds(cx, "genui-column-done").center();
    drag(cx, card, done);
    assert!(bounds(cx, "genui-column-done").contains(&bounds(cx, "genui-card-c").center()));
    assert_eq!(pending(&host, cx), 3, "moved by a drag");
}

fn tool_item(id: &str) -> Item {
    let spec = json!({"items": ["One"]});
    Item::Tool {
        call_id: format!("call-{id}"),
        name: gentle_core::genui::TOOL.into(),
        args: json!({"action": "show", "id": id, "kind": "checklist"}),
        status: ToolStatus::Done,
        output: String::new(),
        images: Vec::new(),
        details: json!({"id": id, "version": 1, "kind": "checklist", "title": id, "spec": spec}),
        duration_ms: None,
    }
}

#[gpui::test]
fn the_boards_pin_is_kept_with_the_session(cx: &mut TestAppContext) {
    let root = temp("pins");
    let data = root.join("data");
    cx.update(|cx| cx.set_global(StoreDir(data.clone())));
    let session = root.join("session.jsonl");
    std::fs::write(&session, "").unwrap();
    let items = [tool_item("plan")];
    let (first, cx) = talk(cx);
    cx.update(|_, cx| {
        first.update(cx, |talk, cx| {
            talk.genui.sync(&items, 0, true, cx);
            talk.genui.pin("plan", true, Some(&session), cx);
        })
    });
    show(&first, Some(&session), cx);
    assert_eq!(store::pins(&data, &session), ["plan", TODO_BOARD]);
    // Shown again: still pinned once, and in front of the agent's.
    first.update(cx, |talk, cx| {
        talk.genui.pin("plan", true, Some(&session), cx)
    });
    cx.update(|_, cx| first.update(cx, |_, cx| cx.notify()));
    cx.run_until_parked();
    assert!(cx.debug_bounds("genui-column-pending").is_none());
    show(&first, Some(&session), cx);
    assert!(cx.debug_bounds("genui-column-pending").is_some());
    assert_eq!(store::pins(&data, &session), ["plan", TODO_BOARD]);

    // A new start: the board is back before any task is known, and fills
    // when the list arrives.
    let restore = |talk: &Entity<Talk>, cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            talk.update(cx, |talk, cx| {
                talk.genui = GenUi::default();
                talk.genui.restore_pins(Some(&session), cx);
                cx.notify();
            })
        });
        cx.run_until_parked();
    };
    restore(&first, cx);
    assert!(cx.debug_bounds("genui-column-pending").is_some());
    assert!(board(&first, cx).cards.is_empty());
    assert!(first.read_with(cx, |talk, cx| talk.genui.wants(Source::Todo, cx)));
    tasks(&first, &[task("Ship", "pending", None)], cx);
    assert!(cx.debug_bounds("genui-card-ship").is_some());
    assert!(
        board_view(&first, cx).read_with(cx, |view, _| view.env.pinned),
        "its header offers to unpin it"
    );

    // Unpinned, it stays away; the agent's pin is as it was.
    cx.update(|_, cx| {
        first.update(cx, |talk, cx| {
            talk.genui.pin(TODO_BOARD, false, Some(&session), cx);
            cx.notify();
        })
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("genui-column-pending").is_none());
    assert_eq!(store::pins(&data, &session), ["plan"]);
    restore(&first, cx);
    assert!(cx.debug_bounds("genui-column-pending").is_none());
    assert_eq!(
        first.read_with(cx, |talk, _| talk.genui.pins().to_vec()),
        ["plan"]
    );
    let _ = std::fs::remove_dir_all(root);
}

/// The side panel at its narrowest, at every interface size: Pin and
/// Expand stay whole inside the board's header.
#[gpui::test]
fn the_boards_tools_stay_whole_in_a_narrow_panel(cx: &mut TestAppContext) {
    let (talk, cx) = talk(cx);
    tasks(&talk, &[task("Ship", "pending", None)], cx);
    show(&talk, None, cx);
    for (rem, width) in [(12.8, 400.), (16., 500.), (24., 700.), (16., 1400.)] {
        cx.update(|window, cx| {
            window.set_rem_size(px(rem));
            talk.update(cx, |talk, cx| {
                talk.width = width;
                cx.notify();
            });
        });
        let panel = bounds(cx, "genui-pinned");
        for tool in ["genui-pin", "genui-panel-expand"] {
            let tool_at = bounds(cx, tool);
            assert!(
                tool_at.left() >= panel.left() && tool_at.right() <= panel.right() - px(8.),
                "{tool} at rem {rem}, {width} px: {tool_at:?} in {panel:?}"
            );
        }
    }
}
