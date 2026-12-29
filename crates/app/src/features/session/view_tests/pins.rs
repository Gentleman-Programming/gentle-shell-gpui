//! A conversation's pinned surfaces when its tab starts: the saved
//! conversation is drawn before the server answers, and its pins
//! (`genui-pins.json`, kept by session file) with it.

use std::path::{Path, PathBuf};

use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use pi_rpc::{Incoming, remote::SNAPSHOT};
use serde_json::{Value, json};

use super::super::SessionView;
use super::{click, drawn, tab};
use crate::features::workspace::isolate_test_homes;

const PANEL: &str = "genui-pinned";

/// The saved conversation: the agent showed the checklist `plan`.
fn messages() -> Vec<Value> {
    let args = json!({"action": "show", "id": "plan", "kind": "checklist"});
    vec![
        json!({"role": "user", "content": "plan it"}),
        json!({"role": "assistant", "stopReason": "toolUse", "content": [
            {"type": "toolCall", "id": "t1", "name": gentle_core::genui::TOOL, "arguments": args},
        ]}),
        json!({"role": "toolResult", "toolCallId": "t1", "isError": false,
            "content": [{"type": "text", "text": "ok"}],
            "details": {"id": "plan", "version": 1, "kind": "checklist", "title": "Plan",
                "spec": {"items": ["One"]}}}),
    ]
}

/// The app's data folder of this (isolated) test.
fn data() -> PathBuf {
    let dir = crate::shared::data_dir::app().expect("an isolated data folder");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A session file holding [`messages`].
fn saved(name: &str) -> PathBuf {
    let path = data().join(name);
    let mut lines = vec![
        json!({"type": "session", "version": 3, "id": name, "cwd": "/w",
        "timestamp": "2026-01-01T00:00:00.000Z"}),
    ];
    for (ix, message) in messages().into_iter().enumerate() {
        let parent = ix.checked_sub(1).map(|ix| ix.to_string());
        lines.push(
            json!({"type": "message", "id": ix.to_string(), "parentId": parent, "message": message}),
        );
    }
    let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
    std::fs::write(&path, text).unwrap();
    path
}

/// The session file `name` as the launch spells its path and as the server
/// does (WSL).
fn saved_twice(name: &str) -> (PathBuf, PathBuf) {
    let launched = saved(name);
    let answered = data().join("wsl").join(name);
    std::fs::create_dir_all(answered.parent().unwrap()).unwrap();
    std::fs::copy(&launched, &answered).unwrap();
    (launched, answered)
}

/// What an earlier run of the app left pinned in the conversation `file`.
fn keep_pinned(file: &Path, ids: &[&str]) {
    let pins = json!({"sessions": {file.to_string_lossy(): ids}});
    std::fs::write(data().join("genui-pins.json"), pins.to_string()).unwrap();
}

/// The ids `genui-pins.json` lists for `file`.
fn kept(file: &Path) -> Value {
    let text = std::fs::read_to_string(data().join("genui-pins.json")).unwrap();
    let pins: Value = serde_json::from_str(&text).unwrap();
    pins["sessions"][file.to_string_lossy().as_ref()].clone()
}

/// The saved conversation shows while the backend is still starting.
fn preload(view: &Entity<SessionView>, file: &Path, cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| view.preload_session(file.into(), cx));
    assert!(drawn(cx, "user-text-0"), "the saved conversation is drawn");
}

/// The backend's first answer: the same conversation, saved in `file`.
fn answer(view: &Entity<SessionView>, file: Option<&Path>, cx: &mut VisualTestContext) {
    let snapshot = json!({
        "type": SNAPSHOT, "messages": messages(), "questions": [],
        "state": {"sessionId": "s1", "sessionFile": file},
    });
    view.update_in(cx, |view, window, cx| {
        view.awaiting_workspace_snapshot = true;
        view.handle_batch([Incoming::Event(snapshot)], window, cx);
        assert_eq!(view.session_file().as_deref(), file);
    });
}

