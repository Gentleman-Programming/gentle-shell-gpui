//! The order the workspaces themselves are drawn in ([`WorkspaceOrder`],
//! `workspaceOrder` in the app's `settings.json`): manual, by the latest
//! tab activity, or by when each workspace was created, newest first.
//! Only what is drawn follows it — the sidebar's rows, the switcher's
//! workspace rows, Next / Previous workspace and workspace N — while the
//! saved workspace list, drag targets and every workspace-indexed state
//! keep their own order; a drag while sorted first makes the shown order
//! the manual one and moves in it. Each other machine's session rows —
//! the sidebar's Machines section and the chip's machine lists — follow
//! the same setting (Last activity: the session that last changed state
//! newest first, the idle ones after them in the server's order; Manual
//! and Recently opened: the server's order). While the pointer is over
//! the sidebar the drawn order is frozen under a sorted one, so no row
//! moves under a click ([`FrozenOrder`]): frozen by each row's identity —
//! a workspace's name, unique among them by the same rule that names
//! them, and stable across a drag's reorder, which indices are not; a
//! session's id, stable across the re-served lists a `sessions` message
//! brings — the freeze follows identities, not positions, re-keys in
//! place when a workspace is renamed, drops a deleted workspace's name
//! with its row, keeps a row that arrives at the place it first drew,
//! and outlives the `hover(false)` gpui reports when a
//! drag starts, until the drag ends; rows that come while it holds
//! append at the end, in arrival order — a machine's sessions in the
//! order their machine's lists first brought them. Manual never freezes:
//! nothing can move a row there on its own — a workspace moves only by
//! the user's own drag, and a machine's sessions only by their server's
//! own list, which is the order Manual asks for there. While grouped,
//! the sections freeze the same way ([`workspace_group`]): each section
//! keeps the workspaces it froze with, by name — under every order,
//! Manual included, because an agent's state moves a row between
//! sections on its own, whatever orders the rows inside them. A run
//! of Next / Previous walks one order, the one drawn when the run
//! began ([`Workspace::step_workspace`]).

use gentle_core::remote_machines;
use gentle_core::workspaces::{
    FrozenOrder, TabOrder, WorkspaceOrder, WorkspaceStamps, remote_session_display_order,
    remote_session_since, workspace_display_order,
};

use super::*;
use crate::features::remote;
use crate::shared::themes;

/// The order in force.
pub(super) struct Choice(pub(super) WorkspaceOrder);

impl Global for Choice {}

/// Read the saved order.
pub fn init(cx: &mut App) {
    let saved = themes::store_path()
        .and_then(|path| themes::read_key(&path, WorkspaceOrder::SETTINGS_KEY))
        .map(|value| WorkspaceOrder::from_json(&value))
        .unwrap_or_default();
    cx.set_global(Choice(saved));
}

pub fn choice(cx: &App) -> WorkspaceOrder {
    cx.try_global::<Choice>()
        .map_or_else(WorkspaceOrder::default, |choice| choice.0)
}

/// One render's stamp walk: the fresh drawn order and each workspace's
/// activity key (in the saved list's order — zero under Manual and
/// Recently opened, which never merge by stamp), so the sidebar's flat
/// list and its grouped sections read one walk instead of walking the
/// tabs per list.
pub(super) struct FreshWorkspaces {
    /// The order the setting and the stamps give, as indices into the
    /// saved workspace list.
    pub(super) order: Vec<usize>,
    /// Each workspace's activity key, as the grouped sections merge by.
    pub(super) activity: Vec<u64>,
}

/// Choose and save, written at once like the other choices. A drag while
/// sorted switches back to Manual this way too.
pub fn set_choice(choice: WorkspaceOrder, cx: &mut App) {
    cx.set_global(Choice(choice));
    let Some(path) = themes::store_path() else {
        return;
    };
    if let Err(err) = themes::write_key(&path, WorkspaceOrder::SETTINGS_KEY, choice.to_json()) {
        eprintln!("gentle-shell-gpui: could not save the workspace order: {err}");
    }
}

impl Workspace {
    /// The order the workspaces are drawn in — the sidebar's rows, the
    /// switcher's rows, Next / Previous workspace and workspace N — as the
    /// setting and the stamps give it, frozen while the pointer is over
    /// the sidebar.
    pub(super) fn drawn_workspace_order(&self, cx: &App) -> Vec<usize> {
        let fresh = self.fresh_workspace_order(cx);
        self.workspace_order_view
            .drawn(&self.workspace_order_keys(), &fresh)
    }

