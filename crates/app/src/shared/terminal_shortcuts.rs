//! "Shortcuts in terminal" (Configuration › Keyboard, and the title bar's
//! chip): Terminal first or App first for a focused terminal, for the current
//! run only (never saved: every start is App first), and the once-a-run note
//! that a terminal lost an app shortcut to the app.

use std::sync::atomic::{AtomicBool, Ordering};

use gentle_core::terminal_shortcuts::Policy;
use gpui_kit::{App, Global};

/// The run's choice, and whether the workspace's frame last saw the keyboard
/// in a terminal pane.
#[derive(Clone, Copy)]
struct Choice {
    policy: Policy,
    keyboard_in_terminal: bool,
}

impl Global for Choice {}

impl Choice {
    const APP_FIRST: Self = Self {
        policy: Policy::AppFirst,
        keyboard_in_terminal: false,
    };
}

/// The policy in use: App first at every start, until it is chosen.
pub fn init(cx: &mut App) {
    cx.set_global(Choice::APP_FIRST);
}

/// The policy in use; without [`init`] (tests): App first.
pub fn current(cx: &App) -> Policy {
    cx.try_global::<Choice>()
        .map_or(Policy::default(), |c| c.policy)
}

/// Choose the policy for this run (not saved), then bind the keymap again
/// (from the keymap read last, no disk) so every terminal's cover of the
/// app's shortcuts moves at once.
pub fn set(policy: Policy, cx: &mut App) {
    let keyboard_in_terminal = cx
        .try_global::<Choice>()
        .is_some_and(|c| c.keyboard_in_terminal);
    cx.set_global(Choice {
        policy,
        keyboard_in_terminal,
    });
    crate::app::rebind_keys(cx);
    cx.refresh_windows();
}

/// Whether a terminal pane has the keyboard, as the workspace's frame sees
/// it on each frame. The keyboard leaving the terminals ends Terminal first,
/// so the app's shortcuts run again; the change waits for the frame, which
/// is already drawing the chip.
pub fn keyboard_in_terminal(inside: bool, cx: &mut App) {
    let was = cx
        .try_global::<Choice>()
        .copied()
        .unwrap_or(Choice::APP_FIRST);
    if was.keyboard_in_terminal == inside {
        return;
    }
    cx.set_global(Choice {
        keyboard_in_terminal: inside,
        ..was
    });
    if !inside && was.policy == Policy::TerminalFirst {
        cx.defer(|cx| set(Policy::AppFirst, cx));
    }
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
