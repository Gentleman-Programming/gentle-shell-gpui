//! The Command center's model: every open session and its state, the ordered
//! list of the ones that need the user, and the map: a box per machine with
//! its open sessions as cards, what it folds, and where each thing goes.

use crate::tab_attention::{RowStatus, TabStatus, row_status};
use crate::tools::TodoTask;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::Hash;
use std::ops::Range;

/// The option Gentle Shell's questions end with (`CUSTOM_ROW_LABEL` in its
/// `questionnaire/schema.ts`): chosen, it asks for the user's own words.
pub const OWN_WORDS: &str = "Type something.";

/// The context panel's width beside the map, in px at 100 %.
pub const PANEL_WIDTH: f32 = 400.;

/// The least width that leaves the map a box with its cards.
const MAP_MIN_WIDTH: f32 = 480.;

/// Whether the context panel fits beside the map in a screen `width` px wide
/// at 100 %; else they share one column.
pub fn panel_beside(width: f32) -> bool {
    width >= PANEL_WIDTH + MAP_MIN_WIDTH
}

/// The cards side by side in a box at most, and how many rows of them it may
/// take before the sessions that need nobody fold.
const COLUMNS_MOST: usize = 3;
const ROWS_MOST: usize = 2;

/// The map's measures, px at 100 %. Where everything goes is known without
/// drawing it, so only what is in sight is.
///
/// A card is as wide as this at least; between two there is room for what one
/// session tells the other.
const CARD_MIN_WIDTH: f32 = 184.;
const COLUMN_GAP: f32 = 54.;
const ROW_GAP: f32 = 16.;
/// The room on the left for the line that joins the message with each box.
pub const SPINE: f32 = 27.;
const BOX_GAP: f32 = 27.;
const BOX_PAD: f32 = 12.;
/// A box's top, with its machine's name.
pub const BOX_HEAD: f32 = 44.;
const FOLD_GAP: f32 = 8.;
const FOLD_LINE: f32 = 24.;
const PILL: f32 = 28.;
const PILL_GAP: f32 = 6.;
const PILL_MIN_WIDTH: f32 = 170.;
/// A session's card: its name over its project and state, and what its tasks
/// add under them.
pub const CARD_HEAD: f32 = 52.;
pub const CARD_TASKS: f32 = 32.;
/// What hangs from it: a card for each subagent and the line that shows the
/// rest, how far under the one before, and how far in they and the line that
/// joins them to their session are.
const SUBAGENT: f32 = 44.;
const MORE: f32 = 24.;
const HANG_GAP: f32 = 8.;
const HANG_IN: f32 = 26.;
const HANG_LINE: f32 = 13.;
/// How round that line turns to each one.
pub const HANG_TURN: f32 = 7.;

/// A session shows this many subagents before the rest are a count.
const SUBAGENTS_SHOWN: usize = 3;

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
    /// A machine's system as Rust names it (`"linux"`), when known.
    pub os: Option<String>,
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
            os: None,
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
pub fn totals<'a, K: 'a>(
    sessions: impl IntoIterator<Item = &'a SessionEntry<K>>,
) -> BTreeMap<SessionState, usize> {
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

/// A machine and its sessions, as the map shows them.
#[derive(Debug, PartialEq, Eq)]
pub struct MachineBox<'a, K> {
    /// The machine; `None` is this computer.
    pub site: Option<&'a Site>,
    /// How many sessions it has, or how many of them a search finds.
    pub sessions: usize,
    /// The cards, row after row. A blank keeps the others in their place.
    pub cards: Vec<Option<&'a SessionEntry<K>>>,
    /// How many sessions its line folds in each state, and whether they show
    /// under it now, as `pills`.
    pub folded: BTreeMap<SessionState, usize>,
    pub expanded: bool,
    pub pills: Vec<Option<&'a SessionEntry<K>>>,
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

/// Something of the map, to find it again once something changed. A machine
/// goes by its id; `None` is this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Spot<K> {
    Machine(Option<String>),
    Session(K),
    /// The line of what a machine folds.
    Folded(Option<String>),
}

/// What the user unfolded in the map, and where it last showed each session.
#[derive(Debug)]
pub struct Folds<K> {
    expanded: HashSet<Option<String>>,
    every_subagent: HashSet<K>,
    slots: HashMap<Option<String>, Slots<K>>,
}

/// The sessions of a machine in the order they show.
#[derive(Debug)]
struct Slots<K> {
    cards: Vec<Option<K>>,
    pills: Vec<Option<K>>,
}

impl<K> Default for Slots<K> {
    fn default() -> Self {
        Self {
            cards: Vec::new(),
            pills: Vec::new(),
        }
    }
}

impl<K> Default for Folds<K> {
    fn default() -> Self {
        Self {
            expanded: HashSet::new(),
            every_subagent: HashSet::new(),
            slots: HashMap::new(),
        }
    }
}

impl<K: Clone + Eq + Hash> Folds<K> {
    /// Unfold or fold what `machine` folds.
    pub fn toggle(&mut self, machine: &Option<String>) {
        if !self.expanded.remove(machine) {
            self.expanded.insert(machine.clone());
        }
    }

    /// Show every subagent of `key`, or a count of the ones over a few.
    pub fn toggle_subagents(&mut self, key: &K) {
        if !self.every_subagent.remove(key) {
            self.every_subagent.insert(key.clone());
        }
    }

    /// Whether the user unfolded what `machine` folds.
    pub fn expanded(&self, machine: &Option<String>) -> bool {
        self.expanded.contains(machine)
    }

