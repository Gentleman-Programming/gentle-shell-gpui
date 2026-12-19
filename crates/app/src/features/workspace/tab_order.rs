//! The order of the tabs inside each workspace ([`TabOrder`], `tabOrder` in
//! the app's `settings.json`): pinned tabs first, then the rest by their last
//! activity (a message sent, a reply finished) or by when they were opened,
//! newest first. Only what is drawn follows it: the saved tab list, the
//! active index and drag targets keep the tabs' own positions.

use std::collections::HashSet;

use gentle_core::workspaces::{TabOrder, TabStamps, next_stamp, tab_display_order};

use super::*;
use crate::shared::themes;

/// The order in force.
pub(super) struct Choice(pub(super) TabOrder);

impl Global for Choice {}

/// Read the saved order.
pub fn init(cx: &mut App) {
    let saved = themes::store_path()
        .and_then(|path| themes::read_key(&path, TabOrder::SETTINGS_KEY))
        .map(|value| TabOrder::from_json(&value))
        .unwrap_or_default();
    cx.set_global(Choice(saved));
}

pub fn choice(cx: &App) -> TabOrder {
    cx.try_global::<Choice>()
        .map_or_else(TabOrder::default, |choice| choice.0)
}

/// Choose and save, written at once like the other choices.
pub fn set_choice(choice: TabOrder, cx: &mut App) {
    cx.set_global(Choice(choice));
    let Some(path) = themes::store_path() else {
        return;
    };
    if let Err(err) = themes::write_key(&path, TabOrder::SETTINGS_KEY, choice.to_json()) {
        eprintln!("gentle-shell-gpui: could not save the tab order: {err}");
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

impl Workspace {
    /// Tab `id`'s stamps; unset for a tab saved before they existed.
    pub(super) fn tab_stamps(&self, id: usize) -> TabStamps {
        self.tab_stamps.get(&id).copied().unwrap_or_default()
    }

    /// Restored tab `id` keeps the stamps it was saved with.
    pub(super) fn restore_tab_stamps(&mut self, id: usize, stamps: TabStamps) {
        self.last_stamp = self.last_stamp.max(stamps.opened).max(stamps.active);
        self.tab_stamps.insert(id, stamps);
    }

    fn next_stamp(&mut self) -> u64 {
        self.last_stamp = next_stamp(self.last_stamp, now_ms());
        self.last_stamp
    }

    /// Every tab without stamps was just opened: stamp it now, in list
    /// order; closed tabs are forgotten, with the folder of another machine
    /// picked for them. Runs before drawing, so a tab is stamped wherever it
    /// was created.
    pub(super) fn sync_tab_stamps(&mut self) {
        let ids: HashSet<usize> = self
            .spaces
            .iter()
            .flat_map(|space| space.tabs.iter().map(|tab| tab.id))
            .collect();
        self.tab_stamps.retain(|id, _| ids.contains(id));
        self.tab_remote_roots.retain(|id, _| ids.contains(id));
        let new: Vec<usize> = self
            .spaces
            .iter()
            .flat_map(|space| space.tabs.iter().map(|tab| tab.id))
            .filter(|id| !self.tab_stamps.contains_key(id))
            .collect();
        for id in new {
            let opened = self.next_stamp();
            self.tab_stamps.insert(id, TabStamps { opened, active: 0 });
        }
    }

    /// Pane `pane` sent a message or finished a reply: its tab, in whatever
    /// workspace, moves to the front of the unpinned tabs. Nothing else
    /// changes: the shown workspace and tab, focus and folds stay.
    pub(super) fn record_tab_activity(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        let Some(id) = self
            .spaces
            .iter()
            .flat_map(|space| space.tabs.iter())
            .find(|tab| tab.state.contains(&pane))
            .map(|tab| tab.id)
        else {
            return;
        };
        self.touch_tab(id, cx);
    }

    /// Tab `id` just had activity.
    pub(super) fn touch_tab(&mut self, id: usize, cx: &mut Context<Self>) {
        if let Some(space) = self
            .spaces
            .iter()
            .position(|space| space.tabs.iter().any(|tab| tab.id == id))
        {
            self.anchor_tab_rows(space, id, cx);
        }
        // A tab's activity changes the order a sorted setting draws, in
        // whatever workspace it happened: it ends a keyboard cycle's
        // run, so the next step walks the order drawn then.
        self.workspace_cycle = None;
        let active = self.next_stamp();
        self.tab_stamps.entry(id).or_default().active = active;
        self.schedule_save(cx);
        cx.notify();
    }

    /// Show the `n`th tab of the shown workspace as drawn (0: the first).
    pub(super) fn activate_drawn(&mut self, n: usize, window: &mut Window, cx: &mut Context<Self>) {
        // Past the end: the last drawn tab, as the shortcuts always did.
        let order = self.tab_display_order(self.current, cx);
        self.reveal_shown_tab();
        match order.get(n).or(order.last()) {
            Some(&index) => self.activate(index, window, cx),
            None => self.activate(n, window, cx),
        }
    }

    /// Show the next or previous tab of the shown workspace as drawn,
    /// wrapping around.
    pub(super) fn step_drawn(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let order = self.tab_display_order(self.current, cx);
        let Some(active) = self.space().map(|space| space.active) else {
            return;
        };
        let Some(at) = order.iter().position(|&i| i == active) else {
            return;
        };
        let len = order.len();
        let next = if forward {
            (at + 1) % len
        } else {
            (at + len - 1) % len
        };
        self.reveal_shown_tab();
        self.activate(order[next], window, cx);
    }

    /// The ids of the shown workspace's tabs as drawn: what a Shift-click
    /// range on the horizontal strip spans.
    pub(super) fn drawn_tab_ids(&self, cx: &App) -> Vec<usize> {
        let Some(space) = self.space() else {
            return Vec::new();
        };
        self.tab_display_order(self.current, cx)
            .into_iter()
            .filter_map(|i| space.tabs.get(i).map(|tab| tab.id))
            .collect()
    }

    /// Workspace `space`'s tab positions in the order they are drawn.
    pub(super) fn tab_display_order(&self, space: usize, cx: &App) -> Vec<usize> {
        let Some(space) = self.spaces.get(space) else {
            return Vec::new();
        };
        let tabs: Vec<(bool, TabStamps)> = space
            .tabs
            .iter()
            .map(|tab| (tab.pinned, self.tab_stamps(tab.id)))
            .collect();
        tab_display_order(&tabs, choice(cx))
    }
}
