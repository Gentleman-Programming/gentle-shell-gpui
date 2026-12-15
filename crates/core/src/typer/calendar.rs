//! The stats screen's dates (`SettingsView.swift`): the activity calendar's
//! grid and the "Today, 22:41" choice. Day numbers in, plain numbers out: the
//! app counts the local days and reads the names from the catalog.

use crate::usage::time::{DAY, civil_from_days};

/// A calendar cell's side and the distance from one cell to the next, in points.
pub const CALENDAR_CELL: f64 = 16.0;
pub const CALENDAR_STEP: f64 = 20.0;

/// The catalog keys of the days of the week in full, Monday first: [`weekday`] indexes it.
pub const WEEKDAY_NAMES: [&str; 7] = [
    "typer.weekday.mon",
    "typer.weekday.tue",
    "typer.weekday.wed",
    "typer.weekday.thu",
    "typer.weekday.fri",
    "typer.weekday.sat",
    "typer.weekday.sun",
];

/// The catalog keys of the months in full, January first.
pub const MONTH_NAMES: [&str; 12] = [
    "typer.month.1",
    "typer.month.2",
    "typer.month.3",
    "typer.month.4",
    "typer.month.5",
    "typer.month.6",
    "typer.month.7",
    "typer.month.8",
    "typer.month.9",
    "typer.month.10",
    "typer.month.11",
    "typer.month.12",
];

/// The year, the month (1 to 12) and the day of the month of a day number.
pub fn civil_date(day: i64) -> (i64, u32, u32) {
    civil_from_days(day)
}

/// 0 for Monday to 6 for Sunday: the calendar's weeks start on Monday, as the reference's do in Spain.
pub fn weekday(day: i64) -> usize {
    // 1970-01-01 was a Thursday.
    (day + 3).rem_euclid(7) as usize
}

/// How many week columns fit in `width` points; the last one has no gap after it. Never fewer than one.
pub fn weeks_that_fit(width: f64) -> usize {
    (((width + CALENDAR_STEP - CALENDAR_CELL) / CALENDAR_STEP).floor() as usize).max(1)
}

/// The first day of a calendar of `weeks` columns whose last one is `today`'s week: always a Monday. The
/// calendar's days run from it to `today`, a column per week, a row per weekday.
pub fn calendar_start(today: i64, weeks: usize) -> i64 {
    today - weekday(today) as i64 - 7 * (weeks.max(1) as i64 - 1)
}

/// Where the month names go over a calendar from `start` to `today`: the column of each first of month, and
/// that month (1 to 12).
pub fn calendar_months(start: i64, today: i64) -> Vec<(usize, u32)> {
    (start..=today)
        .filter_map(|day| {
            let (_, month, date) = civil_from_days(day);
            (date == 1).then_some((((day - start) / 7) as usize, month))
        })
        .collect()
}

/// The day under a point of the calendar, as an index from its first day: `x` and `y` in steps from the first
/// cell's corner (a gap counts as the cell before it), `weeks` columns, `count` days shown.
pub fn calendar_cell(x: f64, y: f64, weeks: usize, count: usize) -> Option<usize> {
    if x < 0.0 || y < 0.0 || x >= weeks as f64 || y >= 7.0 {
        return None;
    }
    let index = x as usize * 7 + y as usize;
    (index < count).then_some(index)
}

/// How strong a day's fill is by its rounds: 1 or 2, 3 to 5, 6 or more. 0.8 at most, like the heat map's keys.
pub fn calendar_tint(rounds: usize) -> f32 {
    match rounds {
        0 => 0.0,
        1..=2 => 0.3,
        3..=5 => 0.55,
        _ => 0.8,
    }
}

/// How the day of a round reads next to today.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    Today,
    Yesterday,
    /// Any other day, the future included: shown as its date.
    Date,
}

pub fn when(day: i64, today: i64) -> When {
    match today - day {
        0 => When::Today,
        1 => When::Yesterday,
        _ => When::Date,
    }
}