    pub fn every_subagent(&self, key: &K) -> bool {
        self.every_subagent.contains(key)
    }

    /// The boxes of the map, with `columns` cards side by side: this computer
    /// first, then the machines by name. The sessions that need the user,
    /// failed or are `chosen` have a card; the ones at work or finished
    /// unseen too, while they fit in two rows, the ones there already first;
    /// the quiet ones fold. A `held` one stays where it is, card or pill,
    /// whatever it does, and so do the others of its box: the place one
    /// leaves goes to the next one that comes, or closes once none is held.
    ///
    /// A `query` shows the sessions whose title has it as cards, and nothing
    /// else; it leaves the map as it was. A blank one is none.
    pub fn boxes<'a>(
        &mut self,
        sessions: &'a [SessionEntry<K>],
        query: &str,
        columns: usize,
        chosen: Option<&K>,
        held: &[K],
    ) -> Vec<MachineBox<'a, K>> {
        let query = plain(query.trim());
        let mut machines: Vec<(Option<&Site>, Vec<&SessionEntry<K>>)> = Vec::new();
        for session in sessions {
            if !query.is_empty() && !plain(&session.title).contains(&query) {
                continue;
            }
            let site = session.machine.as_ref();
            let id = site.map(|site| &site.id);
            match machines
                .iter_mut()
                .find(|(other, _)| other.map(|site| &site.id) == id)
            {
                Some((_, sessions)) => sessions.push(session),
                None => machines.push((site, vec![session])),
            }
        }
        // By name as people read it; the id keeps apart two machines that
        // have the same one.
        machines
            .sort_by_cached_key(|(site, _)| site.map(|site| (site.name.to_lowercase(), &site.id)));
        let boxes = machines.into_iter().map(|(site, sessions)| {
            if query.is_empty() {
                return self.machine_box(site, sessions, columns, chosen, held);
            }
            MachineBox {
                site,
                sessions: sessions.len(),
                cards: sessions.into_iter().map(Some).collect(),
                folded: BTreeMap::new(),
                expanded: false,
                pills: Vec::new(),
            }
        });
        boxes.collect()
    }

    fn machine_box<'a>(
        &mut self,
        site: Option<&'a Site>,
        sessions: Vec<&'a SessionEntry<K>>,
        columns: usize,
        chosen: Option<&K>,
        held: &[K],
    ) -> MachineBox<'a, K> {
        let id = site.map(|site| site.id.clone());
        let expanded = self.expanded.contains(&id);
        let slots = self.slots.entry(id).or_default();
        let count = sessions.len();
        let slot = |slots: &[Option<K>], key: &K| {
            let mut slots = slots.iter();
            slots.position(|slot| slot.as_ref() == Some(key))
        };
        let (mut cards, mut alone, mut folded) = (Vec::new(), Vec::new(), Vec::new());
        for (ix, session) in sessions.into_iter().enumerate() {
            let key = &session.key;
            let stays = |slots: &[Option<K>]| held.contains(key) && slot(slots, key).is_some();
            if stays(&slots.pills) {
                folded.push(session);
            } else if chosen == Some(key)
                || matches!(session.state, SessionState::NeedsYou | SessionState::Failed)
                || stays(&slots.cards)
            {
                cards.push((ix, session));
            } else if quiet(session.state) {
                folded.push(session);
            } else {
                alone.push((ix, session));
            }
        }
        alone.sort_by_cached_key(|(_, session)| {
            let place = slot(&slots.cards, &session.key);
            place.unwrap_or(usize::MAX)
        });
        let room = (ROWS_MOST * columns).saturating_sub(cards.len());
        let past = alone.split_off(room.min(alone.len()));
        folded.extend(past.into_iter().map(|(_, session)| session));
        folded.sort_by_key(|session| session.state);
        cards.extend(alone);
        // The new ones come in the order the app has them.
        cards.sort_by_key(|(ix, _)| *ix);
        let cards = cards.into_iter().map(|(_, session)| session).collect();
        let counts = totals(folded.iter().copied());
        // Folded, they lose their places.
        if !expanded {
            folded.clear();
        }
        MachineBox {
            site,
            sessions: count,
            cards: settle(&mut slots.cards, cards, held),
            folded: counts,
            expanded,
            pills: settle(&mut slots.pills, folded, held),
        }
    }
}

/// Gives each of `sessions` its place: the one it had in `slots`; else the
/// first one free, or the end. A place nobody takes closes, unless one of
/// them is `held`.
fn settle<'a, K: Clone + Eq + Hash>(
    slots: &mut Vec<Option<K>>,
    sessions: Vec<&'a SessionEntry<K>>,
    held: &[K],
) -> Vec<Option<&'a SessionEntry<K>>> {
    let mut places: HashMap<&K, usize> = HashMap::new();
    for (place, key) in slots.iter().enumerate() {
        places.extend(key.as_ref().map(|key| (key, place)));
    }
    let mut settled = vec![None; slots.len()];
    let mut new = Vec::new();
    for session in sessions {
        match places.get(&session.key) {
            Some(place) => settled[*place] = Some(session),
            None => new.push(session),
        }
    }
    let mut new = new.into_iter();
    for free in settled.iter_mut().filter(|slot| slot.is_none()) {
        *free = new.next();
    }
    settled.extend(new.map(Some));
    let is_held = |slot: &Option<&SessionEntry<K>>| slot.is_some_and(|s| held.contains(&s.key));
    if settled.iter().any(is_held) {
        let last = settled.iter().rposition(Option::is_some);
        settled.truncate(last.map_or(0, |last| last + 1));
    } else {
        settled.retain(Option::is_some);
    }
    let keys = settled.iter();
    *slots = keys
        .map(|slot| slot.map(|session| session.key.clone()))
        .collect();
    settled
}

