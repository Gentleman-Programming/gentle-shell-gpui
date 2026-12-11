//! Pure rules for the sidebar's Group by setting: the setting itself
//! (`workspaceGroupBy` in the app's `settings.json`), the status a
//! workspace or another machine's session carries, the up to three
//! sections the sidebar draws while grouped (Needs you, Working, Idle)
//! and the order inside them, which sections the user folded
//! (`workspaceGroupFolded`) and the freeze that keeps the rows from
//! moving while the pointer is over the sidebar.

use serde_json::Value;

use crate::remote_machines::Tone;
use crate::workspaces::WorkspaceOrder;

/// How the sidebar groups its rows. The user's choice in Configuration,
/// saved in the app's `settings.json` ([`Self::SETTINGS_KEY`]). None
/// keeps today's list: the workspaces, then each machine.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WorkspaceGroupBy {
    /// Today's list: the workspaces, then each machine's.
    #[default]
    None,
    /// Up to three sections across every machine, by what the agents do.
    Status,
}

impl WorkspaceGroupBy {
    /// Key of the app's `settings.json`.
    pub const SETTINGS_KEY: &'static str = "workspaceGroupBy";
    pub const ALL: [Self; 2] = [Self::None, Self::Status];

    /// What the settings file calls it.
    pub fn id(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Status => "status",
        }
    }

    /// The saved value; anything unreadable is the default.
    pub fn from_json(value: &Value) -> Self {
        value
            .as_str()
            .and_then(|id| Self::ALL.into_iter().find(|group| group.id() == id))
            .unwrap_or_default()
    }

    pub fn to_json(self) -> Value {
        Value::from(self.id())
    }

    /// Whether a workspace row can be dragged to reorder the list: only
    /// the plain list has one order to drag in — while grouped, the
    /// sections follow the agents' status, so a drop has no meaning.
    pub fn workspaces_draggable(self) -> bool {
        matches!(self, Self::None)
    }
}

/// Which section a row belongs to while grouped. The sidebar draws the
/// sections in [`Self::ALL`]'s order and hides the empty ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupStatus {
    /// An agent waits for an answer or approval, or failed.
    NeedsYou,
    /// An agent is running.
    Working,
    /// Everything else.
    Idle,
}

impl GroupStatus {
    /// The sections in the order the sidebar draws them.
    pub const ALL: [Self; 3] = [Self::NeedsYou, Self::Working, Self::Idle];

    /// What the settings file calls a folded section.
    pub fn id(self) -> &'static str {
        match self {
            Self::NeedsYou => "needs_you",
            Self::Working => "working",
            Self::Idle => "idle",
        }
    }

    /// A workspace's section from what its agents do: `working` and
    /// `needs_you` are its activity counts, `failed` when its server
    /// lists one of its agents as stopped, failing. A workspace with
    /// agents in both states goes under Needs you.
    pub fn of_workspace(working: u64, needs_you: u64, failed: bool) -> Self {
        if needs_you > 0 || failed {
            Self::NeedsYou
        } else if working > 0 {
            Self::Working
        } else {
            Self::Idle
        }
    }

    /// Another machine's session's section from its status tone: waiting
    /// or failed needs you, working works, quiet or asleep (hibernated,
    /// or a host that says nothing) is idle — an asleep session that
    /// waits for you once awake says so in its tone.
    pub fn of_session(tone: Option<Tone>) -> Self {
        match tone {
            Some(Tone::Waiting | Tone::Error) => Self::NeedsYou,
            Some(Tone::Working) => Self::Working,
            Some(Tone::Quiet | Tone::Asleep) | None => Self::Idle,
        }
    }
}

/// Key of the app's `settings.json` for the sections the user folded.
pub const FOLDED_KEY: &str = "workspaceGroupFolded";

