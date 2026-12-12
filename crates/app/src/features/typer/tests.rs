//! The stats screen and the import's continuation, driven through a window
//! of their own with the typer's files in a scratch folder.

use gpui_kit::{
    AppContext as _, Context, Entity, FocusHandle, Focusable as _, InteractiveElement as _,
    IntoElement, Modifiers, MouseButton, ParentElement as _, Pixels, Point, Render, ScrollDelta,
    ScrollEvent, Styled as _, TestAppContext, VisualTestContext, Window, div, point, px, size,
};

use super::stats::Tab;
use super::store::Store;
use super::{TyperView, bind_keys, now, random};
use crate::features::workspace::isolate_test_homes as isolated;

const P: &str = "features::typer::tests::";

/// The typer next to something else that can hold the keyboard.
struct Host {
    typer: Entity<TyperView>,
    other: FocusHandle,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(div().track_focus(&self.other).size_4())
            .child(self.typer.clone())
    }
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
}

/// The panel shown over the files of `root`, holding the keyboard.
fn open<'a>(
    cx: &'a mut TestAppContext,
    root: &std::path::Path,
) -> (Entity<TyperView>, FocusHandle, &'a mut VisualTestContext) {
    cx.update(gpui_kit::init);
    cx.update(bind_keys);
    let root = root.to_path_buf();
    let (host, cx) = cx.add_window_view(|window, cx| {
        let typer = cx.new(|cx| {
            let mut typer = TyperView::at(root, cx);
            typer.set_visible(true, cx);
            typer
        });
        typer.focus_handle(cx).focus(window, cx);
        Host {
            typer,
            other: cx.focus_handle(),
        }
    });
    cx.simulate_resize(size(px(720.), px(900.)));
    let (typer, other) = host.read_with(cx, |host, _| (host.typer.clone(), host.other.clone()));
    draw(cx);
    draw(cx);
    (typer, other, cx)
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let Some(bounds) = cx.debug_bounds(selector) else {
        panic!("{selector} is not drawn");
    };
    cx.simulate_click(bounds.center(), Modifiers::none());
    draw(cx);
}

/// Scrolls the tab until `selector` is whole above the card's bottom edge.
fn reveal(cx: &mut VisualTestContext, selector: &'static str) {
    let (target, screen) = (
        cx.debug_bounds(selector).unwrap(),
        cx.debug_bounds("typer-stats").unwrap(),
    );
    let below = target.bottom() - screen.bottom() + px(8.);
    if below > px(0.) {
        cx.simulate_event(ScrollEvent {
            position: screen.center(),
            delta: ScrollDelta::Pixels(point(px(0.), -below)),
            ..Default::default()
        });
        draw(cx);
    }
    let target = cx.debug_bounds(selector).unwrap();
    assert!(
        target.bottom() <= screen.bottom(),
        "{selector} did not scroll into view"
    );
}

fn show(cx: &mut VisualTestContext, typer: &Entity<TyperView>, tab: Tab) {
    typer.update(cx, |typer, cx| {
        if typer.stats.is_none() {
            typer.open_stats(cx);
        }
        typer.show_tab(tab, cx);
    });
    draw(cx);
}

fn settings(root: &std::path::Path) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(root.join("settings.json")).unwrap()).unwrap()
}

/// Five rounds over three days, the last one now, and key stats with two keys that fail.
fn practiced(root: &std::path::Path) {
    let now = now() as i64;
    let rounds: Vec<serde_json::Value> = [
        (9 * 86_400, "es", 40.),
        (2 * 86_400, "es", 50.),
        (2 * 86_400 - 60, "en", 45.),
        (60, "es", 60.),
        (0, "en", 70.),
    ]
    .into_iter()
    .map(|(ago, lang, wpm)| {
        serde_json::json!({
            "date": gentle_core::usage::time::format_iso_ms((now - ago) * 1000),
            "lang": lang,
            "wpm": wpm,
            "accuracy": 0.95,
            "seconds": 40.0,
        })
    })
    .collect();
    let mut keys = serde_json::Map::new();
    for letter in "abcdefghijklmnopqrstuvwxyz".chars() {
        let misses = if matches!(letter, 'p' | 'y') { 25 } else { 1 };
        keys.insert(
            letter.to_string(),
            serde_json::json!({"hits": 100 - misses, "misses": misses}),
        );
    }
    let stats = serde_json::json!({
        "keys": keys,
        "pairs": {},
        "slips": {"p": {"o": 25.0}, "y": {"t": 25.0}},
    });
    std::fs::create_dir_all(root).unwrap();
    std::fs::write(
        root.join("history.json"),
        serde_json::to_vec(&rounds).unwrap(),
    )
    .unwrap();
    std::fs::write(root.join("stats.json"), stats.to_string()).unwrap();
}

