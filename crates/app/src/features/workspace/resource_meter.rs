//! The title bar's meter (`features/resource_meter`) in the window: what it
//! takes of the bar, and when it measures and draws.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gentle_core::resource_meter::{Fit, KEY, Setting};
use gpui_kit::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};

use super::command_center::tests::heard;
use super::render::tests::drawn_workspace;
use super::{Space, Workspace};
use crate::features::resource_meter::tests::{
    GB, MB, Told, app_alone, drawn, measuring, notified, on, says, watch,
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

/// A workspace drawn `width` px wide with the meter off.
fn window(
    told: &Told,
    store: Option<PathBuf>,
    width: f32,
    scale: f32,
    cx: &mut TestAppContext,
) -> (Entity<Workspace>, VisualTestContext) {
    cx.update(|cx| watch(store, told, cx));
    let space = Space::new("A workspace with a long name".into(), std::env::temp_dir());
    let (workspace, mut cx) = drawn_workspace(cx, space, width, scale);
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

/// Beside the other buttons, in every window and interface size. Where there
/// is little room the figures go first, then the icons, and no button is lost
/// or moved by it, whatever the figures say.
#[gpui_kit::test]
fn it_yields_before_any_button_and_moves_none(cx: &mut TestAppContext) {
    use Fit::{Full, Hidden, Icons};
    // At 100 %, and far from where it changes: each system's window buttons
    // take their own room.
    let widths = [
        (1400., Full),
        (1100., Full),
        (800., Full),
        (580., Icons),
        (390., Hidden),
    ];
    for scale in [0.8, 1., 1.5] {
        for (width, expected) in widths {
            let width = width * scale;
            let told = Told::default();
            told.say(app_alone(9., 2600 * MB));
            let (_, mut cx) = window(&told, None, width, scale, cx);
            let off = essentials(&mut cx);
            let rem = cx.update(|window, _| window.rem_size());
            assert_eq!(rem, px(16. * scale));
            turn(on(), &mut cx);
            wait(2, &mut cx);
            let small = essentials(&mut cx);
            let fit = cx.update(|_, cx| drawn(cx));
            let at = format!("{width} px at {scale}");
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
                // The workspace keeps its place at the left.
                assert!(small[1].0.left() >= px(150. * scale), "{at}");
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
    let mut seen = Vec::new();
    let widths = (0..=14).map(|step| 1000. - 50. * step as f32);
    for width in widths.clone().chain(widths.rev()) {
        cx.simulate_resize(size(px(width), px(600.)));
        draw(&mut cx);
        let fit = cx.update(|_, cx| drawn(cx));
        assert_eq!(
            cx.debug_bounds("resource-meter").is_some(),
            fit != Fit::Hidden
        );
        if seen.last() != Some(&fit) {
            seen.push(fit);
        }
        // Out of sight, it isn't measured.
        let measured = cx.update(|_, cx| measuring(cx));
        assert_eq!(measured, fit != Fit::Hidden, "{width}");
    }
    use Fit::{Full, Hidden, Icons};
    assert_eq!(seen, [Full, Icons, Hidden, Icons, Full]);
}

/// Whatever the width, one draw after it changes settles what fits: at none
/// does the meter come and go for ever, each time drawing the whole window
/// again and starting to measure anew.
#[gpui_kit::test]
fn what_fits_settles_at_every_width(cx: &mut TestAppContext) {
    for (scale, widths) in [(1., 300..640), (1.1, 330..700), (1.5, 460..960)] {
        let told = Told::default();
        told.say(app_alone(9., GB));
        let (workspace, mut cx) = window(&told, None, 1000., scale, cx);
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
    assert_eq!(
        cx.update(|_, cx| says(cx)),
        "Gentle Shell usa 1,0\u{a0}GB de memoria"
    );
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
