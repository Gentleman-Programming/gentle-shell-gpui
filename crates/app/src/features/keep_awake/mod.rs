//! Keep the computer awake while local agents are working.
//!
//! The user toggle lives in Configuration → General → Workspaces and in the
//! app's `settings.json` (`keepAwakeWhileAgentsWork`). Pure transition rules
//! live in `gentle_core::keep_awake`; OS sleep inhibition lives in
//! `platform::power::SleepInhibitor`.

use std::time::Duration;

use gentle_core::keep_awake::{self, HoldDecision};
use gpui_kit::*;

use crate::platform::power::SleepInhibitor;
use crate::shared::themes;

/// How often to verify the active helper process is still alive during
/// uninterrupted work. Not running when idle.
const LIVENESS_POLL: Duration = Duration::from_secs(5);
/// Cap for backoff when re-acquisition fails repeatedly (e.g. an unavailable
/// system bus that may recover while a long job is still running).
const MAX_RETRY_BACKOFF: Duration = Duration::from_secs(30);

pub struct KeepAwake {
    enabled: bool,
    workspace_working: bool,
    local_server_working: bool,
    inhibitor: Option<SleepInhibitor>,
    acquiring: Option<Task<()>>,
    liveness_watch: Option<Task<()>>,
    retry_failures: u32,
    release_timer: Option<Task<()>>,
    store_path: Option<std::path::PathBuf>,
}

impl Global for KeepAwake {}

impl KeepAwake {
    fn is_working(&self) -> bool {
        self.workspace_working || self.local_server_working
    }

    fn needs_reconcile_while_working(&mut self) -> bool {
        self.enabled
            && self.is_working()
            && self.acquiring.is_none()
            && !self
                .inhibitor
                .as_mut()
                .is_some_and(SleepInhibitor::is_alive)
    }

    fn watch_interval(&self) -> Duration {
        if self.retry_failures == 0 {
            return LIVENESS_POLL;
        }
        let shift = (self.retry_failures - 1).min(3);
        let secs = LIVENESS_POLL.as_secs().saturating_mul(1u64 << shift);
        Duration::from_secs(secs).min(MAX_RETRY_BACKOFF)
    }
}

/// Load the saved setting and initialize the global state.
pub fn init(cx: &mut App) {
    init_with_path(themes::store_path(), cx);
}

fn init_with_path(store_path: Option<std::path::PathBuf>, cx: &mut App) {
    let enabled = store_path
        .as_ref()
        .and_then(|path| themes::read_key(path, keep_awake::SETTINGS_KEY))
        .as_ref()
        .map_or(keep_awake::DEFAULT_ENABLED, |v| {
            keep_awake::from_json(Some(v))
        });
    cx.set_global(KeepAwake {
        enabled,
        workspace_working: false,
        local_server_working: false,
        inhibitor: None,
        acquiring: None,
        liveness_watch: None,
        retry_failures: 0,
        release_timer: None,
        store_path,
    });
}

/// Whether keeping the computer awake while local agents work is turned on.
pub fn enabled(cx: &App) -> bool {
    cx.try_global::<KeepAwake>()
        .map_or(keep_awake::DEFAULT_ENABLED, |state| state.enabled)
}

/// Update the user preference, save it to `settings.json`, and reconcile the
/// OS sleep inhibitor immediately.
pub fn set_enabled(on: bool, cx: &mut App) {
    if cx.try_global::<KeepAwake>().is_none() {
        init(cx);
    }
    let path = cx.update_global::<KeepAwake, _>(|state, _| {
        state.enabled = on;
        state.retry_failures = 0;
        state.store_path.clone()
    });
    reconcile(cx);
    if let Some(path) = path {
        cx.background_executor()
            .spawn(async move {
                if let Err(err) =
                    themes::write_key(&path, keep_awake::SETTINGS_KEY, keep_awake::to_json(on))
                {
                    eprintln!("gentle-shell-gpui: could not save keep-awake setting: {err}");
                }
            })
            .detach();
    }
}

/// Update whether at least one local agent pane in the workspace is currently
/// working.
pub fn set_working(working: bool, cx: &mut App) {
    if cx.try_global::<KeepAwake>().is_none() {
        return;
    }
    let needs_reconcile = cx.update_global::<KeepAwake, _>(|state, _| {
        let before = state.is_working();
        state.workspace_working = working;
        state.is_working() != before || state.needs_reconcile_while_working()
    });
    if needs_reconcile {
        reconcile(cx);
    }
}

/// Update whether at least one session on this machine's local
/// `gentle-shell-server` is currently working (including sessions left running
/// in the background after their tab was closed).
pub fn set_local_server_working(working: bool, cx: &mut App) {
    if cx.try_global::<KeepAwake>().is_none() {
        return;
    }
    let needs_reconcile = cx.update_global::<KeepAwake, _>(|state, _| {
        let before = state.is_working();
        state.local_server_working = working;
        state.is_working() != before || state.needs_reconcile_while_working()
    });
    if needs_reconcile {
        reconcile(cx);
    }
}

