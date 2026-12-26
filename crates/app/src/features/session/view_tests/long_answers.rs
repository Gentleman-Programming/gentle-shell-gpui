//! Answers too long for one row of the conversation: cut into several, only
//! the ones near the screen are laid out, and it still reads as one answer.

use std::time::{Duration, Instant};

use gentle_core::transcript::{Block, Item};
use gpui_kit::{
    Entity, ListOffset, Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext,
    point, px,
};
use serde_json::json;

use super::{SessionView, click, drawn, rooted_tab, tab};

fn answer(blocks: Vec<Block>) -> Item {
    Item::Assistant {
        blocks,
        streaming: false,
        error: None,
    }
}

fn paragraphs(count: usize) -> String {
    (0..count)
        .map(|i| format!("Paragraph {i} says something of an ordinary length for prose.\n\n"))
        .collect()
}

fn show(view: &Entity<SessionView>, items: Vec<Item>, cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| {
        view.transcript.items.extend(items);
        view.transcript.touch_all();
        view.sync_view(cx);
        cx.notify();
    });
    cx.run_until_parked();
}

fn scroll_to(view: &Entity<SessionView>, row: usize, offset: f32, cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| {
        view.list.state().scroll_to(ListOffset {
            item_ix: row,
            offset_in_item: px(offset),
        });
        cx.notify();
    });
    cx.run_until_parked();
}

#[gpui::test]
fn only_the_slices_near_the_screen_are_made(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    let huge = "Now.\n\nGo.\n\nEmit.\n\n".repeat(3600);
    show(&view, vec![answer(vec![Block::Text(huge)])], cx);
    view.read_with(cx, |view, _| {
        let rows = view.list.item_row(1) - view.list.item_row(0);
        assert!(rows > 50, "{rows} rows");
        assert!(view.markdown.is_empty(), "its whole text has no state");
        let made = view.slices.len();
        assert!((1..rows / 4).contains(&made), "{made} of {rows}");
    });
}

#[gpui::test]
fn an_ordinary_answer_keeps_its_one_row(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    show(&view, vec![answer(vec![Block::Text(paragraphs(40))])], cx);
    view.read_with(cx, |view, _| {
        assert_eq!(view.list.item_row(1), 2);
        assert_eq!((view.markdown.len(), view.slices.len()), (1, 0));
    });
    assert!(drawn(cx, "answer-0-0"));
}

/// The text shows once the answer ends: until then it is one row, and the
/// state made for its whole text goes when it splits.
#[gpui::test]
fn an_answer_splits_when_it_ends(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    let streaming = Item::Assistant {
        blocks: vec![Block::Text(paragraphs(1000))],
        streaming: true,
        error: None,
    };
    show(&view, vec![streaming], cx);
    assert_eq!(view.read_with(cx, |view, _| view.list.item_row(1)), 2);
    view.update(cx, |view, cx| {
        let Item::Assistant { streaming, .. } = &mut view.transcript.items[0] else {
            unreachable!()
        };
        *streaming = false;
        view.transcript.touch_all();
        cx.notify();
    });
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(view.list.item_row(1) > 5);
        assert!(view.markdown.is_empty() && !view.slices.is_empty());
        assert!(view.list.at_bottom(), "the end stays in view");
    });
}

/// Blocks around a cut text keep their order: each is drawn once, the ones
/// before it above its first slice and the ones after it under its last.
#[gpui::test]
fn every_block_is_drawn_once_and_in_order(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    let blocks = vec![
        Block::Thinking("before".into()),
        Block::Text("a short opening".into()),
        Block::Text(paragraphs(1000)),
        Block::Thinking("between".into()),
        Block::Text(paragraphs(1000)),
        Block::Text("a short closing".into()),
    ];
    show(&view, vec![answer(blocks)], cx);
    let covered = view.read_with(cx, |view, _| {
        let mut covered = Vec::new();
        for part in view.list.parts(0) {
            for block in part.blocks.clone() {
                if block != part.block || part.slice.range.start == 0 {
                    covered.push(block);
                }
            }
        }
        covered
    });
    assert_eq!(covered, [0, 1, 2, 3, 4, 5]);

    scroll_to(&view, 1, 0., cx);
    let top = |cx: &mut VisualTestContext, name| cx.debug_bounds(name).expect(name).top();
    assert!(top(cx, "answer-0-1") < top(cx, "answer-0-2"));
    view.read_with(cx, |view, _| view.list.scroll_to_end());
    view.update(cx, |_, cx| cx.notify());
    assert!(drawn(cx, "answer-0-5"));
}

