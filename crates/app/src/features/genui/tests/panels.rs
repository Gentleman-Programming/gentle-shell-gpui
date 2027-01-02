//! The panel kinds: the real [`PanelView`] in a headless window, driven by
//! simulated pointer and keyboard input, checking the `/gentle-ui:event`
//! command Send hands the conversation.

use gentle_core::genui::{Outcome, Snapshot};
use gpui_kit::component::Theme;
use gpui_kit::component::scroll::ScrollbarMode;
// Not a glob: GPUI exports a `test` attribute that would shadow `#[test]`.
use gpui_kit::{
    AppContext as _, Bounds, Context, Entity, IntoElement, Modifiers, MouseButton, MouseDownEvent,
    MouseUpEvent, ParentElement as _, Pixels, Point, Render, ScrollDelta, ScrollEvent, Size,
    Styled as _, Subscription, TestAppContext, VisualTestContext, Window, div, point, px, size,
};
use serde_json::{Value, json};

use super::super::diagram::{DiagramEvent, SendState};
use super::super::panel::{Body, PanelView};
use super::{Seen, event_json, ops};
use crate::shared::{themes, ui};

/// Stands in for the conversation: shows one surface and keeps what it asks for.
pub(super) struct Host {
    view: Entity<PanelView>,
    /// The room the surface gets.
    size: Size<Pixels>,
    seen: Vec<Seen>,
    _subscription: Subscription,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().p_4().child(
            div()
                .w(self.size.width)
                .max_w_full()
                .h(self.size.height)
                .child(self.view.clone()),
        )
    }
}

pub(super) fn open<'a>(
    cx: &'a mut TestAppContext,
    kind: &str,
    spec: Value,
) -> (Entity<Host>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        // Deterministic frames: no tweens or glides.
        cx.set_reduce_motion(true);
    });
    let snapshot = Snapshot {
        id: format!("ui-{kind}"),
        version: 1,
        kind: kind.into(),
        title: format!("Test {kind}"),
        spec,
        closed: false,
    };
    let (host, cx) = cx.add_window_view(|_, cx| {
        let view = cx.new(|cx| PanelView::new(&snapshot, cx));
        let subscription = cx.subscribe(&view, |host: &mut Host, _, event: &DiagramEvent, _| {
            host.seen.push(Seen::from(event))
        });
        Host {
            view,
            size: size(px(900.), px(460.)),
            seen: Vec::new(),
            _subscription: subscription,
        }
    });
    settle(cx);
    (host, cx)
}

pub(super) fn bounds(cx: &mut VisualTestContext, selector: &'static str) -> Bounds<Pixels> {
    cx.run_until_parked();
    cx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("nothing drawn as {selector}"))
}

pub(super) fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let at = bounds(cx, selector).center();
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
}

pub(super) fn double_click(cx: &mut VisualTestContext, selector: &'static str) {
    let position = bounds(cx, selector).center();
    for click_count in [1, 2] {
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position,
            modifiers: Modifiers::none(),
            click_count,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position,
            modifiers: Modifiers::none(),
            click_count,
        });
    }
    cx.run_until_parked();
}

pub(super) fn drag(cx: &mut VisualTestContext, from: Point<Pixels>, to: Point<Pixels>) {
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    // In steps, as a hand would.
    for step in 1..=6 {
        let t = step as f32 / 6.;
        let at = point(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t);
        cx.simulate_mouse_move(at, Some(MouseButton::Left), Modifiers::none());
        cx.run_until_parked();
    }
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
}

pub(super) fn pending(host: &Entity<Host>, cx: &mut VisualTestContext) -> usize {
    cx.update(|_, cx| {
        host.read(cx)
            .view
            .read(cx)
            .body
            .as_ref()
            .map_or(0, |b| b.pending())
    })
}

/// The commands sent so far.
fn sent(host: &Entity<Host>, cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|_, cx| {
        host.read(cx)
            .seen
            .iter()
            .filter_map(|seen| match seen {
                Seen::Send(command) => Some(command.clone()),
                _ => None,
            })
            .collect()
    })
}

/// The last command sent, as the event's JSON.
pub(super) fn last_event(host: &Entity<Host>, cx: &mut VisualTestContext) -> Value {
    let command = sent(host, cx).pop().expect("Send produced a command");
    event_json(&command)
}

/// The extension's answer about the event sent from `version`.
fn answer(
    host: &Entity<Host>,
    version: u64,
    result: Result<u64, String>,
    cx: &mut VisualTestContext,
) {
    let view = cx.update(|_, cx| host.read(cx).view.clone());
    let outcome = Outcome {
        id: cx.update(|_, cx| view.read(cx).id().to_string()),
        version,
        result,
    };
    cx.update(|_, cx| view.update(cx, |view, cx| view.outcome(&outcome, cx)));
    cx.run_until_parked();
}

fn sending(host: &Entity<Host>, cx: &mut VisualTestContext) -> bool {
    cx.update(|_, cx| matches!(host.read(cx).view.read(cx).send, SendState::Sending { .. }))
}

#[gpui::test]
fn panels_wait_for_the_answer_and_retry_a_rejection(cx: &mut TestAppContext) {
    let (host, cx) = open(
        cx,
        "checklist",
        json!({"items": [{"id": "plan", "label": "Plan"}, {"id": "ship", "label": "Ship"}]}),
    );
    click(cx, "genui-item-check-plan");
    click(cx, "genui-panel-send");
    assert!(sending(&host, cx), "Sending until the extension answers");

    // Rejected: the edit stays, with the reason and Retry.
    answer(
        &host,
        1,
        Err("The agent changed this checklist meanwhile".into()),
        cx,
    );
    assert!(!sending(&host, cx));
    assert_eq!(pending(&host, cx), 1);
    assert!(cx.debug_bounds("genui-panel-send-error").is_some());
    click(cx, "genui-panel-send");
    assert_eq!(sent(&host, cx).len(), 2, "Retry sends again");

    // An answer about another version is ignored.
    answer(&host, 7, Ok(8), cx);
    assert!(sending(&host, cx));

    // Edited while the answer is on its way: accepted edits become the base
    // and version, the later one stays pending.
    click(cx, "genui-item-check-ship");
    answer(&host, 1, Ok(2), cx);
    assert!(!sending(&host, cx));
    assert_eq!(pending(&host, cx), 1);
    assert_eq!(cx.update(|_, cx| host.read(cx).view.read(cx).version), 2);
    click(cx, "genui-panel-send");
    let event = last_event(&host, cx);
    assert_eq!(event["version"], 2);
    assert_eq!(ops(&event), vec!["toggle"]);
}

#[gpui::test]
fn table_sort_select_edit_and_send(cx: &mut TestAppContext) {
    let (host, cx) = open(
        cx,
        "table",
        json!({
            "columns": [
                {"key": "name", "label": "Name"},
                {"key": "tests", "label": "Tests", "type": "number"},
                {"key": "state", "label": "State", "type": "status"}
            ],
            "rows": [
                {"id": "api", "cells": {"name": "API", "tests": 120, "state": "passing"}},
                {"id": "web", "cells": {"name": "Web", "tests": 8, "state": "failing"}}
            ],
            "editable": true
        }),
    );
    // Sorting only changes the view: nothing to send.
    click(cx, "genui-th-tests");
    let api = bounds(cx, "genui-row-api");
    let web = bounds(cx, "genui-row-web");
    assert!(web.origin.y < api.origin.y, "ascending: 8 before 120");
    assert_eq!(pending(&host, cx), 0);

    click(cx, "genui-check-web");
    assert_eq!(pending(&host, cx), 1);

    double_click(cx, "genui-cell-api-tests");
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("1,300");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(pending(&host, cx), 2);

    click(cx, "genui-panel-send");
    let event = last_event(&host, cx);
    assert_eq!(ops(&event), vec!["edit_cell", "select"]);
    assert_eq!(event["changes"][0]["value"], json!(1300.0));
    assert_eq!(event["changes"][1]["rows"], json!(["web"]));
    assert_eq!(event["summary"][1], "selected 1 row: Web");
    assert_eq!(event["spec"]["rows"][0]["cells"]["tests"], json!(1300.0));
    assert_eq!(event["version"], 1);
}

