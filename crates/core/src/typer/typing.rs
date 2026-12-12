//! Collections and quotes, how a round's text is picked and laid out, and the
//! history with what it earns (`Typing.swift`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::sync::{Arc, OnceLock};

use serde::{Deserialize, Serialize};

use super::{Arg, Message};
use crate::usage::time::{DAY, civil_from_days, parse_iso_ms};

/// The language of the quotes, not of the interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lang {
    Es,
    En,
}

impl Lang {
    pub fn toggled(self) -> Lang {
        if self == Lang::Es { Lang::En } else { Lang::Es }
    }

    /// Its own name, the same in every interface language.
    pub fn label(self) -> &'static str {
        if self == Lang::Es {
            "Español"
        } else {
            "English"
        }
    }
}

/// A quote to type: one or more sentences typed in a single go; `source` names the work it is quoted from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quote {
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

impl Quote {
    pub fn new(text: &str) -> Self {
        Self {
            text: text.to_string(),
            source: None,
        }
    }
}

/// A set of quotes to practice with: built in, or parsed from a JSON file of the collections folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Collection {
    pub id: String,
    pub name: String,
    // Shared, so listing the collections again never copies a quote.
    pub es: Arc<[Quote]>,
    pub en: Arc<[Quote]>,
}

/// Longest quote kept from a file: 90 seconds at 40 wpm.
pub const MAX_CHARS: usize = 300;
/// Largest collection file read.
pub const MAX_BYTES: usize = 1_000_000;

/// The catalog key of each built-in collection's name, in the order of `data/collections.json`.
const BUILT_IN: [(&str, &str); 6] = [
    ("general", "typer.collection.general"),
    ("stoic", "typer.collection.stoic"),
    ("programming", "typer.collection.programming"),
    ("art-of-war", "typer.collection.art_of_war"),
    ("cinema", "typer.collection.cinema"),
    ("books", "typer.collection.books"),
];

/// What one file of the collections folder turned out to be, for [`Collection::load`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileContent {
    NotRegular,
    /// Over [`MAX_BYTES`] on disk: not read.
    TooBig,
    /// The read failed, with the system's own words.
    Unreadable(String),
    Bytes(Vec<u8>),
}

/// A file of the collections folder that could not be used, or only in part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub file: String,
    pub message: Message,
}

impl Collection {
    pub fn quotes(&self, lang: Lang) -> &[Quote] {
        if lang == Lang::Es { &self.es } else { &self.en }
    }

    /// The collections that ship with the app, General first, each named by `name(catalog key)`.
    /// The quotes are parsed once, on the first call.
    pub fn built_in(name: &dyn Fn(&'static str) -> String) -> Vec<Collection> {
        #[derive(Deserialize)]
        struct Raw {
            id: String,
            es: Vec<Quote>,
            en: Vec<Quote>,
        }
        static QUOTES: OnceLock<Vec<Collection>> = OnceLock::new();
        let quotes = QUOTES.get_or_init(|| {
            let raw: Vec<Raw> = serde_json::from_str(include_str!("data/collections.json"))
                .expect("the built-in collections parse");
            raw.into_iter()
                .map(|c| Collection {
                    id: c.id,
                    name: String::new(),
                    es: c.es.into(),
                    en: c.en.into(),
                })
                .collect()
        });
        quotes
            .iter()
            .zip(BUILT_IN)
            .map(|(collection, (id, key))| {
                debug_assert_eq!(collection.id, id);
                Collection {
                    name: name(key),
                    ..collection.clone()
                }
            })
            .collect()
    }

    /// The id a file of the collections folder loads under.
    pub fn file_id(file_name: &str) -> String {
        format!("file:{file_name}")
    }

    /// The JSON format users write: `{"name": "…", "quotes": [{"text": "…", "source": "…"}]}`.
    /// The quotes are used whatever language is selected. Returns the collection and how many quotes were skipped.
    pub fn parse(data: &[u8], id: &str) -> Result<(Collection, usize), Message> {
        #[derive(Deserialize)]
        struct File {
            name: String,
            quotes: Vec<Quote>,
        }
        if data.len() > MAX_BYTES {
            return Err(Message::new("typer.collection.error.too_big"));
        }
        // shortcut: UTF-8 only (with or without a byte order mark); decode UTF-16 if Windows users ask.
        let file: File = std::str::from_utf8(data)
            .ok()
            .map(|text| text.strip_prefix('\u{FEFF}').unwrap_or(text))
            .and_then(|text| serde_json::from_str(text).ok())
            .ok_or(Message::new("typer.collection.error.invalid_json"))?;
        let name = file.name.trim_matches(is_space);
        if name.is_empty() {
            return Err(Message::new("typer.collection.error.no_name"));
        }
        let total = file.quotes.len();
        let quotes: Vec<Quote> = file
            .quotes
            .into_iter()
            .map(|quote| Quote {
                text: composed(&quote.text)
                    .split(is_space)
                    .filter(|word| !word.is_empty())
                    .collect::<Vec<_>>()
                    .join(" "),
                source: quote.source,
            })
            .filter(|quote| {
                !quote.text.is_empty()
                    && quote.text.chars().count() <= MAX_CHARS
                    && !quote.text.chars().any(is_wide)
            })
            .collect();
        if quotes.is_empty() {
            return Err(Message::with(
                "typer.collection.error.no_quotes",
                vec![Arg::Text(MAX_CHARS.to_string())],
            ));
        }
        let quotes: Arc<[Quote]> = quotes.into();
        let skipped = total - quotes.len();
        Ok((
            Collection {
                id: id.to_string(),
                name: name.to_string(),
                es: quotes.clone(),
                en: quotes,
            },
            skipped,
        ))
    }

    /// Every `*.json` of the collections folder (`files`: file name and what the app found there), by file name,
    /// plus one problem per file that could not be used.
    pub fn load(mut files: Vec<(String, FileContent)>) -> (Vec<Collection>, Vec<Problem>) {
        files.retain(|(name, _)| {
            name.rsplit_once('.')
                .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("json"))
        });
        files.sort_by(|a, b| a.0.cmp(&b.0));
        let mut collections = Vec::new();
        let mut problems = Vec::new();
        for (file, content) in files {
            let message = match content {
                FileContent::NotRegular => Message::new("typer.collection.error.not_regular"),
                FileContent::TooBig => Message::new("typer.collection.error.too_big"),
                FileContent::Unreadable(why) => {
                    Message::with("typer.collection.error.unreadable", vec![Arg::Text(why)])
                }
                FileContent::Bytes(data) => {
                    match Collection::parse(&data, &Collection::file_id(&file)) {
                        Err(message) => message,
                        Ok((collection, skipped)) => {
                            collections.push(collection);
                            if skipped == 0 {
                                continue;
                            }
                            Message::with(
                                "typer.collection.error.skipped",
                                vec![
                                    Arg::Text(skipped.to_string()),
                                    Arg::Text(MAX_CHARS.to_string()),
                                ],
                            )
                        }
                    }
                }
            };
            problems.push(Problem { file, message });
        }
        (collections, problems)
    }
}

