//! A schedule in words, and the editor's fields as the rule they make: pure
//! text and JSON, so they are tested without a window. The words come from
//! the catalog through `t`; the rule's own checks are its parser's
//! (`pi_rpc::remote::schedule`), whose errors the editor shows as they are.

use gentle_core::bots::{date_text, machine_time};
use pi_rpc::remote::schedule::{MonthDay, Rule, Window};
use serde_json::{Value, json};

use super::super::daily::{DAY_NAMES, days_text};

/// The catalog's text for a key.
pub(super) type Text<'a> = &'a dyn Fn(&'static str) -> String;

/// The kinds the editor offers, in its picker's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Interval,
    Times,
    EveryDays,
    Weekly,
    Monthly,
    Random,
}

pub(super) const KINDS: [Kind; 6] = [
    Kind::Interval,
    Kind::Times,
    Kind::EveryDays,
    Kind::Weekly,
    Kind::Monthly,
    Kind::Random,
];

impl Kind {
    /// Its name in the picker.
    pub(super) fn name(self, t: Text) -> String {
        match self {
            Kind::Interval => t("bots.schedules.kind.interval"),
            Kind::Times => t("bots.schedules.kind.times"),
            Kind::EveryDays => t("bots.schedules.kind.every_days"),
            Kind::Weekly => t("bots.schedules.kind.weekly"),
            Kind::Monthly => t("bots.schedules.kind.monthly"),
            Kind::Random => t("bots.schedules.kind.random"),
        }
    }
}

/// Which day a monthly rule runs, as the editor chooses it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum On {
    Day,
    Last,
    Nth,
}

/// The `nth` values the editor offers, in order.
pub(super) const NTHS: [i8; 5] = [1, 2, 3, 4, -1];

/// What the editor's fields hold, as typed: only the chosen kind's are read.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Form {
    pub(super) kind: Kind,
    /// The chosen kind's "every": minutes (or hours), days, weeks or months.
    pub(super) every: String,
    /// An interval counted in hours.
    pub(super) hours: bool,
    /// A window's ends; an interval's may both be empty.
    pub(super) from_time: String,
    pub(super) to_time: String,
    /// Times of day, separated by commas.
    pub(super) times: String,
    /// The `YYYY-MM-DD` an anchored rule counts from.
    pub(super) date: String,
    pub(super) count: String,
    pub(super) on: On,
    pub(super) day: String,
    pub(super) nth: i8,
    pub(super) weekday: u8,
    /// Indexed by weekday, 0 being Sunday.
    pub(super) days: [bool; 7],
}

impl Form {
    /// A new schedule's fields: every 15 minutes, every day, the other
    /// kinds' fields ready (09:00, from `today`).
    pub(super) fn new(today: String) -> Self {
        Self {
            kind: Kind::Interval,
            every: "15".into(),
            hours: false,
            from_time: String::new(),
            to_time: String::new(),
            times: "09:00".into(),
            date: today,
            count: "3".into(),
            on: On::Day,
            day: "1".into(),
            nth: 1,
            weekday: 1,
            days: [true; 7],
        }
    }

    /// The fields of a saved `rule`.
    pub(super) fn of(rule: &Rule) -> Self {
        let mut form = Self::new(String::new());
        let chosen = |days: &[u8]| {
            let mut on = [false; 7];
            for day in days {
                on[*day as usize] = true;
            }
            on
        };
        let window = |part: &Window| (clock(part.from), clock(part.to));
        match rule {
            Rule::Interval {
                every,
                window: part,
                days,
            } => {
                form.kind = Kind::Interval;
                form.hours = every % 60 == 0;
                form.every = if form.hours { every / 60 } else { *every }.to_string();
                (form.from_time, form.to_time) = part.as_ref().map(window).unwrap_or_default();
                form.days = days.as_deref().map_or([true; 7], chosen);
            }
            Rule::Times { times, days } => {
                form.kind = Kind::Times;
                form.times = clocks(times);
                form.days = days.as_deref().map_or([true; 7], chosen);
            }
            Rule::EveryDays { every, from, times } => {
                form.kind = Kind::EveryDays;
                form.every = every.to_string();
                form.date = date_text(*from);
                form.times = clocks(times);
            }
            Rule::Weekly {
                every,
                days,
                times,
                from,
            } => {
                form.kind = Kind::Weekly;
                form.every = every.to_string();
                form.days = chosen(days);
                form.times = clocks(times);
                form.date = date_text(*from);
            }
            Rule::Monthly { on, times, cycle } => {
                form.kind = Kind::Monthly;
                form.times = clocks(times);
                match on {
                    MonthDay::Day(day) => form.day = day.to_string(),
                    MonthDay::Last => form.on = On::Last,
                    MonthDay::Nth { nth, weekday } => {
                        (form.on, form.nth, form.weekday) = (On::Nth, *nth, *weekday)
                    }
                }
                form.every = "1".into();
                if let Some((every, from)) = cycle {
                    form.every = every.to_string();
                    form.date = date_text(*from);
                }
            }
            Rule::Random {
                window: part,
                count,
                days,
            } => {
                form.kind = Kind::Random;
                (form.from_time, form.to_time) = window(part);
                form.count = count.to_string();
                form.days = days.as_deref().map_or([true; 7], chosen);
            }
        }
        form
    }