/// A table as long as the parser allows, with every aligned column type.
fn long_table() -> Value {
    let rows: Vec<Value> = (0..500)
        .map(|r| {
            let state = ["passing", "failing", "pending"][r % 3];
            json!({
                "id": format!("r{r}"),
                "name": format!("Item {r}"),
                "tests": (r * 37) % 500,
                "state": state,
                "log": {"text": "log", "url": format!("https://example.com/{r}")}
            })
        })
        .collect();
    json!({
        "columns": [
            {"key": "name", "label": "Name"},
            {"key": "tests", "label": "Tests", "type": "number"},
            {"key": "state", "label": "State", "type": "status"},
            {"key": "log", "label": "Log", "type": "link", "align": "center"}
        ],
        "rows": rows
    })
}

/// Where row `r{ix}` of [`long_table`] is drawn, if it is.
fn row_at(cx: &mut VisualTestContext, ix: usize) -> Option<Bounds<Pixels>> {
    let selector: &'static str = Box::leak(format!("genui-row-r{ix}").into_boxed_str());
    cx.debug_bounds(selector)
}

/// The ids of the first `n` rows drawn, top to bottom.
fn first_rows(cx: &mut VisualTestContext, n: usize) -> Vec<String> {
    cx.run_until_parked();
    let mut drawn: Vec<(Pixels, usize)> = (0..500)
        .filter_map(|ix| row_at(cx, ix).map(|b| (b.origin.y, ix)))
        .collect();
    drawn.sort();
    drawn
        .iter()
        .take(n)
        .map(|(_, ix)| format!("r{ix}"))
        .collect()
}

#[gpui::test]
fn a_long_table_draws_only_the_rows_in_view(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "table", long_table());
    cx.run_until_parked();
    assert!(row_at(cx, 0).is_some(), "the first row");
    assert!(row_at(cx, 499).is_none(), "the last row is out of view");

    // Scrolled to the end, the last row is drawn and the first isn't.
    let first = bounds(cx, "genui-row-r0");
    cx.simulate_event(ScrollEvent {
        position: first.center(),
        delta: ScrollDelta::Pixels(point(px(0.), px(-20_000.))),
        ..Default::default()
    });
    cx.run_until_parked();
    assert!(row_at(cx, 499).is_some(), "scrolled to the last row");
    assert!(row_at(cx, 0).is_none());

    // Selected from the end, the last row is the one ticked.
    click(cx, "genui-check-r499");
    assert_eq!(pending(&host, cx), 1);
}

#[gpui::test]
fn a_cell_edit_survives_scrolling_its_row_out_of_view(cx: &mut TestAppContext) {
    use gpui_kit::Focusable as _;

    let mut spec = long_table();
    spec["editable"] = json!(true);
    let (host, cx) = open(cx, "table", spec);
    let view = view(&host, cx);
    double_click(cx, "genui-cell-r0-name");
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("Typed 4242");
    cx.run_until_parked();

    // The edit's row, column, typed text and focus; the cell's value; and
    // whether every other row is as the agent sent it.
    let state = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| match &view.read(cx).body {
            Some(Body::Table(s)) => {
                let editing = s.editing.as_ref().map(|e| {
                    (
                        e.row.clone(),
                        e.column.clone(),
                        e.input.read(cx).value().to_string(),
                        e.input.read(cx).focus_handle(cx).is_focused(window),
                    )
                });
                let (working, base) = (s.edits.working(), s.edits.base());
                let cell = working.cell("r0", "name").clone();
                (editing, cell, working.rows[1..] == base.rows[1..])
            }
            _ => panic!("a table"),
        })
    };
    let editing = Some(("r0".into(), "name".into(), "Typed 4242".into(), true));
    let unsent = (editing, json!("Item 0"), true);

    // Scrolled away the row isn't drawn, and its edit stays open.
    let at = bounds(cx, "genui-row-r1").center();
    let scroll = |cx: &mut VisualTestContext, dy: f32| {
        cx.simulate_event(ScrollEvent {
            position: at,
            delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
            ..Default::default()
        });
        cx.run_until_parked();
    };
    scroll(cx, -20_000.);
    assert!(row_at(cx, 0).is_none());
    assert_eq!(pending(&host, cx), 0);
    assert_eq!(state(cx), unsent);

    // Back in view, the cell is still its editor with the typed text.
    scroll(cx, 20_000.);
    assert_eq!(pending(&host, cx), 0);
    assert_eq!(state(cx), unsent);
    assert_eq!(f32::from(bounds(cx, "genui-cell-r0-name").size.height), 26.);

    // Enter keeps it: one pending edit with the typed value.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(pending(&host, cx), 1);
    assert_eq!(state(cx), (None, json!("Typed 4242"), true));
}

#[gpui::test]
fn a_long_table_keeps_its_layout_order_and_card_height(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "table", long_table());
    let view = view(&host, cx);
    assert_eq!(cx.update(|_, cx| view.read(cx).card_height()), 470.);

    // The header, the first rows and their cells where they have always
    // been (x, y, width, height); the panel header's 22 px tool buttons put
    // the table one pixel lower than the kit's buttons did.
    for (selector, expected) in [
        ("genui-th-name", [55., 97., 452., 18.]),
        ("genui-th-tests", [515., 97., 96., 18.]),
        ("genui-th-state", [619., 97., 136., 18.]),
        ("genui-th-log", [763., 97., 110., 18.]),
        ("genui-row-r0", [17., 121., 898., 32.]),
        ("genui-row-r1", [17., 153., 898., 32.]),
        ("genui-row-r9", [17., 409., 898., 32.]),
        ("genui-check-r0", [29., 130.5, 18., 12.]),
        ("genui-cell-r0-name", [55., 126.5, 452., 20.]),
        ("genui-cell-r0-tests", [515., 126.5, 96., 20.]),
        ("genui-cell-r0-state", [619., 126., 136., 21.]),
        ("genui-cell-r0-log", [763., 126.5, 110., 20.]),
        ("genui-cell-r9-log", [763., 414.5, 110., 20.]),
    ] {
        let b = bounds(cx, selector);
        let drawn = [b.origin.x, b.origin.y, b.size.width, b.size.height].map(f32::from);
        assert_eq!(drawn, expected, "{selector}");
    }

    // Sorting and filtering show the same rows first (ten fit in view).
    assert_eq!(first_rows(cx, 3), ["r0", "r1", "r2"]);
    click(cx, "genui-th-tests");
    assert_eq!(
        first_rows(cx, 10),
        [
            "r0", "r473", "r446", "r419", "r392", "r365", "r338", "r311", "r284", "r257"
        ]
    );
    click(cx, "genui-th-tests");
    assert_eq!(
        first_rows(cx, 10),
        [
            "r27", "r54", "r81", "r108", "r135", "r162", "r189", "r216", "r243", "r270"
        ]
    );
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            if let Some(Body::Table(s)) = &mut view.body {
                s.filter_text = "item 49".into();
            }
            cx.notify();
        })
    });
    assert_eq!(
        first_rows(cx, 10),
        [
            "r499", "r498", "r497", "r496", "r495", "r49", "r494", "r493", "r492", "r491"
        ]
    );
}

#[gpui::test]
fn a_short_table_keeps_its_card_height(cx: &mut TestAppContext) {
    let (host, cx) = open(
        cx,
        "table",
        json!({"columns": ["name"], "rows": [{"id": "a", "name": "A"}, {"id": "b", "name": "B"}]}),
    );
    let view = view(&host, cx);
    assert_eq!(cx.update(|_, cx| view.read(cx).card_height()), 214.);
}

#[gpui::test]
fn an_expanded_table_wraps_long_text_instead_of_cutting_it(cx: &mut TestAppContext) {
    let long = "A description that runs well past its column. ".repeat(12);
    let rows: Vec<Value> = (0..40)
        .map(|r| json!({"id": format!("r{r}"), "name": format!("Item {r}"), "about": long, "n": r}))
        .collect();
    let (host, cx) = open(
        cx,
        "table",
        json!({
            "columns": [
                {"key": "name", "label": "Name"},
                {"key": "about", "label": "Description"},
                {"key": "n", "label": "N", "type": "number"}
            ],
            "rows": rows
        }),
    );
    let card_row = bounds(cx, "genui-row-r0").size.height;
    assert_eq!(card_row, px(32.), "the card keeps one line per row");

    let view = view(&host, cx);
    cx.update(|_, cx| view.update(cx, |view, cx| view.set_expanded(true, cx)));
    let wrapped = bounds(cx, "genui-row-r0").size.height;
    assert!(
        wrapped > px(64.),
        "the whole description shows: {wrapped:?}"
    );

    // Sorted, the rows are measured again in their new order, from the top.
    click(cx, "genui-th-n");
    click(cx, "genui-th-n");
    assert!(row_at(cx, 39).is_some_and(|b| b.size.height > px(64.)));
    assert!(row_at(cx, 0).is_none(), "the first row is far below now");

    // Scrolled to the end as a wheel does, a little at a time (rows are
    // measured as they come into view), the last rows are drawn whole too.
    let at = bounds(cx, "genui-row-r39").center();
    for _ in 0..40 {
        cx.simulate_event(ScrollEvent {
            position: at,
            delta: ScrollDelta::Pixels(point(px(0.), px(-400.))),
            ..Default::default()
        });
        cx.run_until_parked();
    }
    assert!(row_at(cx, 0).is_some_and(|b| b.size.height > px(64.)));
}