/// Release any active sleep inhibitor immediately (called on app quit).
pub fn release_now(cx: &mut App) {
    if cx.try_global::<KeepAwake>().is_none() {
        return;
    }
    let old = cx.update_global::<KeepAwake, _>(|state, _| {
        state.workspace_working = false;
        state.local_server_working = false;
        state.acquiring = None;
        state.liveness_watch = None;
        state.retry_failures = 0;
        state.release_timer = None;
        state.inhibitor.take()
    });
    drop(old);
}

fn drop_off_thread(hold: SleepInhibitor, cx: &App) {
    cx.background_executor()
        .spawn(async move { drop(hold) })
        .detach();
}

fn ensure_liveness_watch(cx: &mut App) {
    let should_start = {
        let state = cx.global::<KeepAwake>();
        state.enabled
            && (state.is_working() || state.inhibitor.is_some())
            && state.liveness_watch.is_none()
    };
    if !should_start {
        return;
    }
    let task = cx.spawn(async move |cx| {
        loop {
            let delay = cx.update(|cx| {
                cx.try_global::<KeepAwake>()
                    .map_or(LIVENESS_POLL, KeepAwake::watch_interval)
            });
            cx.background_executor().timer(delay).await;
            let keep_watching = cx.update(|cx| {
                if cx.try_global::<KeepAwake>().is_none() {
                    return false;
                }
                let (should_reconcile, keep) = cx.update_global::<KeepAwake, _>(|state, _| {
                    let dead_hold = state.inhibitor.as_mut().is_some_and(|i| !i.is_alive());
                    let needs_retry = state.needs_reconcile_while_working();
                    let keep = state.enabled && (state.is_working() || state.inhibitor.is_some());
                    if !keep {
                        state.liveness_watch = None;
                    }
                    (dead_hold || needs_retry, keep)
                });
                if should_reconcile {
                    reconcile(cx);
                }
                if !keep {
                    return false;
                }
                cx.update_global::<KeepAwake, _>(|state, _| {
                    let active = state.enabled && (state.is_working() || state.inhibitor.is_some());
                    if !active {
                        state.liveness_watch = None;
                    }
                    active
                })
            });
            if !keep_watching {
                return;
            }
        }
    });
    cx.update_global::<KeepAwake, _>(|state, _| state.liveness_watch = Some(task));
}

