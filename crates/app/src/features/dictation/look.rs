//! The recording bubble's look, as chosen in Configuration › Dictation ›
//! Bubble: its wave style, color, size, shape and what it shows
//! (`gentle_core::dictation::BubbleStyle`), saved in the app's
//! `settings.json` (`gentle_core::dictation::BUBBLE_SETTINGS_KEY`). This
//! desktop only: the phone's bubble keeps its own.

use gentle_core::dictation::{BUBBLE_SETTINGS_KEY, BubbleColor, BubbleStyle};
use gpui_kit::{App, Global, Hsla, rgb};

use crate::shared::{themes, ui};

struct Chosen(BubbleStyle);

impl Global for Chosen {}

/// Read the saved look into a global.
pub fn init(cx: &mut App) {
    let saved = themes::store_path()
        .and_then(|path| themes::read_key(&path, BUBBLE_SETTINGS_KEY))
        .map(|value| BubbleStyle::from_json(&value))
        .unwrap_or_default();
    cx.set_global(Chosen(saved));
}

/// The look in use; the default (the bubble as it first came) until
/// [`init`] (tests).
pub fn current(cx: &App) -> BubbleStyle {
    cx.try_global::<Chosen>()
        .map(|chosen| chosen.0)
        .unwrap_or_default()
}

/// Use and save `style`; every bubble (and the page's preview) follows at
/// once.
pub fn set(style: BubbleStyle, cx: &mut App) {
    if let Some(path) = themes::store_path()
        && let Err(err) = themes::write_key(&path, BUBBLE_SETTINGS_KEY, style.to_json())
    {
        eprintln!("gentle-shell-gpui: could not save the dictation bubble's look: {err}");
    }
    cx.set_global(Chosen(style));
    cx.refresh_windows();
}

/// Change the look in use with `change` and save it, unless nothing
/// changed.
pub fn update(cx: &mut App, change: impl FnOnce(&mut BubbleStyle)) {
    let mut style = current(cx);
    change(&mut style);
    if style != current(cx) {
        set(style, cx);
    }
}

/// The look for a test, without writing the user's settings.
#[cfg(all(test, unix))]
pub fn set_for_test(style: BubbleStyle, cx: &mut App) {
    cx.set_global(Chosen(style));
}

/// The wave's color: the theme's accent (`petal`, the brand's live color),
/// or the custom color once one was picked.
pub fn color(style: &BubbleStyle) -> Hsla {
    match (style.color, style.custom_color) {
        (BubbleColor::Custom, Some(color)) => rgb(color).into(),
        _ => ui::petal(),
    }
}

/// Pick `color` as the custom color (its alpha dropped) and use it.
pub fn pick_color(color: Hsla, cx: &mut App) {
    let picked = crate::shared::panel_borders::to_rgb(color);
    update(cx, |style| {
        style.color = BubbleColor::Custom;
        style.custom_color = Some(picked);
    });
}
