//! The editing model the native kinds share (table, form, checklist,
//! kanban): the agent's spec as the base, the user's local edits on top,
//! undo, the change list sent back, and replaying unsent edits when the
//! agent sends a newer version. Each kind supplies its changes through
//! [`Editable`].

use serde_json::{Value, json};

/// Undo keeps this many steps.
const UNDO_DEPTH: usize = 100;

/// A spec the user edits through discrete changes.
pub trait Editable: Clone + PartialEq {
    type Change: Clone + std::fmt::Debug + PartialEq;

    /// Changes turning `old` into `new`, in an order [`Editable::apply`] accepts.
    fn diff(old: &Self, new: &Self) -> Vec<Self::Change>;
    /// Apply one change; on error `self` is unchanged.
    fn apply(&mut self, change: &Self::Change) -> Result<(), String>;
    /// [`Editable::diff`] in the steps to replay on another version.
    fn steps(old: &Self, new: &Self) -> Vec<Self::Change> {
        Self::diff(old, new)
    }
    /// What the step `change`, made on `from`, is on `now`, another version;
    /// with `over`, one with older edits of the user's, which `change` wins.
    fn onto(change: &Self::Change, _from: &Self, _now: &Self, _over: bool) -> Self::Change {
        change.clone()
    }
    /// The change as the JSON the agent reads (`{"op": …}`).
    fn change_value(change: &Self::Change) -> Value;
    /// One sentence about `change`, with labels rather than ids.
    fn describe(change: &Self::Change, before: &Self, after: &Self) -> String;
    /// The spec as the wire JSON.
    fn to_value(&self) -> Value;
    /// How many changes the user sees between `old` and `new`: zero only when
    /// [`Editable::diff`] has none.
    fn count(old: &Self, new: &Self) -> usize {
        Self::diff(old, new).len()
    }
}

#[derive(Debug, Clone)]
pub struct Edits<S> {
    base: S,
    working: S,
    undo: Vec<S>,
    /// The working copies sent from this base with no answer that the agent
    /// took one, oldest first.
    sent: Vec<S>,
}

/// Unsent edits as the app keeps them for when it opens again: what turns
/// `base` into `working`.
#[derive(Debug, Clone, PartialEq)]
pub struct Kept<S> {
    /// The agent's last version they were compared with.
    pub version: u64,
    pub base: S,
    pub working: S,
    /// See [`Edits`]: sent from `version`.
    pub sent: Vec<S>,
}

/// `changes` in the order `from` takes them: what a full spec refuses goes
/// after the removals that make room for it.
fn in_turn<S: Editable>(from: &S, changes: Vec<S::Change>) -> Vec<S::Change> {
    let mut sim = from.clone();
    let (mut taken, refused): (Vec<_>, Vec<_>) =
        changes.into_iter().partition(|c| sim.apply(c).is_ok());
    taken.extend(refused);
    taken
}

impl<S: Editable> Kept<S> {
    /// `None` when `value` isn't one of this kind's.
    pub fn read(value: &Value, parse: impl Fn(&Value) -> Option<S>) -> Option<Self> {
        let sent = value["sent"].as_array().map_or(&[][..], Vec::as_slice);
        Some(Self {
            version: value["version"].as_u64()?,
            base: parse(&value["base"])?,
            working: parse(&value["working"])?,
            sent: sent.iter().filter_map(&parse).collect(),
        })
    }

    pub fn to_value(&self, kind: &str) -> Value {
        let mut value = json!({
            "kind": kind,
            "version": self.version,
            "base": self.base.to_value(),
            "working": self.working.to_value(),
        });
        if !self.sent.is_empty() {
            value["sent"] = self.sent.iter().map(S::to_value).collect();
        }
        value
    }

