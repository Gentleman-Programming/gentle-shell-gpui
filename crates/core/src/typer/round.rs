//! One attempt at a text: what was typed, every keystroke and the live score
//! (`Round.swift`). Knows nothing of history or settings.

use super::Quote;

/// A keystroke typed while everything before it was right: what the target expected, what came,
/// the target characters around it, and the seconds since the keystroke before it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stroke {
    pub expected: char,
    pub typed: char,
    pub previous: Option<char>,
    pub next: Option<char>,
    /// None for the first keystroke, after a pause, and for characters that arrived with the one before them.
    pub time: Option<f64>,
}

/// The score of a finished round.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Score {
    pub wpm: f64,
    pub accuracy: f64,
    pub seconds: f64,
}

/// Accents a dead key shows while it waits for its letter.
const PENDING_ACCENTS: &str = "´¨`^~ˆ˜";

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Round {
    quotes: Vec<Quote>,
    target: Vec<char>,
    typed: Vec<char>,
    errors: usize,
    keystrokes: usize,
    strokes: Vec<Stroke>,
    /// Target index of the last stroke, so a dead key composing there can update it.
    stroke_at: Option<usize>,
    start: Option<f64>,
    /// When the text last changed: a deletion is a keystroke too.
    last_key: Option<f64>,
    finished: bool,
    /// Seconds since `start` and `correct` after each change of the text: the speed curve, in memory only.
    samples: Vec<(f64, usize)>,
}

impl Round {
    /// A gap between keystrokes longer than this many seconds is a pause, not a slow key.
    pub const PAUSE: f64 = 2.0;

