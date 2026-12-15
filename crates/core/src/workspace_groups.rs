//! Pure rules for the sidebar's Group by setting: the setting itself
//! (`workspaceGroupBy` in the app's `settings.json`), the status a
//! workspace or another machine's session carries, the up to three
//! sections the sidebar draws while grouped (Needs you, Working, Idle)
//! and the order inside them, which sections the user folded
//! (`workspaceGroupFolded`) and the identity-keyed freeze
//! ([`FrozenSections`], over `workspaces::FrozenOrder`) that keeps the
//! rows from moving while the pointer is over the sidebar.

use serde_json::Value;

use crate::remote_machines::Tone;
use crate::workspaces::{FrozenOrder, WorkspaceOrder};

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
    /// or failed needs you, working works, quiet, asleep (until it wakes
    /// and waits) or a host that says nothing is idle.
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

/// One section the sidebar draws: its status and its rows in merged
/// order, each a workspace's index in the saved list — the position a
/// row resolves by at render. Its count is `spaces.len()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupedSection {
    pub status: GroupStatus,
    pub spaces: Vec<usize>,
}

/// The sections the sidebar draws while grouped, from this computer's
/// workspaces in their drawn order (`spaces`: each with its index in
/// the saved list, its status and the activity stamp the merged order
/// reads). Empty sections are left out; the rest follow Needs you,
/// Working, Idle. Under Last activity the same activity stamp orders a
/// section's rows newest first, rows without a stamp after the stamped
/// ones, ties keeping the drawn order; otherwise the drawn order holds.
pub fn status_sections(
    spaces: &[(usize, GroupStatus, u64)],
    order: WorkspaceOrder,
) -> Vec<GroupedSection> {
    let mut rows = spaces.to_vec();
    if order == WorkspaceOrder::Activity {
        rows.sort_by(|a, b| {
            let unstamped = |row: &(usize, GroupStatus, u64)| row.2 == 0;
            unstamped(a).cmp(&unstamped(b)).then_with(|| b.2.cmp(&a.2))
        });
    }
    let mut sections: Vec<GroupedSection> = GroupStatus::ALL
        .iter()
        .map(|&status| GroupedSection {
            status,
            spaces: Vec::new(),
        })
        .collect();
    for (index, status, _) in rows {
        sections
            .iter_mut()
            .find(|section| section.status == status)
            .expect("a section for every status")
            .spaces
            .push(index);
    }
    sections.retain(|section| !section.spaces.is_empty());
    sections
}

/// A workspace's identity in the grouped freeze: its name, beside the
/// section it froze in. Identity is the name alone ([`PartialEq`]), so
/// while frozen a workspace keeps the section it froze in, however its
/// agents' state changes behind the freeze; the status a key carries
/// is the section its workspace froze in (for `keys`, the one its
/// agents put it in now, which a workspace that came sorts by).
#[derive(Debug, Clone)]
pub struct FrozenSpace {
    /// The section the workspace froze in — or, on a key the sidebar
    /// reads now, the one its agents put it in.
    pub status: GroupStatus,
    /// The workspace's name: its identity, unique among this computer's
    /// workspaces by the rule that picks a name nobody else uses.
    pub name: String,
}

impl PartialEq for FrozenSpace {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}

impl Eq for FrozenSpace {}

/// The hash follows the identity ([`PartialEq`]): the name alone, never
/// the section the key carries — a workspace keeps the section it
/// froze in while its agents' state changes the one the fresh order
/// gives it.
impl std::hash::Hash for FrozenSpace {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.name.hash(state);
    }
}

