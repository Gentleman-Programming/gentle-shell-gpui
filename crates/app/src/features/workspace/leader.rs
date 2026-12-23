//! The ⌃Space leader: once the prefix is pressed it owns the sequence,
//! whatever view had focus (composer, Files, Changes, the canvas), so a lone
//! ⌃Space waits for the next key instead of timing out into that view. The
//! leader wins over a key of the focused view with the same keys (text
//! fields bind `ctrl-a`); pressing it twice runs that key's action. It
//! starts in a terminal whose pane keeps the app's shortcuts (all keys off):
//! a sequence runs the app's command, and the leader twice sends the shell
//! the keystroke. With all keys on every key there, the leader's included,
//! goes to the shell.
//! Esc cancels and gives focus back exactly as it was.

use super::*;
use crate::app::{leader, matches_leader, stroke_string as keystroke_string};
use crate::features::terminal;

/// Holds the leader's keystrokes and the key context they were started in,
/// independently of GPUI's timed pending input (which would replay the prefix
/// into a terminal after ~1 s).
pub(super) struct LeaderSelection {
    input: Vec<Keystroke>,
    context: Vec<KeyContext>,
}

pub(super) enum Choice {
    Keep,
    Cancel,
    Dispatch(Box<dyn Action>),
}

/// The window's keystroke interceptor: a leader pressed with no overlay open
/// and outside pane mode starts the guide, whatever has focus. An Esc pressed
/// while a screen is open is the screen's, whichever part of it handles it.
/// A chord the app takes in a terminal is noted here too
/// ([`Workspace::app_chord_in_terminal`]), where GPUI looks first.
pub(super) fn watch_leader_keys(weak: WeakEntity<Workspace>, cx: &mut App) -> Subscription {
    cx.intercept_keystrokes(move |event, window, cx| {
        let _ = weak.update(cx, |this, cx| {
            this.escape_over_screen(&event.keystroke, cx);
            this.app_chord_in_terminal(&event.keystroke, window, cx);
            this.leader_key(&event.keystroke, window, cx)
        });
    })
}

impl LeaderSelection {
    fn start(
        key: &Keystroke,
        leader: &str,
        context: Vec<KeyContext>,
        map: &Keymap,
    ) -> Option<Self> {
        if !matches_leader(key, leader) {
            return None;
        }
        let input = vec![key.clone()];
        let (_, pending) = map.bindings_for_input(&input, &context);
        pending.then_some(Self { input, context })
    }

    fn choose(&mut self, key: &Keystroke, map: &Keymap) -> Choice {
        if keystroke_string(key) == "escape" {
            return Choice::Cancel;
        }
        self.input.push(key.clone());
        let (bindings, pending) = map.bindings_for_input(&self.input, &self.context);
        if pending {
            return Choice::Keep;
        }
        if let Some(binding) = bindings.first() {
            return Choice::Dispatch(binding.action().boxed_clone());
        }
        self.input.pop();
        // The leader twice: what the leader alone runs in the view it
        // started from. A terminal encodes its keys itself, without a
        // binding, so it gets the leader keystroke to send to the shell.
        if self.input.len() == 1 && keystroke_string(&self.input[0]) == keystroke_string(key) {
            let (bindings, _) = map.bindings_for_input(&self.input, &self.context);
            if let Some(binding) = bindings.first() {
                return Choice::Dispatch(binding.action().boxed_clone());
            }
            if self
                .context
                .iter()
                .any(|c| c.contains(terminal::KEY_CONTEXT))
            {
                return Choice::Dispatch(Box::new(terminal::SendKeystroke(key.clone())));
            }
        }
        Choice::Keep
    }

    /// The which-key panel for the keys pressed so far.
    pub(super) fn hint(&self, map: &Keymap) -> Option<which_key::WhichKey> {
        which_key::sequence_hint(&self.input, &self.context, map)
    }
}

