//! How much an extension's code may cost, measured in its thread's CPU time
//! (ADR 0005: wall time punishes healthy code on a busy machine). Instants
//! are injected as time since any fixed origin; nothing here reads a clock.

use std::collections::VecDeque;
use std::time::Duration;

/// Running `main.js` once.
pub const LOAD: Duration = Duration::from_millis(500);
/// One timer callback or event handler.
pub const HANDLER: Duration = Duration::from_millis(50);
/// One canvas frame.
pub const DRAW: Duration = Duration::from_millis(16);
/// The QuickJS heap of one extension.
pub const HEAP_BYTES: usize = 32 * 1024 * 1024;
/// Handler or draw overruns within [`WINDOW`] that disable the extension.
pub const OVERRUNS: usize = 3;
pub const WINDOW: Duration = Duration::from_secs(60);
/// The span over which [`CpuShare`] measures.
pub const SHARE_WINDOW: Duration = Duration::from_secs(5);
/// The share of one core above which an extension is throttled.
pub const SHARE_MAX: f64 = 0.5;
/// The longest a drawing canvas waits between frames.
pub const FRAME_SLOWEST: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Budget {
    Load,
    Handler,
    Draw,
}

impl Budget {
    pub fn limit(self) -> Duration {
        match self {
            Budget::Load => LOAD,
            Budget::Handler => HANDLER,
            Budget::Draw => DRAW,
        }
    }
}

/// Why an extension was disabled, for Configuration to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DisableReason {
    /// A call went over its budget: `main.js` once, or a handler or draw
    /// for the [`OVERRUNS`]th time within [`WINDOW`] (the numbers are that
    /// last call's).
    Overrun {
        budget: Budget,
        limit: Duration,
        measured: Duration,
    },
    /// A failure that disables at once, without strikes.
    Fatal(Fatal),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fatal {
    /// `main.js` threw or didn't compile; the message.
    LoadError(String),
    /// The heap reached [`HEAP_BYTES`].
    OutOfMemory,
    /// The extension's thread panicked; the message.
    Panic(String),
}

/// One extension's strike record. A call counts as an overrun only past its
/// budget plus `tolerance`, the CPU clock's resolution on this platform, so
/// a call that finished within the budget is never charged for the clock's
/// coarseness.
#[derive(Clone, Debug)]
pub struct Supervisor {
    tolerance: Duration,
    strikes: VecDeque<Duration>,
}

impl Supervisor {
    pub fn new(tolerance: Duration) -> Self {
        Self {
            tolerance,
            strikes: VecDeque::new(),
        }
    }

    /// The CPU time after which a call on `budget` is interrupted.
    pub fn deadline(&self, budget: Budget) -> Duration {
        budget.limit() + self.tolerance
    }

    /// A call on `budget` that took `measured` of CPU time and ended at
    /// `at`. Returns the reason when it disables the extension: a load past
    /// its deadline at once (the extension never started), a handler or
    /// draw when it is the [`OVERRUNS`]th within [`WINDOW`] (inclusive:
    /// the first strike exactly 60 s earlier still counts). Disabling
    /// clears the record, so enabling again starts clean.
    pub fn record(
        &mut self,
        at: Duration,
        budget: Budget,
        measured: Duration,
    ) -> Option<DisableReason> {
        if measured <= self.deadline(budget) {
            return None;
        }
        if budget != Budget::Load {
            self.strikes.push_back(at);
            while self
                .strikes
                .front()
                .is_some_and(|first| at.saturating_sub(*first) > WINDOW)
            {
                self.strikes.pop_front();
            }
            if self.strikes.len() < OVERRUNS {
                return None;
            }
        }
        self.strikes.clear();
        Some(DisableReason::Overrun {
            budget,
            limit: budget.limit(),
            measured,
        })
    }
}

/// An extension's CPU over the last [`SHARE_WINDOW`], kept in 100 ms steps
/// (at most 50 numbers however many calls it makes). Above [`SHARE_MAX`] of
/// one core the host holds its next events and frames until the share falls
/// back, so many cheap calls can't do what one long call is stopped from.
#[derive(Clone, Debug, Default)]
pub struct CpuShare {
    /// (100 ms step, CPU spent in calls that ended in it), oldest first.
    steps: VecDeque<(u128, Duration)>,
}

const STEP_MS: u128 = 100;
const STEPS: u128 = SHARE_WINDOW.as_millis() / STEP_MS;

impl CpuShare {
    /// A call that took `cpu` and ended at `at`.
    pub fn record(&mut self, at: Duration, cpu: Duration) {
        let step = at.as_millis() / STEP_MS;
        match self.steps.back_mut() {
            Some((last, total)) if *last == step => *total += cpu,
            _ => self.steps.push_back((step, cpu)),
        }
        while self.steps.front().is_some_and(|(s, _)| s + STEPS <= step) {
            self.steps.pop_front();
        }
    }

