//! How the composer's voice toggle records from its keys (`ToggleVoice`,
//! bound in the keymap like any other action): Toggle (a press starts, the
//! next stops) or Hold (letting go stops), saved in the app's
//! `settings.json` (`gentle_core::dictation::KEY_MODE_SETTINGS_KEY`). A
//! file an older app wrote keeps the mode of the shortcut it recorded
//! (`gentle_core::dictation::SHORTCUT_SETTINGS_KEY`); its keys are ignored.

use gentle_core::dictation::{KEY_MODE_SETTINGS_KEY, SHORTCUT_SETTINGS_KEY, ShortcutMode};
use gpui_kit::{App, Global};

use crate::shared::themes;

struct Chosen(ShortcutMode);

impl Global for Chosen {}

/// Read the saved mode into a global, and the bubble's look
/// (`super::look`) and the composer's engine (`super::engine`) with it:
/// what the app keeps of dictation, read at start.
pub fn init(cx: &mut App) {
    super::look::init(cx);
    super::engine::init(cx);
    let path = themes::store_path();
    let read = |key: &str| path.as_ref().and_then(|path| themes::read_key(path, key));
    let saved = ShortcutMode::saved(
        read(KEY_MODE_SETTINGS_KEY).as_ref(),
        read(SHORTCUT_SETTINGS_KEY).as_ref(),
    );
    cx.set_global(Chosen(saved));
}

/// The mode in use; Toggle until [`init`] (tests) or a choice.
pub fn current(cx: &App) -> ShortcutMode {
    cx.try_global::<Chosen>()
        .map(|chosen| chosen.0)
        .unwrap_or_default()
}

/// Use and save `mode`; every composer's keys and hints follow at once.
pub fn set(mode: ShortcutMode, cx: &mut App) {
    if let Some(path) = themes::store_path()
        && let Err(err) = themes::write_key(&path, KEY_MODE_SETTINGS_KEY, mode.to_json())
    {
        eprintln!("gentle-shell-gpui: could not save the dictation keys' mode: {err}");
    }
    cx.set_global(Chosen(mode));
    cx.refresh_windows();
}

/// The mode for a test, without writing the user's settings.
#[cfg(test)]
pub fn set_for_test(mode: ShortcutMode, cx: &mut App) {
    cx.set_global(Chosen(mode));
}
