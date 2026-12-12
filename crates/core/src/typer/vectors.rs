//! Replays `data/vectors.json`: what the Swift reference returns for each
//! input. A failure here means this port no longer behaves like AiberTyper.

use std::collections::BTreeMap;

use serde::Deserialize;

use super::test_support::{es, es_text};
use super::*;
use crate::git::activity::local_day;
use crate::usage::time::{DAY, civil_from_days, days_from_civil};

#[derive(Deserialize)]
struct Span {
    lower: usize,
    upper: usize,
}

impl Span {
    fn range(&self) -> std::ops::Range<usize> {
        self.lower..self.upper
    }
}

#[derive(Deserialize)]
struct LiveScore {
    wpm: f64,
    accuracy: f64,
    seconds: Option<f64>,
}

#[derive(Deserialize)]
struct CharsFor {
    wpm: f64,
    seconds: f64,
    out: usize,
}

#[derive(Deserialize)]
struct Ghost {
    pace: Option<f64>,
    seconds: f64,
    length: usize,
    out: Option<f64>,
}

#[derive(Deserialize)]
struct WrapLines {
    text: String,
    width: usize,
    out: Vec<Span>,
}

#[derive(Deserialize)]
struct Window {
    lines: Vec<Span>,
    cursor: usize,
    before: Option<usize>,
    after: Option<usize>,
    focus: Span,
}

#[derive(Deserialize)]
struct MarkRun {
    range: Span,
    mark: String,
}

#[derive(Deserialize)]
struct MarkRuns {
    target: String,
    typed: String,
    range: Span,
    out: Vec<MarkRun>,
}

#[derive(Deserialize)]
struct Step {
    text: String,
    t: f64,
    result: Option<LiveScore>,
    live: Option<LiveScore>,
    typed: String,
    errors: usize,
    correct: usize,
    source: Option<String>,
}

#[derive(Deserialize)]
struct RoundCase {
    name: String,
    quotes: Vec<Quote>,
    steps: Vec<Step>,
}

#[derive(Deserialize)]
struct Parse {
    json: String,
    name: Option<String>,
    #[serde(default)]
    quotes: Vec<Quote>,
    skipped: Option<usize>,
    error: Option<String>,
}