/// The grouped sections frozen while the pointer is over the sidebar: a
/// thin extension of [`FrozenOrder`] — the same identity-keyed freeze,
/// held through the `hover(false)` gpui reports when a drag starts and
/// applied when the pointer leaves, when a drag ends outside the list
/// or when a setting changes — holding each section's workspaces by
/// name instead of a flat order's rows. While frozen, each section
/// keeps the workspaces (by name) it froze with: a workspace that's
/// gone is dropped, a workspace that came appends to the section its
/// status puts it in, in arrival order ([`Self::arrived`]), at that
/// section's end — the simplest rule that
/// never moves a survivor — and everything else keeps its frozen
/// section and its frozen place in it, through a rename too, which
/// [`Self::rename`] re-keys in place. Unlike the flat order's freeze,
/// the sections freeze under every order, Manual included: an agent's
/// state moves a row between sections on its own whatever orders the
/// rows inside them, so there is no order whose sections can be left
/// unfrozen. `keys` are this computer's workspaces in their saved
/// order, each with its name and the section its agents put it in now;
/// `fresh` are the sections the setting and the statuses give
/// ([`status_sections`]).
#[derive(Clone, Default)]
pub struct FrozenSections {
    view: FrozenOrder<FrozenSpace>,
}

impl FrozenSections {
    /// The sections to draw now, from the fresh ones the statuses give:
    /// the frozen ones while the pointer is over the sidebar — each
    /// keeping the workspaces it froze with — else the fresh ones.
    pub fn drawn(&self, keys: &[FrozenSpace], fresh: &[GroupedSection]) -> Vec<GroupedSection> {
        if self.view.frozen_keys().is_empty() {
            return fresh.to_vec();
        }
        let flat = section_rows(fresh);
        let drawn = self.view.drawn(keys, &flat);
        let frozen = self.view.frozen_keys();
        let mut sections: Vec<GroupedSection> = GroupStatus::ALL
            .iter()
            .map(|&status| GroupedSection {
                status,
                spaces: Vec::new(),
            })
            .collect();
        for at in drawn {
            // A frozen workspace keeps the section it froze in; one that
            // came under the freeze goes by the section its agents put
            // it in now.
            let status = frozen
                .iter()
                .find(|key| key.name == keys[at].name)
                .map(|key| key.status)
                .unwrap_or(keys[at].status);
            sections
                .iter_mut()
                .find(|section| section.status == status)
                .expect("a section for every status")
                .spaces
                .push(at);
        }
        sections.retain(|section| !section.spaces.is_empty());
        sections
    }

    /// Whether a drag holds the freeze open ([`FrozenOrder::drag_active`]).
    pub fn drag_active(&self) -> bool {
        self.view.drag_active()
    }

    /// The pointer entered or left the list
    /// ([`FrozenOrder::pointer`]). The sections freeze under every order:
    /// `freezable` is always true here — an agent's state moves a row
    /// between sections on its own whatever orders the rows inside
    /// them, so there is no order whose sections can be left unfrozen
    /// (the flat order Manual never freezes: its rows move only by the
    /// user's own drag). Whether what is drawn changed.
    pub fn pointer(
        &mut self,
        over: bool,
        dragging: bool,
        keys: &[FrozenSpace],
        fresh: &[GroupedSection],
    ) -> bool {
        let before = self.drawn(keys, fresh);
        // No last-painted sections to seed from (the render caches the
        // flat order's drawn ids alone, `Workspace::workspace_order_drawn`):
        // entering freezes the fresh sections as they draw — the rule the
        // grouped sections always froze by.
        self.view
            .pointer(over, dragging, true, keys, &[], &section_rows(fresh));
        let after = self.drawn(keys, fresh);
        before != after
    }

    /// The drag ended, the pointer going up over the list or outside it
    /// ([`FrozenOrder::drag_ended`]). Whether what is drawn changed.
    pub fn drag_ended(
        &mut self,
        over: bool,
        keys: &[FrozenSpace],
        fresh: &[GroupedSection],
    ) -> bool {
        let before = self.drawn(keys, fresh);
        self.view.drag_ended(over, keys, &section_rows(fresh));
        before != self.drawn(keys, fresh)
    }

