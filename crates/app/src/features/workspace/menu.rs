//! Right-click context menus and inline workspace rename owned by the
//! workspace, so their open state can suppress tooltips and hide native web
//! views under them.

use super::tab_panel::{MultiTabMenu, TabMenu, keyed_menu_item};
use super::*;
use crate::shared::language;
use gentle_core::workspace_groups::WorkspaceGroupBy;
use gentle_core::workspaces::WorkspaceOrder;

/// A context menu built and positioned by the workspace. Kept here instead
/// of gpui-kit's `ContextMenu` so the workspace knows when any menu is open.
pub(super) struct OpenMenu {
    key: &'static str,
    menu: Entity<PopupMenu>,
    position: Point<Pixels>,
    focus_handle: FocusHandle,
    previous_focus: Option<FocusHandle>,
    _subscription: Subscription,
}

/// What an item of a workspace's `+` menu (or a machine workspace's
/// right-click menu) does, once the menu closed.
pub(super) type AddMenuAction = Rc<dyn Fn(&mut Workspace, &mut Window, &mut Context<Workspace>)>;

/// An item of a workspace's right-click menu, local or on another machine:
/// both show it with the same label and icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SpaceMenuItem {
    Rename,
    ProjectGroup,
    Badge,
    MoveUp,
    MoveDown,
    NewAgentTab,
    NewTerminalTab,
    NewCanvasTab,
    NewTowerTab,
    NewWorkspace,
    Delete,
}

impl SpaceMenuItem {
    /// Its label and icon, with no action yet.
    pub fn item(self, cx: &App) -> PopupMenuItem {
        let (key, icon) = match self {
            Self::Rename => ("workspace.menu.rename", IconName::Pencil),
            Self::ProjectGroup => ("workspace.menu.project_group", IconName::FolderPlus),
            Self::Badge => ("workspace.menu.badge", IconName::Palette),
            Self::MoveUp => ("workspace.tabs.move_up", IconName::ArrowUp),
            Self::MoveDown => ("workspace.tabs.move_down", IconName::ArrowDown),
            Self::NewAgentTab => ("workspace.menu.new_agent_tab", IconName::Bot),
            Self::NewTerminalTab => ("workspace.menu.new_terminal_tab", IconName::SquareTerminal),
            Self::NewCanvasTab => ("workspace.menu.new_canvas_tab", IconName::PenTool),
            Self::NewTowerTab => ("workspace.menu.new_tower_tab", IconName::Building2),
            Self::NewWorkspace => ("workspace.menu.new_workspace", IconName::FolderPlus),
            Self::Delete => ("workspace.menu.delete", IconName::Trash),
        };
        PopupMenuItem::new(language::text(cx, key)).icon(Icon::new(icon))
    }
}

/// `item` doing `action` once the menu closed and its event dispatch is
/// left (it may construct a session and its backend); without one, greyed.
pub(super) fn deferred_item(
    item: PopupMenuItem,
    weak: &WeakEntity<Workspace>,
    action: Option<AddMenuAction>,
) -> PopupMenuItem {
    let Some(action) = action else {
        return item.disabled(true);
    };
    let weak = weak.clone();
    item.on_click(move |_, window, cx| {
        let action = action.clone();
        let _ = weak.update(cx, |this, cx| {
            this.close_menu(window, cx);
            cx.spawn_in(window, async move |this, cx| {
                let _ = this.update_in(cx, |this, window, cx| action(this, window, cx));
            })
            .detach();
        });
    })
}

/// The items of a workspace's `+` menu ([`Workspace::open_add_menu`]):
/// without `terminal` New terminal isn't offered; without `resume`,
/// Continue last session shows greyed.
pub(super) struct AddMenu {
    pub agent: AddMenuAction,
    pub terminal: Option<AddMenuAction>,
    pub resume: Option<AddMenuAction>,
}

/// Where a workspace menu was opened from: the inline rename field draws in
/// that same place.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum WorkspaceMenuSource {
    Chip,
    SidebarRow,
}

/// The inline rename field of a project group being renamed.
pub(super) struct GroupRename {
    pub name: String,
    pub input: Entity<InputState>,
    pub _subscription: Subscription,
}

/// The inline rename field of a workspace being renamed.
pub(super) struct WorkspaceRename {
    pub index: usize,
    pub source: WorkspaceMenuSource,
    pub project_group: bool,
    /// What the field opened with.
    from: String,
    pub input: Entity<InputState>,
    pub _subscription: Subscription,
}

impl Workspace {
    /// Whether any workspace-owned popup (context menu, badge picker, or
    /// a machine row's launcher popover) is open. Tooltips on
    /// workspaces and tabs are gated on this being false.
    pub(super) fn popups_open(&self) -> bool {
        self.open_menu.is_some()
            || self.badge_picker.is_some()
            || !self.machine_launchers_open.is_empty()
    }

    /// Whether the menu opened under `key` is the one open.
    pub(super) fn menu_open(&self, key: &str) -> bool {
        self.open_menu.as_ref().is_some_and(|open| open.key == key)
    }

