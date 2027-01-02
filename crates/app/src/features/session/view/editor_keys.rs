//! The composer's configurable editing actions.

use gpui_kit::*;

use crate::features::session::{
    ClearComposer, DeleteToLineEnd, DeleteToLineStart, EditQueued, NextPrompt, PreviousPrompt,
    ScrollToEnd, ScrollToStart, SessionView, ToggleThinking,
};

/// The session's chords that act on the conversation, not on the
/// composer's text: they go on as actions, and win over the text field's
/// own keys for the same chord (it moves its caret on ctrl-home and
/// ctrl-end).
macro_rules! conversation_chords {
    () => {
        [
            ScrollToStart.name(),
            ScrollToEnd.name(),
            PreviousPrompt.name(),
            NextPrompt.name(),
            ToggleThinking.name(),
            EditQueued.name(),
        ]
    };
}

impl SessionView {
    /// Resolve against the live keymap before the interrupt and input intercept
    /// the chord. Other bindings (including the palette) keep their priority.
    pub(in crate::features::session) fn composer_edit_key(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.composer.focus_handle(cx).is_focused(window) || window.has_pending_keystrokes() {
            return false;
        }
        let conversation = conversation_chords!();
        let action = {
            let map = cx.key_bindings();
            let map = map.borrow();
            let (bindings, pending) =
                map.bindings_for_input(std::slice::from_ref(keystroke), &window.context_stack());
            if pending {
                return false;
            }
            let first_binding = bindings.first();
            let first = first_binding.map(|binding| binding.action().name());
            // User-assigned input actions must not be displaced by editor defaults.
            if first.is_some_and(|name| name.starts_with("input::"))
                && first_binding.is_some_and(|binding| crate::app::is_user_binding(binding, cx))
            {
                return false;
            }
            // The focused input's default bindings otherwise mask session
            // bindings. Explicit user bindings take priority over defaults.
            if first.is_some_and(|name| name.starts_with("input::")) {
                if let Some(binding) = bindings
                    .iter()
                    .find(|binding| crate::app::is_user_binding(binding, cx))
                {
                    Some((binding.action().boxed_clone(), true))
                } else {
                    bindings
                        .iter()
                        .find(|binding| {
                            [
                                DeleteToLineStart.name(),
                                DeleteToLineEnd.name(),
                                ClearComposer.name(),
                            ]
                            .iter()
                            .chain(conversation.iter())
                            .any(|name| *name == binding.action().name())
                        })
                        .map(|binding| (binding.action().boxed_clone(), false))
                }
            } else {
                // A conversation chord wins over a window-wide one on the same keys
                // (ctrl-t would open a tab), unless the user bound these keys himself.
                let user = bindings
                    .iter()
                    .find(|binding| crate::app::is_user_binding(binding, cx));
                user.or_else(|| {
                    bindings.iter().find(|binding| {
                        conversation
                            .iter()
                            .any(|name| *name == binding.action().name())
                    })
                })
                .or(first_binding)
                .map(|binding| (binding.action().boxed_clone(), false))
            }
        };
        let Some((action, dispatch)) = action else {
            return false;
        };
        let name = action.name();
        if name == ClearComposer.name()
            && self.composer.read(cx).is_copyable()
            && keystroke.key == "c"
            && keystroke.modifiers.control
            && !keystroke.modifiers.alt
            && !keystroke.modifiers.shift
            && !keystroke.modifiers.platform
            && !keystroke.modifiers.function
        {
            return false;
        }
        match Some(name) {
            Some(name) if name == DeleteToLineStart.name() => self.edit_composer("u", window, cx),
            Some(name) if name == DeleteToLineEnd.name() => self.edit_composer("k", window, cx),
            Some(name) if name == ClearComposer.name() => self.edit_composer("c", window, cx),
            _ if dispatch || conversation.contains(&name) => {
                window.dispatch_action(action, cx);
                true
            }
            _ => false,
        }
    }

    pub(in crate::features::session) fn delete_to_line_start(
        &mut self,
        _: &DeleteToLineStart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.edit_composer("u", window, cx) {
            cx.propagate();
        }
    }

    pub(in crate::features::session) fn delete_to_line_end(
        &mut self,
        _: &DeleteToLineEnd,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.edit_composer("k", window, cx) {
            cx.propagate();
        }
    }

    pub(in crate::features::session) fn clear_composer(
        &mut self,
        _: &ClearComposer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.edit_composer("c", window, cx) {
            cx.propagate();
        }
    }

    /// Ctrl+Home: the first line of the conversation.
    pub(in crate::features::session) fn scroll_to_start(
        &mut self,
        _: &ScrollToStart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.composer.focus_handle(cx).is_focused(window) {
            cx.propagate();
            return;
        }
        // A later jump retargets the page already in flight.
        self.live.glide = None;
        let waiting = self.history_page_pending();
        self.live.jump = None;
        // Row 0 is the list's header, above the first line.
        self.list.state().scroll_to(ListOffset {
            item_ix: 0,
            offset_in_item: px(0.),
        });
        // The start may lie in a page not loaded yet: the jump waits for it.
        if waiting || self.history_scroll(true, false, cx) {
            self.live.jump = Some(super::Jump::Start);
        }
    }

