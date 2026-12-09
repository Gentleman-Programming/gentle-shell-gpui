//! Whether selecting text copies it to the clipboard as soon as the mouse
//! button goes up (app-wide), saved in the app's `settings.json`
//! ([`SETTINGS_KEY`]). On by default.

use gpui_kit::{App, Global};

/// `false` turns copy on select off; missing (the default) leaves it on.
const SETTINGS_KEY: &str = "copyOnSelect";

struct CopyOnSelect(bool);

impl Global for CopyOnSelect {}

/// Read the saved choice (on when nothing is saved).
pub fn init(cx: &mut App) {
    let on = crate::shared::themes::store_path()
        .and_then(|path| crate::shared::themes::read_key(&path, SETTINGS_KEY))
        .and_then(|value| value.as_bool())
        .unwrap_or(true);
    cx.set_global(CopyOnSelect(on));
}

/// Whether a finished selection is copied.
pub fn enabled(cx: &App) -> bool {
    cx.try_global::<CopyOnSelect>().is_none_or(|c| c.0)
}

/// Turn copy on select on or off, and save it. Written at once (a click, a
/// small file), so writes can't land out of order.
pub fn set(on: bool, cx: &mut App) {
    cx.set_global(CopyOnSelect(on));
    if let Some(path) = crate::shared::themes::store_path()
        && let Err(err) = crate::shared::themes::write_key(&path, SETTINGS_KEY, on.into())
    {
        eprintln!("gentle-shell-gpui: could not save copy on select: {err}");
    }
}
