//! What the user gets wrong or hesitates on, learned from the keystrokes of
//! every finished round (`KeyStats.swift`): counts and times per key and per
//! pair of keys, and what was typed instead. For the keys and pairs a round
//! contains, recent rounds weigh more, so it follows the user as they improve;
//! a key the user stops typing keeps its counts.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde::{Deserialize, Serialize};

use super::typing::unaccented;
use super::{Arg, Message, Quote, Stroke};

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
struct Tally {
    hits: f64,
    misses: f64,
}

impl Tally {
    fn count(&self) -> f64 {
        self.hits + self.misses
    }

    fn rate(&self) -> f64 {
        self.misses / self.count()
    }

    fn add(&mut self, hit: bool) {
        if hit {
            self.hits += 1.0;
        } else {
            self.misses += 1.0;
        }
    }

    /// Lower end of the miss rate's 90 % confidence interval (Wilson): how bad the key is at least.
    fn floor(&self) -> f64 {
        let (z, n, p) = (1.645, self.count(), self.rate());
        (p + z * z / (2.0 * n) - z * (p * (1.0 - p) / n + z * z / (4.0 * n * n)).sqrt())
            / (1.0 + z * z / n)
    }
}

/// Seconds spent on the timed keystrokes of a key or a pair, as totals: never a keystroke or a time of its own.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
struct Timing {
    count: f64,
    sum: f64,
    squares: f64,
}

impl Timing {
    fn mean(&self) -> f64 {
        self.sum / self.count
    }

    fn add(&mut self, time: f64) {
        self.count += 1.0;
        self.sum += time;
        self.squares += time * time;
    }

    /// Lower end of the mean time's 90 % confidence interval: how slow the key is at least.
    fn floor(&self) -> f64 {
        let variance = if self.count > 1.0 {
            ((self.squares - self.sum * self.sum / self.count) / (self.count - 1.0)).max(0.0)
        } else {
            0.0
        };
        self.mean() - 1.645 * (variance / self.count).sqrt()
    }
}

/// Keystrokes a key or a pair needs before it can count as weak, and timed keystrokes before it can count as slow.
const ENOUGH: f64 = 20.0;
/// Stands for the typed character when the user jumped to the letter after the expected one.
const SKIPPED: &str = "skip";
const FADE: f64 = 0.98;

// The names of these five fields are the `stats.json` format: renaming one drops the saved stats.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyStats {
    /// By expected key, lowercased.
    keys: BTreeMap<String, Tally>,
    /// By the key before plus the expected key, both lowercased.
    pairs: BTreeMap<String, Tally>,
    /// By expected key: what was typed instead, and how often.
    slips: BTreeMap<String, BTreeMap<String, f64>>,
    /// Like `keys` and `pairs`, for the keystrokes that have a time. A file from before the timings lacks both.
    #[serde(default)]
    key_times: BTreeMap<String, Timing>,
    #[serde(default)]
    pair_times: BTreeMap<String, Timing>,
}

// shortcut: assumes QWERTY letter positions (the same on Spanish and US keyboards), read the layout when a Dvorak or AZERTY user asks.
/// The letter keys, top row first: the keycaps a heat map draws.
pub const ROWS: [&str; 3] = ["qwertyuiop", "asdfghjklñ", "zxcvbnm"];
const ROW_NAMES: [&str; 3] = ["typer.row.top", "typer.row.home", "typer.row.bottom"];
/// Letter columns of a full row: the left hand types the first half, and a key mirrors the one at `COLUMNS - 1 - column`.
const COLUMNS: usize = 10;
/// The `finger_id` of each letter finger, left pinky to right pinky (thumbs type no letter).
const FINGER_COLUMNS: [usize; 8] = [0, 1, 2, 3, 6, 7, 8, 9];

/// The catalog keys of the eight fingers that type letters, left pinky to right pinky;
/// [`KeyStats::finger_miss_rate`] takes an index into it.
pub const FINGER_NAMES: [&str; 8] = [
    "typer.finger.left_pinky",
    "typer.finger.left_ring",
    "typer.finger.left_middle",
    "typer.finger.left_index",
    "typer.finger.right_index",
    "typer.finger.right_middle",
    "typer.finger.right_ring",
    "typer.finger.right_pinky",
];

/// Where the letter key that types `key` sits, as (row, column); None for anything that is not a letter.
fn place(key: &str) -> Option<(usize, usize)> {
    let lower = key.to_lowercase();
    let mut chars = lower.chars();
    let (c, None) = (chars.next()?, chars.next()) else {
        return None;
    };
    let letter = if c == 'ñ' { c } else { unaccented(c) };
    ROWS.iter()
        .enumerate()
        .find_map(|(row, letters)| Some((row, letters.chars().position(|l| l == letter)?)))
}

fn without_accents(key: &str) -> String {
    key.chars().map(unaccented).collect()
}

fn is_left(column: usize) -> bool {
    column < COLUMNS / 2
}

/// Which finger types `column`: one number per finger, since each index finger covers two columns (3 and 4, 5 and 6).
fn finger_id(column: usize) -> usize {
    match column {
        4 => 3,
        5 => 6,
        _ => column,
    }
}

fn hand(left: bool) -> Arg {
    Arg::Key(if left {
        "typer.hand.left"
    } else {
        "typer.hand.right"
    })
}