#[gpui::test]
fn form_validates_then_submits_every_answer(cx: &mut TestAppContext) {
    let (host, cx) = open(
        cx,
        "form",
        json!({
            "fields": [
                {"id": "name", "label": "Name", "required": true},
                {"id": "env", "type": "radio", "label": "Environment", "options": ["staging", "prod"]},
                {"id": "regions", "type": "multiselect", "options": ["eu", "us"]},
                {"id": "agree", "type": "checkbox", "label": "I agree", "required": true}
            ]
        }),
    );
    // Required answers missing: nothing is sent.
    click(cx, "genui-form-submit");
    assert!(sent(&host, cx).is_empty());
    let problems = cx.update(|_, cx| match &host.read(cx).view.read(cx).body {
        Some(super::super::panel::Body::Form(s)) => s.errors.len(),
        _ => 0,
    });
    assert_eq!(problems, 2);

    click(cx, "genui-input-name");
    cx.simulate_input("Ada");
    click(cx, "genui-option-env-prod");
    click(cx, "genui-option-regions-us");
    click(cx, "genui-option-regions-eu");
    click(cx, "genui-field-agree");
    click(cx, "genui-form-submit");

    let event = last_event(&host, cx);
    assert_eq!(ops(&event), vec!["submit"]);
    assert_eq!(
        event["changes"][0]["values"],
        json!({"name": "Ada", "env": "prod", "regions": ["eu", "us"], "agree": true})
    );
    assert_eq!(event["spec"]["submitted"], true);
    // Shown read-only while it goes out: no field to type in.
    assert!(cx.debug_bounds("genui-input-name").is_none());
}

/// A form longer than its card shows the scrollbar: a press near the bottom
/// of its track scrolls the fields.
#[gpui::test]
fn a_long_form_scrolls_from_its_scrollbar(cx: &mut TestAppContext) {
    let fields: Vec<Value> = (0..30)
        .map(|i| json!({"id": format!("f{i}"), "label": format!("Field {i}")}))
        .collect();
    let (_, cx) = open(cx, "form", json!({ "fields": fields }));
    cx.update(|window, cx| {
        Theme::set_scrollbar_mode(ScrollbarMode::Always, cx);
        window.refresh();
    });
    let first = bounds(cx, "genui-input-f0").top();
    let form = bounds(cx, "genui-form");
    let submit = bounds(cx, "genui-form-submit");
    let at = point(form.right() - px(6.), submit.top() - px(16.));
    cx.simulate_mouse_move(at, None, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert!(bounds(cx, "genui-input-f0").top() < first);
}

#[gpui::test]
fn form_choice_fields_take_a_typed_answer_when_allowed(cx: &mut TestAppContext) {
    let (host, cx) = open(
        cx,
        "form",
        json!({
            "fields": [
                {"id": "db", "type": "radio", "label": "Database", "options": ["pg", "sqlite"], "custom": true},
                {"id": "tags", "type": "multiselect", "options": ["a", "b"], "custom": true},
                {"id": "env", "type": "select", "options": ["prod"]}
            ]
        }),
    );
    // Only the fields that allow it get a box to type in.
    assert!(cx.debug_bounds("genui-custom-env").is_none());

    // A typed answer replaces the option picked before it…
    click(cx, "genui-option-db-pg");
    click(cx, "genui-custom-db");
    cx.simulate_input("MariaDB");
    // …and joins a multiselect's options.
    click(cx, "genui-option-tags-b");
    click(cx, "genui-custom-tags");
    cx.simulate_input("mine");
    click(cx, "genui-form-submit");

    let event = last_event(&host, cx);
    assert_eq!(
        event["changes"][0]["values"],
        json!({"db": "MariaDB", "tags": ["b", "mine"], "env": null})
    );
}

#[gpui::test]
fn form_picking_an_option_drops_the_typed_answer(cx: &mut TestAppContext) {
    let (host, cx) = open(
        cx,
        "form",
        json!({"fields": [
            {"id": "db", "type": "radio", "options": ["pg", "sqlite"], "custom": true, "default": "MariaDB"}
        ]}),
    );
    click(cx, "genui-option-db-sqlite");
    click(cx, "genui-form-submit");
    assert_eq!(
        last_event(&host, cx)["changes"][0]["values"],
        json!({"db": "sqlite"})
    );
}

#[gpui::test]
fn checklist_toggle_reorder_add_and_send(cx: &mut TestAppContext) {
    let (host, cx) = open(
        cx,
        "checklist",
        json!({"items": [
            {"id": "plan", "label": "Plan"},
            {"id": "build", "label": "Build"},
            {"id": "ship", "label": "Ship"}
        ]}),
    );
    click(cx, "genui-item-check-build");
    assert_eq!(pending(&host, cx), 1);

    // Drag "Ship" by its grip above "Plan".
    let grip = bounds(cx, "genui-item-grip-ship").center();
    let plan = bounds(cx, "genui-item-plan");
    drag(cx, grip, point(grip.x, plan.origin.y + px(2.)));
    let ship = bounds(cx, "genui-item-ship");
    assert!(ship.origin.y < bounds(cx, "genui-item-plan").origin.y);

    click(cx, "genui-checklist-add");
    cx.simulate_input("Write docs");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    click(cx, "genui-panel-send");
    let event = last_event(&host, cx);
    assert_eq!(ops(&event), vec!["add", "order", "toggle"]);
    assert_eq!(
        event["changes"][1]["items"],
        json!(["ship", "plan", "build", "write-docs"])
    );
    assert_eq!(
        event["summary"],
        json!([
            "added “Write docs”",
            "reordered the list",
            "checked “Build”"
        ])
    );
}

#[gpui::test]
fn kanban_drag_between_columns_and_keyboard_move(cx: &mut TestAppContext) {
    let (host, cx) = open(
        cx,
        "kanban",
        json!({
            "columns": [{"id": "todo", "label": "To do"}, {"id": "doing", "label": "Doing"}, {"id": "done", "label": "Done"}],
            "cards": [
                {"id": "a", "title": "Login", "column": "todo"},
                {"id": "b", "title": "Signup", "column": "todo"}
            ]
        }),
    );
    // Drag "Login" into Done.
    let card = bounds(cx, "genui-card-a").center();
    let done = bounds(cx, "genui-column-done");
    drag(cx, card, point(done.center().x, done.origin.y + px(50.)));
    let moved = bounds(cx, "genui-card-a");
    assert!(done.contains(&moved.center()), "the card sits in Done");
    assert_eq!(pending(&host, cx), 1);

    // "Signup" is selected with a click, then Alt-→ moves it to Doing.
    click(cx, "genui-card-b");
    cx.simulate_keystrokes("alt-right");
    cx.run_until_parked();
    assert!(bounds(cx, "genui-column-doing").contains(&bounds(cx, "genui-card-b").center()));

    click(cx, "genui-panel-send");
    let event = last_event(&host, cx);
    assert_eq!(ops(&event), vec!["order", "order"]);
    assert_eq!(
        event["summary"],
        json!([
            "moved “Signup” from To do to Doing",
            "moved “Login” from To do to Done"
        ])
    );
}

/// Dragging a card moves it and nothing else: its details open with a click.
#[gpui::test]
fn kanban_dropping_a_card_leaves_its_details_closed(cx: &mut TestAppContext) {
    let (_host, cx) = open(
        cx,
        "kanban",
        json!({
            "columns": [{"id": "todo", "label": "To do"}, {"id": "doing", "label": "Doing"}, {"id": "done", "label": "Done"}],
            "cards": [
                {"id": "a", "title": "Login", "column": "todo"},
                {"id": "b", "title": "Signup", "column": "todo"}
            ]
        }),
    );
    let details = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.debug_bounds("genui-card-details").is_some()
    };
    let into = |cx: &mut VisualTestContext, column| {
        let column = bounds(cx, column);
        point(column.center().x, column.origin.y + px(50.))
    };
    let (card, doing) = (
        bounds(cx, "genui-card-a").center(),
        into(cx, "genui-column-doing"),
    );
    drag(cx, card, doing);
    assert!(!details(cx), "the drop opened them");

    // It stays selected: Alt-← takes it back.
    cx.simulate_keystrokes("alt-left");
    assert!(!details(cx));
    assert!(bounds(cx, "genui-column-todo").contains(&bounds(cx, "genui-card-a").center()));

    // A click opens them, and they follow the card with the keyboard.
    click(cx, "genui-card-a");
    assert!(details(cx), "a click opens them");
    cx.simulate_keystrokes("alt-right");
    assert!(details(cx));
    // Dragged with its details open, they go.
    let (card, done) = (
        bounds(cx, "genui-card-a").center(),
        into(cx, "genui-column-done"),
    );
    drag(cx, card, done);
    assert!(!details(cx), "the drop kept them open");
    double_click(cx, "genui-card-b");
    assert!(cx.debug_bounds("genui-card-save").is_some(), "the editor");

    // An edit under way stays in sight when its card is dragged.
    cx.simulate_input("Sign up");
    let (card, doing) = (
        bounds(cx, "genui-card-b").center(),
        into(cx, "genui-column-doing"),
    );
    drag(cx, card, doing);
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("genui-card-save").is_some(),
        "the edit is hidden, and Enter would save it"
    );
}

