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
//! the sidebar the drawn order is frozen, so no row moves under a click
//! ([`FrozenOrder`]): frozen by each row's identity — a workspace's name,
//! unique among them by the same rule that names them and stable across
//! a drag's reorder; a session's id, stable across the re-served lists a
//! `sessions` message brings — the freeze follows identities, not
//! positions, and outlives the `hover(false)` gpui reports when a drag
//! starts, until the drag ends. While grouped, the sections freeze the
//! same way ([`workspace_group`]): each section keeps the workspaces it
//! froze with, by name.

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
        if choice(cx) == WorkspaceOrder::Manual {
            return (0..self.spaces.len()).collect();
        }
        workspace_display_order(&self.workspace_stamps(), choice(cx))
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
    /// drawn order — the workspaces' and every other machine's sessions' —
    /// so a row never jumps out from under a click; leaving applies the
    /// fresh order again. A leave gpui reports because a drag starts
    /// doesn't end a freeze ([`FrozenOrder::drag_ended`]). While grouped,
    /// the sections freeze by identity the same way
    /// ([`workspace_group`]).
    pub(super) fn workspace_order_hover(&mut self, over: bool, cx: &mut Context<Self>) {
        let keys = self.workspace_order_keys();
        let fresh = self.fresh_workspace_order(cx);
        let dragging = !over && cx.has_active_drag();
        let mut moved = self
            .workspace_order_view
            .pointer(over, dragging, &keys, &fresh);
        if workspace_group::choice(cx) == gentle_core::workspace_groups::WorkspaceGroupBy::Status {
            let keys = self.group_keys(cx);
            let fresh = self.fresh_group_sections(&keys, cx);
            moved |= self.grouped_view.pointer(over, dragging, &keys, &fresh);
        }
        let machines = self.fresh_machines(cx);
        if over {
            self.machine_order_views = machines
                .into_iter()
                .map(|(fingerprint, ids, fresh)| {
                    let mut view = FrozenOrder::default();
                    view.pointer(true, false, &ids, &fresh);
                    (fingerprint, view)
                })
                .collect();
        } else {
            moved |= machines.into_iter().any(|(fingerprint, ids, fresh)| {
                self.machine_order_views
                    .get_mut(&fingerprint)
                    .is_some_and(|view| view.pointer(false, dragging, &ids, &fresh))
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
                .any(FrozenOrder::drag_active);
        if !dragging {
            return;
        }
        let keys = self.workspace_order_keys();
        let fresh = self.fresh_workspace_order(cx);
        let mut moved = self.workspace_order_view.drag_ended(over, &keys, &fresh);
        let group_keys = self.group_keys(cx);
        let group_fresh = self.fresh_group_sections(&group_keys, cx);
        moved |= self
            .grouped_view
            .drag_ended(over, &group_keys, &group_fresh);
        for (fingerprint, ids, fresh) in self.fresh_machines(cx) {
            if let Some(view) = self.machine_order_views.get_mut(&fingerprint) {
                moved |= view.drag_ended(over, &ids, &fresh);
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
    /// the pointer.
    pub(super) fn workspace_order_changed(&mut self, cx: &mut Context<Self>) {
        let keys = self.workspace_order_keys();
        let fresh = self.fresh_workspace_order(cx);
        let mut moved = self.workspace_order_view.changed(&keys, &fresh);
        for (fingerprint, ids, fresh) in self.fresh_machines(cx) {
            if let Some(view) = self.machine_order_views.get_mut(&fingerprint) {
                moved |= view.changed(&ids, &fresh);
            }
        }
        let group_keys = self.group_keys(cx);
        let group_fresh = self.fresh_group_sections(&group_keys, cx);
        moved |= self.grouped_view.changed(&group_keys, &group_fresh);
        if moved {
            cx.notify();
        }
    }

    /// The order `machine`'s sessions are drawn in: what the setting and
    /// their `since` stamps give ([`remote_session_display_order`]),
    /// frozen while the pointer is over the sidebar.
    pub(super) fn machine_session_order(&self, machine: &remote::Machine, cx: &App) -> Vec<usize> {
        let fresh = remote_session_display_order(&machine_since(machine), choice(cx));
        match self.machine_order_views.get(&machine.saved.fingerprint) {
            Some(view) => view.drawn(&machine_session_ids(machine), &fresh),
            None => fresh,
        }
    }

    /// Every other machine's sessions, as the freeze reads them: its
    /// fingerprint, its sessions' ids (in its server's order) and the
    /// fresh order they are drawn in.
    fn fresh_machines(&self, cx: &App) -> Vec<(String, Vec<String>, Vec<usize>)> {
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
                            remote_session_display_order(&machine_since(machine), order),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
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

/// A machine's sessions' `since` stamps, as the order reads them
/// ([`remote_session_since`]: 0 — with the idle ones — while idle, or when
/// its host says no `since`).
fn machine_since(machine: &remote::Machine) -> Vec<u64> {
    use pi_rpc::remote::relay::Activity as Wire;
    machine
        .sessions
        .iter()
        .map(|info| {
            let activity = info.activity.map(|state| match state {
                Wire::Working => remote_machines::Activity::Working,
                Wire::Idle => remote_machines::Activity::Idle,
                Wire::Waiting => remote_machines::Activity::Waiting,
                Wire::Error => remote_machines::Activity::Error,
            });
            remote_session_since(activity, info.since)
        })
        .collect()
}
