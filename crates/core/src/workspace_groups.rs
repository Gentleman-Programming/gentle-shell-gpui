//! Pure rules for the sidebar's Group by setting: the setting itself
//! (`workspaceGroupBy` in the app's `settings.json`), the status a
//! workspace or another machine's session carries, the up to three
//! sections the sidebar draws while grouped (Needs you, Working, Idle)
//! and the order inside them, which sections the user folded
//! (`workspaceGroupFolded`) and the identity-keyed freeze
//! ([`FrozenSections`], over `workspaces::FrozenOrder`) that keeps the
//! rows from moving while the pointer is over the sidebar.
//!
//! While Status is on, the sections replace the sidebar's project-group
//! layout — no project header or fold, no workspace drag, the keyboard,
//! the numbered shortcuts and the switcher following the sections'
//! order — and each workspace keeps its project membership untouched, so
//! Group by: None brings the project groups' layout back.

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
    /// `needs_you` are its activity counts, a failed agent counting as
    /// one that needs you. A workspace with agents in both states goes
    /// under Needs you.
    pub fn of_workspace(working: u64, needs_you: u64) -> Self {
        if needs_you > 0 {
            Self::NeedsYou
        } else if working > 0 {
            Self::Working
        } else {
            Self::Idle
        }
    }

    /// What an agent open in a tab does, from the tab's own flags and the
    /// `tone` its server gives the session it follows. A stopped, failing
    /// session needs you whatever the flags say; otherwise the flags win,
    /// and while they are idle the tone decides ([`Self::of_session`]).
    pub fn of_agent(needs_you: bool, running: bool, tone: Option<Tone>) -> Self {
        if needs_you || tone == Some(Tone::Error) {
            Self::NeedsYou
        } else if running {
            Self::Working
        } else {
            Self::of_session(tone)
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

/// A workspace's identity in the grouped freeze: its saved id, beside
/// the section it froze in. Identity is the id alone ([`PartialEq`]) —
/// the workspace's stable identity, which a rename never changes and
/// no other workspace shares, so a hand-edited `workspaces.json` that
/// repeats a name still keys each row of its own — so while frozen a
/// workspace keeps the section it froze in, however its agents' state
/// changes behind the freeze; the status a key carries is the section
/// its workspace froze in (for `keys`, the one its agents put it in
/// now, which a workspace that came sorts by).
#[derive(Debug, Clone)]
pub struct FrozenSpace {
    /// The section the workspace froze in — or, on a key the sidebar
    /// reads now, the one its agents put it in.
    pub status: GroupStatus,
    /// The workspace's saved id: its identity, unique among this
    /// computer's workspaces and never changed by a rename.
    pub id: u64,
}

impl PartialEq for FrozenSpace {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for FrozenSpace {}

/// The hash follows the identity ([`PartialEq`]): the id alone, never
/// the section the key carries — a workspace keeps the section it
/// froze in while its agents' state changes the one the fresh order
/// gives it.
impl std::hash::Hash for FrozenSpace {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

/// The grouped sections frozen while the pointer is over the sidebar: a
/// thin extension of [`FrozenOrder`] — the same identity-keyed freeze,
/// held through the `hover(false)` gpui reports when a drag starts and
/// applied when the pointer leaves, when a drag ends outside the list
/// or when a setting changes — seeded on entry from the sections the
/// last frame painted ([`Self::pointer`]'s `drawn`), not the fresh ones
/// a change since that paint has already moved, so a row never moves
/// under the pointer entering between the change and its repaint —
/// holding each section's workspaces by
/// their ids instead of a flat order's rows. While frozen, each section
/// keeps the workspaces (by id) it froze with: a workspace that's gone
/// is dropped, a workspace that came appends to the section its
/// status puts it in, in arrival order ([`Self::arrived`]), at that
/// section's end — the simplest rule that
/// never moves a survivor — and everything else keeps its frozen
/// section and its frozen place in it, through a rename too, which
/// never changes a workspace's id and so needs no call. Unlike the
/// flat order's freeze, the sections freeze under every order, Manual
/// included: an agent's state moves a row between sections on its own
/// whatever orders the rows inside them, so there is no order whose
/// sections can be left unfrozen. `keys` are this computer's
/// workspaces in their saved order, each with its id and the section
/// its agents put it in now; `fresh` are the sections the setting and
/// the statuses give ([`status_sections`]).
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
                .find(|key| key.id == keys[at].id)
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

    /// Whether anything is held at all — no snapshot, no pointer, no
    /// drag — so [`Self::release`] would change nothing
    /// ([`FrozenOrder::holds_nothing`]).
    pub fn holds_nothing(&self) -> bool {
        self.view.holds_nothing()
    }

    /// Forget the pointer, any drag and the snapshot
    /// ([`FrozenOrder::release`]): for when the sections stop being
    /// drawn at all — no hover, mouse-up or drag-end can ever arrive
    /// to end a freeze, so one left held would hold forever.
    pub fn release(&mut self) {
        self.view.release();
    }

    /// The pointer entered or left the list
    /// ([`FrozenOrder::pointer`]). Entering seeds the freeze from
    /// `drawn` — the sections the last frame painted, each workspace's
    /// id beside the section it painted in, noted as the sidebar
    /// renders them — not the fresh ones a status change since that
    /// paint has already moved, so a row never moves under the pointer
    /// entering between the change and its repaint; nothing painted
    /// yet seeds from the fresh sections, which is what would draw.
    /// The sections freeze under every order: `freezable` is always
    /// true here — an agent's state moves a row between sections on
    /// its own whatever orders the rows inside them, so there is no
    /// order whose sections can be left unfrozen (the flat order
    /// Manual never freezes: its rows move only by the user's own
    /// drag). Whether what is drawn changed.
    pub fn pointer(
        &mut self,
        over: bool,
        dragging: bool,
        keys: &[FrozenSpace],
        drawn: &[FrozenSpace],
        fresh: &[GroupedSection],
    ) -> bool {
        let before = self.drawn(keys, fresh);
        let flat = section_rows(fresh);
        // An entry — the pointer arriving, or a drag's move bringing it
        // over — seeds the freeze from the sections the last frame
        // painted: the painted keys carry the section each workspace
        // painted in, the very payload the seed builds keys from, and
        // seeding from the current keys instead would lose it to a
        // status change since that paint. The painted sections are
        // indexed by id once and the one pointer call seeds from the
        // keys reconciled with them; nothing painted yet (an unpainted
        // list, a frame that drew no sections) seeds from the fresh
        // sections, which is what would draw.
        if over && !self.view.engaged() && !drawn.is_empty() {
            let painted: std::collections::HashMap<u64, GroupStatus> = drawn
                .iter()
                .map(|painted| (painted.id, painted.status))
                .collect();
            let reconciled: Vec<FrozenSpace> = keys
                .iter()
                .map(|key| FrozenSpace {
                    status: painted.get(&key.id).copied().unwrap_or(key.status),
                    id: key.id,
                })
                .collect();
            self.view
                .pointer(over, dragging, true, &reconciled, drawn, &flat);
        } else {
            self.view.pointer(over, dragging, true, keys, drawn, &flat);
        }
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

    /// A workspace came while the freeze holds (created behind the
    /// pointer): it appends to the end of the section its `status` puts
    /// it in — the one its agents put it in as it comes, a fresh
    /// workspace's Idle — in arrival order, so a later arrival never
    /// moves an earlier one; every draw re-sorts the fresh order, which
    /// would otherwise move a row already drawn under the pointer when a
    /// later arrival sorts ahead of it. Outside a freeze there is
    /// nothing to append to: the fresh sections draw the workspace
    /// where it belongs.
    pub fn arrived(&mut self, status: GroupStatus, id: u64) {
        self.view.arrived(&FrozenSpace { status, id });
    }

    /// A workspace is gone (deleted): its id leaves the frozen
    /// sections with its row — ids are never reused, so a workspace
    /// that later reuses the name is a new id that appends to the
    /// section its status puts it in instead of taking the gone row's
    /// frozen place, and no row draws twice. A key's identity is the
    /// id alone, so the status it carries here is whatever. Not
    /// frozen: nothing to drop.
    pub fn removed(&mut self, id: u64) {
        self.view.removed(&FrozenSpace {
            status: GroupStatus::Idle,
            id,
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

    /// A key: the workspace with the saved id `id`, its agents putting
    /// it in `status` now.
    fn key(id: u64, status: GroupStatus) -> FrozenSpace {
        FrozenSpace { status, id }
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

    /// A workspace with agents in both states goes under Needs you.
    /// Remote tones: waiting or error needs
    /// you, working works, quiet or nothing is idle.
    #[test]
    fn statuses_come_from_activity_and_tones() {
        use GroupStatus::*;
        assert_eq!(GroupStatus::of_workspace(2, 1), NeedsYou, "both states");
        assert_eq!(GroupStatus::of_workspace(0, 1), NeedsYou);
        assert_eq!(GroupStatus::of_workspace(2, 0), Working);
        assert_eq!(GroupStatus::of_workspace(0, 0), Idle);
        assert_eq!(GroupStatus::of_session(Some(Tone::Waiting)), NeedsYou);
        assert_eq!(GroupStatus::of_session(Some(Tone::Error)), NeedsYou);
        assert_eq!(GroupStatus::of_session(Some(Tone::Working)), Working);
        assert_eq!(GroupStatus::of_session(Some(Tone::Quiet)), Idle);
        // Asleep: idle until the person wakes it and it waits.
        assert_eq!(GroupStatus::of_session(Some(Tone::Asleep)), Idle);
        assert_eq!(GroupStatus::of_session(None), Idle);
    }

    /// An open agent's flags win over its server's tone, except that a
    /// failed session always needs you; idle flags leave it to the tone.
    #[test]
    fn an_open_agents_status_falls_back_to_its_servers_tone() {
        use GroupStatus::*;
        assert_eq!(
            GroupStatus::of_agent(true, true, Some(Tone::Working)),
            NeedsYou
        );
        assert_eq!(
            GroupStatus::of_agent(false, true, Some(Tone::Error)),
            NeedsYou
        );
        assert_eq!(
            GroupStatus::of_agent(false, true, Some(Tone::Waiting)),
            Working
        );
        assert_eq!(GroupStatus::of_agent(false, true, None), Working);
        assert_eq!(
            GroupStatus::of_agent(false, false, Some(Tone::Waiting)),
            NeedsYou
        );
        assert_eq!(
            GroupStatus::of_agent(false, false, Some(Tone::Working)),
            Working
        );
        assert_eq!(
            GroupStatus::of_agent(false, false, Some(Tone::Asleep)),
            Idle
        );
        assert_eq!(GroupStatus::of_agent(false, false, None), Idle);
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
        // Two workspaces, ids 1 and 2, "1" working and "2" idle, in
        // their saved order.
        let keys = [key(1, GroupStatus::Working), key(2, GroupStatus::Idle)];
        let fresh = sections(&[(GroupStatus::Working, &[0]), (GroupStatus::Idle, &[1])]);
        assert!(!view.pointer(true, false, &keys, &[], &fresh));
        // A status change doesn't move the rows under the pointer: the
        // workspace of id 1 now needs you, but it froze in Working.
        let keys = [key(1, GroupStatus::NeedsYou), key(2, GroupStatus::Idle)];
        let changed = sections(&[(GroupStatus::NeedsYou, &[0]), (GroupStatus::Idle, &[1])]);
        assert_eq!(view.drawn(&keys, &changed), fresh);
        // Leaving applies the fresh sections again.
        assert!(view.pointer(false, false, &keys, &[], &changed));
        assert_eq!(view.drawn(&keys, &changed), changed);
        assert!(!view.pointer(false, false, &keys, &[], &changed));
    }

    /// The sections freeze under Manual too, not only under a sorted
    /// order: an agent's state moves a row between sections on its own
    /// whatever orders the rows inside them, so there is no order whose
    /// sections can be left unfrozen — while the flat order Manual
    /// never freezes, its rows moving only by the user's own drag.
    #[test]
    fn the_sections_freeze_under_manual_as_well() {
        let mut view = FrozenSections::default();
        // Id 1 idle, id 2 working, in their saved order — the flat order
        // Manual draws, which never freezes its own rows.
        let keys = [key(1, GroupStatus::Idle), key(2, GroupStatus::Working)];
        let fresh = sections(&[(GroupStatus::Working, &[1]), (GroupStatus::Idle, &[0])]);
        assert!(!view.pointer(true, false, &keys, &[], &fresh));
        // The workspace of id 2 stops working behind the freeze: it
        // stays in Working.
        let keys = [key(1, GroupStatus::Idle), key(2, GroupStatus::Idle)];
        let changed = sections(&[(GroupStatus::Idle, &[0, 1])]);
        assert_eq!(
            view.drawn(&keys, &changed),
            fresh,
            "the frozen sections hold under Manual"
        );
        assert!(view.pointer(false, false, &keys, &[], &changed));
        assert_eq!(view.drawn(&keys, &changed), changed);
    }

    /// A deleted workspace's id leaves the frozen sections with its
    /// row: a workspace that later reuses the name is a new id that
    /// appends to the end of the section its status puts it in instead
    /// of taking the gone row's frozen place, and no row draws twice.
    #[test]
    fn a_deleted_workspace_leaves_the_frozen_sections() {
        let mut view = FrozenSections::default();
        // Saved order ids 1, 2: Idle draws them in that order.
        let keys = [key(1, GroupStatus::Idle), key(2, GroupStatus::Idle)];
        let drawn = sections(&[(GroupStatus::Idle, &[0, 1])]);
        view.pointer(true, false, &keys, &[], &drawn);
        // Id 1 is deleted: id 2 keeps its row, at the front now, and a
        // new workspace — id 3, reusing the name — appends after it,
        // not to the deleted row's frozen place.
        view.removed(1);
        let keys = [key(2, GroupStatus::Idle), key(3, GroupStatus::Idle)];
        let fresh = sections(&[(GroupStatus::Idle, &[0, 1])]);
        assert_eq!(
            view.drawn(&keys, &fresh),
            sections(&[(GroupStatus::Idle, &[0, 1])]),
            "the survivor keeps its row; the new one appends"
        );
        // An id no frozen row carries is nothing to drop.
        view.removed(9);
    }

    /// While the composition changes under the freeze — a workspace gone,
    /// another come, even at the same count, where positions would point
    /// at different rows — the survivors keep their frozen places: the
    /// gone one drops and the one that came appends to the section its
    /// status puts it in, at that section's end.
    #[test]
    fn a_frozen_set_follows_ids_not_positions() {
        let mut view = FrozenSections::default();
        // Saved order ids 1, 2, 3: id 1 needs you, the others idle.
        let keys = [
            key(1, GroupStatus::NeedsYou),
            key(2, GroupStatus::Idle),
            key(3, GroupStatus::Idle),
        ];
        let fresh = sections(&[(GroupStatus::NeedsYou, &[0]), (GroupStatus::Idle, &[2, 1])]);
        assert!(!view.pointer(true, false, &keys, &[], &fresh));
        // Id 2 is deleted and id 4 created, idle: the same count. The
        // survivors keep their rows — id 4 appends to the Idle section.
        let keys = [
            key(1, GroupStatus::NeedsYou),
            key(3, GroupStatus::Idle),
            key(4, GroupStatus::Idle),
        ];
        let fresh = sections(&[(GroupStatus::NeedsYou, &[0]), (GroupStatus::Idle, &[1, 2])]);
        assert_eq!(
            view.drawn(&keys, &fresh),
            sections(&[(GroupStatus::NeedsYou, &[0]), (GroupStatus::Idle, &[1, 2]),]),
            "the survivors keep their rows; the one that came appends"
        );
        // A workspace that came working — id 5 — opens that section, in
        // its place among the sections, without moving a survivor.
        let keys = [
            key(1, GroupStatus::NeedsYou),
            key(3, GroupStatus::Idle),
            key(5, GroupStatus::Working),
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
        // Id 3 starts working behind the freeze: the frozen sections
        // keep it where it froze, in Idle. Leaving applies the fresh
        // sections, which now hold it in Working.
        let keys = [
            key(1, GroupStatus::NeedsYou),
            key(3, GroupStatus::Working),
            key(5, GroupStatus::Idle),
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
        assert!(view.pointer(false, false, &keys, &[], &fresh));
        assert_eq!(view.drawn(&keys, &fresh), fresh);
    }

    /// A change of the order setting applies at once, even under the
    /// pointer — the rows reorder inside their sections — and stays
    /// frozen there.
    #[test]
    fn a_setting_change_applies_at_once_under_the_pointer() {
        let mut view = FrozenSections::default();
        // Two idle workspaces; the saved order draws the first then the
        // second.
        let keys = [key(1, GroupStatus::Idle), key(2, GroupStatus::Idle)];
        let fresh = sections(&[(GroupStatus::Idle, &[0, 1])]);
        view.pointer(true, false, &keys, &[], &fresh);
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
        // Two idle workspaces; the saved order draws the first then the
        // second.
        let keys = [key(1, Idle), key(2, Idle)];
        let drawn = sections(&[(Idle, &[0, 1])]);
        assert!(!view.pointer(true, false, &keys, &[], &drawn));
        // The drag starts behind a fresh order that turned (B first):
        // the freeze holds.
        let turned = sections(&[(Idle, &[1, 0])]);
        assert!(!view.pointer(false, true, &keys, &[], &turned));
        assert!(!view.drag_ended(true, &keys, &turned));
        assert_eq!(view.drawn(&keys, &turned), drawn);
        // gpui reports hover(true) after the mouse-up: not an entry, the
        // retained freeze keeps holding.
        assert!(!view.pointer(true, false, &keys, &[], &turned));
        assert_eq!(view.drawn(&keys, &turned), drawn);
        // The pointer leaves: the fresh sections apply, then entering
        // again captures a freeze of them.
        assert!(view.pointer(false, false, &keys, &[], &turned));
        assert_eq!(view.drawn(&keys, &turned), turned);
        assert!(!view.pointer(true, false, &keys, &[], &turned));
        assert_eq!(view.drawn(&keys, &turned), turned);
    }

    /// Entering seeds the freeze from the sections the last frame
    /// painted, not the fresh ones a status change since that paint has
    /// already moved: a row never moves under the pointer entering
    /// between the change and its repaint. A workspace that came since
    /// the paint appends to the section its agents put it in now, and a
    /// gone one's frozen place waits for no one, as ever.
    #[test]
    fn entering_seeds_the_freeze_from_the_painted_sections() {
        let mut view = FrozenSections::default();
        // The last frame painted id 1 working, id 2 idle.
        let painted = [
            FrozenSpace {
                status: GroupStatus::Working,
                id: 1,
            },
            FrozenSpace {
                status: GroupStatus::Idle,
                id: 2,
            },
        ];
        // Since that paint, id 1 stopped working: the fresh sections
        // draw both idle, in the saved order.
        let keys = [key(1, GroupStatus::Idle), key(2, GroupStatus::Idle)];
        let fresh = sections(&[(GroupStatus::Idle, &[0, 1])]);
        // The entry reports a change — the fresh sections no frame has
        // painted give way to the painted ones — but the screen itself
        // never moves: what drew is what froze.
        assert!(view.pointer(true, false, &keys, &painted, &fresh));
        assert_eq!(
            view.drawn(&keys, &fresh),
            sections(&[(GroupStatus::Working, &[0]), (GroupStatus::Idle, &[1])]),
            "the entry freezes the sections on screen, not the fresh ones"
        );
        // Leaving applies the fresh sections.
        assert!(view.pointer(false, false, &keys, &[], &fresh));
        assert_eq!(view.drawn(&keys, &fresh), fresh);
    }

    /// Release forgets the freeze entirely — the panel the sections
    /// drew in stopping leaves no hover or mouse-up to end one, so a
    /// freeze left held would hold forever: after it the fresh
    /// sections draw again, and a later entry freezes them afresh,
    /// from what the next frame paints.
    #[test]
    fn release_forgets_the_freeze_whatever_holds_it() {
        let mut view = FrozenSections::default();
        let keys = [key(1, GroupStatus::Idle), key(2, GroupStatus::Working)];
        let fresh = sections(&[(GroupStatus::Working, &[1]), (GroupStatus::Idle, &[0])]);
        // The pointer entered, and a drag holds the freeze open: gpui
        // reports hover(false) when one starts.
        view.pointer(true, false, &keys, &[], &fresh);
        view.pointer(false, true, &keys, &[], &fresh);
        assert!(view.drag_active());
        assert!(!view.holds_nothing());
        view.release();
        assert!(view.holds_nothing());
        assert_eq!(view.drawn(&keys, &fresh), fresh, "release draws fresh");
        // A later entry freezes afresh.
        assert!(!view.pointer(true, false, &keys, &[], &fresh));
        assert_eq!(view.drawn(&keys, &fresh), fresh);
    }
}
