//! The Command center's model: every open session and its state, the ordered
//! list of the ones that need the user, and the map's groups with what folds
//! in them.

use crate::tab_attention::{RowStatus, TabStatus, row_status};
use std::collections::BTreeMap;

/// A group with this many sessions or fewer folds none of them.
const SMALL_GROUP: usize = 3;

/// The option Gentle Shell's questions end with (`CUSTOM_ROW_LABEL` in its
/// `questionnaire/schema.ts`): chosen, it asks for the user's own words.
pub const OWN_WORDS: &str = "Type something.";

/// The context panel's width beside the map, in px at 100 %.
pub const PANEL_WIDTH: f32 = 400.;

/// The least width that leaves the map a card and its subagents.
const MAP_MIN_WIDTH: f32 = 480.;

/// Whether the context panel fits beside the map in a screen `width` px wide
/// at 100 %; else they share one column.
pub fn panel_beside(width: f32) -> bool {
    width >= PANEL_WIDTH + MAP_MIN_WIDTH
}

/// What a session is doing, in the order a folded line counts them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SessionState {
    NeedsYou,
    Failed,
    Working,
    /// A run finished and the user hasn't seen it.
    DoneUnseen,
    Idle,
    Asleep,
}

/// A session's state: the sidebar row's ([`row_status`]), and asleep or idle
/// when that has nothing to report.
pub fn session_state(
    needs_you: bool,
    running: bool,
    failed: bool,
    done_unseen: bool,
    asleep: bool,
) -> SessionState {
    match row_status(needs_you, running, failed, done_unseen) {
        Some(RowStatus::Tab(TabStatus::NeedsYou)) => SessionState::NeedsYou,
        Some(RowStatus::Tab(TabStatus::Running)) => SessionState::Working,
        Some(RowStatus::Failed) => SessionState::Failed,
        Some(RowStatus::Tab(TabStatus::DoneUnseen)) => SessionState::DoneUnseen,
        None if asleep => SessionState::Asleep,
        None => SessionState::Idle,
    }
}

/// An open session, under the key the app knows it by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionEntry<K> {
    pub key: K,
    pub title: String,
    /// The machine it runs on; `None` is this computer.
    pub machine: Option<String>,
    pub workspace: String,
    pub state: SessionState,
    pub running_subagents: usize,
    /// All its subagents, the running ones included.
    pub subagents: usize,
    /// When its question arrived: a later question has a higher value.
    /// `None` when unknown.
    pub asked_at: Option<u64>,
}

/// The sessions that need the user, in the order to answer them.
#[derive(Clone, Debug)]
pub struct ForYou<K> {
    waiting: Vec<Waiting<K>>,
    /// The questions put off, in the order they were. One that arrived at a
    /// known time stays while its session is away, for it may come back.
    put_off: Vec<Waiting<K>>,
}

#[derive(Clone, Debug, PartialEq)]
struct Waiting<K> {
    key: K,
    asked_at: Option<u64>,
}

impl<K> Default for ForYou<K> {
    fn default() -> Self {
        Self {
            waiting: Vec::new(),
            put_off: Vec::new(),
        }
    }
}

impl<K: Clone + PartialEq> ForYou<K> {
    /// Follows the open sessions: oldest question first, then the ones with
    /// an unknown arrival in the order given, then the ones put off. A new
    /// question takes a session out of the put off ones.
    pub fn update(&mut self, sessions: &[SessionEntry<K>]) {
        let asking = sessions
            .iter()
            .filter(|session| session.state == SessionState::NeedsYou);
        let mut waiting: Vec<_> = asking
            .map(|session| Waiting {
                key: session.key.clone(),
                asked_at: session.asked_at,
            })
            .collect();
        self.put_off
            .retain(|old| match waiting.iter().find(|new| new.key == old.key) {
                Some(new) => new == old,
                None => old.asked_at.is_some(),
            });
        waiting.sort_by_key(|new| {
            let later = self.put_off.iter().position(|old| old == new);
            (later, new.asked_at.is_none(), new.asked_at)
        });
        self.waiting = waiting;
    }

    /// Moves a session to the end until it asks something new.
    pub fn later(&mut self, key: &K) {
        if let Some(place) = self.place(key) {
            let waiting = self.waiting.remove(place);
            self.put_off.retain(|old| old.key != *key);
            self.put_off.push(waiting.clone());
            self.waiting.push(waiting);
        }
    }