/// Every row derives again.
fn redraw(view: &Entity<SessionView>, cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| {
        view.transcript.touch_all();
        cx.notify();
    });
}

/// The saved conversation is drawn with its pins, without waiting for the
/// server, whose answer changes nothing. Unpinned then, it stays so.
#[gpui::test]
fn a_pin_is_in_place_from_the_first_drawing(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::session::view_tests::pins::a_pin_is_in_place_from_the_first_drawing",
    ) {
        return;
    }
    let file = saved("a.jsonl");
    keep_pinned(&file, &["plan"]);
    let (view, cx) = tab(cx);
    preload(&view, &file, cx);
    assert!(drawn(cx, PANEL), "the pin waits for the server");
    answer(&view, Some(&file), cx);
    assert!(drawn(cx, PANEL), "the server's answer dropped it");
    assert_eq!(kept(&file), json!(["plan"]));

    click(cx, "genui-unpin-plan");
    assert!(!drawn(cx, PANEL), "unpinned");
    assert_eq!(kept(&file), Value::Null);
    redraw(&view, cx);
    assert!(!drawn(cx, PANEL), "a redraw pinned it again");
    answer(&view, Some(&file), cx);
    assert!(!drawn(cx, PANEL), "the same file pinned it again");
}

/// Unpinned before the server answers, it isn't pinned again by the answer.
#[gpui::test]
fn a_surface_unpinned_while_starting_stays_unpinned(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::session::view_tests::pins::a_surface_unpinned_while_starting_stays_unpinned",
    ) {
        return;
    }
    let file = saved("a.jsonl");
    keep_pinned(&file, &["old", "plan"]);
    let (view, cx) = tab(cx);
    preload(&view, &file, cx);
    click(cx, "genui-unpin-plan");
    answer(&view, Some(&file), cx);
    assert!(!drawn(cx, PANEL), "the answer pinned it again");
    assert_eq!(kept(&file), json!(["old"]));
}

/// Pinned once the launch has set the file and before the server answers:
/// the pins kept there stay.
#[gpui::test]
fn a_pin_made_while_starting_keeps_the_earlier_ones(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::session::view_tests::pins::a_pin_made_while_starting_keeps_the_earlier_ones",
    ) {
        return;
    }
    let file = saved("a.jsonl");
    keep_pinned(&file, &["old"]);
    let (view, cx) = tab(cx);
    preload(&view, &file, cx);
    view.update(cx, |view, cx| {
        view.session_file = Some(file.clone());
        view.genui.pin("plan", true, Some(&file), cx);
        cx.notify();
    });
    answer(&view, Some(&file), cx);
    assert!(drawn(cx, PANEL));
    assert_eq!(kept(&file), json!(["old", "plan"]));
}

/// The server can spell the path differently from the launch (WSL), with an
/// answer that changes no row: the pins kept under its path come back.
#[gpui::test]
fn pins_kept_under_the_servers_path_come_back(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::session::view_tests::pins::pins_kept_under_the_servers_path_come_back",
    ) {
        return;
    }
    let (launched, answered) = saved_twice("a.jsonl");
    keep_pinned(&answered, &["plan"]);
    let (view, cx) = tab(cx);
    preload(&view, &launched, cx);
    assert!(!drawn(cx, PANEL), "nothing is kept under the launch path");
    answer(&view, Some(&answered), cx);
    assert!(
        drawn(cx, PANEL),
        "the pin was not restored once the server named the file"
    );
}

/// A server already running answers before the file is read: the pin comes
/// back too.
#[gpui::test]
fn a_pin_comes_back_when_the_backend_answers_first(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::session::view_tests::pins::a_pin_comes_back_when_the_backend_answers_first",
    ) {
        return;
    }
    let file = saved("a.jsonl");
    keep_pinned(&file, &["plan"]);
    let (view, cx) = tab(cx);
    answer(&view, Some(&file), cx);
    assert!(drawn(cx, PANEL));
}

