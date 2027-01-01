//! The title bar's meter (`features/resource_meter`) in the window: what it
//! takes of the bar, and when it measures and draws.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gentle_core::resource_meter::{Fit, KEY, Setting};
use gpui_kit::{
    Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, WindowVisibility, px,
    size,
};

use super::command_center::tests::heard;
use super::render::tests::{drawn_workspace, long_named_space};
use super::{TabLayout, Workspace};
use crate::features::resource_meter::tests::{
    GB, MB, Told, app_alone, drawn, measuring, notified, on, on_this_system, says, watch,
};
use crate::features::resource_meter::{self, setting};
use crate::shared::{language, themes};

/// Every frame there is to draw: one lays the bar out, the next draws for it.
fn draw(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
    }
    cx.run_until_parked();
}

fn wait(seconds: u64, cx: &mut VisualTestContext) {
    for _ in 0..seconds {
        cx.executor().advance_clock(Duration::from_secs(1));
        draw(cx);
    }
}

fn turn(setting: Setting, cx: &mut VisualTestContext) {
    cx.update(|_, cx| resource_meter::set(setting, cx));
    draw(cx);
}

/// A workspace with more tabs than fit, drawn `width` px wide with the meter
/// off.
fn window(
    told: &Told,
    store: Option<PathBuf>,
    width: f32,
    scale: f32,
    cx: &mut TestAppContext,
) -> (Entity<Workspace>, VisualTestContext) {
    cx.update(|cx| watch(store, told, cx));
    let (workspace, mut cx) = drawn_workspace(cx, long_named_space(6), width, scale);
    cx.update(|window, cx| {
        cx.set_reduce_motion(true);
        language::use_for_test("es", cx);
        // The window takes its size from the interface's in each frame.
        themes::set_interface_size((scale * 100.) as u16, cx);
        window.activate_window();
    });
    draw(&mut cx);
    (workspace, cx)
}

/// The app has one main window: this one goes before the next.
fn close(cx: &mut VisualTestContext) {
    cx.update(|window, _| window.remove_window());
    cx.run_until_parked();
}

/// The bounds of what the title bar must never lose, and whether each is
/// whole in the window.
fn essentials(cx: &mut VisualTestContext) -> Vec<(Bounds<Pixels>, bool)> {
    let width = cx.update(|window, _| window.viewport_size().width);
    ["title-floating-terminal", "title-bar-actions"]
        .map(|selector| {
            let bounds = cx.debug_bounds(selector).expect(selector);
            let whole = bounds.left() >= px(0.) && bounds.right() <= width;
            (bounds, whole)
        })
        .into()
}

/// How wide the tab strip is, and how much of each fixed part of the title
/// bar's left is in sight: what goes past the buttons' room is cut.
fn left(
    workspace: &Entity<Workspace>,
    scale: f32,
    cx: &mut VisualTestContext,
) -> (Pixels, Vec<Option<Pixels>>) {
    let strip = workspace.read_with(cx, |ws, _| ws.tab_list.strip.bounds().size.width);
    let cut = cx.debug_bounds("title-bar-actions").unwrap().left() - px(12. * scale);
    let parts = [
        "command-center-entry",
        "workspace-chip",
        "title-new-workspace",
    ]
    .map(|selector| {
        let part = cx.debug_bounds(selector)?;
        Some((part.right().min(cut) - part.left()).max(px(0.)))
    });
    (strip, parts.into())
}