    /// The order the setting and the stamps give right now: the newest
    /// activity stamp of each workspace's tabs (falling back to when it
    /// was last opened), or each workspace's creation, newest first.
    /// Manual keeps the saved order, without walking every tab's stamps.
    pub(super) fn fresh_workspace_order(&self, cx: &App) -> Vec<usize> {
        self.fresh_workspace_products(cx).order
    }

    /// The render's one stamp walk ([`FreshWorkspaces`]): the drawn order
    /// and the activity keys the grouped sections merge by, so the
    /// sidebar never walks the tabs twice for the same draw. The walk
    /// happens under Last activity only — the one order that reads the
    /// stamps: Manual short-circuits to the saved order and Recently
    /// opened sorts by each workspace's creation stamp alone.
    pub(super) fn fresh_workspace_products(&self, cx: &App) -> FreshWorkspaces {
        match choice(cx) {
            WorkspaceOrder::Manual => FreshWorkspaces {
                order: (0..self.spaces.len()).collect(),
                activity: vec![0; self.spaces.len()],
            },
            WorkspaceOrder::Opened => FreshWorkspaces {
                // Only the creation stamp: Recently opened reads no tab.
                order: workspace_display_order(
                    &self
                        .spaces
                        .iter()
                        .map(|space| WorkspaceStamps {
                            opened: space.opened,
                            ..Default::default()
                        })
                        .collect::<Vec<_>>(),
                    WorkspaceOrder::Opened,
                ),
                activity: vec![0; self.spaces.len()],
            },
            WorkspaceOrder::Activity => {
                let stamps = self.workspace_stamps();
                let activity = stamps
                    .iter()
                    .map(|stamp| stamp.activity_key())
                    .collect::<Vec<_>>();
                FreshWorkspaces {
                    order: workspace_display_order(&stamps, WorkspaceOrder::Activity),
                    activity,
                }
            }
        }
    }

    /// Each workspace's stamps, as the orders and the grouped sections
    /// read them.
    pub(super) fn workspace_stamps(&self) -> Vec<WorkspaceStamps> {
        self.spaces
            .iter()
            .map(|space| WorkspaceStamps {
                activity: space
                    .tabs
                    .iter()
                    .map(|tab| self.tab_stamps(tab.id).key(TabOrder::Activity))
                    .max()
                    .unwrap_or(0),
                last_opened: space.last_active.saturating_mul(1000),
                opened: space.opened,
            })
            .collect()
    }

    /// The workspaces' keys for the freeze ([`FrozenOrder`]): their names,
    /// unique among them by the same rule that picks a name nobody else
    /// uses, and stable across a drag's reorder, which indices are not.
    fn workspace_order_keys(&self) -> Vec<String> {
        self.spaces.iter().map(|space| space.name.clone()).collect()
    }

    /// The pointer entered or left the tab sidebar: entering freezes the
    /// drawn order — the workspaces' and every other machine's sessions'
    /// — under a sorted one, so a row never jumps out from under a click;
    /// leaving applies the fresh order again. Manual never freezes —
    /// nothing can move a row there on its own — so there the drawn
    /// order is always the saved one, even through a rename. The grouped
    /// sections freeze under every order, Manual included
    /// ([`workspace_group`]): an agent's state moves a row between
    /// sections on its own, whatever orders the rows inside them. A
    /// leave gpui reports because a drag starts doesn't end the freeze
    /// ([`FrozenOrder::drag_ended`]), and the hover gpui reports after a
    /// drag's mouse-up over the sidebar is no pointer entry: a view that
    /// exists keeps the freeze the drag retained — a machine's included,
    /// so only a machine that connected meanwhile gets a fresh one, and
    /// a machine gone drops its view.
    pub(super) fn workspace_order_hover(&mut self, over: bool, cx: &mut Context<Self>) {
        let products = self.fresh_workspace_products(cx);
        let keys = self.workspace_order_keys();
        let dragging = !over && cx.has_active_drag();
        let sorted = choice(cx) != WorkspaceOrder::Manual;
        let mut moved =
            self.workspace_order_view
                .pointer(over, dragging, sorted, &keys, &products.order);
        if workspace_group::choice(cx) == gentle_core::workspace_groups::WorkspaceGroupBy::Status {
            let keys = self.group_keys(cx);
            let fresh = self.fresh_group_sections(&keys, &products, cx);
            moved |= self.grouped_view.pointer(over, dragging, &keys, &fresh);
        }
        let machines = self.fresh_machines(cx);
        if over {
            if sorted {
                let mut views = std::mem::take(&mut self.machine_order_views);
                self.machine_order_views = HashMap::new();
                for (fingerprint, ids, fresh, listed) in machines {
                    let mut view = views
                        .remove(&fingerprint)
                        .unwrap_or_else(|| MachineOrderView::new(&ids, &fresh, listed));
                    moved |= view.order.pointer(true, false, true, &ids, &fresh);
                    self.machine_order_views.insert(fingerprint, view);
                }
            } else {
                self.machine_order_views = HashMap::new();
            }
        } else {
            moved |= machines
                .into_iter()
                .any(|(fingerprint, ids, fresh, _listed)| {
                    self.machine_order_views
                        .get_mut(&fingerprint)
                        .is_some_and(|view| {
                            view.order.pointer(false, dragging, sorted, &ids, &fresh)
                        })
                });
            if !dragging {
                self.machine_order_views = HashMap::new();
            }
        }
        if moved {
            cx.notify();
        }
    }

