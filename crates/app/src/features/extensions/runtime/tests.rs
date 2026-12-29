//! The runtime driven as the host will drive it: plain threads, real
//! QuickJS, real files in temporary folders.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use gentle_core::extensions::budget::{DRAW, HANDLER, SHARE_WINDOW};
use gentle_core::extensions::log::LOG_LINE_MAX;
use gentle_core::extensions::{Budget, DisableReason, Fatal, LogRing, Manifest, Placement};
use serde_json::{Map, Value, json};

use super::*;
use crate::shared::backdrop::STRIDE;

const MS: Duration = Duration::from_millis(1);
const PROBE: &str = r#"{ "api": 0, "id": "probe", "name": "Probe", "version": "1.0.0" }"#;

/// A temporary folder, removed with everything in it when dropped.
pub(crate) struct Scratch(PathBuf);

impl Scratch {
    pub(crate) fn new(name: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "gs-extension-{name}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Running {
    ext: Extension,
    /// Closed once the extension's thread has ended.
    wake: async_channel::Receiver<()>,
    seen: Vec<Output>,
}

fn start_full(
    manifest: &str,
    code: &str,
    dir: &Path,
    settings: Map<String, Value>,
    app_start: Instant,
) -> Running {
    let (wake_tx, wake) = async_channel::bounded(1);
    let ext = Extension::start(Start {
        manifest: Manifest::parse(manifest).unwrap(),
        code: code.to_string(),
        state_dir: dir.to_path_buf(),
        settings,
        language: "en".to_string(),
        app_start,
        wake: wake_tx,
    });
    Running {
        ext,
        wake,
        seen: Vec::new(),
    }
}

fn start(code: &str, dir: &Path) -> Running {
    start_full(PROBE, code, dir, Map::new(), Instant::now())
}

impl Running {
    /// Takes outputs until `done` holds for all seen so far.
    fn until(&mut self, what: &str, timeout: Duration, mut done: impl FnMut(&[Output]) -> bool) {
        let started = Instant::now();
        loop {
            self.seen.extend(self.ext.take(64));
            if done(&self.seen) {
                return;
            }
            assert!(
                started.elapsed() < timeout,
                "{what}: timed out; outputs {:?}, log {:?}",
                self.seen,
                self.ext.logs()
            );
            std::thread::sleep(2 * MS);
        }
    }

    fn disabled(&mut self, timeout: Duration) -> DisableReason {
        self.until("disabled", timeout, |seen| {
            seen.iter().any(|o| matches!(o, Output::Disabled(_)))
        });
        match self.seen.last() {
            Some(Output::Disabled(reason)) => reason.clone(),
            other => panic!("Disabled must be the last output, got {other:?}"),
        }
    }

    fn logged(&mut self, line: &str, timeout: Duration) {
        let started = Instant::now();
        while !self.ext.logs().iter().any(|l| l.contains(line)) {
            assert!(
                started.elapsed() < timeout,
                "no log line with {line:?}: {:?}",
                self.ext.logs()
            );
            self.seen.extend(self.ext.take(64));
            std::thread::sleep(2 * MS);
        }
    }

    /// The revision notice `id` titled `title` came with.
    fn revision(&mut self, id: &str, title: &str) -> u64 {
        let mut found = None;
        self.until(title, 2000 * MS, |seen| {
            found = seen.iter().find_map(|o| match o {
                Output::Notice {
                    id: i,
                    revision,
                    notice,
                } if i == id && notice.title == title => Some(*revision),
                _ => None,
            });
            found.is_some()
        });
        found.unwrap()
    }