    /// Whether the calls of the last 5 s (the 50 steps up to `now`'s) took
    /// more than half of one core.
    pub fn throttled(&self, now: Duration) -> bool {
        let step = now.as_millis() / STEP_MS;
        let spent: Duration = self
            .steps
            .iter()
            .filter(|(s, _)| s + STEPS > step)
            .map(|(_, cpu)| *cpu)
            .sum();
        spent > SHARE_WINDOW.mul_f64(SHARE_MAX)
    }
}

/// How long after a frame whose drawing took `cost` the next one may be
/// drawn: 4× its cost (a quarter of a core at most), never faster than the
/// draw budget's 16 ms nor slower than one a second. The theme scenes' pace
/// (`crates/app/src/shared/backdrop/scene.rs`, `pace`) with a 16 ms period
/// and a 0.25 share.
pub fn frame_interval(cost: Duration) -> Duration {
    cost.saturating_mul(4).clamp(DRAW, FRAME_SLOWEST)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);
    const OVER: Duration = Duration::from_millis(80);

    fn secs(s: f64) -> Duration {
        Duration::from_secs_f64(s)
    }

    #[test]
    fn the_third_overrun_within_60_s_disables_with_its_numbers() {
        let mut s = Supervisor::new(Duration::ZERO);
        assert_eq!(s.record(secs(0.), Budget::Handler, OVER), None);
        assert_eq!(s.record(secs(30.), Budget::Draw, 20 * MS), None);
        assert_eq!(
            s.record(secs(59.9), Budget::Handler, OVER),
            Some(DisableReason::Overrun {
                budget: Budget::Handler,
                limit: HANDLER,
                measured: OVER
            })
        );
        // Exactly 60 s apart still counts.
        let mut s = Supervisor::new(Duration::ZERO);
        s.record(secs(0.), Budget::Handler, OVER);
        s.record(secs(30.), Budget::Handler, OVER);
        assert!(s.record(secs(60.), Budget::Handler, OVER).is_some());
    }

    #[test]
    fn overruns_spread_past_the_window_never_disable() {
        let mut s = Supervisor::new(Duration::ZERO);
        s.record(secs(0.), Budget::Handler, OVER);
        s.record(secs(30.), Budget::Handler, OVER);
        assert_eq!(s.record(secs(60.1), Budget::Handler, OVER), None);
        // The window slides: 30 s, 60.1 s and 61 s are three within 60 s.
        assert!(s.record(secs(61.), Budget::Handler, OVER).is_some());
    }

    #[test]
    fn disabling_clears_the_record() {
        let mut s = Supervisor::new(Duration::ZERO);
        for t in [0., 1., 2.] {
            s.record(secs(t), Budget::Draw, OVER);
        }
        assert_eq!(s.record(secs(3.), Budget::Draw, OVER), None);
        assert_eq!(s.record(secs(4.), Budget::Draw, OVER), None);
    }

    #[test]
    fn only_time_past_the_budget_plus_tolerance_counts() {
        let tolerance = 10 * MS;
        let mut s = Supervisor::new(tolerance);
        assert_eq!(s.deadline(Budget::Handler), HANDLER + tolerance);
        for t in [0., 1., 2., 3.] {
            assert_eq!(
                s.record(secs(t), Budget::Handler, HANDLER + tolerance),
                None
            );
        }
        let just_over = HANDLER + tolerance + Duration::from_micros(1);
        s.record(secs(4.), Budget::Handler, just_over);
        s.record(secs(5.), Budget::Handler, just_over);
        assert!(s.record(secs(6.), Budget::Handler, just_over).is_some());
    }

    #[test]
    fn a_load_over_budget_disables_at_once() {
        let mut s = Supervisor::new(Duration::ZERO);
        assert_eq!(s.record(secs(0.), Budget::Load, LOAD), None);
        assert_eq!(
            s.record(secs(0.), Budget::Load, LOAD + MS),
            Some(DisableReason::Overrun {
                budget: Budget::Load,
                limit: LOAD,
                measured: LOAD + MS
            })
        );
    }

    #[test]
    fn more_than_half_a_core_over_5_s_throttles() {
        let mut share = CpuShare::default();
        // 2.5 s of CPU within the last 5 s is exactly half: not throttled.
        for i in 0..50 {
            share.record(MS * (i * 100), 50 * MS);
        }
        assert!(!share.throttled(secs(4.95)));
        share.record(secs(4.95), MS);
        assert!(share.throttled(secs(4.95)));
        // 5 s after the first step it drops out of the window.
        assert!(!share.throttled(secs(5.0)));
        // Calls long gone don't count.
        let mut old = CpuShare::default();
        old.record(secs(0.), secs(3.));
        assert!(old.throttled(secs(4.99)));
        old.record(secs(5.), MS);
        assert!(!old.throttled(secs(5.)));
    }

    #[test]
    fn frames_are_paced_by_their_cost() {
        assert_eq!(frame_interval(Duration::ZERO), DRAW);
        assert_eq!(frame_interval(2 * MS), DRAW);
        assert_eq!(frame_interval(10 * MS), 40 * MS);
        assert_eq!(frame_interval(250 * MS), FRAME_SLOWEST);
        assert_eq!(frame_interval(secs(5.)), FRAME_SLOWEST);
    }
}
