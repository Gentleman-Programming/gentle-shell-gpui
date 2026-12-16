//! The review panel's notes: the real [`PanelView`] in a headless window,
//! driven by simulated clicks, checking what a note does to the review and
//! the `/gentle-ui:event` command Send hands the conversation.

use gentle_core::genui::{Outcome, Snapshot};
use gpui_kit::{AppContext as _, ParentElement as _};
use gpui_kit::{
    Bounds, Context, Entity, IntoElement, Modifiers, Pixels, Render, Styled as _, Subscription,
    TestAppContext, VisualTestContext, Window, div, px,
};
use serde_json::{Value, json};

use super::super::diagram::DiagramEvent;
use super::super::panel::{Body, PanelView};

/// Stands in for the conversation: shows one surface and keeps what it sends.
struct Host {
    view: Entity<PanelView>,
    sent: Vec<String>,
    _subscription: Subscription,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .p_4()
            .child(div().w(px(900.)).h(px(460.)).child(self.view.clone()))
    }
}

fn open(cx: &mut TestAppContext, spec: Value) -> (Entity<Host>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let snapshot = Snapshot {
        id: "ui-review".into(),
        version: 1,
        kind: "review".into(),
        title: "Test review".into(),
        spec,
        closed: false,
    };
    let (host, cx) = cx.add_window_view(|_, cx| {
        let view = cx.new(|cx| PanelView::new(&snapshot, cx));
        let subscription = cx.subscribe(&view, |host: &mut Host, _, event: &DiagramEvent, _| {
            if let DiagramEvent::Send(command) = event {
                host.sent.push(command.clone());
            }
        });
        Host {
            view,
            sent: Vec::new(),
            _subscription: subscription,
        }
    });
    cx.run_until_parked();
    (host, cx)
}

fn bounds(cx: &mut VisualTestContext, selector: &'static str) -> Bounds<Pixels> {
    cx.run_until_parked();
    cx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("nothing drawn as {selector}"))
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let at = bounds(cx, selector).center();
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
}

fn pending(host: &Entity<Host>, cx: &mut VisualTestContext) -> usize {
    cx.update(|_, cx| {
        host.read(cx)
            .view
            .read(cx)
            .body
            .as_ref()
            .map_or(0, |b| b.pending())
    })
}

/// The last command sent, as the event's JSON.
fn last_event(host: &Entity<Host>, cx: &mut VisualTestContext) -> Value {
    let command = cx.update(|_, cx| host.read(cx).sent.last().cloned().expect("a command"));
    let json = command
        .strip_prefix(&format!("/{} ", gentle_core::genui::EVENT_COMMAND))
        .expect("an event command");
    serde_json::from_str(json).expect("one line of JSON")
}

/// The extension's answer about the event sent from `version`.
fn answer(
    host: &Entity<Host>,
    version: u64,
    result: Result<u64, String>,
    cx: &mut VisualTestContext,
) {
    let view = review_panel(host, cx);
    let outcome = Outcome {
        id: cx.update(|_, cx| view.read(cx).id().to_string()),
        version,
        result,
    };
    cx.update(|_, cx| view.update(cx, |view, cx| view.outcome(&outcome, cx)));
    cx.run_until_parked();
}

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

/// The review panel of `host`.
fn review_panel(host: &Entity<Host>, cx: &mut VisualTestContext) -> Entity<PanelView> {
    cx.update(|_, cx| host.read(cx).view.clone())
}

/// The review's notes.
fn review_notes(
    host: &Entity<Host>,
    cx: &mut VisualTestContext,
) -> Vec<gentle_core::review_notes::Note> {
    cx.update(|_, cx| match &host.read(cx).view.read(cx).body {
        Some(Body::Review(s)) => s.edits.working().notes.clone(),
        _ => Vec::new(),
    })
}

/// The kit's "+" gave `a..=b` on `side` of `path`.
fn add_note_at(
    host: &Entity<Host>,
    cx: &mut VisualTestContext,
    path: &str,
    side: gpui_kit::component::diff::DiffSide,
    a: usize,
    b: usize,
) {
    let view = review_panel(host, cx);
    let range = gpui_kit::component::diff::DiffLineRange::new(path.to_string(), side, a, b);
    cx.update(|window, cx| view.update(cx, |v, cx| v.start_note(&range, window, cx)));
    cx.run_until_parked();
}

