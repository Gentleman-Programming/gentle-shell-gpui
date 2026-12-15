//! The order the workspaces themselves are drawn in ([`WorkspaceOrder`],
//! `workspaceOrder` in the app's `settings.json`): manual, by the latest
//! tab activity, or by when each workspace was created, newest first.
//! Only what is drawn follows it — the sidebar's rows, the switcher's
//! workspace rows, Next / Previous workspace and workspace N — while the
//! saved workspace list, drag targets and every workspace-indexed state
//! keep their own order; a drag while sorted first makes the shown order
//! the manual one and moves in it. While the pointer is over the sidebar
//! the drawn order is frozen, so no row moves under a click
//! ([`FrozenOrder`]): frozen by each workspace's saved id — which a rename
//! never changes and no other workspace shares, so a hand-edited
//! `workspaces.json` that repeats a name still keys each row of its own —
//! and stable across a drag's reorder, which indices are not — the freeze
//! follows identities, not positions, skips a deleted workspace's id with
//! its row (ids are never reused, so a new workspace of the same name
//! appends instead of taking the gone row's place), keeps a workspace that
//! arrives at the place it first drew, and outlives the `hover(false)`
//! gpui reports when a drag starts — and the one a drag that started
//! elsewhere never reports, engaged as its move brings it over the panel
//! — until the drag ends. Manual never freezes: nothing can move a row
//! there on its own. A run of Next / Previous walks one order, the one
//! drawn when the run began ([`Workspace::step_workspace`]).

