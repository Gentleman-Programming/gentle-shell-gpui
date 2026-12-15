//! A private bot's schedules: when each one runs, as pure math over the
//! machine clock the caller reads.
//!
//! A bot has up to [`BOT_SCHEDULE_LIMIT`] schedules, each with its own key,
//! text and [`Rule`]. Rules speak local time; the caller passes `offset_at`,
//! the machine's UTC offset (seconds east) at a UTC instant, so daylight
//! saving changes are testable. A local time the clock skips runs as the
//! clock passes it; a local time the clock repeats runs once.

use super::relay::{activation_key, assignment_text, minute_of_day, weekdays};
use serde_json::{Value, json};

/// The most schedules one bot may have.
pub const BOT_SCHEDULE_LIMIT: usize = 8;

/// One of a bot's schedules: what it asks the bot to do, and when.
#[derive(Debug, Clone, PartialEq)]
pub struct BotSchedule {
    pub key: String,
    pub text: String,
    pub rule: Rule,
}

/// A part of the day, both ends included, in minutes since local midnight.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Window {
    pub from: u32,
    pub to: u32,
}

/// Which day of the month a monthly rule runs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MonthDay {
    /// That day, or the month's last day when the month is shorter.
    Day(u32),
    Last,
    /// The `nth` (1 to 4, or -1 for the last) `weekday` of the month.
    Nth {
        nth: i8,
        weekday: u8,
    },
}

/// When a schedule runs. Times are minutes since local midnight, ascending;
/// dates are days since 1970-01-01; weekdays go from 0 (Sunday) to 6.
#[derive(Debug, Clone, PartialEq)]
pub enum Rule {
    Interval {
        every: u32,
        window: Option<Window>,
        days: Option<Vec<u8>>,
    },
    Times {
        times: Vec<u32>,
        days: Option<Vec<u8>>,
    },
    EveryDays {
        every: u32,
        from: i64,
        times: Vec<u32>,
    },
    Weekly {
        every: u32,
        days: Vec<u8>,
        times: Vec<u32>,
        from: i64,
    },
    Monthly {
        on: MonthDay,
        times: Vec<u32>,
        /// Every so many months, counted from a date; without it, every month.
        cycle: Option<(u32, i64)>,
    },
    Random {
        window: Window,
        count: u32,
        days: Option<Vec<u8>>,
    },
}

/// A moment a schedule runs: unix seconds, and an id stable for that moment.
#[derive(Debug, Clone, PartialEq)]
pub struct Occurrence {
    pub at: i64,
    pub id: String,
}

impl BotSchedule {
    /// Validate a schedule when reading a request or the saved list.
    pub fn parse(schedule: &Value) -> Result<Self, String> {
        let fields = schedule
            .as_object()
            .filter(|fields| {
                fields.len() == 3
                    && ["key", "text", "rule"]
                        .iter()
                        .all(|f| fields.contains_key(*f))
            })
            .ok_or("schedule must contain key, text and rule")?;
        Ok(Self {
            key: activation_key(schedule, "key")?,
            text: assignment_text(schedule)?,
            rule: Rule::parse(&fields["rule"])?,
        })
    }

    /// Validate a bot's whole list: at most [`BOT_SCHEDULE_LIMIT`], each key once.
    pub fn parse_list(schedules: &Value) -> Result<Vec<Self>, String> {
        let refused = || {
            format!("schedules must be a list of up to {BOT_SCHEDULE_LIMIT}, each with its own key")
        };
        let items = schedules
            .as_array()
            .filter(|items| items.len() <= BOT_SCHEDULE_LIMIT)
            .ok_or_else(refused)?;
        let list = items
            .iter()
            .map(Self::parse)
            .collect::<Result<Vec<_>, _>>()?;
        if list
            .iter()
            .enumerate()
            .any(|(i, s)| list[..i].iter().any(|o| o.key == s.key))
        {
            return Err(refused());
        }
        Ok(list)
    }

    /// The JSON [`Self::parse`] reads back.
    pub fn to_value(&self) -> Value {
        json!({"key": self.key, "text": self.text, "rule": self.rule.to_value()})
    }
}

impl serde::Serialize for BotSchedule {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.to_value().serialize(serializer)
    }
}

const MONTHLY_SHAPE: &str =
    "monthly rule must contain on and times, and optionally every with from";

