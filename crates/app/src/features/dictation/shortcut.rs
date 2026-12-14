//! The composer's dictation shortcut: its keys and mode (Toggle or Hold),
//! saved in the app's `settings.json`
//! (`gentle_core::dictation::SHORTCUT_SETTINGS_KEY`). It is the app's own
//! key, not the server's: the composer matches it ahead of the keymap
//! while it has the focus, so keys any binding runs are refused when
//! recorded, and the page warns when a later binding takes them.

use gentle_core::dictation::{DictationShortcut, ShortcutRefusal, shortcut_refusal};
use gentle_core::keymap;
use gpui_kit::{App, Global, Keystroke, OperatingSystem};

use crate::shared::{language, ui};

struct Chosen(DictationShortcut);

impl Global for Chosen {}

/// Read the saved shortcut into a global, and the bubble's look
/// (`super::look`) and the composer's engine (`super::engine`) with it:
/// what the app keeps of dictation, read at start.
pub fn init(cx: &mut App) {
    super::look::init(cx);
    super::engine::init(cx);
    let saved = crate::shared::themes::store_path()
        .and_then(|path| {
            crate::shared::themes::read_key(&path, gentle_core::dictation::SHORTCUT_SETTINGS_KEY)
        })
        .map(|value| DictationShortcut::from_json(&value))
        .unwrap_or_default();
    cx.set_global(Chosen(saved));
}

/// The shortcut in use; the default until [`init`] (tests).
pub fn current(cx: &App) -> DictationShortcut {
    cx.try_global::<Chosen>()
        .map(|chosen| chosen.0.clone())
        .unwrap_or_default()
}

/// Use and save `shortcut`; every composer's hints follow at once.
pub fn set(shortcut: DictationShortcut, cx: &mut App) {
    if let Some(path) = crate::shared::themes::store_path()
        && let Err(err) = crate::shared::themes::write_key(
            &path,
            gentle_core::dictation::SHORTCUT_SETTINGS_KEY,
            shortcut.to_json(),
        )
    {
        eprintln!("gentle-shell-gpui: could not save the dictation shortcut: {err}");
    }
    cx.set_global(Chosen(shortcut));
    cx.refresh_windows();
}

/// The shortcut for a test, without writing the user's settings.
#[cfg(all(test, unix))]
pub fn set_for_test(shortcut: DictationShortcut, cx: &mut App) {
    cx.set_global(Chosen(shortcut));
}

/// `key` as the shortcut's keys are written (`cmd-` for ⌘ or Super).
pub fn stroke(key: &Keystroke) -> String {
    key.unparse(OperatingSystem::Mac)
}

/// The shortcut's keys as hints show them (`⌃⇧Space`, `Ctrl+Shift+Space`).
pub fn keys_text(shortcut: &DictationShortcut) -> String {
    ui::keys_text(&shortcut.keys)
}

/// Why `keys` can't be the shortcut with the keymap bound now (the user's
/// `keymap.json` included) and its leader; `None` when they can.
pub fn refusal(keys: &str, cx: &App) -> Option<ShortcutRefusal> {
    let live = crate::app::live_keymap(cx);
    let bound = keymap::bound_now(&live.defaults, &live.user);
    shortcut_refusal(keys, &bound, crate::app::leader(cx).as_deref())
}

/// Why `keys` were refused, in a sentence.
pub fn refusal_text(keys: &str, refusal: &ShortcutRefusal, cx: &App) -> String {
    let key = match refusal {
        ShortcutRefusal::NotOneChord => "settings.dictation.shortcut.not_one_chord",
        ShortcutRefusal::NeedsModifier => "settings.dictation.shortcut.needs_modifier",
        ShortcutRefusal::Leader => "settings.dictation.shortcut.leader",
        ShortcutRefusal::Taken(_) => "settings.dictation.shortcut.taken",
    };
    language::text(cx, key)
        .replace("{keys}", &ui::keys_text(keys))
        .replace("{actions}", &taken_actions(refusal, cx))
}

/// What the keys run now, by each action's title, when they are taken.
pub fn taken_actions(refusal: &ShortcutRefusal, cx: &App) -> String {
    let ShortcutRefusal::Taken(bound) = refusal else {
        return String::new();
    };
    let mut titles: Vec<String> = Vec::new();
    for binding in bound {
        let title = language::text_or(
            cx,
            &keymap::action_text_key(&binding.action),
            &keymap::action_label(&binding.action),
        );
        if !titles.contains(&title) {
            titles.push(title);
        }
    }
    titles.join(", ")
}
