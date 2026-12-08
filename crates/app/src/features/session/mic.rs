//! The composer's microphone: a take of `features::dictation` owned by this
//! tab. The mic button (or Enter, once recording) stops and transcribes,
//! Enter while the text is on its way does nothing, Esc cancels, and the
//! text lands in the draft at the cursor, never sent on its own. The
//! dictation shortcut, while the composer has the focus, starts and stops
//! the same take: a press, then another (Toggle), or while it is held
//! (Hold).

use gentle_core::attachments::needs_lead;
use gentle_core::dictation::{ShortcutAct, ShortcutKeys, ShortcutMode, Take};
use gpui_kit::*;

use super::SessionView;
use crate::features::dictation::{self, Deliver, TakeShown, Taker, shortcut};
use crate::shared::language;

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

    /// This tab's take as a step of [`Take`], for the shortcut's rules
    /// (which only tell recording from awaiting, so the number is moot).
    fn dictation_step(&self, cx: &Context<Self>) -> Take {
        match self.dictation_take(cx) {
            None => Take::Idle,
            Some(TakeShown::Recording { .. }) => Take::Recording,
            Some(TakeShown::Transcribing) => Take::Transcribing(0),
        }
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

    /// A key going down in this tab, ahead of the composer: the dictation
    /// shortcut, while the composer has the focus, presses the mic (the
    /// same take: Toggle starts, then stops; Hold starts, and the release
    /// stops). Those keys never reach the composer; a key repeat, a take in
    /// another tab, its text on its way or an agent not ready for a draft
    /// do nothing else.
    pub(super) fn on_dictation_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let chosen = shortcut::current(cx);
        if !chosen.pressed_by(&shortcut::stroke(&event.keystroke))
            || !self.composer.focus_handle(cx).is_focused(window)
        {
            return;
        }
        cx.stop_propagation();
        let view = cx.entity_id();
        if dictation::get(cx).is_some_and(|d| d.busy_elsewhere(view)) {
            return;
        }
        let step = self.dictation_step(cx);
        match self
            .live
            .dictation_keys
            .down(chosen.mode, step, event.is_held)
        {
            ShortcutAct::Start => {
                let started = self.backend.is_ready() && {
                    let deliver = self.dictation_inbox(cx);
                    dictation::start(view, Taker::Composer(deliver), cx)
                };
                if !started {
                    self.live.dictation_keys = ShortcutKeys::default();
                }
            }
            ShortcutAct::Stop => dictation::stop(cx),
            ShortcutAct::Nothing => {}
        }
        cx.notify();
    }

    /// A key coming up in this tab: the shortcut's key stops a take it
    /// started by being held (Hold).
    pub(super) fn dictation_key_up(&mut self, event: &KeyUpEvent, cx: &mut Context<Self>) {
        if !shortcut::current(cx).released_by(&event.keystroke.key) {
            return;
        }
        let step = self.dictation_step(cx);
        if self.live.dictation_keys.up(step) == ShortcutAct::Stop {
            dictation::stop(cx);
            cx.notify();
        }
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