/// Where something goes, px at 100 %.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Place {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

/// Something the map shows, and where.
#[derive(Debug, PartialEq)]
pub struct Item<'a, K> {
    pub spot: Spot<K>,
    pub holds: Holds<'a, K>,
    pub place: Place,
    /// How far under `place` what hangs from it goes.
    pub hangs: f32,
}

/// What a session's card has besides its name and its state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Carries {
    /// It has a list of tasks.
    pub tasks: bool,
    /// The [`subagent_lines`] that hang from it, and whether the last one
    /// [`subagents_fold`].
    pub lines: usize,
    pub folds: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Holds<'a, K> {
    /// A box's head: its machine (`None` is this computer) and how many
    /// sessions there are in it.
    Machine {
        site: Option<&'a Site>,
        sessions: usize,
    },
    Card(&'a SessionEntry<K>),
    Folded {
        counts: BTreeMap<SessionState, usize>,
        expanded: bool,
    },
    Pill(&'a SessionEntry<K>),
}

/// The map as laid out: what it shows, from top to bottom and from left to
/// right, the boxes behind it and how tall it all is.
#[derive(Debug, PartialEq)]
pub struct Layout<'a, K> {
    pub items: Vec<Item<'a, K>>,
    pub boxes: Vec<Place>,
    pub height: f32,
}

/// How many cards go side by side in a map this wide.
pub fn columns(width: f32) -> usize {
    let room = width - SPINE - 2. * BOX_PAD;
    across(room, CARD_MIN_WIDTH, COLUMN_GAP).min(COLUMNS_MOST)
}

/// How many things at least `least` wide go side by side, `gap` apart.
fn across(room: f32, least: f32, gap: f32) -> usize {
    (((room + gap) / (least + gap)) as usize).max(1)
}

/// Puts the `boxes` in a map `width` wide, one under the other. The cards of
/// a row are as tall as the tallest one, so what hangs from them, by what each
/// one `carries`, starts at the same height.
pub fn lay_out<'a, K: Clone>(
    boxes: &[MachineBox<'a, K>],
    width: f32,
    carries: impl Fn(&SessionEntry<K>) -> Carries,
) -> Layout<'a, K> {
    let columns = columns(width);
    let left = if columns > 1 { SPINE } else { 0. };
    let (inside, room) = (left + BOX_PAD, width - left - 2. * BOX_PAD);
    // The `ix`th of `count` things side by side.
    let cell = |ix: usize, count: usize, gap: f32, top: f32, height: f32| {
        let width = (room - (count - 1) as f32 * gap) / count as f32;
        Place {
            left: inside + ix as f32 * (width + gap),
            top,
            width,
            height,
        }
    };
    let mut map = Layout {
        items: Vec::new(),
        boxes: Vec::new(),
        height: 0.,
    };
    let mut top = 0.;
    for machine in boxes {
        let id = machine.site.map(|site| site.id.clone());
        let from = top;
        map.items.push(Item {
            spot: Spot::Machine(id.clone()),
            holds: Holds::Machine {
                site: machine.site,
                sessions: machine.sessions,
            },
            place: cell(0, 1, 0., top, BOX_HEAD),
            hangs: 0.,
        });
        top += BOX_HEAD;
        for (row, cards) in machine.cards.chunks(columns).enumerate() {
            if row > 0 {
                top += ROW_GAP;
            }
            let sessions = cards.iter().enumerate();
            let sessions =
                sessions.filter_map(|(ix, card)| Some((ix, (*card)?, carries((*card)?))));
            let sessions: Vec<_> = sessions.collect();
            let tasks = sessions.iter().any(|(.., carries)| carries.tasks);
            let height = CARD_HEAD + if tasks { CARD_TASKS } else { 0. };
            let mut under: f32 = 0.;
            for (ix, session, carries) in sessions {
                let hangs = hanging(carries);
                under = under.max(hangs);
                map.items.push(Item {
                    spot: Spot::Session(session.key.clone()),
                    holds: Holds::Card(session),
                    place: cell(ix, columns, COLUMN_GAP, top, height),
                    hangs,
                });
            }
            top += height + under;
        }
        if !machine.folded.is_empty() {
            if !machine.cards.is_empty() {
                top += FOLD_GAP;
            }
            map.items.push(Item {
                spot: Spot::Folded(id),
                holds: Holds::Folded {
                    counts: machine.folded.clone(),
                    expanded: machine.expanded,
                },
                place: cell(0, 1, 0., top, FOLD_LINE),
                hangs: 0.,
            });
            top += FOLD_LINE;
        }
        let pills_across = across(room, PILL_MIN_WIDTH, PILL_GAP);
        for pills in machine.pills.chunks(pills_across) {
            top += PILL_GAP;
            for (ix, pill) in pills.iter().enumerate() {
                map.items.extend(pill.map(|session| Item {
                    spot: Spot::Session(session.key.clone()),
                    holds: Holds::Pill(session),
                    place: cell(ix, pills_across, PILL_GAP, top, PILL),
                    hangs: 0.,
                }));
            }
            top += PILL;
        }
        top += BOX_PAD;
        map.boxes.push(Place {
            left,
            top: from,
            width: width - left,
            height: top - from,
        });
        map.height = top;
        top += BOX_GAP;
    }
    map
}

