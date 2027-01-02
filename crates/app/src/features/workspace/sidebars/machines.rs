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

use super::super::workspace_order::PaintedFolders;
use super::machine_spaces::MachineList;
use super::parts::{INDENT, ROW};
use super::*;
use crate::features::remote::{
    self, MachineState, SavedMachine, SessionRef, StartTerminal, TerminalInfo,
};
use crate::features::terminal::{INITIAL_GRID, TerminalView};
use crate::features::workspaces::MachineItem;
use gentle_core::remote_machines::{self as machines, Placement, SessionStatus, Tone};
use std::collections::HashSet;

/// Whether this computer's folders compare without case: its own file
/// system doesn't tell `Repo` from `repo` apart. Another machine's folders
/// compare as its own system says (`Machine::ignore_case`).
const IGNORE_CASE: bool = cfg!(any(windows, target_os = "macos"));

/// One of this machine's sessions no tab holds, as the sidebar lists it.
pub(in crate::features::workspace) struct Detached {
    pub at: SessionRef,
    pub status: Option<SessionStatus>,
    /// Where its agent runs, as its server says.
    pub cwd: Option<String>,
    /// Under which workspace it lists; never [`Placement::Tab`].
    pub placement: Placement,
}

/// One of another machine's sessions, as its section lists it.
#[derive(Clone)]
pub(super) struct ListedSession {
    pub id: String,
    pub title: String,
    pub status: Option<SessionStatus>,
    /// The folder it runs in, on its own machine: what groups it. While
    /// the rows are frozen, the one it froze in.
    pub cwd: Option<String>,
    /// It came while the rows are frozen, neither started nor dragged by
    /// the user: it draws below them all.
    pub late: bool,
}

impl ListedSession {
    /// The session `info` as its machine lists it now, whatever the rows
    /// frozen under the pointer show: what an action goes by.
    pub(super) fn running(info: &pi_rpc::remote::relay::SessionInfo) -> Self {
        Self {
            id: info.id.clone(),
            title: info.title.clone(),
            status: None,
            cwd: info.cwd.clone(),
            late: false,
        }
    }

    /// It, as a row opens it: that machine's, by its id and title.
    pub(super) fn at(&self, machine: &SavedMachine) -> SessionRef {
        SessionRef {
            machine: machine.fingerprint.clone(),
            machine_name: machine.name.clone(),
            session: self.id.clone(),
            title: self.title.clone(),
        }
    }

    /// Where it lists, of the `placement` its folder or a drag gives it:
    /// one that came while the rows are frozen would move those below, so
    /// it waits at the end of the machine's own list.
    pub(super) fn listed_under(&self, placement: Placement) -> Placement {
        if self.late {
            Placement::Elsewhere
        } else {
            placement
        }
    }
}

/// A machine's header and all it lists, whatever the search.
type Listed = (
    SavedMachine,
    MachineState,
    usize,
    MachineList,
    bool,
    bool,
    Option<String>,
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
            state
                .other_machines()
                .any(|machine| machine.saved.fingerprint == owner)
        })
    }

    /// Retain the open launchers ([`Self::machine_launchers_open`])
    /// against `drawn`, the launchers the sidebar drew this frame. A
    /// launcher whose trigger stopped drawing — its machine
    /// disconnected, its row left the list — can no longer announce its
    /// own close: the popover's state lives with its trigger, and a
    /// state collected while open just drops, without a word. Without
    /// this, the set would hold [`Workspace::popups_open`] true — and
    /// with it the sidebar's freeze — forever after.
    pub(in super::super) fn retain_machine_launchers(&mut self, drawn: &[String]) -> bool {
        let before = self.machine_launchers_open.len();
        self.machine_launchers_open
            .retain(|open| drawn.iter().any(|drew| drew == open));
        self.machine_launchers_open.len() != before
    }

    /// A paint-only canvas that retains the open launchers against
    /// `drawn` — the launchers the sidebar draws this frame — every
    /// frame it draws ([`Self::retain_machine_launchers`]). Paint, not
    /// build: the sidebar renders under `&self`, so the set can only be
    /// touched from a deferred update there — and the panel's own
    /// settle pass, drawn after the sidebar, then sees the release the
    /// same frame. Absolute and empty: it takes no part in the layout it
    /// watches — and it must not be a direct child of a scrolling
    /// element either, where even an absolute child counts into the
    /// content and would scroll the list by its own padding. A prune that
    /// removes an entry cannot
    /// repaint the frame it pruned in (the frame was built with the
    /// launcher open), so it announces itself before the next one: the
    /// browser registration follows the set it changed
    /// ([`Self::machine_launchers_open`]), and the notify redraws the
    /// tooltips the open launcher had held off.
    pub(super) fn machine_launchers_prune(
        &self,
        drawn: Vec<String>,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let workspace = cx.entity().downgrade();
        canvas(
            |_, _, _| {},
            move |_, _, window, cx| {
                let pruned = workspace
                    .update(cx, |this, _| this.retain_machine_launchers(&drawn))
                    .unwrap_or(false);
                if !pruned {
                    return;
                }
                let workspace = workspace.clone();
                window.defer(cx, move |window, cx| {
                    let still_open = workspace
                        .update(cx, |this, _| !this.machine_launchers_open.is_empty())
                        .unwrap_or(false);
                    crate::features::browser::popover_open(
                        "machine-launcher",
                        still_open,
                        window,
                        cx,
                    );
                    let _ = workspace.update(cx, |_, cx| cx.notify());
                });
            },
        )
        .absolute()
        .inset_0()
    }

    /// `machine`'s sessions at the places `order` gives in its list, as the
    /// sidebar lists them now: while its rows are frozen, each in the folder
    /// it froze in, and those that came since late. Only for drawing them
    /// ([`ListedSession::running`]).
    pub(super) fn listed_sessions(
        &self,
        machine: &remote::Machine,
        order: impl IntoIterator<Item = usize>,
    ) -> Vec<ListedSession> {
        let frozen = self.machine_order_views.get(&machine.saved.fingerprint);
        order
            .into_iter()
            .map(|at| &machine.sessions[at])
            .map(|info| ListedSession {
                id: info.id.clone(),
                title: info.title.clone(),
                status: machine.status(info),
                cwd: frozen
                    .and_then(|view| view.folder_of(&info.id))
                    .unwrap_or(&info.cwd)
                    .clone(),
                late: frozen.is_some_and(|view| view.is_late(&info.id)),
            })
            .collect()
    }

    /// The Machines section, while another machine is saved; while
    /// searching, only the machines and sessions that match.
    pub(super) fn machines_section(&mut self, cx: &mut Context<Self>) -> Option<Div> {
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
            .other_machines()
            .filter_map(|machine| {
                let named = found(&machine.saved.name);
                let ignore_case = machine.ignore_case();
                // The Workspace order setting orders a machine's sessions
                // too (Last activity: the one that last changed state
                // newest first, the idle ones after them). Its workspaces,
                // its folder groups and its flat rows all keep this order,
                // a folder where its first session draws. Computing the
                // order notes nothing yet: the paint is noted below, only
                // when the search leaves this frame a row of it to draw
                // ([`Self::note_machine_order_drawn`]).
                let order = self.machine_session_order(machine, cx);
                let fingerprint = machine.saved.fingerprint.as_str();
                let sessions = self.listed_sessions(machine, order);
                let open = open_terminals
                    .get(fingerprint)
                    .map_or(&[][..], Vec::as_slice);
                let detached: Vec<_> = machine
                    .terminals
                    .iter()
                    .flatten()
                    .filter(|info| {
                        !open.iter().any(|(_, terminal)| {
                            terminal.follows_terminal(fingerprint, &info.terminal)
                        })
                    })
                    .cloned()
                    .collect();
                let listing = MachineList {
                    sessions,
                    open: open
                        .iter()
                        .map(|(pane, _)| (*pane, self.pane_title(*pane)))
                        .collect(),
                    detached,
                };
                (named
                    || self.machine_spaces.named_on(fingerprint, found)
                    || !listing.clone().matching(found).is_empty()
                    || machine
                        .bots
                        .listed
                        .iter()
                        .flatten()
                        .any(|bot| found(&bot.spec.name)))
                .then(|| {
                    (
                        machine.saved.clone(),
                        machine.state.clone(),
                        listing.len(),
                        listing,
                        machine.supports_terminals(),
                        machine.inventory_known(),
                        machine
                            .terminals_error
                            .clone()
                            .filter(|_| machine.supports_terminals()),
                        ignore_case,
                    )
                })
            })
            .collect();
        // The launchers this frame draws: the listed machines that are
        // connected, the only rows that show a +. The open set is
        // retained against them at paint, each frame this section draws
        // ([`Self::machine_launchers_prune`]) — and only while a
        // launcher is open: nothing to retain means no per-frame walk
        // of the machines and no canvas at all, and an open launcher's
        // own announcement adds the canvas back the next frame.
        let prunes = !self.machine_launchers_open.is_empty();
        let drawn: Vec<String> = if prunes {
            machines
                .iter()
                .filter(|machine| {
                    machine.1 == MachineState::Connected
                        && self.machine_launchers_open.contains(&machine.0.fingerprint)
                })
                .map(|machine| machine.0.fingerprint.clone())
                .collect()
        } else {
            Vec::new()
        };
        if machines.is_empty() {
            return None;
        }
        let searching = !query.is_empty();
        let shown: Vec<String> = machines
            .iter()
            .map(|(saved, ..)| saved.fingerprint.clone())
            .collect();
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
                .child(
                    h_flex()
                        .flex_none()
                        // A search shows them all open.
                        .when(!searching, |d| {
                            d.child(self.fold_machines_action(shown, cx))
                        })
                        .child(self.add_machine_action(cx)),
                ),
        );
        section = section.when(prunes, |section| {
            section.child(self.machine_launchers_prune(drawn, cx))
        });
        for (
            ix,
            (
                saved,
                connection,
                total,
                listing,
                can_terminal,
                inventory_known,
                terminals_error,
                ignore_case,
            ),
        ) in machines.into_iter().enumerate()
        {
            let unfolded = searching || !self.machine_spaces.folded.contains(&saved.fingerprint);
            // Folded, its most urgent state stays visible on the row.
            let tone = if unfolded {
                None
            } else {
                let sessions = listing
                    .sessions
                    .iter()
                    .filter_map(|session| session.status.as_ref().map(|status| status.tone));
                machines::folder_tone(sessions.chain(Self::bots_tone(&saved.fingerprint, cx)))
            };
            section = section.child(self.machine_sidebar_row(
                ix,
                &saved,
                &connection,
                total,
                can_terminal,
                (unfolded, tone),
                cx,
            ));
            if !unfolded {
                // No session row of it draws, so no paint is noted: a
                // freeze seeds from the fresh order, as when a search
                // hides them all.
                self.hide_bots(&saved.fingerprint, cx);
                continue;
            }
            let mut guide = Self::indent_guide();
            // Its workspaces first, each with the sessions and shells inside it.
            let search = (query.as_str(), found(&saved.name));
            let ordered: Vec<String> = listing.sessions.iter().map(|s| s.id.clone()).collect();
            // Frozen rows already hold their folders, which the note takes.
            let frozen = self.machine_order_views.contains_key(&saved.fingerprint);
            let folder_in = |session: &ListedSession| (session.id.clone(), session.cwd.clone());
            let folders = if frozen {
                HashMap::new()
            } else {
                listing.sessions.iter().map(folder_in).collect()
            };
            let (
                spaces,
                left,
                MachineList {
                    sessions,
                    open,
                    detached,
                },
            ) = self.machine_space_rows(ix, &saved, &connection, listing, search, cx);
            // Only now is the paint noted, and only when the search left
            // some session in the machine's workspaces or its own list: a
            // machine without a matching one says nothing about what
            // painted. Those it hides count, in their place: clearing it
            // while the rows are frozen shows them there.
            if left || !sessions.is_empty() {
                // The late ones all list here: those the search left draw.
                let late = sessions.iter().filter(|session| session.late);
                let painted = PaintedFolders {
                    folders,
                    late: late.map(folder_in).collect(),
                };
                self.note_machine_order_drawn(&saved.fingerprint, ordered, painted, cx);
            }
            let has_spaces = !spaces.is_empty();
            guide = guide.children(spaces);
            if total == 0 && !has_spaces && inventory_known {
                guide = guide.child(
                    Self::quiet_row(
                        language::text(cx, "workspace.sidebar.no_sessions"),
                        INDENT - 14.,
                    )
                    .debug_selector(|| "machine-no-sessions".into()),
                );
            }
            // The sessions no workspace holds group by the folder each one
            // runs in on that machine, as this computer's group by
            // workspace; the ones
            // whose server didn't say where they run list flat, as they
            // always did.
            let (late, sessions): (Vec<_>, Vec<_>) =
                sessions.into_iter().partition(|session| session.late);
            let (mut folders, loose) = machines::group_by_folder(
                sessions
                    .into_iter()
                    .map(|session| (session.cwd.clone(), session))
                    .collect(),
                ignore_case,
            );
            // Frozen, the folders keep their painted order, whichever of
            // their sessions ended since.
            let frozen = self.frozen_machine_folders(&saved.fingerprint, ignore_case, cx);
            folders.sort_by_key(|group| {
                frozen
                    .iter()
                    .position(|key| *key == group.folder.key)
                    .unwrap_or(usize::MAX)
            });
            let painted = folders.len();
            let mut grouped: HashSet<String> = folders
                .iter()
                .map(|group| group.folder.key.clone())
                .collect();
            for (n, group) in folders.into_iter().enumerate() {
                guide =
                    guide.children(self.remote_folder_group((ix, n), &saved, group, searching, cx));
            }
            for (n, session) in loose.into_iter().enumerate() {
                let at = session.at(&saved);
                guide = guide.child(self.remote_session_row(
                    format!("{ix}-loose-{n}"),
                    at,
                    session.status,
                    None,
                    cx,
                ));
            }
            for (pane, title) in open {
                guide = guide.child(self.open_terminal_row(pane, title, cx));
            }
            for info in detached {
                guide = guide.child(self.detached_terminal_row(&saved.fingerprint, info, cx));
            }
            if let Some(why) = terminals_error {
                guide = guide.child(Self::terminals_error_row(&saved.fingerprint, &why, cx));
            }
            // Last, the sessions that came while the rows are frozen, as
            // they came: under their folder's name when no row has it yet,
            // else alone, so that none already drawn moves. Each joins its
            // workspace or folder once the pointer leaves.
            let folder_of = |session: &ListedSession| {
                let cwd = session.cwd.as_deref()?;
                machines::folder(cwd, ignore_case)
            };
            let (mut groups, mut alone) = (painted, 0);
            let mut late = late.into_iter().peekable();
            while let Some(session) = late.next() {
                if let Some(folder) = folder_of(&session)
                    && grouped.insert(folder.key.clone())
                {
                    let mut sessions = vec![session];
                    while let Some(next) = late.next_if(|next| {
                        folder_of(next).is_some_and(|other| other.key == folder.key)
                    }) {
                        sessions.push(next);
                    }
                    let group = machines::FolderGroup { folder, sessions };
                    guide = guide.children(self.remote_folder_group(
                        (ix, groups),
                        &saved,
                        group,
                        searching,
                        cx,
                    ));
                    groups += 1;
                } else {
                    let at = session.at(&saved);
                    guide = guide.child(self.remote_session_row(
                        format!("{ix}-late-{alone}"),
                        at,
                        session.status,
                        None,
                        cx,
                    ));
                    alone += 1;
                }
            }
            let bot_query = if found(&saved.name) { "" } else { &query };
            section =
                section.child(guide.children(self.bots_sidebar(&saved.fingerprint, bot_query, cx)));
        }
        Some(section)
    }

    /// Why the machine whose key is `machine` couldn't list its terminals, in
    /// one line; the whole reason in its tooltip.
    fn terminals_error_row(machine: &str, why: &str, cx: &App) -> impl IntoElement {
        let text: SharedString = language::text(cx, "workspace.machines.terminal_list_failed")
            .replace("{}", why)
            .into();
        let tip = text.clone();
        Self::quiet_row(text.to_string(), INDENT - 14.)
            .truncate()
            .id(SharedString::from(format!(
                "machine-terminals-error-{machine}"
            )))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .debug_selector(|| "machine-terminals-error".into())
    }

    /// A relay terminal open in pane `pane`, titled `title`: a click shows
    /// it, or attaches it again when its connection dropped.
    pub(super) fn open_terminal_row(
        &self,
        pane: PaneId,
        title: SharedString,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let dragged = self.relay_terminal(pane, cx).and_then(|(owner, terminal)| {
            let id = terminal.relay_terminal()?.1;
            Some((owner.to_owned(), MachineItem::Terminal(id.to_owned())))
        });
        Self::terminal_row(
            ("open-relay-terminal", pane).into(),
            title.clone(),
            self.focused_pane() == Some(pane),
            move |this, window, cx| this.close_pane(pane, window, cx),
            cx,
        )
        .debug_selector(|| "open-relay-terminal".into())
        .map(|d| match dragged {
            Some((owner, item)) => Self::drag_machine_item(d, owner, item, title),
            None => d,
        })
        .on_click(cx.listener(move |this, _, window, cx| {
            if let Some((owner, id)) = this.reattaches(pane, cx) {
                this.open_relay_terminal(&owner, StartTerminal::Attach(id), None, window, cx);
            } else {
                this.reveal_pane(pane, window, cx);
            }
        }))
        .test_support()
    }

    /// The machine and the id of the shell of pane `pane`, whose connection
    /// dropped, when it can be attached again: its machine is connected and
    /// still lists it.
    pub(in super::super) fn reattaches(&self, pane: PaneId, cx: &App) -> Option<(String, String)> {
        let (owner, terminal) = self.relay_terminal(pane, cx)?;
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
    }

    /// Choose the machine whose key is `fingerprint`; not one found to be
    /// this computer since the list it was chosen from opened.
    pub(in super::super) fn select_machine(&mut self, fingerprint: String, cx: &mut Context<Self>) {
        if !remote::is_this_computer(&fingerprint, cx) {
            self.selected_machine = Some(fingerprint);
            cx.notify();
        }
    }

    /// The shells left running on this computer by another of its addresses,
    /// which Machines doesn't list, that no tab shows or can attach again by
    /// its own address: each with the key of the entry that lists it and
    /// where it goes.
    pub(in crate::features::workspace) fn detached_shells(
        &self,
        cx: &App,
    ) -> Vec<(String, TerminalInfo, Placement)> {
        let shown: Vec<(&str, &str, bool)> = self
            .spaces
            .iter()
            .flat_map(|space| &space.tabs)
            .flat_map(Tab::leaves)
            .filter_map(|pane| {
                let (owner, terminal) = self.relay_terminal(pane, cx)?;
                let (_, id) = terminal.relay_terminal()?;
                let follows = terminal.follows_terminal(owner, id);
                (follows && remote::is_this_computer(owner, cx)).then(|| {
                    let reached = !terminal.can_reattach() || self.reattaches(pane, cx).is_some();
                    (owner, id, reached)
                })
            })
            .collect();
        let machines = remote::get(cx).into_iter().flat_map(|it| it.machines());
        let mut shells: Vec<(String, TerminalInfo, Placement)> = Vec::new();
        for machine in machines.filter(|machine| machine.is_this_computer()) {
            let by = machine.saved.fingerprint.as_str();
            for info in machine.terminals.iter().flatten() {
                let listed = shells.iter().any(|(_, it, _)| it.terminal == info.terminal);
                let shown = shown
                    .iter()
                    .any(|(owner, id, reached)| *id == info.terminal && (*reached || *owner == by));
                if listed || shown {
                    continue;
                }
                let space = self.workspace_holding(Some(&info.cwd));
                let placement = space.map_or(Placement::Elsewhere, Placement::Workspace);
                let owner = machine.saved.fingerprint.clone();
                shells.push((owner, info.clone(), placement));
            }
        }
        shells
    }

    /// This machine's sessions no tab holds, each with where it lists, in
    /// its server's order; while its own connection is cut, as another of
    /// its addresses lists them.
    pub(in crate::features::workspace) fn detached_sessions(&self, cx: &App) -> Vec<Detached> {
        let Some(here) = remote::this_computer(cx) else {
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
    /// tabs (a canvas's floating one too), also one following it by another
    /// of this computer's addresses, and the sessions tabs not built yet
    /// follow once shown. Not one whose address is cut while another of this
    /// computer's lists its sessions: that one opens it.
    fn served_here(&self, cx: &App) -> Vec<String> {
        let machines = remote::get(cx).map_or(&[][..], |state| state.machines());
        let lists = |machine: &remote::Machine| machine.state == MachineState::Connected;
        let listed = remote::this_computer(cx).is_some_and(lists);
        let reached = |address: &str| {
            let mut machines = machines.iter();
            let own = machines.find(|machine| machine.saved.fingerprint == address);
            !listed || own.is_none_or(lists)
        };
        let here = gentle_core::remote_machines::THIS_MACHINE;
        let built = self.panes.iter().filter_map(|(id, pane)| {
            let agent = pane
                .session
                .clone()
                .or_else(|| self.canvas_view(*id)?.read(cx).agent_session())?;
            let agent = agent.read(cx);
            let at = agent.remote_session();
            let at = at.filter(|at| remote::is_this_computer(&at.machine, cx));
            let served = agent.served().map(|session| (here, session));
            let at = at.map(|at| (at.machine.as_str(), at.session.as_str()));
            let (address, session) = served.or(at)?;
            reached(address).then(|| session.to_string())
        });
        let unbuilt = self
            .spaces
            .iter()
            .flat_map(|space| &space.tabs)
            .filter_map(|tab| tab.state.unbuilt())
            .flat_map(|saved| saved.layout.leaves())
            .filter_map(|pane| pane.served.clone())
            .filter(|_| reached(here));
        built.chain(unbuilt).collect()
    }

    /// The tone this machine's server gives its session `served`, by
    /// another connection to it while its own has no list
    /// ([`remote::this_computer`]), as the tabs read it: `None` when it
    /// lists no such session or says nothing about it.
    pub(in crate::features::workspace) fn tone_here(&self, served: &str, cx: &App) -> Option<Tone> {
        let here = remote::this_computer(cx)?;
        let info = here.sessions.iter().find(|info| info.id == served)?;
        here.tone(info)
    }

    /// This machine's detached sessions and shells no workspace holds: a
    /// group of their own after the workspaces; while searching, those that match.
    /// Opening one adds the workspace of its folder.
    pub(super) fn other_folders_group(
        &self,
        detached: &[Detached],
        shells: &[(String, TerminalInfo, Placement)],
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let query = self.tab_search.read(cx).value().trim().to_lowercase();
        let rows: Vec<&Detached> = detached
            .iter()
            .filter(|d| d.placement == Placement::Elsewhere)
            .filter(|d| query.is_empty() || d.at.title.to_lowercase().contains(&query))
            .collect();
        let shells: Vec<_> = shells
            .iter()
            .filter(|(_, _, placement)| *placement == Placement::Elsewhere)
            .filter(|(_, info, _)| query.is_empty() || info.cwd.to_lowercase().contains(&query))
            .collect();
        // Why there may be more: this computer has no section to say it in.
        let machines = remote::get(cx).into_iter().flat_map(|it| it.machines());
        let errors: Vec<(String, String)> = machines
            .filter(|machine| machine.is_this_computer() && machine.supports_terminals())
            .filter(|_| query.is_empty())
            .filter_map(|machine| {
                let why = machine.terminals_error.clone()?;
                Some((machine.saved.fingerprint.clone(), why))
            })
            .collect();
        if rows.is_empty() && shells.is_empty() && errors.is_empty() {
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
        let mut guide = Self::indent_guide();
        for d in rows {
            guide = guide.child(self.detached_row(d, cx));
        }
        for (machine, info, _) in shells {
            guide = guide.child(self.detached_terminal_row(machine, info.clone(), cx));
        }
        for (machine, why) in errors {
            guide = guide.child(Self::terminals_error_row(&machine, &why, cx));
        }
        Some(v_flex().gap_px().child(header).child(guide))
    }

    /// The indent guide a machine's sessions, and each of its folders'
    /// sessions, hang from.
    pub(super) fn indent_guide() -> Div {
        v_flex()
            .flex_none()
            .ml(rems(10. / 16.))
            .pl(rems(4. / 16.))
            .border_l_1()
            .border_color(ui::border().opacity(0.6))
            .gap_px()
    }

    /// Folder `n` of machine `saved` (row `ix`): its row and, unless it is
    /// folded, its sessions; a search shows them folded or not.
    fn remote_folder_group(
        &self,
        (ix, n): (usize, usize),
        saved: &SavedMachine,
        group: machines::FolderGroup<ListedSession>,
        searching: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let key = format!("{}\u{1}{}", saved.fingerprint, group.folder.key);
        let open = searching || !self.remote_closed.contains(&key);
        let count = group.sessions.len();
        let tone = machines::folder_tone(
            group
                .sessions
                .iter()
                .filter_map(|session| session.status.as_ref().map(|status| status.tone)),
        );
        let row = self.remote_folder_row(key, &group.folder, count, open, tone, cx);
        let mut drawn = vec![row.into_any_element()];
        if open {
            let mut nested = Self::indent_guide();
            for (m, session) in group.sessions.into_iter().enumerate() {
                let at = session.at(saved);
                nested = nested.child(self.remote_session_row(
                    format!("{ix}-{n}-{m}"),
                    at,
                    session.status,
                    None,
                    cx,
                ));
            }
            drawn.push(nested.into_any_element());
        }
        drawn
    }

    /// A folder of another machine as a row: a chevron that opens or closes
    /// its sessions, its name, and how many it holds. The row a workspace of
    /// this computer gets, without what only this computer's has (its badge,
    /// its menu, the tabs to drop on it). Its tooltip says where the folder
    /// is, which tells two of the same name apart.
    fn remote_folder_row(
        &self,
        key: String,
        folder: &machines::Folder,
        sessions: usize,
        open: bool,
        tone: Option<Tone>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let tip: SharedString = folder.path.clone().into();
        let toggle = key.clone();
        // Folded, its sessions' most urgent state stays visible on the row.
        let tone = tone.filter(|_| !open);
        let indicator = super::tone_status(tone, cx.reduce_motion());
        h_flex()
            .id(SharedString::from(format!("sidebar-remote-folder-{key}")))
            .role(Role::Button)
            .aria_label(folder.name.clone())
            .aria_description(super::folder_description(&folder.path, tone, cx))
            .aria_expanded(open)
            .flex_none()
            .w_full()
            .h(rems(ROW / 16.))
            .pl(rems(4. / 16.))
            .pr_2()
            .gap_1p5()
            .rounded_md()
            .cursor_pointer()
            .hover(|d| d.bg(ui::surface_hover()))
            .when(!self.popups_open(), |d| {
                d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                // A search shows it open whatever its fold, kept for after.
                if this.searching(cx) {
                    return;
                }
                if !this.remote_closed.remove(&toggle) {
                    this.remote_closed.insert(toggle.clone());
                }
                cx.notify();
            }))
            .child(
                Icon::new(if open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .xsmall()
                .text_color(ui::faint()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(rems(ui::SIDEBAR_TEXT_SIZE / 16.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(ui::muted())
                    .child(folder.name.clone()),
            )
            .when_some(indicator, |d, indicator| d.child(indicator))
            .child(
                div()
                    .flex_none()
                    .font_family(ui::mono())
                    .text_size(ui::code_rems(ui::SIDEBAR_METADATA_SIZE))
                    .text_color(ui::faint())
                    .child(sessions.to_string()),
            )
    }

    /// One of this machine's detached sessions as a row.
    pub(super) fn detached_row(&self, d: &Detached, cx: &mut Context<Self>) -> impl IntoElement {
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
            let found = (here && view.served() == Some(session))
                || view
                    .remote_session()
                    .is_some_and(|at| at.machine == machine && at.session == session);
            found.then_some(*id)
        })
    }

    /// A machine as a 26 px row: a chevron that folds it, its icon, name,
    /// connection dot and session count, and while folded (not `open`) the
    /// most urgent state in it, `tone`. A click selects it (⌘O then browses its folders) or, selected,
    /// unselects it; a right click opens it in Remote access. A connected
    /// relay gets a launcher; a connected older machine still offers Agent.
    #[allow(clippy::too_many_arguments)]
    fn machine_sidebar_row(
        &self,
        ix: usize,
        saved: &SavedMachine,
        connection: &MachineState,
        sessions: usize,
        can_terminal: bool,
        (open, tone): (bool, Option<Tone>),
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let indicator = super::tone_status(tone, cx.reduce_motion());
        let state = tone.and_then(|tone| super::tone_text(tone, cx));
        let fold_label = language::text(cx, "workspace.machines.fold").replace("{}", &saved.name);
        let folding = saved.fingerprint.clone();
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
        let machine_name = saved.name.clone();
        h_flex()
            // Keyed by the machine, not its place in the list: the
            // popover's state lives under its trigger's whole element
            // path, so a machine whose row moves — another machine's
            // row leaving the list above it — keeps its open popover,
            // instead of silently dropping it while the set still counts
            // it open. Fingerprints are the saved machines' own and so
            // unique per row; a list that somehow repeated one would be
            // degenerate there already, its two rows sharing state like
            // everything else.
            .id(SharedString::from(format!("sidebar-machine-{fingerprint}")))
            .role(Role::Button)
            .aria_label(saved.name.clone())
            .when_some(state, |d, state| d.aria_description(state))
            .aria_toggled(selected.into())
            .debug_selector(|| format!("sidebar-machine-{ix}"))
            .flex_none()
            .w_full()
            .h(rems(ROW / 16.))
            .pl(rems(4. / 16.))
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
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.open_remote_access(window, cx)
                }),
            )
            .child(
                h_flex()
                    .id(("sidebar-machine-chevron", ix))
                    .role(Role::Button)
                    .aria_label(fold_label)
                    .aria_expanded(open)
                    .debug_selector(move || format!("sidebar-machine-chevron-{ix}"))
                    .flex_none()
                    .h(rems(ROW / 16.))
                    .px_1()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        // A search shows it open whatever its fold, kept for after.
                        if !this.searching(cx) {
                            this.fold_machines(std::slice::from_ref(&folding), open, cx);
                        }
                    }))
                    .child(
                        Icon::new(if open {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .xsmall()
                        .text_color(ui::faint()),
                    )
                    .test_support(),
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
            .children(indicator.map(|indicator| {
                indicator.debug_selector(move || format!("sidebar-machine-status-{ix}"))
            }))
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
            // Its sessions and shells dragged here list in its own list.
            .map(|d| Self::machine_item_drop(d, &saved.fingerprint, None, cx))
            .when(can_start, |d| {
                let fingerprint = saved.fingerprint.clone();
                let weak = cx.entity().downgrade();
                // The launcher's own popover: the menu closure moves
                // `weak`, so the open-change watcher takes its own clone.
                let launcher = weak.clone();
                // The watcher writes this machine's own entry, so it takes
                // its own clone of the machine it launches on.
                let launched = fingerprint.clone();
                d.child(
                    div()
                        .flex_none()
                        // No `.occlude()`: it would stop the panel from
                        // counting as hovered, ending the sidebar's freeze
                        // while the pointer is still inside it and re-sorting
                        // the rows under it. The stopped mouse-down (either
                        // button) keeps the click from the row below, as the
                        // tab rows' close buttons do: the row counts as
                        // hovered under the button, so a right press would
                        // otherwise open Remote access on the row's own
                        // right-click.
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                        .child(
                            // Keyed by the machine, not the row's place:
                            // the popover's state lives with its trigger,
                            // so a machine whose row leaves the list takes
                            // its open popover with it — nothing takes its
                            // key over — and a reshuffle never attaches one
                            // machine's open state to another's +.
                            ActionButton::new(format!("sidebar-machine-new-session-{fingerprint}"))
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::Plus).xsmall())
                                .debug_selector(move || format!("machine-launcher-{ix}"))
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
                                                        // In the account's home there.
                                                        this.open_relay_terminal(
                                                            &shell_machine,
                                                            StartTerminal::Open {
                                                                cwd: "~".into(),
                                                                rows,
                                                                cols,
                                                            },
                                                            None,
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
                                                            None,
                                                            window,
                                                            cx,
                                                        )
                                                    });
                                                },
                                            ),
                                        )
                                        .item(Self::add_machine_space_item(
                                            weak.clone(),
                                            fingerprint.clone(),
                                            machine_name.clone(),
                                            cx,
                                        ))
                                })
                                .on_open_change(move |open, window, cx| {
                                    // The popover occludes the panel just
                                    // as the sidebar's own popups do, so
                                    // the workspace counts it as one: a
                                    // leave its occlusion reports is held
                                    // pending while it is open, keeping the
                                    // freeze. Each launcher writes its own
                                    // machine's entry, never one shared
                                    // flag: opening B's + while A's popover
                                    // is open closes A's only after B's
                                    // announced itself open, so the closing
                                    // write must not land on the opening
                                    // one's. Its close needs no settling
                                    // of its own: with `popups_open()` false
                                    // again, the panel's own settle path
                                    // releases a leave it holds on the next
                                    // frame it draws, against where the
                                    // pointer really is — as the sidebar
                                    // menu's and the badge picker's close
                                    // do at once. A launcher whose trigger
                                    // stopped drawing never announces a
                                    // close; the set forgets its entry each
                                    // frame instead
                                    // ([`Self::retain_machine_launchers`]).
                                    let still_open = launcher
                                        .update(cx, |this, cx| {
                                            if *open {
                                                this.machine_launchers_open
                                                    .insert(launched.clone());
                                            } else {
                                                this.machine_launchers_open.remove(&launched);
                                            }
                                            let still_open =
                                                !this.machine_launchers_open.is_empty();
                                            cx.notify();
                                            still_open
                                        })
                                        .unwrap_or(false);
                                    // The browser registration follows the
                                    // set, never this one launcher's
                                    // announcement: a handover's closing
                                    // write must not step the panes back in
                                    // over the popover that just opened, and
                                    // a stale id left by a trigger that
                                    // stopped drawing would hold them aside
                                    // forever — the prune clears the set's
                                    // last entry and the registration with
                                    // it.
                                    crate::features::browser::popover_open(
                                        "machine-launcher",
                                        still_open,
                                        window,
                                        cx,
                                    );
                                }),
                        ),
                )
            })
            .test_support()
    }

    /// Folds every one of `machines`, or unfolds them when all are.
    fn fold_machines_action(
        &self,
        machines: Vec<String>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let fold = machines
            .iter()
            .any(|machine| !self.machine_spaces.folded.contains(machine));
        let (icon, key) = if fold {
            (IconName::ChevronsDownUp, "workspace.machines.fold_all")
        } else {
            (IconName::ChevronsUpDown, "workspace.machines.unfold_all")
        };
        let tip = language::text(cx, key);
        h_flex()
            // An id for each, or the tooltip open at the click keeps its text.
            .id(key)
            .role(Role::Button)
            .aria_label(tip.clone())
            .debug_selector(|| "sidebar-fold-machines".into())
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
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.fold_machines(&machines, fold, cx)
            }))
            .child(Icon::new(icon).xsmall().text_color(ui::muted()))
            .test_support()
    }

    fn add_machine_action(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tip = language::text(cx, "workspace.machines.add");
        h_flex()
            .id("sidebar-add-machine")
            .role(Role::Button)
            .aria_label(tip.clone())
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
            .test_support()
    }

    pub(super) fn detached_terminal_row(
        &self,
        machine: &str,
        info: TerminalInfo,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let fingerprint = machine.to_owned();
        let terminal = info.terminal.clone();
        let label: SharedString = format!("{} · {}", info.cwd, terminal).into();
        let id = SharedString::from(format!("detached-relay-terminal-{machine}-{terminal}"));
        let owner = fingerprint.clone();
        let dragged = (fingerprint.clone(), MachineItem::Terminal(terminal.clone()));
        Self::terminal_row(
            id.into(),
            label.clone(),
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
        .map(|d| Self::drag_machine_item(d, dragged.0, dragged.1, label))
        .on_click(cx.listener(move |this, _, window, cx| {
            this.open_relay_terminal(
                &fingerprint,
                StartTerminal::Attach(info.terminal.clone()),
                None,
                window,
                cx,
            );
        }))
        .test_support()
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
            .role(Role::Button)
            .aria_label(label.clone())
            .aria_toggled(shown.into())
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
                    .role(Role::Button)
                    .aria_label(close_tip.clone())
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
                    .child(Icon::new(IconName::X).xsmall())
                    .test_support(),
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
    pub(super) fn remote_session_row(
        &self,
        key: String,
        at: SessionRef,
        status: Option<SessionStatus>,
        folder: Option<&str>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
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
        // while it waits for you, a red one once it stopped failing, a green
        // one while its open tab finished a run unseen.
        let tone = status.as_ref().map(|status| status.tone);
        let finished = self.finished_unseen(pane);
        let indicator = super::session_status(tone, finished, cx.reduce_motion());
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
        // Another machine's session: dragged onto one of its workspaces.
        let dragged = folder
            .is_none()
            .then(|| (machine.clone(), MachineItem::Session(session.clone())));
        let selector = format!("sidebar-remote-session-{key}");
        h_flex()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .role(Role::Button)
            .aria_label(title.clone())
            .aria_toggled(shown.into())
            .flex_none()
            .w_full()
            .h(rems(ROW / 16.))
            // The padding a terminal's row has, so their icons line up.
            .px_2()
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
            .map(|d| match dragged {
                Some((machine, item)) => Self::drag_machine_item(d, machine, item, title.clone()),
                None => d,
            })
            .child(
                // An agent's session: the icon a local agent's tab shows.
                Icon::new(if folder.is_some() {
                    IconName::Unlink
                } else {
                    crate::shared::pane::PaneKind::Agent.icon()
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
                    .role(Role::Button)
                    .aria_label(close_tip.clone())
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
                    .child(Icon::new(IconName::X).xsmall())
                    .test_support(),
            )
            .test_support()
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
pub(super) mod launcher_tests {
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
                    None,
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
        // The focused shell wrote: its machine is asked where its shells are now.
        assert_eq!(
            next_record(&mut cx, &list),
            json!({"type":"terminal_list", "id":"list"})
        );
        list.send(&json!({"type":"terminals", "id":"list", "terminals":[
            {"terminal":"shell", "cwd":"/home/me"}
        ]}))
        .unwrap();
        let list = queue(&mut cx);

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

    /// A remote tab's new terminal, as a tab or beside it, opens on its
    /// machine in its session's folder when that machine's server has
    /// terminals (a paired machine too); one without them keeps the tab's
    /// reason and asks nothing of the machine.
    #[gpui_kit::test]
    fn a_remote_tabs_new_terminal_opens_on_its_machine_in_its_session_folder(
        cx: &mut TestAppContext,
    ) {
        use super::super::super::{NewTerminalPane, NewTerminalTab, PaneId};
        use pi_rpc::remote::relay::SessionInfo;
        use remote::{OpenSession, SessionRef, TestTerminalConnections};
        use serde_json::json;

        cx.executor().allow_parking();
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-relay-remote-tab-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), scratch.0.clone()), 1280., 1.);
        // Paired: reached neither over SSH nor over the tailnet.
        let paired = |name: &str| SavedMachine {
            name: name.into(),
            host: "127.0.0.1".into(),
            port: 1,
            fingerprint: format!("SHA256:{name}"),
        };
        let (studio, old) = (paired("studio"), paired("old"));
        let mut app = SessionInfo::named("s1", "app");
        app.cwd = Some("/home/me/app".into());
        let with = json!({"type":"hello", "version":1, "exec":true, "terminalSessions":true});
        let without = json!({"type":"hello", "version":1, "exec":true});
        let (follower, _follower_peer) = relay_pair();
        let (old_follower, _old_peer) = relay_pair();
        cx.update(|_, cx| {
            remote::load(
                Some(scratch.0.join("settings.json")),
                Some(scratch.0.join("remote")),
                false,
                cx,
            );
            remote::serve_machine(studio.clone(), follower, &with, vec![app.clone()], cx);
            remote::serve_machine(old.clone(), old_follower, &without, vec![app.clone()], cx);
            cx.set_global(TestTerminalConnections::default());
        });
        let open_tab = |saved: &SavedMachine, cx: &mut VisualTestContext| {
            let at = SessionRef {
                machine: saved.fingerprint.clone(),
                machine_name: saved.name.clone(),
                session: "s1".into(),
                title: "app".into(),
            };
            cx.update(|window, cx| {
                workspace.update(cx, |ws, cx| {
                    ws.on_open_remote_session(&OpenSession(at), window, cx);
                    ws.focused_pane().unwrap()
                })
            })
        };
        let queue = |cx: &mut VisualTestContext| {
            let (desktop, relay) = relay_pair();
            cx.update(|_, cx| {
                cx.global_mut::<TestTerminalConnections>()
                    .0
                    .push_back((desktop, with.clone()));
            });
            relay
        };
        let opened = |relay: &Connection, terminal: &str, cx: &mut VisualTestContext| {
            assert_eq!(
                next_record(cx, relay),
                json!({"type":"terminal_open", "id":"open", "cwd":"/home/me/app",
                    "rows":24, "cols":80})
            );
            relay
                .send(&json!({"type":"terminal_opened", "id":"open", "terminal":terminal}))
                .unwrap();
            let mut pane = None;
            redraw_until(cx, |cx| {
                pane = workspace.read_with(cx, |ws, cx| {
                    ws.relay_terminal_pane(&studio.fingerprint, terminal, cx)
                        .map(|(pane, _)| pane)
                });
                pane.is_some()
            });
            pane.unwrap()
        };
        let tab_of = |pane: PaneId, cx: &mut VisualTestContext| {
            workspace.read_with(cx, |ws, _| ws.pane_location(pane).unwrap())
        };

        let agent = open_tab(&studio, &mut cx);
        let relay = queue(&mut cx);
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.on_new_terminal_tab(&NewTerminalTab, window, cx)
            })
        });
        let tab = opened(&relay, "t1", &mut cx);
        assert_ne!(
            tab_of(tab, &mut cx),
            tab_of(agent, &mut cx),
            "a tab of its own"
        );

        cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.reveal_pane(agent, window, cx)));
        let relay = queue(&mut cx);
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.on_new_terminal_pane(&NewTerminalPane, window, cx)
            })
        });
        let beside = opened(&relay, "t2", &mut cx);
        assert_eq!(tab_of(beside, &mut cx), tab_of(agent, &mut cx), "beside it");

        // A machine whose server has no terminals: the tab's reason, and
        // nothing asked of it.
        open_tab(&old, &mut cx);
        let _unused = queue(&mut cx);
        let (panes, shown) = cx.update(|window, cx| {
            (
                workspace.read(cx).panes.len(),
                window.notifications(cx).len(),
            )
        });
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.on_new_terminal_tab(&NewTerminalTab, window, cx);
                ws.on_new_terminal_pane(&NewTerminalPane, window, cx);
            })
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert_eq!(workspace.read(cx).panes.len(), panes);
            assert_eq!(window.notifications(cx).len(), shown + 2);
            assert_eq!(cx.global::<TestTerminalConnections>().0.len(), 1);
        });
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
        let second_follower = refresh(&mut cx, "second");
        // Its sessions listed too: with its shells gone, it runs nothing.
        second_follower
            .send(&json!({"type":"sessions", "sessions":[]}))
            .unwrap();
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
                    None,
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

    /// A detached shell that can't be ended (machine gone, close refused) still closes its pane.
    #[gpui_kit::test]
    fn relay_terminal_detached_pane_closes_when_its_shell_cannot_end(cx: &mut TestAppContext) {
        use serde_json::json;
        cx.executor().allow_parking();
        let dir =
            Scratch(std::env::temp_dir().join(format!("relay-detached-{}", std::process::id())));
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), dir.0.clone()), 1280., 1.);
        let saved =
            SavedMachine::over_tailnet(&TailnetAddress::parse("tailscale://127.0.0.1").unwrap());
        let hello = json!({"type":"hello", "version":1, "terminalSessions":true});
        let ((follower, _peer), (closer, close_peer)) = (relay_pair(), relay_pair());
        cx.update(|_, cx| {
            remote::load(Some(dir.0.join("s")), Some(dir.0.join("r")), false, cx);
            remote::serve_machine(saved.clone(), follower, &hello, vec![], cx);
            cx.set_global(remote::TestTerminalConnections([(closer, hello)].into()));
        });
        for machine in ["gone".to_owned(), saved.fingerprint] {
            let (desktop, shell) = relay_pair();
            let (pane, view) = cx.update(|window, cx| {
                workspace.update(cx, |ws, cx| {
                    let terminal = remote::RelayTerminal::for_test(desktop, "shell");
                    let title = "Box".into();
                    ws.show_relay_terminal(machine.clone(), title, terminal, None, window, cx);
                    let pane = ws.focused_pane().unwrap();
                    (pane, ws.panes[&pane].terminal_view().unwrap())
                })
            });
            drop(shell);
            redraw_until(&mut cx, |cx| view.read_with(cx, |v, _| v.can_reattach()));
            let notices = cx.update(|window, cx| window.notifications(cx).len());
            cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.close_pane(pane, window, cx)));
            if machine != "gone" {
                let id = next_record(&mut cx, &close_peer)["id"].clone();
                close_peer
                    .send(&json!({"type":"error", "id":id, "message":"x"}))
                    .unwrap();
            }
            redraw_until(&mut cx, |cx| {
                workspace.read_with(cx, |ws, _| !ws.panes.contains_key(&pane))
            });
            assert_eq!(cx.update(|w, cx| w.notifications(cx).len()), notices + 1);
        }
    }

    /// A machine with terminals and its follower, plus `sessions` listed.
    fn studio_with_terminals(
        cx: &mut VisualTestContext,
        dir: &Scratch,
        sessions: Vec<pi_rpc::remote::relay::SessionInfo>,
    ) -> (SavedMachine, serde_json::Value, Connection) {
        let saved = SavedMachine {
            name: "studio".into(),
            host: "127.0.0.1".into(),
            port: 1,
            fingerprint: "SHA256:studio".into(),
        };
        let hello = serde_json::json!({"type":"hello", "version":1, "terminalSessions":true});
        let (follower, follower_peer) = relay_pair();
        cx.update(|_, cx| {
            remote::load(Some(dir.0.join("s")), Some(dir.0.join("r")), false, cx);
            remote::serve_machine(saved.clone(), follower, &hello, sessions, cx);
            cx.set_global(remote::TestTerminalConnections::default());
        });
        (saved, hello, follower_peer)
    }

    /// A terminal connection the next terminal request takes, and its relay end.
    fn queue_terminal(cx: &mut VisualTestContext, hello: &serde_json::Value) -> Connection {
        let (desktop, relay) = relay_pair();
        cx.update(|_, cx| {
            cx.global_mut::<remote::TestTerminalConnections>()
                .0
                .push_back((desktop, hello.clone()));
        });
        relay
    }

    /// A remote tab whose session lists no folder opens its new terminal in
    /// that machine's home (`~`), not a refusal.
    #[gpui_kit::test]
    fn a_remote_tab_without_a_listed_folder_opens_its_terminal_at_home(cx: &mut TestAppContext) {
        use super::super::super::NewTerminalTab;
        use pi_rpc::remote::relay::SessionInfo;
        use remote::{OpenSession, SessionRef};
        use serde_json::json;

        cx.executor().allow_parking();
        let dir = Scratch(std::env::temp_dir().join(format!(
            "gentle-relay-no-cwd-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), dir.0.clone()), 1280., 1.);
        let session = SessionInfo::named("s1", "app");
        let (studio, hello, _follower) = studio_with_terminals(&mut cx, &dir, vec![session]);
        let at = SessionRef {
            machine: studio.fingerprint.clone(),
            machine_name: studio.name.clone(),
            session: "s1".into(),
            title: "app".into(),
        };
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.on_open_remote_session(&OpenSession(at), window, cx)
            })
        });
        let relay = queue_terminal(&mut cx, &hello);
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.on_new_terminal_tab(&NewTerminalTab, window, cx)
            })
        });
        assert_eq!(
            next_record(&mut cx, &relay),
            json!({"type":"terminal_open", "id":"open", "cwd":"~", "rows":24, "cols":80})
        );
    }

    /// With a relay terminal focused (its own tab), a new terminal, as a
    /// tab or beside it, opens on that same machine in that terminal's
    /// folder there: never a shell on this computer.
    #[gpui_kit::test]
    fn a_relay_terminals_new_terminal_opens_on_its_machine_in_its_folder(cx: &mut TestAppContext) {
        use super::super::super::{NewTerminalPane, NewTerminalTab};
        use serde_json::json;

        cx.executor().allow_parking();
        let dir = Scratch(std::env::temp_dir().join(format!(
            "gentle-relay-from-relay-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), dir.0.clone()), 1280., 1.);
        let (studio, hello, _follower) = studio_with_terminals(&mut cx, &dir, vec![]);
        let (desktop, _shell) = relay_pair();
        let relay_pane = cx.update(|window, cx| {
            remote::set_terminal_list(
                &studio.fingerprint,
                vec![TerminalInfo {
                    terminal: "shell".into(),
                    cwd: "/srv/box".into(),
                }],
                cx,
            );
            workspace.update(cx, |ws, cx| {
                let terminal = remote::RelayTerminal::for_test(desktop, "shell");
                let (fingerprint, title) = (studio.fingerprint.clone(), "studio".into());
                ws.show_relay_terminal(fingerprint, title, terminal, None, window, cx);
                ws.focused_pane().unwrap()
            })
        });
        let expect_open = |cx: &mut VisualTestContext, relay: &Connection, terminal: &str| {
            assert_eq!(
                next_record(cx, relay),
                json!({"type":"terminal_open", "id":"open", "cwd":"/srv/box",
                    "rows":24, "cols":80})
            );
            relay
                .send(&json!({"type":"terminal_opened", "id":"open", "terminal":terminal}))
                .unwrap();
            let mut pane = None;
            redraw_until(cx, |cx| {
                pane = workspace.read_with(cx, |ws, cx| {
                    ws.relay_terminal_pane(&studio.fingerprint, terminal, cx)
                        .map(|(pane, _)| pane)
                });
                pane.is_some()
            });
            pane.unwrap()
        };
        let panes = workspace.read_with(&cx, |ws, _| ws.panes.len());
        let relay = queue_terminal(&mut cx, &hello);
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.on_new_terminal_tab(&NewTerminalTab, window, cx)
            })
        });
        workspace.read_with(&cx, |ws, _| {
            assert_eq!(ws.panes.len(), panes, "a shell opened on this computer")
        });
        let tab = expect_open(&mut cx, &relay, "t1");
        let tab_of = |pane, cx: &mut VisualTestContext| {
            workspace.read_with(cx, |ws, _| ws.pane_location(pane).unwrap())
        };
        assert_ne!(tab_of(tab, &mut cx), tab_of(relay_pane, &mut cx));

        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| ws.reveal_pane(relay_pane, window, cx))
        });
        let relay = queue_terminal(&mut cx, &hello);
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.on_new_terminal_pane(&NewTerminalPane, window, cx)
            })
        });
        let beside = expect_open(&mut cx, &relay, "t2");
        assert_eq!(tab_of(beside, &mut cx), tab_of(relay_pane, &mut cx));
    }

    /// A shell of another machine, focused, points the docked Memory at that
    /// machine's Engram for the shell's folder there (and Git and Files at
    /// that folder), as its agent's pane does; on a machine whose server
    /// doesn't read its Engram, Memory says why instead of reading this
    /// computer's.
    #[gpui_kit::test]
    fn a_relay_terminal_keeps_memory_on_its_machine(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let dir = Scratch(std::env::temp_dir().join(format!(
            "gentle-relay-memory-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), dir.0.clone()), 1280., 1.);
        let docked = |engram: bool, cx: &mut VisualTestContext| {
            let saved = SavedMachine {
                name: "studio".into(),
                host: "127.0.0.1".into(),
                port: 1,
                fingerprint: format!("SHA256:studio-{engram}"),
            };
            let hello = serde_json::json!({"type":"hello", "version":1,
                "terminalSessions":true, "exec":true, "engram":engram, "files":true});
            let (follower, _peer) = relay_pair();
            let (desktop, _shell) = relay_pair();
            cx.update(|window, cx| {
                remote::load(Some(dir.0.join("s")), Some(dir.0.join("r")), false, cx);
                remote::serve_machine(saved.clone(), follower, &hello, vec![], cx);
                cx.set_global(remote::TestTerminalConnections::default());
                remote::set_terminal_list(
                    &saved.fingerprint,
                    vec![TerminalInfo {
                        terminal: "shell".into(),
                        cwd: "/srv/box".into(),
                    }],
                    cx,
                );
                workspace.update(cx, |ws, cx| {
                    ws.ensure_sidebar_memory(window, cx);
                    let memory = ws.sidebar_memory.as_ref().unwrap().0.clone();
                    memory.update(cx, |memory, _| memory.without_engram());
                    let terminal = remote::RelayTerminal::for_test(desktop, "shell");
                    let fingerprint = saved.fingerprint.clone();
                    ws.show_relay_terminal(
                        fingerprint,
                        "studio".into(),
                        terminal,
                        None,
                        window,
                        cx,
                    );
                    ws.sync_docked(window, cx);
                });
            });
            cx.run_until_parked();
            cx.update(|_, cx| {
                let there = remote::terminal_folder(&saved.fingerprint, "shell", cx).unwrap();
                workspace.read_with(cx, |ws, cx| {
                    let memory = ws.sidebar_memory.as_ref().unwrap().0.read(cx);
                    let git = ws.focused_remote_git(cx);
                    (
                        there,
                        memory.folder().clone(),
                        memory.unavailable().map(str::to_string),
                        git,
                    )
                })
            })
        };

        let (there, folder, reason, git) = docked(true, &mut cx);
        assert_eq!(there.path(), std::path::Path::new("/srv/box"));
        assert!(there.is_remote());
        assert_eq!(folder, there, "Memory reads the shell's machine");
        assert_eq!(reason, None);
        assert_eq!(git, Some(Ok(there)), "Git runs in the shell's folder there");

        let (there, folder, reason, _) = docked(false, &mut cx);
        assert!(
            folder.is_remote(),
            "never this computer's Engram: {folder:?}"
        );
        assert_ne!(folder, there);
        assert!(reason.is_some_and(|reason| reason.contains("studio")));
    }

    /// A shell of another machine, focused, that `cd`s there: once it
    /// writes (a `cd` prints its prompt), that machine is asked for its
    /// shells' folders again and the docked Git and Memory follow the one
    /// it reports. Never while it writes nothing or a listing is unanswered,
    /// and at most once a second (the last ask kept for when the second is
    /// up).
    #[gpui_kit::test]
    fn a_relay_terminal_after_cd_moves_git_and_memory_there(cx: &mut TestAppContext) {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        use serde_json::json;

        cx.executor().allow_parking();
        let dir = Scratch(std::env::temp_dir().join(format!(
            "gentle-relay-cd-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), dir.0.clone()), 1280., 1.);
        let saved = SavedMachine {
            name: "studio".into(),
            host: "127.0.0.1".into(),
            port: 1,
            fingerprint: "SHA256:studio-cd".into(),
        };
        let hello = json!({"type":"hello", "version":1,
            "terminalSessions":true, "exec":true, "engram":true, "files":true});
        let (follower, _peer) = relay_pair();
        let (desktop, shell) = relay_pair();
        cx.update(|window, cx| {
            remote::load(Some(dir.0.join("s")), Some(dir.0.join("r")), false, cx);
            remote::serve_machine(saved.clone(), follower, &hello, vec![], cx);
            cx.set_global(remote::TestTerminalConnections::default());
            remote::set_terminal_list(
                &saved.fingerprint,
                vec![TerminalInfo {
                    terminal: "shell".into(),
                    cwd: "/srv/box".into(),
                }],
                cx,
            );
            workspace.update(cx, |ws, cx| {
                ws.ensure_sidebar_memory(window, cx);
                let memory = ws.sidebar_memory.as_ref().unwrap().0.clone();
                memory.update(cx, |memory, _| memory.without_engram());
                let terminal = remote::RelayTerminal::for_test(desktop, "shell");
                let fingerprint = saved.fingerprint.clone();
                ws.show_relay_terminal(fingerprint, "studio".into(), terminal, None, window, cx);
            });
        });
        let pane = workspace.read_with(&cx, |ws, _| ws.focused_pane().unwrap());
        let queued = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| cx.global::<remote::TestTerminalConnections>().0.len())
        };
        let draw = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        let relay = queue_terminal(&mut cx, &hello);
        draw(&mut cx);
        draw(&mut cx);
        assert_eq!(queued(&mut cx), 1, "asked while the shell wrote nothing");

        let write = |text: &str| {
            let data = STANDARD.encode(text);
            shell
                .send(&json!({"type":"terminal_output", "terminal":"shell", "data":data}))
                .unwrap();
        };
        write("cd app\r\n$ ");
        let incoming = relay.incoming();
        let mut asked = None;
        redraw_until(&mut cx, |_| {
            asked = incoming.try_recv().ok();
            asked.is_some()
        });
        assert_eq!(asked, Some(json!({"type":"terminal_list", "id":"list"})));
        // Written once its output is read: its title is set with it.
        let wrote = |title: &str, cx: &mut VisualTestContext| {
            write(&format!("x\x1b]0;{title}\x07"));
            redraw_until(cx, |cx| {
                workspace.read_with(cx, |ws, _| ws.pane_title(pane) == title)
            });
            for _ in 0..5 {
                draw(cx);
            }
        };

        // Unanswered, it is never asked again, past the second too.
        let second = queue_terminal(&mut cx, &hello);
        cx.executor().advance_clock(Duration::from_secs(2));
        wrote("busy", &mut cx);
        assert_eq!(
            queued(&mut cx),
            1,
            "asked again while a listing was unanswered"
        );
        relay
            .send(&json!({"type":"terminals", "id":"list",
                "terminals":[{"terminal":"shell", "cwd":"/srv/box/app"}]}))
            .unwrap();
        let at = |path: &str, cx: &mut VisualTestContext| {
            let path = std::path::Path::new(path).to_path_buf();
            cx.update(|window, cx| {
                workspace.update(cx, |ws, cx| {
                    ws.sync_docked(window, cx);
                    let git = ws.focused_remote_git(cx).and_then(Result::ok);
                    let memory = ws.sidebar_memory.as_ref().unwrap().0.read(cx);
                    git.is_some_and(|git| git.is_remote() && git.path() == path)
                        && memory.folder().is_remote()
                        && memory.folder().path() == path
                })
            })
        };
        redraw_until(&mut cx, |cx| at("/srv/box/app", cx));
        // Answered, what it wrote meanwhile is asked for.
        assert_eq!(
            next_record(&mut cx, &second),
            json!({"type":"terminal_list", "id":"list"})
        );
        second
            .send(&json!({"type":"terminals", "id":"list",
                "terminals":[{"terminal":"shell", "cwd":"/srv/box/lib"}]}))
            .unwrap();
        redraw_until(&mut cx, |cx| at("/srv/box/lib", cx));

        // Within the second, a new `cd` waits for it, then is asked for.
        let relay = queue_terminal(&mut cx, &hello);
        write("cd src\r\n$ ");
        wrote("src", &mut cx);
        assert_eq!(queued(&mut cx), 1, "asked again within the second");
        cx.executor().advance_clock(Duration::from_secs(1));
        assert_eq!(
            next_record(&mut cx, &relay),
            json!({"type":"terminal_list", "id":"list"})
        );
        relay
            .send(&json!({"type":"terminals", "id":"list",
                "terminals":[{"terminal":"shell", "cwd":"/srv/box/app/src"}]}))
            .unwrap();
        redraw_until(&mut cx, |cx| at("/srv/box/app/src", cx));
    }

    /// A focused shell of another machine that keeps writing in the same
    /// folder (`tail -f`, a build) has that machine asked less and less
    /// often: each listing that gives the same folders doubles the wait
    /// (1 s, 2 s, 4 s…, on the app's clock); one that gives another folder,
    /// or the shell gaining focus, brings it back to a second.
    #[gpui_kit::test]
    fn a_relay_shell_that_keeps_writing_is_asked_less_often(cx: &mut TestAppContext) {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        use serde_json::json;

        cx.executor().allow_parking();
        let dir = Scratch(std::env::temp_dir().join(format!(
            "gentle-relay-backoff-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), dir.0.clone()), 1280., 1.);
        let saved = SavedMachine {
            name: "studio".into(),
            host: "127.0.0.1".into(),
            port: 1,
            fingerprint: "SHA256:studio-backoff".into(),
        };
        let hello = json!({"type":"hello", "version":1, "terminalSessions":true, "exec":true});
        let (follower, _peer) = relay_pair();
        let (desktop, shell) = relay_pair();
        cx.update(|window, cx| {
            remote::load(Some(dir.0.join("s")), Some(dir.0.join("r")), false, cx);
            remote::serve_machine(saved.clone(), follower, &hello, vec![], cx);
            cx.set_global(remote::TestTerminalConnections::default());
            remote::set_terminal_list(
                &saved.fingerprint,
                vec![TerminalInfo {
                    terminal: "shell".into(),
                    cwd: "/srv/box".into(),
                }],
                cx,
            );
            workspace.update(cx, |ws, cx| {
                let terminal = remote::RelayTerminal::for_test(desktop, "shell");
                let fingerprint = saved.fingerprint.clone();
                ws.show_relay_terminal(fingerprint, "studio".into(), terminal, None, window, cx);
            });
        });
        let pane = workspace.read_with(&cx, |ws, _| ws.focused_pane().unwrap());
        let draw = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        let queued = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| cx.global::<remote::TestTerminalConnections>().0.len())
        };
        // Written once its output is read (its title is set with it).
        let wrote = |title: &str, cx: &mut VisualTestContext| {
            let data = STANDARD.encode(format!("x\x1b]0;{title}\x07"));
            shell
                .send(&json!({"type":"terminal_output", "terminal":"shell", "data":data}))
                .unwrap();
            redraw_until(cx, |cx| {
                workspace.read_with(cx, |ws, _| ws.pane_title(pane) == title)
            });
            draw(cx);
        };
        // The listing asked on `relay`, answered with the shell in `cwd`.
        let answer = |relay: &Connection, cwd: &str, cx: &mut VisualTestContext| {
            assert_eq!(
                next_record(cx, relay),
                json!({"type":"terminal_list", "id":"list"})
            );
            relay
                .send(&json!({"type":"terminals", "id":"list",
                    "terminals":[{"terminal":"shell", "cwd":cwd}]}))
                .unwrap();
            redraw_until(cx, |_| relay.incoming().is_closed());
            draw(cx);
        };
        // Written right after the last answer: nothing is asked until
        // `wait` seconds are up, then it is (0: at once).
        let asked_after = |wait: u64, title: &str, cx: &mut VisualTestContext| {
            let relay = queue_terminal(cx, &hello);
            wrote(title, cx);
            if wait > 0 {
                cx.executor().advance_clock(Duration::from_secs(wait - 1));
                draw(cx);
                assert_eq!(queued(cx), 1, "{title}: asked before {wait} s");
                cx.executor().advance_clock(Duration::from_secs(1));
            }
            relay
        };

        let relay = asked_after(0, "first", &mut cx);
        answer(&relay, "/srv/box", &mut cx);
        let relay = asked_after(2, "same once", &mut cx);
        answer(&relay, "/srv/box", &mut cx);
        let relay = asked_after(4, "same twice", &mut cx);
        answer(&relay, "/srv/box/app", &mut cx);
        let relay = asked_after(1, "moved", &mut cx);
        answer(&relay, "/srv/box/app", &mut cx);

        // Two seconds now, unless the shell gains focus: then one.
        let relay = queue_terminal(&mut cx, &hello);
        wrote("focused", &mut cx);
        cx.update(|window, _| window.activate_window());
        draw(&mut cx);
        draw(&mut cx);
        assert_eq!(queued(&mut cx), 1, "asked on focus without a wait");
        cx.executor().advance_clock(Duration::from_secs(1));
        answer(&relay, "/srv/box/app", &mut cx);
    }

    /// In a tab with panes of this computer and of other machines, the
    /// focused pane decides where a new terminal opens: with a terminal of
    /// this computer focused, here; with another machine's terminal
    /// focused, on that machine in its folder.
    #[gpui_kit::test]
    fn a_mixed_tabs_new_terminal_opens_where_its_focused_pane_is(cx: &mut TestAppContext) {
        use super::super::super::NewTerminalPane;
        use pi_rpc::remote::relay::SessionInfo;
        use remote::{OpenSession, SessionRef};
        use serde_json::json;

        cx.executor().allow_parking();
        let dir = Scratch(std::env::temp_dir().join(format!(
            "gentle-relay-mixed-tab-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&dir.0).unwrap();
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), dir.0.clone()), 1280., 1.);
        let mut app = SessionInfo::named("s1", "app");
        app.cwd = Some("/home/me/app".into());
        let (studio, hello, _follower) = studio_with_terminals(&mut cx, &dir, vec![app]);
        let other = SavedMachine {
            name: "box".into(),
            host: "127.0.0.1".into(),
            port: 1,
            fingerprint: "SHA256:box".into(),
        };
        let (box_follower, _box_peer) = relay_pair();
        let (desktop, _shell) = relay_pair();
        let (agent, local, relay_pane) = cx.update(|window, cx| {
            remote::serve_machine(other.clone(), box_follower, &hello, vec![], cx);
            remote::set_terminal_list(
                &other.fingerprint,
                vec![TerminalInfo {
                    terminal: "shell".into(),
                    cwd: "/srv/box".into(),
                }],
                cx,
            );
            workspace.update(cx, |ws, cx| {
                let at = SessionRef {
                    machine: studio.fingerprint.clone(),
                    machine_name: studio.name.clone(),
                    session: "s1".into(),
                    title: "app".into(),
                };
                ws.on_open_remote_session(&OpenSession(at), window, cx);
                let agent = ws.focused_pane().unwrap();
                ws.tile(Some((PaneKind::Terminal, dir.0.clone())), window, cx);
                let local = ws.focused_pane().unwrap();
                let terminal = remote::RelayTerminal::for_test(desktop, "shell");
                let (fingerprint, title) = (other.fingerprint.clone(), "box".into());
                ws.show_relay_terminal(fingerprint, title, terminal, Some(agent), window, cx);
                (agent, local, ws.focused_pane().unwrap())
            })
        });
        workspace.read_with(&cx, |ws, _| {
            let tab = ws.pane_location(agent).unwrap();
            assert_eq!(ws.pane_location(local).unwrap(), tab, "not one tab");
            assert_eq!(ws.pane_location(relay_pane).unwrap(), tab, "not one tab");
        });

        // This computer's terminal focused: a shell here, nothing asked of
        // any machine.
        let relay = queue_terminal(&mut cx, &hello);
        let panes = cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.reveal_pane(local, window, cx);
                assert_eq!(ws.tab_terminal_start(cx), None);
                let panes = ws.panes.len();
                ws.on_new_terminal_pane(&NewTerminalPane, window, cx);
                panes
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(workspace.read(cx).panes.len(), panes + 1, "no shell here");
            assert_eq!(cx.global::<remote::TestTerminalConnections>().0.len(), 1);
        });

        // The other machine's terminal focused: on that machine.
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.reveal_pane(relay_pane, window, cx);
                ws.on_new_terminal_pane(&NewTerminalPane, window, cx);
            })
        });
        assert_eq!(
            next_record(&mut cx, &relay),
            json!({"type":"terminal_open", "id":"open", "cwd":"/srv/box",
                "rows":24, "cols":80})
        );
    }

    /// History's Open terminal on another machine's repository opens a
    /// terminal on that machine in the repository's folder, as a remote
    /// tab's new terminal does; on a machine that can't open one, it says
    /// why in terms of terminals and asks nothing of it.
    #[gpui_kit::test]
    fn a_remote_repositorys_open_terminal_opens_on_its_machine(cx: &mut TestAppContext) {
        use serde_json::json;

        cx.executor().allow_parking();
        let dir = Scratch(std::env::temp_dir().join(format!(
            "gentle-relay-history-terminal-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), dir.0.clone()), 1280., 1.);
        let (studio, hello, _follower) = studio_with_terminals(&mut cx, &dir, vec![]);
        let old = SavedMachine {
            name: "old".into(),
            host: "127.0.0.1".into(),
            port: 1,
            fingerprint: "SHA256:old".into(),
        };
        let (old_follower, _old_peer) = relay_pair();
        cx.update(|_, cx| {
            let without = json!({"type":"hello", "version":1, "exec":true});
            remote::serve_machine(old.clone(), old_follower, &without, vec![], cx);
        });
        let open = |saved: &SavedMachine, cx: &mut VisualTestContext| {
            let action = remote::OpenTerminal {
                machine: saved.fingerprint.clone(),
                name: saved.name.clone(),
                cwd: "/home/me/repo".into(),
            };
            cx.update(|window, cx| {
                workspace.update(cx, |ws, cx| {
                    ws.on_open_machine_terminal(&action, window, cx)
                })
            });
        };

        let relay = queue_terminal(&mut cx, &hello);
        open(&studio, &mut cx);
        assert_eq!(
            next_record(&mut cx, &relay),
            json!({"type":"terminal_open", "id":"open", "cwd":"/home/me/repo",
                "rows":24, "cols":80})
        );
        relay
            .send(&json!({"type":"terminal_opened", "id":"open", "terminal":"t1"}))
            .unwrap();
        redraw_until(&mut cx, |cx| {
            workspace.read_with(cx, |ws, cx| {
                ws.relay_terminal_pane(&studio.fingerprint, "t1", cx)
                    .is_some()
            })
        });

        let _unused = queue_terminal(&mut cx, &hello);
        let (panes, shown) = cx.update(|window, cx| {
            (
                workspace.read(cx).panes.len(),
                window.notifications(cx).len(),
            )
        });
        open(&old, &mut cx);
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert_eq!(workspace.read(cx).panes.len(), panes);
            assert_eq!(window.notifications(cx).len(), shown + 1);
            assert_eq!(cx.global::<remote::TestTerminalConnections>().0.len(), 1);
        });
    }

    /// A remote tab whose machine can't open a terminal for it says why in
    /// terms of terminals (its server doesn't offer them, or it isn't
    /// connected), opens nothing here and asks nothing of the machine.
    #[gpui_kit::test]
    fn a_remote_tabs_terminal_refusal_says_why_in_terms_of_terminals(cx: &mut TestAppContext) {
        use super::super::super::{NewTerminalPane, NewTerminalTab};
        use crate::shared::language;
        use pi_rpc::remote::relay::SessionInfo;
        use remote::{OpenSession, SessionRef};
        use serde_json::json;

        cx.executor().allow_parking();
        let dir = Scratch(std::env::temp_dir().join(format!(
            "gentle-relay-refusal-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), dir.0.clone()), 1280., 1.);
        let mut app = SessionInfo::named("s1", "app");
        app.cwd = Some("/home/me/app".into());
        let (studio, hello, _follower) = studio_with_terminals(&mut cx, &dir, vec![app.clone()]);
        let old = SavedMachine {
            name: "old".into(),
            host: "127.0.0.1".into(),
            port: 1,
            fingerprint: "SHA256:old".into(),
        };
        let (old_follower, _old_peer) = relay_pair();
        cx.update(|_, cx| {
            let without = json!({"type":"hello", "version":1, "exec":true});
            remote::serve_machine(old.clone(), old_follower, &without, vec![app], cx);
        });
        let _unused = queue_terminal(&mut cx, &hello);
        let refused = |saved: &SavedMachine, key: &'static str, cx: &mut VisualTestContext| {
            let at = SessionRef {
                machine: saved.fingerprint.clone(),
                machine_name: saved.name.clone(),
                session: "s1".into(),
                title: "app".into(),
            };
            cx.update(|window, cx| {
                workspace.update(cx, |ws, cx| {
                    ws.on_open_remote_session(&OpenSession(at), window, cx)
                })
            });
            let (panes, shown) = cx.update(|window, cx| {
                (
                    workspace.read(cx).panes.len(),
                    window.notifications(cx).len(),
                )
            });
            cx.update(|window, cx| {
                let why = language::text(cx, key).replace("{}", &saved.name);
                workspace.update(cx, |ws, cx| {
                    let start = Some((saved.fingerprint.clone(), Err(why)));
                    assert_eq!(ws.tab_terminal_start(cx), start);
                    ws.on_new_terminal_tab(&NewTerminalTab, window, cx);
                    ws.on_new_terminal_pane(&NewTerminalPane, window, cx);
                })
            });
            cx.run_until_parked();
            cx.update(|window, cx| {
                assert_eq!(workspace.read(cx).panes.len(), panes);
                assert_eq!(window.notifications(cx).len(), shown + 2);
                assert_eq!(cx.global::<remote::TestTerminalConnections>().0.len(), 1);
            });
        };
        refused(&old, "remote.terminal_unoffered", &mut cx);
        cx.update(|_, cx| remote::reconnect(&studio.fingerprint, None, &hello, cx));
        refused(&studio, "remote.terminal_offline", &mut cx);
    }

    /// Closing a detached relay pane whose machine never answers the close
    /// ends in a warning and closes the pane, instead of "Ending terminal…"
    /// for good.
    #[gpui_kit::test]
    fn a_silent_relay_ends_closing_a_detached_pane_with_a_warning(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let dir = Scratch(std::env::temp_dir().join(format!(
            "gentle-relay-silent-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), dir.0.clone()), 1280., 1.);
        let (studio, hello, _follower) = studio_with_terminals(&mut cx, &dir, vec![]);
        let silent = queue_terminal(&mut cx, &hello);
        let (desktop, shell) = relay_pair();
        let (pane, view) = cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let terminal = remote::RelayTerminal::for_test(desktop, "shell");
                let (fingerprint, title) = (studio.fingerprint.clone(), "studio".into());
                ws.show_relay_terminal(fingerprint, title, terminal, None, window, cx);
                let pane = ws.focused_pane().unwrap();
                (pane, ws.panes[&pane].terminal_view().unwrap())
            })
        });
        drop(shell);
        redraw_until(&mut cx, |cx| view.read_with(cx, |v, _| v.can_reattach()));
        let notices = cx.update(|window, cx| window.notifications(cx).len());
        cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.close_pane(pane, window, cx)));
        assert_eq!(next_record(&mut cx, &silent)["type"], "terminal_close");
        // Past the request's 10 s, before the warning's own timeout.
        cx.executor().advance_clock(Duration::from_secs(11));
        redraw_until(&mut cx, |cx| {
            workspace.read_with(cx, |ws, _| !ws.panes.contains_key(&pane))
        });
        assert_eq!(cx.update(|w, cx| w.notifications(cx).len()), notices + 1);
    }

    /// A machine whose terminals can't be listed says so under it, once;
    /// a later listing that works clears it.
    #[gpui_kit::test]
    fn a_failed_terminal_listing_shows_under_its_machine(cx: &mut TestAppContext) {
        use serde_json::json;

        cx.executor().allow_parking();
        let dir = Scratch(std::env::temp_dir().join(format!(
            "gentle-relay-list-error-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), dir.0.clone()), 1280., 1.);
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx))
        });
        let (studio, hello, _follower) = studio_with_terminals(&mut cx, &dir, vec![]);
        let list = |answer: serde_json::Value, cx: &mut VisualTestContext| {
            let relay = queue_terminal(cx, &hello);
            cx.update(|_, cx| remote::refresh_terminals(&studio.fingerprint, cx));
            assert_eq!(
                next_record(cx, &relay),
                json!({"type":"terminal_list", "id":"list"})
            );
            relay.send(&answer).unwrap();
            redraw_until(cx, |_| relay.incoming().is_closed());
        };
        list(
            json!({"type":"error", "id":"list", "message":"no ptys"}),
            &mut cx,
        );
        redraw_until(&mut cx, |cx| {
            cx.debug_bounds("machine-terminals-error").is_some()
        });
        // The whole reason, not only its outermost line.
        let why = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let machine = remote::terminal_machine(&studio.fingerprint, "studio", cx);
                machine.unwrap().terminals_error.clone()
            })
        };
        list(
            json!({"type":"terminals", "id":"list", "terminals":[{"terminal":"t"}]}),
            &mut cx,
        );
        redraw_until(&mut cx, |cx| why(cx).as_deref() != Some("no ptys"));
        assert_eq!(
            why(&mut cx).as_deref(),
            Some("invalid terminal listing: missing field `cwd`")
        );
        // However long, it is one line.
        let row = cx.debug_bounds("machine-terminals-error").unwrap();
        assert_eq!(row.size.height, gpui_kit::px(26.));
        list(
            json!({"type":"terminals", "id":"list", "terminals":[]}),
            &mut cx,
        );
        redraw_until(&mut cx, |cx| {
            cx.debug_bounds("machine-terminals-error").is_none()
        });

        // Found to be this computer, it has no section to say it in.
        let _ends = is_this_computer(&studio, &hello, &mut cx);
        assert!(cx.debug_bounds("sidebar-machine-0").is_none());
        assert!(cx.debug_bounds("machine-terminals-error").is_none());
        list(
            json!({"type":"error", "id":"list", "message":"no ptys"}),
            &mut cx,
        );
        redraw_until(&mut cx, |cx| {
            cx.debug_bounds("machine-terminals-error").is_some()
        });
    }

    /// `machine` and this computer connect as one server, which lists the
    /// shell "shell" by that address: their servers' ends.
    fn is_this_computer(
        machine: &SavedMachine,
        hello: &serde_json::Value,
        cx: &mut VisualTestContext,
    ) -> [Connection; 2] {
        use serde_json::json;

        let mut hello = hello.clone();
        hello["instance"] = "run".into();
        cx.update(|_, cx| {
            if remote::this_computer(cx).is_none() {
                remote::set_this_machine(remote::MachineState::Connecting, cx);
            }
        });
        let shells = queue_terminal(cx, &hello);
        let here = gentle_core::remote_machines::THIS_MACHINE;
        let ends = [here, &machine.fingerprint].map(|machine| {
            let (desktop, server) = relay_pair();
            cx.update(|_, cx| remote::reconnect(machine, Some(desktop), &hello, cx));
            server
        });
        assert_eq!(
            next_record(cx, &shells),
            json!({"type":"terminal_list", "id":"list"})
        );
        shells
            .send(&json!({"type":"terminals", "id":"list", "terminals":[
                {"terminal":"shell", "cwd":"/srv/box"}
            ]}))
            .unwrap();
        redraw_until(cx, |cx| {
            cx.update(|_, cx| {
                let found = remote::terminal_machine(&machine.fingerprint, &machine.name, cx);
                let listed = found.ok().and_then(|machine| machine.terminals.as_ref());
                listed.is_some_and(|listed| !listed.is_empty())
            })
        });
        ends
    }

    /// A terminal of this computer by another of its addresses lists as a
    /// tab: once its connection drops, showing that tab attaches it again,
    /// as its row under Machines did, and doesn't bring back who left it.
    /// With its address cut, what another one lists shows (#1503).
    #[gpui_kit::test]
    fn a_dropped_terminal_of_this_computer_attaches_again_from_its_tab(cx: &mut TestAppContext) {
        use super::super::super::workspace_group;
        use gentle_core::workspace_groups::WorkspaceGroupBy;
        use serde_json::json;

        cx.executor().allow_parking();
        let dir = Scratch(std::env::temp_dir().join(format!(
            "gentle-own-shell-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&dir.0).unwrap();
        let mut space = Space::new("app".into(), dir.0.clone());
        space.sidebar_expanded = true;
        let (workspace, mut cx) = drawn_workspace(cx, space, 1280., 1.);
        let (studio, hello, _follower) = studio_with_terminals(&mut cx, &dir, vec![]);
        let _ends = is_this_computer(&studio, &hello, &mut cx);
        let (shell, peer) = relay_pair();
        let (pane, view) = cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.set_tab_layout(TabLayout::Vertical, cx);
                let relay = remote::RelayTerminal::for_test(shell, "shell");
                let (machine, title) = (studio.fingerprint.clone(), "Relay shell".into());
                ws.show_relay_terminal(machine, title, relay, None, window, cx);
                let pane = ws.focused_pane().unwrap();
                ws.open_tab(PaneKind::Terminal, dir.0.clone(), None, None, window, cx);
                (pane, ws.panes[&pane].terminal_view().unwrap().clone())
            })
        });
        let dropped = |cx: &mut VisualTestContext| {
            redraw_until(cx, |cx| {
                workspace.read_with(cx, |ws, cx| {
                    let view = ws.panes[&pane].terminal_view().unwrap();
                    view.read(cx).can_reattach()
                })
            });
        };
        let click = |cx: &mut VisualTestContext, selector: &'static str| {
            let at = cx.debug_bounds(selector).expect(selector).center();
            cx.simulate_click(at, gpui_kit::Modifiers::none());
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        let attach = |cx: &mut VisualTestContext| {
            assert!(cx.debug_bounds("detached-relay-terminal").is_none());
            let relay = queue_terminal(cx, &hello);
            click(cx, "sidebar-tab-0-0");
            assert_eq!(
                next_record(cx, &relay),
                json!({"type":"terminal_attach", "id":"attach", "terminal":"shell"})
            );
            relay
        };
        let attached = |relay: &Connection, cx: &mut VisualTestContext| {
            let was = workspace.read_with(cx, |ws, _| ws.panes[&pane].item.view.entity_id());
            relay
                .send(&json!({"type":"terminal_attached", "id":"attach", "terminal":"shell"}))
                .unwrap();
            redraw_until(cx, |cx| {
                workspace.read_with(cx, |ws, _| ws.panes[&pane].item.view.entity_id() != was)
            });
        };
        drop(peer);
        dropped(&mut cx);
        drop(view);
        let relay = attach(&mut cx);
        attached(&relay, &mut cx);
        workspace.read_with(&cx, |ws, _| {
            assert_eq!(ws.focused_pane(), Some(pane));
            assert_eq!(ws.panes.len(), 2);
        });
        cx.update(|window, cx| {
            let focus = workspace.read(cx).panes[&pane].item.focus.clone();
            assert!(focus.is_focused(window), "it has the keyboard");
        });

        // Left before it attached: it does, and the other tab stays.
        drop(relay);
        dropped(&mut cx);
        let relay = attach(&mut cx);
        click(&mut cx, "sidebar-tab-0-1");
        attached(&relay, &mut cx);
        workspace.read_with(&cx, |ws, _| assert_ne!(ws.focused_pane(), Some(pane)));

        // Its address cut, the tab can't bring it; another address can.
        drop(relay);
        dropped(&mut cx);
        cx.update(|_, cx| remote::reconnect(&studio.fingerprint, None, &hello, cx));
        let other = SavedMachine::over_ssh(&SshAddress::parse("ssh://me@other").unwrap());
        cx.update(|_, cx| {
            remote::serve_machine(other.clone(), relay_pair().0, &hello, Vec::new(), cx)
        });
        redraw_until(&mut cx, |cx| {
            cx.debug_bounds("detached-relay-terminal").is_none()
        });
        let _others = is_this_computer(&other, &hello, &mut cx);
        redraw_until(&mut cx, |cx| {
            cx.debug_bounds("detached-relay-terminal").is_some()
        });

        // Grouped by status, the workspace of its folder lists it too, and
        // a search finds it there.
        cx.update(|window, cx| {
            cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status));
            workspace.update(cx, |ws, cx| {
                ws.spaces[0].root = "/srv/box".into();
                cx.notify();
            });
            let _ = window.draw(cx);
        });
        assert!(cx.debug_bounds("detached-relay-terminal").is_some());
        cx.update(|window, cx| {
            let search = workspace.read(cx).tab_search.clone();
            search.update(cx, |search, cx| search.set_value("srv/box", window, cx));
            workspace.update(cx, |_, cx| cx.notify());
            let _ = window.draw(cx);
        });
        assert!(cx.debug_bounds("detached-relay-terminal").is_some());
    }

    /// A workspace's count in the Accordion leaves out, once each, the tabs
    /// that list under Machines: another machine's session and a relay
    /// terminal of a listed machine.
    #[gpui_kit::test]
    fn the_accordion_counts_only_the_tabs_it_lists(cx: &mut TestAppContext) {
        use pi_rpc::remote::relay::SessionInfo;
        use remote::{OpenSession, SessionRef};

        cx.executor().allow_parking();
        let dir = Scratch(std::env::temp_dir().join(format!(
            "gentle-accordion-count-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), dir.0.clone()), 1280., 1.);
        let session = SessionInfo::named("s1", "app");
        let (studio, _hello, _follower) = studio_with_terminals(&mut cx, &dir, vec![session]);
        let (desktop, _shell) = relay_pair();
        let count = |cx: &mut VisualTestContext| {
            workspace.read_with(cx, |ws, cx| ws.accordion_tab_count(0, cx))
        };
        let before = count(&mut cx);
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let root = ws.root();
                ws.open_tab(PaneKind::Terminal, root, None, None, window, cx);
                let terminal = remote::RelayTerminal::for_test(desktop, "shell");
                let (fingerprint, title) = (studio.fingerprint.clone(), "studio".into());
                ws.show_relay_terminal(fingerprint, title, terminal, None, window, cx);
                let at = SessionRef {
                    machine: studio.fingerprint.clone(),
                    machine_name: studio.name.clone(),
                    session: "s1".into(),
                    title: "app".into(),
                };
                ws.on_open_remote_session(&OpenSession(at), window, cx);
            })
        });
        assert_eq!(count(&mut cx), before + 1);
    }

    #[gpui_kit::test]
    fn a_tab_with_a_remote_session_listed_asleep_marks_it_asleep(cx: &mut TestAppContext) {
        use pi_rpc::remote::relay::{Activity, SessionInfo};
        use remote::{OpenSession, SessionRef};

        let (workspace, mut cx) = drawn_workspace(
            cx,
            Space::new("app".into(), std::env::temp_dir()),
            1280.,
            1.,
        );
        let studio = SavedMachine {
            name: "studio".into(),
            host: "127.0.0.1".into(),
            port: 1,
            fingerprint: "ssh://me@studio".into(),
        };
        let (desktop, _relay) = relay_pair();
        cx.update(|window, cx| {
            remote::load(None, None, false, cx);
            let mut session = SessionInfo::named("s1", "agent");
            session.activity = Some(Activity::Idle);
            session.hibernated = true;
            remote::serve_machine(
                studio.clone(),
                desktop,
                &serde_json::json!({}),
                vec![session],
                cx,
            );
            workspace.update(cx, |ws, cx| {
                ws.on_open_remote_session(
                    &OpenSession(SessionRef {
                        machine: studio.fingerprint,
                        machine_name: studio.name,
                        session: "s1".into(),
                        title: "agent".into(),
                    }),
                    window,
                    cx,
                );
                assert!(
                    ws.tab_asleep(ws.tab().unwrap(), cx),
                    "the remote session has no strip asleep mark"
                );

                // The remote pane lists under Machines when focused. In a split
                // with a local pane focused, the whole tab also lists under its workspace.
                let root = ws.root();
                ws.tile(Some((PaneKind::Terminal, root)), window, cx);
                let tab = ws.tab().unwrap();
                let entry = ws
                    .sidebar_tabs(ws.current, cx)
                    .into_iter()
                    .find(|row| row.id == tab.id)
                    .unwrap();
                assert!(
                    entry.asleep,
                    "the remote session has no sidebar asleep mark"
                );
                assert!(!entry.failed);
            });
        });
    }

    /// Issue #586 (review): a run of another machine's session finishes in
    /// its tab here, unseen (the window isn't active). Its row under
    /// Machines shows it over the session being asleep, not over a failure;
    /// the horizontal strip draws no sleep mark next to it.
    #[gpui_kit::test]
    fn an_open_remote_sessions_unseen_run_shows_on_its_row(cx: &mut TestAppContext) {
        use super::super::super::isolate_test_homes;
        use pi_rpc::Incoming;
        use pi_rpc::remote::relay::{Activity, SessionInfo};
        use remote::{OpenSession, SessionRef};
        use serde_json::json;

        if isolate_test_homes(
            "features::workspace::sidebars::machines::launcher_tests::an_open_remote_sessions_unseen_run_shows_on_its_row",
        ) {
            return;
        }
        cx.executor().allow_parking();
        cx.update(|cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ))
        });
        let dir = Scratch(std::env::temp_dir().join(format!(
            "gentle-remote-unseen-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), dir.0.clone()), 1280., 1.);
        let mut broken = SessionInfo::named("broken", "broken");
        broken.activity = Some(Activity::Error);
        let mut asleep = SessionInfo::named("asleep", "asleep");
        asleep.activity = Some(Activity::Idle);
        asleep.hibernated = true;
        let (studio, _hello, _follower) =
            studio_with_terminals(&mut cx, &dir, vec![broken, asleep]);
        let layout = |layout, cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                workspace.update(cx, |ws, cx| ws.set_tab_layout(layout, cx));
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        // Its tab opens and its agent finishes a run there.
        let finish = |session: &str, cx: &mut VisualTestContext| {
            let at = SessionRef {
                machine: studio.fingerprint.clone(),
                machine_name: studio.name.clone(),
                session: session.into(),
                title: session.into(),
            };
            cx.update(|window, cx| {
                let agent = workspace.update(cx, |ws, cx| {
                    ws.on_open_remote_session(&OpenSession(at), window, cx);
                    ws.active_session().unwrap()
                });
                agent.update(cx, |agent, cx| {
                    let run = ["agent_start", "agent_settled"]
                        .map(|kind| Incoming::Event(json!({ "type": kind })));
                    agent.handle_batch(run, window, cx)
                })
            });
            cx.run_until_parked();
        };

        finish("broken", &mut cx);
        layout(TabLayout::Vertical, &mut cx);
        assert!(cx.debug_bounds("agent-status-done").is_none(), "it failed");

        finish("asleep", &mut cx);
        layout(TabLayout::Vertical, &mut cx);
        assert!(cx.debug_bounds("agent-status-done").is_some(), "its row");

        // One mark at a time in the strip too: the sleep one comes back
        // once the run is seen.
        layout(TabLayout::Horizontal, &mut cx);
        assert!(cx.debug_bounds("tab-asleep").is_none(), "finished first");
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        layout(TabLayout::Horizontal, &mut cx);
        assert!(cx.debug_bounds("tab-asleep").is_some(), "then asleep");
    }

    /// Issue #586 (review): an agent that finished unseen fails while idle,
    /// which only its server's list tells, this machine's or another's: the
    /// open workspace switcher stops saying "finished" by itself, and says that
    /// it needs you, as its workspace's section does.
    #[cfg(unix)]
    #[gpui_kit::test]
    fn a_listed_failure_reaches_the_open_switcher(cx: &mut TestAppContext) {
        use super::super::super::{Category, Workspace, isolate_test_homes};
        use pi_rpc::Incoming;
        use pi_rpc::remote::relay::{self, Activity, SessionInfo};
        use remote::{OpenSession, SessionRef};
        use serde_json::json;

        if isolate_test_homes(
            "features::workspace::sidebars::machines::launcher_tests::a_listed_failure_reaches_the_open_switcher",
        ) {
            return;
        }
        cx.executor().allow_parking();
        cx.update(|cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ))
        });
        let dir = Scratch(std::env::temp_dir().join(format!(
            "gentle-switcher-failed-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&dir.0).unwrap();
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), dir.0.clone()), 1280., 1.);
        let _following =
            cx.update(|_, cx| workspace.update(cx, |_, cx| Workspace::follow_machines(cx)));
        let listed = |activity| SessionInfo {
            activity: Some(activity),
            ..SessionInfo::named("s", "agent")
        };
        let (studio, hello, _follower) =
            studio_with_terminals(&mut cx, &dir, vec![listed(Activity::Idle)]);
        let here = SavedMachine::this_machine();
        cx.update(|_, cx| {
            remote::serve_this_machine(relay_pair().0, vec![listed(Activity::Idle)], cx)
        });
        let mut wrong = Vec::new();
        for machine in [here, studio] {
            let (desktop, server) = relay_pair();
            let at = SessionRef {
                machine: machine.fingerprint.clone(),
                machine_name: machine.name.clone(),
                session: "s".into(),
                title: "agent".into(),
            };
            cx.update(|window, cx| {
                remote::reconnect(&machine.fingerprint, Some(desktop), &hello, cx);
                let agent = workspace.update(cx, |ws, cx| {
                    ws.on_open_remote_session(&OpenSession(at), window, cx);
                    ws.active_session().unwrap()
                });
                agent.update(cx, |agent, cx| {
                    let run = ["agent_start", "agent_settled"]
                        .map(|kind| Incoming::Event(json!({ "type": kind })));
                    agent.handle_batch(run, window, cx)
                });
                workspace.update(cx, |ws, cx| {
                    ws.open_palette(Category::Workspaces, window, cx)
                });
            });
            cx.run_until_parked();
            let activity = |cx: &mut VisualTestContext| {
                workspace.read_with(cx, |ws, cx| {
                    let now = ws.space_activity(0, &ws.detached_sessions(cx), cx);
                    (now.needs_you, now.done)
                })
            };
            // The badge the open switcher draws: its size tells its words.
            let badge = |cx: &mut VisualTestContext| {
                cx.debug_bounds("palette-activity-0")
                    .map(|bounds| bounds.size)
            };
            let finished = badge(&mut cx);
            assert!(finished.is_some(), "{}: finished", machine.name);
            assert_eq!(activity(&mut cx), (0, 1), "{}: finished", machine.name);

            server
                .send(&relay::sessions(&[listed(Activity::Error)]))
                .unwrap();
            redraw_until(&mut cx, |cx| {
                cx.update(|_, cx| remote::failed(&machine.fingerprint, "s", cx))
            });
            if badge(&mut cx) == finished {
                wrong.push(machine.name.clone());
            }
            let (needs_you, done) = activity(&mut cx);
            assert_eq!(done, 0, "{}: failed", machine.name);
            assert_eq!(needs_you, 1, "{}: a failed agent needs you", machine.name);
            assert!(
                badge(&mut cx).is_some(),
                "{}: the switcher says so",
                machine.name
            );
            cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.close_overlay(window, cx)));
            // Restarted: it asks for nothing while the next one is looked at.
            server
                .send(&relay::sessions(&[listed(Activity::Idle)]))
                .unwrap();
            redraw_until(&mut cx, |cx| {
                !cx.update(|_, cx| remote::failed(&machine.fingerprint, "s", cx))
            });
        }
        assert_eq!(
            wrong,
            Vec::<String>::new(),
            "still finished in the switcher"
        );
    }

    /// A session left running in the background, which no pane here holds,
    /// goes from working to waiting with the workspace switcher open: its
    /// workspace's badge says so, no row moves though the sections would now
    /// draw that workspace first, and the highlight stays. A write to Remote
    /// access that brings no list leaves the switcher alone: drawing makes
    /// them too, and answering each would redraw forever.
    #[cfg(unix)]
    #[gpui_kit::test]
    fn a_detached_sessions_wait_reaches_the_open_switcher(cx: &mut TestAppContext) {
        use super::super::super::render::tests::drawn_workspaces;
        use super::super::super::{Category, Workspace, workspace_group};
        use gentle_core::remote_machines::THIS_MACHINE;
        use gentle_core::workspace_groups::WorkspaceGroupBy;
        use pi_rpc::remote::relay::{Activity, SessionInfo};
        use std::{cell::Cell, rc::Rc};

        let dir = Scratch(std::env::temp_dir().join(format!(
            "gentle-switcher-detached-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let roots = ["app", "lib"].map(|name| dir.0.join(name));
        for root in &roots {
            std::fs::create_dir_all(root).unwrap();
        }
        let spaces = vec![
            Space::new("app".into(), roots[0].clone()),
            Space::new("lib".into(), roots[1].clone()),
        ];
        let (workspace, mut cx) = drawn_workspaces(cx, spaces, 0, 1280., 1.);
        let listed = |id: &str, root: &std::path::Path, activity| SessionInfo {
            activity: Some(activity),
            cwd: Some(root.to_string_lossy().into_owned()),
            ..SessionInfo::named(id, id)
        };
        let lists = |lib| {
            vec![
                listed("in-app", &roots[0], Activity::Working),
                listed("in-lib", &roots[1], lib),
            ]
        };
        let (store, home) = (dir.0.join("settings.json"), dir.0.join("remote"));
        let _following = cx.update(|_, cx| {
            cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status));
            remote::load(Some(store), Some(home), false, cx);
            remote::serve_this_machine(relay_pair().0, lists(Activity::Working), cx);
            workspace.update(cx, |_, cx| Workspace::follow_machines(cx))
        });
        let draw = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        let view = cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.open_palette(Category::Workspaces, window, cx);
                match &ws.overlay {
                    Some((Overlay::Palette(view), _)) => view.clone(),
                    _ => panic!("the switcher is not open"),
                }
            })
        });
        draw(&mut cx);
        cx.simulate_keystrokes("down");
        draw(&mut cx);
        let picked = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.picked());
        let badge = |index: usize, cx: &mut VisualTestContext| {
            let selector: &'static str = ["palette-activity-0", "palette-activity-1"][index];
            cx.debug_bounds(selector).expect("a badge")
        };
        assert_eq!(picked(&mut cx), Some((1, "lib".into())));
        let (app, lib) = (badge(0, &mut cx), badge(1, &mut cx));
        assert!(app.origin.y < lib.origin.y, "app lists first");
        assert_eq!(app.size, lib.size, "both work");

        cx.update(|_, cx| {
            cx.global_mut::<remote::Remote>()
                .take_list(THIS_MACHINE, lists(Activity::Waiting))
        });
        draw(&mut cx);
        workspace.read_with(&cx, |ws, cx| {
            let activity = ws.space_activity(1, &ws.detached_sessions(cx), cx);
            assert_eq!((activity.working, activity.needs_you), (0, 1));
            assert_eq!(ws.drawn_grouped_order(cx), [1, 0], "lib's section is first");
        });
        let waits = badge(1, &mut cx);
        assert_ne!(waits.size, lib.size, "the badge says it needs you");
        assert_eq!(waits.origin.y, lib.origin.y, "lib's row stays");
        assert_eq!(badge(0, &mut cx), app, "app's row stays");
        assert_eq!(picked(&mut cx), Some((1, "lib".into())));

        let refreshed = Rc::new(Cell::new(0));
        let count = refreshed.clone();
        let _watching =
            cx.update(|_, cx| cx.observe(&view, move |_, _| count.set(count.get() + 1)));
        cx.update(|_, cx| {
            let _ = cx.global_mut::<remote::Remote>();
        });
        cx.run_until_parked();
        assert_eq!(refreshed.get(), 0, "no list came");
    }

    /// Issue #586 (review): once its server listed an agent as failed, this
    /// machine's or another's, the run it finished unseen counts as seen,
    /// however the failure ends; only a new one marks it again. Ending well,
    /// sleeping and losing the connection are no failure.
    #[cfg(unix)]
    #[gpui_kit::test]
    fn a_listed_failure_consumes_the_finished_mark(cx: &mut TestAppContext) {
        use super::super::super::{Workspace, isolate_test_homes};
        use pi_rpc::Incoming;
        use pi_rpc::remote::relay::{self, Activity, SessionInfo};
        use remote::{OpenSession, SessionRef};
        use serde_json::json;

        if isolate_test_homes(
            "features::workspace::sidebars::machines::launcher_tests::a_listed_failure_consumes_the_finished_mark",
        ) {
            return;
        }
        cx.executor().allow_parking();
        cx.update(|cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ))
        });
        let dir = Scratch(std::env::temp_dir().join(format!(
            "gentle-failed-consumes-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&dir.0).unwrap();
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), dir.0.clone()), 1280., 1.);
        let _following =
            cx.update(|_, cx| workspace.update(cx, |_, cx| Workspace::follow_machines(cx)));
        let listed = |activity| SessionInfo {
            activity: Some(activity),
            ..SessionInfo::named("s", "agent")
        };
        let (idle, failed) = (vec![listed(Activity::Idle)], vec![listed(Activity::Error)]);
        let asleep = vec![SessionInfo {
            hibernated: true,
            ..listed(Activity::Idle)
        }];
        let (studio, hello, _follower) = studio_with_terminals(&mut cx, &dir, idle.clone());
        let here = SavedMachine::this_machine();
        cx.update(|_, cx| remote::serve_this_machine(relay_pair().0, idle.clone(), cx));
        let mut wrong = Vec::new();
        for machine in [here, studio] {
            let (desktop, server) = relay_pair();
            let at = SessionRef {
                machine: machine.fingerprint.clone(),
                machine_name: machine.name.clone(),
                session: "s".into(),
                title: "agent".into(),
            };
            let (pane, agent) = cx.update(|window, cx| {
                remote::reconnect(&machine.fingerprint, Some(desktop), &hello, cx);
                workspace.update(cx, |ws, cx| {
                    ws.on_open_remote_session(&OpenSession(at), window, cx);
                    (ws.focused_pane().unwrap(), ws.active_session().unwrap())
                })
            });
            // What its server lists of it now, or `None`: it finishes a run.
            for (what, list, marked) in [
                ("finished", None, true),
                ("asleep", Some(&asleep), true),
                ("ended well", Some(&vec![]), true),
                ("back", Some(&idle), true),
                ("failed", Some(&failed), false),
                ("closed by another client", Some(&vec![]), false),
                ("finished again", None, true),
                ("failed again", Some(&failed), false),
                ("restarted", Some(&idle), false),
                ("finished after the restart", None, true),
                (
                    "failed, its last run still on its way",
                    Some(&failed),
                    false,
                ),
                ("that run arrives", None, false),
                ("closed after it", Some(&vec![]), false),
            ] {
                if let Some(list) = list {
                    server.send(&relay::sessions(list)).unwrap();
                    redraw_until(&mut cx, |cx| {
                        cx.update(|_, cx| {
                            let mut machines = remote::get(cx).unwrap().machines().iter();
                            let known = machines.find(|m| m.saved == machine).unwrap();
                            known.sessions == *list
                        })
                    });
                } else {
                    cx.update(|window, cx| {
                        agent.update(cx, |agent, cx| {
                            let run = ["agent_start", "agent_settled"]
                                .map(|kind| Incoming::Event(json!({ "type": kind })));
                            agent.handle_batch(run, window, cx)
                        })
                    });
                    cx.run_until_parked();
                }
                if workspace.read_with(&cx, |ws, _| ws.finished_unseen(Some(pane))) != marked {
                    wrong.push((machine.name.clone(), what));
                }
            }
            // Out of reach, it keeps the mark it had.
            server.send(&relay::sessions(&idle)).unwrap();
            redraw_until(&mut cx, |cx| {
                cx.update(|_, cx| !remote::failed(&machine.fingerprint, "s", cx))
            });
            cx.update(|window, cx| {
                agent.update(cx, |agent, cx| {
                    let run = ["agent_start", "agent_settled"]
                        .map(|kind| Incoming::Event(json!({ "type": kind })));
                    agent.handle_batch(run, window, cx)
                });
                remote::reconnect(&machine.fingerprint, None, &hello, cx);
            });
            cx.run_until_parked();
            if !workspace.read_with(&cx, |ws, _| ws.finished_unseen(Some(pane))) {
                wrong.push((machine.name.clone(), "out of reach"));
            }
        }
        assert_eq!(wrong, [], "(machine, step) with the other mark");
    }

    /// Issue #586 (review): a background agent failing changes only what the
    /// open switcher counts. Enter opens the row selected before, also when
    /// its session or one above it is gone by then.
    #[gpui_kit::test]
    fn a_background_failure_keeps_the_switchers_selection(cx: &mut TestAppContext) {
        use super::super::super::{Category, Workspace, isolate_test_homes};
        use pi_rpc::Incoming;
        use pi_rpc::remote::relay::{self, Activity, SessionInfo};
        use remote::{OpenSession, SessionRef};
        use serde_json::json;

        if isolate_test_homes(
            "features::workspace::sidebars::machines::launcher_tests::a_background_failure_keeps_the_switchers_selection",
        ) {
            return;
        }
        cx.executor().allow_parking();
        cx.update(|cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ))
        });
        let mut opened = Vec::new();
        for (gone, own) in [("a", false), ("a", true), ("b", false), ("b", true)] {
            let dir = Scratch(std::env::temp_dir().join(format!(
                "gentle-switcher-{gone}-{own}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            )));
            std::fs::create_dir_all(&dir.0).unwrap();
            let (workspace, mut cx) =
                drawn_workspace(cx, Space::new("app".into(), dir.0.clone()), 1280., 1.);
            let _following =
                cx.update(|_, cx| workspace.update(cx, |_, cx| Workspace::follow_machines(cx)));
            let all = ["a", "b", "c", "far"].map(|id| SessionInfo::named(id, id));
            let (studio, hello, _follower) = studio_with_terminals(&mut cx, &dir, all.to_vec());
            let (desktop, server) = relay_pair();
            let background = cx.update(|window, cx| {
                remote::reconnect(&studio.fingerprint, Some(desktop), &hello, cx);
                workspace.update(cx, |ws, cx| {
                    if own {
                        let root = ws.root();
                        let pane = ws.new_agent_pane(root, None, None, false, window, cx);
                        let agent = ws.panes[&pane].session.clone().unwrap();
                        agent.update(cx, |agent, _| {
                            agent.set_fork_backend(gentle_core::backend::Backend::Command {
                                prefix: vec!["elsewhere".into()],
                            })
                        });
                        ws.push_pane_tab(pane, window, cx);
                        return agent;
                    }
                    let at = SessionRef {
                        machine: studio.fingerprint.clone(),
                        machine_name: studio.name.clone(),
                        session: "far".into(),
                        title: "far".into(),
                    };
                    ws.on_open_remote_session(&OpenSession(at), window, cx);
                    ws.active_session().unwrap()
                })
            });
            // Its last list may still be on its way: the switcher opens after.
            server.send(&relay::sessions(&all)).unwrap();
            redraw_until(&mut cx, |cx| {
                cx.update(|_, cx| {
                    let machines = remote::get(cx).unwrap().machines();
                    machines
                        .iter()
                        .any(|m| m.saved == studio && m.sessions_known())
                })
            });
            let feed = |batch: Vec<Incoming>, cx: &mut VisualTestContext| {
                cx.update(|window, cx| {
                    background.update(cx, |agent, cx| agent.handle_batch(batch, window, cx))
                });
                cx.run_until_parked();
            };
            let run = ["agent_start", "agent_settled"];
            feed(
                run.map(|kind| Incoming::Event(json!({ "type": kind })))
                    .into(),
                &mut cx,
            );
            cx.update(|window, cx| {
                workspace.update(cx, |ws, cx| {
                    ws.open_palette(Category::Workspaces, window, cx)
                })
            });
            cx.run_until_parked();
            // Its size tells its words.
            let badge = |cx: &mut VisualTestContext| {
                cx.debug_bounds("palette-activity-0")
                    .map(|bounds| bounds.size)
            };
            let finished = badge(&mut cx);
            assert!(finished.is_some(), "finished");
            // Past the workspace, "Open folder…", the machine and "a".
            cx.simulate_keystrokes("down down down down");

            let mut left: Vec<_> = all.iter().filter(|s| s.id != gone).cloned().collect();
            if !own {
                left.last_mut().unwrap().activity = Some(Activity::Error);
            }
            server.send(&relay::sessions(&left)).unwrap();
            redraw_until(&mut cx, |cx| {
                cx.update(|_, cx| {
                    let machines = remote::get(cx).unwrap().machines();
                    machines
                        .iter()
                        .any(|m| m.saved == studio && m.sessions == left)
                })
            });
            if own {
                feed(vec![Incoming::Exited(Some(7))], &mut cx);
            }
            let failed = badge(&mut cx);
            assert!(failed.is_some() && failed != finished, "it needs you");
            cx.simulate_keystrokes("enter");
            cx.run_until_parked();
            let session = workspace.read_with(&cx, |ws, cx| {
                let agent = ws.active_session().unwrap();
                let at = agent.read(cx).remote_session().cloned();
                at.map(|at| at.session)
            });
            opened.push((gone, own, session));
        }
        opened.retain(|(_, _, session)| session.as_deref() != Some("b"));
        assert_eq!(opened, [], "(gone, own process) and what Enter opened");
    }

    pub(in crate::features::workspace::sidebars) fn relay_pair() -> (Connection, Connection) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let desktop = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (relay, _) = listener.accept().unwrap();
        (
            Connection::plain(Stream::Tcp(desktop), "relay".into()).unwrap(),
            Connection::plain(Stream::Tcp(relay), "desktop".into()).unwrap(),
        )
    }

    pub(in crate::features::workspace::sidebars) fn next_record(
        cx: &mut VisualTestContext,
        relay: &Connection,
    ) -> serde_json::Value {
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

    pub(in crate::features::workspace::sidebars) fn redraw_until(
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
        click(&mut cx, "machine-launcher-0");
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
            click(&mut cx, "machine-launcher-0");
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

    /// The machine row's new-session button doesn't occlude the panel: an
    /// `.occlude()` there would end the sidebar's freeze while the pointer
    /// is still inside the sidebar, re-sorting the rows under it. The
    /// stopped mouse-down keeps the click from the row below, as the tab
    /// rows' close buttons do.
    #[gpui_kit::test]
    fn the_machine_rows_new_session_button_keeps_the_sidebar_frozen(cx: &mut TestAppContext) {
        use gentle_core::workspaces::WorkspaceOrder;
        use gpui_kit::{Modifiers, MouseMoveEvent, point, px};

        use super::super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::workspace_order;

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-launcher-freeze-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let space = |name: &str, last_active: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.last_active = last_active;
            space
        };
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        let (ws, mut cx) = drawn_workspaces(
            cx,
            vec![space("A", 30), space("B", 20), space("C", 10)],
            0,
            1280.,
            1.,
        );
        // A connected machine, so its row shows the new-session button.
        cx.update(|_, cx| {
            remote::load(
                Some(scratch.0.join("settings.json")),
                Some(scratch.0.join("remote")),
                false,
                cx,
            )
        });
        let saved = SavedMachine::over_ssh(&SshAddress::parse("ssh://me@box").unwrap());
        let (follower, _peer) = relay_pair();
        cx.update(|_, cx| {
            remote::serve_machine(saved, follower, &pi_rpc::remote::plain::hello(), vec![], cx)
        });
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };
        let drawn = |cx: &gpui_kit::VisualTestContext| {
            ws.read_with(cx, |ws, cx| ws.drawn_workspace_order(cx))
        };
        let move_to = |cx: &mut gpui_kit::VisualTestContext,
                       at: gpui_kit::Point<gpui_kit::Pixels>| {
            cx.simulate_event(MouseMoveEvent {
                position: at,
                pressed_button: None,
                modifiers: Modifiers::default(),
            });
            cx.run_until_parked();
        };
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx)));
        draw(&mut cx);
        let panel = cx
            .debug_bounds("tabs-slide-row")
            .expect("the vertical tab panel draws");
        let inside = panel.center();
        let outside = point(panel.right() + px(200.), panel.center().y);
        let button = cx
            .debug_bounds("machine-launcher-0")
            .expect("the machine row's new-session button draws")
            .center();

        // The pointer enters: the order freezes as it is drawn, and a
        // background reply would make C first.
        move_to(&mut cx, inside);
        cx.update(|_, cx| ws.update(cx, |ws, _| ws.spaces[2].last_active = 40));

        // The pointer reaches the button: it is no occluder, so the freeze
        // holds — the rows stay where the pointer found them.
        move_to(&mut cx, button);
        assert_eq!(
            drawn(&cx),
            vec![0, 1, 2],
            "the button doesn't end the freeze while the pointer is inside the sidebar"
        );
        // Off the button the freeze holds as before, and leaving applies
        // the fresh order.
        move_to(&mut cx, inside);
        assert_eq!(drawn(&cx), vec![0, 1, 2]);
        move_to(&mut cx, outside);
        assert_eq!(drawn(&cx), vec![2, 0, 1]);
    }

    /// The machine row's launcher popover counts as an open popup: while
    /// it is open, the pointer's move onto it leaves the panel — a leave
    /// the popover's occlusion swallows — so the freeze holds until the
    /// popover closes, and its close settles the leave against where the
    /// pointer really is, as the sidebar menu's and the badge picker's
    /// close do.
    #[gpui_kit::test]
    fn the_machine_rows_launcher_popover_holds_the_sidebar_freeze(cx: &mut TestAppContext) {
        use gentle_core::workspaces::WorkspaceOrder;
        use gpui_kit::{Modifiers, MouseMoveEvent, point, px};

        use super::super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::workspace_order;

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-launcher-popover-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let space = |name: &str, last_active: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.last_active = last_active;
            space
        };
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        let (ws, mut cx) = drawn_workspaces(
            cx,
            vec![space("A", 30), space("B", 20), space("C", 10)],
            0,
            1280.,
            1.,
        );
        // A connected machine, so its row shows the new-session button.
        cx.update(|_, cx| {
            remote::load(
                Some(scratch.0.join("settings.json")),
                Some(scratch.0.join("remote")),
                false,
                cx,
            )
        });
        let saved = SavedMachine::over_ssh(&SshAddress::parse("ssh://me@box").unwrap());
        let (follower, _peer) = relay_pair();
        cx.update(|_, cx| {
            remote::serve_machine(saved, follower, &pi_rpc::remote::plain::hello(), vec![], cx)
        });
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };
        let drawn = |cx: &gpui_kit::VisualTestContext| {
            ws.read_with(cx, |ws, cx| ws.drawn_workspace_order(cx))
        };
        let move_to = |cx: &mut gpui_kit::VisualTestContext,
                       at: gpui_kit::Point<gpui_kit::Pixels>| {
            cx.simulate_event(MouseMoveEvent {
                position: at,
                pressed_button: None,
                modifiers: Modifiers::default(),
            });
            cx.run_until_parked();
        };
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx)));
        draw(&mut cx);
        let panel = cx
            .debug_bounds("tabs-slide-row")
            .expect("the vertical tab panel draws");
        let inside = panel.center();
        let button = cx
            .debug_bounds("machine-launcher-0")
            .expect("the machine row's new-session button draws")
            .center();

        // The pointer enters: the order freezes as it is drawn, and a
        // background reply would make C first.
        move_to(&mut cx, inside);
        cx.update(|_, cx| ws.update(cx, |ws, _| ws.spaces[2].last_active = 40));

        // The + opens its popover.
        cx.simulate_click(button, gpui_kit::Modifiers::none());
        cx.run_until_parked();
        draw(&mut cx);
        assert!(
            ws.read_with(&cx, |ws, _| ws.popups_open()),
            "the launcher popover counts as an open popup"
        );

        // The pointer moves onto the popover's menu, off the panel: the
        // leave its occlusion reports is held while it is open, so the
        // freeze holds the rows under the popover.
        let onto = cx
            .debug_bounds("Terminal")
            .expect("the launcher's menu draws")
            .center();
        assert!(
            !panel.contains(&onto),
            "the launcher's menu opens off the panel"
        );
        move_to(&mut cx, onto);
        assert_eq!(
            drawn(&cx),
            vec![0, 1, 2],
            "the launcher popover holds the freeze while it is open"
        );

        // The popover closes with the pointer outside the panel: the
        // held leave settles there, and the fresh order applies.
        let far = point(panel.right() + px(500.), panel.center().y);
        cx.simulate_click(far, gpui_kit::Modifiers::none());
        cx.run_until_parked();
        draw(&mut cx);
        assert_eq!(
            drawn(&cx),
            vec![2, 0, 1],
            "closing the popover settles the leave its occlusion held"
        );
    }

    /// A launcher whose trigger stopped drawing can no longer announce its
    /// own close: the popover's state lives with its trigger, and a state
    /// collected while open just drops. The open set is retained against
    /// the launchers the sidebar draws each frame, so a row that leaves
    /// the list — here: the search filters its machine out, while another
    /// machine's row still draws — drops its entry instead of holding
    /// `popups_open()` true, and with it the sidebar's freeze, forever.
    #[gpui_kit::test]
    fn a_machine_row_that_leaves_the_list_while_its_launcher_is_open_drops_the_freeze(
        cx: &mut TestAppContext,
    ) {
        use gentle_core::workspaces::WorkspaceOrder;
        use gpui_kit::{Modifiers, MouseMoveEvent, point, px};

        use super::super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::workspace_order;

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-launcher-left-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let space = |name: &str, last_active: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.last_active = last_active;
            space
        };
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        let (ws, mut cx) = drawn_workspaces(
            cx,
            vec![space("A", 30), space("B", 20), space("C", 10)],
            0,
            1280.,
            1.,
        );
        // Two connected machines, so one row's + leaves the list while
        // the other machine's row still draws.
        cx.update(|_, cx| {
            remote::load(
                Some(scratch.0.join("settings.json")),
                Some(scratch.0.join("remote")),
                false,
                cx,
            )
        });
        for address in ["ssh://me@box", "ssh://me@crate"] {
            let saved = SavedMachine::over_ssh(&SshAddress::parse(address).unwrap());
            let (follower, _peer) = relay_pair();
            cx.update(|_, cx| {
                remote::serve_machine(saved, follower, &pi_rpc::remote::plain::hello(), vec![], cx)
            });
        }
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };
        let drawn = |cx: &gpui_kit::VisualTestContext| {
            ws.read_with(cx, |ws, cx| ws.drawn_workspace_order(cx))
        };
        let move_to = |cx: &mut gpui_kit::VisualTestContext,
                       at: gpui_kit::Point<gpui_kit::Pixels>| {
            cx.simulate_event(MouseMoveEvent {
                position: at,
                pressed_button: None,
                modifiers: Modifiers::default(),
            });
            cx.run_until_parked();
        };
        let search = |cx: &mut gpui_kit::VisualTestContext, text: &str| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                ws.update(cx, |ws, cx| {
                    ws.tab_search
                        .update(cx, |input, cx| input.set_value(text, window, cx));
                })
            });
            cx.run_until_parked();
        };
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx)));
        draw(&mut cx);
        let panel = cx
            .debug_bounds("tabs-slide-row")
            .expect("the vertical tab panel draws");
        let inside = panel.center();
        let outside = point(panel.right() + px(200.), panel.center().y);
        let button = cx
            .debug_bounds("machine-launcher-0")
            .expect("the machine row's new-session button draws")
            .center();

        // The pointer enters: the order freezes as it is drawn, and a
        // background reply would make C first.
        move_to(&mut cx, inside);
        cx.update(|_, cx| ws.update(cx, |ws, _| ws.spaces[2].last_active = 40));

        // The + opens its popover, and the pointer leaves under it: the
        // leave its occlusion reports is held while it is open.
        cx.simulate_click(button, gpui_kit::Modifiers::none());
        cx.run_until_parked();
        draw(&mut cx);
        assert!(
            ws.read_with(&cx, |ws, _| ws.popups_open()),
            "the launcher popover counts as an open popup"
        );
        move_to(&mut cx, outside);
        assert_eq!(
            drawn(&cx),
            vec![0, 1, 2],
            "the launcher popover holds the leave while it is open"
        );

        // The machine's row leaves the list: nothing can announce the
        // popover's close anymore, so the set must forget it. The held
        // leave then settles against where the pointer really is —
        // outside — releasing the freeze instead of holding it forever.
        search(&mut cx, "crate");
        redraw_until(&mut cx, |cx| ws.read_with(cx, |ws, _| !ws.popups_open()));
        redraw_until(&mut cx, |cx| {
            ws.read_with(cx, |ws, cx| ws.drawn_workspace_order(cx)) == vec![2, 0, 1]
        });
        assert!(
            !ws.read_with(&cx, |ws, _| ws.popups_open()),
            "a launcher whose row left the list no longer counts as open"
        );
    }

    /// The same when no machine row draws at all: the search matches
    /// nothing, the Machines section with its canvas leaves with it, and
    /// the set must still forget the open launcher — a collected popover
    /// state never announces its own close.
    #[gpui_kit::test]
    fn a_launcher_whose_whole_section_leaves_drops_the_freeze(cx: &mut TestAppContext) {
        use gentle_core::workspaces::WorkspaceOrder;

        use super::super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::workspace_order;

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-launcher-gone-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let space = |name: &str, last_active: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.last_active = last_active;
            space
        };
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        let (ws, mut cx) = drawn_workspaces(
            cx,
            vec![space("A", 30), space("B", 20), space("C", 10)],
            0,
            1280.,
            1.,
        );
        let saved = SavedMachine::over_ssh(&SshAddress::parse("ssh://me@box").unwrap());
        let (follower, _peer) = relay_pair();
        cx.update(|_, cx| {
            remote::load(
                Some(scratch.0.join("settings.json")),
                Some(scratch.0.join("remote")),
                false,
                cx,
            );
            remote::serve_machine(saved, follower, &pi_rpc::remote::plain::hello(), vec![], cx)
        });
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx)));
        draw(&mut cx);
        let button = cx
            .debug_bounds("machine-launcher-0")
            .expect("the machine row's new-session button draws")
            .center();

        // The + opens its popover.
        cx.simulate_click(button, gpui_kit::Modifiers::none());
        cx.run_until_parked();
        draw(&mut cx);
        assert!(
            ws.read_with(&cx, |ws, _| ws.popups_open()),
            "the launcher popover counts as an open popup"
        );

        // The search matches nothing: the whole Machines section stops
        // drawing, its rows' triggers with it, and the set must forget
        // the launcher whose popover just lost its trigger.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.tab_search
                    .update(cx, |input, cx| input.set_value("zzz", window, cx));
            })
        });
        redraw_until(&mut cx, |cx| ws.read_with(cx, |ws, _| !ws.popups_open()));
        assert!(
            cx.debug_bounds("machine-launcher-0").is_none(),
            "the machine row left with its section"
        );
    }

    /// The tab panel stops drawing — here: the tabs turn horizontal —
    /// while a launcher's popover is open. No hover or close can ever
    /// arrive from it again, so the panel's gone path releases the freeze
    /// and empties the launcher set with it: the popover just lost its
    /// trigger without a close to announce, and a set that stayed open
    /// would suppress tooltips and hold leaves forever after.
    #[gpui_kit::test]
    fn a_launcher_open_when_the_panel_stops_drawing_stops_counting_as_open(
        cx: &mut TestAppContext,
    ) {
        use gentle_core::workspaces::WorkspaceOrder;
        use gpui_kit::{Modifiers, MouseMoveEvent};

        use super::super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::workspace_order;

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-launcher-panel-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let space = |name: &str, last_active: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.last_active = last_active;
            space
        };
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        let (ws, mut cx) = drawn_workspaces(
            cx,
            vec![space("A", 30), space("B", 20), space("C", 10)],
            0,
            1280.,
            1.,
        );
        let saved = SavedMachine::over_ssh(&SshAddress::parse("ssh://me@box").unwrap());
        let (follower, _peer) = relay_pair();
        cx.update(|_, cx| {
            remote::load(
                Some(scratch.0.join("settings.json")),
                Some(scratch.0.join("remote")),
                false,
                cx,
            );
            remote::serve_machine(saved, follower, &pi_rpc::remote::plain::hello(), vec![], cx)
        });
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };
        let drawn = |cx: &gpui_kit::VisualTestContext| {
            ws.read_with(cx, |ws, cx| ws.drawn_workspace_order(cx))
        };
        let move_to = |cx: &mut gpui_kit::VisualTestContext,
                       at: gpui_kit::Point<gpui_kit::Pixels>| {
            cx.simulate_event(MouseMoveEvent {
                position: at,
                pressed_button: None,
                modifiers: Modifiers::default(),
            });
            cx.run_until_parked();
        };
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx)));
        draw(&mut cx);
        let panel = cx
            .debug_bounds("tabs-slide-row")
            .expect("the vertical tab panel draws");
        let inside = panel.center();
        let button = cx
            .debug_bounds("machine-launcher-0")
            .expect("the machine row's new-session button draws")
            .center();

        // The pointer enters: the order freezes as it is drawn, and a
        // background reply would make C first.
        move_to(&mut cx, inside);
        cx.update(|_, cx| ws.update(cx, |ws, _| ws.spaces[2].last_active = 40));

        // The + opens its popover.
        cx.simulate_click(button, gpui_kit::Modifiers::none());
        cx.run_until_parked();
        draw(&mut cx);
        assert!(
            ws.read_with(&cx, |ws, _| ws.popups_open()),
            "the launcher popover counts as an open popup"
        );

        // The panel stops drawing: the freeze it held releases, and the
        // launcher set empties with it.
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Horizontal, cx)));
        draw(&mut cx);
        assert!(
            !ws.read_with(&cx, |ws, _| ws.popups_open()),
            "a launcher whose panel stopped drawing no longer counts as open"
        );
        assert_eq!(
            drawn(&cx),
            vec![2, 0, 1],
            "the gone panel releases the freeze it held"
        );
    }

    /// The gone panel clears the launcher set from paint, where a notify
    /// is dropped, not delivered: the clear announces itself past the
    /// frame it pruned in — deferred, as the prune does — so the browser
    /// registration and the tooltips the open launcher held off update
    /// without waiting for an unrelated redraw. The real flow's clear
    /// lands in the same effect flush as the layout change that hid the
    /// panel, so the repaint is asserted against a stale entry staged
    /// once the panel is already gone, which nothing but the gone
    /// panel's canvas can clear.
    #[gpui_kit::test]
    fn a_panel_gone_launcher_clear_repaints_on_its_own(cx: &mut TestAppContext) {
        use std::cell::Cell;
        use std::rc::Rc;

        use super::super::super::render::tests::drawn_workspace;

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-launcher-gone-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let (ws, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), scratch.0.clone()), 1280., 1.);
        cx.update(|_, cx| {
            remote::load(
                Some(scratch.0.join("settings.json")),
                Some(scratch.0.join("remote")),
                false,
                cx,
            )
        });
        let saved = SavedMachine::over_ssh(&SshAddress::parse("ssh://me@box").unwrap());
        let fingerprint = saved.fingerprint.clone();
        let (follower, _peer) = relay_pair();
        cx.update(|_, cx| {
            remote::serve_machine(saved, follower, &pi_rpc::remote::plain::hello(), vec![], cx)
        });
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx)));
        draw(&mut cx);
        let button = cx
            .debug_bounds("machine-launcher-0")
            .expect("the machine row's new-session button draws")
            .center();

        // The + opens its popover: the set counts it open.
        cx.simulate_click(button, gpui_kit::Modifiers::none());
        cx.run_until_parked();
        draw(&mut cx);
        assert!(
            ws.read_with(&cx, |ws, _| ws.popups_open()),
            "the launcher popover counts as an open popup"
        );

        // The panel stops drawing (horizontal tabs): the gone panel
        // clears the set the frame its canvas paints. The clear's own
        // notifies land in the same effect flush as the layout change's,
        // so its repaint is asserted below, against a stale entry
        // nothing else can clear.
        let notified = Rc::new(Cell::new(0usize));
        let seen = notified.clone();
        let mut subscriptions = Vec::new();
        cx.update(|_, cx| {
            subscriptions.push(cx.observe(&ws, move |_, _| seen.set(seen.get() + 1)));
        });
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Horizontal, cx)));
        cx.run_until_parked();
        assert!(
            !ws.read_with(&cx, |ws, _| ws.popups_open()),
            "the gone panel clears the launcher set"
        );

        // A stale entry, as a launcher open at the moment the panel went
        // leaves behind: only the gone panel's canvas can forget it, and
        // the clear must announce itself past the frame it pruned in —
        // a notify dropped at paint would leave the page the launcher
        // held aside hidden until an unrelated redraw.
        cx.update(|_, cx| {
            ws.update(cx, |ws, _| {
                ws.machine_launchers_open.insert(fingerprint.clone());
            })
        });
        assert!(
            ws.read_with(&cx, |ws, _| ws.popups_open()),
            "the stale launcher entry keeps popups_open true"
        );
        let settled = notified.get();
        redraw_until(&mut cx, |_cx| notified.get() > settled);
        assert!(
            !ws.read_with(&cx, |ws, _| ws.popups_open()),
            "the gone panel clears the staged entry"
        );
    }

    /// Two launchers hand over: opening B's + while A's popover is open
    /// closes A's only after B's announced itself open — with one shared
    /// flag, the closing write lands after the opening one and ends
    /// false with B's popover still open. The set keeps an entry of its
    /// own per machine, so B's stays held: the leave the pointer's move
    /// onto B's menu reports is held, and B's close settles it.
    #[gpui_kit::test]
    fn a_second_machines_launcher_takes_over_without_dropping_the_freeze(cx: &mut TestAppContext) {
        use gentle_core::workspaces::WorkspaceOrder;
        use gpui_kit::{Modifiers, MouseMoveEvent, point, px};

        use super::super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::workspace_order;

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-launcher-take-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let space = |name: &str, last_active: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.last_active = last_active;
            space
        };
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        let (ws, mut cx) = drawn_workspaces(
            cx,
            vec![space("A", 30), space("B", 20), space("C", 10)],
            0,
            1280.,
            1.,
        );
        cx.update(|_, cx| {
            remote::load(
                Some(scratch.0.join("settings.json")),
                Some(scratch.0.join("remote")),
                false,
                cx,
            )
        });
        // The first machine lists sessions, so the second machine's row
        // sits below the first one's popover: its + stays clickable
        // while that popover is open.
        let sessions: Vec<_> = (0..6)
            .map(|n| pi_rpc::remote::relay::SessionInfo::named(format!("s{n}"), format!("s{n}")))
            .collect();
        let saved = SavedMachine::over_ssh(&SshAddress::parse("ssh://me@box").unwrap());
        let (follower, _peer) = relay_pair();
        cx.update(|_, cx| {
            remote::serve_machine(
                saved,
                follower,
                &pi_rpc::remote::plain::hello(),
                sessions,
                cx,
            )
        });
        let saved = SavedMachine::over_ssh(&SshAddress::parse("ssh://me@crate").unwrap());
        let (follower, _peer) = relay_pair();
        cx.update(|_, cx| {
            remote::serve_machine(saved, follower, &pi_rpc::remote::plain::hello(), vec![], cx)
        });
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };
        let drawn = |cx: &gpui_kit::VisualTestContext| {
            ws.read_with(cx, |ws, cx| ws.drawn_workspace_order(cx))
        };
        let move_to = |cx: &mut gpui_kit::VisualTestContext,
                       at: gpui_kit::Point<gpui_kit::Pixels>| {
            cx.simulate_event(MouseMoveEvent {
                position: at,
                pressed_button: None,
                modifiers: Modifiers::default(),
            });
            cx.run_until_parked();
        };
        // A taller window: the first machine's sessions push the second
        // machine's row past the default height.
        cx.simulate_resize(gpui_kit::size(gpui_kit::px(1280.), gpui_kit::px(900.)));
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx)));
        draw(&mut cx);
        let panel = cx
            .debug_bounds("tabs-slide-row")
            .expect("the vertical tab panel draws");
        let inside = panel.center();
        let first = cx
            .debug_bounds("machine-launcher-0")
            .expect("the first machine's new-session button draws")
            .center();
        let second_trigger = cx
            .debug_bounds("machine-launcher-1")
            .expect("the second machine's new-session button draws");
        let second = second_trigger.center();

        // The pointer enters: the order freezes as it is drawn, and a
        // background reply would make C first.
        move_to(&mut cx, inside);
        cx.update(|_, cx| ws.update(cx, |ws, _| ws.spaces[2].last_active = 40));

        // The first machine's + opens its popover.
        cx.simulate_click(first, gpui_kit::Modifiers::none());
        cx.run_until_parked();
        draw(&mut cx);
        assert!(
            ws.read_with(&cx, |ws, _| ws.popups_open()),
            "the first launcher's popover counts as an open popup"
        );
        let first_menu = cx
            .debug_bounds("Terminal")
            .expect("the first launcher's menu draws");

        // The second machine's + opens its own while the first one's is
        // still open: the first popover's dismissal announces its close
        // only after the second's announced itself open. The menu the
        // handover leaves open must be the second machine's: a click
        // that left the first one open would keep its menu at the
        // first machine's trigger, above the second machine's row.
        cx.simulate_click(second, gpui_kit::Modifiers::none());
        cx.run_until_parked();
        draw(&mut cx);
        let handed = cx
            .debug_bounds("Terminal")
            .expect("the second launcher's menu draws");
        assert!(
            handed.origin.y > first_menu.origin.y && handed.top() >= second_trigger.origin.y,
            "the open menu moves to the second machine's trigger, not the first one's"
        );
        assert!(
            ws.read_with(&cx, |ws, _| ws.popups_open()),
            "the second launcher's popover stays open past the first one's close"
        );

        // The pointer moves onto the second launcher's menu, off the
        // panel: the leave its occlusion reports is held while it is
        // open, so the freeze holds the rows under the popover.
        let onto = cx
            .debug_bounds("Terminal")
            .expect("the second launcher's menu draws")
            .center();
        move_to(&mut cx, onto);
        assert_eq!(
            drawn(&cx),
            vec![0, 1, 2],
            "the handover keeps holding the freeze while the second popover is open"
        );

        // The popover closes with the pointer outside the panel: the
        // held leave settles there, and the fresh order applies.
        let far = point(panel.right() + px(500.), panel.center().y);
        cx.simulate_click(far, gpui_kit::Modifiers::none());
        cx.run_until_parked();
        draw(&mut cx);
        assert_eq!(
            drawn(&cx),
            vec![2, 0, 1],
            "closing the second popover settles the leave its occlusion held"
        );
    }

    /// The machine row's new-session button keeps a right press to
    /// itself too: the row counts as hovered under the button, so a
    /// right press there would open Configuration on Remote access on
    /// the row's own right-click. The stopped mouse-down (either
    /// button) keeps the press from the row below, as the tab rows'
    /// close buttons do.
    #[gpui_kit::test]
    fn a_right_press_on_the_machine_rows_new_session_button_stays_on_the_button(
        cx: &mut TestAppContext,
    ) {
        use gpui_kit::{Modifiers, MouseButton};

        use super::super::super::render::tests::drawn_workspace;
        use super::super::super::{Overlay, Space, TabLayout};
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-launcher-right-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let (ws, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), scratch.0.clone()), 1280., 1.);
        // A connected machine, so its row shows the new-session button.
        cx.update(|_, cx| {
            remote::load(
                Some(scratch.0.join("settings.json")),
                Some(scratch.0.join("remote")),
                false,
                cx,
            )
        });
        let saved = SavedMachine::over_ssh(&SshAddress::parse("ssh://me@box").unwrap());
        let (follower, _peer) = relay_pair();
        cx.update(|_, cx| {
            remote::serve_machine(saved, follower, &pi_rpc::remote::plain::hello(), vec![], cx)
        });
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx)));
        draw(&mut cx);
        let button = cx
            .debug_bounds("machine-launcher-0")
            .expect("the machine row's new-session button draws")
            .center();
        let row = cx
            .debug_bounds("sidebar-machine-0")
            .expect("the machine's row draws")
            .center();

        // A right press on the row's + stays on the button: the row
        // counts as hovered under it, but the press never reaches the
        // row's own right-click below.
        cx.simulate_mouse_down(button, MouseButton::Right, Modifiers::default());
        cx.run_until_parked();
        ws.read_with(&cx, |ws, _| {
            assert!(ws.overlay.is_none(), "a right press on the + opens nothing");
        });
        // A right press on the row itself still opens Configuration on
        // Remote access, as it always has.
        cx.simulate_mouse_down(row, MouseButton::Right, Modifiers::default());
        cx.run_until_parked();
        ws.read_with(&cx, |ws, _| {
            assert!(
                matches!(ws.overlay, Some((Overlay::Settings(_), _))),
                "a right press on the machine row opens Remote access"
            );
        });
    }

    /// The prune canvas watches the list from outside it: a child of the
    /// scrolling list counts into its content even absolute and empty, so
    /// the list would scroll by its own bottom padding — 8 px — with
    /// nothing to scroll, the moment the canvas draws: with no machine
    /// section (none saved, or a search that matches no machine), the
    /// accordion takes the prune over. Nothing open, the canvas must not
    /// draw at all; a stale entry to prune, it must watch from the
    /// non-scrolling wrapper.
    #[gpui_kit::test]
    fn the_prune_canvas_never_makes_the_accordion_list_scroll(cx: &mut TestAppContext) {
        use gpui_kit::{Modifiers, px};

        use super::super::super::render::tests::drawn_workspace;

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-prune-canvas-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let (ws, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), scratch.0.clone()), 1280., 1.);
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };
        let max_scroll = |cx: &gpui_kit::VisualTestContext| {
            ws.read_with(cx, |ws, _| ws.tab_list.scroll.max_offset().y)
        };
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx)));
        draw(&mut cx);
        assert_eq!(
            max_scroll(&cx),
            px(0.),
            "a fitting accordion list does not scroll while no launcher is open"
        );

        // A launcher left open while the search stops matching its
        // machine: the canvas draws anyway this frame — the entry it
        // prunes is still in the set — and must not scroll the list it
        // watches.
        cx.update(|_, cx| {
            remote::load(
                Some(scratch.0.join("settings.json")),
                Some(scratch.0.join("remote")),
                false,
                cx,
            )
        });
        let saved = SavedMachine::over_ssh(&SshAddress::parse("ssh://me@box").unwrap());
        let (follower, _peer) = relay_pair();
        cx.update(|_, cx| {
            remote::serve_machine(saved, follower, &pi_rpc::remote::plain::hello(), vec![], cx)
        });
        draw(&mut cx);
        let button = cx
            .debug_bounds("machine-launcher-0")
            .expect("the machine row's new-session button draws")
            .center();
        cx.simulate_click(button, Modifiers::none());
        cx.run_until_parked();
        draw(&mut cx);
        assert!(
            ws.read_with(&cx, |ws, _| ws.popups_open()),
            "the launcher popover counts as an open popup"
        );
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.tab_search
                    .update(cx, |input, cx| input.set_value("zzz", window, cx));
            })
        });
        cx.run_until_parked();
        // The frame the canvas prunes in: its own layout must leave the
        // list alone, whatever the scroll measures after it.
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.run_until_parked();
        assert_eq!(
            max_scroll(&cx),
            px(0.),
            "the prune canvas takes no layout space in the scrolling list"
        );
        redraw_until(&mut cx, |cx| ws.read_with(cx, |ws, _| !ws.popups_open()));
    }

    /// A launcher's popover state lives under its trigger's whole element
    /// path, so the row it sits in must key by the machine, not its place
    /// in the list: a machine above leaving the list moves the row up, and
    /// an index-keyed path would silently drop the open popover while the
    /// set still counts it open — stuck, with every tooltip held off,
    /// until some other launcher opens and closes.
    #[gpui_kit::test]
    fn a_machines_launcher_survives_its_row_moving_up_the_list(cx: &mut TestAppContext) {
        use gpui_kit::{Modifiers, point, px};

        use super::super::super::render::tests::drawn_workspaces;

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-launcher-move-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let space = |name: &str, last_active: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.last_active = last_active;
            space
        };
        let (ws, mut cx) = drawn_workspaces(cx, vec![space("A", 30)], 0, 1280., 1.);
        cx.update(|_, cx| {
            remote::load(
                Some(scratch.0.join("settings.json")),
                Some(scratch.0.join("remote")),
                false,
                cx,
            )
        });
        // The first machine lists sessions, so the second machine's row
        // sits below it and moves up once the first machine leaves.
        let sessions: Vec<_> = (0..6)
            .map(|n| pi_rpc::remote::relay::SessionInfo::named(format!("s{n}"), format!("s{n}")))
            .collect();
        for address in ["ssh://me@box", "ssh://me@crate"] {
            let saved = SavedMachine::over_ssh(&SshAddress::parse(address).unwrap());
            let (follower, _peer) = relay_pair();
            cx.update(|_, cx| {
                remote::serve_machine(
                    saved,
                    follower,
                    &pi_rpc::remote::plain::hello(),
                    if address.contains("box") {
                        sessions.clone()
                    } else {
                        vec![]
                    },
                    cx,
                )
            });
        }
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };
        cx.simulate_resize(gpui_kit::size(gpui_kit::px(1280.), gpui_kit::px(900.)));
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx)));
        draw(&mut cx);
        let second = cx
            .debug_bounds("machine-launcher-1")
            .expect("the second machine's new-session button draws")
            .center();

        // The second machine's + opens its popover.
        cx.simulate_click(second, Modifiers::none());
        cx.run_until_parked();
        draw(&mut cx);
        assert!(
            cx.debug_bounds("Terminal").is_some(),
            "the second launcher's menu draws"
        );
        assert!(
            ws.read_with(&cx, |ws, _| ws.popups_open()),
            "the second launcher's popover counts as an open popup"
        );

        // The first machine leaves the list, so the second machine's
        // row moves up: the open popover must move with it, not drop
        // without a close to announce.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.tab_search
                    .update(cx, |input, cx| input.set_value("crate", window, cx));
            })
        });
        cx.run_until_parked();
        draw(&mut cx);
        assert!(
            cx.debug_bounds("machine-launcher-0").is_some(),
            "the surviving machine's row moved up the list"
        );
        assert!(
            cx.debug_bounds("Terminal").is_some(),
            "the popover survives its row moving up the list"
        );
        assert!(
            ws.read_with(&cx, |ws, _| ws.popups_open()),
            "the moved row's launcher still counts as open"
        );

        // Closing it clears the set.
        let panel = cx
            .debug_bounds("tabs-slide-row")
            .expect("the vertical tab panel draws");
        let far = point(panel.right() + px(500.), panel.center().y);
        cx.simulate_click(far, Modifiers::none());
        cx.run_until_parked();
        draw(&mut cx);
        assert!(
            !ws.read_with(&cx, |ws, _| ws.popups_open()),
            "closing the moved row's launcher clears the set"
        );
    }

    /// The browser panes step aside through `popover_open` while any
    /// launcher's popover is open. No single launcher's announcement can
    /// own that: a handover closes the first popover only after the second
    /// announced itself open, so the registration must follow the set —
    /// and a launcher whose trigger stopped drawing never announces a
    /// close, so the prune that clears the set clears the registration
    /// with it, instead of holding the panes aside forever.
    #[gpui_kit::test]
    fn the_browser_registration_follows_the_open_launchers_not_one_announcement(
        cx: &mut TestAppContext,
    ) {
        use gpui_kit::{Modifiers, point, px};

        use super::super::super::render::tests::drawn_workspaces;
        use crate::features::browser;

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-launcher-browser-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let space = |name: &str, last_active: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.last_active = last_active;
            space
        };
        let (ws, mut cx) = drawn_workspaces(cx, vec![space("A", 30)], 0, 1280., 1.);
        cx.update(|_, cx| {
            remote::load(
                Some(scratch.0.join("settings.json")),
                Some(scratch.0.join("remote")),
                false,
                cx,
            )
        });
        let sessions: Vec<_> = (0..6)
            .map(|n| pi_rpc::remote::relay::SessionInfo::named(format!("s{n}"), format!("s{n}")))
            .collect();
        for address in ["ssh://me@box", "ssh://me@crate"] {
            let saved = SavedMachine::over_ssh(&SshAddress::parse(address).unwrap());
            let (follower, _peer) = relay_pair();
            cx.update(|_, cx| {
                remote::serve_machine(
                    saved,
                    follower,
                    &pi_rpc::remote::plain::hello(),
                    if address.contains("box") {
                        sessions.clone()
                    } else {
                        vec![]
                    },
                    cx,
                )
            });
        }
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };
        let covered =
            |cx: &mut gpui_kit::VisualTestContext| cx.update(|_, cx| browser::popovers_open(cx));
        cx.simulate_resize(gpui_kit::size(gpui_kit::px(1280.), gpui_kit::px(900.)));
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx)));
        draw(&mut cx);
        let first = cx
            .debug_bounds("machine-launcher-0")
            .expect("the first machine's new-session button draws")
            .center();
        let second = cx
            .debug_bounds("machine-launcher-1")
            .expect("the second machine's new-session button draws")
            .center();
        let panel = cx
            .debug_bounds("tabs-slide-row")
            .expect("the vertical tab panel draws");
        let far = point(panel.right() + px(500.), panel.center().y);

        // The first machine's + opens its popover: the panes step aside.
        cx.simulate_click(first, Modifiers::none());
        cx.run_until_parked();
        draw(&mut cx);
        assert!(
            covered(&mut cx),
            "the panes step aside for an open launcher"
        );

        // The second machine's + takes over: the registration follows the
        // set, so the panes stay aside over the open menu instead of
        // stepping back in under it.
        cx.simulate_click(second, Modifiers::none());
        cx.run_until_parked();
        draw(&mut cx);
        assert!(
            cx.debug_bounds("Terminal").is_some(),
            "the second launcher's menu draws"
        );
        assert!(
            covered(&mut cx),
            "the panes stay aside through the handover"
        );

        // Closing the last launcher steps the panes back in.
        cx.simulate_click(far, Modifiers::none());
        cx.run_until_parked();
        draw(&mut cx);
        assert!(
            !covered(&mut cx),
            "closing the last launcher steps the panes back in"
        );

        // A launcher whose trigger stopped drawing never announces a
        // close: the prune that clears the set clears the registration.
        cx.simulate_click(first, Modifiers::none());
        cx.run_until_parked();
        draw(&mut cx);
        assert!(
            covered(&mut cx),
            "the reopened launcher steps the panes aside"
        );
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.tab_search
                    .update(cx, |input, cx| input.set_value("zzz", window, cx));
            })
        });
        redraw_until(&mut cx, |cx| !ws.read_with(cx, |ws, _| ws.popups_open()));
        assert!(
            !covered(&mut cx),
            "the prune that clears the set steps the panes back in"
        );
    }

    /// The frame a prune empties the set in was built with the entry
    /// there, so its own paint cannot redraw the tooltips back in: the
    /// prune announces itself before the next frame, and the app
    /// repaints without anything else happening. The entry is staged the
    /// way a trigger that stopped drawing leaves it — collected popover
    /// state drops without a close to announce — so the only notify in
    /// the frame is the prune's own. (The redraw loop draws either way;
    /// the notify is what makes a real app redraw.)
    #[gpui_kit::test]
    fn a_prune_that_clears_the_launcher_set_repaints_on_its_own(cx: &mut TestAppContext) {
        use std::cell::Cell;
        use std::rc::Rc;

        use super::super::super::render::tests::drawn_workspace;

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-launcher-repaint-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let (ws, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), scratch.0.clone()), 1280., 1.);
        cx.update(|_, cx| {
            remote::load(
                Some(scratch.0.join("settings.json")),
                Some(scratch.0.join("remote")),
                false,
                cx,
            )
        });
        let saved = SavedMachine::over_ssh(&SshAddress::parse("ssh://me@box").unwrap());
        let fingerprint = saved.fingerprint.clone();
        let (follower, _peer) = relay_pair();
        cx.update(|_, cx| {
            remote::serve_machine(saved, follower, &pi_rpc::remote::plain::hello(), vec![], cx)
        });
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx)));
        draw(&mut cx);

        // The search matches nothing, so the machine's row leaves with
        // its section: the only watcher of the set left is the
        // accordion's prune canvas.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.tab_search
                    .update(cx, |input, cx| input.set_value("zzz", window, cx));
            })
        });
        cx.run_until_parked();
        draw(&mut cx);
        assert!(
            cx.debug_bounds("machine-launcher-0").is_none(),
            "the machine's row left with its section"
        );

        // A stale entry, as a launcher whose trigger stopped drawing
        // leaves behind: collected popover state drops without a close
        // to announce, and only the prune can forget it. Kept alive
        // past the update: the notify it observes is an effect, flushed
        // when the update ends.
        let notified = Rc::new(Cell::new(0usize));
        let seen = notified.clone();
        let mut subscriptions = Vec::new();
        cx.update(|_, cx| {
            subscriptions.push(cx.observe(&ws, move |_, _| seen.set(seen.get() + 1)));
        });
        cx.update(|_, cx| {
            ws.update(cx, |ws, _| {
                ws.machine_launchers_open.insert(fingerprint.clone());
            })
        });
        assert!(
            ws.read_with(&cx, |ws, _| ws.popups_open()),
            "the stale launcher entry keeps popups_open true"
        );

        // The prune empties the set at paint, and announces itself: the
        // app repaints with nothing else happening.
        let settled = notified.get();
        redraw_until(&mut cx, |_cx| notified.get() > settled);
        assert!(
            !ws.read_with(&cx, |ws, _| ws.popups_open()),
            "the prune clears the set"
        );
    }
}

#[cfg(all(test, unix))]
mod tests {
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::{TestAppContext, VisualTestContext};
    use pi_rpc::remote::relay::SessionInfo;

    // Not a glob: GPUI exports a `test` attribute that would shadow `#[test]`.
    use gentle_core::remote_tab_close::RemoteTabClose;

    use super::super::super::remote_close;
    use super::super::super::render::tests::drawn_workspace;
    use super::super::super::{Space, Tab, TabState};
    use super::{Placement, SavedMachine, SessionRef, remote};
    use crate::features::workspaces::{SavedPane, SavedTab};
    use crate::shared::pane::{PaneKind, PaneTree, SplitAxis};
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
                    agent: None,
                }),
                pinned: false,
                focused: 0,
                stamps: Default::default(),
            }),
        }
    }

    /// Issue #586 (review): each pane of a split tab answers for itself. One
    /// listed as failed before its tab was built shows no success for a run
    /// of it that arrives late; the other, which finished well, still does.
    #[gpui_kit::test]
    fn a_failed_agents_unseen_run_counts_as_no_success(cx: &mut TestAppContext) {
        use gentle_core::tab_attention::TabStatus;

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-failed-unseen-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let root = scratch.0.join("app");
        std::fs::create_dir_all(&root).unwrap();
        let mut space = Space::new("app".into(), root.clone());
        let mut tab = served_tab(1, "broken", &root);
        if let (TabState::Unbuilt(saved), TabState::Unbuilt(other)) =
            (&mut tab.state, served_tab(2, "fine", &root).state)
        {
            saved.layout = PaneTree::Split {
                axis: SplitAxis::Horizontal,
                ratio: 0.5,
                first: Box::new(saved.layout.clone()),
                second: Box::new(other.layout),
            };
        }
        space.tabs.push(tab);
        // The tabs keep their session views without starting an agent.
        cx.update(|cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ))
        });
        let (workspace, mut cx) = drawn_workspace(cx, space, 1280., 1.);
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        cx.update(|_, cx| remote::load(Some(store), Some(dir), false, cx));
        let broken = |id: &str| SessionInfo {
            activity: Some(pi_rpc::remote::relay::Activity::Error),
            error: Some("boom".into()),
            ..listed(id, &root)
        };
        let sessions = vec![broken("broken"), listed("fine", &root)];
        cx.update(|_, cx| remote::serve_this_machine(recorded().0, sessions, cx));
        let agent = |served: &str, cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                workspace.update(cx, |ws, cx| {
                    ws.ensure_tab_built(0, 0, window, cx);
                    let agents = ws.spaces[0].tabs[0].leaves().into_iter();
                    agents
                        .filter_map(|id| ws.pane_agent(id, cx))
                        .find(|agent| agent.read(cx).served() == Some(served))
                        .unwrap()
                })
            })
        };
        for (served, want) in [
            ("broken", (0, None)),
            ("fine", (1, Some(TabStatus::DoneUnseen))),
        ] {
            let agent = agent(served, &mut cx);
            cx.update(|window, cx| {
                agent.update(cx, |agent, cx| {
                    let run = ["agent_start", "agent_settled"]
                        .map(|kind| pi_rpc::Incoming::Event(serde_json::json!({ "type": kind })));
                    agent.handle_batch(run, window, cx)
                })
            });
            cx.run_until_parked();
            let seen = workspace.read_with(&cx, |ws, cx| {
                (
                    ws.space_activity(0, &ws.detached_sessions(cx), cx).done,
                    ws.strip_status(&ws.spaces[0].tabs[0], cx),
                )
            });
            assert_eq!(seen, want, "{served} finished");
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

    /// A machine's connection whose other end the test writes to, as the
    /// machine's server: what a `sessions` message arrives on.
    fn server_side() -> (pi_rpc::remote::Connection, pi_rpc::remote::Connection) {
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        (
            pi_rpc::remote::Connection::plain(pi_rpc::remote::Stream::Unix(ours), "here".into())
                .unwrap(),
            pi_rpc::remote::Connection::plain(pi_rpc::remote::Stream::Unix(theirs), "app".into())
                .unwrap(),
        )
    }

    /// Nothing that lets go of a session (`close` or `detach`) was sent.
    fn lets_go_nothing(received: &std::sync::mpsc::Receiver<serde_json::Value>) {
        while let Ok(message) = received.try_recv() {
            assert!(
                !matches!(message["type"].as_str(), Some("close" | "detach")),
                "the tab let go of its session: {message}"
            );
        }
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
        assert!(
            !cx.update(|window, cx| window.has_active_dialog(cx)),
            "a server that offers undo is never asked about"
        );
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
    /// closing its tab asks first, and "End it" sends the plain close.
    #[gpui_kit::test]
    fn closing_a_tab_of_a_server_without_undo_asks_and_ends_it_plainly(cx: &mut TestAppContext) {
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
        assert!(
            cx.update(|window, cx| window.has_active_dialog(cx)),
            "a server without undo asks before closing"
        );
        answer_close(&workspace, &mut cx, RemoteTabClose::End, false);
        assert_eq!(
            let_go(&received),
            serde_json::json!({"type": "close", "session": "far"})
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

    /// Answer the question with `answer` for the workspace's first tab.
    fn answer_close(
        workspace: &gpui::Entity<super::super::super::Workspace>,
        cx: &mut gpui_kit::VisualTestContext,
        answer: RemoteTabClose,
        remember: bool,
    ) {
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let id = ws.spaces[0].tabs[0].id;
                ws.answer_remote_tab_close(0, id, answer, remember, window, cx);
            })
        });
    }

    /// "End it": a paired machine that doesn't offer undo gets a plain
    /// close, the same one a detached row's × sends.
    #[gpui_kit::test]
    fn ending_a_paired_machines_tab_sends_its_close_without_undo(cx: &mut TestAppContext) {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-paired-end-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let hello = serde_json::json!({"type": "hello", "version": 1});
        let (workspace, mut cx, at, received) = paired_session(cx, &scratch, &hello);
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.on_open_remote_session(&remote::OpenSession(at), window, cx);
                let index = ws.spaces[0].active;
                ws.close_tab(index, window, cx);
            })
        });
        assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
        answer_close(&workspace, &mut cx, RemoteTabClose::End, false);
        assert_eq!(
            let_go(&received),
            serde_json::json!({"type": "close", "session": "far"})
        );
        assert_eq!(
            cx.update(|_, cx| workspace.read(cx).spaces[0].tabs.len()),
            0,
            "the tab closes once the agent is told"
        );
    }

    /// "End it": a paired machine that offers the undo window gets the same
    /// undoable close a server tab does.
    #[gpui_kit::test]
    fn ending_a_paired_machines_tab_sends_its_close_with_undo_when_offered(
        cx: &mut TestAppContext,
    ) {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-paired-undo-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let hello = serde_json::json!({"type": "hello", "version": 1, "closeUndo": true});
        let (workspace, mut cx, at, received) = paired_session(cx, &scratch, &hello);
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.on_open_remote_session(&remote::OpenSession(at), window, cx);
                let index = ws.spaces[0].active;
                ws.close_tab(index, window, cx);
            })
        });
        assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
        answer_close(&workspace, &mut cx, RemoteTabClose::End, false);
        assert_eq!(
            let_go(&received),
            serde_json::json!({"type": "close", "session": "far", "undo": 300})
        );
    }

    /// "Leave it running": nothing is sent to the machine, and the tab
    /// closes leaving its session detached.
    #[gpui_kit::test]
    fn leaving_a_paired_machines_tab_sends_no_close(cx: &mut TestAppContext) {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-paired-leave-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let hello = serde_json::json!({"type": "hello", "version": 1});
        let (workspace, mut cx, at, received) = paired_session(cx, &scratch, &hello);
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.on_open_remote_session(&remote::OpenSession(at), window, cx);
                let index = ws.spaces[0].active;
                ws.close_tab(index, window, cx);
            })
        });
        assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
        answer_close(&workspace, &mut cx, RemoteTabClose::Leave, false);
        assert_eq!(
            let_go(&received),
            serde_json::json!({"type": "detach", "session": "far"})
        );
        assert_eq!(
            cx.update(|_, cx| workspace.read(cx).spaces[0].tabs.len()),
            0,
            "the tab still closes"
        );
    }

    /// A remembered answer skips the question and does what it says, for
    /// both ending and leaving.
    #[gpui_kit::test]
    fn a_remembered_answer_skips_the_question(cx: &mut TestAppContext) {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-paired-remember-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let hello = serde_json::json!({"type": "hello", "version": 1});
        let (workspace, mut cx, at, received) = paired_session(cx, &scratch, &hello);
        cx.update(|_, cx| {
            cx.set_global(remote_close::Choice(RemoteTabClose::End));
        });
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.on_open_remote_session(&remote::OpenSession(at.clone()), window, cx);
                let index = ws.spaces[0].active;
                ws.close_tab(index, window, cx);
            })
        });
        assert!(
            !cx.update(|window, cx| window.has_active_dialog(cx)),
            "a remembered answer asks nothing"
        );
        assert_eq!(
            let_go(&received),
            serde_json::json!({"type": "close", "session": "far"})
        );
        // Its detach follows the close; consume it before the next tab.
        assert_eq!(
            let_go(&received),
            serde_json::json!({"type": "detach", "session": "far"})
        );

        cx.update(|_, cx| {
            cx.set_global(remote_close::Choice(RemoteTabClose::Leave));
        });
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.on_open_remote_session(&remote::OpenSession(at), window, cx);
                let index = ws.spaces[0].active;
                ws.close_tab(index, window, cx);
            })
        });
        assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
        assert_eq!(
            let_go(&received),
            serde_json::json!({"type": "detach", "session": "far"})
        );
    }

    /// Cancel (also Escape) keeps the tab and sends nothing.
    #[gpui_kit::test]
    fn cancelling_the_question_keeps_the_tab(cx: &mut TestAppContext) {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-paired-cancel-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let hello = serde_json::json!({"type": "hello", "version": 1});
        let (workspace, mut cx, at, received) = paired_session(cx, &scratch, &hello);
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.on_open_remote_session(&remote::OpenSession(at), window, cx);
                let index = ws.spaces[0].active;
                ws.close_tab(index, window, cx);
            })
        });
        assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
        cx.update(|window, cx| window.close_dialog(cx));
        assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
        assert_eq!(
            cx.update(|_, cx| workspace.read(cx).spaces[0].tabs.len()),
            1,
            "the tab stays"
        );
        lets_go_nothing(&received);
    }

    /// A tab of this app's own server keeps its undoable close and is never
    /// asked about.
    #[gpui_kit::test]
    fn closing_a_served_tabs_tab_never_asks(cx: &mut TestAppContext) {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-served-no-ask-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let root = scratch.0.join("app");
        std::fs::create_dir_all(&root).unwrap();
        let mut space = Space::new("app".into(), root.clone());
        space.tabs.push(served_tab(1, "closed", &root));
        cx.update(|cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ))
        });
        let (workspace, mut cx) = drawn_workspace(cx, space, 1280., 1.);
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        cx.update(|_, cx| remote::load(Some(store), Some(dir), false, cx));
        let (connection, received) = recorded();
        let sessions = vec![listed("closed", &root)];
        cx.update(|_, cx| remote::serve_this_machine(connection, sessions, cx));
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.ensure_tab_built(0, 0, window, cx);
                ws.close_tab(0, window, cx);
            })
        });
        assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
        assert_eq!(
            let_go(&received),
            serde_json::json!({"type": "close", "session": "closed", "undo": 300})
        );
    }

    /// A paired machine (reached neither over SSH nor the tailnet), which
    /// answers `hello` as its pairing host does, and its session `far` in a
    /// workspace rooted in `root`.
    fn paired_session(
        cx: &mut TestAppContext,
        scratch: &Scratch,
        hello: &serde_json::Value,
    ) -> (
        gpui::Entity<super::super::super::Workspace>,
        gpui_kit::VisualTestContext,
        SessionRef,
        std::sync::mpsc::Receiver<serde_json::Value>,
    ) {
        let root = scratch.0.join("app");
        std::fs::create_dir_all(&root).unwrap();
        let (workspace, mut cx) = drawn_workspace(cx, Space::new("app".into(), root), 1280., 1.);
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        cx.update(|_, cx| remote::load(Some(store), Some(dir), false, cx));
        let saved = SavedMachine {
            name: "mac".into(),
            host: "127.0.0.1".into(),
            port: 1,
            fingerprint: "SHA256:mac".into(),
        };
        let at = SessionRef {
            machine: saved.fingerprint.clone(),
            machine_name: saved.name.clone(),
            session: "far".into(),
            title: "far".into(),
        };
        let (connection, received) = recorded();
        let sessions = vec![SessionInfo::named("far", "far")];
        cx.update(|_, cx| remote::serve_machine(saved, connection, hello, sessions, cx));
        (workspace, cx, at, received)
    }

    /// A paired machine's tab asks before closing: nothing is sent today, so
    /// the person chooses to end the agent there or leave it running.
    #[gpui_kit::test]
    fn closing_a_paired_machines_tab_asks_before_ending_or_leaving_it(cx: &mut TestAppContext) {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-paired-ask-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let hello = serde_json::json!({"type": "hello", "version": 1});
        let (workspace, mut cx, at, received) = paired_session(cx, &scratch, &hello);
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.on_open_remote_session(&remote::OpenSession(at), window, cx);
                let index = ws.spaces[0].active;
                ws.close_tab(index, window, cx);
            })
        });
        assert!(
            cx.update(|window, cx| window.has_active_dialog(cx)),
            "the tab asks before closing"
        );
        lets_go_nothing(&received);
        assert_eq!(
            cx.update(|_, cx| workspace.read(cx).spaces[0].tabs.len()),
            1,
            "the tab waits for the answer"
        );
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
                let index = ws.push_space(Some("other".into()), other.clone(), cx);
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

    /// A workspace created behind the grouped freeze joins the section
    /// its agents put it in, not always Idle: a detached session
    /// already running in the folder the workspace is rooted at lists
    /// under it, so the frozen sections hold it where the fresh ones
    /// would draw it — Working — instead of saying Idle until the
    /// pointer leaves.
    #[gpui_kit::test]
    fn a_workspace_created_behind_the_freeze_joins_its_agents_section(cx: &mut TestAppContext) {
        use gentle_core::workspace_groups::{GroupStatus, WorkspaceGroupBy};

        use crate::features::workspace::workspace_group;
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-fresh-section-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let root = scratch.0.join("app");
        let other = scratch.0.join("other");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("calm".into(), root.clone()), 1280., 1.);
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        cx.update(|_, cx| remote::load(Some(store), Some(dir), false, cx));
        let (here, _) = recorded();
        // A working session no tab holds, running in "other" — the
        // folder the new workspace is about to be rooted at.
        let mut working = listed("runs", &other);
        working.activity = Some(pi_rpc::remote::relay::Activity::Working);
        cx.update(|_, cx| remote::serve_this_machine(here, vec![working], cx));
        cx.update(|_, cx| cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status)));
        let drawn = |cx: &mut gpui_kit::VisualTestContext| {
            workspace.update(cx, |ws, cx| {
                let products = ws.fresh_workspace_products(cx);
                ws.drawn_group_sections(&products, cx)
                    .iter()
                    .map(|section| {
                        (
                            section.status,
                            section
                                .spaces
                                .iter()
                                .map(|&index| ws.spaces[index].name.to_string())
                                .collect::<Vec<_>>(),
                        )
                    })
                    .collect::<Vec<_>>()
            })
        };
        // The pointer over the sidebar freezes the sections as drawn:
        // the working session lists under no workspace yet, so only
        // "calm" rests.
        cx.update(|_, cx| workspace.update(cx, |ws, cx| ws.workspace_order_hover(true, cx)));
        assert_eq!(
            drawn(&mut cx),
            vec![(GroupStatus::Idle, vec!["calm".to_string()])]
        );
        // A workspace is created in "other": the session lists under it
        // now, working, so the frozen sections hold it in Working — the
        // section the fresh ones would draw it in — not Idle.
        workspace.update(&mut cx, |ws, cx| {
            ws.push_space(Some("fresh".into()), other.clone(), cx);
        });
        assert_eq!(
            drawn(&mut cx),
            vec![
                (GroupStatus::Working, vec!["fresh".to_string()]),
                (GroupStatus::Idle, vec!["calm".to_string()]),
            ],
            "the new workspace joins the section its agents put it in"
        );
        // Leaving applies the fresh sections: the same ones.
        cx.update(|_, cx| workspace.update(cx, |ws, cx| ws.workspace_order_hover(false, cx)));
        assert_eq!(
            drawn(&mut cx),
            vec![
                (GroupStatus::Working, vec!["fresh".to_string()]),
                (GroupStatus::Idle, vec!["calm".to_string()]),
            ],
            "leaving applies the fresh sections"
        );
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
                let index = ws.push_space(Some("other".into()), other.clone(), cx);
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
                    agent: None,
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

    /// A diff of another machine's repository (a remote tab's change or
    /// commit file) opens as a read-only pane whose content came through
    /// that machine's execs. No path of this computer's keys it, so it never
    /// stands for a file here: it isn't saved (to come back as one), and
    /// splitting it opens nothing. While it is focused, the sidebar's Git
    /// stays on that machine (one in the list).
    #[gpui_kit::test]
    fn a_remote_diff_opens_as_a_pane_of_that_machines_repository(cx: &mut TestAppContext) {
        use super::super::super::SplitAxis;
        use crate::features::files::FileView;
        use crate::features::git;

        let Some(repo) = git::tests::stat_dirty_repo("remote-diff-pane") else {
            return;
        };
        cx.executor().allow_parking();
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-remote-diff-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let root = scratch.0.join("app");
        std::fs::create_dir_all(&root).unwrap();
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), root.clone()), 1280., 1.);
        let there =
            std::path::PathBuf::from(format!("/gs-pane-nowhere-{}/app", std::process::id()));
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        let saved = SavedMachine::over_ssh(&SshAddress::parse("me@far").unwrap());
        let at = SessionRef {
            machine: saved.fingerprint.clone(),
            machine_name: saved.name.clone(),
            session: "far".into(),
            title: "far".into(),
        };
        let (connection, _) = recorded();
        let (played, heard) = git::tests::connection_at(&there, repo.path());
        let hello = serde_json::json!({"type": "hello", "version": 1, "exec": true});
        let folder = cx.update(|window, cx| {
            crate::features::files::init(cx);
            remote::load(Some(store), Some(dir), false, cx);
            remote::serve_machine(saved, connection, &hello, vec![listed("far", &there)], cx);
            remote::run_over(&at.machine, played, cx);
            let tree = gpui_kit::AppContext::new(cx, |cx| {
                crate::features::files::FileTreeView::new(root.clone(), window, cx)
            });
            workspace.update(cx, |ws, cx| ws.set_sidebar(tree, window, cx));
            remote::session_folder(&at, cx).unwrap()
        });
        let before = workspace.read_with(&cx, |ws, _| ws.panes.len());

        let open = remote::OpenDiff {
            root: folder.clone(),
            path: "edit.txt".into(),
            commit: None,
        };
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| ws.on_open_machine_diff(&open, window, cx))
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.run_until_parked();
        let pane = workspace.read_with(&cx, |ws, cx| {
            assert_eq!(ws.panes.len(), before + 1);
            let id = ws.focused_pane().unwrap();
            let pane = &ws.panes[&id];
            assert_eq!(pane.item.kind, PaneKind::File);
            assert_eq!(pane.path, None, "keyed by a path of this computer's");
            let view = pane.item.view.clone().downcast::<FileView>().unwrap();
            assert_eq!(view.read(cx).machine_folder(), Some(&folder));
            assert_eq!(ws.pane_title(id), "edit.txt · diff");
            assert!(ws.saved_pane(id, cx).is_none(), "saved to reopen here");
            assert_eq!(ws.focused_remote_git(cx), Some(Ok(folder.clone())));
            let tree = ws.sidebar.clone().unwrap();
            assert_eq!(tree.read(cx).remote_git(), Some(&folder));
            id
        });
        let asked: Vec<_> = heard
            .lock()
            .unwrap()
            .iter()
            .map(|e| e["argv"].clone())
            .collect();
        assert!(
            asked.contains(&serde_json::json!([
                "git",
                "-c",
                "core.fsmonitor=false",
                "diff",
                "--no-color",
                "--no-ext-diff",
                "HEAD",
                "--",
                "edit.txt"
            ])),
            "{asked:?}"
        );

        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.split(SplitAxis::Horizontal, None, false, window, cx)
            })
        });
        workspace.read_with(&cx, |ws, _| {
            assert_eq!(ws.panes.len(), before + 1, "split into a pane here");
            assert_eq!(ws.focused_pane(), Some(pane));
        });
        let _ = std::fs::remove_dir_all(repo.path());
    }

    /// A tab following a session of a machine whose server reads its files
    /// lists that machine's folder in the sidebar's Files, every listing
    /// asked there, with no reason in its place. A file opened from the
    /// sidebar (its action dispatched from there) reaches the workspace as
    /// a read-only pane of that machine's folder, as a change's diff from
    /// Changes does; while one is focused, Files and Git stay on that
    /// machine, and once the machine is removed nothing points at it.
    #[gpui_kit::test]
    fn a_remote_tabs_files_list_its_machines_folder_and_open_read_only(cx: &mut TestAppContext) {
        use crate::features::files::FileView;
        use crate::features::git;
        use std::path::{Path, PathBuf};

        let Some(repo) = git::tests::stat_dirty_repo("remote-files-pane") else {
            return;
        };
        cx.executor().allow_parking();
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-remote-files-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let root = scratch.0.join("app");
        std::fs::create_dir_all(&root).unwrap();
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), root.clone()), 1280., 1.);
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        let there = PathBuf::from(format!("/gs-files-nowhere-{}/app", std::process::id()));
        let saved = SavedMachine::over_ssh(&SshAddress::parse("me@far").unwrap());
        let fingerprint = saved.fingerprint.clone();
        let at = SessionRef {
            machine: saved.fingerprint.clone(),
            machine_name: saved.name.clone(),
            session: "far".into(),
            title: "far".into(),
        };
        let (connection, _) = recorded();
        let (played, heard) = git::tests::connection_at(&there, repo.path());
        let hello = serde_json::json!({"type": "hello", "version": 1,
            "exec": true, "engram": true, "files": true});
        let tree = cx.update(|window, cx| {
            crate::features::files::init(cx);
            remote::load(Some(store), Some(dir), false, cx);
            remote::serve_machine(saved, connection, &hello, vec![listed("far", &there)], cx);
            remote::run_over(&fingerprint, played, cx);
            let tree = gpui_kit::AppContext::new(cx, |cx| {
                crate::features::files::FileTreeView::new(root.clone(), window, cx)
            });
            workspace.update(cx, |ws, cx| {
                ws.set_sidebar(tree.clone(), window, cx);
                ws.sidebar_visible = true;
                ws.on_open_remote_session(&remote::OpenSession(at), window, cx)
            });
            let _ = window.draw(cx);
            tree
        });
        cx.run_until_parked();
        let folder = cx.update(|_, cx| {
            let tree = tree.read(cx);
            assert_eq!(tree.unavailable(), None);
            let folder = tree.files_there().cloned().expect("lists there");
            assert_eq!(folder.path(), there.as_path());
            folder
        });
        let asked = |kind: &str| -> Vec<serde_json::Value> {
            heard
                .lock()
                .unwrap()
                .iter()
                .filter(|m| m["type"] == kind)
                .map(|m| m["path"].clone())
                .collect()
        };
        assert!(
            asked("fs_list").contains(&serde_json::json!(there.to_string_lossy())),
            "{:?}",
            asked("fs_list")
        );

        // Opened from the sidebar: the action goes up from its Files.
        let before = workspace.read_with(&cx, |ws, _| ws.panes.len());
        let open = |cx: &mut gpui_kit::VisualTestContext, action: Box<dyn gpui_kit::Action>| {
            cx.update(|window, cx| {
                tree.update(cx, |tree, cx| tree.focus_files(window, cx));
                window.dispatch_action(action, cx);
            });
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };
        let file = remote::OpenFile {
            root: folder.clone(),
            path: there.join("edit.txt"),
        };
        open(&mut cx, Box::new(file));
        let pane = workspace.read_with(&cx, |ws, cx| {
            assert_eq!(ws.panes.len(), before + 1);
            let id = ws.focused_pane().unwrap();
            let pane = &ws.panes[&id];
            assert_eq!(pane.item.kind, PaneKind::File);
            assert_eq!(pane.path, None, "keyed by a path of this computer's");
            let view = pane.item.view.clone().downcast::<FileView>().unwrap();
            assert_eq!(view.read(cx).machine_folder(), Some(&folder));
            assert!(!view.read(cx).has_unsaved());
            assert_eq!(ws.pane_title(id), "edit.txt");
            assert!(ws.saved_pane(id, cx).is_none(), "saved to reopen here");
            assert_eq!(ws.focused_remote_files(cx), Some(folder.clone()));
            assert_eq!(ws.focused_remote_git(cx), Some(Ok(folder.clone())));
            id
        });
        assert!(
            asked("fs_read").contains(&serde_json::json!(there.join("edit.txt").to_string_lossy()))
        );
        assert!(!Path::new(&there).exists());

        // A change's diff, from Changes, reaches the workspace the same way.
        let diff = remote::OpenDiff {
            root: folder.clone(),
            path: "edit.txt".into(),
            commit: None,
        };
        cx.update(|window, cx| tree.update(cx, |tree, cx| tree.focus_changes(window, cx)));
        cx.update(|window, cx| window.dispatch_action(Box::new(diff), cx));
        cx.run_until_parked();
        workspace.read_with(&cx, |ws, cx| {
            let id = ws.focused_pane().unwrap();
            assert_eq!(id, pane, "the preview pane shows it instead");
            assert_eq!(ws.pane_title(id), "edit.txt · diff");
            assert_eq!(ws.panes[&id].machine_folder(cx), Some(folder.clone()));
        });

        // The machine removed: its pane no longer keeps anything on it.
        cx.update(|_, cx| remote::remove_machine(&fingerprint, cx));
        workspace.read_with(&cx, |ws, cx| {
            assert_eq!(ws.focused_remote_git(cx), None);
            assert_eq!(ws.focused_remote_files(cx), None);
        });
        let _ = std::fs::remove_dir_all(repo.path());
    }

    /// A remote tab with the sidebar on `root`, following session "far" of
    /// a machine whose server says `hello`, listed in `session` there and
    /// played over `here` for `there`; with the tree and the machine's key.
    fn remote_files_tab(
        cx: &mut TestAppContext,
        scratch: &Scratch,
        hello: serde_json::Value,
        (there, here, session): (&std::path::Path, &std::path::Path, &std::path::Path),
    ) -> (
        gpui_kit::Entity<super::super::super::Workspace>,
        gpui_kit::VisualTestContext,
        gpui_kit::Entity<crate::features::files::FileTreeView>,
        SessionRef,
    ) {
        use crate::features::git;
        let root = scratch.0.join("app");
        std::fs::create_dir_all(&root).unwrap();
        cx.executor().allow_parking();
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), root.clone()), 1280., 1.);
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        let saved = SavedMachine::over_ssh(&SshAddress::parse("me@far").unwrap());
        let at = SessionRef {
            machine: saved.fingerprint.clone(),
            machine_name: saved.name.clone(),
            session: "far".into(),
            title: "far".into(),
        };
        let (connection, _) = recorded();
        let (played, _) = git::tests::connection_at(there, here);
        let tree = cx.update(|window, cx| {
            crate::features::files::init(cx);
            remote::load(Some(store), Some(dir), false, cx);
            let fingerprint = saved.fingerprint.clone();
            remote::serve_machine(saved, connection, &hello, vec![listed("far", session)], cx);
            remote::run_over(&fingerprint, played, cx);
            let tree = gpui_kit::AppContext::new(cx, |cx| {
                crate::features::files::FileTreeView::new(root.clone(), window, cx)
            });
            workspace.update(cx, |ws, cx| {
                ws.set_sidebar(tree.clone(), window, cx);
                ws.sidebar_visible = true;
                ws.on_open_remote_session(&remote::OpenSession(at.clone()), window, cx)
            });
            let _ = window.draw(cx);
            tree
        });
        cx.run_until_parked();
        (workspace, cx, tree, at)
    }

    /// Whether the window draws `selector` now.
    fn drawn(cx: &mut gpui_kit::VisualTestContext, selector: &'static str) -> bool {
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.debug_bounds(selector).is_some()
    }

    /// A tab following a session of a machine whose server reads its files
    /// but runs no git for this app lists that machine's folder in Files,
    /// with no reason over it; Git (Changes, Branches) says why it shows
    /// nothing, in words that don't say Files aren't available.
    #[gpui_kit::test]
    fn files_without_git_list_there_and_only_git_says_why(cx: &mut TestAppContext) {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-remote-files-only-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let here = scratch.0.join("there");
        std::fs::create_dir_all(&here).unwrap();
        std::fs::write(here.join("main.rs"), "x").unwrap();
        let there = std::path::PathBuf::from(format!("/gs-files-only-{}/app", std::process::id()));
        let hello = serde_json::json!({"type": "hello", "version": 1, "files": true});
        let (_workspace, mut cx, tree, at) =
            remote_files_tab(cx, &scratch, hello, (&there, &here, &there));
        cx.update(|_, cx| {
            let tree = tree.read(cx);
            assert_eq!(
                tree.files_there().map(|folder| folder.to_path_buf()),
                Some(there.clone())
            );
            assert_eq!(tree.remote_git(), None);
            assert_eq!(
                tree.unavailable(),
                Some(remote::files_only(&at.machine_name, cx).as_str())
            );
        });
        assert!(drawn(&mut cx, "file-tree-row-main.rs"), "Files list there");
        assert!(
            !drawn(&mut cx, "file-tree-unavailable"),
            "no reason over them"
        );
        cx.update(|window, cx| {
            tree.update(cx, |tree, cx| tree.select_sidebar_tool(true, window, cx))
        });
        assert!(drawn(&mut cx, "file-tree-unavailable"), "Git says why");
    }

    /// With a pane of another machine focused, the Files header and ⌘O open
    /// that machine's explorer, from the folder the tab shows there; a
    /// folder picked in it shows in that tab's Files and Git (Changes,
    /// Branches, history), on that machine. A tab of this computer opens
    /// this computer's explorer; back on the remote tab, the folder picked
    /// holds, and a new tab of the same session shows its own folder again.
    #[gpui_kit::test]
    fn browsing_a_remote_tab_shows_the_folder_picked_in_its_files_and_git(cx: &mut TestAppContext) {
        use crate::features::git;
        use pi_rpc::remote::relay::FolderEntry;
        use std::path::{Path, PathBuf};
        use std::sync::{Arc, Mutex};

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-remote-browse-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let here = scratch.0.join("there");
        std::fs::create_dir_all(here.join("sub")).unwrap();
        std::fs::write(here.join("main.rs"), "x").unwrap();
        std::fs::write(here.join("sub/picked.rs"), "x").unwrap();
        let there = PathBuf::from(format!("/gs-browse-{}/app", std::process::id()));
        let picked = there.join("sub");
        let hello = serde_json::json!({"type": "hello", "version": 1,
            "exec": true, "files": true});
        let (workspace, mut cx, tree, at) =
            remote_files_tab(cx, &scratch, hello.clone(), (&there, &here, &there));
        let remote_tab = workspace.read_with(&cx, |ws, _| ws.tab().unwrap().id);

        // The machine answers `browse`: `sub` in the tab's folder, nothing
        // further down; every folder asked is heard.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let ours = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (theirs, _) = listener.accept().unwrap();
        let ours =
            pi_rpc::remote::Connection::plain(pi_rpc::remote::Stream::Tcp(ours), "far".into())
                .unwrap();
        let theirs =
            pi_rpc::remote::Connection::plain(pi_rpc::remote::Stream::Tcp(theirs), "app".into())
                .unwrap();
        let browsed: Arc<Mutex<Vec<String>>> = Arc::default();
        {
            let (browsed, there) = (browsed.clone(), there.clone());
            std::thread::spawn(move || {
                let incoming = theirs.incoming();
                while let Ok(message) = incoming.recv_blocking() {
                    if message["type"] != "browse" {
                        continue;
                    }
                    let path = message["path"].as_str().unwrap_or_default().to_string();
                    let entries = match Path::new(&path) == there {
                        true => vec![FolderEntry {
                            name: "sub".into(),
                            dir: true,
                            repo: false,
                        }],
                        false => Vec::new(),
                    };
                    browsed.lock().unwrap().push(path.clone());
                    let id = message["id"].as_str().unwrap_or_default();
                    let _ = theirs.send(&pi_rpc::remote::relay::folder(id, &path, &entries));
                }
            });
        }
        cx.update(|_, cx| {
            remote::reconnect(&at.machine, Some(ours), &hello, cx);
            remote::run_over(&at.machine, git::tests::connection_at(&there, &here).0, cx);
        });
        let until = |cx: &mut gpui_kit::VisualTestContext,
                     what: &str,
                     ready: &dyn Fn(&mut gpui_kit::VisualTestContext) -> bool| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !ready(cx) {
                assert!(std::time::Instant::now() < deadline, "{what}");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        let click = |cx: &mut gpui_kit::VisualTestContext, selector: &'static str| {
            assert!(drawn(cx, selector), "{selector}");
            let at = cx.debug_bounds(selector).unwrap().center();
            cx.simulate_click(at, gpui_kit::Modifiers::none());
            cx.run_until_parked();
        };
        let explorer = |cx: &mut gpui_kit::VisualTestContext| {
            workspace.read_with(cx, |ws, _| {
                matches!(
                    ws.overlay,
                    Some((super::super::super::Overlay::Explorer(_), _))
                )
            })
        };
        let close = |cx: &mut gpui_kit::VisualTestContext| {
            cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.close_overlay(window, cx)));
            cx.run_until_parked();
        };
        // ⌘O's handler, whatever pane holds the keyboard.
        let cmd_o = |cx: &mut gpui_kit::VisualTestContext| {
            cx.update(|window, cx| {
                workspace.update(cx, |ws, cx| {
                    ws.on_open_explorer(&super::super::super::OpenExplorer, window, cx)
                })
            });
            cx.run_until_parked();
        };
        let there_text = there.to_string_lossy().into_owned();
        // The header asks the app for a folder, as `app::integration` wires it.
        let _choose = cx.update(|window, cx| {
            let target = workspace.downgrade();
            window.subscribe(
                &tree,
                cx,
                move |_, event: &crate::features::files::FileTreeEvent, window, cx| {
                    if let crate::features::files::FileTreeEvent::ChooseFolder = event {
                        let _ = target.update(cx, |ws, cx| ws.choose_root(window, cx));
                    }
                },
            )
        });

        // The Files header: that machine's explorer, from the tab's folder.
        click(&mut cx, "file-tree-change-folder");
        assert!(explorer(&mut cx), "the header opens an explorer");
        assert!(drawn(&mut cx, "explorer-machine"), "of that machine");
        assert!(drawn(&mut cx, "explorer-show-in-tab"), "for this tab");
        until(&mut cx, "the header's explorer browses there", &|_| {
            browsed.lock().unwrap().first() == Some(&there_text)
        });
        close(&mut cx);

        // ⌘O: the same; a folder picked there shows in the tab.
        cmd_o(&mut cx);
        assert!(explorer(&mut cx), "⌘O opens an explorer");
        assert!(drawn(&mut cx, "explorer-machine"), "of that machine");
        until(&mut cx, "⌘O's explorer lists the tab's folder", &|cx| {
            browsed.lock().unwrap().len() == 2 && drawn(cx, "explorer-row-0")
        });
        assert_eq!(
            browsed.lock().unwrap()[1],
            there_text,
            "from the tab's folder"
        );
        cx.simulate_keystrokes("enter");
        let picked_text = picked.to_string_lossy().into_owned();
        until(&mut cx, "the explorer goes into sub", &|cx| {
            browsed.lock().unwrap().last() == Some(&picked_text) && !drawn(cx, "explorer-row-0")
        });
        click(&mut cx, "explorer-show-in-tab");
        assert!(!explorer(&mut cx), "picking closes the explorer");
        until(&mut cx, "Files list the folder picked", &|cx| {
            drawn(cx, "file-tree-row-picked.rs")
        });
        let shown = |cx: &mut gpui_kit::VisualTestContext| {
            cx.update(|_, cx| {
                let tree = tree.read(cx);
                let files = tree.files_there().cloned();
                let machine = files
                    .as_ref()
                    .and_then(|folder| folder.machine().map(|m| m.fingerprint().to_string()));
                (files.map(|folder| folder.to_path_buf()), machine)
            })
        };
        assert_eq!(
            shown(&mut cx),
            (Some(picked.clone()), Some(at.machine.clone())),
            "Files: the folder picked, on that machine"
        );
        cx.update(|_, cx| {
            let tree = tree.read(cx);
            assert_eq!(
                tree.remote_git(),
                tree.files_there(),
                "Changes and Branches too"
            );
            assert_eq!(tree.unavailable(), None);
            let history = workspace.read(cx).history_folder(cx);
            assert_eq!(history.path(), picked.as_path(), "and the history");
            assert!(history.is_remote());
        });

        // A tab of this computer: this computer's explorer and Files.
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.open_tab(PaneKind::Terminal, here.clone(), None, None, window, cx)
            })
        });
        cmd_o(&mut cx);
        assert!(explorer(&mut cx), "⌘O opens an explorer");
        assert!(!drawn(&mut cx, "explorer-machine"), "this computer's");
        assert!(!drawn(&mut cx, "explorer-show-in-tab"));
        close(&mut cx);
        assert_eq!(shown(&mut cx), (None, None), "Files list this computer");

        // Back on the remote tab: the folder picked holds.
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let index = ws
                    .space()
                    .unwrap()
                    .tabs
                    .iter()
                    .position(|t| t.id == remote_tab);
                ws.activate(index.unwrap(), window, cx)
            })
        });
        until(&mut cx, "back on the folder picked", &|cx| {
            drawn(cx, "file-tree-row-picked.rs")
        });
        assert_eq!(shown(&mut cx).0, Some(picked.clone()));

        // Closed, the session opened again: its own folder. Leaving it
        // running keeps it listed there, as this test needs to reopen it.
        cx.update(|_, cx| {
            cx.set_global(remote_close::Choice(RemoteTabClose::Leave));
        });
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.close_tab_by_id(remote_tab, window, cx);
                ws.on_open_remote_session(&remote::OpenSession(at.clone()), window, cx)
            })
        });
        until(&mut cx, "a new tab lists its own folder", &|cx| {
            drawn(cx, "file-tree-row-main.rs")
        });
        assert_eq!(shown(&mut cx).0, Some(there.clone()));
    }

    /// A diff of the repository a remote tab's session works in, focused,
    /// keeps Files on the session's folder there, as the tab shows it: the
    /// repository's root, above it, doesn't re-root them.
    #[gpui_kit::test]
    fn a_remote_diff_keeps_files_on_the_tabs_folder(cx: &mut TestAppContext) {
        use crate::features::git;
        let Some(repo) = git::tests::stat_dirty_repo("remote-diff-files") else {
            return;
        };
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-remote-diff-files-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(repo.path().join("sub/inner")).unwrap();
        let there = std::path::PathBuf::from(format!("/gs-diff-files-{}/app", std::process::id()));
        let sub = there.join("sub");
        let hello = serde_json::json!({"type": "hello", "version": 1, "exec": true, "files": true});
        let (workspace, mut cx, tree, _) =
            remote_files_tab(cx, &scratch, hello, (&there, repo.path(), &sub));
        let folder = cx.update(|_, cx| tree.read(cx).files_there().cloned().expect("lists there"));
        assert_eq!(folder.path(), sub.as_path());

        let diff = remote::OpenDiff {
            root: folder.at(&there),
            path: "edit.txt".into(),
            commit: None,
        };
        cx.update(|window, cx| tree.update(cx, |tree, cx| tree.focus_changes(window, cx)));
        cx.update(|window, cx| window.dispatch_action(Box::new(diff), cx));
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.run_until_parked();
        workspace.read_with(&cx, |ws, cx| {
            let id = ws.focused_pane().unwrap();
            assert_eq!(ws.pane_title(id), "edit.txt · diff");
            assert_eq!(ws.focused_remote_files(cx), Some(folder.clone()));
        });
        cx.update(|_, cx| assert_eq!(tree.read(cx).files_there(), Some(&folder)));
        let _ = std::fs::remove_dir_all(repo.path());
    }

    /// A diff or a file of a remote tab's machine, focused, keeps the docked
    /// Memory and the Memory screen on that machine's Engram for the tab's
    /// session folder there, as its agent's pane does, with no reason over
    /// it; a tab here still reads this computer's.
    #[gpui_kit::test]
    fn a_remote_diff_or_file_keeps_memory_on_its_machine(cx: &mut TestAppContext) {
        use super::super::super::Overlay;
        use crate::features::git::Folder;
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-remote-diff-memory-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let root = scratch.0.join("app");
        std::fs::create_dir_all(&root).unwrap();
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
                    title: Some("here".into()),
                    served: None,
                    agent: None,
                }),
                pinned: false,
                focused: 0,
                stamps: Default::default(),
            }),
        });
        cx.update(|cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ))
        });
        let (workspace, mut cx) = drawn_workspace(cx, space, 1280., 1.);
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        let there = std::path::PathBuf::from(format!("/gs-diff-memory-{}/app", std::process::id()));
        let saved = SavedMachine::over_ssh(&SshAddress::parse("me@far").unwrap());
        let at = SessionRef {
            machine: saved.fingerprint.clone(),
            machine_name: saved.name.clone(),
            session: "far".into(),
            title: "far".into(),
        };
        let (connection, _) = recorded();
        let hello = serde_json::json!({"type": "hello", "version": 1,
            "exec": true, "engram": true, "files": true});
        let (engram, files) = cx.update(|window, cx| {
            crate::features::files::init(cx);
            remote::load(Some(store), Some(dir), false, cx);
            remote::serve_machine(saved, connection, &hello, vec![listed("far", &there)], cx);
            let tree = gpui_kit::AppContext::new(cx, |cx| {
                crate::features::files::FileTreeView::new(root.clone(), window, cx)
            });
            workspace.update(cx, |ws, cx| {
                ws.set_sidebar(tree, window, cx);
                ws.activate(0, window, cx);
                ws.ensure_sidebar_memory(window, cx);
                let memory = ws.sidebar_memory.as_ref().unwrap().0.clone();
                memory.update(cx, |memory, _| memory.without_engram());
                ws.on_open_remote_session(&remote::OpenSession(at.clone()), window, cx);
            });
            (
                remote::engram_folder(&at, cx).unwrap(),
                remote::files_folder(&at, cx).unwrap(),
            )
        });
        let shown = |cx: &mut gpui_kit::VisualTestContext| {
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
            cx.update(|window, cx| {
                workspace.update(cx, |ws, cx| {
                    let memory = ws.sidebar_memory.as_ref().unwrap().0.read(cx);
                    let docked = (
                        memory.folder().clone(),
                        memory.unavailable().map(str::to_string),
                    );
                    ws.open_memory(None, Default::default(), window, cx);
                    let screen = match &ws.overlay {
                        Some((Overlay::Memory(view), _)) => Some(view.read(cx).folder().clone()),
                        _ => None,
                    };
                    ws.close_overlay(window, cx);
                    (docked, screen)
                })
            })
        };
        let on_machine = ((engram.clone(), None), Some(engram.clone()));
        assert_eq!(shown(&mut cx), on_machine, "its agent focused");

        let diff = remote::OpenDiff {
            root: engram.clone(),
            path: "edit.txt".into(),
            commit: None,
        };
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| ws.on_open_machine_diff(&diff, window, cx))
        });
        cx.run_until_parked();
        workspace.read_with(&cx, |ws, cx| {
            let id = ws.focused_pane().unwrap();
            assert_eq!(ws.pane_title(id), "edit.txt · diff");
            assert_eq!(ws.panes[&id].machine_folder(cx), Some(engram.clone()));
        });
        assert_eq!(shown(&mut cx), on_machine, "a diff focused");

        let file = remote::OpenFile {
            root: files.clone(),
            path: there.join("edit.txt"),
        };
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| ws.on_open_machine_file(&file, window, cx))
        });
        cx.run_until_parked();
        workspace.read_with(&cx, |ws, cx| {
            let id = ws.focused_pane().unwrap();
            assert_eq!(ws.pane_title(id), "edit.txt");
            assert_eq!(ws.panes[&id].machine_folder(cx), Some(files.clone()));
        });
        assert_eq!(shown(&mut cx), on_machine, "a file focused");

        cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.activate(0, window, cx)));
        let here = Folder::here(&root);
        assert_eq!(
            shown(&mut cx),
            ((here.clone(), None), Some(here)),
            "a tab here"
        );
    }

    /// A diff of a machine's repository focused with no session of that
    /// machine in its tab: Memory reads that machine's Engram for the
    /// repository when its server reads it; when it doesn't, the docked
    /// Memory says why and the Memory screen is refused, never this
    /// computer's memories instead.
    #[gpui_kit::test]
    fn a_machine_diff_alone_reads_its_engram_or_says_why(cx: &mut TestAppContext) {
        use super::super::super::Overlay;
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-machine-diff-memory-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let root = scratch.0.join("app");
        std::fs::create_dir_all(&root).unwrap();
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), root.clone()), 1280., 1.);
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        let machine = |host: &str| {
            let saved = SavedMachine::over_ssh(&SshAddress::parse(host).unwrap());
            let at = SessionRef {
                machine: saved.fingerprint.clone(),
                machine_name: saved.name.clone(),
                session: "s".into(),
                title: "s".into(),
            };
            (saved, at)
        };
        let ((far, far_at), (old, old_at)) = (machine("me@far"), machine("me@old"));
        let old_name = old.name.clone();
        let (far_repo, old_repo) = cx.update(|window, cx| {
            crate::features::files::init(cx);
            remote::load(Some(store), Some(dir), false, cx);
            for (saved, hello) in [
                (
                    far,
                    serde_json::json!({"type": "hello", "version": 1, "exec": true,
                        "engram": true}),
                ),
                (
                    old,
                    serde_json::json!({"type": "hello", "version": 1, "exec": true}),
                ),
            ] {
                let sessions = vec![listed("s", std::path::Path::new("/home/me/app"))];
                remote::serve_machine(saved, recorded().0, &hello, sessions, cx);
            }
            workspace.update(cx, |ws, cx| {
                ws.ensure_sidebar_memory(window, cx);
                let memory = ws.sidebar_memory.as_ref().unwrap().0.clone();
                memory.update(cx, |memory, _| memory.without_engram());
            });
            (
                remote::session_folder(&far_at, cx).unwrap(),
                remote::session_folder(&old_at, cx).unwrap(),
            )
        });
        let focus_diff = |root: &crate::features::git::Folder,
                          cx: &mut gpui_kit::VisualTestContext| {
            let diff = remote::OpenDiff {
                root: root.clone(),
                path: "edit.txt".into(),
                commit: None,
            };
            cx.update(|window, cx| {
                workspace.update(cx, |ws, cx| ws.on_open_machine_diff(&diff, window, cx));
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
            cx.update(|window, cx| {
                workspace.update(cx, |ws, cx| {
                    let memory = ws.sidebar_memory.as_ref().unwrap().0.read(cx);
                    let docked = (
                        memory.folder().clone(),
                        memory.unavailable().map(str::to_string),
                    );
                    ws.open_memory(None, Default::default(), window, cx);
                    let screen = match &ws.overlay {
                        Some((Overlay::Memory(view), _)) => Some(view.read(cx).folder().clone()),
                        _ => None,
                    };
                    ws.close_overlay(window, cx);
                    (docked, screen)
                })
            })
        };

        let ((folder, reason), screen) = focus_diff(&far_repo, &mut cx);
        assert_eq!((&folder, reason), (&far_repo, None));
        assert_eq!(screen, Some(far_repo.clone()));

        let ((_, reason), screen) = focus_diff(&old_repo, &mut cx);
        let expected = cx.update(|_, cx| remote::git_only(&old_name, false, cx));
        assert_eq!(reason, Some(expected));
        assert_eq!(screen, None, "refused, not this computer's memories");
    }

    /// A tab following a session of a machine whose server runs exec shows
    /// that machine's Git in the sidebar (its Files say why they don't);
    /// one whose server doesn't keeps the whole sidebar conversation-only,
    /// as before, and a tab here shows this computer's again.
    #[gpui_kit::test]
    fn the_sidebar_shows_a_remote_tabs_git_only_when_its_machine_runs_it(cx: &mut TestAppContext) {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-remote-git-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let root = scratch.0.join("app");
        std::fs::create_dir_all(&root).unwrap();
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), root.clone()), 1280., 1.);
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        cx.update(|window, cx| {
            crate::features::files::init(cx);
            remote::load(Some(store), Some(dir), false, cx);
            let tree = gpui_kit::AppContext::new(cx, |cx| {
                crate::features::files::FileTreeView::new(root, window, cx)
            });
            workspace.update(cx, |ws, cx| ws.set_sidebar(tree, window, cx));
        });
        let mut open = |host: &str, hello: serde_json::Value| {
            let saved = SavedMachine::over_ssh(&SshAddress::parse(&format!("me@{host}")).unwrap());
            let at = SessionRef {
                machine: saved.fingerprint.clone(),
                machine_name: saved.name.clone(),
                session: "far".into(),
                title: "far".into(),
            };
            let (connection, _) = recorded();
            let sessions = vec![listed("far", std::path::Path::new("/home/me/app"))];
            cx.update(|window, cx| {
                remote::serve_machine(saved, connection, &hello, sessions, cx);
                workspace.update(cx, |ws, cx| {
                    ws.on_open_remote_session(&remote::OpenSession(at.clone()), window, cx)
                });
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
            cx.update(|_, cx| {
                let ws = workspace.read(cx);
                let refused = ws.remote_refusal(None, cx);
                let tree = ws.sidebar.clone().unwrap();
                let tree = tree.read(cx);
                (
                    tree.unavailable().map(str::to_string),
                    tree.remote_git().map(|folder| folder.to_path_buf()),
                    refused,
                    at.machine_name,
                )
            })
        };
        let (reason, git, refused, name) = open(
            "new",
            serde_json::json!({"type": "hello", "version": 1, "exec": true}),
        );
        assert_eq!(git.as_deref(), Some(std::path::Path::new("/home/me/app")));
        let reason = reason.unwrap();
        assert!(
            reason.contains(&name)
                && reason.contains("Git (Changes, Branches, history) runs there"),
            "{reason}"
        );
        // What its screens refuse reads this computer: its Git isn't refused.
        let refused = refused.unwrap();
        assert!(
            refused.contains(&name)
                && refused.contains("This reads this computer")
                && !refused.contains("runs there"),
            "{refused}"
        );
        // One that reads its Engram too: its Files say Memory reads there.
        let (reason, _, _, name) = open(
            "both",
            serde_json::json!({"type": "hello", "version": 1, "exec": true, "engram": true}),
        );
        let reason = reason.unwrap();
        assert!(
            reason.contains(&name) && reason.contains("its Memory reads there"),
            "{reason}"
        );
        let (reason, git, refused, name) =
            open("old", serde_json::json!({"type": "hello", "version": 1}));
        assert_eq!(git, None);
        assert_eq!(reason, Some(remote::conversation_only(&name)));
        assert_eq!(refused, reason);
    }

    /// A tab following a session of a machine whose server reads its Engram
    /// shows that machine's memory, docked and on the Memory screen, for the
    /// session's folder there; what goes wrong there shows in the panel,
    /// naming the machine.
    #[gpui_kit::test]
    fn a_remote_tabs_memory_reads_its_machines_engram(cx: &mut TestAppContext) {
        use super::super::super::Overlay;
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-remote-engram-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let root = scratch.0.join("app");
        std::fs::create_dir_all(&root).unwrap();
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), root.clone()), 1280., 1.);
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        let saved = SavedMachine::over_ssh(&SshAddress::parse("me@far").unwrap());
        let name = saved.name.clone();
        let at = SessionRef {
            machine: saved.fingerprint.clone(),
            machine_name: saved.name.clone(),
            session: "far".into(),
            title: "far".into(),
        };
        let (connection, _) = recorded();
        let sessions = vec![listed("far", std::path::Path::new("/home/me/app"))];
        let hello =
            serde_json::json!({"type": "hello", "version": 1, "exec": true, "engram": true});
        cx.update(|window, cx| {
            remote::load(Some(store), Some(dir), false, cx);
            remote::serve_machine(saved, connection, &hello, sessions, cx);
            workspace.update(cx, |ws, cx| {
                ws.ensure_sidebar_memory(window, cx);
                let memory = ws.sidebar_memory.as_ref().unwrap().0.clone();
                memory.update(cx, |memory, _| memory.without_engram());
                ws.on_open_remote_session(&remote::OpenSession(at), window, cx);
            });
            let _ = window.draw(cx);
        });
        cx.run_until_parked();
        let docked = cx.update(|_, cx| {
            let ws = workspace.read(cx);
            let memory = ws.sidebar_memory.as_ref().unwrap().0.read(cx);
            (
                memory.unavailable().map(str::to_string),
                memory.folder().clone(),
                memory.error().map(str::to_string),
            )
        });
        assert_eq!(docked.0, None);
        assert!(docked.1.is_remote(), "{:?}", docked.1);
        assert_eq!(docked.1.path(), std::path::Path::new("/home/me/app"));
        assert_eq!(docked.2, Some(format!("{name} isn't connected")));

        // The Memory screen reads there too, instead of refusing.
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                assert!(
                    ws.remote_refusal(None, cx).is_some(),
                    "other screens still refuse"
                );
                ws.open_memory(None, Default::default(), window, cx)
            })
        });
        cx.run_until_parked();
        let screen = cx.update(|_, cx| match &workspace.read(cx).overlay {
            Some((Overlay::Memory(view), _)) => view.read(cx).folder().clone(),
            _ => panic!("no Memory screen"),
        });
        assert_eq!(screen, docked.1);
    }

    /// The docked Memory follows the focused tab: a machine that reads its
    /// Engram, then one whose server doesn't (its reason instead, never the
    /// first machine's memories), then a tab here (this computer's Engram
    /// again, for the root).
    #[gpui_kit::test]
    fn the_docked_memory_follows_the_focused_tabs_machine(cx: &mut TestAppContext) {
        use crate::features::git::Folder;
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-docked-memory-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let root = scratch.0.join("app");
        std::fs::create_dir_all(&root).unwrap();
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
                    title: Some("here".into()),
                    served: None,
                    agent: None,
                }),
                pinned: false,
                focused: 0,
                stamps: Default::default(),
            }),
        });
        cx.update(|cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ))
        });
        let (workspace, mut cx) = drawn_workspace(cx, space, 1280., 1.);
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        let machine = |host: &str| {
            let saved = SavedMachine::over_ssh(&SshAddress::parse(host).unwrap());
            let at = SessionRef {
                machine: saved.fingerprint.clone(),
                machine_name: saved.name.clone(),
                session: "s".into(),
                title: "s".into(),
            };
            (saved, at)
        };
        let ((far, far_at), (old, old_at)) = (machine("me@far"), machine("me@old"));
        let old_name = old.name.clone();
        cx.update(|window, cx| {
            remote::load(Some(store), Some(dir), false, cx);
            for (saved, hello) in [
                (
                    far,
                    serde_json::json!({"type": "hello", "version": 1, "exec": true,
                        "engram": true}),
                ),
                (
                    old,
                    serde_json::json!({"type": "hello", "version": 1, "exec": true}),
                ),
            ] {
                let sessions = vec![listed("s", std::path::Path::new("/home/me/app"))];
                remote::serve_machine(saved, recorded().0, &hello, sessions, cx);
            }
            workspace.update(cx, |ws, cx| {
                ws.activate(0, window, cx);
                ws.ensure_sidebar_memory(window, cx);
                let memory = ws.sidebar_memory.as_ref().unwrap().0.clone();
                memory.update(cx, |memory, _| memory.without_engram());
            });
        });
        let docked = |cx: &mut gpui_kit::VisualTestContext| {
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
            cx.update(|_, cx| {
                let ws = workspace.read(cx);
                let memory = ws.sidebar_memory.as_ref().unwrap().0.read(cx);
                (
                    memory.folder().clone(),
                    memory.unavailable().map(str::to_string),
                )
            })
        };
        let open = |at: SessionRef, cx: &mut gpui_kit::VisualTestContext| {
            cx.update(|window, cx| {
                workspace.update(cx, |ws, cx| {
                    ws.on_open_remote_session(&remote::OpenSession(at), window, cx)
                })
            })
        };
        assert_eq!(docked(&mut cx), (Folder::here(&root), None));

        open(far_at, &mut cx);
        let (folder, reason) = docked(&mut cx);
        assert!(folder.is_remote(), "{folder:?}");
        assert_eq!(folder.path(), std::path::Path::new("/home/me/app"));
        assert_eq!(reason, None);

        open(old_at, &mut cx);
        let (_, reason) = docked(&mut cx);
        let reason = reason.expect("the reason, not the other machine's memories");
        assert!(reason.contains(&old_name), "{reason}");

        cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.activate(0, window, cx)));
        assert_eq!(docked(&mut cx), (Folder::here(&root), None));
    }

    /// A workspace whose tab 0 holds two agents here side by side and tab 1
    /// one, the docked Memory shown (without asking Engram), and the
    /// machine list loaded with no machine in it.
    fn picker_workspace(
        cx: &mut TestAppContext,
        scratch: &Scratch,
    ) -> (
        gpui_kit::Entity<super::super::super::Workspace>,
        gpui_kit::VisualTestContext,
        std::path::PathBuf,
    ) {
        use crate::shared::pane::SplitAxis;
        let root = scratch.0.join("app");
        std::fs::create_dir_all(&root).unwrap();
        let agent = || {
            PaneTree::Leaf(SavedPane {
                kind: PaneKind::Agent,
                cwd: root.clone(),
                path: None,
                session: None,
                title: Some("here".into()),
                served: None,
                agent: None,
            })
        };
        let mut space = Space::new("app".into(), root.clone());
        for (id, layout) in [
            (
                1,
                PaneTree::Split {
                    axis: SplitAxis::Horizontal,
                    ratio: 0.5,
                    first: Box::new(agent()),
                    second: Box::new(agent()),
                },
            ),
            (2, agent()),
        ] {
            space.tabs.push(Tab {
                id,
                pinned: false,
                state: TabState::Unbuilt(SavedTab {
                    layout,
                    pinned: false,
                    focused: 0,
                    stamps: Default::default(),
                }),
            });
        }
        cx.update(|cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ))
        });
        let (workspace, mut cx) = drawn_workspace(cx, space, 1280., 1.);
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        cx.update(|window, cx| {
            remote::load(Some(store), Some(dir), false, cx);
            workspace.update(cx, |ws, cx| {
                ws.activate(0, window, cx);
                ws.ensure_sidebar_memory(window, cx);
                let memory = ws.sidebar_memory.as_ref().unwrap().0.clone();
                memory.update(cx, |memory, _| memory.without_engram());
                ws.select_right_tool(crate::features::workspaces::LayoutTool::Engram, window, cx);
            });
        });
        (workspace, cx, root)
    }

    /// `saved`, served over a connection nothing answers, with `sessions`
    /// listed (id and folder) and its `hello` offering Engram when `engram`.
    fn served(
        saved: &SavedMachine,
        engram: bool,
        sessions: &[(&str, &str)],
        cx: &mut gpui_kit::VisualTestContext,
    ) {
        let hello =
            serde_json::json!({"type": "hello", "version": 1, "exec": true, "engram": engram});
        let sessions = sessions
            .iter()
            .map(|(id, cwd)| listed(id, std::path::Path::new(cwd)))
            .collect();
        cx.update(|_, cx| remote::serve_machine(saved.clone(), recorded().0, &hello, sessions, cx));
    }

    /// The docked Memory's folder (its machine's key and path) after a draw,
    /// whether it lists every project, and its machine picker's choices.
    #[allow(clippy::type_complexity)]
    fn docked_memory(
        workspace: &gpui_kit::Entity<super::super::super::Workspace>,
        cx: &mut gpui_kit::VisualTestContext,
    ) -> (
        (Option<String>, std::path::PathBuf),
        bool,
        Vec<(Option<String>, String, bool)>,
    ) {
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = workspace.read(cx);
            let memory = ws.sidebar_memory.as_ref().unwrap().0.read(cx);
            let folder = memory.folder();
            (
                (
                    folder.machine().map(|r| r.fingerprint().to_string()),
                    folder.path().to_path_buf(),
                ),
                memory.shows_all_projects(),
                memory.machine_choices(cx),
            )
        })
    }

    /// Choose `machine` (its key; `None`: this computer) in the docked
    /// Memory's machine picker, as its menu does.
    fn pick(
        workspace: &gpui_kit::Entity<super::super::super::Workspace>,
        machine: Option<&str>,
        cx: &mut gpui_kit::VisualTestContext,
    ) {
        cx.update(|_, cx| {
            let memory = workspace
                .read(cx)
                .sidebar_memory
                .as_ref()
                .unwrap()
                .0
                .clone();
            let picked = crate::features::memory::PickMachine(machine.map(str::to_string));
            memory.update(cx, |_, cx| cx.emit(picked));
        });
    }

    /// The docked Memory's machine picker shows only while another machine
    /// in the list reads its Engram, and offers this computer, marked while
    /// it is read, then those machines only.
    #[gpui_kit::test]
    fn the_memory_machine_picker_offers_this_computer_and_engram_machines(cx: &mut TestAppContext) {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-memory-picker-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        // The connections read on their own threads.
        cx.executor().allow_parking();
        let (workspace, mut cx, _) = picker_workspace(cx, &scratch);
        let shown =
            |cx: &mut gpui_kit::VisualTestContext| cx.debug_bounds("memory-machines").is_some();
        let (_, _, choices) = docked_memory(&workspace, &mut cx);
        assert!(choices.is_empty() && !shown(&mut cx), "{choices:?}");

        let old = SavedMachine::over_ssh(&SshAddress::parse("me@old").unwrap());
        served(&old, false, &[("s", "/home/me/old")], &mut cx);
        let (_, _, choices) = docked_memory(&workspace, &mut cx);
        assert!(choices.is_empty() && !shown(&mut cx), "{choices:?}");

        let far = SavedMachine::over_ssh(&SshAddress::parse("me@far").unwrap());
        let near = SavedMachine::over_ssh(&SshAddress::parse("me@near").unwrap());
        served(&far, true, &[("s", "/home/me/app")], &mut cx);
        served(&near, true, &[], &mut cx);
        let (_, _, choices) = docked_memory(&workspace, &mut cx);
        assert_eq!(
            choices,
            [
                (None, "This computer".to_string(), true),
                (Some(far.fingerprint.clone()), far.name.clone(), false),
                (Some(near.fingerprint.clone()), near.name.clone(), false),
            ]
        );
        assert!(shown(&mut cx));

        pick(&workspace, Some(&far.fingerprint), &mut cx);
        let (_, _, choices) = docked_memory(&workspace, &mut cx);
        let current: Vec<_> = choices.iter().map(|(_, _, current)| *current).collect();
        assert_eq!(current, [false, true, false]);

        // It is this computer under another address: offered once, and
        // marked also while a tab reads it by that one.
        let mut hello = serde_json::json!({"type": "hello", "version": 1, "engram": true});
        hello["instance"] = "run".into();
        cx.update(|_, cx| {
            remote::set_this_machine(remote::MachineState::Connecting, cx);
            for machine in [gentle_core::remote_machines::THIS_MACHINE, &far.fingerprint] {
                remote::reconnect(machine, Some(recorded().0), &hello, cx);
            }
            // Nothing answers there what Memory would ask.
            remote::reconnect(&far.fingerprint, None, &hello, cx);
        });
        let once = [
            (None, "This computer".to_string(), true),
            (Some(near.fingerprint.clone()), near.name.clone(), false),
        ];
        assert_eq!(docked_memory(&workspace, &mut cx).2, once);
        let at = SessionRef {
            machine: far.fingerprint.clone(),
            machine_name: far.name.clone(),
            session: "s".into(),
            title: "s".into(),
        };
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.on_open_remote_session(&remote::OpenSession(at), window, cx)
            })
        });
        let ((machine, _), _, choices) = docked_memory(&workspace, &mut cx);
        assert_eq!(machine, Some(far.fingerprint));
        assert_eq!(choices, once);
    }

    /// A machine picked in the docked Memory holds while the focus moves
    /// within the tab, and goes once another tab is shown, the focus rule
    /// then applying again. A picked machine reads the shown tab's session
    /// folder when the tab follows one of its sessions, else the first
    /// folder it listed, else every project there; this computer reads the
    /// root here.
    #[gpui_kit::test]
    fn a_picked_machine_holds_until_the_tab_changes(cx: &mut TestAppContext) {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-memory-pick-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let (workspace, mut cx, root) = picker_workspace(cx, &scratch);
        let far = SavedMachine::over_ssh(&SshAddress::parse("me@far").unwrap());
        let bare = SavedMachine::over_ssh(&SshAddress::parse("me@bare").unwrap());
        served(
            &far,
            true,
            &[("first", "/home/me/first"), ("s", "/home/me/app")],
            &mut cx,
        );
        served(&bare, true, &[], &mut cx);
        let here = (None, root.clone());
        let on = |saved: &SavedMachine, path: &str| {
            (
                Some(saved.fingerprint.clone()),
                std::path::PathBuf::from(path),
            )
        };
        assert_eq!(docked_memory(&workspace, &mut cx).0, here);

        pick(&workspace, Some(&far.fingerprint), &mut cx);
        assert_eq!(
            docked_memory(&workspace, &mut cx).0,
            on(&far, "/home/me/first")
        );

        // The other agent of the same tab: the pick holds.
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let focused = ws.tab().unwrap().focused().unwrap();
                let other = ws
                    .tab()
                    .unwrap()
                    .leaves()
                    .into_iter()
                    .find(|id| *id != focused);
                ws.focus_pane(other.unwrap(), window, cx);
            })
        });
        assert_eq!(
            docked_memory(&workspace, &mut cx).0,
            on(&far, "/home/me/first")
        );

        // Another tab: the focus rule again, and back on the first tab too.
        cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.activate(1, window, cx)));
        assert_eq!(docked_memory(&workspace, &mut cx).0, here);
        cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.activate(0, window, cx)));
        assert_eq!(docked_memory(&workspace, &mut cx).0, here);

        // A machine with no folder listed: every project there, until this
        // computer is picked again.
        pick(&workspace, Some(&bare.fingerprint), &mut cx);
        let (folder, all, _) = docked_memory(&workspace, &mut cx);
        assert_eq!(folder, on(&bare, "~"));
        assert!(all, "All projects for a machine with no folder");
        pick(&workspace, None, &mut cx);
        let (folder, all, _) = docked_memory(&workspace, &mut cx);
        assert_eq!((folder, all), (here.clone(), false));

        // A tab following one of far's sessions: picking far reads that
        // session's folder, not the first listed; this computer, here.
        let at = SessionRef {
            machine: far.fingerprint.clone(),
            machine_name: far.name.clone(),
            session: "s".into(),
            title: "s".into(),
        };
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.on_open_remote_session(&remote::OpenSession(at), window, cx)
            })
        });
        assert_eq!(
            docked_memory(&workspace, &mut cx).0,
            on(&far, "/home/me/app")
        );
        pick(&workspace, None, &mut cx);
        assert_eq!(docked_memory(&workspace, &mut cx).0, here);
        pick(&workspace, Some(&far.fingerprint), &mut cx);
        assert_eq!(
            docked_memory(&workspace, &mut cx).0,
            on(&far, "/home/me/app")
        );
    }

    /// What the sidebar's Git and the docked screens read: whether Files say
    /// why not, the folder on another machine its Git follows, the work
    /// trees Changes and Branches show, the docked history's folder and why
    /// Memory shows nothing.
    type Shown = (
        Option<String>,
        Option<crate::features::git::Folder>,
        (
            Option<crate::features::git::Folder>,
            Option<crate::features::git::Folder>,
        ),
        Option<crate::features::git::Folder>,
        Option<String>,
    );

    /// A tab here after a remote tab whose machine runs git: Changes,
    /// Branches and the docked history read this computer's repository again
    /// (`toplevel`, the root's; the root itself when it is in none), and
    /// Memory reads this computer's Engram, never staying on that machine.
    fn back_on_a_local_tab(cx: &mut TestAppContext, repository: bool) {
        use crate::features::git::Folder;
        if repository && pi_rpc::command("git").arg("--version").output().is_err() {
            return;
        }
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-back-here-{repository}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let root = scratch.0.join("app");
        std::fs::create_dir_all(&root).unwrap();
        if repository {
            crate::features::git::run(&Folder::here(&root), &["init", "-q"]).unwrap();
        }
        let here = match crate::features::git::toplevel(&Folder::here(&root)) {
            Some(toplevel) => toplevel,
            None => Folder::here(&root),
        };
        // A tab here, its agent not started.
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
                    title: Some("here".into()),
                    served: None,
                    agent: None,
                }),
                pinned: false,
                focused: 0,
                stamps: Default::default(),
            }),
        });
        cx.update(|cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ))
        });
        let (workspace, mut cx) = drawn_workspace(cx, space, 1280., 1.);
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        let saved = SavedMachine::over_ssh(&SshAddress::parse("me@far").unwrap());
        let at = SessionRef {
            machine: saved.fingerprint.clone(),
            machine_name: saved.name.clone(),
            session: "far".into(),
            title: "far".into(),
        };
        let (connection, _) = recorded();
        let sessions = vec![listed("far", std::path::Path::new("/home/me/app"))];
        let hello = serde_json::json!({"type": "hello", "version": 1, "exec": true});
        cx.update(|window, cx| {
            crate::features::files::init(cx);
            remote::load(Some(store), Some(dir), false, cx);
            remote::serve_machine(saved, connection, &hello, sessions, cx);
            let tree = gpui_kit::AppContext::new(cx, |cx| {
                crate::features::files::FileTreeView::new(root.clone(), window, cx)
            });
            workspace.update(cx, |ws, cx| {
                ws.set_sidebar(tree, window, cx);
                ws.activate(0, window, cx);
                ws.ensure_sidebar_memory(window, cx);
                let memory = ws.sidebar_memory.as_ref().unwrap().0.clone();
                memory.update(cx, |memory, _| memory.without_engram());
                ws.show_git_history(Folder::here(&root), window, cx);
            });
        });
        let shown = |cx: &mut gpui_kit::VisualTestContext| -> Shown {
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
            cx.update(|_, cx| {
                let ws = workspace.read(cx);
                let tree = ws.sidebar.clone().unwrap();
                let tree = tree.read(cx);
                let memory = ws.sidebar_memory.as_ref().unwrap().0.read(cx);
                (
                    tree.unavailable().map(str::to_string),
                    tree.remote_git().cloned(),
                    tree.git_worktrees(cx),
                    ws.sidebar_history
                        .as_ref()
                        .map(|(folder, _)| folder.clone()),
                    memory.unavailable().map(str::to_string),
                )
            })
        };
        let local = shown(&mut cx);
        assert_eq!(local.1, None);

        // The remote tab: its machine's repository.
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.on_open_remote_session(&remote::OpenSession(at), window, cx)
            })
        });
        let (files, git, (changes, branches), history, memory) = shown(&mut cx);
        let there = git.expect("its machine's Git");
        assert_eq!(there.path(), std::path::Path::new("/home/me/app"));
        assert!(there.is_remote() && files.is_some() && memory.is_some());
        assert_eq!(changes.as_ref(), Some(&there));
        assert_eq!(branches.as_ref(), Some(&there));
        assert_eq!(history.as_ref(), Some(&there));

        // Back on the tab here: this computer's.
        cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.activate(0, window, cx)));
        let (files, git, worktrees, history, memory) = shown(&mut cx);
        assert_eq!((files, git, memory), (None, None, None));
        assert_eq!(worktrees, (Some(here.clone()), Some(here)));
        assert_eq!(history, Some(Folder::here(&root)));
    }

    #[gpui_kit::test]
    fn back_on_a_local_tab_its_git_reads_this_computers_repository(cx: &mut TestAppContext) {
        back_on_a_local_tab(cx, true);
    }

    #[gpui_kit::test]
    fn back_on_a_local_tab_outside_any_repository_its_git_leaves_the_remote_one(
        cx: &mut TestAppContext,
    ) {
        back_on_a_local_tab(cx, false);
    }

    /// A machine's sessions follow the Workspace order setting: Last
    /// activity draws the session that last changed state newest first —
    /// the server resets `since` on every state change, so an idle session
    /// carries one too (when it went idle), and the idle ones come after
    /// the active ones in the server's order — while Manual and Recently
    /// opened keep the server's order (a remote session has no opening
    /// stamp). The rows freeze by session id while the pointer is over the
    /// sidebar — a re-served list keeps each surviving session's row and
    /// appends the ones that came, in arrival order — and a setting
    /// change applies at once.
    /// (Like the module, the test is `cfg(all(test, unix))`: the
    /// connections it serves a machine over — `recorded` and
    /// `server_side` — are UnixStream pairs.)
    #[gpui_kit::test]
    fn a_machines_sessions_follow_the_workspace_order(cx: &mut TestAppContext) {
        use crate::features::workspace::{TabLayout, workspace_order};
        use gentle_core::remote_machines::TailnetAddress;
        use gentle_core::workspaces::WorkspaceOrder;
        use gpui_kit::VisualTestContext;
        use pi_rpc::remote::relay::Activity;

        // The re-served list arrives on the machine connection's own
        // reader thread.
        cx.executor().allow_parking();

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-session-order-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let space = Space::new("app".into(), scratch.0.clone());
        let (workspace, mut cx) = drawn_workspace(cx, space, 1280., 1.);
        // The freeze the test engages is the vertical sidebar's, and a
        // panel that stops being drawn releases it — a workspace in
        // horizontal tabs never draws one: the test shows the sidebar
        // the freeze lives in, as the app does when it hovers it.
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx))
        });
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        let saved =
            SavedMachine::over_tailnet(&TailnetAddress::parse("tailscale://127.0.0.1").unwrap());
        let fingerprint = saved.fingerprint.clone();
        // A session last changed state `since` (the server always sends
        // it), as its activity says.
        let doing = |id: &str, state: Activity, since: u64| SessionInfo {
            activity: Some(state),
            since: Some(since),
            ..SessionInfo::named(id, id)
        };
        cx.update(|_, cx| {
            remote::load(Some(store), Some(dir), false, cx);
            let (connection, _) = recorded();
            remote::serve_machine(
                saved,
                connection,
                &pi_rpc::remote::plain::hello(),
                vec![
                    doing("newest", Activity::Working, 900),
                    doing("idle", Activity::Idle, 30),
                    doing("older", Activity::Waiting, 50),
                ],
                cx,
            );
            cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity));
        });
        let order = |cx: &mut VisualTestContext| {
            workspace.update(cx, |ws, cx| {
                let machine = &remote::get(cx).unwrap().machines()[0];
                ws.machine_session_order(machine, cx)
            })
        };
        // Last activity: the active sessions newest first — working since
        // 900, then waiting since 50 — the idle one after them, whatever
        // its `since` says.
        assert_eq!(order(&mut cx), vec![0, 2, 1]);
        // Manual and Recently opened keep the server's order.
        for manual in [WorkspaceOrder::Manual, WorkspaceOrder::Opened] {
            cx.update(|_, cx| cx.set_global(workspace_order::Choice(manual)));
            assert_eq!(order(&mut cx), vec![0, 1, 2]);
        }
        cx.update(|_, cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        // The rows freeze while the pointer is over the sidebar. The
        // server re-serves the list — a new `sessions` message: one
        // session closed, one new, and a `since` change — and the frozen
        // rows keep their sessions: the survivors stay, the new one
        // appends.
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(true, cx));
        let (ours, server) = server_side();
        cx.update(|_, cx| {
            remote::reconnect(
                &fingerprint,
                Some(ours),
                &pi_rpc::remote::plain::hello(),
                cx,
            )
        });
        server
            .send(&pi_rpc::remote::relay::sessions(&[
                doing("newest", Activity::Idle, 1200),
                doing("idle", Activity::Idle, 30),
                doing("fresh", Activity::Working, 100),
            ]))
            .unwrap();
        // The message is read on the connection's own thread.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while cx.update(|_, cx| {
            remote::get(cx)
                .unwrap()
                .machines()
                .iter()
                .find(|machine| machine.saved.fingerprint == fingerprint)
                .unwrap()
                .sessions_listed()
        }) < 2
        {
            assert!(
                std::time::Instant::now() < deadline,
                "the new sessions message never arrived"
            );
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(
            order(&mut cx),
            vec![0, 1, 2],
            "frozen: the survivors keep their rows, the new one appends"
        );
        // Leaving applies the fresh order: the `since` change took effect
        // — the one working since 100 leads, the idle ones follow it,
        // newest going idle at 1200 no longer first.
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(false, cx));
        assert_eq!(
            order(&mut cx),
            vec![2, 0, 1],
            "leaving applies the fresh order"
        );
        // ...and a setting change applies at once, even under the pointer.
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(true, cx));
        cx.update(|_, cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Manual)));
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_changed(cx));
        assert_eq!(order(&mut cx), vec![0, 1, 2]);
    }

    /// The whole flow a paired machine could only demonstrate, through
    /// the app's own harness: under Last activity a machine's working
    /// session `A` draws ahead of its idle `B`; the pointer over the
    /// sidebar freezes the rows, and while it holds the server re-serves
    /// its list — `A` went idle since 50, `B` works since 100 — a fresh
    /// order the freeze must not draw. The pointer leaves and the rows
    /// settle with `B` ahead, and both ways of opening `A` reach `A`
    /// itself, never `B`, the session that took its place at the head:
    /// its sidebar row, and the switcher's item for it. Each is named by
    /// the record the machine receives — the tab's `attach` and its
    /// `close`.
    /// (Like the module, the test is `cfg(all(test, unix))`: its
    /// relay harness, `server_side`, is a UnixStream pair.)
    #[gpui_kit::test]
    fn a_frozen_machines_rows_settle_and_open_the_session_they_show(cx: &mut TestAppContext) {
        use crate::features::workspace::{TabLayout, workspace_order};
        use gentle_core::workspaces::WorkspaceOrder;
        use gpui_kit::VisualTestContext;
        use pi_rpc::remote::relay::Activity;

        // The re-served list arrives on the machine connection's own
        // reader thread.
        cx.executor().allow_parking();

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-frozen-settle-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let space = Space::new("app".into(), scratch.0.clone());
        let (workspace, mut cx) = drawn_workspace(cx, space, 1280., 1.);
        // The freeze the test engages is the vertical sidebar's.
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx))
        });
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        let saved = SavedMachine::over_ssh(&SshAddress::parse("ssh://me@box").unwrap());
        let fingerprint = saved.fingerprint.clone();
        // A server whose hello offers the undo window: closing its tab
        // is plain, asking nothing of the person.
        let hello = serde_json::json!({"type": "hello", "version": 1, "closeUndo": true});
        // The machine serves over one connection and re-serves over
        // another — the re-served list arrives on the connection its
        // own reader loop reads, which `remote::reconnect` starts, as
        // the app's own reconnect does. Both ends of the second are
        // the test's: the re-served lists arrive on it, and the tab's
        // own `attach` and `close` records are read from it.
        let (connection, _) = server_side();
        let (ours, server) = server_side();
        let doing = |id: &str, state: Activity, since: u64| SessionInfo {
            activity: Some(state),
            since: Some(since),
            ..SessionInfo::named(id, id)
        };
        cx.update(|_, cx| {
            remote::load(Some(store), Some(dir), false, cx);
            remote::serve_machine(
                saved,
                connection,
                &hello,
                vec![
                    doing("A", Activity::Working, 900),
                    doing("B", Activity::Idle, 30),
                ],
                cx,
            );
            cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity));
        });
        let order = |cx: &mut VisualTestContext| {
            workspace.update(cx, |ws, cx| {
                let machine = remote::get(cx)
                    .unwrap()
                    .machines()
                    .iter()
                    .find(|machine| machine.saved.fingerprint == fingerprint)
                    .unwrap();
                ws.machine_session_order(machine, cx)
            })
        };
        let draw = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };
        draw(&mut cx);
        // Last activity: the working `A` draws ahead of the idle `B`.
        assert_eq!(order(&mut cx), vec![0, 1]);

        // The pointer enters the sidebar: the rows freeze as drawn.
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(true, cx));
        // While the rows hold, the server re-serves its list — `A` went
        // idle and `B` works now, so the fresh order puts `B` ahead.
        cx.update(|_, cx| remote::reconnect(&fingerprint, Some(ours), &hello, cx));
        server
            .send(&pi_rpc::remote::relay::sessions(&[
                doing("A", Activity::Idle, 50),
                doing("B", Activity::Working, 100),
            ]))
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while cx.update(|_, cx| {
            remote::get(cx)
                .unwrap()
                .machines()
                .iter()
                .find(|machine| machine.saved.fingerprint == fingerprint)
                .unwrap()
                .sessions_listed()
        }) < 2
        {
            assert!(
                std::time::Instant::now() < deadline,
                "the re-served list never arrived"
            );
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(
            order(&mut cx),
            vec![0, 1],
            "frozen: the rows keep their places while the pointer is over the sidebar"
        );
        // The pointer leaves the list: the rows settle to the fresh
        // order — `B` ahead now.
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(false, cx));
        assert_eq!(
            order(&mut cx),
            vec![1, 0],
            "leaving settles the fresh order"
        );

        // The next record of `kind` the machine receives: the tab's own
        // requests (its `attach`, its `close`) count; `list` and whatever
        // else the connection carries does not.
        let received = |cx: &mut VisualTestContext, kind: &str| -> serde_json::Value {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                cx.run_until_parked();
                if let Ok(record) = server.incoming().try_recv() {
                    if record["type"].as_str() == Some(kind) {
                        return record;
                    }
                    continue;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "the machine received no {kind}"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        let click = |cx: &mut VisualTestContext, selector: &'static str| {
            let at = cx.debug_bounds(selector).expect(selector).center();
            cx.simulate_click(at, gpui_kit::Modifiers::none());
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };

        // (1) Clicking `A`'s row — the second row now, the first being
        // `B`'s — attaches `A` itself.
        draw(&mut cx);
        click(&mut cx, "sidebar-remote-session-0-loose-1");
        assert_eq!(
            received(&mut cx, "attach"),
            serde_json::json!({"type": "attach", "session": "A", "historyPaging": true}),
            "clicking A's row attaches A, never the session that took its place"
        );
        // The tab it opened followed `A`; closing it says so on the
        // same connection, and leaves the switcher nothing to reveal.
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let index = ws.spaces[0].active;
                ws.close_tab(index, window, cx);
            })
        });
        assert_eq!(
            received(&mut cx, "close"),
            serde_json::json!({"type": "close", "session": "A", "undo": 300}),
            "the tab A's row opened followed A"
        );
        // The close hid `A` here until its server lists it again, as the
        // undo window keeps it running there: the server re-serves its
        // list, `A` back among its sessions.
        server
            .send(&pi_rpc::remote::relay::sessions(&[
                doing("A", Activity::Idle, 50),
                doing("B", Activity::Working, 100),
            ]))
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while cx.update(|_, cx| {
            remote::get(cx)
                .unwrap()
                .machines()
                .iter()
                .find(|machine| machine.saved.fingerprint == fingerprint)
                .unwrap()
                .sessions_listed()
        }) < 3
        {
            assert!(
                std::time::Instant::now() < deadline,
                "the server's list never came back"
            );
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        // (2) Choosing `A` in the switcher: the chip's menu lists the
        // machine's sessions in the settled order — `B`'s row, then
        // `A`'s — after the workspace, its search and bots items and
        // the machine's own row.
        draw(&mut cx);
        click(&mut cx, "workspace-chip");
        cx.simulate_keystrokes("down down down down down down enter");
        assert_eq!(
            received(&mut cx, "attach"),
            serde_json::json!({"type": "attach", "session": "A", "historyPaging": true}),
            "choosing A in the switcher attaches A, never the session that took its place"
        );
    }

    /// A machine that connects while the pointer is already over the
    /// sidebar never saw the hover that freezes the drawn order, so its
    /// frozen view is created on its first draw: from then on its rows
    /// cannot reorder under the pointer either — a `since` change in a
    /// re-served list waits, as any other row's move does, until the
    /// pointer leaves. In Manual there is nothing to hold: its rows
    /// follow their server's list, and a re-serve that reorders it moves
    /// them. (Like the module, the test is `cfg(all(test, unix))`:
    /// its relay harness, `recorded` and `server_side`, talks over
    /// UnixStream pairs.)
    #[gpui_kit::test]
    fn a_machine_connecting_under_the_pointer_freezes_on_its_first_draw(cx: &mut TestAppContext) {
        use crate::features::workspace::{TabLayout, workspace_order};
        use gentle_core::remote_machines::TailnetAddress;
        use gentle_core::workspaces::WorkspaceOrder;
        use gpui_kit::VisualTestContext;
        use pi_rpc::remote::relay::Activity;

        // The re-served list arrives on the machine connection's own
        // reader thread.
        cx.executor().allow_parking();

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-session-freeze-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let space = Space::new("app".into(), scratch.0.clone());
        let (workspace, mut cx) = drawn_workspace(cx, space, 1280., 1.);
        // The freeze the test engages is the vertical sidebar's, and a
        // panel that stops being drawn releases it — a workspace in
        // horizontal tabs never draws one: the test shows the sidebar
        // the freeze lives in, as the app does when it hovers it.
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx))
        });
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        let saved =
            SavedMachine::over_tailnet(&TailnetAddress::parse("tailscale://127.0.0.1").unwrap());
        let fingerprint = saved.fingerprint.clone();
        let doing = |id: &str, state: Activity, since: u64| SessionInfo {
            activity: Some(state),
            since: Some(since),
            ..SessionInfo::named(id, id)
        };
        cx.update(|_, cx| {
            remote::load(Some(store), Some(dir), false, cx);
            cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity));
        });
        // The pointer is over the sidebar before the machine connects.
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(true, cx));
        cx.update(|_, cx| {
            let (connection, _) = recorded();
            remote::serve_machine(
                saved,
                connection,
                &pi_rpc::remote::plain::hello(),
                vec![
                    doing("old", Activity::Working, 100),
                    doing("new", Activity::Working, 900),
                ],
                cx,
            );
        });
        let order = |cx: &mut VisualTestContext| {
            workspace.update(cx, |ws, cx| {
                let machine = &remote::get(cx).unwrap().machines()[0];
                ws.machine_session_order(machine, cx)
            })
        };
        // Last activity: the one working since 900 leads. This first draw
        // is what freezes the machine, the hover having passed before it
        // connected.
        assert_eq!(order(&mut cx), vec![1, 0]);
        // A re-served list makes `old` the newest: frozen, the rows keep
        // their places under the pointer.
        let (ours, server) = server_side();
        cx.update(|_, cx| {
            remote::reconnect(
                &fingerprint,
                Some(ours),
                &pi_rpc::remote::plain::hello(),
                cx,
            )
        });
        server
            .send(&pi_rpc::remote::relay::sessions(&[
                doing("old", Activity::Working, 2000),
                doing("new", Activity::Working, 900),
            ]))
            .unwrap();
        // The message is read on the connection's own thread.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while cx.update(|_, cx| {
            remote::get(cx)
                .unwrap()
                .machines()
                .iter()
                .find(|machine| machine.saved.fingerprint == fingerprint)
                .unwrap()
                .sessions_listed()
        }) < 2
        {
            assert!(
                std::time::Instant::now() < deadline,
                "the new sessions message never arrived"
            );
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(
            order(&mut cx),
            vec![1, 0],
            "frozen: the rows keep their places under the pointer"
        );
        // In Manual there is nothing to hold: the machine's rows follow
        // their server's list, and a re-serve that reorders it moves them.
        cx.update(|_, cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Manual)));
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_changed(cx));
        let (ours, server) = server_side();
        cx.update(|_, cx| {
            remote::reconnect(
                &fingerprint,
                Some(ours),
                &pi_rpc::remote::plain::hello(),
                cx,
            )
        });
        server
            .send(&pi_rpc::remote::relay::sessions(&[
                doing("new", Activity::Working, 900),
                doing("old", Activity::Working, 2000),
            ]))
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while cx.update(|_, cx| {
            remote::get(cx)
                .unwrap()
                .machines()
                .iter()
                .find(|machine| machine.saved.fingerprint == fingerprint)
                .unwrap()
                .sessions_listed()
        }) < 3
        {
            assert!(
                std::time::Instant::now() < deadline,
                "the new sessions message never arrived"
            );
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(
            order(&mut cx),
            vec![0, 1],
            "in Manual the server's order draws, freeze or none"
        );
    }

    /// A machine still connecting — no session list of it has arrived
    /// yet — gets no freeze when the pointer enters the sidebar: one
    /// made over its empty order would draw its first list in the
    /// order the server brought its sessions, not the one the setting
    /// asks for, until the pointer leaves. The first list arriving
    /// engages the freeze instead, on the machine's first draw,
    /// seeded from the fresh order. (Like the module, the test is
    /// `cfg(all(test, unix))`: its relay harness, `recorded` and
    /// `server_side`, talks over UnixStream pairs.)
    #[gpui_kit::test]
    fn a_machine_still_connecting_freezes_only_once_its_first_list_arrives(
        cx: &mut TestAppContext,
    ) {
        use crate::features::workspace::{TabLayout, workspace_order};
        use gentle_core::remote_machines::TailnetAddress;
        use gentle_core::workspaces::WorkspaceOrder;
        use gpui_kit::VisualTestContext;
        use pi_rpc::remote::relay::Activity;

        // The first list arrives on the machine connection's own
        // reader thread.
        cx.executor().allow_parking();

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-session-connecting-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let space = Space::new("app".into(), scratch.0.clone());
        let (workspace, mut cx) = drawn_workspace(cx, space, 1280., 1.);
        // The freeze the test engages is the vertical sidebar's, and a
        // panel that stops being drawn releases it — a workspace in
        // horizontal tabs never draws one: the test shows the sidebar
        // the freeze lives in, as the app does when it hovers it.
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx))
        });
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        // A saved machine on disk, the way the app starts knowing one:
        // the sidebar lists it as connecting, no session list of it ever
        // arrived. Its address reaches nowhere — nothing of it arrives
        // but the list the test serves below.
        let saved =
            SavedMachine::over_tailnet(&TailnetAddress::parse("tailscale://127.0.0.1:1").unwrap());
        let fingerprint = saved.fingerprint.clone();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("machines.json"),
            gentle_core::remote_machines::to_text(std::slice::from_ref(&saved)),
        )
        .unwrap();
        let doing = |id: &str, state: Activity, since: u64| SessionInfo {
            activity: Some(state),
            since: Some(since),
            ..SessionInfo::named(id, id)
        };
        cx.update(|_, cx| {
            remote::load(Some(store), Some(dir), false, cx);
            cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity));
        });
        let order = |cx: &mut VisualTestContext| {
            workspace.update(cx, |ws, cx| {
                let machine = &remote::get(cx).unwrap().machines()[0];
                ws.machine_session_order(machine, cx)
            })
        };
        // The pointer enters while the machine still connects: no
        // session list of it has arrived, so its rows get no freeze —
        // never one over the empty order they would draw in.
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(true, cx));
        // Its first list arrives under the pointer: Last activity orders
        // it — the session working since 900 first — the freeze engaging
        // on the machine's first draw, seeded from the fresh order,
        // never in the order the list happened to bring them in.
        re_serve(
            &fingerprint,
            &mut cx,
            &[
                doing("old", Activity::Working, 30),
                doing("new", Activity::Working, 900),
            ],
            1,
        );
        assert_eq!(
            order(&mut cx),
            vec![1, 0],
            "the first list shows in the setting's order, not the server's"
        );
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(false, cx));
    }

    /// A machine whose first list comes in under the pointer holding
    /// no session at all gets no freeze over the zero rows it would
    /// draw: one made there would show its first real list in the
    /// order the list happened to bring its sessions in — arrival
    /// order — until the pointer leaves, not the one the setting asks
    /// for. The freeze waits for rows to hold, engaging on the draw
    /// after the first list that has some. (Like the module, the test
    /// is `cfg(all(test, unix))`: its relay harness, `recorded` and
    /// `server_side`, talks over UnixStream pairs.)
    #[gpui_kit::test]
    fn a_machine_whose_first_list_comes_empty_freezes_only_once_rows_arrive(
        cx: &mut TestAppContext,
    ) {
        use crate::features::workspace::{TabLayout, workspace_order};
        use gentle_core::remote_machines::TailnetAddress;
        use gentle_core::workspaces::WorkspaceOrder;
        use gpui_kit::VisualTestContext;
        use pi_rpc::remote::relay::Activity;

        // The lists arrive on the machine connection's own reader
        // thread.
        cx.executor().allow_parking();

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-session-empty-first-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let space = Space::new("app".into(), scratch.0.clone());
        let (workspace, mut cx) = drawn_workspace(cx, space, 1280., 1.);
        // The freeze the test engages is the vertical sidebar's, and a
        // panel that stops being drawn releases it — a workspace in
        // horizontal tabs never draws one: the test shows the sidebar
        // the freeze lives in, as the app does when it hovers it.
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx))
        });
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        // A saved machine on disk, the way the app starts knowing one:
        // the sidebar lists it as connecting, no session list of it ever
        // arrived. Its address reaches nowhere — nothing of it arrives
        // but the lists the test serves below.
        let saved =
            SavedMachine::over_tailnet(&TailnetAddress::parse("tailscale://127.0.0.1:2").unwrap());
        let fingerprint = saved.fingerprint.clone();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("machines.json"),
            gentle_core::remote_machines::to_text(std::slice::from_ref(&saved)),
        )
        .unwrap();
        let doing = |id: &str, state: Activity, since: u64| SessionInfo {
            activity: Some(state),
            since: Some(since),
            ..SessionInfo::named(id, id)
        };
        cx.update(|_, cx| {
            remote::load(Some(store), Some(dir), false, cx);
            cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity));
        });
        let order = |cx: &mut VisualTestContext| {
            workspace.update(cx, |ws, cx| {
                let machine = &remote::get(cx).unwrap().machines()[0];
                ws.machine_session_order(machine, cx)
            })
        };
        // The pointer enters while the machine still connects.
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(true, cx));
        // Its first list arrives under the pointer holding no session:
        // there are no rows to hold, so the freeze waits — a draw over
        // the empty order makes no frozen view.
        re_serve(&fingerprint, &mut cx, &[], 1);
        assert!(order(&mut cx).is_empty());
        // A list with sessions arrives, and Last activity orders it —
        // the session working since 900 first — the freeze engaging
        // only now, seeded from the fresh order, never in the order
        // the list happened to bring them in.
        re_serve(
            &fingerprint,
            &mut cx,
            &[
                doing("old", Activity::Working, 30),
                doing("new", Activity::Working, 900),
            ],
            2,
        );
        assert_eq!(
            order(&mut cx),
            vec![1, 0],
            "the first rows show in the setting's order, not the arrival order"
        );
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(false, cx));
    }

    /// A machine's freeze seeds from the order the last frame painted,
    /// not the fresh order a change since that paint has already moved:
    /// the sidebar's renders note the drawn session ids, and an entry
    /// between frames — a leave and a re-entry before the leave's
    /// repaint, a re-served list having moved the fresh order in the
    /// meantime — freezes the order on screen, so a row never jumps
    /// under the pointer. (Like the module, the test is
    /// `cfg(all(test, unix))`: its relay harness, `recorded` and
    /// `server_side`, talks over UnixStream pairs.)
    #[gpui_kit::test]
    fn a_machines_freeze_seeds_from_the_order_the_last_frame_painted(cx: &mut TestAppContext) {
        use crate::features::workspace::{TabLayout, workspace_order};
        use gentle_core::remote_machines::TailnetAddress;
        use gentle_core::workspaces::WorkspaceOrder;
        use gpui_kit::VisualTestContext;
        use pi_rpc::remote::relay::Activity;

        // The re-served list arrives on the machine connection's own
        // reader thread.
        cx.executor().allow_parking();

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-session-painted-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let space = Space::new("app".into(), scratch.0.clone());
        let (workspace, mut cx) = drawn_workspace(cx, space, 1280., 1.);
        // The freeze the test engages is the vertical sidebar's, and a
        // panel that stops being drawn releases it — a workspace in
        // horizontal tabs never draws one: the test shows the sidebar
        // the freeze lives in, as the app does when it hovers it.
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx))
        });
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        let saved =
            SavedMachine::over_tailnet(&TailnetAddress::parse("tailscale://127.0.0.1").unwrap());
        let fingerprint = saved.fingerprint.clone();
        let doing = |id: &str, state: Activity, since: u64| SessionInfo {
            activity: Some(state),
            since: Some(since),
            ..SessionInfo::named(id, id)
        };
        cx.update(|_, cx| {
            remote::load(Some(store), Some(dir), false, cx);
            let (connection, _) = recorded();
            remote::serve_machine(
                saved,
                connection,
                &pi_rpc::remote::plain::hello(),
                vec![
                    doing("early", Activity::Idle, 30),
                    doing("late", Activity::Working, 900),
                ],
                cx,
            );
            cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity));
        });
        let order = |cx: &mut VisualTestContext| {
            workspace.update(cx, |ws, cx| {
                let machine = &remote::get(cx).unwrap().machines()[0];
                ws.machine_session_order(machine, cx)
            })
        };
        let draw = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        // The frame that painted the machine's rows drew `late` first
        // (Last activity: the working session since 900 before the idle
        // one) — a real render of the sidebar's machine rows, the paint
        // a later entry seeds the freeze from.
        draw(&mut cx);
        assert_eq!(order(&mut cx), vec![1, 0]);
        // The pointer enters: the freeze holds the painted order.
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(true, cx));
        assert_eq!(order(&mut cx), vec![1, 0]);
        // A re-served list makes `early` the newest — the repaint it
        // asks for draws the frozen order, so the paint a freeze seeds
        // from still shows `late` first.
        re_serve(
            &fingerprint,
            &mut cx,
            &[
                doing("early", Activity::Working, 2000),
                doing("late", Activity::Working, 900),
            ],
            2,
        );
        draw(&mut cx);
        // The repaint the re-served list asked for drew the frozen order
        // — the paint a later entry seeds the freeze from.
        assert_eq!(
            order(&mut cx),
            vec![1, 0],
            "the repaint the re-serve asked for draws the frozen order"
        );
        // The pointer leaves and re-enters within one update, before
        // the leave's repaint: the new freeze seeds from the order the
        // last frame painted, not the fresh one no frame has shown —
        // a row never jumps under the pointer that just arrived.
        workspace.update(&mut cx, |ws, cx| {
            ws.workspace_order_hover(false, cx);
            ws.workspace_order_hover(true, cx);
        });
        assert_eq!(
            order(&mut cx),
            vec![1, 0],
            "a leave and re-entry between frames freezes the order on screen"
        );
        // A genuine leave applies the fresh order: the session working
        // since 2000 leads.
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(false, cx));
        assert_eq!(
            order(&mut cx),
            vec![0, 1],
            "leaving applies the fresh order"
        );
    }

    /// A machine the sidebar's search hides entirely never says its
    /// order painted: the paint is noted only for the rows a frame
    /// really draws, so a list that lands while the search hides them
    /// and the freeze engages and re-engages before its repaint freezes
    /// the fresh order, which is what would draw once the search
    /// clears, never the pre-search one no hidden frame painted.
    /// (Like the module, the test is `cfg(all(test, unix))`: its relay
    /// harness, `recorded` and `server_side`, talks over UnixStream
    /// pairs.)
    #[gpui_kit::test]
    fn a_machine_a_search_hides_never_painted_its_order(cx: &mut TestAppContext) {
        use crate::features::workspace::{TabLayout, workspace_order};
        use gentle_core::remote_machines::TailnetAddress;
        use gentle_core::workspaces::WorkspaceOrder;
        use gpui_kit::VisualTestContext;
        use pi_rpc::remote::relay::Activity;

        // The re-served list arrives on the machine connection's own
        // reader thread.
        cx.executor().allow_parking();

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-session-hidden-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let space = Space::new("app".into(), scratch.0.clone());
        let (workspace, mut cx) = drawn_workspace(cx, space, 1280., 1.);
        // The freeze the test engages is the vertical sidebar's, and a
        // panel that stops being drawn releases it — a workspace in
        // horizontal tabs never draws one: the test shows the sidebar
        // the freeze lives in, as the app does when it hovers it.
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx))
        });
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        let saved =
            SavedMachine::over_tailnet(&TailnetAddress::parse("tailscale://127.0.0.1").unwrap());
        let fingerprint = saved.fingerprint.clone();
        let doing = |id: &str, state: Activity, since: u64| SessionInfo {
            activity: Some(state),
            since: Some(since),
            ..SessionInfo::named(id, id)
        };
        cx.update(|_, cx| {
            remote::load(Some(store), Some(dir), false, cx);
            let (connection, _) = recorded();
            remote::serve_machine(
                saved,
                connection,
                &pi_rpc::remote::plain::hello(),
                vec![
                    doing("old", Activity::Working, 900),
                    doing("base", Activity::Working, 50),
                ],
                cx,
            );
            cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity));
        });
        let draw = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        let order = |cx: &mut VisualTestContext| {
            workspace.update(cx, |ws, cx| {
                let machine = &remote::get(cx).unwrap().machines()[0];
                ws.machine_session_order(machine, cx)
            })
        };
        let search = |cx: &mut VisualTestContext, text: &str| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                workspace.update(cx, |ws, cx| {
                    ws.tab_search
                        .update(cx, |input, cx| input.set_value(text, window, cx));
                })
            });
            cx.run_until_parked();
        };
        // The frame that painted the machine's rows drew `old` first
        // (Last activity: the working session since 900 before the one
        // since 50).
        draw(&mut cx);
        assert_eq!(order(&mut cx), vec![0, 1]);
        // A search nothing matches hides the machine entirely, and the
        // pointer enters: no row of it paints under the search, so the
        // freeze seeds from the fresh order — the same as the painted
        // one so far.
        search(&mut cx, "zzz");
        draw(&mut cx);
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(true, cx));
        assert_eq!(order(&mut cx), vec![0, 1]);
        // A re-served list makes `base` the newest while the freeze
        // holds — no row of it painting still.
        re_serve(
            &fingerprint,
            &mut cx,
            &[
                doing("old", Activity::Working, 900),
                doing("base", Activity::Working, 2000),
            ],
            2,
        );
        // The pointer leaves and re-enters within one update, before
        // the leave's repaint: no frame painted the machine under the
        // search, so the new freeze seeds from the fresh order — and
        // the search clearing while it holds shows that one, not the
        // pre-search order no hidden frame painted.
        workspace.update(&mut cx, |ws, cx| {
            ws.workspace_order_hover(false, cx);
            ws.workspace_order_hover(true, cx);
        });
        search(&mut cx, "");
        assert_eq!(
            order(&mut cx),
            vec![1, 0],
            "the search clearing while frozen shows the fresh order, not the pre-search one"
        );
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(false, cx));
    }

    /// Sessions that come to a machine while the sidebar's freeze holds
    /// its rows append at the end of them, one after another in arrival
    /// order: every draw re-sorts the fresh order, which would otherwise
    /// move a row already drawn under the pointer when a later arrival
    /// sorts ahead of an earlier one. (Like the module, the test is
    /// `cfg(all(test, unix))`: its relay harness, `recorded` and
    /// `server_side`, talks over UnixStream pairs.)
    #[gpui_kit::test]
    fn sessions_coming_under_a_frozen_machine_append_in_arrival_order(cx: &mut TestAppContext) {
        use crate::features::workspace::{TabLayout, workspace_order};
        use gentle_core::remote_machines::TailnetAddress;
        use gentle_core::workspaces::WorkspaceOrder;
        use gpui_kit::VisualTestContext;
        use pi_rpc::remote::relay::Activity;

        // The re-served lists arrive on the machine connection's own
        // reader thread.
        cx.executor().allow_parking();

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-session-arrivals-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let space = Space::new("app".into(), scratch.0.clone());
        let (workspace, mut cx) = drawn_workspace(cx, space, 1280., 1.);
        // The freeze the test engages is the vertical sidebar's, and a
        // panel that stops being drawn releases it — a workspace in
        // horizontal tabs never draws one: the test shows the sidebar
        // the freeze lives in, as the app does when it hovers it.
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx))
        });
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        let saved =
            SavedMachine::over_tailnet(&TailnetAddress::parse("tailscale://127.0.0.1").unwrap());
        let fingerprint = saved.fingerprint.clone();
        let doing = |id: &str, state: Activity, since: u64| SessionInfo {
            activity: Some(state),
            since: Some(since),
            ..SessionInfo::named(id, id)
        };
        cx.update(|_, cx| {
            remote::load(Some(store), Some(dir), false, cx);
            let (connection, _) = recorded();
            remote::serve_machine(
                saved,
                connection,
                &pi_rpc::remote::plain::hello(),
                vec![
                    doing("old", Activity::Working, 900),
                    doing("base", Activity::Working, 50),
                ],
                cx,
            );
            cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity));
        });
        let order = |cx: &mut VisualTestContext| {
            workspace.update(cx, |ws, cx| {
                let machine = &remote::get(cx).unwrap().machines()[0];
                ws.machine_session_order(machine, cx)
            })
        };
        // The pointer over the sidebar freezes the rows as drawn.
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(true, cx));
        assert_eq!(order(&mut cx), vec![0, 1]);
        // A first session comes: it appends after the frozen rows.
        let (ours, server) = server_side();
        cx.update(|_, cx| {
            remote::reconnect(
                &fingerprint,
                Some(ours),
                &pi_rpc::remote::plain::hello(),
                cx,
            )
        });
        server
            .send(&pi_rpc::remote::relay::sessions(&[
                doing("old", Activity::Working, 900),
                doing("base", Activity::Working, 50),
                doing("first", Activity::Working, 100),
            ]))
            .unwrap();
        // The message is read on the connection's own thread.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while cx.update(|_, cx| {
            remote::get(cx)
                .unwrap()
                .machines()
                .iter()
                .find(|machine| machine.saved.fingerprint == fingerprint)
                .unwrap()
                .sessions_listed()
        }) < 2
        {
            assert!(
                std::time::Instant::now() < deadline,
                "the new sessions message never arrived"
            );
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(order(&mut cx), vec![0, 1, 2], "the first arrival appends");
        // A second session comes, one that sorts ahead of the first in
        // the fresh order (`since` 200 over 100): the earlier arrival
        // keeps the row it drew under the pointer — arrivals append, the
        // freeze never re-sorts what it has already drawn.
        let (ours, server) = server_side();
        cx.update(|_, cx| {
            remote::reconnect(
                &fingerprint,
                Some(ours),
                &pi_rpc::remote::plain::hello(),
                cx,
            )
        });
        server
            .send(&pi_rpc::remote::relay::sessions(&[
                doing("old", Activity::Working, 900),
                doing("base", Activity::Working, 50),
                doing("first", Activity::Working, 100),
                doing("second", Activity::Working, 200),
            ]))
            .unwrap();
        // The message is read on the connection's own thread.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while cx.update(|_, cx| {
            remote::get(cx)
                .unwrap()
                .machines()
                .iter()
                .find(|machine| machine.saved.fingerprint == fingerprint)
                .unwrap()
                .sessions_listed()
        }) < 3
        {
            assert!(
                std::time::Instant::now() < deadline,
                "the new sessions message never arrived"
            );
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(
            order(&mut cx),
            vec![0, 1, 2, 3],
            "arrival order: the first stays, the second appends after it"
        );
        // Leaving applies the fresh order: the second, last changed
        // most recently, moves ahead of the first.
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(false, cx));
        assert_eq!(
            order(&mut cx),
            vec![0, 3, 2, 1],
            "leaving applies the fresh order"
        );
    }

    /// A machine's arrivals keep the order its lists first brought them
    /// in — recorded as each list arrives on the machine, never taken
    /// from the latest list alone: a re-serve that lands before the
    /// next draw cannot reorder an earlier arrival, so drawing between
    /// two lists and not drawing until the second one both append the
    /// sessions in the order they came. A session that leaves the list
    /// drops from the rows while it is gone and takes its frozen place
    /// back when its server lists it again — its id is the session
    /// itself, not a name a new row could reuse. (Like the module, the
    /// test is `cfg(all(test, unix))`: its relay harness, `recorded` and
    /// `server_side`, talks over UnixStream pairs.)
    #[gpui_kit::test]
    fn machine_arrivals_keep_the_order_their_lists_first_brought(cx: &mut TestAppContext) {
        use crate::features::workspace::{TabLayout, workspace_order};
        use gentle_core::remote_machines::TailnetAddress;
        use gentle_core::workspaces::WorkspaceOrder;
        use gpui_kit::VisualTestContext;
        use pi_rpc::remote::relay::Activity;

        // The re-served lists arrive on the machine connection's own
        // reader thread.
        cx.executor().allow_parking();

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-session-listed-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let space = Space::new("app".into(), scratch.0.clone());
        let (workspace, mut cx) = drawn_workspace(cx, space, 1280., 1.);
        // The freeze the test engages is the vertical sidebar's, and a
        // panel that stops being drawn releases it — a workspace in
        // horizontal tabs never draws one: the test shows the sidebar
        // the freeze lives in, as the app does when it hovers it.
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx))
        });
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        let saved =
            SavedMachine::over_tailnet(&TailnetAddress::parse("tailscale://127.0.0.1").unwrap());
        let fingerprint = saved.fingerprint.clone();
        let doing = |id: &str, state: Activity, since: u64| SessionInfo {
            activity: Some(state),
            since: Some(since),
            ..SessionInfo::named(id, id)
        };
        cx.update(|_, cx| {
            remote::load(Some(store), Some(dir), false, cx);
            let (connection, _) = recorded();
            remote::serve_machine(
                saved,
                connection,
                &pi_rpc::remote::plain::hello(),
                vec![doing("old", Activity::Working, 900)],
                cx,
            );
            cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity));
        });
        let order = |cx: &mut VisualTestContext| {
            workspace.update(cx, |ws, cx| {
                let machine = &remote::get(cx).unwrap().machines()[0];
                ws.machine_session_order(machine, cx)
            })
        };
        // The pointer over the sidebar freezes the rows as drawn.
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(true, cx));
        assert_eq!(order(&mut cx), vec![0]);
        // Two lists land before the next draw: one that brings `first`,
        // then one that inserts `second` ahead of it in the list. The
        // arrivals still append in the order they came — `first`
        // before `second` — never in the latest list's own order.
        let (ours, server) = server_side();
        cx.update(|_, cx| {
            remote::reconnect(
                &fingerprint,
                Some(ours),
                &pi_rpc::remote::plain::hello(),
                cx,
            )
        });
        server
            .send(&pi_rpc::remote::relay::sessions(&[
                doing("old", Activity::Working, 900),
                doing("first", Activity::Working, 100),
            ]))
            .unwrap();
        // The message is read on the connection's own thread; no draw
        // happens between the two lists.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while cx.update(|_, cx| {
            remote::get(cx)
                .unwrap()
                .machines()
                .iter()
                .find(|machine| machine.saved.fingerprint == fingerprint)
                .unwrap()
                .sessions_listed()
        }) < 2
        {
            assert!(
                std::time::Instant::now() < deadline,
                "the new sessions message never arrived"
            );
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let (ours, server) = server_side();
        cx.update(|_, cx| {
            remote::reconnect(
                &fingerprint,
                Some(ours),
                &pi_rpc::remote::plain::hello(),
                cx,
            )
        });
        server
            .send(&pi_rpc::remote::relay::sessions(&[
                doing("old", Activity::Working, 900),
                doing("second", Activity::Working, 200),
                doing("first", Activity::Working, 100),
            ]))
            .unwrap();
        // The message is read on the connection's own thread.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while cx.update(|_, cx| {
            remote::get(cx)
                .unwrap()
                .machines()
                .iter()
                .find(|machine| machine.saved.fingerprint == fingerprint)
                .unwrap()
                .sessions_listed()
        }) < 3
        {
            assert!(
                std::time::Instant::now() < deadline,
                "the new sessions message never arrived"
            );
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(
            order(&mut cx),
            vec![0, 2, 1],
            "the arrivals append in the order their lists brought them, \
             not the latest list's own order"
        );
        // Drawing between the lists gives the same: a list that brings
        // `third` draws it, and one that lands before the next draw and
        // inserts `fourth` ahead of it still appends `fourth` after it.
        let (ours, server) = server_side();
        cx.update(|_, cx| {
            remote::reconnect(
                &fingerprint,
                Some(ours),
                &pi_rpc::remote::plain::hello(),
                cx,
            )
        });
        server
            .send(&pi_rpc::remote::relay::sessions(&[
                doing("old", Activity::Working, 900),
                doing("third", Activity::Working, 300),
                doing("second", Activity::Working, 200),
                doing("first", Activity::Working, 100),
            ]))
            .unwrap();
        // The message is read on the connection's own thread.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while cx.update(|_, cx| {
            remote::get(cx)
                .unwrap()
                .machines()
                .iter()
                .find(|machine| machine.saved.fingerprint == fingerprint)
                .unwrap()
                .sessions_listed()
        }) < 4
        {
            assert!(
                std::time::Instant::now() < deadline,
                "the new sessions message never arrived"
            );
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(
            order(&mut cx),
            vec![0, 3, 2, 1],
            "an arrival the draw saw appends just the same"
        );
        let (ours, server) = server_side();
        cx.update(|_, cx| {
            remote::reconnect(
                &fingerprint,
                Some(ours),
                &pi_rpc::remote::plain::hello(),
                cx,
            )
        });
        server
            .send(&pi_rpc::remote::relay::sessions(&[
                doing("old", Activity::Working, 900),
                doing("fourth", Activity::Working, 400),
                doing("third", Activity::Working, 300),
                doing("second", Activity::Working, 200),
                doing("first", Activity::Working, 100),
            ]))
            .unwrap();
        // The message is read on the connection's own thread.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while cx.update(|_, cx| {
            remote::get(cx)
                .unwrap()
                .machines()
                .iter()
                .find(|machine| machine.saved.fingerprint == fingerprint)
                .unwrap()
                .sessions_listed()
        }) < 5
        {
            assert!(
                std::time::Instant::now() < deadline,
                "the new sessions message never arrived"
            );
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(
            order(&mut cx),
            vec![0, 4, 3, 2, 1],
            "the arrival the skipped draw never saw appends after the earlier one"
        );
        // A session that leaves the list drops from the rows while it
        // is gone — `second` here.
        let (ours, server) = server_side();
        cx.update(|_, cx| {
            remote::reconnect(
                &fingerprint,
                Some(ours),
                &pi_rpc::remote::plain::hello(),
                cx,
            )
        });
        server
            .send(&pi_rpc::remote::relay::sessions(&[
                doing("old", Activity::Working, 900),
                doing("third", Activity::Working, 300),
                doing("first", Activity::Working, 100),
            ]))
            .unwrap();
        // The message is read on the connection's own thread.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while cx.update(|_, cx| {
            remote::get(cx)
                .unwrap()
                .machines()
                .iter()
                .find(|machine| machine.saved.fingerprint == fingerprint)
                .unwrap()
                .sessions_listed()
        }) < 6
        {
            assert!(
                std::time::Instant::now() < deadline,
                "the new sessions message never arrived"
            );
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(
            order(&mut cx),
            vec![0, 2, 1],
            "the session that left the list drops from the rows"
        );
        // And it takes its frozen place back when its server lists it
        // again — the same session, not a new arrival at the end.
        let (ours, server) = server_side();
        cx.update(|_, cx| {
            remote::reconnect(
                &fingerprint,
                Some(ours),
                &pi_rpc::remote::plain::hello(),
                cx,
            )
        });
        server
            .send(&pi_rpc::remote::relay::sessions(&[
                doing("old", Activity::Working, 900),
                doing("second", Activity::Working, 200),
                doing("third", Activity::Working, 300),
                doing("first", Activity::Working, 100),
            ]))
            .unwrap();
        // The message is read on the connection's own thread.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while cx.update(|_, cx| {
            remote::get(cx)
                .unwrap()
                .machines()
                .iter()
                .find(|machine| machine.saved.fingerprint == fingerprint)
                .unwrap()
                .sessions_listed()
        }) < 7
        {
            assert!(
                std::time::Instant::now() < deadline,
                "the new sessions message never arrived"
            );
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(
            order(&mut cx),
            vec![0, 3, 1, 2],
            "the session that came back takes its frozen place, not a new one"
        );
    }

    /// A machine's list can go empty while the sidebar's freeze holds
    /// its rows — every session closed at once — and a drag that ends
    /// over the sidebar makes the hover report the pointer over the
    /// panel again, a re-entry whose rebuild must not drop the frozen
    /// view the empty list would lose: the machine's rows froze under
    /// the pointer, so the sessions that come back — their activity
    /// reversed, the setting's fresh order the other way around —
    /// keep the order they froze in while the pointer stays. Only a
    /// machine with no view yet waits for rows
    /// ([`a_machine_whose_first_list_comes_empty_freezes_only_once_rows_arrive`]).
    /// (Like the module, the test is `cfg(all(test, unix))`: its relay
    /// harness, `recorded` and `server_side`, talks over UnixStream
    /// pairs.)
    #[gpui_kit::test]
    fn a_machine_whose_list_empties_under_a_drag_keeps_its_frozen_order(cx: &mut TestAppContext) {
        use crate::features::workspace::{TabLayout, workspace_order};
        use gentle_core::remote_machines::TailnetAddress;
        use gentle_core::workspaces::WorkspaceOrder;
        use gpui_kit::VisualTestContext;
        use pi_rpc::remote::relay::Activity;

        // The re-served lists arrive on the machine connection's own
        // reader thread.
        cx.executor().allow_parking();

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-session-empty-drag-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let space = Space::new("app".into(), scratch.0.clone());
        let (workspace, mut cx) = drawn_workspace(cx, space, 1280., 1.);
        // The freeze the test engages is the vertical sidebar's, and a
        // panel that stops being drawn releases it — a workspace in
        // horizontal tabs never draws one: the test shows the sidebar
        // the freeze lives in, as the app does when it hovers it.
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx))
        });
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        let saved =
            SavedMachine::over_tailnet(&TailnetAddress::parse("tailscale://127.0.0.1").unwrap());
        let fingerprint = saved.fingerprint.clone();
        let doing = |id: &str, state: Activity, since: u64| SessionInfo {
            activity: Some(state),
            since: Some(since),
            ..SessionInfo::named(id, id)
        };
        cx.update(|_, cx| {
            remote::load(Some(store), Some(dir), false, cx);
            let (connection, _) = recorded();
            remote::serve_machine(
                saved,
                connection,
                &pi_rpc::remote::plain::hello(),
                vec![
                    doing("a", Activity::Working, 900),
                    doing("b", Activity::Working, 100),
                ],
                cx,
            );
            cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity));
        });
        let order = |cx: &mut VisualTestContext| {
            workspace.update(cx, |ws, cx| {
                let machine = &remote::get(cx).unwrap().machines()[0];
                ws.machine_session_order(machine, cx)
            })
        };
        // The pointer over the sidebar freezes the rows as drawn: `a`,
        // the most recently active one, first.
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(true, cx));
        assert_eq!(order(&mut cx), vec![0, 1]);
        // A drag holds the freeze open, and the machine's list goes
        // empty while it runs: no row draws, the view's freeze
        // surviving it.
        workspace.update(&mut cx, |ws, cx| {
            ws.workspace_order_drag_over_panel(true, cx)
        });
        re_serve(&fingerprint, &mut cx, &[], 2);
        assert!(order(&mut cx).is_empty());
        // The drag ends over the sidebar and the hover reports the
        // pointer over the panel again: the rebuild the re-entry makes
        // keeps the machine's frozen view through its empty list.
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_drag_ended(true, cx));
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(true, cx));
        // The sessions come back with their activity reversed — `b` now
        // the most recently active one — and keep the frozen order
        // while the pointer stays: `a` first, as it froze.
        re_serve(
            &fingerprint,
            &mut cx,
            &[
                doing("a", Activity::Working, 100),
                doing("b", Activity::Working, 900),
            ],
            3,
        );
        assert_eq!(
            order(&mut cx),
            vec![0, 1],
            "the returning sessions keep the frozen order while the pointer stays"
        );
        // Leaving applies the fresh order: `b`, now the most active
        // one, first.
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(false, cx));
        assert_eq!(
            order(&mut cx),
            vec![1, 0],
            "leaving applies the fresh order"
        );
    }

    /// Serve `fingerprint`'s machine `sessions` as a fresh list and wait
    /// for it: each re-serve reconnects the machine, and `listed` counts
    /// the lists it has taken, the counter surviving the connection's
    /// loss. The message is read on the connection's own thread.
    fn re_serve(
        fingerprint: &str,
        cx: &mut gpui_kit::TestAppContext,
        sessions: &[SessionInfo],
        listed: u64,
    ) {
        let (ours, server) = server_side();
        cx.update(|cx| {
            remote::reconnect(fingerprint, Some(ours), &pi_rpc::remote::plain::hello(), cx)
        });
        server
            .send(&pi_rpc::remote::relay::sessions(sessions))
            .unwrap();
        wait_listed(fingerprint, cx, listed);
    }

    /// Wait until `fingerprint`'s machine has taken `listed` lists.
    fn wait_listed(fingerprint: &str, cx: &mut gpui_kit::TestAppContext, listed: u64) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while cx.update(|cx| {
            remote::get(cx)
                .unwrap()
                .machines()
                .iter()
                .find(|machine| machine.saved.fingerprint == fingerprint)
                .unwrap()
                .sessions_listed()
        }) < listed
        {
            assert!(
                std::time::Instant::now() < deadline,
                "the new sessions message never arrived"
            );
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// A session that leaves its machine's list while the sidebar's
    /// freeze holds its rows and comes back before it lifts keeps the
    /// place it first drew — its first-seen arrival rank — whether a
    /// draw separates the two server lists or none does: the freeze
    /// keeps the record's every arrival, so the returning session is
    /// no new arrival at the end. (Like the module, the test is
    /// `cfg(all(test, unix))`: its relay harness, `recorded` and
    /// `server_side`, talks over UnixStream pairs.)
    #[gpui_kit::test]
    fn a_returning_session_keeps_its_first_arrival_under_a_frozen_machine(cx: &mut TestAppContext) {
        use crate::features::workspace::{TabLayout, workspace_order};
        use gentle_core::remote_machines::TailnetAddress;
        use gentle_core::workspaces::WorkspaceOrder;
        use gpui_kit::VisualTestContext;
        use pi_rpc::remote::relay::Activity;

        // The re-served lists arrive on the machine connection's own
        // reader thread.
        cx.executor().allow_parking();

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-session-rank-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let space = Space::new("app".into(), scratch.0.clone());
        let (workspace, mut cx) = drawn_workspace(cx, space, 1280., 1.);
        // The freeze the test engages is the vertical sidebar's, and a
        // panel that stops being drawn releases it — a workspace in
        // horizontal tabs never draws one: the test shows the sidebar
        // the freeze lives in, as the app does when it hovers it.
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx))
        });
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        let saved =
            SavedMachine::over_tailnet(&TailnetAddress::parse("tailscale://127.0.0.1").unwrap());
        let fingerprint = saved.fingerprint.clone();
        let doing = |id: &str, state: Activity, since: u64| SessionInfo {
            activity: Some(state),
            since: Some(since),
            ..SessionInfo::named(id, id)
        };
        cx.update(|_, cx| {
            remote::load(Some(store), Some(dir), false, cx);
            let (connection, _) = recorded();
            remote::serve_machine(
                saved,
                connection,
                &pi_rpc::remote::plain::hello(),
                vec![
                    doing("old", Activity::Working, 900),
                    doing("base", Activity::Working, 50),
                ],
                cx,
            );
            cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity));
        });
        let order = |cx: &mut VisualTestContext| {
            workspace.update(cx, |ws, cx| {
                let machine = &remote::get(cx).unwrap().machines()[0];
                ws.machine_session_order(machine, cx)
            })
        };
        let arrivals = |cx: &mut VisualTestContext| {
            workspace.update(cx, |_, cx| {
                remote::get(cx).unwrap().machines()[0]
                    .session_arrivals()
                    .to_vec()
            })
        };
        // The pointer over the sidebar freezes the rows as drawn.
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(true, cx));
        assert_eq!(order(&mut cx), vec![0, 1]);
        // `old` leaves the list and returns, no draw between the two
        // lists: the freeze keeps its arrival in the record, and it
        // draws at the place it first drew.
        re_serve(
            &fingerprint,
            &mut cx,
            &[doing("base", Activity::Working, 50)],
            2,
        );
        assert_eq!(
            arrivals(&mut cx),
            ["old", "base"],
            "the freeze keeps the departed session's arrival"
        );
        re_serve(
            &fingerprint,
            &mut cx,
            &[
                doing("old", Activity::Working, 900),
                doing("base", Activity::Working, 50),
            ],
            3,
        );
        assert_eq!(
            order(&mut cx),
            vec![0, 1],
            "no draw between the lists: the returning session keeps its rank"
        );
        // A draw between the two lists gives the same: the gone
        // session's row drops from the drawn ones, and the one that
        // comes back takes the place it first drew.
        re_serve(
            &fingerprint,
            &mut cx,
            &[doing("base", Activity::Working, 50)],
            4,
        );
        assert_eq!(order(&mut cx), vec![0], "the gone session's row drops");
        re_serve(
            &fingerprint,
            &mut cx,
            &[
                doing("old", Activity::Working, 900),
                doing("base", Activity::Working, 50),
            ],
            5,
        );
        assert_eq!(
            order(&mut cx),
            vec![0, 1],
            "a draw between the lists changes nothing"
        );
        assert_eq!(
            arrivals(&mut cx),
            ["old", "base"],
            "the record keeps the session's first arrival through it all"
        );
    }

    /// With no freeze over its rows, a machine's arrival record stays as
    /// long as its list: a session the list no longer shows leaves the
    /// record with it, so the record never grows past the sessions its
    /// server still lists, and one that comes back is a new arrival at
    /// the end. (Like the module, the test is `cfg(all(test, unix))`:
    /// its relay harness, `recorded` and `server_side`, talks over
    /// UnixStream pairs.)
    #[gpui_kit::test]
    fn no_freeze_prunes_a_departed_session_from_the_arrivals(cx: &mut TestAppContext) {
        use gentle_core::remote_machines::TailnetAddress;
        use pi_rpc::remote::relay::Activity;

        // The re-served lists arrive on the machine connection's own
        // reader thread.
        cx.executor().allow_parking();

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-session-prune-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        let saved =
            SavedMachine::over_tailnet(&TailnetAddress::parse("tailscale://127.0.0.1").unwrap());
        let fingerprint = saved.fingerprint.clone();
        let doing = |id: &str, state: Activity, since: u64| SessionInfo {
            activity: Some(state),
            since: Some(since),
            ..SessionInfo::named(id, id)
        };
        let arrivals = |cx: &mut gpui_kit::TestAppContext| {
            cx.update(|cx| {
                remote::get(cx).unwrap().machines()[0]
                    .session_arrivals()
                    .to_vec()
            })
        };
        cx.update(|cx| {
            remote::load(Some(store), Some(dir), false, cx);
            let (connection, _) = recorded();
            remote::serve_machine(
                saved,
                connection,
                &pi_rpc::remote::plain::hello(),
                vec![
                    doing("old", Activity::Working, 900),
                    doing("base", Activity::Working, 50),
                ],
                cx,
            );
        });
        assert_eq!(
            arrivals(&mut *cx),
            ["old", "base"],
            "the record starts as the sessions the machine listed"
        );
        // No pointer over any sidebar of this app: no freeze ever
        // holds the machine's rows, so its list alone bounds the record.
        re_serve(
            &fingerprint,
            &mut *cx,
            &[doing("base", Activity::Working, 50)],
            2,
        );
        assert_eq!(
            arrivals(&mut *cx),
            ["base"],
            "no freeze holds its rows: the departed session leaves the record"
        );
        re_serve(
            &fingerprint,
            &mut *cx,
            &[
                doing("old", Activity::Working, 900),
                doing("base", Activity::Working, 50),
            ],
            3,
        );
        assert_eq!(
            arrivals(&mut *cx),
            ["base", "old"],
            "the session that comes back appends as a new arrival"
        );
    }

    /// A session that leaves its machine's list while the sidebar's
    /// freeze holds its rows keeps its arrival in the record — so one
    /// that comes back before the freeze lifts takes its first-seen
    /// place — but the rank expires with the freeze: a machine that
    /// leaves the frozen set has its record pruned to its live
    /// sessions right then, not only when its next unfrozen list
    /// arrives, so the departed session comes back as a new arrival
    /// at the end, never ahead of the rows drawn without it — the
    /// drawn order itself says so, under a new freeze, behind a
    /// newcomer that arrived before it returned. (Like the module,
    /// the test is `cfg(all(test, unix))`: its relay harness,
    /// `recorded` and `server_side`, talks over UnixStream pairs.)
    #[gpui_kit::test]
    fn a_departed_sessions_rank_expires_when_the_freeze_lifts(cx: &mut TestAppContext) {
        use crate::features::workspace::{TabLayout, workspace_order};
        use gentle_core::remote_machines::TailnetAddress;
        use gentle_core::workspaces::WorkspaceOrder;
        use gpui_kit::VisualTestContext;
        use pi_rpc::remote::relay::Activity;

        // The re-served lists arrive on the machine connection's own
        // reader thread.
        cx.executor().allow_parking();

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-session-expire-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let space = Space::new("app".into(), scratch.0.clone());
        let (workspace, mut cx) = drawn_workspace(cx, space, 1280., 1.);
        // The freeze the test engages is the vertical sidebar's, and a
        // panel that stops being drawn releases it — a workspace in
        // horizontal tabs never draws one: the test shows the sidebar
        // the freeze lives in, as the app does when it hovers it.
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx))
        });
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        let saved =
            SavedMachine::over_tailnet(&TailnetAddress::parse("tailscale://127.0.0.1").unwrap());
        let fingerprint = saved.fingerprint.clone();
        let doing = |id: &str, state: Activity, since: u64| SessionInfo {
            activity: Some(state),
            since: Some(since),
            ..SessionInfo::named(id, id)
        };
        cx.update(|_, cx| {
            remote::load(Some(store), Some(dir), false, cx);
            let (connection, _) = recorded();
            remote::serve_machine(
                saved,
                connection,
                &pi_rpc::remote::plain::hello(),
                vec![
                    doing("old", Activity::Working, 900),
                    doing("base", Activity::Working, 50),
                ],
                cx,
            );
            cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity));
        });
        let order = |cx: &mut VisualTestContext| {
            workspace.update(cx, |ws, cx| {
                let machine = &remote::get(cx).unwrap().machines()[0];
                ws.machine_session_order(machine, cx)
            })
        };
        let arrivals = |cx: &mut VisualTestContext| {
            workspace.update(cx, |_, cx| {
                remote::get(cx).unwrap().machines()[0]
                    .session_arrivals()
                    .to_vec()
            })
        };
        // The pointer over the sidebar freezes the rows as drawn.
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(true, cx));
        assert_eq!(order(&mut cx), vec![0, 1]);
        // `old` leaves the list under the freeze: the record keeps its
        // arrival, and its row drops.
        re_serve(
            &fingerprint,
            &mut cx,
            &[doing("base", Activity::Working, 50)],
            2,
        );
        assert_eq!(
            arrivals(&mut cx),
            ["old", "base"],
            "the freeze keeps the departed session's arrival while it holds"
        );
        assert_eq!(order(&mut cx), vec![0], "the gone session's row drops");
        // The freeze lifts, no list between: the departed id expires
        // with it, instead of surviving until the next unfrozen list.
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(false, cx));
        assert_eq!(
            arrivals(&mut cx),
            ["base"],
            "the freeze released: the departed session's rank expires at once"
        );
        // The rows draw without the departed session — the paint the
        // next freeze seeds from — and a new freeze takes it.
        let draw = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        draw(&mut cx);
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(true, cx));
        // A newcomer arrives under the freeze, then the departed
        // session comes back: the expired rank puts it behind both —
        // the rows drawn without it and the one that arrived under the
        // freeze — never ahead of them. The drawn order says so, not
        // only the record: a retained rank would draw `old` back at
        // its old place, ahead of `new`.
        re_serve(
            &fingerprint,
            &mut cx,
            &[
                doing("base", Activity::Working, 50),
                doing("new", Activity::Working, 100),
            ],
            3,
        );
        assert_eq!(
            order(&mut cx),
            vec![0, 1],
            "the newcomer appends behind the row that stayed"
        );
        re_serve(
            &fingerprint,
            &mut cx,
            &[
                doing("old", Activity::Working, 900),
                doing("base", Activity::Working, 50),
                doing("new", Activity::Working, 100),
            ],
            4,
        );
        assert_eq!(
            order(&mut cx),
            vec![1, 2, 0],
            "the returning session draws after the rows drawn without it"
        );
        assert_eq!(
            arrivals(&mut cx),
            ["base", "new", "old"],
            "the returning session appends after the freeze it left under"
        );
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(false, cx));
    }

    /// A frame that draws no machine rows drops the painted orders:
    /// after the compact rail takes over — the rail draws no machine
    /// rows — an entry seeds the freeze from the fresh order, which is
    /// what would draw, never from an order the expanded sidebar
    /// painted that a list since has made stale. (Like the module,
    /// the test is `cfg(all(test, unix))`: its relay harness,
    /// `recorded` and `server_side`, talks over UnixStream pairs.)
    #[gpui_kit::test]
    fn a_frame_without_machine_rows_drops_the_painted_order(cx: &mut TestAppContext) {
        use crate::features::workspace::{TabLayout, workspace_order};
        use gentle_core::remote_machines::TailnetAddress;
        use gentle_core::workspaces::WorkspaceOrder;
        use gpui_kit::VisualTestContext;
        use pi_rpc::remote::relay::Activity;

        // The re-served list arrives on the machine connection's own
        // reader thread.
        cx.executor().allow_parking();

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-session-rail-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let space = Space::new("app".into(), scratch.0.clone());
        let (workspace, mut cx) = drawn_workspace(cx, space, 1280., 1.);
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx))
        });
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        let saved =
            SavedMachine::over_tailnet(&TailnetAddress::parse("tailscale://127.0.0.1").unwrap());
        let fingerprint = saved.fingerprint.clone();
        let doing = |id: &str, state: Activity, since: u64| SessionInfo {
            activity: Some(state),
            since: Some(since),
            ..SessionInfo::named(id, id)
        };
        cx.update(|_, cx| {
            remote::load(Some(store), Some(dir), false, cx);
            let (connection, _) = recorded();
            remote::serve_machine(
                saved,
                connection,
                &pi_rpc::remote::plain::hello(),
                vec![
                    doing("early", Activity::Idle, 30),
                    doing("late", Activity::Working, 900),
                ],
                cx,
            );
            cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity));
        });
        let draw = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        let order = |cx: &mut VisualTestContext| {
            workspace.update(cx, |ws, cx| {
                let machine = &remote::get(cx).unwrap().machines()[0];
                ws.machine_session_order(machine, cx)
            })
        };
        // The expanded sidebar paints the machine's rows: `late` first
        // (Last activity: the working session since 900 before the
        // idle one).
        draw(&mut cx);
        assert_eq!(order(&mut cx), vec![1, 0]);
        // The sidebar compacts: the rail draws no machine rows, and the
        // frame it paints drops what the expanded one had.
        workspace.update(&mut cx, |ws, cx| ws.set_sidebar_compact(true, cx));
        draw(&mut cx);
        // A re-served list makes `early` the newest and brings
        // `fresh` — no frame has painted their order.
        re_serve(
            &fingerprint,
            &mut cx,
            &[
                doing("early", Activity::Working, 2000),
                doing("late", Activity::Working, 900),
                doing("fresh", Activity::Working, 100),
            ],
            2,
        );
        // Entering the rail freezes from the fresh order, which is
        // what would draw: the rail painted no machine rows since the
        // expanded sidebar last did.
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(true, cx));
        assert_eq!(
            order(&mut cx),
            vec![0, 1, 2],
            "an entry after the rail seeds from the fresh order, not a stale paint"
        );
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(false, cx));
    }

    /// The painted order is noted only as the sidebar renders a
    /// machine's rows: a read outside that render — the workspace
    /// chip's machine lists, the same computation `menu.rs` makes —
    /// never stands in for one, so an entry after it seeds from the
    /// fresh order, which is what would draw, never from an order no
    /// frame painted. The chip reads while the freeze holds the
    /// machine's rows under the compact rail, no machine row painted
    /// since the expanded sidebar last was: its frozen order is not
    /// the paint a re-entry freezes. (Like the module, the test is
    /// `cfg(all(test, unix))`: its relay harness, `recorded` and
    /// `server_side`, talks over UnixStream pairs.)
    #[gpui_kit::test]
    fn a_read_outside_the_sidebars_rows_never_rewrites_the_paint(cx: &mut TestAppContext) {
        use crate::features::workspace::{TabLayout, workspace_order};
        use gentle_core::remote_machines::TailnetAddress;
        use gentle_core::workspaces::WorkspaceOrder;
        use gpui_kit::VisualTestContext;
        use pi_rpc::remote::relay::Activity;

        // The re-served list arrives on the machine connection's own
        // reader thread.
        cx.executor().allow_parking();

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-session-chip-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let space = Space::new("app".into(), scratch.0.clone());
        let (workspace, mut cx) = drawn_workspace(cx, space, 1280., 1.);
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx))
        });
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        let saved =
            SavedMachine::over_tailnet(&TailnetAddress::parse("tailscale://127.0.0.1").unwrap());
        let fingerprint = saved.fingerprint.clone();
        let doing = |id: &str, state: Activity, since: u64| SessionInfo {
            activity: Some(state),
            since: Some(since),
            ..SessionInfo::named(id, id)
        };
        cx.update(|_, cx| {
            remote::load(Some(store), Some(dir), false, cx);
            let (connection, _) = recorded();
            remote::serve_machine(
                saved,
                connection,
                &pi_rpc::remote::plain::hello(),
                vec![
                    doing("early", Activity::Idle, 30),
                    doing("late", Activity::Working, 900),
                ],
                cx,
            );
            cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity));
        });
        let draw = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        let order = |cx: &mut VisualTestContext| {
            workspace.update(cx, |ws, cx| {
                let machine = &remote::get(cx).unwrap().machines()[0];
                ws.machine_session_order(machine, cx)
            })
        };
        // The expanded sidebar paints the machine's rows: `late` first
        // (Last activity: the working session since 900 before the
        // idle one).
        draw(&mut cx);
        assert_eq!(order(&mut cx), vec![1, 0]);
        // The pointer enters: the freeze holds the painted order.
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(true, cx));
        assert_eq!(order(&mut cx), vec![1, 0]);
        // The sidebar compacts — the rail draws no machine rows — and
        // a re-served list brings `fresh` and makes `early` the
        // newest: the freeze holds the rows that drew, the newcomer
        // appended at their end.
        workspace.update(&mut cx, |ws, cx| ws.set_sidebar_compact(true, cx));
        draw(&mut cx);
        re_serve(
            &fingerprint,
            &mut cx,
            &[
                doing("early", Activity::Working, 2000),
                doing("late", Activity::Working, 900),
                doing("fresh", Activity::Working, 100),
            ],
            2,
        );
        assert_eq!(
            order(&mut cx),
            vec![1, 0, 2],
            "the chip lists the machine's sessions as the freeze holds them"
        );
        // The pointer leaves and re-enters within one update, before
        // any repaint: no machine row has painted since the expanded
        // sidebar did — the chip's read is no paint — so the new
        // freeze seeds from the fresh order, which is what would
        // draw.
        workspace.update(&mut cx, |ws, cx| {
            ws.workspace_order_hover(false, cx);
            ws.workspace_order_hover(true, cx);
        });
        assert_eq!(
            order(&mut cx),
            vec![0, 1, 2],
            "the chip's read never stands in for the paint a freeze seeds from"
        );
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(false, cx));
    }

    /// An order setting change drops the painted order on every
    /// change, not only the switch to Manual: the note is the old
    /// setting's paint, none of which the new setting draws, so an
    /// entry before the change's repaint seeds from the fresh order —
    /// the one the new setting gives — instead of resurrecting the
    /// previous setting's order under it. (Like the module, the test
    /// is `cfg(all(test, unix))`: its relay harness, `recorded` and
    /// `server_side`, talks over UnixStream pairs.)
    #[gpui_kit::test]
    fn an_order_change_never_seeds_from_the_previous_settings_paint(cx: &mut TestAppContext) {
        use crate::features::workspace::{TabLayout, workspace_order};
        use gentle_core::remote_machines::TailnetAddress;
        use gentle_core::workspaces::WorkspaceOrder;
        use gpui_kit::VisualTestContext;
        use pi_rpc::remote::relay::Activity;

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-session-change-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let space = Space::new("app".into(), scratch.0.clone());
        let (workspace, mut cx) = drawn_workspace(cx, space, 1280., 1.);
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx))
        });
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        let saved =
            SavedMachine::over_tailnet(&TailnetAddress::parse("tailscale://127.0.0.1").unwrap());
        let doing = |id: &str, state: Activity, since: u64| SessionInfo {
            activity: Some(state),
            since: Some(since),
            ..SessionInfo::named(id, id)
        };
        cx.update(|_, cx| {
            remote::load(Some(store), Some(dir), false, cx);
            let (connection, _) = recorded();
            remote::serve_machine(
                saved,
                connection,
                &pi_rpc::remote::plain::hello(),
                vec![
                    doing("early", Activity::Idle, 30),
                    doing("late", Activity::Working, 900),
                ],
                cx,
            );
            cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity));
        });
        let draw = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        let order = |cx: &mut VisualTestContext| {
            workspace.update(cx, |ws, cx| {
                let machine = &remote::get(cx).unwrap().machines()[0];
                ws.machine_session_order(machine, cx)
            })
        };
        // The sidebar paints the machine's rows: `late` first (Last
        // activity: the working session since 900 before the idle
        // one).
        draw(&mut cx);
        assert_eq!(order(&mut cx), vec![1, 0]);
        // Recently opened, the pointer outside: the server's order is
        // what would draw, and the change repaints — but the change
        // and the entry land within one update, before that repaint.
        cx.update(|_, cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Opened)));
        workspace.update(&mut cx, |ws, cx| {
            ws.workspace_order_changed(cx);
            ws.workspace_order_hover(true, cx);
        });
        assert_eq!(
            order(&mut cx),
            vec![0, 1],
            "the entry before the repaint seeds from the fresh order of the new setting"
        );
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(false, cx));
    }

    /// A machine's folder groups follow the order of their sessions:
    /// under Last activity the folder of the session that last became
    /// active draws first, a change under the pointer waits, and the
    /// folders swap once it leaves. `/b` holds two sessions and `/a` one,
    /// so the group with a second row is `/b`.
    #[gpui_kit::test]
    fn a_machines_folders_follow_their_sessions_order(cx: &mut TestAppContext) {
        use crate::features::workspace::{TabLayout, workspace_order};
        use gentle_core::remote_machines::TailnetAddress;
        use gentle_core::workspaces::WorkspaceOrder;
        use gpui_kit::VisualTestContext;
        use pi_rpc::remote::relay::Activity;

        // The re-served list arrives on the connection's reader thread.
        cx.executor().allow_parking();

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-folder-order-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let space = Space::new("app".into(), scratch.0.clone());
        let (workspace, mut cx) = drawn_workspace(cx, space, 1280., 1.);
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx))
        });
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        let saved =
            SavedMachine::over_tailnet(&TailnetAddress::parse("tailscale://127.0.0.1").unwrap());
        let fingerprint = saved.fingerprint.clone();
        let doing = |id: &str, cwd: &str, state: Activity, since: u64| SessionInfo {
            activity: Some(state),
            since: Some(since),
            cwd: Some(cwd.into()),
            ..SessionInfo::named(id, id)
        };
        cx.update(|_, cx| {
            remote::load(Some(store), Some(dir), false, cx);
            let (connection, _) = recorded();
            remote::serve_machine(
                saved,
                connection,
                &pi_rpc::remote::plain::hello(),
                vec![
                    doing("a1", "/a", Activity::Working, 50),
                    doing("b1", "/b", Activity::Working, 900),
                    doing("b2", "/b", Activity::Idle, 30),
                ],
                cx,
            );
            cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity));
        });
        // The folder drawn first, then the second, by their row counts.
        let folders = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            let first = cx
                .debug_bounds("sidebar-remote-session-0-0-0")
                .expect("the first folder's row");
            let second = cx
                .debug_bounds("sidebar-remote-session-0-1-0")
                .expect("the second folder's row");
            assert!(first.top() < second.top());
            match (
                cx.debug_bounds("sidebar-remote-session-0-0-1").is_some(),
                cx.debug_bounds("sidebar-remote-session-0-1-1").is_some(),
            ) {
                (true, false) => ["/b", "/a"],
                (false, true) => ["/a", "/b"],
                both => panic!("one folder has two rows: {both:?}"),
            }
        };
        assert_eq!(folders(&mut cx), ["/b", "/a"]);

        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(true, cx));
        re_serve(
            &fingerprint,
            &mut cx,
            &[
                doing("a1", "/a", Activity::Working, 2000),
                doing("b1", "/b", Activity::Working, 900),
                doing("b2", "/b", Activity::Idle, 30),
            ],
            2,
        );
        assert_eq!(
            folders(&mut cx),
            ["/b", "/a"],
            "the folders hold while the pointer is over the list"
        );
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(false, cx));
        assert_eq!(folders(&mut cx), ["/a", "/b"], "leaving swaps the folders");
    }

    /// A session of the machine [`frozen_machine`] serves: working in
    /// `cwd` there since `since`.
    fn at_work(id: &str, cwd: &str, since: u64) -> SessionInfo {
        SessionInfo {
            activity: Some(pi_rpc::remote::relay::Activity::Working),
            since: Some(since),
            cwd: Some(cwd.into()),
            ..SessionInfo::named(id, id)
        }
    }

    /// A machine serving `sessions` under Last activity, with a workspace
    /// for each of `roots`, painted, and then the pointer over the list.
    fn frozen_machine(
        cx: &mut TestAppContext,
        name: &str,
        roots: &[&str],
        sessions: Vec<SessionInfo>,
    ) -> (
        gpui_kit::Entity<super::Workspace>,
        gpui_kit::VisualTestContext,
        String,
        Scratch,
    ) {
        use crate::features::workspace::{TabLayout, workspace_order};
        use gentle_core::remote_machines::TailnetAddress;
        use gentle_core::workspaces::WorkspaceOrder;

        // The re-served list arrives on the connection's reader thread.
        cx.executor().allow_parking();
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-frozen-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let space = Space::new("app".into(), scratch.0.clone());
        let (workspace, mut cx) = drawn_workspace(cx, space, 1280., 1.);
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        let saved =
            SavedMachine::over_tailnet(&TailnetAddress::parse("tailscale://127.0.0.1").unwrap());
        let fingerprint = saved.fingerprint.clone();
        cx.update(|_, cx| {
            remote::load(Some(store), Some(dir), false, cx);
            let (connection, _) = recorded();
            remote::serve_machine(
                saved,
                connection,
                &pi_rpc::remote::plain::hello(),
                sessions,
                cx,
            );
            cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity));
            workspace.update(cx, |ws, cx| {
                ws.set_tab_layout(TabLayout::Vertical, cx);
                for root in roots {
                    ws.add_machine_space(&fingerprint, root, cx);
                }
            });
        });
        row_top(&mut cx, "sidebar-machine-0");
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(true, cx));
        (workspace, cx, fingerprint, scratch)
    }

    /// Where the row `selector` draws now, if it does.
    fn row_top(
        cx: &mut gpui_kit::VisualTestContext,
        selector: &'static str,
    ) -> Option<gpui_kit::Pixels> {
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.debug_bounds(selector).map(|bounds| bounds.top())
    }

    /// A session that comes to a painted folder while the pointer is over
    /// the list draws below every painted row, so none moves; it joins its
    /// folder once the pointer leaves. A second one never moves the first.
    #[gpui_kit::test]
    fn a_session_coming_to_a_frozen_folder_moves_no_painted_row(cx: &mut TestAppContext) {
        let (a1, b1) = (at_work("a1", "/a", 900), at_work("b1", "/b", 50));
        let (workspace, mut cx, fingerprint, _scratch) =
            frozen_machine(cx, "folder", &[], vec![a1.clone(), b1.clone()]);
        let (first, second) = (
            "sidebar-remote-session-0-0-0",
            "sidebar-remote-session-0-1-0",
        );
        let painted = (row_top(&mut cx, first), row_top(&mut cx, second));
        assert!(painted.0.is_some() && painted.0 < painted.1);

        let a2 = at_work("a2", "/a", 2000);
        let list = [a1.clone(), b1.clone(), a2.clone()];
        re_serve(&fingerprint, &mut cx, &list, 2);
        assert_eq!(
            (row_top(&mut cx, first), row_top(&mut cx, second)),
            painted,
            "the painted rows hold their places"
        );
        let late = "sidebar-remote-session-0-late-0";
        let came = row_top(&mut cx, late);
        assert!(came > painted.1, "the one that came draws below them");

        // One more for each folder: nothing drawn so far moves.
        let list = [
            a1,
            b1,
            a2,
            at_work("b2", "/b", 3000),
            at_work("a3", "/a", 4000),
        ];
        re_serve(&fingerprint, &mut cx, &list, 3);
        assert_eq!((row_top(&mut cx, first), row_top(&mut cx, second)), painted);
        assert_eq!(row_top(&mut cx, late), came);
        let next = row_top(&mut cx, "sidebar-remote-session-0-late-1");
        assert!(next > came);
        assert!(row_top(&mut cx, "sidebar-remote-session-0-late-2") > next);

        // Left: /a (a3, a2, a1), then /b (b2, b1).
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(false, cx));
        assert!(row_top(&mut cx, late).is_none());
        assert!(row_top(&mut cx, "sidebar-remote-session-0-0-2").is_some());
        assert!(row_top(&mut cx, "sidebar-remote-session-0-1-1").is_some());
        assert!(row_top(&mut cx, "sidebar-remote-session-0-1-2").is_none());
    }

    /// The same for a machine's workspaces: the one that comes to the
    /// first leaves the second's rows where they are.
    #[gpui_kit::test]
    fn a_session_coming_to_a_frozen_machine_workspace_moves_no_painted_row(
        cx: &mut TestAppContext,
    ) {
        let (a1, b1) = (at_work("a1", "/a", 900), at_work("b1", "/b", 50));
        let (workspace, mut cx, fingerprint, _scratch) = frozen_machine(
            cx,
            "space",
            &["/a", "/b", "/c"],
            vec![a1.clone(), b1.clone()],
        );
        let (first, second) = (
            "sidebar-remote-session-0-w0-0",
            "sidebar-remote-session-0-w1-0",
        );
        let painted = (row_top(&mut cx, first), row_top(&mut cx, second));
        assert!(painted.0.is_some() && painted.0 < painted.1);

        let b2 = at_work("b2", "/b", 1500);
        let list = [a1.clone(), b1.clone(), b2.clone()];
        re_serve(&fingerprint, &mut cx, &list, 2);
        // Below the workspaces, under its folder's name.
        let came = row_top(&mut cx, "sidebar-remote-session-0-0-0");
        assert!(came > painted.1);

        let a2 = at_work("a2", "/a", 2000);
        let list = [a1.clone(), b1.clone(), b2.clone(), a2.clone()];
        re_serve(&fingerprint, &mut cx, &list, 3);
        assert_eq!(
            (row_top(&mut cx, first), row_top(&mut cx, second)),
            painted,
            "the painted rows hold their places"
        );
        assert_eq!(row_top(&mut cx, "sidebar-remote-session-0-0-0"), came);
        assert!(row_top(&mut cx, "sidebar-remote-session-0-1-0") > came);

        // /c's only session lists below too: the line saying /c has none is
        // painted, so it stays, and the rows below it hold their places.
        let empty = "machine-workspace-no-sessions-0-2";
        let line = row_top(&mut cx, empty);
        assert!(line.is_some());
        // Nor does it go while the machine is away.
        cx.update(|_, cx| {
            let away = remote::MachineState::Unreachable("gone".into());
            remote::set_machine_state(&fingerprint, away, cx);
        });
        workspace.update(&mut cx, |_, cx| cx.notify());
        assert_eq!(row_top(&mut cx, empty), line);
        assert_eq!(row_top(&mut cx, "sidebar-remote-session-0-0-0"), came);
        let list = [a1, b1, b2, a2, at_work("c1", "/c", 3000)];
        re_serve(&fingerprint, &mut cx, &list, 4);
        assert!(row_top(&mut cx, "sidebar-remote-session-0-2-0").is_some());
        assert_eq!(row_top(&mut cx, empty), line);
        assert_eq!(row_top(&mut cx, "sidebar-remote-session-0-0-0"), came);

        // Left: each joins its workspace, and /c's line goes away.
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(false, cx));
        assert!(row_top(&mut cx, "sidebar-remote-session-0-w0-1").is_some());
        assert!(row_top(&mut cx, "sidebar-remote-session-0-w1-1").is_some());
        assert!(row_top(&mut cx, "sidebar-remote-session-0-w2-0").is_some());
        assert!(row_top(&mut cx, empty).is_none());
        assert!(row_top(&mut cx, "sidebar-remote-session-0-0-0").is_none());
    }

    /// A session whose folder changed since the last paint stays in the one
    /// it was painted in when the pointer enters (here a leave and an entry
    /// between two frames); it moves once the pointer leaves.
    #[gpui_kit::test]
    fn a_session_that_changed_folder_since_the_paint_stays_while_frozen(cx: &mut TestAppContext) {
        let (a1, b1) = (at_work("a1", "/a", 900), at_work("b1", "/b", 50));
        let (workspace, mut cx, fingerprint, _scratch) =
            frozen_machine(cx, "moved", &[], vec![a1, b1.clone()]);
        let (first, second) = (
            "sidebar-remote-session-0-0-0",
            "sidebar-remote-session-0-1-0",
        );
        let painted = (row_top(&mut cx, first), row_top(&mut cx, second));
        assert!(painted.0.is_some() && painted.0 < painted.1);

        re_serve(&fingerprint, &mut cx, &[at_work("a1", "/b", 900), b1], 2);
        assert_eq!((row_top(&mut cx, first), row_top(&mut cx, second)), painted);
        workspace.update(&mut cx, |ws, cx| {
            ws.workspace_order_hover(false, cx);
            ws.workspace_order_hover(true, cx);
        });
        assert_eq!(
            (row_top(&mut cx, first), row_top(&mut cx, second)),
            painted,
            "a1 stays under /a, where it was painted"
        );

        // Left: /b holds both.
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(false, cx));
        assert!(row_top(&mut cx, "sidebar-remote-session-0-0-1").is_some());
        assert!(row_top(&mut cx, second).is_none());
    }

    /// Continue last session goes by the sessions its workspace holds now,
    /// not by the frozen rows: one that came while the pointer rests on the
    /// list counts at once, a workspace's first included, though its row
    /// waits below; one that moved away counts where it went.
    #[gpui_kit::test]
    fn continue_last_session_takes_one_that_came_while_frozen(cx: &mut TestAppContext) {
        let a1 = at_work("a1", "/a", 900);
        let (workspace, mut cx, fingerprint, _scratch) =
            frozen_machine(cx, "continue", &["/a", "/b"], vec![a1.clone()]);
        let list = [a1, at_work("a2", "/a", 2000), at_work("b1", "/b", 3000)];
        re_serve(&fingerprint, &mut cx, &list, 2);
        let last = |cx: &mut gpui_kit::VisualTestContext, root: &str| {
            workspace.update(cx, |ws, cx| {
                ws.last_machine_space_session(&fingerprint, root, cx)
                    .map(|at| at.session)
            })
        };
        let (second, first) = (
            "sidebar-remote-session-0-w0-1",
            "sidebar-remote-session-0-w1-0",
        );
        assert!(row_top(&mut cx, second).is_none(), "a2 waits below");
        assert!(row_top(&mut cx, first).is_none(), "b1 waits below");
        assert_eq!(last(&mut cx, "/a").as_deref(), Some("a2"));
        assert_eq!(last(&mut cx, "/b").as_deref(), Some("b1"));

        let list = [at_work("a1", "/b", 4000), at_work("b1", "/b", 3000)];
        re_serve(&fingerprint, &mut cx, &list, 3);
        assert!(row_top(&mut cx, "sidebar-remote-session-0-w0-0").is_some());
        assert_eq!(last(&mut cx, "/a"), None, "a1 runs in /b now");
        assert_eq!(last(&mut cx, "/b").as_deref(), Some("a1"));

        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(false, cx));
        assert_eq!(last(&mut cx, "/a"), None);
        assert_eq!(last(&mut cx, "/b").as_deref(), Some("a1"));
    }

    /// A folder that comes while frozen draws below every painted row,
    /// though its session is the last active, and first once the pointer
    /// leaves.
    #[gpui_kit::test]
    fn a_folder_coming_to_a_frozen_machine_draws_below_the_painted_rows(cx: &mut TestAppContext) {
        let list = [
            at_work("a1", "/a", 900),
            at_work("b1", "/b", 50),
            at_work("b2", "/b", 40),
        ];
        let (workspace, mut cx, fingerprint, _scratch) =
            frozen_machine(cx, "new-folder", &[], list.to_vec());
        let (first, last) = (
            "sidebar-remote-session-0-0-0",
            "sidebar-remote-session-0-1-1",
        );
        let painted = (row_top(&mut cx, first), row_top(&mut cx, last));
        assert!(painted.0.is_some() && painted.0 < painted.1);
        let mut list = list.to_vec();
        list.insert(0, at_work("c1", "/c", 2000));
        re_serve(&fingerprint, &mut cx, &list, 2);
        assert_eq!((row_top(&mut cx, first), row_top(&mut cx, last)), painted);
        assert!(row_top(&mut cx, "sidebar-remote-session-0-2-0") > painted.1);

        // Left: /c, /a, then /b with its two.
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(false, cx));
        assert!(row_top(&mut cx, last).is_none());
        assert!(row_top(&mut cx, "sidebar-remote-session-0-2-1").is_some());
    }

    /// A frozen folder keeps its place when the session that put it there
    /// ends, before any repaint too: /a (a1, a2) stays above /b (b1, b2,
    /// b3), though b1 now comes before a2.
    #[gpui_kit::test]
    fn a_frozen_folder_keeps_its_place_without_its_first_session(cx: &mut TestAppContext) {
        let list = [
            at_work("a1", "/a", 900),
            at_work("b1", "/b", 800),
            at_work("a2", "/a", 700),
            at_work("b2", "/b", 600),
            at_work("b3", "/b", 500),
        ];
        let (workspace, mut cx, fingerprint, _scratch) =
            frozen_machine(cx, "first-gone", &[], list.to_vec());
        re_serve(&fingerprint, &mut cx, &list[1..], 2);
        assert!(row_top(&mut cx, "sidebar-remote-session-0-0-0").is_some());
        assert!(
            row_top(&mut cx, "sidebar-remote-session-0-0-1").is_none(),
            "/a, with one session left, still draws first"
        );
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(false, cx));
        assert!(row_top(&mut cx, "sidebar-remote-session-0-0-2").is_some());
    }

    /// Folded, a machine paints no session row, so a pointer entering then
    /// freezes the fresh order: unfolded, its rows show it, and a session
    /// that came while folded lists in its folder, not as a late one.
    #[gpui_kit::test]
    fn a_folded_machine_never_painted_its_order(cx: &mut TestAppContext) {
        let list = [at_work("a1", "/a", 900), at_work("b1", "/b", 50)];
        let (workspace, mut cx, fingerprint, _scratch) =
            frozen_machine(cx, "folded", &[], list.to_vec());
        let machine = std::slice::from_ref(&fingerprint);
        let first = "sidebar-remote-session-0-0-0";
        // The pointer away, the rows paint: /a, then /b.
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(false, cx));
        assert!(row_top(&mut cx, first).is_some());
        workspace.update(&mut cx, |ws, cx| ws.fold_machines(machine, true, cx));
        assert!(row_top(&mut cx, first).is_none(), "folded, no row draws");

        // b1 is now the last active, and a2 came to /a.
        let list = [
            at_work("a1", "/a", 900),
            at_work("b1", "/b", 3000),
            at_work("a2", "/a", 2000),
        ];
        re_serve(&fingerprint, &mut cx, &list, 2);
        assert!(row_top(&mut cx, first).is_none());
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(true, cx));
        assert!(row_top(&mut cx, first).is_none());
        workspace.update(&mut cx, |ws, cx| ws.fold_machines(machine, false, cx));

        // /b (b1), then /a (a2, a1).
        assert!(row_top(&mut cx, first).is_some());
        assert!(
            row_top(&mut cx, "sidebar-remote-session-0-0-1").is_none(),
            "/b, with its one session, draws first"
        );
        assert!(row_top(&mut cx, "sidebar-remote-session-0-1-1").is_some());
        assert!(
            row_top(&mut cx, "sidebar-remote-session-0-late-0").is_none(),
            "nothing came since the rows froze"
        );
        let order = workspace.update(&mut cx, |ws, cx| {
            let machine = &remote::get(cx).unwrap().machines()[0];
            ws.machine_session_order(machine, cx)
        });
        assert_eq!(order, vec![1, 2, 0], "the fresh order, not the painted one");
    }

    /// Folding a machine under the pointer keeps its freeze: unfolded, the
    /// painted rows hold their places and a session that came meanwhile
    /// draws below them, joining its folder once the pointer leaves.
    #[gpui_kit::test]
    fn a_session_coming_to_a_folded_frozen_machine_draws_below_once_unfolded(
        cx: &mut TestAppContext,
    ) {
        let (a1, b1) = (at_work("a1", "/a", 900), at_work("b1", "/b", 50));
        let (workspace, mut cx, fingerprint, _scratch) =
            frozen_machine(cx, "fold-late", &[], vec![a1.clone(), b1.clone()]);
        let machine = std::slice::from_ref(&fingerprint);
        let (first, second, late) = (
            "sidebar-remote-session-0-0-0",
            "sidebar-remote-session-0-1-0",
            "sidebar-remote-session-0-late-0",
        );
        let painted = (row_top(&mut cx, first), row_top(&mut cx, second));
        assert!(painted.0.is_some() && painted.0 < painted.1);

        workspace.update(&mut cx, |ws, cx| ws.fold_machines(machine, true, cx));
        assert!(row_top(&mut cx, first).is_none(), "folded, no row draws");
        re_serve(
            &fingerprint,
            &mut cx,
            &[a1, b1, at_work("a2", "/a", 2000)],
            2,
        );
        assert!(row_top(&mut cx, late).is_none());

        workspace.update(&mut cx, |ws, cx| ws.fold_machines(machine, false, cx));
        assert_eq!(
            (row_top(&mut cx, first), row_top(&mut cx, second)),
            painted,
            "the painted rows hold their places"
        );
        assert!(
            row_top(&mut cx, late) > painted.1,
            "the one that came draws below them"
        );

        // Left: /a (a2, a1), then /b (b1).
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(false, cx));
        assert!(row_top(&mut cx, late).is_none());
        assert!(row_top(&mut cx, "sidebar-remote-session-0-0-1").is_some());
        assert!(row_top(&mut cx, "sidebar-remote-session-0-1-1").is_none());
    }

    /// A session that came while frozen lists where the user drags it at
    /// once, the freeze or not.
    #[gpui_kit::test]
    fn a_late_session_dragged_to_a_machine_workspace_lists_there(cx: &mut TestAppContext) {
        use super::super::machine_spaces::MachineItemDrag;
        use crate::features::workspaces::MachineItem;

        let (a1, b1) = (at_work("a1", "/a", 900), at_work("b1", "/b", 50));
        let (workspace, mut cx, fingerprint, _scratch) =
            frozen_machine(cx, "drag", &["/a", "/b"], vec![a1.clone(), b1.clone()]);
        re_serve(
            &fingerprint,
            &mut cx,
            &[a1, b1, at_work("c1", "/c", 2000)],
            2,
        );
        assert!(row_top(&mut cx, "sidebar-remote-session-0-w0-1").is_none());
        workspace.update(&mut cx, |ws, cx| {
            let drag = MachineItemDrag {
                machine: fingerprint.clone(),
                item: MachineItem::Session("c1".into()),
                label: "c1".into(),
            };
            ws.drop_machine_item(&drag, (&fingerprint, Some("/a")), cx);
        });
        assert!(row_top(&mut cx, "sidebar-remote-session-0-w0-1").is_some());
    }

    /// `fingerprint`'s machine connected again and serving `sessions`, its
    /// list number `listed`: its server's end, for what the app asks next.
    fn serving(
        fingerprint: &str,
        cx: &mut gpui_kit::VisualTestContext,
        sessions: &[SessionInfo],
        listed: u64,
    ) -> pi_rpc::remote::Connection {
        let (ours, server) = server_side();
        cx.update(|_, cx| {
            remote::reconnect(fingerprint, Some(ours), &pi_rpc::remote::plain::hello(), cx)
        });
        server
            .send(&pi_rpc::remote::relay::sessions(sessions))
            .unwrap();
        wait_listed(fingerprint, cx, listed);
        server
    }

    /// The id of the next `open` the app asks `server`, in `folder`.
    fn next_open(
        cx: &mut gpui_kit::VisualTestContext,
        server: &pi_rpc::remote::Connection,
        folder: &str,
    ) -> String {
        loop {
            let message = super::launcher_tests::next_record(cx, server);
            if message["type"] == "open" {
                assert_eq!(message["cwd"], folder);
                return message["id"].as_str().unwrap().to_owned();
            }
        }
    }

    /// A session started for a message from the Command center is the
    /// user's own too: it joins its frozen machine workspace at once,
    /// whether the machine lists it before or after it answers.
    #[gpui_kit::test]
    fn a_session_the_command_center_starts_joins_its_frozen_workspace_at_once(
        cx: &mut TestAppContext,
    ) {
        use super::launcher_tests::redraw_until;
        use pi_rpc::remote::relay;

        let a1 = at_work("a1", "/a", 900);
        let (_workspace, mut cx, fingerprint, _scratch) =
            frozen_machine(cx, "center", &["/a", "/c"], vec![a1.clone()]);
        let server = serving(&fingerprint, &mut cx, std::slice::from_ref(&a1), 2);
        let (first, second) = (
            "sidebar-remote-session-0-w1-0",
            "sidebar-remote-session-0-w1-1",
        );
        let start = |cx: &mut gpui_kit::VisualTestContext| {
            let answer = cx.update(|_, cx| remote::start_there(&fingerprint, "/c", None, cx));
            (answer.unwrap(), next_open(cx, &server, "/c"))
        };

        // Answered first, then listed.
        let (answer, open) = start(&mut cx);
        let c1 = at_work("c1", "/c", 2000);
        server.send(&relay::opened(&open, "c1")).unwrap();
        server
            .send(&relay::sessions(&[a1.clone(), c1.clone()]))
            .unwrap();
        wait_listed(&fingerprint, &mut cx, 3);
        assert_eq!(answer.try_recv().unwrap(), Ok("c1".to_string()));
        assert!(row_top(&mut cx, first).is_some());

        // Listed first, then answered.
        let (_answer, open) = start(&mut cx);
        server
            .send(&relay::sessions(&[a1, c1, at_work("c2", "/c", 3000)]))
            .unwrap();
        wait_listed(&fingerprint, &mut cx, 4);
        assert!(row_top(&mut cx, second).is_none());
        server.send(&relay::opened(&open, "c2")).unwrap();
        redraw_until(&mut cx, |cx| cx.debug_bounds(second).is_some());
        assert!(row_top(&mut cx, "sidebar-remote-session-0-0-0").is_none());
    }

    /// Two sessions started before the machine answers the first: each
    /// joins its frozen workspace at once and opens its tab, and a third
    /// that fails only ends its own wait. The second answer comes a frame
    /// after the first: a tab opens by an action sent to the focused
    /// element, and the tab before it has the keyboard only once painted.
    #[gpui_kit::test]
    fn two_sessions_started_before_an_answer_both_join_and_open(cx: &mut TestAppContext) {
        use super::launcher_tests::redraw_until;
        use pi_rpc::remote::relay;

        let a1 = at_work("a1", "/a", 900);
        let (workspace, mut cx, fingerprint, _scratch) =
            frozen_machine(cx, "two-starts", &["/a", "/c"], vec![a1.clone()]);
        // A tab opens in the active window; the test has another one.
        cx.update(|window, _| window.activate_window());
        let server = serving(&fingerprint, &mut cx, std::slice::from_ref(&a1), 2);
        let mut start = |folder: &str| {
            cx.update(|_, cx| remote::open_session(&fingerprint, folder, cx))
                .unwrap();
            next_open(&mut cx, &server, folder)
        };
        let (failing, for_a, for_c) = (start("/gone"), start("/a"), start("/c"));

        let error = serde_json::json!({"type": "error", "id": failing, "message": "no folder"});
        server.send(&error).unwrap();
        for (open, id) in [(for_a, "a2"), (for_c, "c1")] {
            server.send(&relay::opened(&open, id)).unwrap();
            redraw_until(&mut cx, |cx| {
                workspace.read_with(cx, |ws, cx| {
                    ws.remote_session_pane(&fingerprint, id, cx).is_some()
                })
            });
        }
        let list = [a1, at_work("a2", "/a", 2000), at_work("c1", "/c", 3000)];
        server.send(&relay::sessions(&list)).unwrap();
        wait_listed(&fingerprint, &mut cx, 3);
        for row in [
            "sidebar-remote-session-0-w0-1",
            "sidebar-remote-session-0-w1-0",
        ] {
            assert!(row_top(&mut cx, row).is_some(), "{row}");
        }
        assert!(row_top(&mut cx, "sidebar-remote-session-0-0-0").is_none());
        cx.update(|_, cx| {
            let ws = workspace.read(cx);
            for id in ["a2", "c1"] {
                let tab = ws.remote_session_pane(&fingerprint, id, cx);
                assert!(tab.is_some(), "{id} has its tab");
            }
            assert!(!remote::opening_session(&fingerprint, cx), "none waits");
            let machine = &remote::get(cx).unwrap().machines()[0];
            assert_eq!(machine.open_error.as_deref(), Some("no folder"));
        });
    }

    /// A machine's new connection forgets the starts the one before never
    /// answered, and the sessions it started that no list showed; one it
    /// listed stays the user's own. An answer without a session marks none.
    #[gpui_kit::test]
    fn a_replaced_connection_forgets_the_starts_no_list_showed(cx: &mut TestAppContext) {
        use super::launcher_tests::redraw_until;
        use pi_rpc::remote::relay;

        let a1 = at_work("a1", "/a", 900);
        let (_workspace, mut cx, fingerprint, _scratch) =
            frozen_machine(cx, "replaced", &["/a"], vec![a1.clone()]);
        let server = serving(&fingerprint, &mut cx, std::slice::from_ref(&a1), 2);
        let opened_here = |cx: &mut gpui_kit::VisualTestContext, id: &str| {
            cx.update(|_, cx| remote::get(cx).unwrap().machines()[0].opened_here(id))
        };
        let opening = |cx: &mut gpui_kit::VisualTestContext| {
            cx.update(|_, cx| remote::opening_session(&fingerprint, cx))
        };
        let start = |cx: &mut gpui_kit::VisualTestContext| {
            cx.update(|_, cx| remote::open_session(&fingerprint, "/a", cx))
                .unwrap();
            next_open(cx, &server, "/a")
        };

        let open = start(&mut cx);
        let unnamed = serde_json::json!({"type": "opened", "id": open});
        server.send(&unnamed).unwrap();
        redraw_until(&mut cx, |cx| !opening(cx));
        assert!(!opened_here(&mut cx, ""));

        let listed = start(&mut cx);
        server.send(&relay::opened(&listed, "a2")).unwrap();
        let list = [a1, at_work("a2", "/a", 2000)];
        server.send(&relay::sessions(&list)).unwrap();
        wait_listed(&fingerprint, &mut cx, 3);
        let unlisted = start(&mut cx);
        server.send(&relay::opened(&unlisted, "a3")).unwrap();
        redraw_until(&mut cx, |cx| opened_here(cx, "a3"));
        start(&mut cx);
        assert!(opening(&mut cx));

        let _server = serving(&fingerprint, &mut cx, &list, 4);
        assert!(!opening(&mut cx), "its answer won't come");
        assert!(!opened_here(&mut cx, "a3"));
        assert!(opened_here(&mut cx, "a2"));
    }

    /// A session the user starts from a frozen machine workspace's + lists
    /// in that workspace at once, whether the machine lists it before or
    /// after it answers; one that comes from elsewhere still waits below.
    #[gpui_kit::test]
    fn a_session_started_from_a_frozen_machine_workspace_joins_it_at_once(cx: &mut TestAppContext) {
        use super::launcher_tests::redraw_until;
        use pi_rpc::remote::{Connection, relay};

        /// Pick New agent from the + of `/c`: the id of the `open` asked.
        fn start(
            workspace: &gpui_kit::Entity<super::Workspace>,
            server: &Connection,
            cx: &mut VisualTestContext,
        ) -> String {
            let plus = "machine-workspace-new-session-0-1";
            assert!(row_top(cx, plus).is_some());
            let at = cx.debug_bounds(plus).unwrap().center();
            cx.simulate_click(at, gpui_kit::Modifiers::none());
            row_top(cx, plus);
            cx.simulate_keystrokes("down enter");
            // The pointer still rests on the sidebar.
            workspace.update(cx, |ws, cx| ws.workspace_order_hover(true, cx));
            next_open(cx, server, "/c")
        }

        let a1 = at_work("a1", "/a", 900);
        let (workspace, mut cx, fingerprint, _scratch) =
            frozen_machine(cx, "started", &["/a", "/c"], vec![a1.clone()]);
        let server = serving(&fingerprint, &mut cx, std::slice::from_ref(&a1), 2);
        let empty = "machine-workspace-no-sessions-0-1";
        let (first, second) = (
            "sidebar-remote-session-0-w1-0",
            "sidebar-remote-session-0-w1-1",
        );
        let late = "sidebar-remote-session-0-0-0";
        let waits = "sidebar-remote-session-0-w0-1";
        assert!(row_top(&mut cx, empty).is_some());

        // Listed first, with one started elsewhere, then answered.
        let open = start(&workspace, &server, &mut cx);
        let (c1, a2) = (at_work("c1", "/c", 2000), at_work("a2", "/a", 3000));
        server
            .send(&relay::sessions(&[a1.clone(), a2.clone(), c1.clone()]))
            .unwrap();
        wait_listed(&fingerprint, &mut cx, 3);
        server.send(&relay::opened(&open, "c1")).unwrap();
        redraw_until(&mut cx, |cx| cx.debug_bounds(first).is_some());
        assert!(row_top(&mut cx, empty).is_none(), "/c has a session");
        assert!(row_top(&mut cx, late).is_some(), "a2 waits below");
        assert!(row_top(&mut cx, "sidebar-remote-session-0-1-0").is_none());
        assert!(row_top(&mut cx, waits).is_none());

        // Answered first, then listed.
        let open = start(&workspace, &server, &mut cx);
        server.send(&relay::opened(&open, "c2")).unwrap();
        server
            .send(&relay::sessions(&[a1, a2, c1, at_work("c2", "/c", 4000)]))
            .unwrap();
        wait_listed(&fingerprint, &mut cx, 4);
        assert!(row_top(&mut cx, second).is_some());
        assert!(row_top(&mut cx, late).is_some(), "a2 still waits below");
        assert!(row_top(&mut cx, waits).is_none());

        // Left: a2 joins /a.
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(false, cx));
        assert!(row_top(&mut cx, waits).is_some());
        assert!(row_top(&mut cx, late).is_none());
    }

    /// Leaving, or a drag ending outside, repaints by itself when a session
    /// that came last draws late: it joins its folder though the sessions'
    /// order stays the same.
    #[gpui_kit::test]
    fn a_late_session_joins_its_folder_without_an_order_change(cx: &mut TestAppContext) {
        let mut list = vec![at_work("a1", "/a", 900), at_work("b1", "/b", 50)];
        let (workspace, mut cx, fingerprint, _scratch) =
            frozen_machine(cx, "same-order", &[], list.clone());
        let late = "sidebar-remote-session-0-late-0";

        // A test window draws on every update, so the repaint is pinned by
        // the notify that asks for it, not by the drawn rows alone.
        let notified = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let seen = notified.clone();
        let mut subscriptions = Vec::new();
        cx.update(|_, cx| {
            subscriptions.push(cx.observe(&workspace, move |_, _| seen.set(seen.get() + 1)));
        });

        list.push(at_work("a2", "/a", 10));
        re_serve(&fingerprint, &mut cx, &list, 2);
        assert!(row_top(&mut cx, late).is_some());
        let before = notified.get();
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(false, cx));
        cx.run_until_parked();
        assert!(notified.get() > before, "the leave asks for a repaint");
        assert!(cx.debug_bounds(late).is_none(), "the leave repaints");
        assert!(cx.debug_bounds("sidebar-remote-session-0-0-1").is_some());

        workspace.update(&mut cx, |ws, cx| {
            ws.workspace_order_drag_over_panel(true, cx)
        });
        list.push(at_work("a3", "/a", 5));
        re_serve(&fingerprint, &mut cx, &list, 3);
        assert!(row_top(&mut cx, late).is_some());
        let before = notified.get();
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_drag_ended(false, cx));
        cx.run_until_parked();
        assert!(notified.get() > before, "the drag's end asks for a repaint");
        assert!(cx.debug_bounds(late).is_none(), "the drag's end repaints");
        assert!(cx.debug_bounds("sidebar-remote-session-0-0-2").is_some());
    }

    /// A search that hides some of a machine's sessions when the pointer
    /// enters, cleared while it stays, shows them all in the setting's
    /// order, not the found ones first.
    #[gpui_kit::test]
    fn a_search_cleared_while_frozen_shows_the_machines_order(cx: &mut TestAppContext) {
        let list = vec![
            at_work("alpha", "/a", 100),
            at_work("beta", "/a", 900),
            at_work("gamma", "/a", 500),
        ];
        let (workspace, mut cx, _fingerprint, _scratch) =
            frozen_machine(cx, "part-search", &[], list);
        let search = |cx: &mut gpui_kit::VisualTestContext, text: &str| {
            cx.update(|window, cx| {
                workspace.update(cx, |ws, cx| {
                    ws.tab_search
                        .update(cx, |input, cx| input.set_value(text, window, cx));
                })
            });
        };
        let (first, second) = (
            "sidebar-remote-session-0-0-0",
            "sidebar-remote-session-0-0-1",
        );
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(false, cx));
        search(&mut cx, "gam");
        assert!(row_top(&mut cx, first).is_some());
        assert!(row_top(&mut cx, second).is_none(), "only gamma shows");
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(true, cx));
        search(&mut cx, "");
        assert!(row_top(&mut cx, second).is_some());
        let order = workspace.update(&mut cx, |ws, cx| {
            let machine = &remote::get(cx).unwrap().machines()[0];
            ws.machine_session_order(machine, cx)
        });
        assert_eq!(order, vec![1, 2, 0], "beta, gamma, alpha");
    }

    /// A machine whose list empties after its paint and before the pointer
    /// enters (`dragging` or not) freezes as painted: its sessions, back
    /// before the next paint in another order, draw where they were.
    fn emptied_since_its_paint(cx: &mut TestAppContext, name: &str, dragging: bool) {
        let list = vec![at_work("a1", "/a", 900), at_work("b1", "/b", 50)];
        let (workspace, mut cx, fingerprint, _scratch) = frozen_machine(cx, name, &[], list);
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(false, cx));
        assert!(row_top(&mut cx, "sidebar-remote-session-0-1-0").is_some());

        // One update, so that nothing paints in between.
        workspace.update(&mut cx, |ws, cx| {
            cx.global_mut::<remote::Remote>()
                .take_list(&fingerprint, Vec::new());
            if dragging {
                ws.workspace_order_drag_over_panel(true, cx);
            } else {
                ws.workspace_order_hover(true, cx);
            }
            let back = vec![at_work("b1", "/b", 3000), at_work("a1", "/a", 900)];
            cx.global_mut::<remote::Remote>()
                .take_list(&fingerprint, back);
            cx.notify();
        });
        assert!(row_top(&mut cx, "sidebar-remote-session-0-1-0").is_some());
        let order = workspace.update(&mut cx, |ws, cx| {
            let machine = &remote::get(cx).unwrap().machines()[0];
            ws.machine_session_order(machine, cx)
        });
        assert_eq!(order, vec![1, 0], "a1 still draws first, as painted");
    }

    #[gpui_kit::test]
    fn a_machine_emptied_since_its_paint_freezes_as_painted(cx: &mut TestAppContext) {
        emptied_since_its_paint(cx, "emptied-hover", false);
    }

    #[gpui_kit::test]
    fn a_machine_emptied_since_its_paint_freezes_as_painted_under_a_drag(cx: &mut TestAppContext) {
        emptied_since_its_paint(cx, "emptied-drag", true);
    }

    /// A folder whose first session ended while frozen keeps its place too
    /// when the pointer leaves and enters again between two frames.
    #[gpui_kit::test]
    fn a_frozen_folder_keeps_its_place_through_a_re_entry(cx: &mut TestAppContext) {
        let list = [
            at_work("a1", "/a", 900),
            at_work("b1", "/b", 800),
            at_work("a2", "/a", 700),
            at_work("b2", "/b", 600),
        ];
        let (workspace, mut cx, fingerprint, _scratch) =
            frozen_machine(cx, "re-entry", &[], list.to_vec());
        re_serve(&fingerprint, &mut cx, &list[1..], 2);
        let second = "sidebar-remote-session-0-0-1";
        assert!(row_top(&mut cx, second).is_none(), "/a (a2) draws first");
        workspace.update(&mut cx, |ws, cx| {
            ws.workspace_order_hover(false, cx);
            ws.workspace_order_hover(true, cx);
        });
        assert!(row_top(&mut cx, second).is_none(), "/a still draws first");
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(false, cx));
        assert!(row_top(&mut cx, second).is_some(), "left: /b (b1, b2) does");
    }

    /// A session that came while frozen stays under the folder it first
    /// drew in though it moves to another one, so the rows below it hold
    /// their places, through a leave and an entry between two frames too;
    /// it joins the other once the pointer leaves.
    #[gpui_kit::test]
    fn a_late_session_that_changes_folder_stays_while_frozen(cx: &mut TestAppContext) {
        let a1 = at_work("a1", "/a", 900);
        let (workspace, mut cx, fingerprint, _scratch) =
            frozen_machine(cx, "late-moved", &[], vec![a1.clone()]);
        let (x, y) = (at_work("x", "/b", 2000), at_work("y", "/a", 3000));
        re_serve(&fingerprint, &mut cx, &[a1.clone(), x.clone()], 2);
        let (came, below) = (
            "sidebar-remote-session-0-1-0",
            "sidebar-remote-session-0-late-0",
        );
        assert!(row_top(&mut cx, came).is_some());
        re_serve(&fingerprint, &mut cx, &[a1.clone(), x, y.clone()], 3);
        let painted = (row_top(&mut cx, came), row_top(&mut cx, below));
        assert!(painted.0.is_some() && painted.0 < painted.1);

        let list = [a1, at_work("x", "/a", 2000), y];
        re_serve(&fingerprint, &mut cx, &list, 4);
        assert_eq!((row_top(&mut cx, came), row_top(&mut cx, below)), painted);
        workspace.update(&mut cx, |ws, cx| {
            ws.workspace_order_hover(false, cx);
            ws.workspace_order_hover(true, cx);
        });
        assert_eq!(
            (row_top(&mut cx, came), row_top(&mut cx, below)),
            painted,
            "x stays under /b, where it was painted"
        );

        // Left: /a holds the three.
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(false, cx));
        assert!(row_top(&mut cx, came).is_none());
        assert!(row_top(&mut cx, "sidebar-remote-session-0-0-2").is_some());
    }

    /// A session that came while frozen under a search that hides it draws,
    /// the search cleared, in the folder it runs in by then: neither the
    /// paints without its row nor reading the order for the workspace
    /// chip's menu held it in the one it came in.
    #[gpui_kit::test]
    fn a_late_session_a_search_hid_first_draws_where_it_runs(cx: &mut TestAppContext) {
        let alpha = at_work("alpha", "/a", 900);
        let (workspace, mut cx, fingerprint, _scratch) =
            frozen_machine(cx, "late-search", &[], vec![alpha.clone()]);
        let search = |cx: &mut gpui_kit::VisualTestContext, text: &str| {
            cx.update(|window, cx| {
                workspace.update(cx, |ws, cx| {
                    ws.tab_search
                        .update(cx, |input, cx| input.set_value(text, window, cx));
                })
            });
        };
        let (alone, grouped) = (
            "sidebar-remote-session-0-late-0",
            "sidebar-remote-session-0-1-0",
        );
        search(&mut cx, "alpha");
        let list = [alpha.clone(), at_work("zeta", "/b", 2000)];
        re_serve(&fingerprint, &mut cx, &list, 2);
        assert!(row_top(&mut cx, "sidebar-remote-session-0-0-0").is_some());
        assert!(row_top(&mut cx, grouped).is_none(), "the search hides zeta");
        workspace.update(&mut cx, |ws, cx| {
            let machine = &remote::get(cx).unwrap().machines()[0];
            assert_eq!(ws.machine_session_order(machine, cx), vec![0, 1]);
        });

        let list = [alpha, at_work("zeta", "/a", 2000)];
        re_serve(&fingerprint, &mut cx, &list, 3);
        search(&mut cx, "");
        assert!(row_top(&mut cx, alone).is_some(), "/a has its rows already");
        assert!(row_top(&mut cx, grouped).is_none(), "zeta never drew in /b");
    }
}