#[derive(Deserialize)]
struct Unicode {
    wide: Vec<(u32, u32)>,
    whitespace: Vec<(u32, u32)>,
}

/// The ranges Swift's own tables give (`data/unicode.json`, exported from the reference), sorted.
fn unicode() -> &'static Unicode {
    static TABLES: OnceLock<Unicode> = OnceLock::new();
    TABLES.get_or_init(|| {
        serde_json::from_str(include_str!("data/unicode.json")).expect("the unicode tables parse")
    })
}

fn in_ranges(c: char, ranges: &[(u32, u32)]) -> bool {
    let at = ranges.partition_point(|range| range.1 < c as u32);
    ranges.get(at).is_some_and(|range| range.0 <= c as u32)
}

/// Emoji and CJK, kana, Hangul or fullwidth characters take two monospaced cells and break the manual wrap.
// shortcut: a fixed list of ranges, not real glyph measurement; measure with text layout if other wide scripts show up.
pub fn is_wide(c: char) -> bool {
    in_ranges(c, &unicode().wide)
}

fn is_space(c: char) -> bool {
    in_ranges(c, &unicode().whitespace)
}

/// A letter followed by its combining accent, for each accent of [`composed`]: the mark, the letters, the results.
const COMPOSITIONS: [(char, &str, &str); 6] = [
    ('\u{300}', "aeiouAEIOU", "àèìòùÀÈÌÒÙ"),
    ('\u{301}', "aeiouyAEIOUY", "áéíóúýÁÉÍÓÚÝ"),
    ('\u{302}', "aeiouAEIOU", "âêîôûÂÊÎÔÛ"),
    ('\u{303}', "anoANO", "ãñõÃÑÕ"),
    ('\u{308}', "aeiouyAEIOU", "äëïöüÿÄËÏÖÜ"),
    ('\u{327}', "cC", "çÇ"),
];

/// `text` with each letter and its combining accent as the one character a keyboard types (`n` + `◌̃` → `ñ`).
// shortcut: the accents of Western European Latin only, there is no Unicode normalization here; add a table or a crate if other scripts show up.
fn composed(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let joined =
            COMPOSITIONS
                .iter()
                .find(|(mark, ..)| *mark == c)
                .and_then(|(_, letters, results)| {
                    let at = letters.chars().position(|letter| out.ends_with(letter))?;
                    results.chars().nth(at)
                });
        match joined {
            Some(joined) => {
                out.pop();
                out.push(joined);
            }
            None => out.push(c),
        }
    }
    out
}

// shortcut: folds Latin letters only (Latin-1 and Latin Extended-A); use a Unicode table if other scripts show up.
const FOLD_FROM: &str =
    "àáâãäåçèéêëìíîïñòóôõöùúûüýÿāăąćĉċčďēĕėęěĝğġģĥĩīĭįĵķĺļľńņňōŏőŕŗřśŝşšţťũūŭůűųŵŷźżž";
