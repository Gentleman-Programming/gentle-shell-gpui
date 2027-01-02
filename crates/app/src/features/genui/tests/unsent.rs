//! A panel's unsent edits kept as JSON and put back in a new view, as when
//! the app is closed and opened, for every kind built on `Edits`.

use gentle_core::genui::review::{self, Decision};
use gentle_core::genui::states::StateKind;
use gentle_core::genui::{
    Snapshot, checklist, erd, form, kanban, sequence, states, table, timeline,
};
// Not a glob: GPUI exports a `test` attribute that would shadow `#[test]`.
use gentle_core::transcript::Item;
use gpui_kit::{App, AppContext as _, Entity, TestAppContext};
use serde_json::{Value, json};

use super::super::panel::{Body, PanelView};

fn panel(kind: &str, spec: &Value, cx: &mut App) -> Entity<PanelView> {
    let snapshot = Snapshot {
        id: "ui".into(),
        version: 3,
        kind: kind.into(),
        title: String::new(),
        spec: spec.clone(),
        closed: false,
    };
    let view = cx.new(|cx| PanelView::new(&snapshot, cx));
    assert_eq!(view.read(cx).error, None, "{kind}");
    view
}

/// Two edits of the kind's own, through the edit path the panel uses.
fn edit(body: &mut Body) -> Option<Result<(), String>> {
    let id = |id: &str| id.to_string();
    Some(match body {
        Body::Table(s) => (s.edits)
            .edit(&table::Change::Select {
                rows: vec![id("b")],
            })
            .and(s.edits.edit(&table::Change::EditCell {
                row: id("a"),
                column: id("n"),
                value: json!(7),
            })),
        Body::Checklist(s) => (s.edits)
            .edit(&checklist::Change::Order {
                parent: None,
                items: vec![id("b"), id("a")],
            })
            .and(s.edits.edit(&checklist::Change::Toggle {
                item: id("a"),
                done: true,
            })),
        Body::Kanban(s) => ["a", "b"]
            .map(|card| kanban::Change::Order {
                column: id(if card == "a" { "doing" } else { "done" }),
                cards: vec![id(card)],
            })
            .iter()
            .try_for_each(|change| s.edits.edit(change)),
        Body::Review(s) => ["a", "b"]
            .map(|hunk| review::Change::Decide {
                hunk: id(hunk),
                decision: Some(Decision::Accepted),
                comment: None,
            })
            .iter()
            .try_for_each(|change| s.edits.edit(change)),
        Body::Sequence(s) => (s.edits)
            .edit(&sequence::Change::OrderParticipants {
                participants: vec![id("b"), id("a")],
            })
            .and(s.edits.edit(&sequence::Change::UpdateParticipant {
                participant: id("a"),
                label: Some(id("Ana")),
                kind: None,
            })),
        Body::Erd(s) => ["a", "b"]
            .map(|table| erd::Change::Move {
                table: id(table),
                x: 40.,
                y: 80.,
            })
            .iter()
            .try_for_each(|change| s.edits.edit(change)),
        Body::State(s) => (s.edits)
            .edit(&states::Change::Move {
                state: id("a"),
                x: 40.,
                y: 80.,
            })
            .and(s.edits.edit(&states::Change::UpdateState {
                state: id("b"),
                label: None,
                kind: Some(StateKind::Final),
                group: None,
                description: None,
            })),
        Body::Timeline(s) => (s.edits)
            .edit(&timeline::Change::RemoveTask { task: id("a") })
            .and(s.edits.edit(&timeline::Change::UpdateTask {
                task: id("b"),
                label: Some(id("Build")),
                progress: None,
                group: None,
            })),
        Body::Form(s) => s.edits.edit(&form::Change::Submit {
            values: [(id("name"), json!("Ana"))].into_iter().collect(),
        }),
        Body::Chart(_) => return None,
    })
}

