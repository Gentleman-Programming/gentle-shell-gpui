//! The which-key panel: the keys that can come next and what they do, read
//! from the live keymap (so `keymap.json` changes show), drawn at the bottom
//! of the window while the leader waits, while GPUI holds a sequence such as
//! `gg` pending, and in pane mode.

use gpui_kit::component::kbd::Kbd;

use super::*;
use crate::shared::ui::ScrollArea as _;

/// What the panel shows. `title_key` and `footer` are catalog keys, drawn in
/// the interface language by `panel`; `title` is the keys pressed so far.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct WhichKey {
    title: String,
    /// Keys as displayed, and what they do.
    entries: Vec<(String, String)>,
    title_key: Option<&'static str>,
    footer: &'static str,
}

/// The keys that run an action after `input` in `contexts`, in the order they
/// were bound: one entry per action, its first keys (`:` over `shift-;`).
fn next_keys(
    input: &[Keystroke],
    contexts: &[KeyContext],
    map: &Keymap,
    keep: impl Fn(&KeyBinding) -> bool,
) -> Vec<(String, String)> {
    // GPUI lists the winners, highest precedence (last bound) first.
    let mut seen = Vec::new();
    map.possible_next_bindings_for_input(input, contexts)
        .iter()
        .rev()
        .filter(|binding| keep(binding))
        .filter_map(|binding| {
            let action = binding.action().name();
            if seen.contains(&action) {
                return None;
            }
            seen.push(action);
            let keys: Vec<String> = binding.keystrokes()[input.len()..]
                .iter()
                .map(|key| Kbd::format(key.as_keystroke()))
                .collect();
            Some((keys.join(" "), gentle_core::keymap::action_label(action)))
        })
        .collect()
}

/// The panel for the keys pressed so far, if something continues them.
pub(super) fn sequence_hint(
    input: &[Keystroke],
    contexts: &[KeyContext],
    map: &Keymap,
) -> Option<WhichKey> {
    let entries = next_keys(input, contexts, map, |_| true);
    (!entries.is_empty()).then(|| WhichKey {
        title: input.iter().map(Kbd::format).collect::<Vec<_>>().join(" "),
        entries,
        title_key: None,
        footer: "workspace.which_key.esc_cancels",
    })
}

/// The panel for every key that continues `leader` in the workspace, for the
/// chip's status pane.
pub(super) fn leader_status_hint(leader: &Keystroke, cx: &App) -> Option<WhichKey> {
    let contexts = [KeyContext::parse("GentleWorkspace").ok()?];
    let mut hint = sequence_hint(
        std::slice::from_ref(leader),
        &contexts,
        &cx.key_bindings().borrow(),
    )?;
    hint.footer = "workspace.which_key.leader_shortcuts";
    Some(hint)
}

/// The panel for the input GPUI holds pending in `window` (`g` of `gg`).
pub(super) fn pending_hint(window: &Window, cx: &App) -> Option<WhichKey> {
    let input = window.pending_input_keystrokes()?;
    sequence_hint(input, &window.context_stack(), &cx.key_bindings().borrow())
}

/// The panel for pane mode: the keys bound only while it is on, those whose
/// context matches the workspace with `pane_mode` and not without it.
pub(super) fn pane_mode_hint(map: &Keymap) -> Option<WhichKey> {
    let on = [KeyContext::parse("GentleWorkspace pane_mode").ok()?];
    let off = [KeyContext::parse("GentleWorkspace").ok()?];
    let entries = next_keys(&[], &on, map, |binding| {
        binding.predicate().is_some_and(|p| !p.eval(&off))
    });
    (!entries.is_empty()).then(|| WhichKey {
        title: String::new(),
        entries,
        title_key: Some("workspace.which_key.pane_mode"),
        footer: "workspace.which_key.esc_exits",
    })
}

impl Workspace {
    /// What the panel shows now: the leader's keys first, then a sequence
    /// GPUI holds pending, then pane mode's keys.
    pub(super) fn which_key_hint(&self, cx: &App) -> Option<WhichKey> {
        if let Some((_, selection)) = &self.leader {
            return selection.hint(&cx.key_bindings().borrow());
        }
        if let Some(leader) = &self.leader_status
            && let Some(hint) = leader_status_hint(leader, cx)
        {
            return Some(hint);
        }
        self.which_key.clone().or_else(|| {
            self.pane_mode
                .then(|| pane_mode_hint(&cx.key_bindings().borrow()))
                .flatten()
        })
    }
}

