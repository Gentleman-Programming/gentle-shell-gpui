//! Machines, under the workspaces: each other machine this computer
//! reaches, how its connection stands, and its sessions on an indent guide.
//! A session opens as a tab of the shown workspace, or shows the tab
//! already following it; a machine's `+` launches an agent or a relay shell.
//! With no other machine the section isn't drawn.
//!
//! This machine's sessions list under Workspaces instead, each once: as
//! the tab that holds it, or, held by none (left running in background;
//! a closed tab's runs on hidden), detached under the workspace
//! whose folder holds its own (`remote_machines::place_sessions`), where
//! opening it gives a tab attached to it and its × stops it.

use super::parts::{INDENT, ROW};
use super::*;
use crate::features::remote::{
    self, MachineState, SavedMachine, SessionRef, StartTerminal, TerminalInfo,
};
use crate::features::terminal::{INITIAL_GRID, TerminalView};
use gentle_core::remote_machines::{self as machines, Placement, SessionStatus, Tone};

/// Whether folders compare without case: the file system doesn't tell
/// `Repo` from `repo` apart.
const IGNORE_CASE: bool = cfg!(any(windows, target_os = "macos"));

/// One of this machine's sessions no tab holds, as the sidebar lists it.
pub(super) struct Detached {
    pub at: SessionRef,
    pub status: Option<SessionStatus>,
    /// Where its agent runs, as its server says.
    pub cwd: Option<String>,
    /// Under which workspace it lists; never [`Placement::Tab`].
    pub placement: Placement,
}

/// A machine's header and matching agents, open panes, and detached shells.
type Listed = (
    SavedMachine,
    MachineState,
    usize,
    Vec<(String, String, Option<SessionStatus>)>,
    Vec<(PaneId, SharedString)>,
    bool,
    Vec<TerminalInfo>,
    bool,
);

