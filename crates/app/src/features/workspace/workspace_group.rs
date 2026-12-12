//! The Group by setting ([`WorkspaceGroupBy`], `workspaceGroupBy` in the
//! app's `settings.json`): None, today's list, or Status, up to three
//! sections — Needs you, Working, Idle — holding this computer's
//! workspaces. Inside a section the rows follow the workspace order
//! ([`gentle_core::workspaces::WorkspaceOrder`], #848): under Last activity the same activity
//! stamp orders them newest first, otherwise the drawn order holds. A
//! section header folds its section; the folded sections are saved in the
//! app's `settings.json` too (`workspaceGroupFolded`). While the pointer is
//! over the sidebar the sections freeze by identity
//! ([`gentle_core::workspace_groups::FrozenSections`], over
//! `gentle_core::workspaces::FrozenOrder`): each section keeps the
//! workspaces it froze with, by name, as the drawn order does.

use gentle_core::workspace_groups::{
    self, FrozenSpace, GroupStatus, GroupedItem, WorkspaceGroupBy,
};

use super::*;
use crate::shared::themes;

/// The group-by choice in force.
pub(super) struct Choice(pub(super) WorkspaceGroupBy);

impl Global for Choice {}

/// The sections the user folded.
pub(super) struct Folded(pub(super) Vec<workspace_groups::GroupStatus>);

impl Global for Folded {}

/// Read the saved group-by choice and the saved folded sections.
pub fn init(cx: &mut App) {
    let key = |name: &str| themes::store_path().and_then(|path| themes::read_key(&path, name));
    let group = key(WorkspaceGroupBy::SETTINGS_KEY)
        .map(|value| WorkspaceGroupBy::from_json(&value))
        .unwrap_or_default();
    cx.set_global(Choice(group));
    let folded = key(workspace_groups::FOLDED_KEY)
        .map(|value| workspace_groups::folded_from_json(&value))
        .unwrap_or_default();
    cx.set_global(Folded(folded));
}

pub fn choice(cx: &App) -> WorkspaceGroupBy {
    cx.try_global::<Choice>()
        .map_or_else(WorkspaceGroupBy::default, |choice| choice.0)
}

/// Choose and save, written at once like the other choices.
pub fn set_choice(group: WorkspaceGroupBy, cx: &mut App) {
    cx.set_global(Choice(group));
    let Some(path) = themes::store_path() else {
        return;
    };
    if let Err(err) = themes::write_key(&path, WorkspaceGroupBy::SETTINGS_KEY, group.to_json()) {
        eprintln!("gentle-shell-gpui: could not save the group-by choice: {err}");
    }
}

/// The sections the user folded.
pub fn folded(cx: &App) -> Vec<workspace_groups::GroupStatus> {
    cx.try_global::<Folded>()
        .map_or_else(Vec::new, |folded| folded.0.clone())
}

/// Fold or unfold `status`, saved at once.
pub fn toggle_folded(status: workspace_groups::GroupStatus, cx: &mut App) {
    let mut list = folded(cx);
    if list.contains(&status) {
        list.retain(|other| *other != status);
    } else {
        list.push(status);
    }
    cx.set_global(Folded(list.clone()));
    let Some(path) = themes::store_path() else {
        return;
    };
    if let Err(err) = themes::write_key(
        &path,
        workspace_groups::FOLDED_KEY,
        workspace_groups::folded_to_json(&list),
    ) {
        eprintln!("gentle-shell-gpui: could not save the folded sections: {err}");
    }
}

impl Workspace {
    /// This computer's workspaces as the grouped freeze reads them: each
    /// with its name — the identity a frozen section keeps — and the
    /// section its agents put it in now, in the saved list's order. The
    /// failing sessions are looked up once for the whole set.
    pub(super) fn group_keys(&self, cx: &App) -> Vec<FrozenSpace> {
        let failed = self.failed_here(cx);
        self.spaces
            .iter()
            .map(|space| FrozenSpace {
                status: self.space_group_status(space, &failed, cx),
                name: space.name.clone(),
            })
            .collect()
    }

    /// The sections the setting and the statuses give right now, before
    /// the sidebar's freeze: this computer's workspaces in their drawn
    /// order, each carrying its index in the saved list — the position a
    /// row resolves by at render. `keys` are the same workspaces as the
    /// freeze reads them, their statuses looked up once for the set.
    pub(super) fn fresh_group_sections(
        &self,
        keys: &[FrozenSpace],
        cx: &App,
    ) -> Vec<workspace_groups::GroupedSection> {
        let stamps = self.workspace_stamps();
        let spaces: Vec<(usize, GroupStatus, u64)> = self
            .fresh_workspace_order(cx)
            .into_iter()
            .map(|index| (index, keys[index].status, stamps[index].activity_key()))
            .collect();
        workspace_groups::status_sections(&spaces, &[], super::workspace_order::choice(cx))
    }

    /// The order the keyboard walks workspaces in: the drawn workspace
    /// order — or, while grouped, the drawn sections' own, skipping the
    /// folded ones (a folded section's rows are not on screen to walk);
    /// a search opens every section, so none is skipped then. With
    /// Group by: None this is exactly the drawn order, as before.
    pub(super) fn keyboard_workspace_order(&self, cx: &App) -> Vec<usize> {
        if choice(cx) != WorkspaceGroupBy::Status {
            return self.drawn_workspace_order(cx);
        }
        let folded = folded(cx);
        let searching = self.searching(cx);
        self.drawn_group_sections(cx)
            .iter()
            .filter(|section| searching || !folded.contains(&section.status))
            .flat_map(|section| section.items.iter().copied())
            .filter_map(|item| match item {
                GroupedItem::Space(index) => Some(index),
                GroupedItem::Session { .. } => None,
            })
            .collect()
    }

    /// The sections to draw: the fresh ones, frozen by identity while
    /// the pointer is over the sidebar — each section keeps the
    /// workspaces it froze with, by name, so a row never jumps out from
    /// under a click when an agent's state changes elsewhere.
    pub(super) fn drawn_group_sections(&self, cx: &App) -> Vec<workspace_groups::GroupedSection> {
        let keys = self.group_keys(cx);
        self.grouped_view
            .drawn(&keys, &self.fresh_group_sections(&keys, cx))
    }

    /// What section `space` belongs to: an agent waiting for an answer
    /// or approval, or failed, needs you; one working works; the rest is
    /// idle. `failed` is this machine's failing sessions, looked up once
    /// per section set.
    pub(super) fn space_group_status(
        &self,
        space: &Space,
        failed: &[String],
        cx: &App,
    ) -> GroupStatus {
        let activity = self.space_activity(space);
        GroupStatus::of_workspace(
            activity.working as u64,
            activity.needs_you as u64,
            self.space_failed(space, failed, cx),
        )
    }

    /// Whether the server lists one of `space`'s agents as stopped,
    /// failing.
    fn space_failed(&self, space: &Space, failed: &[String], cx: &App) -> bool {
        if failed.is_empty() {
            return false;
        }
        space.tabs.iter().flat_map(Tab::leaves).any(|pane| {
            self.panes
                .get(&pane)
                .and_then(|pane| pane.session.as_ref())
                .and_then(|session| session.read(cx).served())
                .is_some_and(|served| failed.iter().any(|id| id == served))
        })
    }
}