impl Rule {
    /// Validate a rule's kind, its fields and their ranges.
    pub fn parse(rule: &Value) -> Result<Self, String> {
        let kind = rule.get("kind").and_then(Value::as_str).unwrap_or_default();
        let days = || rule.get("days").map(weekdays).transpose();
        match kind {
            "interval" => {
                let shape = "interval rule must contain every, and optionally window and days";
                fields(rule, &["every"], &["window", "days"], shape)?;
                Ok(Self::Interval {
                    // At least 5 minutes: a run is an agent session that
                    // takes minutes, and a run due while the schedule's
                    // previous one still works is skipped, so a shorter
                    // interval would mostly record skips. At most a week.
                    every: every(rule, 5, 10_080, "minutes")?,
                    window: rule.get("window").map(window).transpose()?,
                    days: days()?,
                })
            }
            "times" => {
                let shape = "times rule must contain times, and optionally days";
                fields(rule, &["times"], &["days"], shape)?;
                Ok(Self::Times {
                    times: times(&rule["times"])?,
                    days: days()?,
                })
            }
            "every_days" => {
                let shape = "every_days rule must contain every, from and times";
                fields(rule, &["every", "from", "times"], &[], shape)?;
                Ok(Self::EveryDays {
                    every: every(rule, 1, 365, "days")?,
                    from: date(&rule["from"])?,
                    times: times(&rule["times"])?,
                })
            }
            "weekly" => {
                let shape = "weekly rule must contain every, days, times and from";
                fields(rule, &["every", "days", "times", "from"], &[], shape)?;
                Ok(Self::Weekly {
                    every: every(rule, 1, 52, "weeks")?,
                    days: weekdays(&rule["days"])?,
                    times: times(&rule["times"])?,
                    from: date(&rule["from"])?,
                })
            }
            "monthly" => {
                fields(rule, &["on", "times"], &["every", "from"], MONTHLY_SHAPE)?;
                if rule.get("every").is_some() != rule.get("from").is_some() {
                    return Err(MONTHLY_SHAPE.into());
                }
                let cycle = match rule.get("every") {
                    Some(_) => Some((every(rule, 1, 12, "months")?, date(&rule["from"])?)),
                    None => None,
                };
                Ok(Self::Monthly {
                    on: month_day(&rule["on"])?,
                    times: times(&rule["times"])?,
                    cycle,
                })
            }
            "random" => {
                let shape = "random rule must contain window and count, and optionally days";
                fields(rule, &["window", "count"], &["days"], shape)?;
                let window = window(&rule["window"])?;
                let count = rule["count"]
                    .as_u64()
                    .filter(|count| {
                        (1..=12).contains(count) && *count <= u64::from(window.to - window.from + 1)
                    })
                    .ok_or("count must be 1 to 12 and fit in the window")?;
                Ok(Self::Random {
                    window,
                    count: count as u32,
                    days: days()?,
                })
            }
            _ => Err(
                "rule kind must be interval, times, every_days, weekly, monthly or random".into(),
            ),
        }
    }

    /// The JSON [`Self::parse`] reads back.
    pub fn to_value(&self) -> Value {
        let clocks = |times: &[u32]| json!(times.iter().map(|m| clock(*m)).collect::<Vec<_>>());
        let window = |w: &Window| json!({"from": clock(w.from), "to": clock(w.to)});
        let mut rule = match self {
            Self::Interval {
                every,
                window: part,
                ..
            } => {
                let mut rule = json!({"kind": "interval", "every": every});
                if let Some(part) = part {
                    rule["window"] = window(part);
                }
                rule
            }
            Self::Times { times, .. } => json!({"kind": "times", "times": clocks(times)}),
            Self::EveryDays { every, from, times } => json!({
                "kind": "every_days", "every": every, "from": date_text(*from), "times": clocks(times)
            }),
            Self::Weekly {
                every,
                days,
                times,
                from,
            } => json!({
                "kind": "weekly", "every": every, "days": days, "times": clocks(times), "from": date_text(*from)
            }),
            Self::Monthly { on, times, cycle } => {
                let on = match on {
                    MonthDay::Day(day) => json!({"day": day}),
                    MonthDay::Last => json!("last"),
                    MonthDay::Nth { nth, weekday } => json!({"nth": nth, "weekday": weekday}),
                };
                let mut rule = json!({"kind": "monthly", "on": on, "times": clocks(times)});
                if let Some((every, from)) = cycle {
                    rule["every"] = json!(every);
                    rule["from"] = json!(date_text(*from));
                }
                rule
            }
            Self::Random {
                window: part,
                count,
                ..
            } => {
                json!({"kind": "random", "window": window(part), "count": count})
            }
        };
        if let Self::Interval {
            days: Some(days), ..
        }
        | Self::Times {
            days: Some(days), ..
        }
        | Self::Random {
            days: Some(days), ..
        } = self
        {
            rule["days"] = json!(days);
        }
        rule
    }

    /// Rules that can run several times a day catch up only their latest run,
    /// whatever their kind: several times in a day are repeats of the day.
    /// One that runs once a day at most (an interval with one slot in its
    /// day, one random time) catches up each missed day.
    fn sub_day(&self) -> bool {
        match self {
            Self::Interval { every, window, .. } => {
                let Window { from, to } = window.unwrap_or(Window {
                    from: 0,
                    to: 24 * 60 - 1,
                });
                (to - from) / every > 0
            }
            Self::Random { count, .. } => *count > 1,
            Self::Times { times, .. }
            | Self::EveryDays { times, .. }
            | Self::Weekly { times, .. }
            | Self::Monthly { times, .. } => times.len() > 1,
        }
    }

    /// The first day an anchored rule may run.
    fn anchor(&self) -> Option<i64> {
        match self {
            Self::EveryDays { from, .. } | Self::Weekly { from, .. } => Some(*from),
            Self::Monthly { cycle, .. } => cycle.map(|(_, from)| from),
            _ => None,
        }
    }
}

/// A rule object has its required fields and nothing beyond the optional ones.
fn fields(rule: &Value, required: &[&str], optional: &[&str], shape: &str) -> Result<(), String> {
    let fields = rule.as_object().ok_or(shape)?;
    let known = |key: &str| key == "kind" || required.contains(&key) || optional.contains(&key);
    if required.iter().all(|f| fields.contains_key(*f)) && fields.keys().all(|k| known(k)) {
        Ok(())
    } else {
        Err(shape.into())
    }
}