fn has_draft(host: &Entity<Host>, cx: &mut VisualTestContext) -> bool {
    cx.update(|_, cx| match &host.read(cx).view.read(cx).body {
        Some(Body::Review(s)) => s.draft.is_some(),
        _ => false,
    })
}

fn type_note(host: &Entity<Host>, cx: &mut VisualTestContext, text: &'static str) {
    let editor = cx.update(|_, cx| match &host.read(cx).view.read(cx).body {
        Some(Body::Review(s)) => s.draft.as_ref().map(|d| d.editor.clone()),
        _ => None,
    });
    let editor = editor.expect("an editor is open");
    cx.update(|window, cx| editor.update(cx, |e, cx| e.set_text(text, window, cx)));
    editor.update(cx, |e, cx| e.save(cx));
    cx.run_until_parked();
}

fn review_notes_setup(cx: &mut TestAppContext) {
    cx.update(|cx| {
        let kinds = ["Problem", "Nit"]
            .iter()
            .map(|n| gentle_core::review_notes::NoteKind {
                name: n.to_string(),
                color: "info".into(),
            })
            .collect();
        crate::features::review::set_kinds(kinds, None, cx).unwrap();
    });
}

#[gpui::test]
fn review_annotate_is_off_by_default_and_the_hunk_bars_are_unchanged(cx: &mut TestAppContext) {
    review_notes_setup(cx);
    let (host, cx) = open(cx, review_spec());
    let view = review_panel(&host, cx);
    assert!(
        !cx.update(|_, cx| view.read(cx).annotating()),
        "off by default"
    );
    // The toggle is in the file's header; the hunk bars are the same as ever.
    assert!(
        cx.debug_bounds("genui-review-annotate-src/auth.rs")
            .is_some()
    );
    assert!(cx.debug_bounds("genui-hunk-accept-sig").is_some());
    assert!(cx.debug_bounds("genui-hunk-reject-doc").is_some());
    // Off: the kit's "+" gives nothing.
    add_note_at(
        &host,
        cx,
        "src/auth.rs",
        gpui_kit::component::diff::DiffSide::Modified,
        2,
        2,
    );
    assert!(!has_draft(&host, cx));
    assert!(review_notes(&host, cx).is_empty());
    assert_eq!(pending(&host, cx), 0);
}

