//! The pinned panel's width: dragged by its left edge, one for the app,
//! kept in `settings.json` (`genuiPinnedWidth`).

use std::path::PathBuf;

use gentle_core::chat_width::ChatWidth;
use gentle_core::todo_view::{PANEL_W, TodoStyle};
use gentle_core::transcript::{Block, Item, ToolStatus};
use gpui_kit::base::TextSelection;
use gpui_kit::component::h_flex;
use gpui_kit::{
    AppContext as _, Bounds, Context, Entity, IntoElement, Modifiers, MouseButton,
    ParentElement as _, Pixels, Render, Styled as _, TestAppContext, VisualTestContext, Window,
    point, px,
};
use serde_json::{Value, json};

use super::super::SessionView;
use super::SizedSession;
use crate::features::genui::StoreDir;

const HANDLE: &str = "genui-pinned-resize";

/// A data folder with `settings` as its `settings.json`.
pub(super) fn data_dir(name: &str, settings: Option<&str>) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gs-pinned-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    if let Some(text) = settings {
        std::fs::write(dir.join("settings.json"), text).unwrap();
    }
    dir
}

/// The settings file as JSON; `None` when there is no file.
pub(super) fn settings(dir: &std::path::Path) -> Option<Value> {
    let text = std::fs::read_to_string(dir.join("settings.json")).ok()?;
    Some(serde_json::from_str(&text).unwrap())
}

/// A session with an answer and a checklist pinned beside it.
fn session(window: &mut Window, cx: &mut gpui_kit::App) -> Entity<SessionView> {
    cx.new(|cx| {
        let mut view = SessionView::new(std::env::temp_dir(), None, window, cx, false);
        view.backend.started = true;
        view.transcript.items = vec![
            Item::Assistant {
                blocks: vec![Block::Text("words of an answer ".repeat(200))],
                streaming: false,
                error: None,
            },
            Item::Tool {
                call_id: "call-plan".into(),
                name: gentle_core::genui::TOOL.into(),
                args: json!({"action": "show", "id": "plan", "kind": "checklist"}),
                status: ToolStatus::Done,
                output: String::new(),
                images: Vec::new(),
                details: json!({"id": "plan", "version": 1, "kind": "checklist",
                    "title": "Plan", "spec": {"items": ["One"]}}),
                duration_ms: None,
            },
        ];
        view.transcript.touch_all();
        view.sync_view(cx);
        view.genui.pin("plan", true, None, cx);
        view
    })
}

/// The app started on `dir`, that session in a pane `width` px wide.
pub(super) fn start<'a>(
    cx: &'a mut TestAppContext,
    dir: &std::path::Path,
    width: f32,
) -> (Entity<SizedSession>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
        cx.set_global(StoreDir(dir.to_path_buf()));
    });
    let (root, cx) = cx.add_window_view(|window, cx| SizedSession {
        session: session(window, cx),
        width,
    });
    cx.simulate_resize(gpui_kit::size(px(2600.), px(900.)));
    settle(cx);
    (root, cx)
}

/// Deliver frames until the layout asks for no more.
pub(super) fn settle(cx: &mut VisualTestContext) {
    for _ in 0..12 {
        cx.run_until_parked();
        if cx.update(|window, cx| window.simulate_next_frame(cx)) == 0 {
            return;
        }
    }
    panic!("the session kept asking for frames");
}

pub(super) fn bounds(cx: &mut VisualTestContext, selector: &'static str) -> Bounds<Pixels> {
    settle(cx);
    cx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("nothing drawn as {selector}"))
}

fn panel(cx: &mut VisualTestContext) -> f32 {
    bounds(cx, "genui-pinned").size.width.as_f32().round()
}

pub(super) fn resize(root: &Entity<SizedSession>, cx: &mut VisualTestContext, width: f32) {
    root.update(cx, |root, cx| {
        root.width = width;
        cx.notify();
    });
    settle(cx);
}

/// Take the divider `by` px to the right, without letting go.
fn drag(cx: &mut VisualTestContext, by: f32) -> gpui_kit::Point<Pixels> {
    let start = bounds(cx, HANDLE).center();
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    let mut at = start;
    for step in 1..=5 {
        at = point(start.x + px(by * step as f32 / 5.), start.y);
        cx.simulate_mouse_move(at, Some(MouseButton::Left), Modifiers::none());
        settle(cx);
    }
    at
}

fn release(cx: &mut VisualTestContext, at: gpui_kit::Point<Pixels>) {
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    settle(cx);
}

