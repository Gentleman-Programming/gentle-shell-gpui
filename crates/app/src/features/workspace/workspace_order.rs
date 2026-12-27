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
//! ([`FrozenOrder`]): frozen by each row's identity — each workspace's
//! saved id, which a rename never changes and no other workspace shares,
//! so a hand-edited `workspaces.json` that repeats a name still keys each
//! row of its own, and stable across a drag's reorder, which indices
//! are not; a session's id, stable across the re-served lists a
//! `sessions` message brings — the freeze follows identities, not
//! positions, skips a deleted workspace's id with its row (ids are never
//! reused, so a new workspace of the same name appends instead of taking
//! the gone row's place), keeps a workspace that arrives at the place it
//! first drew, seeds on entry from the order the last frame drew — not
//! the fresh one a change since that paint has already moved; it is
//! noted as the sidebar renders it, never on a pointer transition
//! between paints — a setting change drops it, so the entry before the
//! next paint freezes the new setting's order — and outlives the `hover(false)` gpui reports when a
//! drag starts — and the one a drag that started elsewhere never
//! reports, engaged as its move brings it over the panel — until the
//! drag ends, a mouse-up over the panel holding its leave pending,
//! settled against where the pointer really is each frame, because the
//! hover state gpui kept false through the drag may never report the
//! leave; the one a popup's occlusion reports is held pending —
//! through a handover to another occluder (the menu's Badge… to the
//! picker, Delete to the confirm dialog) included — and settled against
//! where the pointer really is, again each frame while it stays held. A
//! pointer that left the window is remembered until a mouse move within
//! it says it is back: a repaint hit-testing the last in-window position
//! never re-freezes behind it, the held leave settles as outside, and
//! the move over the panel on return engages the freeze only to make up
//! an entry a repaint reported and was ignored — never from raw bounds,
//! which under an occluding screen (the switcher, Configuration, a
//! dialog) or a drag would freeze the order with nothing left to
//! release it. The exit itself arrives as a `MouseExitEvent` on macOS
//! and Linux; on Windows, whose platform backend dispatches none, each
//! paint of the panel delivers the platform window's hovered flag
//! instead, and a window losing the pointer takes the exit event's
//! path, focused or not ([`Workspace::workspace_order_window_unhovered`]).
//! Manual never freezes: nothing can move a row there on
//! its own — a workspace moves only by the user's own drag, and a
//! machine's sessions only by their server's own list, which is the
//! order Manual asks for there; rows that come while it holds append at
//! the end, in arrival order — a machine's sessions in the order their
//! machine's lists first brought them, so a list that lands before the
//! next draw never reorders an earlier arrival, and below its workspaces
//! and folder groups, which take them once the freeze lifts — and a machine whose
//! list goes empty while its rows are frozen keeps the view through
//! every rebuild: the sessions that come back draw in the order they
//! froze in, not the one their returning list sorts them into, while
//! a machine with no view yet — one still connecting, or one whose
//! list came in empty — waits for rows before freezing, unless the last
//! frame painted rows of it: those are held. While grouped, the sections
//! freeze the same way ([`workspace_group`]): each section keeps the
//! workspaces it froze with, by id — seeded on entry from the sections
//! the last frame painted, noted as the sidebar renders them — under
//! every order, Manual included, because an agent's state moves a row
//! between sections on its own, whatever orders the rows inside them.
//! Under a sorted order, a run of Next / Previous walks one order, the
//! one drawn when the run began ([`Workspace::step_workspace`]); under
//! Manual each step reads the order drawn now.