/// Another conversation's pins stay its own, though both hold a surface of
/// the same id: neither applied when this one starts, nor carried over when
/// the tab moves from one to the other.
#[gpui::test]
fn pins_of_another_conversation_are_never_applied(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::session::view_tests::pins::pins_of_another_conversation_are_never_applied",
    ) {
        return;
    }
    let (file, other) = (saved("a.jsonl"), saved("b.jsonl"));
    keep_pinned(&other, &["plan"]);
    let (view, cx) = tab(cx);
    preload(&view, &file, cx);
    answer(&view, Some(&file), cx);
    assert!(!drawn(cx, PANEL), "the other conversation's pin");

    answer(&view, Some(&other), cx);
    assert!(drawn(cx, PANEL), "its own pin");
    answer(&view, Some(&file), cx);
    assert!(!drawn(cx, PANEL), "carried over");
    assert_eq!(kept(&other), json!(["plan"]));
    assert_eq!(kept(&file), Value::Null);
}

/// A conversation with no file restores nothing; what is pinned in it
/// meanwhile is kept, and saved once it has a file.
#[gpui::test]
fn a_conversation_without_a_file_keeps_its_pins_until_it_has_one(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::session::view_tests::pins::a_conversation_without_a_file_keeps_its_pins_until_it_has_one",
    ) {
        return;
    }
    let file = saved("a.jsonl");
    let (view, cx) = tab(cx);
    preload(&view, &file, cx);
    answer(&view, None, cx);
    assert!(!drawn(cx, PANEL));

    view.update(cx, |view, cx| {
        view.genui.pin("plan", true, None, cx);
        cx.notify();
    });
    assert!(drawn(cx, PANEL));
    answer(&view, Some(&file), cx);
    assert!(drawn(cx, PANEL), "dropped when the file was known");
    assert_eq!(kept(&file), json!(["plan"]));
}

/// The path a tab was launched with can be spelled differently from the
/// server's (WSL): what was pinned before any file was known is saved under
/// the server's, next to the pins kept there.
#[gpui::test]
fn a_pin_made_while_starting_is_saved_under_the_servers_path(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::session::view_tests::pins::a_pin_made_while_starting_is_saved_under_the_servers_path",
    ) {
        return;
    }
    let (launched, answered) = saved_twice("a.jsonl");
    let (view, cx) = tab(cx);
    preload(&view, &launched, cx);
    view.update(cx, |view, cx| {
        view.genui.pin("plan", true, None, cx);
        // What `start` does once the process is up, before it answers.
        view.session_file = Some(launched.clone());
        cx.notify();
    });
    assert!(drawn(cx, PANEL));

    answer(&view, Some(&answered), cx);
    assert!(drawn(cx, PANEL), "dropped for the server's path");
    assert_eq!(kept(&answered), json!(["plan"]));
}

/// Unpinned and pinned once the launch has set its path, which the server
/// then spells differently (WSL): both hold under the server's path too.
#[gpui::test]
fn changes_saved_under_the_launch_path_hold_under_the_servers(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::session::view_tests::pins::changes_saved_under_the_launch_path_hold_under_the_servers",
    ) {
        return;
    }
    let (launched, answered) = saved_twice("a.jsonl");
    let kept_ids = json!(["old", "plan"]);
    let pins = json!({"sessions": {
        launched.to_string_lossy(): kept_ids, answered.to_string_lossy(): kept_ids,
    }});
    std::fs::write(data().join("genui-pins.json"), pins.to_string()).unwrap();
    let (view, cx) = tab(cx);
    preload(&view, &launched, cx);
    view.update(cx, |view, cx| {
        view.session_file = Some(launched.clone());
        cx.notify();
    });
    click(cx, "genui-unpin-plan");
    view.update(cx, |view, cx| {
        view.genui.pin("new", true, Some(&launched), cx);
        cx.notify();
    });
    assert_eq!(kept(&launched), json!(["old", "new"]));
    // A row changes meanwhile (a notice, a queued message).
    redraw(&view, cx);

    answer(&view, Some(&answered), cx);
    assert!(!drawn(cx, PANEL), "the answer pinned it again");
    assert_eq!(kept(&answered), json!(["old", "new"]));
}

