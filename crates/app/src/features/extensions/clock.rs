//! The CPU time of the calling thread: what an extension's budgets are
//! measured in (ADR 0005, Decision 3). Wall time also counts the time the
//! thread waited for a core, so on a busy machine it punishes healthy code
//! (spike L5: 19 of 20 saturated runs disabled a healthy extension; thread
//! CPU time, 0 of 20).

use std::time::Duration;

/// CPU time the calling thread has used since it started.
#[cfg(unix)]
pub fn thread_cpu_now() -> Duration {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `now` is a valid, writable timespec for the call's duration.
    // It fails only for an unknown clock id, and this one exists on macOS
    // and Linux; the zero it then leaves reads as no time used.
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut now) };
    Duration::new(
        u64::try_from(now.tv_sec).unwrap_or(0),
        u32::try_from(now.tv_nsec).unwrap_or(0),
    )
}

/// CPU time the calling thread has used since it started: kernel plus user
/// time, in the 100 ns units `GetThreadTimes` reports.
#[cfg(windows)]
pub fn thread_cpu_now() -> Duration {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{GetCurrentThread, GetThreadTimes};

    let (mut created, mut exited, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // SAFETY: the pseudo-handle of the current thread is always valid, and
    // the four FILETIMEs are writable for the call's duration. On failure
    // they stay zero, which reads as no time used.
    let _ = unsafe {
        GetThreadTimes(
            GetCurrentThread(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    };
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    Duration::from_nanos((ticks(kernel) + ticks(user)).saturating_mul(100))
}

/// How coarse [`thread_cpu_now`] is: the tolerance an overrun must exceed
/// (`Supervisor::new`), so a call that finished within its budget is never
/// charged for the clock's steps. `clock_gettime` counts nanoseconds on
/// macOS and Linux. Windows only adds a thread's time at the scheduler's
/// tick (about 15.6 ms by default), so a reading can lag the truth by up to
/// one tick: 16 ms.
pub fn resolution() -> Duration {
    if cfg!(windows) {
        Duration::from_millis(16)
    } else {
        Duration::ZERO
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    const MS: Duration = Duration::from_millis(1);

    /// Spins until the thread clock has counted 30 ms (on a busy machine
    /// that takes longer than 30 ms of wall time; 5 s is the escape hatch),
    /// then sleeps 40 ms: only the spin may count.
    #[test]
    fn spinning_advances_the_thread_clock_and_sleeping_does_not() {
        let target = 30 * MS;
        let before = thread_cpu_now();
        let started = Instant::now();
        let mut spins = 0u64;
        while thread_cpu_now() - before < target && started.elapsed() < 5000 * MS {
            spins = std::hint::black_box(spins + 1);
        }
        let spun = thread_cpu_now() - before;

        let before = thread_cpu_now();
        std::thread::sleep(40 * MS);
        let slept = thread_cpu_now() - before;

        // The wall-clock escape hatch may end the spin first on a starved
        // machine; then only the direction below is certain.
        if started.elapsed() < 5000 * MS {
            assert!(
                spun >= target,
                "spinning {:?} counted {spun:?}",
                started.elapsed()
            );
        }
        assert!(slept < spun, "spun {spun:?}, slept {slept:?}");
        // Windows counts in scheduler ticks: only the direction is certain.
        #[cfg(unix)]
        assert!(slept < 10 * MS, "sleeping 40 ms counted {slept:?}");
    }
}