use gentle_core::workspaces::{TabOrder, WorkspaceOrder, WorkspaceStamps, workspace_display_order};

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
    /// the sidebar. A held freeze draws without consulting the fresh
    /// order at all ([`FrozenOrder::replay`]); without one — under Manual
    /// included — the fresh order draws.
    pub(super) fn drawn_workspace_order(&self, cx: &App) -> Vec<usize> {
        if self.workspace_order_view.holds() {
            return self
                .workspace_order_view
                .replay(&self.workspace_order_keys());
        }
        self.fresh_workspace_order(cx)
    }

    /// The order the setting and the stamps give right now: the newest
    /// activity stamp of each workspace's tabs (falling back to when it
    /// was last opened), or each workspace's creation, newest first.
    /// Manual keeps the saved order, without walking every tab's stamps;
    /// Opened reads only the creation stamps, without walking them either.
    fn fresh_workspace_order(&self, cx: &App) -> Vec<usize> {
        let order = choice(cx);
        if order == WorkspaceOrder::Manual {
            return (0..self.spaces.len()).collect();
        }
        let stamps: Vec<WorkspaceStamps> = self
            .spaces
            .iter()
            .map(|space| match order {
                WorkspaceOrder::Activity => WorkspaceStamps {
                    activity: space
                        .tabs
                        .iter()
                        .map(|tab| self.tab_stamps(tab.id).key(TabOrder::Activity))
                        .max()
                        .unwrap_or(0),
                    last_opened: space.last_active.saturating_mul(1000),
                    opened: space.opened,
                },
                WorkspaceOrder::Manual | WorkspaceOrder::Opened => WorkspaceStamps {
                    activity: 0,
                    last_opened: 0,
                    opened: space.opened,
                },
            })
            .collect();
        workspace_display_order(&stamps, order)
    }

    /// The workspaces' keys for the freeze ([`FrozenOrder`]): their saved
    /// ids, which a rename never changes and no other workspace shares, so
    /// each row keys its own place however the names repeat or change.
    fn workspace_order_keys(&self) -> Vec<WorkspaceId> {
        self.spaces.iter().map(|space| space.id).collect()
    }

    /// The pointer entered or left the tab sidebar: entering freezes the
    /// drawn order under a sorted one, so a row never jumps out from
    /// under a click; leaving applies the fresh order again. Manual never
    /// freezes — nothing can move a row there on its own — so there the
    /// drawn order is always the saved one, even through a rename. A
    /// leave gpui reports because a drag starts doesn't end the freeze
    /// ([`FrozenOrder::drag_ended`]), and neither does the one a popup
    /// opened from the sidebar reports (a right-click menu, the badge
    /// picker): the popup occludes the panel, the pointer never really
    /// left, and the freeze holds until a genuine leave applies the
    /// fresh order again. That occluded leave is held as pending instead
    /// of dropped: a popup dismissed with the pointer outside the panel
    /// brings no new leave — gpui already reported it, and its own hover
    /// state never turns back — so the last popup's close settles the
    /// pending one against where the pointer really is
    /// ([`Self::workspace_order_popups_closed`]).
    pub(super) fn workspace_order_hover(&mut self, over: bool, cx: &mut Context<Self>) {
        if over {
            self.workspace_order_leave_pending = false;
        } else if self.popups_open() && !cx.has_active_drag() {
            self.workspace_order_leave_pending = true;
            return;
        }
        let keys = self.workspace_order_keys();
        let fresh = self.fresh_workspace_order(cx);
        let dragging = !over && cx.has_active_drag();
        let sorted = choice(cx) != WorkspaceOrder::Manual;
        if self
            .workspace_order_view
            .pointer(over, dragging, sorted, &keys, &fresh)
        {
            cx.notify();
        }
    }

    /// A drag moved over the tab panel — `inside` whether the pointer is
    /// within its bounds. gpui reports no hover while a drag runs, so a
    /// drag that starts outside the sidebar (a pane's grip in the body)
    /// can never engage the freeze through [`Self::workspace_order_hover`],
    /// and the rows would re-sort under the pointer that is about to drop
    /// on one of them. The move over the panel engages the freeze itself
    /// — an entry followed by the drag-start's leave — so the freeze
    /// holds exactly as a drag that started over the panel does, and the
    /// same mouse-up paths decide its end. Once engaged, later moves over
    /// the panel change nothing — the freeze holds the rows still,
    /// whatever the fresh order would say — so they are a no-op instead
    /// of recomputing the order at every pointer event.
    pub(super) fn workspace_order_drag_over_panel(&mut self, inside: bool, cx: &mut Context<Self>) {
        if !inside || self.workspace_order_view.drag_active() {
            return;
        }
        let keys = self.workspace_order_keys();
        let fresh = self.fresh_workspace_order(cx);
        let sorted = choice(cx) != WorkspaceOrder::Manual;
        let mut changed = self
            .workspace_order_view
            .pointer(true, false, sorted, &keys, &fresh);
        changed |= self
            .workspace_order_view
            .pointer(false, true, sorted, &keys, &fresh);
        if changed {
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

    /// The last popup opened from the sidebar (a right-click menu, the
    /// badge picker) closed, and a leave its occlusion swallowed is
    /// pending: settle it against where the pointer really is — over the
    /// panel the freeze keeps holding (a genuine leave ends it), outside
    /// it the held leave applies the fresh order, since no further hover
    /// arrives from a pointer that already left.
    pub(super) fn workspace_order_popups_closed(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.workspace_order_leave_pending || self.popups_open() {
            return;
        }
        let over = self
            .tab_panel_bounds
            .is_some_and(|bounds| bounds.contains(&window.mouse_position()));
        self.workspace_order_hover(over, cx);
    }

    /// The tab panel stopped being drawn (horizontal tabs, the navigator
    /// hidden, a window too narrow for it): no hover or mouse-up can
    /// arrive from it again, so a freeze — or a leave a popup swallowed —
    /// would hold forever. Release it all; the drawn order draws fresh
    /// from now on.
    pub(super) fn workspace_order_panel_gone(&mut self, cx: &mut Context<Self>) {
        self.workspace_order_leave_pending = false;
        if self.workspace_order_view.holds_nothing() {
            return;
        }
        self.workspace_order_view.release();
        cx.notify();
    }

    /// The order setting changed — chosen in Configuration, or a drag that
    /// switched back to Manual: the new order applies at once, even under
    /// the pointer. Manual drops any freeze a sorted order had engaged:
    /// its drawn order is the saved one and only the user's own actions
    /// move rows. A keyboard cycle's captured order describes the setting
    /// it began under, so the change ends the run. The Workspace always
    /// repaints: unfrozen, the frozen view compares the new order against
    /// itself and so cannot report the change it must draw.
    pub(super) fn workspace_order_changed(&mut self, cx: &mut Context<Self>) {
        self.workspace_cycle = None;
        let keys = self.workspace_order_keys();
        let fresh = self.fresh_workspace_order(cx);
        let sorted = choice(cx) != WorkspaceOrder::Manual;
        self.workspace_order_view.changed(sorted, &keys, &fresh);
        cx.notify();
    }
}
