//! The Group by setting ([`WorkspaceGroupBy`], `workspaceGroupBy` in the
//! app's `settings.json`): None, today's list, or Status, up to three
//! sections across every machine — Needs you, Working, Idle — mixing
//! this computer's workspaces and the other machines' sessions, each
//! remote row tagged with where it runs. Inside a section the rows follow
//! the workspace order: under Last activity the same activity stamp
//! merges them newest first, otherwise this computer's workspaces come
//! first, then each machine's sessions in its order. A section header
//! folds its section; the folded sections are saved in the app's
//! `settings.json` too (`workspaceGroupFolded`). While the pointer is
//! over the sidebar the sections freeze ([`GroupedView`]), as the drawn
//! order does.

use gentle_core::remote_machines;
use gentle_core::workspace_groups::{self, GroupStatus, WorkspaceGroupBy};

use super::*;
use crate::features::remote;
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

/// One of another machine's sessions, as a grouped section lists it.
pub(super) struct GroupedSession {
    pub at: remote::SessionRef,
    pub status: Option<remote_machines::SessionStatus>,
    /// When it began working (0: it isn't), for the merged order.
    pub since: u64,
}

/// One other machine, as the grouped sections read it: its saved machine
/// (the row tag's icon and name) and its sessions in its server's order
/// (the merged order sorts them by their stamps).
pub(super) struct GroupedMachine {
    pub saved: remote::SavedMachine,
    pub sessions: Vec<GroupedSession>,
}

impl Workspace {
    /// The sections the sidebar draws while grouped, fresh (before the
    /// sidebar's freeze): every workspace in its drawn order and the other
    /// machines' sessions in theirs, with the status the sidebar reads,
    /// merged by the workspace order.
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
        let machines: Vec<Vec<(GroupStatus, u64)>> = self
            .grouped_machines(cx)
            .into_iter()
            .map(|machine| {
                machine
                    .sessions
                    .iter()
                    .map(|session| {
                        (
                            GroupStatus::of_session(
                                session.status.as_ref().map(|status| status.tone),
                            ),
                            session.since,
                        )
                    })
                    .collect()
            })
            .collect();
        let machine_rows: Vec<&[(GroupStatus, u64)]> =
            machines.iter().map(|rows| rows.as_slice()).collect();
        workspace_groups::status_sections(
            &spaces,
            &machine_rows,
            super::workspace_order::choice(cx),
        )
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

    /// The other machines the sections mix in, each with its sessions in
    /// its server's order (the merged order sorts them by their stamps)
    /// and their statuses. The sessions' positions are what the drawn
    /// sections keep, stable whatever the order setting is.
    pub(super) fn grouped_machines(&self, cx: &App) -> Vec<GroupedMachine> {
        let Some(state) = remote::get(cx) else {
            return Vec::new();
        };
        state
            .machines()
            .iter()
            .filter(|machine| remote_machines::in_machines(&machine.saved))
            .map(|machine| {
                let sessions = machine
                    .sessions
                    .iter()
                    .map(|info| GroupedSession {
                        at: remote::SessionRef {
                            machine: machine.saved.fingerprint.clone(),
                            machine_name: machine.saved.name.clone(),
                            session: info.id.clone(),
                            title: info.title.clone(),
                        },
                        status: machine.status(info),
                        since: info.since.unwrap_or(0),
                    })
                    .collect();
                GroupedMachine {
                    saved: machine.saved.clone(),
                    sessions,
                }
            })
            .collect()
    }
}