fn every(rule: &Value, min: u64, max: u64, unit: &str) -> Result<u32, String> {
    rule["every"]
        .as_u64()
        .filter(|every| (min..=max).contains(every))
        .map(|every| every as u32)
        .ok_or_else(|| format!("every must be {min} to {max} {unit}"))
}

fn window(window: &Value) -> Result<Window, String> {
    let minute = |field: &str| window[field].as_str().and_then(minute_of_day);
    window
        .as_object()
        .filter(|fields| fields.len() == 2)
        .and_then(|_| {
            Some(Window {
                from: minute("from")?,
                to: minute("to")?,
            })
        })
        .filter(|window| window.from < window.to)
        .ok_or_else(|| "window must contain from and to as HH:MM, from before to".into())
}

fn times(times: &Value) -> Result<Vec<u32>, String> {
    times
        .as_array()
        .filter(|times| (1..=24).contains(&times.len()))
        .and_then(|times| {
            times
                .iter()
                .map(|time| time.as_str().and_then(minute_of_day))
                .collect::<Option<Vec<_>>>()
        })
        .filter(|times| times.windows(2).all(|pair| pair[0] < pair[1]))
        .ok_or_else(|| "times must be 1 to 24 HH:MM times, ascending".into())
}

/// A `YYYY-MM-DD` date from 1970 on, as days since 1970-01-01.
fn date(date: &Value) -> Result<i64, String> {
    let text = date.as_str().filter(|text| {
        let bytes = text.as_bytes();
        bytes.len() == 10 && bytes[4] == b'-' && bytes[7] == b'-'
    });
    let part = |range: std::ops::Range<usize>| {
        text?
            .get(range)
            .filter(|p| p.bytes().all(|b| b.is_ascii_digit()))?
            .parse::<u32>()
            .ok()
    };
    (|| {
        let (year, month, day) = (part(0..4)?, part(5..7)?, part(8..10)?);
        let valid = (1970..=9999).contains(&year)
            && (1..=12).contains(&month)
            && (1..=month_length(year.into(), month)).contains(&day);
        valid.then(|| days_from_civil(year.into(), month, day))
    })()
    .ok_or_else(|| "from must be a YYYY-MM-DD date".into())
}

fn month_day(on: &Value) -> Result<MonthDay, String> {
    let fields = on.as_object().map_or(0, |fields| fields.len());
    let day = on["day"]
        .as_u64()
        .filter(|day| fields == 1 && (1..=31).contains(day));
    let nth = on["nth"]
        .as_i64()
        .filter(|nth| fields == 2 && (*nth == -1 || (1..=4).contains(nth)));
    let weekday = on["weekday"].as_u64().filter(|weekday| *weekday < 7);
    match (on.as_str(), day, nth, weekday) {
        (Some("last"), ..) => Ok(MonthDay::Last),
        (_, Some(day), ..) => Ok(MonthDay::Day(day as u32)),
        (_, _, Some(nth), Some(weekday)) => Ok(MonthDay::Nth { nth: nth as i8, weekday: weekday as u8 }),
        _ => Err("on must be {\"day\": 1 to 31}, \"last\" or {\"nth\": 1 to 4 or -1, \"weekday\": 0 to 6}".into()),
    }
}

fn clock(minute: u32) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

fn date_text(days: i64) -> String {
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}")
}

/// The seed a bot's schedule draws its random times from.
pub fn seed(bot_id: &str, key: &str) -> String {
    format!("{bot_id}/{key}")
}

/// What a server should run now: the occurrences in `(after, now]`, after
/// the catch-up policy. A rule that can run several times a day keeps only
/// the latest; the others keep the latest 7, oldest first.
pub fn due(
    rule: &Rule,
    seed: &str,
    after: i64,
    now: i64,
    offset_at: &dyn Fn(i64) -> i64,
) -> Vec<Occurrence> {
    let keep = if rule.sub_day() { 1 } else { 7 };
    let first = local_day(after, offset_at) - 1;
    let mut day = local_day(now, offset_at) + 1;
    let mut kept: Vec<i64> = Vec::new();
    while kept.len() < keep && day >= first {
        for at in instants(rule, seed, day, offset_at).into_iter().rev() {
            if at > after && at <= now && kept.len() < keep && kept.last() != Some(&at) {
                kept.push(at);
            }
        }
        day -= 1;
    }
    kept.into_iter().rev().map(occurrence).collect()
}

/// The next `n` occurrences after `from`, for showing what comes next.
pub fn upcoming(
    rule: &Rule,
    seed: &str,
    from: i64,
    n: usize,
    offset_at: &dyn Fn(i64) -> i64,
) -> Vec<Occurrence> {
    // An anchored rule runs nothing before its anchor, so skip straight to it.
    let day_before = local_day(from, offset_at) - 1;
    let mut day = rule
        .anchor()
        .map_or(day_before, |anchor| day_before.max(anchor - 1));
    let mut found: Vec<i64> = Vec::new();
    while found.len() < n {
        for at in instants(rule, seed, day, offset_at) {
            if at > from && found.len() < n && found.last().is_none_or(|last| *last < at) {
                found.push(at);
            }
        }
        day += 1;
    }
    found.into_iter().map(occurrence).collect()
}