const FOLD_TO: &str =
    "aaaaaaceeeeiiiinooooouuuuyyaaaccccdeeeeegggghiiiijklllnnnooorrrssssttuuuuuuwyzzz";

/// The lowercase letter `c` without its accent.
pub(super) fn unaccented(c: char) -> char {
    FOLD_FROM
        .chars()
        .position(|from| from == c)
        .map_or(c, |at| FOLD_TO.as_bytes()[at] as char)
}

fn folded(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars().flat_map(char::to_lowercase) {
        match c {
            'ß' => out.push_str("ss"),
            // Combining accents, as in decomposed text.
            '\u{300}'..='\u{36F}' => {}
            _ => out.push(unaccented(c)),
        }
    }
    out
}

/// Whether `hay` holds `needle`, whatever the case and the accents: how the picker filters.
pub fn contains(hay: &str, needle: &str) -> bool {
    folded(hay).contains(&folded(needle))
}

/// Characters a typist at `wpm` covers in `seconds` (a "word" is 5 characters).
pub fn chars_for(wpm: f64, seconds: f64) -> usize {
    (wpm * 5.0 * seconds / 60.0) as usize
}

/// The ghost's place on the progress bar: how much of a `length`-character text a typist at `pace` covers in `seconds`,
/// stopping at the end. None without a pace (an empty history) or a text.
pub fn ghost_fraction(pace: Option<f64>, seconds: f64, length: usize) -> Option<f64> {
    let pace = pace.filter(|_| length > 0)?;
    Some((chars_for(pace, seconds) as f64 / length as f64).min(1.0))
}

/// Whole shuffled quotes whose space-joined text reaches `chars` characters without passing `max_chars`. Quotes that
/// fit come first; an oversize one is taken only when none fits, so the round is never empty. With a `weight`, a
/// quote twice as heavy is twice as likely to come first. `random` draws in 0..1.
pub fn pick_quotes(
    quotes: &[Quote],
    chars: usize,
    max_chars: usize,
    weight: Option<&dyn Fn(&Quote) -> f64>,
    random: &mut dyn FnMut() -> f64,
) -> Vec<Quote> {
    let mut shuffled: Vec<&Quote> = quotes.iter().collect();
    match weight {
        // Weighted shuffle (Efraimidis–Spirakis): sort by an exponential draw divided by the weight.
        Some(weight) => {
            let mut drawn: Vec<(f64, &Quote)> = shuffled
                .iter()
                .map(|quote| (-(1.0 - random()).ln() / weight(quote), *quote))
                .collect();
            drawn.sort_by(|a, b| a.0.total_cmp(&b.0));
            shuffled = drawn.into_iter().map(|(_, quote)| quote).collect();
        }
        None => {
            for last in (1..shuffled.len()).rev() {
                shuffled.swap(last, ((random() * (last + 1) as f64) as usize).min(last));
            }
        }
    }
    let size = |quote: &Quote| quote.text.chars().count();
    let (fit, over): (Vec<&Quote>, Vec<&Quote>) = shuffled
        .into_iter()
        .partition(|quote| size(quote) <= max_chars);
    let mut picked: Vec<Quote> = Vec::new();
    let mut length = 0;
    for next in fit.into_iter().chain(over) {
        if picked.is_empty() {
            length = size(next);
        } else if length >= chars {
            break;
        } else if length + 1 + size(next) <= max_chars {
            length += 1 + size(next);
        } else {
            continue;
        }
        picked.push(next.clone());
    }
    picked
}

/// Word-wraps `text` into lines of at most `width` characters. Each line keeps its trailing space,
/// so the ranges are contiguous and cover the whole text.
pub fn wrap_lines(text: &[char], width: usize) -> Vec<Range<usize>> {
    let mut lines = Vec::new();
    let mut start = 0;
    while start < text.len() {
        if text.len() - start <= width {
            lines.push(start..text.len());
            break;
        }
        // A space right after `width` characters may hang at the end of the line.
        let space = (start..=start + width)
            .rev()
            .find(|&i| text[i] == ' ')
            .filter(|&i| i > start);
        // A zero width would never advance.
        let end = space.map_or(start + width.max(1), |i| i + 1);
        lines.push(start..end);
        start = end;
    }
    lines
}

/// How a character of the round is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Correct,
    Wrong,
    Cursor,
    Pending,
}

/// Splits `range` of `target` into runs of characters drawn alike, so a line is a few styled strings, not one per character.
pub fn mark_runs(
    target: &[char],
    typed: &[char],
    range: Range<usize>,
) -> Vec<(Range<usize>, Mark)> {
    let mut runs: Vec<(Range<usize>, Mark)> = Vec::new();
    for i in range {
        let mark = match typed.get(i) {
            Some(c) if *c == target[i] => Mark::Correct,
            Some(_) => Mark::Wrong,
            None if i == typed.len() => Mark::Cursor,
            None => Mark::Pending,
        };
        match runs.last_mut() {
            Some((run, last)) if *last == mark => run.end = i + 1,
            _ => runs.push((i..i + 1, mark)),
        }
    }
    runs
}