    /// Ctrl+End: the latest output.
    pub(in crate::features::session) fn scroll_to_end(
        &mut self,
        _: &ScrollToEnd,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.composer.focus_handle(cx).is_focused(window) {
            cx.propagate();
            return;
        }
        // A later jump retargets the page already in flight.
        self.live.glide = None;
        let waiting = self.history_page_pending();
        self.live.jump = None;
        self.list.scroll_to_end();
        // As a glide to the end lands: a newer page of history may follow.
        if waiting || self.history_scroll(false, true, cx) {
            self.live.jump = Some(super::Jump::End);
        }
    }

    /// Your next message up (or down) the conversation from the top of
    /// the pane: the list row a press goes to.
    fn prompt_row(&self, up: bool) -> Option<usize> {
        let top = self.list.state().logical_scroll_top().item_ix;
        let prompts = self
            .transcript
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| matches!(item, gentle_core::transcript::Item::User { .. }))
            .map(|(ix, _)| ix + 1);
        if up {
            prompts.filter(|row| *row < top).max()
        } else {
            prompts.filter(|row| *row > top).min()
        }
    }

    fn scroll_to_prompt(&mut self, up: bool) {
        // A glide in progress would pull the list back to its own target,
        // and a jump waiting for a page would land somewhere else.
        self.live.glide = None;
        self.live.jump = None;
        if let Some(row) = self.prompt_row(up) {
            self.list.state().scroll_to(ListOffset {
                item_ix: row,
                offset_in_item: px(0.),
            });
        }
    }

    /// Ctrl+Shift+Up: the previous message of yours, one per press.
    pub(in crate::features::session) fn previous_prompt(
        &mut self,
        _: &PreviousPrompt,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.composer.focus_handle(cx).is_focused(window) {
            cx.propagate();
            return;
        }
        self.scroll_to_prompt(true);
    }

    /// Ctrl+Shift+Down: the next message of yours, one per press.
    pub(in crate::features::session) fn next_prompt(
        &mut self,
        _: &NextPrompt,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.composer.focus_handle(cx).is_focused(window) {
            cx.propagate();
            return;
        }
        self.scroll_to_prompt(false);
    }

    /// Alt+Up: edit the message queued first, as clicking its row does.
    pub(in crate::features::session) fn edit_queued_first(
        &mut self,
        _: &EditQueued,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use gentle_core::message_queue::EditTarget;
        if !self.composer.focus_handle(cx).is_focused(window) {
            cx.propagate();
            return;
        }
        // As for its row: a stop takes the queue out already.
        let since = self.turn_since();
        let stopping = since.is_some() && self.live.stopping == since;
        let target = EditTarget::at(&self.activity.queue, 0);
        if let (Some(target), false) = (target, stopping) {
            self.edit_queued(target, cx);
        }
    }

    fn edit_composer(
        &mut self,
        operation: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.composer.focus_handle(cx).is_focused(window) {
            return false;
        }
        let (text, caret) = {
            let state = self.composer.read(cx);
            let text = state.value().to_string();
            (text, state.cursor())
        };
        let caret = caret.min(text.len());
        match operation {
            "u" => {
                let start = text[..caret].rfind('\n').map_or(0, |at| at + 1);
                if start == caret {
                    return true;
                }
                let text = format!("{}{}", &text[..start], &text[caret..]);
                self.set_composer_text(text, start, window, cx);
            }
            "k" => {
                let end = text[caret..].find('\n').map_or(text.len(), |at| caret + at);
                if end == caret {
                    return true;
                }
                let text = format!("{}{}", &text[..caret], &text[end..]);
                self.set_composer_text(text, caret, window, cx);
            }
            "c" => {
                if text.is_empty() {
                    return false;
                }
                self.set_composer_text(String::new(), 0, window, cx);
            }
            _ => unreachable!(),
        }
        cx.notify();
        true
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use gpui_kit::{
        AppContext as _, Entity, Focusable, KeyBinding, Keystroke, TestAppContext,
        VisualTestContext,
    };

    use crate::features::session::SessionView;

    /// A folder for a test's tab, named after the test so two tests never
    /// share one.
    fn folder(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gs-editor-keys-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A tab rooted at `cwd`, in a headless window that never starts a
    /// backend.
    fn tab(cx: &mut TestAppContext, cwd: PathBuf) -> (Entity<SessionView>, &mut VisualTestContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::app::bind_keys_from(gentle_core::keymap::Keymap::default(), cx);
            cx.set_reduce_motion(true);
        });
        let mut built = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| {
                let mut view = SessionView::new(cwd, None, window, cx, false);
                view.backend.started = true;
                view
            });
            built = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        });
        (built.expect("the tab was built"), cx)
    }

    /// Put `text` in the composer with the caret at byte `caret`, focused as
    /// typing it would leave it.
    fn type_now(view: &Entity<SessionView>, cx: &mut VisualTestContext, text: &str, caret: usize) {
        view.update_in(cx, |view, window, cx| {
            view.composer.update(cx, |state, cx| {
                state.focus(window, cx);
                state.set_value(text, window, cx);
                state.set_selected_range(caret..caret, cx);
            });
        });
    }

    /// A key dispatched as it is pressed.
    fn press(cx: &mut VisualTestContext, key: &str) {
        let keystroke = cx
            .update(|_, cx| Keystroke::parse_with_os(key, cx.platform_info().os))
            .expect("a keystroke");
        cx.update(|window, cx| window.dispatch_keystroke(keystroke, cx));
    }

    /// What the composer holds.
    fn composer_text(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> String {
        view.read_with(cx, |view, cx| view.composer.read(cx).value().to_string())
    }

    /// Where the composer's caret is, in bytes.
    fn caret(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> usize {
        view.read_with(cx, |view, cx| view.composer.read(cx).cursor())
    }

    #[gpui::test]
    fn ctrl_u_deletes_to_the_start_of_the_line(cx: &mut TestAppContext) {
        let dir = folder("ctrl-u");
        let (view, cx) = tab(cx, dir);
        type_now(&view, cx, "first\nsecond line", 10);
        press(cx, "ctrl-u");
        assert_eq!(composer_text(&view, cx), "first\nnd line");
        assert_eq!(caret(&view, cx), 6);

        type_now(&view, cx, "first\nsecond", 6);
        press(cx, "ctrl-u");
        assert_eq!(composer_text(&view, cx), "first\nsecond");
    }

    #[gpui::test]
    fn ctrl_k_deletes_to_the_end_of_the_line(cx: &mut TestAppContext) {
        let dir = folder("ctrl-k");
        let (view, cx) = tab(cx, dir);
        type_now(&view, cx, "first\nsecond line\nthird", 8);
        let key = if cfg!(target_os = "macos") {
            "ctrl-k"
        } else {
            "ctrl-shift-k"
        };
        press(cx, key);
        assert_eq!(composer_text(&view, cx), "first\nse\nthird");
        assert_eq!(caret(&view, cx), 8);

        type_now(&view, cx, "first\nsecond", 8);
        press(cx, key);
        assert_eq!(composer_text(&view, cx), "first\nse");
    }

    #[gpui::test]
    fn ctrl_c_clears_then_falls_to_the_interrupt(cx: &mut TestAppContext) {
        let dir = folder("ctrl-c");
        let (view, cx) = tab(cx, dir);
        type_now(&view, cx, "hello world", 5);
        press(cx, "ctrl-c");
        assert_eq!(composer_text(&view, cx), "");
        press(cx, "ctrl-c");
        assert_eq!(
            view.read_with(cx, |view, _| view.live.close_hints),
            1,
            "the press on the empty composer arms the interrupt's close hint"
        );
    }

    #[gpui::test]
    fn user_copy_binding_beats_default_line_deletion(cx: &mut TestAppContext) {
        let (view, cx) = tab(cx, std::env::temp_dir());
        cx.update(|_, cx| {
            crate::app::bind_keys_from(
                gentle_core::keymap::parse(
                    r#"{"bindings":[{"keys":"ctrl-shift-k","action":"input::Copy"}]}"#,
                ),
                cx,
            );
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("sentinel".into()));
        });
        type_now(&view, cx, "hello world", 5);
        view.update_in(cx, |view, _, cx| {
            view.composer
                .update(cx, |state, cx| state.set_selected_range(0..5, cx));
        });
        press(cx, "ctrl-shift-k");
        assert_eq!(composer_text(&view, cx), "hello world");
        assert_eq!(
            cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
                .as_deref(),
            Some("hello")
        );
    }

    #[gpui::test]
    fn user_select_all_binding_beats_default_line_deletion(cx: &mut TestAppContext) {
        let (view, cx) = tab(cx, std::env::temp_dir());
        let key = if cfg!(target_os = "macos") {
            "ctrl-k"
        } else {
            "ctrl-shift-k"
        };
        cx.update(|_, cx| {
            let file =
                format!(r#"{{"bindings":[{{"keys":"{key}","action":"input::SelectAll"}}]}}"#);
            let messages = crate::app::bind_keys_from(gentle_core::keymap::parse(&file), cx);
            assert!(
                messages
                    .iter()
                    .all(|message| !message.contains("unknown action")),
                "{messages:?}"
            );
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("sentinel".into()));
        });
        type_now(&view, cx, "hello world", 5);
        press(cx, key);
        assert_eq!(composer_text(&view, cx), "hello world");
        assert_eq!(
            view.read_with(cx, |view, cx| view.composer.read(cx).selected_range()),
            0..11
        );
        press(
            cx,
            if cfg!(target_os = "macos") {
                "cmd-c"
            } else {
                "ctrl-c"
            },
        );
        assert_eq!(composer_text(&view, cx), "hello world");
        assert_eq!(
            cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
                .as_deref(),
            Some("hello world")
        );
    }

    #[gpui::test]
    fn ctrl_c_user_select_all_overrides_interrupt(cx: &mut TestAppContext) {
        let (view, cx) = tab(cx, std::env::temp_dir());
        cx.update(|_, cx| {
            crate::app::bind_keys_from(
                gentle_core::keymap::parse(
                    r#"{"bindings":[{"keys":"ctrl-c","action":"input::SelectAll"}]}"#,
                ),
                cx,
            );
        });
        type_now(&view, cx, "hello world", 5);
        press(cx, "ctrl-c");
        assert_eq!(composer_text(&view, cx), "hello world");
        assert_eq!(
            view.read_with(cx, |view, cx| view.composer.read(cx).selected_range()),
            0..11
        );
        assert_eq!(view.read_with(cx, |view, _| view.live.close_hints), 0);
    }

    #[gpui::test]
    fn ctrl_c_user_unbinding_disables_clear_and_interrupt(cx: &mut TestAppContext) {
        let (view, cx) = tab(cx, std::env::temp_dir());
        cx.update(|_, cx| {
            crate::app::bind_keys_from(
                gentle_core::keymap::parse(r#"{"bindings":[{"keys":"ctrl-c","action":null}]}"#),
                cx,
            );
        });
        type_now(&view, cx, "hello world", 5);
        press(cx, "ctrl-c");
        assert_eq!(composer_text(&view, cx), "hello world");
        assert_eq!(view.read_with(cx, |view, _| view.live.close_hints), 0);
    }

    #[gpui::test]
    fn ctrl_c_contextual_unbinding_only_applies_in_its_context(cx: &mut TestAppContext) {
        let (view, cx) = tab(cx, std::env::temp_dir());
        for (context, expected) in [("Input", "hello world"), ("Terminal", "")] {
            cx.update(|_, cx| {
                let file = format!(
                    r#"{{"bindings":[{{"keys":"ctrl-c","action":null,"context":"{context}"}}]}}"#
                );
                crate::app::bind_keys_from(gentle_core::keymap::parse(&file), cx);
            });
            type_now(&view, cx, "hello world", 5);
            press(cx, "ctrl-c");
            assert_eq!(composer_text(&view, cx), expected, "{context}");
            assert_eq!(view.read_with(cx, |view, _| view.live.close_hints), 0);
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[gpui::test]
    fn ctrl_c_contextual_palette_wins_with_draft(cx: &mut TestAppContext) {
        let (view, cx) = tab(cx, std::env::temp_dir());
        let opened = std::rc::Rc::new(std::cell::Cell::new(0));
        let observed = opened.clone();
        cx.update(|_, cx| {
            let messages = crate::app::bind_keys_from(
                gentle_core::keymap::parse(r#"{"bindings":[{"keys":"ctrl-c","action":"gentle::OpenPalette","context":"GentleSession"}]}"#),
                cx,
            );
            assert!(messages.iter().all(|message| !message.contains("unknown action")), "{messages:?}");
            cx.on_action(move |_: &crate::features::workspace::OpenPalette, _| observed.set(observed.get() + 1));
        });
        type_now(&view, cx, "hello world", 5);
        press(cx, "ctrl-c");
        assert_eq!(opened.get(), 1);
        assert_eq!(composer_text(&view, cx), "hello world");
        assert_eq!(view.read_with(cx, |view, _| view.live.stopping), None);
        assert_eq!(view.read_with(cx, |view, _| view.live.close_hints), 0);
        assert!(view.read_with(cx, |view, _| view.live.double_interrupt.armed().is_none()));
    }

    #[gpui::test]
    fn ctrl_c_custom_clear_clears_selected_draft(cx: &mut TestAppContext) {
        let (view, cx) = tab(cx, std::env::temp_dir());
        cx.update(|_, cx| {
            let messages = crate::app::bind_keys_from(
                gentle_core::keymap::parse(
                    r#"{"bindings":[{"keys":"ctrl-alt-c","action":"session::ClearComposer"}]}"#,
                ),
                cx,
            );
            assert!(
                messages
                    .iter()
                    .all(|message| !message.contains("unknown action")),
                "{messages:?}"
            );
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("sentinel".into()));
        });
        type_now(&view, cx, "hello world", 5);
        view.update_in(cx, |view, _, cx| {
            view.composer
                .update(cx, |state, cx| state.set_selected_range(0..5, cx));
        });
        press(cx, "ctrl-alt-c");
        assert_eq!(composer_text(&view, cx), "");
        assert_eq!(
            cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
                .as_deref(),
            Some("sentinel")
        );
        assert_eq!(view.read_with(cx, |view, _| view.live.close_hints), 0);
    }

    #[gpui::test]
    fn ctrl_c_user_binding_wins_with_empty_composer_and_running_turn(cx: &mut TestAppContext) {
        let (view, cx) = tab(cx, std::env::temp_dir());
        let opened = std::rc::Rc::new(std::cell::Cell::new(0));
        let observed = opened.clone();
        cx.update(|_, cx| {
            crate::app::bind_keys_from(
                gentle_core::keymap::parse(
                    r#"{"bindings":[{"keys":"ctrl-c","action":"gentle::OpenPalette"}]}"#,
                ),
                cx,
            );
            cx.on_action(move |_: &crate::features::workspace::OpenPalette, _| {
                observed.set(observed.get() + 1)
            });
        });
        type_now(&view, cx, "", 0);
        press(cx, "ctrl-c");
        assert_eq!(opened.get(), 1);
        assert_eq!(composer_text(&view, cx), "");
        assert_eq!(view.read_with(cx, |view, _| view.live.close_hints), 0);

        view.update(cx, |view, cx| {
            view.transcript.running = true;
            view.sync_view(cx);
        });
        type_now(&view, cx, "", 0);
        press(cx, "ctrl-c");
        assert_eq!(opened.get(), 2);
        assert_eq!(composer_text(&view, cx), "");
        assert_eq!(view.read_with(cx, |view, _| view.live.stopping), None);
        assert_eq!(view.read_with(cx, |view, _| view.live.close_hints), 0);
    }

    #[gpui::test]
    fn ctrl_c_user_binding_only_applies_in_its_context(cx: &mut TestAppContext) {
        let (view, cx) = tab(cx, std::env::temp_dir());
        cx.update(|_, cx| {
            crate::app::bind_keys_from(
                gentle_core::keymap::parse(r#"{"bindings":[{"keys":"ctrl-c","action":"input::SelectAll","context":"Input"}]}"#),
                cx,
            );
        });
        type_now(&view, cx, "hello world", 5);
        press(cx, "ctrl-c");
        assert_eq!(composer_text(&view, cx), "hello world");
        assert_eq!(
            view.read_with(cx, |view, cx| view.composer.read(cx).selected_range()),
            0..11
        );
        assert_eq!(view.read_with(cx, |view, _| view.live.close_hints), 0);

        cx.update(|_, cx| {
            crate::app::bind_keys_from(
                gentle_core::keymap::parse(r#"{"bindings":[{"keys":"ctrl-c","action":"input::SelectAll","context":"Terminal"}]}"#),
                cx,
            );
        });
        type_now(&view, cx, "hello world", 5);
        press(cx, "ctrl-c");
        assert_eq!(composer_text(&view, cx), "");
        assert_eq!(view.read_with(cx, |view, _| view.live.close_hints), 0);
    }

    #[gpui::test]
    fn ctrl_c_pending_sequences_reach_their_action(cx: &mut TestAppContext) {
        let (view, cx) = tab(cx, std::env::temp_dir());
        let opened = std::rc::Rc::new(std::cell::Cell::new(0));
        let observed = opened.clone();
        cx.update(|_, cx| {
            crate::app::bind_keys_from(
                gentle_core::keymap::parse(
                    r#"{"bindings":[{"keys":"ctrl-c ctrl-alt-y","action":"gentle::OpenPalette"},{"keys":"ctrl-x ctrl-c","action":"gentle::OpenPalette"}]}"#,
                ),
                cx,
            );
            cx.on_action(move |_: &crate::features::workspace::OpenPalette, _| observed.set(observed.get() + 1));
        });
        type_now(&view, cx, "hello world", 5);
        press(cx, "ctrl-c");
        press(cx, "ctrl-alt-y");
        assert_eq!(opened.get(), 1);
        assert_eq!(composer_text(&view, cx), "hello world");
        press(cx, "ctrl-x");
        press(cx, "ctrl-c");
        assert_eq!(opened.get(), 2);
        assert_eq!(composer_text(&view, cx), "hello world");
        assert_eq!(view.read_with(cx, |view, _| view.live.close_hints), 0);
    }

    #[gpui::test]
    fn a_selected_composer_keeps_ctrl_c_for_copy(cx: &mut TestAppContext) {
        let dir = folder("ctrl-c-copy");
        let (view, cx) = tab(cx, dir);
        type_now(&view, cx, "hello world", 5);
        view.update_in(cx, |view, _, cx| {
            view.composer
                .update(cx, |state, cx| state.set_selected_range(0..5, cx));
        });
        press(cx, "ctrl-c");
        assert_eq!(composer_text(&view, cx), "hello world");
    }

    #[cfg(not(target_os = "macos"))]
    #[gpui::test]
    fn ctrl_k_dispatches_palette_without_editing_composer(cx: &mut TestAppContext) {
        let dir = folder("palette");
        let (view, cx) = tab(cx, dir);
        let opened = std::rc::Rc::new(std::cell::Cell::new(false));
        let observed = opened.clone();
        cx.update(|_, cx| {
            cx.on_action(move |_: &crate::features::workspace::OpenPalette, _| observed.set(true));
        });
        type_now(&view, cx, "abcdef", 3);
        press(cx, "ctrl-k");
        assert!(opened.get());
        assert_eq!(composer_text(&view, cx), "abcdef");
    }

    fn pending_palette_sequence(cx: &mut TestAppContext, action: &str, standalone: &str) {
        let (view, cx) = tab(cx, std::env::temp_dir());
        let opened = std::rc::Rc::new(std::cell::Cell::new(false));
        let observed = opened.clone();
        cx.update(|_, cx| {
            let file = format!(
                r#"{{"bindings":[{{"keys":"ctrl-alt-y","action":"{action}"}},{{"keys":"ctrl-x ctrl-alt-y","action":"gentle::OpenPalette"}}]}}"#
            );
            let messages = crate::app::bind_keys_from(gentle_core::keymap::parse(&file), cx);
            assert!(messages.is_empty(), "{messages:?}");
            cx.on_action(move |_: &crate::features::workspace::OpenPalette, _| observed.set(true));
        });
        type_now(&view, cx, "abcdef", 3);
        press(cx, "ctrl-alt-y");
        assert_eq!(composer_text(&view, cx), standalone);
        assert!(!opened.get());

        type_now(&view, cx, "abcdef", 3);
        press(cx, "ctrl-x");
        press(cx, "ctrl-alt-y");
        assert_eq!(composer_text(&view, cx), "abcdef");
        assert!(opened.get(), "the palette action should dispatch");
    }

    #[gpui::test]
    fn pending_palette_sequence_beats_delete_to_line_end(cx: &mut TestAppContext) {
        pending_palette_sequence(cx, "session::DeleteToLineEnd", "abc");
    }

    #[gpui::test]
    fn pending_palette_sequence_beats_delete_to_line_start(cx: &mut TestAppContext) {
        pending_palette_sequence(cx, "session::DeleteToLineStart", "def");
    }

    #[gpui::test]
    fn pending_palette_sequence_beats_clear_composer(cx: &mut TestAppContext) {
        pending_palette_sequence(cx, "session::ClearComposer", "");
    }

    #[gpui::test]
    fn keyboard_changes_rebind_all_three_actions(cx: &mut TestAppContext) {
        use gentle_core::keymap::{self, Edit};

        let dir = folder("rebind");
        let (view, cx) = tab(cx, dir);
        let mut file = String::new();
        for (action, key) in [
            ("session::DeleteToLineStart", "ctrl-a"),
            ("session::DeleteToLineEnd", "ctrl-alt-y"),
            ("session::ClearComposer", "ctrl-alt-c"),
        ] {
            let defaults = cx.update(|_, cx| crate::app::live_keymap(cx).defaults);
            file = keymap::edit(&file, action, &Edit::Change(key.into()), &defaults).unwrap();
        }
        cx.update(|_, cx| {
            let messages = crate::app::bind_keys_from(keymap::parse(&file), cx);
            assert!(messages.is_empty(), "{messages:?}");
        });
        type_now(&view, cx, "abcdef", 3);
        press(cx, "ctrl-a");
        assert_eq!(composer_text(&view, cx), "def");
        type_now(&view, cx, "abcdef", 3);
        press(cx, "ctrl-alt-y");
        assert_eq!(composer_text(&view, cx), "abc");
        type_now(&view, cx, "abcdef", 3);
        press(cx, "ctrl-alt-c");
        assert_eq!(composer_text(&view, cx), "");
        type_now(&view, cx, "abcdef", 3);
        press(cx, "ctrl-u");
        assert_eq!(composer_text(&view, cx), "abcdef");
    }

    #[gpui::test]
    fn the_chords_need_the_composer_focused(cx: &mut TestAppContext) {
        let dir = folder("unfocused");
        let (view, cx) = tab(cx, dir);
        view.update_in(cx, |view, window, cx| {
            view.composer
                .update(cx, |state, cx| state.set_value("kept", window, cx));
            view.dialog_input
                .read(cx)
                .focus_handle(cx)
                .focus(window, cx);
        });
        press(cx, "ctrl-u");
        assert_eq!(composer_text(&view, cx), "kept");
    }

    /// Show `items` in the transcript, laid out.
    fn conversation(
        view: &Entity<SessionView>,
        cx: &mut VisualTestContext,
        items: Vec<gentle_core::transcript::Item>,
    ) {
        view.update(cx, |view, cx| {
            view.transcript.items = items;
            view.sync_view(cx);
        });
        cx.run_until_parked();
    }

    fn user(text: &str) -> gentle_core::transcript::Item {
        gentle_core::transcript::Item::User {
            text: text.into(),
            images: Vec::new(),
        }
    }

    /// An answer long enough that its row is taller than the pane.
    fn answer(text: &str) -> gentle_core::transcript::Item {
        gentle_core::transcript::Item::Assistant {
            blocks: vec![gentle_core::transcript::Block::Text(text.repeat(200))],
            streaming: false,
            error: None,
        }
    }

    /// A finished answer that thought first.
    fn thought(text: &str, answer: &str) -> gentle_core::transcript::Item {
        gentle_core::transcript::Item::Assistant {
            blocks: vec![
                gentle_core::transcript::Block::Thinking(text.into()),
                gentle_core::transcript::Block::Text(answer.into()),
            ],
            streaming: false,
            error: None,
        }
    }

    /// The transcript row at the top of the pane.
    fn top_row(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> usize {
        cx.run_until_parked();
        view.read_with(cx, |view, _| view.list.state().logical_scroll_top().item_ix)
    }

    fn at_end(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> bool {
        cx.run_until_parked();
        view.read_with(cx, |view, _| view.list.at_bottom())
    }

    /// The dialog's field has the keyboard, not the composer.
    fn unfocus_composer(view: &Entity<SessionView>, cx: &mut VisualTestContext) {
        view.update_in(cx, |view, window, cx| {
            view.composer
                .update(cx, |state, cx| state.set_value("kept", window, cx));
            view.dialog_input
                .read(cx)
                .focus_handle(cx)
                .focus(window, cx);
        });
    }

    #[gpui::test]
    fn ctrl_home_and_ctrl_end_jump_to_the_transcript_edges(cx: &mut TestAppContext) {
        let dir = folder("edges");
        let (view, cx) = tab(cx, dir);
        let items: Vec<_> = (0..6)
            .flat_map(|n| {
                [
                    user(&format!("prompt {n}")),
                    answer("a line of the answer\n"),
                ]
            })
            .collect();
        conversation(&view, cx, items);
        type_now(&view, cx, "draft", 5);

        press(cx, "ctrl-end");
        assert!(at_end(&view, cx), "the last line");
        press(cx, "ctrl-home");
        assert_eq!(top_row(&view, cx), 0, "the first line");
        assert_eq!(composer_text(&view, cx), "draft");
        assert_eq!(
            caret(&view, cx),
            5,
            "the composer's own ctrl-home stays unused"
        );
        press(cx, "ctrl-end");
        assert!(at_end(&view, cx), "back to the last line");
    }

    #[gpui::test]
    fn ctrl_shift_arrows_step_from_prompt_to_prompt(cx: &mut TestAppContext) {
        let dir = folder("prompts");
        let (view, cx) = tab(cx, dir);
        conversation(
            &view,
            cx,
            vec![
                user("one"),
                answer("first answer\n"),
                user("two"),
                answer("second answer\n"),
                user("three"),
                answer("third answer\n"),
            ],
        );
        type_now(&view, cx, "", 0);
        press(cx, "ctrl-end");

        let mut up = Vec::new();
        for _ in 0..4 {
            press(cx, "ctrl-shift-up");
            up.push(top_row(&view, cx));
        }
        assert_eq!(
            up,
            [5, 3, 1, 1],
            "each press goes one prompt up, then stays"
        );

        press(cx, "ctrl-shift-down");
        assert_eq!(top_row(&view, cx), 3);
        press(cx, "ctrl-shift-down");
        assert_eq!(top_row(&view, cx), 5);
        press(cx, "ctrl-shift-down");
        assert_eq!(top_row(&view, cx), 5, "no prompt past the last one");
    }

    #[gpui::test]
    fn shortcut_rebinding_keeps_composer_thinking_dispatch(cx: &mut TestAppContext) {
        use gentle_core::keymap::{self, DefaultKey, Edit};

        let (view, cx) = tab(cx, std::env::temp_dir());
        let mut defaults = cx.update(|_, cx| crate::app::live_keymap(cx).defaults);
        defaults.retain(|d| d.action != "gentle::NewTab");
        defaults.push(DefaultKey {
            keys: "ctrl-t".into(),
            action: "gentle::NewTab".into(),
            context: None,
        });
        let tabs = std::rc::Rc::new(std::cell::Cell::new(0));
        let opened = tabs.clone();
        cx.update(|_, cx| {
            cx.on_action(move |_: &crate::features::workspace::NewTab, _| {
                opened.set(opened.get() + 1)
            });
        });
        let bind = |file: &str, cx: &mut VisualTestContext| {
            cx.update(|_, cx| crate::app::bind_keys_from(keymap::parse(file), cx));
        };
        let file = keymap::edit(
            "",
            "gentle::NewTab",
            &Edit::Change("ctrl-l".into()),
            &defaults,
        )
        .unwrap();
        bind(&file, cx);
        conversation(&view, cx, vec![thought("plan", "first")]);
        type_now(&view, cx, "draft", 5);
        press(cx, "ctrl-t");
        assert_eq!(view.read_with(cx, |view, _| view.expanded.len()), 1);
        assert_eq!(tabs.get(), 0, "no tab from the composer");
        press(cx, "ctrl-l");
        assert_eq!(tabs.get(), 1, "the new keys open a tab");

        let reset = keymap::edit(&file, "gentle::NewTab", &Edit::Reset, &defaults).unwrap();
        bind(&reset, cx);
        type_now(&view, cx, "draft", 5);
        press(cx, "ctrl-l");
        assert_eq!(tabs.get(), 1, "reset takes the new keys back");
        press(cx, "ctrl-t");
        assert_eq!(view.read_with(cx, |view, _| view.expanded.len()), 0);
        press(cx, "ctrl-t");
        assert_eq!(
            view.read_with(cx, |view, _| view.expanded.len()),
            1,
            "reset keeps ctrl-t on thinking"
        );
    }

    /// A global unbind of ctrl-t, saved when unbinding New agent tab wrote
    /// it, unbinds the tab and not the composer's thinking blocks.
    #[gpui::test]
    fn a_saved_global_unbind_of_ctrl_t_keeps_thinking_in_the_composer(cx: &mut TestAppContext) {
        let (view, cx) = tab(cx, std::env::temp_dir());
        let file = gentle_core::keymap::parse(r#"{"bindings":[{"keys":"ctrl-t","action":null}]}"#);
        cx.update(|_, cx| crate::app::bind_keys_from(file, cx));
        conversation(&view, cx, vec![thought("plan", "first")]);
        type_now(&view, cx, "draft", 5);
        let warnings = cx.update(|_, cx| {
            crate::app::bind_keys_from(
                gentle_core::keymap::parse(r#"{"bindings":[{"keys":"ctrl-t","action":null}]}"#),
                cx,
            )
        });
        assert!(
            warnings.iter().all(|m| !m.contains("bound globally")),
            "a null written without a context is no contextual override: {warnings:?}"
        );
        press(cx, "ctrl-t");
        assert_eq!(
            view.read_with(cx, |view, _| view.expanded.len()),
            1,
            "the composer's chord stays the default"
        );
    }

    #[gpui::test]
    fn ctrl_t_expands_then_folds_every_thinking_block(cx: &mut TestAppContext) {
        let dir = folder("thinking");
        let (view, cx) = tab(cx, dir);
        conversation(
            &view,
            cx,
            vec![thought("plan", "first"), thought("more", "second")],
        );
        type_now(&view, cx, "draft", 5);
        let folded = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.expanded.len());
        assert_eq!(folded(cx), 0, "finished thoughts start folded");

        press(cx, "ctrl-t");
        assert_eq!(folded(cx), 2, "one press expands them all");
        press(cx, "ctrl-t");
        assert_eq!(folded(cx), 0, "the next press folds them all");
    }

    #[gpui::test]
    fn the_transcript_chords_need_the_composer_focused(cx: &mut TestAppContext) {
        let dir = folder("transcript-unfocused");
        let (view, cx) = tab(cx, dir);
        let mut items: Vec<_> = (0..5)
            .map(|n| {
                answer(&format!(
                    "answer {n}
"
                ))
            })
            .collect();
        items.push(thought("plan", "first"));
        items.push(user("later"));
        conversation(&view, cx, items);
        unfocus_composer(&view, cx);
        let before = top_row(&view, cx);
        assert!(before > 0, "the tab follows its tall tail");
        press(cx, "ctrl-home");
        assert_eq!(
            top_row(&view, cx),
            before,
            "ctrl-home stayed with the other field"
        );
        assert_eq!(composer_text(&view, cx), "kept");
        press(cx, "ctrl-t");
        assert_eq!(
            view.read_with(cx, |view, _| view.expanded.len()),
            0,
            "ctrl-t stayed with the other field"
        );
    }

    /// Where ctrl-t also opens a tab (off macOS, or with Ctrl as the
    /// command key), the composer's chord still folds thinking; any other
    /// focus keeps the tab.
    #[gpui::test]
    fn ctrl_t_in_the_composer_wins_over_a_new_tab(cx: &mut TestAppContext) {
        let dir = folder("ctrl-t-tab");
        let (view, cx) = tab(cx, dir);
        cx.update(|_, cx| {
            cx.bind_keys([KeyBinding::new(
                "ctrl-t",
                crate::features::workspace::NewTab,
                None,
            )]);
        });
        let tabs = std::rc::Rc::new(std::cell::Cell::new(0));
        let opened = tabs.clone();
        cx.update(|_, cx| {
            cx.on_action(move |_: &crate::features::workspace::NewTab, _| {
                opened.set(opened.get() + 1)
            });
        });
        conversation(&view, cx, vec![thought("plan", "first")]);
        type_now(&view, cx, "draft", 5);

        press(cx, "ctrl-t");
        assert_eq!(
            view.read_with(cx, |view, _| view.expanded.len()),
            1,
            "thinking expands"
        );
        assert_eq!(tabs.get(), 0, "no tab from the composer");

        unfocus_composer(&view, cx);
        press(cx, "ctrl-t");
        assert_eq!(tabs.get(), 1, "the keys go on to the tab");
    }

    #[gpui::test]
    fn ctrl_t_skips_empty_thoughts_and_reads_only_streaming_ones_as_live(cx: &mut TestAppContext) {
        use gentle_core::transcript::Block;
        let dir = folder("thinking-live");
        let (view, cx) = tab(cx, dir);
        let assistant = |blocks: Vec<Block>, streaming| gentle_core::transcript::Item::Assistant {
            blocks,
            streaming,
            error: None,
        };
        conversation(
            &view,
            cx,
            vec![
                // The empty thought shows nothing: it counts for nothing.
                assistant(
                    vec![
                        Block::Thinking(String::new()),
                        Block::Thinking("plan".into()),
                        Block::Text("first".into()),
                    ],
                    false,
                ),
                thought("second", "still here"),
                // Streaming: its thought reads along, so it is open.
                assistant(vec![Block::Thinking("live".into())], true),
            ],
        );
        type_now(&view, cx, "draft", 5);
        let folded = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.expanded.len());

        press(cx, "ctrl-t");
        assert_eq!(
            folded(cx),
            2,
            "the two finished thoughts open; the live one and the empty one stay as they are"
        );
        press(cx, "ctrl-t");
        assert_eq!(
            folded(cx),
            1,
            "they fold again, and the live one folds with them"
        );
    }

    /// A click on the rail starts a glide that a keyboard jump cancels:
    /// otherwise the next frames would pull the list back to its target.
    #[gpui::test]
    fn the_keyboard_jumps_cancel_a_glide_in_progress(cx: &mut TestAppContext) {
        use crate::features::session::view::rail::Target;
        let dir = folder("glide");
        let (view, cx) = tab(cx, dir);
        let items: Vec<_> = (0..6)
            .flat_map(|n| [user(&format!("prompt {n}")), answer("line\n")])
            .collect();
        conversation(&view, cx, items);
        type_now(&view, cx, "draft", 5);
        let gliding =
            |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.live.glide.is_some());

        view.update(cx, |view, cx| {
            view.list.state().scroll_to(gpui_kit::ListOffset {
                item_ix: 6,
                offset_in_item: gpui_kit::px(0.),
            });
            view.start_glide(Target::End, cx);
        });
        assert!(gliding(cx));
        press(cx, "ctrl-home");
        assert!(!gliding(cx), "ctrl-home cancels the glide");

        view.update(cx, |view, cx| {
            view.list.state().scroll_to(gpui_kit::ListOffset {
                item_ix: 6,
                offset_in_item: gpui_kit::px(0.),
            });
            view.start_glide(Target::End, cx);
        });
        press(cx, "ctrl-shift-up");
        assert!(!gliding(cx), "the prompt chords cancel the glide");

        view.update(cx, |view, cx| {
            view.list.state().scroll_to(gpui_kit::ListOffset {
                item_ix: 6,
                offset_in_item: gpui_kit::px(0.),
            });
            view.start_glide(Target::Row(1), cx);
        });
        press(cx, "ctrl-end");
        assert!(!gliding(cx), "ctrl-end cancels the glide");
    }
}