fn occurrence(at: i64) -> Occurrence {
    Occurrence {
        at,
        id: format!("at-{}", at.div_euclid(60)),
    }
}

const DAY: i64 = 86_400;

/// The local day, in days since 1970-01-01, a UTC instant falls on.
fn local_day(at: i64, offset_at: &dyn Fn(i64) -> i64) -> i64 {
    (at + offset_at(at)).div_euclid(DAY)
}

/// When a rule runs on a local day, as UTC instants in order, each once.
fn instants(rule: &Rule, seed: &str, day: i64, offset_at: &dyn Fn(i64) -> i64) -> Vec<i64> {
    let mut instants: Vec<i64> = minutes_on(rule, seed, day)
        .into_iter()
        .map(|minute| to_utc(day * DAY + i64::from(minute) * 60, offset_at))
        .collect();
    instants.dedup();
    instants
}

/// The UTC instant a local time happens: the earlier one when the clock
/// repeats it, and the moment the clock jumps past it when it skips it.
fn to_utc(local: i64, offset_at: &dyn Fn(i64) -> i64) -> i64 {
    let offsets = [local - DAY, local, local + DAY].map(offset_at);
    let valid = offsets
        .iter()
        .map(|offset| local - offset)
        .filter(|at| offset_at(*at) == local - at);
    if let Some(at) = valid.min() {
        return at;
    }
    // Skipped: before `low` the clock still reads earlier; by `high` it has passed.
    let (mut low, mut high) = (
        local - offsets.iter().max().unwrap(),
        local - offsets.iter().min().unwrap(),
    );
    while high - low > 1 {
        let middle = low + (high - low) / 2;
        if middle + offset_at(middle) >= local {
            high = middle;
        } else {
            low = middle;
        }
    }
    high
}

/// The minutes after local midnight a rule runs on a day, ascending.
fn minutes_on(rule: &Rule, seed: &str, day: i64) -> Vec<u32> {
    let today = weekday(day);
    let allowed = |days: &Option<Vec<u8>>| days.as_ref().is_none_or(|days| days.contains(&today));
    let weeks = |from: i64| (monday(day) - monday(from)) / 7;
    match rule {
        Rule::Interval {
            every,
            window,
            days,
        } if allowed(days) => {
            let Window { from, to } = window.unwrap_or(Window {
                from: 0,
                to: 24 * 60 - 1,
            });
            (from..=to).step_by(*every as usize).collect()
        }
        Rule::Times { times, days } if allowed(days) => times.clone(),
        Rule::EveryDays { every, from, times }
            if day >= *from && (day - from) % i64::from(*every) == 0 =>
        {
            times.clone()
        }
        Rule::Weekly {
            every,
            days,
            times,
            from,
        } if day >= *from && weeks(*from) % i64::from(*every) == 0 && days.contains(&today) => {
            times.clone()
        }
        Rule::Monthly { on, times, cycle } if runs_monthly(*on, *cycle, day) => times.clone(),
        Rule::Random {
            window,
            count,
            days,
        } if allowed(days) => random_minutes(seed, day, *window, *count),
        _ => Vec::new(),
    }
}

/// Whether a monthly rule runs on a day: in a month of its cycle, on its day.
fn runs_monthly(on: MonthDay, cycle: Option<(u32, i64)>, day: i64) -> bool {
    let (year, month, date) = civil_from_days(day);
    if let Some((every, from)) = cycle {
        let (from_year, from_month, _) = civil_from_days(from);
        let months = (year - from_year) * 12 + i64::from(month) - i64::from(from_month);
        if day < from || months % i64::from(every) != 0 {
            return false;
        }
    }
    let length = month_length(year, month);
    match on {
        MonthDay::Day(wanted) => date == wanted.min(length),
        MonthDay::Last => date == length,
        MonthDay::Nth {
            nth,
            weekday: wanted,
        } => {
            weekday(day) == wanted
                && if nth < 0 {
                    date + 7 > length
                } else {
                    (date - 1) / 7 + 1 == nth as u32
                }
        }
    }
}

/// `count` distinct minutes of a window, sorted, fixed by the seed and the
/// local day: FNV-1a over both, stretched with splitmix64, so every platform
/// and release draws the same times.
fn random_minutes(seed: &str, day: i64, window: Window, count: u32) -> Vec<u32> {
    let mut state = seed
        .bytes()
        .chain([0])
        .chain(day.to_le_bytes())
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
    let span = u64::from(window.to - window.from + 1);
    let mut minutes = Vec::new();
    while minutes.len() < count as usize {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        let minute = window.from + ((z ^ (z >> 31)) % span) as u32;
        if !minutes.contains(&minute) {
            minutes.push(minute);
        }
    }
    minutes.sort_unstable();
    minutes
}

/// 0 is Sunday; 1970-01-01 was a Thursday.
fn weekday(day: i64) -> u8 {
    (day + 4).rem_euclid(7) as u8
}

/// The Monday that starts a day's week.
fn monday(day: i64) -> i64 {
    day - i64::from((weekday(day) + 6) % 7)
}