    /// The rule the fields make, as JSON for the parser: what can't be read
    /// as a number goes as typed, so the parser says what is wrong.
    pub(super) fn rule(&self) -> Value {
        let number = |text: &str| {
            let text = text.trim();
            text.parse::<u64>()
                .map_or_else(|_| json!(text), |n| json!(n))
        };
        let times: Vec<&str> = (self.times.split(','))
            .map(str::trim)
            .filter(|time| !time.is_empty())
            .collect();
        let days: Vec<u8> = (0..7).filter(|day| self.days[*day as usize]).collect();
        let window = json!({"from": self.from_time.trim(), "to": self.to_time.trim()});
        let mut rule = match self.kind {
            Kind::Interval => {
                let every = match self.every.trim().parse::<u64>() {
                    Ok(hours) if self.hours => json!(hours.saturating_mul(60)),
                    _ => number(&self.every),
                };
                let mut rule = json!({"kind": "interval", "every": every});
                if !(self.from_time.trim().is_empty() && self.to_time.trim().is_empty()) {
                    rule["window"] = window;
                }
                rule
            }
            Kind::Times => json!({"kind": "times", "times": times}),
            Kind::EveryDays => json!({
                "kind": "every_days", "every": number(&self.every), "from": self.date.trim(),
                "times": times,
            }),
            Kind::Weekly => json!({
                "kind": "weekly", "every": number(&self.every), "days": days, "times": times,
                "from": self.date.trim(),
            }),
            Kind::Monthly => {
                let on = match self.on {
                    On::Day => json!({"day": number(&self.day)}),
                    On::Last => json!("last"),
                    On::Nth => json!({"nth": self.nth, "weekday": self.weekday}),
                };
                let mut rule = json!({"kind": "monthly", "on": on, "times": times});
                if !matches!(self.every.trim(), "" | "1") {
                    rule["every"] = number(&self.every);
                    rule["from"] = json!(self.date.trim());
                }
                rule
            }
            Kind::Random => json!({
                "kind": "random", "window": window, "count": number(&self.count),
            }),
        };
        // Every day is the same as no days; none at all is for the parser to refuse.
        if matches!(self.kind, Kind::Interval | Kind::Times | Kind::Random) && days.len() < 7 {
            rule["days"] = json!(days);
        }
        rule
    }
}