impl Workspace {
    /// With all keys off (the pane keeps the app's shortcuts), a key pressed while a
    /// terminal has the keyboard (the active pane's shell, or the floating
    /// shell shown) that is the first of an app binding the terminal does
    /// not cover: noted once a run, before GPUI runs the binding. Observing
    /// only: whether the action then runs (one that propagates, like Esc
    /// with no screen open, reaches the shell) is not this's to know.
    pub(super) fn app_chord_in_terminal(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use gpui_kit::NoAction;

        use gentle_core::terminal_shortcuts::{Policy, covers};

        if crate::shared::terminal_shortcuts::current(cx) != Policy::AppFirst
            || self.overlay.is_some()
            || !(self.terminal_owns_keys() || self.floating_terminal_visible())
            || key.key == "escape"
        {
            return;
        }
        let stroke = keystroke_string(key);
        let prefix = leader(cx);
        if covers(
            &stroke,
            Policy::AppFirst,
            cfg!(target_os = "macos"),
            prefix.as_deref(),
        ) {
            return;
        }
        let workspace = KeyBindingContextPredicate::parse("GentleWorkspace")
            .expect("the workspace's context parses");
        let keymap = cx.key_bindings();
        let bound = keymap.borrow();
        // One stroke only: the first of a sequence (⌃Space, a two-key
        // chord) reports nothing until the person has chosen a whole
        // binding.
        let binding = bound.bindings().rfind(|binding| {
            binding.keystrokes().len() == 1
                && binding
                    .predicate()
                    .is_none_or(|predicate| *predicate == workspace)
                && binding
                    .keystrokes()
                    .first()
                    .is_some_and(|first| keystroke_string(first.inner()) == stroke)
        });
        let binding = binding.filter(|binding| !binding.action().as_any().is::<NoAction>());
        let Some(binding) = binding else {
            return;
        };
        if !crate::shared::terminal_shortcuts::note_capture() {
            return;
        }
        let keys = binding
            .keystrokes()
            .iter()
            .map(|stroke| keystroke_string(stroke.inner()))
            .collect::<Vec<_>>()
            .join(" ");
        let (_, desktop) = crate::shared::command_key::current(cx);
        let action = binding.action().name().to_string();
        self.shortcut_captured(
            &gentle_core::command_key::display(&keys, desktop),
            &action,
            window,
            cx,
        );
    }

    /// Ends the guide. Esc and a choice both call this: `origin` (where focus
    /// was when the leader was pressed) takes it back, with no other change to
    /// that view, or the active pane when nothing was focused.
    pub(super) fn cancel_leader(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((origin, _)) = self.leader.take() {
            if self.pane_mode_focus.is_focused(window) {
                match origin {
                    Some(origin) => origin.focus(window, cx),
                    None => self.focus_active(window, cx),
                }
            }
            cx.notify();
        }
    }

    /// Native page focus is independent of GPUI's last focused editor. The
    /// leader pressed in a page starts from its *card*: the card takes GPUI
    /// focus, so the choice resolves in the card's real key context (user
    /// bindings with a context included) and Esc or the action returns there.
    #[cfg(any(target_os = "macos", test))]
    pub(super) fn start_browser_leader(
        &mut self,
        panel: &Entity<crate::features::browser::BrowserPanel>,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.leader.is_some() || self.pane_mode || self.overlay.is_some() {
            return false;
        }
        window.focus(&panel.read(cx).focus_handle(cx), cx);
        self.start_leader(key, window, cx)
    }

    pub(super) fn leader_key(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A choice for a pending leader, from the focus the guide parked on.
        if self.pane_mode_focus.is_focused(window)
            && let Some((_, selection)) = self.leader.as_mut()
        {
            let choice = selection.choose(key, &cx.key_bindings().borrow());
            match choice {
                Choice::Keep => cx.notify(),
                Choice::Cancel => self.cancel_leader(window, cx),
                Choice::Dispatch(action) => {
                    // Restore the original focus/scope before dispatch; an
                    // action may move focus elsewhere.
                    self.cancel_leader(window, cx);
                    // Parking focus can dismiss the workspace rename field.
                    // Its handle survives, but the action can no longer reach
                    // the empty workspace through it.
                    if self.tab().is_none()
                        && !window.is_action_available(action.as_ref(), cx)
                        && window.is_action_available_in(action.as_ref(), &self.focus, cx)
                    {
                        self.focus.focus(window, cx);
                    }
                    window.dispatch_action(action, cx);
                }
            }
            cx.stop_propagation();
            return;
        }
        if self.start_leader(key, window, cx) {
            cx.stop_propagation();
        }
    }

    /// The keyboard is on the active pane's own view, the workspace's frame
    /// or pane mode's frame: as [`Workspace::on_root_key_down`] sees it, a
    /// key there is that pane's.
    fn pane_or_frame_focused(&self, window: &Window, cx: &App) -> bool {
        self.focus.is_focused(window)
            || self.pane_mode_focus.is_focused(window)
            || self
                .focused_pane()
                .and_then(|id| self.panes.get(&id))
                .is_some_and(|pane| pane.item.focus.contains_focused(window, cx))
    }