#[derive(Deserialize)]
struct Contains {
    hay: String,
    needle: String,
    out: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Streaks {
    time_zone: String,
    rounds: Vec<i64>,
    now: i64,
    streak: usize,
    best: usize,
    today: usize,
    per_day: BTreeMap<String, usize>,
}

#[derive(Deserialize)]
struct Records {
    langs: Vec<Lang>,
    wpms: Vec<f64>,
    lang: Lang,
    wpm: f64,
    out: Option<f64>,
    record: bool,
}

#[derive(Deserialize)]
struct Day {
    date: i64,
    count: usize,
    lang: Lang,
    wpm: f64,
    accuracy: f64,
}

#[derive(Deserialize)]
struct Earned {
    name: String,
    date: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Achievements {
    time_zone: String,
    days: Vec<Day>,
    out: Vec<Earned>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Vectors {
    max_chars: usize,
    daily_goal: usize,
    chars_for: Vec<CharsFor>,
    ghost: Vec<Ghost>,
    wrap_lines: Vec<WrapLines>,
    line_window: Vec<Window>,
    mark_runs: Vec<MarkRuns>,
    rounds: Vec<RoundCase>,
    parse: Vec<Parse>,
    contains: Vec<Contains>,
    streaks: Vec<Streaks>,
    records: Vec<Records>,
    achievements: Vec<Achievements>,
}

fn vectors() -> Vectors {
    serde_json::from_str(include_str!("data/vectors.json")).expect("the vectors parse")
}

/// Swift's Date keeps seconds since 2001 in a Double, so times off t0 carry about 1e-7 of rounding.
fn near(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-6 * b.abs().max(1.0)
}

fn chars(text: &str) -> Vec<char> {
    text.chars().collect()
}

/// The local day in Europe/Madrid, the vectors' time zone: UTC+1, and UTC+2 from the last Sunday of March to the
/// last Sunday of October, both at 01:00 UTC.
fn madrid_day(secs: i64) -> i64 {
    let (year, ..) = civil_from_days(secs.div_euclid(DAY));
    let last_sunday = |month| {
        let last = days_from_civil(year, month, 31);
        // 1970-01-01 was a Thursday.
        (last - (last + 4).rem_euclid(7)) * DAY + 3600
    };
    let summer = (last_sunday(3)..last_sunday(10)).contains(&secs);
    local_day(secs, if summer { 7200 } else { 3600 })
}

fn played(date: i64, lang: Lang, wpm: f64, accuracy: f64) -> RoundResult {
    RoundResult {
        date,
        lang,
        wpm,
        accuracy,
        seconds: 30.0,
    }
}

#[test]
fn sizes_and_layout_match_the_reference() {
    let v = vectors();
    assert_eq!((MAX_CHARS, DAILY_GOAL), (v.max_chars, v.daily_goal));
    assert!(!v.chars_for.is_empty() && !v.ghost.is_empty() && !v.wrap_lines.is_empty());
    assert!(!v.line_window.is_empty() && !v.mark_runs.is_empty() && !v.contains.is_empty());
    for c in v.chars_for {
        assert_eq!(
            chars_for(c.wpm, c.seconds),
            c.out,
            "chars_for({}, {})",
            c.wpm,
            c.seconds
        );
    }
    for c in v.ghost {
        assert_eq!(
            ghost_fraction(c.pace, c.seconds, c.length),
            c.out,
            "{:?} {} {}",
            c.pace,
            c.seconds,
            c.length
        );
    }
    for c in v.wrap_lines {
        let out: Vec<_> = c.out.iter().map(Span::range).collect();
        assert_eq!(
            wrap_lines(&chars(&c.text), c.width),
            out,
            "{:?} {}",
            c.text,
            c.width
        );
    }
    for c in v.line_window {
        let lines: Vec<_> = c.lines.iter().map(Span::range).collect();
        let want = LineWindow {
            before: c.before,
            focus: c.focus.range(),
            after: c.after,
        };
        assert_eq!(
            line_window(&lines, c.cursor, 3),
            want,
            "{lines:?} {}",
            c.cursor
        );
    }
    for c in v.mark_runs {
        let got: Vec<_> = mark_runs(&chars(&c.target), &chars(&c.typed), c.range.range())
            .into_iter()
            .map(|(range, mark)| (range, format!("{mark:?}").to_lowercase()))
            .collect();
        let want: Vec<_> = c
            .out
            .into_iter()
            .map(|run| (run.range.range(), run.mark))
            .collect();
        assert_eq!(got, want, "{:?} {:?}", c.target, c.typed);
    }
    for c in v.contains {
        assert_eq!(
            contains(&c.hay, &c.needle),
            c.out,
            "{:?} {:?}",
            c.hay,
            c.needle
        );
    }
}

#[test]
fn rounds_score_like_the_reference() {
    let rounds = vectors().rounds;
    assert!(!rounds.is_empty());
    for c in rounds {
        let mut round = Round::new(c.quotes);
        for (i, step) in c.steps.iter().enumerate() {
            let at = format!("round {:?} step {i} ({:?})", c.name, step.text);
            let now = 1_800_000_000.0 + step.t;
            let result = round.type_text(&step.text, now);
            let live = round.live(now);
            assert_eq!(round.typed(), chars(&step.typed), "{at}");
            assert_eq!(
                (round.errors(), round.correct()),
                (step.errors, step.correct),
                "{at}"
            );
            assert_eq!(round.source(), step.source.as_deref(), "{at}");
            assert_eq!(
                (result.is_some(), live.is_some()),
                (step.result.is_some(), step.live.is_some()),
                "{at}"
            );
            if let (Some(got), Some(want)) = (result, &step.result) {
                assert!(
                    near(got.wpm, want.wpm) && near(got.accuracy, want.accuracy),
                    "{at}: {got:?}"
                );
                assert!(
                    near(got.seconds, want.seconds.expect("a result has its seconds")),
                    "{at}: {got:?}"
                );
            }
            if let (Some(got), Some(want)) = (live, &step.live) {
                assert!(
                    near(got.0, want.wpm) && near(got.1, want.accuracy),
                    "{at}: {got:?}"
                );
            }
        }
    }
}

#[test]
fn collections_parse_like_the_reference() {
    let cases = vectors().parse;
    assert!(!cases.is_empty());
    for c in cases {
        match (Collection::parse(c.json.as_bytes(), "file:x.json"), c.error) {
            (Err(got), Some(want)) => assert_eq!(es(&got), want, "{:?}", c.json),
            (Ok((got, skipped)), None) => {
                assert_eq!(
                    (Some(got.name), Some(skipped)),
                    (c.name, c.skipped),
                    "{:?}",
                    c.json
                );
                assert_eq!(
                    (&*got.es, &*got.en),
                    (&c.quotes[..], &c.quotes[..]),
                    "{:?}",
                    c.json
                );
            }
            (got, want) => panic!("parse({:?}) = {got:?}, the reference {want:?}", c.json),
        }
    }
}

#[test]
fn records_match_the_reference() {
    let cases = vectors().records;
    assert!(!cases.is_empty());
    for c in cases {
        let rounds: Vec<_> = c
            .wpms
            .iter()
            .zip(&c.langs)
            .map(|(wpm, lang)| played(0, *lang, *wpm, 1.0))
            .collect();
        let best = record(&rounds, c.lang);
        assert_eq!(best, c.out, "{:?} in {:?}", c.wpms, c.lang);
        assert_eq!(
            best.is_some_and(|best| c.wpm > best),
            c.record,
            "{:?} at {}",
            c.wpms,
            c.wpm
        );
    }
}

#[test]
fn streaks_match_the_reference_across_daylight_saving_days() {
    let cases = vectors().streaks;
    assert!(!cases.is_empty());
    for c in cases {
        assert_eq!(c.time_zone, "Europe/Madrid");
        let rounds: Vec<_> = c
            .rounds
            .iter()
            .map(|date| played(*date, Lang::Es, 40.0, 1.0))
            .collect();
        let per_day: BTreeMap<String, usize> = rounds_per_day(&rounds, &madrid_day)
            .into_iter()
            .map(|(day, count)| {
                let (year, month, day) = civil_from_days(day);
                (format!("{year:04}-{month:02}-{day:02}"), count)
            })
            .collect();
        let got = (
            streak(&rounds, &madrid_day, c.now),
            best_streak(&rounds, &madrid_day),
            rounds_today(&rounds, &madrid_day, c.now),
            per_day,
        );
        assert_eq!(
            got,
            (c.streak, c.best, c.today, c.per_day),
            "rounds {:?} at {}",
            c.rounds,
            c.now
        );
    }
}

#[test]
fn achievements_match_the_reference() {
    let cases = vectors().achievements;
    assert!(!cases.is_empty());
    for c in cases {
        assert_eq!(c.time_zone, "Europe/Madrid");
        let rounds: Vec<_> = c
            .days
            .iter()
            .flat_map(|day| {
                std::iter::repeat_n(played(day.date, day.lang, day.wpm, day.accuracy), day.count)
            })
            .collect();
        let got: Vec<_> = earned(&rounds, &madrid_day)
            .into_iter()
            .map(|(a, date)| (es_text(a.name), date))
            .collect();
        let want: Vec<_> = c
            .out
            .into_iter()
            .map(|earned| (earned.name, earned.date))
            .collect();
        assert_eq!(got, want, "{} rounds", rounds.len());
    }
}
