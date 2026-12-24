//! The composer's usage button (Configuration › Appearance): which limit it
//! shows and whether it names it, saved in the app's `settings.json`
//! (`gentle_core::usage::subscription`).

use gentle_core::usage::subscription::{PLAN_CHIP_NAME_KEY, PLAN_CHIP_WINDOW_KEY, PlanChipWindow};
use gpui_kit::{App, Context, Global, Subscription};

#[derive(Clone, Copy, Default)]
struct PlanButtonChoice {
    window: PlanChipWindow,
    show_name: bool,
}

impl Global for PlanButtonChoice {}

/// Read the saved choice.
pub fn init(cx: &mut App) {
    let read = |key| {
        crate::shared::themes::store_path()
            .and_then(|path| crate::shared::themes::read_key(&path, key))
    };
    cx.set_global(PlanButtonChoice {
        window: read(PLAN_CHIP_WINDOW_KEY)
            .map(|value| PlanChipWindow::from_json(&value))
            .unwrap_or_default(),
        show_name: read(PLAN_CHIP_NAME_KEY).is_some_and(|value| value == true),
    });
}

fn choice(cx: &App) -> PlanButtonChoice {
    cx.try_global::<PlanButtonChoice>()
        .copied()
        .unwrap_or_default()
}

pub fn window(cx: &App) -> PlanChipWindow {
    choice(cx).window
}

pub fn show_name(cx: &App) -> bool {
    choice(cx).show_name
}

/// Redraw `T` when the choice changes: panes are cached views, so a window
/// refresh alone doesn't draw an open tab again.
pub fn follow<T: 'static>(cx: &mut Context<T>) -> Subscription {
    cx.observe_global::<PlanButtonChoice>(|_, cx| cx.notify())
}

#[cfg(test)]
pub(super) fn set_test_choice(window: PlanChipWindow, show_name: bool, cx: &mut App) {
    cx.set_global(PlanButtonChoice { window, show_name });
}

pub fn set_window(window: PlanChipWindow, cx: &mut App) {
    cx.set_global(PlanButtonChoice {
        window,
        ..choice(cx)
    });
    save(PLAN_CHIP_WINDOW_KEY, window.to_json());
}

pub fn set_show_name(show_name: bool, cx: &mut App) {
    cx.set_global(PlanButtonChoice {
        show_name,
        ..choice(cx)
    });
    save(PLAN_CHIP_NAME_KEY, show_name.into());
}

/// Written at once (a click, a small file), so writes can't land out of
/// order.
fn save(key: &str, value: serde_json::Value) {
    if let Some(path) = crate::shared::themes::store_path()
        && let Err(err) = crate::shared::themes::write_key(&path, key, value)
    {
        eprintln!("gentle-shell-gpui: could not save the usage button setting: {err}");
    }
}