    fn ended_within(&self, timeout: Duration) -> Duration {
        let started = Instant::now();
        while !self.wake.is_closed() {
            assert!(started.elapsed() < timeout, "the thread is still running");
            std::thread::sleep(MS);
        }
        started.elapsed()
    }
}

fn overrun(reason: &DisableReason) -> Budget {
    match reason {
        DisableReason::Overrun {
            budget,
            limit,
            measured,
        } => {
            assert_eq!(*limit, budget.limit());
            assert!(measured > limit, "{measured:?} past {limit:?}");
            *budget
        }
        other => panic!("not an overrun: {other:?}"),
    }
}

#[test]
fn a_runaway_timer_is_disabled_after_three_overruns_and_take_never_waits() {
    let dir = Scratch::new("runaway");
    let mut run = start("gentle.every(10, () => { while (true) {} });", dir.path());
    let started = Instant::now();
    let mut slowest = Duration::ZERO;
    while !run.seen.iter().any(|o| matches!(o, Output::Disabled(_))) {
        assert!(started.elapsed() < 5 * 1000 * MS, "{:?}", run.ext.logs());
        let before = Instant::now();
        let taken = run.ext.take(16);
        slowest = slowest.max(before.elapsed());
        run.seen.extend(taken);
        std::thread::sleep(MS);
    }
    let latency = started.elapsed();
    let reason = run.disabled(Duration::ZERO);
    assert_eq!(overrun(&reason), Budget::Handler);
    assert!(matches!(reason, DisableReason::Overrun { limit, .. } if limit == HANDLER));
    eprintln!("runaway timer: disabled after {latency:?}; slowest take {slowest:?}");
    assert!(latency < 2000 * MS, "disabled after {latency:?}");
    assert!(slowest < 5 * MS, "take took {slowest:?}");
    let strikes = run
        .ext
        .logs()
        .iter()
        .filter(|l| l.contains("a timer was stopped after"))
        .count();
    assert_eq!(strikes, 3, "{:?}", run.ext.logs());
    run.ended_within(1000 * MS);
}

#[test]
fn a_runaway_draw_is_disabled_on_the_draw_budget() {
    let dir = Scratch::new("runaway-draw");
    let mut run = start(
        "gentle.canvas.draw(() => { while (true) {} }); gentle.overlay.play(60000);",
        dir.path(),
    );
    run.ext.send(Input::Canvas {
        width: 200.,
        height: 100.,
        moving: true,
    });
    let started = Instant::now();
    let reason = run.disabled(5000 * MS);
    eprintln!("runaway draw: disabled after {:?}", started.elapsed());
    assert_eq!(overrun(&reason), Budget::Draw);
    assert!(matches!(reason, DisableReason::Overrun { limit, .. } if limit == DRAW));
    assert!(run.ext.frame().is_none());
}

#[test]
fn a_heavy_but_healthy_handler_survives_a_saturated_machine() {
    let dir = Scratch::new("healthy");
    // Calibrated unloaded: the loop's count that takes ~10 ms here, then
    // run that same count every 50 ms while every core is busy.
    let code = "
        let n = 0; const s = gentle.uptime();
        while (gentle.uptime() - s < 10) n++;
        gentle.log('calibrated');
        gentle.every(50, () => {
            for (let i = 0; i < n; i++) gentle.uptime();
            gentle.log('ran');
        });";
    let mut run = start(code, dir.path());
    run.logged("calibrated", 2000 * MS);
    let stop = Arc::new(AtomicBool::new(false));
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let busy: Vec<_> = (0..(2 * cores).max(4))
        .map(|_| {
            let stop = stop.clone();
            std::thread::spawn(move || {
                let mut x = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    x = std::hint::black_box(x.wrapping_add(1));
                }
            })
        })
        .collect();
    let started = Instant::now();
    while started.elapsed() < 3000 * MS {
        run.seen.extend(run.ext.take(64));
        std::thread::sleep(10 * MS);
    }
    stop.store(true, Ordering::Relaxed);
    for thread in busy {
        thread.join().unwrap();
    }
    let logs = run.ext.logs();
    let ran = logs.iter().filter(|l| *l == "ran").count();
    eprintln!(
        "healthy under {} busy threads: ran {ran} times",
        (2 * cores).max(4)
    );
    assert!(!run.seen.iter().any(|o| matches!(o, Output::Disabled(_))));
    assert!(
        !logs.iter().any(|l| l.contains("stopped after")),
        "{logs:?}"
    );
    assert!(ran >= 10, "ran {ran} times");
}

#[test]
fn a_syntax_error_disables_with_the_load_error() {
    let dir = Scratch::new("syntax");
    let mut run = start("gentle.every(10, () => {", dir.path());
    match run.disabled(2000 * MS) {
        DisableReason::Fatal(Fatal::LoadError(message)) => {
            assert!(message.contains("SyntaxError"), "{message}")
        }
        other => panic!("{other:?}"),
    }
    run.ended_within(1000 * MS);
}

#[test]
fn allocating_past_the_heap_disables_with_out_of_memory() {
    let dir = Scratch::new("oom");
    let mut run = start(
        "gentle.after(10, () => { const a = new Array(1e9).fill(1); gentle.log(a.length); });",
        dir.path(),
    );
    assert_eq!(
        run.disabled(5000 * MS),
        DisableReason::Fatal(Fatal::OutOfMemory)
    );
    run.ended_within(1000 * MS);
}

#[test]
fn imports_fail() {
    let dir = Scratch::new("import");
    let mut run = start("import x from 'y';", dir.path());
    assert!(matches!(
        run.disabled(2000 * MS),
        DisableReason::Fatal(Fatal::LoadError(_))
    ));

    let mut run = start(
        "import('x').then(() => gentle.log('imported'), e => gentle.log('import failed: ' + e));",
        dir.path(),
    );
    run.logged("import failed", 2000 * MS);
    assert!(!run.ext.logs().iter().any(|l| l == "imported"));
}

#[test]
fn tampering_and_malformed_operations_only_reach_the_log() {
    let dir = Scratch::new("tamper");
    let code = r#"
        const attempt = fn => { try { fn(); } catch (e) {} };
        attempt(() => { gentle = { notify() {} }; });
        attempt(() => { globalThis.gentle = { notify() {} }; });
        attempt(() => Object.defineProperty(globalThis, 'gentle', { value: {} }));
        attempt(() => { gentle.notify = () => {}; });
        attempt(() => { gentle.storage.set = () => {}; });
        attempt(() => { gentle.notify.extra = 1; });
        globalThis.__host = { take: () => '[{"op":"notify"}]' };
        globalThis.__api = { frame: () => 1e9 };
        gentle.log('frozen', Object.isFrozen(gentle), Object.isFrozen(gentle.notify),
            Object.isFrozen(gentle.storage), typeof post, gentle.notify.extra);
        gentle.notify(42);
        gentle.notify({ id: '../escape', title: 'x' });
        gentle.notify({ id: 'ok', title: 'x', actions: [1, 2, 3, 4] });
        gentle.notify({ id: 'ok' });
        gentle.closeNotice(5);
        gentle.closeNotice('Bad Id');
        gentle.overlay.play('soon');
        try { gentle.storage.set(1, 2); } catch (e) { gentle.log('set threw ' + e.name); }
        try { gentle.every('x', () => {}); } catch (e) { gentle.log('every threw ' + e.name); }
        gentle.log('done');
    "#;
    let mut run = start(code, dir.path());
    // The last output, so every one before it was taken too.
    run.until("done", 2000 * MS, |seen| {
        seen.contains(&Output::Log("done".to_string()))
    });
    let logs = run.ext.logs();
    assert!(
        run.seen.iter().all(|o| matches!(o, Output::Log(_))),
        "{:?}",
        run.seen
    );
    for line in [
        "frozen true true true undefined undefined",
        "notify: notice: must be an object",
        "notify: id: must be 1-64",
        "notify: actions: at most 3",
        "notify: title: missing",
        "closeNotice: the id must be a notice id",
        "overlay.play: ms must be a number",
        "set threw TypeError",
        "every threw TypeError",
    ] {
        assert!(
            logs.iter().filter(|l| l.contains(line)).count() >= 1,
            "{line}: {logs:?}"
        );
    }
    assert_eq!(logs.iter().filter(|l| l.contains("closeNotice")).count(), 2);
}