/// The local time of day of `secs` (Unix seconds), `offset_secs` from UTC, on a 24-hour clock: `22:41`.
pub fn clock_24(secs: i64, offset_secs: i64) -> String {
    let time = (secs + offset_secs).rem_euclid(DAY);
    format!("{:02}:{:02}", time / 3600, time % 3600 / 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::time::days_from_civil;

    #[test]
    fn weekdays_count_from_monday() {
        assert_eq!(weekday(0), 3, "1970-01-01 was a Thursday");
        assert_eq!(weekday(days_from_civil(2026, 12, 7)), 0, "a Monday");
        assert_eq!(weekday(days_from_civil(2026, 12, 11)), 4, "a Friday");
        assert_eq!(weekday(days_from_civil(2026, 12, 13)), 6, "a Sunday");
        assert_eq!(weekday(days_from_civil(1969, 12, 28)), 6, "before 1970 too");
    }

    #[test]
    fn civil_dates_cross_years_and_leap_days() {
        let new_year = days_from_civil(2027, 1, 1);
        assert_eq!(civil_date(new_year - 1), (2026, 12, 31));
        assert_eq!(civil_date(new_year), (2027, 1, 1));
        let leap = days_from_civil(2028, 2, 29);
        assert_eq!(civil_date(leap), (2028, 2, 29));
        assert_eq!(civil_date(leap + 1), (2028, 3, 1));
        // 2027 has no leap day.
        assert_eq!(civil_date(days_from_civil(2027, 2, 28) + 1), (2027, 3, 1));
    }

    #[test]
    fn the_calendar_starts_on_a_monday_and_ends_in_todays_week() {
        // The reference's window: 640 pt minus its margins and the weekday initials.
        assert_eq!(weeks_that_fit(640.0 - 2.0 * 28.0 - 24.0), 28);
        assert_eq!(weeks_that_fit(16.0), 1);
        assert_eq!(weeks_that_fit(35.9), 1);
        assert_eq!(weeks_that_fit(36.0), 2);
        assert_eq!(weeks_that_fit(0.0), 1, "never none");

        let friday = days_from_civil(2026, 12, 11);
        let monday = days_from_civil(2026, 12, 7);
        assert_eq!(calendar_start(friday, 1), monday);
        assert_eq!(
            calendar_start(monday, 1),
            monday,
            "a Monday is its own week's start"
        );
        assert_eq!(
            calendar_start(monday + 6, 1),
            monday,
            "Sunday closes the week"
        );
        assert_eq!(calendar_start(monday + 7, 1), monday + 7);
        // Across the year change, still a Monday.
        let january = days_from_civil(2027, 1, 6);
        let start = calendar_start(january, 4);
        assert_eq!(civil_date(start), (2026, 12, 14));
        assert_eq!(weekday(start), 0);
    }

    #[test]
    fn month_names_sit_over_the_week_of_each_first() {
        let today = days_from_civil(2028, 3, 8);
        let start = calendar_start(today, 12);
        assert_eq!(civil_date(start), (2027, 12, 20));
        // 1 Jan 2028 is a Saturday of the second column; 1 Mar follows the leap day.
        assert_eq!(calendar_months(start, today), [(1, 1), (6, 2), (10, 3)]);
        assert_eq!(calendar_months(today, today), []);
    }

    #[test]
    fn a_point_finds_its_day_and_nothing_outside_the_days_shown() {
        // 2 weeks, cut at today: 10 days.
        assert_eq!(calendar_cell(0.0, 0.0, 2, 10), Some(0));
        assert_eq!(
            calendar_cell(0.99, 6.99, 2, 10),
            Some(6),
            "the gap belongs to its cell"
        );
        assert_eq!(calendar_cell(1.0, 2.5, 2, 10), Some(9));
        assert_eq!(calendar_cell(1.0, 3.0, 2, 10), None, "after today");
        assert_eq!(calendar_cell(2.0, 0.0, 2, 10), None);
        assert_eq!(calendar_cell(0.0, 7.0, 2, 10), None);
        assert_eq!(calendar_cell(-0.1, 0.0, 2, 10), None);
        assert_eq!(calendar_cell(0.0, -0.1, 2, 10), None);
    }

    #[test]
    fn tints_step_at_one_three_and_six_rounds() {
        let tints: Vec<f32> = [0, 1, 2, 3, 5, 6, 40].map(calendar_tint).to_vec();
        assert_eq!(tints, [0.0, 0.3, 0.3, 0.55, 0.55, 0.8, 0.8]);
    }

    #[test]
    fn a_round_reads_as_today_yesterday_or_its_date() {
        let today = days_from_civil(2027, 1, 1);
        assert_eq!(when(today, today), When::Today);
        assert_eq!(when(today - 1, today), When::Yesterday, "across the year");
        assert_eq!(when(today - 2, today), When::Date);
        assert_eq!(when(today + 1, today), When::Date, "a clock set back");
    }

    #[test]
    fn the_clock_is_local_and_24_hours() {
        let midnight = days_from_civil(2026, 10, 3) * DAY;
        assert_eq!(clock_24(midnight, 0), "00:00");
        assert_eq!(clock_24(midnight + 22 * 3600 + 41 * 60 + 59, 0), "22:41");
        assert_eq!(
            clock_24(midnight + 23 * 3600, 2 * 3600),
            "01:00",
            "east of UTC"
        );
        assert_eq!(clock_24(midnight + 1800, -3600), "23:30", "west of UTC");
        assert_eq!(clock_24(-60, 0), "23:59", "before 1970");
    }
}