fn reconcile(cx: &mut App) {
    // Discard any inhibitor whose helper process has already exited.
    let dead = cx.update_global::<KeepAwake, _>(|state, _| {
        if state.inhibitor.as_mut().is_some_and(|i| !i.is_alive()) {
            state.inhibitor.take()
        } else {
            None
        }
    });
    if let Some(dead) = dead {
        drop_off_thread(dead, cx);
    }

    let decision = {
        let state = cx.global::<KeepAwake>();
        keep_awake::transition(
            state.enabled,
            state.is_working(),
            state.inhibitor.is_some() || state.acquiring.is_some(),
            state.release_timer.is_some(),
        )
    };
    match decision {
        HoldDecision::Acquire => {
            let should_spawn = cx.update_global::<KeepAwake, _>(|state, _| {
                state.release_timer = None;
                state.inhibitor.is_none() && state.acquiring.is_none()
            });
            ensure_liveness_watch(cx);
            if should_spawn {
                let task = cx.spawn(async move |cx| {
                    let acquired = cx
                        .background_executor()
                        .spawn(async move { SleepInhibitor::acquire() })
                        .await;
                    cx.update(|cx| {
                        let Some(hold) = acquired else {
                            if cx.try_global::<KeepAwake>().is_some() {
                                cx.update_global::<KeepAwake, _>(|state, _| {
                                    state.acquiring = None;
                                    state.release_timer = None;
                                    state.retry_failures = state.retry_failures.saturating_add(1);
                                });
                                ensure_liveness_watch(cx);
                            }
                            return;
                        };
                        if cx.try_global::<KeepAwake>().is_none() {
                            drop_off_thread(hold, cx);
                            return;
                        }
                        let (stored, discard) = cx.update_global::<KeepAwake, _>(|state, _| {
                            state.acquiring = None;
                            state.retry_failures = 0;
                            if state.enabled
                                && (state.is_working() || state.release_timer.is_some())
                            {
                                (true, state.inhibitor.replace(hold))
                            } else {
                                (false, Some(hold))
                            }
                        });
                        if let Some(discard) = discard {
                            drop_off_thread(discard, cx);
                        }
                        if stored {
                            ensure_liveness_watch(cx);
                        }
                    });
                });
                cx.update_global::<KeepAwake, _>(|state, _| state.acquiring = Some(task));
            }
        }
        HoldDecision::ReleaseNow => {
            let old = cx.update_global::<KeepAwake, _>(|state, _| {
                state.release_timer = None;
                state.acquiring = None;
                state.liveness_watch = None;
                state.retry_failures = 0;
                state.inhibitor.take()
            });
            if let Some(old) = old {
                drop_off_thread(old, cx);
            }
        }
        HoldDecision::ReleaseAfter(grace) => {
            let timer = cx.spawn(async move |cx| {
                cx.background_executor().timer(grace).await;
                cx.update(|cx| {
                    if cx.try_global::<KeepAwake>().is_none() {
                        return;
                    }
                    let old = cx.update_global::<KeepAwake, _>(|state, _| {
                        state.release_timer = None;
                        if state.enabled && state.is_working() {
                            None
                        } else {
                            state.acquiring = None;
                            state.liveness_watch = None;
                            state.retry_failures = 0;
                            state.inhibitor.take()
                        }
                    });
                    if let Some(old) = old {
                        drop_off_thread(old, cx);
                    }
                });
            });
            cx.update_global::<KeepAwake, _>(|state, _| {
                state.release_timer = Some(timer);
            });
        }
        HoldDecision::Keep | HoldDecision::Idle => {}
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;

    use super::{
        KeepAwake, LIVENESS_POLL, init_with_path, release_now, set_enabled,
        set_local_server_working, set_working,
    };

    #[gpui_kit::test]
    fn local_server_work_keeps_working_when_workspace_pane_closes(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        cx.update(|cx| {
            init_with_path(None, cx);
            // Keep disabled so this unit test exercises state union without
            // spawning an OS inhibitor.
            set_enabled(false, cx);
            set_working(true, cx);
            set_local_server_working(true, cx);
            assert!(cx.global::<KeepAwake>().is_working());

            // "Leave running in background" removes the pane from workspace
            // scan, while this machine's server still reports the session working.
            set_working(false, cx);
            assert!(cx.global::<KeepAwake>().is_working());

            // Once the local server reports the session idle, work ends.
            set_local_server_working(false, cx);
            assert!(!cx.global::<KeepAwake>().is_working());
        });
        cx.run_until_parked();
    }

    #[cfg(target_os = "linux")]
    #[gpui_kit::test]
    #[ignore = "takes a real sleep lock on this machine; run with --ignored"]
    fn dead_inhibitor_is_replaced_without_further_work_events(cx: &mut TestAppContext) {
        let Some(first) = crate::platform::power::SleepInhibitor::acquire() else {
            return;
        };
        drop(first);

        cx.executor().allow_parking();
        cx.update(|cx| {
            init_with_path(None, cx);
            set_working(true, cx);
        });
        cx.run_until_parked();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let mut first_pid = None;
        while std::time::Instant::now() < deadline {
            cx.run_until_parked();
            first_pid = cx.update(|cx| {
                cx.global::<KeepAwake>()
                    .inhibitor
                    .as_ref()
                    .and_then(|i| i.child_pid())
            });
            if first_pid.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let first_pid = first_pid.expect("expected initial inhibitor to be acquired");

        // Kill the helper externally and send NO further work events: the
        // liveness watcher itself must detect death and re-acquire.
        cx.update(|cx| {
            if let Some(inhibitor) = cx.global_mut::<KeepAwake>().inhibitor.as_mut() {
                inhibitor.kill_for_test();
            }
        });
        cx.executor().advance_clock(LIVENESS_POLL);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let mut replaced_pid = None;
        while std::time::Instant::now() < deadline {
            cx.run_until_parked();
            replaced_pid = cx.update(|cx| {
                cx.global_mut::<KeepAwake>()
                    .inhibitor
                    .as_mut()
                    .and_then(|i| i.is_alive().then(|| i.child_pid()).flatten())
                    .filter(|&pid| pid != first_pid)
            });
            if replaced_pid.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(
            replaced_pid.is_some(),
            "expected liveness watcher to replace dead inhibitor (pid {first_pid}) without new work events"
        );

        // Even after a simulated transient acquisition failure, the watcher
        // stays armed and recovers on the next backoff tick with no work events.
        let second_pid = replaced_pid.unwrap();
        cx.update(|cx| {
            let state = cx.global_mut::<KeepAwake>();
            state.inhibitor = None;
            state.retry_failures = 1;
        });
        cx.executor().advance_clock(LIVENESS_POLL);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let mut recovered_pid = None;
        while std::time::Instant::now() < deadline {
            cx.run_until_parked();
            recovered_pid = cx.update(|cx| {
                cx.global_mut::<KeepAwake>()
                    .inhibitor
                    .as_mut()
                    .and_then(|i| i.is_alive().then(|| i.child_pid()).flatten())
                    .filter(|&pid| pid != second_pid)
            });
            if recovered_pid.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(
            recovered_pid.is_some(),
            "expected liveness watcher to recover after transient acquisition failure"
        );

        cx.update(release_now);
        cx.run_until_parked();
    }
}
