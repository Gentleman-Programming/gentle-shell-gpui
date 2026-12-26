//! The task Panel decides between its column, floating in the Reading
//! column's margin and the island from the room the pane has. That
//! decision must settle once the room is known (#681) and follow the room
//! when the pane around it changes, as the notifications panel narrows it
//! (#1383).

use std::time::Duration;

use gentle_core::chat_width::ChatWidth;
use gentle_core::todo_view::{self, PANEL_MIN_REST, PANEL_W, TodoStyle};
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext, px};

use super::super::SessionView;
use super::SizedSession;

/// A tab `width` px wide with one open task, its motion on: the Panel's
/// entrance plays as it does in the app.
fn sized_tab(
    cx: &mut TestAppContext,
    width: f32,
) -> (Entity<SizedSession>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(false);
    });
    let (root, cx) = cx.add_window_view(|window, cx| {
        let session = cx.new(|cx| {
            let mut view = SessionView::new(std::env::temp_dir(), None, window, cx, false);
            view.backend.started = true;
            view.apply_todo(
                vec![gentle_core::tools::TodoTask {
                    title: "A task".into(),
                    status: "pending".into(),
                    note: None,
                }],
                cx,
            );
            view
        });
        SizedSession { session, width }
    });
    cx.update(|_, cx| super::super::chat_width::set_test_width(ChatWidth::Reading, cx));
    (root, cx)
}

/// Deliver display frames 100 ms apart until nothing asks for another; a
/// layout that keeps redrawing itself fails.
fn settle(cx: &mut VisualTestContext) {
    for _ in 0..12 {
        cx.executor().advance_clock(Duration::from_millis(100));
        let asked = cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
        if asked == 0 {
            return;
        }
    }
    panic!("the tab kept asking for frames: its layout never settled");
}

/// The tab, settled at `width`, shows the Panel the way that width calls
/// for, inside the tab.
fn assert_panel_fits(cx: &mut VisualTestContext, width: f32) {
    let pane = cx
        .debug_bounds(super::super::view::DROP_TARGET)
        .expect("the conversation");
    let panel = cx.debug_bounds("todo-panel");
    if width - PANEL_W < PANEL_MIN_REST {
        assert_eq!(panel, None, "at {width} the list is the island");
        assert_eq!(pane.size.width, px(width), "no column at {width}");
        return;
    }
    let panel = panel.unwrap_or_else(|| panic!("at {width} the Panel shows"));
    assert!(
        panel.left() >= px(0.) && panel.right() <= px(width),
        "at {width} the Panel stays inside the tab: {panel:?}"
    );
    if todo_view::panel_floats(width, ChatWidth::Reading) {
        assert!(
            panel.right() <= pane.right() && panel.left() < pane.right(),
            "at {width} the Panel floats over the conversation: {panel:?} {pane:?}"
        );
    } else {
        assert!(
            panel.left() >= pane.right(),
            "at {width} the Panel is a column beside the conversation: {panel:?} {pane:?}"
        );
        assert!(
            pane.size.width >= px(PANEL_MIN_REST),
            "the column leaves the conversation its room: {pane:?}"
        );
    }
}

/// #681: switching from the line to the Panel where the column just fits
/// beside the conversation settles on the column: its entrance must not
/// change the room it takes and flip the list back to the island.
#[gpui::test]
fn switching_to_the_panel_settles(cx: &mut TestAppContext) {
    let width = PANEL_MIN_REST + PANEL_W + 8.;
    let (_root, cx) = sized_tab(cx, width);
    cx.update(|_, cx| super::super::todo_style::set_test_style(TodoStyle::Line, cx));
    settle(cx);
    cx.update(|_, cx| super::super::todo_style::set_test_style(TodoStyle::Panel, cx));
    settle(cx);
    assert_panel_fits(cx, width);
}

/// #1383: when the pane around the tab narrows or widens, the Panel follows
/// the room the tab has now, not the room it had: no column left where it
/// no longer fits, none drawn past the tab's edge.
#[gpui::test]
fn the_panel_follows_the_room_the_pane_has(cx: &mut TestAppContext) {
    let (root, cx) = sized_tab(cx, 1000.);
    cx.update(|_, cx| super::super::todo_style::set_test_style(TodoStyle::Panel, cx));
    settle(cx);
    assert_panel_fits(cx, 1000.);
    for width in [600., 1000., 250., 1800., 1000.] {
        root.update(cx, |root, cx| {
            root.width = width;
            cx.notify();
        });
        cx.run_until_parked();
        settle(cx);
        assert_panel_fits(cx, width);
    }
}

/// The line style is untouched by the Panel's room: no column, the
/// conversation keeps the tab's width, and nothing keeps redrawing.
#[gpui::test]
fn the_line_style_keeps_the_whole_pane(cx: &mut TestAppContext) {
    let (root, cx) = sized_tab(cx, 780.);
    cx.update(|_, cx| super::super::todo_style::set_test_style(TodoStyle::Line, cx));
    for width in [780., 1000., 600.] {
        root.update(cx, |root, cx| {
            root.width = width;
            cx.notify();
        });
        cx.run_until_parked();
        settle(cx);
        assert_eq!(cx.debug_bounds("todo-panel"), None);
        let pane = cx
            .debug_bounds(super::super::view::DROP_TARGET)
            .expect("the conversation");
        assert_eq!(pane.size.width, px(width));
    }
}