    /// The drag over the sidebar ended, the mouse going up `over` it or
    /// outside: outside, the fresh order applies, the leave the drag had
    /// reported; over it the freeze holds until the pointer leaves.
    pub(super) fn workspace_order_drag_ended(&mut self, over: bool, cx: &mut Context<Self>) {
        let dragging = self.workspace_order_view.drag_active()
            || self.grouped_view.drag_active()
            || self
                .machine_order_views
                .values()
                .any(|view| view.order.drag_active());
        if !dragging {
            return;
        }
        let products = self.fresh_workspace_products(cx);
        let keys = self.workspace_order_keys();
        let mut moved = self
            .workspace_order_view
            .drag_ended(over, &keys, &products.order);
        let group_keys = self.group_keys(cx);
        let group_fresh = self.fresh_group_sections(&group_keys, &products, cx);
        moved |= self
            .grouped_view
            .drag_ended(over, &group_keys, &group_fresh);
        for (fingerprint, ids, fresh, _listed) in self.fresh_machines(cx) {
            if let Some(view) = self.machine_order_views.get_mut(&fingerprint) {
                moved |= view.order.drag_ended(over, &ids, &fresh);
            }
        }
        if !over {
            self.machine_order_views = HashMap::new();
        }
        if moved {
            cx.notify();
        }
    }

    /// The order setting changed — chosen in Configuration, or a drag that
    /// switched back to Manual: the new order applies at once, even under
    /// the pointer. Manual drops any freeze a sorted order had engaged:
    /// its drawn order is the saved one and only the user's own actions
    /// move rows; a machine's sessions follow their server's list, which
    /// is the order Manual asks for there. The grouped sections keep
    /// freezing under Manual ([`workspace_group`]): only the order
    /// inside them changed — the Group by setting reaches here too,
    /// through its own observer. A keyboard cycle's captured order
    /// describes the setting it began under, so the change ends the
    /// run. The Workspace always repaints: unfrozen, the frozen view
    /// compares the new order against itself and so cannot report the
    /// change it must draw.
    pub(super) fn workspace_order_changed(&mut self, cx: &mut Context<Self>) {
        self.workspace_cycle = None;
        let keys = self.workspace_order_keys();
        let products = self.fresh_workspace_products(cx);
        let sorted = choice(cx) != WorkspaceOrder::Manual;
        self.workspace_order_view
            .changed(sorted, &keys, &products.order);
        for (fingerprint, ids, fresh, _listed) in self.fresh_machines(cx) {
            if let Some(view) = self.machine_order_views.get_mut(&fingerprint) {
                view.order.changed(sorted, &ids, &fresh);
            }
        }
        if !sorted {
            self.machine_order_views = HashMap::new();
        }
        let group_keys = self.group_keys(cx);
        let group_fresh = self.fresh_group_sections(&group_keys, &products, cx);
        self.grouped_view.changed(&group_keys, &group_fresh);
        cx.notify();
    }

    /// The order `machine`'s sessions are drawn in: what the setting and
    /// their `since` stamps give ([`remote_session_display_order`]),
    /// frozen while the pointer is over the sidebar — a machine that
    /// connected while the pointer was already over gets its frozen view
    /// here, on its first draw, the hover that freezes having passed
    /// before it connected, and a list re-served while its view is
    /// frozen appends the sessions that came at the end, in the order
    /// the machine's lists first brought them
    /// ([`MachineOrderView::arrived`], recorded as each list arrives,
    /// so a list that lands before the next draw cannot reorder an
    /// earlier arrival). Manual keeps the server's order without
    /// freezing and without walking the sessions' stamps: its rows move
    /// only when their server moves them.
    pub(super) fn machine_session_order(
        &mut self,
        machine: &remote::Machine,
        cx: &App,
    ) -> Vec<usize> {
        let order = choice(cx);
        let fresh = machine_fresh_order(machine, order);
        let ids = machine_session_ids(machine);
        // Only a sorted order freezes, and only while the sidebar's
        // freeze is engaged — the state the workspaces' view is in, its
        // pointer tracking the same hover.
        if order != WorkspaceOrder::Manual
            && self.workspace_order_view.engaged()
            && !self
                .machine_order_views
                .contains_key(&machine.saved.fingerprint)
        {
            self.machine_order_views.insert(
                machine.saved.fingerprint.clone(),
                MachineOrderView::new(&ids, &fresh, machine.sessions_listed()),
            );
        }
        match self.machine_order_views.get_mut(&machine.saved.fingerprint) {
            Some(view) => {
                view.arrived(machine.sessions_listed(), machine.session_arrivals());
                view.order.drawn(&ids, &fresh)
            }
            None => fresh,
        }
    }