/// Of `places`, in reading order, the one under `from` or over it: the
/// nearest one of the next row that way.
pub fn next_row(places: &[Place], from: usize, down: bool) -> Option<usize> {
    let at = places[from];
    let rows = places.iter().enumerate();
    let rows = rows.filter(|(_, place)| match down {
        true => place.top > at.top,
        false => place.top < at.top,
    });
    let tops = rows.clone().map(|(_, place)| place.top);
    let row = tops.reduce(if down { f32::min } else { f32::max })?;
    let far = |place: &Place| (place.left - at.left).abs();
    rows.filter(|(_, place)| place.top == row)
        .min_by(|(_, one), (_, other)| far(one).total_cmp(&far(other)))
        .map(|(ix, _)| ix)
}

/// Which of a session's subagents show, by which ones `matter` first (they
/// work, ask or failed): all of them when they are few or the user wants
/// `every` one, else a few, in their own order.
pub fn subagents_shown(matter: &[bool], every: bool) -> Vec<usize> {
    let mut shown: Vec<usize> = (0..matter.len()).collect();
    if !every {
        shown.sort_by_key(|&ix| !matter[ix]);
        shown.truncate(SUBAGENTS_SHOWN);
        shown.sort_unstable();
    }
    shown
}

/// How many lines `count` subagents take, the one that shows the rest or
/// hides them again included.
pub fn subagent_lines(count: usize, every: bool) -> usize {
    match count {
        ..=SUBAGENTS_SHOWN => count,
        _ if every => count + 1,
        _ => SUBAGENTS_SHOWN + 1,
    }
}

/// Whether the last of those lines shows the rest or hides them again.
pub fn subagents_fold(count: usize) -> bool {
    count > SUBAGENTS_SHOWN
}

/// What a session's subagents are called: the agent they run, and a number
/// that tells apart the ones that run the same, in the order they were
/// launched. It never changes and is never used again, whichever of them go.
#[derive(Debug, Default)]
pub struct AgentNumbers {
    /// The ones heard of, by id: their place among all, and their number.
    launched: HashMap<String, (usize, usize)>,
    /// How many ran each agent.
    agents: HashMap<String, usize>,
}

/// What Gentle Shell's own agents have before their job.
const OWN_AGENT: &str = "gentle-ai-";

/// What people call an `agent`: `Worker` for `gentle-ai-worker`.
fn agent_name(agent: &str) -> String {
    let job = agent.strip_prefix(OWN_AGENT);
    let name = job.filter(|job| !job.is_empty()).unwrap_or(agent);
    let mut letters = name.chars();
    let first = letters.next().into_iter().flat_map(char::to_uppercase);
    first.chain(letters).collect()
}

impl AgentNumbers {
    /// The subagents listed now: id, agent, and when each was launched, if
    /// that is known.
    pub fn see<'a>(&mut self, listed: impl IntoIterator<Item = (&'a str, &'a str, Option<u64>)>) {
        let mut listed: Vec<_> = listed.into_iter().collect();
        listed.sort_by_key(|(.., launched)| launched.unwrap_or(u64::MAX));
        for (id, agent, _) in listed {
            let place = self.launched.len();
            if !self.launched.contains_key(id) {
                let count = self.agents.entry(agent.to_string()).or_default();
                *count += 1;
                self.launched.insert(id.to_string(), (place, *count));
            }
        }
    }

    /// The place of the subagent `id` among all of them, as launched.
    pub fn place(&self, id: &str) -> usize {
        self.launched
            .get(id)
            .map_or(usize::MAX, |(place, _)| *place)
    }

    /// What people read of the subagent `id`, which runs `agent`: `Worker 2`.
    /// An agent of the user's that would read as another one says which it is:
    /// `Worker 2 (worker)`.
    pub fn name(&self, id: &str, agent: &str) -> String {
        let name = agent_name(agent);
        let mut others = self.agents.keys().filter(|other| *other != agent);
        let alike = !agent.starts_with(OWN_AGENT) && others.any(|other| agent_name(other) == name);
        let name = self.numbered(id, agent, name);
        if alike {
            format!("{name} ({agent})")
        } else {
            name
        }
    }

    /// The `agent` as its session knows it: `gentle-ai-worker 2`.
    pub fn real_name(&self, id: &str, agent: &str) -> String {
        self.numbered(id, agent, agent.to_string())
    }

    /// `name` with the number of `id`, once more than one ran `agent`.
    fn numbered(&self, id: &str, agent: &str, name: String) -> String {
        match self.launched.get(id) {
            Some((_, number)) if self.agents.get(agent).is_some_and(|count| *count > 1) => {
                format!("{name} {number}")
            }
            _ => name,
        }
    }
}

/// The room what hangs from a card takes under it.
fn hanging(carries: Carries) -> f32 {
    let last = carries.lines.checked_sub(1);
    last.map_or(0., |last| {
        let last = subagent_place(Place::default(), last, carries.folds);
        last.top + last.height
    })
}

/// Where a line of its subagents goes under the card at `card`: a card of its
/// own, or the line that `folds` them.
pub fn subagent_place(card: Place, line: usize, folds: bool) -> Place {
    Place {
        left: card.left + HANG_IN,
        top: card.top + card.height + HANG_GAP + line as f32 * (SUBAGENT + HANG_GAP),
        width: card.width - HANG_IN,
        height: if folds { MORE } else { SUBAGENT },
    }
}

