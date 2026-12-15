//! The composer's take of `features::dictation` owned by this tab: the
//! voice toggle's GPU engine (`super::voice` starts, stops and drops it).
//! Enter while its text is on its way does nothing, Esc cancels, and what
//! the take tells goes to the toggle's machine ([`SessionView::dictation_inbox`]),
//! whose transcript lands in the draft, never sent on its own.

use std::rc::Rc;

use gentle_core::dictation::ShortcutMode;
use gpui_kit::*;

use super::state::desktop::voice::HostAction;
use super::{CONTEXT, SessionView, ToggleVoice};
use crate::features::dictation::{self, Deliver, TakeShown, shortcut};
use crate::shared::{language, ui};

impl SessionView {
    /// This tab's take, as the composer draws it.
    pub(super) fn dictation_take(&self, cx: &Context<Self>) -> Option<TakeShown> {
        dictation::get(cx)?.take_of(cx.entity_id())
    }

    /// How the voice toggle's keys stop this tab's recording, for its
    /// bubble: let go of them while they are held (Hold), press them again
    /// (Toggle), or press them (Hold, a recording the mic or a tap
    /// started). Nothing when no keys run the toggle.
    pub(super) fn dictation_stop_hint(&self, cx: &Context<Self>) -> Option<String> {
        let key = if self.live.dictation_keys.holding() {
            "dictation.bubble.release"
        } else if shortcut::current(cx) == ShortcutMode::Hold {
            "dictation.bubble.press"
        } else {
            "dictation.bubble.press_again"
        };
        voice_stop_hint(key, cx)
    }

    /// Enter (or Send) while this tab has a take: the voice toggle's take
    /// is left to `submit`, which cuts it and sends the draft once its text
    /// lands; any other is stopped and transcribed while it records, and
    /// nothing happens while its text is on its way. Whether it took the
    /// key.
    pub(super) fn dictation_enter(&mut self, cx: &mut Context<Self>) -> bool {
        match self.dictation_take(cx) {
            // The voice toggle's own take: the send cuts it and submits once
            // its text lands (`submit`'s voice path).
            Some(TakeShown::Recording { .. }) if self.desktop.voice().recording() => false,
            Some(TakeShown::Recording { .. }) => {
                dictation::stop(cx);
                cx.notify();
                true
            }
            Some(TakeShown::Transcribing) => true,
            None => false,
        }
    }

    /// Esc while this tab records or awaits its text: drop the take,
    /// nothing sent or inserted (whether there was one).
    pub(super) fn dictation_escape(&mut self, cx: &mut Context<Self>) -> bool {
        let view = cx.entity_id();
        let cancelled = self.dictation_take(cx).is_some() && dictation::cancel_take(view, cx);
        if cancelled {
            // The voice toggle's machine follows: nothing is awaited.
            self.desktop.voice_host_accepted(HostAction::Cancel);
            self.voice_send_pending = false;
            cx.notify();
        }
        cancelled
    }

    /// Where what this tab's take tells goes: to the voice toggle's machine
    /// (`SessionView::host_voice_told`), once the take's update is done.
    pub(super) fn dictation_inbox(&self, cx: &mut Context<Self>) -> Deliver {
        let tab = cx.entity().downgrade();
        Rc::new(move |outcome, cx| {
            let _ = tab.update(cx, |this, cx| this.host_voice_told(outcome, cx));
        })
    }
}

/// The bubble's stop hint `key` (`dictation.bubble.*`) with the keys the
/// voice toggle (`ToggleVoice`) is bound to now; `None` when nothing binds
/// it.
pub(crate) fn voice_stop_hint(key: &'static str, cx: &App) -> Option<String> {
    let keys = ui::action_keys(&ToggleVoice, Some(CONTEXT), cx)?;
    Some(language::text(cx, key).replace("{keys}", &keys))
}
