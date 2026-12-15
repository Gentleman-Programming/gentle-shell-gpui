//! The typing practice panel, floating over the workspace like the floating
//! terminal. Its view is built on the first open (nothing is read from disk
//! before) and kept, with its round, while it isn't mounted.

use super::*;
use crate::features::typer::{TyperEvent, TyperView};

pub(super) struct FloatingTyper {
    pub(super) view: Entity<TyperView>,
    /// Present while shown: the exact control to return to on hide.
    pub(super) return_to: Option<FocusHandle>,
    _subscription: Subscription,
}

impl Workspace {
    pub(crate) fn typer_visible(&self) -> bool {
        self.typer.as_ref().is_some_and(|f| f.return_to.is_some())
    }

    pub(super) fn hide_typer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(float) = self.typer.as_mut() else {
            return;
        };
        let Some(origin) = float.return_to.take() else {
            return;
        };
        float
            .view
            .update(cx, |view, cx| view.set_visible(false, cx));
        // A later dialog or launch may already own the keyboard.
        if float.view.focus_handle(cx).is_focused(window) {
            self.return_focus(&origin, window, cx);
        }
        cx.notify();
    }

    pub(super) fn on_toggle_typer(
        &mut self,
        _: &ToggleTyper,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.typer_visible() {
            self.hide_typer(window, cx);
            return;
        }
        if window.has_active_dialog(cx) || window.has_active_sheet(cx) {
            return;
        }
        // One floating panel at a time.
        self.hide_floating_terminal(window, cx);
        self.close_popups(window, cx);
        self.cancel_leader(window, cx);
        self.sync_pane_mode(true, window, cx);
        self.sync_tab_list(false, window, cx);
        if self.typer.is_none() {
            let view = cx.new(TyperView::new);
            let subscription = cx.subscribe_in(&view, window, |this, _, event, window, cx| {
                let TyperEvent::Hide = event;
                this.hide_typer(window, cx);
            });
            self.typer = Some(FloatingTyper {
                view,
                return_to: None,
                _subscription: subscription,
            });
        }
        let float = self.typer.as_mut().unwrap();
        float.return_to = Some(window.focused(cx).unwrap_or_else(|| self.focus.clone()));
        crate::features::browser::reclaim_keyboard(window);
        float.view.update(cx, |view, cx| view.set_visible(true, cx));
        float.view.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    pub(super) fn render_typer(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let float = self.typer.as_ref().filter(|f| f.return_to.is_some())?;
        let (backdrop, _) = ui::screen(None);
        Some(
            backdrop.occlude().p_3().child(
                div()
                    .debug_selector(|| "floating-typer".into())
                    .flex()
                    .flex_col()
                    .w_full()
                    .max_w(rems(40.))
                    .max_h_full()
                    .rounded(rems(14. / 16.))
                    .border_1()
                    .border_color(crate::shared::panel_borders::edge(cx))
                    // Text over a live window: solid at any transparency, unlike the terminal's well.
                    .bg(ui::popover_bg())
                    .overflow_hidden()
                    .child(float.view.clone()),
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{
        AppContext as _, Focusable as _, Modifiers, TestAppContext, VisualTestContext, px, size,
    };

    use super::super::view::tests::{isolated, isolated_with_shell, workspace_window};
    use super::super::{Overlay, Workspace};
    use crate::features::typer::TyperView;

    const P: &str = "features::workspace::floating_typer::tests::";

    const TOGGLE: &str = if cfg!(target_os = "macos") {
        "cmd-shift-y"
    } else {
        "ctrl-shift-y"
    };

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
    }

    /// A workspace with a screen open (something holds the keyboard) and the app's keys bound.
    fn window(
        cx: &mut TestAppContext,
    ) -> (
        gpui_kit::Entity<Workspace>,
        VisualTestContext,
        gpui_kit::FocusHandle,
    ) {
        let (ws, mut cx) = workspace_window(cx);
        cx.update(|window, cx| {
            crate::app::bind_keys(cx);
            ws.update(cx, |ws, cx| ws.open_docs(window, cx));
            let _ = window.draw(cx);
        });
        let origin = cx.update(|window, cx| window.focused(cx).unwrap());
        (ws, cx, origin)
    }

    fn typer(
        ws: &gpui_kit::Entity<Workspace>,
        cx: &VisualTestContext,
    ) -> gpui_kit::Entity<TyperView> {
        ws.read_with(cx, |ws, _| ws.typer.as_ref().unwrap().view.clone())
    }

    fn history() -> std::path::PathBuf {
        crate::shared::data_dir::app()
            .unwrap()
            .join("typer/history.json")
    }

    #[gpui::test]
    fn the_typer_plays_a_round_from_the_keyboard_and_keeps_it_while_hidden(
        cx: &mut TestAppContext,
    ) {
        if isolated(
            "features::workspace::floating_typer::tests::the_typer_plays_a_round_from_the_keyboard_and_keeps_it_while_hidden",
        ) {
            return;
        }
        let (ws, mut cx, origin) = window(cx);
        assert!(cx.debug_bounds("floating-typer").is_none());
        ws.read_with(&cx, |ws, _| {
            assert!(ws.typer.is_none(), "built on the first open")
        });

        cx.simulate_keystrokes(TOGGLE);
        draw(&mut cx);
        assert!(cx.debug_bounds("floating-typer").is_some());
        assert!(cx.debug_bounds("typer-typing").is_some());
        let view = typer(&ws, &cx);
        cx.update(|window, cx| assert!(view.focus_handle(cx).is_focused(window)));
        assert!(
            !view.read_with(&cx, |view, _| view.ticking()),
            "no keystroke yet"
        );

        // Tab is the panel's here, not the Root's focus traversal.
        let lang = view.read_with(&cx, |view, _| view.session().lang());
        cx.simulate_keystrokes("tab");
        assert_eq!(
            view.read_with(&cx, |view, _| view.session().lang()),
            lang.toggled()
        );
        cx.update(|window, cx| assert!(view.focus_handle(cx).is_focused(window)));

        // The picker: letters filter (j and k too), Enter chooses.
        cx.simulate_keystrokes("shift-tab");
        draw(&mut cx);
        assert!(cx.debug_bounds("typer-picker").is_some());
        cx.simulate_keystrokes("j k backspace backspace c i n");
        view.read_with(&cx, |view, _| {
            assert_eq!(view.session().filter(), "cin");
            assert_eq!(view.session().matches().len(), 1);
            assert!(!view.ticking(), "nothing moves in the picker");
        });
        cx.simulate_keystrokes("enter");
        view.read_with(&cx, |view, _| {
            assert!(!view.session().picking());
            assert_eq!(view.session().collection().id, "cinema");
        });
        // Esc closes the picker first, and only then hides the panel.
        cx.simulate_keystrokes("shift-tab escape");
        draw(&mut cx);
        assert!(cx.debug_bounds("typer-typing").is_some());

        // A whole round: the first keystroke starts the clock, the last one shows the results and saves them.
        assert!(!history().exists());
        let target: String = view.read_with(&cx, |view, _| {
            view.session().round().target().iter().collect()
        });
        let first = target.chars().next().unwrap().len_utf8();
        cx.simulate_input(&target[..first]);
        assert!(view.read_with(&cx, |view, _| view.ticking()));
        std::thread::sleep(std::time::Duration::from_millis(20));
        // A corrected mistake: a key the quote does not expect there, whatever round was drawn.
        let wrong = if target[first..].starts_with('x') {
            "z"
        } else {
            "x"
        };
        cx.simulate_keystrokes(&format!("{wrong} backspace"));
        cx.simulate_input(&target[first..]);
        draw(&mut cx);
        assert!(cx.debug_bounds("typer-results").is_some());
        view.read_with(&cx, |view, _| {
            assert!(!view.ticking(), "nothing ticks on the results");
            assert_eq!(view.session().round().errors(), 1);
            assert_eq!(view.session().note(), None);
        });
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(history()).unwrap()).unwrap();
        assert_eq!(saved.as_array().unwrap().len(), 1);

        // Enter starts another round; hidden mid-round, it is kept and nothing ticks.
        cx.simulate_keystrokes("enter");
        draw(&mut cx);
        assert!(cx.debug_bounds("typer-typing").is_some());
        let target: String = view.read_with(&cx, |view, _| {
            view.session().round().target().iter().collect()
        });
        cx.simulate_input(&target[..target.chars().next().unwrap().len_utf8()]);
        assert!(view.read_with(&cx, |view, _| view.ticking()));
        cx.simulate_keystrokes("escape");
        draw(&mut cx);
        assert!(cx.debug_bounds("floating-typer").is_none());
        assert!(!view.read_with(&cx, |view, _| view.ticking()));
        cx.update(|window, cx| {
            assert!(origin.is_focused(window));
            assert!(matches!(ws.read(cx).overlay, Some((Overlay::Docs(_), _))));
        });
        cx.simulate_keystrokes(TOGGLE);
        draw(&mut cx);
        assert_eq!(typer(&ws, &cx), view, "the same view, not a second one");
        view.read_with(&cx, |view, _| {
            assert_eq!(view.session().round().typed().len(), 1);
            assert!(view.ticking());
        });
        cx.simulate_keystrokes(TOGGLE);
        draw(&mut cx);
        assert!(cx.debug_bounds("floating-typer").is_none());
        cx.update(|window, _| assert!(origin.is_focused(window)));
    }

    #[gpui::test]
    fn the_gear_and_the_settings_key_open_the_stats_screen_and_esc_returns_to_the_round(
        cx: &mut TestAppContext,
    ) {
        if isolated(&format!(
            "{P}the_gear_and_the_settings_key_open_the_stats_screen_and_esc_returns_to_the_round"
        )) {
            return;
        }
        let (ws, mut cx, _origin) = window(cx);
        cx.simulate_keystrokes(TOGGLE);
        draw(&mut cx);
        let view = typer(&ws, &cx);
        let target: String = view.read_with(&cx, |view, _| {
            view.session().round().target().iter().collect()
        });
        let first = target.chars().next().unwrap().len_utf8();
        cx.simulate_input(&target[..first]);
        assert!(view.read_with(&cx, |view, _| view.ticking()));
        let round = |cx: &VisualTestContext| {
            view.read_with(cx, |view, _| {
                (
                    view.session().round_number(),
                    view.session().round().typed().len(),
                )
            })
        };
        let kept = round(&cx);

        // The app binds this key to Configuration; inside the panel it is the panel's.
        let settings = if cfg!(target_os = "macos") {
            "cmd-,"
        } else {
            "ctrl-,"
        };
        cx.simulate_keystrokes(settings);
        draw(&mut cx);
        assert!(cx.debug_bounds("typer-stats").is_some());
        assert!(cx.debug_bounds("typer-typing").is_none());
        cx.update(|window, cx| {
            assert!(
                matches!(ws.read(cx).overlay, Some((Overlay::Docs(_), _))),
                "Configuration opened underneath"
            );
            assert!(view.focus_handle(cx).is_focused(window));
        });
        assert!(
            !view.read_with(&cx, |view, _| view.ticking()),
            "no timer on the stats screen"
        );
        // Nothing typed here reaches the round, and Enter starts no other one.
        cx.simulate_input("x");
        cx.simulate_keystrokes("a enter tab backspace");
        assert_eq!(round(&cx), kept);

        cx.simulate_keystrokes("escape");
        draw(&mut cx);
        assert!(cx.debug_bounds("typer-typing").is_some(), "Esc goes back");
        assert!(
            cx.debug_bounds("floating-typer").is_some(),
            "and hides nothing"
        );
        assert_eq!(round(&cx), kept, "the round is kept");
        assert!(view.read_with(&cx, |view, _| view.ticking()));

        // The gear opens it too; the same key closes it.
        let gear = cx.debug_bounds("typer-gear").unwrap().center();
        cx.simulate_click(gear, Modifiers::none());
        draw(&mut cx);
        assert!(cx.debug_bounds("typer-stats").is_some());
        cx.simulate_keystrokes(settings);
        draw(&mut cx);
        assert!(cx.debug_bounds("typer-typing").is_some());
        assert_eq!(round(&cx), kept);
    }

    #[gpui::test]
    fn the_typer_fits_narrow_and_wide_windows_at_every_interface_size(cx: &mut TestAppContext) {
        if isolated(
            "features::workspace::floating_typer::tests::the_typer_fits_narrow_and_wide_windows_at_every_interface_size",
        ) {
            return;
        }
        let (ws, mut cx, _) = window(cx);
        let button = cx.debug_bounds("title-typer").unwrap().center();
        cx.simulate_click(button, Modifiers::none());
        draw(&mut cx);
        let view = typer(&ws, &cx);
        let fits = |cx: &mut VisualTestContext, screen: &str, controls: &[&'static str]| {
            for (width, height) in [(420., 520.), (720., 480.), (1280., 820.)] {
                for scale in [0.8, 1., 1.5] {
                    // The workspace root reapplies the theme's font size each draw.
                    cx.update(|_, cx| {
                        gpui_kit::component::Theme::global_mut(cx).font_size = px(16. * scale)
                    });
                    cx.simulate_resize(size(px(width), px(height)));
                    // The second draw wraps the text to the width the first one measured.
                    draw(cx);
                    cx.run_until_parked();
                    draw(cx);
                    let at = format!("{screen} {width} @ {scale}");
                    let card = cx.debug_bounds("floating-typer").unwrap();
                    let expected = (40_f32 * 16. * scale).min(width - 24. * scale);
                    assert!(
                        (f32::from(card.size.width) - expected).abs() <= 2.,
                        "{at}: {card:?}"
                    );
                    assert!(
                        card.top() >= px(0.) && card.bottom() <= px(height),
                        "{at}: {card:?}"
                    );
                    for selector in controls {
                        let control = cx.debug_bounds(selector).unwrap();
                        assert!(
                            control.size.width > px(0.)
                                && control.left() >= card.left()
                                && control.right() <= card.right(),
                            "{at}: {selector} {control:?} outside {card:?}"
                        );
                    }
                }
            }
        };
        fits(
            &mut cx,
            "typing",
            &[
                "typer-collection",
                "typer-line",
                "typer-progress",
                "typer-again",
                "typer-close",
            ],
        );
        cx.simulate_keystrokes("shift-tab");
        fits(&mut cx, "picker", &["typer-row-0", "typer-import"]);
        cx.simulate_keystrokes("escape");
        let target: String = view.read_with(&cx, |view, _| {
            view.session().round().target().iter().collect()
        });
        let first = target.chars().next().unwrap().len_utf8();
        cx.simulate_input(&target[..first]);
        std::thread::sleep(std::time::Duration::from_millis(20));
        cx.simulate_input(&target[first..]);
        fits(&mut cx, "results", &["typer-again", "typer-close"]);
    }

    #[gpui::test]
    fn a_tab_opened_from_outside_hides_the_typer_unless_it_fails(cx: &mut TestAppContext) {
        use gentle_core::workspace_commands::{Command, TabKind};
        if isolated(
            "features::workspace::floating_typer::tests::a_tab_opened_from_outside_hides_the_typer_unless_it_fails",
        ) {
            return;
        }
        super::super::tab_panel::tests::with_workspace(cx, vec![], 0, |ws, window, cx| {
            ws.on_toggle_typer(&super::ToggleTyper, window, cx);
            let view = ws.typer.as_ref().unwrap().view.clone();
            let request = |root| Command::OpenTab {
                kind: TabKind::Terminal,
                root,
            };
            let root = std::env::current_dir().unwrap();
            assert!(
                ws.workspace_command(request(root.join("missing")), window, cx)
                    .is_err()
            );
            assert!(ws.typer_visible() && view.focus_handle(cx).is_focused(window));
            ws.workspace_command(request(root), window, cx).unwrap();
            assert!(!ws.typer_visible(), "the new tab is not covered");
            assert!(
                ws.panes[&ws.focused_pane().unwrap()]
                    .item
                    .focus
                    .is_focused(window)
            );
            assert_eq!(
                ws.typer.as_ref().unwrap().view,
                view,
                "kept, with its round"
            );
        });
    }

    #[cfg(unix)]
    #[gpui::test]
    fn the_typer_and_the_floating_terminal_take_turns(cx: &mut TestAppContext) {
        if isolated_with_shell(
            "features::workspace::floating_typer::tests::the_typer_and_the_floating_terminal_take_turns",
            true,
        ) {
            return;
        }
        // The real PTY reader wakes GPUI from its I/O thread.
        cx.executor().allow_parking();
        let (ws, mut cx, origin) = window(cx);
        let shown = |cx: &mut VisualTestContext| {
            draw(cx);
            (
                cx.debug_bounds("floating-typer").is_some(),
                cx.debug_bounds("floating-terminal").is_some(),
            )
        };
        cx.simulate_keystrokes(TOGGLE);
        assert_eq!(shown(&mut cx), (true, false));
        cx.simulate_keystrokes("ctrl-`");
        assert_eq!(shown(&mut cx), (false, true));
        let shell = ws.read_with(&cx, |ws, _| {
            ws.floating_terminal.as_ref().unwrap().view.clone()
        });
        cx.update(|window, cx| assert!(shell.focus_handle(cx).is_focused(window)));
        cx.simulate_keystrokes(TOGGLE);
        assert_eq!(shown(&mut cx), (true, false));
        // Each hands the keyboard back to where it was before either opened.
        cx.simulate_keystrokes("escape");
        assert_eq!(shown(&mut cx), (false, false));
        cx.update(|window, _| assert!(origin.is_focused(window)));

        // The floating terminal alone still behaves as before: the same shell, focus returned.
        cx.simulate_keystrokes("ctrl-`");
        assert_eq!(shown(&mut cx), (false, true));
        cx.update(|window, cx| {
            assert_eq!(ws.read(cx).floating_terminal.as_ref().unwrap().view, shell);
            assert!(shell.focus_handle(cx).is_focused(window));
        });
        cx.simulate_keystrokes("ctrl-`");
        assert_eq!(shown(&mut cx), (false, false));
        cx.update(|window, cx| {
            assert!(origin.is_focused(window));
            assert!(ws.read(cx).floating_terminal.is_some(), "the shell is kept");
        });
    }

    #[cfg(unix)]
    #[gpui::test]
    fn each_panel_hidden_after_the_other_returns_to_origin(cx: &mut TestAppContext) {
        if isolated_with_shell(
            &format!("{P}each_panel_hidden_after_the_other_returns_to_origin"),
            true,
        ) {
            return;
        }
        cx.executor().allow_parking();
        let (ws, mut cx, origin) = window(cx);
        let state = |cx: &mut VisualTestContext| {
            draw(cx);
            let drawn = (
                cx.debug_bounds("floating-typer").is_some(),
                cx.debug_bounds("floating-terminal").is_some(),
            );
            let flags = ws.read_with(cx, |ws, _| {
                (ws.typer_visible(), ws.floating_terminal_visible())
            });
            assert_eq!(drawn, flags);
            drawn
        };
        cx.simulate_keystrokes(TOGGLE);
        assert_eq!(state(&mut cx), (true, false));
        cx.simulate_keystrokes("ctrl-`");
        assert_eq!(state(&mut cx), (false, true));
        cx.simulate_keystrokes("ctrl-`");
        assert_eq!(state(&mut cx), (false, false));
        cx.update(|window, _| assert!(origin.is_focused(window), "typer->terminal->hide"));

        cx.simulate_keystrokes("ctrl-`");
        assert_eq!(state(&mut cx), (false, true));
        cx.simulate_keystrokes(TOGGLE);
        assert_eq!(state(&mut cx), (true, false));
        ws.read_with(&cx, |ws, _| {
            assert_eq!(
                ws.typer.as_ref().unwrap().return_to.as_ref(),
                Some(&origin),
                "the typer would return to the hidden shell"
            )
        });
        cx.simulate_keystrokes(TOGGLE);
        assert_eq!(state(&mut cx), (false, false));
        cx.update(|window, _| assert!(origin.is_focused(window), "terminal->typer->hide"));

        // No draw in between.
        cx.simulate_keystrokes(&format!("{TOGGLE} ctrl-` {TOGGLE} ctrl-`"));
        assert_eq!(state(&mut cx), (false, true));
        cx.simulate_keystrokes("ctrl-`");
        assert_eq!(state(&mut cx), (false, false));
        cx.update(|window, _| assert!(origin.is_focused(window), "rapid alternation"));
    }

    #[gpui::test]
    fn a_dialog_blocks_opening_and_keeps_the_keyboard_on_hide(cx: &mut TestAppContext) {
        use gpui_kit::component::WindowExt as _;
        if isolated(&format!(
            "{P}a_dialog_blocks_opening_and_keeps_the_keyboard_on_hide"
        )) {
            return;
        }
        let (ws, mut cx, _origin) = window(cx);
        cx.update(|window, cx| {
            window.open_alert_dialog(cx, |alert, _, _| alert.title("Busy"));
        });
        cx.run_until_parked();
        draw(&mut cx);
        cx.update(|window, cx| {
            assert!(window.has_active_dialog(cx));
            ws.update(cx, |ws, cx| {
                ws.on_toggle_typer(&super::ToggleTyper, window, cx)
            });
            assert!(ws.read(cx).typer.is_none(), "built under a dialog");
            window.close_dialog(cx);
        });
        cx.run_until_parked();
        draw(&mut cx);
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.on_toggle_typer(&super::ToggleTyper, window, cx)
            })
        });
        draw(&mut cx);
        assert!(cx.debug_bounds("floating-typer").is_some());
        let view = typer(&ws, &cx);
        cx.update(|window, cx| {
            window.open_alert_dialog(cx, |alert, _, _| alert.title("Busy"));
        });
        cx.run_until_parked();
        draw(&mut cx);
        cx.update(|window, cx| {
            assert!(
                !view.focus_handle(cx).is_focused(window),
                "inconclusive: the dialog did not take the keyboard"
            );
            let held = window.focused(cx);
            ws.update(cx, |ws, cx| {
                ws.on_toggle_typer(&super::ToggleTyper, window, cx)
            });
            assert!(!ws.read(cx).typer_visible());
            assert_eq!(window.focused(cx), held, "hide took the dialog's keyboard");
        });
    }

    #[gpui::test]
    fn the_leader_never_starts_over_the_typer(cx: &mut TestAppContext) {
        if isolated(&format!("{P}the_leader_never_starts_over_the_typer")) {
            return;
        }
        let (ws, mut cx) = workspace_window(cx);
        cx.update(|window, cx| {
            crate::app::bind_keys(cx);
            ws.update(cx, |ws, cx| ws.focus_active(window, cx));
            let _ = window.draw(cx);
        });
        let leader = gpui_kit::Keystroke::parse("ctrl-space").unwrap();
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.leader_key(&leader, window, cx);
                assert!(
                    ws.leader.is_some(),
                    "control: the leader starts in a bare workspace"
                );
                ws.cancel_leader(window, cx);
            })
        });
        cx.simulate_keystrokes(TOGGLE);
        draw(&mut cx);
        let view = typer(&ws, &cx);
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.leader_key(&leader, window, cx);
                assert!(ws.leader.is_none(), "the leader started over the typer");
            });
            assert!(view.focus_handle(cx).is_focused(window));
        });
        cx.simulate_keystrokes("ctrl-space");
        cx.update(|window, cx| {
            assert!(ws.read(cx).leader.is_none());
            assert!(ws.read(cx).typer_visible());
            assert!(view.focus_handle(cx).is_focused(window));
        });
    }

    #[gpui::test]
    fn title_buttons_stay_inside_narrow_windows(cx: &mut TestAppContext) {
        if isolated(&format!("{P}title_buttons_stay_inside_narrow_windows")) {
            return;
        }
        let (_ws, mut cx, _) = window(cx);
        let mut report = Vec::new();
        let mut bad = false;
        for (width, height) in [(420., 520.), (720., 480.), (1280., 820.)] {
            for scale in [0.8, 1., 1.5] {
                cx.update(|_, cx| {
                    gpui_kit::component::Theme::global_mut(cx).font_size = px(16. * scale)
                });
                cx.simulate_resize(size(px(width), px(height)));
                draw(&mut cx);
                cx.run_until_parked();
                draw(&mut cx);
                let shell = cx.debug_bounds("title-floating-terminal");
                let typer = cx.debug_bounds("title-typer");
                report.push(format!("{width}@{scale}: shell={shell:?} typer={typer:?}"));
                match (shell, typer) {
                    (Some(shell), Some(typer)) => {
                        bad |= shell.left() < px(0.)
                            || typer.right() > px(width)
                            || shell.right() > typer.left() + px(1.)
                            || typer.size.width <= px(0.)
                            || shell.size.width <= px(0.);
                    }
                    _ => bad = true,
                }
            }
        }
        assert!(!bad, "{}", report.join("\n"));
    }

    #[gpui::test]
    fn an_open_model_picker_underneath_does_not_take_the_typers_keys(cx: &mut TestAppContext) {
        if isolated(&format!(
            "{P}an_open_model_picker_underneath_does_not_take_the_typers_keys"
        )) {
            return;
        }
        let (ws, mut cx, _origin) = window(cx);
        // Control: Enter in the typing view starts another round.
        cx.simulate_keystrokes(TOGGLE);
        draw(&mut cx);
        let view = typer(&ws, &cx);
        let round = |cx: &VisualTestContext| view.read_with(cx, |v, _| v.session().round_number());
        let before = round(&cx);
        cx.simulate_keystrokes("enter");
        assert_ne!(round(&cx), before, "control: Enter starts another round");
        cx.simulate_keystrokes(TOGGLE);
        draw(&mut cx);
        assert!(cx.debug_bounds("floating-typer").is_none());

        // An agent tab with its model picker open, then the typer over it.
        let session = cx.update(|window, cx| {
            cx.new(|cx| {
                crate::features::session::SessionView::new(
                    std::env::temp_dir(),
                    None,
                    window,
                    cx,
                    false,
                )
            })
        });
        cx.update(|window, cx| session.update(cx, |s, cx| s.set_model_picker(true, window, cx)));
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.on_toggle_typer(&super::ToggleTyper, window, cx)
            })
        });
        draw(&mut cx);
        assert!(cx.debug_bounds("floating-typer").is_some());
        cx.update(|window, cx| assert!(view.focus_handle(cx).is_focused(window)));
        let before = round(&cx);
        cx.simulate_keystrokes("enter");
        let enter_reached = round(&cx) != before;
        cx.simulate_keystrokes("escape");
        draw(&mut cx);
        let (visible, focused) = cx.update(|window, cx| {
            (
                ws.read(cx).typer_visible(),
                view.focus_handle(cx).is_focused(window),
            )
        });
        assert!(
            enter_reached && !visible,
            "enter reached the typer: {enter_reached}; after Esc the typer is visible: {visible}, holds the keyboard: {focused}"
        );
    }
}