    /// The session `from` goes by `to` now.
    pub fn rekey(&mut self, from: &K, to: &K) {
        for waiting in self.waiting.iter_mut().chain(&mut self.put_off) {
            if waiting.key == *from {
                waiting.key = to.clone();
            }
        }
    }

    /// The sessions put off, also while they are away.
    pub fn put_off(&self) -> impl Iterator<Item = &K> {
        self.put_off.iter().map(|waiting| &waiting.key)
    }

    /// The sessions in order.
    pub fn keys(&self) -> impl Iterator<Item = &K> {
        self.waiting.iter().map(|waiting| &waiting.key)
    }

    /// A session's number, from 1; `None` when it doesn't need the user.
    pub fn number(&self, key: &K) -> Option<usize> {
        self.place(key).map(|place| place + 1)
    }

    /// The session to open after answering `key`: the one behind it, or the
    /// first one from the end of the list or when `key` already left it.
    pub fn next_after(&self, key: &K) -> Option<&K> {
        self.after(key).next()
    }

    /// The other sessions from the one behind `key` on, round to the ones
    /// ahead of it.
    pub fn after<'a, 'k>(&'a self, key: &'k K) -> impl Iterator<Item = &'a K> + use<'a, 'k, K> {
        let place = self.number(key).unwrap_or(0);
        let ahead = self.keys().take(place);
        let others = self.keys().skip(place).chain(ahead);
        others.filter(move |&other| other != key)
    }

    fn place(&self, key: &K) -> Option<usize> {
        self.waiting.iter().position(|waiting| waiting.key == *key)
    }
}

/// A workspace's sessions on one machine, in the order the app has them.
#[derive(Debug, PartialEq, Eq)]
pub struct Group<'a, K> {
    pub machine: Option<&'a str>,
    pub workspace: &'a str,
    /// The sessions that show their own card.
    pub open: Vec<&'a SessionEntry<K>>,
    /// The sessions behind the group's folded line.
    pub folded: Vec<&'a SessionEntry<K>>,
}

impl<K> Group<'_, K> {
    /// How many folded sessions there are in each state that has any.
    pub fn folded_counts(&self) -> BTreeMap<SessionState, usize> {
        let mut counts = BTreeMap::new();
        for session in &self.folded {
            *counts.entry(session.state).or_default() += 1;
        }
        counts
    }
}

/// The map's groups: this computer first, then the machines by name, each
/// with its workspaces in the order given. A `query` keeps only the sessions
/// whose title has it, all of them open; a blank one changes nothing.
pub fn groups<'a, K>(sessions: &'a [SessionEntry<K>], query: &str) -> Vec<Group<'a, K>> {
    let query = query.trim().to_lowercase();
    let mut groups: Vec<Group<'a, K>> = Vec::new();
    for session in sessions {
        if !session.title.to_lowercase().contains(&query) {
            continue;
        }
        let (machine, workspace) = (session.machine.as_deref(), session.workspace.as_str());
        match groups
            .iter_mut()
            .find(|group| (group.machine, group.workspace) == (machine, workspace))
        {
            Some(group) => group.open.push(session),
            None => groups.push(Group {
                machine,
                workspace,
                open: vec![session],
                folded: Vec::new(),
            }),
        }
    }
    if query.is_empty() {
        for group in &mut groups {
            if group.open.len() > SMALL_GROUP {
                (group.open, group.folded) = std::mem::take(&mut group.open)
                    .into_iter()
                    .partition(|session| stays_open(session));
            }
        }
    }
    // By name as people read it; the exact name keeps apart two machines
    // that differ only in case.
    groups.sort_by_cached_key(|group| group.machine.map(|name| (name.to_lowercase(), name)));
    groups
}