/// A long line is cut before it is queued, and what waits in the queue
/// doesn't hold on to the memory of the whole line.
#[test]
fn a_long_log_line_keeps_only_its_prefix_in_memory() {
    let host = Host::new(Instant::now(), Map::new());
    let engine = Engine::new(host, Arc::new(AtomicBool::new(false))).unwrap();
    let code = "gentle.log('x'.repeat(1024 * 1024));";
    assert_eq!(engine.load(code, &Map::new(), "en"), Ended::Done);
    let host = engine.host.borrow();
    let [Op::Log(line)] = &host.effects[..] else {
        panic!("{} effects", host.effects.len());
    };
    assert!(*line == "x".repeat(LOG_LINE_MAX + 1), "{}", line.len());
    assert!(line.capacity() < 4 * 1024, "holds {}", line.capacity());
}

#[test]
fn notice_spam_stays_bounded_and_take_returns_what_it_asks() {
    let dir = Scratch::new("spam");
    let mut run = start(
        "for (let i = 0; i < 10000; i++) gentle.notify({ id: 'n' + i, title: 'spam' });",
        dir.path(),
    );
    let started = Instant::now();
    while run.ext.outputs.len() < OUTPUT_QUEUE {
        assert!(started.elapsed() < 3000 * MS);
        std::thread::sleep(MS);
    }
    std::thread::sleep(50 * MS);
    assert_eq!(run.ext.outputs.len(), OUTPUT_QUEUE);
    let taken = run.ext.take(16);
    assert_eq!(taken.len(), 16);
    assert!(
        matches!(&taken[0], Output::Notice { id, notice, .. } if id == "n0" && notice.placement == Placement::Corner)
    );
    run.logged("dropped 9744 notices", 2000 * MS);
}

#[test]
fn storage_past_1_mib_throws_and_leaves_the_file_as_it_was() {
    let dir = Scratch::new("storage-limit");
    // 17 values of 60 KiB: just under 1 MiB, so one more can't fit.
    let stored: Map<String, Value> = (0..17)
        .map(|i| (format!("k{i}"), json!("v".repeat(60 * 1024))))
        .collect();
    let file = dir.path().join(storage::FILE);
    std::fs::write(&file, serde_json::to_vec(&stored).unwrap()).unwrap();
    let before = std::fs::read(&file).unwrap();
    let code = "
        try { gentle.storage.set('more', 'x'.repeat(60 * 1024)); gentle.log('stored'); }
        catch (e) { gentle.log('threw ' + e.name + ': ' + e.message); }
        gentle.log('kept ' + gentle.storage.get('k0').length + ' ' + gentle.storage.get('more'));";
    let mut run = start(code, dir.path());
    run.logged("kept 61440 undefined", 2000 * MS);
    assert!(
        run.ext
            .logs()
            .contains(&"threw RangeError: storage would be larger than 1 MiB".to_string())
    );
    run.ext.stop();
    run.ended_within(1000 * MS);
    assert_eq!(std::fs::read(&file).unwrap(), before);
}

#[test]
fn storage_is_saved_atomically_and_a_corrupt_file_is_set_aside() {
    let dir = Scratch::new("storage-save");
    let file = dir.path().join(storage::FILE);
    std::fs::write(&file, "{not json").unwrap();
    let code = "
        gentle.log('a=' + JSON.stringify(gentle.storage.get('a')));
        gentle.storage.set('a', { n: 1 });
        gentle.storage.set('b', 2);
        gentle.storage.remove('b');";
    let mut run = start(code, dir.path());
    run.logged("a=undefined", 2000 * MS);
    assert!(
        run.ext
            .logs()
            .iter()
            .any(|l| l.contains("is not valid JSON")
                && l.contains("kept aside as storage.json.corrupt")),
        "{:?}",
        run.ext.logs()
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join(storage::CORRUPT)).unwrap(),
        "{not json"
    );
    // Saved while running, within the once-a-second pace.
    let started = Instant::now();
    while std::fs::read_to_string(&file).ok().as_deref() != Some(r#"{"a":{"n":1}}"#) {
        assert!(started.elapsed() < 2500 * MS, "not saved");
        std::thread::sleep(10 * MS);
    }
    run.ext.stop();
    run.ended_within(1000 * MS);
    let mut names: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    // No temporary file left behind.
    assert_eq!(names, [storage::FILE, storage::CORRUPT]);

    let mut again = start(
        "gentle.log('a=' + JSON.stringify(gentle.storage.get('a')));",
        dir.path(),
    );
    again.logged(r#"a={"n":1}"#, 2000 * MS);
}

#[test]
fn promise_jobs_run_and_an_endless_chain_is_billed_and_disabled() {
    let dir = Scratch::new("promises");
    let mut run = start("Promise.resolve().then(() => gentle.log('x'));", dir.path());
    run.logged("x", 2000 * MS);

    let mut run = start(
        // Each job queues the next and returns nothing, so no promise waits on
        // another and memory stays flat: only the CPU budget can end it.
        "gentle.every(10, () => { const loop = () => { Promise.resolve().then(loop); }; loop(); });",
        dir.path(),
    );
    assert_eq!(overrun(&run.disabled(5000 * MS)), Budget::Handler);
}

