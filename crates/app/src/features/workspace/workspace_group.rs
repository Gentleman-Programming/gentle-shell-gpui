//! The Group by setting ([`WorkspaceGroupBy`], `workspaceGroupBy` in the
//! app's `settings.json`): None, today's list, or Status, up to three
//! sections — Needs you, Working, Idle — holding this computer's
//! workspaces. Inside a section the rows follow the workspace order
//! ([`gentle_core::workspaces::WorkspaceOrder`], #848): under Last activity the same activity
//! stamp orders them newest first, otherwise the drawn order holds. A
//! section header folds its section; the folded sections are saved in the
//! app's `settings.json` too (`workspaceGroupFolded`). While the pointer is
//! over the sidebar the sections freeze ([`GroupedView`]), as the drawn
//! order does.

use gentle_core::workspace_groups::{self, GroupStatus, WorkspaceGroupBy};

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
    /// The sections the sidebar draws while grouped, fresh (before the
    /// sidebar's freeze): this computer's workspaces in their drawn
    /// order, with the status the sidebar reads, in the workspace
    /// order.
    pub(super) fn fresh_group_sections(&self, cx: &App) -> Vec<workspace_groups::GroupedSection> {
        let stamps = self.workspace_stamps();
        let spaces: Vec<(GroupStatus, u64)> = self
            .fresh_workspace_order(cx)
            .into_iter()
            .map(|index| {
                let space = &self.spaces[index];
                (
                    self.space_group_status(space, cx),
                    stamps[index].activity_key(),
                )
            })
            .collect();
        workspace_groups::status_sections(&spaces, &[], super::workspace_order::choice(cx))
    }

    /// The sections to draw: the fresh ones, frozen while the pointer is
    /// over the sidebar, so a row never jumps out from under a click
    /// when an agent's state changes elsewhere.
    pub(super) fn drawn_group_sections(&self, cx: &App) -> Vec<workspace_groups::GroupedSection> {
        self.grouped_view
            .drawn(&self.fresh_group_sections(cx))
            .to_vec()
    }

    /// What section `space` belongs to: an agent waiting for an answer
    /// or approval, or failed, needs you; one working works; the rest is
    /// idle.
    pub(super) fn space_group_status(&self, space: &Space, cx: &App) -> GroupStatus {
        let activity = self.space_activity(space);
        GroupStatus::of_workspace(
            activity.working as u64,
            activity.needs_you as u64,
            self.space_failed(space, cx),
        )
    }

    /// Whether the server lists one of `space`'s agents as stopped,
    /// failing.
    fn space_failed(&self, space: &Space, cx: &App) -> bool {
        let failed = self.failed_here(cx);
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