/// The lines to draw around the cursor, as indices into the wrapped lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineWindow {
    /// The dimmed line before the sharp ones.
    pub before: Option<usize>,
    pub focus: Range<usize>,
    /// The dimmed line after them.
    pub after: Option<usize>,
}

/// Line indices to draw around the cursor: up to `focus` sharp lines (3 in the panel), plus one dimmed before and after.
pub fn line_window(lines: &[Range<usize>], cursor: usize, focus: usize) -> LineWindow {
    if lines.is_empty() {
        return LineWindow {
            before: None,
            focus: 0..0,
            after: None,
        };
    }
    let current = lines
        .iter()
        .rposition(|line| line.start <= cursor)
        .unwrap_or(0);
    // Keep the line before the cursor in focus once you are past the first one.
    let first = current
        .saturating_sub(1)
        .min(lines.len().saturating_sub(focus));
    let end = (first + focus).min(lines.len());
    LineWindow {
        before: first.checked_sub(1),
        focus: first..end,
        after: (end < lines.len()).then_some(end),
    }
}

/// One finished round, as `history.json` keeps it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RoundResult {
    /// Unix seconds; in the file, ISO 8601 in UTC (`2026-10-24T18:00:35Z`).
    #[serde(with = "iso_date")]
    pub date: i64,
    pub lang: Lang,
    pub wpm: f64,
    pub accuracy: f64,
    pub seconds: f64,
}

mod iso_date {
    use super::{DAY, civil_from_days, parse_iso_ms};
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(date: &i64, serializer: S) -> Result<S::Ok, S::Error> {
        let (year, month, day) = civil_from_days(date.div_euclid(DAY));
        let rest = date.rem_euclid(DAY);
        let (hour, minute, second) = (rest / 3600, rest % 3600 / 60, rest % 60);
        serializer.serialize_str(&format!(
            "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z"
        ))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<i64, D::Error> {
        let text = String::deserialize(deserializer)?;
        parse_iso_ms(&text)
            .map(|ms| ms.div_euclid(1000))
            .ok_or_else(|| D::Error::custom("not a date"))
    }
}

/// What the app found where `history.json` lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistoryFile {
    /// No file: an empty history, the only case that is one.
    Missing,
    /// The file is there and the read failed.
    Unreadable,
    Text(String),
}

/// The finished rounds, oldest first.
#[derive(Debug, Clone, PartialEq)]
pub struct History {
    rounds: Vec<RoundResult>,
    writable: bool,
}

impl History {
    /// Any read or decode error makes it read-only: the file is kept as is and `add` reports it.
    pub fn read(file: HistoryFile) -> History {
        let mut history = History {
            rounds: Vec::new(),
            writable: true,
        };
        history.refresh(file);
        history
    }

    fn refresh(&mut self, file: HistoryFile) {
        match file {
            HistoryFile::Missing => {}
            HistoryFile::Unreadable => self.writable = false,
            HistoryFile::Text(text) => match Self::decode(&text) {
                Some(rounds) => self.rounds = rounds,
                None => self.writable = false,
            },
        }
    }

    /// The rounds in `text`; None for a malformed file and for a round with values the app never writes
    /// (a hand edit, a synced file): the next round is sized from them.
    fn decode(text: &str) -> Option<Vec<RoundResult>> {
        let rounds: Vec<RoundResult> =
            serde_json::from_str(text.strip_prefix('\u{FEFF}').unwrap_or(text)).ok()?;
        rounds
            .iter()
            .all(|r| {
                (0.0..=10_000.0).contains(&r.wpm)
                    && (0.0..=1.0).contains(&r.accuracy)
                    && (0.0..=86_400.0).contains(&r.seconds)
            })
            .then_some(rounds)
    }

    pub fn rounds(&self) -> &[RoundResult] {
        &self.rounds
    }

    /// False when an existing file could not be read or decoded: the rounds here are not the file's.
    pub fn writable(&self) -> bool {
        self.writable
    }

    /// The mean WPM of the last 10 rounds; None with no history.
    pub fn recent_wpm(&self) -> Option<f64> {
        let recent = &self.rounds[self.rounds.len().saturating_sub(10)..];
        (!recent.is_empty())
            .then(|| recent.iter().map(|r| r.wpm).sum::<f64>() / recent.len() as f64)
    }

    /// Appends `round` and returns the new text of the file. `fresh` reads the file again first: another running
    /// instance may have saved rounds since. A file that turned unreadable since then is kept: the history becomes
    /// read-only and this is an error, as it is for one that already was.
    pub fn add(
        &mut self,
        round: RoundResult,
        fresh: impl FnOnce() -> HistoryFile,
    ) -> Result<String, Message> {
        if self.writable {
            self.refresh(fresh());
        }
        self.rounds.push(round);
        if !self.writable {
            return Err(Message::new("typer.history.read_only"));
        }
        // Dates, numbers and a language always serialize, so this error is never the one returned.
        serde_json::to_string_pretty(&self.rounds)
            .map_err(|_| Message::new("typer.history.read_only"))
    }
}