    /// The agent went on to `version`, `now`. One of the copies sent, when
    /// it is the very next version, was taken: only what differs from it is
    /// still pending. So is each change `now` doesn't have; one it can't
    /// take stays, as a later version may.
    pub fn follow(&mut self, version: u64, now: &S) {
        if version == self.version + 1 && self.sent.contains(now) {
            self.base = now.clone();
        }
        self.sent.clear();
        self.version = version;
        let mut from = self.base.clone();
        for step in in_turn(&from, S::steps(&from, &self.working)) {
            let mut done = self.base.clone();
            let change = S::onto(&step, &from, &done, false);
            if done.apply(&change).is_ok()
                && Self::has(now, &S::onto(&step, &from, now, false), &done, &change)
            {
                self.base = done;
            }
            let _ = from.apply(&step);
        }
    }

    /// Whether `now` has `change`: making it again changes nothing, and is
    /// answered as `done`, which has it as `made`, answers (a removal is
    /// refused by both; an edit of something gone, only by `now`).
    fn has(now: &S, change: &S::Change, done: &S, made: &S::Change) -> bool {
        let mut after = now.clone();
        let answer = after.apply(change);
        after == *now && answer == done.clone().apply(made)
    }

    /// Nothing is left to send, and nothing sent waits to be settled.
    pub fn is_over(&self) -> bool {
        self.sent.is_empty() && S::diff(&self.base, &self.working).is_empty()
    }
}

impl<S: Editable> Edits<S> {
    pub fn new(base: S) -> Self {
        Self {
            working: base.clone(),
            base,
            undo: Vec::new(),
            sent: Vec::new(),
        }
    }

    /// The agent's latest version.
    pub fn base(&self) -> &S {
        &self.base
    }

    /// The base plus the user's unsent edits.
    pub fn working(&self) -> &S {
        &self.working
    }

    pub fn changes(&self) -> Vec<S::Change> {
        S::diff(&self.base, &self.working)
    }

    pub fn pending(&self) -> usize {
        S::count(&self.base, &self.working)
    }

    /// Apply one user edit; a refused one leaves everything as it was.
    pub fn edit(&mut self, change: &S::Change) -> Result<(), String> {
        let mut next = self.working.clone();
        next.apply(change)?;
        if next != self.working {
            self.remember();
            self.working = next;
        }
        Ok(())
    }

