//! "Shortcuts in terminal" (Configuration › Keyboard): Terminal first or
//! App first for a focused terminal, saved in the app's `settings.json`
//! (`gentle_core::terminal_shortcuts::SETTINGS_KEY`), and the once-a-run
//! note that a terminal lost an app shortcut to the app.

use std::sync::atomic::{AtomicBool, Ordering};

use gentle_core::terminal_shortcuts::{Policy, SETTINGS_KEY};
use gpui_kit::{App, Global};

#[derive(Clone, Copy)]
struct Choice(Policy);

impl Global for Choice {}

/// Read the saved policy into a global; before the keymap is bound.
pub fn init(cx: &mut App) {
    let policy = crate::shared::themes::store_path()
        .and_then(|path| crate::shared::themes::read_key(&path, SETTINGS_KEY))
        .map(|value| Policy::from_json(&value))
        .unwrap_or_default();
    cx.set_global(Choice(policy));
}

/// The policy in use; without [`init`] (tests): Terminal first.
pub fn current(cx: &App) -> Policy {
    cx.try_global::<Choice>()
        .map_or(Policy::TerminalFirst, |c| c.0)
}

/// Choose and save the policy, then bind the keymap again (from the keymap
/// read last, no disk) so the terminals' cover of the app's shortcuts moves
/// at once.
pub fn set(policy: Policy, cx: &mut App) {
    cx.set_global(Choice(policy));
    if let Some(path) = crate::shared::themes::store_path()
        && let Err(err) = crate::shared::themes::write_key(&path, SETTINGS_KEY, policy.to_json())
    {
        eprintln!("gentle-shell-gpui: could not save the terminal shortcut policy: {err}");
    }
    crate::app::rebind_keys(cx);
    cx.refresh_windows();
}

/// The policy for a test, without writing the user's settings; binds the
/// keymap again as [`set`] does.
#[cfg(test)]
pub fn set_for_test(policy: Policy, cx: &mut App) {
    cx.set_global(Choice(policy));
    crate::app::rebind_keys(cx);
}

static CAPTURE_NOTED: AtomicBool = AtomicBool::new(false);

/// Whether an app shortcut taken from a terminal is still to be noted in this
/// run: true the first time only.
pub fn note_capture() -> bool {
    !CAPTURE_NOTED.swap(true, Ordering::Relaxed)
}

/// The run's note as not given yet, for a test.
#[cfg(test)]
pub fn reset_capture() {
    CAPTURE_NOTED.store(false, Ordering::Relaxed);
}
