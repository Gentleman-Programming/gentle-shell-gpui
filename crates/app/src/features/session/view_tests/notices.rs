//! The conversation's notice cards (errors, retries, warnings): their text
//! selects with the pointer and copies as it was written.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::{
    AppContext as _, Bounds, Entity, Modifiers, MouseButton, Pixels, Point, TestAppContext,
    VisualTestContext, base::TextSelection, point, px,
};
use serde_json::json;

use super::super::SessionEvent;
use super::{Selectable, SessionView, click};

/// Everything Markdown or HTML would read as markup, a blank line, a tab,
/// leading and doubled spaces, a CRLF and a line long enough to wrap.
const RAW: &str = "502 {\"error\":{\"code\":\"upstream_unavailable\",\"message\":\"The upstream \
    provider did not answer in time, and every one of its replicas reported the same state while \
    the request was being retried\",\"param\":null}}\n\n# not a heading\n  - *star* _under_ \
    **bold** `tick` ~~gone~~\n<b>tag</b> &amp; <br> <placeholder>\n\tC:\\dev\\_new\\*file*.rs  two  \
    spaces\r\nhttps://example.com/a_b?x=1&y=2 [link](to)\n```\n1. end";

fn selectable_tab(cx: &mut TestAppContext) -> (Entity<SessionView>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let mut session = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| {
            let mut view = SessionView::new(std::env::temp_dir(), None, window, cx, false);
            view.backend.started = true;
            view
        });
        session = Some(view.clone());
        let selectable = cx.new(|_| Selectable(view));
        gpui_kit::base::Root::new(selectable, window, cx)
    });
    (session.unwrap(), cx)
}

/// Feed the transcript `events`, as the agent's process sends them.
fn apply(view: &Entity<SessionView>, cx: &mut VisualTestContext, events: &[serde_json::Value]) {
    view.update(cx, |view, cx| {
        for event in events {
            view.transcript.apply(event);
        }
        view.sync_view(cx);
        cx.notify();
    });
    cx.run_until_parked();
}

/// Where the transcript draws item `ix` (row 0 is the list's own header).
fn row(view: &Entity<SessionView>, cx: &mut VisualTestContext, ix: usize) -> Bounds<Pixels> {
    view.read_with(cx, |view, _| {
        view.list.state().bounds_for_item(ix + 1).unwrap()
    })
}

fn drag(cx: &mut VisualTestContext, from: Point<Pixels>, to: Point<Pixels>) -> String {
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    cx.update(|window, cx| {
        let _ = window.draw(cx);
        TextSelection::selected_text(window, cx)
    })
}

/// Drag over all of the card that row `ix` ends with, from the end of its
/// text to above its start, and copy with the keyboard. The press looks for
/// the text's right edge from the row's.
fn copy_card(view: &Entity<SessionView>, cx: &mut VisualTestContext, ix: usize) -> String {
    let row = row(view, cx, ix);
    let mut x = row.right() - px(1.);
    while x > row.left() {
        let from = point(x, row.bottom() - px(14.));
        if !drag(cx, from, row.origin).is_empty() {
            break;
        }
        x -= px(4.);
    }
    copy(cx)
}

fn copy(cx: &mut VisualTestContext) -> String {
    cx.update(|_, cx| {
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("nothing copied".into()))
    });
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-c"
    } else {
        "ctrl-c"
    });
    cx.run_until_parked();
    cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
        .unwrap()
}

#[gpui::test]
fn retry_notice_copies_as_written(cx: &mut TestAppContext) {
    let (view, cx) = selectable_tab(cx);
    apply(
        &view,
        cx,
        &[
            json!({"type": "auto_retry_start", "attempt": 1, "maxAttempts": 3,
            "errorMessage": RAW}),
        ],
    );
    assert_eq!(copy_card(&view, cx, 0), format!("Retrying (1/3): {RAW}"));
}

#[gpui::test]
fn error_notice_copies_as_written(cx: &mut TestAppContext) {
    let (view, cx) = selectable_tab(cx);
    apply(
        &view,
        cx,
        &[json!({"type": "auto_retry_end", "success": false, "finalError": RAW})],
    );
    assert_eq!(copy_card(&view, cx, 0), RAW);
}