/// The meter gives way before anything at the title bar's left: the tab strip
/// keeps room for its widest tab, or all it has without the meter, and the
/// workspace's button and the "+" stay as whole as without it.
#[gpui_kit::test]
fn it_yields_before_the_tabs_and_the_workspaces_buttons(cx: &mut TestAppContext) {
    // 720 px is the window's minimum width.
    let widths = || (720..=1600).step_by(40).map(|width| width as f32);
    let mut cut = Vec::new();
    for scale in [0.8, 1., 1.25, 1.5] {
        for tabs in [TabLayout::Horizontal, TabLayout::Vertical] {
            for language in ["en", "es"] {
                let told = Told::default();
                told.say(app_alone(9., 2600 * MB));
                let (workspace, mut cx) = window(&told, None, 1600., scale, cx);
                cx.update(|_, cx| {
                    language::use_for_test(language, cx);
                    workspace.update(cx, |ws, cx| ws.set_tab_layout(tabs, cx));
                });
                let shown = |cx: &mut VisualTestContext| -> Vec<_> {
                    widths()
                        .map(|width| {
                            cx.simulate_resize(size(px(width), px(600.)));
                            draw(cx);
                            left(&workspace, scale, cx)
                        })
                        .collect()
                };
                let off = shown(&mut cx);
                turn(on(), &mut cx);
                let with = shown(&mut cx);
                assert_eq!(cx.update(|_, cx| drawn(cx)), Fit::Full, "the widest");
                for (width, (off, on)) in widths().zip(off.iter().zip(&with)) {
                    let at = format!("{width} px at {scale}, {tabs:?}, {language}");
                    if on.1 != off.1 {
                        cut.push(format!("{at}: buttons {:?} of {:?}", on.1, off.1));
                    }
                    if tabs == TabLayout::Horizontal && on.0 < off.0.min(px(200. * scale)) {
                        cut.push(format!("{at}: tabs {:?} of {:?}", on.0, off.0));
                    }
                }
                close(&mut cx);
            }
        }
    }
    assert!(cut.is_empty(), "{}:\n{}", cut.len(), cut.join("\n"));
}

/// The window's width where the title bar has `room` (px at 100 %): each
/// system's own window buttons take some more.
fn with_room(room: f32, scale: f32, cx: &mut VisualTestContext) -> Pixels {
    let window = cx.update(|window, _| window.viewport_size().width);
    let left = cx.debug_bounds("command-center-entry").unwrap().left();
    let right = cx.debug_bounds("title-bar-actions").unwrap().right();
    let system = window - (right - left) - px(8. * scale);
    system + px(room * scale)
}

/// Beside the other buttons, in every window and interface size. Where there
/// is little room the figures go first, then the icons, and no button is lost
/// or moved by it, whatever the figures say.
#[gpui_kit::test]
fn it_yields_before_any_button_and_moves_none(cx: &mut TestAppContext) {
    use Fit::{Full, Hidden, Icons};
    let rooms = [(1300., Full), (1150., Full), (840., Icons), (700., Hidden)];
    for scale in [0.8, 1., 1.5] {
        for (room, expected) in rooms {
            let told = Told::default();
            told.say(app_alone(9., 2600 * MB));
            let (_, mut cx) = window(&told, None, 1600., scale, cx);
            let width = with_room(room, scale, &mut cx);
            cx.simulate_resize(size(width, px(600.)));
            draw(&mut cx);
            let off = essentials(&mut cx);
            let rem = cx.update(|window, _| window.rem_size());
            assert_eq!(rem, px(16. * scale));
            turn(on(), &mut cx);
            wait(2, &mut cx);
            let small = essentials(&mut cx);
            let fit = cx.update(|_, cx| drawn(cx));
            let at = format!("{room} px at {scale}");
            assert_eq!(fit, expected, "{at}");
            for ((before, whole), (now, still)) in off.iter().zip(&small) {
                assert!(!whole || *still, "{at}: a button is lost");
                assert_eq!(before.right(), now.right(), "{at}: a button moved");
            }
            assert_eq!(off[0].0, small[0].0, "{at}: the terminal's moved");
            assert_eq!(
                cx.debug_bounds("resource-meter").is_some(),
                fit != Fit::Hidden,
                "{at}"
            );
            if let Some(meter) = cx.debug_bounds("resource-meter") {
                assert!(meter.right() <= small[0].0.left(), "{at}");
            }

            told.say(app_alone(100., 15900 * MB));
            wait(5, &mut cx);
            if fit != Fit::Hidden {
                assert!(cx.update(|_, cx| says(cx)).contains("100\u{a0}%"), "{at}");
            }
            assert_eq!(essentials(&mut cx), small, "{at}: the figures move it");
            close(&mut cx);
        }
    }
}

/// Following a window resized, in both directions.
#[gpui_kit::test]
fn it_follows_the_window(cx: &mut TestAppContext) {
    let told = Told::default();
    told.say(app_alone(9., GB));
    let (_, mut cx) = window(&told, None, 1200., 1., cx);
    turn(on(), &mut cx);
    let rooms = (0..=16).map(|step| 1180. - 50. * step as f32);
    let mut seen = Vec::new();
    for room in rooms.clone().chain(rooms.rev()) {
        let width = with_room(room, 1., &mut cx);
        cx.simulate_resize(size(width, px(600.)));
        draw(&mut cx);
        let fit = cx.update(|_, cx| drawn(cx));
        assert_eq!(
            cx.debug_bounds("resource-meter").is_some(),
            fit != Fit::Hidden
        );
        seen.push(fit);
        // Out of sight, it isn't measured.
        let measured = cx.update(|_, cx| measuring(cx));
        assert_eq!(measured, fit != Fit::Hidden, "{room}");
    }
    // The same on the way back.
    let back: Vec<Fit> = seen.iter().rev().copied().collect();
    assert_eq!(seen, back);
    assert_eq!((seen[0], seen[16]), (Fit::Full, Fit::Hidden));
    assert!(seen.contains(&Fit::Icons));
}