/// The way from the card at `card` to that line of its subagents: down the
/// left and then right to its middle, turning by [`HANG_TURN`]. It starts
/// where the one before turned, so all of them are one line with branches.
pub fn subagent_line(card: Place, line: usize, folds: bool) -> Place {
    let middle = |line, folds| {
        let place = subagent_place(card, line, folds);
        place.top + place.height / 2.
    };
    let before = line.checked_sub(1);
    let top = before.map_or(card.top + card.height, |line| {
        middle(line, false) - HANG_TURN
    });
    Place {
        left: card.left + HANG_LINE,
        top,
        width: HANG_IN - HANG_LINE,
        height: middle(line, folds) - top,
    }
}

/// A session's to-do, as its card and its panel tell it. The dropped tasks
/// aren't part of it.
#[derive(Debug, PartialEq, Eq)]
pub struct ToDo<'a> {
    pub tasks: Vec<&'a TodoTask>,
    pub done: usize,
    /// The one under way.
    pub now: Option<usize>,
}

impl<'a> ToDo<'a> {
    /// None when there is nothing to tell.
    pub fn of(tasks: &'a [TodoTask]) -> Option<Self> {
        let tasks: Vec<_> = tasks
            .iter()
            .filter(|task| task.status != "dropped")
            .collect();
        (!tasks.is_empty()).then(|| Self {
            done: tasks.iter().filter(|task| task.status == "done").count(),
            now: tasks.iter().position(|task| task.status == "in_progress"),
            tasks,
        })
    }

    /// The ones a list of `most` shows: around the one under way, else the
    /// first one left to do.
    pub fn around(&self, most: usize) -> Range<usize> {
        let count = self.tasks.len();
        let left = || self.tasks.iter().position(|task| task.status != "done");
        let present = self.now.or_else(left).unwrap_or(count);
        // With the two before it.
        let from = present.saturating_sub(2).min(count.saturating_sub(most));
        from..count.min(from + most)
    }
}