#[gpui::test]
fn failed_answer_error_copies_as_written(cx: &mut TestAppContext) {
    let (view, cx) = selectable_tab(cx);
    apply(
        &view,
        cx,
        &[
            json!({"type": "message_start", "message": {"role": "assistant", "content": []}}),
            json!({"type": "message_end", "message": {"role": "assistant",
                "stopReason": "error", "errorMessage": RAW, "content": []}}),
        ],
    );
    assert_eq!(copy_card(&view, cx, 0), RAW);
}

/// An expired login's card copies the sentence it shows, not the refresh
/// error behind it, and its button still opens the providers screen, before
/// and right after the text is selected. On a failed answer and on a notice.
#[gpui::test]
fn expired_login_copies_as_shown_and_still_signs_in(cx: &mut TestAppContext) {
    let (view, cx) = selectable_tab(cx);
    let opened = Rc::new(Cell::new(0));
    let seen = opened.clone();
    let _events = cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &SessionEvent, _| {
            if matches!(event, SessionEvent::OpenProviders) {
                seen.set(seen.get() + 1);
            }
        })
    });
    let expired = "OAuth refresh failed for anthropic: body={\"error\": \"invalid_grant\"}; \
                   stack=Error\n    at postJson (a.js:1:1)";
    apply(
        &view,
        cx,
        &[
            json!({"type": "message_start", "message": {"role": "assistant", "content": []}}),
            json!({"type": "message_end", "message": {"role": "assistant",
                "stopReason": "error", "errorMessage": expired, "content": []}}),
            json!({"type": "compaction_end", "errorMessage": expired}),
        ],
    );
    for (card, button) in [
        ("expired-login-0", "expired-login-sign-in-0"),
        ("expired-login-1", "expired-login-sign-in-1"),
    ] {
        opened.set(0);
        click(cx, button);
        assert_eq!(opened.get(), 1, "{button}");

        // The card's first line, from the blank space between its text and
        // the button: a press on the button selects nothing.
        let card = cx.debug_bounds(card).unwrap();
        let from = point(
            cx.debug_bounds(button).unwrap().left() - px(16.),
            card.top() + px(18.),
        );
        let shown = "Your Anthropic login expired. Sign in again to continue.";
        assert_eq!(drag(cx, from, card.origin), shown);
        assert_eq!(copy(cx), shown);
        assert_eq!(opened.get(), 1, "selecting presses nothing");

        let selected = cx.update(TextSelection::selected_text);
        assert_eq!(selected, shown, "still selected when the button is pressed");
        click(cx, button);
        assert_eq!(opened.get(), 2, "{button} after a selection");
    }
}

/// A selection begun in an answer takes only the answers it crosses, whether
/// it passes over a notice or ends on one; a notice still copies on its own.
#[gpui::test]
fn a_notice_between_answers_keeps_their_selection(cx: &mut TestAppContext) {
    use gentle_core::transcript::{Block, Item, NoticeLevel};

    let (view, cx) = selectable_tab(cx);
    let answer = |text: &str| Item::Assistant {
        blocks: vec![Block::Text(text.into())],
        streaming: false,
        error: None,
    };
    view.update(cx, |view, cx| {
        view.transcript.items.extend([
            answer("first answer"),
            answer("second answer"),
            Item::Notice {
                level: NoticeLevel::Error,
                text: "a notice".into(),
            },
            answer("third answer"),
        ]);
        view.sync_view(cx);
        cx.notify();
    });
    cx.run_until_parked();
    let answer_at = |cx: &mut VisualTestContext, selector: &'static str| {
        let bounds = cx.debug_bounds(selector).unwrap();
        (
            point(bounds.left() + px(1.), bounds.top() + px(6.)),
            point(bounds.right() - px(1.), bounds.top() + px(6.)),
        )
    };
    let (second, _) = answer_at(cx, "answer-1-0");
    let (_, third) = answer_at(cx, "answer-3-0");
    let notice = row(&view, cx, 2);
    // On the notice's one line of text, past its end.
    let notice = point(notice.center().x, notice.bottom() - px(14.));

    drag(cx, second, notice);
    assert_eq!(copy(cx), "second answer");
    let across = drag(cx, second, third);
    let lines: Vec<_> = across.lines().filter(|line| !line.is_empty()).collect();
    assert_eq!(lines, ["second answer", "third answer"]);
    assert_eq!(copy_card(&view, cx, 2), "a notice");
}
