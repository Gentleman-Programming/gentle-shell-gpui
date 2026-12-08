//! The composer's microphone: a take of `features::dictation` owned by this
//! tab. The mic button (or Enter, once recording) stops and transcribes,
//! Enter while the text is on its way does nothing, Esc cancels, and the
//! text lands in the draft at the cursor, never sent on its own.

use gentle_core::attachments::needs_lead;
use gpui_kit::*;

use super::SessionView;
use crate::features::dictation::{self, Deliver, TakeShown, Taker};

impl SessionView {
    /// This tab's take, as the composer draws it.
    pub(super) fn dictation_take(&self, cx: &Context<Self>) -> Option<TakeShown> {
        dictation::get(cx)?.take_of(cx.entity_id())
    }

    /// The mic button: start a take, or stop it and transcribe; nothing
    /// while its text is on its way or another tab records.
    pub(super) fn press_mic(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity_id();
        let deliver = self.dictation_inbox(cx);
        dictation::press(view, Taker::Composer(deliver), cx);
        self.focus_composer(window, cx);
        cx.notify();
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
    /// once this tab's window can be updated.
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