#[gpui::test]
fn kanban_card_keeps_long_content_inside_the_card(cx: &mut TestAppContext) {
    let (_host, cx) = open(
        cx,
        "kanban",
        json!({
            "columns": [{"id": "todo", "label": "To do"}],
            "cards": [{
                "id": "a",
                "title": "A long card title that has to stay inside the card",
                "column": "todo",
                "description": "A description long enough to need truncation inside the card",
                "tags": [
                    "frontend-component-library",
                    "backend-api-integration",
                    "infrastructure-deployment"
                ],
                "assignee": "Alexandra Montgomery",
                "ref": "crates/app/src/features/genui/kanban.rs:1108",
                "agent": {"name": "really-long-subagent-name-that-does-not-fit-in-the-row"}
            }]
        }),
    );
    let card = bounds(cx, "genui-card-a");
    for selector in [
        "genui-card-ref-a",
        "genui-card-tag-a-0",
        "genui-card-tag-a-1",
        "genui-card-tag-a-2",
        "genui-card-agent-name-a",
    ] {
        let child = bounds(cx, selector);
        assert!(
            child.left() >= card.left() && child.right() <= card.right(),
            "{selector} overflows the card: {child:?} (card {card:?})"
        );
    }
}

/// Give the surface `width` x `height` px and draw the frames it asks for
/// then; one that keeps asking has a redraw loop.
fn resize(host: &Entity<Host>, width: f32, height: f32, cx: &mut VisualTestContext) {
    cx.update(|_, cx| {
        host.update(cx, |host, cx| {
            host.size = size(px(width), px(height));
            cx.notify();
        })
    });
    settle(cx);
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..4 {
        cx.run_until_parked();
        if cx.update(|window, cx| window.simulate_next_frame(cx)) == 0 {
            return;
        }
    }
    panic!("the surface keeps asking for frames");
}

const COLUMNS: [&str; 3] = [
    "genui-column-todo",
    "genui-column-doing",
    "genui-column-done",
];

/// Two cards to do, two being done, none done.
fn three_columns() -> Value {
    json!({
        "columns": [{"id": "todo", "label": "To do"}, {"id": "doing", "label": "Doing"}, {"id": "done", "label": "Done"}],
        "cards": [
            {"id": "a", "title": "Login", "column": "todo"},
            {"id": "b", "title": "Signup", "column": "todo"},
            {"id": "c", "title": "Search", "column": "doing"},
            {"id": "d", "title": "Export", "column": "doing"}
        ]
    })
}

fn wheel(cx: &mut VisualTestContext, at: Point<Pixels>, x: f32, y: f32) {
    cx.simulate_event(ScrollEvent {
        position: at,
        delta: ScrollDelta::Pixels(point(px(x), px(y))),
        ..Default::default()
    });
    settle(cx);
}

#[gpui::test]
fn kanban_columns_share_the_width_and_stack_when_too_narrow(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "kanban", three_columns());
    let near = |a: Pixels, b: f32| (f32::from(a) - b).abs() <= 1.5;
    for scale in [0.8, 1., 1.5] {
        cx.update(|window, _| window.set_rem_size(px(16. * scale)));
        // The card's width that gives each column `share` px at 100 %: three
        // of them, two gaps, the padding and the card's own border.
        let room = |share: f32| (share * 3. + 48.) * scale + 2.;
        // Wide, just enough, too narrow by a little, very narrow, and back.
        for (share, width) in [
            (400., Some(360.)),
            (240., Some(240.)),
            (202., Some(202.)),
            (198., None),
            (90., None),
            (202., Some(202.)),
        ] {
            resize(&host, room(share), 460., cx);
            let [todo, doing, done] = COLUMNS.map(|column| bounds(cx, column));
            let what = format!("{share} px a column at {scale}: {todo:?} {doing:?} {done:?}");
            match width {
                Some(width) => {
                    assert!(
                        todo.top() == doing.top() && doing.top() == done.top(),
                        "{what}"
                    );
                    assert!(
                        todo.right() < doing.left() && doing.right() < done.left(),
                        "{what}"
                    );
                    for column in [todo, doing, done] {
                        assert!(near(column.size.width, width * scale), "{what}");
                    }
                }
                None => {
                    assert!(
                        todo.left() == doing.left() && doing.left() == done.left(),
                        "{what}"
                    );
                    assert!(
                        todo.bottom() < doing.top() && doing.bottom() < done.top(),
                        "{what}"
                    );
                    for column in [todo, doing, done] {
                        assert!(
                            near(column.size.width, room(share) - 2. - 24. * scale),
                            "{what}"
                        );
                    }
                }
            }
            for (card, column) in [("genui-card-a", todo), ("genui-card-d", doing)] {
                let card = bounds(cx, card);
                assert!(
                    near(card.size.width, f32::from(column.size.width) - 16. * scale),
                    "{what}"
                );
                assert!(column.contains(&card.center()), "{what}");
            }
        }
    }
}

/// Less than a pixel is enough to cross the limit (650 px here).
#[gpui::test]
fn kanban_columns_stack_as_soon_as_the_limit_is_crossed(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "kanban", three_columns());
    for (width, stacked) in [(650.5, false), (649.6, true), (650.5, false)] {
        resize(&host, width, 460., cx);
        let [todo, doing, _] = COLUMNS.map(|column| bounds(cx, column));
        assert_eq!(todo.left() == doing.left(), stacked, "at {width}");
    }
}

