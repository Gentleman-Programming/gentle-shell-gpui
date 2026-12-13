//! The composer's take of `features::dictation` owned by this tab. Enter,
//! once recording, stops and transcribes, Enter while the text is on its
//! way does nothing, Esc cancels, and the text lands in the draft at the
//! cursor, never sent on its own. The composer's mic and Ctrl+Shift+Space
//! belong to the voice toggle (`super::voice`), so nothing here starts a
//! take.

use gentle_core::attachments::needs_lead;
use gentle_core::dictation::ShortcutMode;
use gpui_kit::*;

use super::SessionView;
use crate::features::dictation::{self, Deliver, TakeShown, shortcut};
use crate::shared::language;

impl SessionView {
    /// This tab's take, as the composer draws it.
    pub(super) fn dictation_take(&self, cx: &Context<Self>) -> Option<TakeShown> {
        dictation::get(cx)?.take_of(cx.entity_id())
    }

    /// Whether this tab's take records while the shortcut is held (Hold),
    /// so letting go stops it.
    pub(super) fn dictation_held(&self) -> bool {
        self.live.dictation_keys.holding()
    }

    /// How the shortcut stops this tab's take, for its bubble: let go of
    /// the keys held (Hold), press them again (Toggle), or press them (a
    /// take the mic button started in Hold).
    pub(super) fn dictation_stop_hint(&self, cx: &Context<Self>) -> String {
        let chosen = shortcut::current(cx);
        let key = if self.dictation_held() {
            "dictation.bubble.release"
        } else if chosen.mode == ShortcutMode::Hold {
            "dictation.bubble.press"
        } else {
            "dictation.bubble.press_again"
        };
        language::text(cx, key).replace("{keys}", &shortcut::keys_text(&chosen))
    }

    /// Enter (or Send) while this tab has a take: stop and transcribe while
    /// it records, nothing while its text is on its way; never send the
    /// draft meanwhile. Whether it took the key.
    pub(super) fn dictation_enter(&mut self, cx: &mut Context<Self>) -> bool {
        match self.dictation_take(cx) {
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
            cx.notify();
        }
        cancelled
    }

    /// Where this tab's take's text goes: into the draft at the cursor,
    /// once this tab's window can be updated. Nothing in the app starts a
    /// composer's take while the voice toggle owns the mic; tests still do.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn dictation_inbox(&self, cx: &mut Context<Self>) -> Deliver {
        let tab = cx.entity().downgrade();
        let window = self.window_handle;
        Box::new(move |text, cx| {
            let _ = window.update(cx, |_, window, cx| {
                let _ = tab.update(cx, |this, cx| this.insert_dictated(&text, window, cx));
            });
        })
    }

    /// Put dictated `text` in the draft at the cursor, spaced from the word
    /// before it; the draft stays a draft, to edit and send by hand.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn insert_dictated(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        self.composer.update(cx, |state, cx| {
            let value = state.value();
            let before = value[..state.cursor().min(value.len())].chars().next_back();
            let lead = if needs_lead(before) { " " } else { "" };
            state.insert(format!("{lead}{text}"), window, cx);
            state.focus(window, cx);
        });
        cx.notify();
    }
}
