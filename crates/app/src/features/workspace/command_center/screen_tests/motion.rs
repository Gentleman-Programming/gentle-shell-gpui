//! S29: an outline ties a card to its panel, the panel comes in and goes, and
//! what is folded comes out of its line. It is only drawn: everything answers
//! from the first frame, as with nothing moving.

use gpui_kit::{Bounds, Pixels};

use super::*;

const OUTLINE: &str = "command-center-outline";
const HEAD: &str = "command-center-head";
const OPTION: &str = "command-center-option-0";

/// Whether `one` is where `other` is, or right inside it.
#[track_caller]
fn at(one: Bounds<Pixels>, other: Bounds<Pixels>) {
    let near = |one: Pixels, other: Pixels| (one - other).abs() <= px(8.);
    assert!(
        near(one.left(), other.left())
            && near(one.top(), other.top())
            && near(one.right(), other.right()),
        "{one:?} isn't at {other:?}"
    );
}

/// The outline goes from the card to the panel, whose words come in while its
/// options are already in their place; closing goes back to the card. Then
/// nothing asks for a frame.
#[gpui::test]
fn an_outline_ties_the_card_to_its_panel(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.ask(ONE, "o", select(&["Here", "There"]));
    home.moving();
    assert_eq!(home.frames(), 0);
    let card = home.bounds("command-center-card-0");
    home.click("command-center-card-0");
    home.redraw();
    at(home.bounds(OUTLINE), card);
    assert!(home.frames() > 0);
    let (option, head) = (home.bounds(OPTION), home.bounds(HEAD));
    home.after(60);
    let going = home.bounds(OUTLINE);
    let panel = home.bounds("command-center-panel");
    assert!(card.left() < going.left() && going.left() < panel.left());
    home.after(270);
    at(home.bounds(OUTLINE), panel);
    home.after(80);
    assert!(!home.shows(OUTLINE));
    assert_eq!(home.frames(), 0, "and nothing moves");
    assert_eq!(home.bounds(OPTION), option, "it never moved");
    assert!(head.top() > home.bounds(HEAD).top(), "it rose");

    home.keys("escape");
    home.redraw();
    at(home.bounds(OUTLINE), panel);
    home.after(260);
    at(
        home.bounds(OUTLINE),
        home.cx.debug_bounds("command-center-card-0").unwrap(),
    );
    home.after(150);
    assert!(!home.shows(OUTLINE));
    assert_eq!(home.frames(), 0);
}

/// Something else to do on the way starts from where it is, at once.
#[gpui::test]
fn what_moves_turns_back_from_where_it_is(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.ask(ONE, "o", select(&["Here", "There"]));
    home.moving();
    home.click("command-center-card-0");
    home.after(60);
    let going = home.bounds(OUTLINE);
    home.keys("escape");
    home.redraw();
    assert!(!home.shows(OPTION), "closed at once");
    assert_eq!(home.bounds(OUTLINE), going);
    home.after(60);
    assert!(home.bounds(OUTLINE).left() < going.left());
}

/// The next one comes from the right and the one before from the left; an
/// answer is given on the very first frame of any of them.
#[gpui::test]
fn next_and_before_come_from_their_side(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.all_ask(|| select(&["Yes, go", "No"]));
    home.moving();
    home.click("command-center-row-1");
    home.after(500);
    let rests = home.bounds(HEAD).left();
    home.click("command-center-card-1");
    home.redraw();
    assert!(home.bounds(HEAD).left() > rests, "the next one");
    home.after(500);
    assert_eq!(home.bounds(HEAD).left(), rests);
    home.click("command-center-card-0");
    home.redraw();
    assert!(home.bounds(HEAD).left() < rests, "the one before");
    // Each answer opens the next, with no wait between them.
    for n in [ONE, TWO, THREE] {
        home.redraw();
        home.click(OPTION);
        assert_eq!(home.sent(n, 1), [json!(["q", "Yes, go"])]);
    }
    home.redraw();
    assert!(!home.shows(OPTION));
}

/// L24, with everything on its way: a press that began on one question
/// doesn't answer the one that takes its place, by the mouse or by Enter.
#[gpui::test]
fn a_press_answers_what_it_began_on_as_it_moves(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.all_ask(|| select(&["Yes, go", "No"]));
    home.moving();
    home.click("command-center-row-1");
    home.after(50);
    let position = home.bounds(OPTION).center();
    let (button, modifiers) = (gpui_kit::MouseButton::Left, Modifiers::none());
    home.cx.simulate_event(gpui_kit::MouseDownEvent {
        button,
        position,
        modifiers,
        click_count: 1,
        first_mouse: false,
    });
    home.keys("escape 2");
    home.after(50);
    assert!(home.shows(OUTLINE));
    home.cx.simulate_event(gpui_kit::MouseUpEvent {
        button,
        position,
        modifiers,
        click_count: 1,
    });
    home.cx.run_until_parked();
    for n in [ONE, TWO, THREE] {
        assert!(home.sent(n, 0).is_empty());
    }
    home.click(OPTION);
    assert_eq!(home.sent(TWO, 1), [json!(["q", "Yes, go"])]);
    assert!(home.sent(ONE, 0).is_empty() && home.sent(THREE, 0).is_empty());
}