fn stays_open<K>(session: &SessionEntry<K>) -> bool {
    matches!(session.state, SessionState::NeedsYou | SessionState::Failed)
        || session.running_subagents > 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(key: u32, state: SessionState) -> SessionEntry<u32> {
        SessionEntry {
            key,
            title: format!("Session {key}"),
            machine: None,
            workspace: "app".into(),
            state,
            running_subagents: 0,
            subagents: 0,
            asked_at: None,
        }
    }

    fn asking(key: u32, asked_at: Option<u64>) -> SessionEntry<u32> {
        SessionEntry {
            asked_at,
            ..session(key, SessionState::NeedsYou)
        }
    }

    fn at(key: u32, machine: Option<&str>, workspace: &str) -> SessionEntry<u32> {
        SessionEntry {
            machine: machine.map(Into::into),
            workspace: workspace.into(),
            ..session(key, SessionState::Idle)
        }
    }

    fn for_you(sessions: &[SessionEntry<u32>]) -> ForYou<u32> {
        let mut list = ForYou::default();
        list.update(sessions);
        list
    }

    fn order(list: &ForYou<u32>) -> Vec<u32> {
        list.keys().copied().collect()
    }

    fn keys(sessions: &[&SessionEntry<u32>]) -> Vec<u32> {
        sessions.iter().map(|session| session.key).collect()
    }

    /// Each group's open and folded sessions.
    fn folds(sessions: &[SessionEntry<u32>], query: &str) -> Vec<(Vec<u32>, Vec<u32>)> {
        groups(sessions, query)
            .iter()
            .map(|group| (keys(&group.open), keys(&group.folded)))
            .collect()
    }

    #[test]
    fn a_state_follows_the_rows_priority_then_asleep_then_idle() {
        use SessionState::*;
        assert_eq!(session_state(true, true, true, true, true), NeedsYou);
        assert_eq!(session_state(false, true, true, true, true), Working);
        assert_eq!(session_state(false, false, true, true, true), Failed);
        assert_eq!(session_state(false, false, false, true, true), DoneUnseen);
        assert_eq!(session_state(false, false, false, false, true), Asleep);
        assert_eq!(session_state(false, false, false, false, false), Idle);
    }

    #[test]
    fn the_oldest_question_comes_first_and_unknown_arrivals_last() {
        let list = for_you(&[
            asking(1, None),
            asking(2, Some(30)),
            session(3, SessionState::Working),
            asking(4, None),
            asking(5, Some(10)),
        ]);
        assert_eq!(order(&list), [5, 2, 1, 4]);
    }

    #[test]
    fn a_number_is_the_position_from_one() {
        let list = for_you(&[
            asking(1, Some(20)),
            asking(2, Some(10)),
            session(3, SessionState::Idle),
        ]);
        assert_eq!(
            [1, 2, 3].map(|key| list.number(&key)),
            [Some(2), Some(1), None]
        );
    }

    #[test]
    fn later_moves_a_session_to_the_end_and_it_stays_there() {
        let sessions = [asking(1, Some(10)), asking(2, Some(20)), asking(3, None)];
        let mut list = for_you(&sessions);
        list.later(&1);
        assert_eq!(order(&list), [2, 3, 1]);
        list.update(&sessions);
        assert_eq!(order(&list), [2, 3, 1]);
        // Put off after it, another one goes behind; again, the first does.
        list.later(&2);
        list.update(&sessions);
        assert_eq!(order(&list), [3, 1, 2]);
        list.later(&1);
        list.update(&sessions);
        assert_eq!(order(&list), [3, 2, 1]);
        // A question that arrives afterwards goes ahead of them.
        let mut more = sessions.to_vec();
        more.push(asking(4, Some(40)));
        list.update(&more);
        assert_eq!(order(&list), [4, 3, 2, 1]);
    }

    #[test]
    fn a_new_question_takes_its_own_place_after_later() {
        let mut list = for_you(&[
            asking(1, Some(10)),
            asking(2, Some(20)),
            asking(3, Some(40)),
        ]);
        list.later(&1);
        list.update(&[
            asking(1, Some(30)),
            asking(2, Some(20)),
            asking(3, Some(40)),
        ]);
        assert_eq!(order(&list), [2, 1, 3]);
    }

    #[test]
    fn a_session_that_needs_nothing_leaves_the_list_and_forgets_later() {
        let sessions = [asking(1, None), asking(2, None), asking(3, None)];
        let mut list = for_you(&sessions);
        list.later(&1);
        list.later(&2);
        // One works again and the other was closed.
        list.update(&[session(1, SessionState::Working), asking(3, None)]);
        assert_eq!(order(&list), [3]);
        list.update(&sessions);
        assert_eq!(order(&list), [1, 2, 3]);
    }

    /// A reconnection takes a question away and brings the same one back.
    #[test]
    fn later_outlives_a_question_that_goes_and_comes_back() {
        let sessions = [
            asking(1, Some(10)),
            asking(2, Some(20)),
            asking(3, Some(30)),
        ];
        let mut list = for_you(&sessions);
        list.later(&1);
        list.later(&2);
        for away in [&sessions[1..], &[session(1, SessionState::Idle)][..], &[]] {
            list.update(away);
            list.update(&sessions);
            assert_eq!(order(&list), [3, 1, 2]);
        }
    }

    #[test]
    fn answering_one_leads_to_the_one_behind_it() {
        let list = for_you(&[asking(1, Some(1)), asking(2, Some(2)), asking(3, Some(3))]);
        assert_eq!(list.next_after(&1), Some(&2));
        assert_eq!(list.next_after(&2), Some(&3));
        // From the end, and from one that already left, to the first.
        assert_eq!(list.next_after(&3), Some(&1));
        assert_eq!(list.next_after(&9), Some(&1));
        // The only one leads nowhere.
        assert_eq!(for_you(&[asking(1, None)]).next_after(&1), None);
        assert_eq!(for_you(&[]).next_after(&1), None);
    }

    #[test]
    fn the_panel_stands_beside_the_map_only_with_room_for_both() {
        assert!(!panel_beside(879.));
        assert!(panel_beside(880.));
    }

    #[test]
    fn groups_go_by_machine_and_keep_the_apps_order_inside() {
        let sessions = [
            at(1, Some("studio"), "web"),
            at(2, None, "web"),
            at(3, None, "app"),
            at(4, Some("Laptop"), "app"),
            at(5, None, "web"),
            at(6, Some("studio"), "app"),
            at(7, Some("Tower"), "app"),
        ];
        let group = |machine, workspace, open: &[usize]| Group {
            machine,
            workspace,
            open: open.iter().map(|&ix| &sessions[ix]).collect(),
            folded: Vec::new(),
        };
        assert_eq!(
            groups(&sessions, ""),
            [
                group(None, "web", &[1, 4]),
                group(None, "app", &[2]),
                group(Some("Laptop"), "app", &[3]),
                group(Some("studio"), "web", &[0]),
                group(Some("studio"), "app", &[5]),
                group(Some("Tower"), "app", &[6]),
            ]
        );
    }

    #[test]
    fn a_big_group_folds_the_sessions_with_nothing_urgent() {
        use SessionState::*;
        let sessions = [
            session(1, Idle),
            session(2, NeedsYou),
            session(3, Working),
            session(4, Failed),
            SessionEntry {
                running_subagents: 1,
                subagents: 2,
                ..session(5, Working)
            },
            // Its subagents already finished.
            SessionEntry {
                subagents: 2,
                ..session(6, Idle)
            },
            session(7, DoneUnseen),
            session(8, Asleep),
        ];
        assert_eq!(folds(&sessions, ""), [(vec![2, 4, 5], vec![1, 3, 6, 7, 8])]);
        assert_eq!(
            groups(&sessions, "")[0].folded_counts(),
            BTreeMap::from([(Working, 1), (DoneUnseen, 1), (Idle, 2), (Asleep, 1)])
        );
    }

    #[test]
    fn a_group_of_three_folds_nothing_and_one_of_four_does() {
        let sessions = [1, 2, 3, 4].map(|key| session(key, SessionState::Idle));
        assert_eq!(folds(&sessions[..3], ""), [(vec![1, 2, 3], vec![])]);
        assert_eq!(folds(&sessions, ""), [(vec![], vec![1, 2, 3, 4])]);
    }

    #[test]
    fn a_search_finds_folded_sessions_by_title() {
        let mut sessions: Vec<_> = (1..=6)
            .map(|key| session(key, SessionState::Idle))
            .collect();
        for session in &mut sessions[..4] {
            session.title = format!("Fix the Ícono {}", session.key);
        }
        sessions.push(at(7, None, "web"));
        // More matches than a small group has, and none of them folded.
        assert_eq!(folds(&sessions, "  íCONO "), [(vec![1, 2, 3, 4], vec![])]);
        assert_eq!(folds(&sessions, "nothing"), []);
        // Only the title counts, not the workspace.
        assert_eq!(folds(&sessions, "web"), []);
        let unfiltered = [(vec![], vec![1, 2, 3, 4, 5, 6]), (vec![7], vec![])];
        assert_eq!(folds(&sessions, ""), unfiltered);
        assert_eq!(folds(&sessions, "  "), unfiltered);
    }
}