/// The floating panel over the window's bottom edge, below the title bar so
/// its controls stay reachable. Entries wrap into the columns the width
/// allows, and scroll when the window is too short.
pub(super) fn panel(hint: &WhichKey, cx: &App) -> Div {
    div()
        .absolute()
        .top(rems((render::TITLE_BAR_HEIGHT + responsive::ROW_GAP) / 16.))
        .bottom(rems(20. / 16.))
        .left_0()
        .right_0()
        .px_4()
        .flex()
        .justify_center()
        .items_end()
        .child(
            ui::island(cx)
                .debug_selector(|| "which-key".into())
                .min_w_0()
                .max_w(rems(720. / 16.))
                .max_h_full()
                .px_4()
                .py_3()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    h_flex()
                        .flex_none()
                        .gap_3()
                        .min_w_0()
                        .child(
                            ui::section_label(
                                hint.title_key.map_or_else(
                                    || hint.title.clone(),
                                    |key| language::text(cx, key),
                                ),
                            )
                            .flex_none(),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(ui::faint())
                                .child(language::text(cx, hint.footer)),
                        ),
                )
                .child(
                    div()
                        .id("which-key-entries")
                        .min_h_0()
                        .scroll_y()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap_x_4()
                        .gap_y_1()
                        .children(hint.entries.iter().map(|(keys, label)| {
                            h_flex()
                                .w(rems(156. / 16.))
                                .min_w_0()
                                .gap_2()
                                .child(ui::kbd(keys.clone()).flex_none())
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_xs()
                                        .text_color(ui::muted())
                                        .child(label.clone()),
                                )
                        })),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::{pane_mode_hint, sequence_hint};
    use crate::features::workspace::{ExitPaneMode, FocusPaneLeft, OpenPalette, ResizePaneLeft};
    use crate::shared::language;
    use gpui_kit::component::kbd::Kbd;
    use gpui_kit::{KeyBinding, KeyContext, Keymap, Keystroke, NoAction};

    fn keys(text: &'static str) -> String {
        Kbd::format(&Keystroke::parse(text).unwrap())
    }

    /// Every key that continues the leader, one entry per action with its
    /// first spelling, without the keys `keymap.json` unbinds or those of a
    /// context that isn't active; nothing continues a complete sequence.
    #[test]
    fn sequence_hint_lists_the_next_keys_from_the_live_keymap() {
        let map = Keymap::new(vec![
            KeyBinding::new("ctrl-space h", FocusPaneLeft, None),
            KeyBinding::new("ctrl-space :", OpenPalette, None),
            KeyBinding::new("ctrl-space shift-;", OpenPalette, None),
            KeyBinding::new("ctrl-space y", ResizePaneLeft, None),
            KeyBinding::new("ctrl-space y", NoAction, None),
            KeyBinding::new("ctrl-space e", ExitPaneMode, Some("Terminal")),
        ]);
        let contexts = [KeyContext::parse("GentleWorkspace").unwrap()];
        let input = [Keystroke::parse("ctrl-space").unwrap()];
        let hint = sequence_hint(&input, &contexts, &map).expect("keys follow the leader");
        assert_eq!(hint.title, keys("ctrl-space"));
        assert_eq!(hint.footer, "workspace.which_key.esc_cancels");
        assert_eq!(
            hint.entries,
            [
                (keys("h"), "Focus pane left".to_string()),
                (keys(":"), "Open palette".to_string()),
            ]
        );
        let done = ["ctrl-space", "h"].map(|k| Keystroke::parse(k).unwrap());
        assert!(sequence_hint(&done, &contexts, &map).is_none());
    }

    /// Pane mode lists only the keys bound in its context, not those that
    /// also run outside it (`!pane_mode` names it too).
    #[test]
    fn pane_mode_hint_lists_the_pane_mode_keys() {
        let context = Some("GentleWorkspace && pane_mode");
        let map = Keymap::new(vec![
            KeyBinding::new("h", FocusPaneLeft, context),
            KeyBinding::new("shift-h", ResizePaneLeft, context),
            KeyBinding::new("escape", ExitPaneMode, context),
            KeyBinding::new("enter", ExitPaneMode, context),
            KeyBinding::new("ctrl-alt-p", OpenPalette, None),
            KeyBinding::new("p", OpenPalette, Some("GentleWorkspace || !pane_mode")),
        ]);
        let hint = pane_mode_hint(&map).expect("pane mode has keys");
        assert_eq!(hint.title_key, Some("workspace.which_key.pane_mode"));
        assert_eq!(hint.footer, "workspace.which_key.esc_exits");
        assert_eq!(
            hint.entries,
            [
                (keys("h"), "Focus pane left".to_string()),
                (keys("shift-h"), "Resize pane left".to_string()),
                (keys("escape"), "Exit pane mode".to_string()),
            ]
        );
    }

    /// The hint holds catalog keys, not text: each draws in the language in
    /// use, and Spanish has every one of them.
    #[gpui::test]
    fn the_panel_text_is_translated(cx: &mut gpui_kit::TestAppContext) {
        let context = Some("GentleWorkspace && pane_mode");
        let map = Keymap::new(vec![
            KeyBinding::new("ctrl-space h", FocusPaneLeft, None),
            KeyBinding::new("h", FocusPaneLeft, context),
        ]);
        let contexts = [KeyContext::parse("GentleWorkspace").unwrap()];
        let sequence =
            sequence_hint(&[Keystroke::parse("ctrl-space").unwrap()], &contexts, &map).unwrap();
        let pane_mode = pane_mode_hint(&map).unwrap();
        let keys = [
            sequence.footer,
            "workspace.which_key.leader_shortcuts",
            pane_mode.footer,
            pane_mode.title_key.unwrap(),
        ];
        cx.update(|cx| {
            assert_eq!(language::text(cx, keys[0]), "Esc cancels");
            assert_eq!(language::text(cx, keys[2]), "Esc exits");
            assert_eq!(language::text(cx, keys[3]), "Pane mode");
            assert_eq!(language::text(cx, keys[1]), "Leader shortcuts");
            language::use_for_test("es", cx);
            assert_eq!(language::text(cx, keys[0]), "Esc cancela");
            assert_eq!(language::text(cx, keys[1]), "Atajos del líder");
            assert_eq!(language::text(cx, keys[2]), "Esc sale");
            assert_eq!(language::text(cx, keys[3]), "Modo de panel");
        });
    }

    /// The workspace shows the leader's keys, then pane mode's, and nothing
    /// once neither is on.
    #[gpui::test]
    fn the_panel_follows_the_leader_and_pane_mode(cx: &mut gpui_kit::TestAppContext) {
        use crate::features::workspace::TogglePaneMode;
        use crate::features::workspace::tab_panel::tests::{space_with, with_workspace};

        with_workspace(cx, vec![space_with("A", &[])], 0, |ws, window, cx| {
            cx.bind_keys([
                KeyBinding::new("ctrl-space h", FocusPaneLeft, None),
                KeyBinding::new("x", ExitPaneMode, Some("GentleWorkspace && pane_mode")),
            ]);
            assert!(ws.which_key_hint(cx).is_none());
            ws.leader_key(&Keystroke::parse("ctrl-space").unwrap(), window, cx);
            let hint = ws.which_key_hint(cx).expect("the leader waits");
            assert!(
                hint.entries
                    .contains(&(keys("h"), "Focus pane left".into()))
            );
            ws.cancel_leader(window, cx);
            assert!(ws.which_key_hint(cx).is_none());
            ws.on_toggle_pane_mode(&TogglePaneMode, window, cx);
            let hint = ws.which_key_hint(cx).expect("pane mode is on");
            assert_eq!(hint.title_key, Some("workspace.which_key.pane_mode"));
            ws.on_exit_pane_mode(&ExitPaneMode, window, cx);
            assert!(ws.which_key_hint(cx).is_none());
        });
    }

    /// Narrow, short or scaled, the panel stays inside the window and below
    /// the title bar, whose controls it must not cover.
    #[gpui::test]
    fn the_panel_fits_narrow_and_scaled_windows(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::{Context, IntoElement, ParentElement as _, Render};
        use gpui_kit::{Styled as _, Window, div, px, size};

        struct Probe(super::WhichKey);
        impl Render for Probe {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div()
                    .relative()
                    .size_full()
                    .child(super::panel(&self.0, cx))
            }
        }

        cx.update(gpui_kit::init);
        let hint = super::WhichKey {
            title: "Leader".into(),
            entries: (0..40)
                .map(|i| (format!("K{i}"), "Compact or expand the sidebar".into()))
                .collect(),
            title_key: None,
            footer: "workspace.which_key.esc_cancels",
        };
        let (_, cx) = cx.add_window_view(|_, _| Probe(hint));
        for (width, height) in [(400., 360.), (900., 220.), (1400., 900.)] {
            for scale in [0.8, 1., 1.5] {
                cx.update(|window, _| window.set_rem_size(px(16. * scale)));
                cx.simulate_resize(size(px(width), px(height)));
                cx.run_until_parked();
                cx.update(|window, cx| {
                    window.refresh();
                    let _ = window.draw(cx);
                });
                let at = format!("{width}x{height} at {scale}");
                let panel = cx.debug_bounds("which-key").expect("the panel is drawn");
                assert!(
                    panel.left() >= px(0.) && panel.right() <= px(width),
                    "{at}: {panel:?}"
                );
                // Floored: layout snaps to half pixels.
                let title_bar = px(((super::render::TITLE_BAR_HEIGHT
                    + super::responsive::ROW_GAP)
                    * scale)
                    .floor());
                assert!(
                    panel.top() >= title_bar && panel.bottom() <= px(height),
                    "{at}: {panel:?}"
                );
                assert!(panel.size.width > px(200.), "{at}: {panel:?}");
            }
        }
    }
}