/// Rounds a day needs to meet the daily goal (fixed).
pub const DAILY_GOAL: usize = 3;

/// Something the history earns by its rules: the catalog keys of its name and of the rule a list shows next to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Achievement {
    pub name: &'static str,
    pub rule: &'static str,
}

const fn achievement(name: &'static str, rule: &'static str) -> Achievement {
    Achievement { name, rule }
}

/// Every achievement, in the order the list shows them.
pub const ACHIEVEMENTS: [Achievement; 12] = [
    achievement(
        "typer.achievement.first_round.name",
        "typer.achievement.first_round.rule",
    ),
    achievement(
        "typer.achievement.rounds_100.name",
        "typer.achievement.rounds_100.rule",
    ),
    achievement(
        "typer.achievement.rounds_500.name",
        "typer.achievement.rounds_500.rule",
    ),
    achievement(
        "typer.achievement.rounds_1000.name",
        "typer.achievement.rounds_1000.rule",
    ),
    achievement(
        "typer.achievement.flawless.name",
        "typer.achievement.flawless.rule",
    ),
    achievement(
        "typer.achievement.wpm_50.name",
        "typer.achievement.wpm_50.rule",
    ),
    achievement(
        "typer.achievement.wpm_60.name",
        "typer.achievement.wpm_60.rule",
    ),
    achievement(
        "typer.achievement.wpm_80.name",
        "typer.achievement.wpm_80.rule",
    ),
    achievement(
        "typer.achievement.wpm_100.name",
        "typer.achievement.wpm_100.rule",
    ),
    achievement(
        "typer.achievement.bilingual.name",
        "typer.achievement.bilingual.rule",
    ),
    achievement(
        "typer.achievement.streak_7.name",
        "typer.achievement.streak_7.rule",
    ),
    achievement(
        "typer.achievement.streak_30.name",
        "typer.achievement.streak_30.rule",
    ),
];

/// The local day of a Unix time, as a day number that grows by one per calendar day: what the streak rules count
/// with. The app passes `|secs| gentle_core::git::activity::local_day(secs, offset)`.
pub type DayOf<'a> = &'a dyn Fn(i64) -> i64;

/// Rounds per local day.
pub fn rounds_per_day(rounds: &[RoundResult], day_of: DayOf) -> BTreeMap<i64, usize> {
    let mut days = BTreeMap::new();
    for round in rounds {
        *days.entry(day_of(round.date)).or_insert(0) += 1;
    }
    days
}

/// Consecutive days with a round, back from the day of `now`; while today has none, back from yesterday. 0 when neither has one.
pub fn streak(rounds: &[RoundResult], day_of: DayOf, now: i64) -> usize {
    let days = rounds_per_day(rounds, day_of);
    let mut day = day_of(now);
    if !days.contains_key(&day) {
        day -= 1;
    }
    let mut count = 0;
    while days.contains_key(&day) {
        count += 1;
        day -= 1;
    }
    count
}

/// The longest run of consecutive days with a round.
pub fn best_streak(rounds: &[RoundResult], day_of: DayOf) -> usize {
    let (mut best, mut run, mut last) = (0, 0, None);
    for day in rounds_per_day(rounds, day_of).into_keys() {
        run = if last == Some(day - 1) { run + 1 } else { 1 };
        best = best.max(run);
        last = Some(day);
    }
    best
}

/// Rounds on the day of `now`.
pub fn rounds_today(rounds: &[RoundResult], day_of: DayOf, now: i64) -> usize {
    let today = day_of(now);
    rounds
        .iter()
        .filter(|round| day_of(round.date) == today)
        .count()
}

/// The best WPM of `lang` in `rounds`; None while that language has no rounds.
pub fn record(rounds: &[RoundResult], lang: Lang) -> Option<f64> {
    rounds
        .iter()
        .filter(|round| round.lang == lang)
        .map(|round| round.wpm)
        .reduce(f64::max)
}

