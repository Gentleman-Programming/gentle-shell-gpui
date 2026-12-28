//! Extension panels (`gentle-shell.panel:<id>` widgets): what a tab keeps of
//! them, that they are never composer chips, and what their actions may run.

use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, Modifiers, ParentElement as _, Render,
    Styled as _, TestAppContext, VisualTestContext, Window, component::h_flex, div, px,
};
use pi_rpc::{Incoming, UiMethod, UiRequest};
use serde_json::{Value, json};

use super::super::SessionView;
use super::tab;
use crate::features::extension_panels::ExtensionPanelDock;

fn set_widget(
    view: &Entity<SessionView>,
    cx: &mut VisualTestContext,
    key: &str,
    lines: Option<Vec<String>>,
) {
    let request = UiRequest {
        id: "w".into(),
        timeout: None,
        method: UiMethod::SetWidget {
            key: key.into(),
            lines,
            placement: None,
        },
    };
    view.update_in(cx, |view, window, cx| {
        view.handle_batch([Incoming::Ui(request)], window, cx);
    });
    cx.run_until_parked();
}

fn panel(title: &str, actions: Value) -> Vec<String> {
    let record = json!({"schema": "gentle-shell.panel/v1", "title": title, "icon": "lock",
        "sections": [{"title": "Candados", "items": [
            {"label": "hml", "detail": "abierto", "tone": "success", "actions": actions}]}]});
    vec![record.to_string()]
}

fn declared(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |view, _| {
        view.extension_panels()
            .map(|(id, panel)| format!("{id}:{}", panel.title))
            .collect()
    })
}

fn drawn(cx: &mut VisualTestContext, selector: &'static str) -> bool {
    cx.run_until_parked();
    cx.debug_bounds(selector).is_some()
}

/// S1: a panel widget is kept as a panel and never shows as a chip, valid
/// or not; every other widget keeps its chip.
#[gpui::test]
fn panel_widgets_are_panels_not_chips(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    set_widget(&view, cx, "lint", Some(vec!["ok".into()]));
    let key = "gentle-shell.panel:runeguard";
    set_widget(&view, cx, key, Some(panel("runeguard", json!([]))));
    set_widget(
        &view,
        cx,
        "gentle-shell.panel:broken",
        Some(vec!["{no".into()]),
    );
    set_widget(
        &view,
        cx,
        "gentle-shell.panel:Bad",
        Some(panel("bad", json!([]))),
    );
    assert!(
        drawn(cx, "widget-lint-chip"),
        "other widgets keep their chip"
    );
    for chip in [
        "widget-gentle-shell.panel:runeguard-chip",
        "widget-gentle-shell.panel:broken-chip",
        "widget-gentle-shell.panel:Bad-chip",
    ] {
        assert!(!drawn(cx, chip), "{chip}");
    }
    assert_eq!(declared(&view, cx), ["runeguard:runeguard"]);

    // Another record replaces it; no lines, an empty list or an invalid
    // record removes it.
    set_widget(&view, cx, key, Some(panel("renamed", json!([]))));
    assert_eq!(declared(&view, cx), ["runeguard:renamed"]);
    for gone in [None, Some(vec![]), Some(vec!["{no".to_string()])] {
        set_widget(&view, cx, key, Some(panel("back", json!([]))));
        assert_eq!(declared(&view, cx), ["runeguard:back"]);
        set_widget(&view, cx, key, gone.clone());
        assert!(declared(&view, cx).is_empty(), "{gone:?}");
    }
    assert!(drawn(cx, "widget-lint-chip"));
}

/// S3: only an extension's command runs from a panel; a prompt template or
/// a skill Pi lists among its commands would reach the model.
#[gpui::test]
fn a_panel_action_never_runs_a_template_or_a_skill(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    view.update(cx, |view, _| {
        view.take_commands(&json!({"commands": [
            {"name": "review", "description": "Review", "source": "prompt"},
            {"name": "skill:x", "description": "X", "source": "skill"},
            {"name": "runeguard", "description": "Locks", "source": "extension"},
            {"name": "nosource", "description": "?"},
        ]}));
    });
    let ready = view.read_with(cx, |view, _| {
        ["/review", "/skill:x", "/runeguard open hml", "/nosource"]
            .map(|command| view.panel_command_ready(command))
    });
    assert_eq!(ready, [false, false, true, false]);
    // The `/` menu still lists all of them.
    let names: Vec<String> = view.read_with(cx, |view, _| {
        view.commands().into_iter().map(|c| c.name).collect()
    });
    for name in ["review", "skill:x", "runeguard", "nosource"] {
        assert!(names.iter().any(|n| n == name), "{name} in {names:?}");
    }
}

/// A tab beside its docked panel, as the workspace's right sidebar shows it.
struct PanelHost {
    session: Entity<SessionView>,
    dock: Entity<ExtensionPanelDock>,
}

impl Render for PanelHost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .size_full()
            .child(div().w(px(480.)).h_full().child(self.session.clone()))
            .child(div().w(px(300.)).h_full().child(self.dock.clone()))
    }
}

/// S3: an action runs only a `/command` the backend registered, through
/// the extension command path; any other is disabled and sends nothing.
#[cfg(unix)]
#[gpui::test]
fn a_panel_action_runs_only_a_registered_command(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let (host, cx) = cx.add_window_view(|window, cx| {
        let session = cx.new(|cx| {
            let mut view = SessionView::new(std::env::temp_dir(), None, window, cx, false);
            view.backend.started = true;
            view.usage.context_test_ready = true;
            view.usage.context_stats_received = true;
            view.take_commands(&json!({"commands": [
                {"name": "runeguard", "description": "Locks", "source": "extension"}]}));
            view
        });
        PanelHost {
            session,
            dock: cx.new(|_| ExtensionPanelDock::new("runeguard".into())),
        }
    });
    let (view, dock) = host.read_with(cx, |host, _| (host.session.clone(), host.dock.clone()));
    let backend = super::Backend::start(&view, cx);
    let actions = json!([
        {"label": "Cerrar", "command": "/runeguard close hml"},
        {"label": "Otro", "command": "/other go"},
        {"label": "Prompt", "command": "runeguard open"},
    ]);
    set_widget(
        &view,
        cx,
        "gentle-shell.panel:runeguard",
        Some(panel("runeguard", actions)),
    );
    let ready = view.read_with(cx, |view, _| {
        ["/runeguard close hml", "/other go", "runeguard open"]
            .map(|command| view.panel_command_ready(command))
    });
    assert_eq!(ready, [true, false, false]);
    dock.update(cx, |dock, cx| dock.follow(view.clone(), "runeguard", cx));
    assert!(drawn(cx, "extension-panel-dock"));
    for action in [
        "extension-panel-action-0-0-2",
        "extension-panel-action-0-0-1",
        "extension-panel-action-0-0-0",
    ] {
        let at = cx
            .debug_bounds(action)
            .unwrap_or_else(|| panic!("{action} drawn"))
            .center();
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
    }
    backend.settle(&view, cx, |read| read.iter().any(|t| t == "prompt"));
    let prompts: Vec<String> = std::fs::read_to_string(&backend.log)
        .unwrap()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|command| command["type"] == "prompt")
        .map(|command| command["message"].as_str().unwrap_or_default().into())
        .collect();
    assert_eq!(prompts, ["/runeguard close hml"]);
    backend.stop(&view, cx);
}
