//! "Shortcuts in terminal" (Configuration › Keyboard, and the title bar's
//! chip): Terminal first or App first for a focused terminal, for the current
//! run only (never saved: every start is App first), and the once-a-run note
//! that a terminal lost an app shortcut to the app.

use std::sync::atomic::{AtomicBool, Ordering};

use gentle_core::terminal_shortcuts::Policy;
use gpui_kit::{App, Global};

#[derive(Clone, Copy)]
struct Choice(Policy);

impl Global for Choice {}

/// The policy in use: App first at every start, until it is chosen.
pub fn init(cx: &mut App) {
    cx.set_global(Choice(Policy::default()));
}

/// The policy in use; without [`init`] (tests): App first.
pub fn current(cx: &App) -> Policy {
    cx.try_global::<Choice>().map_or(Policy::default(), |c| c.0)
}

/// Choose the policy for this run (not saved), then bind the keymap again
/// (from the keymap read last, no disk) so every terminal's cover of the
/// app's shortcuts moves at once.
pub fn set(policy: Policy, cx: &mut App) {
    cx.set_global(Choice(policy));
    crate::app::rebind_keys(cx);
    cx.refresh_windows();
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