/// The achievements `rounds` earns, each with the date of the first round that satisfied its rule, in the order of
/// [`ACHIEVEMENTS`]. Nothing is stored: the list comes from the rounds alone.
pub fn earned(rounds: &[RoundResult], day_of: DayOf) -> Vec<(Achievement, i64)> {
    let mut dates = [None; ACHIEVEMENTS.len()];
    let mut days = HashSet::new();
    // The length of each run, stored at both of its ends: joining the runs around a new day costs one step each way,
    // so a long history stays linear instead of walking the whole run once per day.
    // shortcut: this keeps its own streak count next to streak/best_streak because it needs the day a run reached 7 or 30; if the streak rule changes, change both.
    let mut runs: HashMap<i64, i64> = HashMap::new();
    let (mut spanish, mut english, mut longest) = (false, false, 0);
    for (i, round) in rounds.iter().enumerate() {
        let count = i + 1;
        let day = day_of(round.date);
        if days.insert(day) {
            let left = runs.get(&(day - 1)).copied().unwrap_or(0);
            let right = runs.get(&(day + 1)).copied().unwrap_or(0);
            let run = left + 1 + right;
            runs.insert(day - left, run);
            runs.insert(day + right, run);
            longest = longest.max(run);
        }
        spanish |= round.lang == Lang::Es;
        english |= round.lang == Lang::En;
        let wpm = round.wpm.round(); // the WPM the app shows
        let rules = [
            count >= 1,
            count >= 100,
            count >= 500,
            count >= 1000,
            round.accuracy == 1.0,
            wpm >= 50.0,
            wpm >= 60.0,
            wpm >= 80.0,
            wpm >= 100.0,
            spanish && english,
            longest >= 7,
            longest >= 30,
        ];
        for (date, satisfied) in dates.iter_mut().zip(rules) {
            if satisfied && date.is_none() {
                *date = Some(round.date);
            }
        }
    }
    ACHIEVEMENTS
        .into_iter()
        .zip(dates)
        .filter_map(|(achievement, date)| Some((achievement, date?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{es, es_text, random};
    use super::*;

    fn texts(quotes: &[Quote]) -> Vec<&str> {
        quotes.iter().map(|q| q.text.as_str()).collect()
    }

    #[test]
    fn pick_quotes_takes_whole_quotes_until_the_text_is_long_enough() {
        let four: Vec<Quote> = ["aaaa", "bbbb", "cccc"].map(Quote::new).into();
        let mut random = random();
        let picked = pick_quotes(&four, 6, usize::MAX, None, &mut random);
        assert_eq!(
            texts(&picked).join(" ").chars().count(),
            9,
            "two quotes and a space"
        );
        // Quotes that fit come first: the oversize one is used only when nothing else fits.
        let long = Quote::new(&"x".repeat(20));
        let mut with_long = four.clone();
        with_long.push(long.clone());
        for _ in 0..50 {
            let mut capped = pick_quotes(&with_long, 12, 14, None, &mut random);
            capped.sort_by(|a, b| a.text.cmp(&b.text));
            assert_eq!(texts(&capped), ["aaaa", "bbbb", "cccc"]);
        }
        assert_eq!(
            pick_quotes(std::slice::from_ref(&long), 12, 14, None, &mut random),
            [long]
        );
        assert!(pick_quotes(&[], 12, 14, None, &mut random).is_empty());
    }

    #[test]
    fn a_heavier_quote_comes_first() {
        let four: Vec<Quote> = ["aaaa", "bbbb", "cccc"].map(Quote::new).into();
        let weight = |quote: &Quote| if quote.text == "bbbb" { 1e12 } else { 1.0 };
        let mut random = random();
        for _ in 0..20 {
            assert_eq!(
                texts(&pick_quotes(
                    &four,
                    3,
                    usize::MAX,
                    Some(&weight),
                    &mut random
                )),
                ["bbbb"]
            );
        }
    }

    #[test]
    fn the_plain_shuffle_reaches_every_order() {
        let three: Vec<Quote> = ["a", "b", "c"].map(Quote::new).into();
        let mut random = random();
        let orders: HashSet<String> = (0..200)
            .map(|_| texts(&pick_quotes(&three, 5, usize::MAX, None, &mut random)).concat())
            .collect();
        assert_eq!(orders.len(), 6, "{orders:?}");
    }

    #[test]
    fn the_built_in_collections_meet_the_standard() {
        let built_in = Collection::built_in(&es_text);
        let ids: Vec<&str> = built_in.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, BUILT_IN.map(|(id, _)| id));
        let names: Vec<&str> = built_in.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "General",
                "Estoicismo",
                "Programación",
                "El arte de la guerra",
                "Cine",
                "Libros de culto"
            ]
        );
        let mut random = random();
        for c in &built_in {
            let least = match c.id.as_str() {
                "general" => 100,
                "stoic" => 40,
                _ => 30,
            };
            assert_eq!(c.es.len(), c.en.len(), "{} es/en count", c.id);
            for lang in [Lang::Es, Lang::En] {
                let quotes = c.quotes(lang);
                let unique: HashSet<&str> = texts(quotes).into_iter().collect();
                assert!(
                    quotes.len() >= least && unique.len() == quotes.len(),
                    "{} {lang:?} count/unique",
                    c.id
                );
                let file = serde_json::json!({ "name": c.name, "quotes": quotes }).to_string();
                let (reparsed, skipped) = Collection::parse(file.as_bytes(), &c.id).unwrap();
                assert!(
                    skipped == 0 && &*reparsed.es == quotes,
                    "{} {lang:?} normalized/max chars/no wide",
                    c.id
                );
                assert!(
                    quotes.iter().all(|q| q.text.chars().count() >= 25),
                    "{} {lang:?} min 25 chars",
                    c.id
                );
                if c.id != "general" {
                    assert!(
                        quotes
                            .iter()
                            .all(|q| q.source.as_deref().is_some_and(|s| !s.trim().is_empty())),
                        "{} {lang:?} source",
                        c.id
                    );
                }
                for _ in 0..20 {
                    let chars = chars_for(40.0, 30.0 + 30.0 * random());
                    let round = pick_quotes(quotes, chars, MAX_CHARS, None, &mut random);
                    let length = texts(&round).join(" ").chars().count();
                    assert!(
                        (chars_for(40.0, 30.0)..=MAX_CHARS).contains(&length),
                        "{} {lang:?} round {length}",
                        c.id
                    );
                }
            }
        }
    }

    #[test]
    fn a_user_collection_is_a_name_and_quotes_used_whatever_the_language() {
        let valid = r#"{"name": " Programación ", "quotes": [{"text": " Talk is cheap. ", "source": "Linus Torvalds"}, {"text": "Sin fuente."}]}"#;
        let (collection, skipped) = Collection::parse(valid.as_bytes(), "file:p.json").unwrap();
        assert_eq!(
            (collection.name.as_str(), collection.id.as_str(), skipped),
            ("Programación", "file:p.json", 0)
        );
        let source = Some("Linus Torvalds".to_string());
        assert_eq!(
            *collection.es,
            [
                Quote {
                    text: "Talk is cheap.".into(),
                    source
                },
                Quote::new("Sin fuente.")
            ]
        );
        assert_eq!(collection.es, collection.en);
        // A byte order mark, as Notepad writes, is not part of the JSON.
        let with_mark = [&[0xEF, 0xBB, 0xBF], valid.as_bytes()].concat();
        assert_eq!(
            Collection::parse(&with_mark, "file:p.json").unwrap().0,
            collection
        );
        // A letter and its combining accent are the one character a keyboard types.
        let decomposed =
            "{\"name\": \"N\", \"quotes\": [{\"text\": \"man\u{303}ana, pingu\u{308}ino\"}]}";
        assert_eq!(
            Collection::parse(decomposed.as_bytes(), "n").unwrap().0.es[0].text,
            "mañana, pingüino"
        );
    }

    #[test]
    fn a_collection_that_cannot_be_used_says_why() {
        let error = |data: &[u8]| es(&Collection::parse(data, "x").unwrap_err());
        // A valid file over 1 MB is refused at parse, so import never copies what load would skip.
        let quotes = vec![format!(r#"{{"text": "{}"}}"#, "a".repeat(250)); 4500].join(",");
        let huge = format!(r#"{{"name": "Huge", "quotes": [{quotes}]}}"#);
        assert!(huge.len() > MAX_BYTES);
        assert_eq!(error(huge.as_bytes()), "más de 1 MB");
        assert_eq!(error(b"not json"), "JSON no válido");
        assert_eq!(error(&[0xFF, 0xFE, 0x00]), "JSON no válido");
        assert_eq!(
            error(br#"{"name": " ", "quotes": [{"text": "a"}]}"#),
            "falta \"name\""
        );
        assert_eq!(
            error(br#"{"name": "A", "quotes": [{"text": " "}]}"#),
            "no tiene frases de hasta 300 caracteres"
        );
    }

    #[test]
    fn load_keeps_the_valid_files_and_reports_the_rest() {
        let bytes = |text: &str| FileContent::Bytes(text.as_bytes().to_vec());
        let valid = r#"{"name": "P", "quotes": [{"text": "ok"}, {"text": "日本"}]}"#;
        let (collections, problems) = Collection::load(vec![
            ("prog.JSON".into(), bytes(valid)),
            ("notes.txt".into(), bytes("ignored")),
            ("dir.json".into(), FileContent::NotRegular),
            ("big.json".into(), FileContent::TooBig),
            ("bad.json".into(), bytes("not json")),
            (
                "locked.json".into(),
                FileContent::Unreadable("permission denied".into()),
            ),
        ]);
        assert_eq!(
            collections
                .iter()
                .map(|c| c.id.as_str())
                .collect::<Vec<_>>(),
            ["file:prog.JSON"]
        );
        let lines: Vec<String> = problems
            .iter()
            .map(|p| format!("{}: {}", p.file, es(&p.message)))
            .collect();
        assert_eq!(
            lines,
            [
                "bad.json: JSON no válido",
                "big.json: más de 1 MB",
                "dir.json: no es un archivo normal",
                "locked.json: permission denied",
                "prog.JSON: 1 frases vacías, con caracteres anchos o de más de 300 caracteres",
            ]
        );
    }

    fn round(date: i64, wpm: f64) -> RoundResult {
        RoundResult {
            date,
            lang: Lang::Es,
            wpm,
            accuracy: 1.0,
            seconds: 40.0,
        }
    }

    #[test]
    fn history_json_keeps_the_reference_format() {
        let reference = r#"[{"date": "2026-10-24T18:00:35Z", "lang": "en", "wpm": 61.5, "accuracy": 0.97, "seconds": 42}]"#;
        let mut history = History::read(HistoryFile::Text(reference.into()));
        assert!(history.writable());
        let first = RoundResult {
            date: 1_792_864_835,
            lang: Lang::En,
            wpm: 61.5,
            accuracy: 0.97,
            seconds: 42.0,
        };
        assert_eq!(history.rounds(), [first]);
        let text = history
            .add(round(1_792_864_836, 50.0), || {
                HistoryFile::Text(reference.into())
            })
            .unwrap();
        assert_eq!(
            text,
            "[\n  {\n    \"date\": \"2026-10-24T18:00:35Z\",\n    \"lang\": \"en\",\n    \"wpm\": 61.5,\n    \"accuracy\": 0.97,\n    \"seconds\": 42.0\n  },\n  {\n    \"date\": \"2026-10-24T18:00:36Z\",\n    \"lang\": \"es\",\n    \"wpm\": 50.0,\n    \"accuracy\": 1.0,\n    \"seconds\": 40.0\n  }\n]"
        );
        assert_eq!(
            History::read(HistoryFile::Text(text)).rounds(),
            history.rounds()
        );
    }

    #[test]
    fn a_history_that_cannot_be_read_is_read_only() {
        let huge = r#"[{"date": "2026-10-25T20:08:58Z", "lang": "es", "wpm": 1e300, "accuracy": 1, "seconds": 30}]"#;
        let broken = [
            HistoryFile::Unreadable,
            HistoryFile::Text("not json".into()),
            // A zero-byte file is an existing file the app cannot read, not a missing one.
            HistoryFile::Text(String::new()),
            HistoryFile::Text("null".into()),
            // Values the app never writes count as corrupt too.
            HistoryFile::Text(huge.into()),
            HistoryFile::Text(huge.replace("1e300", "-1")),
            HistoryFile::Text(
                huge.replace("1e300", "40")
                    .replace("\"accuracy\": 1", "\"accuracy\": 1.5"),
            ),
            HistoryFile::Text(huge.replace("1e300", "40").replace("30}", "86401}")),
            HistoryFile::Text(huge.replace("1e300", "40").replace("\"es\"", "\"fr\"")),
            HistoryFile::Text(
                huge.replace("1e300", "40")
                    .replace("2026-10-25T20:08:58Z", "yesterday"),
            ),
            HistoryFile::Text(
                r#"[{"date": "2026-10-25T20:08:58Z", "lang": "es", "wpm": 40, "accuracy": 1}]"#
                    .into(),
            ),
        ];
        for file in broken {
            let mut history = History::read(file.clone());
            assert!(
                !history.writable()
                    && history.rounds().is_empty()
                    && history.recent_wpm().is_none(),
                "{file:?}"
            );
            let error = history
                .add(round(0, 50.0), || {
                    panic!("a read-only history is not read again")
                })
                .unwrap_err();
            assert_eq!(
                es(&error),
                "no se pudo leer history.json, así que no se sobrescribe"
            );
            assert_eq!(history.rounds().len(), 1);
        }
    }

    #[test]
    fn add_reads_the_file_again_so_two_instances_keep_each_others_rounds() {
        let mut first = History::read(HistoryFile::Missing);
        let mut second = History::read(HistoryFile::Missing);
        let file = first.add(round(0, 30.0), || HistoryFile::Missing).unwrap();
        let file = second
            .add(round(1, 40.0), || HistoryFile::Text(file))
            .unwrap();
        assert_eq!(History::read(HistoryFile::Text(file)).rounds().len(), 2);
        // A file that turns corrupt while running is kept, not overwritten with the rounds in memory.
        assert!(
            first
                .add(round(2, 40.0), || HistoryFile::Text("[ broken".into()))
                .is_err()
        );
        assert!(!first.writable());
        assert!(
            second
                .add(round(2, 40.0), || HistoryFile::Unreadable)
                .is_err()
        );
    }

    #[test]
    fn recent_wpm_is_the_mean_of_the_last_ten_rounds() {
        let mut recent = History::read(HistoryFile::Missing);
        assert_eq!(recent.recent_wpm(), None);
        recent.add(round(0, 0.0), || HistoryFile::Missing).unwrap();
        for _ in 0..10 {
            recent.add(round(0, 50.0), || HistoryFile::Missing).unwrap();
        }
        assert_eq!(recent.recent_wpm(), Some(50.0));
    }

    #[test]
    fn the_fold_tables_pair_up_and_the_limits_match_the_reference() {
        assert_eq!(FOLD_FROM.chars().count(), FOLD_TO.len());
        for (_, letters, results) in COMPOSITIONS {
            assert_eq!(letters.chars().count(), results.chars().count());
        }
        assert_eq!(MAX_CHARS, chars_for(40.0, 90.0));
        // The whitespace the reference splits on is the one Rust knows.
        for c in (0..=0x3000).filter_map(char::from_u32) {
            assert_eq!(is_space(c), c.is_whitespace(), "{c:?}");
        }
    }

    #[test]
    fn the_layout_helpers_survive_empty_and_degenerate_input() {
        assert!(wrap_lines(&[], 10).is_empty());
        assert_eq!(wrap_lines(&['a', 'b'], 0), [0..1, 1..2]);
        assert_eq!(
            line_window(&[], 0, 3),
            LineWindow {
                before: None,
                focus: 0..0,
                after: None
            }
        );
        assert_eq!(ghost_fraction(Some(60.0), 10.0, 0), None);
    }
}
