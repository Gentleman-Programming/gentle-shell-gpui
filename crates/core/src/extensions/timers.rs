//! An extension's `after`/`every` timers as a schedule: the runtime asks
//! which are due at an instant and calls their callbacks. Bounded so a loop
//! of `every(0, …)` can neither flood the thread nor grow without end.

use std::time::Duration;

/// Live timers one extension may hold; `after`/`every` past it fails.
pub const TIMERS_MAX: usize = 64;
/// The shortest delay: shorter ones (and negative or NaN) are raised to it.
/// It bounds the period asked for, not the time between two callbacks (see
/// [`Timers::take_due`]).
pub const TIMER_MIN: Duration = Duration::from_millis(10);
/// The longest delay, as in browsers (2³¹−1 ms, about 24.8 days): longer
/// ones (and infinity) are lowered to it, so the due instant can't overflow.
pub const TIMER_MAX: Duration = Duration::from_millis(i32::MAX as u64);

#[derive(Clone, Debug, Default)]
pub struct Timers {
    /// The last id handed out; ids start at 1 and are never reused.
    last_id: u64,
    live: Vec<Timer>,
}

#[derive(Clone, Debug)]
struct Timer {
    id: u64,
    due: Duration,
    every: Option<Duration>,
}

impl Timers {
    /// Schedule a timer `delay_ms` after `now` (and every `delay_ms` after
    /// that when `repeat`), clamped to [`TIMER_MIN`]–[`TIMER_MAX`]. Fails
    /// when [`TIMERS_MAX`] are live.
    pub fn add(&mut self, now: Duration, delay_ms: f64, repeat: bool) -> Result<u64, String> {
        if self.live.len() >= TIMERS_MAX {
            return Err(format!("at most {TIMERS_MAX} timers at once"));
        }
        let ms = if delay_ms.is_nan() { 0. } else { delay_ms };
        let delay = Duration::from_secs_f64(
            (ms / 1000.).clamp(TIMER_MIN.as_secs_f64(), TIMER_MAX.as_secs_f64()),
        );
        self.last_id += 1;
        self.live.push(Timer {
            id: self.last_id,
            due: now + delay,
            every: repeat.then_some(delay),
        });
        Ok(self.last_id)
    }

    /// Stop timer `id`; whether it was live.
    pub fn cancel(&mut self, id: u64) -> bool {
        let before = self.live.len();
        self.live.retain(|t| t.id != id);
        self.live.len() != before
    }

    /// When the next timer is due, if any is live.
    pub fn next_due(&self) -> Option<Duration> {
        self.live.iter().map(|t| t.due).min()
    }

    /// The timers due at `now`, earliest first. One-shot timers end;
    /// repeating ones move to their next tick after `now`, without replaying
    /// ticks missed while the extension was busy or throttled. A tick taken
    /// late doesn't move the ones after it, so the next may come sooner than
    /// a period later.
    pub fn take_due(&mut self, now: Duration) -> Vec<u64> {
        let mut due: Vec<(Duration, u64)> = self
            .live
            .iter()
            .filter(|t| t.due <= now)
            .map(|t| (t.due, t.id))
            .collect();
        due.sort();
        self.live.retain_mut(|t| {
            if t.due > now {
                return true;
            }
            let Some(every) = t.every else { return false };
            t.due += every;
            if t.due <= now {
                t.due = now + every;
            }
            true
        });
        due.into_iter().map(|(_, id)| id).collect()
    }

    pub fn len(&self) -> usize {
        self.live.len()
    }

    pub fn is_empty(&self) -> bool {
        self.live.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn delays_are_kept_within_10_ms_and_the_browser_maximum() {
        let mut t = Timers::default();
        for delay in [0., 3., -5., f64::NAN] {
            t.add(Duration::ZERO, delay, false).unwrap();
        }
        assert_eq!(t.next_due(), Some(10 * MS));
        assert_eq!(t.take_due(9 * MS), Vec::<u64>::new());
        assert_eq!(t.take_due(10 * MS), vec![1, 2, 3, 4]);
        t.add(Duration::ZERO, f64::INFINITY, false).unwrap();
        assert_eq!(t.next_due(), Some(TIMER_MAX));
        t.add(Duration::ZERO, 10., false).unwrap();
        assert_eq!(t.next_due(), Some(10 * MS));
    }

    #[test]
    fn at_most_64_timers_live_and_cancelling_frees_a_slot() {
        let mut t = Timers::default();
        let ids: Vec<u64> = (0..64)
            .map(|_| t.add(Duration::ZERO, 100., true).unwrap())
            .collect();
        assert_eq!(
            t.add(Duration::ZERO, 100., false),
            Err("at most 64 timers at once".to_string())
        );
        assert!(t.cancel(ids[0]));
        assert!(!t.cancel(ids[0]));
        assert_eq!(t.add(Duration::ZERO, 100., false), Ok(65));
        assert_eq!(t.len(), 64);
    }

    #[test]
    fn due_timers_come_earliest_first_and_repeat_without_replaying_missed_ticks() {
        let mut t = Timers::default();
        let every = t.add(Duration::ZERO, 100., true).unwrap();
        let once = t.add(Duration::ZERO, 50., false).unwrap();
        assert_eq!(t.take_due(100 * MS), vec![once, every]);
        assert_eq!(t.next_due(), Some(200 * MS));
        // Busy for a second: one call, then the next tick a period later.
        assert_eq!(t.take_due(1_150 * MS), vec![every]);
        assert_eq!(t.next_due(), Some(1_250 * MS));
        assert!(t.cancel(every));
        assert!(t.is_empty());
    }

    /// The minimum is on the period: a late tick doesn't push back the next.
    #[test]
    fn a_late_tick_keeps_the_cadence_so_the_next_may_come_sooner_than_10_ms() {
        let mut t = Timers::default();
        let every = t.add(Duration::ZERO, 10., true).unwrap();
        assert_eq!(t.take_due(19 * MS), vec![every]);
        assert_eq!(t.take_due(20 * MS), vec![every]);
        assert_eq!(t.next_due(), Some(30 * MS));
    }
}
