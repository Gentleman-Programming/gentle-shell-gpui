//! The order the workspaces themselves are drawn in ([`WorkspaceOrder`],
//! `workspaceOrder` in the app's `settings.json`): manual, by the latest
//! tab activity, or by when each workspace was created, newest first.
//! Only what is drawn follows it — the sidebar's rows, the switcher's
//! workspace rows, Next / Previous workspace and workspace N — while the
//! saved workspace list, drag targets and every workspace-indexed state
//! keep their own order; a drag while sorted first makes the shown order
//! the manual one and moves in it. Each other machine's session rows in
//! the sidebar's Machines follow the same setting (Last activity: the
//! session that began working newest first; Manual and Recently opened:
//! the server's order). While the pointer is over the sidebar the drawn
//! order is frozen, so no row moves under a click
//! ([`WorkspaceOrderView`]).

use gentle_core::remote_machines;
use gentle_core::workspace_groups::WorkspaceGroupBy;
use gentle_core::workspaces::{
    TabOrder, WorkspaceOrder, WorkspaceOrderView, WorkspaceStamps, remote_session_display_order,
    workspace_display_order,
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
        self.workspace_order_view.drawn(&fresh).to_vec()
    }

    /// The order the setting and the stamps give right now: the newest
    /// activity stamp of each workspace's tabs (falling back to when it
    /// was last opened), or each workspace's creation, newest first.
    pub(super) fn fresh_workspace_order(&self, cx: &App) -> Vec<usize> {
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

    /// The pointer entered or left the tab sidebar: entering freezes the
    /// drawn order, so a row never jumps out from under a click; leaving
    /// applies the fresh order again. Each other machine's session rows
    /// freeze the same way.
    pub(super) fn workspace_order_hover(&mut self, over: bool, cx: &mut Context<Self>) {
        let fresh = self.fresh_workspace_order(cx);
        let mut moved = self.workspace_order_view.pointer(over, &fresh);
        // While grouped, the sections freeze as one set: the whole drawn
        // list holds, not only the orders in it.
        if workspace_group::choice(cx) == WorkspaceGroupBy::Status {
            let fresh = self.fresh_group_sections(cx);
            moved |= self.grouped_view.pointer(over, &fresh);
        }
        let machines = self.fresh_machine_orders(cx);
        self.machine_order_views = if over {
            machines
                .iter()
                .map(|(fingerprint, fresh)| {
                    let mut view = WorkspaceOrderView::default();
                    view.pointer(true, fresh);
                    (fingerprint.clone(), view)
                })
                .collect()
        } else {
            moved |= machines.iter().any(|(fingerprint, fresh)| {
                self.machine_order_views
                    .get_mut(fingerprint)
                    .is_some_and(|view| view.pointer(false, fresh))
            });
            HashMap::new()
        };
        if moved {
            cx.notify();
        }
    }

    /// The order setting changed — chosen in Configuration, or a drag that
    /// switched back to Manual: the new order applies at once, even under
    /// the pointer.
    pub(super) fn workspace_order_changed(&mut self, cx: &mut Context<Self>) {
        let fresh = self.fresh_workspace_order(cx);
        let mut moved = self.workspace_order_view.changed(&fresh);
        for (fingerprint, fresh) in self.fresh_machine_orders(cx) {
            if let Some(view) = self.machine_order_views.get_mut(&fingerprint) {
                moved |= view.changed(&fresh);
            }
        }
        let fresh = self.fresh_group_sections(cx);
        moved |= self.grouped_view.changed(&fresh);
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
            Some(view) => view.drawn(&fresh).to_vec(),
            None => fresh,
        }
    }

    /// Every other machine's fresh session order (fingerprint → the order
    /// its sessions are drawn in), for the sidebar's freeze.
    fn fresh_machine_orders(&self, cx: &App) -> Vec<(String, Vec<usize>)> {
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
                            remote_session_display_order(&machine_since(machine), order),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// A machine's sessions' `since` stamps, as the order reads them (0: the
/// session isn't working).
fn machine_since(machine: &remote::Machine) -> Vec<u64> {
    machine
        .sessions
        .iter()
        .map(|info| info.since.unwrap_or(0))
        .collect()
}