    /// A setting changed, or the list itself moved
    /// ([`FrozenOrder::changed`]); like the pointer, always freezable.
    /// Whether what is drawn changed.
    pub fn changed(&mut self, keys: &[FrozenSpace], fresh: &[GroupedSection]) -> bool {
        let before = self.drawn(keys, fresh);
        self.view.changed(true, keys, &section_rows(fresh));
        before != self.drawn(keys, fresh)
    }

    /// A workspace was renamed: the freeze re-keys in place, so the
    /// renamed workspace keeps its frozen section and its frozen place
    /// in it instead of dropping to the end of the section its agents
    /// put it in now. Nothing frozen: nothing to re-key.
    pub fn rename(&mut self, old: &str, new: &str) {
        let Some(status) = self
            .view
            .frozen_keys()
            .iter()
            .find(|key| key.name == old)
            .map(|key| key.status)
        else {
            return;
        };
        self.view.rename(
            &FrozenSpace {
                status,
                name: old.to_string(),
            },
            &FrozenSpace {
                status,
                name: new.to_string(),
            },
        );
    }

    /// A workspace came while the freeze holds (created behind the
    /// pointer): it appends to the end of the section its `status` puts
    /// it in — the one its agents put it in as it comes, a fresh
    /// workspace's Idle — in arrival order, so a later arrival never
    /// moves an earlier one; every draw re-sorts the fresh order, which
    /// would otherwise move a row already drawn under the pointer when a
    /// later arrival sorts ahead of it. Outside a freeze there is
    /// nothing to append to: the fresh sections draw the workspace
    /// where it belongs.
    pub fn arrived(&mut self, status: GroupStatus, name: &str) {
        self.view.arrived(&FrozenSpace {
            status,
            name: name.to_string(),
        });
    }

    /// A workspace is gone (deleted): its name leaves the frozen
    /// sections with its row, so a workspace that later reuses the name
    /// appends to the section its status puts it in instead of taking
    /// the gone row's frozen place, and a rename onto the name re-keys
    /// one row, never drawing any row twice. A key's identity is the
    /// name alone, so the status it carries here is whatever. Not
    /// frozen: nothing to drop.
    pub fn removed(&mut self, name: &str) {
        self.view.removed(&FrozenSpace {
            status: GroupStatus::Idle,
            name: name.to_string(),
        });
    }
}