fn month_length(year: i64, month: u32) -> u32 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 of a proleptic Gregorian date (Howard Hinnant's
/// `days_from_civil`).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * ((i64::from(month) + 9) % 12) + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The date of a day since 1970-01-01, the inverse of [`days_from_civil`].
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * shifted_month + 2) / 5 + 1) as u32;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    } as u32;
    (year_of_era + era * 400 + i64::from(month <= 2), month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(_: i64) -> i64 {
        0
    }

    /// Unix seconds of `YYYY-MM-DD HH:MM` UTC.
    fn at(when: &str) -> i64 {
        let (day, time) = when.split_once(' ').unwrap();
        let minute = minute_of_day(time).unwrap();
        date(&Value::from(day)).unwrap() * DAY + i64::from(minute) * 60
    }

    /// Occurrences as `YYYY-MM-DD HH:MM` UTC.
    fn shown(occurrences: &[Occurrence]) -> Vec<String> {
        let show = |at: i64| {
            format!(
                "{} {}",
                date_text(at.div_euclid(DAY)),
                clock((at % DAY / 60) as u32)
            )
        };
        occurrences.iter().map(|o| show(o.at)).collect()
    }

    fn rule(rule: &str) -> Rule {
        Rule::parse(&serde_json::from_str(rule).unwrap()).unwrap()
    }

    fn next(rule_json: &str, from: &str, n: usize) -> Vec<String> {
        shown(&upcoming(&rule(rule_json), "bot/key", at(from), n, &utc))
    }

    #[test]
    fn dates_match_the_unix_calendar() {
        assert_eq!(at("1970-01-01 00:00"), 0);
        assert_eq!(at("2026-12-11 00:00"), 1_796_947_200);
        assert_eq!(at("2028-02-29 00:00"), 1_835_395_200);
        assert_eq!(date_text(1_835_395_200 / DAY), "2028-02-29");
    }

    #[test]
    fn every_kind_parses_and_serializes_back_the_same() {
        for rule in [
            r#"{"kind":"interval","every":5}"#,
            r#"{"kind":"interval","every":90,"window":{"from":"09:00","to":"17:30"},"days":[1,5]}"#,
            r#"{"kind":"times","times":["08:00","18:30"]}"#,
            r#"{"kind":"times","times":["08:00"],"days":[0,6]}"#,
            r#"{"kind":"every_days","every":15,"from":"2026-12-01","times":["09:00"]}"#,
            r#"{"kind":"weekly","every":2,"days":[1,4],"times":["10:00"],"from":"2026-12-02"}"#,
            r#"{"kind":"monthly","on":{"day":31},"times":["09:00"]}"#,
            r#"{"kind":"monthly","on":"last","times":["09:00"],"every":3,"from":"2026-11-15"}"#,
            r#"{"kind":"monthly","on":{"nth":-1,"weekday":5},"times":["17:00"]}"#,
            r#"{"kind":"random","window":{"from":"09:00","to":"12:00"},"count":3,"days":[2]}"#,
        ] {
            let rule: Value = serde_json::from_str(rule).unwrap();
            let schedule =
                serde_json::json!({"key": "morning.routine-1", "text": "Check", "rule": rule});
            let parsed = BotSchedule::parse(&schedule).unwrap();
            assert_eq!(serde_json::to_value(&parsed).unwrap(), schedule);
            assert_eq!(BotSchedule::parse(&parsed.to_value()).unwrap(), parsed);
        }
    }

    /// Each line: a rule, then the exact reason it is refused.
    const REFUSED: &str = r#"
{"kind":"cron","every":5} => rule kind must be interval, times, every_days, weekly, monthly or random
"interval" => rule kind must be interval, times, every_days, weekly, monthly or random
{"kind":"interval","every":4} => every must be 5 to 10080 minutes
{"kind":"interval","every":10081} => every must be 5 to 10080 minutes
{"kind":"interval","every":5,"at":"09:00"} => interval rule must contain every, and optionally window and days
{"kind":"interval","every":5,"window":{"from":"10:00","to":"10:00"}} => window must contain from and to as HH:MM, from before to
{"kind":"interval","every":5,"window":{"from":"10:00","to":"24:00"}} => window must contain from and to as HH:MM, from before to
{"kind":"interval","every":5,"window":{"from":"10:00","to":"11:00","tz":1}} => window must contain from and to as HH:MM, from before to
{"kind":"interval","every":5,"days":[]} => days must be weekdays from 0 (Sunday) to 6, ascending, at least one
{"kind":"interval","every":5,"days":[3,1]} => days must be weekdays from 0 (Sunday) to 6, ascending, at least one
{"kind":"times","times":[]} => times must be 1 to 24 HH:MM times, ascending
{"kind":"times","times":["09:00","09:00"]} => times must be 1 to 24 HH:MM times, ascending
{"kind":"times","times":["9:00"]} => times must be 1 to 24 HH:MM times, ascending
{"kind":"times","times":["09:00"],"days":[7]} => days must be weekdays from 0 (Sunday) to 6, ascending, at least one
{"kind":"every_days","every":0,"from":"2026-12-01","times":["09:00"]} => every must be 1 to 365 days
{"kind":"every_days","every":2,"from":"2026-02-29","times":["09:00"]} => from must be a YYYY-MM-DD date
{"kind":"every_days","every":2,"times":["09:00"]} => every_days rule must contain every, from and times
{"kind":"weekly","every":53,"days":[1],"times":["09:00"],"from":"2026-12-01"} => every must be 1 to 52 weeks
{"kind":"weekly","every":1,"days":[],"times":["09:00"],"from":"2026-12-01"} => days must be weekdays from 0 (Sunday) to 6, ascending, at least one
{"kind":"weekly","every":1,"times":["09:00"],"from":"2026-12-01"} => weekly rule must contain every, days, times and from
{"kind":"monthly","on":{"nth":5,"weekday":1},"times":["09:00"]} => on must be {"day": 1 to 31}, "last" or {"nth": 1 to 4 or -1, "weekday": 0 to 6}
{"kind":"monthly","on":{"nth":0,"weekday":1},"times":["09:00"]} => on must be {"day": 1 to 31}, "last" or {"nth": 1 to 4 or -1, "weekday": 0 to 6}
{"kind":"monthly","on":{"day":32},"times":["09:00"]} => on must be {"day": 1 to 31}, "last" or {"nth": 1 to 4 or -1, "weekday": 0 to 6}
{"kind":"monthly","on":{"day":0},"times":["09:00"]} => on must be {"day": 1 to 31}, "last" or {"nth": 1 to 4 or -1, "weekday": 0 to 6}
{"kind":"monthly","on":"first","times":["09:00"]} => on must be {"day": 1 to 31}, "last" or {"nth": 1 to 4 or -1, "weekday": 0 to 6}
{"kind":"monthly","on":"last","times":["09:00"],"every":2} => monthly rule must contain on and times, and optionally every with from
{"kind":"monthly","on":"last","times":["09:00"],"from":"2026-12-01"} => monthly rule must contain on and times, and optionally every with from
{"kind":"monthly","on":"last","times":["09:00"],"every":13,"from":"2026-12-01"} => every must be 1 to 12 months
{"kind":"random","window":{"from":"09:00","to":"10:00"},"count":13} => count must be 1 to 12 and fit in the window
{"kind":"random","window":{"from":"09:00","to":"10:00"},"count":0} => count must be 1 to 12 and fit in the window
{"kind":"random","window":{"from":"10:00","to":"10:01"},"count":3} => count must be 1 to 12 and fit in the window
{"kind":"random","count":1} => random rule must contain window and count, and optionally days
"#;

    #[test]
    fn rules_out_of_shape_or_range_are_refused_with_their_reason() {
        let refused = |rule: &str| Rule::parse(&serde_json::from_str(rule).unwrap()).unwrap_err();
        for line in REFUSED.lines().filter(|line| !line.is_empty()) {
            let (rule, error) = line.split_once(" => ").unwrap();
            assert_eq!(refused(rule), error, "{rule}");
        }
        let times: Vec<String> = (0..25).map(clock).collect();
        let too_many = serde_json::json!({"kind": "times", "times": times}).to_string();
        assert_eq!(
            refused(&too_many),
            "times must be 1 to 24 HH:MM times, ascending"
        );
    }

    #[test]
    fn schedules_and_lists_are_refused_with_their_reason() {
        let schedule = |key: &str| serde_json::json!({"key": key, "text": "Do it", "rule": {"kind": "times", "times": ["09:00"]}});
        let shape = "schedule must contain key, text and rule";
        let mut extra = schedule("a");
        extra["time"] = "09:00".into();
        let mut blank = schedule("a");
        blank["text"] = " ".into();
        for (value, error) in [
            (serde_json::json!({"key": "a", "text": "Do it"}), shape),
            (extra, shape),
            (
                schedule("a b"),
                "key must be 1 to 64 ASCII letters, digits, dots, underscores or hyphens",
            ),
            (
                blank,
                "text must be nonblank text of up to 8192 bytes without NUL",
            ),
        ] {
            assert_eq!(BotSchedule::parse(&value), Err(error.to_string()));
        }
        let list = Err("schedules must be a list of up to 8, each with its own key".to_string());
        let nine: Vec<Value> = (0..9).map(|i| schedule(&format!("s{i}"))).collect();
        assert_eq!(BotSchedule::parse_list(&Value::from(nine.clone())), list);
        assert_eq!(
            BotSchedule::parse_list(&Value::from(vec![schedule("a"), schedule("a")])),
            list
        );
        assert_eq!(BotSchedule::parse_list(&serde_json::json!({})), list);
        assert_eq!(
            BotSchedule::parse_list(&Value::from(&nine[..8]))
                .unwrap()
                .len(),
            8
        );
    }

    #[test]
    fn an_interval_runs_from_midnight_or_its_window_on_its_days() {
        let all_day = next(r#"{"kind":"interval","every":90}"#, "2026-12-10 23:59", 17);
        assert_eq!(
            all_day[..3],
            ["2026-12-11 00:00", "2026-12-11 01:30", "2026-12-11 03:00"]
        );
        assert_eq!(all_day[15..], ["2026-12-11 22:30", "2026-12-12 00:00"]);
        let fridays =
            r#"{"kind":"interval","every":30,"window":{"from":"09:00","to":"10:00"},"days":[5]}"#;
        let expected = [
            "2026-12-11 09:00",
            "2026-12-11 09:30",
            "2026-12-11 10:00",
            "2026-12-18 09:00",
        ];
        assert_eq!(next(fridays, "2026-12-10 00:00", 4), expected);
    }

    #[test]
    fn several_times_a_day_run_on_their_weekdays() {
        let weekdays = r#"{"kind":"times","times":["08:00","18:30"],"days":[1,2,3,4,5]}"#;
        let expected = ["2026-12-11 18:30", "2026-12-14 08:00", "2026-12-14 18:30"];
        assert_eq!(next(weekdays, "2026-12-11 12:00", 3), expected);
    }

    #[test]
    fn every_n_days_counts_from_its_anchor_and_not_before() {
        let fortnight = r#"{"kind":"every_days","every":15,"from":"2026-12-01","times":["09:00"]}"#;
        let expected = ["2026-12-01 09:00", "2026-12-16 09:00", "2026-12-31 09:00"];
        assert_eq!(next(fortnight, "2026-11-01 00:00", 3), expected);
        assert_eq!(next(fortnight, "2026-12-01 09:00", 1), ["2026-12-16 09:00"]);
    }

    #[test]
    fn weekly_every_two_weeks_counts_weeks_from_the_anchors_monday() {
        let biweekly =
            r#"{"kind":"weekly","every":2,"days":[1,4],"times":["10:00"],"from":"2026-12-02"}"#;
        let expected = [
            "2026-12-03 10:00",
            "2026-12-14 10:00",
            "2026-12-17 10:00",
            "2026-12-28 10:00",
        ];
        assert_eq!(next(biweekly, "2026-11-01 00:00", 4), expected);
    }

    #[test]
    fn monthly_days_clamp_to_short_months_and_find_weekdays() {
        let day_31 = r#"{"kind":"monthly","on":{"day":31},"times":["09:00"]}"#;
        let expected = [
            "2027-01-31 09:00",
            "2027-02-28 09:00",
            "2027-03-31 09:00",
            "2027-04-30 09:00",
        ];
        assert_eq!(next(day_31, "2027-01-01 00:00", 4), expected);
        assert_eq!(next(day_31, "2028-02-01 00:00", 1), ["2028-02-29 09:00"]);
        let last = r#"{"kind":"monthly","on":"last","times":["09:00"]}"#;
        let expected = ["2028-01-31 09:00", "2028-02-29 09:00", "2028-03-31 09:00"];
        assert_eq!(next(last, "2028-01-01 00:00", 3), expected);
        let first_monday = r#"{"kind":"monthly","on":{"nth":1,"weekday":1},"times":["09:00"]}"#;
        let expected = ["2026-12-07 09:00", "2027-01-04 09:00"];
        assert_eq!(next(first_monday, "2026-12-01 00:00", 2), expected);
        let last_friday = r#"{"kind":"monthly","on":{"nth":-1,"weekday":5},"times":["09:00"]}"#;
        let expected = ["2026-12-25 09:00", "2027-01-29 09:00"];
        assert_eq!(next(last_friday, "2026-12-01 00:00", 2), expected);
        let quarterly =
            r#"{"kind":"monthly","on":{"day":1},"times":["09:00"],"every":3,"from":"2026-11-15"}"#;
        let expected = ["2027-02-01 09:00", "2027-05-01 09:00"];
        assert_eq!(next(quarterly, "2026-11-01 00:00", 2), expected);
    }

    #[test]
    fn random_times_are_distinct_sorted_and_repeat_only_for_the_same_seed_and_day() {
        let random = rule(r#"{"kind":"random","window":{"from":"09:00","to":"09:20"},"count":12}"#);
        let day = |seed: &str, date: &str| {
            upcoming(&random, seed, at(&format!("{date} 00:00")), 12, &utc)
        };
        let minutes = |day: Vec<Occurrence>| day.iter().map(|o| o.at % DAY).collect::<Vec<_>>();
        let today = day("bot/morning", "2026-12-11");
        assert_eq!(today, day("bot/morning", "2026-12-11"));
        assert!(today.windows(2).all(|pair| pair[0].at < pair[1].at));
        assert!(
            today
                .iter()
                .all(|o| (at("2026-12-11 09:00")..=at("2026-12-11 09:20")).contains(&o.at))
        );
        assert_ne!(
            minutes(today.clone()),
            minutes(day("bot/morning", "2026-12-12"))
        );
        assert_ne!(minutes(today), minutes(day("bot/evening", "2026-12-11")));
        assert_eq!(seed("bot", "morning"), "bot/morning");
        // The hash is fixed: these minutes must not move between releases or platforms.
        let pinned = rule(r#"{"kind":"random","window":{"from":"00:00","to":"23:59"},"count":3}"#);
        let drawn = upcoming(&pinned, "bot/morning", at("2026-12-11 00:00"), 3, &utc);
        assert_eq!(
            shown(&drawn),
            ["2026-12-11 10:05", "2026-12-11 10:11", "2026-12-11 21:55"]
        );
    }

    /// Central European time in 2027: summer from 03-28 01:00 to 10-31 01:00 UTC.
    fn europe(utc: i64) -> i64 {
        let summer = (at("2027-03-28 01:00")..at("2027-10-31 01:00")).contains(&utc);
        if summer { 7200 } else { 3600 }
    }

    #[test]
    fn a_skipped_local_time_runs_as_it_passes_and_a_repeated_one_once() {
        let half_past_two = rule(r#"{"kind":"times","times":["02:30"]}"#);
        let spring = upcoming(&half_past_two, "s", at("2027-03-27 00:00"), 3, &europe);
        assert_eq!(
            shown(&spring),
            ["2027-03-27 01:30", "2027-03-28 01:00", "2027-03-29 00:30"]
        );
        let autumn = upcoming(&half_past_two, "s", at("2027-10-30 00:00"), 3, &europe);
        assert_eq!(
            shown(&autumn),
            ["2027-10-30 00:30", "2027-10-31 00:30", "2027-11-01 01:30"]
        );
        let skipped =
            rule(r#"{"kind":"interval","every":30,"window":{"from":"02:00","to":"03:00"}}"#);
        let collapsed = upcoming(&skipped, "s", at("2027-03-28 00:00"), 2, &europe);
        assert_eq!(shown(&collapsed), ["2027-03-28 01:00", "2027-03-29 00:00"]);
        let repeated =
            rule(r#"{"kind":"interval","every":30,"window":{"from":"02:00","to":"02:30"}}"#);
        let once = upcoming(&repeated, "s", at("2027-10-30 23:59"), 3, &europe);
        assert_eq!(
            shown(&once),
            ["2027-10-31 00:00", "2027-10-31 00:30", "2027-11-01 01:00"]
        );
    }

    #[test]
    fn due_catches_up_one_sub_day_run_or_up_to_seven_daily_ones() {
        let (after, now) = (at("2026-12-01 09:00"), at("2026-12-11 12:02"));
        let latest = |rule_json: &str| shown(&due(&rule(rule_json), "s", after, now, &utc));
        assert_eq!(
            latest(r#"{"kind":"interval","every":5}"#),
            ["2026-12-11 12:00"]
        );
        assert_eq!(
            latest(r#"{"kind":"times","times":["08:00","20:00"]}"#),
            ["2026-12-11 08:00"]
        );
        let random = r#"{"kind":"random","window":{"from":"00:00","to":"00:30"},"count":2}"#;
        assert_eq!(latest(random).len(), 1);
        // Several times a day are repeats in the day, whatever the kind.
        assert_eq!(
            latest(
                r#"{"kind":"every_days","every":2,"from":"2026-12-01","times":["08:00","20:00"]}"#
            ),
            ["2026-12-11 08:00"]
        );
        assert_eq!(
            latest(
                r#"{"kind":"weekly","every":1,"from":"2026-12-01","days":[1,4],"times":["08:00","09:00"]}"#
            ),
            ["2026-12-10 09:00"]
        );
        let week: Vec<String> = (5..=11)
            .map(|day| format!("2026-12-{day:02} 09:00"))
            .collect();
        assert_eq!(latest(r#"{"kind":"times","times":["09:00"]}"#), week);
        // Neither `after` itself nor anything later than `now` is due.
        let daily = rule(r#"{"kind":"times","times":["09:00"]}"#);
        let two = due(&daily, "s", after, at("2026-12-03 09:00"), &utc);
        assert_eq!(shown(&two), ["2026-12-02 09:00", "2026-12-03 09:00"]);
        assert_eq!(due(&daily, "s", after, at("2026-12-02 08:59"), &utc), []);
        assert_eq!(due(&daily, "s", now, now, &utc), []);
    }

    #[test]
    fn rules_that_run_once_a_day_catch_up_each_missed_day_whatever_their_kind() {
        let (after, now) = (at("2026-12-01 09:00"), at("2026-12-11 23:59"));
        let caught = |rule_json: &str| due(&rule(rule_json), "s", after, now, &utc).len();
        // One slot a day: a whole day apart, or a window narrower than a step.
        assert_eq!(caught(r#"{"kind":"interval","every":1440}"#), 7);
        // Intervals restart each day, so a week-long step is one run a day.
        assert_eq!(caught(r#"{"kind":"interval","every":10080}"#), 7);
        let narrow = r#"{"kind":"interval","every":600,"window":{"from":"09:00","to":"17:00"}}"#;
        assert_eq!(caught(narrow), 7);
        let random = r#"{"kind":"random","window":{"from":"09:00","to":"10:00"},"count":1}"#;
        assert_eq!(caught(random), 7);
        // Two slots or more a day are repeats of the day: the latest only.
        let two = r#"{"kind":"interval","every":480,"window":{"from":"09:00","to":"17:00"}}"#;
        assert_eq!(caught(two), 1);
        assert_eq!(caught(r#"{"kind":"interval","every":720}"#), 1);
        let random = r#"{"kind":"random","window":{"from":"09:00","to":"10:00"},"count":2}"#;
        assert_eq!(caught(random), 1);
    }

    #[test]
    fn occurrences_have_short_stable_ids_and_come_in_order() {
        let interval = rule(r#"{"kind":"interval","every":45}"#);
        let soon = upcoming(&interval, "s", at("2026-12-11 22:00"), 6, &utc);
        assert_eq!(soon.len(), 6);
        assert!(soon.windows(2).all(|pair| pair[0].at < pair[1].at));
        assert_eq!(soon[0].id, format!("at-{}", at("2026-12-11 22:30") / 60));
        assert!(
            soon.iter()
                .all(|o| o.id == format!("at-{}", o.at / 60) && o.id.len() <= 64)
        );
        assert_eq!(
            soon,
            upcoming(&interval, "s", at("2026-12-11 22:00"), 6, &utc)
        );
        assert_eq!(shown(&soon[2..3]), ["2026-12-12 00:00"]);
    }
}