fn double_click(cx: &mut VisualTestContext) {
    let at = bounds(cx, HANDLE).center();
    for click_count in 1..=2 {
        cx.simulate_event(gpui_kit::MouseDownEvent {
            button: MouseButton::Left,
            position: at,
            click_count,
            ..Default::default()
        });
        cx.simulate_event(gpui_kit::MouseUpEvent {
            button: MouseButton::Left,
            position: at,
            click_count,
            ..Default::default()
        });
    }
    settle(cx);
}

/// With no value: 40 % of the session, 300 to 560 px at 100 %.
#[gpui::test]
fn with_no_value_the_panel_is_a_share_of_the_session(cx: &mut TestAppContext) {
    let dir = data_dir("default", None);
    let (root, cx) = start(cx, &dir, 1000.);
    for scale in [0.8, 1., 1.5] {
        cx.update(|window, _| window.set_rem_size(px(16. * scale)));
        for width in [500., 1000., 1200., 2400.] {
            // Under both minimums it folds (`pinned_fold.rs`).
            if width < 620. * scale {
                continue;
            }
            resize(&root, cx, width);
            let expected = (width * 0.4).clamp(300. * scale, 560. * scale).round();
            assert_eq!(panel(cx), expected, "{width} at {scale}");
        }
    }
    assert_eq!(settings(&dir), None, "drawing writes nothing");
    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
fn dragging_resizes_live_and_writes_once_when_it_ends(cx: &mut TestAppContext) {
    let dir = data_dir("drag", Some(r#"{"theme": "Nord"}"#));
    let (root, cx) = start(cx, &dir, 1400.);
    assert_eq!(panel(cx), 560.);
    let at = drag(cx, -200.);
    assert_eq!(panel(cx), 760., "live, past the default's widest");
    assert_eq!(settings(&dir), Some(json!({"theme": "Nord"})), "not yet");
    release(cx, at);
    assert_eq!(panel(cx), 760.);
    let kept = json!({"theme": "Nord", "genuiPinnedWidth": 760});
    assert_eq!(settings(&dir), Some(kept));

    // Nothing writes it again: not a redraw, not a pane too small for it.
    std::fs::remove_file(dir.join("settings.json")).unwrap();
    resize(&root, cx, 900.);
    assert_eq!(panel(cx), 580., "the conversation keeps 320");
    resize(&root, cx, 500.);
    assert_eq!(cx.debug_bounds("genui-pinned"), None, "folded");
    resize(&root, cx, 1400.);
    assert_eq!(panel(cx), 760., "the chosen width is back");
    assert_eq!(settings(&dir), None);
    let _ = std::fs::remove_dir_all(dir);
}

/// The drag ends where the pointer is let go, past the session's edges too.
#[gpui::test]
fn a_drag_let_go_outside_the_session_ends_and_is_kept(cx: &mut TestAppContext) {
    let dir = data_dir("outside", None);
    let (_root, cx) = start(cx, &dir, 1400.);
    let at = drag(cx, 900.);
    assert!(at.x > px(1400.));
    release(cx, at);
    assert_eq!(panel(cx), 300.);
    assert_eq!(settings(&dir), Some(json!({"genuiPinnedWidth": 300})));
    // Over: the pointer moves on and the panel stays.
    cx.simulate_mouse_move(point(px(700.), at.y), None, Modifiers::none());
    assert_eq!(panel(cx), 300.);
    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
fn a_double_click_returns_to_the_default_and_removes_the_value(cx: &mut TestAppContext) {
    let dir = data_dir(
        "reset",
        Some(r#"{"theme": "Nord", "genuiPinnedWidth": 760}"#),
    );
    let (_root, cx) = start(cx, &dir, 1400.);
    assert_eq!(panel(cx), 760.);
    double_click(cx);
    assert_eq!(panel(cx), 560.);
    assert_eq!(settings(&dir), Some(json!({"theme": "Nord"})));

    // With nothing chosen there is nothing to write.
    std::fs::remove_file(dir.join("settings.json")).unwrap();
    double_click(cx);
    assert_eq!(settings(&dir), None);
    let _ = std::fs::remove_dir_all(dir);
}

/// One width for the app: another session wears it, and so does the next
/// start (`later`, an app of its own).
#[gpui::test]
fn the_width_is_the_apps(cx: &mut TestAppContext, later: &mut TestAppContext) {
    let dir = data_dir("app", None);
    {
        let (root, cx) = start(cx, &dir, 1400.);
        let other = cx.update(session);
        let at = drag(cx, -140.);
        release(cx, at);
        root.update(cx, |root, cx| {
            root.session = other;
            cx.notify();
        });
        assert_eq!(panel(cx), 700.);
    }
    let (_root, later) = start(later, &dir, 1400.);
    assert_eq!(panel(later), 700.);
    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
fn a_value_that_is_no_width_is_no_value(cx: &mut TestAppContext) {
    let dir = data_dir(
        "invalid",
        Some(r#"{"theme": "Nord", "genuiPinnedWidth": -760}"#),
    );
    let (_root, cx) = start(cx, &dir, 1400.);
    assert_eq!(panel(cx), 560.);
    let at = drag(cx, 60.);
    release(cx, at);
    assert_eq!(
        settings(&dir),
        Some(json!({"theme": "Nord", "genuiPinnedWidth": 500}))
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// Two sessions side by side: the divider dragged sets the width, and the
/// other panel, whose edge is elsewhere, wears it instead of answering too.
#[gpui::test]
fn only_the_dragged_divider_answers_in_a_split(cx: &mut TestAppContext) {
    struct Split([Entity<SizedSession>; 2]);
    impl Render for Split {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            h_flex().size_full().children(self.0.clone())
        }
    }
    let dir = data_dir("split", None);
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
        cx.set_global(StoreDir(dir.clone()));
    });
    let (_root, cx) = cx.add_window_view(|window, cx| {
        Split([1200., 1300.].map(|width| {
            let session = session(window, cx);
            cx.new(|_| SizedSession { session, width })
        }))
    });
    cx.simulate_resize(gpui_kit::size(px(2600.), px(900.)));
    settle(cx);
    // The left session's panel starts at 1200 - 480; only the right one's
    // bounds are known by name.
    for x in [724., 700., 650., 600.] {
        let at = point(px(x), px(400.));
        if x == 724. {
            cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        } else {
            cx.simulate_mouse_move(at, Some(MouseButton::Left), Modifiers::none());
        }
        settle(cx);
    }
    release(cx, point(px(600.), px(400.)));
    assert_eq!(settings(&dir), Some(json!({"genuiPinnedWidth": 604})));
    assert_eq!(panel(cx), 604., "the right session's panel");
    let _ = std::fs::remove_dir_all(dir);
}

/// The divider's drag is only that: over the conversation it selects no
/// text and raises no drop veil.
#[gpui::test]
fn dragging_the_divider_selects_no_text(cx: &mut TestAppContext) {
    let dir = data_dir("select", None);
    let (_root, cx) = start(cx, &dir, 1400.);
    let at = drag(cx, -700.);
    assert_eq!(cx.debug_bounds(super::super::view::DROP_VEIL), None);
    release(cx, at);
    let selected = cx.update(TextSelection::selected_text);
    assert_eq!(selected.trim(), "");
    let _ = std::fs::remove_dir_all(dir);
}

/// The task list's column goes when the panel leaves it no room, a frame
/// later: until then the panel leaves the conversation its own.
#[gpui::test]
fn beside_the_task_column_the_conversation_keeps_its_room_from_the_first_frame(
    cx: &mut TestAppContext,
) {
    let dir = data_dir("tasks", Some(r#"{"genuiPinnedWidth": 900}"#));
    let (root, cx) = start(cx, &dir, 1400.);
    let view = root.read_with(cx, |root, _| root.session.clone());
    cx.update(|_, cx| {
        super::super::todo_style::set_test_style(TodoStyle::Panel, cx);
        super::super::chat_width::set_test_width(ChatWidth::Full, cx);
    });
    view.update(cx, |view, cx| {
        view.genui.pin("plan", false, None, cx);
        view.apply_todo(
            vec![gentle_core::tools::TodoTask {
                title: "A task".into(),
                status: "pending".into(),
                note: None,
            }],
            cx,
        );
        cx.notify();
    });
    let conversation = |cx: &mut VisualTestContext| {
        cx.debug_bounds(super::super::view::DROP_TARGET)
            .expect("the conversation")
            .size
            .width
    };
    settle(cx);
    assert_eq!(conversation(cx), px(1400. - PANEL_W), "the column shows");

    view.update(cx, |view, cx| {
        view.genui.pin("plan", true, None, cx);
        cx.notify();
    });
    cx.run_until_parked();
    let first = conversation(cx);
    assert!(first >= px(320.), "squeezed to {first:?} for a frame");
    settle(cx);
    assert!(conversation(cx) >= px(320.));
    assert_eq!(panel(cx), 900., "the column gone, the chosen width fits");
    let _ = std::fs::remove_dir_all(dir);
}