/// The positions into `keys` of the workspaces the sections hold, in
/// their drawn order: a section's rows carry each workspace's index in
/// the saved list, which `keys` follows.
fn section_rows(sections: &[GroupedSection]) -> Vec<usize> {
    sections
        .iter()
        .flat_map(|section| section.spaces.iter().copied())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A key: a workspace named `name`, its agents putting it in
    /// `status` now.
    fn key(name: &str, status: GroupStatus) -> FrozenSpace {
        FrozenSpace {
            status,
            name: name.into(),
        }
    }

    /// The sections `items` describes: (status, the workspaces in it, by
    /// their position in the saved list).
    fn sections(items: &[(GroupStatus, &[usize])]) -> Vec<GroupedSection> {
        items
            .iter()
            .map(|&(status, spaces)| GroupedSection {
                status,
                spaces: spaces.to_vec(),
            })
            .collect()
    }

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
        // Asleep: idle until the person wakes it and it waits.
        assert_eq!(GroupStatus::of_session(Some(Tone::Asleep)), Idle);
        assert_eq!(GroupStatus::of_session(None), Idle);
    }

    /// The sections follow Needs you, Working, Idle, each with its
    /// count, and the empty ones are left out. A row carries its
    /// workspace's saved index, not its drawn position.
    #[test]
    fn sections_follow_their_order_and_hide_the_empty_ones() {
        use GroupStatus::*;
        // One working workspace (saved index 2) and two idle (1, 0):
        // Needs you stays hidden.
        let spaces = [(2, Working, 0), (1, Idle, 0), (0, Idle, 0)];
        let sections = status_sections(&spaces, WorkspaceOrder::Manual);
        assert_eq!(
            sections,
            vec![
                GroupedSection {
                    status: Working,
                    spaces: vec![2]
                },
                GroupedSection {
                    status: Idle,
                    spaces: vec![1, 0]
                },
            ]
        );
        // Nothing anywhere: nothing is drawn.
        assert!(status_sections(&[], WorkspaceOrder::Manual).is_empty());
    }

    /// Under Last activity the same activity stamp orders a section's
    /// rows newest first; rows without a stamp come after the stamped
    /// ones; a tie keeps the drawn order.
    #[test]
    fn activity_orders_a_sections_rows_newest_first() {
        use GroupStatus::*;
        // Drawn order a (700), b (0, unstamped), c (900), d (700).
        let spaces = [
            (0, NeedsYou, 700),
            (1, NeedsYou, 0),
            (2, NeedsYou, 900),
            (3, NeedsYou, 700),
        ];
        let sections = status_sections(&spaces, WorkspaceOrder::Activity);
        assert_eq!(sections.len(), 1, "only Needs you has rows");
        assert_eq!(sections[0].spaces, vec![2, 0, 3, 1]);
        // Manual and Recently opened keep the drawn order as it comes.
        for order in [WorkspaceOrder::Manual, WorkspaceOrder::Opened] {
            let sections = status_sections(&spaces, order);
            assert_eq!(sections[0].spaces, vec![0, 1, 2, 3]);
        }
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
    }

    /// The sections freeze by identity while the pointer is over the
    /// sidebar, so a row never jumps out from under a click: a frozen
    /// section keeps the workspaces it froze with, and a status change
    /// moves nothing — a frozen workspace stays in the section it froze
    /// in. Leaving applies the fresh sections again.
    #[test]
    fn the_drawn_sections_freeze_while_the_pointer_is_over_the_list() {
        let mut view = FrozenSections::default();
        // Two workspaces, "a" working and "b" idle, in their saved order.
        let keys = [key("a", GroupStatus::Working), key("b", GroupStatus::Idle)];
        let fresh = sections(&[(GroupStatus::Working, &[0]), (GroupStatus::Idle, &[1])]);
        assert!(!view.pointer(true, false, &keys, &fresh));
        // A status change doesn't move the rows under the pointer: "a"
        // now needs you, but it froze in Working.
        let keys = [key("a", GroupStatus::NeedsYou), key("b", GroupStatus::Idle)];
        let changed = sections(&[(GroupStatus::NeedsYou, &[0]), (GroupStatus::Idle, &[1])]);
        assert_eq!(view.drawn(&keys, &changed), fresh);
        // Leaving applies the fresh sections again.
        assert!(view.pointer(false, false, &keys, &changed));
        assert_eq!(view.drawn(&keys, &changed), changed);
        assert!(!view.pointer(false, false, &keys, &changed));
    }

    /// The sections freeze under Manual too, not only under a sorted
    /// order: an agent's state moves a row between sections on its own
    /// whatever orders the rows inside them, so there is no order whose
    /// sections can be left unfrozen — while the flat order Manual
    /// never freezes, its rows moving only by the user's own drag.
    #[test]
    fn the_sections_freeze_under_manual_as_well() {
        let mut view = FrozenSections::default();
        // "a" idle, "b" working, in their saved order — the flat order
        // Manual draws, which never freezes its own rows.
        let keys = [key("a", GroupStatus::Idle), key("b", GroupStatus::Working)];
        let fresh = sections(&[(GroupStatus::Working, &[1]), (GroupStatus::Idle, &[0])]);
        assert!(!view.pointer(true, false, &keys, &fresh));
        // "b" stops working behind the freeze: it stays in Working.
        let keys = [key("a", GroupStatus::Idle), key("b", GroupStatus::Idle)];
        let changed = sections(&[(GroupStatus::Idle, &[0, 1])]);
        assert_eq!(
            view.drawn(&keys, &changed),
            fresh,
            "the frozen sections hold under Manual"
        );
        assert!(view.pointer(false, false, &keys, &changed));
        assert_eq!(view.drawn(&keys, &changed), changed);
    }

    /// A workspace renamed behind the freeze keeps its row: the freeze
    /// re-keys in place, instead of dropping the renamed workspace to
    /// the end of the section its agents put it in now.
    #[test]
    fn a_rename_re_keys_the_frozen_sections_in_place() {
        let mut view = FrozenSections::default();
        // Idle holds "a" then "b".
        let keys = [key("a", GroupStatus::Idle), key("b", GroupStatus::Idle)];
        let fresh = sections(&[(GroupStatus::Idle, &[0, 1])]);
        view.pointer(true, false, &keys, &fresh);
        // "a" is renamed "z": its row stays first, in Idle.
        view.rename("a", "z");
        let keys = [key("z", GroupStatus::Idle), key("b", GroupStatus::Idle)];
        assert_eq!(
            view.drawn(&keys, &fresh),
            sections(&[(GroupStatus::Idle, &[0, 1])])
        );
        // A name that no frozen row carries is nothing to re-key.
        view.rename("gone", "elsewhere");
    }

    /// A deleted workspace's name leaves the frozen sections with its
    /// row: a workspace that later reuses the name appends to the end of
    /// the section its status puts it in instead of taking the gone
    /// row's frozen place, and no row draws twice.
    #[test]
    fn a_deleted_workspace_leaves_the_frozen_sections() {
        let mut view = FrozenSections::default();
        // Saved order "a", "b": Idle draws them a, b.
        let keys = [key("a", GroupStatus::Idle), key("b", GroupStatus::Idle)];
        let drawn = sections(&[(GroupStatus::Idle, &[0, 1])]);
        view.pointer(true, false, &keys, &drawn);
        // "a" is deleted: "b" keeps its row, at the front now, and a new
        // "a" appends after it — not to the deleted row's frozen place.
        view.removed("a");
        let keys = [key("b", GroupStatus::Idle), key("a", GroupStatus::Idle)];
        let fresh = sections(&[(GroupStatus::Idle, &[0, 1])]);
        assert_eq!(
            view.drawn(&keys, &fresh),
            sections(&[(GroupStatus::Idle, &[0, 1])]),
            "the survivor keeps its row; the new one appends"
        );
        // A name no frozen row carries is nothing to drop.
        view.removed("gone");
    }

    /// While the composition changes under the freeze — a workspace gone,
    /// another come, even at the same count, where positions would point
    /// at different rows — the survivors keep their frozen places: the
    /// gone one drops and the one that came appends to the section its
    /// status puts it in, at that section's end.
    #[test]
    fn a_frozen_set_follows_names_not_positions() {
        let mut view = FrozenSections::default();
        // Saved order "a", "b", "c": "a" needs you, the others idle.
        let keys = [
            key("a", GroupStatus::NeedsYou),
            key("b", GroupStatus::Idle),
            key("c", GroupStatus::Idle),
        ];
        let fresh = sections(&[(GroupStatus::NeedsYou, &[0]), (GroupStatus::Idle, &[2, 1])]);
        assert!(!view.pointer(true, false, &keys, &fresh));
        // "b" is deleted and "d" created, idle: the same count. The
        // survivors keep their rows — "d" appends to the Idle section.
        let keys = [
            key("a", GroupStatus::NeedsYou),
            key("c", GroupStatus::Idle),
            key("d", GroupStatus::Idle),
        ];
        let fresh = sections(&[(GroupStatus::NeedsYou, &[0]), (GroupStatus::Idle, &[1, 2])]);
        assert_eq!(
            view.drawn(&keys, &fresh),
            sections(&[(GroupStatus::NeedsYou, &[0]), (GroupStatus::Idle, &[1, 2]),]),
            "the survivors keep their rows; the one that came appends"
        );
        // A workspace that came working opens that section, in its place
        // among the sections, without moving a survivor.
        let keys = [
            key("a", GroupStatus::NeedsYou),
            key("c", GroupStatus::Idle),
            key("e", GroupStatus::Working),
        ];
        let fresh = sections(&[
            (GroupStatus::NeedsYou, &[0]),
            (GroupStatus::Working, &[2]),
            (GroupStatus::Idle, &[1]),
        ]);
        assert_eq!(
            view.drawn(&keys, &fresh),
            fresh,
            "the one that came lands in its own section, in its place"
        );
        // "c" starts working behind the freeze: the frozen sections keep
        // it where it froze, in Idle. Leaving applies the fresh
        // sections, which now hold it in Working.
        let keys = [
            key("a", GroupStatus::NeedsYou),
            key("c", GroupStatus::Working),
            key("e", GroupStatus::Idle),
        ];
        let fresh = sections(&[
            (GroupStatus::NeedsYou, &[0]),
            (GroupStatus::Working, &[1]),
            (GroupStatus::Idle, &[2]),
        ]);
        assert_eq!(
            view.drawn(&keys, &fresh),
            sections(&[(GroupStatus::NeedsYou, &[0]), (GroupStatus::Idle, &[1, 2]),]),
            "a survivor keeps the section it froze in"
        );
        assert!(view.pointer(false, false, &keys, &fresh));
        assert_eq!(view.drawn(&keys, &fresh), fresh);
    }

    /// A change of the order setting applies at once, even under the
    /// pointer — the rows reorder inside their sections — and stays
    /// frozen there.
    #[test]
    fn a_setting_change_applies_at_once_under_the_pointer() {
        let mut view = FrozenSections::default();
        // Two idle workspaces; the saved order draws A then B.
        let keys = [key("a", GroupStatus::Idle), key("b", GroupStatus::Idle)];
        let fresh = sections(&[(GroupStatus::Idle, &[0, 1])]);
        view.pointer(true, false, &keys, &fresh);
        // The order setting changes, so the fresh sections draw B first:
        // the new order applies at once, under the pointer, and stays
        // frozen there.
        let next = sections(&[(GroupStatus::Idle, &[1, 0])]);
        assert!(view.changed(&keys, &next));
        assert_eq!(view.drawn(&keys, &next), next);
        // Without the pointer a change draws the fresh sections anyway.
        let mut loose = FrozenSections::default();
        assert!(!loose.changed(&keys, &next));
        assert_eq!(loose.drawn(&keys, &fresh), fresh);
    }

    /// gpui reports hover(true) again after a drag ends over the list:
    /// the pointer never left, so the freeze the drag retained keeps
    /// holding — recapturing there would apply the fresh sections under
    /// the stationary pointer. A genuine entry, with no freeze
    /// retained, captures one as before.
    #[test]
    fn a_drag_ending_over_the_sections_keeps_the_retained_freeze() {
        use GroupStatus::*;
        let mut view = FrozenSections::default();
        // Two idle workspaces; the saved order draws A then B.
        let keys = [key("a", Idle), key("b", Idle)];
        let drawn = sections(&[(Idle, &[0, 1])]);
        assert!(!view.pointer(true, false, &keys, &drawn));
        // The drag starts behind a fresh order that turned (B first):
        // the freeze holds.
        let turned = sections(&[(Idle, &[1, 0])]);
        assert!(!view.pointer(false, true, &keys, &turned));
        assert!(!view.drag_ended(true, &keys, &turned));
        assert_eq!(view.drawn(&keys, &turned), drawn);
        // gpui reports hover(true) after the mouse-up: not an entry, the
        // retained freeze keeps holding.
        assert!(!view.pointer(true, false, &keys, &turned));
        assert_eq!(view.drawn(&keys, &turned), drawn);
        // The pointer leaves: the fresh sections apply, then entering
        // again captures a freeze of them.
        assert!(view.pointer(false, false, &keys, &turned));
        assert_eq!(view.drawn(&keys, &turned), turned);
        assert!(!view.pointer(true, false, &keys, &turned));
        assert_eq!(view.drawn(&keys, &turned), turned);
    }
}