#[test]
fn stop_ends_a_runaway_call_within_200_ms() {
    let dir = Scratch::new("stop");
    let mut run = start("while (true) {}", dir.path());
    std::thread::sleep(50 * MS);
    run.ext.stop();
    let took = run.ended_within(200 * MS);
    eprintln!("stop during while(true): thread ended after {took:?}");
    run.seen.extend(run.ext.take(64));
    assert!(!run.seen.iter().any(|o| matches!(o, Output::Disabled(_))));
}

/// Calls are billed to the CPU share; past half a core nothing more is
/// called until that use leaves the window. Turns are run by the test, as
/// how much CPU a thread gets in a while depends on what else is running.
#[test]
fn more_than_half_a_core_is_throttled() {
    let dir = Scratch::new("throttle");
    let code = "gentle.every(10, () => {
            const s = gentle.uptime();
            while (gentle.uptime() - s < 8) {}
            gentle.log('ran');
        });";
    with_worker(code, dir.path(), |worker, shared| {
        let turn = |worker: &mut Worker| {
            std::thread::sleep(20 * MS);
            let now = worker.now();
            worker.step(now);
            lock(&shared.logs).lines().filter(|l| *l == "ran").count()
        };
        // Exactly half a core so far, loading aside: the calls go on until
        // theirs is billed.
        worker.share = CpuShare::default();
        worker.share.record(worker.now(), SHARE_WINDOW / 2);
        let started = Instant::now();
        let mut ran = 0;
        while !worker.share.throttled(worker.now()) {
            assert!(started.elapsed() < 4000 * MS, "{ran} calls, none billed");
            ran = turn(worker);
        }
        assert!(ran > 0);
        assert_eq!(turn(worker), ran, "called while throttled");
        // That use is now older than the window.
        worker.app_start -= SHARE_WINDOW + 100 * MS;
        assert_eq!(turn(worker), ran + 1);
    });
}

#[test]
fn a_canvas_held_still_draws_one_still_frame() {
    let dir = Scratch::new("still");
    let code = "
        gentle.canvas.draw((g, t) => { g.rect(0, 0, 10, 10, '#fff'); gentle.log('drew ' + g.moving); });
        gentle.overlay.play(60000);";
    let mut run = start(code, dir.path());
    run.until("overlay", 2000 * MS, |seen| {
        seen.contains(&Output::Overlay { ms: 60_000 })
    });
    run.ext.send(Input::Canvas {
        width: 100.,
        height: 80.,
        moving: true,
    });
    let started = Instant::now();
    while run.ext.logs().iter().filter(|l| *l == "drew true").count() < 3 {
        assert!(started.elapsed() < 2000 * MS, "{:?}", run.ext.logs());
        std::thread::sleep(2 * MS);
    }
    run.ext.send(Input::Canvas {
        width: 100.,
        height: 80.,
        moving: false,
    });
    run.logged("drew false", 2000 * MS);
    std::thread::sleep(300 * MS);
    let logs = run.ext.logs();
    let still = logs.iter().position(|l| l == "drew false").unwrap();
    assert_eq!(
        logs[still..]
            .iter()
            .filter(|l| l.starts_with("drew"))
            .count(),
        1,
        "{logs:?}"
    );
    let frame = run.ext.frame().unwrap();
    assert_eq!(frame.size, (100., 80.));
    assert_eq!(frame.commands.len(), STRIDE);

    // A new size draws it again, still.
    run.ext.send(Input::Canvas {
        width: 120.,
        height: 80.,
        moving: false,
    });
    wait_for("the frame of the new size", || {
        run.ext.frame().is_some_and(|f| f.size == (120., 80.))
    });
    // Time enough for a frame too many to show.
    std::thread::sleep(300 * MS);
    let logs = run.ext.logs();
    assert_eq!(
        logs[still..].iter().filter(|l| *l == "drew false").count(),
        2,
        "{logs:?}"
    );
    assert_eq!(run.ext.frame().unwrap().size, (120., 80.));
}

/// An overlay the host keeps waiting (another extension's plays) loses
/// none of its time: its clock starts when its canvas first has an area.
#[test]
fn an_overlay_starts_its_time_when_its_canvas_has_an_area() {
    let dir = Scratch::new("overlay-wait");
    let code = "
        gentle.canvas.draw((g, t) => { g.rect(0, 0, 10, 10, '#fff'); gentle.log('t ' + t); });
        gentle.overlay.play(300);";
    let mut run = start(code, dir.path());
    run.until("overlay", 2000 * MS, |seen| {
        seen.contains(&Output::Overlay { ms: 300 })
    });
    // Longer than the overlay: it waited, it didn't play.
    std::thread::sleep(500 * MS);
    run.ext.send(Input::Canvas {
        width: 100.,
        height: 80.,
        moving: true,
    });
    run.logged("t ", 2000 * MS);
    let first: f64 = run
        .ext
        .logs()
        .iter()
        .find_map(|l| l.strip_prefix("t ").map(|t| t.parse().unwrap()))
        .unwrap();
    assert!(first < 0.2, "the first frame's t is {first}");
}

#[test]
fn a_frame_with_numbers_that_are_not_finite_is_rejected() {
    let dir = Scratch::new("bad-frame");
    let code = "
        gentle.canvas.draw(g => g.rect(NaN, 0, 10, 10, '#fff'));
        gentle.overlay.play(60000);";
    let mut run = start(code, dir.path());
    run.ext.send(Input::Canvas {
        width: 100.,
        height: 80.,
        moving: false,
    });
    run.logged(
        "frame rejected: a frame's numbers must be finite",
        2000 * MS,
    );
    assert!(run.ext.frame().is_none());
}