/// Pins `launched` and `answered` keep, then `changes` (id, pinned) made under
/// the launch path before the server names its own: what that one keeps.
fn settled(
    (launched_ids, answered_ids): (&[&str], &[&str]),
    changes: &[(&str, bool)],
    cx: &mut TestAppContext,
) -> (Value, bool) {
    let (launched, answered) = saved_twice("a.jsonl");
    let pins = json!({"sessions": {
        launched.to_string_lossy(): launched_ids, answered.to_string_lossy(): answered_ids,
    }});
    std::fs::write(data().join("genui-pins.json"), pins.to_string()).unwrap();
    let (view, cx) = tab(cx);
    preload(&view, &launched, cx);
    view.update(cx, |view, cx| {
        view.session_file = Some(launched.clone());
        for (id, on) in changes {
            view.genui.pin(id, *on, Some(&launched), cx);
        }
        cx.notify();
    });
    answer(&view, Some(&answered), cx);
    let shown = drawn(cx, PANEL);
    (kept(&answered), shown)
}

/// Unpinned and pinned again while starting: it is pinned, though the
/// server's path kept no such pin.
#[gpui::test]
fn a_surface_pinned_again_while_starting_stays_pinned(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::session::view_tests::pins::a_surface_pinned_again_while_starting_stays_pinned",
    ) {
        return;
    }
    let changes = [("plan", false), ("plan", true)];
    let (kept, shown) = settled((&["plan"], &["old"]), &changes, cx);
    assert!(shown, "the answer unpinned it");
    assert_eq!(kept, json!(["old", "plan"]));
}

/// Pinned again while starting, it goes last, as it does at any other time.
#[gpui::test]
fn a_surface_pinned_again_while_starting_goes_last(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::session::view_tests::pins::a_surface_pinned_again_while_starting_goes_last",
    ) {
        return;
    }
    let changes = [("plan", false), ("plan", true)];
    let ids: &[&str] = &["plan", "old"];
    let (kept, _) = settled((ids, ids), &changes, cx);
    assert_eq!(kept, json!(["old", "plan"]));
}

/// Pinned and unpinned again while starting: it is unpinned, though the
/// server's path kept it.
#[gpui::test]
fn a_surface_unpinned_again_while_starting_stays_unpinned(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::session::view_tests::pins::a_surface_unpinned_again_while_starting_stays_unpinned",
    ) {
        return;
    }
    let changes = [("plan", true), ("plan", false)];
    let (kept, shown) = settled((&[], &["plan"]), &changes, cx);
    assert!(!shown, "the answer pinned it again");
    assert_eq!(kept, Value::Null);
}

/// Unpinned in an earlier run under the server's path, the launch path still
/// lists it: nobody pinned it now, so it stays unpinned.
#[gpui::test]
fn an_old_pin_of_the_launch_path_does_not_come_back(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::session::view_tests::pins::an_old_pin_of_the_launch_path_does_not_come_back",
    ) {
        return;
    }
    let (kept, shown) = settled((&["plan"], &["old"]), &[], cx);
    assert!(!shown, "pinned again by the launch path's list");
    assert_eq!(kept, json!(["old"]));
}