/// A code card in a cut answer folds and unfolds, under the same key it has
/// in an answer drawn whole.
#[gpui::test]
fn a_code_card_in_a_cut_answer_unfolds(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    let prose = paragraphs(1000);
    let code: String = (0..40).map(|i| format!("let x{i} = {i};\n")).collect();
    let text = format!("{prose}```rust\n{code}```\n");
    let at = prose.len();
    show(&view, vec![answer(vec![Block::Text(text)])], cx);
    let expand: &'static str = format!("answer-code-expand-0-0-{at}").leak();
    let collapse: &'static str = format!("answer-code-collapse-0-0-{at}").leak();
    assert!(drawn(cx, expand));
    click(cx, expand);
    assert!(view.read_with(cx, |view, _| view.expanded_code.contains(&(0, 0, at))));
    view.read_with(cx, |view, _| view.list.scroll_to_end());
    view.update(cx, |_, cx| cx.notify());
    assert!(drawn(cx, collapse));
}

/// A selection dragged from one slice into the next copies both.
#[gpui::test]
fn text_is_selected_across_a_cut(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let (view, cx) = rooted_tab(cx);
    show(&view, vec![answer(vec![Block::Text(paragraphs(1000))])], cx);
    let cut = view.read_with(cx, |view, _| view.list.parts(0)[1].slice.range.start);
    let (above, below) = (
        paragraphs(1000)[..cut]
            .trim_end()
            .lines()
            .last()
            .unwrap()
            .to_string(),
        paragraphs(1000)[cut..].lines().next().unwrap().to_string(),
    );
    // The first slice's end and the second one's start, both on screen.
    scroll_to(&view, 2, 0., cx);
    view.update(cx, |view, cx| {
        view.list.state().scroll_by(px(-120.));
        cx.notify();
    });
    cx.run_until_parked();
    let first = cx.debug_bounds("answer-0-0").expect("the first slice");
    let name: &'static str = format!("answer-0-0-{cut}").leak();
    let second = cx.debug_bounds(name).expect("the second slice");
    let start = point(first.left() + px(1.), first.bottom() - px(8.));
    let end = point(second.right() - px(1.), second.top() + px(8.));
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::none());
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    let selected = cx.update(gpui_kit::base::TextSelection::selected_text);
    assert!(selected.contains(&above), "{above:?} in {selected:?}");
    assert!(selected.contains(&below), "{below:?} in {selected:?}");
}

/// The rail and its jump find your message after an answer in many rows.
#[gpui::test]
fn the_rail_finds_a_message_after_a_cut_answer(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    let user = |text: &str| Item::User {
        text: text.into(),
        images: Vec::new(),
    };
    let items = vec![
        user("first"),
        answer(vec![Block::Text(paragraphs(1000))]),
        user("second"),
        answer(vec![Block::Text(paragraphs(200))]),
    ];
    show(&view, items, cx);
    let row = view.read_with(cx, |view, _| view.list.item_row(2));
    assert!(row > 8);
    scroll_to(&view, row, 0., cx);
    assert!(drawn(cx, "user-text-2"));
    view.update(cx, |view, _| {
        let tops = view.list.estimate().0.tops.clone();
        let (answer, second) = (tops[view.list.item_row(1)], tops[row]);
        // The message sits under the whole answer, not one row into it.
        assert!(second - answer > 5000., "{answer} {second}");
    });
}