/// When `rule` runs, in one line ("Every 15 min, 09:00–18:00, Mon–Fri").
pub(super) fn summary(rule: &Rule, t: Text) -> String {
    let days = |days: &[u8]| {
        days_text(Some(days), t("bots.daily.every_day"), |day| {
            t(DAY_NAMES[day as usize])
        })
    };
    // ", Mon–Fri" after a rule that runs only on some days.
    let some_days = |chosen: &Option<Vec<u8>>| {
        chosen
            .as_deref()
            .filter(|chosen| chosen.len() < 7)
            .map_or_else(String::new, |chosen| format!(", {}", days(chosen)))
    };
    let span = |part: &Window| format!("{}–{}", clock(part.from), clock(part.to));
    let fill = |key: &'static str, fields: &[(&str, String)]| {
        fields.iter().fold(t(key), |text, (name, value)| {
            text.replace(&format!("{{{name}}}"), value)
        })
    };
    let text = match rule {
        Rule::Interval {
            every,
            window,
            days: chosen,
        } => {
            let every = if every % 60 == 0 {
                fill(
                    "bots.schedules.summary.hours",
                    &[("n", (every / 60).to_string())],
                )
            } else {
                fill(
                    "bots.schedules.summary.minutes",
                    &[("n", every.to_string())],
                )
            };
            let window = window
                .as_ref()
                .map_or_else(String::new, |w| format!(", {}", span(w)));
            format!("{every}{window}{}", some_days(chosen))
        }
        Rule::Times {
            times,
            days: chosen,
        } => match chosen.as_deref().filter(|chosen| chosen.len() < 7) {
            None => fill(
                "bots.schedules.summary.daily_times",
                &[("times", clocks(times))],
            ),
            Some(chosen) => fill(
                "bots.schedules.summary.days_times",
                &[("days", days(chosen)), ("times", clocks(times))],
            ),
        },
        Rule::EveryDays { every, from, times } => {
            let fields = [
                ("n", every.to_string()),
                ("date", date_text(*from)),
                ("times", clocks(times)),
            ];
            match every {
                1 => fill("bots.schedules.summary.every_day_from", &fields),
                _ => fill("bots.schedules.summary.every_days", &fields),
            }
        }
        Rule::Weekly {
            every,
            days: chosen,
            times,
            from,
        } => {
            let fields = [
                ("n", every.to_string()),
                ("days", days(chosen)),
                ("date", date_text(*from)),
                ("times", clocks(times)),
            ];
            match every {
                1 => fill("bots.schedules.summary.weekly", &fields),
                _ => fill("bots.schedules.summary.weeks", &fields),
            }
        }
        Rule::Monthly { on, times, cycle } => {
            let on = match on {
                MonthDay::Day(day) => {
                    t("bots.schedules.summary.on_day").replace("{}", &day.to_string())
                }
                MonthDay::Last => t("bots.schedules.summary.on_last"),
                MonthDay::Nth { nth, weekday } => fill(
                    "bots.schedules.summary.on_nth",
                    &[
                        ("nth", nth_word(*nth, t)),
                        ("weekday", t(WEEKDAYS[*weekday as usize % 7])),
                    ],
                ),
            };
            match cycle {
                None => fill(
                    "bots.schedules.summary.monthly",
                    &[("on", on), ("times", clocks(times))],
                ),
                Some((every, from)) => fill(
                    "bots.schedules.summary.months",
                    &[
                        ("n", every.to_string()),
                        ("on", on),
                        ("date", date_text(*from)),
                        ("times", clocks(times)),
                    ],
                ),
            }
        }
        Rule::Random {
            window,
            count,
            days: chosen,
        } => {
            let (from, to) = (clock(window.from), clock(window.to));
            let fields = [("n", count.to_string()), ("from", from), ("to", to)];
            let key = match count {
                1 => "bots.schedules.summary.random_one",
                _ => "bots.schedules.summary.random",
            };
            format!("{}{}", fill(key, &fields), some_days(chosen))
        }
    };
    capitalized(&text)
}

/// Unix seconds `at` on the machine's clock, `offset` minutes east of UTC:
/// "Mon 2026-12-14 09:00".
pub(super) fn when(at: i64, offset: i32, t: Text) -> String {
    let moment = machine_time(at, offset);
    format!(
        "{} {} {}",
        t(DAY_NAMES[moment.weekday as usize % 7]),
        moment.date,
        moment.time
    )
}

/// Weekdays by name, as the server numbers them (0 is Sunday).
const WEEKDAYS: [&str; 7] = [
    "bots.schedules.weekday.0",
    "bots.schedules.weekday.1",
    "bots.schedules.weekday.2",
    "bots.schedules.weekday.3",
    "bots.schedules.weekday.4",
    "bots.schedules.weekday.5",
    "bots.schedules.weekday.6",
];

/// "first", "second"… "last", in words.
fn nth_word(nth: i8, t: Text) -> String {
    t(match nth {
        1 => "bots.schedules.nth.1",
        2 => "bots.schedules.nth.2",
        3 => "bots.schedules.nth.3",
        4 => "bots.schedules.nth.4",
        _ => "bots.schedules.nth.last",
    })
}