/// Whatever the width, one draw after it changes settles what fits: at none
/// does the meter come and go for ever, each time drawing the whole window
/// again and starting to measure anew.
#[gpui_kit::test]
fn what_fits_settles_at_every_width(cx: &mut TestAppContext) {
    // Around where it changes, with the tabs at the top and at the side.
    use TabLayout::{Horizontal, Vertical};
    for (scale, tabs, widths) in [
        (1., Horizontal, 720..1130),
        (1.1, Horizontal, 900..1260),
        (1.5, Horizontal, 1220..1640),
        (1.5, Vertical, 760..1060),
    ] {
        let told = Told::default();
        told.say(app_alone(9., GB));
        let (workspace, mut cx) = window(&told, None, 1000., scale, cx);
        cx.update(|_, cx| workspace.update(cx, |ws, cx| ws.set_tab_layout(tabs, cx)));
        turn(on(), &mut cx);
        let asked = Rc::new(Cell::new((0, 0)));
        let _asked = cx.update(|_, cx| {
            let asked = asked.clone();
            cx.observe(&workspace, move |_, _| {
                let (width, times) = asked.get();
                // Going round, it would never come to rest.
                assert!(times < 20, "at {scale}, {width} px it never settles");
                asked.set((width, times + 1));
            })
        });
        for width in widths {
            asked.set((width, 0));
            cx.simulate_resize(size(px(width as f32), px(600.)));
            draw(&mut cx);
        }
        close(&mut cx);
    }
}

/// A reading with the same figures draws nothing; another one asks for one
/// draw, of the meter and not of the workspace.
#[gpui_kit::test]
fn a_reading_draws_the_meter_only_when_its_figures_change(cx: &mut TestAppContext) {
    let told = Told::default();
    told.say(app_alone(9., GB));
    let (workspace, mut cx) = window(&told, None, 1400., 1.1, cx);
    turn(on(), &mut cx);
    wait(2, &mut cx);
    let (meter, whole) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
    let _asked = cx.update(|_, cx| {
        let (meter, whole) = (meter.clone(), whole.clone());
        [
            notified(move || meter.set(meter.get() + 1), cx),
            cx.observe(&workspace, move |_, _| whole.set(whole.get() + 1)),
        ]
    });
    let reads = told.reads();
    // Within what the figures round to.
    told.say(app_alone(9.2, GB + MB));
    wait(20, &mut cx);
    assert!(told.reads() >= reads + 3);
    assert_eq!((meter.get(), whole.get()), (0, 0));
    told.say(app_alone(20., 2 * GB));
    wait(20, &mut cx);
    assert_eq!((meter.get(), whole.get()), (1, 0));
}

/// Open, the tooltip says what the bar says as it changes, and nothing is
/// measured more often for it.
#[gpui_kit::test]
fn the_open_tooltip_follows_the_bar(cx: &mut TestAppContext) {
    let told = Told::default();
    told.say(app_alone(9., 1400 * MB));
    let (_, mut cx) = window(&told, None, 1400., 1., cx);
    turn(on(), &mut cx);
    wait(2, &mut cx);
    let tooltip = |cx: &mut VisualTestContext| {
        let says = cx.update(|_, cx| says(cx));
        let selector: &'static str = format!("resource-meter-tooltip: {says}").leak();
        (cx.debug_bounds(selector).is_some(), says)
    };
    assert!(!tooltip(&mut cx).0, "nobody asked for it");
    let meter = cx.debug_bounds("resource-meter").unwrap().center();
    cx.simulate_mouse_move(meter, None, Modifiers::none());
    wait(2, &mut cx);
    let (open, before) = tooltip(&mut cx);
    assert!(open, "no tooltip with {before:?}");

    let reads = told.reads();
    told.say(app_alone(4., 2200 * MB));
    wait(10, &mut cx);
    let (follows, now) = tooltip(&mut cx);
    assert_ne!(now, before);
    assert!(follows, "the bar says {now:?}, the tooltip doesn't");
    assert_eq!(told.reads(), reads + 2, "every 5 s, as without it");
}