/// A page of history above keeps the slice being read where it was.
#[gpui::test]
fn a_history_page_keeps_the_place_inside_a_cut_answer(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    let long = paragraphs(1000);
    let messages: Vec<_> = (0..60)
        .map(|n| match n {
            // One in the page that comes, and the one being read.
            5 | 30 => json!({"role": "assistant", "content": [{"type": "text", "text": long}]}),
            _ => json!({"role": "user", "content": format!("message {n}")}),
        })
        .collect();
    let state = view.update(cx, |view, cx| {
        view.transcript.load_messages(&messages[20..]);
        view.sync_view(cx);
        view.list.state()
    });
    let row = view.read_with(cx, |view, _| view.list.item_row(10)) + 3;
    scroll_to(&view, row, 40., cx);
    assert_eq!(state.logical_scroll_top().item_ix, row);
    view.update(cx, |view, cx| {
        view.history_capture_anchor();
        view.transcript.load_messages(&messages);
        view.history_restore_anchor(20, cx);
    });
    cx.run_until_parked();
    let top = state.logical_scroll_top();
    let place = view.read_with(cx, |view, _| view.list.item_at(top.item_ix));
    assert_eq!((place, top.offset_in_item), ((30, 3), px(40.)));
}

/// The answer being read can come back in fewer rows than it had: its last
/// one takes the place, never the message after it.
#[gpui::test]
fn the_place_stays_in_an_answer_that_lost_rows(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    let messages = |paragraph_count| -> Vec<_> {
        (0..40)
            .map(|n| match n {
                10 => json!({"role": "assistant", "content": [
                    {"type": "text", "text": paragraphs(paragraph_count)}
                ]}),
                _ => json!({"role": "user", "content": format!("message {n}")}),
            })
            .collect()
    };
    view.update(cx, |view, cx| {
        view.transcript.load_messages(&messages(1000));
        view.sync_view(cx);
    });
    let row = view.read_with(cx, |view, _| view.list.item_row(10)) + 5;
    scroll_to(&view, row, 0., cx);
    view.update(cx, |view, cx| {
        view.history_capture_anchor();
        view.transcript.load_messages(&messages(1));
        view.history_restore_anchor(0, cx);
        let top = view.list.state().logical_scroll_top().item_ix;
        assert_eq!(view.list.item_at(top), (10, 0));
    });
}

/// Presses at `from`, moves to `to`, and lets go there.
fn select(from: Point<Pixels>, to: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
}

fn selected(cx: &mut VisualTestContext) -> String {
    cx.update(gpui_kit::base::TextSelection::selected_text)
}

/// Reading on in the answer keeps what is selected in it, above or below,
/// in its text and in its code cards.
#[gpui::test]
fn a_selection_in_a_cut_answer_outlives_scrolling(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let (view, cx) = rooted_tab(cx);
    let text = format!("Intro line.\n\n```sh\nls -la\n```\n\n{}", paragraphs(1000));
    show(&view, vec![answer(vec![Block::Text(text)])], cx);
    let last = view.read_with(cx, |view, _| view.list.parts(0).len());
    for home in [1, 4] {
        scroll_to(&view, home, 0., cx);
        let start = view.read_with(cx, |view, _| view.list.parts(0)[home - 1].slice.range.start);
        let name: &'static str = match start {
            0 => "answer-0-0",
            _ => format!("answer-0-0-{start}").leak(),
        };
        let text = cx.debug_bounds(name).expect("on screen");
        let from = point(text.left() + px(1.), text.top() + px(8.));
        select(from, point(text.right() - px(60.), from.y + px(170.)), cx);
        let before = selected(cx);
        assert!(before.lines().count() > 2, "row {home}: {before:?}");
        for row in [2, 5, last, 3, 1, home] {
            scroll_to(&view, row, 0., cx);
            assert_eq!(selected(cx), before, "from row {home}, at row {row}");
        }
    }
}

/// A selection extended far away copies everything between its ends, also
/// the slices that never were on screen.
#[gpui::test]
fn a_selection_over_many_slices_copies_all_of_them(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let (view, cx) = rooted_tab(cx);
    show(&view, vec![answer(vec![Block::Text(paragraphs(1000))])], cx);
    scroll_to(&view, 1, 0., cx);
    let first = cx.debug_bounds("answer-0-0").expect("the first slice");
    let from = point(first.left() + px(1.), first.top() + px(8.));
    select(from, point(from.x + px(200.), from.y + px(40.)), cx);
    view.read_with(cx, |view, _| view.list.scroll_to_end());
    view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    let end = point(first.right() - px(1.), first.top() + px(8.));
    let shift = Modifiers::shift();
    cx.simulate_mouse_down(end, MouseButton::Left, shift);
    cx.simulate_mouse_up(end, MouseButton::Left, shift);
    cx.run_until_parked();
    view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    let text = selected(cx);
    let numbers: Vec<usize> = text
        .lines()
        .filter_map(|line| {
            line.strip_prefix("Paragraph ")?
                .split(' ')
                .next()?
                .parse()
                .ok()
        })
        .collect();
    assert!(numbers.len() > 900, "{} paragraphs", numbers.len());
    assert!(numbers.iter().enumerate().all(|(ix, n)| ix == *n), "a hole");
}