#[gpui::test]
fn kanban_stacked_board_scrolls_down_and_takes_drags_keys_and_new_cards(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "kanban", three_columns());
    resize(&host, 320., 460., cx);
    // Between Search and Export.
    let [a, c, d] = ["genui-card-a", "genui-card-c", "genui-card-d"].map(|card| bounds(cx, card));
    let between = (c.center().y + d.center().y) / 2.;
    drag(cx, a.center(), point(a.center().x, between));
    let [a, c, d] =
        ["genui-card-a", "genui-card-c", "genui-card-d"].map(|card| bounds(cx, card).top());
    assert!(c < a && a < d, "dropped between them: {c:?} {a:?} {d:?}");

    cx.simulate_keystrokes("escape");

    resize(&host, 320., 300., cx);

    // Never sideways; down to the last column, where a drag finds its place.
    let first = bounds(cx, COLUMNS[0]);
    let at = a_point_on(&host, cx);
    wheel(cx, at, -200., 0.);
    assert_eq!(bounds(cx, COLUMNS[0]).origin, first.origin);
    wheel(cx, at, 0., -2000.);
    assert!(bounds(cx, COLUMNS[0]).top() < first.top());
    let (d, done) = (bounds(cx, "genui-card-d").center(), bounds(cx, COLUMNS[2]));
    cx.simulate_mouse_down(d, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(done.center(), Some(MouseButton::Left), Modifiers::none());
    settle(cx);
    let now = bounds(cx, COLUMNS[2]).center();
    cx.simulate_mouse_move(now, Some(MouseButton::Left), Modifiers::none());
    settle(cx);
    cx.simulate_mouse_up(now, MouseButton::Left, Modifiers::none());
    settle(cx);
    assert!(bounds(cx, COLUMNS[2]).contains(&bounds(cx, "genui-card-d").center()));

    cx.simulate_keystrokes("escape");

    // The wheel under a card held still: it lands in the column shown there.
    let d = bounds(cx, "genui-card-d").center();
    cx.simulate_mouse_down(d, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(
        d - point(px(0.), px(8.)),
        Some(MouseButton::Left),
        Modifiers::none(),
    );
    settle(cx);
    wheel(cx, d, 0., 2000.);
    let held = d - point(px(0.), px(8.));
    let under = COLUMNS
        .into_iter()
        .find(|column| bounds(cx, column).contains(&held))
        .expect("a column under the card");
    assert_ne!(under, COLUMNS[2]);
    cx.simulate_mouse_up(held, MouseButton::Left, Modifiers::none());
    settle(cx);
    assert!(bounds(cx, under).contains(&bounds(cx, "genui-card-d").center()));

    cx.simulate_keystrokes("escape");

    // The keyboard moves by board order, and a new card goes where asked.
    click(cx, "genui-card-b");
    cx.simulate_keystrokes("alt-right escape");
    assert!(bounds(cx, COLUMNS[1]).contains(&bounds(cx, "genui-card-b").center()));
    let todo = bounds(cx, COLUMNS[0]);
    let add = point(todo.left() + px(40.), todo.bottom() - px(15.));
    cx.simulate_click(add, Modifiers::none());
    cx.simulate_input("Billing");
    cx.simulate_keystrokes("enter escape");
    assert!(bounds(cx, COLUMNS[0]).contains(&bounds(cx, "genui-card-billing").center()));
}

fn hold(cx: &mut VisualTestContext, from: Point<Pixels>, to: Point<Pixels>) {
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    hover(cx, to);
}

fn hover(cx: &mut VisualTestContext, at: Point<Pixels>) {
    cx.simulate_mouse_move(at, Some(MouseButton::Left), Modifiers::none());
    settle(cx);
}

fn release(cx: &mut VisualTestContext, at: Point<Pixels>) {
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    settle(cx);
    // The dropped card's details would cover the next ones.
    cx.simulate_keystrokes("escape");
    settle(cx);
}

/// The column drawn at `at`.
fn column_at(cx: &mut VisualTestContext, at: Point<Pixels>) -> Option<&'static str> {
    COLUMNS
        .into_iter()
        .find(|column| bounds(cx, column).contains(&at))
}

/// The column the held card would land in.
fn aimed(host: &Entity<Host>, cx: &mut VisualTestContext) -> String {
    cx.update(|_, cx| match &host.read(cx).view.read(cx).body {
        Some(Body::Kanban(s)) => {
            let target = s.drag.as_ref().and_then(|d| d.target.clone());
            format!("genui-column-{}", target.expect("a held card").0)
        }
        _ => panic!("not a board"),
    })
}

/// A first, a middle and a last card, tall and short; an only card in a
/// column that starts work; an empty column.
fn tall_board() -> Value {
    let tall = |id: &str, column: &str| json!({"id": id, "title": id, "column": column, "description": "d", "tags": ["x"]});
    json!({
        "columns": [{"id": "todo", "label": "To do"}, {"id": "doing", "label": "Doing", "starts": true}, {"id": "done", "label": "Done"}],
        "cards": [tall("a", "todo"), {"id": "b", "title": "b", "column": "todo"}, tall("e", "todo"), tall("f", "doing")]
    })
}

#[gpui::test]
fn kanban_stacked_card_stays_in_the_column_under_the_pointer(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "kanban", tall_board());
    resize(&host, 340., 700., cx);
    for (card, home) in [
        ("genui-card-a", COLUMNS[0]),
        ("genui-card-b", COLUMNS[0]),
        ("genui-card-e", COLUMNS[0]),
        ("genui-card-f", COLUMNS[1]),
    ] {
        for grab in [0.05, 0.25, 0.5, 0.75, 0.95] {
            for dy in [-6., 6.] {
                let held = bounds(cx, card);
                let from = point(held.center().x, held.top() + held.size.height * grab);
                let to = from + point(px(0.), px(dy));
                hold(cx, from, to);
                let what = format!("{card} taken at {grab} and moved {dy} px");
                assert_eq!(column_at(cx, to), Some(home), "{what}");
                release(cx, to);
                let card = bounds(cx, card).center();
                assert_eq!(column_at(cx, card), Some(home), "{what}");
            }
        }
    }
    assert!(sent(&host, cx).is_empty(), "nothing was dispatched");
}

#[gpui::test]
fn kanban_stacked_columns_hold_still_under_a_held_card(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "kanban", tall_board());
    // Whole, then scrolled to its end.
    for (height, scroll) in [(700., 0.), (430., -2000.)] {
        resize(&host, 340., height, cx);
        let at = a_point_on(&host, cx);
        wheel(cx, at, 0., scroll);
        let boxes = COLUMNS.map(|column| bounds(cx, column));
        let card = bounds(cx, "genui-card-e");
        let (x, start) = (card.center().x, f32::from(card.bottom()) - 12.);
        let end = f32::from(boxes[2].bottom()) - 2.;
        hold(cx, point(px(x.into()), px(start)), point(x, px(start + 5.)));
        // Down through the three columns and back up.
        let down: Vec<f32> = (0..)
            .map(|i| start + 5. + 3. * i as f32)
            .take_while(|y| *y < end)
            .collect();
        let mut seen = Vec::new();
        for y in down.iter().chain(down.iter().rev()) {
            hover(cx, point(x, px(*y)));
            assert_eq!(COLUMNS.map(|column| bounds(cx, column)), boxes, "at {y}");
            let aimed = aimed(&host, cx);
            if let Some(ix) = boxes.iter().position(|b| b.contains(&point(x, px(*y)))) {
                assert_eq!(aimed, COLUMNS[ix], "at {y}");
            }
            if seen.last() != Some(&aimed) {
                seen.push(aimed);
            }
        }
        assert_eq!(seen, [0, 1, 2, 1, 0].map(|ix| COLUMNS[ix]), "no flicker");
        // Over the border, back and forth.
        for _ in 0..3 {
            for (y, column) in [
                (boxes[1].bottom() - px(1.), 1),
                (boxes[2].top() + px(1.), 2),
            ] {
                hover(cx, point(x, y));
                assert_eq!(aimed(&host, cx), COLUMNS[column]);
            }
        }
        // Into the empty column, and home again for the next round.
        let empty = point(x, boxes[2].top() + px(20.));
        hover(cx, empty);
        release(cx, empty);
        let card = bounds(cx, "genui-card-e").center();
        assert_eq!(column_at(cx, card), Some(COLUMNS[2]));
        click(cx, "genui-card-e");
        cx.simulate_keystrokes("alt-left alt-left escape");
        settle(cx);
        // Dragged, nothing was sent; moved by Alt-←, it passed once through
        // the column that starts work.
        assert_eq!(sent(&host, cx).len(), 1);
    }
}

/// A point on the board, for the wheel.
fn a_point_on(host: &Entity<Host>, cx: &mut VisualTestContext) -> Point<Pixels> {
    let size = cx.update(|_, cx| host.read(cx).size);
    point(px(16.) + size.width / 2., px(16.) + size.height / 2.)
}

#[gpui::test]
fn kanban_resize_keeps_the_edit_the_selection_and_the_drag(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "kanban", three_columns());
    // An edit begun side by side is saved stacked; the card stays selected.
    double_click(cx, "genui-card-a");
    cx.simulate_input("Sign in");
    resize(&host, 600., 460., cx);
    assert!(bounds(cx, COLUMNS[0]).bottom() < bounds(cx, COLUMNS[1]).top());
    cx.simulate_keystrokes("enter alt-down");
    assert!(bounds(cx, "genui-card-b").top() < bounds(cx, "genui-card-a").top());

    cx.simulate_keystrokes("escape");

    // Held by its right end, in a board that goes back side by side: the
    // narrower card is still under the pointer and lands where it shows.
    let card = bounds(cx, "genui-card-a");
    let held = point(card.right() - px(10.), card.center().y);
    cx.simulate_mouse_down(held, MouseButton::Left, Modifiers::none());
    let held = held + point(px(0.), px(8.));
    cx.simulate_mouse_move(held, Some(MouseButton::Left), Modifiers::none());
    settle(cx);
    resize(&host, 900., 460., cx);
    assert!(bounds(cx, "genui-card-a").contains(&held));
    assert!(bounds(cx, COLUMNS[1]).contains(&held));
    cx.simulate_mouse_up(held, MouseButton::Left, Modifiers::none());
    settle(cx);
    assert!(bounds(cx, COLUMNS[1]).contains(&bounds(cx, "genui-card-a").center()));

    click(cx, "genui-panel-send");
    let event = last_event(&host, cx);
    let card = &event["spec"]["cards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "a");
    assert_eq!(card.unwrap()["title"], "Sign in");
}