    pub(super) fn start_leader(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.leader.is_some()
            || self.pane_mode
            || self.overlay.is_some()
            || self.floating_terminal_visible()
            // With all keys on, the shell of the active pane takes the leader
            // keystroke itself: while that pane or the workspace's frame has
            // the keyboard ([`Workspace::on_root_key_down`]), which forwards
            // it there. A sidebar focused, the guide opens.
            || (self.terminal_owns_keys()
                && self.pane_or_frame_focused(window, cx)
                && self.terminal_pane_policy()
                    == gentle_core::terminal_shortcuts::Policy::TerminalFirst)
            || window.has_pending_keystrokes()
        {
            return false;
        }
        // `"leader": null`: the keystroke reaches the focused view untouched.
        let Some(prefix) = leader(cx) else {
            return false;
        };
        let Some(selection) = LeaderSelection::start(
            key,
            &prefix,
            window.context_stack(),
            &cx.key_bindings().borrow(),
        ) else {
            return false;
        };
        self.leader = Some((window.focused(cx), selection));
        self.pane_mode_focus.focus(window, cx);
        cx.notify();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{Choice, LeaderSelection};
    use gentle_core::keymap::DEFAULT_LEADER;
    use gpui_kit::{Action as _, KeyBinding, Keymap, Keystroke, TestAppContext};

    /// The guide ignores GPUI's elapsed pending timeout: a choice after three
    /// seconds still dispatches, and only the configured prefix starts it.
    #[gpui::test]
    fn leader_guide_ignores_elapsed_timeout_and_resolves_the_choice(_cx: &mut TestAppContext) {
        let map = Keymap::new(vec![KeyBinding::new(
            "ctrl-a f",
            crate::features::workspace::FocusFiles,
            None,
        )]);
        let prefix = Keystroke::parse("ctrl-a").unwrap();
        assert!(LeaderSelection::start(&prefix, DEFAULT_LEADER, vec![], &map).is_none());
        let mut selection = LeaderSelection::start(&prefix, "ctrl-a", vec![], &map).unwrap();
        let Choice::Dispatch(action) = selection.choose(&Keystroke::parse("f").unwrap(), &map)
        else {
            panic!("the choice must dispatch");
        };
        assert_eq!(action.name(), crate::features::workspace::FocusFiles.name());
    }

    /// With App first (the default) the leader starts from a focused
    /// terminal: nothing covers its sequences there, so the prefix alone
    /// waits. With Terminal first the cover takes them, so the prefix alone
    /// is neither pending nor routed, and the keystroke goes to the shell.
    #[gpui::test]
    fn the_leader_starts_in_a_focused_terminal_unless_all_keys_go_to_it(cx: &mut TestAppContext) {
        use crate::features::terminal::KEY_CONTEXT;
        use gpui_kit::KeyContext;

        cx.update(gpui_kit::init);
        let messages =
            cx.update(|cx| crate::app::bind_keys_from(gentle_core::keymap::Keymap::default(), cx));
        assert!(messages.is_empty(), "{messages:?}");
        let workspace = KeyContext::parse("GentleWorkspace").unwrap();
        let terminal = vec![workspace.clone(), KeyContext::parse(KEY_CONTEXT).unwrap()];
        let prefix = Keystroke::parse(DEFAULT_LEADER).unwrap();
        cx.update(|cx| {
            let keymap = cx.key_bindings();
            let map = keymap.borrow();
            let (bindings, pending) =
                map.bindings_for_input(std::slice::from_ref(&prefix), &terminal);
            assert!(
                bindings.is_empty() && pending,
                "with App first the leader alone must wait in a terminal: {bindings:?} {pending}"
            );
            assert!(
                LeaderSelection::start(&prefix, DEFAULT_LEADER, terminal.clone(), &map).is_some(),
                "the leader starts in a focused terminal with App first"
            );
        });

        cx.update(|cx| {
            crate::shared::terminal_shortcuts::set(
                gentle_core::terminal_shortcuts::Policy::TerminalFirst,
                cx,
            );
        });
        let messages =
            cx.update(|cx| crate::app::bind_keys_from(gentle_core::keymap::Keymap::default(), cx));
        assert!(messages.is_empty(), "{messages:?}");
        cx.update(|cx| {
            let keymap = cx.key_bindings();
            let map = keymap.borrow();
            let (bindings, pending) =
                map.bindings_for_input(std::slice::from_ref(&prefix), &terminal);
            assert!(
                bindings.is_empty() && !pending,
                "with Terminal first the leader alone must reach the shell, not wait or run"
            );
            assert!(
                LeaderSelection::start(&prefix, DEFAULT_LEADER, terminal, &map).is_none(),
                "the leader must not start in a focused terminal with Terminal first"
            );
        });

        // Alone in the workspace it always starts.
        let alone = vec![workspace];
        cx.update(|cx| {
            let keymap = cx.key_bindings();
            let map = keymap.borrow();
            let (bindings, pending) = map.bindings_for_input(std::slice::from_ref(&prefix), &alone);
            assert!(bindings.is_empty(), "the leader alone runs nothing yet");
            assert!(
                pending,
                "the leader alone waits for the next key in the workspace"
            );
            assert!(
                LeaderSelection::start(&prefix, DEFAULT_LEADER, alone, &map).is_some(),
                "the leader starts in the workspace"
            );
        });

        // S17: a pane with all keys on refuses the guide while it, or the
        // workspace's frame, has the keyboard; with a sidebar focused the
        // guide opens.
        let (ws, mut cx) = super::super::view::tests::workspace_window(cx);
        cx.executor().allow_parking();
        let prefix = Keystroke::parse(DEFAULT_LEADER).unwrap();
        cx.update(|window, cx| {
            crate::platform::shims::install();
            crate::app::integration::register(cx);
            let messages = crate::app::bind_keys_from(gentle_core::keymap::Keymap::default(), cx);
            assert!(messages.is_empty(), "{messages:?}");
            ws.update(cx, |ws, cx| {
                ws.open_tab(PaneKind::Terminal, ws.root(), None, None, window, cx)
            });
            let _ = window.draw(cx);
            ws.update(cx, |ws, cx| ws.choose_terminal_first(true, cx));
            let _ = window.draw(cx);
        });
        cx.run_until_parked();
        use crate::features::workspace::Workspace;
        use crate::shared::pane::PaneKind;
        use gpui_kit::FocusHandle;
        let starts = |cx: &mut gpui_kit::VisualTestContext, get: fn(&Workspace) -> FocusHandle| {
            cx.update(|window, cx| {
                get(ws.read(cx)).focus(window, cx);
                let _ = window.draw(cx);
                ws.update(cx, |ws, cx| {
                    assert!(ws.terminal_owns_keys(), "the pane keeps all keys");
                    let started = ws.start_leader(&prefix, window, cx);
                    ws.cancel_leader(window, cx);
                    started
                })
            })
        };
        let pane_focus = |ws: &Workspace| ws.panes[&ws.focused_pane().unwrap()].item.focus.clone();
        let frame_focus = |ws: &Workspace| ws.focus.clone();
        let sidebar_focus = |ws: &Workspace| ws.right_sidebar_focus.clone();
        assert!(
            !starts(&mut cx, pane_focus),
            "the guide is refused while the pane's terminal has the keyboard"
        );
        assert!(
            !starts(&mut cx, frame_focus),
            "the guide is refused while the workspace's frame has the keyboard"
        );
        assert!(
            starts(&mut cx, sidebar_focus),
            "with a sidebar focused the guide opens"
        );
    }

    /// Esc cancels, and an unknown key neither leaks nor dispatches.
    #[gpui::test]
    fn leader_guide_cancels_on_escape_and_keeps_unknown_keys(_cx: &mut TestAppContext) {
        let map = Keymap::new(vec![KeyBinding::new(
            "ctrl-space h",
            crate::features::workspace::FocusPaneLeft,
            None,
        )]);
        let prefix = Keystroke::parse("ctrl-space").unwrap();
        let mut selection = LeaderSelection::start(&prefix, DEFAULT_LEADER, vec![], &map).unwrap();
        assert!(matches!(
            selection.choose(&Keystroke::parse("z").unwrap(), &map),
            Choice::Keep
        ));
        let mut selection = LeaderSelection::start(&prefix, DEFAULT_LEADER, vec![], &map).unwrap();
        assert!(matches!(
            selection.choose(&Keystroke::parse("escape").unwrap(), &map),
            Choice::Cancel
        ));
    }

    /// A configured leader matches however the platform reports the modifier
    /// order: `alt-ctrl-a` in the file starts from a keystroke reported
    /// `ctrl-alt-a`, and a function modifier is spelled `fn-` on both sides.
    #[gpui::test]
    fn configured_leader_matches_reordered_modifiers(_cx: &mut TestAppContext) {
        let map = Keymap::new(vec![KeyBinding::new(
            "ctrl-alt-a f",
            crate::features::workspace::FocusFiles,
            None,
        )]);
        // `Keystroke::unparse` reports ctrl before alt; the file wrote alt
        // first. The two spell the same chord.
        let prefix = Keystroke::parse("ctrl-alt-a").unwrap();
        assert!(
            LeaderSelection::start(&prefix, "alt-ctrl-a", vec![], &map).is_some(),
            "a reordered configured prefix must start the guide"
        );
        // The `fn` modifier is part of the keystroke, not dropped.
        let fn_prefix = Keystroke {
            modifiers: gpui_kit::Modifiers {
                function: true,
                ..Default::default()
            },
            key: "a".into(),
            key_char: None,
        };
        let fn_map = Keymap::new(vec![KeyBinding::new(
            "fn-a f",
            crate::features::workspace::FocusFiles,
            None,
        )]);
        assert!(
            LeaderSelection::start(&fn_prefix, "fn-a", vec![], &fn_map).is_some(),
            "a function modifier must be formatted and matched"
        );
    }

    /// A leader a text field also binds (`ctrl-a` moves to line start) still
    /// starts the guide there; its keys dispatch, and the leader pressed again
    /// runs the field's own action.
    #[gpui::test]
    fn leader_wins_over_a_text_field_key_and_twice_runs_it(_cx: &mut TestAppContext) {
        use crate::features::workspace::{ClosePane, FocusComposer};
        use gpui_kit::KeyContext;

        let map = Keymap::new(vec![
            KeyBinding::new("ctrl-a", FocusComposer, Some("Input")),
            KeyBinding::new("ctrl-a q", ClosePane, None),
        ]);
        let context = vec![
            KeyContext::parse("GentleWorkspace").unwrap(),
            KeyContext::parse("Input").unwrap(),
        ];
        let prefix = Keystroke::parse("ctrl-a").unwrap();
        let mut selection =
            LeaderSelection::start(&prefix, "ctrl-a", context.clone(), &map).unwrap();
        let Choice::Dispatch(action) = selection.choose(&Keystroke::parse("q").unwrap(), &map)
        else {
            panic!("the leader key must dispatch");
        };
        assert_eq!(action.name(), ClosePane.name());
        let mut selection = LeaderSelection::start(&prefix, "ctrl-a", context, &map).unwrap();
        let Choice::Dispatch(action) = selection.choose(&prefix, &map) else {
            panic!("the leader twice must run the field's action");
        };
        assert_eq!(action.name(), FocusComposer.name());
    }

    /// A keymap that re-binds the leader for terminals (the app's cover of
    /// its shortcuts leaves it): a terminal encodes its keys itself (no
    /// binding for the leader there), so the leader pressed twice sends the
    /// terminal the leader keystroke, so ⌃Space ⌃Space is NUL and a `ctrl-a`
    /// leader still reaches the shell as ⌃A. Another view with no key of its
    /// own keeps the guide waiting.
    #[gpui::test]
    fn leader_twice_in_a_terminal_sends_the_leader_keystroke(_cx: &mut TestAppContext) {
        use crate::features::terminal::{KEY_CONTEXT, SendKeystroke};
        use crate::features::workspace::FocusPaneLeft;
        use gpui_kit::KeyContext;

        for (leader, keys) in [(DEFAULT_LEADER, "ctrl-space h"), ("ctrl-a", "ctrl-a h")] {
            let map = Keymap::new(vec![KeyBinding::new(keys, FocusPaneLeft, None)]);
            let workspace = KeyContext::parse("GentleWorkspace").unwrap();
            let terminal = vec![workspace.clone(), KeyContext::parse(KEY_CONTEXT).unwrap()];
            let prefix = Keystroke::parse(leader).unwrap();
            let mut selection = LeaderSelection::start(&prefix, leader, terminal, &map).unwrap();
            let Choice::Dispatch(action) = selection.choose(&prefix, &map) else {
                panic!("{leader} twice in a terminal must send the leader");
            };
            let sent = action
                .as_any()
                .downcast_ref::<SendKeystroke>()
                .unwrap_or_else(|| panic!("{leader}: dispatched {}", action.name()));
            assert!(sent.0 == prefix, "{leader}");

            let mut selection =
                LeaderSelection::start(&prefix, leader, vec![workspace], &map).unwrap();
            assert!(matches!(selection.choose(&prefix, &map), Choice::Keep));
        }
    }
}
