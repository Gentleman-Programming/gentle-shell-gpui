//! Keymap pop-ups: a global boolean saved in the app's `settings.json`
//! (`keymapToasts`). Off, keymap problems still land in the notification
//! center; only the pop-up that stays until closed is skipped.

use gpui_kit::App;

/// Key of the app's `settings.json`.
pub const KEY: &str = "keymapToasts";

struct KeymapToasts(bool);

impl gpui_kit::Global for KeymapToasts {}

/// Read the saved choice: on unless the file says `false`.
pub fn init(cx: &mut App) {
    let saved = crate::shared::themes::store_path()
        .and_then(|path| crate::shared::themes::read_key(&path, KEY));
    cx.set_global(KeymapToasts(read(saved.as_ref())));
}

/// Whether keymap messages also show as a pop-up.
pub fn enabled(cx: &App) -> bool {
    cx.try_global::<KeymapToasts>()
        .is_none_or(|choice| choice.0)
}

/// The choice for a test, without writing the user's settings.
#[cfg(test)]
pub(crate) fn set_for_test(on: bool, cx: &mut App) {
    cx.set_global(KeymapToasts(on));
}

/// Toggle and persist the choice.
pub fn set_enabled(on: bool, cx: &mut App) {
    cx.set_global(KeymapToasts(on));
    if let Some(path) = crate::shared::themes::store_path()
        && let Err(err) = crate::shared::themes::write_key(&path, KEY, on.into())
    {
        eprintln!("gentle-shell-gpui: could not save the keymap pop-up setting: {err}");
    }
}

/// On by default: a missing value and anything that is not a boolean keep
/// the pop-up.
fn read(value: Option<&serde_json::Value>) -> bool {
    value.and_then(serde_json::Value::as_bool).unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_or_unreadable_keeps_the_popups_on() {
        assert!(read(None));
        assert!(read(Some(&serde_json::json!("no"))));
        assert!(read(Some(&serde_json::json!(0))));
        assert!(read(Some(&serde_json::json!(null))));
    }

    #[test]
    fn explicit_values_choose() {
        assert!(read(Some(&serde_json::json!(true))));
        assert!(!read(Some(&serde_json::json!(false))));
    }
}
