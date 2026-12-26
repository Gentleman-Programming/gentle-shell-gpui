//! "Alt / Option is Meta" (Configuration › Keyboard): a global boolean saved
//! in the app's `settings.json` (`gentle_core::alt_meta::SETTINGS_KEY`), and
//! given to the terminal's key mapping.

use gentle_core::alt_meta::{AltMeta, SETTINGS_KEY};
use gpui_kit::{App, Global};

#[derive(Clone, Copy)]
struct Choice(AltMeta);

impl Global for Choice {}

/// Read the saved choice into a global and give it to the terminal's keys;
/// before any terminal gets a keystroke.
pub fn init(cx: &mut App) {
    let saved = crate::shared::themes::store_path()
        .and_then(|path| crate::shared::themes::read_key(&path, SETTINGS_KEY))
        .map(|value| AltMeta::from_json(&value))
        .unwrap_or_default();
    cx.set_global(Choice(saved));
    crate::features::terminal::set_alt_as_meta(saved.enabled);
}

/// Whether Alt / Option is Meta; without [`init`] (tests): off.
pub fn enabled(cx: &App) -> bool {
    cx.try_global::<Choice>()
        .is_some_and(|choice| choice.0.enabled)
}

/// Choose it for a test, without writing the user's settings.
#[cfg(test)]
pub fn set_for_test(enabled: bool, cx: &mut App) {
    cx.set_global(Choice(AltMeta { enabled }));
    crate::features::terminal::set_alt_as_meta(enabled);
}

/// Toggle and persist the choice; the next keystroke in a terminal follows it.
pub fn set_enabled(enabled: bool, cx: &mut App) {
    cx.set_global(Choice(AltMeta { enabled }));
    crate::features::terminal::set_alt_as_meta(enabled);
    if let Some(path) = crate::shared::themes::store_path()
        && let Err(err) =
            crate::shared::themes::write_key(&path, SETTINGS_KEY, AltMeta { enabled }.to_json())
    {
        eprintln!("gentle-shell-gpui: could not save the Alt / Option is Meta setting: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    /// Off until chosen; choosing it reaches the terminal's key mapping at
    /// once, on the thread that maps the keys.
    #[gpui::test]
    fn the_setting_reaches_the_terminal_keys(cx: &mut TestAppContext) {
        cx.update(|cx| {
            assert!(!enabled(cx));
            assert!(!crate::features::terminal::alt_as_meta());
            set_for_test(true, cx);
            assert!(enabled(cx));
            assert!(crate::features::terminal::alt_as_meta());
            set_for_test(false, cx);
            assert!(!enabled(cx));
            assert!(!crate::features::terminal::alt_as_meta());
        });
    }
}