/// The line is what tells two refs to one file apart: the name is cut, the
/// line never, wherever the chip is drawn.
#[gpui::test]
fn a_file_reference_cuts_its_name_and_keeps_its_line(cx: &mut TestAppContext) {
    let code_ref = "docs/a-very-long-database-design-document-name.md:1143-1208";
    let item = |label: &str| json!({"id": "a", "title": label, "label": label, "ref": code_ref});
    let mut card = item("Login");
    card["tags"] = json!(["frontend", "backend", "infrastructure", "docs"]);
    card["assignee"] = json!("Ada Lovelace");
    let long = "a long checklist label that fills its row ".repeat(6);
    for (kind, spec, clicked, chip, line) in [
        (
            "kanban",
            json!({"columns": ["To do", "Doing", "Done"], "cards": [card]}),
            Some("genui-card-a"),
            "genui-card-ref-a",
            "genui-card-ref-a-line",
        ),
        (
            "kanban",
            json!({"columns": ["To do"], "cards": [card]}),
            Some("genui-card-a"),
            "genui-card-details-ref-a",
            "genui-card-details-ref-a-line",
        ),
        (
            "checklist",
            json!({"items": [item(&long)]}),
            None,
            "genui-item-ref-a",
            "genui-item-ref-a-line",
        ),
        (
            "table",
            json!({"columns": [{"key": "name", "label": "Name"}], "rows": [{"id": "a", "cells": {"name": long}, "ref": code_ref}]}),
            None,
            "genui-row-ref-a",
            "genui-row-ref-a-line",
        ),
    ] {
        let (host, cx) = open(cx, kind, spec);
        // Three columns of 200 px.
        resize(&host, 652., 460., cx);
        if let Some(card) = clicked {
            click(cx, card);
        }
        let (chip_at, line_at) = (bounds(cx, chip), bounds(cx, line));
        let what = format!("{chip}: {chip_at:?}, line {line_at:?}");
        // Ten characters of 11 px mono.
        assert!(line_at.size.width > px(50.), "{what}");
        assert!(
            line_at.right() <= chip_at.right() && line_at.left() > chip_at.left() + px(20.),
            "{what}"
        );
        if chip == "genui-card-ref-a" {
            let card = bounds(cx, "genui-card-a");
            assert!(
                chip_at.left() >= card.left() && chip_at.right() <= card.right(),
                "{what} {card:?}"
            );
        }
    }
}

/// The code size makes the chip's text bigger, not its place: a table's Code
/// column, a card, a panel.
#[gpui::test]
fn a_file_reference_stays_in_its_place_at_any_code_size(cx: &mut TestAppContext) {
    if crate::features::workspace::isolate_test_homes(
        "features::genui::tests::panels::a_file_reference_stays_in_its_place_at_any_code_size",
    ) {
        return;
    }
    let code_ref = "docs/a-very-long-database-design-document-name.md:1143-1208";
    let card = json!({"id": "a", "title": "Login", "ref": code_ref, "tags": ["frontend", "backend", "docs"], "assignee": "Ada"});
    let long = "a long label that fills its row ".repeat(6);
    cx.update(|cx| {
        gpui_kit::init(cx);
        themes::init(cx);
    });
    for code_size in [10., 13., 18., 20., 24., 32.] {
        cx.update(|cx| {
            let fonts = &mut cx.global_mut::<themes::Themes>().fonts;
            fonts.set_size(themes::FontSlot::Code, code_size);
            ui::apply_theme(cx);
        });
        // The lines' own width: a checklist row has room for them.
        let (_, view) = open(
            cx,
            "checklist",
            json!({"items": [{"id": "a", "label": "x", "ref": "a:1143-1208"}]}),
        );
        let whole = bounds(view, "genui-item-ref-a-line").size.width;
        for (kind, spec, chip, line) in [
            (
                "table",
                json!({"columns": [{"key": "name", "label": "Name"}], "rows": [{"id": "a", "cells": {"name": long}, "ref": code_ref}]}),
                "genui-row-ref-a",
                "genui-row-ref-a-line",
            ),
            (
                "kanban",
                json!({"columns": ["To do", "Doing", "Done"], "cards": [card]}),
                "genui-card-ref-a",
                "genui-card-ref-a-line",
            ),
            (
                "checklist",
                json!({"items": [{"id": "a", "label": long, "ref": code_ref}]}),
                "genui-item-ref-a",
                "genui-item-ref-a-line",
            ),
        ] {
            let (host, cx) = open(cx, kind, spec);
            // Three columns of 200 px.
            resize(&host, 652., 460., cx);
            let (chip, line) = (bounds(cx, chip), bounds(cx, line));
            let what = format!("{kind} at {code_size}: {chip:?}, line {line:?} of {whole:?}");
            // The Code column is 132 px wide; the card also has its padding,
            // the assignee and the gap before it.
            assert!(kind != "table" || chip.size.width <= px(132.), "{what}");
            if kind == "kanban" {
                let end = bounds(cx, "genui-card-a").right() - px(10. + 20. + 4.);
                assert!(chip.right() <= end, "{what}, in {end:?}");
            }
            assert!(line.right() <= chip.right(), "{what}");
            // Cut only when they don't fit beside the icon.
            if whole + px(28.) <= px(132.) {
                assert!(line.size.width >= whole - px(0.5), "{what}");
            }
        }
    }
}