    pub fn new(quotes: Vec<Quote>) -> Round {
        let target = quotes
            .iter()
            .map(|quote| quote.text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .collect();
        Round {
            quotes,
            target,
            ..Round::default()
        }
    }

    /// The quotes that make up `target`, in order.
    pub fn quotes(&self) -> &[Quote] {
        &self.quotes
    }

    /// The text to type, one entry per character a key types.
    pub fn target(&self) -> &[char] {
        &self.target
    }

    pub fn typed(&self) -> &[char] {
        &self.typed
    }

    /// Wrong keystrokes, including the ones corrected later.
    pub fn errors(&self) -> usize {
        self.errors
    }

    /// What `KeyStats` learns from. Keystrokes after an uncorrected error are left out: once the text is
    /// shifted, they say nothing about the keys.
    pub fn strokes(&self) -> &[Stroke] {
        &self.strokes
    }

    /// Takes the whole typed text at `now` (seconds on any clock). Returns the final score on the keystroke that
    /// completes the round, None on every other one; once complete, typing is ignored.
    pub fn type_text(&mut self, text: &str, now: f64) -> Option<Score> {
        if self.finished {
            return None;
        }
        let goal = &self.target;
        let new: Vec<char> = text.chars().take(goal.len()).collect();
        let old = std::mem::take(&mut self.typed);
        if self.start.is_none() && !new.is_empty() {
            self.start = Some(now);
        }
        // A zero gap is not a keystroke time, and a clock set back gives a negative one that would make stats.json unreadable.
        let gap = self
            .last_key
            .map(|last| now - last)
            .filter(|gap| *gap > 0.0 && *gap <= Self::PAUSE);
        let changed = new != old;
        if changed {
            self.last_key = Some(now);
        }
        if new.len() > old.len() {
            let clean = new
                .iter()
                .zip(goal)
                .take_while(|(typed, expected)| typed == expected)
                .count();
            for i in old.len()..new.len() {
                self.keystrokes += 1;
                if new[i] != goal[i] {
                    self.errors += 1;
                }
                if i > clean {
                    continue;
                }
                self.strokes.push(Stroke {
                    expected: goal[i],
                    typed: new[i],
                    previous: i.checked_sub(1).map(|before| goal[before]),
                    next: goal.get(i + 1).copied(),
                    time: gap.filter(|_| i == old.len()),
                });
                self.stroke_at = Some(i);
            }
        } else if new.len() == old.len()
            && let Some(i) = new.len().checked_sub(1)
            && new[i] != old[i]
        {
            // A dead key composed in place (´ then á): re-score that keystroke.
            if old[i] != goal[i] {
                // Text replaced under the last character was never counted: stay at zero.
                self.errors = self.errors.saturating_sub(1);
            }
            if new[i] != goal[i] {
                self.errors += 1;
            }
            if self.stroke_at == Some(i)
                && let Some(stroke) = self.strokes.last_mut()
            {
                stroke.typed = new[i];
            }
        }
        self.typed = new;
        if changed && let Some(start) = self.start {
            self.samples.push((now - start, self.correct()));
        }
        let pending_accent = self.typed.last().is_some_and(|last| {
            PENDING_ACCENTS.contains(*last) && Some(last) != self.target.last()
        });
        if self.typed.len() != self.target.len() || pending_accent {
            return None;
        }
        let start = self.start?;
        let (wpm, accuracy) = self.live(now)?;
        self.finished = true;
        Some(Score {
            wpm,
            accuracy,
            seconds: now - start,
        })
    }

    /// WPM and accuracy so far; None until the first keystroke. WPM counts only correct characters; accuracy counts
    /// every keystroke, including corrected mistakes.
    pub fn live(&self, now: f64) -> Option<(f64, f64)> {
        let seconds = now - self.start?;
        let wpm = if seconds > 0.0 {
            self.correct() as f64 / 5.0 / (seconds / 60.0)
        } else {
            0.0
        };
        let accuracy = if self.keystrokes > 0 {
            self.keystrokes.saturating_sub(self.errors) as f64 / self.keystrokes as f64
        } else {
            1.0
        };
        Some((wpm, accuracy))
    }

    /// Seconds since the first keystroke; None before it.
    pub fn elapsed(&self, now: f64) -> Option<f64> {
        self.start.map(|start| now - start)
    }

    /// WPM in equal windows of about 2 s from the first keystroke to the last change; empty before any time passed.
    pub fn speeds(&self) -> Vec<f64> {
        let Some(duration) = self
            .samples
            .last()
            .map(|sample| sample.0)
            .filter(|duration| *duration > 0.0)
        else {
            return Vec::new();
        };
        let n = ((duration / 2.0).round() as usize).max(1);
        // The last edge is the last sample itself, so rounding never drops it.
        let correct_at = |i: usize| {
            let t = if i == n {
                duration
            } else {
                duration * i as f64 / n as f64
            };
            self.samples
                .iter()
                .rev()
                .find(|sample| sample.0 <= t)
                .map_or(0.0, |sample| sample.1 as f64)
        };
        (0..n)
            .map(|i| {
                ((correct_at(i + 1) - correct_at(i)) / 5.0 / (duration / n as f64 / 60.0)).max(0.0)
            })
            .collect()
    }

    /// 1 − the speeds' standard deviation / their mean, in 0...1; None with fewer than 2 windows or no speed.
    pub fn consistency(&self) -> Option<f64> {
        let speeds = self.speeds();
        let mean = speeds.iter().sum::<f64>() / speeds.len() as f64;
        if speeds.len() < 2 || mean <= 0.0 {
            return None;
        }
        let deviation = (speeds.iter().map(|s| (s - mean) * (s - mean)).sum::<f64>()
            / speeds.len() as f64)
            .sqrt();
        Some((1.0 - deviation / mean).clamp(0.0, 1.0))
    }

    /// Typed characters that match the target at the same position.
    pub fn correct(&self) -> usize {
        self.target
            .iter()
            .zip(&self.typed)
            .filter(|(expected, typed)| expected == typed)
            .count()
    }

    /// Source of the quote under the cursor; None for unattributed quotes.
    pub fn source(&self) -> Option<&str> {
        let mut end = 0;
        for quote in &self.quotes {
            end += quote.text.chars().count() + 1;
            if self.typed.len() < end {
                return quote.source.as_deref();
            }
        }
        self.quotes.last()?.source.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round(text: &str) -> Round {
        Round::new(vec![Quote::new(text)])
    }

    fn stroke(expected: char, typed: char, previous: Option<char>, next: Option<char>) -> Stroke {
        Stroke {
            expected,
            typed,
            previous,
            next,
            time: None,
        }
    }

    #[test]
    fn strokes_keep_what_was_typed_while_everything_before_was_right() {
        let mut watched = round("hola");
        for text in ["h", "hx", "hxl", "hx", "h", "ho"] {
            watched.type_text(text, 0.0);
        }
        // The "l" typed after the error is not kept.
        assert_eq!(
            watched.strokes(),
            [
                stroke('h', 'h', None, Some('o')),
                stroke('o', 'x', Some('h'), Some('l')),
                stroke('o', 'o', Some('h'), Some('l')),
            ]
        );
    }

    fn times(round: &Round, scale: f64) -> Vec<Option<f64>> {
        round
            .strokes()
            .iter()
            .map(|s| s.time.map(|t| (t * scale).round()))
            .collect()
    }

    #[test]
    fn each_stroke_keeps_the_seconds_since_the_keystroke_before() {
        // A gap over `Round::PAUSE` is a pause and gets none.
        let mut timed = round("hola mundo");
        for (text, at) in [
            ("h", 0.0),
            ("ho", 0.15),
            ("hol", 0.31),
            ("hola", 2.9),
            ("hola ", 3.05),
        ] {
            timed.type_text(text, at);
        }
        assert_eq!(
            times(&timed, 100.0),
            [None, Some(15.0), Some(16.0), None, Some(15.0)]
        );
        // A deletion is a keystroke too; characters that arrive together share one keystroke, so only the first is timed.
        let mut fixed = round("abcd");
        for (text, at) in [("a", 0.0), ("ax", 0.2), ("a", 0.5), ("abc", 0.6)] {
            fixed.type_text(text, at);
        }
        assert_eq!(times(&fixed, 10.0), [None, Some(2.0), Some(1.0), None]);
        // A clock set back between two keystrokes gives no time.
        let mut set_back = round("abc");
        for (text, at) in [("a", 0.0), ("ab", -0.5)] {
            set_back.type_text(text, at);
        }
        assert_eq!(times(&set_back, 1.0), [None, None]);
    }

    #[test]
    fn a_dead_key_composes_in_place() {
        let mut accent = round("á");
        assert_eq!(
            accent.type_text("´", 0.0),
            None,
            "a pending accent does not finish"
        );
        let composed = accent.type_text("á", 1.0).unwrap();
        assert_eq!((composed.accuracy, accent.errors()), (1.0, 0));
        assert_eq!(
            accent.strokes(),
            [stroke('á', 'á', None, None)],
            "one right keystroke"
        );
        // An accent composed after a wrong letter changes no stroke: its position recorded none.
        let mut late = round("aá");
        for text in ["x", "x´", "xá"] {
            late.type_text(text, 0.0);
        }
        assert_eq!(late.strokes(), [stroke('a', 'x', None, Some('á'))]);
        // An accent the text really ends with finishes the round.
        let mut literal = round("a^");
        literal.type_text("a", 0.0);
        assert!(literal.type_text("a^", 1.0).is_some());
    }

    #[test]
    fn text_replaced_under_the_last_character_never_makes_errors_negative() {
        let mut replaced = round("abc");
        for text in ["ab", "axc", "ax", "ab"] {
            replaced.type_text(text, 0.0);
        }
        assert_eq!(replaced.errors(), 0);
        assert_eq!(replaced.live(1.0).unwrap().1, 1.0);
    }

    /// Types `text` one character per entry of `times`.
    fn typed(text: &str, times: &[f64]) -> Round {
        let mut round = round(text);
        for (i, at) in times.iter().enumerate() {
            round.type_text(&text[..i + 1], *at);
        }
        round
    }

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn the_speed_curve_has_one_speed_per_two_second_window() {
        let halves: Vec<f64> = (0..25).map(|i| i as f64 * 0.5).collect();
        let steady = typed(&"a".repeat(25), &halves);
        // 4 chars / 5 / (2 s / 60)
        assert!(
            steady.speeds().len() == 6 && steady.speeds().iter().all(|s| near(*s, 24.0)),
            "{:?}",
            steady.speeds()
        );
        assert!(near(steady.consistency().unwrap(), 1.0));
        let dip = typed(
            &"a".repeat(11),
            &[0.0, 0.5, 1.0, 1.5, 2.0, 3.0, 4.0, 4.5, 5.0, 5.5, 6.0],
        );
        assert!(
            dip.speeds().len() == 3
                && dip
                    .speeds()
                    .iter()
                    .zip([24.0, 12.0, 24.0])
                    .all(|(a, b)| near(*a, b))
        );
        // mean 20, variance 32
        assert!(near(dip.consistency().unwrap(), 1.0 - 32f64.sqrt() / 20.0));
        let short = typed("abcd", &[0.0, 1.0, 2.0, 2.5]);
        assert!(
            short.speeds().len() == 1
                && near(short.speeds()[0], 14.4)
                && short.consistency().is_none()
        );
        let mut deleted = round("abcdefghij");
        for (text, at) in [
            ("a", 0.0),
            ("ab", 0.5),
            ("abc", 1.0),
            ("abcd", 1.5),
            ("abcde", 2.0),
            ("abc", 3.0),
            ("abcd", 4.0),
        ] {
            deleted.type_text(text, at);
        }
        // 5 → 4 correct clamps at 0; mean 12, deviation 12.
        assert!(
            deleted.speeds().len() == 2
                && near(deleted.speeds()[0], 24.0)
                && deleted.speeds()[1] == 0.0
        );
        assert_eq!(deleted.consistency(), Some(0.0));
        assert!(round("ab").speeds().is_empty(), "no keystroke, no curve");
    }

    #[test]
    fn a_round_without_text_never_starts_or_ends() {
        let mut empty = Round::new(Vec::new());
        assert_eq!(empty.type_text("a", 0.0), None);
        assert!(empty.live(1.0).is_none() && empty.source().is_none() && empty.typed().is_empty());
    }
}
