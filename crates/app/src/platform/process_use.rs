//! What a process uses as macOS counts it, which the process table
//! (`sysinfo`) doesn't tell.

use std::time::Duration;

/// The memory Activity Monitor shows for process `pid`, in bytes (its
/// physical footprint: what it holds in RAM or compressed, without what it
/// shares with others), and all the CPU time it has used since it started, on
/// every core (`proc_pid_rusage`). `None` when it can't be read (it is gone
/// or another user's) and on every other system.
pub fn process_use(pid: u32) -> Option<(u64, Duration)> {
    #[cfg(target_os = "macos")]
    {
        // <mach/mach_time.h>: how many nanoseconds a tick of the machine's
        // clock is, which the CPU times below count in.
        #[repr(C)]
        struct Timebase {
            numer: u32,
            denom: u32,
        }
        unsafe extern "C" {
            fn mach_timebase_info(info: *mut Timebase) -> std::ffi::c_int;
        }
        static TICK: std::sync::OnceLock<(u32, u32)> = std::sync::OnceLock::new();
        let (numer, denom) = *TICK.get_or_init(|| {
            let mut tick = Timebase { numer: 1, denom: 1 };
            // SAFETY: it only fills in `tick`.
            unsafe { mach_timebase_info(&mut tick) };
            (tick.numer, tick.denom.max(1))
        });
        let pid = std::ffi::c_int::try_from(pid).ok()?;
        let mut info = std::mem::MaybeUninit::<libc::rusage_info_v2>::zeroed();
        // SAFETY: that flavor writes one `rusage_info_v2`, which `info` is.
        let info = unsafe {
            if libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V2, info.as_mut_ptr().cast()) != 0 {
                return None;
            }
            info.assume_init()
        };
        let ticks = u128::from(info.ri_user_time) + u128::from(info.ri_system_time);
        let nanos = ticks * u128::from(numer) / u128::from(denom);
        let cpu = Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX));
        Some((info.ri_phys_footprint, cpu))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = pid;
        None
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use std::process::Command;
    use std::time::{Duration, Instant};

    use super::process_use;

    /// This process' own memory, and its CPU time in real nanoseconds
    /// whatever the clock of the machine ticks in; none for one that is gone.
    #[test]
    fn a_process_says_the_memory_and_cpu_it_uses() {
        let own = std::process::id();
        let (memory, cpu) = process_use(own).expect("this process");
        let held = std::hint::black_box(vec![1u8; 64 << 20]);
        let until = Instant::now() + Duration::from_millis(200);
        while Instant::now() < until {
            std::hint::black_box(
                held.iter()
                    .step_by(4096)
                    .map(|n| u64::from(*n))
                    .sum::<u64>(),
            );
        }
        let (more, later) = process_use(own).expect("this process");
        // Other tests of this process may give some back meanwhile.
        assert!(more >= memory + (32 << 20), "{memory} {more}");
        // At least some of those 200 ms on a busy machine; other tests of
        // this process may run on every other core.
        let used = later - cpu;
        let cores = std::thread::available_parallelism().unwrap().get() as u32;
        assert!(used > Duration::from_millis(20), "{used:?}");
        assert!(used < Duration::from_secs(2) * cores, "{used:?}");

        let mut gone = Command::new("/usr/bin/true").spawn().unwrap();
        let pid = gone.id();
        gone.wait().unwrap();
        assert_eq!(process_use(pid), None);
    }
}