/// The file is read after the server's answer and a change made since: its
/// pins, by then old, change nothing.
#[gpui::test]
fn a_file_read_after_the_answer_changes_no_pin(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::session::view_tests::pins::a_file_read_after_the_answer_changes_no_pin",
    ) {
        return;
    }
    let (launched, answered) = saved_twice("a.jsonl");
    let pins = json!({"sessions": {
        launched.to_string_lossy(): ["plan", "gone"], answered.to_string_lossy(): ["plan"],
    }});
    std::fs::write(data().join("genui-pins.json"), pins.to_string()).unwrap();
    let (view, cx) = tab(cx);
    answer(&view, Some(&answered), cx);
    assert!(drawn(cx, PANEL));
    click(cx, "genui-unpin-plan");
    view.update(cx, |view, cx| {
        view.genui.pin("new", true, Some(&answered), cx);
    });

    preload(&view, &launched, cx);
    assert!(!drawn(cx, PANEL), "the late read pinned it again");
    view.read_with(cx, |view, _| assert_eq!(view.genui.pins(), ["new"]));
    assert_eq!(kept(&answered), json!(["new"]));
    answer(&view, Some(&answered), cx);
    assert_eq!(kept(&answered), json!(["new"]));
}

/// The first answer never came and the tab moves to another conversation:
/// what changed in the first one stays there.
#[gpui::test]
fn changes_of_a_start_without_an_answer_stay_with_it(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::session::view_tests::pins::changes_of_a_start_without_an_answer_stay_with_it",
    ) {
        return;
    }
    let (file, other) = (saved("a.jsonl"), saved("b.jsonl"));
    let pins = json!({"sessions": {
        file.to_string_lossy(): ["plan"], other.to_string_lossy(): ["plan"],
    }});
    std::fs::write(data().join("genui-pins.json"), pins.to_string()).unwrap();
    let (view, cx) = tab(cx);
    preload(&view, &file, cx);
    view.update(cx, |view, cx| {
        view.session_file = Some(file.clone());
        view.genui.pin("plan", false, Some(&file), cx);
        view.genui.pin("mine", true, Some(&file), cx);
    });
    answer(&view, Some(&other), cx);
    assert!(drawn(cx, PANEL), "its own pin");
    assert_eq!(kept(&other), json!(["plan"]));
    assert_eq!(kept(&file), json!(["mine"]));
}

/// The saved conversation wasn't shown (too long to read first): a pin made
/// once the launch has its path joins the ones kept there, and holds under
/// the server's spelling of it.
#[gpui::test]
fn a_pin_made_before_the_saved_ones_are_read_joins_them(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::session::view_tests::pins::a_pin_made_before_the_saved_ones_are_read_joins_them",
    ) {
        return;
    }
    let (launched, answered) = saved_twice("a.jsonl");
    let pins = json!({"sessions": {
        launched.to_string_lossy(): ["old"], answered.to_string_lossy(): ["old", "gone"],
    }});
    std::fs::write(data().join("genui-pins.json"), pins.to_string()).unwrap();
    let (view, cx) = tab(cx);
    view.update(cx, |view, cx| {
        view.session_file = Some(launched.clone());
        view.genui.pin("plan", true, Some(&launched), cx);
    });
    assert_eq!(kept(&launched), json!(["old", "plan"]));
    answer(&view, Some(&answered), cx);
    assert!(drawn(cx, PANEL));
    assert_eq!(kept(&answered), json!(["old", "gone", "plan"]));
}

/// The server answers for the conversation it opened by itself while the tab
/// waits to resume another: nothing changed here is settled as that one's.
#[gpui::test]
fn a_resume_still_waiting_keeps_its_own_pins(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::session::view_tests::pins::a_resume_still_waiting_keeps_its_own_pins",
    ) {
        return;
    }
    let (resumed, fresh) = (saved("a.jsonl"), saved("fresh.jsonl"));
    keep_pinned(&resumed, &["plan"]);
    let (view, cx) = tab(cx);
    preload(&view, &resumed, cx);
    view.update(cx, |view, cx| {
        view.backend.pending_session = Some(resumed.clone());
        view.genui.pin("plan", false, None, cx);
        let state = json!({"sessionFile": fresh});
        view.apply_session_file(&state, cx);
        view.backend.pending_session = None;
        view.apply_session_file(&json!({"sessionFile": resumed}), cx);
    });
    assert!(!drawn(cx, PANEL), "unpinned while it waited");
    assert_eq!(kept(&resumed), Value::Null);
    assert_eq!(kept(&fresh), Value::Null);
}
