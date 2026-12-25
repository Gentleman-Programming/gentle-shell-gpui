//! The Command center as the window's home: when it shows, its entry in the
//! navigators and what leaves it. While it shows [`Workspace::tab`] is none,
//! so nothing acts on the tab behind it.

use super::view::TITLE_ITEM;
use super::*;
use crate::features::command_center;

/// Narrowest window (px at 100 %) whose title bar names the entry; below it
/// the icon and the count leave the room to the tabs.
pub(super) const TITLE_NAME_MIN_WIDTH: f32 = 1000.;

/// Where an entry is drawn.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Entry {
    /// The vertical navigator.
    Row,
    /// The compact rail, `width` px wide at 100 %.
    Tile { width: f32 },
    /// The title bar, with horizontal tabs; `named` while there is room.
    Title { named: bool },
}

impl Workspace {
    /// Show the Command center in the place of the shown tab, which stays as
    /// it is behind it.
    pub(super) fn show_command_center(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_popups(window, cx);
        self.clear_tab_selection(cx);
        self.finish_workspace_rename(true, window, cx);
        self.pane_mode = false;
        self.take_pane_mode_card(cx);
        self.home = Some(std::time::Instant::now());
        // One selection: the Command center, not a machine.
        self.selected_machine = None;
        // A web page may own the keyboard.
        crate::features::browser::reclaim_keyboard(window);
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Something that shows over the tabs was opened from the Command
    /// center: go back to the tab it was on, where it is seen.
    pub(super) fn leave_command_center(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.home.take().is_some() {
            let active = self.space().map_or(0, |space| space.active);
            self.activate(active, window, cx);
        }
    }

    /// The devices button: hides or shows the panel, which the Command
    /// center hides without closing it.
    pub(super) fn toggle_devices(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let behind = self.home.is_some();
        self.leave_command_center(window, cx);
        self.devices.update(cx, |panel, cx| {
            if behind {
                panel.show(cx)
            } else {
                panel.toggle(cx)
            }
        });
    }

    /// The sessions waiting for the user, in every workspace.
    pub(super) fn sessions_needing_you(&self) -> usize {
        self.spaces
            .iter()
            .map(|space| self.space_activity(space).needs_you)
            .sum()
    }

    /// The way back to the Command center, above the workspaces, with how
    /// many sessions need the user.
    pub(super) fn command_center_entry(
        &self,
        entry: Entry,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let shown = self.home.is_some();
        let needs_you = self.sessions_needing_you();
        let name = language::text(cx, "command_center.name");
        let label = if needs_you > 0 {
            format!("{name} · {}", command_center::needs_you_text(needs_you, cx))
        } else {
            name.clone()
        };
        let tip = ui::with_action_keys(&label, &ShowCommandCenter, None, cx);
        let named = match entry {
            Entry::Row => true,
            Entry::Tile { .. } => false,
            Entry::Title { named } => named,
        };
        h_flex()
            .id("command-center-entry")
            .debug_selector(|| "command-center-entry".into())
            .role(Role::Button)
            .aria_label(label)
            .aria_toggled(shown.into())
            .flex_none()
            .rounded_md()
            .cursor_pointer()
            .map(|d| match entry {
                Entry::Row => d
                    .mx_2()
                    .mb_1p5()
                    .h(rems(sidebars::parts::ROW / 16.))
                    .px_2()
                    .gap_1p5()
                    .text_xs(),
                Entry::Tile { width } => d
                    .w(rems(width / 16.))
                    .h(rems(width / 16.))
                    .gap_px()
                    .justify_center()
                    .text_xs(),
                // Keep clicks from turning into window drags (see the
                // workspace chip).
                Entry::Title { .. } => d
                    .h(rems(TITLE_ITEM / 16.))
                    .px_2()
                    .gap(rems(7. / 16.))
                    .text_size(rems(12.5 / 16.))
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
            })
            .when(shown, |d| d.bg(ui::raised()))
            .hover(|d| d.bg(ui::surface_hover()))
            .when(!self.popups_open(), |d| {
                d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            })
            .on_click(cx.listener(|this, _, window, cx| this.show_command_center(window, cx)))
            .child(Icon::new(IconName::Radar).xsmall().text_color(if shown {
                ui::petal()
            } else {
                ui::muted()
            }))
            .when(named, |d| {
                d.child(
                    div()
                        .min_w_0()
                        .when(entry == Entry::Row, |d| d.flex_1())
                        .truncate()
                        .text_color(ui::fg())
                        .child(name),
                )
            })
            .when(needs_you > 0, |d| {
                d.child(
                    div()
                        .debug_selector(|| "command-center-count".into())
                        .flex_none()
                        .text_xs()
                        .font_family(ui::mono())
                        .text_color(ui::warning())
                        .child(needs_you.to_string()),
                )
            })
            .test_support()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::path::PathBuf;
    use std::rc::Rc;

    use gpui_kit::{
        AppContext as _, Context, Entity, Modifiers, TestAppContext, VisualTestContext, Window, px,
        size,
    };

    use super::super::view::tests::{isolated, workspace_window};
    use super::super::{
        CloseTab, NewTab, NextTab, NextWorkspace, Overlay, PaletteAction, PaneKind, Tab, TabLayout,
        TabState, Workspace,
    };
    use crate::features::session::InertTestBackend;
    use crate::features::workspaces::{SavedPane, SavedTab};
    use crate::platform::instance::OpenRequest;
    use crate::shared::pane::PaneTree;

    fn saved_agent(id: usize) -> Tab {
        Tab {
            id,
            pinned: false,
            state: TabState::Unbuilt(SavedTab {
                stamps: Default::default(),
                layout: PaneTree::Leaf(SavedPane {
                    kind: PaneKind::Agent,
                    cwd: std::env::temp_dir(),
                    path: None,
                    session: None,
                    title: None,
                    served: None,
                }),
                pinned: false,
                focused: 0,
            }),
        }
    }

    /// Workspace A with saved agent tabs 11 and 12, B with 21; none built.
    /// The counter says how many agents started.
    fn restored(
        cx: &mut TestAppContext,
    ) -> (Entity<Workspace>, VisualTestContext, Rc<Cell<usize>>) {
        let (workspace, mut cx) = workspace_window(cx);
        let started = Rc::new(Cell::new(0));
        let counter = started.clone();
        cx.update(|window, cx| {
            cx.set_reduce_motion(true);
            cx.set_global(InertTestBackend(counter));
            crate::app::bind_keys(cx);
            window.activate_window();
            workspace.update(cx, |ws, cx| {
                // The test window's profile and layout disagree until chosen.
                ws.set_tab_layout(TabLayout::Vertical, cx);
                ws.next_id = 100;
                ws.spaces[0].tabs = [11, 12].map(saved_agent).into();
                ws.spaces[0].active = 1;
                ws.spaces[1].tabs = vec![saved_agent(21)];
            });
        });
        (workspace, cx, started)
    }

    /// [`restored`] as a launch without arguments leaves it.
    fn launched(
        cx: &mut TestAppContext,
    ) -> (Entity<Workspace>, VisualTestContext, Rc<Cell<usize>>) {
        let (workspace, mut cx, started) = restored(cx);
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.show_launch(None, None, window, cx)
        });
        (workspace, cx, started)
    }