/// Until `done` holds. Only waits for the thread to get somewhere, so it
/// never touches a lock a test may be holding.
fn wait_for(what: &str, done: impl Fn() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < 2000 * MS, "{what}: timed out");
        std::thread::sleep(MS);
    }
}

#[test]
fn events_past_the_queue_are_dropped_and_state_keeps_its_latest() {
    let dir = Scratch::new("inputs");
    // The first frame plants the timer that counts the commands, so it runs
    // after every command that was queued before the thread was let go.
    let code = "
        let commands = 0, drew = false;
        gentle.on('command', () => { commands++; });
        gentle.on('settings', e => gentle.log('settings ' + JSON.stringify(e.values)));
        gentle.canvas.draw(g => {
            if (!drew) {
                drew = true;
                gentle.after(10, () => gentle.log('commands ' + commands));
                gentle.log('drew');
            }
            g.rect(0, 0, 10, 10, '#fff');
        });
        gentle.overlay.play(60000);";
    let mut run = start_full(DECLARES_N, code, dir.path(), Map::new(), Instant::now());
    // The thread stores each frame it draws under this lock: held by the
    // test, it holds the thread right after its first frame, reading no
    // events and no settings, until both bursts are in.
    let gate = lock(&run.ext.shared.frame);
    run.ext.send(Input::Canvas {
        width: 100.,
        height: 80.,
        moving: false,
    });
    wait_for("the first frame", || {
        run.ext.logs().iter().any(|l| l == "drew")
    });
    for i in 0..100 {
        run.ext.send(Input::Command {
            id: format!("c{i}"),
        });
    }
    for n in [1, 2, 3] {
        run.ext.send(Input::Settings(
            [("n".to_string(), json!(n))].into_iter().collect(),
        ));
    }
    drop(gate);
    let dropped = run
        .ext
        .logs()
        .iter()
        .filter(|l| l.starts_with("dropped Command"))
        .count();
    assert_eq!(dropped, 100 - INPUT_QUEUE);
    run.logged(&format!("commands {INPUT_QUEUE}"), 2000 * MS);
    // One event, for the latest.
    let settings: Vec<String> = run
        .ext
        .logs()
        .into_iter()
        .filter(|l| l.starts_with("settings"))
        .collect();
    assert_eq!(settings, [r#"settings {"n":3}"#]);
}

#[test]
fn events_settings_language_and_uptime_reach_the_extension() {
    let dir = Scratch::new("events");
    let manifest = r#"{ "api": 0, "id": "probe", "name": "Probe", "version": "1.0.0",
        "settings": [{ "id": "every", "type": "choice", "title": "Every", "choices": [20, 30], "default": 20 }] }"#;
    let code = "
        gentle.log('start ' + JSON.stringify(gentle.settings) + ' ' + gentle.language + ' ' + (gentle.uptime() >= 5000));
        gentle.on('command', e => gentle.notify({ id: 'hello', title: 'Hi ' + e.id, actions: [{ id: 'ok', label: 'OK' }] }));
        gentle.on('action', e => { gentle.log('action ' + e.notice + ' ' + e.action); gentle.closeNotice(e.notice); });
        gentle.on('dismissed', e => gentle.log('dismissed ' + e.notice));
        gentle.on('settings', e => gentle.log('settings ' + JSON.stringify(e.values) + ' ' + Object.isFrozen(gentle.settings)));
        gentle.on('language', e => gentle.log('language ' + e.language + ' ' + gentle.language));";
    let stored: Map<String, Value> = [("every".to_string(), json!(999))].into_iter().collect();
    let mut run = start_full(
        manifest,
        code,
        dir.path(),
        stored,
        Instant::now() - 5000 * MS,
    );
    run.logged(r#"start {"every":20} en true"#, 2000 * MS);
    run.ext.send(Input::Command { id: "show".into() });
    let revision = run.revision("hello", "Hi show");
    run.ext.send(Input::Action {
        notice: "hello".into(),
        revision,
        action: "ok".into(),
    });
    // The extension closed it meanwhile, but nothing replaced it.
    run.ext.send(Input::Dismissed {
        notice: "hello".into(),
        revision,
    });
    let changed: Map<String, Value> = [("every".to_string(), json!(30))].into_iter().collect();
    run.ext.send(Input::Settings(changed));
    run.ext.send(Input::Language("es".into()));
    for line in [
        "action hello ok",
        "dismissed hello",
        r#"settings {"every":30} true"#,
        "language es es",
    ] {
        run.logged(line, 2000 * MS);
    }
    run.until("notice", 2000 * MS, |seen| {
        seen.iter().any(|o| matches!(o, Output::Notice { id, notice, .. } if id == "hello" && notice.title == "Hi show"))
            && seen.contains(&Output::CloseNotice { id: "hello".into() })
    });
}

/// Fills the output queue at load (255 lines and a play), then a command's
/// line has to wait for room.
const WAITING_FOR_ROOM: &str = "
    gentle.canvas.draw(g => g.rect(0, 0, 10, 10, '#fff'));
    gentle.overlay.play(60000);
    gentle.on('command', () => gentle.log('waiting'));
    for (let i = 0; i < 255; i++) gentle.log('fill ' + i);";

/// Where the thread passes each time it is about to park for room in the
/// output queue, having seen no stop. A test holding `gate` holds it there.
#[derive(Default)]
pub(super) struct OutputWait {
    passes: AtomicUsize,
    gate: Mutex<()>,
}

impl OutputWait {
    pub(super) fn pass(&self) {
        self.passes.fetch_add(1, Ordering::SeqCst);
        drop(lock(&self.gate));
    }

    fn passes(&self) -> usize {
        self.passes.load(Ordering::SeqCst)
    }
}

impl Running {
    /// Has the thread wait for room, taking nothing, and holds it there: it
    /// parks once the returned gate is dropped, so whatever is sent before
    /// that reaches it inside the wait.
    fn waiting_for_room(&self) -> MutexGuard<'_, ()> {
        wait_for("a full queue", || self.ext.outputs.len() == OUTPUT_QUEUE);
        let wait = &self.ext.shared.output_wait;
        assert_eq!(wait.passes(), 0);
        let gate = lock(&wait.gate);
        self.ext.send(Input::Command { id: "wait".into() });
        wait_for("the output wait", || wait.passes() == 1);
        gate
    }
}

#[test]
fn stop_ends_the_thread_while_it_waits_for_room() {
    let dir = Scratch::new("stop-waiting");
    let run = start(WAITING_FOR_ROOM, dir.path());
    let gate = run.waiting_for_room();
    run.ext.stop();
    drop(gate);
    run.ended_within(1000 * MS);
}

#[test]
fn a_canvas_sent_while_it_waits_for_room_is_drawn() {
    let dir = Scratch::new("canvas-waiting");
    let run = start(WAITING_FOR_ROOM, dir.path());
    let gate = run.waiting_for_room();
    run.ext.send(Input::Canvas {
        width: 100.,
        height: 80.,
        moving: false,
    });
    drop(gate);
    // The canvas's wake went to the wait, which found no room and goes on.
    wait_for("the wait to go on", || {
        run.ext.shared.output_wait.passes() == 2
    });
    assert!(run.ext.frame().is_none());
    let _ = run.ext.take(OUTPUT_QUEUE);
    wait_for("the frame", || run.ext.frame().is_some());
}

/// New settings and a new language wait together; the settings handler
/// disables the extension, so the language never reaches it.
#[test]
fn nothing_runs_after_a_settings_call_disables_the_extension() {
    let dir = Scratch::new("settings-disables");
    let code = "
        gentle.on('settings', () => { new Array(1e9).fill(1); });
        gentle.on('language', () => gentle.log('language ran'));";
    with_worker(code, dir.path(), |worker, shared| {
        {
            let mut latest = lock(&shared.latest);
            latest.settings = Some(Map::new());
            latest.language = Some("es".into());
        }
        worker.step(worker.now());
        assert!(worker.disabled);
        assert!(lock(&shared.latest).settings.is_none());
        let outputs: Vec<Output> =
            std::iter::from_fn(|| worker.outbox.rx.try_recv().ok()).collect();
        assert_eq!(
            outputs,
            [Output::Disabled(DisableReason::Fatal(Fatal::OutOfMemory))]
        );
        let logs: Vec<String> = lock(&shared.logs).lines().map(str::to_string).collect();
        assert!(!logs.iter().any(|l| l == "language ran"), "{logs:?}");
    });
}

/// A worker run by the test itself, one turn at a time, with `code` loaded.
fn with_worker(code: &str, dir: &Path, test: impl FnOnce(&mut Worker, &Shared)) {
    let shared = Arc::new(Shared {
        stop: Arc::new(AtomicBool::new(false)),
        frame: std::sync::Mutex::new(None),
        logs: std::sync::Mutex::new(LogRing::default()),
        latest: std::sync::Mutex::new(Latest::default()),
        output_wait: OutputWait::default(),
    });
    let (tx, rx) = async_channel::bounded(OUTPUT_QUEUE);
    let (wake, _woken) = async_channel::bounded(1);
    let outbox = Outbox {
        tx,
        rx,
        wake: wake.clone(),
        shared: shared.clone(),
    };
    let (_events, events) = async_channel::bounded(INPUT_QUEUE);
    let start = Start {
        manifest: Manifest::parse(PROBE).unwrap(),
        code: code.to_string(),
        state_dir: dir.to_path_buf(),
        settings: Map::new(),
        language: "en".to_string(),
        app_start: Instant::now(),
        wake,
    };
    test(&mut Worker::new(start, &outbox, events).unwrap(), &shared);
}

#[test]
fn a_repeating_timer_already_waiting_is_not_queued_again() {
    let dir = Scratch::new("coalesce");
    let code = "const ids = [1, 2, 3].map(k => gentle.every(10, () => gentle.log('t' + k)));
                gentle.log('ids ' + ids.join(' '));";
    with_worker(code, dir.path(), |worker, shared| {
        let ids: Vec<u64> = lock(&shared.logs)
            .lines()
            .find_map(|l| l.strip_prefix("ids "))
            .unwrap()
            .split(' ')
            .map(|id| id.parse().unwrap())
            .collect();
        // A turn the CPU share cut short left the second and third waiting.
        worker.due.extend([ids[1], ids[2]]);
        std::thread::sleep(20 * MS);
        let now = worker.now();
        worker.step(now);
        let ran: Vec<String> = lock(&shared.logs)
            .lines()
            .filter(|l| l.starts_with('t'))
            .map(str::to_string)
            .collect();
        assert_eq!(ran, ["t2", "t3", "t1"]);
    });
}

/// An overlay that ends while the extension is throttled is dropped without
/// running its JS, so its past end doesn't wake the thread again and again.
#[test]
fn an_overlay_that_ends_while_throttled_is_not_a_wake() {
    let dir = Scratch::new("overlay-throttled");
    with_worker("", dir.path(), |worker, _| {
        let now = worker.now();
        worker.overlay = Some(Overlay {
            length: now,
            started: Some(Duration::ZERO),
        });
        worker.share.record(now, 10 * SHARE_WINDOW);
        assert!(worker.share.throttled(worker.now()));
        let wake = worker.next_wake(true);
        assert!(worker.overlay.is_none());
        assert!(wake.is_none_or(|at| at > worker.now()), "{wake:?}");
    });
}

/// A save that fails keeps the changes and is tried again, waiting longer
/// each time.
#[cfg(unix)]
#[test]
fn a_failed_save_keeps_the_changes_and_tries_again() {
    use std::os::unix::fs::PermissionsExt;

    let dir = Scratch::new("save-retry");
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let mode = |m| std::fs::set_permissions(&data, std::fs::Permissions::from_mode(m)).unwrap();
    mode(0o555);
    if std::fs::write(data.join("probe"), "").is_ok() {
        mode(0o755);
        eprintln!("skipped: this user writes into read-only folders");
        return;
    }
    let mut run = start("gentle.storage.set('a', 1);", &data);
    run.logged("storage could not be saved", 3000 * MS);
    mode(0o755);
    let file = data.join(storage::FILE);
    let started = Instant::now();
    while std::fs::read_to_string(&file).ok().as_deref() != Some(r#"{"a":1}"#) {
        assert!(started.elapsed() < 5000 * MS, "{:?}", run.ext.logs());
        std::thread::sleep(10 * MS);
    }
}

/// A storage file that can't be read isn't known to be bad: it stays where
/// it is, and nothing is saved over it.
#[cfg(unix)]
#[test]
fn an_unreadable_storage_file_stays_and_is_never_saved_over() {
    use std::os::unix::fs::PermissionsExt;

    let dir = Scratch::new("storage-unreadable");
    let file = dir.path().join(storage::FILE);
    std::fs::write(&file, r#"{"a":1}"#).unwrap();
    let mode = |m| std::fs::set_permissions(&file, std::fs::Permissions::from_mode(m)).unwrap();
    mode(0o000);
    if std::fs::read(&file).is_ok() {
        mode(0o644);
        eprintln!("skipped: this user reads unreadable files");
        return;
    }
    let mut run = start("gentle.storage.set('b', 2); gentle.log('set');", dir.path());
    run.logged("set", 2000 * MS);
    run.ext.stop();
    run.ended_within(1000 * MS);
    mode(0o644);
    let logs = run.ext.logs();
    assert!(
        logs.iter().any(|l| l.contains("could not be read")
            && l.contains("left in place; storage won't be saved")),
        "{logs:?}"
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), r#"{"a":1}"#);
    assert!(!dir.path().join(storage::CORRUPT).exists());
}

/// QuickJS throws `null` when the heap has no room left for the error it
/// meant to throw.
#[test]
fn an_uncaught_null_is_out_of_memory() {
    let dir = Scratch::new("null");
    let mut run = start("gentle.after(10, () => { throw null; });", dir.path());
    assert_eq!(
        run.disabled(2000 * MS),
        DisableReason::Fatal(Fatal::OutOfMemory)
    );
}

/// Every handler logs, so the thread takes the log's lock at the end of
/// each call: a test holding that lock holds the thread right there.
const LOGS_EACH_CALL: &str = "
    gentle.on('command', e => gentle.log(e.id + ' n=' + gentle.settings.n));
    gentle.on('settings', e => gentle.log('settings n=' + e.values.n));
    gentle.log('loaded');";

const DECLARES_N: &str = r#"{ "api": 0, "id": "probe", "name": "Probe", "version": "1.0.0",
    "settings": [{ "id": "n", "type": "number", "title": "N", "default": 0 }] }"#;

impl Running {
    /// The command and settings lines of the log, once `b` ran.
    fn handled(&mut self) -> Vec<String> {
        self.logged("b n=", 2000 * MS);
        self.ext
            .logs()
            .into_iter()
            .filter(|l| l.contains(" n="))
            .collect()
    }

    fn set_n(&self, n: u64) {
        self.ext.send(Input::Settings(
            [("n".to_string(), json!(n))].into_iter().collect(),
        ));
    }
}

/// Settings that arrive while a command runs reach the extension before the
/// command queued behind it.
#[test]
fn settings_that_arrive_during_an_event_apply_before_the_next_one() {
    let dir = Scratch::new("settings-between");
    let mut run = start_full(
        DECLARES_N,
        LOGS_EACH_CALL,
        dir.path(),
        Map::new(),
        Instant::now(),
    );
    run.logged("loaded", 2000 * MS);
    let gate = lock(&run.ext.shared.logs);
    run.ext.send(Input::Command { id: "a".into() });
    // Taken off the queue: the thread is in `a` and stops at its log line.
    wait_for("a taken", || run.ext.events.is_empty());
    run.ext.send(Input::Command { id: "b".into() });
    run.set_n(3);
    drop(gate);
    assert_eq!(run.handled(), ["a n=0", "settings n=3", "b n=3"]);
}

/// Settings that arrive while a settings handler runs also come before the
/// next queued event.
#[test]
fn settings_that_arrive_during_a_settings_handler_apply_before_the_next_event() {
    let dir = Scratch::new("settings-during-settings");
    let mut run = start_full(
        DECLARES_N,
        LOGS_EACH_CALL,
        dir.path(),
        Map::new(),
        Instant::now(),
    );
    run.logged("loaded", 2000 * MS);
    let gate = lock(&run.ext.shared.logs);
    run.set_n(1);
    // Taken from its slot: the thread is in the handler and stops at its
    // log line.
    wait_for("n=1 taken", || {
        lock(&run.ext.shared.latest).settings.is_none()
    });
    run.ext.send(Input::Command { id: "b".into() });
    run.set_n(2);
    drop(gate);
    assert_eq!(run.handled(), ["settings n=1", "settings n=2", "b n=2"]);
}

/// Publishes `n` and `m` at load and again on `replace`; logs its events.
const REPLACES_NOTICES: &str = "
    const both = title => ['n', 'm'].forEach(id => gentle.notify({ id, title }));
    gentle.on('command', e => {
        if (e.id === 'replace') both('new');
        else if (e.id === 'fill') for (let i = 0; i < 256; i++) gentle.log('fill');
        else gentle.log(e.id);
    });
    gentle.on('action', e => gentle.log('action ' + e.notice));
    gentle.on('dismissed', e => gentle.log('dismissed ' + e.notice));
    both('old');";

/// Events for a notice that a command ahead of them in the queue replaces
/// are dropped; those for the new one arrive.
#[test]
fn events_for_a_notice_replaced_before_they_run_are_dropped() {
    let dir = Scratch::new("stale-events");
    let mut run = start(REPLACES_NOTICES, dir.path());
    let old_n = run.revision("n", "old");
    let old_m = run.revision("m", "old");
    let command = |id: &str| Input::Command { id: id.into() };
    let action = |revision| Input::Action {
        notice: "n".into(),
        revision,
        action: "ok".into(),
    };
    let gate = lock(&run.ext.shared.logs);
    run.ext.send(command("gate"));
    wait_for("gate taken", || run.ext.events.is_empty());
    run.ext.send(command("replace"));
    run.ext.send(action(old_n));
    run.ext.send(Input::Dismissed {
        notice: "m".into(),
        revision: old_m,
    });
    run.ext.send(command("marker"));
    drop(gate);
    let new_n = run.revision("n", "new");
    run.ext.send(action(new_n));
    run.ext.send(command("end"));
    run.logged("end", 2000 * MS);
    assert_eq!(run.ext.logs(), ["gate", "marker", "action n", "end"]);
}

/// A replacement the app never got (no room in the output queue in time)
/// leaves the notice on screen the current one: its events still arrive.
#[test]
fn a_replacement_that_is_never_delivered_keeps_the_shown_notices_events() {
    let dir = Scratch::new("lost-replacement");
    let mut run = start(REPLACES_NOTICES, dir.path());
    let old_n = run.revision("n", "old");
    run.revision("m", "old");
    for id in ["fill", "replace"] {
        run.ext.send(Input::Command { id: id.into() });
    }
    // Nothing is taken until the thread gives up on both replacements.
    let started = Instant::now();
    while !run
        .ext
        .logs()
        .iter()
        .any(|l| l.starts_with("dropped 2 outputs"))
    {
        assert!(started.elapsed() < OUTPUT_WAIT * 3, "{:?}", run.ext.logs());
        std::thread::sleep(10 * MS);
    }
    run.ext.send(Input::Action {
        notice: "n".into(),
        revision: old_n,
        action: "ok".into(),
    });
    run.ext.send(Input::Command { id: "end".into() });
    run.logged("end", 2000 * MS);
    assert!(
        run.ext.logs().iter().any(|l| l == "action n"),
        "{:?}",
        run.ext.logs()
    );
}

/// However many ids an extension uses, few are remembered, and forgetting one
/// never drops the events of a notice still on screen.
#[test]
fn remembered_revisions_are_bounded_and_a_forgotten_notice_keeps_its_events() {
    let mut revisions = Revisions::default();
    let shown = revisions.next();
    revisions.delivered("shown".into(), shown);
    let old = revisions.next();
    revisions.delivered("n".into(), old);
    for i in 0..REVISIONS_MAX {
        let revision = revisions.next();
        revisions.delivered(format!("id-{i}"), revision);
    }
    let new = revisions.next();
    revisions.delivered("n".into(), new);
    assert_eq!(revisions.current.len(), REVISIONS_MAX);
    assert!(!revisions.current.contains_key("shown"));
    assert!(!revisions.replaced("shown", shown));
    assert!(revisions.replaced("n", old));
    assert!(!revisions.replaced("n", new));
}

/// Playing an overlay again, or a new one after it ended, doesn't bring the
/// next frame forward: it still waits for the last one's cost.
#[test]
fn playing_again_keeps_the_wait_the_last_frame_earned() {
    let dir = Scratch::new("overlay-pace");
    let code = "
        gentle.canvas.draw(g => g.rect(0, 0, 10, 10, '#fff'));
        gentle.on('command', () => gentle.overlay.play(60000));
        gentle.overlay.play(60000);";
    with_worker(code, dir.path(), |worker, shared| {
        let canvas = |worker: &mut Worker, width, height, moving| {
            lock(&shared.latest).canvas = Some(Canvas {
                width,
                height,
                moving,
            });
            worker.read_canvas();
        };
        let play = |worker: &mut Worker| {
            worker.call(Call::Event("command"), |engine| {
                engine.emit("command", &json!({ "id": "play" }))
            });
        };
        canvas(worker, 100., 80., true);
        // The first one starts and draws at once.
        worker.expire_overlay(worker.now());
        assert!(worker.frame_due(worker.now()));
        worker.draw(worker.now());
        // As after a frame that cost 250 ms of CPU.
        let next = worker.now() + 1000 * MS;
        worker.next_frame = next;

        let started = worker.overlay.as_ref().unwrap().started.unwrap();
        play(worker);
        worker.expire_overlay(worker.now());
        assert!(worker.overlay.as_ref().unwrap().started.unwrap() > started);
        assert_eq!(worker.next_frame, next, "playing again");
        assert!(!worker.frame_due(next - MS));
        assert!(worker.frame_due(next));

        // It ends, the app takes its canvas away, and another one plays.
        worker.expire_overlay(worker.now() + 60_000 * MS);
        assert!(worker.overlay.is_none());
        canvas(worker, 0., 0., false);
        play(worker);
        canvas(worker, 100., 80., true);
        assert_eq!(worker.next_frame, next, "a new overlay");
        assert!(worker.frame_due(next));
    });
}
