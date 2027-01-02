//! Desktop-only preference for the ring on session cards.
use gpui_kit::{App, Global};

use crate::shared::themes;

const KEY: &str = "commandCenterContextIndicator";

pub(super) struct Indicator(bool);

impl Global for Indicator {}

pub fn init(cx: &mut App) {
    let shown = themes::store_path()
        .and_then(|path| themes::read_key(&path, KEY))
        .and_then(|value| value.as_bool())
        .unwrap_or(true);
    cx.set_global(Indicator(shown));
}

pub fn shown(cx: &App) -> bool {
    cx.try_global::<Indicator>().is_none_or(|value| value.0)
}

pub fn set_shown(shown: bool, cx: &mut App) {
    cx.set_global(Indicator(shown));
    if let Some(path) = themes::store_path()
        && let Err(err) = themes::write_key(&path, KEY, shown.into())
    {
        eprintln!("gentle-shell-gpui: could not save Command center context indicator: {err}");
    }
}
