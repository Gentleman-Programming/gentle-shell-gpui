//! The order the workspaces themselves are drawn in ([`WorkspaceOrder`],
//! `workspaceOrder` in the app's `settings.json`): manual, by the latest
//! tab activity, or by when each workspace was created, newest first.
//! Only what is drawn follows it — the sidebar's rows, the switcher's
//! workspace rows, Next / Previous workspace and workspace N — while the
//! saved workspace list, drag targets and every workspace-indexed state
//! keep their own order; a drag while sorted first makes the shown order
//! the manual one and moves in it. While the pointer is over the sidebar
//! the drawn order is frozen, so no row moves under a click
//! ([`FrozenOrder`]): frozen by each workspace's name — unique among them
//! by the same rule that names them, and stable across a drag's reorder,
//! which indices are not — the freeze follows identities, not positions,
//! and outlives the `hover(false)` gpui reports when a drag starts, until
//! the drag ends.

use gentle_core::workspaces::{
    TabOrder, WorkspaceOrder, WorkspaceStamps, workspace_display_order,
};

use super::*;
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
    fn fresh_workspace_order(&self, cx: &App) -> Vec<usize> {
        if choice(cx) == WorkspaceOrder::Manual {
            return (0..self.spaces.len()).collect();
        }
        let stamps: Vec<WorkspaceStamps> = self
            .spaces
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
            .collect();
        workspace_display_order(&stamps, choice(cx))
    }

    /// The workspaces' keys for the freeze ([`FrozenOrder`]): their names,
    /// unique among them by the same rule that picks a name nobody else
    /// uses, and stable across a drag's reorder, which indices are not.
    fn workspace_order_keys(&self) -> Vec<String> {
        self.spaces.iter().map(|space| space.name.clone()).collect()
    }

    /// The pointer entered or left the tab sidebar: entering freezes the
    /// drawn order, so a row never jumps out from under a click; leaving
    /// applies the fresh order again. A leave gpui reports because a drag
    /// starts doesn't end the freeze ([`FrozenOrder::drag_ended`]).
    pub(super) fn workspace_order_hover(&mut self, over: bool, cx: &mut Context<Self>) {
        let keys = self.workspace_order_keys();
        let fresh = self.fresh_workspace_order(cx);
        let dragging = !over && cx.has_active_drag();
        if self
            .workspace_order_view
            .pointer(over, dragging, &keys, &fresh)
        {
            cx.notify();
        }
    }

    /// The drag over the sidebar ended, the mouse going up `over` it or
    /// outside: outside, the fresh order applies, the leave the drag had
    /// reported; over it the freeze holds until the pointer leaves.
    pub(super) fn workspace_order_drag_ended(&mut self, over: bool, cx: &mut Context<Self>) {
        if !self.workspace_order_view.drag_active() {
            return;
        }
        let keys = self.workspace_order_keys();
        let fresh = self.fresh_workspace_order(cx);
        if self.workspace_order_view.drag_ended(over, &keys, &fresh) {
            cx.notify();
        }
    }

    /// The order setting changed — chosen in Configuration, or a drag that
    /// switched back to Manual: the new order applies at once, even under
    /// the pointer.
    pub(super) fn workspace_order_changed(&mut self, cx: &mut Context<Self>) {
        let keys = self.workspace_order_keys();
        let fresh = self.fresh_workspace_order(cx);
        if self.workspace_order_view.changed(&keys, &fresh) {
            cx.notify();
        }
    }
}
