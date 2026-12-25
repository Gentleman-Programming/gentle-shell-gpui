//! The Command center's model: every open session and its state, the ordered
//! list of the ones that need the user, and the map's groups with what folds
//! in them.

use crate::tab_attention::{RowStatus, TabStatus, row_status};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::Hash;
use std::ops::Range;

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

/// A session's subagents stand beside its card from this map width on, px at
/// 100 %; else under it.
pub const SUBAGENTS_BESIDE: f32 = 560.;

/// The heights of the map's rows, px at 100 %. A row's is known without
/// drawing it, so only the ones in sight are.
pub const MACHINE_ROW: f32 = 32.;
pub const WORKSPACE_ROW: f32 = 28.;
pub const FOLDED_ROW: f32 = 32.;
/// A session's card: its name and state, and under them two lines of what it
/// says.
pub const CARD_HEAD: f32 = 38.;
pub const CARD_TEXT: f32 = 40.;
const CARD_LINE: f32 = 16.;
pub const CARD_GAP: f32 = 8.;
pub const SUBAGENT: f32 = 22.;

/// A session shows this many subagents before the rest are a count.
const SUBAGENTS_SHOWN: usize = 4;

/// What a session is doing, in the order a folded line counts them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SessionState {
    NeedsYou,
    Failed,
    Working,
    /// Its own turn is over, and it has subagents running.
    SubagentsWork,
    /// Its agent isn't up yet, and a message waits for it.
    Starting,
    /// A run finished and the user hasn't seen it.
    DoneUnseen,
    Idle,
    /// Its tab wasn't opened since the app started: what it does isn't known.
    Unopened,
    Asleep,
}

/// A session's state: the sidebar row's ([`row_status`]), and asleep or idle
/// when that has nothing to report. One whose turn is over isn't done while
/// it has `running_subagents`, nor quiet while a `message_waits` for its agent.
pub fn session_state(
    needs_you: bool,
    running: bool,
    failed: bool,
    done_unseen: bool,
    asleep: bool,
    running_subagents: usize,
    message_waits: bool,
) -> SessionState {
    match row_status(needs_you, running, failed, done_unseen) {
        Some(RowStatus::Tab(TabStatus::NeedsYou)) => SessionState::NeedsYou,
        Some(RowStatus::Tab(TabStatus::Running)) => SessionState::Working,
        Some(RowStatus::Failed) => SessionState::Failed,
        _ if running_subagents > 0 => SessionState::SubagentsWork,
        _ if message_waits => SessionState::Starting,
        Some(RowStatus::Tab(TabStatus::DoneUnseen)) => SessionState::DoneUnseen,
        None if asleep => SessionState::Asleep,
        None => SessionState::Idle,
    }
}

/// A machine or a workspace. Two that share a name are still two.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Site {
    /// What tells it from any other.
    pub id: String,
    /// What it is called ([`tell_apart`] adds to it when another one is
    /// called the same).
    pub name: String,
    /// Where it is, for when its name isn't enough: an address, or the folder
    /// it is in. Empty when there is nothing to say.
    pub at: String,
}

impl Site {
    /// The workspace `id`, or just a folder, called `name` and at `path`.
    pub fn folder(id: String, name: String, path: &str) -> Self {
        let path = crate::paths::normalize(path);
        let at = match path.rsplit_once('/') {
            Some(("", _)) => "/",
            Some((parent, _)) => parent,
            None => "",
        };
        Self {
            id,
            name,
            at: at.to_string(),
        }
    }
}

/// An open session, under the key the app knows it by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionEntry<K> {
    pub key: K,
    pub title: String,
    /// The machine it runs on; `None` is this computer.
    pub machine: Option<Site>,
    pub workspace: Site,
    pub state: SessionState,
    /// Why it failed, when it did.
    pub failure: Option<String>,
    pub running_subagents: usize,
    /// All its subagents, the running ones included.
    pub subagents: usize,
    /// When its question arrived: a later question has a higher value.
    /// `None` when unknown.
    pub asked_at: Option<u64>,
    /// Since when it waits for an answer, in Unix milliseconds, only when
    /// that is known.
    pub since: Option<u64>,
}

/// How many sessions there are in each state that has any. One whose
/// subagents work, works.
pub fn totals<K>(sessions: &[SessionEntry<K>]) -> BTreeMap<SessionState, usize> {
    let mut totals = BTreeMap::new();
    for session in sessions {
        let state = match session.state {
            SessionState::SubagentsWork => SessionState::Working,
            state => state,
        };
        *totals.entry(state).or_default() += 1;
    }
    totals
}