    fn act<R>(
        workspace: &Entity<Workspace>,
        cx: &mut VisualTestContext,
        change: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
    ) -> R {
        let result = cx.update(|window, cx| workspace.update(cx, |ws, cx| change(ws, window, cx)));
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.run_until_parked();
        result
    }

    fn at_home(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
        let state = workspace.read_with(cx, |ws, _| ws.home.is_some());
        assert_eq!(
            state,
            cx.debug_bounds("command-center").is_some(),
            "drawn exactly while it is the home"
        );
        state
    }

    /// The accessible nodes whose id holds `id`.
    fn nodes(id: &str, cx: &mut VisualTestContext) -> Vec<serde_json::Value> {
        cx.simulate_accessibility_activation();
        cx.run_until_parked();
        let tree: serde_json::Value = cx
            .update(|window, _| window.debug_a11y_tree_json())
            .and_then(|json| serde_json::from_str(&json).ok())
            .expect("an accessibility tree");
        let named = |node: &&serde_json::Value| {
            node["element_id"]
                .as_str()
                .is_some_and(|name| name.contains(id))
        };
        let nodes = tree["nodes"].as_object().expect("nodes");
        nodes.values().filter(named).cloned().collect()
    }

    /// The entry as a screen reader hears it: its name, and whether it is on.
    fn entry(cx: &mut VisualTestContext) -> (String, bool) {
        let found = nodes("command-center-entry", cx);
        assert_eq!(found.len(), 1, "one entry");
        let aria = &found[0]["aria"];
        assert_eq!(aria["role"], "Button");
        (
            aria["label"].as_str().unwrap_or_default().to_owned(),
            aria["toggled"].as_str() == Some("True"),
        )
    }