#[gpui::test]
fn every_tab_button_shows_its_tab_and_back_returns_to_the_round(cx: &mut TestAppContext) {
    if isolated(&format!(
        "{P}every_tab_button_shows_its_tab_and_back_returns_to_the_round"
    )) {
        return;
    }
    let dir = crate::TestDir::new();
    let (typer, _, cx) = open(cx, &dir.0);
    let round = typer.read_with(cx, |typer, _| typer.session().round_number());
    click(cx, "typer-gear");
    assert!(cx.debug_bounds("typer-stats").is_some());
    assert!(
        cx.debug_bounds("typer-settings").is_some(),
        "it opens on Settings"
    );
    for (button, tab) in [
        ("typer-tab-history", "typer-history"),
        ("typer-tab-analysis", "typer-analysis"),
        ("typer-tab-collections", "typer-collections"),
        ("typer-tab-settings", "typer-settings"),
    ] {
        click(cx, button);
        assert!(cx.debug_bounds(tab).is_some(), "{button} shows {tab}");
        let shown = [
            "typer-settings",
            "typer-collections",
            "typer-history",
            "typer-analysis",
        ]
        .into_iter()
        .filter(|tab| cx.debug_bounds(tab).is_some())
        .count();
        assert_eq!(shown, 1, "{button} shows one tab");
    }
    // The active collection's link leads to its list.
    click(cx, "typer-active-collection");
    assert!(cx.debug_bounds("typer-collections").is_some());
    click(cx, "typer-stats-back");
    assert!(cx.debug_bounds("typer-stats").is_none());
    assert!(cx.debug_bounds("typer-typing").is_some());
    typer.read_with(cx, |typer, _| {
        assert_eq!(typer.session().round_number(), round, "the round is kept");
        assert!(!typer.ticking());
    });
}

#[gpui::test]
fn the_settings_tab_changes_the_session_and_the_saved_settings(cx: &mut TestAppContext) {
    if isolated(&format!(
        "{P}the_settings_tab_changes_the_session_and_the_saved_settings"
    )) {
        return;
    }
    let dir = crate::TestDir::new();
    let (typer, _, cx) = open(cx, &dir.0);
    show(cx, &typer, Tab::Settings);
    let switches = |cx: &VisualTestContext| {
        typer.read_with(cx, |typer, _| {
            (typer.session().shows_ghost, typer.session().smooth_caret)
        })
    };
    assert_eq!(switches(cx), (true, true));
    assert!(!dir.0.join("settings.json").exists());

    click(cx, "typer-switch-ghost");
    assert_eq!(switches(cx), (false, true));
    assert_eq!(settings(&dir.0)["ghost"], false);
    assert_eq!(settings(&dir.0)["smoothCaret"], true);
    click(cx, "typer-switch-caret");
    assert_eq!(switches(cx), (false, false));
    assert_eq!(settings(&dir.0)["smoothCaret"], false);
    click(cx, "typer-switch-ghost");
    assert_eq!(switches(cx), (true, false));
    assert_eq!(settings(&dir.0)["ghost"], true);
    cx.update(|window, cx| {
        assert!(
            typer.focus_handle(cx).is_focused(window),
            "a switch kept the keyboard"
        )
    });

    // The language choice: the other option switches, the selected one does nothing.
    let lang = typer.read_with(cx, |typer, _| typer.session().lang());
    assert_eq!(lang, gentle_core::typer::Lang::Es);
    let choice = cx.debug_bounds("typer-language").unwrap();
    let option = |share: f32| point(choice.left() + choice.size.width * share, choice.center().y);
    cx.simulate_click(option(0.75), Modifiers::none());
    draw(cx);
    assert_eq!(
        typer.read_with(cx, |typer, _| typer.session().lang()),
        lang.toggled()
    );
    assert_eq!(settings(&dir.0)["lang"], "en");
    let round = typer.read_with(cx, |typer, _| typer.session().round_number());
    cx.simulate_click(option(0.75), Modifiers::none());
    draw(cx);
    typer.read_with(cx, |typer, _| {
        assert_eq!(typer.session().lang(), lang.toggled());
        assert_eq!(typer.session().round_number(), round);
    });

    // Esc still leaves the screen, and what was saved is what the next start reads.
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(cx.debug_bounds("typer-typing").is_some());
    let again = Store::at(dir.0.clone()).session(&|key| key.to_string(), random());
    assert!(again.shows_ghost && !again.smooth_caret);
    assert_eq!(again.lang(), lang.toggled());
}