use std::collections::HashSet;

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

    /// The workspaces' keys for the freeze ([`FrozenOrder`]): their saved
    /// ids, which a rename never changes and no other workspace shares, so
    /// each row keys its own place however the names repeat or change.
    fn workspace_order_keys(&self) -> Vec<WorkspaceId> {
        self.spaces.iter().map(|space| space.id).collect()
    }

    /// The pointer entered or left the tab sidebar: entering freezes the
    /// drawn order under a sorted one — the workspaces' and every other
    /// machine's sessions' — the one the last frame drew
    /// ([`Self::note_workspace_order_drawn`]), not the fresh one a
    /// change since that paint has already moved — so a row never
    /// jumps out from under a click; leaving applies the fresh order
    /// again. Manual never freezes — nothing can move a row there on
    /// its own — so there the drawn order is always the saved one, even
    /// through a rename. The grouped sections freeze under every
    /// order, Manual included ([`workspace_group`]): an agent's state
    /// moves a row between sections on its own, whatever orders the
    /// rows inside them, and their entry seeds from the sections the
    /// last frame painted
    /// ([`Self::note_group_sections_drawn`]) the same way. A leave gpui
    /// reports because a drag starts
    /// doesn't end the freeze ([`FrozenOrder::drag_ended`]), and neither
    /// does the one a popup opened from the sidebar reports (a
    /// right-click menu, the badge picker): the popup occludes the
    /// panel, the pointer never really left, and the freeze holds until
    /// a genuine leave applies the fresh order again. That occluded
    /// leave is held as pending instead of dropped: a popup dismissed
    /// with the pointer outside the panel brings no new leave — gpui
    /// already reported it, and its own hover state never turns back —
    /// so the last popup's close settles the pending one against where
    /// the pointer really is ([`Self::workspace_order_popups_closed`]),
    /// and while it stays held every frame settles it again from the
    /// panel's painted bounds ([`Self::workspace_order_settled_leave`]):
    /// a popup can hand its occlusion straight over to another (the
    /// menu to the badge picker, to the delete dialog), and the hover
    /// it consumed may never report again. The hover gpui reports after
    /// a drag's mouse-up over the sidebar is no pointer entry: a
    /// machine's view that exists keeps the freeze the drag retained —
    /// one whose list is temporarily empty included — only a machine
    /// that connected meanwhile gets a fresh one, and a machine gone
    /// drops its view.
    pub(super) fn workspace_order_hover(&mut self, over: bool, cx: &mut Context<Self>) {
        if over && self.workspace_order_pointer_left_window {
            // A repaint hit-tested the last in-window position — still
            // inside the panel — while the pointer is really in another
            // window: the freeze must not come back behind it. gpui's own
            // hover state flipped with the report, so the pointer's return
            // may never report an entry again: a mouse move over the panel
            // engages the freeze itself
            // ([`Self::workspace_order_pointer_moved`]).
            self.workspace_order_hover_swallowed = true;
            return;
        }
        self.workspace_order_hover_swallowed = false;
        if over {
            self.workspace_order_leave_pending = false;
        } else if self.popups_open() && !cx.has_active_drag() {
            self.workspace_order_leave_pending = true;
            return;
        } else {
            // A genuine leave: whatever was held is settled by it, so
            // no stale pending runs a settlement on some later popup's
            // close.
            self.workspace_order_leave_pending = false;
        }
        let keys = self.workspace_order_keys();
        let dragging = !over && cx.has_active_drag();
        let sorted = choice(cx) != WorkspaceOrder::Manual;
        let products = self.fresh_workspace_products(cx);
        let mut moved = self.workspace_order_view.pointer(
            over,
            dragging,
            sorted,
            &keys,
            &self.workspace_order_drawn,
            &products.order,
        );
        if workspace_group::choice(cx) == gentle_core::workspace_groups::WorkspaceGroupBy::Status {
            let keys = self.group_keys(cx);
            let fresh = self.fresh_group_sections(&keys, &products, cx);
            moved |= self.grouped_view.pointer(
                over,
                dragging,
                &keys,
                &self.grouped_painted(&keys),
                &fresh,
            );
        }
        let machines = self.fresh_machines(cx);
        if over {
            if sorted {
                let mut views = std::mem::take(&mut self.machine_order_views);
                self.machine_order_views = HashMap::new();
                for (fingerprint, keys, fresh) in machines {
                    let painted = self
                        .machine_order_drawn
                        .get(&fingerprint)
                        .map_or(&[][..], Vec::as_slice);
                    let mut view = match views.remove(&fingerprint) {
                        Some(view) => view,
                        // A machine with no rows to hold — one still
                        // connecting, or one whose list came in
                        // empty — gets no new view: a freeze made
                        // over its empty order would show its first
                        // list with sessions in the order the
                        // server brought them instead of the
                        // setting's, so the view waits for the first
                        // list that has rows and engages on the draw
                        // after it. A view that already holds
                        // survives the empty list: the machine's
                        // rows froze under the pointer, and the
                        // sessions that come back keep the order
                        // they froze in — and so does one whose list
                        // emptied since its rows painted: they are
                        // what is on screen.
                        None if keys.is_empty() && painted.is_empty() => continue,
                        None => MachineOrderView::new(
                            &keys,
                            painted,
                            self.machine_spaces.painted_in.get(&fingerprint),
                            &fresh,
                        ),
                    };
                    moved |= view.pointer(true, false, true, &keys, painted, &fresh);
                    self.machine_order_views.insert(fingerprint, view);
                }
            } else {
                self.machine_order_views = HashMap::new();
            }
        } else {
            moved |= machines.into_iter().any(|(fingerprint, keys, fresh)| {
                let painted = self
                    .machine_order_drawn
                    .get(&fingerprint)
                    .map_or(&[][..], Vec::as_slice);
                self.machine_order_views
                    .get_mut(&fingerprint)
                    .is_some_and(|view| {
                        view.pointer(false, dragging, sorted, &keys, painted, &fresh)
                    })
            });
            if !dragging {
                // Late rows and held folders settle too, which the order
                // alone doesn't tell.
                moved |= !self.machine_order_views.is_empty();
                self.machine_order_views = HashMap::new();
            }
        }
        self.note_machine_freezes(cx);
        if moved {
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
    /// holds exactly as a drag that started over the panel does, and
    /// the same mouse-up paths decide its end. The grouped sections
    /// freeze engages the same moment, seeded from the sections the
    /// last frame painted
    /// ([`Self::note_group_sections_drawn`]), as an entry over the sidebar
    /// engages it ([`Self::workspace_order_hover`]): the same drag
    /// would otherwise move a section's rows under the pointer while
    /// the flat order holds its own still. Every other machine's
    /// sessions freeze the same way, their rows moving under the same
    /// pointer otherwise. Once engaged, later moves over the panel
    /// change nothing — the freeze holds the rows still, whatever the
    /// fresh order would say — so they are a no-op instead of
    /// recomputing the order at every pointer event.
    pub(super) fn workspace_order_drag_over_panel(&mut self, inside: bool, cx: &mut Context<Self>) {
        if !inside || self.workspace_order_view.drag_active() || self.grouped_view.drag_active() {
            return;
        }
        let keys = self.workspace_order_keys();
        let products = self.fresh_workspace_products(cx);
        let sorted = choice(cx) != WorkspaceOrder::Manual;
        let mut changed = self.workspace_order_view.pointer(
            true,
            false,
            sorted,
            &keys,
            &self.workspace_order_drawn,
            &products.order,
        );
        changed |= self.workspace_order_view.pointer(
            false,
            true,
            sorted,
            &keys,
            &self.workspace_order_drawn,
            &products.order,
        );
        if workspace_group::choice(cx) == gentle_core::workspace_groups::WorkspaceGroupBy::Status {
            let keys = self.group_keys(cx);
            let fresh = self.fresh_group_sections(&keys, &products, cx);
            changed |=
                self.grouped_view
                    .pointer(true, false, &keys, &self.grouped_painted(&keys), &fresh);
            changed |=
                self.grouped_view
                    .pointer(false, true, &keys, &self.grouped_painted(&keys), &fresh);
        }
        let machines = self.fresh_machines(cx);
        if sorted {
            let mut views = std::mem::take(&mut self.machine_order_views);
            self.machine_order_views = HashMap::new();
            for (fingerprint, keys, fresh) in machines {
                let painted = self
                    .machine_order_drawn
                    .get(&fingerprint)
                    .map_or(&[][..], Vec::as_slice);
                let mut view = match views.remove(&fingerprint) {
                    Some(view) => view,
                    // As the entry's rebuild ([`Self::workspace_order_hover`]):
                    // a machine with no rows to hold, painted or listed,
                    // gets no new view, and one whose view already holds
                    // survives its empty list.
                    None if keys.is_empty() && painted.is_empty() => continue,
                    None => MachineOrderView::new(
                        &keys,
                        painted,
                        self.machine_spaces.painted_in.get(&fingerprint),
                        &fresh,
                    ),
                };
                changed |= view.pointer(true, false, true, &keys, painted, &fresh);
                changed |= view.pointer(false, true, true, &keys, painted, &fresh);
                self.machine_order_views.insert(fingerprint, view);
            }
        } else {
            self.machine_order_views = HashMap::new();
        }
        self.note_machine_freezes(cx);
        if changed {
            cx.notify();
        }
    }

    /// The drag over the sidebar ended, the mouse going up `over` it or
    /// outside: outside, the fresh order applies, the leave the drag had
    /// reported; over it the freeze holds until the pointer leaves. The
    /// mouse-up alone cannot say the pointer is really there — gpui's
    /// own hover state for the panel was false throughout the drag, so a
    /// mouse move that already lands outside reports no leave — so it
    /// holds a pending leave instead, settled against where the pointer
    /// really is on each frame
    /// ([`Self::workspace_order_settled_leave`]) until a genuine hover
    /// or leave reports the pointer. The pending leave is owed whenever
    /// either view holds — the flat order's, or the grouped sections',
    /// which freeze under every order, Manual included: under Manual the
    /// flat view holds nothing, and reading it alone would hold no
    /// leave, so the sections would stay frozen after the drag
    /// released over the panel.
    pub(super) fn workspace_order_drag_ended(&mut self, over: bool, cx: &mut Context<Self>) {
        let dragging = self.workspace_order_view.drag_active()
            || self.grouped_view.drag_active()
            || self
                .machine_order_views
                .values()
                .any(MachineOrderView::drag_active);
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
        for (fingerprint, keys, fresh) in self.fresh_machines(cx) {
            if let Some(view) = self.machine_order_views.get_mut(&fingerprint) {
                moved |= view.drag_ended(over, &keys, &fresh);
            }
        }
        if !over {
            // As a leave's ([`Self::workspace_order_hover`]).
            moved |= !self.machine_order_views.is_empty();
            self.machine_order_views = HashMap::new();
        }
        self.note_machine_freezes(cx);
        if moved {
            cx.notify();
        }
        if over && (self.workspace_order_view.holds() || !self.grouped_view.holds_nothing()) {
            self.workspace_order_leave_pending = true;
        }
    }

    /// The last popup opened from the sidebar (a right-click menu, the
    /// badge picker) closed, and a leave its occlusion swallowed may be
    /// pending: settle it against where the pointer really is. Another
    /// popup still open — one the closing one handed over to — keeps
    /// holding it: the new occluder swallows the hover just the same.
    pub(super) fn workspace_order_popups_closed(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.workspace_order_leave_pending || self.popups_open() {
            return;
        }
        self.workspace_order_settled_leave(window.mouse_position(), cx);
    }

    /// The pointer left the window: gpui keeps the last in-window
    /// position after the exit and re-hit-tests it at every paint, so
    /// until the next mouse move within the window reports the pointer
    /// back ([`Self::workspace_order_pointer_moved`]), a repaint's
    /// hover(true) is ignored and a held leave settles as outside
    /// ([`Self::workspace_order_settled_leave`]).
    pub(super) fn workspace_order_pointer_left(&mut self) {
        self.workspace_order_pointer_left_window = true;
    }

    /// The platform window reports the pointer no longer over it, as each
    /// paint of the panel delivers the report. On Windows the pointer
    /// leaving the window never comes as the `MouseExitEvent` the
    /// freeze's release depends on — gpui's Windows backend answers
    /// `WM_MOUSELEAVE` by flipping its hovered flag alone and dispatches
    /// no leave — so a pointer leaving through the sidebar would hold
    /// the freeze forever, no hover or exit ever reporting the panel
    /// again. The flag stands in for the event: any window losing the
    /// pointer takes the exit event's path, focused or not — an
    /// unfocused window is when the sorted order matters most, and its
    /// report releases all the same — laying the left-window mark
    /// ([`Self::workspace_order_pointer_left`]) and the leave no hover
    /// will ever report, applied as a genuine one. A drag's freeze is
    /// not the hover's to release: the drag's own mouse-up paths end it
    /// ([`Self::workspace_order_drag_ended`]), in either view. The
    /// release is owed whenever either view holds one — the flat
    /// order's, or the grouped sections', which freeze under every
    /// order, Manual included: under Manual the flat view holds
    /// nothing, and reading it alone would leave the sections held
    /// until the pointer came back into the window. The leave is
    /// applied together with the entry the pointer's return owes: gpui
    /// still believes the panel hovered — no exit ever told it
    /// otherwise — so the return's move over the panel reports no entry
    /// to engage the freeze again, and the move makes it up, as it
    /// does a repaint's swallowed entry
    /// ([`Self::workspace_order_pointer_moved`]).
    ///
    /// Only a Windows panel's paint outside the test build delivers the
    /// report: the platforms that report the exit event (macOS, Linux)
    /// need no stand-in, so there the method has no production caller
    /// and waits as dead code the compiler is told to forgive, and the
    /// test window's platform cannot simulate the hover state a paint
    /// reads — its hovered flag stays false — so the tests drive the
    /// report directly instead.
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub(super) fn workspace_order_window_unhovered(&mut self, cx: &mut Context<Self>) {
        self.workspace_order_pointer_left();
        let held = self.workspace_order_view.holds() || !self.grouped_view.holds_nothing();
        if held && !self.workspace_order_view.drag_active() && !self.grouped_view.drag_active() {
            self.workspace_order_hover(false, cx);
            self.workspace_order_hover_swallowed = true;
        }
    }

    /// A mouse move arrived within the window: the pointer is really
    /// back — its position is fresh, not the stale one gpui keeps after
    /// the pointer left the window ([`Self::workspace_order_pointer_left`])
    /// — so the left-window flag goes. The move then engages the freeze
    /// only to make up an entry a repaint reported and the handler
    /// swallowed — or one the window's own report released
    /// ([`Self::workspace_order_window_unhovered`]): gpui's own hover
    /// state already says the panel is
    /// hovered, so no hover may ever arrive for the return — and never
    /// otherwise, because raw bounds say nothing about what gpui's own
    /// hover checks: under an occluding screen (the switcher,
    /// Configuration, a dialog) or an active drag it never reports the
    /// panel hovered at all, so no hover would ever report the leave
    /// either, and a freeze engaged from bounds alone would hold with
    /// nothing left to release it. A pointer that returns outside the
    /// panel needs nothing: gpui's hover reports the leave itself, and
    /// one that returns over it with nothing swallowed gets its entry
    /// the same way. A popup still open owns the pointer's leave
    /// instead ([`Self::workspace_order_settled_leave`]).
    pub(super) fn workspace_order_pointer_moved(
        &mut self,
        position: gpui_kit::Point<gpui_kit::Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.workspace_order_pointer_left_window = false;
        let swallowed = self.workspace_order_hover_swallowed;
        if swallowed
            && !cx.has_active_drag()
            && self
                .tab_panel_bounds
                .is_some_and(|bounds| bounds.contains(&position))
            && !self.popups_open()
        {
            self.workspace_order_hover(true, cx);
        }
    }

    /// Settle a leave an occluder swallowed — or one a drag's mouse-up
    /// held — against where the pointer really is: the panel's painted
    /// bounds against `position`.
    /// Outside them it applies at once: no hover arrives for a pointer
    /// that already left, so the held leave is the only one that will.
    /// Inside them it stays held: the freeze keeps holding — the pointer
    /// never left the panel — and the leave keeps settling, because the
    /// occluded hover may never report again: only a genuine hover
    /// (gpui reporting the panel hovered once the occluder is gone) or
    /// leave withdraws it, and until one arrives every frame settles it
    /// again from the bounds the panel just painted, so the pointer
    /// turning up outside releases the freeze without any event. A
    /// pointer that left the window is outside wherever the stale
    /// position sits ([`Self::workspace_order_pointer_left`]).
    pub(super) fn workspace_order_settled_leave(
        &mut self,
        position: gpui_kit::Point<gpui_kit::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let over = !self.workspace_order_pointer_left_window
            && self
                .tab_panel_bounds
                .is_some_and(|bounds| bounds.contains(&position));
        if !over {
            self.workspace_order_leave_pending = false;
            self.workspace_order_hover(false, cx);
        }
    }

    /// The tab panel stopped being drawn (horizontal tabs, the navigator
    /// hidden, a window too narrow for it): no hover or mouse-up can
    /// arrive from it again, so a freeze — or a leave a popup swallowed —
    /// would hold forever. Release it all — the flat order's, the
    /// machines' and the grouped sections' — the drawn order draws fresh
    /// from now on. A keyboard run
    /// ([`Workspace::workspace_cycle`]) ends here too, unless it began
    /// under no panel: the shortcuts work without a navigator, so a
    /// run can be born while no panel draws and the panel-less frames
    /// it lives through keep it — but a run that began under a panel
    /// describes an order this frame does not draw, and the panel
    /// coming back flips no `rail_shown` it ever set, so this is the
    /// frame that has to end it. A launcher popover the panel held open goes with it
    /// the same way: its trigger stopped drawing with the panel, so its
    /// close can never be announced — the set must not keep counting it
    /// open, with every tooltip and leave held after the panel is gone.
    /// The machines' views go with it: their rows drew in the panel, and
    /// no hover of theirs can arrive either.
    pub(super) fn workspace_order_panel_gone(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .workspace_cycle
            .as_ref()
            .is_some_and(|(_, _, _, began_under)| *began_under != NavigatorPresentation::None)
        {
            self.workspace_cycle = None;
        }
        self.workspace_order_leave_pending = false;
        let stale = self.retain_machine_launchers(&[]);
        if stale {
            // No trigger of the set's launchers draws ever again, so none
            // can announce its own close: the browser registration
            // follows the now-empty set, and the cleared set repaints on
            // its own — deferred, because a notify during paint is
            // dropped, as the prune does ([`Self::machine_launchers_prune`])
            // — so the tooltips its open launcher held off come back
            // without waiting for an unrelated redraw.
            let workspace = cx.entity().downgrade();
            window.defer(cx, move |window, cx| {
                crate::features::browser::popover_open("machine-launcher", false, window, cx);
                let _ = workspace.update(cx, |_, cx| cx.notify());
            });
        }
        if self.workspace_order_view.holds_nothing()
            && self.machine_order_views.is_empty()
            && self.grouped_view.holds_nothing()
        {
            return;
        }
        self.workspace_order_view.release();
        self.machine_order_views = HashMap::new();
        self.grouped_view.release();
        self.note_machine_freezes(cx);
        cx.notify();
    }

    /// The expanded sidebar draws again after the compact rail, whose
    /// tiles carry no sections: a pointer that entered over the rail froze
    /// sections nobody saw, and what its agents did since would list them
    /// wrong until it left. The sections as they are now freeze instead;
    /// the rows the rail did draw keep their own freeze.
    pub(super) fn group_sections_follow_rail(&mut self, cx: &App) {
        use gentle_core::workspace_groups::WorkspaceGroupBy;
        if workspace_group::choice(cx) != WorkspaceGroupBy::Status
            || self.grouped_view.holds_nothing()
        {
            return;
        }
        let keys = self.group_keys(cx);
        let fresh = self.fresh_group_sections(&keys, &self.fresh_workspace_products(cx), cx);
        self.grouped_view.changed(&keys, &fresh);
    }

    /// The order the sidebar's Machines section just painted the session
    /// rows of the machine `fingerprint` in — `drawn`, the ids of all its
    /// sessions, in the order [`Self::machine_session_order`] gave them —
    /// noted as the order a later entry seeds the freeze from
    /// ([`Self::machine_order_drawn`]): only this paint notes it, and
    /// only when some of its rows rendered — a machine the search hides
    /// entirely never notes one, nor does a folded machine; the sessions
    /// a search hides beside others keep their place in it, for when it
    /// clears —
    /// so the note always says what a frame of the sidebar's machine
    /// rows really drew — never a read outside that render (the
    /// chip's machine lists), which would make an entry seed from an
    /// order no frame painted. Only a sorted order notes it: Manual
    /// never freezes a machine's rows, and its own paints — the
    /// server's order — are never a freeze's seed either. With it,
    /// `painted`: the folder each of its sessions was painted in, those
    /// the search hides too, and apart the late ones whose rows drew
    /// ([`PaintedFolders`]). A paint of frozen rows holds those late ones
    /// where they drew, from their first one on, and notes the freeze
    /// itself, its gone sessions included: they still hold their folders'
    /// places ([`MachineOrderView::frozen_folders`]).
    pub(super) fn note_machine_order_drawn(
        &mut self,
        fingerprint: &str,
        mut drawn: Vec<String>,
        mut painted: PaintedFolders,
        cx: &App,
    ) {
        if choice(cx) != WorkspaceOrder::Manual {
            if let Some(view) = self.machine_order_views.get_mut(fingerprint) {
                view.hold_late_folders(painted.late);
                drawn = view.painted(drawn);
                painted = PaintedFolders {
                    folders: view.folders.clone(),
                    late: view.late_folders.clone(),
                };
            }
            self.machine_spaces
                .painted_in
                .insert(fingerprint.to_owned(), painted);
            self.machine_order_drawn
                .insert(fingerprint.to_owned(), drawn);
        }
    }

    /// Note the order the sidebar draws now, as each workspace's id: the
    /// freeze on entry seeds from it, so it always reflects what is on
    /// screen. Noted as the sidebar renders it — only there: a hover or
    /// drag transition that changes the drawn order before its paint
    /// never rewrites it, so a leave and a re-entry between frames
    /// freezes the order the last frame painted, not the fresh one no
    /// frame has shown yet ([`Self::workspace_order_hover`]).
    pub(super) fn note_workspace_order_drawn(&mut self, cx: &App) {
        let drawn: Vec<WorkspaceId> = self
            .drawn_workspace_order(cx)
            .iter()
            .map(|&at| self.spaces[at].id)
            .collect();
        self.workspace_order_drawn = drawn;
    }

    /// The order setting changed — chosen in Configuration, or a drag that
    /// switched back to Manual: the new order applies at once, even under
    /// the pointer. Manual drops any freeze a sorted order had engaged:
    /// its drawn order is the saved one and only the user's own actions
    /// move rows — a machine's sessions follow their server's list, which
    /// is the order Manual asks for there. The order the last frame
    /// painted goes with the setting it describes: the user asked for a
    /// new one, so a pointer entering the sidebar before the next paint
    /// freezes the fresh order, not the previous setting's no frame has
    /// drawn under the new one ([`Self::note_workspace_order_drawn`]
    /// records it again at that paint). The grouped sections keep
    /// freezing under Manual ([`workspace_group`]): only the order
    /// inside them changed — the Group by setting reaches here too,
    /// through its own observer. A keyboard cycle's captured order
    /// describes the setting it began under, so the change ends the
    /// run. The Workspace always repaints: unfrozen, the frozen view
    /// compares the new order against itself and so cannot report the
    /// change it must draw.
    pub(super) fn workspace_order_changed(&mut self, cx: &mut Context<Self>) {
        self.workspace_cycle = None;
        self.workspace_order_drawn.clear();
        let keys = self.workspace_order_keys();
        let products = self.fresh_workspace_products(cx);
        let sorted = choice(cx) != WorkspaceOrder::Manual;
        self.workspace_order_view
            .changed(sorted, &keys, &products.order);
        for (fingerprint, keys, fresh) in self.fresh_machines(cx) {
            if let Some(view) = self.machine_order_views.get_mut(&fingerprint) {
                view.changed(sorted, &keys, &fresh);
            }
        }
        // The paint a freeze seeds from is the old setting's: none of
        // it is what the new setting draws, so the note is dropped on
        // every change — an entry before the change's repaint seeds
        // from the fresh order, which is what would draw. The grouped
        // sections' painted note is the same kind of seed and drops
        // with it. Manual drops
        // the views with it: its drawn order is the saved one and only
        // the user's own actions move rows — a machine's sessions
        // follow their server's list, which is the order Manual asks
        // for there.
        self.machine_order_drawn = HashMap::new();
        self.group_sections_drawn.clear();
        self.group_search_hidden.clear();
        if !sorted {
            self.machine_order_views = HashMap::new();
        }
        if workspace_group::choice(cx) == gentle_core::workspace_groups::WorkspaceGroupBy::Status {
            let group_keys = self.group_keys(cx);
            let group_fresh = self.fresh_group_sections(&group_keys, &products, cx);
            self.grouped_view.changed(&group_keys, &group_fresh);
        } else {
            // Group by: None draws no sections, and a leave while it is on
            // never reaches the grouped view: a pointer still held there
            // would freeze the sections again as Status comes back, with
            // nothing over the sidebar to end it.
            self.grouped_view.release();
        }
        self.note_machine_freezes(cx);
        cx.notify();
    }

    /// The order `machine`'s sessions are drawn in: what the setting and
    /// their `since` stamps give ([`remote_session_display_order`]),
    /// frozen while the pointer is over the sidebar — a machine that
    /// connected while the pointer was already over gets its frozen view
    /// here, on its first draw, the hover that freezes having passed
    /// before it connected, and a machine with no rows to hold — one
    /// still connecting, no session list of it ever arrived, or one
    /// whose first list came in empty — gets none at all: a freeze over
    /// its empty order would draw its first list with sessions in the
    /// order the server brought them instead of the setting's, so the
    /// view waits for the first list that has rows and engages on the
    /// draw after it — and a
    /// list re-served while its view is
    /// frozen appends the sessions that came at the end, in the order
    /// the machine's lists first brought them
    /// ([`Machine::session_arrivals`], recorded as each list arrives,
    /// so a list that lands before the next draw cannot reorder an
    /// earlier arrival — and bounded to the sessions its lists still
    /// show while no freeze holds the machine's rows, pruned as each
    /// unfrozen list arrives and as the freeze releases
    /// ([`remote::frozen_machines_replaced`]), so the record never
    /// grows with every session it has ever listed — the keys the freeze reads are that arrival
    /// order, so a later list's own order never decides where a new
    /// session draws). Computing this notes nothing: only the
    /// sidebar's machine-row render records its result as a later
    /// entry's seed ([`Self::note_machine_order_drawn`]), so a read
    /// outside it — the chip's machine lists — never stands in for a
    /// paint. Manual keeps the server's order without freezing and
    /// without walking the sessions' stamps: its rows move only when
    /// their server moves them.
    pub(super) fn machine_session_order(
        &mut self,
        machine: &remote::Machine,
        cx: &App,
    ) -> Vec<usize> {
        let order = choice(cx);
        let fingerprint = &machine.saved.fingerprint;
        // Nothing freezes the machine's rows — Manual always, nothing
        // able to move a row there on its own; a sorted order while the
        // sidebar's freeze is not engaged, the state the workspaces'
        // view is in, its pointer tracking the same hover; a machine
        // with no rows to hold — one still connecting, or one whose
        // list came in empty — so the fresh order draws, and the
        // freeze's own work — the arrival ranks, the sort into them —
        // is not done at all: nothing would read it while the fresh
        // order draws, and a machine's list can be long, drawn every
        // frame the sidebar is.
        if order == WorkspaceOrder::Manual
            || machine.sessions.is_empty()
            || (!self.workspace_order_view.engaged()
                && !self.machine_order_views.contains_key(fingerprint))
        {
            return machine_fresh_order(machine, order);
        }
        let (keys, fresh, places) = machine_order(machine, order);
        // Only a sorted order freezes, and only while the sidebar's
        // freeze is engaged — and only a machine with rows to hold:
        // one still connecting, or one whose list came in empty, has
        // none, and a freeze made over its empty order would show its
        // first list with sessions in the order the server brought
        // them instead of the setting's; its first list with rows
        // arriving engages the freeze here,
        // on the machine's first draw, seeded from the order the last
        // frame painted — none, on that first draw: the fresh order,
        // which is what would draw. A machine whose view already holds
        // keeps it whatever its list does — one that temporarily came
        // empty included.
        if !self.machine_order_views.contains_key(fingerprint) {
            let painted = self
                .machine_order_drawn
                .get(fingerprint)
                .map_or(&[][..], Vec::as_slice);
            self.machine_order_views.insert(
                fingerprint.clone(),
                MachineOrderView::new(
                    &keys,
                    painted,
                    self.machine_spaces.painted_in.get(fingerprint),
                    &fresh,
                ),
            );
            if let Some(view) = self.machine_order_views.get_mut(fingerprint) {
                view.hold_folders(machine);
            }
            remote::machine_rows_froze(fingerprint, cx);
        }
        let view = self
            .machine_order_views
            .get_mut(fingerprint)
            .expect("the machine's frozen view was just inserted");
        view.admit_opened(machine);
        view.forget_late_folders(machine.session_arrivals());
        let drawn = view.drawn(&keys, &fresh);
        drawn.iter().map(|&at| places[at]).collect()
    }

    /// Tell the remote state which machines' session rows this
    /// workspace's sidebar freeze holds, as [`Self::machine_order_views`]
    /// gives it ([`remote::frozen_machines_replaced`]): a machine's
    /// session lists keep the last sessions that left in its arrival
    /// order while one holds its rows, so a session that leaves its list
    /// and returns before the freeze lifts keeps its first-seen place —
    /// and a machine that left the set, its freeze released, has its
    /// arrival record pruned to its live sessions at once, so one that
    /// comes back later is a new arrival at the end. Called as the
    /// freeze engages and lifts — and as the sidebar draws, a machine
    /// that connected under the pointer getting its frozen view there,
    /// on its first draw ([`remote::machine_rows_froze`]) — so the set
    /// the lists read is the set of machines a freeze really holds.
    ///
    /// The folders of a freeze no paint seeded are held here too, before a
    /// later list can change them ([`MachineOrderView::hold_folders`]).
    fn note_machine_freezes(&mut self, cx: &mut App) {
        for machine in remote::get(cx)
            .into_iter()
            .flat_map(|state| state.machines())
        {
            if let Some(view) = self.machine_order_views.get_mut(&machine.saved.fingerprint) {
                view.hold_folders(machine);
            }
        }
        remote::frozen_machines_replaced(self.machine_order_views.keys().cloned().collect(), cx);
    }

    /// Every other machine's sessions, as the freeze reads them: its
    /// fingerprint, its sessions' freeze keys in the order its lists
    /// first brought them — the arrival record, bounded to the
    /// sessions its lists still show while no freeze holds its rows
    /// ([`Self::note_machine_freezes`]) — and the fresh order they are
    /// drawn in as positions into those keys. A machine with no rows
    /// to hold — one still connecting, or one whose list came in
    /// empty — has no keys: an entry or a drag over the panel makes
    /// it no new view, unless its rows painted before its list emptied,
    /// its first list with rows arriving engaging the
    /// freeze on its first draw instead
    /// ([`Self::machine_session_order`]) — but a view that already
    /// holds survives the empty list, so an entry or a drag that
    /// rebuilds keeps it: the machine's rows froze under the pointer,
    /// and the sessions that come back keep the order they froze in.
    fn fresh_machines(&self, cx: &App) -> Vec<(String, Vec<String>, Vec<usize>)> {
        let order = choice(cx);
        remote::get(cx)
            .map(|state| {
                state
                    .machines()
                    .iter()
                    .filter(|machine| remote_machines::in_machines(&machine.saved))
                    .map(|machine| {
                        let (keys, fresh, _places) = machine_order(machine, order);
                        (machine.saved.fingerprint.clone(), keys, fresh)
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// The folders a paint of a machine's rows showed its sessions in, by
/// their ids ([`Workspace::note_machine_order_drawn`]).
#[derive(Clone, Default)]
pub(super) struct PaintedFolders {
    /// Those its workspaces' and folders' rows list, a search hiding some
    /// or not.
    pub folders: HashMap<String, Option<String>>,
    /// The late ones, drawn below them ([`MachineOrderView::is_late`]).
    pub late: HashMap<String, Option<String>>,
}

/// A machine's frozen session order ([`FrozenOrder`]), seeded on entry
/// from the order the last frame painted
/// ([`Workspace::machine_order_drawn`], noted only as the sidebar
/// renders the machine's rows — a frame that draws none drops it), so
/// it holds what is on screen rather than a fresh order
/// a change since that paint has already moved. A list re-served while
/// the freeze holds appends the sessions that came at the end, in the
/// order the machine's lists first brought them, in place of the fresh
/// order's re-sort, which would otherwise move a row already drawn
/// under the pointer when a later arrival sorts ahead of an earlier
/// one. A session that leaves the list drops from the drawn rows while
/// it is gone and, its id being the session itself rather than a name
/// a new row could reuse, takes its frozen place back when its server
/// lists it again.
///
/// The rows are split among the machine's workspaces and folder groups, so
/// the end of the list is not the end of each: a session that came while
/// the freeze holds has no folder here ([`Self::is_late`]) and draws below
/// all of them until it lifts, moving no row already painted. One the user
/// started or dragged themselves doesn't wait ([`Self::admit`]).
pub(super) struct MachineOrderView {
    order: FrozenOrder<String>,
    /// The folder each frozen session was painted in, by its id: what
    /// keeps it, and its folder's place, there. Without a paint to seed
    /// from, the one it ran in when it froze.
    folders: HashMap<String, Option<String>>,
    /// The folder each late session ran in when its row first drew, a
    /// search hiding it no more: the row, and its folder's name above it,
    /// stay there though it moves.
    late_folders: HashMap<String, Option<String>>,
}

impl MachineOrderView {
    /// A view whose rows freeze as `drawn` — the order the last frame
    /// painted, which a machine drawing for the first time under the
    /// pointer has none of: the fresh order, which is what would draw.
    /// `painted_in`, the folders that frame painted the sessions in, only
    /// counts with it: a session its folders don't have came since, or
    /// already drew late, so it is late.
    fn new(
        keys: &[String],
        drawn: &[String],
        painted_in: Option<&PaintedFolders>,
        fresh: &[usize],
    ) -> Self {
        let painted = painted_in
            .filter(|_| !drawn.is_empty())
            .cloned()
            .unwrap_or_default();
        let mut view = Self {
            order: FrozenOrder::default(),
            folders: painted.folders,
            late_folders: painted.late,
        };
        view.order.pointer(true, false, true, keys, drawn, fresh);
        view
    }

    /// Hold the folder each frozen session of `machine` runs in, when no
    /// paint gave them ([`Self::new`]) and none are held yet.
    fn hold_folders(&mut self, machine: &remote::Machine) {
        if !self.folders.is_empty() {
            return;
        }
        let frozen = self.order.frozen();
        for session in &machine.sessions {
            if frozen.contains(&session.id) {
                self.folders.insert(session.id.clone(), session.cwd.clone());
            }
        }
    }

    /// Hold the folder each late session drew in, by its id, for the ones
    /// `drew` shows for the first time.
    fn hold_late_folders(&mut self, drew: HashMap<String, Option<String>>) {
        for (id, folder) in drew {
            self.late_folders.entry(id).or_insert(folder);
        }
    }

    /// Forget the late sessions' folders its machine's `arrivals` no longer
    /// keep ([`remote::Machine::session_arrivals`]), once they outnumber
    /// them: that record is bounded, and this follows it.
    fn forget_late_folders(&mut self, arrivals: &[String]) {
        if self.late_folders.len() > arrivals.len() {
            let kept: HashSet<&str> = arrivals.iter().map(String::as_str).collect();
            self.late_folders.retain(|id, _| kept.contains(id.as_str()));
        }
    }

    /// The order a paint of its rows, `drawn`, leaves for a later freeze:
    /// the frozen one, those gone since included, then the ones that came.
    fn painted(&self, drawn: Vec<String>) -> Vec<String> {
        let frozen: HashSet<&String> = self.order.frozen().iter().collect();
        let came = drawn.into_iter().filter(|id| !frozen.contains(id));
        self.order.frozen().iter().cloned().chain(came).collect()
    }

    /// Whether the session `id` came while the freeze holds, or since the
    /// paint it holds.
    pub(super) fn is_late(&self, id: &str) -> bool {
        !self.folders.contains_key(id)
    }

    /// The folder the session `id` froze in, or first drew in when it is
    /// late; `None` when it did neither.
    pub(super) fn folder_of(&self, id: &str) -> Option<&Option<String>> {
        self.folders.get(id).or_else(|| self.late_folders.get(id))
    }

    /// The frozen sessions and their folders, in the frozen order, those
    /// gone since included.
    pub(super) fn frozen_folders(&self) -> impl Iterator<Item = (&String, &Option<String>)> {
        self.order
            .frozen()
            .iter()
            .filter_map(|id| self.folders.get_key_value(id))
    }

    /// The user dragged the session `id`, running in `folder`, somewhere:
    /// it lists there at once, late or not.
    pub(super) fn admit(&mut self, id: &str, folder: Option<String>) {
        self.folders.entry(id.to_owned()).or_insert(folder);
    }

    /// The sessions of `machine` the user started from this app list where
    /// they run at once, as one dragged there does ([`Self::admit`]).
    fn admit_opened(&mut self, machine: &remote::Machine) {
        for session in &machine.sessions {
            if !self.folders.contains_key(&session.id) && machine.opened_here(&session.id) {
                self.admit(&session.id, session.cwd.clone());
            }
        }
    }

    /// The order its rows draw in, as positions into `keys`
    /// ([`FrozenOrder::drawn`]).
    fn drawn(&self, keys: &[String], fresh: &[usize]) -> Vec<usize> {
        self.order.drawn(keys, fresh)
    }

    /// The pointer entered or left the sidebar, the workspaces' freeze
    /// engaging the machine's with it — `drawn`, the order the last
    /// frame painted, what the entry seeds the freeze from
    /// ([`FrozenOrder::pointer`]).
    fn pointer(
        &mut self,
        over: bool,
        dragging: bool,
        freezable: bool,
        keys: &[String],
        drawn: &[String],
        fresh: &[usize],
    ) -> bool {
        self.order
            .pointer(over, dragging, freezable, keys, drawn, fresh)
    }

    /// Whether a drag holds its freeze open, as the workspaces' view's.
    fn drag_active(&self) -> bool {
        self.order.drag_active()
    }

    /// The drag over the sidebar ended ([`FrozenOrder::drag_ended`]).
    fn drag_ended(&mut self, over: bool, keys: &[String], fresh: &[usize]) -> bool {
        self.order.drag_ended(over, keys, fresh)
    }

    /// The order setting changed ([`FrozenOrder::changed`]).
    fn changed(&mut self, freezable: bool, keys: &[String], fresh: &[usize]) -> bool {
        // The rows freeze anew, each where it runs now.
        self.folders.clear();
        self.late_folders.clear();
        self.order.changed(freezable, keys, fresh)
    }
}

/// A machine's session rows as the freeze reads them: their keys in the
/// order its lists first brought them ([`Machine::session_arrivals`],
/// recorded as each list arrives — so a list that lands before the next
/// draw never reorders an earlier arrival, the order the freeze's tail
/// appends them in), the fresh order as positions into those keys, and
/// each key's session in the server's order — the positions the drawn
/// order maps back to. Sessions the machine's lists never brought (a
/// machine restored from disk, its arrival record empty) keep the
/// server's order among themselves, after the rest.
fn machine_order(
    machine: &remote::Machine,
    order: WorkspaceOrder,
) -> (Vec<String>, Vec<usize>, Vec<usize>) {
    let arrivals = machine.session_arrivals();
    let mut rank: HashMap<&str, usize> = HashMap::with_capacity(arrivals.len());
    for (at, id) in arrivals.iter().enumerate() {
        rank.insert(id.as_str(), at);
    }
    // Each key's session: the server's order sorted by arrival, stable,
    // so the sessions that never arrived keep their places at the end.
    let mut places: Vec<usize> = (0..machine.sessions.len()).collect();
    places.sort_by_key(|&real| {
        rank.get(machine.sessions[real].id.as_str())
            .copied()
            .unwrap_or(usize::MAX)
    });
    let keys: Vec<String> = places
        .iter()
        .map(|&real| machine.sessions[real].id.clone())
        .collect();
    let mut at_key = vec![0; places.len()];
    for (key, &real) in places.iter().enumerate() {
        at_key[real] = key;
    }
    let fresh = machine_fresh_order(machine, order)
        .into_iter()
        .map(|real| at_key[real])
        .collect();
    (keys, fresh, places)
}

/// The order a machine's sessions are freshly drawn in, as positions
/// into its session list (the server's order), as the setting gives it
/// over their `since` stamps. Manual keeps the server's order without
/// walking them: they cannot change it, and a machine's list can be
/// long — drawn every frame the sidebar is.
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

#[cfg(test)]
mod tests {
    use super::{MachineOrderView, PaintedFolders};
    use std::collections::HashMap;

    /// Entering between a list and its repaint: a painted session gone
    /// from the list keeps its folder and its place for when it comes
    /// back, and one the paint didn't have is late.
    #[test]
    fn a_freeze_takes_its_folders_from_the_paint() {
        let ids = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        let painted_in = PaintedFolders {
            folders: HashMap::from([
                ("a".to_string(), Some("/a".to_string())),
                ("b".to_string(), Some("/b".to_string())),
            ]),
            late: HashMap::new(),
        };
        let view = MachineOrderView::new(
            &ids(&["b", "c"]),
            &ids(&["a", "b"]),
            Some(&painted_in),
            &[1, 0],
        );
        assert_eq!(view.folder_of("a"), Some(&Some("/a".to_string())));
        assert!(!view.is_late("a") && !view.is_late("b"));
        assert!(view.is_late("c"));
        assert_eq!(view.drawn(&ids(&["b", "c", "a"]), &[1, 0, 2]), [2, 0, 1]);
    }

    /// The folders of late sessions long gone go with their arrivals; one
    /// still in the record keeps the folder it first drew in.
    #[test]
    fn late_folders_stay_bounded_by_the_arrivals() {
        let drew =
            |id: &str, folder: &str| HashMap::from([(id.to_string(), Some(folder.to_string()))]);
        let mut view = MachineOrderView::new(&[], &[], None, &[]);
        view.hold_late_folders(drew("gone", "/a"));
        view.hold_late_folders(drew("kept", "/b"));
        view.hold_late_folders(drew("kept", "/c"));
        view.forget_late_folders(&["kept".to_string()]);
        assert_eq!(view.folder_of("gone"), None);
        assert_eq!(view.folder_of("kept"), Some(&Some("/b".to_string())));
    }
}