/// The sections saved as folded; anything unreadable leaves every
/// section open.
pub fn folded_from_json(value: &Value) -> Vec<GroupStatus> {
    value
        .as_array()
        .map(|ids| {
            ids.iter()
                .filter_map(|id| {
                    id.as_str().and_then(|id| {
                        GroupStatus::ALL
                            .into_iter()
                            .find(|status| status.id() == id)
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The folded sections as the settings file keeps them.
pub fn folded_to_json(folded: &[GroupStatus]) -> Value {
    Value::Array(
        folded
            .iter()
            .map(|status| Value::from(status.id()))
            .collect(),
    )
}

/// One row placed in a section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupedItem {
    /// A workspace of this computer, by its position in the drawn
    /// workspace order.
    Space(usize),
    /// Another machine's session, by the machine's position among the
    /// grouped machines and the session's position in that machine's
    /// drawn session order.
    Session { machine: usize, session: usize },
}

/// One section the sidebar draws: its status and its rows in merged
/// order. Its count is `items.len()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupedSection {
    pub status: GroupStatus,
    pub items: Vec<GroupedItem>,
}

/// The sections the sidebar draws while grouped: `spaces` (this
/// computer's workspaces in their drawn order, each with its status and
/// the stamp the merged order reads) and `machines` (each other
/// machine's sessions in their drawn order, with theirs). Empty
/// sections are left out; the rest follow Needs you, Working, Idle.
/// Inside a section, under Last activity the same activity stamp merges
/// every machine's rows newest first (a workspace's newest tab activity,
/// falling back to when it was last opened; a session's `since`; rows
/// without a stamp after them, ties this computer's first); otherwise
/// this computer's workspaces come first in drawn order, then each
/// machine's sessions in its drawn order.
pub fn status_sections(
    spaces: &[(GroupStatus, u64)],
    machines: &[&[(GroupStatus, u64)]],
    order: WorkspaceOrder,
) -> Vec<GroupedSection> {
    // Every row once, with what the merge sorts by: whether it is another
    // machine's, which machine and position in it, its stamp, its status.
    let mut rows: Vec<(bool, usize, usize, u64, GroupStatus)> = Vec::new();
    for (at, (status, stamp)) in spaces.iter().enumerate() {
        rows.push((false, 0, at, *stamp, *status));
    }
    for (machine, sessions) in machines.iter().enumerate() {
        for (at, (status, stamp)) in sessions.iter().enumerate() {
            rows.push((true, machine, at, *stamp, *status));
        }
    }
    rows.sort_by(|a, b| {
        let unstamped = |row: &(bool, usize, usize, u64, GroupStatus)| row.3 == 0;
        match order {
            // The same activity stamp merges every machine's rows,
            // newest first; rows without one after them; a tie keeps this
            // computer's row ahead of the other machines'.
            WorkspaceOrder::Activity => unstamped(a)
                .cmp(&unstamped(b))
                .then_with(|| b.3.cmp(&a.3))
                .then_with(|| a.0.cmp(&b.0))
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.2.cmp(&b.2)),
            // Manual and Recently opened keep the drawn orders: this
            // computer's workspaces first, then each machine's sessions.
            WorkspaceOrder::Manual | WorkspaceOrder::Opened => {
                a.0.cmp(&b.0)
                    .then_with(|| a.1.cmp(&b.1))
                    .then_with(|| a.2.cmp(&b.2))
            }
        }
    });
    let mut sections: Vec<GroupedSection> = GroupStatus::ALL
        .iter()
        .map(|&status| GroupedSection {
            status,
            items: Vec::new(),
        })
        .collect();
    for (remote, machine, at, _, status) in rows {
        let item = if remote {
            GroupedItem::Session {
                machine,
                session: at,
            }
        } else {
            GroupedItem::Space(at)
        };
        sections
            .iter_mut()
            .find(|section| section.status == status)
            .expect("a section for every status")
            .items
            .push(item);
    }
    sections.retain(|section| !section.items.is_empty());
    sections
}

/// The sections the sidebar draws, frozen while the pointer is over it,
/// as [`crate::workspaces::WorkspaceOrderView`] freezes the drawn order:
/// an agent's state changing in the background never moves a row out
/// from under a click. The fresh sections apply when the pointer leaves,
/// and at once when a setting changes. A frozen set that no longer
/// covers the same number of rows (a workspace or session came or went)
/// never applies.
#[derive(Clone, Debug, Default)]
pub struct GroupedView {
    pointer_over: bool,
    frozen: Option<Vec<GroupedSection>>,
}

impl GroupedView {
    /// The sections to draw now, from the fresh ones: the frozen set
    /// while the pointer is over the sidebar, else the fresh ones.
    pub fn drawn<'a>(&'a self, fresh: &'a [GroupedSection]) -> &'a [GroupedSection] {
        match &self.frozen {
            Some(frozen) if self.pointer_over && rows(frozen) == rows(fresh) => frozen,
            _ => fresh,
        }
    }

    /// The pointer entered or left the sidebar: entering freezes the
    /// sections as they are drawn, leaving applies the fresh ones again.
    /// Whether what is drawn changed.
    pub fn pointer(&mut self, over: bool, fresh: &[GroupedSection]) -> bool {
        let before = self.drawn(fresh).to_vec();
        self.pointer_over = over;
        self.frozen = over.then(|| fresh.to_vec());
        before != self.drawn(fresh)
    }

    /// The group-by or order setting changed: the fresh sections apply at
    /// once, even under the pointer, and stay frozen there. Whether what
    /// is drawn changed.
    pub fn changed(&mut self, fresh: &[GroupedSection]) -> bool {
        let before = self.drawn(fresh).to_vec();
        if self.pointer_over {
            self.frozen = Some(fresh.to_vec());
        }
        before != self.drawn(fresh)
    }
}

/// How many rows a set of sections covers, to tell a frozen set that no
/// longer fits (a workspace or session came or went) from a change it
/// must survive (an agent's state moving a row between sections).
fn rows(sections: &[GroupedSection]) -> usize {
    sections.iter().map(|section| section.items.len()).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_group_by_round_trips_and_unknown_values_are_none() {
        for group in WorkspaceGroupBy::ALL {
            assert_eq!(WorkspaceGroupBy::from_json(&group.to_json()), group);
        }
        for unknown in [json!("None"), json!("machines"), json!(true), json!(null)] {
            assert_eq!(
                WorkspaceGroupBy::from_json(&unknown),
                WorkspaceGroupBy::None
            );
        }
        assert_eq!(WorkspaceGroupBy::SETTINGS_KEY, "workspaceGroupBy");
    }

    /// A workspace with agents in both states goes under Needs you; a
    /// failed agent needs you too. Remote tones: waiting or error needs
    /// you, working works, quiet or nothing is idle.
    #[test]
    fn statuses_come_from_activity_and_tones() {
        use GroupStatus::*;
        assert_eq!(
            GroupStatus::of_workspace(2, 1, false),
            NeedsYou,
            "both states"
        );
        assert_eq!(GroupStatus::of_workspace(2, 0, true), NeedsYou, "failed");
        assert_eq!(GroupStatus::of_workspace(0, 1, false), NeedsYou);
        assert_eq!(GroupStatus::of_workspace(2, 0, false), Working);
        assert_eq!(GroupStatus::of_workspace(0, 0, false), Idle);
        assert_eq!(GroupStatus::of_session(Some(Tone::Waiting)), NeedsYou);
        assert_eq!(GroupStatus::of_session(Some(Tone::Error)), NeedsYou);
        assert_eq!(GroupStatus::of_session(Some(Tone::Working)), Working);
        assert_eq!(GroupStatus::of_session(Some(Tone::Quiet)), Idle);
        assert_eq!(
            GroupStatus::of_session(Some(Tone::Asleep)),
            Idle,
            "hibernated"
        );
        assert_eq!(GroupStatus::of_session(None), Idle);
    }

    /// The sections follow Needs you, Working, Idle, each with its
    /// count, and the empty ones are left out.
    #[test]
    fn sections_follow_their_order_and_hide_the_empty_ones() {
        use GroupStatus::*;
        // One idle workspace; one machine with a working and an idle
        // session: Needs you stays hidden.
        let spaces = [(Idle, 0)];
        let machine = [(Working, 900), (Idle, 0)];
        let machines = [&machine[..]];
        let sections = status_sections(&spaces, &machines, WorkspaceOrder::Manual);
        assert_eq!(
            sections
                .iter()
                .map(|section| section.status)
                .collect::<Vec<_>>(),
            [Working, Idle]
        );
        assert_eq!(sections[0].items.len(), 1);
        assert_eq!(sections[1].items.len(), 2);
        // Nothing anywhere: nothing is drawn.
        assert!(status_sections(&[], &[], WorkspaceOrder::Manual).is_empty());
    }

    /// Under Last activity the same activity stamp merges every
    /// machine's rows newest first; rows without a stamp come after the
    /// stamped ones; a tie keeps this computer's row ahead of the other
    /// machines'.
    #[test]
    fn activity_merges_by_the_same_stamp_and_local_ties_first() {
        use GroupStatus::*;
        // Two workspaces that need you (stamps 100 and 700) and two
        // machines' sessions that do (since 900 and 700).
        let spaces = [(NeedsYou, 100), (NeedsYou, 700)];
        let first = [(NeedsYou, 900)];
        let second = [(NeedsYou, 700), (NeedsYou, 0)];
        let machines = [&first[..], &second[..]];
        let sections = status_sections(&spaces, &machines, WorkspaceOrder::Activity);
        assert_eq!(sections.len(), 1, "only Needs you has rows");
        assert_eq!(
            sections[0].items,
            vec![
                GroupedItem::Session {
                    machine: 0,
                    session: 0
                },
                GroupedItem::Space(1),
                GroupedItem::Session {
                    machine: 1,
                    session: 0
                },
                GroupedItem::Space(0),
                GroupedItem::Session {
                    machine: 1,
                    session: 1
                },
            ]
        );
    }

    /// Manual and Recently opened keep the drawn orders: this computer's
    /// workspaces first, then each machine's sessions.
    #[test]
    fn manual_and_opened_keep_locals_first_then_each_machine() {
        use GroupStatus::*;
        let spaces = [(Working, 5), (Idle, 0)];
        let first = [(Working, 0), (Idle, 900)];
        let second = [(Idle, 0)];
        let machines = [&first[..], &second[..]];
        for order in [WorkspaceOrder::Manual, WorkspaceOrder::Opened] {
            let sections = status_sections(&spaces, &machines, order);
            let working = sections.iter().find(|s| s.status == Working).unwrap();
            assert_eq!(
                working.items,
                vec![
                    GroupedItem::Space(0),
                    GroupedItem::Session {
                        machine: 0,
                        session: 0
                    },
                ]
            );
            let idle = sections.iter().find(|s| s.status == Idle).unwrap();
            assert_eq!(
                idle.items,
                vec![
                    GroupedItem::Space(1),
                    GroupedItem::Session {
                        machine: 0,
                        session: 1
                    },
                    GroupedItem::Session {
                        machine: 1,
                        session: 0
                    },
                ]
            );
        }
    }

    /// Only the plain list drags workspaces: while grouped, the sections
    /// are defined by status, so a workspace drag has no target.
    #[test]
    fn only_the_ungrouped_list_drags_workspaces() {
        assert!(WorkspaceGroupBy::None.workspaces_draggable());
        assert!(!WorkspaceGroupBy::Status.workspaces_draggable());
    }

    #[test]
    fn the_folded_sections_round_trip_and_unknown_values_unfold() {
        let folded = vec![GroupStatus::NeedsYou, GroupStatus::Idle];
        assert_eq!(folded_from_json(&folded_to_json(&folded)), folded);
        // Unknown ids are skipped; anything that isn't an array of them
        // leaves every section open.
        assert_eq!(
            folded_from_json(&json!(["needs_you", "nope", "idle"])),
            vec![GroupStatus::NeedsYou, GroupStatus::Idle]
        );
        assert_eq!(
            folded_from_json(&json!("needs_you")),
            Vec::<GroupStatus>::new()
        );
        assert_eq!(folded_from_json(&json!(null)), Vec::<GroupStatus>::new());
        assert_eq!(FOLDED_KEY, "workspaceGroupFolded");
    }

    /// The sections freeze while the pointer is over the sidebar, so a
    /// row never jumps out from under a click.
    #[test]
    fn the_drawn_sections_freeze_while_the_pointer_is_over_the_list() {
        let mut view = GroupedView::default();
        let fresh = vec![GroupedSection {
            status: GroupStatus::Working,
            items: vec![GroupedItem::Space(0)],
        }];
        assert!(!view.pointer(true, &fresh));
        // A status change doesn't move the rows under the pointer.
        let changed = vec![GroupedSection {
            status: GroupStatus::Idle,
            items: vec![GroupedItem::Space(0)],
        }];
        assert_eq!(view.drawn(&changed)[0].status, GroupStatus::Working);
        // Leaving applies the fresh sections again.
        assert!(view.pointer(false, &changed));
        assert_eq!(view.drawn(&changed)[0].status, GroupStatus::Idle);
        assert!(!view.pointer(false, &changed));
    }

    /// A setting change applies at once, even under the pointer, and
    /// stays frozen there.
    #[test]
    fn a_setting_change_applies_at_once_under_the_pointer() {
        let mut view = GroupedView::default();
        let fresh = vec![GroupedSection {
            status: GroupStatus::Idle,
            items: vec![GroupedItem::Space(0)],
        }];
        view.pointer(true, &fresh);
        let next = vec![GroupedSection {
            status: GroupStatus::Working,
            items: vec![GroupedItem::Space(0)],
        }];
        assert!(view.changed(&next));
        assert_eq!(view.drawn(&next)[0].status, GroupStatus::Working);
        // Without the pointer a change draws the fresh sections anyway.
        let mut loose = GroupedView::default();
        assert!(!loose.changed(&next));
        assert_eq!(loose.drawn(&fresh)[0].status, GroupStatus::Idle);
    }

    /// A frozen set that no longer covers the same number of rows (a
    /// workspace or session came or went) never applies.
    #[test]
    fn frozen_sections_that_no_longer_cover_the_same_rows_never_draw() {
        let mut view = GroupedView::default();
        let fresh = vec![GroupedSection {
            status: GroupStatus::Idle,
            items: vec![GroupedItem::Space(0)],
        }];
        view.pointer(true, &fresh);
        let grown = vec![GroupedSection {
            status: GroupStatus::Idle,
            items: vec![GroupedItem::Space(0), GroupedItem::Space(1)],
        }];
        assert_eq!(view.drawn(&grown)[0].items.len(), 2);
    }
}
