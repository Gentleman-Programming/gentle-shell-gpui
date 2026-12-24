//! The permission chip while the agent starts: it turns as loading and never
//! passes for Normal before the live mode is known.

use gentle_core::gentle_state::PermissionMode;
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use pi_rpc::desktop_rpc::{PROMPT_COMMAND, SCHEMA, WIDGET_KEY};
use pi_rpc::{UiMethod, UiRequest};
use serde_json::json;

use super::super::SessionView;
use super::super::state::BackendStatus;
use super::{drawn, response, tab};

/// Whether the chip on screen turns as loading.
fn loading(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> bool {
    view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    let turning = drawn(cx, "mode-loading");
    let waits = view.read_with(cx, |view, _| view.mode_loading());
    assert_eq!(turning, waits, "the chip draws what the tab waits for");
    turning
}

fn tooltip(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> String {
    view.read_with(cx, |view, cx| view.mode_tooltip(cx))
}

fn mode_status(text: &str) -> pi_rpc::Incoming {
    pi_rpc::Incoming::Ui(UiRequest {
        id: "mode".into(),
        timeout: None,
        method: UiMethod::SetStatus {
            key: "gentle:mode".into(),
            text: Some(text.into()),
        },
    })
}

#[gpui::test]
fn the_permission_chip_loads_until_the_agent_tells_its_mode(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    // Not the default saved on the machine running the test.
    view.update(cx, |view, _| {
        view.default_mode = Some(PermissionMode::Normal);
    });
    assert!(loading(&view, cx));
    assert_eq!(tooltip(&view, cx), "Loading permissions…");

    view.update(cx, |view, _| {
        view.starting_mode = Some(PermissionMode::SuperYolo);
    });
    assert!(loading(&view, cx), "the saved mode is not the live one yet");
    assert_eq!(tooltip(&view, cx), "Starting in Super YOLO…");

    view.update_in(cx, |view, window, cx| {
        view.handle_batch([mode_status("Permissions: NORMAL")], window, cx);
    });
    assert!(!loading(&view, cx));
    assert_eq!(tooltip(&view, cx), "Permission mode: Normal");
}

/// Nothing is coming from an agent that failed, stopped or sleeps.
#[gpui::test]
fn the_permission_chip_stops_loading_when_no_agent_will_answer(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    for status in [
        BackendStatus::Failed("no launcher".into()),
        BackendStatus::Exited(Some(1)),
        BackendStatus::FolderMissing,
    ] {
        view.update(cx, |view, _| view.backend.status = status);
        assert!(!loading(&view, cx));
    }
    view.update(cx, |view, _| {
        view.backend.status = BackendStatus::Starting;
        view.asleep = true;
    });
    assert!(!loading(&view, cx));
}

/// A Shell that offers no mode to read ends the wait, and one that does
/// keeps it until its answer.
#[gpui::test]
fn the_permission_wait_follows_what_the_shell_offers(cx: &mut TestAppContext) {
    let (view, _) = tab(cx);
    view.update(cx, |view, _| {
        assert!(view.desktop.awaits_mode(&view.permission), "not asked yet");
        view.permission.without_desktop();
        assert!(!view.desktop.awaits_mode(&view.permission));
    });

    view.update(cx, |view, _| {
        let desktop = &mut view.desktop;
        let probe = desktop.ready(true).sends.remove(0);
        let snapshot = desktop
            .ui(&response(
                probe.request.request_id(),
                json!({
                    "schema": SCHEMA, "command": PROMPT_COMMAND, "widget": WIDGET_KEY,
                    "methods": ["capabilities", "get_snapshot", "get_permission_mode"],
                    "events": [],
                }),
            ))
            .sends
            .remove(0);
        desktop.ui(&response(
            snapshot.request.request_id(),
            json!({"schema": SCHEMA, "sequence": 1, "state": {}}),
        ));
        let capabilities = desktop.capabilities().cloned().expect("probed");
        view.permission.set_capabilities(capabilities);
        assert!(view.desktop.awaits_mode(&view.permission), "not seeded yet");
        let read = view.permission.seed(view.desktop.session()).sends.remove(0);
        assert!(view.desktop.awaits_mode(&view.permission), "asked");
        // The read fails: there is nothing more to wait for.
        view.desktop.session().abandon();
        drop(read);
        assert!(!view.desktop.awaits_mode(&view.permission));
    });
}