/// Two of each kind's own: `a` and `b`.
fn specs() -> Vec<(&'static str, Value)> {
    let two = |item: fn(&str) -> Value| ["a", "b"].map(item);
    let hunk = |id: &str, at: usize| json!({"id": id, "oldStart": at, "newStart": at, "lines": ["-a", "+b"]});
    vec![
        (
            "table",
            json!({"columns": [{"key": "n", "type": "number"}], "editable": true,
            "rows": [{"id": "a", "cells": {"n": 1}}, {"id": "b", "cells": {"n": 2}}]}),
        ),
        ("checklist", json!({"items": ["a", "b"]})),
        (
            "kanban",
            json!({"columns": ["todo", {"id": "doing", "label": "Doing", "starts": true}, "done"],
            "cards": [{"id": "a", "title": "A"}, {"id": "b", "title": "B"}]}),
        ),
        (
            "review",
            json!({"files": [{"path": "a.rs", "hunks": [hunk("a", 1), hunk("b", 9)]}]}),
        ),
        (
            "sequence",
            json!({"participants": ["a", "b"], "messages": [{"from": "a", "to": "b", "label": "hi"}]}),
        ),
        (
            "erd",
            json!({"tables": two(|id| json!({"id": id, "name": id, "columns": [{"name": "id"}]}))}),
        ),
        (
            "state",
            json!({"states": two(|id| json!({"id": id})), "transitions": []}),
        ),
        (
            "timeline",
            json!({"tasks": two(|id| json!({"id": id, "label": id, "start": "2026-01-01", "end": "2026-01-03"}))}),
        ),
    ]
}

/// Closed and opened: the same changes, count and spec, undone one by one.
#[gpui::test]
fn every_kind_built_on_edits_gives_them_back(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        for (kind, spec) in specs() {
            let view = panel(kind, &spec, cx);
            assert_eq!(view.read(cx).kept(), None, "{kind}: nothing edited");
            assert!(view.update(cx, |view, cx| view.edit_with(cx, edit)));
            let view = view.read(cx);
            assert_eq!(view.pending(), 2, "{kind}");
            let kept = view.kept().unwrap_or_else(|| panic!("{kind} keeps none"));
            assert_eq!(
                (&kept["kind"], &kept["version"]),
                (&json!(kind), &json!(3)),
                "{kind}"
            );
            // As the file gives it back.
            let kept: Value = serde_json::from_str(&kept.to_string()).unwrap();
            let shown = view.source().spec;

            let opened = panel(kind, &spec, cx);
            opened.update(cx, |view, cx| view.restore(&kept, &[], false, cx));
            assert_eq!(opened.read(cx).source().spec, shown, "{kind}");
            for left in [2, 1, 0] {
                assert_eq!(opened.read(cx).pending(), left, "{kind}");
                opened.update(cx, |view, cx| view.undo(cx));
            }
            assert_eq!(opened.read(cx).kept(), None, "{kind}: undone to nothing");

            // The agent went through that very spec and back: all was done.
            let through = Item::Custom {
                kind: String::new(),
                text: String::new(),
                details: json!({"id": "ui", "version": 4, "spec": shown}),
            };
            let left = opened.update(cx, |view, cx| view.restore(&kept, &[through], false, cx));
            assert_eq!(
                (left, opened.read(cx).pending()),
                (Value::Null, 0),
                "{kind}"
            );
        }
    });
}

/// Nothing is kept of a list the app shows itself, of live data, or of a
/// form (its answers may be private, and its fields hold their own text).
#[gpui::test]
fn read_only_live_and_form_surfaces_keep_nothing(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        let todo = cx.new(|cx| PanelView::todo_list("app:todo", cx));
        todo.update(cx, |view, cx| {
            assert!(!view.edit_with(cx, |_| Some(Ok(()))), "read-only");
        });
        assert_eq!(todo.read(cx).kept(), None);

        let mut live = specs().remove(0).1;
        live["live"] = json!("jobs");
        let form = json!({"fields": [{"id": "name", "type": "text", "label": "Name"}]});
        for (kind, spec) in [("table", live), ("form", form)] {
            let view = panel(kind, &spec, cx);
            view.update(cx, |view, cx| view.edit_with(cx, edit));
            assert!(view.read(cx).pending() > 0, "{kind} was edited");
            assert_eq!(view.read(cx).kept(), None, "{kind}");
        }
    });
}

/// What is not the kind's own specs changes nothing.
#[gpui::test]
fn a_damaged_entry_restores_nothing(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        let (kind, spec) = specs().remove(2);
        let view = panel(kind, &spec, cx);
        view.update(cx, |view, cx| view.edit_with(cx, edit));
        for kept in [
            Value::Null,
            json!(3),
            json!({"kind": kind}),
            json!({"kind": kind, "base": spec, "working": {"columns": 1}}),
        ] {
            view.update(cx, |view, cx| view.restore(&kept, &[], false, cx));
            assert_eq!(view.read(cx).pending(), 2, "{kept}");
        }
    });
}