/// How to keep something `at` its place on screen once its top is at `top` of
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
            os: None,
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

    /// The boxes of a map with three cards side by side: each machine, its
    /// cards (`_` for a blank), how many it folds and, unfolded, its pills.
    fn drawn(
        folds: &mut Folds<u32>,
        sessions: &[SessionEntry<u32>],
        chosen: Option<u32>,
        held: &[u32],
    ) -> Vec<String> {
        let boxes = folds.boxes(sessions, "", 3, chosen.as_ref(), held);
        boxes.iter().map(said).collect()
    }

    fn said(machine: &MachineBox<u32>) -> String {
        let keys = |slots: &[Option<&SessionEntry<u32>>]| -> String {
            let key = |slot: &Option<&SessionEntry<u32>>| match slot {
                Some(session) => format!(" {}", session.key),
                None => " _".into(),
            };
            slots.iter().map(key).collect()
        };
        let name = machine.site.map_or("here", |site| site.name.as_str());
        let mut said = format!("{name}:{}", keys(&machine.cards));
        let folded: usize = machine.folded.values().sum();
        if folded > 0 {
            said = format!("{said} +{folded}");
        }
        if machine.expanded {
            said = format!("{said}:{}", keys(&machine.pills));
        }
        said
    }

    /// Those sessions in this state, on this computer.
    fn all<const N: usize>(state: SessionState) -> [SessionEntry<u32>; N] {
        std::array::from_fn(|ix| session(ix as u32 + 1, state))
    }

    fn found(sessions: &[SessionEntry<u32>], query: &str) -> Vec<String> {
        let boxes = Folds::default().boxes(sessions, query, 3, None, &[]);
        boxes.iter().map(said).collect()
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
            os: None,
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
    }

    #[test]
    fn machines_with_one_name_have_their_own_box() {
        let box_at = |id: &str| Site {
            id: id.into(),
            ..site("box")
        };
        let sessions: Vec<_> = (1..=4)
            .map(|key| SessionEntry {
                machine: Some(box_at(if key < 3 { "one" } else { "two" })),
                ..session(key, SessionState::Idle)
            })
            .collect();
        let mut folds = Folds::default();
        folds.toggle(&Some("two".into()));
        assert_eq!(
            drawn(&mut folds, &sessions, None, &[]),
            ["box: +2", "box: +2: 3 4"]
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
    fn a_box_per_machine_this_computer_first() {
        let on = |key, machine: Option<&str>| SessionEntry {
            state: SessionState::NeedsYou,
            ..at(key, machine, "app")
        };
        let sessions = [
            on(1, Some("studio")),
            on(2, None),
            on(3, Some("Laptop")),
            on(4, Some("Tower")),
            on(5, None),
            on(6, Some("studio")),
        ];
        let mut folds = Folds::default();
        assert_eq!(
            drawn(&mut folds, &sessions, None, &[]),
            ["here: 2 5", "Laptop: 3", "studio: 1 6", "Tower: 4"]
        );
        let boxes = folds.boxes(&sessions, "", 3, None, &[]);
        assert_eq!(
            (boxes[2].site, boxes[2].sessions),
            (Some(&site("studio")), 2)
        );
        assert!(
            folds.boxes(&[], "", 3, None, &[]).is_empty(),
            "no empty map"
        );
    }

    #[test]
    fn quiet_sessions_always_fold_and_the_others_have_a_card() {
        use SessionState::*;
        let states = [
            Idle, NeedsYou, Working, Failed, Unopened, DoneUnseen, Asleep,
        ];
        let sessions: Vec<_> = (1..)
            .zip(states)
            .map(|(key, state)| session(key, state))
            .collect();
        let boxes = Folds::default()
            .boxes(&sessions, "", 3, None, &[])
            .iter()
            .map(|machine| (said(machine), machine.folded.clone()))
            .collect::<Vec<_>>();
        let folded = BTreeMap::from([(Idle, 1), (Unopened, 1), (Asleep, 1)]);
        assert_eq!(boxes, [("here: 2 3 4 6 +3".into(), folded)]);
        assert_eq!(
            totals(&sessions),
            BTreeMap::from(states.map(|state| (state, 1)))
        );
        // Also when they are all it has, unless one is chosen.
        let idle = all::<2>(Idle);
        let mut folds = Folds::default();
        assert_eq!(drawn(&mut folds, &idle, None, &[]), ["here: +2"]);
        assert_eq!(drawn(&mut folds, &idle, Some(2), &[]), ["here: 2 +1"]);
    }

    #[test]
    fn past_two_rows_the_ones_that_need_nobody_fold_the_newest_first() {
        use SessionState::*;
        let mut sessions = all::<8>(Working);
        let mut folds = Folds::default();
        assert_eq!(
            drawn(&mut folds, &sessions, None, &[]),
            ["here: 1 2 3 4 5 6 +2"]
        );
        let two = folds.boxes(&sessions, "", 2, None, &[]);
        assert_eq!(said(&two[0]), "here: 1 2 3 4 +4", "fewer side by side");
        // One that comes back in finds the room taken; the ones there stay.
        assert_eq!(
            drawn(&mut folds, &sessions, None, &[]),
            ["here: 1 2 3 4 5 6 +2"]
        );
        sessions[0].state = Idle;
        assert_eq!(
            drawn(&mut folds, &sessions, None, &[]),
            ["here: 7 2 3 4 5 6 +2"]
        );
        sessions[0].state = Working;
        assert_eq!(
            drawn(&mut folds, &sessions, None, &[]),
            ["here: 7 2 3 4 5 6 +2"]
        );
        // One that needs the user takes the place of the newest, and only that.
        sessions[7].state = NeedsYou;
        assert_eq!(
            drawn(&mut folds, &sessions, None, &[]),
            ["here: 7 2 3 4 5 8 +2"]
        );
        // They never fold, however many there are.
        assert_eq!(found(&all::<9>(Failed), ""), ["here: 1 2 3 4 5 6 7 8 9"]);
    }

    #[test]
    fn a_card_keeps_its_place_whatever_the_others_do() {
        use SessionState::*;
        let mut sessions = all::<5>(Working);
        sessions[1].state = Idle;
        let mut folds = Folds::default();
        assert_eq!(
            drawn(&mut folds, &sessions, None, &[]),
            ["here: 1 3 4 5 +1"]
        );
        for state in [NeedsYou, Failed, DoneUnseen, Working] {
            sessions[2].state = state;
            assert_eq!(
                drawn(&mut folds, &sessions, None, &[]),
                ["here: 1 3 4 5 +1"]
            );
        }
        // A new one goes last.
        sessions[1].state = NeedsYou;
        assert_eq!(drawn(&mut folds, &sessions, None, &[]), ["here: 1 3 4 5 2"]);
        // One leaves: the others close the gap, but not under the pointer.
        sessions[0].state = Idle;
        assert_eq!(
            drawn(&mut folds, &sessions, None, &[4]),
            ["here: _ 3 4 5 2 +1"]
        );
        assert_eq!(
            drawn(&mut folds, &sessions, None, &[]),
            ["here: 3 4 5 2 +1"]
        );
        // The held one stays itself, quiet or not.
        sessions[3].state = Idle;
        assert_eq!(
            drawn(&mut folds, &sessions, None, &[4]),
            ["here: 3 4 5 2 +1"]
        );
        assert_eq!(drawn(&mut folds, &sessions, None, &[]), ["here: 3 5 2 +2"]);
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
    fn what_folds_opens_in_pills_and_stays_so() {
        use SessionState::*;
        let mut sessions = all::<5>(Idle);
        sessions[2].state = Failed;
        sessions[3].state = Unopened;
        let mut folds = Folds::default();
        folds.toggle(&None);
        // By what they do when it opens; then each one keeps its place.
        assert_eq!(
            drawn(&mut folds, &sessions, None, &[]),
            ["here: 3 +4: 1 2 5 4"]
        );
        sessions[0].state = Unopened;
        assert_eq!(
            drawn(&mut folds, &sessions, None, &[]),
            ["here: 3 +4: 1 2 5 4"]
        );
        // The one under the pointer stays a pill, chosen or not, and in place.
        sessions[1].state = Working;
        assert_eq!(
            drawn(&mut folds, &sessions, Some(5), &[5]),
            ["here: 3 2 +3: 1 _ 5 4"]
        );
        assert_eq!(
            drawn(&mut folds, &sessions, Some(5), &[]),
            ["here: 3 2 5 +2: 1 4"]
        );
        // A search only looks: after it all is as it was.
        folds.boxes(&sessions, "session 4", 3, None, &[]);
        assert_eq!(
            drawn(&mut folds, &sessions, Some(5), &[]),
            ["here: 3 2 5 +2: 1 4"]
        );
        folds.toggle(&None);
        assert_eq!(drawn(&mut folds, &sessions, None, &[]), ["here: 3 2 +3"]);
    }

    #[test]
    fn as_many_cards_side_by_side_as_fit() {
        let three = SPINE + 2. * BOX_PAD + 3. * CARD_MIN_WIDTH + 2. * COLUMN_GAP;
        assert_eq!(columns(three), 3);
        assert_eq!(columns(three - 1.), 2);
        assert_eq!(columns(three - CARD_MIN_WIDTH - COLUMN_GAP - 1.), 1);
        assert_eq!((columns(0.), columns(9000.)), (1, 3));
    }

    #[test]
    fn a_map_has_a_place_for_each_thing() {
        let mut sessions = all::<9>(SessionState::NeedsYou);
        for session in &mut sessions[5..] {
            session.state = SessionState::Idle;
        }
        sessions[1].subagents = 2;
        sessions[3].subagents = 4;
        sessions[8].machine = Some(site("box"));
        let mut folds = Folds::default();
        folds.toggle(&None);
        let width = 800.;
        let boxes = folds.boxes(&sessions, "", columns(width), None, &[]);
        let map = lay_out(&boxes, width, |session| Carries {
            tasks: session.key == 3,
            lines: session.subagents,
            folds: session.key == 4,
        });
        let spots: Vec<_> = map.items.iter().map(|item| item.spot.clone()).collect();
        let session = Spot::Session;
        assert_eq!(
            spots,
            [
                Spot::Machine(None),
                session(1),
                session(2),
                session(3),
                session(4),
                session(5),
                Spot::Folded(None),
                session(6),
                session(7),
                session(8),
                Spot::Machine(Some("box".into())),
                Spot::Folded(Some("box".into())),
            ]
        );
        let at: Vec<_> = map.items.iter().map(|item| item.place).collect();
        // Three across, as tall as the tallest one of their row.
        let tall = CARD_HEAD + CARD_TASKS;
        assert_eq!((at[1].top, at[1].height), (BOX_HEAD, tall));
        assert_eq!((at[3].top, at[3].height), (at[1].top, at[1].height));
        assert_eq!(at[2].left - at[1].left, at[1].width + COLUMN_GAP);
        let right = at[3].left + at[3].width;
        assert!((right - (width - BOX_PAD)).abs() < 0.01, "{right}");
        assert_eq!(at[4].left, at[1].left);
        // Under what hangs from the row over it.
        let two = 2. * (HANG_GAP + SUBAGENT);
        assert_eq!((map.items[1].hangs, map.items[2].hangs), (0., two));
        assert_eq!(at[4].top, at[1].top + tall + two + ROW_GAP);
        assert_eq!(at[4].height, CARD_HEAD);
        let four = 3. * (HANG_GAP + SUBAGENT) + HANG_GAP + MORE;
        assert_eq!(map.items[4].hangs, four);
        // Nothing over anything else, and all of it inside its box: the cards,
        // the ones of their subagents, and the lines to them.
        let mut at = at;
        let hung = [(at[2], 0, false), (at[2], 1, false)];
        let folds = [(at[4], 2, false), (at[4], 3, true)];
        let lines = hung.iter().chain(&folds);
        let lines: Vec<_> = lines
            .map(|&(card, line, folds)| {
                let (to, way) = (
                    subagent_place(card, line, folds),
                    subagent_line(card, line, folds),
                );
                assert_eq!(way.left + way.width, to.left, "it gets there");
                assert_eq!(way.top + way.height, to.top + to.height / 2.);
                (to, way)
            })
            .collect();
        assert_eq!(lines[0].1.top, at[2].top + at[2].height, "from its session");
        assert_eq!(
            lines[1].1.top,
            lines[0].1.top + lines[0].1.height - HANG_TURN,
            "and from there, on from the last turn"
        );
        at.extend(lines.iter().map(|(to, _)| *to));
        at.extend([lines[0].1, lines[3].1]);
        for (ix, one) in at.iter().enumerate() {
            let inside = |of: &Place| {
                one.left >= of.left
                    && one.top >= of.top
                    && one.left + one.width <= of.left + of.width + 0.01
                    && one.top + one.height <= of.top + of.height
            };
            assert_eq!(map.boxes.iter().filter(|of| inside(of)).count(), 1, "{ix}");
            for other in &at[ix + 1..] {
                let clear = |one: &Place, other: &Place| {
                    one.left + one.width <= other.left || one.top + one.height <= other.top
                };
                assert!(
                    clear(one, other) || clear(other, one),
                    "{ix}: {one:?} {other:?}"
                );
            }
        }
        assert_eq!(map.boxes[0].left, SPINE);
        assert_eq!(map.boxes[1].top, map.boxes[0].height + BOX_GAP);
        assert_eq!(map.height, map.boxes[1].top + map.boxes[1].height);
        // With one card across there is no line to leave room for.
        let narrow = lay_out(&boxes, 300., |_| Carries::default());
        assert_eq!((narrow.boxes[0].left, narrow.boxes[0].width), (0., 300.));
    }

    #[test]
    fn down_and_up_go_to_the_nearest_one_of_the_next_row() {
        let place = |left, top| Place {
            left,
            top,
            ..Place::default()
        };
        let places = [
            place(0., 0.),
            place(200., 0.),
            place(400., 0.),
            place(0., 90.),
            place(200., 90.),
            place(0., 200.),
        ];
        let go = |from, down| next_row(&places, from, down);
        assert_eq!((go(1, true), go(2, true)), (Some(4), Some(4)));
        assert_eq!((go(4, true), go(5, true)), (Some(5), None));
        assert_eq!((go(5, false), go(4, false)), (Some(3), Some(1)));
        assert_eq!(go(0, false), None);
    }

    #[test]
    fn many_subagents_shrink_to_the_ones_that_matter_and_a_count() {
        assert_eq!(subagents_shown(&[false; 3], false), [0, 1, 2]);
        assert_eq!((subagent_lines(3, false), subagents_fold(3)), (3, false));
        assert_eq!((subagent_lines(4, false), subagents_fold(4)), (4, true));
        // In their own order, the ones that matter first to stay.
        let running = [false, false, false, true, false, true];
        assert_eq!(subagents_shown(&running, false), [0, 3, 5], "of six");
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
    fn subagents_of_the_same_agent_are_numbered_as_they_were_launched() {
        let mut numbers = AgentNumbers::default();
        numbers.see([("a", "worker", Some(10)), ("v", "verify", Some(11))]);
        assert_eq!(numbers.name("a", "worker"), "Worker", "one alone has none");
        // Listed the newest first, as its session does.
        numbers.see([
            ("d", "worker", Some(40)),
            ("b", "worker", Some(20)),
            ("a", "worker", Some(10)),
            ("v", "verify", Some(11)),
        ]);
        let names = |numbers: &AgentNumbers| ["a", "b", "d"].map(|id| numbers.name(id, "worker"));
        assert_eq!(names(&numbers), ["Worker 1", "Worker 2", "Worker 3"]);
        assert_eq!(numbers.name("v", "verify"), "Verify");
        assert_eq!(
            ["a", "v", "b", "d"].map(|id| numbers.place(id)),
            [0, 1, 2, 3]
        );
        // The first two are gone, and an older one is heard of late: no number
        // changes or is used again.
        numbers.see([("d", "worker", Some(40)), ("late", "worker", Some(5))]);
        assert_eq!(names(&numbers), ["Worker 1", "Worker 2", "Worker 3"]);
        assert_eq!(numbers.name("late", "worker"), "Worker 4");
        assert_eq!((numbers.place("d"), numbers.place("late")), (3, 4));
        // With no time known, in the order they were heard of.
        numbers.see([("x", "verify", None), ("y", "verify", None)]);
        let verify = ["v", "x", "y"].map(|id| numbers.name(id, "verify"));
        assert_eq!(verify, ["Verify 1", "Verify 2", "Verify 3"]);
        assert_eq!(numbers.name("unheard", "verify"), "Verify");
    }

    #[test]
    fn a_subagent_is_called_as_people_do_and_no_other_agent_reads_the_same() {
        let mut numbers = AgentNumbers::default();
        numbers.see([
            ("a", "gentle-ai-worker", Some(1)),
            ("b", "gentle-ai-worker", Some(2)),
            ("c", "docs-writer", Some(3)),
            ("d", "gentle-ai-", Some(4)),
            ("e", "élan", Some(5)),
        ]);
        for (id, agent, name) in [
            ("a", "gentle-ai-worker", "Worker 1"),
            ("b", "gentle-ai-worker", "Worker 2"),
            ("c", "docs-writer", "Docs-writer"),
            ("d", "gentle-ai-", "Gentle-ai-"),
            ("e", "élan", "Élan"),
        ] {
            assert_eq!(numbers.name(id, agent), name);
        }
        assert_eq!(
            numbers.real_name("b", "gentle-ai-worker"),
            "gentle-ai-worker 2"
        );
        assert_eq!(numbers.real_name("c", "docs-writer"), "docs-writer");
        // The user's own worker says which one it is; Gentle Shell's stay.
        numbers.see([
            ("f", "worker", None),
            ("g", "worker", None),
            ("h", "Worker", None),
        ]);
        assert_eq!(numbers.name("a", "gentle-ai-worker"), "Worker 1");
        assert_eq!(numbers.name("f", "worker"), "Worker 1 (worker)");
        assert_eq!(numbers.name("g", "worker"), "Worker 2 (worker)");
        assert_eq!(numbers.name("h", "Worker"), "Worker (Worker)");
    }

    #[test]
    fn a_to_do_counts_what_is_not_dropped_and_opens_around_the_present() {
        let list = |states: &[&str]| -> Vec<TodoTask> {
            let states = states.iter().enumerate();
            let task = |(ix, status): (usize, &&str)| TodoTask {
                title: format!("Task {ix}"),
                status: status.to_string(),
                note: None,
            };
            states.map(task).collect()
        };
        assert_eq!(ToDo::of(&[]), None);
        assert_eq!(ToDo::of(&list(&["dropped"])), None);
        let tasks = list(&[
            "done",
            "dropped",
            "done",
            "in_progress",
            "blocked",
            "pending",
        ]);
        let to_do = ToDo::of(&tasks).unwrap();
        assert_eq!((to_do.done, to_do.tasks.len(), to_do.now), (2, 5, Some(2)));
        assert_eq!(to_do.tasks[2].title, "Task 3");
        assert_eq!(to_do.around(5), 0..5, "it fits");

        // Two before the present one, and the room it doesn't take at an end.
        let around = |now: usize, state: &str| {
            let mut states = vec!["done"; now];
            states.push(state);
            states.resize(20, "pending");
            ToDo::of(&list(&states)).unwrap().around(7)
        };
        assert_eq!(around(9, "in_progress"), 7..14);
        assert_eq!(around(0, "in_progress"), 0..7);
        assert_eq!(around(19, "in_progress"), 13..20);
        assert_eq!(around(9, "blocked"), 7..14, "the first one left to do");
        assert_eq!(ToDo::of(&list(&["done"; 20])).unwrap().around(7), 13..20);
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
        for query in ["  íCONO ", "icono", "I\u{301}cono"] {
            assert_eq!(found(&sessions, query), ["here: 1 2 3 4"]);
        }
        assert!(found(&sessions, "nothing").is_empty());
        // Only the title counts, not the workspace.
        assert!(found(&sessions, "web").is_empty());
        assert_eq!(found(&sessions, "  "), ["here: +7"]);
    }
}