/// How long something waited at `now`, both in Unix milliseconds: a count
/// and the text of its unit. None under a minute.
pub fn waited(now: u64, since: u64) -> Option<(u64, &'static str)> {
    let minutes = now.saturating_sub(since) / 60_000;
    match minutes {
        0 => None,
        1..60 => Some((minutes, "command_center.waited.minutes")),
        60..1440 => Some((minutes / 60, "command_center.waited.hours")),
        _ => Some((minutes / 1440, "command_center.waited.days")),
    }
}

/// Adds to the name of every machine that shares it with another, and of
/// every workspace that shares it with another of its machine, the end of
/// where it is that no other has: `api (client-a)`, `box (me@studio)`.
/// `here` are the workspaces of this computer, also the ones with no session.
pub fn tell_apart<K>(sessions: &mut [SessionEntry<K>], here: &mut [Site]) {
    let machines = sessions.iter_mut().filter_map(|s| s.machine.as_mut());
    tell_sites_apart(machines.collect());
    let mut workspaces: BTreeMap<Option<String>, Vec<&mut Site>> = BTreeMap::new();
    workspaces.insert(None, here.iter_mut().collect());
    for session in sessions {
        let machine = session.machine.as_ref().map(|machine| machine.id.clone());
        let of_machine = workspaces.entry(machine).or_default();
        of_machine.push(&mut session.workspace);
    }
    workspaces.into_values().for_each(tell_sites_apart);
}

fn tell_sites_apart(sites: Vec<&mut Site>) {
    // Where each one called the same is, by its id.
    let mut called: HashMap<String, BTreeMap<String, String>> = HashMap::new();
    for site in &sites {
        let alike = called.entry(site.name.clone()).or_default();
        alike.insert(site.id.clone(), site.at.clone());
    }
    for site in sites {
        let alike = &called[&site.name];
        if alike.len() > 1 && !site.at.is_empty() {
            let others = alike.iter().filter(|(id, _)| **id != site.id);
            let others: Vec<&str> = others.map(|(_, at)| at.as_str()).collect();
            site.name = format!("{} ({})", site.name, own_end(&site.at, &others));
        }
    }
}

/// The shortest end of `at`, by its parts, that none of the `others` has;
/// all of it when there is none.
fn own_end<'a>(at: &'a str, others: &[&str]) -> &'a str {
    let ends = |at: &'a str| at.rmatch_indices('/').map(move |(ix, _)| &at[ix + 1..]);
    ends(at)
        .find(|end| {
            let has = |other: &&str| {
                let rest = other.strip_suffix(end);
                rest.is_some_and(|rest| rest.is_empty() || rest.ends_with('/'))
            };
            !end.is_empty() && !others.iter().any(has)
        })
        .unwrap_or(at)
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

    /// The session `key` exists no more: nothing is put off of it.
    pub fn forget(&mut self, key: &K) {
        self.put_off.retain(|waiting| waiting.key != *key);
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
struct Group<'a, K> {
    pub machine: Option<&'a Site>,
    pub workspace: &'a Site,
    /// The sessions that show their own card.
    pub open: Vec<&'a SessionEntry<K>>,
    /// The sessions behind the group's folded line.
    pub folded: Vec<&'a SessionEntry<K>>,
}

impl<K> Group<'_, K> {
    fn id(&self) -> GroupId {
        let machine = self.machine.map(|machine| machine.id.clone());
        (machine, self.workspace.id.clone())
    }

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
/// whose title has it, whatever its case and accents ([`plain`]), all of them
/// open; a blank one changes nothing. Of a
/// group that folds, `keep` says which ones are open (or not) whatever they
/// do.
fn groups<'a, K>(
    sessions: &'a [SessionEntry<K>],
    query: &str,
    keep: impl Fn(&SessionEntry<K>) -> Option<bool>,
) -> Vec<Group<'a, K>> {
    let query = plain(query.trim());
    let id = |machine: Option<&'a Site>| machine.map(|machine| machine.id.as_str());
    let mut groups: Vec<Group<'a, K>> = Vec::new();
    for session in sessions {
        if !query.is_empty() && !plain(&session.title).contains(&query) {
            continue;
        }
        let (machine, workspace) = (session.machine.as_ref(), &session.workspace);
        match groups
            .iter_mut()
            .find(|group| group.workspace.id == workspace.id && id(group.machine) == id(machine))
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
                    .partition(|session| keep(session).unwrap_or(!quiet(session.state)));
            }
        }
    }
    // By name as people read it; the id keeps apart two machines that have
    // the same one.
    groups.sort_by_cached_key(|group| {
        let machine = group.machine;
        machine.map(|machine| (machine.name.to_lowercase(), &machine.id))
    });
    groups
}