/// Only the rows a selection was made over stay: scrolling on with it adds
/// none, and without it none is left.
#[gpui::test]
fn rows_stay_drawn_only_for_a_selection(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let (view, cx) = rooted_tab(cx);
    show(&view, vec![answer(vec![Block::Text(paragraphs(1000))])], cx);
    scroll_to(&view, 1, 0., cx);
    let first = cx.debug_bounds("answer-0-0").expect("the first slice");
    let from = point(first.left() + px(1.), first.top() + px(8.));
    select(from, point(from.x + px(200.), from.y + px(40.)), cx);
    let kept = |view: &Entity<SessionView>, cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| view.list.kept_rows())
    };
    let rows = kept(&view, cx).expect("the selected rows");
    assert!(rows.len() <= 2, "{rows:?}");
    for row in 2..10 {
        scroll_to(&view, row, 0., cx);
        assert_eq!(kept(&view, cx), Some(rows.clone()));
    }
    cx.update(gpui_kit::base::TextSelection::clear);
    view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert_eq!(kept(&view, cx), None);
}

/// The line beside an answer that just ended runs along all its rows.
#[gpui::test]
fn the_line_of_an_ended_answer_spans_its_rows(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    show(&view, vec![answer(vec![Block::Text(paragraphs(1000))])], cx);
    let last = view.read_with(cx, |view, _| view.list.parts(0).len());
    assert!(!drawn(cx, "petal-line"), "nothing to fade");
    // Ended "later": it stays at its first frame.
    let ended = Instant::now() + Duration::from_secs(3600);
    view.update(cx, |view, _| view.live.answer_done.insert(0, ended));
    for row in [1, last / 2, last] {
        scroll_to(&view, row, 0., cx);
        assert!(drawn(cx, "petal-line"), "row {row}");
    }
}

/// Scrolling with the button down holds on to the rows of the press, not to
/// all that go by; once the mouse moves, the selection has everything from
/// there on.
#[gpui::test]
fn a_press_alone_keeps_only_its_rows(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let (view, cx) = rooted_tab(cx);
    show(&view, vec![answer(vec![Block::Text(paragraphs(1000))])], cx);
    scroll_to(&view, 1, 0., cx);
    let first = cx.debug_bounds("answer-0-0").expect("the first slice");
    let from = point(first.left() + px(1.), first.top() + px(8.));
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    for row in 2..8 {
        scroll_to(&view, row, 0., cx);
    }
    let kept = view.read_with(cx, |view, _| view.list.kept_rows());
    let kept = kept.expect("the rows of the press");
    assert!(kept.start == 1 && kept.len() <= 2, "{kept:?}");

    let to = point(first.right() - px(1.), from.y + px(120.));
    cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    let numbers = |text: String| -> Vec<usize> {
        text.lines()
            .filter_map(|line| {
                line.strip_prefix("Paragraph ")?
                    .split(' ')
                    .next()?
                    .parse()
                    .ok()
            })
            .collect()
    };
    view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    let before = numbers(selected(cx));
    // Everything above the slice it ends in, and some of that one.
    let end = view.read_with(cx, |view, _| view.list.parts(0)[6].slice.range.clone());
    let above = |at: usize| paragraphs(1000)[..at].matches("Paragraph").count();
    let (from, to) = (above(end.start), above(end.end));
    assert!(
        before.len() > from && before.len() < to,
        "{} of {from}..{to}",
        before.len()
    );
    assert!(before.iter().enumerate().all(|(ix, n)| ix == *n), "a hole");
    view.read_with(cx, |view, _| view.list.scroll_to_end());
    view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert_eq!(numbers(selected(cx)), before);
}