    /// Every other machine's sessions, as the freeze reads them: its
    /// fingerprint, its sessions' ids (in its server's order), the fresh
    /// order they are drawn in, and the generation of its session list
    /// (`sessions_listed`) — a view keeps it, so it can tell a re-served
    /// list from a redraw.
    fn fresh_machines(&self, cx: &App) -> Vec<(String, Vec<String>, Vec<usize>, u64)> {
        let order = choice(cx);
        remote::get(cx)
            .map(|state| {
                state
                    .machines()
                    .iter()
                    .filter(|machine| remote_machines::in_machines(&machine.saved))
                    .map(|machine| {
                        (
                            machine.saved.fingerprint.clone(),
                            machine_session_ids(machine),
                            machine_fresh_order(machine, order),
                            machine.sessions_listed(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// A machine's frozen session order ([`FrozenOrder`]) with the
/// generation of its session list (`sessions_listed`) the frozen rows
/// last read their arrivals at: a list re-served while the freeze
/// holds appends the sessions that came at the end, in the order the
/// machine's lists first brought them, in place of the fresh order's
/// re-sort, which would otherwise move a row already drawn under the
/// pointer when a later arrival sorts ahead of an earlier one. A
/// session that leaves the list drops from the drawn rows while it is
/// gone and, its id being the session itself rather than a name a new
/// row could reuse, takes its frozen place back when its server lists
/// it again — unlike a deleted workspace, whose recycled name never
/// passes its place on ([`FrozenOrder::removed`]).
pub(super) struct MachineOrderView {
    order: FrozenOrder<String>,
    listed: u64,
}

impl MachineOrderView {
    /// A view whose rows freeze as the fresh order draws them, for a
    /// machine whose session list stands at generation `listed`.
    fn new(ids: &[String], fresh: &[usize], listed: u64) -> Self {
        let mut view = Self {
            order: FrozenOrder::default(),
            listed,
        };
        view.order.pointer(true, false, true, ids, fresh);
        view
    }

    /// The machine's list was re-served: the sessions that came append
    /// at the end of the frozen rows, in the order the machine's lists
    /// first brought them ([`Machine::session_arrivals`], recorded as
    /// each list arrives) — never the latest list's own order, which a
    /// list that lands before the next draw would otherwise impose on
    /// sessions that arrived earlier, and never the fresh order's
    /// re-sort, which would move a row already drawn under the pointer
    /// when a later arrival sorts ahead of an earlier one.
    fn arrived(&mut self, listed: u64, arrivals: &[String]) {
        if listed == self.listed {
            return;
        }
        for id in arrivals {
            self.order.arrived(id);
        }
        self.listed = listed;
    }
}

/// A machine's sessions' ids, in its server's order: their keys for the
/// freeze ([`FrozenOrder`]), stable across the re-served lists a
/// `sessions` message brings, which positions are not.
fn machine_session_ids(machine: &remote::Machine) -> Vec<String> {
    machine
        .sessions
        .iter()
        .map(|info| info.id.clone())
        .collect()
}

/// The order a machine's sessions are freshly drawn in, as the setting
/// gives it over their `since` stamps. Manual keeps the server's order
/// without walking them: they cannot change it, and a machine's list
/// can be long — drawn every frame the sidebar is.
fn machine_fresh_order(machine: &remote::Machine, order: WorkspaceOrder) -> Vec<usize> {
    if order == WorkspaceOrder::Manual {
        return (0..machine.sessions.len()).collect();
    }
    remote_session_display_order(&machine_since(machine), order)
}

/// A machine's sessions' `since` stamps, as the order reads them
/// ([`remote_session_since`]: 0 — with the idle ones — while idle, or when
/// its host says no `since`).
fn machine_since(machine: &remote::Machine) -> Vec<u64> {
    machine
        .sessions
        .iter()
        .map(|info| remote_session_since(remote::Machine::core_activity(info), info.since))
        .collect()
}