#[gpui::test]
fn review_annotate_on_adds_a_range_note_with_path_side_and_lines(cx: &mut TestAppContext) {
    use gpui_kit::component::diff::DiffSide;
    review_notes_setup(cx);
    let (host, cx) = open(cx, review_spec());
    click(cx, "genui-review-annotate-src/auth.rs");
    let view = review_panel(&host, cx);
    assert!(
        cx.update(|_, cx| view.read(cx).annotating()),
        "the 💬 toggle turned it on"
    );

    // A range dragged backwards on the new side: lines 2..=3 of src/auth.rs.
    add_note_at(&host, cx, "src/auth.rs", DiffSide::Modified, 3, 2);
    assert!(has_draft(&host, cx));
    // The panel's keys (a accepts, r rejects, j moves) stay out of the editor.
    cx.simulate_input("jra");
    assert_eq!(pending(&host, cx), 0, "typing decided nothing");
    type_note(&host, cx, "use the new name here");
    assert!(!has_draft(&host, cx), "the editor closes on save");
    let notes = review_notes(&host, cx);
    assert_eq!(notes.len(), 1);
    let n = &notes[0];
    assert_eq!(n.path.as_deref(), Some("src/auth.rs"));
    assert_eq!(n.side, gentle_core::review_notes::Side::Modified);
    assert_eq!(
        n.lines,
        Some(gentle_core::review_notes::LineRange { start: 2, end: 3 })
    );
    assert_eq!(
        (n.kind.as_str(), n.text.as_str()),
        ("Problem", "use the new name here")
    );
    assert_eq!(n.anchor.lines, ["    sign_in();", "}"]);
    assert_eq!(pending(&host, cx), 1, "a note is an unsent change");

    // Shown inline with its card, and the hunk bars still work.
    assert!(cx.debug_bounds("note-card-note-1").is_some());
    assert!(cx.debug_bounds("genui-hunk-bar-sig").is_some());
    click(cx, "genui-hunk-accept-sig");
    assert_eq!(pending(&host, cx), 2);

    // A note on the original side, then edit and delete the first.
    add_note_at(&host, cx, "src/auth.rs", DiffSide::Original, 2, 2);
    type_note(&host, cx, "why remove it?");
    let notes = review_notes(&host, cx);
    assert_eq!(notes[1].side, gentle_core::review_notes::Side::Original);
    assert_eq!(notes[1].id, "note-2");
    cx.update(|window, cx| view.update(cx, |v, cx| v.edit_note("note-1", window, cx)));
    type_note(&host, cx, "edited");
    assert_eq!(review_notes(&host, cx)[0].text, "edited");
    cx.update(|_, cx| view.update(cx, |v, cx| v.delete_note("note-1", cx)));
    assert_eq!(review_notes(&host, cx).len(), 1);
    cx.update(|_, cx| view.update(cx, |v, cx| v.undo(cx)));
    assert_eq!(
        review_notes(&host, cx).len(),
        2,
        "undo brings the note back"
    );

    // Off again: no editor, the notes still show.
    add_note_at(&host, cx, "src/auth.rs", DiffSide::Modified, 1, 1);
    assert!(has_draft(&host, cx));
    // (The toggle itself is clicked above; with a card and an editor open
    // the 460 px test window scrolls its header away, so ask for it directly.)
    cx.update(|_, cx| view.update(cx, |v, cx| v.set_annotate(false, cx)));
    assert!(
        !has_draft(&host, cx),
        "turning it off drops the open editor"
    );
    assert_eq!(review_notes(&host, cx).len(), 2);
}

#[gpui::test]
fn sending_decisions_includes_the_notes_and_none_without_them(cx: &mut TestAppContext) {
    use gpui_kit::component::diff::DiffSide;
    review_notes_setup(cx);
    // PRESERVE: without notes the event is the decisions and nothing else.
    let (host, cx) = open(cx, review_spec());
    click(cx, "genui-hunk-accept-sig");
    click(cx, "genui-panel-send");
    let plain = last_event(&host, cx);
    assert_eq!(
        plain.as_object().unwrap().keys().collect::<Vec<_>>(),
        ["id", "version", "changes", "summary", "spec"]
    );
    assert!(plain["spec"].get("notes").is_none());
    assert_eq!(
        plain["changes"],
        json!([{"op": "decide", "hunk": "sig", "decision": "accepted"}])
    );
    assert_eq!(plain["summary"], json!(["accepted hunk 1 of src/auth.rs"]));

    // With a note: the same decision fields, plus the note.
    let (host, cx) = open(cx, review_spec());
    click(cx, "genui-review-annotate-src/auth.rs");
    add_note_at(&host, cx, "src/auth.rs", DiffSide::Original, 2, 2);
    type_note(&host, cx, "keep login()");
    click(cx, "genui-hunk-accept-sig");
    click(cx, "genui-panel-send");
    let event = last_event(&host, cx);
    assert_eq!(event["changes"][0], plain["changes"][0]);
    assert_eq!(
        event["changes"][1],
        json!({"op": "note_add", "id": "note-1", "kind": "Problem", "path": "src/auth.rs",
            "side": "original", "lines": {"start": 2, "end": 2}, "text": "keep login()"})
    );
    assert_eq!(event["summary"][0], plain["summary"][0]);
    assert_eq!(event["summary"][1], "noted src/auth.rs:2: “keep login()”");
    assert_eq!(event["spec"]["notes"][0]["text"], "keep login()");
    assert_eq!(
        event["spec"]["notes"][0]["anchor"]["lines"],
        json!(["    login();"])
    );
    // The extension took them: nothing is pending, and the note stays shown.
    answer(&host, 1, Ok(2), cx);
    assert_eq!(pending(&host, cx), 0);
    assert_eq!(review_notes(&host, cx).len(), 1);
}
