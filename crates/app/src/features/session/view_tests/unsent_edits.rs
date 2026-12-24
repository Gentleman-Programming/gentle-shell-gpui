//! The edits of a surface that were not sent, when the app is closed and
//! opened: kept by session file and surface in `genui-edits.json`, back with
//! the conversation, and never sent by themselves.

use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use pi_rpc::{Incoming, UiMethod, UiRequest, remote::SNAPSHOT};
use serde_json::{Value, json};

use super::super::SessionView;
use super::super::state::BackendStatus;
use super::{click, drawn, tab as start};
use crate::features::genui::{PanelView, StoreDir};

const SEND: &str = "genui-panel-send";

/// The app's data folder of one test, with a session file `a.jsonl` in which
/// the agent showed `shown`.
fn data(name: &str, shown: Value, cx: &mut TestAppContext) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("genui-unsent-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    cx.update(|cx| cx.set_global(StoreDir(dir.clone())));
    let file = session(&dir, "a.jsonl", &[shown]);
    (dir, file)
}

fn surface(id: &str, version: u64, kind: &str, spec: Value) -> Value {
    json!({"id": id, "version": version, "kind": kind, "title": id, "spec": spec})
}

/// Three cards to do; a card dropped in the next column starts a subagent.
fn board() -> Value {
    let cards = ["a", "b", "c"].map(|id| json!({"id": id, "title": id, "column": "todo"}));
    let columns = json!([{"id": "todo", "label": "Todo"},
        {"id": "doing", "label": "Doing", "starts": true}, {"id": "done", "label": "Done"}]);
    surface(
        "plan",
        1,
        "kanban",
        json!({"columns": columns, "cards": cards}),
    )
}

fn list() -> Value {
    surface("plan", 1, "checklist", json!({"items": ["One", "Two"]}))
}

/// The user's edits, taken by the agent: the event message the extension
/// records, with `spec` as the version after `version`.
fn taken(version: u64, kind: &str, spec: Value) -> Value {
    let mut details = surface("plan", version + 1, kind, spec);
    details["baseVersion"] = json!(version);
    details
}

/// A conversation in which the agent showed each of `surfaces` in turn (or
/// took it from the user, see [`taken`]).
fn messages(surfaces: &[Value]) -> Vec<Value> {
    let mut messages = vec![json!({"role": "user", "content": "plan it"})];
    for (ix, details) in surfaces.iter().enumerate() {
        if details["baseVersion"].is_u64() {
            messages.push(
                json!({"role": "custom", "customType": gentle_core::genui::EVENT_MESSAGE,
                "content": "edited", "display": true, "details": details}),
            );
            continue;
        }
        let args = json!({"action": "show", "id": details["id"], "kind": details["kind"]});
        let call = json!({"type": "toolCall", "id": format!("t{ix}"),
            "name": gentle_core::genui::TOOL, "arguments": args});
        messages.push(json!({"role": "assistant", "stopReason": "toolUse", "content": [call]}));
        messages.push(json!({"role": "toolResult", "toolCallId": format!("t{ix}"),
            "isError": false, "content": [{"type": "text", "text": "ok"}], "details": details}));
    }
    messages
}

/// A session file holding [`messages`].
fn session(dir: &Path, name: &str, surfaces: &[Value]) -> PathBuf {
    let path = dir.join(name);
    let mut text = json!({"type": "session", "version": 3, "id": name, "cwd": "/w",
        "timestamp": "2026-01-01T00:00:00.000Z"})
    .to_string();
    for (ix, message) in messages(surfaces).into_iter().enumerate() {
        let parent = ix.checked_sub(1).map(|ix| ix.to_string());
        let mut entry = json!({"type": "message", "id": ix.to_string(), "parentId": parent, "message": message});
        if entry["message"]["role"] == "custom" {
            // As Pi writes one: its fields in the entry itself.
            let message = entry["message"].take();
            entry["type"] = json!("custom_message");
            for (key, value) in message.as_object().unwrap() {
                entry[key] = value.clone();
            }
        }
        text += &format!("\n{entry}");
    }
    std::fs::write(&path, text).unwrap();
    path
}

/// The app opened on the conversation `file`, before its server answers.
fn open<'a>(
    cx: &'a mut TestAppContext,
    file: &Path,
) -> (Entity<SessionView>, &'a mut VisualTestContext) {
    let (view, cx) = start(cx);
    view.update(cx, |view, cx| view.preload_session(file.into(), cx));
    assert!(drawn(cx, "user-text-0"), "the saved conversation is drawn");
    (view, cx)
}

/// The server's first answer: a conversation with `surfaces`, in `file`.
fn answer(
    view: &Entity<SessionView>,
    file: Option<&Path>,
    surfaces: &[Value],
    cx: &mut VisualTestContext,
) {
    let snapshot = json!({"type": SNAPSHOT, "messages": messages(surfaces), "questions": [],
        "state": {"sessionId": "s1", "sessionFile": file}});
    view.update_in(cx, |view, window, cx| {
        view.awaiting_workspace_snapshot = true;
        view.handle_batch([Incoming::Event(snapshot)], window, cx);
    });
    cx.run_until_parked();
}