    fn remember(&mut self) {
        self.undo.push(self.working.clone());
        if self.undo.len() > UNDO_DEPTH {
            self.undo.remove(0);
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn undo(&mut self) -> bool {
        match self.undo.pop() {
            Some(previous) => {
                self.working = previous;
                true
            }
            None => false,
        }
    }

    /// Back to the base (one undo step).
    pub fn discard(&mut self) {
        if self.working != self.base {
            self.remember();
            self.working = self.base.clone();
        }
    }

    /// A newer version from the agent: the unsent edits that still apply
    /// are replayed on top of it; undo starts over, and an answer about an
    /// earlier send no longer applies.
    pub fn rebase(&mut self, base: S) {
        let kept = self.keep(0);
        self.base = base;
        self.restore(&kept, false);
        self.undo.clear();
        self.sent.clear();
    }

    /// The edits as [`Kept`], made on the agent's `version`.
    pub fn keep(&self, version: u64) -> Kept<S> {
        Kept {
            version,
            base: self.base.clone(),
            working: self.working.clone(),
            sent: self.sent.clone(),
        }
    }

    /// Put `kept` back: replayed as [`Self::rebase`] does, one undo step
    /// each, in place of the ones here or, with `under`, under them.
    pub fn restore(&mut self, kept: &Kept<S>, under: bool) {
        let newer = std::mem::replace(&mut self.working, self.base.clone());
        let sent = std::mem::take(&mut self.sent);
        self.sent = kept.sent.clone();
        self.undo.clear();
        self.replay(&kept.base, &kept.working, false);
        if under {
            self.sent.extend(sent);
            self.replay(&self.base.clone(), &newer, true);
        }
    }

    /// Make here what turns `old` into `new` ([`Editable::onto`]).
    fn replay(&mut self, old: &S, new: &S, over: bool) {
        let (mut from, mut refused) = (old.clone(), Vec::new());
        for step in S::steps(old, new) {
            let change = S::onto(&step, &from, &self.working, over);
            if self.edit(&change).is_err() {
                refused.push(change);
            }
            let _ = from.apply(&step);
        }
        // Again, now with the room the removals made; an edit this version
        // makes impossible is dropped.
        for change in refused {
            let _ = self.edit(&change);
        }
    }

    /// The working copy is going to the agent: remember it for its answer,
    /// along with those sent before that got none.
    pub fn mark_sent(&mut self) {
        if self.sent.last() != Some(&self.working) {
            self.sent.push(self.working.clone());
        }
    }

    /// The agent took what was sent last: it becomes the base, and edits
    /// made since stay pending (undo keeps working on the working copy).
    pub fn accept_sent(&mut self) {
        if let Some(sent) = self.sent.pop() {
            self.base = sent;
            self.sent.clear();
        }
    }

    /// The pending changes as JSON and one sentence each.
    pub fn summarize(&self) -> (Vec<Value>, Vec<String>) {
        let mut state = self.base.clone();
        let mut values = Vec::new();
        let mut lines = Vec::new();
        for change in in_turn(&self.base, self.changes()) {
            let before = state.clone();
            if state.apply(&change).is_err() {
                continue;
            }
            values.push(S::change_value(&change));
            lines.push(S::describe(&change, &before, &state));
        }
        (values, lines)
    }

    /// `/gentle-ui:event {json}` for the pending changes.
    pub fn event_command(&self, id: &str, version: u64, note: Option<&str>) -> String {
        let (changes, summary) = self.summarize();
        super::event_command_json(
            id,
            version,
            &changes,
            &summary,
            &self.working.to_value(),
            note,
        )
    }
}

/// A slug of `base` ("Write tests" → "write-tests", `fallback` when it has
/// no letters), then "-2", "-3"… until `taken` says no.
pub fn fresh_id(base: &str, fallback: &str, taken: impl Fn(&str) -> bool) -> String {
    let mut slug = String::new();
    for c in base.chars().flat_map(char::to_lowercase) {
        if c.is_alphanumeric() || c == '_' {
            slug.push(c);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_end_matches('-');
    let slug: String = if slug.is_empty() {
        fallback.into()
    } else {
        slug.chars().take(super::diagram::MAX_ID - 4).collect()
    };
    if !taken(&slug) {
        return slug;
    }
    (2..)
        .map(|n| format!("{slug}-{n}"))
        .find(|id| !taken(id))
        .expect("an unused suffix exists")
}

/// A finite JSON number, or a numeric string ("1,200" included).
pub fn number(value: &Value) -> Option<f64> {
    let n = match value {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => s.trim().replace(',', "").parse().ok()?,
        _ => return None,
    };
    n.is_finite().then_some(n)
}

/// `n` without a trailing ".0" (2 → "2", 2.5 → "2.5").
pub fn format_number(n: f64) -> String {
    if n.fract() == 0. && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        let s = format!("{n:.4}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// A counted word in the interface language: the key for one and the key for
/// any other count. Spanish inflects ("columna" / "columnas"), so they are two
/// keys, read by the caller (`language::text`) where the number is drawn.
#[derive(Clone, Copy)]
pub struct Words {
    /// The key for exactly one.
    pub one: &'static str,
    /// The key for every other count.
    pub other: &'static str,
}

impl Words {
    /// The word for `count`, read from `text` in the interface language.
    pub fn text(self, count: usize, text: &dyn Fn(&'static str) -> String) -> String {
        text(if count == 1 { self.one } else { self.other })
    }
}

/// `count` and its word, in the interface language.
pub fn counted(count: usize, words: Words, text: &dyn Fn(&'static str) -> String) -> String {
    format!("{count} {}", words.text(count, text))
}

/// `count` and its word, for the sentences the agent reads (the change list):
/// those stay English, so both forms come from the caller.
pub fn plural(count: usize, one: &str, other: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { other })
}

/// Up to `max` names, "a, b and c" / "a, b and 3 more".
pub fn list_names(names: &[String], max: usize) -> String {
    let shown: Vec<&str> = names.iter().take(max).map(String::as_str).collect();
    let more = names.len().saturating_sub(max);
    match (shown.as_slice(), more) {
        ([], _) => String::new(),
        ([one], 0) => (*one).to_string(),
        (all, 0) => format!(
            "{} and {}",
            all[..all.len() - 1].join(", "),
            all[all.len() - 1]
        ),
        (all, more) => format!("{} and {more} more", all.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A list of words edited by replacing one at a time.
    #[derive(Debug, Clone, PartialEq)]
    struct Words(Vec<String>);

    #[derive(Debug, Clone, PartialEq)]
    struct Set(usize, String);

    impl Editable for Words {
        type Change = Set;
        fn diff(old: &Self, new: &Self) -> Vec<Set> {
            old.0
                .iter()
                .zip(&new.0)
                .enumerate()
                .filter(|(_, (a, b))| a != b)
                .map(|(i, (_, b))| Set(i, b.clone()))
                .collect()
        }
        fn apply(&mut self, change: &Set) -> Result<(), String> {
            let slot = self.0.get_mut(change.0).ok_or("no such word")?;
            *slot = change.1.clone();
            Ok(())
        }
        fn change_value(change: &Set) -> Value {
            json!({"op": "set", "at": change.0, "word": change.1})
        }
        fn describe(change: &Set, before: &Self, _: &Self) -> String {
            format!("{} → {}", before.0[change.0], change.1)
        }
        fn to_value(&self) -> Value {
            json!(self.0)
        }
    }

    fn words(list: &[&str]) -> Words {
        Words(list.iter().map(|s| s.to_string()).collect())
    }

    #[test]
    fn edits_count_undo_discard_and_rebase() {
        let mut edits = Edits::new(words(&["a", "b", "c"]));
        assert_eq!(edits.pending(), 0);
        edits.edit(&Set(0, "x".into())).unwrap();
        edits.edit(&Set(2, "z".into())).unwrap();
        assert_eq!(edits.pending(), 2);
        assert!(edits.edit(&Set(9, "?".into())).is_err());
        assert_eq!(edits.working(), &words(&["x", "b", "z"]));

        assert!(edits.undo());
        assert_eq!(edits.working(), &words(&["x", "b", "c"]));
        edits.discard();
        assert_eq!(edits.pending(), 0);
        assert!(edits.undo(), "discard is one undo step");
        assert_eq!(edits.pending(), 1);

        // The agent's new version keeps the user's edit and drops undo.
        edits.rebase(words(&["a", "B", "c"]));
        assert_eq!(edits.working(), &words(&["x", "B", "c"]));
        assert!(!edits.can_undo());
        // An edit the new version can't take is dropped.
        edits.rebase(words(&[]));
        assert_eq!(edits.pending(), 0);
    }

    #[test]
    fn kept_edits_are_replayed_one_undo_step_each() {
        let (base, kept) = (words(&["a", "b", "c", "d"]), words(&["x", "b", "z", "w"]));
        let kept = Edits::new(base.clone()).keep(1).with(kept);
        // The agent changed "b" and dropped "d"; the user already changed "b".
        let mut edits = Edits::new(words(&["a", "B", "c"]));
        edits.edit(&Set(1, "y".into())).unwrap();
        edits.restore(&kept, true);
        assert_eq!(edits.base(), &words(&["a", "B", "c"]));
        assert_eq!(edits.working(), &words(&["x", "y", "z"]));
        assert_eq!(edits.pending(), 3);
        for left in [2, 1, 0] {
            assert!(edits.undo());
            assert_eq!(edits.pending(), left);
        }
        assert!(!edits.can_undo());

        // Nothing left to apply them to.
        let mut edits = Edits::new(words(&[]));
        edits.restore(&kept, true);
        assert_eq!((edits.pending(), edits.can_undo()), (0, false));
    }

    impl<S> Kept<S> {
        fn with(self, working: S) -> Self {
            Self { working, ..self }
        }
    }

    #[test]
    fn kept_edits_follow_the_agents_versions() {
        let base = words(&["a", "b", "c"]);
        let new = || {
            Edits::new(base.clone())
                .keep(1)
                .with(words(&["x", "b", "z"]))
        };
        // It has "x" and no third word: "z" waits, also when "x" goes.
        let mut kept = new();
        kept.follow(2, &words(&["x", "b"]));
        kept.follow(3, &words(&["a", "b", "c"]));
        let mut edits = Edits::new(base.clone());
        edits.restore(&kept, false);
        assert_eq!(edits.working(), &words(&["a", "b", "z"]));
        assert_eq!((kept.version, kept.is_over()), (3, false));
        kept.follow(4, &words(&["q", "b", "z"]));
        assert!(kept.is_over());

        // Of two sent, either can be the next version; not a later one.
        let undone = words(&["a", "b", "z"]);
        for (sent, version, pending) in [("x", 2, 2), ("y", 2, 2), ("x", 3, 1), ("w", 2, 1)] {
            let mut kept = new().with(undone.clone());
            kept.sent = vec![words(&["x", "b", "c"]), words(&["y", "b", "c"])];
            kept.follow(version, &words(&[sent, "b", "c"]));
            let left = Words::diff(&kept.base, &kept.working).len();
            assert_eq!((left, kept.sent.len()), (pending, 0), "{sent} {version}");
        }
    }

    #[test]
    fn undo_keeps_its_last_steps_of_made_and_kept_edits_alike() {
        let (base, kept) = (words(&["a"; UNDO_DEPTH + 5]), words(&["x"; UNDO_DEPTH + 5]));
        let mut made = Edits::new(base.clone());
        for change in Words::diff(&base, &kept) {
            made.edit(&change).unwrap();
        }
        let mut back = Edits::new(base.clone());
        back.restore(&made.keep(1), false);
        for mut edits in [made, back] {
            assert_eq!(edits.pending(), UNDO_DEPTH + 5);
            assert_eq!(
                std::iter::from_fn(|| edits.undo().then_some(())).count(),
                100
            );
            assert_eq!(edits.pending(), 5);
            edits.discard();
            assert_eq!(edits.pending(), 0);
        }
    }

    #[test]
    fn an_accepted_send_becomes_the_base_and_later_edits_stay_pending() {
        let mut edits = Edits::new(words(&["a", "b"]));
        edits.edit(&Set(0, "x".into())).unwrap();
        edits.mark_sent();
        // Edited again while the answer is on its way.
        edits.edit(&Set(1, "y".into())).unwrap();
        edits.accept_sent();
        assert_eq!(edits.base(), &words(&["x", "b"]));
        assert_eq!(edits.changes(), vec![Set(1, "y".into())]);
        // Only once: a second answer changes nothing.
        edits.accept_sent();
        assert_eq!(edits.base(), &words(&["x", "b"]));
    }

    #[test]
    fn summarize_describes_against_the_state_before_each_change() {
        let mut edits = Edits::new(words(&["a", "b"]));
        edits.edit(&Set(1, "y".into())).unwrap();
        let (values, lines) = edits.summarize();
        assert_eq!(values, vec![json!({"op": "set", "at": 1, "word": "y"})]);
        assert_eq!(lines, vec!["b → y".to_string()]);
        let cmd = edits.event_command("ui-1", 4, Some("thanks"));
        let value: Value =
            serde_json::from_str(cmd.strip_prefix("/gentle-ui:event ").unwrap()).unwrap();
        assert_eq!(value["spec"], json!(["a", "y"]));
        assert_eq!(value["version"], 4);
        assert_eq!(value["note"], "thanks");
    }

    #[test]
    fn helpers() {
        let taken = |id: &str| id == "write-tests";
        assert_eq!(fresh_id("Write tests!", "item", taken), "write-tests-2");
        assert_eq!(fresh_id("  ", "item", |_| false), "item");
        assert_eq!(number(&json!("1,200")), Some(1200.));
        assert_eq!(number(&json!("abc")), None);
        assert_eq!(format_number(2.), "2");
        assert_eq!(format_number(2.50), "2.5");
        assert_eq!(format_number(1. / 3.), "0.3333");
        let names: Vec<String> = ["a", "b", "c", "d"].map(String::from).to_vec();
        assert_eq!(list_names(&names[..1], 3), "a");
        assert_eq!(list_names(&names[..3], 3), "a, b and c");
        assert_eq!(list_names(&names, 2), "a, b and 2 more");
    }
}