/// In the only column, closing goes back to the part of the map the user
/// left.
#[gpui::test]
fn closing_goes_back_to_the_same_place(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 30);
    home.ask(ONE, "o", select(&["Here", "There"]));
    home.works(TWO);
    home.cx.simulate_resize(size(px(640.), px(500.)));
    home.redraw();
    home.redraw();
    home.wheel("command-center-message", -400.);
    home.redraw();
    let card = home.bounds("command-center-card-1");
    home.click("command-center-card-1");
    home.redraw();
    let panel = home.bounds("command-center-panel");
    let screen = home.bounds("command-center");
    assert!(panel.top() < screen.bottom() && panel.top() > screen.top());
    // Away from the map, which keeps in its place what is under the pointer.
    home.point_at("command-center-message");
    home.keys("escape");
    home.redraw();
    home.redraw();
    assert_eq!(home.bounds("command-center-card-1"), card);
}

/// What a machine folds comes out of its line, which stays under the pointer,
/// and the arrows reach it at once.
#[gpui::test]
fn what_is_folded_comes_out_of_its_line(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 12);
    home.cx.simulate_resize(size(px(1500.), px(1600.)));
    home.works(ONE);
    home.moving();
    let line = home.bounds("command-center-fold-here");
    let tall = home.bounds("command-center-box-0").size.height;
    home.click("command-center-fold-here");
    home.redraw();
    let pill = "command-center-pill-5";
    let top = |home: &mut Home, part| home.bounds(part).top();
    assert_eq!(top(&mut home, pill), line.top());
    assert_eq!(home.bounds("command-center-box-0").size.height, tall);
    assert!(home.frames() > 0);
    home.after(40);
    let going = top(&mut home, pill);
    let grows = home.bounds("command-center-box-0").size.height;
    assert!(going > line.top() && grows > tall);
    assert_eq!(home.bounds("command-center-fold-here"), line);
    home.keys("down");
    assert!(home.active().contains("not opened yet") || home.active().contains("idle"));
    home.after(400);
    assert!(top(&mut home, pill) > going);
    assert_eq!(home.frames(), 0);
    let full = home.bounds("command-center-box-0").size.height;

    // Folded again and then unfolded on the way, from where it is.
    home.click("command-center-fold-here");
    home.after(40);
    let going = home.bounds("command-center-box-0").size.height;
    assert!(tall < going && going < full);
    home.click("command-center-fold-here");
    home.redraw();
    assert_eq!(home.bounds("command-center-box-0").size.height, going);
    home.after(400);
    assert_eq!(home.bounds("command-center-box-0").size.height, full);
}

/// So do the rest of the subagents of a card.
#[gpui::test]
fn more_subagents_come_out_of_their_line(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.cx.simulate_resize(size(px(1500.), px(1600.)));
    let many: Vec<_> = ["a", "b", "c", "d", "e", "f"]
        .map(|id| (id, "Look", "running"))
        .into();
    home.subagents(ONE, &many);
    home.moving();
    let more = home.bounds("command-center-agents-more-0");
    home.click("command-center-agents-more-0");
    home.redraw();
    let last = "command-center-agent-0-5";
    let machine = |home: &mut Home| home.bounds("command-center-box-0");
    assert!(home.bounds(last).bottom() <= machine(&mut home).bottom());
    assert!(home.bounds(last).bottom() <= more.top());
    home.after(40);
    let going = home.bounds(last).top();
    let fewer = home.bounds("command-center-agents-more-0");
    assert!(fewer.top() > more.top() && fewer.bottom() <= machine(&mut home).bottom());
    assert!(
        home.bounds(last).bottom() <= fewer.top(),
        "over the line that folds them"
    );
    home.after(400);
    assert!(home.bounds(last).top() > going);
    assert_eq!(home.frames(), 0);
}

/// With reduced motion the same changes, with nothing on the way and no frame
/// asked for.
#[gpui::test]
fn with_reduced_motion_it_is_there_at_once(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 12);
    home.ask(ONE, "o", select(&["Here", "There"]));
    home.redraw();
    home.frames();
    home.click("command-center-card-0");
    home.redraw();
    assert!(!home.shows(OUTLINE));
    assert_eq!(home.frames(), 0);
    let (head, option) = (home.bounds(HEAD), home.bounds(OPTION));
    home.after(500);
    assert_eq!((home.bounds(HEAD), home.bounds(OPTION)), (head, option));
    home.click("command-center-fold-here");
    home.redraw();
    let pill = home.bounds("command-center-pill-5");
    assert_eq!(home.frames(), 0);
    home.after(500);
    assert_eq!(home.bounds("command-center-pill-5"), pill);
}