    /// S1, S8: a launch shows the Command center instead of the last tab.
    /// The tabs come back unbuilt and no agent starts until one is opened.
    #[gpui::test]
    fn a_launch_shows_the_command_center_and_starts_no_agent(cx: &mut TestAppContext) {
        let (workspace, mut cx, started) = launched(cx);
        assert!(at_home(&workspace, &mut cx));
        assert_eq!(started.get(), 0, "no agent starts");
        workspace.read_with(&cx, |ws, cx| {
            assert!(ws.tab().is_none(), "no tab is shown");
            assert!(ws.panes.is_empty(), "no tab is built");
            assert_eq!(ws.spaces[0].tabs.len(), 2);
            // Not a tab, and not saved: what is saved is what was.
            let saved = ws.snapshot(cx);
            assert_eq!(saved.current, 0);
            assert_eq!(saved.workspaces[0].tabs.len(), 2);
            assert_eq!(saved.workspaces[0].active_tab, 1);
        });
        // The screens it opens start nothing either.
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.open_palette(crate::features::palette::Category::All, window, cx)
        });
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.close_overlay(window, cx)
        });
        assert!(at_home(&workspace, &mut cx), "closing a screen comes back");
        assert_eq!(started.get(), 0);
        assert!(workspace.read_with(&cx, |ws, _| ws.panes.is_empty()));

        act(&workspace, &mut cx, |ws, window, cx| {
            ws.activate(1, window, cx)
        });
        assert!(!at_home(&workspace, &mut cx));
        assert_eq!(started.get(), 1, "opening one starts it");
    }

    /// S1: a folder or a prompt on the command line opens directly.
    #[gpui::test]
    fn a_folder_or_a_prompt_on_the_command_line_opens_directly(cx: &mut TestAppContext) {
        for (folder, prompt) in [
            (Some(std::env::temp_dir()), None),
            (None, Some("hello".to_owned())),
        ] {
            let (workspace, mut cx, started) = restored(cx);
            act(&workspace, &mut cx, |ws, window, cx| {
                ws.show_launch(folder, prompt, window, cx)
            });
            assert!(!at_home(&workspace, &mut cx));
            assert!(workspace.read_with(&cx, |ws, _| ws.focused_pane().is_some()));
            assert_eq!(started.get(), 1);
        }
    }

    /// S1: the first run shows the welcome screen, over the Command center.
    #[gpui::test]
    fn the_welcome_screen_comes_before_the_command_center(cx: &mut TestAppContext) {
        if isolated(
            "features::workspace::command_center::tests::the_welcome_screen_comes_before_the_command_center",
        ) {
            return;
        }
        cx.executor().allow_parking();
        let (_, mut cx) = workspace_window(cx);
        let workspace = cx.update(|window, cx| {
            cx.set_global(InertTestBackend(Default::default()));
            cx.new(|cx| Workspace::new(None, None, None, window, cx))
        });
        workspace.read_with(&cx, |ws, _| {
            assert!(matches!(ws.overlay, Some((Overlay::Welcome(_), _))));
        });
        cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.close_overlay(window, cx)));
        workspace.read_with(&cx, |ws, _| {
            assert!(ws.overlay.is_none());
            assert!(ws.home.is_some());
        });
    }

    /// S1: opening any session, tab, workspace or pane leaves it.
    #[gpui::test]
    fn every_way_of_opening_something_leaves_the_command_center(cx: &mut TestAppContext) {
        if isolated(
            "features::workspace::command_center::tests::every_way_of_opening_something_leaves_the_command_center",
        ) {
            return;
        }
        type Open = Box<dyn Fn(&mut Workspace, &mut Window, &mut Context<Workspace>)>;
        let request = |folder: Option<PathBuf>, prompt: Option<&str>| OpenRequest {
            folder,
            prompt: prompt.map(str::to_owned),
            url: None,
            device: None,
        };
        let routes: Vec<(&str, Open)> = vec![
            (
                "the tab it was on",
                Box::new(|ws, window, cx| ws.activate(1, window, cx)),
            ),
            (
                "a tab's number",
                Box::new(|ws, window, cx| ws.activate_drawn(0, window, cx)),
            ),
            (
                "the next tab",
                Box::new(|ws, window, cx| ws.on_next_tab(&NextTab, window, cx)),
            ),
            (
                "the next agent",
                Box::new(|ws, window, cx| ws.step_agent(true, window, cx)),
            ),
            (
                "a tab in the palette",
                Box::new(|ws, window, cx| ws.go_to_tab(21, window, cx)),
            ),
            (
                "a new tab",
                Box::new(|ws, window, cx| ws.on_new_tab(&NewTab, window, cx)),
            ),
            (
                "the shown workspace's row",
                Box::new(|ws, window, cx| ws.select_workspace(0, window, cx)),
            ),
            (
                "another workspace's row",
                Box::new(|ws, window, cx| ws.select_workspace(1, window, cx)),
            ),
            (
                "a workspace's number",
                Box::new(|ws, window, cx| ws.go_to_workspace(1, window, cx)),
            ),
            (
                "the next workspace",
                Box::new(|ws, window, cx| ws.step_workspace(true, window, cx)),
            ),
            (
                "text for the composer",
                Box::new(|ws, window, cx| assert!(ws.insert_into_composer("hi", window, cx))),
            ),
            (
                "a folder from a later launch",
                Box::new(move |ws, window, cx| {
                    ws.open_request(request(Some(std::env::temp_dir()), None), window, cx)
                }),
            ),
            (
                "a prompt from a later launch",
                Box::new(move |ws, window, cx| {
                    ws.open_request(request(None, Some("hi")), window, cx)
                }),
            ),
            (
                "gsd workspace switch",
                Box::new(|ws, window, cx| {
                    let name = "A".into();
                    ws.workspace_command(
                        gentle_core::workspace_commands::Command::Switch { name },
                        window,
                        cx,
                    )
                    .unwrap();
                }),
            ),
            (
                "a guarded create",
                Box::new(|ws, window, cx| {
                    ws.save_workspace_selection(0, false, window, cx).unwrap()
                }),
            ),
        ];
        for (what, open) in routes {
            let (workspace, mut cx, _) = launched(cx);
            assert!(at_home(&workspace, &mut cx), "{what}");
            act(&workspace, &mut cx, |ws, window, cx| open(ws, window, cx));
            assert!(!at_home(&workspace, &mut cx), "{what} leaves it");
            assert!(
                workspace.read_with(&cx, |ws, _| ws.tab().is_some()),
                "{what} shows a tab"
            );
        }

        // A notice's click, a deep link or a sidebar row: a pane, wherever it is.
        let (workspace, mut cx, _) = launched(cx);
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.activate(0, window, cx)
        });
        let pane = workspace.read_with(&cx, |ws, _| ws.focused_pane().unwrap());
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.show_command_center(window, cx)
        });
        assert!(at_home(&workspace, &mut cx));
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.reveal_pane(pane, window, cx)
        });
        assert!(!at_home(&workspace, &mut cx));
        assert_eq!(
            workspace.read_with(&cx, |ws, _| ws.focused_pane()),
            Some(pane)
        );
    }

    /// S1: the keyboard is on the Command center: the hidden pane has no
    /// focus, and the shortcuts that act on a tab or pane don't reach it.
    #[gpui::test]
    fn the_hidden_pane_gets_no_keys(cx: &mut TestAppContext) {
        let (workspace, mut cx, _) = launched(cx);
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.activate(0, window, cx)
        });
        let pane = workspace.read_with(&cx, |ws, _| ws.focused_pane().unwrap());
        let focused = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                workspace.read(cx).panes[&pane]
                    .item
                    .focus
                    .contains_focused(window, cx)
            })
        };
        assert!(focused(&mut cx), "the shown pane has the keyboard");
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.on_toggle_pane_mode(&super::super::TogglePaneMode, window, cx)
        });
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.show_command_center(window, cx)
        });
        cx.update(|window, cx| {
            let ws = workspace.read(cx);
            assert!(!ws.pane_mode, "pane mode ends");
            assert!(ws.focus.is_focused(window));
        });
        assert!(!focused(&mut cx));
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.on_close_tab(&CloseTab, window, cx)
        });
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.run_palette_action(PaletteAction::ClosePane, window, cx)
        });
        assert_eq!(workspace.read_with(&cx, |ws, _| ws.spaces[0].tabs.len()), 2);
        assert!(at_home(&workspace, &mut cx), "it cannot be closed");
    }

    /// Closing is not opening: it stays on screen and starts no agent.
    #[gpui::test]
    fn closing_a_tab_or_a_workspace_keeps_the_command_center(cx: &mut TestAppContext) {
        let (workspace, mut cx, started) = launched(cx);
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.close_tab_by_id(12, window, cx)
        });
        assert!(at_home(&workspace, &mut cx));
        workspace.read_with(&cx, |ws, _| assert_eq!(ws.spaces[0].tabs.len(), 1));
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.delete_workspace(0, window, cx)
        });
        assert!(at_home(&workspace, &mut cx));
        workspace.read_with(&cx, |ws, _| {
            assert_eq!(ws.spaces.len(), 1);
            assert_eq!(ws.spaces[ws.current].name, "B");
        });
        // Its only workspace's last tab: the workspace stays, empty.
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.close_tab_by_id(21, window, cx)
        });
        assert!(at_home(&workspace, &mut cx));
        assert_eq!(started.get(), 0);
    }

    /// S1: with no workspace the screen still offers to open a folder.
    #[gpui::test]
    fn without_a_workspace_it_offers_to_open_a_folder(cx: &mut TestAppContext) {
        let (workspace, mut cx) = workspace_window(cx);
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.spaces.clear();
            ws.show_launch(None, None, window, cx);
            assert!(matches!(ws.overlay, Some((Overlay::Explorer(_), _))));
            ws.close_overlay(window, cx);
        });
        assert!(at_home(&workspace, &mut cx));
        assert_eq!(nodes("empty-open-folder", &mut cx).len(), 1);
    }

    /// S1: the count is of every workspace's sessions, and the entry says it.
    #[gpui::test]
    fn the_entry_counts_the_sessions_that_need_you_in_every_workspace(cx: &mut TestAppContext) {
        let (workspace, mut cx, _) = launched(cx);
        assert_eq!(entry(&mut cx), ("Command center".to_owned(), true));
        for tab in [11, 12, 21] {
            act(&workspace, &mut cx, |ws, window, cx| {
                ws.go_to_tab(tab, window, cx)
            });
        }
        let mut ask = |count: usize| {
            act(&workspace, &mut cx, |ws, _, cx| {
                for (index, pane) in ws.panes.values_mut().enumerate() {
                    pane.needs_you = index < count;
                }
                cx.notify();
            });
            assert_eq!(
                workspace.read_with(&cx, |ws, _| ws.sessions_needing_you()),
                count
            );
            entry(&mut cx)
        };
        assert_eq!(ask(0), ("Command center".to_owned(), false));
        assert_eq!(
            ask(1),
            ("Command center · 1 session needs you".to_owned(), false)
        );
        assert_eq!(
            ask(3),
            ("Command center · 3 sessions need you".to_owned(), false)
        );
    }

    /// S1: the entry is there, whole, in the three presentations at every
    /// width and interface size; a click goes back, and then no tab is shown
    /// as the selected one.
    #[gpui::test]
    fn the_entry_shows_in_the_three_presentations(cx: &mut TestAppContext) {
        for (layout, compact) in [
            (TabLayout::Vertical, false),
            (TabLayout::Vertical, true),
            (TabLayout::Horizontal, false),
        ] {
            for width in [720., 1280.] {
                for scale in [0.8, 1., 1.5] {
                    let what = format!("{layout:?}, compact {compact}, {width} px at {scale}");
                    let (workspace, mut cx, _) = launched(cx);
                    cx.simulate_resize(size(px(width), px(600.)));
                    cx.update(|_, cx| {
                        gpui_kit::component::Theme::global_mut(cx).font_size = px(16. * scale)
                    });
                    act(&workspace, &mut cx, |ws, window, cx| {
                        ws.set_tab_layout(layout, cx);
                        ws.set_sidebar_compact(compact, cx);
                        // More tabs than the strip has room for.
                        ws.spaces[0].tabs.extend((30..38).map(saved_agent));
                        ws.activate(0, window, cx);
                    });
                    act(&workspace, &mut cx, |ws, _, cx| {
                        for pane in ws.panes.values_mut() {
                            pane.needs_you = true;
                        }
                        cx.notify();
                    });
                    assert!(!at_home(&workspace, &mut cx), "{what}");
                    let bounds = cx.debug_bounds("command-center-entry").expect(&what);
                    assert!(bounds.size.width >= px(16. * scale), "{what}: {bounds:?}");
                    assert!(
                        bounds.left() >= px(0.) && bounds.right() <= px(width),
                        "{what}"
                    );
                    let count = cx.debug_bounds("command-center-count").expect(&what);
                    assert!(
                        count.left() >= bounds.left() && count.right() <= bounds.right(),
                        "{what}: the count {count:?} is cut off in {bounds:?}"
                    );
                    let in_title = bounds.bottom() <= px(36. * scale);
                    assert_eq!(
                        in_title,
                        layout == TabLayout::Horizontal,
                        "{what}: {bounds:?}"
                    );
                    if layout == TabLayout::Horizontal {
                        let actions = cx.debug_bounds("title-bar-actions").expect(&what);
                        assert!(actions.right() <= px(width), "{what}");
                        assert!(bounds.right() <= actions.left(), "{what}");
                    }
                    cx.simulate_click(bounds.center(), Modifiers::none());
                    cx.run_until_parked();
                    cx.update(|window, cx| {
                        let _ = window.draw(cx);
                    });
                    assert!(at_home(&workspace, &mut cx), "{what}");
                    let home = cx.debug_bounds("command-center").unwrap();
                    assert!(home.right() <= px(width), "{what}");
                    workspace.read_with(&cx, |ws, cx| {
                        assert!(
                            !ws.sidebar_tabs(0, cx).iter().any(|tab| tab.shown),
                            "{what}"
                        );
                    });
                }
            }
        }
    }

    /// S1: the title bar's strip selects no tab while it shows.
    #[gpui::test]
    fn the_strip_selects_no_tab_at_the_command_center(cx: &mut TestAppContext) {
        let (workspace, mut cx, _) = launched(cx);
        act(&workspace, &mut cx, |ws, _, cx| {
            ws.set_tab_layout(TabLayout::Horizontal, cx)
        });
        let selected = |cx: &mut VisualTestContext| {
            let tabs = nodes("tab", cx);
            let tabs = tabs.iter().filter(|node| node["aria"]["role"] == "Tab");
            let on = tabs.clone().filter(|tab| tab["aria"]["selected"] == true);
            (tabs.count(), on.count())
        };
        assert_eq!(selected(&mut cx), (2, 0));
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.activate(0, window, cx)
        });
        assert_eq!(selected(&mut cx), (2, 1));
    }

    /// S1: what floats over the panes is hidden with them, and comes back.
    #[gpui::test]
    fn cards_and_web_views_hide_while_it_shows(cx: &mut TestAppContext) {
        let (workspace, mut cx, _) = launched(cx);
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.activate(0, window, cx);
            ws.open_web("about:blank#card".into(), None, true, window, cx);
        });
        let covered = |cx: &mut VisualTestContext| {
            workspace.read_with(cx, |ws, cx| {
                let (_, panel) = ws.find_stage("1", cx).unwrap();
                panel.read(cx).surface().read(cx).is_covered()
            })
        };
        assert!(!covered(&mut cx));
        assert!(!workspace.read_with(&cx, |ws, _| ws.web_shown.is_empty()));
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.show_command_center(window, cx)
        });
        assert!(covered(&mut cx));
        assert!(
            cx.debug_bounds("browser-address").is_none(),
            "no card is drawn"
        );
        assert!(workspace.read_with(&cx, |ws, _| ws.web_shown.is_empty()));
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.activate(0, window, cx)
        });
        assert!(!covered(&mut cx));
        assert!(cx.debug_bounds("browser-address").is_some());
    }

    /// In a window with no room to dock it, the tool that floated over the
    /// panes doesn't cover the Command center; asked for there, it shows.
    #[gpui::test]
    fn a_floating_tool_hides_until_it_is_asked_for_again(cx: &mut TestAppContext) {
        let folder = crate::TestDir::new();
        let (workspace, mut cx, _) = restored(cx);
        cx.simulate_resize(size(px(720.), px(600.)));
        let root = folder.0.clone();
        act(&workspace, &mut cx, |ws, window, cx| {
            crate::features::files::init(cx);
            ws.sidebar =
                Some(cx.new(|cx| crate::features::files::FileTreeView::new(root, window, cx)));
            ws.activate(0, window, cx);
            ws.toggle_sidebar(window, cx);
        });
        let floats = |cx: &mut VisualTestContext| !nodes("close-responsive-tool", cx).is_empty();
        assert!(floats(&mut cx), "over the panes");
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.show_command_center(window, cx)
        });
        assert!(!floats(&mut cx), "not over the Command center");
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.request_sidebar(window, cx)
        });
        assert!(floats(&mut cx), "until it is asked for");
        assert!(at_home(&workspace, &mut cx));
    }

    /// The devices panel is hidden there, not closed: its button leaves for
    /// the tab and shows it.
    #[gpui::test]
    fn the_devices_button_shows_the_panel_over_the_tab(cx: &mut TestAppContext) {
        let (workspace, mut cx, _) = launched(cx);
        // Room to show the panel, so the button would hide it if it were seen.
        cx.simulate_resize(size(px(1800.), px(900.)));
        for _ in 0..2 {
            act(&workspace, &mut cx, |ws, window, cx| {
                ws.show_command_center(window, cx);
                ws.toggle_devices(window, cx);
            });
            // Past the end of its slide, in or out, which runs in real time.
            std::thread::sleep(std::time::Duration::from_millis(350));
            cx.executor()
                .advance_clock(std::time::Duration::from_secs(1));
            cx.run_until_parked();
            assert!(!at_home(&workspace, &mut cx));
            assert!(workspace.read_with(&cx, |ws, cx| ws.devices.read(cx).visible()));
        }
    }

    /// S1: its command in the palette, and its action, go back to it.
    #[gpui::test]
    fn the_command_and_the_action_go_back_to_it(cx: &mut TestAppContext) {
        let (workspace, mut cx, _) = launched(cx);
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.activate(0, window, cx)
        });
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.run_palette_action(PaletteAction::CommandCenter, window, cx)
        });
        assert!(at_home(&workspace, &mut cx));
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.activate(0, window, cx)
        });
        cx.dispatch_action(super::super::ShowCommandCenter);
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(at_home(&workspace, &mut cx));
        // The window's shortcuts still answer there.
        cx.dispatch_action(NextWorkspace);
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(!at_home(&workspace, &mut cx));
    }
}