/// `text` as a search compares it: in lower case and with no accents, whether
/// they are part of a letter or a mark after it. Covers the Latin, Greek and
/// Cyrillic letters.
fn plain(text: &str) -> String {
    const LETTERS: &[(char, &str)] = &[
        ('a', "àáâãäåāăąǎạảấầẩẫậắằẳẵặ"),
        ('c', "çćĉċč"),
        ('d', "ď"),
        ('e', "èéêëēĕėęěẹẻẽếềểễệ"),
        ('g', "ĝğġģǧ"),
        ('h', "ĥ"),
        ('i', "ìíîïĩīĭįǐỉị"),
        ('j', "ĵ"),
        ('k', "ķ"),
        ('l', "ĺļľ"),
        ('n', "ñńņň"),
        ('o', "òóôõöōŏőơǒọỏốồổỗộớờởỡợ"),
        ('r', "ŕŗř"),
        ('s', "śŝşšș"),
        ('t', "ţťț"),
        ('u', "ùúûüũūŭůűųưǔụủứừửữự"),
        ('w', "ŵ"),
        ('y', "ýÿŷỳỵỷỹ"),
        ('z', "źżž"),
        ('α', "ά"),
        ('ε', "έ"),
        ('η', "ή"),
        ('ι', "ίϊΐ"),
        ('ο', "ό"),
        ('υ', "ύϋΰ"),
        ('ω', "ώ"),
        ('г', "ѓ"),
        ('е', "ёѐ"),
        ('и', "йѝ"),
        ('і', "ї"),
        ('к', "ќ"),
        ('у', "ў"),
    ];
    let marks = '\u{300}'..='\u{36f}';
    text.to_lowercase()
        .chars()
        .filter(|letter| !marks.contains(letter))
        .map(|letter| {
            let mut letters = LETTERS.iter().filter(|_| !letter.is_ascii());
            let found = letters.find(|(_, accented)| accented.contains(letter));
            found.map_or(letter, |(plain, _)| *plain)
        })
        .collect()
}

/// `text` in one line of at most `most` letters: what is over them is neither
/// drawn nor read out.
pub fn one_line(text: &str, most: usize) -> String {
    let words = text.split_whitespace().enumerate();
    let mut letters = words.flat_map(|(ix, word)| {
        let space = (ix > 0).then_some(' ');
        space.into_iter().chain(word.chars())
    });
    let mut line: String = letters.by_ref().take(most).collect();
    if letters.next().is_some() {
        line.push('…');
    }
    line
}

/// Whether nothing goes on in a session in this state, and it has no news.
fn quiet(state: SessionState) -> bool {
    use SessionState::{Asleep, Idle, Unopened};
    matches!(state, Idle | Unopened | Asleep)
}