fn finger(column: usize) -> Arg {
    let id = finger_id(column);
    Arg::Key(FINGER_NAMES[FINGER_COLUMNS.iter().position(|c| *c == id).unwrap_or(0)])
}

fn name(key: &str) -> Arg {
    if key == " " {
        Arg::Key("typer.key.space")
    } else {
        Arg::Text(key.to_uppercase())
    }
}

fn percent(ratio: f64) -> Arg {
    Arg::Text(((ratio * 100.0).round() as i64).to_string())
}

/// The first key of `pair` and the one typed after it.
fn split(pair: &str) -> (&str, &str) {
    pair.split_at(pair.chars().next().map_or(0, char::len_utf8))
}

/// The keys of `rows` (key, count, floor) with enough keystrokes whose floor is above `bar`, worst first.
fn worst<'a>(
    rows: impl Iterator<Item = (&'a String, f64, f64)>,
    bar: impl Fn(&str) -> f64,
) -> Vec<String> {
    let mut over: Vec<(f64, &String)> = rows
        .filter(|(key, count, floor)| *count >= ENOUGH && *floor > bar(key))
        .map(|(key, _, floor)| (floor, key))
        .collect();
    over.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| b.1.cmp(a.1)));
    over.into_iter().map(|(_, key)| key.clone()).collect()
}

fn sum<'a>(tallies: impl Iterator<Item = &'a Tally>) -> Tally {
    tallies.fold(Tally::default(), |total, tally| Tally {
        hits: total.hits + tally.hits,
        misses: total.misses + tally.misses,
    })
}

impl KeyStats {
    /// The stats in the text of `stats.json`; empty when it cannot be decoded or holds counts the app never writes.
    pub fn from_json(text: &str) -> KeyStats {
        let Ok(saved) = serde_json::from_str::<KeyStats>(text) else {
            return KeyStats::default();
        };
        let counts = saved
            .keys
            .values()
            .chain(saved.pairs.values())
            .all(|t| t.hits >= 0.0 && t.misses >= 0.0);
        let slips = saved
            .slips
            .values()
            .flat_map(BTreeMap::values)
            .all(|count| *count >= 0.0);
        let times = saved
            .key_times
            .values()
            .chain(saved.pair_times.values())
            .all(|t| t.count >= 0.0 && t.sum >= 0.0 && t.squares >= 0.0);
        if counts && slips && times {
            saved
        } else {
            KeyStats::default()
        }
    }

    /// The text of `stats.json`: totals only.
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// Adds the keystrokes of one round. First it fades by 2 % the counts of the keys and pairs the round contains,
    /// once each: a keystroke counts half after 34 rounds with its key, and a key the round lacks keeps its counts.
    pub fn learn(&mut self, strokes: &[Stroke]) {
        let round: Vec<(&Stroke, String, Option<String>)> = strokes
            .iter()
            .map(|stroke| {
                let key = stroke.expected.to_lowercase().to_string();
                let pair = stroke
                    .previous
                    .map(|previous| format!("{}{key}", previous.to_lowercase()));
                (stroke, key, pair)
            })
            .collect();
        for key in round.iter().map(|(_, key, _)| key).collect::<BTreeSet<_>>() {
            if let Some(tally) = self.keys.get_mut(key) {
                *tally = Tally {
                    hits: tally.hits * FADE,
                    misses: tally.misses * FADE,
                };
            }
            if let Some(time) = self.key_times.get_mut(key) {
                *time = Timing {
                    count: time.count * FADE,
                    sum: time.sum * FADE,
                    squares: time.squares * FADE,
                };
            }
            for count in self
                .slips
                .get_mut(key)
                .into_iter()
                .flat_map(BTreeMap::values_mut)
            {
                *count *= FADE;
            }
        }
        for pair in round
            .iter()
            .filter_map(|(_, _, pair)| pair.as_ref())
            .collect::<BTreeSet<_>>()
        {
            if let Some(tally) = self.pairs.get_mut(pair) {
                *tally = Tally {
                    hits: tally.hits * FADE,
                    misses: tally.misses * FADE,
                };
            }
            if let Some(time) = self.pair_times.get_mut(pair) {
                *time = Timing {
                    count: time.count * FADE,
                    sum: time.sum * FADE,
                    squares: time.squares * FADE,
                };
            }
        }
        for (stroke, key, pair) in &round {
            let hit = stroke.typed == stroke.expected;
            self.keys.entry(key.clone()).or_default().add(hit);
            if let Some(pair) = pair {
                self.pairs.entry(pair.clone()).or_default().add(hit);
            }
            if let Some(time) = stroke.time {
                self.key_times.entry(key.clone()).or_default().add(time);
                if let Some(pair) = pair {
                    self.pair_times.entry(pair.clone()).or_default().add(time);
                }
            }
            if !hit {
                let instead = if Some(stroke.typed) == stroke.next {
                    SKIPPED.to_string()
                } else {
                    stroke.typed.to_string()
                };
                *self
                    .slips
                    .entry(key.clone())
                    .or_default()
                    .entry(instead)
                    .or_default() += 1.0;
            }
        }
    }

    /// Miss rate of `key` (lowercase); None until it has enough keystrokes.
    pub fn miss_rate(&self, key: &str) -> Option<f64> {
        self.keys
            .get(key)
            .filter(|tally| tally.count() >= ENOUGH)
            .map(Tally::rate)
    }