#[gpui::test]
fn the_collections_tab_stars_and_chooses(cx: &mut TestAppContext) {
    if isolated(&format!("{P}the_collections_tab_stars_and_chooses")) {
        return;
    }
    let dir = crate::TestDir::new();
    let (typer, _, cx) = open(cx, &dir.0);
    show(cx, &typer, Tab::Settings);
    // A file dropped in the folder meanwhile is listed when the tab opens, like the picker does.
    let folder = dir.0.join("collections");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("mine.json"),
        br#"{"name": "Mine", "quotes": [{"text": "one two three"}]}"#,
    )
    .unwrap();
    std::fs::write(folder.join("broken.json"), b"not json").unwrap();
    click(cx, "typer-tab-collections");
    let ids = |cx: &VisualTestContext| {
        typer.read_with(cx, |typer, _| {
            let session = typer.session();
            let sorted: Vec<String> = session
                .sorted_collections()
                .iter()
                .map(|collection| collection.id.clone())
                .collect();
            (sorted, session.collection().id.clone())
        })
    };
    let (sorted, active) = ids(cx);
    assert_eq!(sorted.len(), 7);
    assert_eq!(sorted[6], "file:mine.json");
    assert_eq!(active, "general");
    typer.read_with(cx, |typer, _| {
        assert_eq!(typer.session().problems().len(), 1)
    });
    assert!(cx.debug_bounds("typer-collection-row-6").is_some());
    assert!(cx.debug_bounds("typer-collection-row-7").is_none());

    // The star marks the favorite, which goes first, and chooses nothing.
    click(cx, "typer-star-6");
    let (sorted, active) = ids(cx);
    assert_eq!(sorted[0], "file:mine.json");
    assert_eq!(active, "general");
    assert_eq!(
        settings(&dir.0)["favorites"],
        serde_json::json!(["file:mine.json"])
    );
    // The row chooses.
    let round = typer.read_with(cx, |typer, _| typer.session().round_number());
    click(cx, "typer-collection-row-0");
    let (_, active) = ids(cx);
    assert_eq!(active, "file:mine.json");
    assert_eq!(settings(&dir.0)["pack"], "file:mine.json");
    typer.read_with(cx, |typer, _| {
        assert_ne!(
            typer.session().round_number(),
            round,
            "a round of the new collection"
        );
        assert_eq!(
            typer.session().round().target().iter().collect::<String>(),
            "one two three"
        );
    });
    assert!(
        cx.debug_bounds("typer-collections").is_some(),
        "the list stays"
    );
    // The star again takes it off the favorites.
    click(cx, "typer-star-0");
    assert_eq!(ids(cx).0[6], "file:mine.json");
    assert_eq!(settings(&dir.0)["favorites"], serde_json::json!([]));
}