/// Minimized or covered whole, nobody sees the figures: nothing is measured
/// until the window is seen again, and what it said stays meanwhile.
#[gpui_kit::test]
fn it_rests_while_the_window_is_not_seen(cx: &mut TestAppContext) {
    let told = Told::default();
    told.say(app_alone(9., GB));
    let (_, mut cx) = window(&told, None, 1400., 1., cx);
    turn(on(), &mut cx);
    wait(7, &mut cx);
    let (reads, before) = (told.reads(), cx.update(|_, cx| says(cx)));

    cx.simulate_visibility_change(WindowVisibility::Hidden);
    assert!(!cx.update(|_, cx| measuring(cx)));
    told.say(app_alone(50., 2 * GB));
    cx.executor().advance_clock(Duration::from_secs(60));
    cx.run_until_parked();
    assert_eq!(told.reads(), reads);

    cx.simulate_visibility_change(WindowVisibility::Visible);
    draw(&mut cx);
    assert!(cx.update(|_, cx| measuring(cx)));
    // The CPU takes two readings: until then, the last figures.
    assert_eq!(told.reads(), reads + 1);
    assert_eq!(cx.update(|_, cx| says(cx)), before);
    wait(1, &mut cx);
    assert_eq!(told.reads(), reads + 2);
    let now = cx.update(|_, cx| says(cx));
    assert!(now.contains("50\u{a0}%"), "{now}");

    // Turned off meanwhile, it stays off.
    cx.simulate_visibility_change(WindowVisibility::Hidden);
    cx.update(|_, cx| resource_meter::set(on().turned(false), cx));
    cx.simulate_visibility_change(WindowVisibility::Visible);
    draw(&mut cx);
    assert!(!cx.update(|_, cx| measuring(cx)));
}

/// Off, nothing runs; on, it measures every 5 s; and nothing again once it is
/// off. What was chosen is saved for the next launch, and a press on the
/// meter does nothing.
#[gpui_kit::test]
fn it_measures_only_while_it_is_on(cx: &mut TestAppContext) {
    let dir = crate::TestDir::new();
    let store = dir.0.join("settings.json");
    let told = Told::default();
    told.say(app_alone(9., GB));
    let (_, mut cx) = window(&told, Some(store.clone()), 1400., 1., cx);
    let measured = |cx: &mut VisualTestContext| cx.update(|_, cx| measuring(cx));
    assert!(!measured(&mut cx));
    wait(60, &mut cx);
    assert_eq!(told.reads(), 0, "off, nothing is measured");
    assert!(cx.debug_bounds("resource-meter").is_none());

    turn(on(), &mut cx);
    assert!(measured(&mut cx));
    // One at once and another for the CPU, a second later.
    assert_eq!(told.reads(), 1);
    let memory = "Gentle Shell usa 1,0\u{a0}GB de memoria";
    cx.update(|_, cx| assert_eq!(says(cx), on_this_system(memory, cx)));
    wait(1, &mut cx);
    assert_eq!(told.reads(), 2);
    wait(20, &mut cx);
    assert_eq!(told.reads(), 6);

    // A screen reader says the same as the tooltip, and offers no press.
    let heard = heard(&mut cx);
    let named = heard.find("Gentle Shell usa el 9\u{a0}% de la CPU y 1,0\u{a0}GB");
    assert!(named.is_some(), "{heard}");

    let before = essentials(&mut cx);
    let meter = cx.debug_bounds("resource-meter").unwrap().center();
    cx.simulate_click(meter, Modifiers::none());
    draw(&mut cx);
    assert_eq!(essentials(&mut cx), before);
    assert_eq!(cx.update(|_, cx| setting(cx)), on());

    turn(on().turned(false), &mut cx);
    assert!(!measured(&mut cx));
    let reads = told.reads();
    wait(60, &mut cx);
    assert_eq!(told.reads(), reads);
    assert!(cx.debug_bounds("resource-meter").is_none());
    assert_eq!(themes::read_key(&store, KEY).unwrap()["show"], false);

    // As the next launch reads it.
    turn(on(), &mut cx);
    cx.update(|_, cx| {
        watch(Some(store.clone()), &told, cx);
        assert_eq!(setting(cx), on());
    });
}