impl Workspace {
    fn relay_terminal<'a>(&self, pane: PaneId, cx: &'a App) -> Option<(&'a str, &'a TerminalView)> {
        let terminal = self.panes.get(&pane)?.terminal_view()?.read(cx);
        Some((terminal.relay_machine()?, terminal))
    }

    /// Move only a standalone relay terminal's row, and only while its
    /// owner actually has a Machines group. Mixed tabs remain navigable.
    pub(super) fn tab_lists_under_machine(&self, tab: &TabState, cx: &App) -> bool {
        let Some(PaneTree::Leaf(pane)) = tab.built_tree() else {
            return false;
        };
        let Some((owner, _)) = self.relay_terminal(*pane, cx) else {
            return false;
        };
        remote::get(cx).is_some_and(|state| {
            state.machines().iter().any(|machine| {
                machine.saved.fingerprint == owner && machines::in_machines(&machine.saved)
            })
        })
    }

    /// The Machines section, while another machine is saved; while
    /// searching, only the machines and sessions that match.
    pub(super) fn machines_section(&self, cx: &mut Context<Self>) -> Option<Div> {
        let state = remote::get(cx)?;
        let query = self.tab_search.read(cx).value().trim().to_lowercase();
        let found = |text: &str| query.is_empty() || text.to_lowercase().contains(&query);
        let mut open_terminals: HashMap<_, Vec<_>> = HashMap::new();
        for pane in self
            .spaces
            .iter()
            .flat_map(|space| &space.tabs)
            .flat_map(Tab::leaves)
        {
            if let Some((owner, terminal)) = self.relay_terminal(pane, cx) {
                open_terminals
                    .entry(owner)
                    .or_default()
                    .push((pane, terminal));
            }
        }
        let machines: Vec<Listed> = state
            .machines()
            .iter()
            .filter(|machine| machines::in_machines(&machine.saved))
            .filter_map(|machine| {
                let named = found(&machine.saved.name);
                let sessions: Vec<_> = machine
                    .sessions
                    .iter()
                    .filter(|info| named || found(&info.title))
                    .map(|info| (info.id.clone(), info.title.clone(), machine.status(info)))
                    .collect();
                let fingerprint = machine.saved.fingerprint.as_str();
                let open = open_terminals
                    .get(fingerprint)
                    .map_or(&[][..], Vec::as_slice);
                let matching_open: Vec<_> = open
                    .iter()
                    .filter_map(|(pane, _)| {
                        let title = self.pane_title(*pane);
                        (named || found(&title)).then_some((*pane, title))
                    })
                    .collect();
                let detached: Vec<_> = machine
                    .terminals
                    .iter()
                    .flatten()
                    .filter(|info| {
                        !open.iter().any(|(_, terminal)| {
                            terminal.follows_terminal(fingerprint, &info.terminal)
                        })
                    })
                    .collect();
                let total = machine.sessions.len() + open.len() + detached.len();
                let has_terminals = !open.is_empty() || !detached.is_empty();
                let matching_detached: Vec<_> = detached
                    .into_iter()
                    .filter(|info| named || found(&info.cwd) || found(&info.terminal))
                    .cloned()
                    .collect();
                (named
                    || !sessions.is_empty()
                    || !matching_open.is_empty()
                    || !matching_detached.is_empty())
                .then(|| {
                    (
                        machine.saved.clone(),
                        machine.state.clone(),
                        total,
                        sessions,
                        matching_open,
                        machine.supports_terminals(),
                        matching_detached,
                        has_terminals,
                    )
                })
            })
            .collect();
        if machines.is_empty() {
            return None;
        }
        let mut section = v_flex().gap_px().child(
            h_flex()
                .px_2()
                .pt_3()
                .pb_1()
                .justify_between()
                .child(ui::section_label(language::text(
                    cx,
                    "workspace.machines.section",
                )))
                .child(self.add_machine_action(cx)),
        );
        for (
            ix,
            (saved, connection, total, sessions, open, can_terminal, detached, has_terminals),
        ) in machines.into_iter().enumerate()
        {
            section = section.child(self.machine_sidebar_row(
                ix,
                &saved,
                &connection,
                total,
                can_terminal,
                cx,
            ));
            let mut guide = v_flex()
                .flex_none()
                .ml(rems(10. / 16.))
                .pl(rems(4. / 16.))
                .border_l_1()
                .border_color(ui::border().opacity(0.6))
                .gap_px();
            if sessions.is_empty() && !has_terminals && connection == MachineState::Connected {
                guide = guide.child(
                    Self::quiet_row(
                        language::text(cx, "workspace.sidebar.no_sessions"),
                        INDENT - 14.,
                    )
                    .debug_selector(|| "machine-no-sessions".into()),
                );
            }
            for (n, (id, title, status)) in sessions.into_iter().enumerate() {
                let at = SessionRef {
                    machine: saved.fingerprint.clone(),
                    machine_name: saved.name.clone(),
                    session: id,
                    title,
                };
                guide =
                    guide.child(self.remote_session_row(format!("{ix}-{n}"), at, status, None, cx));
            }
            for (pane, title) in open {
                guide = guide.child(
                    Self::terminal_row(
                        ("open-relay-terminal", pane).into(),
                        title,
                        self.focused_pane() == Some(pane),
                        move |this, window, cx| this.close_pane(pane, window, cx),
                        cx,
                    )
                    .debug_selector(|| "open-relay-terminal".into())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let attach = this.relay_terminal(pane, cx).and_then(|(owner, terminal)| {
                            if !terminal.can_reattach() {
                                return None;
                            }
                            remote::get(cx)?
                                .machines()
                                .iter()
                                .find(|m| m.saved.fingerprint == owner && m.supports_terminals())?
                                .terminals
                                .as_ref()?
                                .iter()
                                .find(|info| terminal.follows_terminal(owner, &info.terminal))
                                .map(|info| (owner.to_owned(), info.terminal.clone()))
                        });
                        if let Some((owner, id)) = attach {
                            this.open_relay_terminal(&owner, StartTerminal::Attach(id), window, cx);
                        } else {
                            this.reveal_pane(pane, window, cx);
                        }
                    })),
                );
            }
            for info in detached {
                guide = guide.child(self.detached_terminal_row(&saved.fingerprint, info, cx));
            }
            section = section.child(guide);
        }
        Some(section)
    }

    /// This machine's sessions no tab holds, each with where it lists, in
    /// its server's order.
    pub(super) fn detached_sessions(&self, cx: &App) -> Vec<Detached> {
        let Some(here) = remote::get(cx).and_then(|state| {
            state
                .machines()
                .iter()
                .find(|machine| machine.saved.is_this_machine())
        }) else {
            return Vec::new();
        };
        let open = self.served_here(cx);
        let open: Vec<&str> = open.iter().map(String::as_str).collect();
        let roots = self.space_roots();
        let roots: Vec<&str> = roots.iter().map(String::as_str).collect();
        let listed: Vec<(&str, Option<&str>)> = here
            .sessions
            .iter()
            .map(|info| (info.id.as_str(), info.cwd.as_deref()))
            .collect();
        machines::place_sessions(&listed, &open, &roots, IGNORE_CASE)
            .into_iter()
            .zip(&here.sessions)
            .filter(|(placement, _)| *placement != Placement::Tab)
            .map(|(placement, info)| Detached {
                at: SessionRef {
                    machine: here.saved.fingerprint.clone(),
                    machine_name: here.saved.name.clone(),
                    session: info.id.clone(),
                    title: info.title.clone(),
                },
                status: here.status(info),
                cwd: info.cwd.clone(),
                placement,
            })
            .collect()
    }

    /// Where a session of this machine running in `cwd` lists once no tab
    /// holds it: the workspace whose folder holds `cwd`, if one does.
    pub(in super::super) fn workspace_holding(&self, cwd: Option<&str>) -> Option<usize> {
        let roots = self.space_roots();
        let roots: Vec<&str> = roots.iter().map(String::as_str).collect();
        match machines::place_sessions(&[("", cwd)], &[], &roots, IGNORE_CASE)[..] {
            [Placement::Workspace(index)] => Some(index),
            _ => None,
        }
    }

    fn space_roots(&self) -> Vec<String> {
        self.spaces
            .iter()
            .map(|space| space.root.to_string_lossy().into_owned())
            .collect()
    }

    /// The ids of this machine's sessions a tab holds: the agents of built
    /// tabs (a canvas's floating one too), and the sessions tabs not built
    /// yet follow once shown.
    fn served_here(&self, cx: &App) -> Vec<String> {
        let built = self.panes.iter().filter_map(|(id, pane)| {
            let agent = pane
                .session
                .clone()
                .or_else(|| self.canvas_view(*id)?.read(cx).agent_session())?;
            agent.read(cx).served().map(str::to_string)
        });
        let unbuilt = self
            .spaces
            .iter()
            .flat_map(|space| &space.tabs)
            .filter_map(|tab| tab.state.unbuilt())
            .flat_map(|saved| saved.layout.leaves())
            .filter_map(|pane| pane.served.clone());
        built.chain(unbuilt).collect()
    }

    /// The ids of this machine's sessions its server lists as stopped,
    /// failing.
    pub(super) fn failed_here(&self, cx: &App) -> Vec<String> {
        remote::get(cx)
            .and_then(|state| {
                state
                    .machines()
                    .iter()
                    .find(|machine| machine.saved.is_this_machine())
            })
            .map(|here| {
                here.sessions
                    .iter()
                    .filter(|info| here.status(info).is_some_and(|s| s.tone == Tone::Error))
                    .map(|info| info.id.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// This machine's detached sessions no workspace holds: a group of
    /// their own after the workspaces; while searching, those that match.
    /// Opening one adds the workspace of its folder.
    pub(super) fn other_folders_group(
        &self,
        detached: &[Detached],
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let query = self.tab_search.read(cx).value().trim().to_lowercase();
        let rows: Vec<&Detached> = detached
            .iter()
            .filter(|d| d.placement == Placement::Elsewhere)
            .filter(|d| query.is_empty() || d.at.title.to_lowercase().contains(&query))
            .collect();
        if rows.is_empty() {
            return None;
        }
        let tip: SharedString = language::text(cx, "workspace.sidebar.other_folders_tip").into();
        let header = h_flex()
            .id("sidebar-other-folders")
            .flex_none()
            .w_full()
            .h(rems(ROW / 16.))
            .pl(rems(8. / 16.))
            .pr_2()
            .gap_1p5()
            .when(!self.popups_open(), |d| {
                d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            })
            .child(Icon::new(IconName::Folder).xsmall().text_color(ui::muted()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(rems(ui::SIDEBAR_TEXT_SIZE / 16.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(ui::muted())
                    .child(language::text(cx, "workspace.sidebar.other_folders")),
            );
        let mut guide = v_flex()
            .flex_none()
            .ml(rems(10. / 16.))
            .pl(rems(4. / 16.))
            .border_l_1()
            .border_color(ui::border().opacity(0.6))
            .gap_px();
        for d in rows {
            guide = guide.child(self.detached_row(d, cx));
        }
        Some(v_flex().gap_px().child(header).child(guide))
    }

    /// One of this machine's detached sessions as a row.
    pub(super) fn detached_row(&self, d: &Detached, cx: &mut Context<Self>) -> Stateful<Div> {
        self.remote_session_row(
            format!("here-{}", d.at.session),
            d.at.clone(),
            d.status.clone(),
            Some(d.cwd.as_deref().unwrap_or_default()),
            cx,
        )
    }

    /// The pane of the tab following `machine`'s session `session`, if one
    /// does: for this machine, the local tab whose agent runs in it.
    pub(in super::super) fn remote_session_pane(
        &self,
        machine: &str,
        session: &str,
        cx: &App,
    ) -> Option<PaneId> {
        let here = machine == gentle_core::remote_machines::THIS_MACHINE;
        self.panes.iter().find_map(|(id, pane)| {
            let view = pane.session.as_ref()?.read(cx);
            let found = if here {
                view.served() == Some(session)
            } else {
                view.remote_session()
                    .is_some_and(|at| at.machine == machine && at.session == session)
            };
            found.then_some(*id)
        })
    }

    /// A machine as a 26 px row: its icon, name, connection dot and session
    /// count. A click selects it (⌘O then browses its folders) or, selected,
    /// unselects it; a right click opens it in Remote access. A connected
    /// relay gets a launcher; a connected older machine still offers Agent.
    fn machine_sidebar_row(
        &self,
        ix: usize,
        saved: &SavedMachine,
        connection: &MachineState,
        sessions: usize,
        can_terminal: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let address = saved.address();
        let (status, why) = match connection {
            MachineState::Connecting => ("settings.remote.machines.connecting", None),
            MachineState::Connected => ("settings.remote.machines.connected", None),
            MachineState::Unreachable(why) => {
                ("settings.remote.machines.unreachable", Some(why.as_str()))
            }
            MachineState::Refused(why) => ("settings.remote.machines.refused", Some(why.as_str())),
        };
        let status = language::text(cx, status);
        // One highlight: the machine's row, unless the tab shown is one of
        // its sessions, whose row has it then.
        let selected = self.selected_machine.as_deref() == Some(saved.fingerprint.as_str())
            && self
                .shown_remote(cx)
                .is_none_or(|at| at.machine != saved.fingerprint);
        let tip: SharedString = match why {
            Some(why) => format!("{} · {status} · {address}\n{why}", saved.name),
            None => format!("{} · {status} · {address}", saved.name),
        }
        .into();
        let dot = match connection {
            MachineState::Connecting => {
                ui::spinner(gpui_kit::component::Size::XSmall, ui::muted()).into_any_element()
            }
            state => div()
                .size(rems(6. / 16.))
                .rounded_full()
                .bg(match state {
                    MachineState::Connected => ui::success(),
                    MachineState::Unreachable(_) => ui::warning(),
                    _ => ui::danger(),
                })
                .into_any_element(),
        };
        let can_start = *connection == MachineState::Connected;
        let fingerprint = saved.fingerprint.clone();
        h_flex()
            .id(("sidebar-machine", ix))
            .debug_selector(|| format!("sidebar-machine-{ix}"))
            .flex_none()
            .w_full()
            .h(rems(ROW / 16.))
            .pl(rems(8. / 16.))
            .pr_2()
            .gap_1p5()
            .rounded_md()
            .cursor_pointer()
            .when(selected, |d| d.bg(ui::raised()))
            .when(!selected, |d| d.hover(|d| d.bg(ui::surface_hover())))
            .when(!self.popups_open(), |d| {
                d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected_machine = match this.selected_machine.take() {
                    Some(was) if was == fingerprint => None,
                    _ => Some(fingerprint.clone()),
                };
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, window, cx| this.open_remote_access(window, cx)),
            )
            .child(
                Icon::new(if saved.is_server() {
                    IconName::Server
                } else {
                    IconName::Monitor
                })
                .xsmall()
                .text_color(ui::muted()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(rems(ui::SIDEBAR_TEXT_SIZE / 16.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(ui::muted())
                    .child(saved.name.clone()),
            )
            .child(
                h_flex()
                    .flex_none()
                    .size(rems(12. / 16.))
                    .items_center()
                    .justify_center()
                    .child(dot),
            )
            .child(
                div()
                    .flex_none()
                    .font_family(ui::mono())
                    .text_size(ui::code_rems(ui::SIDEBAR_METADATA_SIZE))
                    .text_color(ui::faint())
                    .child(sessions.to_string()),
            )
            .when(can_start, |d| {
                let fingerprint = saved.fingerprint.clone();
                let weak = cx.entity().downgrade();
                d.child(
                    div()
                        .flex_none()
                        .occlude()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            ActionButton::new(("sidebar-machine-new-session", ix))
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::Plus).xsmall())
                                .debug_selector(|| "machine-launcher".into())
                                .tooltip(language::text(cx, "workspace.machines.new_session"))
                                .dropdown_menu(move |menu, window, cx| {
                                    let item = |icon, label, detail| {
                                        let label = language::text(cx, label);
                                        let detail = language::text(cx, detail);
                                        PopupMenuItem::element(move |_, _| {
                                            super::super::view::menu_row(
                                                icon,
                                                label.clone(),
                                                detail.clone(),
                                                None,
                                            )
                                        })
                                    };
                                    let (agent, terminal) = (weak.clone(), weak.clone());
                                    let (agent_machine, shell_machine) =
                                        (fingerprint.clone(), fingerprint.clone());
                                    menu.min_w(rems(260. / 16.).to_pixels(window.rem_size()))
                                        .item(
                                            item(
                                                IconName::SquareTerminal,
                                                "workspace.pane_kind.terminal",
                                                if can_terminal {
                                                    "workspace.machines.terminal_home"
                                                } else {
                                                    "workspace.machines.terminal_unavailable"
                                                },
                                            )
                                            .disabled(!can_terminal)
                                            .on_click(
                                                move |_, window, cx| {
                                                    let (rows, cols) = INITIAL_GRID;
                                                    let _ = terminal.update(cx, |this, cx| {
                                                        this.open_relay_terminal(
                                                            &shell_machine,
                                                            StartTerminal::Open { rows, cols },
                                                            window,
                                                            cx,
                                                        )
                                                    });
                                                },
                                            ),
                                        )
                                        .item(
                                            item(
                                                IconName::Bot,
                                                "workspace.pane_kind.agent",
                                                "workspace.machines.agent_folder",
                                            )
                                            .on_click(
                                                move |_, window, cx| {
                                                    let _ = agent.update(cx, |this, cx| {
                                                        this.open_remote_explorer(
                                                            agent_machine.clone(),
                                                            window,
                                                            cx,
                                                        )
                                                    });
                                                },
                                            ),
                                        )
                                })
                                .on_open_change(|open, window, cx| {
                                    crate::features::browser::popover_open(
                                        "machine-launcher",
                                        *open,
                                        window,
                                        cx,
                                    );
                                }),
                        ),
                )
            })
    }

    fn add_machine_action(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let tip = language::text(cx, "workspace.machines.add");
        h_flex()
            .id("sidebar-add-machine")
            .flex_none()
            .size(rems(22. / 16.))
            .justify_center()
            .rounded_md()
            .cursor_pointer()
            .hover(|d| d.bg(ui::surface_hover()))
            .when(!self.popups_open(), |d| {
                d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, window, cx| {
                cx.stop_propagation();
                this.open_remote_access(window, cx)
            }))
            .child(Icon::new(IconName::Plus).xsmall().text_color(ui::muted()))
    }

    fn detached_terminal_row(
        &self,
        machine: &str,
        info: TerminalInfo,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let fingerprint = machine.to_owned();
        let terminal = info.terminal.clone();
        let label = format!("{} · {}", info.cwd, terminal).into();
        let id = SharedString::from(format!("detached-relay-terminal-{machine}-{terminal}"));
        let owner = fingerprint.clone();
        Self::terminal_row(
            id.into(),
            label,
            false,
            move |_, window, cx| match remote::close_detached_terminal(&owner, &terminal, cx) {
                Ok(close) => {
                    cx.spawn_in(window, async move |this, cx| {
                        if let Err(why) = close.await {
                            let _ = this.update_in(cx, |_, window, cx| {
                                window
                                    .push_notification(Notification::warning(why.to_string()), cx);
                            });
                        }
                    })
                    .detach();
                }
                Err(why) => window.push_notification(Notification::warning(why.to_string()), cx),
            },
            cx,
        )
        .debug_selector(|| "detached-relay-terminal".into())
        .on_click(cx.listener(move |this, _, window, cx| {
            this.open_relay_terminal(
                &fingerprint,
                StartTerminal::Attach(info.terminal.clone()),
                window,
                cx,
            );
        }))
    }

    fn terminal_row(
        id: ElementId,
        label: SharedString,
        shown: bool,
        end: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let tip = label.clone();
        let close_tip = language::text(cx, "terminal.relay.end");
        h_flex()
            .id(id)
            .h(rems(ROW / 16.))
            .min_w_0()
            .gap_1p5()
            .px_2()
            .rounded_md()
            .cursor_pointer()
            .when(shown, |d| d.bg(ui::raised()))
            .when(!shown, |d| d.hover(|d| d.bg(ui::surface_hover())))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .child(
                Icon::new(IconName::SquareTerminal)
                    .xsmall()
                    .text_color(if shown { ui::fg() } else { ui::muted() }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(rems(ui::SIDEBAR_TEXT_SIZE / 16.))
                    .child(label),
            )
            .child(
                h_flex()
                    .id("close-relay-terminal")
                    .debug_selector(|| "close-relay-terminal".into())
                    .flex_none()
                    .size(rems(18. / 16.))
                    .justify_center()
                    .rounded_md()
                    .text_color(ui::faint())
                    .hover(|d| d.bg(ui::surface_hover()).text_color(ui::fg()))
                    .tooltip(move |window, cx| Tooltip::new(close_tip.clone()).build(window, cx))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        end(this, window, cx);
                    }))
                    .child(Icon::new(IconName::X).xsmall()),
            )
    }

    /// The remote session the tab shown follows, if it does.
    fn shown_remote(&self, cx: &App) -> Option<SessionRef> {
        let pane = self.panes.get(&self.focused_pane()?)?;
        pane.session.as_ref()?.read(cx).remote_session().cloned()
    }

    /// One of a machine's sessions as a 26 px row: bright while a tab
    /// follows it, with what its agent does (working, waiting for you,
    /// stopped). A click shows that tab, or opens one; its × ends the
    /// session on that machine. One of this machine's, detached (`folder`:
    /// where it runs), shows it has no tab.
    fn remote_session_row(
        &self,
        key: String,
        at: SessionRef,
        status: Option<SessionStatus>,
        folder: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let pane = self.remote_session_pane(&at.machine, &at.session, cx);
        let open = pane.is_some();
        let shown = pane.is_some()
            && pane == self.focused_pane()
            && self.selected_machine.as_deref() == Some(at.machine.as_str());
        let what = status
            .as_ref()
            .map(|status| format!(" · {}", status.detail))
            .unwrap_or_default();
        let named = match folder.filter(|folder| !folder.is_empty()) {
            Some(folder) => format!("{}{what}\n{folder}", at.title),
            None => format!("{}{what}", at.title),
        };
        let tip: SharedString = language::text(
            cx,
            match (folder, open) {
                (Some(_), _) => "workspace.sidebar.detached_open",
                (None, true) => "workspace.machines.session_shown",
                (None, false) => "workspace.machines.session_open",
            },
        )
        .replace("{}", &named)
        .into();
        // The same slot as a tab's: a spinner while it works, an amber dot
        // while it waits for you, a red one once it stopped failing.
        let indicator = match status.as_ref().map(|status| status.tone) {
            Some(Tone::Working) => super::expanded_agent_status(true, false, cx.reduce_motion()),
            Some(Tone::Waiting) => super::expanded_agent_status(false, true, cx.reduce_motion()),
            Some(Tone::Error) => Some(super::failed_agent_status()),
            Some(Tone::Quiet) | None => None,
        };
        let title = at.title.clone();
        let close_tip: SharedString = match folder {
            Some(_) => {
                language::text(cx, "workspace.sidebar.detached_stop").replace("{}", &at.title)
            }
            None => language::text(cx, "workspace.machines.session_end")
                .replace("{title}", &at.title)
                .replace("{machine}", &at.machine_name),
        }
        .into();
        let (machine, session) = (at.machine.clone(), at.session.clone());
        h_flex()
            .id(SharedString::from(format!("sidebar-remote-session-{key}")))
            .flex_none()
            .w_full()
            .h(rems(ROW / 16.))
            .pl(rems((6. + INDENT - 14.) / 16.))
            .pr_2()
            .gap_1p5()
            .rounded_md()
            .group("sidebar-remote-session")
            .cursor_pointer()
            .when(shown, |d| d.bg(ui::raised()))
            .when(!shown, |d| d.hover(|d| d.bg(ui::surface_hover())))
            .when(!self.popups_open(), |d| {
                d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.on_open_remote_session(&remote::OpenSession(at.clone()), window, cx)
            }))
            .child(
                Icon::new(if folder.is_some() {
                    IconName::Unlink
                } else {
                    IconName::MessageSquare
                })
                .xsmall()
                .text_color(if open { ui::fg() } else { ui::muted() }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(rems(ui::SIDEBAR_TEXT_SIZE / 16.))
                    .text_color(if open { ui::fg() } else { ui::muted() })
                    .child(title),
            )
            .children(indicator)
            .child(
                div()
                    .id(SharedString::from(format!(
                        "sidebar-close-remote-session-{key}"
                    )))
                    .flex_none()
                    .size(rems(18. / 16.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .text_color(ui::faint())
                    // The same space in every row, shown on hover.
                    .when(!shown, |d| {
                        d.invisible()
                            .group_hover("sidebar-remote-session", |s| s.visible())
                    })
                    .hover(|s| s.bg(ui::surface_hover()).text_color(ui::fg()))
                    .tooltip(move |window, cx| Tooltip::new(close_tip.clone()).build(window, cx))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |_, _, window, cx| {
                        cx.stop_propagation();
                        if let Err(why) = remote::close_session(&machine, &session, None, cx) {
                            window.push_notification(Notification::error(why), cx);
                        }
                    }))
                    .child(Icon::new(IconName::X).xsmall()),
            )
    }
}

/// A folder for Remote access's files, removed after.
#[cfg(test)]
struct Scratch(std::path::PathBuf);

#[cfg(test)]
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod launcher_tests {
    use super::super::super::{Overlay, Space, TabLayout, render::tests::drawn_workspace};
    use super::{PaneKind, SavedMachine, Scratch, TerminalInfo, remote};
    use gentle_core::remote_machines::{SshAddress, TailnetAddress};
    use gpui_kit::{TestAppContext, VisualTestContext, component::WindowExt as _};
    use pi_rpc::remote::{Connection, Stream};
    use std::time::{Duration, Instant};

    #[gpui_kit::test]
    fn relay_terminal_launcher_on_an_old_relay_keeps_the_agent_folder_picker(
        cx: &mut TestAppContext,
    ) {
        let saved = SavedMachine::over_ssh(&SshAddress::parse("ssh://me@old").unwrap());
        exercise_launcher(cx, saved, false);
    }

    #[gpui_kit::test]
    fn relay_terminal_launcher_only_opens_the_folder_picker_for_agent(cx: &mut TestAppContext) {
        // The Agent picker uses the mock follower. The fresh terminal connection
        // rejects loopback before dialing; remote::terminals tests the home open on the wire.
        let saved =
            SavedMachine::over_tailnet(&TailnetAddress::parse("tailscale://127.0.0.1").unwrap());
        cx.executor().allow_parking();
        exercise_launcher(cx, saved, true);
    }

    #[gpui_kit::test]
    fn relay_terminal_sidebar_reveals_or_reattaches_the_existing_pane(cx: &mut TestAppContext) {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        use remote::TestTerminalConnections;
        use serde_json::json;

        cx.executor().allow_parking();
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-relay-sidebar-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let mut space = Space::new("app".into(), scratch.0.clone());
        space.sidebar_expanded = true;
        let (workspace, mut cx) = drawn_workspace(cx, space, 1280., 1.);
        let (follower, _follower_peer) = relay_pair();
        let (shell, shell_peer) = relay_pair();
        let shell_incoming = shell.incoming();
        let saved =
            SavedMachine::over_tailnet(&TailnetAddress::parse("tailscale://127.0.0.1").unwrap());
        let machine = saved.fingerprint.clone();
        let mut hello = pi_rpc::remote::plain::hello();
        hello["terminalSessions"] = true.into();
        let (pane, view) = cx.update(|window, cx| {
            remote::load(
                Some(scratch.0.join("settings.json")),
                Some(scratch.0.join("remote")),
                false,
                cx,
            );
            remote::serve_machine(saved, follower, &hello, Vec::new(), cx);
            cx.set_global(TestTerminalConnections::default());
            remote::set_terminal_list(
                &machine,
                vec![TerminalInfo {
                    terminal: "shell".into(),
                    cwd: "/home/me".into(),
                }],
                cx,
            );
            workspace.update(cx, |ws, cx| {
                ws.set_tab_layout(TabLayout::Vertical, cx);
                ws.show_relay_terminal(
                    machine.clone(),
                    "Relay shell".into(),
                    remote::RelayTerminal::for_test(shell, "shell"),
                    window,
                    cx,
                );
                let pane = ws.focused_pane().unwrap();
                let view = ws.panes[&pane].item.view.entity_id();
                ws.open_tab(
                    PaneKind::Terminal,
                    scratch.0.clone(),
                    None,
                    None,
                    window,
                    cx,
                );
                assert!(ws.selected_machine.is_none());
                assert_ne!(ws.focused_pane(), Some(pane));
                (pane, view)
            })
        });
        let draw = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        let click = |cx: &mut VisualTestContext, selector| {
            let at = cx.debug_bounds(selector).expect(selector).center();
            cx.simulate_click(at, gpui_kit::Modifiers::none());
            draw(cx);
        };
        draw(&mut cx);
        assert!(
            cx.debug_bounds("open-relay-terminal").is_some(),
            "Machines must list the shell even when its owner isn't selected"
        );
        assert!(
            cx.debug_bounds("sidebar-tab-0-0").is_none(),
            "relay tab under Workspaces"
        );
        assert!(
            cx.debug_bounds("sidebar-tab-0-1").is_some(),
            "local tab lost its row or raw index"
        );
        assert!(cx.debug_bounds("machine-no-sessions").is_none());
        assert!(cx.debug_bounds("browse-relay-terminals").is_none());

        let queue = |cx: &mut VisualTestContext| {
            let (desktop, relay) = relay_pair();
            cx.update(|_, cx| {
                cx.global_mut::<TestTerminalConnections>()
                    .0
                    .push_back((desktop, hello.clone()));
            });
            relay
        };
        let list = queue(&mut cx);
        click(&mut cx, "open-relay-terminal");
        workspace.read_with(&cx, |ws, cx| {
            assert_eq!(ws.focused_pane(), Some(pane));
            assert_eq!(ws.panes[&pane].item.view.entity_id(), view);
            assert_eq!(ws.spaces[0].tabs.len(), 2);
            assert_eq!(
                cx.global::<TestTerminalConnections>().0.len(),
                1,
                "live reveal redialed"
            );
        });
        click(&mut cx, "sidebar-machine-0");
        assert!(cx.debug_bounds("browse-relay-terminals").is_none());
        assert!(
            cx.debug_bounds("detached-relay-terminal").is_none(),
            "cached attached shell duplicated"
        );
        assert!(
            cx.debug_bounds("relay-terminals-empty").is_none(),
            "already-listed shell reported empty"
        );

        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.tab_search
                    .update(cx, |input, cx| input.set_value("Relay shell", window, cx));
            });
        });
        draw(&mut cx);
        assert!(
            cx.debug_bounds("open-relay-terminal").is_some(),
            "terminal title not searchable under Machines"
        );
        workspace.read_with(&cx, |ws, cx| {
            assert!(
                ws.palette_tabs(cx)
                    .iter()
                    .any(|tab| tab.title == "Relay shell")
            );
        });
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.tab_search
                    .update(cx, |input, cx| input.set_value("", window, cx));
            });
        });
        let output = |relay: &Connection, bytes: &[u8]| {
            relay
                .send(&json!({"type":"terminal_output", "terminal":"shell", "data":STANDARD.encode(bytes)}))
                .unwrap();
        };
        let replay = b"prompt> \x1b]0;Shell replay\x07";
        output(&shell_peer, replay);
        redraw_until(&mut cx, |cx| {
            workspace.read_with(cx, |ws, _| ws.pane_title(pane) == "Shell replay")
        });

        // Drop just the shell socket: the Desktop pane and relay shell stay alive.
        drop(shell_peer);
        redraw_until(&mut cx, |_| shell_incoming.is_closed());
        let (follower, follower_peer) = relay_pair();
        cx.update(|_, cx| remote::reconnect(&machine, Some(follower), &hello, cx));
        assert_eq!(next_record(&mut cx, &follower_peer), json!({"type":"list"}));
        assert_eq!(
            next_record(&mut cx, &list),
            json!({"type":"terminal_list", "id":"list"})
        );
        list.send(&json!({"type":"terminals", "id":"list", "terminals":[
            {"terminal":"shell", "cwd":"/home/me"}
        ]}))
        .unwrap();
        redraw_until(&mut cx, |cx| {
            workspace.read_with(cx, |_, cx| {
                remote::get(cx).unwrap().machines().iter().any(|entry| {
                    entry.saved.fingerprint == machine
                        && entry.terminals.as_ref().is_some_and(|terminals| {
                            terminals.iter().any(|info| info.terminal == "shell")
                        })
                })
            })
        });

        let attach = |cx: &mut VisualTestContext| {
            assert!(cx.debug_bounds("open-relay-terminal").is_some());
            assert!(cx.debug_bounds("detached-relay-terminal").is_none());
            let relay = queue(cx);
            click(cx, "open-relay-terminal");
            workspace.read_with(cx, |ws, cx| {
                assert!(
                    cx.global::<TestTerminalConnections>().0.is_empty(),
                    "clicking the disconnected shell row revealed stale scrollback instead of attaching"
                );
                assert_eq!(ws.panes[&pane].item.view.entity_id(), view);
                assert_eq!(ws.pane_title(pane), "Shell replay");
                assert_eq!(ws.panes.len(), 2);
            });
            assert_eq!(
                next_record(cx, &relay),
                json!({"type":"terminal_attach", "id":"attach", "terminal":"shell"})
            );
            relay
        };
        let refused = attach(&mut cx);
        refused
            .send(&json!({"type":"error", "id":"attach", "message":"fixture refused"}))
            .unwrap();
        redraw_until(&mut cx, |_| refused.incoming().is_closed());

        let relay = attach(&mut cx);
        relay
            .send(&json!({"type":"terminal_attached", "id":"attach", "terminal":"shell"}))
            .unwrap();
        output(&relay, replay);
        output(&relay, b"\x1b[6n");
        let next_shell_record = |cx: &mut VisualTestContext| loop {
            let record = next_record(cx, &relay);
            if record["type"] != "terminal_resize" {
                break record;
            }
        };
        let reply = next_shell_record(&mut cx);
        assert_eq!(reply["type"], "terminal_input");
        assert_eq!(reply["terminal"], "shell");
        assert_eq!(
            reply["data"],
            STANDARD.encode(b"\x1b[1;9R"),
            "replay was appended to the old screen"
        );
        draw(&mut cx);
        workspace.read_with(&cx, |ws, _| {
            assert_eq!(ws.focused_pane(), Some(pane));
            assert_eq!(ws.panes.len(), 2);
            assert_eq!(ws.spaces[0].tabs.len(), 2);
        });
        assert!(cx.debug_bounds("open-relay-terminal").is_some());
        assert!(cx.debug_bounds("detached-relay-terminal").is_none());

        cx.update(|_, cx| workspace.update(cx, |ws, cx| ws.set_sidebar_compact(true, cx)));
        draw(&mut cx);
        assert!(cx.debug_bounds("open-relay-terminal").is_none());
        assert!(
            cx.debug_bounds("sidebar-tab-0-0").is_some(),
            "relay tab lost from compact navigation"
        );

        cx.update(|_, cx| workspace.update(cx, |ws, cx| ws.set_sidebar_compact(false, cx)));
        draw(&mut cx);
        click(&mut cx, "close-relay-terminal");
        let close = next_shell_record(&mut cx);
        assert_eq!(close["type"], "terminal_close");
        assert_eq!(close["terminal"], "shell");
        workspace.read_with(&cx, |ws, _| assert!(ws.panes.contains_key(&pane)));
        let after_close = queue(&mut cx);
        relay
            .send(&json!({"type":"terminal_closed", "id":close["id"], "terminal":"shell"}))
            .unwrap();
        assert_eq!(
            next_record(&mut cx, &after_close),
            json!({"type":"terminal_list", "id":"list"})
        );
        after_close
            .send(&json!({"type":"terminals", "id":"list", "terminals":[]}))
            .unwrap();
        redraw_until(&mut cx, |cx| {
            after_close.incoming().is_closed()
                && workspace.read_with(cx, |ws, _| !ws.panes.contains_key(&pane))
        });
        assert!(cx.debug_bounds("open-relay-terminal").is_none());
        assert!(cx.debug_bounds("detached-relay-terminal").is_none());
    }

    #[gpui_kit::test]
    fn relay_terminal_lists_on_attachment_and_closes_without_attaching(cx: &mut TestAppContext) {
        use remote::TestTerminalConnections;
        use serde_json::json;

        cx.executor().allow_parking();
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-relay-inventory-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), scratch.0.clone()), 1280., 1.);
        let saved =
            SavedMachine::over_tailnet(&TailnetAddress::parse("tailscale://127.0.0.1").unwrap());
        let fingerprint = saved.fingerprint.clone();
        let hello = json!({"type":"hello", "version":1, "terminalSessions":true});
        let (follower, follower_peer) = relay_pair();
        cx.update(|window, cx| {
            remote::load(
                Some(scratch.0.join("settings.json")),
                Some(scratch.0.join("remote")),
                false,
                cx,
            );
            remote::serve_machine(saved, follower, &pi_rpc::remote::plain::hello(), vec![], cx);
            cx.set_global(TestTerminalConnections::default());
            workspace.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx));
            let _ = window.draw(cx);
        });

        let queue = |cx: &mut VisualTestContext| {
            let (desktop, relay) = relay_pair();
            cx.update(|_, cx| {
                cx.global_mut::<TestTerminalConnections>()
                    .0
                    .push_back((desktop, hello.clone()));
            });
            relay
        };
        let refresh = |cx: &mut VisualTestContext, shell: &str| {
            let relay = queue(cx);
            let (follower, follower_peer) = relay_pair();
            cx.update(|_, cx| remote::reconnect(&fingerprint, Some(follower), &hello, cx));
            assert_eq!(next_record(cx, &follower_peer), json!({"type":"list"}));
            assert_eq!(
                next_record(cx, &relay),
                json!({"type":"terminal_list", "id":"list"})
            );
            relay
                .send(&json!({"type":"terminals", "id":"list", "terminals":[
                    {"terminal":shell, "cwd":"/home/me"}
                ]}))
                .unwrap();
            redraw_until(cx, |cx| {
                cx.debug_bounds("detached-relay-terminal").is_some()
            });
            assert!(follower_peer.incoming().try_recv().is_err());
            follower_peer
        };
        let _first_follower = refresh(&mut cx, "first");
        let stale = queue(&mut cx);
        cx.update(|_, cx| remote::refresh_terminals(&fingerprint, cx));
        assert_eq!(next_record(&mut cx, &stale)["type"], "terminal_list");
        let _second_follower = refresh(&mut cx, "second");
        stale
            .send(&json!({"type":"terminals", "id":"list", "terminals":[
                {"terminal":"first", "cwd":"/home/me"}
            ]}))
            .unwrap();
        redraw_until(&mut cx, |_| stale.incoming().is_closed());
        assert!(follower_peer.incoming().try_recv().is_err());
        let panes = workspace.read_with(&cx, |ws, _| {
            assert!(ws.selected_machine.is_none());
            ws.panes.len()
        });
        assert!(cx.debug_bounds("machine-no-sessions").is_none());
        let close = |cx: &mut VisualTestContext| {
            let relay = queue(cx);
            let at = cx.debug_bounds("close-relay-terminal").unwrap().center();
            cx.simulate_click(at, gpui_kit::Modifiers::none());
            let request = next_record(cx, &relay);
            assert_eq!(request["type"], "terminal_close");
            assert_eq!(request["terminal"], "second");
            (relay, request["id"].clone())
        };

        // A same-request acknowledgment for a different shell must not hide this row.
        let (relay, id) = close(&mut cx);
        let list = queue(&mut cx);
        relay
            .send(&json!({"type":"terminal_closed", "id":id, "terminal":"other"}))
            .unwrap();
        assert_eq!(next_record(&mut cx, &list)["type"], "terminal_list");
        assert!(cx.debug_bounds("detached-relay-terminal").is_some());

        let (relay, id) = close(&mut cx);
        let after_close = queue(&mut cx);
        relay
            .send(&json!({"type":"terminal_closed", "id":"unrelated", "terminal":"second"}))
            .unwrap();
        relay
            .send(&json!({"type":"terminal_closed", "id":id, "terminal":"second"}))
            .unwrap();
        assert_eq!(next_record(&mut cx, &after_close)["type"], "terminal_list");
        after_close
            .send(&json!({"type":"terminals", "id":"list", "terminals":[]}))
            .unwrap();
        redraw_until(&mut cx, |_| after_close.incoming().is_closed());
        // The earlier refresh of the same connection must not resurrect the shell.
        list.send(&json!({"type":"terminals", "id":"list", "terminals":[
            {"terminal":"second", "cwd":"/home/me"}
        ]}))
        .unwrap();
        redraw_until(&mut cx, |cx| {
            list.incoming().is_closed() && cx.debug_bounds("machine-no-sessions").is_some()
        });
        assert!(cx.debug_bounds("detached-relay-terminal").is_none());
        assert!(cx.debug_bounds("browse-relay-terminals").is_none());
        assert!(cx.debug_bounds("relay-terminals-empty").is_none());
        workspace.read_with(&cx, |ws, _| assert_eq!(ws.panes.len(), panes));
    }

    #[gpui_kit::test]
    fn relay_terminal_explicit_pane_close_waits_for_matching_ack(cx: &mut TestAppContext) {
        use serde_json::json;

        cx.executor().allow_parking();
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-relay-pane-close-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), scratch.0.clone()), 1280., 1.);
        let (desktop, relay) = relay_pair();
        let (follower, _peer) = relay_pair();
        let saved =
            SavedMachine::over_tailnet(&TailnetAddress::parse("tailscale://127.0.0.1").unwrap());
        let machine = saved.fingerprint.clone();
        let pane = cx.update(|window, cx| {
            remote::load(
                Some(scratch.0.join("settings.json")),
                Some(scratch.0.join("remote")),
                false,
                cx,
            );
            remote::serve_machine(
                saved,
                follower,
                &json!({"type":"hello", "version":1, "terminalSessions":true}),
                vec![],
                cx,
            );
            workspace.update(cx, |ws, cx| {
                ws.set_tab_layout(TabLayout::Vertical, cx);
                ws.show_relay_terminal(
                    machine,
                    "Relay shell".into(),
                    remote::RelayTerminal::for_test(desktop, "shell"),
                    window,
                    cx,
                );
                let pane = ws.focused_pane().unwrap();
                ws.close_pane(pane, window, cx);
                assert!(
                    ws.panes.contains_key(&pane),
                    "close detached without an ack"
                );
                pane
            })
        });
        let request = next_record(&mut cx, &relay);
        assert_eq!(request["type"], "terminal_close");
        assert_eq!(request["terminal"], "shell");
        relay
            .send(&json!({"type":"terminal_closed", "id":request["id"], "terminal":"other"}))
            .unwrap();
        relay
            .send(&json!({"type":"error", "id":request["id"], "message":"fixture refused"}))
            .unwrap();
        // Retry through the same view until the refusal clears the pending close.
        let inbox = relay.incoming();
        let mut retry = None;
        redraw_until(&mut cx, |cx| {
            if let Ok(record) = inbox.try_recv()
                && record["type"] != "terminal_resize"
            {
                retry = Some(record);
                return true;
            }
            workspace.read_with(cx, |ws, _| {
                assert!(ws.panes.contains_key(&pane), "refusal removed the pane");
            });
            let at = cx.debug_bounds("close-relay-terminal").unwrap().center();
            cx.simulate_click(at, gpui_kit::Modifiers::none());
            false
        });
        let retry = retry.unwrap();
        assert_ne!(retry["id"], request["id"]);
        assert_eq!(retry["type"], "terminal_close");
        relay
            .send(&json!({"type":"terminal_closed", "id":retry["id"], "terminal":"shell"}))
            .unwrap();
        redraw_until(&mut cx, |cx| {
            workspace.read_with(cx, |ws, _| !ws.panes.contains_key(&pane))
        });
    }

    fn relay_pair() -> (Connection, Connection) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let desktop = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (relay, _) = listener.accept().unwrap();
        (
            Connection::plain(Stream::Tcp(desktop), "relay".into()).unwrap(),
            Connection::plain(Stream::Tcp(relay), "desktop".into()).unwrap(),
        )
    }

    fn next_record(cx: &mut VisualTestContext, relay: &Connection) -> serde_json::Value {
        let deadline = Instant::now() + Duration::from_secs(5);
        let incoming = relay.incoming();
        loop {
            cx.run_until_parked();
            if let Ok(record) = incoming.try_recv() {
                return record;
            }
            assert!(Instant::now() < deadline, "relay did not receive request");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn redraw_until(
        cx: &mut VisualTestContext,
        mut ready: impl FnMut(&mut VisualTestContext) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            if ready(cx) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "expected sidebar state did not render"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn exercise_launcher(cx: &mut TestAppContext, saved: SavedMachine, enabled: bool) {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-relay-launcher-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), scratch.0.clone()), 1280., 1.);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let ours = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (theirs, _) = listener.accept().unwrap();
        let connection = Connection::plain(Stream::Tcp(ours), "relay".into()).unwrap();
        let relay = Connection::plain(Stream::Tcp(theirs), "desktop".into()).unwrap();
        let received = relay.incoming();
        let mut hello = pi_rpc::remote::plain::hello();
        if enabled {
            hello["terminalSessions"] = true.into();
        }
        cx.update(|window, cx| {
            remote::load(
                Some(scratch.0.join("settings.json")),
                Some(scratch.0.join("remote")),
                false,
                cx,
            );
            remote::serve_machine(saved, connection, &hello, Vec::new(), cx);
            workspace.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx));
            let _ = window.draw(cx);
        });
        let click = |cx: &mut gpui_kit::VisualTestContext, selector| {
            let at = cx.debug_bounds(selector).expect(selector).center();
            cx.simulate_click(at, gpui_kit::Modifiers::none());
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        let picker = |cx: &mut gpui_kit::VisualTestContext| {
            workspace.read_with(cx, |ws, _| {
                matches!(ws.overlay, Some((Overlay::Explorer(_), _)))
            })
        };
        let notices = |cx: &mut gpui_kit::VisualTestContext| {
            cx.update(|window, cx| window.notifications(cx).len())
        };
        let before = notices(&mut cx);
        click(&mut cx, "machine-launcher");
        assert!(!picker(&mut cx), "opening + should not choose Agent yet");
        click(&mut cx, "Terminal");
        assert!(!picker(&mut cx), "Terminal should not open a picker");
        if enabled {
            let deadline = Instant::now() + Duration::from_secs(5);
            while notices(&mut cx) == before {
                assert!(Instant::now() < deadline, "Terminal did not try to connect");
                std::thread::sleep(Duration::from_millis(5));
                cx.run_until_parked();
            }
            assert_eq!(notices(&mut cx), before + 1, "fresh connection refusal");
            assert!(
                !picker(&mut cx),
                "Terminal refusal should not open a picker"
            );
        } else {
            assert_eq!(
                notices(&mut cx),
                before,
                "disabled Terminal tried to launch"
            );
        }
        assert!(
            received.try_recv().is_err(),
            "Terminal used the Agent follower"
        );
        if cx.debug_bounds("Agent").is_none() {
            click(&mut cx, "machine-launcher");
        }
        click(&mut cx, "Agent");
        assert!(
            picker(&mut cx),
            "Agent should open the existing remote picker"
        );
        let browse = smol::block_on(smol::future::or(
            async { received.recv().await.ok() },
            async {
                smol::Timer::after(Duration::from_secs(5)).await;
                None
            },
        ))
        .expect("picker should browse the remote folder");
        assert_eq!(browse["type"], "browse");
        assert_eq!(browse["path"], "~");
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::path::PathBuf;

    use gpui_kit::TestAppContext;
    use pi_rpc::remote::relay::SessionInfo;

    // Not a glob: GPUI exports a `test` attribute that would shadow `#[test]`.
    use super::super::super::render::tests::drawn_workspace;
    use super::super::super::{Space, Tab, TabState};
    use super::{Placement, SavedMachine, SessionRef, remote};
    use crate::features::workspaces::{SavedPane, SavedTab};
    use crate::shared::pane::{PaneKind, PaneTree};
    use gentle_core::remote_machines::SshAddress;

    use super::Scratch;

    fn listed(id: &str, cwd: &std::path::Path) -> SessionInfo {
        SessionInfo {
            cwd: Some(cwd.to_string_lossy().into_owned()),
            ..SessionInfo::named(id, id)
        }
    }

    /// A tab not built yet whose agent runs in this machine's server as
    /// `served`, in `root`.
    fn served_tab(id: usize, served: &str, root: &std::path::Path) -> Tab {
        Tab {
            id,
            pinned: false,
            state: TabState::Unbuilt(SavedTab {
                layout: PaneTree::Leaf(SavedPane {
                    kind: PaneKind::Agent,
                    cwd: root.to_path_buf(),
                    path: None,
                    session: None,
                    title: Some(served.into()),
                    served: Some(served.into()),
                }),
                pinned: false,
                focused: 0,
                stamps: Default::default(),
            }),
        }
    }

    /// A machine's connection whose other end records each message sent.
    fn recorded() -> (
        pi_rpc::remote::Connection,
        std::sync::mpsc::Receiver<serde_json::Value>,
    ) {
        use std::io::BufRead as _;

        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let connection =
            pi_rpc::remote::Connection::plain(pi_rpc::remote::Stream::Unix(ours), "here".into())
                .unwrap();
        let (sent, received) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(theirs).lines() {
                let Ok(line) = line else { break };
                if let Ok(message) = serde_json::from_str::<serde_json::Value>(&line) {
                    let _ = sent.send(message);
                }
            }
        });
        (connection, received)
    }

    /// The next `close` or `detach` sent, whichever comes first: how a tab
    /// lets go of its session. Sends go out on the connection's own thread:
    /// the wait is long enough for a loaded machine, and ends as one comes.
    fn let_go(received: &std::sync::mpsc::Receiver<serde_json::Value>) -> serde_json::Value {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while let Some(left) = deadline.checked_duration_since(std::time::Instant::now()) {
            match received.recv_timeout(left) {
                Ok(message) if matches!(message["type"].as_str(), Some("close" | "detach")) => {
                    return message;
                }
                Ok(_) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        panic!("the tab sent neither close nor detach");
    }

    /// A `close` of a session no tab follows: whatever was sent before it
    /// on `machine`'s connection came first.
    fn mark(machine: &str, cx: &mut gpui_kit::VisualTestContext) -> serde_json::Value {
        cx.update(|_, cx| remote::close_session(machine, "mark", None, cx))
            .unwrap();
        serde_json::json!({"type": "close", "session": "mark"})
    }

    /// Closing a tab ends its agent in this machine's server, which keeps it
    /// running hidden for a while: no detached row, and reopening the tab
    /// follows the same session. "Leave running in background" only
    /// detaches: that session lists as detached.
    #[gpui_kit::test]
    fn closing_a_served_tab_ends_it_undoably_and_leaving_it_running_detaches_it(
        cx: &mut TestAppContext,
    ) {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-undo-close-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let root = scratch.0.join("app");
        std::fs::create_dir_all(&root).unwrap();
        let mut space = Space::new("app".into(), root.clone());
        space.tabs.push(served_tab(1, "closed", &root));
        space.tabs.push(served_tab(2, "kept", &root));
        // The tabs keep their session views without starting an agent.
        cx.update(|cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ))
        });
        let (workspace, mut cx) = drawn_workspace(cx, space, 1280., 1.);
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        cx.update(|_, cx| remote::load(Some(store), Some(dir), false, cx));
        let (connection, received) = recorded();
        let sessions = vec![listed("closed", &root), listed("kept", &root)];
        cx.update(|_, cx| remote::serve_this_machine(connection, sessions, cx));
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.ensure_tab_built(0, 0, window, cx);
                ws.ensure_tab_built(0, 1, window, cx);
                // Both run in the server: both offer to be left running.
                let tabs = &ws.spaces[0].tabs;
                assert!(tabs.iter().all(|tab| ws.tab_runs_on_server(tab, cx)));
            })
        });
        let detached = |cx: &mut gpui_kit::VisualTestContext| {
            workspace.update(cx, |ws, cx| {
                ws.detached_sessions(cx)
                    .into_iter()
                    .map(|d| (d.at.session, d.placement))
                    .collect::<Vec<_>>()
            })
        };
        // ×: the agent ends with an undo window, and lists nowhere.
        cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.close_tab(0, window, cx)));
        assert_eq!(
            let_go(&received),
            serde_json::json!({"type": "close", "session": "closed", "undo": 300})
        );
        assert_eq!(detached(&mut cx), []);

        // ⇧⌘T: the tab comes back on the same session.
        let reopened = cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.reopen_closed(window, cx);
                let pane = ws.focused_pane().unwrap();
                let session = ws.panes[&pane].session.clone().unwrap();
                session.read(cx).served().map(str::to_string)
            })
        });
        assert_eq!(reopened.as_deref(), Some("closed"));

        // Left running: nothing ends, and it lists detached in its workspace.
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let id = ws.spaces[0]
                    .tabs
                    .iter()
                    .find(|tab| {
                        tab.leaves().into_iter().any(|pane| {
                            ws.pane_agent(pane, cx)
                                .is_some_and(|agent| agent.read(cx).served() == Some("kept"))
                        })
                    })
                    .unwrap()
                    .id;
                ws.leave_tab_running(0, id, window, cx);
            })
        });
        let mark = mark(gentle_core::remote_machines::THIS_MACHINE, &mut cx);
        assert_eq!(let_go(&received), mark);
        assert_eq!(
            detached(&mut cx),
            [("kept".to_string(), Placement::Workspace(0))]
        );
    }

    /// Another machine's server keeps a closed tab's session the same way:
    /// it ends with an undo window, and reopening follows it again.
    #[gpui_kit::test]
    fn closing_another_servers_tab_ends_it_undoably_and_reopening_follows_it(
        cx: &mut TestAppContext,
    ) {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-undo-remote-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let root = scratch.0.join("app");
        std::fs::create_dir_all(&root).unwrap();
        cx.update(|cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ))
        });
        let (workspace, mut cx) = drawn_workspace(cx, Space::new("app".into(), root), 1280., 1.);
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        cx.update(|_, cx| remote::load(Some(store), Some(dir), false, cx));
        let saved = SavedMachine::over_ssh(&SshAddress::parse("ssh://me@box").unwrap());
        let at = SessionRef {
            machine: saved.fingerprint.clone(),
            machine_name: saved.name.clone(),
            session: "far".into(),
            title: "far".into(),
        };
        let (connection, received) = recorded();
        let sessions = vec![SessionInfo::named("far", "far")];
        let hello = serde_json::json!({"type": "hello", "version": 1, "closeUndo": true});
        cx.update(|_, cx| remote::serve_machine(saved, connection, &hello, sessions, cx));
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.on_open_remote_session(&remote::OpenSession(at.clone()), window, cx);
                let index = ws.spaces[0].active;
                ws.close_tab(index, window, cx);
            })
        });
        assert_eq!(
            let_go(&received),
            serde_json::json!({"type": "close", "session": "far", "undo": 300})
        );
        let reopened = cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.reopen_closed(window, cx);
                let pane = ws.focused_pane().unwrap();
                let session = ws.panes[&pane].session.clone().unwrap();
                session.read(cx).remote_session().cloned()
            })
        });
        assert_eq!(reopened, Some(at));
    }

    /// A server from before the undo window stops an agent on any `close`:
    /// closing its tab only detaches, as it did then, and the session stays.
    #[gpui_kit::test]
    fn closing_a_tab_of_a_server_without_undo_only_detaches(cx: &mut TestAppContext) {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-no-undo-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let root = scratch.0.join("app");
        std::fs::create_dir_all(&root).unwrap();
        // No inert backend: the tab follows the session (`attach`), as a
        // remote tab starts no agent here.
        let (workspace, mut cx) = drawn_workspace(cx, Space::new("app".into(), root), 1280., 1.);
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        cx.update(|_, cx| remote::load(Some(store), Some(dir), false, cx));
        let saved = SavedMachine::over_ssh(&SshAddress::parse("ssh://me@old").unwrap());
        let fingerprint = saved.fingerprint.clone();
        let at = SessionRef {
            machine: saved.fingerprint.clone(),
            machine_name: saved.name.clone(),
            session: "far".into(),
            title: "far".into(),
        };
        let (connection, received) = recorded();
        let sessions = vec![SessionInfo::named("far", "far")];
        // Its hello says nothing about closing with undo.
        let hello = pi_rpc::remote::plain::hello();
        cx.update(|_, cx| remote::serve_machine(saved, connection, &hello, sessions, cx));
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.on_open_remote_session(&remote::OpenSession(at), window, cx);
                let index = ws.spaces[0].active;
                ws.close_tab(index, window, cx);
            })
        });
        assert_eq!(
            let_go(&received),
            serde_json::json!({"type": "detach", "session": "far"})
        );
        let listed = cx.update(|_, cx| {
            remote::get(cx)
                .unwrap()
                .machines()
                .iter()
                .find(|machine| machine.saved.fingerprint == fingerprint)
                .map(|machine| machine.sessions.len())
        });
        assert_eq!(listed, Some(1));
    }

    /// Another machine's server, which closes with undo, and its session
    /// `far` in a workspace rooted in `root`, with nothing to start here.
    fn far_session(
        cx: &mut TestAppContext,
        scratch: &Scratch,
    ) -> (
        gpui::Entity<super::super::super::Workspace>,
        gpui_kit::VisualTestContext,
        SessionRef,
        std::sync::mpsc::Receiver<serde_json::Value>,
    ) {
        let root = scratch.0.join("app");
        std::fs::create_dir_all(&root).unwrap();
        // No inert backend: the tab follows the session (`attach`), as a
        // remote tab starts no agent here.
        let (workspace, mut cx) = drawn_workspace(cx, Space::new("app".into(), root), 1280., 1.);
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        cx.update(|_, cx| remote::load(Some(store), Some(dir), false, cx));
        let saved = SavedMachine::over_ssh(&SshAddress::parse("ssh://me@box").unwrap());
        let at = SessionRef {
            machine: saved.fingerprint.clone(),
            machine_name: saved.name.clone(),
            session: "far".into(),
            title: "far".into(),
        };
        let (connection, received) = recorded();
        let sessions = vec![SessionInfo::named("far", "far")];
        let hello = serde_json::json!({"type": "hello", "version": 1, "closeUndo": true});
        cx.update(|_, cx| remote::serve_machine(saved, connection, &hello, sessions, cx));
        (workspace, cx, at, received)
    }

    /// Removing a workspace leaves the agents its servers run running,
    /// detached, as "Leave running in background" does: a built tab's and
    /// one not built yet. Nothing is closed.
    #[gpui_kit::test]
    fn removing_a_workspace_detaches_its_served_agents(cx: &mut TestAppContext) {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-remove-space-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let (workspace, mut cx, at, from_far) = far_session(cx, &scratch);
        let other = scratch.0.join("other");
        std::fs::create_dir_all(&other).unwrap();
        let (here, from_here) = recorded();
        let idle = vec![listed("idle", &other)];
        cx.update(|_, cx| remote::serve_this_machine(here, idle, cx));
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let index = ws.push_space(Some("other".into()), other.clone());
                ws.switch_workspace(index, window, cx);
                ws.on_open_remote_session(&remote::OpenSession(at), window, cx);
                ws.spaces[index].tabs.push(served_tab(99, "idle", &other));
                ws.delete_workspace(index, window, cx);
            })
        });
        assert_eq!(
            let_go(&from_far),
            serde_json::json!({"type": "detach", "session": "far"})
        );
        let mark = mark(gentle_core::remote_machines::THIS_MACHINE, &mut cx);
        assert_eq!(let_go(&from_here), mark);
    }

    /// Moving a served tab to another workspace, and quitting (the window's
    /// close quits too), never close its agent: the tab keeps following it,
    /// and quitting only lets go of it, which runs on.
    #[gpui_kit::test]
    fn moving_or_quitting_never_closes_a_served_tab(cx: &mut TestAppContext) {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-quit-served-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let (workspace, mut cx, at, received) = far_session(cx, &scratch);
        let other = scratch.0.join("other");
        std::fs::create_dir_all(&other).unwrap();
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let index = ws.push_space(Some("other".into()), other.clone());
                ws.on_open_remote_session(&remote::OpenSession(at.clone()), window, cx);
                let pane = ws.focused_pane().unwrap();
                let agent = ws.pane_agent(pane, cx).unwrap();
                let id = ws.spaces[0].tabs[ws.spaces[0].active].id;
                ws.move_tab_to_workspace(id, index, window, cx);
                // The same agent, still following the session.
                let moved = ws.spaces[index].tabs[0].leaves();
                assert_eq!(ws.pane_agent(moved[0], cx), Some(agent.clone()));
                assert_eq!(agent.read(cx).remote_session(), Some(&at));
            })
        });
        drop(workspace);
        cx.quit();
        assert_eq!(
            let_go(&received),
            serde_json::json!({"type": "detach", "session": "far"})
        );
    }

    #[gpui_kit::test]
    fn this_machine_s_sessions_list_once_under_workspaces_and_machines_hides(
        cx: &mut TestAppContext,
    ) {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-detached-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let root = scratch.0.join("app");
        std::fs::create_dir_all(&root).unwrap();
        // A tab not built yet follows `held`.
        let mut space = Space::new("app".into(), root.clone());
        space.tabs.push(Tab {
            id: 1,
            pinned: false,
            state: TabState::Unbuilt(SavedTab {
                layout: PaneTree::Leaf(SavedPane {
                    kind: PaneKind::Agent,
                    cwd: root.clone(),
                    path: None,
                    session: None,
                    title: Some("held".into()),
                    served: Some("held".into()),
                }),
                pinned: false,
                focused: 0,
                stamps: Default::default(),
            }),
        });
        let (workspace, mut cx) = drawn_workspace(cx, space, 1280., 1.);
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        cx.update(|_, cx| remote::load(Some(store), Some(dir), false, cx));
        let (ours, _theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let connection =
            pi_rpc::remote::Connection::plain(pi_rpc::remote::Stream::Unix(ours), "here".into())
                .unwrap();
        let sessions = vec![
            listed("held", &root),
            listed("loose", &root.join("src")),
            listed("stray", &scratch.0.join("elsewhere")),
        ];
        cx.update(|_, cx| remote::serve_this_machine(connection, sessions, cx));

        workspace.update(&mut cx, |ws, cx| {
            // Only this machine: no Machines section.
            assert!(ws.machines_section(cx).is_none());
            let detached: Vec<_> = ws
                .detached_sessions(cx)
                .into_iter()
                .map(|d| (d.at.session, d.placement))
                .collect();
            assert_eq!(
                detached,
                [
                    ("loose".to_string(), Placement::Workspace(0)),
                    ("stray".to_string(), Placement::Elsewhere),
                ]
            );
            // Each session once among the tabs and the detached ones.
            let mut titles: Vec<_> = ws
                .palette_tabs(cx)
                .into_iter()
                .map(|tab| (tab.title, tab.detached.is_some()))
                .collect();
            titles.sort();
            assert_eq!(
                titles,
                [
                    ("held".to_string(), false),
                    ("loose".to_string(), true),
                    ("stray".to_string(), true),
                ]
            );
        });
    }
}
