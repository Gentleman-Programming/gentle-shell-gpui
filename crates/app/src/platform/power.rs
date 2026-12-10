//! The machine's power state, so animated theme backdrops can do less when
//! it matters: on battery, and in Low Power Mode or battery saver; and a
//! cross-platform sleep inhibitor so the computer stays awake while local
//! agents are working (without keeping the display on).

/// How the machine is powered now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Power {
    /// Plugged in, or unknown.
    #[default]
    Plugged,
    /// Running on its battery.
    Battery,
    /// The person asked to save power: Low Power Mode (macOS), battery saver
    /// (Windows) or the power-saver profile (Linux).
    Saving,
}

/// The power state now. Cheap enough to poll every few seconds.
pub fn current() -> Power {
    imp::current()
}

/// Holds an OS system-sleep inhibitor until dropped. Display sleep (DPMS) is
/// intentionally left enabled so monitors and desktop GPUs can still save power.
pub struct SleepInhibitor {
    _hold: imp::SleepHold,
}

impl SleepInhibitor {
    /// Acquire an OS system-sleep inhibitor. Returns `None` if the current
    /// platform or environment does not support one.
    pub fn acquire() -> Option<Self> {
        imp::SleepHold::acquire().map(|_hold| Self { _hold })
    }

    /// Whether the underlying inhibitor handle is still active.
    pub fn is_alive(&mut self) -> bool {
        self._hold.is_alive()
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn child_pid(&self) -> Option<u32> {
        Some(self._hold.0.id())
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn kill_for_test(&mut self) {
        let _ = self._hold.0.kill();
        let _ = self._hold.0.wait();
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::process::{Child, Command, Stdio};

    use super::Power;

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        /// Seconds of battery left, -2 (`kIOPSTimeRemainingUnlimited`) on
        /// external power, -1 while it's still estimating.
        fn IOPSGetTimeRemainingEstimate() -> f64;
    }

    pub fn current() -> Power {
        if objc2_foundation::NSProcessInfo::processInfo().isLowPowerModeEnabled() {
            return Power::Saving;
        }
        // SAFETY: a plain IOKit query with no arguments or ownership.
        let remaining = unsafe { IOPSGetTimeRemainingEstimate() };
        if remaining == -2. {
            Power::Plugged
        } else {
            Power::Battery
        }
    }

    /// `caffeinate -i -w <pid>` prevents idle system sleep (not display sleep)
    /// and exits on its own if this process crashes. Run by its full path:
    /// the app's PATH includes the login shell's, which could shadow it.
    pub struct SleepHold(pub(super) Child);

    impl SleepHold {
        pub fn acquire() -> Option<Self> {
            let pid = std::process::id().to_string();
            let child = Command::new("/usr/bin/caffeinate")
                .args(["-i", "-w", &pid])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .ok()?;
            Some(Self(child))
        }

        pub fn is_alive(&mut self) -> bool {
            matches!(self.0.try_wait(), Ok(None))
        }
    }

    impl Drop for SleepHold {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::sync::mpsc;
    use std::thread::{self, JoinHandle};

    use windows::Win32::System::Power::{
        ES_CONTINUOUS, ES_SYSTEM_REQUIRED, GetSystemPowerStatus, SYSTEM_POWER_STATUS,
        SetThreadExecutionState,
    };

    use super::Power;

    pub fn current() -> Power {
        let mut status = SYSTEM_POWER_STATUS::default();
        // SAFETY: `status` is a valid, writable SYSTEM_POWER_STATUS.
        if unsafe { GetSystemPowerStatus(&mut status) }.is_err() {
            return Power::Plugged;
        }
        match (status.SystemStatusFlag, status.ACLineStatus) {
            (1, _) => Power::Saving,
            (_, 0) => Power::Battery,
            _ => Power::Plugged,
        }
    }

    /// `SetThreadExecutionState` applies per thread, so a tiny dedicated thread
    /// holds `ES_CONTINUOUS | ES_SYSTEM_REQUIRED` (system awake, display free
    /// to sleep) until dropped, then clears it with `ES_CONTINUOUS`.
    pub struct SleepHold {
        release: Option<mpsc::Sender<()>>,
        worker: Option<JoinHandle<()>>,
    }

    impl SleepHold {
        pub fn acquire() -> Option<Self> {
            let (release, wait_release) = mpsc::channel::<()>();
            let (ready_tx, ready_rx) = mpsc::channel::<bool>();
            let worker = thread::Builder::new()
                .name("keep-awake".into())
                .spawn(move || {
                    // SAFETY: thread-local Win32 power-state flags with no pointers.
                    let prev =
                        unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) };
                    let ok = prev.0 != 0;
                    let _ = ready_tx.send(ok);
                    if !ok {
                        return;
                    }
                    let _ = wait_release.recv();
                    // SAFETY: clears this thread's sleep-prevention request.
                    unsafe {
                        SetThreadExecutionState(ES_CONTINUOUS);
                    }
                })
                .ok()?;
            if ready_rx.recv().ok() == Some(true) {
                Some(Self {
                    release: Some(release),
                    worker: Some(worker),
                })
            } else {
                let _ = worker.join();
                None
            }
        }

        pub fn is_alive(&mut self) -> bool {
            self.worker.as_ref().is_some_and(|w| !w.is_finished())
        }
    }

    impl Drop for SleepHold {
        fn drop(&mut self) {
            drop(self.release.take());
            if let Some(worker) = self.worker.take() {
                let _ = worker.join();
            }
        }
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod imp {
    use std::io::{Read, Write};
    use std::process::{Child, ChildStdout, Command, Stdio};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use super::Power;

    /// The firmware's power-saver profile (what GNOME and KDE's power
    /// profiles set) means saving power; a battery that's discharging means
    /// no mains power.
    pub fn current() -> Power {
        let profile = std::fs::read_to_string("/sys/firmware/acpi/platform_profile");
        if profile.is_ok_and(|p| p.trim() == "low-power") {
            return Power::Saving;
        }
        let Ok(supplies) = std::fs::read_dir("/sys/class/power_supply") else {
            return Power::Plugged;
        };
        let read = |dir: &std::path::Path, file: &str| {
            std::fs::read_to_string(dir.join(file)).map(|s| s.trim().to_string())
        };
        let discharging = supplies.flatten().any(|supply| {
            let dir = supply.path();
            read(&dir, "type").is_ok_and(|t| t == "Battery")
                && read(&dir, "status").is_ok_and(|s| s == "Discharging")
        });
        if discharging {
            Power::Battery
        } else {
            Power::Plugged
        }
    }

    /// Holds a `systemd-inhibit --what=sleep --mode=block` lock (or Windows
    /// `SetThreadExecutionState` via `powershell.exe` under WSL). Keeping the
    /// child's stdin pipe open binds its lifetime to this struct and this
    /// process: dropping closes stdin so the child exits cleanly with no
    /// orphans, and even a hard crash closes the pipe automatically.
    pub struct SleepHold(pub(super) Child);

    /// How long logind may take to grant the lock (it can wait on polkit).
    const SYSTEMD_ACK_TIMEOUT: Duration = Duration::from_secs(5);
    /// How long `powershell.exe` may take to start under WSL interop.
    const WSL_ACK_TIMEOUT: Duration = Duration::from_secs(15);

    impl SleepHold {
        pub fn acquire() -> Option<Self> {
            if is_wsl() {
                return Self::acquire_wsl();
            }
            Self::acquire_systemd_inhibit()
        }

        fn acquire_wsl() -> Option<Self> {
            const SCRIPT: &str = "\
$t = Add-Type -Name Power -Namespace GentleShell -PassThru \
-MemberDefinition '[DllImport(\"kernel32.dll\")] public static extern uint SetThreadExecutionState(uint f);'; \
$prev = $t::SetThreadExecutionState([uint32]2147483649); \
if ($prev -eq 0) { exit 1 }; \
[Console]::Out.Write('1'); [Console]::Out.Flush(); \
[void][Console]::In.ReadToEnd()";
            let mut command = Command::new("powershell.exe");
            command.args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT]);
            Self::spawn_confirmed(command, false, WSL_ACK_TIMEOUT)
        }

        fn acquire_systemd_inhibit() -> Option<Self> {
            // `systemd-inhibit` starts `cat` only after logind grants the
            // lock, so the byte echoed back confirms the lock instead of
            // trusting a helper that may have exited with an error (e.g. an
            // unavailable system bus).
            Self::spawn_confirmed(systemd_inhibit(), true, SYSTEMD_ACK_TIMEOUT)
        }

        /// Start the helper and wait, up to `timeout`, for it to write `1`
        /// (after writing `1` to it first when `echo`). A helper that fails
        /// or doesn't answer in time is killed and reaped.
        pub(super) fn spawn_confirmed(
            mut command: Command,
            echo: bool,
            timeout: Duration,
        ) -> Option<Self> {
            let mut child = command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .ok()?;
            let sent = !echo
                || child.stdin.as_mut().is_some_and(|stdin| {
                    stdin.write_all(b"1").and_then(|()| stdin.flush()).is_ok()
                });
            let confirmed = sent && child.stdout.take().is_some_and(|out| acked(out, timeout));
            if confirmed {
                return Some(Self(child));
            }
            drop(child.stdin.take());
            let _ = child.kill();
            let _ = child.wait();
            None
        }

        pub fn is_alive(&mut self) -> bool {
            matches!(self.0.try_wait(), Ok(None))
        }
    }

    impl Drop for SleepHold {
        fn drop(&mut self) {
            // Closing stdin gives `cat` / PowerShell EOF so both the inner
            // command and `systemd-inhibit` exit cleanly without leaving
            // orphan processes.
            drop(self.0.stdin.take());
            let deadline = Instant::now() + Duration::from_millis(500);
            loop {
                match self.0.try_wait() {
                    Ok(Some(_)) | Err(_) => return,
                    Ok(None) if Instant::now() >= deadline => break,
                    Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                }
            }
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    pub(super) fn systemd_inhibit() -> Command {
        let mut command = Command::new("systemd-inhibit");
        command.args([
            "--what=sleep",
            "--who=Gentle Shell",
            "--why=Agents are working",
            "--mode=block",
            "cat",
        ]);
        command
    }

    /// Whether `out` yields `1` within `timeout`. The read runs on its own
    /// thread, which ends once the helper is killed and its pipe closes.
    fn acked(mut out: ChildStdout, timeout: Duration) -> bool {
        let (tx, rx) = mpsc::sync_channel(1);
        let reader = std::thread::Builder::new()
            .name("keep-awake-ack".into())
            .spawn(move || {
                let mut ack = [0u8; 1];
                let _ = tx.send(out.read_exact(&mut ack).is_ok() && ack == *b"1");
            });
        reader.is_ok() && rx.recv_timeout(timeout) == Ok(true)
    }

    fn is_wsl() -> bool {
        std::fs::read_to_string("/proc/sys/kernel/osrelease")
            .is_ok_and(|s| s.to_ascii_lowercase().contains("microsoft"))
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::process::Command;
    use std::time::{Duration, Instant};

    use super::SleepInhibitor;

    #[test]
    #[ignore = "takes a real sleep lock on this machine; run with --ignored"]
    fn sleep_inhibitor_acquires_and_releases_cleanly() {
        let Some(mut hold) = SleepInhibitor::acquire() else {
            // Environments without systemd-inhibit (e.g. minimal containers)
            // degrade gracefully to None.
            return;
        };
        let pid = hold._hold.0.id().to_string();
        let list = || {
            Command::new("systemd-inhibit")
                .args(["--list", "--no-pager"])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        };
        let has_lock = |out: &str| {
            out.lines().any(|line| {
                line.contains("Gentle Shell") && line.split_whitespace().any(|w| w == pid)
            })
        };
        if list().is_some() {
            let deadline = Instant::now() + Duration::from_secs(2);
            let mut seen = false;
            while Instant::now() < deadline {
                if hold._hold.0.try_wait().ok().flatten().is_some() {
                    // logind refused the lock in a restricted/headless environment.
                    return;
                }
                if list().is_some_and(|out| has_lock(&out)) {
                    seen = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            assert!(
                seen,
                "expected systemd-inhibit --list to show Gentle Shell (pid {pid})"
            );
        }
        drop(hold);
        if let Some(out) = list() {
            assert!(
                !has_lock(&out),
                "expected Gentle Shell sleep inhibitor (pid {pid}) to be released after drop, got:\n{out}"
            );
        }
    }

    #[test]
    fn sleep_inhibitor_returns_none_when_system_bus_is_unavailable() {
        let mut command = super::imp::systemd_inhibit();
        command.env(
            "DBUS_SYSTEM_BUS_ADDRESS",
            "unix:path=/nonexistent/gentle-shell-test-bus",
        );
        let hold = super::imp::SleepHold::spawn_confirmed(command, true, Duration::from_secs(5));
        assert!(
            hold.is_none(),
            "expected None when systemd-inhibit cannot reach logind"
        );
    }

    #[test]
    fn a_helper_that_never_answers_is_given_up_on() {
        let mut command = Command::new("sleep");
        command.arg("30");
        let started = Instant::now();
        let hold =
            super::imp::SleepHold::spawn_confirmed(command, true, Duration::from_millis(200));
        assert!(hold.is_none());
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "waited {:?} for a helper that never answers",
            started.elapsed()
        );
    }
}
