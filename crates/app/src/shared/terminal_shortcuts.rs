//! "All keys" (the title bar's chip, while a terminal pane has the
//! keyboard): Terminal first or App first for that terminal, the pane's own
//! choice, saved with the pane and kept however the focus moves. The
//! bindings are app-wide, so they follow the terminal pane that has the
//! keyboard ([`focused`]); with the once-a-run note that a terminal lost an
//! app shortcut to the app.

use std::sync::atomic::{AtomicBool, Ordering};

use gentle_core::terminal_shortcuts::Policy;
use gpui_kit::{App, Global};

/// The policy the bindings were made for: that of the terminal pane that
/// has the keyboard.
#[derive(Clone, Copy)]
struct Choice {
    policy: Policy,
}

impl Global for Choice {}

impl Choice {
    const APP_FIRST: Self = Self {
        policy: Policy::AppFirst,
    };
}

/// App first at every start, until a pane says otherwise.
pub fn init(cx: &mut App) {
    cx.set_global(Choice::APP_FIRST);
}

/// The policy the bindings were made for; without [`init`] (tests): App first.
pub fn current(cx: &App) -> Policy {
    cx.try_global::<Choice>()
        .map_or(Policy::default(), |c| c.policy)
}

/// Choose the policy, then bind the keymap again (from the keymap read last,
/// no disk) so every terminal's cover of the app's shortcuts moves at once.
pub fn set(policy: Policy, cx: &mut App) {
    cx.set_global(Choice { policy });
    crate::app::rebind_keys(cx);
    cx.refresh_windows();
}

/// The policy of the terminal pane that has the keyboard, as the workspace
/// sees it on each frame. A pane that loses the keyboard keeps its own
/// choice; nothing changes until another terminal pane has the keyboard
/// with another.
pub fn focused(policy: Policy, cx: &mut App) {
    if current(cx) == policy {
        return;
    }
    cx.defer(move |cx| set(policy, cx));
}

static CAPTURE_NOTED: AtomicBool = AtomicBool::new(false);

/// Whether an app shortcut taken from a terminal is still to be noted in this
/// run: true the first time only.
pub fn note_capture() -> bool {
    !CAPTURE_NOTED.swap(true, Ordering::Relaxed)
}

/// The run's note as not given yet, for a test.
#[cfg(all(test, unix))]
pub fn reset_capture() {
    CAPTURE_NOTED.store(false, Ordering::Relaxed);
}