#[gpui::test]
fn chart_hover_select_and_ask(cx: &mut TestAppContext) {
    let (host, cx) = open(
        cx,
        "chart",
        json!({"type": "bar", "labels": ["a", "b", "c"], "series": [{"name": "Load", "values": [10, 20, 30]}], "unit": "ms"}),
    );
    // Over the middle bar, low enough to be inside it.
    let chart = bounds(cx, "genui-chart");
    let at = point(chart.center().x + px(15.), chart.bottom() - px(35.));
    cx.simulate_mouse_move(at, None, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
    click(cx, "genui-chart-ask");
    let asked = cx.update(|_, cx| {
        host.read(cx).seen.last()
            == Some(&Seen::Ask(
                "About b (20 ms) in the “Test chart” chart (ui-chart): ".into(),
            ))
    });
    assert!(asked, "Ask about this names the selected value");
    // Read-only: nothing to send.
    assert_eq!(pending(&host, cx), 0);
}

// ── Driving the agent and live data ─────────────────────────────────────────

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gentle_core::genui::live::Source;

use super::super::live::{LiveEnv, SharedEnv};

/// The view `open` shows.
fn view(host: &Entity<Host>, cx: &mut VisualTestContext) -> Entity<PanelView> {
    cx.update(|_, cx| host.read(cx).view.clone())
}

/// Join a conversation's live data, as `GenUi` does for every panel.
fn attach(host: &Entity<Host>, env: &SharedEnv, cx: &mut VisualTestContext) {
    let view = view(host, cx);
    let env = env.clone();
    cx.update(|_, cx| view.update(cx, |view, cx| view.attach(env, cx)));
    cx.run_until_parked();
}

/// The conversation hands over `source`'s data, as `GenUi::feed` does.
fn feed(
    host: &Entity<Host>,
    env: &SharedEnv,
    source: Source,
    data: Value,
    cx: &mut VisualTestContext,
) {
    env.borrow_mut().feeds.insert(source, data);
    let view = view(host, cx);
    cx.update(|_, cx| view.update(cx, |view, cx| view.feed(source, cx)));
    cx.run_until_parked();
}

fn reads(host: &Entity<Host>, cx: &mut VisualTestContext) -> usize {
    cx.update(|_, cx| {
        host.read(cx)
            .view
            .read(cx)
            .live
            .as_ref()
            .map_or(0, |l| l.reads)
    })
}

#[gpui::test]
fn run_plan_skips_and_sends_the_next_step(cx: &mut TestAppContext) {
    let (host, cx) = open(
        cx,
        "checklist",
        json!({"run": true, "items": [
            {"id": "backup", "label": "Back up", "done": true},
            {"id": "migrate", "label": "Migrate"},
            {"id": "verify", "label": "Verify"}
        ]}),
    );
    // Skipping is an edit like any other; Run next sends it with the request.
    click(cx, "genui-item-skip-migrate");
    assert_eq!(pending(&host, cx), 1);
    assert!(sent(&host, cx).is_empty(), "skipping alone sends nothing");
    click(cx, "genui-run-next");
    let event = last_event(&host, cx);
    assert_eq!(ops(&event), vec!["status", "run"]);
    assert_eq!(
        event["changes"][1],
        json!({"op": "run", "mode": "step", "item": "verify"})
    );
    assert_eq!(
        event["summary"],
        json!([
            "skipped “Migrate”",
            "asked the agent to do step 3 “Verify” next"
        ])
    );
    assert_eq!(event["spec"]["run"], "step");
    assert_eq!(event["spec"]["items"][2]["status"], "running");
    // While a step runs, the bar offers Stop, which goes out at once too.
    answer(&host, 1, Ok(2), cx);
    click(cx, "genui-run-stop");
    let event = last_event(&host, cx);
    assert_eq!(ops(&event), vec!["stop"]);
    assert_eq!(event["spec"]["run"], "idle");
}

#[gpui::test]
fn run_plan_toggle_then_run_sends_the_whole_plan(cx: &mut TestAppContext) {
    let (host, cx) = open(
        cx,
        "checklist",
        json!({"items": [{"id": "plan", "label": "Plan"}, {"id": "ship", "label": "Ship"}]}),
    );
    assert!(
        cx.debug_bounds("genui-run-all").is_none(),
        "a plain checklist"
    );
    click(cx, "genui-run-plan");
    click(cx, "genui-run-all");
    let event = last_event(&host, cx);
    assert_eq!(ops(&event), vec!["run"]);
    assert_eq!(
        event["changes"][0],
        json!({"op": "run", "mode": "all", "item": "plan"})
    );
    assert_eq!(event["summary"], json!(["ran the plan from step 1 “Plan”"]));
}

#[gpui::test]
fn kanban_drop_into_a_starts_column_dispatches_and_follows_the_subagent(cx: &mut TestAppContext) {
    let (host, cx) = open(
        cx,
        "kanban",
        json!({
            "columns": [
                {"id": "todo", "label": "To do"},
                {"id": "doing", "label": "In progress", "starts": true},
                {"id": "done", "label": "Done"}
            ],
            "cards": [{"id": "a", "title": "Login", "column": "todo", "agent": {"name": "worker", "task": "Build the login form"}}]
        }),
    );
    let env = SharedEnv::default();
    attach(&host, &env, cx);
    let card = bounds(cx, "genui-card-a").center();
    let doing = bounds(cx, "genui-column-doing");
    drag(cx, card, point(doing.center().x, doing.origin.y + px(50.)));
    // Sent at once, without Send: the agent dispatches the subagent.
    let event = last_event(&host, cx);
    assert_eq!(ops(&event), vec!["order", "dispatch"]);
    assert_eq!(
        event["changes"][1],
        json!({"op": "dispatch", "card": "a", "column": "doing", "agent": {"name": "worker", "task": "Build the login form"}})
    );
    assert_eq!(
        event["summary"][1],
        "asked the agent to dispatch the worker subagent for “Login” (In progress)"
    );
    answer(&host, 1, Ok(2), cx);

    // The agent reports the subagent's id; the card follows its live status.
    let view = view(&host, cx);
    let snapshot = Snapshot {
        id: "ui-kanban".into(),
        version: 3,
        kind: "kanban".into(),
        title: "Test kanban".into(),
        spec: json!({
            "columns": [
                {"id": "todo", "label": "To do"},
                {"id": "doing", "label": "In progress", "starts": true},
                {"id": "done", "label": "Done"}
            ],
            "cards": [{"id": "a", "title": "Login", "column": "doing", "agent": {"name": "worker"}, "agentId": "sa-1"}]
        }),
        closed: false,
    };
    cx.update(|_, cx| view.update(cx, |view, cx| view.set_snapshot(&snapshot, false, cx)));
    assert!(cx.update(|_, cx| view.read(cx).wants(Source::Subagents)));
    feed(
        &host,
        &env,
        Source::Subagents,
        json!([{"id": "sa-1", "agent": "worker", "status": "running", "step": "writing", "cost": 0.12, "active": true}]),
        cx,
    );
    assert!(cx.debug_bounds("genui-card-agent-a").is_some());
    click(cx, "genui-card-a");
    click(cx, "genui-card-stop");
    let stopped =
        cx.update(|_, cx| host.read(cx).seen.last() == Some(&Seen::CancelSubagent("sa-1".into())));
    assert!(stopped, "Stop subagent asks for cancel_subagent");
    assert_eq!(
        sent(&host, cx).len(),
        1,
        "a move within it dispatches nothing more"
    );
}

#[gpui::test]
fn live_jobs_fill_a_table(cx: &mut TestAppContext) {
    let (host, cx) = open(
        cx,
        "table",
        json!({
            "columns": [{"key": "label", "label": "Job"}, {"key": "status", "type": "status"}],
            "rows": [],
            "live": {"source": "jobs"}
        }),
    );
    let env = SharedEnv::default();
    attach(&host, &env, cx);
    assert!(cx.debug_bounds("genui-live").is_some(), "the Live chip");
    feed(
        &host,
        &env,
        Source::Jobs,
        json!([{"id": "7", "label": "npm run dev", "status": "running"}]),
        cx,
    );
    assert!(cx.debug_bounds("genui-row-7").is_some());
    feed(
        &host,
        &env,
        Source::Jobs,
        json!([
            {"id": "7", "label": "npm run dev", "status": "done"},
            {"id": "8", "label": "cargo test", "status": "running"}
        ]),
        cx,
    );
    assert!(cx.debug_bounds("genui-row-8").is_some());
    let status = cx.update(|_, cx| match &host.read(cx).view.read(cx).body {
        Some(super::super::panel::Body::Table(s)) => s.edits.base().cell("7", "status").clone(),
        _ => Value::Null,
    });
    assert_eq!(status, json!("done"));
    assert_eq!(pending(&host, cx), 0, "live rows aren't the user's edits");

    // Paused, new data waits; resumed, it shows.
    click(cx, "genui-live-pause");
    feed(&host, &env, Source::Jobs, json!([]), cx);
    assert!(cx.debug_bounds("genui-row-8").is_some());
    click(cx, "genui-live-pause");
    assert!(cx.debug_bounds("genui-row-8").is_none());
}

#[gpui::test]
fn a_command_source_runs_nothing_until_the_user_allows_it(cx: &mut TestAppContext) {
    let (host, cx) = open(
        cx,
        "table",
        json!({
            "columns": [{"key": "line", "label": "Output"}],
            "live": {"command": {"cmd": "echo hi", "parse": "lines"}, "interval": 5, "map": {"columns": {"line": "$"}}}
        }),
    );
    let env: SharedEnv = Rc::new(RefCell::new(LiveEnv {
        workspace: Some(std::env::temp_dir()),
        ..LiveEnv::default()
    }));
    attach(&host, &env, cx);
    assert!(
        cx.debug_bounds("genui-live-consent").is_some(),
        "the card asks"
    );
    cx.executor().advance_clock(Duration::from_secs(60));
    cx.run_until_parked();
    assert_eq!(reads(&host, cx), 0, "nothing runs while it asks");

    click(cx, "genui-live-deny");
    cx.executor().advance_clock(Duration::from_secs(60));
    cx.run_until_parked();
    assert_eq!(reads(&host, cx), 0, "nor once denied");
    assert!(cx.debug_bounds("genui-live-consent").is_none());

    click(cx, "genui-live-ask-again");
    click(cx, "genui-live-allow-once");
    assert_eq!(reads(&host, cx), 1, "allowed: it runs at once");
    assert!(
        cx.debug_bounds("genui-row-row-1").is_some(),
        "its output fills the table"
    );
    assert!(
        env.borrow().allowed.is_empty(),
        "once is for this card only"
    );
}

// ── Change review ───────────────────────────────────────────────────────────

fn review_spec() -> Value {
    json!({
        "summary": "Rename login to sign_in",
        "files": [
            {"path": "src/auth.rs", "hunks": [
                {"id": "sig", "oldStart": 1, "newStart": 1, "lines": [" fn main() {", "-    login();", "+    sign_in();", " }"]},
                {"id": "doc", "oldStart": 20, "newStart": 20, "lines": ["-// logs in", "+// signs in"]}
            ]},
            {"path": "README.md", "hunks": [
                {"id": "readme", "oldStart": 3, "newStart": 3, "lines": ["+Sign in with OAuth."]}
            ]}
        ]
    })
}

#[gpui::test]
fn review_decides_by_click_and_keys_then_sends_decisions(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "review", review_spec());
    click(cx, "genui-hunk-accept-sig");
    assert_eq!(pending(&host, cx), 1);

    // The click made "sig" current: j moves to "doc", r rejects it, c
    // comments on it.
    cx.simulate_keystrokes("j r c");
    cx.simulate_input("keep the old wording");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(pending(&host, cx), 2);

    // A second press of the same decision leaves the hunk undecided again.
    click(cx, "genui-hunk-accept-sig");
    assert_eq!(pending(&host, cx), 1);
    click(cx, "genui-hunk-accept-sig");

    // The file list scrolls to README; its header accepts the whole file.
    click(cx, "genui-review-file-README.md");
    click(cx, "genui-review-accept-file-README.md");
    assert_eq!(pending(&host, cx), 3);

    click(cx, "genui-panel-send");
    let event = last_event(&host, cx);
    assert_eq!(event["version"], 1);
    assert_eq!(
        event["changes"],
        json!([
            {"op": "decide", "hunk": "sig", "decision": "accepted"},
            {"op": "decide", "hunk": "doc", "decision": "rejected", "comment": "keep the old wording"},
            {"op": "decide", "hunk": "readme", "decision": "accepted"}
        ])
    );
    assert_eq!(
        event["summary"],
        json!([
            "accepted hunk 1 of src/auth.rs",
            "rejected hunk 2 of src/auth.rs, commenting “keep the old wording”",
            "accepted README.md"
        ])
    );
    assert_eq!(
        event["spec"]["files"][0]["hunks"][1]["decision"],
        "rejected"
    );

    // The extension took them; the agent then marks what it applied.
    answer(&host, 1, Ok(2), cx);
    assert_eq!(pending(&host, cx), 0);
    let mut spec = event["spec"].clone();
    spec["files"][0]["hunks"][0]["applied"] = json!(true);
    let view = cx.update(|_, cx| host.read(cx).view.clone());
    let snapshot = Snapshot {
        id: "ui-review".into(),
        version: 3,
        kind: "review".into(),
        title: "Test review".into(),
        spec,
        closed: false,
    };
    cx.update(|_, cx| view.update(cx, |view, cx| view.set_snapshot(&snapshot, false, cx)));
    cx.run_until_parked();
    // Applied hunks are final: no decision buttons on them.
    cx.update(|window, cx| view.update(cx, |view, cx| view.select_file("src/auth.rs", window, cx)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("genui-hunk-bar-sig").is_some());
    assert!(cx.debug_bounds("genui-hunk-accept-sig").is_none());
    assert!(cx.debug_bounds("genui-hunk-accept-doc").is_some());
}

#[gpui::test]
fn review_accept_advances_to_the_next_hunk(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "review", review_spec());
    click(cx, "genui-review-file-src/auth.rs");
    cx.simulate_keystrokes("a a");
    cx.run_until_parked();
    assert_eq!(pending(&host, cx), 2);
    click(cx, "genui-panel-send");
    assert_eq!(
        last_event(&host, cx)["changes"],
        json!([
            {"op": "decide", "hunk": "sig", "decision": "accepted"},
            {"op": "decide", "hunk": "doc", "decision": "accepted"}
        ])
    );
}