/// The app is closed: its window goes, with what was still to be written.
fn close(view: Entity<SessionView>, cx: &mut VisualTestContext) {
    cx.update(|window, _| {
        window.remove_window();
        drop(view);
    });
    cx.run_until_parked();
}

fn panel(view: &Entity<SessionView>, id: &str, cx: &mut VisualTestContext) -> Entity<PanelView> {
    view.read_with(cx, |view, _| view.genui.panel(id).expect(id).clone())
}

fn pending(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> usize {
    let panel = panel(view, "plan", cx);
    panel.read_with(cx, |panel, _| panel.pending())
}

/// Longer than an edit waits to be written.
fn wait(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
}

fn read(dir: &Path) -> Value {
    std::fs::read_to_string(dir.join("genui-edits.json"))
        .map_or(Value::Null, |text| serde_json::from_str(&text).unwrap())
}

/// What the file keeps for the surface `id` of the conversation `file`.
fn kept(dir: &Path, file: &Path, id: &str) -> Value {
    read(dir)["sessions"][file.to_string_lossy().as_ref()][id].clone()
}

/// Move `card` one column to the right, with the keyboard.
fn advance(card: &'static str, cx: &mut VisualTestContext) {
    click(cx, card);
    cx.simulate_keystrokes("alt-right");
    cx.run_until_parked();
}

/// The owner's case: cards moved and not sent (the tab has no server to
/// take them) are where they were left, waiting for Send; none is sent,
/// though one of them waits in a column that starts subagents.
#[gpui::test]
fn moved_cards_are_back_with_their_change_count(cx: &mut TestAppContext) {
    let (dir, file) = data("moved", board(), cx);
    let (view, tab) = open(cx, &file);
    answer(&view, Some(&file), &[board()], tab);
    advance("genui-card-a", tab);
    advance("genui-card-b", tab);
    advance("genui-card-b", tab);
    assert_eq!(pending(&view, tab), 2, "one in Doing, one in Done");
    let shown = panel(&view, "plan", tab).read_with(tab, |panel, _| panel.kept());
    wait(tab);
    assert_eq!(kept(&dir, &file, "plan")["version"], 1);
    close(view, tab);

    let (view, tab) = open(cx, &file);
    assert_eq!(pending(&view, tab), 2, "from the first drawing");
    assert!(drawn(tab, SEND), "the bar to send or discard them");
    answer(&view, Some(&file), &[board()], tab);
    let panel = panel(&view, "plan", tab);
    assert_eq!(panel.read_with(tab, |panel, _| panel.kept()), shown);
    assert!(
        !drawn(tab, "genui-panel-send-error"),
        "a send was tried by itself"
    );

    // Undone to nothing: nothing is kept.
    panel.update(tab, |panel, cx| panel.undo(cx));
    assert_eq!(pending(&view, tab), 1);
    wait(tab);
    assert_ne!(kept(&dir, &file, "plan"), Value::Null);
    panel.update(tab, |panel, cx| panel.undo(cx));
    assert_eq!(pending(&view, tab), 0);
    wait(tab);
    assert_eq!(kept(&dir, &file, "plan"), Value::Null);
    let _ = std::fs::remove_dir_all(dir);
}

/// The server can answer first, or name the file in another way than the
/// tab was opened with, with an answer that changes no row.
#[gpui::test]
fn edits_come_back_when_only_the_server_names_the_file(cx: &mut TestAppContext) {
    let (dir, file) = data("server", list(), cx);
    let (view, tab) = open(cx, &file);
    answer(&view, Some(&file), &[list()], tab);
    click(tab, "genui-item-check-one");
    wait(tab);
    close(view, tab);

    let (view, tab) = start(cx);
    answer(&view, Some(&file), &[list()], tab);
    assert_eq!(pending(&view, tab), 1, "the server answered first");
    close(view, tab);

    std::fs::create_dir_all(dir.join("mnt")).unwrap();
    let launched = session(&dir.join("mnt"), "a.jsonl", &[list()]);
    let (view, tab) = open(cx, &launched);
    assert_eq!(pending(&view, tab), 0);
    click(tab, "genui-item-check-two");
    answer(&view, Some(&file), &[list()], tab);
    assert_eq!(pending(&view, tab), 2, "with the one made meanwhile");
    wait(tab);
    let items = &kept(&dir, &file, "plan")["working"]["items"];
    assert_eq!(
        (&items[0]["done"], &items[1]["done"]),
        (&json!(true), &json!(true))
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// The extension's answer to the edits sent from version 1.
fn outcome(view: &Entity<SessionView>, answer: Value, cx: &mut VisualTestContext) {
    let panel = panel(view, "plan", cx);
    panel.update(cx, |panel, cx| panel.send(cx));
    let request = UiRequest {
        id: "ui-1".into(),
        timeout: None,
        method: UiMethod::SetWidget {
            key: gentle_core::genui::OUTCOME_WIDGET.into(),
            lines: Some(vec![answer.to_string()]),
            placement: None,
        },
    };
    view.update_in(cx, |view, window, cx| {
        view.handle_batch([Incoming::Ui(request)], window, cx)
    });
    wait(cx);
}

/// A send that fails keeps them; one that is taken, or Discard, forgets them.
#[gpui::test]
fn sent_and_discarded_edits_are_forgotten_and_failed_ones_kept(cx: &mut TestAppContext) {
    let (dir, file) = data("sent", list(), cx);
    let (view, tab) = open(cx, &file);
    answer(&view, Some(&file), &[list()], tab);
    // A link that sends nowhere: the edits stay on their way.
    view.update(tab, |view, cx| view.enable_test_composer(cx));
    click(tab, "genui-item-check-one");
    outcome(
        &view,
        json!({"id": "plan", "version": 1, "ok": false, "error": "stale"}),
        tab,
    );
    assert_eq!(pending(&view, tab), 1);
    assert_ne!(kept(&dir, &file, "plan"), Value::Null, "failed");
    outcome(
        &view,
        json!({"id": "plan", "version": 1, "ok": true, "current": 2}),
        tab,
    );
    assert_eq!(pending(&view, tab), 0);
    assert_eq!(kept(&dir, &file, "plan"), Value::Null, "sent");

    click(tab, "genui-item-check-two");
    wait(tab);
    assert_eq!(kept(&dir, &file, "plan")["version"], 2);
    panel(&view, "plan", tab).update(tab, |panel, cx| panel.discard(cx));
    wait(tab);
    assert_eq!(kept(&dir, &file, "plan"), Value::Null, "discarded");
    let _ = std::fs::remove_dir_all(dir);
}

/// The agent changed the board while the app was closed: what still applies
/// is replayed on its version, the rest goes without an error.
#[gpui::test]
fn edits_are_replayed_on_the_agents_newer_version(cx: &mut TestAppContext) {
    let (dir, file) = data("newer", board(), cx);
    let (view, tab) = open(cx, &file);
    answer(&view, Some(&file), &[board()], tab);
    advance("genui-card-a", tab);
    advance("genui-card-b", tab);
    advance("genui-card-b", tab);
    close(view, tab);

    let mut newer = board();
    newer["version"] = json!(2);
    newer["spec"]["cards"] = json!([{"id": "b", "title": "B, again", "column": "todo"},
        {"id": "d", "title": "d", "column": "todo"}]);
    let shown = [board(), newer];
    let file = session(&dir, "a.jsonl", &shown);
    let (view, tab) = open(cx, &file);
    answer(&view, Some(&file), &shown, tab);
    assert_eq!(pending(&view, tab), 1, "only the card still there");
    let shown = working(&view, tab);
    let cards = shown["cards"].as_array().unwrap();
    let places: Vec<_> = cards
        .iter()
        .map(|c| (&c["id"], &c["column"], &c["title"]))
        .collect();
    assert_eq!(
        places,
        [
            (&json!("d"), &json!("todo"), &json!("d")),
            (&json!("b"), &json!("done"), &json!("B, again")),
        ]
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// Edits stay with their conversation and surface: another conversation
/// with the same surface, in a tab of its own or taking this one's place,
/// another surface of this one, and the same id shown as another kind, get
/// none.
#[gpui::test]
fn edits_never_reach_another_conversation_surface_or_kind(cx: &mut TestAppContext) {
    let (dir, file) = data("others", list(), cx);
    let second = surface("other", 1, "checklist", json!({"items": ["Three"]}));
    let shown = [list(), second];
    session(&dir, "a.jsonl", &shown);
    let other = session(&dir, "b.jsonl", &shown);
    let (view, tab) = open(cx, &file);
    answer(&view, Some(&file), &shown, tab);
    click(tab, "genui-item-check-one");
    assert_eq!(pending(&view, tab), 1);
    // The tab moves to the other conversation before the edit was written.
    answer(&view, Some(&other), &shown, tab);
    assert_eq!(pending(&view, tab), 0, "carried over");
    wait(tab);
    assert_ne!(kept(&dir, &file, "plan"), Value::Null);
    assert_eq!(kept(&dir, &other, "plan"), Value::Null);
    close(view, tab);

    let (view, tab) = open(cx, &other);
    answer(&view, Some(&other), &shown, tab);
    assert_eq!(pending(&view, tab), 0, "of another conversation");
    answer(&view, Some(&file), &shown, tab);
    assert_eq!(pending(&view, tab), 1, "its own again");
    let beside = panel(&view, "other", tab);
    assert_eq!(beside.read_with(tab, |panel, _| panel.pending()), 0);
    close(view, tab);

    let shown = [list(), board()];
    let file = session(&dir, "a.jsonl", &shown);
    let (view, tab) = open(cx, &file);
    answer(&view, Some(&file), &shown, tab);
    assert_eq!(pending(&view, tab), 0, "a board now");
    let _ = std::fs::remove_dir_all(dir);
}

/// The agent closes the surface, with the app open or closed: its edits go.
#[gpui::test]
fn a_closed_surface_keeps_no_edits(cx: &mut TestAppContext) {
    let (dir, file) = data("closed", list(), cx);
    let shut = json!({"id": "plan", "version": 1, "kind": "checklist", "title": "plan",
        "spec": null, "closed": true});
    for open_app in [true, false] {
        let file = session(&dir, "a.jsonl", &[list()]);
        let (view, tab) = open(cx, &file);
        answer(&view, Some(&file), &[list()], tab);
        click(tab, "genui-item-check-one");
        wait(tab);
        assert_ne!(kept(&dir, &file, "plan"), Value::Null);
        if open_app {
            answer(&view, Some(&file), &[list(), shut.clone()], tab);
            wait(tab);
        }
        close(view, tab);
        if !open_app {
            session(&dir, "a.jsonl", &[list(), shut.clone()]);
            let (_, tab) = open(cx, &file);
            wait(tab);
        }
        assert_eq!(
            kept(&dir, &file, "plan"),
            Value::Null,
            "app open: {open_app}"
        );
    }
    let _ = (std::fs::remove_dir_all(dir), file);
}

/// A burst of edits is one write, a moment later; closing the tab or
/// quitting writes at once what was still waiting.
#[gpui::test]
fn edits_are_written_together_and_at_once_when_closing(cx: &mut TestAppContext) {
    let (dir, file) = data("burst", list(), cx);
    let done = |dir: &Path| {
        let items = kept(dir, &file, "plan")["working"]["items"].clone();
        [0, 1].map(|ix| items[ix]["done"] == true)
    };
    let (view, tab) = open(cx, &file);
    answer(&view, Some(&file), &[list()], tab);
    click(tab, "genui-item-check-one");
    click(tab, "genui-item-check-two");
    assert_eq!(read(&dir), Value::Null, "written at each edit");
    wait(tab);
    assert_eq!(done(&dir), [true, true]);
    // Nothing changed since: the file isn't written again.
    std::fs::remove_file(dir.join("genui-edits.json")).unwrap();
    answer(&view, Some(&file), &[list()], tab);
    wait(tab);
    assert_eq!(read(&dir), Value::Null, "written for no change");
    click(tab, "genui-item-check-two");
    close(view, tab);
    assert_eq!(done(&dir), [true, false], "closing the tab");

    let (view, tab) = open(cx, &file);
    answer(&view, Some(&file), &[list()], tab);
    click(tab, "genui-item-check-two");
    cx.quit();
    assert_eq!(done(&dir), [true, true], "quitting");
    let _ = std::fs::remove_dir_all(dir);
}

/// A conversation with no file writes nothing until it has one.
#[gpui::test]
fn a_conversation_without_a_file_writes_once_it_has_one(cx: &mut TestAppContext) {
    let (dir, file) = data("unnamed", list(), cx);
    let (view, tab) = start(cx);
    answer(&view, None, &[list()], tab);
    click(tab, "genui-item-check-one");
    wait(tab);
    assert_eq!(read(&dir), Value::Null);
    answer(&view, Some(&file), &[list()], tab);
    assert_eq!(pending(&view, tab), 1);
    wait(tab);
    assert_ne!(kept(&dir, &file, "plan"), Value::Null);
    let _ = std::fs::remove_dir_all(dir);
}

/// A file that can't be read, or holds something else, is no edits; the
/// next edit is kept all the same, with the entries that can be read.
#[gpui::test]
fn a_damaged_file_is_no_edits(cx: &mut TestAppContext) {
    let (dir, file) = data("damaged", list(), cx);
    let other = session(&dir, "b.jsonl", &[list()]);
    let foreign = json!({"sessions": {(file.to_string_lossy()): {"plan": 3, "gone": {"kind": 1}},
        (other.to_string_lossy()): {"x": {"kind": "table"}}}});
    let (foreign, alien) = (foreign.to_string(), json!({"sessions": [1]}).to_string());
    for text in ["", "{\"sessions\": {", alien.as_str(), foreign.as_str()] {
        std::fs::write(dir.join("genui-edits.json"), text).unwrap();
        let (view, tab) = open(cx, &file);
        answer(&view, Some(&file), &[list()], tab);
        assert_eq!(pending(&view, tab), 0, "{text}");
        click(tab, "genui-item-check-one");
        close(view, tab);
        assert_eq!(kept(&dir, &file, "plan")["kind"], "checklist", "{text}");
    }
    assert_eq!(kept(&dir, &other, "x"), json!({"kind": "table"}));
    let _ = std::fs::remove_dir_all(dir);
}

/// The spec the panel would keep now: the agent's with the unsent edits.
fn working(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> Value {
    let panel = panel(view, "plan", cx);
    panel.read_with(cx, |panel, _| panel.kept()).unwrap()["working"].clone()
}

/// Start over: nothing kept, and `shown` in the conversation's file.
fn afresh(dir: &Path, shown: &Value) {
    let _ = std::fs::remove_file(dir.join("genui-edits.json"));
    session(dir, "a.jsonl", std::slice::from_ref(shown));
}

/// A tab with a link that goes nowhere: what it sends is never answered.
fn open_linked<'a>(
    cx: &'a mut TestAppContext,
    file: &Path,
    shown: &Value,
) -> (Entity<SessionView>, &'a mut VisualTestContext) {
    let (view, tab) = open(cx, file);
    answer(&view, Some(file), std::slice::from_ref(shown), tab);
    view.update(tab, |view, cx| view.enable_test_composer(cx));
    (view, tab)
}

/// How a conversation goes on without the answer to a send: the app is
/// closed and its file has it all, or only the server does; or the link is
/// lost and the same tab hears of it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Later {
    File,
    Server,
    SameTab,
}

fn later<'a>(
    how: Later,
    view: Entity<SessionView>,
    tab: &'a mut VisualTestContext,
    dir: &Path,
    shown: &[Value],
) -> (Entity<SessionView>, &'a mut VisualTestContext) {
    let file = dir.join("a.jsonl");
    let (view, tab) = if how == Later::SameTab {
        // The stand-in link takes no snapshot of ours.
        view.update(tab, |view, _| view.backend.status = BackendStatus::Starting);
        (view, tab)
    } else {
        close(view, tab);
        let known = if how == Later::File {
            shown
        } else {
            &shown[..1]
        };
        session(dir, "a.jsonl", known);
        open(tab, &file)
    };
    answer(&view, Some(&file), shown, tab);
    wait(tab);
    (view, tab)
}

/// A card dropped in a `starts` column goes at once; the agent takes it and
/// finishes the card before the tab hears of either. The card stays done,
/// and only what the user did after sending it is still to be sent.
#[gpui::test]
fn what_the_agent_took_does_not_come_back(cx: &mut TestAppContext) {
    let (dir, file) = data("taken", board(), cx);
    for how in [Later::File, Later::Server, Later::SameTab] {
        afresh(&dir, &board());
        let (view, tab) = open_linked(cx, &file, &board());
        advance("genui-card-a", tab);
        let sent = working(&view, tab);
        click(tab, "genui-card-c");
        tab.simulate_keystrokes("backspace");
        tab.run_until_parked();
        assert_eq!(pending(&view, tab), 2);

        let mut done = surface("plan", 3, "kanban", sent.clone());
        for card in done["spec"]["cards"].as_array_mut().unwrap() {
            if card["id"] == "a" {
                card["column"] = json!("done");
            }
        }
        let shown = [board(), taken(1, "kanban", sent), done];
        let (view, tab) = later(how, view, tab, &dir, &shown);
        assert_eq!(pending(&view, tab), 1, "{how:?}");
        let cards = working(&view, tab)["cards"].clone();
        let cards: Vec<_> = (cards.as_array().unwrap().iter())
            .map(|card| (card["id"].clone(), card["column"].clone()))
            .collect();
        let expected = [("b", "todo"), ("a", "done")].map(|(id, at)| (json!(id), json!(at)));
        assert_eq!(cards, expected, "{how:?}");
        // The rest goes as any edit does.
        panel(&view, "plan", tab).update(tab, |panel, cx| panel.discard(cx));
        close(view, tab);
        assert_eq!(kept(&dir, &file, "plan"), Value::Null, "{how:?}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// The same with a plan run to its end, and with an edit undone while it
/// was on its way: it went, so what waits is taking it back.
#[gpui::test]
fn a_run_and_an_undone_send_settle_on_what_the_agent_took(cx: &mut TestAppContext) {
    let item = |id: &str, status: &str| json!({"id": id, "label": id, "status": status});
    let plan = |version, run: &str, status: &str| {
        let items = [item("one", status), item("two", status)];
        surface(
            "plan",
            version,
            "checklist",
            json!({"run": run, "items": items}),
        )
    };
    let idle = plan(1, "idle", "pending");
    let (dir, file) = data("run", idle.clone(), cx);
    for how in [Later::File, Later::Server, Later::SameTab] {
        afresh(&dir, &idle);
        let (view, tab) = open_linked(cx, &file, &idle);
        click(tab, "genui-run-all");
        let sent = working(&view, tab);
        assert_eq!(sent["run"], "all");
        let shown = [
            idle.clone(),
            taken(1, "checklist", sent),
            plan(3, "idle", "done"),
        ];
        let (view, tab) = later(how, view, tab, &dir, &shown);
        assert_eq!(pending(&view, tab), 0, "{how:?}: the run is back");
        close(view, tab);
    }

    afresh(&dir, &list());
    let (view, tab) = open_linked(cx, &file, &list());
    click(tab, "genui-item-check-one");
    let sent = working(&view, tab);
    let panel = panel(&view, "plan", tab);
    // In one go, before the link gives up.
    panel.update(tab, |panel, cx| {
        panel.send(cx);
        panel.undo(cx);
    });
    let shown = [list(), taken(1, "checklist", sent)];
    let (view, tab) = later(Later::File, view, tab, &dir, &shown);
    assert_eq!(pending(&view, tab), 1);
    assert_eq!(working(&view, tab)["items"][0]["done"], false);
    close(view, tab);
    let _ = std::fs::remove_dir_all(dir);
}

/// Refused, or with nothing in the conversation that says it was taken:
/// what was sent is still to be sent.
#[gpui::test]
fn a_send_that_was_not_taken_stays_pending(cx: &mut TestAppContext) {
    let (dir, file) = data("refused", list(), cx);
    let mut newer = list();
    (newer["version"], newer["spec"]) = (json!(2), json!({"items": ["One", "Two", "Three"]}));
    for shown in [vec![list()], vec![list(), newer]] {
        for how in [Later::File, Later::Server, Later::SameTab] {
            afresh(&dir, &list());
            let (view, tab) = open_linked(cx, &file, &list());
            click(tab, "genui-item-check-one");
            panel(&view, "plan", tab).update(tab, |panel, cx| panel.send(cx));
            let (view, tab) = later(how, view, tab, &dir, &shown);
            assert_eq!(pending(&view, tab), 1, "{how:?}");
            assert_eq!(working(&view, tab)["items"][0]["done"], true);
            close(view, tab);
            assert_ne!(kept(&dir, &file, "plan"), Value::Null, "{how:?}");
        }
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// Written under the path the tab was opened with, they move to the one the
/// server names, next to those already kept there.
#[gpui::test]
fn edits_move_to_the_path_the_server_names(cx: &mut TestAppContext) {
    let (dir, file) = data("path", list(), cx);
    std::fs::create_dir_all(dir.join("mnt")).unwrap();
    let launched = session(&dir.join("mnt"), "a.jsonl", &[list()]);
    let (view, tab) = open(cx, &launched);
    click(tab, "genui-item-check-one");
    wait(tab);
    assert_ne!(kept(&dir, &launched, "plan"), Value::Null);
    answer(&view, Some(&file), &[list()], tab);
    close(view, tab);
    assert_ne!(kept(&dir, &file, "plan"), Value::Null);
    assert_eq!(kept(&dir, &launched, "plan"), Value::Null, "left behind");

    let (view, tab) = open(cx, &launched);
    click(tab, "genui-item-check-two");
    wait(tab);
    answer(&view, Some(&file), &[list()], tab);
    assert_eq!(pending(&view, tab), 2);
    close(view, tab);
    let items = &kept(&dir, &file, "plan")["working"]["items"];
    assert_eq!(
        (&items[0]["done"], &items[1]["done"]),
        (&json!(true), &json!(true))
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// A write that fails is tried again, without another edit.
#[gpui::test]
fn a_failed_write_is_tried_again(cx: &mut TestAppContext) {
    let (dir, file) = data("failed", list(), cx);
    let (view, tab) = open(cx, &file);
    answer(&view, Some(&file), &[list()], tab);
    // A folder in the file's place.
    let store = dir.join("genui-edits.json");
    std::fs::create_dir_all(store.join("x")).unwrap();
    click(tab, "genui-item-check-one");
    wait(tab);
    std::fs::remove_dir_all(&store).unwrap();
    view.update(tab, |_, cx| cx.notify());
    wait(tab);
    assert_ne!(kept(&dir, &file, "plan"), Value::Null, "drawn again");

    std::fs::remove_file(&store).unwrap();
    std::fs::create_dir_all(store.join("x")).unwrap();
    click(tab, "genui-item-check-two");
    wait(tab);
    std::fs::remove_dir_all(&store).unwrap();
    close(view, tab);
    assert_ne!(kept(&dir, &file, "plan"), Value::Null, "closed");
    let _ = std::fs::remove_dir_all(dir);
}

/// Opening the app never erases an entry: not when the agent's latest
/// version can't be read, nor when the file still holds one without the
/// edited item. The edits are there once a version takes them.
#[gpui::test]
fn opening_never_erases_an_entry(cx: &mut TestAppContext) {
    let (dir, file) = data("opening", list(), cx);
    let version =
        |version: u64, items: Value| surface("plan", version, "checklist", json!({"items": items}));
    let three = json!(["One", "Two", "Three"]);
    let edited = version(2, three.clone());
    let unreadable = vec![edited.clone(), version(3, json!(3))];
    for before in [unreadable, vec![list()]] {
        afresh(&dir, &edited);
        let (view, tab) = open(cx, &file);
        answer(&view, Some(&file), std::slice::from_ref(&edited), tab);
        click(tab, "genui-item-check-three");
        close(view, tab);
        let entry = kept(&dir, &file, "plan");
        assert_ne!(entry, Value::Null);

        session(&dir, "a.jsonl", &before);
        let (view, tab) = open(cx, &file);
        wait(tab);
        answer(&view, Some(&file), &before, tab);
        wait(tab);
        assert_eq!(kept(&dir, &file, "plan"), entry, "{before:?}");
        let mut shown = before;
        shown.push(version(4, three.clone()));
        answer(&view, Some(&file), &shown, tab);
        assert_eq!(pending(&view, tab), 1, "back with a version that takes it");
        close(view, tab);
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// [`later`] when each version comes by itself: in the tab that made the
/// edits, or in one opened since and not touched.
fn one_by_one<'a>(
    reopened: bool,
    view: Entity<SessionView>,
    tab: &'a mut VisualTestContext,
    dir: &Path,
    shown: &[Value],
) -> (Entity<SessionView>, &'a mut VisualTestContext) {
    let how = if reopened {
        Later::File
    } else {
        Later::SameTab
    };
    let (view, tab) = later(how, view, tab, dir, &shown[..1]);
    for n in 2..=shown.len() {
        answer(&view, Some(&dir.join("a.jsonl")), &shown[..n], tab);
        wait(tab);
    }
    (view, tab)
}

/// Every way a tab hears of the versions after the one that was edited.
fn heard<'a>(
    way: usize,
    view: Entity<SessionView>,
    tab: &'a mut VisualTestContext,
    dir: &Path,
    shown: &[Value],
) -> (Entity<SessionView>, &'a mut VisualTestContext) {
    match way {
        0 | 1 => one_by_one(way == 1, view, tab, dir, shown),
        2 => later(Later::File, view, tab, dir, shown),
        3 => later(Later::Server, view, tab, dir, shown),
        _ => later(Later::SameTab, view, tab, dir, shown),
    }
}

fn items(version: u64, items: &[(&str, bool)]) -> Value {
    let items: Vec<_> = (items.iter())
        .map(|(id, done)| json!({"id": id, "label": id, "done": done}))
        .collect();
    surface("plan", version, "checklist", json!({"items": items}))
}

/// The agent makes itself a change that waited to be sent, and goes on from
/// it: the change is done, and doesn't come back over what followed.
#[gpui::test]
fn what_the_agent_did_itself_is_no_longer_pending(cx: &mut TestAppContext) {
    let (dir, file) = data("itself", board(), cx);
    let moved = |version: u64, column: &str| {
        let mut board = board();
        board["version"] = json!(version);
        let cards = ["b", "c", "a"].map(|id| {
            let column = if id == "a" { column } else { "todo" };
            // With something of its own: not the board the user would send.
            json!({"id": id, "title": format!("{id}, again"), "column": column})
        });
        board["spec"]["cards"] = json!(cards);
        board
    };
    let boards = [board(), moved(2, "doing"), moved(3, "done")];
    let lists = [
        items(1, &[("one", false), ("two", false)]),
        items(2, &[("one", true), ("two", true)]),
        items(3, &[("one", false), ("two", true)]),
    ];
    // Removed by both, then shown again.
    let removed = [
        items(1, &[("one", false), ("two", false)]),
        items(2, &[("two", false)]),
        items(3, &[("one", false), ("two", false)]),
    ];
    for way in 0..5 {
        for (ix, shown) in [&boards, &lists, &removed].into_iter().enumerate() {
            afresh(&dir, &shown[0]);
            let (view, tab) = open(cx, &file);
            answer(&view, Some(&file), &shown[..1], tab);
            match ix {
                0 => advance("genui-card-a", tab),
                1 => click(tab, "genui-item-check-one"),
                _ => {
                    click(tab, "genui-item-one");
                    tab.simulate_keystrokes("backspace");
                    tab.run_until_parked();
                }
            }
            assert_eq!(pending(&view, tab), 1, "{ix}");
            let (view, tab) = heard(way, view, tab, &dir, shown);
            assert_eq!(pending(&view, tab), 0, "way {way}, case {ix}");
            assert_eq!(
                kept(&dir, &file, "plan"),
                Value::Null,
                "way {way}, case {ix}"
            );
            close(view, tab);
            session(&dir, "a.jsonl", shown);
            let (view, tab) = open(tab, &file);
            assert_eq!(pending(&view, tab), 0, "opened after way {way}, case {ix}");
            close(view, tab);
        }
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// A version that has one of the changes and can't take the other: the first
/// is done, the second waits for a version that takes it.
#[gpui::test]
fn a_change_a_version_cannot_take_waits_alone(cx: &mut TestAppContext) {
    let shown = [
        items(1, &[("one", false), ("two", false)]),
        items(2, &[("one", true)]),
        items(3, &[("one", false), ("two", false)]),
    ];
    let (dir, file) = data("alone", shown[0].clone(), cx);
    for way in 0..5 {
        afresh(&dir, &shown[0]);
        let (view, tab) = open(cx, &file);
        answer(&view, Some(&file), &shown[..1], tab);
        click(tab, "genui-item-check-one");
        click(tab, "genui-item-check-two");
        let (view, tab) = heard(way, view, tab, &dir, &shown);
        assert_eq!(pending(&view, tab), 1, "way {way}");
        let items = working(&view, tab)["items"].clone();
        assert_eq!(
            (&items[0]["done"], &items[1]["done"]),
            (&json!(false), &json!(true))
        );
        close(view, tab);
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// The agent took a send whose answer was lost, and the user edited and sent
/// again: the second doesn't hide that the first was taken.
#[gpui::test]
fn a_second_send_does_not_forget_the_first(cx: &mut TestAppContext) {
    let (dir, file) = data("second", board(), cx);
    for how in [Later::File, Later::Server, Later::SameTab] {
        afresh(&dir, &board());
        let (view, tab) = open_linked(cx, &file, &board());
        advance("genui-card-a", tab);
        let sent = working(&view, tab);
        click(tab, "genui-card-b");
        tab.simulate_keystrokes("backspace");
        panel(&view, "plan", tab).update(tab, |panel, cx| panel.send(cx));
        tab.run_until_parked();
        let mut done = surface("plan", 3, "kanban", sent.clone());
        for card in done["spec"]["cards"].as_array_mut().unwrap() {
            if card["id"] == "a" {
                card["column"] = json!("done");
            }
        }
        let shown = [board(), taken(1, "kanban", sent), done];
        let (view, tab) = later(how, view, tab, &dir, &shown);
        assert_eq!(pending(&view, tab), 1, "{how:?}: only the removal");
        let cards = working(&view, tab)["cards"].clone();
        assert_eq!(
            (&cards[1]["id"], &cards[1]["column"]),
            (&json!("a"), &json!("done"))
        );
        close(view, tab);
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// A send counts as taken only when it is the very next version: equal to a
/// later one by chance, what the user undid since isn't undone there.
#[gpui::test]
fn only_the_next_version_is_what_was_sent(cx: &mut TestAppContext) {
    let first = items(1, &[("one", false), ("two", false)]);
    let (dir, file) = data("next", first.clone(), cx);
    let unreadable = surface("plan", 2, "checklist", json!({"items": 3}));
    let shown = [
        first.clone(),
        unreadable,
        items(3, &[("one", true), ("two", false)]),
    ];
    for how in [Later::File, Later::Server, Later::SameTab] {
        afresh(&dir, &first);
        let (view, tab) = open_linked(cx, &file, &first);
        click(tab, "genui-item-check-one");
        let panel = panel(&view, "plan", tab);
        panel.update(tab, |panel, cx| panel.send(cx));
        tab.run_until_parked();
        panel.update(tab, |panel, cx| panel.undo(cx));
        click(tab, "genui-item-check-two");
        let (view, tab) = later(how, view, tab, &dir, &shown);
        assert_eq!(pending(&view, tab), 1, "{how:?}");
        assert_eq!(working(&view, tab)["items"][0]["done"], true, "{how:?}");
        close(view, tab);
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// Written, then sent, and the app closed with no other edit.
#[gpui::test]
fn a_written_edit_sent_and_taken_does_not_come_back(cx: &mut TestAppContext) {
    let first = items(1, &[("one", false), ("two", false)]);
    let (dir, file) = data("written", first.clone(), cx);
    let (view, tab) = open_linked(cx, &file, &first);
    click(tab, "genui-item-check-one");
    wait(tab);
    let sent = working(&view, tab);
    panel(&view, "plan", tab).update(tab, |panel, cx| panel.send(cx));
    let shown = [
        first,
        taken(1, "checklist", sent),
        items(3, &[("one", false), ("two", false)]),
    ];
    let (view, tab) = later(Later::File, view, tab, &dir, &shown);
    assert_eq!(pending(&view, tab), 0);
    close(view, tab);
    let _ = std::fs::remove_dir_all(dir);
}

/// Closed and shown again, a surface counts its versions anew: what the
/// closed one went through says nothing of the edits made on this one.
#[gpui::test]
fn a_surface_shown_again_has_versions_of_its_own(cx: &mut TestAppContext) {
    let first = items(1, &[("one", false), ("two", false)]);
    let (dir, file) = data("again", first.clone(), cx);
    let shut = json!({"id": "plan", "version": 2, "kind": "checklist", "title": "plan",
        "spec": null, "closed": true});
    let shown = [
        first.clone(),
        items(2, &[("one", true), ("two", false)]),
        shut,
        first,
    ];
    session(&dir, "a.jsonl", &shown);
    let (view, tab) = open(cx, &file);
    click(tab, "genui-item-check-one");
    close(view, tab);
    let (view, tab) = open(cx, &file);
    assert_eq!(pending(&view, tab), 1);
    close(view, tab);
    let _ = std::fs::remove_dir_all(dir);
}

/// Cards moved together and not sent; the agent puts the first in Done. It
/// stays there, with the app open and after a restart, and the other one is
/// still to be sent.
#[gpui::test]
fn a_card_the_agent_moved_stays_where_it_put_it(cx: &mut TestAppContext) {
    let (dir, file) = data("overruled", board(), cx);
    let mut done = board();
    done["version"] = json!(2);
    done["spec"]["cards"][0]["column"] = json!("done");
    let shown = [board(), done];
    for way in 0..5 {
        for cards in [&["genui-card-a", "genui-card-b"][..], &["genui-card-a"]] {
            afresh(&dir, &board());
            let (view, tab) = open(cx, &file);
            answer(&view, Some(&file), &shown[..1], tab);
            for card in cards {
                advance(card, tab);
            }
            let (view, tab) = heard(way, view, tab, &dir, &shown);
            assert_eq!(pending(&view, tab), cards.len() - 1, "way {way}, {cards:?}");
            let spec = panel(&view, "plan", tab)
                .read_with(tab, |panel, _| panel.kept())
                .map_or(shown[1]["spec"].clone(), |kept| kept["working"].clone());
            let column = |id: &str| {
                let cards = spec["cards"].as_array().unwrap();
                cards.iter().find(|card| card["id"] == id).unwrap()["column"].clone()
            };
            let b = if cards.len() == 2 { "doing" } else { "todo" };
            assert_eq!((column("a"), column("b")), (json!("done"), json!(b)));
            close(view, tab);
        }
    }
    let _ = std::fs::remove_dir_all(dir);
}