    pub(super) fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(menu) = self.open_menu.take() {
            if Some(menu.focus_handle.clone()) == window.focused(cx) {
                if let Some(prev) = menu.previous_focus {
                    prev.focus(window, cx);
                } else {
                    self.focus_active(window, cx);
                }
            }
            crate::features::browser::popover_open(menu.key, false, window, cx);
            // With every popup gone, a leave one's occlusion swallowed is
            // settled against where the pointer really is.
            self.workspace_order_popups_closed(window, cx);
            cx.notify();
        }
    }

    /// Close every owned popup (menu or badge picker).
    pub(super) fn close_popups(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_menu(window, cx);
        self.close_badge_picker(window, cx);
    }

    pub(super) fn open_owned_menu<F>(
        &mut self,
        key: &'static str,
        position: Point<Pixels>,
        build: F,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) where
        F: FnOnce(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
    {
        self.close_popups(window, cx);
        let previous_focus = window.focused(cx);
        let menu = PopupMenu::build(window, cx, build);
        menu.focus_handle(cx).focus(window, cx);
        let menu_for_dismiss = menu.clone();
        let subscription = cx.subscribe_in(
            &menu,
            window,
            move |this, _, _: &DismissEvent, window, cx| {
                if this
                    .open_menu
                    .as_ref()
                    .is_some_and(|m| m.menu == menu_for_dismiss)
                {
                    this.close_menu(window, cx);
                }
            },
        );
        crate::features::browser::popover_open(key, true, window, cx);
        let focus_handle = menu.focus_handle(cx);
        self.open_menu = Some(OpenMenu {
            key,
            menu,
            position,
            focus_handle,
            previous_focus,
            _subscription: subscription,
        });
        cx.notify();
    }

    /// The plus in a workspace row opens a menu of ways to start a tab there
    /// (agent, terminal, or continuing its last session), independent of the
    /// row's selection and drag handlers.
    pub(super) fn open_workspace_add_menu(
        &mut self,
        index: usize,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(space) = self.spaces.get(index) else {
            return;
        };
        let id = space.id;
        let name = space.name.clone();
        let tab = |kind: PaneKind| -> AddMenuAction {
            let name = name.clone();
            Rc::new(move |this, window, cx| {
                if let Some(index) = this.spaces.iter().position(|space| space.name == name) {
                    this.open_workspace_tab(index, kind, window, cx);
                }
            })
        };
        let actions = AddMenu {
            agent: tab(PaneKind::Agent),
            terminal: Some(tab(PaneKind::Terminal)),
            resume: Some(Rc::new(move |this, window, cx| {
                if let Some(index) = this.spaces.iter().position(|space| space.id == id) {
                    this.continue_last_session_in(index, window, cx);
                }
            })),
        };
        self.open_add_menu("workspace-add-menu", position, actions, window, cx);
    }

    /// A workspace's `+` menu, local or on another machine: New agent, New
    /// terminal (when `actions` has one) and Continue last session (greyed
    /// without one). An item closes the menu, then acts once the popup's
    /// event dispatch is left (it may construct a session and its backend).
    pub(super) fn open_add_menu(
        &mut self,
        key: &'static str,
        position: Point<Pixels>,
        actions: AddMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let weak = cx.entity().downgrade();
        self.open_owned_menu(
            key,
            position,
            move |menu, window, cx| {
                let item = |key: &'static str, icon: IconName, action: Option<AddMenuAction>| {
                    let item = PopupMenuItem::new(language::text(cx, key)).icon(Icon::new(icon));
                    deferred_item(item, &weak, action)
                };
                let AddMenu {
                    agent,
                    terminal,
                    resume,
                } = actions;
                let new_agent = item(
                    "workspace.menu.new_agent",
                    PaneKind::Agent.icon(),
                    Some(agent),
                );
                let new_terminal = terminal.map(|terminal| {
                    item(
                        "workspace.menu.new_terminal",
                        PaneKind::Terminal.icon(),
                        Some(terminal),
                    )
                });
                let resume = item(
                    "workspace.menu.continue_last_session",
                    IconName::RotateCcwClock,
                    resume,
                );
                let mut menu = menu
                    .min_w(rems(160. / 16.).to_pixels(window.rem_size()))
                    .item(new_agent);
                if let Some(new_terminal) = new_terminal {
                    menu = menu.item(new_terminal);
                }
                menu.item(resume)
            },
            window,
            cx,
        );
    }

    /// Right-click on a workspace chip, header or row opens this menu.
    pub(super) fn open_workspace_menu(
        &mut self,
        index: usize,
        source: WorkspaceMenuSource,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let can_delete = self.spaces.len() >= 2;
        let weak = cx.entity().downgrade();
        self.open_owned_menu(
            "workspace-menu",
            position,
            move |menu, window, cx| {
                Self::build_workspace_menu(menu, weak, index, source, can_delete, window, cx)
            },
            window,
            cx,
        );
    }

    fn build_workspace_menu(
        menu: PopupMenu,
        weak: WeakEntity<Self>,
        index: usize,
        source: WorkspaceMenuSource,
        can_delete: bool,
        window: &Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let rename = weak.clone();
        let group = weak.clone();
        let badge = weak.clone();
        let agent = weak.clone();
        let terminal = weak.clone();
        let canvas = weak.clone();
        let tower = weak.clone();
        let new_space = weak.clone();
        let delete = weak;
        let menu = menu
            .min_w(rems(220. / 16.).to_pixels(window.rem_size()))
            .item(
                SpaceMenuItem::Rename
                    .item(cx)
                    .on_click(move |_, window, cx| {
                        let _ = rename.update(cx, |this, cx| {
                            this.start_workspace_rename(index, source, window, cx)
                        });
                    }),
            );
        // Not while the status sections draw: they show no project group, so
        // the change would be invisible.
        let menu = if source == WorkspaceMenuSource::SidebarRow
            && workspace_group::choice(cx) == WorkspaceGroupBy::None
        {
            menu.item(
                SpaceMenuItem::ProjectGroup
                    .item(cx)
                    .on_click(move |_, window, cx| {
                        let _ = group.update(cx, |this, cx| {
                            this.start_workspace_edit(index, source, true, window, cx);
                        });
                    }),
            )
        } else {
            menu
        };
        menu.item(
            SpaceMenuItem::Badge
                .item(cx)
                .on_click(move |_, window, cx| {
                    let _ = badge.update(cx, |this, cx| {
                        // Open the picker where the menu was.
                        if let Some(position) = this.open_menu.as_ref().map(|m| m.position) {
                            this.open_badge_picker(
                                super::badge::BadgeTarget::Workspace(index),
                                position,
                                window,
                                cx,
                            )
                        }
                    });
                }),
        )
        .separator()
        .item(
            SpaceMenuItem::NewAgentTab
                .item(cx)
                .on_click(move |_, window, cx| {
                    let _ = agent.update(cx, |this, cx| {
                        this.switch_workspace(index, window, cx);
                        let Some(root) = this.space().map(|s| s.root.clone()) else {
                            return;
                        };
                        this.open_tab(PaneKind::Agent, root, None, None, window, cx);
                    });
                }),
        )
        .item(
            SpaceMenuItem::NewTerminalTab
                .item(cx)
                .on_click(move |_, window, cx| {
                    let _ = terminal.update(cx, |this, cx| {
                        this.switch_workspace(index, window, cx);
                        let Some(root) = this.space().map(|s| s.root.clone()) else {
                            return;
                        };
                        this.open_tab(PaneKind::Terminal, root, None, None, window, cx);
                    });
                }),
        )
        .item(
            SpaceMenuItem::NewCanvasTab
                .item(cx)
                .on_click(move |_, window, cx| {
                    let _ = canvas.update(cx, |this, cx| {
                        this.switch_workspace(index, window, cx);
                        let Some(root) = this.space().map(|s| s.root.clone()) else {
                            return;
                        };
                        this.open_tab(PaneKind::Canvas, root, None, None, window, cx);
                    });
                }),
        )
        .item(
            SpaceMenuItem::NewTowerTab
                .item(cx)
                .on_click(move |_, window, cx| {
                    let _ = tower.update(cx, |this, cx| {
                        // Gentle Tower is one tab per window: an open one
                        // is revealed wherever it is; only a new one opens
                        // in this workspace.
                        let open = this.panes.values().any(|p| p.item.kind == PaneKind::Tower);
                        if !open {
                            this.switch_workspace(index, window, cx);
                        }
                        this.open_tower(window, cx);
                    });
                }),
        )
        .separator()
        .item(
            SpaceMenuItem::NewWorkspace
                .item(cx)
                .on_click(move |_, window, cx| {
                    let _ =
                        new_space.update(cx, |this, cx| this.open_workspace_switcher(window, cx));
                }),
        )
        .separator()
        .item(
            SpaceMenuItem::Delete
                .item(cx)
                .disabled(!can_delete)
                .on_click(move |_, window, cx| {
                    let _ = delete.update(cx, |this, cx| {
                        this.confirm_delete_workspace(index, window, cx)
                    });
                }),
        )
    }

    /// Right-click on a tab: on one of a 2+ selection, Pin/Unpin and Close
    /// for the whole selection; otherwise the tab's own menu (vertical tabs
    /// keep Move up/down, horizontal ones are compact).
    pub(super) fn open_tab_menu(
        &mut self,
        tab: TabMenu,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let weak = cx.entity().downgrade();
        let ids = self.selected_tab_ids(tab.space);
        if ids.len() >= 2 && ids.contains(&tab.id) {
            let selection = MultiTabMenu {
                space: tab.space,
                any_unpinned: self.spaces[tab.space]
                    .tabs
                    .iter()
                    .any(|t| !t.pinned && ids.contains(&t.id)),
                count: ids.len(),
                ids,
            };
            self.open_owned_menu(
                "tab-menu",
                position,
                move |menu, _, cx| Self::multi_tab_actions_menu(menu, weak, selection, cx),
                window,
                cx,
            );
        } else {
            self.open_owned_menu(
                "tab-menu",
                position,
                move |menu, _, cx| Self::tab_actions_menu(menu, weak, tab, cx),
                window,
                cx,
            );
        }
    }

    /// The chip's workspace rows: the workspaces it lists (the eight used
    /// last, the current one always — `chip_workspaces`) in the order
    /// the sidebar draws them for the numbered shortcuts — the drawn
    /// sections' own while the expanded sidebar draws them, the flat
    /// drawn order on the compact rail, the fresh flat one while no
    /// panel draws, and with Group by: None the project groups' drawn
    /// order ([`Self::keyboard_workspace_order`], what
    /// [`Workspace::go_to_workspace`] reads) — folded rows included
    /// ([`Self::drawn_grouped_order`]): the chip lists every workspace,
    /// while the keyboard skips a folded section's rows and the ones a
    /// search hides, so a row's place in the chip is no promise of the
    /// shortcut that opens it.
    fn chip_workspaces_in_sidebar_order(&self, window: &Window, cx: &App) -> Vec<(usize, String)> {
        let last_active: Vec<u64> = self.spaces.iter().map(|s| s.last_active).collect();
        // The keyboard's sections walk skips the folded ones, and the
        // chip lists every workspace: the flattened sections hold the
        // walked rows in the same order, the folded ones at their
        // place beside them.
        let drawn = match self.grouped_keyboard_walk(window, cx) {
            Some((walked, _)) if !walked.is_empty() || self.searching(cx) => {
                self.drawn_grouped_order(cx)
            }
            _ => self.keyboard_workspace_order(window, cx),
        };
        let mut place = vec![0; self.spaces.len()];
        for (at, &index) in drawn.iter().enumerate() {
            place[index] = at;
        }
        let mut names: Vec<_> = gentle_core::workspaces::chip_workspaces(
            &last_active,
            self.current,
            gentle_core::workspaces::CHIP_WORKSPACES,
        )
        .into_iter()
        .map(|index| (index, self.spaces[index].name.clone()))
        .collect();
        names.sort_by_key(|(index, _)| place[*index]);
        names
    }

    /// Primary workspace menu stays available in either placement. It lists
    /// the workspaces used most recently (the shown one always), in the
    /// order the sidebar draws them for the numbered shortcuts, folded
    /// rows included; Search workspaces… reaches the rest. Then the machines
    /// this computer reaches, each with its sessions in the order they are
    /// drawn, and, when connected, a new one: what the sidebar's Machines
    /// holds, for horizontal tabs. One
    /// item is checked: the selection the shortcuts act on.
    pub(super) fn open_workspace_selector(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let workspace = cx.entity().downgrade();
        let layout = self.tab_layout;
        let compact = self.sidebar_compact;
        let names: Vec<_> = self
            .chip_workspaces_in_sidebar_order(window, cx)
            .into_iter()
            .map(|(index, name)| (index, name, self.workspace_selected(index)))
            .collect();
        let selected = self.selected_machine.clone();
        let shown = self.focused_pane().and_then(|pane| {
            let at = self
                .panes
                .get(&pane)?
                .session
                .as_ref()?
                .read(cx)
                .remote_session()?;
            Some((at.machine.clone(), at.session.clone()))
        });
        let machines: Vec<_> = crate::features::remote::get(cx)
            .map(|state| {
                state
                    // This machine's sessions are the workspaces' tabs.
                    .other_machines()
                    .map(|m| {
                        // The chip lists a machine's sessions in the order
                        // the sidebar draws them ([`workspace_order`]).
                        let sessions: Vec<_> = self
                            .machine_session_order(m, cx)
                            .into_iter()
                            .map(|at| {
                                let info = &m.sessions[at];
                                let at = crate::features::remote::SessionRef {
                                    machine: m.saved.fingerprint.clone(),
                                    machine_name: m.saved.name.clone(),
                                    session: info.id.clone(),
                                    title: info.title.clone(),
                                };
                                // Its title, and what it does unless idle.
                                let label = match m.status(info) {
                                    Some(status)
                                        if status.tone
                                            != gentle_core::remote_machines::Tone::Quiet
                                            || m.last_seen.is_some() =>
                                    {
                                        format!("{} · {}", info.title, status.short)
                                    }
                                    _ => info.title.clone(),
                                };
                                (at, label)
                            })
                            .collect();
                        (
                            m.saved.fingerprint.clone(),
                            m.saved.name.clone(),
                            m.state == crate::features::remote::MachineState::Connected,
                            m.bots.supported,
                            sessions,
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.open_owned_menu(
            "workspace-selector",
            position,
            move |mut menu, _, cx| {
                for (index, name, chosen) in names {
                    let weak = workspace.clone();
                    menu = menu.item(PopupMenuItem::new(name).checked(chosen).on_click(
                        move |_, window, cx| {
                            let _ =
                                weak.update(cx, |ws, cx| ws.switch_workspace(index, window, cx));
                        },
                    ));
                }
                let weak = workspace.clone();
                menu = menu.item(
                    keyed_menu_item(
                        language::text(cx, "workspace.selector.search"),
                        &OpenWorkspaces,
                    )
                    .on_click(move |_, window, cx| {
                        let _ = weak.update(cx, |ws, cx| ws.open_workspace_switcher(window, cx));
                    }),
                );
                menu = menu.item(Self::bots_menu_item(
                    language::text(cx, "bots.title"),
                    gentle_core::remote_machines::THIS_MACHINE.to_owned(),
                    workspace.clone(),
                ));
                if !machines.is_empty() {
                    menu = menu
                        .separator()
                        .label(language::text(cx, "workspace.machines.section"));
                }
                for (fingerprint, name, connected, bots, sessions) in machines {
                    let weak = workspace.clone();
                    let machine = fingerprint.clone();
                    let on_machine = selected.as_deref() == Some(fingerprint.as_str())
                        && shown.as_ref().is_none_or(|(m, _)| *m != fingerprint);
                    menu = menu.item(
                        PopupMenuItem::new(name.clone())
                            .icon(Icon::new(IconName::Server))
                            .checked(on_machine)
                            .on_click(move |_, _, cx| {
                                let _ = weak
                                    .update(cx, |ws, cx| ws.select_machine(machine.clone(), cx));
                            }),
                    );
                    for (at, label) in sessions {
                        let weak = workspace.clone();
                        let checked = shown.as_ref().is_some_and(|(m, s)| {
                            *m == at.machine
                                && *s == at.session
                                && selected.as_deref() == Some(m.as_str())
                        });
                        menu = menu.item(
                            PopupMenuItem::new(label)
                                .icon(Icon::new(IconName::MessageSquare))
                                .checked(checked)
                                .on_click(move |_, window, cx| {
                                    let _ = weak.update(cx, |ws, cx| {
                                        ws.on_open_remote_session(
                                            &crate::features::remote::OpenSession(at.clone()),
                                            window,
                                            cx,
                                        )
                                    });
                                }),
                        );
                    }
                    if bots {
                        menu = menu.item(Self::bots_menu_item(
                            language::text(cx, "bots.on_machine").replace("{}", &name),
                            fingerprint.clone(),
                            workspace.clone(),
                        ));
                    }
                    if connected {
                        let weak = workspace.clone();
                        menu = menu.item(
                            PopupMenuItem::new(
                                language::text(cx, "workspace.machines.new_session_on")
                                    .replace("{}", &name),
                            )
                            .icon(Icon::new(IconName::Plus))
                            .on_click(move |_, window, cx| {
                                let _ = weak.update(cx, |ws, cx| {
                                    ws.open_remote_explorer(fingerprint.clone(), None, window, cx)
                                });
                            }),
                        );
                    }
                }
                Self::tab_placement_menu(menu.separator(), layout, compact, workspace, cx)
            },
            window,
            cx,
        );
    }

    fn bots_menu_item(label: String, target: String, workspace: WeakEntity<Self>) -> PopupMenuItem {
        PopupMenuItem::new(label)
            .icon(Icon::new(IconName::Bot))
            .on_click(move |_, window, cx| {
                let _ = workspace.update(cx, |ws, cx| ws.reveal_bots(target.clone(), window, cx));
            })
    }

    /// Right-click on empty space of the tab area opens this menu.
    pub(super) fn open_empty_area_menu(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let weak = cx.entity().downgrade();
        let layout = self.tab_layout;
        let compact = self.sidebar_compact;
        self.open_owned_menu(
            "workspace-empty-area",
            position,
            move |menu, _, cx| Self::empty_area_menu(menu, weak, layout, compact, cx),
            window,
            cx,
        );
    }

    /// Open the inline name field for workspace `index` in the place the menu
    /// was opened.
    pub(super) fn start_workspace_rename(
        &mut self,
        index: usize,
        source: WorkspaceMenuSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_workspace_edit(index, source, false, window, cx);
    }

    fn start_workspace_edit(
        &mut self,
        index: usize,
        source: WorkspaceMenuSource,
        project_group: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(space) = self.spaces.get(index) else {
            return;
        };
        let name = if project_group {
            space.project_group.clone().unwrap_or_default()
        } else {
            space.name.clone()
        };
        self.finish_workspace_rename(false, window, cx);
        let len = name.len();
        let input = cx.new(|cx| {
            let input = InputState::new(window, cx).default_value(name.clone());
            if project_group {
                input.placeholder(language::text(
                    cx,
                    "workspace.menu.project_group_placeholder",
                ))
            } else {
                input
            }
        });
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } | InputEvent::Blur => {
                    this.finish_workspace_rename(true, window, cx)
                }
                _ => {}
            },
        );
        input.update(cx, |state, cx| {
            state.focus(window, cx);
            state.set_selected_range(0..len, cx);
        });
        self.workspace_rename = Some(WorkspaceRename {
            index,
            source,
            project_group,
            from: name,
            input,
            _subscription: subscription,
        });
        cx.notify();
    }

    pub(super) fn cancel_workspace_rename(
        &mut self,
        _: &Escape,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.finish_workspace_rename(false, window, cx);
    }

    /// Close the workspace rename field; with `commit`, a non-empty name is
    /// applied via `rename_workspace` (which keeps it unique).
    pub(super) fn finish_workspace_rename(
        &mut self,
        commit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(rename) = self.workspace_rename.take() else {
            return;
        };
        let focused = rename.input.focus_handle(cx).is_focused(window);
        let typed = rename.input.read(cx).value();
        let name = typed.trim().to_string();
        cx.notify();
        if focused {
            self.focus_active(window, cx);
        }
        // An untouched field changes nothing: `gsd` or a paired phone may
        // have renamed the workspace since it opened.
        if !commit || typed == rename.from {
            return;
        }
        if rename.project_group {
            let Some(space) = self.spaces.get_mut(rename.index) else {
                return;
            };
            if name.is_empty() {
                if space.project_group.take().is_some() {
                    // Leaving a group moves rows: a keyboard cycle's
                    // captured order no longer describes them.
                    self.workspace_cycle = None;
                    self.schedule_save(cx);
                }
            } else if space.project_group.as_ref() != Some(&name) {
                // Committing an unchanged field shouldn't reveal a folded group.
                self.assign_workspace_to_group(rename.index, &name, cx);
            }
        } else if !name.is_empty() {
            self.rename_workspace(rename.index, name, cx);
        }
    }

    /// Cancel the workspace or group rename without moving focus (used when the UI
    /// context that held the field is going away, e.g. layout toggle).
    pub(super) fn cancel_workspace_rename_state(&mut self, cx: &mut Context<Self>) {
        let group = self.group_rename.take().is_some();
        if self.workspace_rename.take().is_some() || group {
            cx.notify();
        }
    }

    /// Whether workspace `index` is being renamed from `source`.
    pub(super) fn renaming_workspace(&self, index: usize, source: WorkspaceMenuSource) -> bool {
        self.workspace_rename
            .as_ref()
            .is_some_and(|r| r.index == index && r.source == source)
    }

    /// Render the owned context menu, if any, deferred and anchored like the
    /// badge picker.
    pub(super) fn render_context_menu(&self, _cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.open_menu.as_ref()?;
        Some(
            deferred(
                anchored()
                    .position(menu.position)
                    .snap_to_window_with_margin(px(8.))
                    .child(menu.menu.clone()),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    /// The inline rename field shown in place of a workspace name.
    pub(super) fn workspace_rename_input(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(rename) = self.workspace_rename.as_ref() else {
            return div().into_any_element();
        };
        div()
            .flex_1()
            .min_w_0()
            .h(rems(20. / 16.))
            .px_1()
            .rounded_md()
            .bg(ui::well())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            // The field's own Cut/Copy/Paste menu is the only one.
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_action(cx.listener(Self::cancel_workspace_rename))
            .child(Input::new(&rename.input).appearance(false).xsmall())
            .into_any_element()
    }
}

/// Project groups: their menu, inline rename, membership changes and the
/// `+` that opens a workspace straight into one.
impl Workspace {
    /// Whether any workspace belongs to project group `name`.
    pub(super) fn project_group_exists(&self, name: &str) -> bool {
        self.spaces
            .iter()
            .any(|space| space.project_group.as_deref() == Some(name))
    }

    /// Right-click on a group header, or its menu button, opens this menu.
    pub(super) fn open_project_menu(
        &mut self,
        name: String,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let weak = cx.entity().downgrade();
        self.open_owned_menu(
            "project-menu",
            position,
            move |menu, window, cx| {
                let (rename, badge, add, ungroup) =
                    (weak.clone(), weak.clone(), weak.clone(), weak.clone());
                let (n1, n2, n3, n4) = (name.clone(), name.clone(), name.clone(), name.clone());
                menu.min_w(rems(220. / 16.).to_pixels(window.rem_size()))
                    .item(
                        PopupMenuItem::new(language::text(cx, "workspace.group.rename"))
                            .icon(Icon::new(IconName::Pencil))
                            .on_click(move |_, window, cx| {
                                let name = n1.clone();
                                let _ = rename.update(cx, |this, cx| {
                                    this.start_group_rename(name, window, cx)
                                });
                            }),
                    )
                    .item(
                        PopupMenuItem::new(language::text(cx, "workspace.group.badge"))
                            .icon(Icon::new(IconName::Palette))
                            .on_click(move |_, window, cx| {
                                let name = n2.clone();
                                let _ = badge.update(cx, |this, cx| {
                                    if let Some(position) =
                                        this.open_menu.as_ref().map(|m| m.position)
                                    {
                                        this.open_badge_picker(
                                            super::badge::BadgeTarget::Group(name),
                                            position,
                                            window,
                                            cx,
                                        )
                                    }
                                });
                            }),
                    )
                    .item(
                        PopupMenuItem::new(language::text(cx, "workspace.group.new_workspace"))
                            .icon(Icon::new(IconName::FolderPlus))
                            .on_click(move |_, window, cx| {
                                let name = n3.clone();
                                let _ = add.update(cx, |this, cx| {
                                    this.close_menu(window, cx);
                                    this.add_workspace_to_group(name, window, cx)
                                });
                            }),
                    )
                    .separator()
                    .item(
                        PopupMenuItem::new(language::text(cx, "workspace.group.ungroup"))
                            .icon(Icon::new(IconName::FolderOpen))
                            .on_click(move |_, window, cx| {
                                let name = n4.clone();
                                let _ = ungroup.update(cx, |this, cx| {
                                    this.close_menu(window, cx);
                                    this.ungroup_project(&name, cx)
                                });
                            }),
                    )
            },
            window,
            cx,
        );
    }

    /// Put workspace `index` in project group `name` and show the group.
    pub(super) fn assign_workspace_to_group(
        &mut self,
        index: usize,
        name: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(space) = self.spaces.get_mut(index) else {
            return;
        };
        let joining = space.project_group.as_deref() != Some(name);
        if joining {
            space.project_group = Some(name.to_string());
            // Joining a group moves rows: a keyboard cycle's captured
            // order no longer describes them.
            self.workspace_cycle = None;
        }
        let folded = self.collapsed_project_groups.len();
        self.collapsed_project_groups.retain(|entry| entry != name);
        if !joining && self.collapsed_project_groups.len() == folded {
            return;
        }
        self.schedule_save(cx);
        cx.notify();
    }

    /// A drop while the order setting is sorted (Last activity / Recently
    /// opened) lands in an order the sidebar isn't showing, so the drop
    /// logic's move would name the wrong workspace: two workspaces
    /// adjacent in the plain list read the same whether either was the
    /// one dragged. First settle: the order the sidebar is showing — the
    /// drawn order the freeze holds through the drag, each project
    /// group's members together — becomes the saved order, and the
    /// setting switches back to Manual with it
    /// ([`Self::apply_workspace_order`] does both). Called only once
    /// the drop is known to change something: the settle turns a
    /// sorted order into the Manual one, so a drop that moves nothing
    /// must reject before it. The drop logic that
    /// follows then runs unchanged on the arrangement on screen, exactly
    /// as under Manual. Returns each old index's new one, so the drop's
    /// own indexes keep naming the workspaces they named; under Manual
    /// the saved list already is the drawn one, so nothing moves and the
    /// map is the identity.
    fn settle_drawn_order_for_drop(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<usize> {
        if workspace_order::choice(cx) == WorkspaceOrder::Manual {
            return (0..self.spaces.len()).collect();
        }
        let shown = self.drawn_sidebar_order(cx);
        self.apply_workspace_order(&shown, window, cx);
        gentle_core::workspaces::workspace_index_remap(&shown)
    }

    /// A workspace dropped on another's row takes that row's place and its
    /// project group (or none): it lands where it was dropped, inside or
    /// outside a group.
    pub(super) fn drop_workspace_on_row(
        &mut self,
        from: usize,
        to: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A row dropped on itself — or a name no live workspace carries —
        // moves nothing, and the rejection comes before the settle: a
        // drop that changes nothing must leave a sorted order sorted,
        // where the settle would save the drawn order and switch the
        // setting to Manual for nothing.
        if from == to || self.spaces.get(from).is_none() || self.spaces.get(to).is_none() {
            return;
        }
        // A drop while the order is sorted first settles the order the
        // sidebar is showing as the manual one, so the move below lands
        // where the drop chose, on the arrangement on screen.
        let group = self.spaces[to].project_group.clone();
        let settled = self.settle_drawn_order_for_drop(window, cx);
        let (from, to) = (settled[from], settled[to]);
        let drawn = self.workspace_sidebar_order();
        let (Some(from_at), Some(to_at)) = (
            drawn.iter().position(|&index| index == from),
            drawn.iter().position(|&index| index == to),
        ) else {
            return;
        };
        // Leaving a project puts the workspace before the loose row. Removing
        // the source first shifts that row up one place on a downward drag.
        let leaving = self.spaces[from].project_group.is_some() && group.is_none();
        let target = if leaving && from_at < to_at {
            to_at - 1
        } else {
            to_at
        };
        self.spaces[from].project_group = group;
        let order = gentle_core::workspaces::reorder_drawn(&drawn, from_at, target);
        self.apply_workspace_order(&order, window, cx);
    }

    /// The Workspaces heading is above every group, even with no loose rows.
    pub(super) fn drop_workspace_on_section(
        &mut self,
        from: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The heading ungroups; a workspace with no group to leave — or a
        // name no live workspace carries — is rejected before the
        // settle, so a drop that changes nothing leaves a sorted order
        // sorted instead of the settle saving the drawn order and
        // switching the setting to Manual for nothing.
        if self
            .spaces
            .get(from)
            .is_none_or(|space| space.project_group.is_none())
        {
            return;
        }
        // A drop while the order is sorted first settles the order the
        // sidebar is showing as the manual one, so the move below lands
        // where the drop chose, on the arrangement on screen.
        let settled = self.settle_drawn_order_for_drop(window, cx);
        let Some(&from) = settled.get(from) else {
            return;
        };
        let drawn = self.workspace_sidebar_order();
        let Some(from_at) = drawn.iter().position(|&index| index == from) else {
            return;
        };
        self.spaces[from].project_group = None;
        // Even the first row needs its membership change saved.
        let order = gentle_core::workspaces::reorder_drawn(&drawn, from_at, 0);
        self.apply_workspace_order(&order, window, cx);
    }

    /// A workspace dropped on a group's header joins it as its last member,
    /// so the header stays where it was. A member dropped on its own header
    /// moves to the end of the group; the member already last stays put. A
    /// group emptied during the drag is gone, and the drop changes nothing.
    pub(super) fn drop_workspace_on_group(
        &mut self,
        from: usize,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Before the settle too: a drop that changes nothing saves nothing.
        if !self.project_group_exists(name) {
            return;
        }
        // A member already ending its own group as drawn stays put: a
        // no-op, rejected before the settle — which would save the drawn
        // order and switch a sorted setting to Manual for a drop that
        // changed nothing. The drawn order the check reads is the very
        // order the settle would save, so the member it names is the same
        // one the settled indexes would.
        let already_member = self
            .spaces
            .get(from)
            .is_some_and(|space| space.project_group.as_deref() == Some(name));
        if already_member {
            let drawn = self.drawn_sidebar_order(cx);
            let last = drawn
                .iter()
                .rposition(|&index| self.spaces[index].project_group.as_deref() == Some(name));
            if last == drawn.iter().position(|&index| index == from) {
                return;
            }
        }
        // A drop while the order is sorted first settles the order the
        // sidebar is showing as the manual one, so the move below lands
        // where the drop chose, on the arrangement on screen.
        let settled = self.settle_drawn_order_for_drop(window, cx);
        let Some(&from) = settled.get(from) else {
            return;
        };
        let drawn = self.workspace_sidebar_order();
        let last = drawn
            .iter()
            .rposition(|&index| self.spaces[index].project_group.as_deref() == Some(name));
        let from_at = drawn.iter().position(|&index| index == from);
        if already_member {
            // A member dropped on its own header reorders to the end; the
            // last member never reaches here — it stayed put above.
            let (Some(last), Some(from_at)) = (last, from_at) else {
                return;
            };
            let order = gentle_core::workspaces::reorder_drawn(&drawn, from_at, last);
            self.apply_workspace_order(&order, window, cx);
            return;
        }
        self.assign_workspace_to_group(from, name, cx);
        if let (Some(last), Some(from_at)) = (last, from_at) {
            let to = if from_at < last { last } else { last + 1 };
            let order = gentle_core::workspaces::reorder_drawn(&drawn, from_at, to);
            self.apply_workspace_order(&order, window, cx);
        }
    }

    /// Every member of group `name` goes back to the plain list; nothing
    /// else about the workspaces changes.
    pub(super) fn ungroup_project(&mut self, name: &str, cx: &mut Context<Self>) {
        if gentle_core::workspaces::ungroup_project(
            self.spaces.iter_mut().map(|space| &mut space.project_group),
            &mut self.collapsed_project_groups,
            name,
        ) {
            // The members' rows move apart: a keyboard cycle's captured
            // order no longer describes them.
            self.workspace_cycle = None;
        }
        self.project_group_styles.retain(|style| style.name != name);
        self.schedule_save(cx);
        cx.notify();
    }

    /// Pick a folder; it opens as a workspace in group `name` (an existing
    /// workspace on that folder joins the group instead).
    pub(super) fn add_workspace_to_group(
        &mut self,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(language::text(cx, "workspace.open_folder").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(mut paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.pop() else { return };
            let _ = this.update_in(cx, |this, window, cx| {
                this.show_folder(path, window, cx);
                this.assign_workspace_to_group(this.current, &name, cx);
            });
        })
        .detach();
    }

    fn start_group_rename(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        self.close_menu(window, cx);
        self.finish_group_rename(false, window, cx);
        let len = name.len();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name.clone()));
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } | InputEvent::Blur => {
                    this.finish_group_rename(true, window, cx)
                }
                _ => {}
            },
        );
        input.update(cx, |state, cx| {
            state.focus(window, cx);
            state.set_selected_range(0..len, cx);
        });
        self.group_rename = Some(GroupRename {
            name,
            input,
            _subscription: subscription,
        });
        cx.notify();
    }

    fn cancel_group_rename(&mut self, _: &Escape, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_group_rename(false, window, cx);
    }

    /// Close the group rename field; with `commit`, a new non-empty name
    /// renames the group (a name in use merges both groups).
    fn finish_group_rename(&mut self, commit: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rename) = self.group_rename.take() else {
            return;
        };
        let focused = rename.input.focus_handle(cx).is_focused(window);
        let to = rename.input.read(cx).value().trim().to_string();
        cx.notify();
        if focused {
            self.focus_active(window, cx);
        }
        if !commit {
            return;
        }
        let merging = self.project_group_exists(&to);
        if gentle_core::workspaces::rename_project_group(
            self.spaces.iter_mut().map(|space| &mut space.project_group),
            &mut self.collapsed_project_groups,
            &rename.name,
            &to,
        ) {
            if merging {
                // Both groups' rows come together: a keyboard cycle's
                // captured order no longer describes them.
                self.workspace_cycle = None;
                self.project_group_styles.retain(|s| s.name != rename.name);
            } else if let Some(style) = self
                .project_group_styles
                .iter_mut()
                .find(|s| s.name == rename.name)
            {
                style.name = to;
            }
            self.schedule_save(cx);
        }
    }

    /// Whether project group `name` is being renamed.
    pub(super) fn renaming_group(&self, name: &str) -> bool {
        self.group_rename.as_ref().is_some_and(|r| r.name == name)
    }

    /// The inline field shown in place of a group's name while renaming.
    pub(super) fn group_rename_input(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(rename) = self.group_rename.as_ref() else {
            return div().into_any_element();
        };
        div()
            .flex_1()
            .min_w_0()
            .h(rems(20. / 16.))
            .px_1()
            .rounded_md()
            .bg(ui::well())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_action(cx.listener(Self::cancel_group_rename))
            .child(Input::new(&rename.input).appearance(false).xsmall())
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::super::view::tests::workspace_window;
    use super::*;
    use crate::features::workspaces::{BadgeColor, ProjectGroupStyle};
    // `super::*` brings gpui's `test` too.
    use core::prelude::v1::test;
    use gpui_kit::{TestAppContext, VisualTestContext};

    #[::gpui::test]
    fn group_plus_reopens_an_existing_member_and_reveals_only_its_group(cx: &mut TestAppContext) {
        let (ws, mut cx) = workspace_window(cx);
        let folder = cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                // The fixture starts with both workspaces rooted at the temp directory.
                ws.spaces[0].root = std::env::temp_dir().join("other-workspace");
                ws.spaces[0].project_group = Some("Keep".into());
                ws.spaces[1].project_group = Some("Open".into());
                ws.collapsed_project_groups = vec!["Open".into(), "Keep".into()];
                ws.add_workspace_to_group("Open".into(), window, cx);
                ws.spaces[1].root.clone()
            })
        });
        cx.simulate_path_prompt_response(|_| Some(vec![folder]));
        cx.run_until_parked();
        ws.read_with(&cx, |ws, cx| {
            assert_eq!(ws.current, 1);
            assert_eq!(ws.spaces.len(), 2);
            assert_eq!(ws.collapsed_project_groups, ["Keep"]);
            let state = ws.snapshot(cx);
            assert_eq!(state.workspaces.len(), 2);
            assert_eq!(state.workspaces[state.current].name, "B");
            assert_eq!(state.workspaces[1].project_group.as_deref(), Some("Open"));
            assert_eq!(state.collapsed_project_groups, ["Keep"]);
        });
    }

    #[::gpui::test]
    fn revealing_a_member_schedules_a_save_only_when_folded(cx: &mut TestAppContext) {
        let (ws, mut cx) = workspace_window(cx);
        ws.update(&mut cx, |ws, cx| {
            ws.spaces[0].project_group = Some("P".into());
            ws.collapsed_project_groups = vec!["P".into()];
            // Isolate the group change from the save scheduled by switching workspaces.
            let inert = ws.save_task.take();
            ws.assign_workspace_to_group(0, "P", cx);
            assert!(ws.save_task.take().is_some());
            ws.assign_workspace_to_group(0, "P", cx);
            assert!(ws.save_task.is_none());
            ws.save_task = inert;
        });
    }

    #[::gpui::test]
    fn committing_an_unchanged_project_field_keeps_the_group_folded(cx: &mut TestAppContext) {
        let (ws, mut cx) = workspace_window(cx);
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.spaces[0].project_group = Some("P".into());
                ws.start_workspace_edit(0, WorkspaceMenuSource::SidebarRow, true, window, cx);
                ws.collapsed_project_groups = vec!["P".into()];
                ws.finish_workspace_rename(true, window, cx);
                assert_eq!(ws.collapsed_project_groups, ["P"]);
            });
        });
    }

    #[::gpui::test]
    fn empty_project_group_forgets_its_fold(cx: &mut TestAppContext) {
        let (ws, mut cx) = workspace_window(cx);
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.spaces[0].project_group = Some("Keep".into());
                ws.spaces[1].project_group = Some("Gone".into());
                ws.collapsed_project_groups = vec!["Keep".into(), "Gone".into()];
                ws.delete_workspace(1, window, cx);
                assert_eq!(ws.collapsed_project_groups, ["Keep"]);
                // Reusing the name must not make the new group start folded.
                ws.spaces[0].project_group = Some("Gone".into());
                assert!(ws.snapshot(cx).collapsed_project_groups.is_empty());
            });
        });
    }

    /// A group whose last member left keeps no style: another group renamed
    /// to its name shows its own style, once.
    #[::gpui::test]
    fn a_group_renamed_to_a_vacated_name_keeps_its_own_style(cx: &mut TestAppContext) {
        let (ws, mut cx) = workspace_window(cx);
        let style = |name: &str, color| ProjectGroupStyle {
            name: name.into(),
            badge: Badge {
                icon: None,
                color: Some(color),
            },
            logo: None,
        };
        ws.update(&mut cx, |ws, cx| {
            ws.spaces[0].project_group = Some("X".into());
            ws.spaces[1].project_group = Some("Y".into());
            ws.project_group_styles =
                vec![style("X", BadgeColor::Danger), style("Y", BadgeColor::Teal)];
            // X's only member leaves, as clearing Project group… does.
            ws.spaces[0].project_group = None;
            ws.schedule_save(cx);
        });
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.start_group_rename("Y".into(), window, cx);
                let input = ws.group_rename.as_ref().unwrap().input.clone();
                input.update(cx, |input, cx| input.set_value("X", window, cx));
                ws.finish_group_rename(true, window, cx);
            })
        });
        ws.read_with(&cx, |ws, _| {
            assert_eq!(
                ws.project_group_style("X").and_then(|s| s.badge.color),
                Some(BadgeColor::Teal)
            );
            let named_x = ws.project_group_styles.iter().filter(|s| s.name == "X");
            assert_eq!(named_x.count(), 1);
        });
    }

    /// Saved order [w1(P), w2, w3(P), w4], drawn as P{w1, w3}, w2, w4.
    fn grouped_four(ws: &mut Workspace) {
        let names = ["w1", "w2", "w3", "w4"];
        ws.spaces = names
            .iter()
            .map(|name| Space::new((*name).into(), std::env::temp_dir()))
            .collect();
        ws.spaces[0].project_group = Some("P".into());
        ws.spaces[2].project_group = Some("P".into());
        ws.current = 0;
    }

    /// Names in saved order, each with its group, and the saved order must
    /// equal the order the sidebar draws.
    fn saved(ws: &Workspace) -> Vec<(String, Option<String>)> {
        assert_eq!(
            ws.workspace_sidebar_order(),
            (0..ws.spaces.len()).collect::<Vec<_>>(),
            "saved order differs from the drawn one"
        );
        ws.spaces
            .iter()
            .map(|s| (s.name.clone(), s.project_group.clone()))
            .collect()
    }

    fn entry(name: &str, group: Option<&str>) -> (String, Option<String>) {
        (name.into(), group.map(Into::into))
    }

    /// Dragging a row up onto another takes its place, as it does without
    /// groups: w2 lands above w3, inside P.
    #[::gpui::test]
    fn dropping_up_on_a_row_lands_above_it(cx: &mut TestAppContext) {
        let (ws, mut cx) = workspace_window(cx);
        ws.update(&mut cx, |ws, _| grouped_four(ws));
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.drop_workspace_on_row(1, 2, window, cx)));
        ws.read_with(&cx, |ws, _| {
            assert_eq!(
                saved(ws),
                [
                    entry("w1", Some("P")),
                    entry("w2", Some("P")),
                    entry("w3", Some("P")),
                    entry("w4", None)
                ]
            );
        });
    }

    /// Leaving P for a loose row places w3 immediately before w2.
    #[::gpui::test]
    fn dropping_down_out_of_a_project_lands_above_the_loose_row(cx: &mut TestAppContext) {
        let (ws, mut cx) = workspace_window(cx);
        ws.update(&mut cx, |ws, _| grouped_four(ws));
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.drop_workspace_on_row(2, 1, window, cx)));
        ws.read_with(&cx, |ws, _| {
            assert_eq!(
                saved(ws),
                [
                    entry("w1", Some("P")),
                    entry("w3", None),
                    entry("w2", None),
                    entry("w4", None)
                ]
            );
        });
    }

    #[::gpui::test]
    fn dropping_down_within_a_project_lands_below_the_target(cx: &mut TestAppContext) {
        let (ws, mut cx) = workspace_window(cx);
        ws.update(&mut cx, |ws, _| grouped_four(ws));
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.drop_workspace_on_row(0, 2, window, cx)));
        ws.read_with(&cx, |ws, _| {
            assert_eq!(
                saved(ws),
                [
                    entry("w3", Some("P")),
                    entry("w1", Some("P")),
                    entry("w2", None),
                    entry("w4", None)
                ]
            );
            assert_eq!(ws.current, 1);
        });
    }

    #[::gpui::test]
    fn dropping_on_workspaces_leaves_a_group_when_all_are_grouped(cx: &mut TestAppContext) {
        let (ws, mut cx) = workspace_window(cx);
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                grouped_four(ws);
                ws.spaces[1].project_group = Some("Q".into());
                ws.spaces[3].project_group = Some("Q".into());
                ws.collapsed_project_groups = vec!["P".into()];
                ws.current = 1;
                ws.drop_workspace_on_section(3, window, cx);
            });
        });
        ws.read_with(&cx, |ws, cx| {
            assert_eq!(
                saved(ws),
                [
                    entry("w4", None),
                    entry("w1", Some("P")),
                    entry("w3", Some("P")),
                    entry("w2", Some("Q"))
                ]
            );
            let state = ws.snapshot(cx);
            assert_eq!(state.workspaces[state.current].name, "w2");
            assert_eq!(state.collapsed_project_groups, ["P"]);
            assert_eq!(state.workspaces[0].name, "w4");
            assert_eq!(state.workspaces[0].project_group, None);
        });
    }

    #[::gpui::test]
    fn dropping_the_first_member_on_workspaces_saves_even_without_moving(cx: &mut TestAppContext) {
        let (ws, mut cx) = workspace_window(cx);
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.spaces[0].project_group = Some("P".into());
                ws.spaces[1].project_group = Some("P".into());
                // Temporarily remove the harness's inert save task, then cancel
                // the scheduled write before returning to the executor.
                let inert = ws.save_task.take();
                ws.drop_workspace_on_section(0, window, cx);
                assert!(ws.save_task.is_some());
                ws.save_task = inert;
                let state = ws.snapshot(cx);
                assert_eq!(state.current, 0);
                assert_eq!(state.workspaces[0].name, "A");
                assert_eq!(state.workspaces[0].project_group, None);
                assert_eq!(state.workspaces[1].project_group.as_deref(), Some("P"));
            });
        });
    }

    /// A drop on a group header appends to the group as drawn.
    #[::gpui::test]
    fn dropping_on_a_group_joins_it_as_its_last_member(cx: &mut TestAppContext) {
        let (ws, mut cx) = workspace_window(cx);
        ws.update(&mut cx, |ws, _| grouped_four(ws));
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| ws.drop_workspace_on_group(3, "P", window, cx))
        });
        ws.read_with(&cx, |ws, _| {
            assert_eq!(
                saved(ws),
                [
                    entry("w1", Some("P")),
                    entry("w3", Some("P")),
                    entry("w4", Some("P")),
                    entry("w2", None)
                ]
            );
        });
        // Draw w2 above the entire group: w2, P{w1, w3}, w4.
        ws.update(&mut cx, |ws, _| {
            grouped_four(ws);
            ws.spaces.swap(0, 1);
        });
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| ws.drop_workspace_on_group(0, "P", window, cx))
        });
        ws.read_with(&cx, |ws, _| {
            assert_eq!(
                saved(ws),
                [
                    entry("w1", Some("P")),
                    entry("w3", Some("P")),
                    entry("w2", Some("P")),
                    entry("w4", None)
                ]
            );
        });
    }

    /// Issue #1235: a group whose only member was removed (`gsd workspace
    /// remove`) while a workspace was dragged is not made again by the drop.
    #[::gpui::test]
    fn dropping_on_a_group_just_emptied_does_not_make_it_again(cx: &mut TestAppContext) {
        let (ws, mut cx) = workspace_window(cx);
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                grouped_four(ws);
                ws.spaces[3].project_group = Some("Q".into());
                ws.delete_workspace(3, window, cx);
                ws.drop_workspace_on_group(1, "Q", window, cx);
                let groups: Vec<_> = ws
                    .spaces
                    .iter()
                    .map(|s| (s.name.clone(), s.project_group.clone()))
                    .collect();
                assert_eq!(
                    groups,
                    [
                        entry("w1", Some("P")),
                        entry("w2", None),
                        entry("w3", Some("P"))
                    ]
                );
            })
        });
    }

    /// Dropping a member on its own group header moves it to the end of the
    /// group; the member already last stays put.
    #[::gpui::test]
    fn dropping_a_member_on_its_group_moves_it_to_the_end(cx: &mut TestAppContext) {
        let (ws, mut cx) = workspace_window(cx);
        // Non-last member w1 (index 0) moves behind w3, the current last member.
        ws.update(&mut cx, |ws, _| grouped_four(ws));
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| ws.drop_workspace_on_group(0, "P", window, cx))
        });
        ws.read_with(&cx, |ws, _| {
            assert_eq!(
                saved(ws),
                [
                    entry("w3", Some("P")),
                    entry("w1", Some("P")),
                    entry("w2", None),
                    entry("w4", None)
                ]
            );
        });
        // The last member w3 (index 2) already ends the group: a no-op, so
        // the stored order keeps its original, non-contiguous shape.
        ws.update(&mut cx, |ws, _| grouped_four(ws));
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| ws.drop_workspace_on_group(2, "P", window, cx))
        });
        ws.read_with(&cx, |ws, _| {
            let order: Vec<_> = ws
                .spaces
                .iter()
                .map(|s| (s.name.clone(), s.project_group.clone()))
                .collect();
            assert_eq!(
                order,
                [
                    entry("w1", Some("P")),
                    entry("w2", None),
                    entry("w3", Some("P")),
                    entry("w4", None)
                ]
            );
        });
    }

    /// Switching layouts drops a group rename too: its field is no longer
    /// drawn, so it must not stay alive.
    #[::gpui::test]
    fn cancelling_the_rename_state_drops_a_group_rename(cx: &mut TestAppContext) {
        let (ws, mut cx) = workspace_window(cx);
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.start_group_rename("G".into(), window, cx);
                assert!(ws.group_rename.is_some());
                ws.cancel_workspace_rename_state(cx);
            })
        });
        ws.read_with(&cx, |ws, _| assert!(ws.group_rename.is_none()));
    }

    /// Workspaces for the sorted drag tests, in saved order, each with its
    /// stamp, for both sorted orders (the latest draws first), and its
    /// project group.
    fn stamped(ws: &mut Workspace, spec: &[(&str, u64, Option<&str>)]) {
        ws.spaces = spec
            .iter()
            .map(|&(name, stamp, group)| {
                let mut space = Space::new(name.into(), std::env::temp_dir());
                space.last_active = stamp;
                space.opened = stamp;
                space.project_group = group.map(str::to_string);
                space
            })
            .collect();
    }

    /// The chip's menu lists its workspaces in the order the sidebar draws
    /// them for the numbered shortcuts: with a project group
    /// whose members aren't adjacent in the sorted order, the chip
    /// follows the sidebar's clustering, not the plain drawn order.
    #[::gpui::test]
    fn the_chip_menu_lists_the_sidebar_order_with_groups(cx: &mut TestAppContext) {
        use crate::features::workspace::workspace_order;
        use gentle_core::workspaces::WorkspaceOrder;

        if crate::features::workspace::isolate_test_homes(
            "features::workspace::menu::tests::the_chip_menu_lists_the_sidebar_order_with_groups",
        ) {
            return;
        }
        let (ws, mut cx) = workspace_window(cx);
        cx.update(|_, cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        ws.update(&mut cx, |ws, _| {
            stamped(
                ws,
                &[("A", 3, Some("g")), ("B", 2, None), ("C", 1, Some("g"))],
            )
        });
        ws.read_with(&cx, |ws, cx| {
            // Last activity draws A, B, C; the sidebar puts g{A, C} together
            // at A's place: A, C, B.
            assert_eq!(ws.drawn_workspace_order(cx), vec![0, 1, 2], "A, B, C");
            assert_eq!(ws.drawn_sidebar_order(cx), vec![0, 2, 1], "A, C, B");
        });
        cx.update(|window, cx| {
            ws.read_with(cx, |ws, cx| {
                assert_eq!(
                    ws.chip_workspaces_in_sidebar_order(window, cx),
                    vec![(0, "A".into()), (2, "C".into()), (1, "B".into())],
                    "the chip lists A, C, B like workspace N"
                );
            })
        });
    }

    /// The chip lists its workspaces in the order the sidebar draws them
    /// for the numbered shortcuts: with no sidebar panel — horizontal
    /// tabs — Group by: Status
    /// keeps that order the fresh flat one, so the chip keeps A, B, C
    /// while the sections would draw B first; with the expanded sidebar
    /// drawing the sections both follow them, B first; and Group by: None
    /// lists the project groups' order.
    #[::gpui::test]
    fn the_chip_lists_the_numbered_shortcuts_order(cx: &mut TestAppContext) {
        use crate::features::workspace::workspace_group;
        use gentle_core::workspace_groups::WorkspaceGroupBy;

        if crate::features::workspace::isolate_test_homes(
            "features::workspace::menu::tests::the_chip_lists_the_numbered_shortcuts_order",
        ) {
            return;
        }
        use super::super::render::tests::drawn_workspaces;

        cx.update(|cx| {
            cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status));
        });
        // A 1000 px window with horizontal tabs: no sidebar panel at all.
        let (ws, mut cx) = drawn_workspaces(
            cx,
            vec![
                Space::new("A".into(), std::env::temp_dir()),
                Space::new("B".into(), std::env::temp_dir()),
                Space::new("C".into(), std::env::temp_dir()),
            ],
            0,
            1000.,
            1.,
        );
        ws.update(&mut cx, |ws, _| {
            stamped(
                ws,
                &[("A", 3, Some("g")), ("B", 2, None), ("C", 1, Some("g"))],
            )
        });
        // B's agent waits for an answer, so the sections draw Needs you
        // {B} before Idle {A, C}.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.switch_workspace(1, window, cx);
                ws.open_tab(
                    PaneKind::Terminal,
                    std::env::temp_dir(),
                    None,
                    None,
                    window,
                    cx,
                );
                let panes: Vec<_> = ws.spaces[1].tabs.iter().flat_map(Tab::leaves).collect();
                ws.panes.get_mut(&panes[0]).unwrap().needs_you = true;
                ws.switch_workspace(0, window, cx);
            });
        });
        // Horizontal tabs draw no sidebar panel, so the shortcuts walk the
        // fresh flat order — and the chip lists it, the sections' grouping
        // reaching neither.
        cx.update(|window, cx| {
            ws.read_with(cx, |ws, cx| {
                assert_eq!(
                    ws.chip_workspaces_in_sidebar_order(window, cx),
                    vec![(0, "A".into()), (1, "B".into()), (2, "C".into())],
                    "no panel: the chip lists A, B, C like workspace N"
                );
            })
        });
        // The expanded sidebar draws the sections: the shortcuts and the
        // chip both walk them, B first.
        ws.update(&mut cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx));
        cx.update(|window, cx| {
            ws.read_with(cx, |ws, cx| {
                assert_eq!(ws.drawn_grouped_order(cx), vec![1, 0, 2], "B, A, C");
                assert_eq!(
                    ws.chip_workspaces_in_sidebar_order(window, cx),
                    vec![(1, "B".into()), (0, "A".into()), (2, "C".into())],
                    "the expanded sidebar: the chip lists B, A, C like workspace N"
                );
            })
        });
        cx.update(|_, cx| {
            cx.set_global(workspace_group::Choice(WorkspaceGroupBy::None));
        });
        cx.update(|window, cx| {
            ws.read_with(cx, |ws, cx| {
                assert_eq!(
                    ws.chip_workspaces_in_sidebar_order(window, cx),
                    vec![(0, "A".into()), (2, "C".into()), (1, "B".into())],
                    "Group by: None lists the project groups' order, A, C, B"
                );
            })
        });
    }

    /// Under Group by: Status the sidebar draws no project group, so a
    /// row's right-click menu doesn't offer to change it: the item after
    /// Rename is Badge…. With Group by: None it is Project group….
    #[::gpui::test]
    fn a_status_sections_row_menu_offers_no_project_group(cx: &mut TestAppContext) {
        use super::super::render::tests::drawn_workspaces;

        let spaces = ["A", "B"].map(|name| Space::new(name.into(), std::env::temp_dir()));
        let (ws, mut cx) = drawn_workspaces(cx, spaces.into(), 0, 1000., 1.);
        for (group, row) in [
            (WorkspaceGroupBy::None, "accordion-space-0"),
            (WorkspaceGroupBy::Status, "status-group-space-0"),
        ] {
            ws.update(&mut cx, |ws, cx| {
                cx.set_global(workspace_group::Choice(group));
                ws.set_tab_layout(TabLayout::Vertical, cx);
                cx.notify();
            });
            let draw = |cx: &mut VisualTestContext| {
                cx.run_until_parked();
                cx.update(|window, cx| {
                    let _ = window.draw(cx);
                });
            };
            draw(&mut cx);
            let at = cx.debug_bounds(row).expect(row).center();
            cx.simulate_mouse_down(at, MouseButton::Right, gpui_kit::Modifiers::none());
            cx.simulate_mouse_up(at, MouseButton::Right, gpui_kit::Modifiers::none());
            draw(&mut cx);
            cx.simulate_keystrokes("down down enter");
            let (edits_group, picks_badge) = ws.read_with(&cx, |ws, _| {
                let rename = ws.workspace_rename.as_ref();
                (
                    rename.is_some_and(|rename| rename.project_group),
                    ws.badge_picker.is_some(),
                )
            });
            let offered = group == WorkspaceGroupBy::None;
            assert_eq!((edits_group, picks_badge), (offered, !offered), "{group:?}");
            cx.update(|window, cx| {
                ws.update(cx, |ws, cx| {
                    ws.finish_workspace_rename(false, window, cx);
                    ws.close_badge_picker(window, cx);
                })
            });
        }
    }

    /// A drop under a sorted order first makes the order the sidebar is
    /// showing the saved Manual one, then the ordinary Manual move runs
    /// on it: the workspace the drag carried lands where it was dropped,
    /// relative to what was on screen, and nothing else moves. Without
    /// groups: saved A, B, C with Last activity drawing B, C, A; dragging
    /// B onto A must land C, A, B — A and B are adjacent in the saved
    /// list, so the plain-list move reads the same for "B onto A" and
    /// "A onto B", and a drop that guesses the dragged workspace from it
    /// moves A instead.
    #[::gpui::test]
    fn a_sorted_row_drop_moves_the_dragged_workspace(cx: &mut TestAppContext) {
        use crate::features::workspace::workspace_order;
        use gentle_core::workspaces::WorkspaceOrder;

        if crate::features::workspace::isolate_test_homes(
            "features::workspace::menu::tests::a_sorted_row_drop_moves_the_dragged_workspace",
        ) {
            return;
        }
        let (ws, mut cx) = workspace_window(cx);
        cx.update(|_, cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        ws.update(&mut cx, |ws, _| {
            stamped(ws, &[("A", 1, None), ("B", 3, None), ("C", 2, None)])
        });
        ws.read_with(&cx, |ws, cx| {
            assert_eq!(ws.drawn_sidebar_order(cx), vec![1, 2, 0], "B, C, A");
        });
        // Drag B (saved index 1) onto A (saved index 0), as the sidebar's
        // drop handler hands the indices over.
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.drop_workspace_on_row(1, 0, window, cx)));
        ws.read_with(&cx, |ws, cx| {
            assert_eq!(
                saved(ws),
                [entry("C", None), entry("A", None), entry("B", None)]
            );
            assert_eq!(workspace_order::choice(cx), WorkspaceOrder::Manual);
        });
    }

    /// The same with project groups: saved A(g), B, C(g), D; Last activity
    /// draws B, D, g{C, A}. Dragging C onto B leaves the group for B's
    /// loose row, above it: C, B, D, g{A}. C and B are adjacent in the
    /// plain list, so a drop that guesses the dragged workspace from the
    /// plain-list move moves B instead and leaves C in the group.
    #[::gpui::test]
    fn a_sorted_row_drop_with_groups_moves_the_dragged_member(cx: &mut TestAppContext) {
        use crate::features::workspace::workspace_order;
        use gentle_core::workspaces::WorkspaceOrder;

        if crate::features::workspace::isolate_test_homes(
            "features::workspace::menu::tests::a_sorted_row_drop_with_groups_moves_the_dragged_member",
        ) {
            return;
        }
        let (ws, mut cx) = workspace_window(cx);
        cx.update(|_, cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        ws.update(&mut cx, |ws, _| {
            stamped(
                ws,
                &[
                    ("A", 1, Some("g")),
                    ("B", 4, None),
                    ("C", 2, Some("g")),
                    ("D", 3, None),
                ],
            )
        });
        ws.read_with(&cx, |ws, cx| {
            assert_eq!(
                ws.drawn_sidebar_order(cx),
                vec![1, 3, 2, 0],
                "B, D, g{{C, A}}"
            );
        });
        // Drag C (saved index 2) onto B (saved index 1).
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.drop_workspace_on_row(2, 1, window, cx)));
        ws.read_with(&cx, |ws, cx| {
            assert_eq!(
                saved(ws),
                [
                    entry("C", None),
                    entry("B", None),
                    entry("D", None),
                    entry("A", Some("g"))
                ]
            );
            assert_eq!(workspace_order::choice(cx), WorkspaceOrder::Manual);
        });
    }

    /// Dropping on the Workspaces heading under a sorted order: saved
    /// A(g), B, C(g), D with Last activity drawing D, B, g{C, A}; dragging
    /// A onto the heading leaves its group and lands first: A, D, B,
    /// g{C} — not the saved order back, which a drop reading only the
    /// plain list's move would keep.
    #[::gpui::test]
    fn a_sorted_section_drop_ungroups_the_dragged_workspace(cx: &mut TestAppContext) {
        use crate::features::workspace::workspace_order;
        use gentle_core::workspaces::WorkspaceOrder;

        if crate::features::workspace::isolate_test_homes(
            "features::workspace::menu::tests::a_sorted_section_drop_ungroups_the_dragged_workspace",
        ) {
            return;
        }
        let (ws, mut cx) = workspace_window(cx);
        cx.update(|_, cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        ws.update(&mut cx, |ws, _| {
            stamped(
                ws,
                &[
                    ("A", 1, Some("g")),
                    ("B", 3, None),
                    ("C", 2, Some("g")),
                    ("D", 4, None),
                ],
            )
        });
        ws.read_with(&cx, |ws, cx| {
            assert_eq!(
                ws.drawn_sidebar_order(cx),
                vec![3, 1, 2, 0],
                "D, B, g{{C, A}}"
            );
        });
        // Drag A (saved index 0) onto the Workspaces heading.
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.drop_workspace_on_section(0, window, cx)));
        ws.read_with(&cx, |ws, cx| {
            assert_eq!(
                saved(ws),
                [
                    entry("A", None),
                    entry("D", None),
                    entry("B", None),
                    entry("C", Some("g"))
                ]
            );
            assert_eq!(workspace_order::choice(cx), WorkspaceOrder::Manual);
        });
    }

    /// Dropping on a group's header under a sorted order: saved A, B(g),
    /// C, D(g) with Last activity drawing C, g{D, B}, A; dragging C onto
    /// the header joins it as the group's last drawn member — g{D, B, C},
    /// A — keeping the members' on-screen order, where a drop reading
    /// only the plain list's move keeps their saved one instead.
    #[::gpui::test]
    fn a_sorted_group_drop_joins_as_the_last_drawn_member(cx: &mut TestAppContext) {
        use crate::features::workspace::workspace_order;
        use gentle_core::workspaces::WorkspaceOrder;

        if crate::features::workspace::isolate_test_homes(
            "features::workspace::menu::tests::a_sorted_group_drop_joins_as_the_last_drawn_member",
        ) {
            return;
        }
        let (ws, mut cx) = workspace_window(cx);
        cx.update(|_, cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        ws.update(&mut cx, |ws, _| {
            stamped(
                ws,
                &[
                    ("A", 2, None),
                    ("B", 1, Some("g")),
                    ("C", 4, None),
                    ("D", 3, Some("g")),
                ],
            )
        });
        ws.read_with(&cx, |ws, cx| {
            assert_eq!(
                ws.drawn_sidebar_order(cx),
                vec![2, 3, 1, 0],
                "C, g{{D, B}}, A"
            );
        });
        // Drag C (saved index 2) onto g's header.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| ws.drop_workspace_on_group(2, "g", window, cx))
        });
        ws.read_with(&cx, |ws, cx| {
            assert_eq!(
                saved(ws),
                [
                    entry("D", Some("g")),
                    entry("B", Some("g")),
                    entry("C", Some("g")),
                    entry("A", None)
                ]
            );
            assert_eq!(workspace_order::choice(cx), WorkspaceOrder::Manual);
        });
    }

    /// A drop that changes nothing must leave a sorted order sorted: the
    /// settle that makes the drawn order the saved Manual one runs only
    /// once the drop is known to move something. A row dropped on itself,
    /// an ungrouped workspace dropped on the Workspaces heading and a
    /// group's last drawn member dropped on its own header each change
    /// nothing, so the setting, the saved order and the memberships stay
    /// exactly as they were — where a settle first would have saved the
    /// drawn order and silently switched the setting to Manual.
    #[::gpui::test]
    fn no_op_drops_keep_a_sorted_order_sorted(cx: &mut TestAppContext) {
        use crate::features::workspace::workspace_order;
        use gentle_core::workspaces::WorkspaceOrder;

        if crate::features::workspace::isolate_test_homes(
            "features::workspace::menu::tests::no_op_drops_keep_a_sorted_order_sorted",
        ) {
            return;
        }
        let (ws, mut cx) = workspace_window(cx);
        cx.update(|_, cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        // Saved A, B, C(g), D(g) with Last activity drawing B, g{D, C}, A.
        ws.update(&mut cx, |ws, _| {
            stamped(
                ws,
                &[
                    ("A", 1, None),
                    ("B", 4, None),
                    ("C", 2, Some("g")),
                    ("D", 3, Some("g")),
                ],
            )
        });
        ws.read_with(&cx, |ws, cx| {
            assert_eq!(
                ws.drawn_sidebar_order(cx),
                vec![1, 3, 2, 0],
                "B, g{{D, C}}, A"
            );
        });
        let unchanged = |cx: &VisualTestContext| {
            ws.read_with(cx, |ws, cx| {
                assert_eq!(
                    saved(ws),
                    [
                        entry("A", None),
                        entry("B", None),
                        entry("C", Some("g")),
                        entry("D", Some("g"))
                    ]
                );
                assert_eq!(workspace_order::choice(cx), WorkspaceOrder::Activity);
            });
        };
        // A row dropped on itself moves nowhere.
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.drop_workspace_on_row(1, 1, window, cx)));
        unchanged(&cx);
        // B has no group to leave: the Workspaces heading rejects it.
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.drop_workspace_on_section(1, window, cx)));
        unchanged(&cx);
        // C already ends g as drawn: its own header keeps it there.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| ws.drop_workspace_on_group(2, "g", window, cx))
        });
        unchanged(&cx);
    }

    /// Next, a change to the project groups, Next: where the second Next
    /// lands. `spec` lists the workspaces newest first; the first Next
    /// leaves `from` and must land on A.
    fn next_change_next(
        cx: &mut TestAppContext,
        order: WorkspaceOrder,
        spec: &[(&str, u64, Option<&str>)],
        from: usize,
        change: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>),
    ) -> String {
        let (ws, mut cx) = workspace_window(cx);
        cx.update(|window, cx| {
            cx.set_global(workspace_order::Choice(order));
            ws.update(cx, |ws, cx| {
                stamped(ws, spec);
                ws.current = from;
                ws.step_workspace(true, window, cx);
                assert_eq!(ws.spaces[ws.current].name, "A", "the first Next");
                change(ws, window, cx);
                ws.step_workspace(true, window, cx);
                ws.spaces[ws.current].name.clone()
            })
        })
    }

    /// A and C grouped, so the sidebar draws A, C, B.
    const GROUPED: [(&str, u64, Option<&str>); 3] =
        [("A", 30, Some("g")), ("B", 20, None), ("C", 10, Some("g"))];

    /// Commit `value` in workspace `index`'s Project group field.
    fn commit_project_group(
        ws: &mut Workspace,
        index: usize,
        value: &'static str,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        ws.start_workspace_edit(index, WorkspaceMenuSource::SidebarRow, true, window, cx);
        let input = ws.workspace_rename.as_ref().unwrap().input.clone();
        input.update(cx, |input, cx| input.set_value(value, window, cx));
        ws.finish_workspace_rename(true, window, cx);
    }

    /// Ungrouping puts the sidebar back to A, B, C: Next from A goes to B,
    /// not to C, which followed A while they were grouped.
    #[::gpui::test]
    fn next_after_ungrouping_follows_the_sidebar_in_manual(cx: &mut TestAppContext) {
        let next = next_change_next(cx, WorkspaceOrder::Manual, &GROUPED, 1, |ws, _, cx| {
            ws.ungroup_project("g", cx);
            assert_eq!(ws.drawn_sidebar_order(cx), vec![0, 1, 2]);
        });
        assert_eq!(next, "B");
    }

    /// The same under a sorted order, whose run keeps the order it began
    /// with: ungrouping ends the run.
    #[::gpui::test]
    fn next_after_ungrouping_follows_the_sidebar_when_sorted(cx: &mut TestAppContext) {
        let next = next_change_next(cx, WorkspaceOrder::Activity, &GROUPED, 1, |ws, _, cx| {
            ws.ungroup_project("g", cx);
            assert_eq!(ws.drawn_sidebar_order(cx), vec![0, 1, 2]);
        });
        assert_eq!(next, "B");
    }

    /// Clearing a workspace's Project group field takes it out of its
    /// group, which ends a sorted run.
    #[::gpui::test]
    fn next_after_leaving_a_group_follows_the_sidebar_when_sorted(cx: &mut TestAppContext) {
        let next = next_change_next(
            cx,
            WorkspaceOrder::Activity,
            &GROUPED,
            1,
            |ws, window, cx| {
                commit_project_group(ws, 2, "", window, cx);
                assert_eq!(ws.drawn_sidebar_order(cx), vec![0, 1, 2]);
            },
        );
        assert_eq!(next, "B");
    }

    /// Joining a group from the Project group field ends a sorted run.
    #[::gpui::test]
    fn next_after_joining_a_group_follows_the_sidebar_when_sorted(cx: &mut TestAppContext) {
        let spec = [("A", 30, Some("g")), ("B", 20, None), ("C", 10, None)];
        let next = next_change_next(cx, WorkspaceOrder::Activity, &spec, 2, |ws, window, cx| {
            commit_project_group(ws, 2, "g", window, cx);
            assert_eq!(ws.drawn_sidebar_order(cx), vec![0, 2, 1]);
        });
        assert_eq!(next, "C");
    }

    /// Renaming a group to a name in use merges both, which ends a sorted
    /// run.
    #[::gpui::test]
    fn next_after_merging_groups_follows_the_sidebar_when_sorted(cx: &mut TestAppContext) {
        let spec = [("A", 30, Some("g")), ("B", 20, None), ("C", 10, Some("h"))];
        let next = next_change_next(cx, WorkspaceOrder::Activity, &spec, 2, |ws, window, cx| {
            ws.start_group_rename("h".into(), window, cx);
            let input = ws.group_rename.as_ref().unwrap().input.clone();
            input.update(cx, |input, cx| input.set_value("g", window, cx));
            ws.finish_group_rename(true, window, cx);
            assert_eq!(ws.drawn_sidebar_order(cx), vec![0, 2, 1]);
        });
        assert_eq!(next, "C");
    }

    /// Next pressed with the Project group field open commits it: that step
    /// goes where the sidebar showed, and the one after follows the order
    /// drawn once the workspace left its group. Recently opened, whose
    /// stamps no visit changes.
    #[::gpui::test]
    fn next_committing_a_project_group_field_ends_the_sorted_run(cx: &mut TestAppContext) {
        let next = next_change_next(cx, WorkspaceOrder::Opened, &GROUPED, 1, |ws, window, cx| {
            ws.start_workspace_edit(2, WorkspaceMenuSource::SidebarRow, true, window, cx);
            let input = ws.workspace_rename.as_ref().unwrap().input.clone();
            input.update(cx, |input, cx| input.set_value("", window, cx));
            ws.step_workspace(true, window, cx);
            assert_eq!(ws.spaces[ws.current].name, "C");
            assert_eq!(ws.drawn_sidebar_order(cx), vec![0, 1, 2]);
        });
        assert_eq!(next, "A", "C is last now, so Next wraps");
    }

    /// Group by: Status ignores the project groups. A change to them there
    /// still ends a sorted run, and the next one walks the sections' order;
    /// under Manual each step reads that order.
    #[::gpui::test]
    fn next_after_ungrouping_follows_the_status_sections(cx: &mut TestAppContext) {
        cx.update(|cx| cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status)));
        for order in [WorkspaceOrder::Activity, WorkspaceOrder::Manual] {
            let next = next_change_next(cx, order, &GROUPED, 2, |ws, _, cx| {
                ws.ungroup_project("g", cx);
                assert!(ws.workspace_cycle.is_none(), "{order:?}");
            });
            assert_eq!(next, "B", "{order:?}");
        }
    }

    /// Switching Group by ends a sorted run: back at None, Next from A goes
    /// to C, which its project group draws after it, not to B, which the
    /// status order did.
    #[::gpui::test]
    fn next_after_switching_group_by_follows_the_sidebar(cx: &mut TestAppContext) {
        let (ws, mut cx) = workspace_window(cx);
        cx.update(|_, cx| {
            cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity));
            cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status));
        });
        // As the app's own workspace follows the setting.
        let _following = cx.update(|_, cx| {
            ws.update(cx, |_, cx| {
                cx.observe_global::<workspace_group::Choice>(|ws, cx| {
                    ws.workspace_order_changed(cx)
                })
            })
        });
        let next = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                ws.update(cx, |ws, cx| {
                    ws.step_workspace(true, window, cx);
                    ws.spaces[ws.current].name.clone()
                })
            })
        };
        ws.update(&mut cx, |ws, _| {
            stamped(ws, &GROUPED);
            ws.current = 2;
        });
        assert_eq!(next(&mut cx), "A");
        ws.read_with(&cx, |ws, _| assert!(ws.workspace_cycle.is_some()));
        cx.update(|_, cx| cx.set_global(workspace_group::Choice(WorkspaceGroupBy::None)));
        ws.read_with(&cx, |ws, _| assert!(ws.workspace_cycle.is_none()));
        assert_eq!(next(&mut cx), "C");
    }
}