#[gpui::test]
fn the_history_tab_selects_a_bar_and_pins_a_day(cx: &mut TestAppContext) {
    if isolated(&format!("{P}the_history_tab_selects_a_bar_and_pins_a_day")) {
        return;
    }
    let dir = crate::TestDir::new();
    practiced(&dir.0);
    let (typer, _, cx) = open(cx, &dir.0);
    show(cx, &typer, Tab::History);
    let picked = |cx: &VisualTestContext| {
        typer.read_with(cx, |typer, _| {
            let stats = typer.stats.as_ref().unwrap();
            (stats.bar, stats.hovered, stats.pinned)
        })
    };
    assert_eq!(picked(cx), (None, None, None));
    assert!(cx.debug_bounds("typer-round-detail").is_some());
    for bar in 0..5 {
        assert!(
            cx.debug_bounds(match bar {
                0 => "typer-bar-0",
                1 => "typer-bar-1",
                2 => "typer-bar-2",
                3 => "typer-bar-3",
                _ => "typer-bar-4",
            })
            .is_some()
        );
    }
    assert!(cx.debug_bounds("typer-bar-5").is_none(), "a bar per round");
    // The tab is taller than the card: the bars are reached by scrolling it.
    reveal(cx, "typer-round-detail");
    click(cx, "typer-bar-1");
    assert_eq!(picked(cx).0, Some(1));
    click(cx, "typer-bar-4");
    assert_eq!(picked(cx).0, Some(4));

    // The calendar: the last cell is today.
    let days = typer.read_with(cx, |typer, _| {
        let stats = typer.stats.as_ref().unwrap();
        assert_eq!(
            stats.calendar.1.iter().sum::<usize>(),
            5,
            "every round in its day"
        );
        assert!(*stats.calendar.1.last().unwrap() >= 1);
        stats.calendar.1.len()
    });
    let today = days - 1;
    let screen = cx.debug_bounds("typer-stats").unwrap();
    cx.simulate_event(ScrollEvent {
        position: screen.center(),
        delta: ScrollDelta::Pixels(point(px(0.), px(2000.))),
        ..Default::default()
    });
    draw(cx);
    let calendar = cx.debug_bounds("typer-calendar").unwrap();
    let cell = |index: usize| -> Point<Pixels> {
        calendar.origin
            + point(
                px((index / 7) as f32 * 20. + 8.),
                px((index % 7) as f32 * 20. + 8.),
            )
    };
    assert!(cx.debug_bounds("typer-day-label").is_none());
    cx.simulate_mouse_move(cell(today), None::<MouseButton>, Modifiers::none());
    draw(cx);
    assert_eq!(picked(cx), (Some(4), Some(today), None));
    assert!(cx.debug_bounds("typer-day-label").is_some());
    cx.simulate_click(cell(today), Modifiers::none());
    draw(cx);
    assert_eq!(picked(cx).2, Some(today), "a click pins the day");
    // The pinned day stays while the mouse is over another one, and off the calendar.
    cx.simulate_mouse_move(cell(0), None::<MouseButton>, Modifiers::none());
    draw(cx);
    assert_eq!(picked(cx), (Some(4), Some(0), Some(today)));
    cx.simulate_mouse_move(
        calendar.origin - point(px(40.), px(0.)),
        None::<MouseButton>,
        Modifiers::none(),
    );
    draw(cx);
    assert_eq!(picked(cx), (Some(4), None, Some(today)));
    assert!(cx.debug_bounds("typer-day-label").is_some());
    cx.simulate_click(cell(today), Modifiers::none());
    draw(cx);
    assert_eq!(picked(cx).2, None, "a second click unpins it");
    // A day after today is not a day.
    if days % 7 != 0 {
        cx.simulate_click(cell(days), Modifiers::none());
        draw(cx);
        assert_eq!(picked(cx).2, None);
    }
    typer.read_with(cx, |typer, _| {
        assert!(!typer.ticking(), "no timer on this screen")
    });
}

#[gpui::test]
fn the_history_tab_without_rounds_says_how_to_start(cx: &mut TestAppContext) {
    if isolated(&format!(
        "{P}the_history_tab_without_rounds_says_how_to_start"
    )) {
        return;
    }
    let dir = crate::TestDir::new();
    let (typer, _, cx) = open(cx, &dir.0);
    show(cx, &typer, Tab::History);
    assert!(cx.debug_bounds("typer-history").is_some());
    assert!(cx.debug_bounds("typer-calendar").is_none());
    assert!(cx.debug_bounds("typer-round-detail").is_none());
    show(cx, &typer, Tab::Analysis);
    assert!(cx.debug_bounds("typer-tip").is_none());
    assert!(cx.debug_bounds("typer-tip-next").is_none());
}

#[gpui::test]
fn the_analysis_tab_switches_the_heat_map_and_turns_the_tips_around(cx: &mut TestAppContext) {
    if isolated(&format!(
        "{P}the_analysis_tab_switches_the_heat_map_and_turns_the_tips_around"
    )) {
        return;
    }
    let dir = crate::TestDir::new();
    practiced(&dir.0);
    let (typer, _, cx) = open(cx, &dir.0);
    show(cx, &typer, Tab::Analysis);
    let state = |cx: &VisualTestContext| {
        typer.read_with(cx, |typer, _| {
            let stats = typer.stats.as_ref().unwrap();
            (stats.speed, stats.tip, stats.tips.len())
        })
    };
    assert_eq!(state(cx), (false, 0, 2), "a tip per failing key");
    assert!(cx.debug_bounds("typer-tip").is_some());

    let choice = cx.debug_bounds("typer-heat").unwrap();
    let option = |share: f32| point(choice.left() + choice.size.width * share, choice.center().y);
    cx.simulate_click(option(0.75), Modifiers::none());
    draw(cx);
    assert!(state(cx).0, "Speed");
    cx.simulate_click(option(0.25), Modifiers::none());
    draw(cx);
    assert!(!state(cx).0, "Misses");

    click(cx, "typer-tip-next");
    assert_eq!(state(cx).1, 1);
    click(cx, "typer-tip-next");
    assert_eq!(state(cx).1, 0, "next wraps to the first");
    click(cx, "typer-tip-previous");
    assert_eq!(state(cx).1, 1, "previous wraps to the last");
    click(cx, "typer-tip-previous");
    assert_eq!(state(cx).1, 0);
}