/// `text` without its Markdown marks, to read it in a line. An underscore
/// inside a word is part of it.
pub fn without_marks(text: &str) -> String {
    use regex::Regex;
    use std::sync::LazyLock;
    static MARKS: LazyLock<[(Regex, &str); 6]> = LazyLock::new(|| {
        let new = |pattern| Regex::new(pattern).expect("a valid pattern");
        [
            // What begins a line, and the bars of a table.
            (new(r"(?m)^[ \t]*(?:(?:>|#{1,6}|[-*+])[ \t]+)+"), ""),
            (new(r"(?m)^[ \t]*\||\|[ \t]*$"), ""),
            (new(r"!?\[([^\]]*)\]\([^)]*\)"), "$1"),
            (new(r"\*\*|~~|`"), ""),
            (new(r"\*(\S(?:[^*\n]*\S)?)\*"), "$1"),
            (new(r"(^|[\s(])_(\S[^_\n]*)_($|[\s).,;:!?])"), "$1$2$3"),
        ]
    });
    // Fences, rules and the line under a table's head.
    static BARE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?m)^[ \t]*(?:```.*|~~~.*|[-*_|: \t]{3,})$").expect("a valid pattern")
    });
    let mut plain = BARE.replace_all(text, "").into_owned();
    for (mark, with) in MARKS.iter() {
        plain = mark.replace_all(&plain, *with).into_owned();
    }
    plain
}

/// The ids of a group's machine and workspace.
pub type GroupId = (Option<String>, String);

/// What a row of the map is about, to find it again once something changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Spot<K> {
    Machine(Option<String>),
    Workspace(GroupId),
    Session(K),
    /// The line of what a group folds.
    Folded(GroupId),
}

/// A row of the map, under the one it belongs to.
#[derive(Debug, PartialEq, Eq)]
pub struct Row<'a, K> {
    pub spot: Spot<K>,
    pub holds: Holds<'a, K>,
    /// Whether its machine has another workspace further down.
    pub machine_goes_on: bool,
    /// Whether its workspace has another row further down.
    pub group_goes_on: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Holds<'a, K> {
    /// A machine or a workspace (`None` is this computer), with how many
    /// sessions there are in it.
    Parent {
        site: Option<&'a Site>,
        sessions: usize,
    },
    Session(&'a SessionEntry<K>),
    /// How many sessions the line folds in each state, and whether they show
    /// under it now.
    Folded {
        counts: BTreeMap<SessionState, usize>,
        expanded: bool,
    },
}

/// What the user unfolded in the map, and what it last showed.
#[derive(Debug)]
pub struct Folds<K> {
    expanded: HashSet<GroupId>,
    every_subagent: HashSet<K>,
    /// The sessions that had a card, and whether it was over the group's
    /// line.
    shown: HashMap<K, bool>,
}

impl<K> Default for Folds<K> {
    fn default() -> Self {
        Self {
            expanded: HashSet::new(),
            every_subagent: HashSet::new(),
            shown: HashMap::new(),
        }
    }
}

impl<K: Clone + Eq + Hash> Folds<K> {
    /// Unfold or fold what `group` folds.
    pub fn toggle(&mut self, group: &GroupId) {
        if !self.expanded.remove(group) {
            self.expanded.insert(group.clone());
        }
    }

    /// Show every subagent of `key`, or a count of the ones over a few.
    pub fn toggle_subagents(&mut self, key: &K) {
        if !self.every_subagent.remove(key) {
            self.every_subagent.insert(key.clone());
        }
    }

    /// Whether the user unfolded what `group` folds.
    pub fn expanded(&self, group: &GroupId) -> bool {
        self.expanded.contains(group)
    }

    pub fn every_subagent(&self, key: &K) -> bool {
        self.every_subagent.contains(key)
    }

    /// The rows of the map of `sessions`, or of the ones a `query` finds. The
    /// `held` ones stay where they last were, over their group's line or
    /// under it, whatever they do; one that wasn't in sight gets there.
    pub fn rows<'a>(
        &mut self,
        sessions: &'a [SessionEntry<K>],
        query: &str,
        held: &[K],
    ) -> Vec<Row<'a, K>> {
        let groups = groups(sessions, query, |session| {
            held.contains(&session.key).then(|| {
                let under = self.shown.get(&session.key) == Some(&false);
                let machine = session.machine.as_ref().map(|machine| machine.id.clone());
                !(under && self.expanded(&(machine, session.workspace.id.clone())))
            })
        });
        let mut rows = Vec::new();
        let mut shown = HashMap::new();
        for (ix, group) in groups.iter().enumerate() {
            let id = group.id();
            let of_machine = |other: &&Group<K>| {
                other.machine.map(|machine| &machine.id) == group.machine.map(|m| &m.id)
            };
            let machine_goes_on = groups.get(ix + 1).is_some_and(|next| of_machine(&next));
            let count = |group: &Group<K>| group.open.len() + group.folded.len();
            if ix == 0 || !of_machine(&&groups[ix - 1]) {
                rows.push(Row {
                    spot: Spot::Machine(id.0.clone()),
                    holds: Holds::Parent {
                        site: group.machine,
                        sessions: groups.iter().filter(of_machine).map(count).sum(),
                    },
                    machine_goes_on: true,
                    group_goes_on: false,
                });
            }
            let mut row = |spot, holds| {
                rows.push(Row {
                    spot,
                    holds,
                    machine_goes_on,
                    group_goes_on: true,
                })
            };
            row(
                Spot::Workspace(id.clone()),
                Holds::Parent {
                    site: Some(group.workspace),
                    sessions: count(group),
                },
            );
            for session in &group.open {
                shown.insert(session.key.clone(), true);
                row(Spot::Session(session.key.clone()), Holds::Session(session));
            }
            if !group.folded.is_empty() {
                let expanded = self.expanded(&id);
                let counts = group.folded_counts();
                row(Spot::Folded(id), Holds::Folded { counts, expanded });
                for session in group.folded.iter().filter(|_| expanded) {
                    shown.insert(session.key.clone(), false);
                    row(Spot::Session(session.key.clone()), Holds::Session(session));
                }
            }
            if let Some(last) = rows.last_mut() {
                last.group_goes_on = false;
            }
        }
        // A search only looks: what was open before it is after it.
        if query.trim().is_empty() {
            self.shown = shown;
        }
        rows
    }
}

/// Which of a session's subagents show, by which ones are `running`: all of
/// them when they are few or the user wants `every` one, else the running
/// ones first, in their own order.
pub fn subagents_shown(running: &[bool], every: bool) -> Vec<usize> {
    let all = 0..running.len();
    if every || running.len() <= SUBAGENTS_SHOWN {
        return all.collect();
    }
    let mut shown: Vec<usize> = all.collect();
    shown.sort_by_key(|&ix| !running[ix]);
    shown.truncate(SUBAGENTS_SHOWN - 1);
    shown.sort_unstable();
    shown
}

/// How many lines `count` subagents take, the one that shows the rest or
/// hides them again included.
pub fn subagent_lines(count: usize, every: bool) -> usize {
    match count {
        ..=SUBAGENTS_SHOWN => count,
        _ if every => count + 1,
        _ => SUBAGENTS_SHOWN,
    }
}

/// The height of a session's card, by how many lines of text it has under its
/// name: none, one or two.
pub fn card_height(text: usize) -> f32 {
    CARD_HEAD
        + match text {
            0 => 0.,
            1 => CARD_TEXT - CARD_LINE,
            _ => CARD_TEXT,
        }
}

/// The height of a session's row: its card with its lines of `text`
/// ([`card_height`]), and the `lines` of its subagents, `beside` it or under
/// it.
pub fn session_height(text: usize, lines: usize, beside: bool) -> f32 {
    let card = card_height(text);
    let subagents = lines as f32 * SUBAGENT;
    CARD_GAP
        + if beside {
            card.max(subagents)
        } else {
            card + subagents
        }
}

/// The rows, by their `tops`, that show between `from` and `to`.
pub fn rows_in(tops: &[f32], from: f32, to: f32) -> Range<usize> {
    let first = tops.partition_point(|top| *top <= from);
    first.saturating_sub(1)..tops.partition_point(|top| *top < to)
}

/// How to keep a row `at` its place on screen once its top is at `top` of
/// the map: the blank room over the map, needed when there is nothing to
/// scroll back to, and how far to scroll.
pub fn keep_in_place(at: f32, top: f32) -> (f32, f32) {
    ((at - top).max(0.), (top - at).max(0.))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A machine or a workspace whose id is its name.
    fn site(name: &str) -> Site {
        Site {
            id: name.into(),
            name: name.into(),
            at: String::new(),
        }
    }

    fn session(key: u32, state: SessionState) -> SessionEntry<u32> {
        SessionEntry {
            key,
            title: format!("Session {key}"),
            machine: None,
            workspace: site("app"),
            state,
            failure: None,
            running_subagents: 0,
            subagents: 0,
            asked_at: None,
            since: None,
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
            machine: machine.map(site),
            workspace: site(workspace),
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

    /// The rows of a map, as `machine`, `machine/workspace`, `key` and
    /// `N folded` (`N unfolded` while they show).
    fn drawn(folds: &mut Folds<u32>, sessions: &[SessionEntry<u32>], held: &[u32]) -> Vec<String> {
        let rows = folds.rows(sessions, "", held);
        let name = |machine: &Option<String>| machine.clone().unwrap_or("here".into());
        rows.iter()
            .map(|row| match (&row.spot, &row.holds) {
                (Spot::Machine(machine), _) => name(machine),
                (Spot::Workspace((machine, workspace)), _) => {
                    format!("{}/{workspace}", name(machine))
                }
                (Spot::Session(key), _) => key.to_string(),
                (Spot::Folded(_), Holds::Folded { counts, expanded }) => {
                    let count: usize = counts.values().sum();
                    let word = if *expanded { "unfolded" } else { "folded" };
                    format!("{count} {word}")
                }
                (Spot::Folded(_), _) => unreachable!(),
            })
            .collect()
    }

    fn groups<'a>(sessions: &'a [SessionEntry<u32>], query: &str) -> Vec<Group<'a, u32>> {
        super::groups(sessions, query, |_| None)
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
        let of = |needs_you, running, failed, done, asleep, subagents| {
            [false, true].map(|message_waits| {
                session_state(
                    needs_you,
                    running,
                    failed,
                    done,
                    asleep,
                    subagents,
                    message_waits,
                )
            })
        };
        assert_eq!(of(true, true, true, true, true, 1), [NeedsYou; 2]);
        assert_eq!(of(false, true, true, true, true, 1), [Working; 2]);
        assert_eq!(of(false, false, true, true, true, 1), [Failed; 2]);
        let done = |running| of(false, false, false, true, true, running);
        assert_eq!(done(0), [DoneUnseen, Starting]);
        assert_eq!(
            done(1),
            [SubagentsWork; 2],
            "its turn is over, not its work"
        );
        assert_eq!(of(false, false, false, false, true, 0), [Asleep, Starting]);
        let quiet = |running| of(false, false, false, false, false, running);
        assert_eq!((quiet(0), quiet(2)), ([Idle, Starting], [SubagentsWork; 2]));
    }

    #[test]
    fn two_places_with_one_name_say_what_tells_them_apart() {
        let machine = |name: &str, at: &str| Site {
            id: at.into(),
            name: name.into(),
            at: at.into(),
        };
        let folder = |path: &str| Site::folder(path.into(), "api".into(), path);
        let on = |machine: &Site, workspace: Site| SessionEntry {
            machine: Some(machine.clone()),
            workspace,
            ..session(0, SessionState::Idle)
        };
        let (one, two) = (machine("box", "ssh://me@a"), machine("box", "ssh://me@b"));
        let other = machine("studio", "ssh://me@c");
        let mut sessions = [
            on(&one, folder("/srv/a/web/api")),
            on(&one, folder("/srv/b/web/api")),
            on(&one, folder("/srv/c/api")),
            on(&one, folder("/api")),
            on(&one, folder("/srv/c/api")),
            // Alone in its machine.
            on(&two, folder("C:\\work\\api")),
            on(&other, site("Other folders")),
        ];
        tell_apart(&mut sessions, &mut []);
        let names = sessions.each_ref().map(|session| {
            let machine = session.machine.as_ref().unwrap();
            (machine.name.as_str(), session.workspace.name.as_str())
        });
        assert_eq!(
            names,
            [
                ("box (me@a)", "api (a/web)"),
                ("box (me@a)", "api (b/web)"),
                ("box (me@a)", "api (c)"),
                ("box (me@a)", "api (/)"),
                ("box (me@a)", "api (c)"),
                ("box (me@b)", "api"),
                ("studio", "Other folders"),
            ]
        );
        // Each one is its own group, and folds by itself.
        let groups = groups(&sessions, "");
        assert_eq!(groups.len(), 6);
        assert_eq!(groups[2].open.len(), 2);
    }

    #[test]
    fn groups_with_one_name_fold_apart() {
        let api = |id: &str| Site {
            id: id.into(),
            ..site("api")
        };
        let sessions: Vec<_> = (0..8)
            .map(|key| SessionEntry {
                workspace: api(if key < 4 { "one" } else { "two" }),
                ..session(key, SessionState::Idle)
            })
            .collect();
        let mut folds = Folds::default();
        folds.toggle(&(None, "two".into()));
        assert_eq!(
            drawn(&mut folds, &sessions, &[]),
            [
                "here",
                "here/one",
                "4 folded",
                "here/two",
                "4 unfolded",
                "4",
                "5",
                "6",
                "7"
            ]
        );
    }

    #[test]
    fn a_line_is_cut_by_its_letters() {
        assert_eq!(one_line("  two\n\n words ", 9), "two words");
        assert_eq!(one_line("two words", 5), "two w…");
        assert_eq!(one_line("漢字漢字", 3), "漢字漢…");
        assert_eq!(one_line(" ", 3), "");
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

    /// Its tab got built: it is the same session under another key.
    #[test]
    fn a_session_keeps_its_place_under_its_new_key() {
        let sessions = [asking(1, Some(10)), asking(2, Some(20))];
        let mut list = for_you(&sessions);
        list.later(&1);
        list.rekey(&1, &9);
        assert_eq!(order(&list), [2, 9]);
        assert_eq!(list.put_off().collect::<Vec<_>>(), [&9]);
        let built = [asking(9, Some(10)), sessions[1].clone()];
        list.update(&built);
        assert_eq!(order(&list), [2, 9]);
        list.forget(&9);
        list.update(&built);
        assert_eq!(order(&list), [9, 2]);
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
        let group = |machine: Option<&str>, workspace: &str, open: &[usize]| {
            let first = &sessions[open[0]];
            assert_eq!(first.machine, machine.map(site));
            assert_eq!(first.workspace, site(workspace));
            Group {
                machine: first.machine.as_ref(),
                workspace: &first.workspace,
                open: open.iter().map(|&ix| &sessions[ix]).collect(),
                folded: Vec::new(),
            }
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
        assert_eq!(folds(&sessions, ""), [(vec![2, 3, 4, 5, 7], vec![1, 6, 8])]);
        assert_eq!(
            groups(&sessions, "")[0].folded_counts(),
            BTreeMap::from([(Idle, 2), (Asleep, 1)])
        );
        assert_eq!(
            totals(&sessions),
            BTreeMap::from([
                (NeedsYou, 1),
                (Failed, 1),
                (Working, 2),
                (DoneUnseen, 1),
                (Idle, 2),
                (Asleep, 1)
            ])
        );
    }

    #[test]
    fn a_wait_is_told_in_its_largest_unit() {
        let minute = 60_000;
        let after = |minutes| waited(minutes * minute + 7, 7).map(|(count, _)| count);
        assert_eq!(waited(7 + minute - 1, 7), None);
        assert_eq!(waited(0, 7), None, "a clock that is behind");
        assert_eq!([1, 59, 60, 1439].map(after), [1, 59, 1, 23].map(Some));
        assert_eq!(
            waited(3 * 1440 * minute, 0),
            Some((3, "command_center.waited.days"))
        );
    }

    #[test]
    fn a_text_loses_its_markdown_marks() {
        for (text, plain) in [
            ("# Done", "Done"),
            ("> - **All** of `a_b.rs`", "All of a_b.rs"),
            ("*one* and _two_, ~~three~~", "one and two, three"),
            (
                "2 * 3 * 4, a_b_c and 1. first",
                "2 * 3 * 4, a_b_c and 1. first",
            ),
            ("[the guide](https://a.b/c_d) ![x](y)", "the guide x"),
            ("```sh\ncargo test\n```\n\n---\nend", "cargo test end"),
            ("| a | b |\n|---|---|\n| 1 | 2 |", "a | b 1 | 2"),
        ] {
            assert_eq!(one_line(&without_marks(text), 99), plain);
        }
    }

    #[test]
    fn a_group_of_three_folds_nothing_and_one_of_four_does() {
        let sessions = [1, 2, 3, 4].map(|key| session(key, SessionState::Idle));
        assert_eq!(folds(&sessions[..3], ""), [(vec![1, 2, 3], vec![])]);
        assert_eq!(folds(&sessions, ""), [(vec![], vec![1, 2, 3, 4])]);
    }

    fn app() -> GroupId {
        (None, "app".into())
    }

    #[test]
    fn the_map_goes_from_machines_to_workspaces_to_sessions() {
        let sessions = [
            at(1, Some("box"), "web"),
            at(2, None, "app"),
            at(3, None, "web"),
            at(4, None, "app"),
        ];
        let mut folds = Folds::default();
        assert_eq!(
            drawn(&mut folds, &sessions, &[]),
            [
                "here", "here/app", "2", "4", "here/web", "3", "box", "box/web", "1"
            ]
        );
        // Each line goes on only to what hangs from the same parent.
        let rows = folds.rows(&sessions, "", &[]);
        let goes_on = |ix: usize| (rows[ix].machine_goes_on, rows[ix].group_goes_on);
        assert_eq!(goes_on(0), (true, false), "here, to its workspaces");
        assert_eq!(goes_on(1), (true, true), "here/app");
        assert_eq!(goes_on(2), (true, true), "2, to 4");
        assert_eq!(goes_on(3), (true, false), "4, the last one of here/app");
        assert_eq!(goes_on(4), (false, true), "here/web, the last one of here");
        assert_eq!(goes_on(5), (false, false), "3");
        let app = site("app");
        let holds = |site, sessions| Holds::Parent { site, sessions };
        assert_eq!(rows[0].holds, holds(None, 3));
        assert_eq!(rows[1].holds, holds(Some(&app), 2));
        assert!(folds.rows(&[], "", &[]).is_empty(), "no empty map");
    }

    #[test]
    fn what_folds_unfolds_under_its_line_and_stays_so() {
        let mut sessions = [1, 2, 3, 4, 5].map(|key| session(key, SessionState::Idle));
        sessions[2].state = SessionState::Failed;
        let mut folds = Folds::default();
        let folded = ["here", "here/app", "3", "4 folded"];
        assert_eq!(drawn(&mut folds, &sessions, &[]), folded);
        folds.toggle(&app());
        let unfolded = ["here", "here/app", "3", "4 unfolded", "1", "2", "4", "5"];
        assert_eq!(drawn(&mut folds, &sessions, &[]), unfolded);
        // Also after a search, and with none to fold for a while.
        assert_eq!(folds.rows(&sessions, "session 4", &[]).len(), 3);
        drawn(&mut folds, &sessions[..2], &[]);
        assert_eq!(drawn(&mut folds, &sessions, &[]), unfolded);
        folds.toggle(&app());
        assert_eq!(drawn(&mut folds, &sessions, &[]), folded);
    }

    #[test]
    fn the_chosen_one_and_the_one_under_the_pointer_neither_fold_nor_unfold() {
        let mut sessions = [1, 2, 3, 4, 5].map(|key| session(key, SessionState::Idle));
        sessions[0].state = SessionState::NeedsYou;
        sessions[1].state = SessionState::NeedsYou;
        let mut folds = Folds::default();
        let before = ["here", "here/app", "1", "2", "3 folded"];
        assert_eq!(drawn(&mut folds, &sessions, &[]), before);
        // Answered, they fold, except the ones held.
        sessions[0].state = SessionState::Idle;
        sessions[1].state = SessionState::Idle;
        assert_eq!(drawn(&mut folds, &sessions, &[1, 2]), before);
        assert_eq!(
            drawn(&mut folds, &sessions, &[2]),
            ["here", "here/app", "2", "4 folded"]
        );
        // Unfolded, a held one that needs the user stays under the line.
        folds.toggle(&app());
        let unfolded = ["here", "here/app", "2", "4 unfolded", "1", "3", "4", "5"];
        assert_eq!(drawn(&mut folds, &sessions, &[2]), unfolded);
        sessions[3].state = SessionState::NeedsYou;
        assert_eq!(drawn(&mut folds, &sessions, &[2, 4]), unfolded);
        // A search shows it over no line, and leaves it where it was.
        folds.rows(&sessions, "session 4", &[2, 4]);
        assert_eq!(drawn(&mut folds, &sessions, &[2, 4]), unfolded);
        assert_eq!(
            drawn(&mut folds, &sessions, &[2]),
            ["here", "here/app", "2", "4", "3 unfolded", "1", "3", "5"]
        );
        // Folding the group, or choosing it from elsewhere, leaves it in sight.
        folds.toggle(&app());
        assert_eq!(
            drawn(&mut folds, &sessions, &[5]),
            ["here", "here/app", "4", "5", "3 folded"]
        );
    }

    #[test]
    fn many_subagents_shrink_to_the_running_ones_and_a_count() {
        assert_eq!(subagents_shown(&[false; 4], false), [0, 1, 2, 3]);
        assert_eq!(subagent_lines(4, false), 4);
        // In their own order, the ones at work first to stay.
        let running = [false, false, false, true, false, true];
        assert_eq!(subagents_shown(&running, false), [0, 3, 5]);
        assert_eq!(subagents_shown(&[true; 9], false), [0, 1, 2]);
        assert_eq!(subagent_lines(6, false), 4, "three and the count");
        assert_eq!(subagents_shown(&running, true), [0, 1, 2, 3, 4, 5]);
        assert_eq!(subagent_lines(6, true), 7, "and the way back");
        assert_eq!(subagent_lines(0, false), 0);

        let mut folds = Folds::default();
        assert!(!folds.every_subagent(&1));
        folds.toggle_subagents(&1);
        assert!(folds.every_subagent(&1) && !folds.every_subagent(&2));
        folds.toggle_subagents(&1);
        assert!(!folds.every_subagent(&1));
    }

    #[test]
    fn a_card_is_as_tall_as_what_it_shows() {
        let [bare, line, says] = [0, 1, 2].map(|text| session_height(text, 0, true));
        assert_eq!(says - bare, CARD_TEXT);
        assert_eq!(says - line, CARD_LINE);
        // Beside it, the subagents take room only past its own height.
        assert_eq!(session_height(2, 1, true), says);
        assert_eq!(session_height(2, 9, true), 9. * SUBAGENT + CARD_GAP);
        assert_eq!(session_height(2, 2, false), says + 2. * SUBAGENT);
    }

    #[test]
    fn only_the_rows_in_sight_are_drawn() {
        let tops = [0., 30., 60., 160., 260.];
        assert_eq!(rows_in(&tops, 0., 100.), 0..3);
        assert_eq!(
            rows_in(&tops, 100., 200.),
            2..4,
            "the one cut at the top too"
        );
        assert_eq!(rows_in(&tops, 900., 990.), 4..5);
        assert_eq!(rows_in(&[], 0., 100.), 0..0);
    }

    #[test]
    fn a_row_stays_where_it_was_on_screen() {
        // A card opened above it: scroll past the new card.
        assert_eq!(keep_in_place(120., 200.), (0., 80.));
        // One closed above it, with nothing left to scroll back: room on top.
        assert_eq!(keep_in_place(120., 40.), (80., 0.));
        assert_eq!(keep_in_place(-10., 40.), (0., 50.));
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
        for query in ["  íCONO ", "icono", "I\u{301}cono"] {
            assert_eq!(folds(&sessions, query), [(vec![1, 2, 3, 4], vec![])]);
        }
        assert_eq!(folds(&sessions, "nothing"), []);
        // Only the title counts, not the workspace.
        assert_eq!(folds(&sessions, "web"), []);
        let unfiltered = [(vec![], vec![1, 2, 3, 4, 5, 6]), (vec![7], vec![])];
        assert_eq!(folds(&sessions, ""), unfiltered);
        assert_eq!(folds(&sessions, "  "), unfiltered);
    }
}