#[gpui::test]
fn review_reject_advances_to_the_next_hunk(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "review", review_spec());
    click(cx, "genui-review-file-src/auth.rs");
    cx.simulate_keystrokes("r r");
    cx.run_until_parked();
    assert_eq!(pending(&host, cx), 2);
    click(cx, "genui-panel-send");
    assert_eq!(
        last_event(&host, cx)["changes"],
        json!([
            {"op": "decide", "hunk": "sig", "decision": "rejected"},
            {"op": "decide", "hunk": "doc", "decision": "rejected"}
        ])
    );
}

#[gpui::test]
fn review_long_lines_keep_decisions_in_view(cx: &mut TestAppContext) {
    let mut spec = review_spec();
    spec["files"][0]["hunks"][1]["lines"][1] = json!(format!("+// {}", "word ".repeat(80)));
    let (host, cx) = open(cx, "review", spec);
    for (width, rem) in [(900., 12.8), (640., 16.), (940., 24.)] {
        cx.simulate_resize(gpui_kit::size(px(width), px(700.)));
        cx.update(|window, _| window.set_rem_size(px(rem)));
        host.update(cx, |_, cx| cx.notify());
        // Leave room for the filename between the status chip and counts.
        let file = bounds(cx, "genui-review-file-src/auth.rs");
        assert!(
            file.size.width >= px(6. * rem),
            "file row collapsed: {file:?}"
        );
        for selector in [
            "genui-review-accept-all",
            "genui-review-accept-file-src/auth.rs",
            "genui-review-reject-file-src/auth.rs",
            "genui-hunk-accept-sig",
        ] {
            let button = bounds(cx, selector);
            assert!(
                button.left() >= px(rem) && button.right() <= px(width - rem),
                "{selector} clipped at {width}px with {rem}px rem: {button:?}"
            );
        }
    }
    click(cx, "genui-review-accept-file-src/auth.rs");
    assert_eq!(pending(&host, cx), 2);
    click(cx, "genui-review-accept-all");
    assert_eq!(pending(&host, cx), 3);
}

#[gpui::test]
fn review_accept_all_then_undo(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "review", review_spec());
    click(cx, "genui-review-accept-all");
    assert_eq!(pending(&host, cx), 3);
    let progress = cx.update(|_, cx| match &host.read(cx).view.read(cx).body {
        Some(super::super::panel::Body::Review(s)) => s
            .edits
            .working()
            .progress(&|key| crate::shared::language::text(cx, key)),
        _ => String::new(),
    });
    assert_eq!(progress, "3 of 3 hunks decided");
    // One step undoes the whole Accept all.
    let view = cx.update(|_, cx| host.read(cx).view.clone());
    cx.update(|_, cx| view.update(cx, |view, cx| view.undo(cx)));
    assert_eq!(pending(&host, cx), 0);
}

/// Stands in for the conversation's rows: one `gentle_ui` tool item.
struct Conversation {
    genui: super::super::GenUi,
    items: Vec<gentle_core::transcript::Item>,
}

impl Render for Conversation {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().children(
            (self.items.iter().enumerate()).map(|(ix, item)| self.genui.render_tool(ix, item, cx)),
        )
    }
}

#[gpui::test]
fn a_waiting_review_shows_while_its_call_runs(cx: &mut TestAppContext) {
    use gentle_core::transcript::{Item, ToolStatus};
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let item = |details: Value| Item::Tool {
        call_id: "c1".into(),
        name: "gentle_ui".into(),
        args: json!({"action": "show", "kind": "review", "wait": true}),
        status: ToolStatus::Running,
        output: String::new(),
        images: Vec::new(),
        details,
        duration_ms: None,
    };
    let (view, cx) = cx.add_window_view(|_, _| Conversation {
        genui: Default::default(),
        items: vec![item(Value::Null)],
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("genui-hunk-bar-sig").is_none(),
        "still drawing"
    );

    // The partial result carries the surface: the live card shows at once.
    let details = json!({"id": "rv", "version": 1, "kind": "review", "title": "Rename", "spec": review_spec()});
    cx.update(|_, cx| {
        view.update(cx, |this, cx| {
            this.items = vec![item(details)];
            this.genui.sync(&this.items, 0, false, cx);
            cx.notify();
        })
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("genui-hunk-bar-sig").is_some());
}

/// A surface shown again and again leaves one row where it first was, however
/// many versions it had since.
#[gpui::test]
fn older_versions_leave_one_row(cx: &mut TestAppContext) {
    use gentle_core::transcript::{Item, ToolStatus};
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let items = |versions: u64| -> Vec<Item> {
        let shown = |version: u64| Item::Tool {
            call_id: format!("c{version}"),
            name: "gentle_ui".into(),
            args: json!({"action": "show", "kind": "review"}),
            status: ToolStatus::Done,
            output: String::new(),
            images: Vec::new(),
            details: json!({"id": "rv", "version": version, "kind": "review", "title": "Rename",
                "spec": review_spec()}),
            duration_ms: None,
        };
        (1..=versions).map(shown).collect()
    };
    let (view, cx) = cx.add_window_view(|_, _| Conversation {
        genui: Default::default(),
        items: Vec::new(),
    });
    let mut live_card_at = |versions: u64| {
        cx.update(|_, cx| {
            view.update(cx, |this, cx| {
                this.items = items(versions);
                this.genui.sync(&this.items, 0, true, cx);
                cx.notify();
            })
        });
        cx.run_until_parked();
        bounds(cx, "genui-hunk-bar-sig").origin.y
    };
    let (one, two, four) = (live_card_at(1), live_card_at(2), live_card_at(4));
    assert!(two > one, "the first says it is updated below");
    assert_eq!(four, two);
}