    /// Keys that fail more than the user's keys do overall, worst first.
    pub fn weak_keys(&self) -> Vec<String> {
        let bar = self.overall();
        worst(
            self.keys.iter().map(|(key, t)| (key, t.count(), t.floor())),
            |_| bar,
        )
    }

    /// Pairs whose second key fails more after the first one than it does anywhere, worst first.
    pub fn weak_pairs(&self) -> Vec<String> {
        let bar = self.overall();
        worst(
            self.pairs
                .iter()
                .map(|(pair, t)| (pair, t.count(), t.floor())),
            |pair| bar.max(self.keys.get(split(pair).1).map_or(0.0, Tally::rate)),
        )
    }

    /// Keys that take longer than the user's keys do overall, slowest first.
    pub fn slow_keys(&self) -> Vec<String> {
        let bar = self.overall_time();
        worst(
            self.key_times
                .iter()
                .map(|(key, t)| (key, t.count, t.floor())),
            |_| bar,
        )
    }

    /// Pairs whose second key takes longer after the first one than it does anywhere, slowest first.
    pub fn slow_pairs(&self) -> Vec<String> {
        let bar = self.overall_time();
        worst(
            self.pair_times
                .iter()
                .map(|(pair, t)| (pair, t.count, t.floor())),
            |pair| bar.max(self.key_times.get(split(pair).1).map_or(0.0, Timing::mean)),
        )
    }

    /// How much longer than the user's overall mean `key` takes, 0.4 for 40 % more; None until it has enough timed keystrokes.
    pub fn slowness(&self, key: &str) -> Option<f64> {
        let bar = self.overall_time(); // 0 only in a hand-edited file
        self.key_times
            .get(key)
            .filter(|time| time.count >= ENOUGH && bar > 0.0)
            .map(|time| time.mean() / bar - 1.0)
    }

    /// Weighs a quote for `pick_quotes`: 1 with nothing weak or slow in it, 31 when every character is a weak or slow
    /// key or closes such a pair. A typical text holds a few percent of them, so they come up about twice as often.
    pub fn weight(&self) -> impl Fn(&Quote) -> f64 + use<> {
        let keys: HashSet<String> = self
            .weak_keys()
            .into_iter()
            .chain(self.slow_keys())
            .collect();
        let pairs: HashSet<String> = self
            .weak_pairs()
            .into_iter()
            .chain(self.slow_pairs())
            .collect();
        move |quote| {
            let chars: Vec<String> = quote
                .text
                .to_lowercase()
                .chars()
                .map(String::from)
                .collect();
            let practice = (0..chars.len())
                .filter(|&i| {
                    keys.contains(&chars[i])
                        || i > 0 && pairs.contains(&format!("{}{}", chars[i - 1], chars[i]))
                })
                .count();
            1.0 + 30.0 * practice as f64 / chars.len().max(1) as f64
        }
    }

    /// Advice for the weak keys, the weak pairs, the slow keys and the slow pairs, in that order, worst first.
    pub fn tips(&self) -> Vec<Message> {
        let weak = self
            .weak_keys()
            .into_iter()
            .filter_map(|key| self.weak_key_tip(&key));
        let weak_pairs = self
            .weak_pairs()
            .into_iter()
            .filter_map(|pair| self.weak_pair_tip(&pair));
        let slow = self
            .slow_keys()
            .into_iter()
            .map(|key| self.slow_key_tip(&key));
        let slow_pairs = self
            .slow_pairs()
            .into_iter()
            .filter_map(|pair| self.slow_pair_tip(&pair));
        weak.chain(weak_pairs)
            .chain(slow)
            .chain(slow_pairs)
            .collect()
    }

    /// The line for a key, or else a pair, that was weak in `before` and no longer is because its own miss rate went
    /// down; None when none did. A key that leaves the list only because the overall rate rose gets nothing.
    pub fn progress(&self, before: &KeyStats) -> Option<Message> {
        let improved = |weak: Vec<String>,
                        now: Vec<String>,
                        table: fn(&KeyStats) -> &BTreeMap<String, Tally>| {
            weak.into_iter().find(|key| {
                !now.contains(key)
                    && table(self).get(key).map_or(1.0, Tally::rate)
                        < table(before).get(key).map_or(0.0, Tally::rate)
            })
        };
        if let Some(key) = improved(before.weak_keys(), self.weak_keys(), |stats| &stats.keys) {
            return Some(Message::with("typer.progress.key", vec![name(&key)]));
        }
        let pair = improved(before.weak_pairs(), self.weak_pairs(), |stats| &stats.pairs)?;
        let (first, key) = split(&pair);
        Some(Message::with(
            "typer.progress.pair",
            vec![name(key), name(first)],
        ))
    }

    /// Miss rate of the letters finger `index` of [`FINGER_NAMES`] types; None until they have enough keystrokes.
    pub fn finger_miss_rate(&self, index: usize) -> Option<f64> {
        let id = *FINGER_COLUMNS.get(index)?;
        self.rate(|column| finger_id(column) == id)
    }

    /// Miss rate of the letters the left or the right hand types; None until they have enough keystrokes.
    pub fn hand_miss_rate(&self, left: bool) -> Option<f64> {
        self.rate(|column| is_left(column) == left)
    }