/// "1st"… "Last", as the editor's picker shows them, in [`NTHS`]' order.
pub(super) fn nth_choice(nth: i8, t: Text) -> String {
    t(match nth {
        1 => "bots.schedules.nth_short.1",
        2 => "bots.schedules.nth_short.2",
        3 => "bots.schedules.nth_short.3",
        4 => "bots.schedules.nth_short.4",
        _ => "bots.schedules.nth_short.last",
    })
}

fn clock(minute: u32) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

fn clocks(times: &[u32]) -> String {
    times
        .iter()
        .map(|m| clock(*m))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `text` with its first letter in capitals ("lun, mié…" opens a line).
fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gentle_core::locale::Catalog;
    use pi_rpc::remote::schedule::BotSchedule;

    fn english(key: &'static str) -> String {
        Catalog::builtin().text("en", key).to_string()
    }

    fn spanish(key: &'static str) -> String {
        Catalog::builtin().text("es", key).to_string()
    }

    fn rule(rule: Value) -> Rule {
        Rule::parse(&rule).unwrap()
    }

    #[test]
    fn each_kind_reads_as_one_line() {
        let said = |value: Value| summary(&rule(value), &english);
        assert_eq!(
            said(json!({"kind": "interval", "every": 15,
                "window": {"from": "09:00", "to": "18:00"}, "days": [1, 2, 3, 4, 5]})),
            "Every 15 min, 09:00–18:00, Mon–Fri"
        );
        assert_eq!(said(json!({"kind": "interval", "every": 120})), "Every 2 h");
        assert_eq!(
            said(json!({"kind": "times", "times": ["09:00", "18:00"]})),
            "Every day at 09:00, 18:00"
        );
        assert_eq!(
            said(json!({"kind": "times", "times": ["07:30"], "days": [1, 3]})),
            "Mon, Wed at 07:30"
        );
        assert_eq!(
            said(
                json!({"kind": "every_days", "every": 15, "from": "2026-12-01", "times": ["09:00"]})
            ),
            "Every 15 days from 2026-12-01 at 09:00"
        );
        assert_eq!(
            said(
                json!({"kind": "every_days", "every": 1, "from": "2026-12-01", "times": ["09:00"]})
            ),
            "Every day from 2026-12-01 at 09:00"
        );
        assert_eq!(
            said(
                json!({"kind": "weekly", "every": 1, "days": [1, 3], "times": ["09:00"],
                "from": "2026-12-01"})
            ),
            "Every week on Mon, Wed at 09:00"
        );
        assert_eq!(
            said(
                json!({"kind": "weekly", "every": 2, "days": [5], "times": ["16:00"],
                "from": "2026-12-04"})
            ),
            "Every 2 weeks on Fri from 2026-12-04 at 16:00"
        );
        assert_eq!(
            said(json!({"kind": "monthly", "on": {"nth": 1, "weekday": 1}, "times": ["10:00"]})),
            "Monthly on the first Monday at 10:00"
        );
        assert_eq!(
            said(json!({"kind": "monthly", "on": {"day": 15}, "times": ["09:00"]})),
            "Monthly on day 15 at 09:00"
        );
        assert_eq!(
            said(
                json!({"kind": "monthly", "on": "last", "times": ["09:00"], "every": 3,
                "from": "2027-01-01"})
            ),
            "Every 3 months on the last day from 2027-01-01 at 09:00"
        );
        assert_eq!(
            said(json!({"kind": "monthly", "on": {"nth": -1, "weekday": 5}, "times": ["17:00"]})),
            "Monthly on the last Friday at 17:00"
        );
        assert_eq!(
            said(json!({"kind": "random", "window": {"from": "10:00", "to": "20:00"}, "count": 3})),
            "3 random times 10:00–20:00"
        );
        assert_eq!(
            said(
                json!({"kind": "random", "window": {"from": "10:00", "to": "20:00"}, "count": 1,
                "days": [0, 6]})
            ),
            "1 random time 10:00–20:00, Sat, Sun"
        );
    }

    #[test]
    fn spanish_reads_the_same_rules_in_its_own_words() {
        let said = |value: Value| summary(&rule(value), &spanish);
        assert_eq!(
            said(json!({"kind": "interval", "every": 15,
                "window": {"from": "09:00", "to": "18:00"}, "days": [1, 2, 3, 4, 5]})),
            "Cada 15 min, 09:00–18:00, lun–vie"
        );
        assert_eq!(
            said(json!({"kind": "times", "times": ["07:30"], "days": [1, 3]})),
            "Lun, mié a las 07:30"
        );
        assert_eq!(
            said(json!({"kind": "monthly", "on": {"nth": 1, "weekday": 1}, "times": ["10:00"]})),
            "Cada mes el primer lunes a las 10:00"
        );
        assert_eq!(
            said(json!({"kind": "random", "window": {"from": "10:00", "to": "20:00"}, "count": 3})),
            "3 veces al azar, 10:00–20:00"
        );
    }

    #[test]
    fn a_run_reads_on_the_machine_clock() {
        // 2026-12-14 14:30 UTC, a Monday, on a clock five hours west.
        assert_eq!(when(1_797_258_600, -300, &english), "Mon 2026-12-14 09:30");
        assert_eq!(when(1_797_258_600, 600, &spanish), "mar 2026-12-15 00:30");
    }

    /// The schedule the fields make, or the parser's reason.
    fn parsed(form: &Form) -> Result<BotSchedule, String> {
        BotSchedule::parse(&json!({"key": "k", "text": "Work.", "rule": form.rule()}))
    }

    #[test]
    fn a_new_form_makes_a_rule_every_15_minutes() {
        let form = Form::new("2026-12-14".into());
        assert_eq!(form.rule(), json!({"kind": "interval", "every": 15}));
        let mut hours = form.clone();
        hours.every = "2".into();
        hours.hours = true;
        assert_eq!(hours.rule(), json!({"kind": "interval", "every": 120}));
    }

    #[test]
    fn the_parser_says_what_the_fields_get_wrong() {
        let mut form = Form::new("2026-12-14".into());
        // Five minutes is the shortest interval.
        form.every = "4".into();
        assert_eq!(
            parsed(&form).unwrap_err(),
            "every must be 5 to 10080 minutes"
        );
        form.every = "five".into();
        assert_eq!(
            parsed(&form).unwrap_err(),
            "every must be 5 to 10080 minutes"
        );
        form.every = "5".into();
        form.from_time = "09:00".into();
        assert_eq!(
            parsed(&form).unwrap_err(),
            "window must contain from and to as HH:MM, from before to"
        );
        form.to_time = "18:00".into();
        form.days = [false; 7];
        assert_eq!(
            parsed(&form).unwrap_err(),
            "days must be weekdays from 0 (Sunday) to 6, ascending, at least one"
        );
        form.days[1] = true;
        assert_eq!(
            form.rule(),
            json!({"kind": "interval", "every": 5,
                "window": {"from": "09:00", "to": "18:00"}, "days": [1]})
        );
        form.kind = Kind::Times;
        form.times = "18:00, 09:00".into();
        assert_eq!(
            parsed(&form).unwrap_err(),
            "times must be 1 to 24 HH:MM times, ascending"
        );
    }

    #[test]
    fn every_kind_reads_back_the_rule_it_was_filled_from() {
        let rules = [
            json!({"kind": "interval", "every": 30, "window": {"from": "09:00", "to": "17:00"},
                "days": [1, 2, 3, 4, 5]}),
            json!({"kind": "interval", "every": 180}),
            json!({"kind": "times", "times": ["09:00", "13:00"], "days": [0, 6]}),
            json!({"kind": "every_days", "every": 15, "from": "2026-12-01", "times": ["09:00"]}),
            json!({"kind": "weekly", "every": 2, "days": [1, 4], "times": ["08:00", "20:00"],
                "from": "2026-12-07"}),
            json!({"kind": "monthly", "on": {"day": 31}, "times": ["09:00"]}),
            json!({"kind": "monthly", "on": "last", "times": ["09:00"]}),
            json!({"kind": "monthly", "on": {"nth": -1, "weekday": 5}, "times": ["17:00"],
                "every": 2, "from": "2027-01-01"}),
            json!({"kind": "random", "window": {"from": "10:00", "to": "20:00"}, "count": 3,
                "days": [2]}),
        ];
        for value in rules {
            let form = Form::of(&rule(value.clone()));
            assert_eq!(form.rule(), value, "{form:?}");
        }
        // An interval of whole hours is edited in hours.
        let form = Form::of(&rule(json!({"kind": "interval", "every": 180})));
        assert_eq!((form.every.as_str(), form.hours), ("3", true));
    }
}
