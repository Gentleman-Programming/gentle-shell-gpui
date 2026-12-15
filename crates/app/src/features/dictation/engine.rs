//! Which engine the composer's mic uses, as chosen in Configuration ›
//! Dictation › Input (`gentle_core::voice::ComposerEngine`): Gentle Shell's
//! voice (the default) or this machine's GPU through its server. Saved in
//! the app's `settings.json`
//! (`gentle_core::voice::COMPOSER_ENGINE_SETTINGS_KEY`); every tab follows
//! a change at once (`ComposerEngineChoice` is a global they observe).

use gentle_core::voice::{COMPOSER_ENGINE_SETTINGS_KEY, ComposerEngine};
use gpui_kit::{App, Global};

use crate::shared::themes;

/// The engine in use, as a global the tabs observe.
pub struct ComposerEngineChoice(ComposerEngine);

impl Global for ComposerEngineChoice {}

/// Read the saved engine into the global.
pub fn init(cx: &mut App) {
    let saved = themes::store_path()
        .and_then(|path| themes::read_key(&path, COMPOSER_ENGINE_SETTINGS_KEY))
        .map(|value| ComposerEngine::from_json(&value))
        .unwrap_or_default();
    cx.set_global(ComposerEngineChoice(saved));
}

/// The engine in use; Gentle Shell's voice until [`init`] (tests) or a
/// choice.
pub fn current(cx: &App) -> ComposerEngine {
    cx.try_global::<ComposerEngineChoice>()
        .map(|chosen| chosen.0)
        .unwrap_or_default()
}

/// Use and save `engine`; every tab's mic follows at once.
pub fn set(engine: ComposerEngine, cx: &mut App) {
    if let Some(path) = themes::store_path()
        && let Err(err) = themes::write_key(&path, COMPOSER_ENGINE_SETTINGS_KEY, engine.to_json())
    {
        eprintln!("gentle-shell-gpui: could not save the composer's dictation engine: {err}");
    }
    cx.set_global(ComposerEngineChoice(engine));
    cx.refresh_windows();
}

/// The engine for a test, without writing the user's settings.
#[cfg(test)]
pub fn set_for_test(engine: ComposerEngine, cx: &mut App) {
    cx.set_global(ComposerEngineChoice(engine));
}