    fn overall(&self) -> f64 {
        let all = sum(self.keys.values());
        if all.count() > 0.0 { all.rate() } else { 0.0 }
    }

    fn overall_time(&self) -> f64 {
        let (count, sum) = self.key_times.values().fold((0.0, 0.0), |all, time| {
            (all.0 + time.count, all.1 + time.sum)
        });
        if count > 0.0 { sum / count } else { 0.0 }
    }

    /// Miss rate of the letter keys whose column passes `column`, with the keycaps' threshold.
    fn rate(&self, column: impl Fn(usize) -> bool) -> Option<f64> {
        let total = sum(self
            .keys
            .iter()
            .filter(|(key, _)| place(key).is_some_and(|at| column(at.1)))
            .map(|(_, t)| t));
        (total.count() >= ENOUGH).then(|| total.rate())
    }

    /// Why `key` fails, from what is typed instead most often, and what to do about it.
    fn weak_key_tip(&self, key: &str) -> Option<Message> {
        let tally = self.keys.get(key)?;
        let instead = self
            .slips
            .get(key)?
            .iter()
            .max_by(|a, b| a.1.total_cmp(b.1).then_with(|| a.0.cmp(b.0)))?
            .0;
        let tip = |cause: &'static str, more: Vec<Arg>| {
            Some(Message::with(
                cause,
                [vec![name(key), percent(tally.rate())], more].concat(),
            ))
        };
        let lower = instead.to_lowercase();
        if instead == SKIPPED {
            return tip("typer.tip.key.skipped", vec![]);
        }
        // Keys are lowercased, so a slip equal to the key is a capital that came out lowercase; the other case is the reverse.
        if instead == key {
            return tip("typer.tip.key.capital", vec![]);
        }
        if lower == key {
            return tip("typer.tip.key.extra_capital", vec![]);
        }
        if key != "ñ" && lower != "ñ" && without_accents(&lower) == without_accents(key) {
            let bare = without_accents(key) == key;
            return tip(
                if bare {
                    "typer.tip.key.extra_accent"
                } else {
                    "typer.tip.key.accent"
                },
                vec![],
            );
        }
        let (Some(at), Some(other)) = (place(key), place(instead)) else {
            return tip("typer.tip.key.other", vec![name(instead)]);
        };
        if at.0 == other.0 && at.1.abs_diff(other.1) == 1 {
            if finger_id(at.1) == finger_id(other.1) {
                return tip(
                    "typer.tip.key.neighbor_finger",
                    vec![name(instead), finger(at.1), name(key)],
                );
            }
            return tip(
                "typer.tip.key.neighbor",
                vec![name(instead), hand(is_left(at.1)), hand(other.1 < at.1)],
            );
        }
        if at.1 == other.1 {
            return tip(
                "typer.tip.key.row",
                vec![name(instead), finger(at.1), Arg::Key(ROW_NAMES[at.0])],
            );
        }
        if at.0 == other.0 && at.1 + other.1 == COLUMNS - 1 {
            return tip(
                "typer.tip.key.mirror",
                vec![name(instead), name(key), finger(at.1)],
            );
        }
        tip(
            "typer.tip.key.elsewhere",
            vec![name(instead), name(key), finger(at.1)],
        )
    }

    /// Why the second key of `pair` fails right after the first one. Only for two letters: the cause is in the fingers.
    fn weak_pair_tip(&self, pair: &str) -> Option<Message> {
        let (first, key) = split(pair);
        let (tally, a, b) = (self.pairs.get(pair)?, place(first)?, place(key)?);
        let tip = |cause: &'static str, more: Vec<Arg>| {
            Some(Message::with(
                cause,
                [vec![name(key), name(first), percent(tally.rate())], more].concat(),
            ))
        };
        if first == key {
            return tip("typer.tip.pair.double", vec![]);
        }
        if finger_id(a.1) == finger_id(b.1) {
            return tip("typer.tip.pair.finger", vec![finger(b.1)]);
        }
        if is_left(a.1) == is_left(b.1) {
            return tip(
                "typer.tip.pair.hand",
                vec![hand(is_left(b.1)), name(first), name(key)],
            );
        }
        tip("typer.tip.pair.hands", vec![])
    }

    /// Why `key` takes longer, from where it sits. Anything that is not a letter gets the head alone.
    fn slow_key_tip(&self, key: &str) -> Message {
        let ratio = self.key_times.get(key).map_or(0.0, Timing::mean) / self.overall_time();
        let tip = |cause: &'static str, more: Vec<Arg>| {
            Message::with(
                cause,
                [vec![name(key), percent(ratio - 1.0)], more].concat(),
            )
        };
        let Some(at) = place(key) else {
            return tip("typer.tip.slow.plain", vec![]);
        };
        if at.1 == 4 || at.1 == 5 {
            let home = if is_left(at.1) { "F" } else { "J" };
            return tip(
                "typer.tip.slow.stretch",
                vec![finger(at.1), Arg::Text(home.into())],
            );
        }
        if at.0 != 1 {
            return tip(
                "typer.tip.slow.row",
                vec![Arg::Key(ROW_NAMES[at.0]), finger(at.1)],
            );
        }
        tip("typer.tip.slow.finger", vec![finger(at.1)])
    }

    /// Why the second key of `pair` takes longer right after the first one. Only for two letters, like weak pairs.
    fn slow_pair_tip(&self, pair: &str) -> Option<Message> {
        let (first, key) = split(pair);
        let time = self.pair_times.get(pair)?;
        let key_time = self.key_times.get(key).filter(|time| time.sum > 0.0)?;
        let (a, b) = (place(first)?, place(key)?);
        let tip = |cause: &'static str, more: Vec<Arg>| {
            let slower = percent(time.mean() / key_time.mean() - 1.0);
            Some(Message::with(
                cause,
                [vec![name(key), name(first), slower, name(key)], more].concat(),
            ))
        };
        if first == key {
            return tip("typer.tip.slow_pair.double", vec![]);
        }
        if finger_id(a.1) == finger_id(b.1) {
            return tip("typer.tip.slow_pair.finger", vec![finger(b.1)]);
        }
        if is_left(a.1) == is_left(b.1) {
            let cause = if a.0 != b.0 {
                "typer.tip.slow_pair.rows"
            } else {
                "typer.tip.slow_pair.hand"
            };
            return tip(cause, vec![hand(is_left(b.1))]);
        }
        tip("typer.tip.slow_pair.hands", vec![])
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{es, es_text};
    use super::*;

    /// `count` keystrokes on `key`, each typed as `typed`.
    fn strokes(key: char, typed: char, after: Option<char>, count: usize) -> Vec<Stroke> {
        vec![
            Stroke {
                expected: key,
                typed,
                previous: after,
                next: None,
                time: None
            };
            count
        ]
    }

    /// Hits on `key`, one per time in `times` (seconds since the keystroke before).
    fn timed_hits(key: char, after: Option<char>, times: &[f64]) -> Vec<Stroke> {
        times
            .iter()
            .map(|t| Stroke {
                expected: key,
                typed: key,
                previous: after,
                next: None,
                time: Some(*t),
            })
            .collect()
    }

    fn learned(strokes: &[Vec<Stroke>]) -> KeyStats {
        let mut stats = KeyStats::default();
        stats.learn(&strokes.concat());
        stats
    }

    fn tips(stats: &KeyStats) -> Vec<String> {
        stats.tips().iter().map(es).collect()
    }

    /// 200 hits on `a`, then 20 keystrokes on `p`: 10 typed as `o`.
    fn weak_p() -> KeyStats {
        let mut stats = learned(&[
            strokes('a', 'a', None, 200),
            strokes('p', 'o', None, 5),
            strokes('p', 'p', None, 5),
        ]);
        assert!(
            stats.weak_keys().is_empty()
                && stats.tips().is_empty()
                && stats.miss_rate("p").is_none(),
            "10 keystrokes on p are not enough"
        );
        stats.learn(&[strokes('p', 'o', None, 10), strokes('p', 'p', None, 10)].concat());
        stats
    }

    fn paired() -> KeyStats {
        learned(&[
            strokes('a', 'a', None, 300),
            strokes('q', 'q', Some('u'), 100),
            strokes('q', 'w', Some('e'), 12),
            strokes('q', 'q', Some('e'), 12),
        ])
    }

    #[test]
    fn a_key_is_weak_once_enough_keystrokes_show_it_fails_more_than_the_rest() {
        let stats = weak_p();
        assert_eq!(
            (stats.weak_keys(), stats.weak_pairs()),
            (vec!["p".to_string()], vec![])
        );
        assert!(
            (stats.miss_rate("p").unwrap() - 0.5).abs() < 0.001
                && stats.miss_rate("a") == Some(0.0)
        );
        assert_eq!(
            tips(&stats),
            [
                "Fallas «P» el 50% de las veces: escribes «O», la tecla de al lado. La mano derecha se te va hacia la izquierda; recoloca los índices en F y J."
            ]
        );
        // Rounds fade only the keys and pairs they contain: a weak key that stops coming up keeps its tip, and one
        // practised without misses forgets the old ones faster than plain counts would.
        let mut faded = stats.clone();
        for _ in 0..30 {
            faded.learn(&strokes('a', 'a', None, 10));
        }
        assert!(faded.weak_keys() == ["p"] && (faded.miss_rate("p").unwrap() - 0.5).abs() < 0.001);
        for _ in 0..20 {
            faded.learn(&strokes('p', 'p', None, 5));
        }
        // 14.9/129.8 = 0.115 without fading
        assert!(
            faded.miss_rate("p").unwrap() < 0.105,
            "{:?}",
            faded.miss_rate("p")
        );
        // Adaptive practice: 2 of 4 characters are weak.
        assert_eq!(
            (
                stats.weight()(&Quote::new("aaaa")),
                stats.weight()(&Quote::new("Papa"))
            ),
            (1.0, 16.0)
        );
    }

    #[test]
    fn errors_spread_evenly_point_at_no_key() {
        let even = learned(
            &['a', 'b']
                .map(|key| [strokes(key, key, None, 90), strokes(key, 'x', None, 10)].concat()),
        );
        assert!(even.weak_keys().is_empty() && even.tips().is_empty());
    }

    #[test]
    fn a_pair_is_weak_when_the_key_fails_more_after_that_one_key() {
        let paired = paired();
        assert_eq!(paired.weak_pairs(), ["eq"]);
        assert_eq!(
            tips(&paired).last().unwrap(),
            "Fallas «Q» sobre todo después de «E» (el 50% de las veces). Las dos van con la mano izquierda: al pulsar «E» la mano se mueve y pierde su sitio. Vuelve a la fila central antes de «Q»."
        );
        let only_pair = learned(&[
            strokes('q', 'q', Some('u'), 100),
            strokes('q', 'w', Some('e'), 12),
            strokes('q', 'q', Some('e'), 12),
        ]);
        // 1 of 6 characters closes a weak pair.
        assert!(
            only_pair.weak_keys().is_empty() && only_pair.weight()(&Quote::new("que eq")) == 6.0
        );
    }

    fn tip(key: char, typed: char, next: Option<char>) -> String {
        let miss = Stroke {
            expected: key,
            typed,
            previous: None,
            next,
            time: None,
        };
        tips(&learned(&[strokes('a', 'a', None, 200), vec![miss; 20]]))
            .into_iter()
            .next()
            .unwrap_or_default()
    }

    #[test]
    fn a_weak_key_tip_names_the_cause() {
        let ends = [
            (
                tip('o', 'l', Some('l')),
                "te la saltas y escribes la letra siguiente. Tus dedos van por delante; baja el ritmo en esa letra.",
            ),
            (
                tip('P', 'p', None),
                "por la mayúscula. Mantén Shift con el meñique de la otra mano hasta soltar la letra.",
            ),
            (
                tip('á', 'a', None),
                "por el acento. Pulsa primero el acento y después la vocal, sin correr entre las dos.",
            ),
            (
                tip('o', 'l', None),
                "escribes «L», el mismo dedo en otra fila. Mueve solo el anular derecho hasta la fila superior, sin desplazar la mano.",
            ),
            (
                tip('p', 'q', None),
                "escribes «Q», la misma posición en la otra mano. «P» va con el meñique derecho.",
            ),
            // Shift and accents fail both ways: one missing, or one too many.
            (
                tip('p', 'P', None),
                "por una mayúscula de más. Suelta Shift antes de pulsar la letra.",
            ),
            (
                tip('e', 'é', None),
                "por un acento de más. Mira si la palabra lo lleva antes de pulsar el acento.",
            ),
            (
                tip('b', 'v', None),
                "escribes «V», la tecla de al lado. Las dos van con el índice izquierdo: estira solo el dedo hasta «B» y devuélvelo a su sitio.",
            ),
            (
                tip('e', 'p', None),
                "sueles escribir «P». «E» va con el corazón izquierdo; practícala despacio hasta que salga sola.",
            ),
        ];
        for (tip, end) in ends {
            assert!(tip.starts_with("Fallas «") && tip.ends_with(end), "{tip}");
        }
        assert_eq!(
            tip(',', '.', None),
            "Fallas «,» el 100% de las veces: sueles escribir «.». Practícala despacio hasta que salga sola."
        );
        assert!(
            tip(' ', 'x', None)
                .starts_with("Fallas «espacio» el 100% de las veces: sueles escribir «X».")
        );
    }

    #[test]
    fn a_weak_key_graduates_when_a_round_lowers_its_own_miss_rate() {
        let weak_p = learned(&[
            strokes('a', 'a', None, 180),
            strokes('a', 's', None, 20),
            strokes('p', 'o', None, 10),
            strokes('p', 'p', None, 10),
        ]);
        assert!(weak_p.weak_keys() == ["p"] && weak_p.progress(&weak_p).is_none());
        let after = |more: &[Stroke]| {
            let mut stats = weak_p.clone();
            stats.learn(more);
            stats
        };
        let improved = after(&strokes('p', 'p', None, 60));
        assert!(improved.weak_keys().is_empty());
        assert_eq!(
            improved.progress(&weak_p).map(|m| es(&m)).as_deref(),
            Some("«P» ya no es una tecla débil.")
        );
        // Still weak although it went down: no message.
        let not_yet = after(&strokes('p', 'p', None, 5));
        assert!(not_yet.weak_keys() == ["p"] && not_yet.progress(&weak_p).is_none());
        // Off the list only because the overall miss rate went up: no message.
        let worse = after(&strokes('a', 's', None, 200));
        assert!(!worse.weak_keys().contains(&"p".to_string()) && worse.progress(&weak_p).is_none());
        // A pair graduates the same way, and a key comes first when both do.
        let paired = paired();
        let mut pair_done = paired.clone();
        pair_done.learn(&strokes('q', 'q', Some('e'), 200));
        assert!(pair_done.weak_pairs().is_empty());
        assert_eq!(
            pair_done.progress(&paired).map(|m| es(&m)).as_deref(),
            Some("«Q» después de «E» ya no es un par débil.")
        );
        let both = after(
            &[
                strokes('q', 'q', Some('u'), 100),
                strokes('q', 'w', Some('e'), 12),
                strokes('q', 'q', Some('e'), 12),
            ]
            .concat(),
        );
        let mut both_done = both.clone();
        both_done.learn(
            &[
                strokes('q', 'q', Some('e'), 200),
                strokes('p', 'p', None, 200),
            ]
            .concat(),
        );
        assert!(both.weak_keys().contains(&"p".to_string()) && both.weak_pairs() == ["eq"]);
        assert!(
            !both_done.weak_keys().contains(&"p".to_string())
                && !both_done.weak_pairs().contains(&"eq".to_string())
        );
        assert_eq!(
            both_done.progress(&both).map(|m| es(&m)).as_deref(),
            Some("«P» ya no es una tecla débil.")
        );
    }

    #[test]
    fn fingers_and_hands_sum_the_keys_they_type() {
        assert_eq!(
            FINGER_NAMES.map(es_text),
            [
                "meñique izquierdo",
                "anular izquierdo",
                "corazón izquierdo",
                "índice izquierdo",
                "índice derecho",
                "corazón derecho",
                "anular derecho",
                "meñique derecho"
            ]
        );
        // Accents count with their letter; the space bar belongs to no finger.
        let hands = learned(&[
            strokes('f', 'f', None, 15),
            strokes('g', 'h', None, 5),
            strokes('á', 'a', None, 10),
            strokes('j', 'j', None, 19),
            strokes('p', 'p', None, 30),
            strokes(' ', 'x', None, 30),
        ]);
        let fingers: Vec<Option<f64>> = (0..9).map(|i| hands.finger_miss_rate(i)).collect();
        assert_eq!(
            fingers,
            [
                None,
                None,
                None,
                Some(0.25),
                None,
                None,
                None,
                Some(0.0),
                None
            ]
        );
        assert_eq!(
            (hands.hand_miss_rate(true), hands.hand_miss_rate(false)),
            (Some(0.5), Some(0.0))
        );
        assert_eq!(KeyStats::default().hand_miss_rate(true), None);
    }

    #[test]
    fn a_key_is_slow_once_enough_timed_keystrokes_show_it_takes_longer() {
        let not_enough = learned(&[
            timed_hits('a', None, &[0.1; 180]),
            timed_hits('b', None, &[0.2; 19]),
            strokes('b', 'b', None, 1),
        ]);
        assert!(
            not_enough.slow_keys().is_empty()
                && not_enough.slowness("b").is_none()
                && not_enough.tips().is_empty()
        );
        let slow_b = learned(&[
            timed_hits('a', None, &[0.1; 180]),
            timed_hits('b', None, &[0.2; 20]),
        ]);
        assert!(
            slow_b.slow_keys() == ["b"]
                && slow_b.slow_pairs().is_empty()
                && slow_b.weak_keys().is_empty()
        );
        assert!(
            (slow_b.slowness("b").unwrap() - (0.2 / 0.11 - 1.0)).abs() < 1e-9
                && slow_b.slowness("a").unwrap() < 0.0
        );
        assert_eq!(
            tips(&slow_b),
            [
                "Dudas en «B»: tardas un 82% más que en el resto. Es un estiramiento del índice izquierdo: alarga el dedo sin mover la mano y vuelve a la F."
            ]
        );
        // A key above the bar on average but too uneven to be sure is not slow.
        let jumpy: Vec<f64> = (0..20)
            .map(|i| if i % 2 == 0 { 0.05 } else { 0.55 })
            .collect();
        let uneven = learned(&[
            timed_hits('a', None, &[0.25; 200]),
            timed_hits('b', None, &jumpy),
        ]);
        assert!(uneven.slow_keys().is_empty() && uneven.slowness("b").unwrap() > 0.0);
        // Slow keys and pairs weigh a quote like weak ones: 2 of 4 characters are slow.
        assert_eq!(slow_b.weight()(&Quote::new("abab")), 16.0);
        let slow_pair = learned(&[
            timed_hits('e', None, &[0.1; 100]),
            timed_hits('e', Some('d'), &[0.2; 20]),
        ]);
        assert!(slow_pair.slow_keys().is_empty() && slow_pair.slow_pairs() == ["de"]);
        assert_eq!(slow_pair.weight()(&Quote::new("de e")), 8.5);
    }

    fn slow_tip(key: char, after: Option<char>) -> String {
        let rest = timed_hits(if after.is_none() { 'a' } else { key }, None, &[0.1; 100]);
        tips(&learned(&[rest, timed_hits(key, after, &[0.2; 20])]))
            .pop()
            .unwrap_or_default()
    }

    #[test]
    fn a_slow_tip_names_the_cause_from_where_the_fingers_are() {
        assert_eq!(
            slow_tip('p', None),
            "Dudas en «P»: tardas un 71% más que en el resto. Está en la fila superior: mueve solo el meñique derecho y vuelve a la fila central."
        );
        assert!(slow_tip('s', None).ends_with(
            "en el resto. Va con el anular izquierdo; practícala despacio hasta que salga sola."
        ));
        assert!(slow_tip('h', None).ends_with("en el resto. Es un estiramiento del índice derecho: alarga el dedo sin mover la mano y vuelve a la J."));
        assert_eq!(
            slow_tip(',', None),
            "Dudas en «,»: tardas un 71% más que en el resto."
        );
        assert_eq!(
            slow_tip('e', Some('d')),
            "Dudas en «E» después de «D»: tardas un 71% más que en otras «E». Las dos van con el corazón izquierdo: mueve el dedo directo de una a otra, sin volver a la fila central."
        );
        assert!(slow_tip('e', Some('e')).ends_with(
            "otras «E». Es una letra doble: pulsa dos veces seguidas sin levantar la mano."
        ));
        assert!(slow_tip('e', Some('s')).ends_with("otras «E». Cambias de fila con la mano izquierda: deja la muñeca quieta y mueve solo los dedos."));
        assert!(slow_tip('e', Some('w')).ends_with(
            "otras «E». Las dos van con la mano izquierda: encadénalas como un solo gesto."
        ));
        assert!(slow_tip('e', Some('j')).ends_with("otras «E». Van con manos distintas: prepara la segunda mano mientras pulsas la primera."));
        // Weak keys come first, then slow ones.
        let both = learned(&[
            timed_hits('a', None, &[0.1; 180]),
            strokes('p', 'o', None, 10),
            timed_hits('p', None, &[0.1; 10]),
            timed_hits('b', None, &[0.2; 20]),
        ]);
        let tips = tips(&both);
        assert!(
            tips.len() == 2
                && tips[0].starts_with("Fallas «P»")
                && tips[1].starts_with("Dudas en «B»"),
            "{tips:?}"
        );
    }

    #[test]
    fn the_other_weak_pair_tips() {
        let pair_tip = |first: char, key: char| {
            let stats = learned(&[
                strokes('a', 'a', None, 300),
                strokes(key, key, Some('u'), 100),
                strokes(key, 'x', Some(first), 12),
                strokes(key, key, Some(first), 12),
            ]);
            assert_eq!(stats.weak_pairs(), [format!("{first}{key}")]);
            tips(&stats).pop().unwrap()
        };
        assert!(pair_tip('l', 'l').ends_with(
            "veces). Es una letra doble: pulsa dos veces con calma, sin rebotar el dedo."
        ));
        assert!(pair_tip('d', 'e').ends_with(
            "veces). Las dos van con el corazón izquierdo: ese salto es lento, baja el ritmo ahí."
        ));
        assert!(pair_tip('j', 'e').ends_with("veces). Van con manos distintas: no cambies de mano con prisa y mantén los índices en F y J."));
    }

    #[test]
    fn stats_json_holds_totals_only_under_the_reference_names() {
        let mut twice = KeyStats::default();
        for _ in 0..2 {
            twice.learn(&timed_hits('x', Some('w'), &[0.3]));
        }
        let saved: serde_json::Value = serde_json::from_str(&twice.to_json()).unwrap();
        let names: Vec<&String> = saved.as_object().unwrap().keys().collect();
        assert_eq!(names, ["keys", "pairs", "slips", "keyTimes", "pairTimes"]);
        let x = &saved["keyTimes"]["x"];
        assert_eq!(
            x.as_object().unwrap().keys().collect::<Vec<_>>(),
            ["count", "sum", "squares"]
        );
        let near = |name: &str, value: f64| (x[name].as_f64().unwrap() - value).abs() < 1e-9;
        assert!(
            near("count", 1.98) && near("sum", 0.594) && near("squares", 0.1782),
            "{x}"
        );
        assert_eq!(
            &saved["pairTimes"]["wx"], x,
            "pair timing faded like the key"
        );
        assert_eq!(KeyStats::from_json(&twice.to_json()), twice);
    }

    #[test]
    fn a_stats_file_written_by_hand_or_before_the_timings_loads() {
        let pinned = r#"{"keys":{"a":{"hits":200,"misses":0},"p":{"hits":15,"misses":15}},"pairs":{},"slips":{"p":{"o":15}}}"#;
        let stats = KeyStats::from_json(pinned);
        assert!(stats.miss_rate("p") == Some(0.5) && stats.weak_keys() == ["p"]);
        let untimed = r#"{"keys":{"p":{"hits":1,"misses":2}},"pairs":{"ap":{"hits":1,"misses":0}},"slips":{"p":{"o":2}}}"#;
        assert_eq!(
            KeyStats::from_json(untimed),
            learned(&[strokes('p', 'o', None, 2), strokes('p', 'p', Some('a'), 1)])
        );
        // Zero times load, and neither the tips nor the slowness divide by zero.
        let zero_pair = r#"{"keys":{},"pairs":{},"slips":{},"keyTimes":{"e":{"count":20,"sum":0,"squares":0},"a":{"count":100,"sum":10,"squares":1}},"pairTimes":{"de":{"count":20,"sum":4,"squares":0.8}}}"#;
        assert_eq!(
            tips(&KeyStats::from_json(zero_pair)),
            [
                "Dudas en «A»: tardas un 20% más que en el resto. Va con el meñique izquierdo; practícala despacio hasta que salga sola."
            ]
        );
        let zero_all = r#"{"keys":{},"pairs":{},"slips":{},"keyTimes":{"a":{"count":20,"sum":0,"squares":0}}}"#;
        assert_eq!(KeyStats::from_json(zero_all).slowness("a"), None);
        // A file that cannot be used, or with counts the app never writes, starts empty.
        let broken = [
            "nope".to_string(),
            String::new(),
            r#"{"keys":{},"pairs":{}}"#.to_string(),
            pinned.replace(r#""misses":15"#, r#""misses":-15"#),
            pinned.replace(r#"{"o":15}"#, r#"{"o":-1}"#),
            pinned.replace(
                r#""pairs":{}"#,
                r#""pairs":{},"keyTimes":{"p":{"count":2,"sum":-1,"squares":1}}"#,
            ),
        ];
        for text in broken {
            assert_eq!(KeyStats::from_json(&text), KeyStats::default(), "{text}");
        }
    }
}
