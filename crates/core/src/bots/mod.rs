//! Private bots' pure rules the app shows: the key a new schedule takes
//! from the name the owner gives it, and a moment on the bot machine's clock.

use crate::usage::time::{DAY, civil_from_days};

/// The longest key a bot's server takes for a schedule.
const KEY_LIMIT: usize = 64;

/// The key for a new schedule named `name` that none of `taken` has: the
/// name's letters and digits in lowercase ASCII (accents dropped), every
/// other run as one `-`, at most 64; `schedule-N`, the first N free, when
/// the name gives none; `-2`, `-3`… after it when that key is taken.
pub fn schedule_key(name: &str, taken: &[&str]) -> String {
    let mut slug = String::new();
    for c in name.chars().flat_map(char::to_lowercase).map(unaccented) {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let free = |key: &String| !taken.contains(&key.as_str());
    let cut = |text: &str, limit: usize| {
        text[..text.len().min(limit)]
            .trim_end_matches('-')
            .to_string()
    };
    let base = cut(&slug, KEY_LIMIT);
    if base.is_empty() {
        return (1..)
            .map(|n| format!("schedule-{n}"))
            .find(free)
            .unwrap_or_default();
    }
    if free(&base) {
        return base;
    }
    (2..)
        .map(|n| {
            let suffix = format!("-{n}");
            format!("{}{suffix}", cut(&base, KEY_LIMIT - suffix.len()))
        })
        .find(free)
        .unwrap_or_default()
}

/// A lowercase letter without its accent, where it has a plain one.
fn unaccented(c: char) -> char {
    match c {
        'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' => 'a',
        'é' | 'è' | 'ê' | 'ë' => 'e',
        'í' | 'ì' | 'î' | 'ï' => 'i',
        'ó' | 'ò' | 'ô' | 'ö' | 'õ' => 'o',
        'ú' | 'ù' | 'û' | 'ü' => 'u',
        'ñ' => 'n',
        'ç' => 'c',
        c => c,
    }
}

/// A moment on a machine's clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachineTime {
    /// `YYYY-MM-DD`.
    pub date: String,
    /// 0 is Sunday.
    pub weekday: u8,
    /// `HH:MM`.
    pub time: String,
}

/// Unix seconds `at` on a clock `offset_minutes` east of UTC.
pub fn machine_time(at: i64, offset_minutes: i32) -> MachineTime {
    let local = at + i64::from(offset_minutes) * 60;
    let days = local.div_euclid(DAY);
    let minute = local.rem_euclid(DAY) / 60;
    MachineTime {
        date: date_text(days),
        // 1970-01-01 was a Thursday.
        weekday: (days + 4).rem_euclid(7) as u8,
        time: format!("{:02}:{:02}", minute / 60, minute % 60),
    }
}

/// Days since 1970-01-01 as `YYYY-MM-DD`.
pub fn date_text(days: i64) -> String {
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_schedule_key_comes_from_its_name_or_is_numbered() {
        assert_eq!(schedule_key("Morning review", &[]), "morning-review");
        assert_eq!(
            schedule_key("  Revisión de la tarde!  ", &[]),
            "revision-de-la-tarde"
        );
        assert_eq!(schedule_key("ÑANDÚ 2", &[]), "nandu-2");
        assert_eq!(schedule_key("", &[]), "schedule-1");
        assert_eq!(
            schedule_key("¿?", &["schedule-1", "schedule-3"]),
            "schedule-2"
        );
        assert_eq!(schedule_key("Notes", &["notes"]), "notes-2");
        assert_eq!(schedule_key("Notes", &["notes", "notes-2"]), "notes-3");
        let long = "a".repeat(80);
        assert_eq!(schedule_key(&long, &[]), "a".repeat(64));
        let taken = "a".repeat(64);
        assert_eq!(
            schedule_key(&long, &[taken.as_str()]),
            format!("{}-2", "a".repeat(62))
        );
        // A cut that ends on a separator drops it.
        let name = format!("{} b", "a".repeat(63));
        assert_eq!(schedule_key(&name, &[]), "a".repeat(63));
    }

    #[test]
    fn a_moment_reads_on_the_machine_clock() {
        // 2026-12-14 14:30 UTC is a Monday.
        let at = 1_797_258_600;
        let utc = machine_time(at, 0);
        assert_eq!(
            utc,
            MachineTime {
                date: "2026-12-14".into(),
                weekday: 1,
                time: "14:30".into()
            }
        );
        // Five hours west it is still Monday morning; fifteen east, Tuesday.
        assert_eq!(machine_time(at, -300).time, "09:30");
        let east = machine_time(at, 900);
        assert_eq!(
            (east.date.as_str(), east.weekday, east.time.as_str()),
            ("2026-12-15", 2, "05:30")
        );
        // Before 1970 too.
        let before = machine_time(-60, 0);
        assert_eq!(
            (before.date.as_str(), before.weekday, before.time.as_str()),
            ("1969-12-31", 3, "23:59")
        );
        assert_eq!(date_text(0), "1970-01-01");
        assert_eq!(date_text(20_436), "2025-12-14");
    }
}