#[gpui::test]
fn the_stats_screen_fits_narrow_windows_at_every_interface_size(cx: &mut TestAppContext) {
    if isolated(&format!(
        "{P}the_stats_screen_fits_narrow_windows_at_every_interface_size"
    )) {
        return;
    }
    let dir = crate::TestDir::new();
    practiced(&dir.0);
    let (typer, _, cx) = open(cx, &dir.0);
    for (width, height) in [(396., 500.), (640., 456.), (640., 900.)] {
        for scale in [0.8, 1., 1.5] {
            cx.update(|_, cx| {
                gpui_kit::component::Theme::global_mut(cx).font_size = px(16. * scale)
            });
            cx.simulate_resize(size(px(width), px(height)));
            for (tab, controls) in [
                (Tab::Settings, &["typer-language", "typer-switch-caret"][..]),
                (
                    Tab::Collections,
                    &["typer-collection-row-0", "typer-collections-import"][..],
                ),
                (Tab::History, &["typer-calendar", "typer-bar-4"][..]),
                (Tab::Analysis, &["typer-keys-0", "typer-heat"][..]),
            ] {
                show(cx, &typer, tab);
                // The second draw lays the tab out for the width the first one measured.
                draw(cx);
                let at = format!("{tab:?} {width}x{height} @ {scale}");
                let screen = cx.debug_bounds("typer-stats").unwrap();
                assert!(
                    screen.size.width <= px(width) && screen.bottom() <= px(height),
                    "{at}: {screen:?}"
                );
                for selector in [
                    "typer-stats-back",
                    "typer-tab-settings",
                    "typer-tab-analysis",
                ]
                .iter()
                .chain(controls)
                {
                    let control = cx.debug_bounds(selector).unwrap();
                    assert!(
                        control.size.width > px(0.)
                            && control.left() >= screen.left()
                            && control.right() <= screen.right(),
                        "{at}: {selector} {control:?} outside {screen:?}"
                    );
                }
            }
        }
    }
}

#[gpui::test]
fn after_an_import_the_keyboard_returns_only_to_a_visible_panel(cx: &mut TestAppContext) {
    if isolated(&format!(
        "{P}after_an_import_the_keyboard_returns_only_to_a_visible_panel"
    )) {
        return;
    }
    let dir = crate::TestDir::new();
    let root = dir.0.join("typer");
    let (typer, other, cx) = open(cx, &root);
    let file = dir.0.join("mine.json");
    std::fs::write(
        &file,
        br#"{"name": "Mine", "quotes": [{"text": "one two three"}]}"#,
    )
    .unwrap();
    let import = |cx: &mut VisualTestContext| {
        // What the file dialog's task hands over once the files are copied in.
        let results = vec![(Store::at(root.clone()).import(&file), file.clone())];
        cx.update(|window, cx| {
            // The system's dialog had the keyboard; it comes back to whatever the app says.
            other.focus(window, cx);
            typer.update(cx, |typer, cx| typer.after_import(results, window, cx));
        });
        draw(cx);
    };

    import(cx);
    cx.update(|window, cx| {
        assert!(
            typer.focus_handle(cx).is_focused(window),
            "visible: refocused"
        );
        assert_eq!(typer.read(cx).session().collection().id, "file:mine.json");
    });

    typer.update(cx, |typer, cx| typer.set_visible(false, cx));
    import(cx);
    cx.update(|window, cx| {
        assert!(
            other.is_focused(window),
            "hidden: the keyboard stays where it was"
        );
        assert!(!typer.focus_handle(cx).is_focused(window));
        assert_eq!(typer.read(cx).session().collection().id, "file:mine.json");
    });
}
