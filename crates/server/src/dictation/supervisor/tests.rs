//! The supervisor with stand-ins: a shell script speaking the worker's
//! protocol (Unix only), downloads that never touch the network, and
//! minutes of milliseconds. Where a test needs the worker at a given point
//! (loading, mid-run), the stand-in waits there for a file the test
//! creates and says where it is with files of its own, so no test relies
//! on how long something takes.

use super::*;
use serde_json::json;
#[cfg(unix)]
use std::sync::atomic::AtomicUsize;

/// A fresh state folder, removed on drop, with every stand-in that signals
/// in it killed first: a test that fails while one waits at a gate leaves
/// none behind (holding the test's output open).
pub(crate) struct Scratch(pub(crate) PathBuf);

impl Scratch {
    /// Where the state folder of the test `name` goes.
    pub(crate) fn path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "gss-dictation-supervisor-{name}-{}",
            std::process::id()
        ))
    }

    pub(crate) fn new(name: &str) -> Self {
        let dir = Self::path(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        #[cfg(unix)]
        kill_stand_ins(&self.0.join("signals"));
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Kill each stand-in listed (`pid-<start>`) in `signals` that is still
/// this test process's child (so a process id reused since is left alone).
#[cfg(unix)]
fn kill_stand_ins(signals: &Path) {
    if !signals.is_dir() {
        return;
    }
    let _ = Command::new("sh")
        .arg("-c")
        .arg(
            r#"for file in "$1"/pid-*; do
  [ -f "$file" ] || continue
  pid=$(cat "$file")
  parent=$(ps -o ppid= -p "$pid" 2>/dev/null | tr -d ' ')
  [ "$parent" = "$2" ] && kill -9 "$pid" 2>/dev/null
done
exit 0"#,
        )
        .arg("sh")
        .arg(signals)
        .arg(std::process::id().to_string())
        .status();
}

pub(crate) const BASE: &str = "whisper-base-q5_k_m";
const SMALL: &str = "whisper-small-q5_k_m";

/// An engine for the stand-ins: any platform's does, as nothing runs it.
const NATIVE: Option<&NativeBundle> = Some(&catalog::NATIVE_BUNDLES[0]);

/// How long a test waits for something it is sure to see.
const WAIT: Duration = Duration::from_secs(10);

/// `id` downloaded: a file of its pinned size (sparse, so cheap) where it
/// is kept.
fn install(state: &Path, id: &str) {
    let model = catalog::model(id).unwrap();
    let path = fetch::model_path(state, model);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::File::create(&path)
        .unwrap()
        .set_len(model.bytes)
        .unwrap();
}

/// A stand-in worker, the `$SPAWN`th started. It lists one CPU, says
/// `loaded` after `$LOAD_DELAY` seconds (with `$LANGUAGES`, a JSON list,
/// as the codes a hint may name), then answers each run with
/// `<samples> <language or auto> <style>` (and ` preferring <codes>` when
/// the run has preferred codes, then ` identifying` when it carries the
/// identification model; the reply's `language` is the run's) after
/// `$RUN_DELAY` seconds; the runs of start number `$CRASH_ON` end it
/// instead. Starts listed in `$LANGID_FAIL_ON` say in `loaded` that the
/// identification model failed to load, and runs (`<start>-<run>`) in
/// `$RUN_LANGID_FAIL_ON` say so in their reply. An identification model
/// it is given (`--langid` at start, or with a run) that isn't there fails
/// the same way, and such a run says ` identifying a missing file`
/// instead. Started with `--list-devices`, it lists the CPU and ends.
///
/// With `$DIR` it signals there: `pid-<start>` (its process id) and
/// `args-<start>` (its arguments) as it starts, `overlap` if a worker
/// started before it is still alive then, and `running-<start>-<run>` once
/// it has a run's audio. Starts listed in `$LOAD_GATE` wait for
/// `load-<start>` before `loaded`, and those in `$RUN_GATE` for
/// `run-<start>-<run>` before answering a run (a stand-in whose `$DIR` is
/// gone ends instead of waiting for ever). Runs listed (as
/// `<start>-<run>`) in `$FAIL_ON` get an error reply, and in `$BACKEND_ON`
/// one the GPU's backend failed. Runs listed in `$HELPER_ON` get that
/// failure from a helper process once `reply-<start>-<run>` exists, while
/// the stand-in itself only sleeps (so a test can freeze it meanwhile).
/// Listing starts in `$LIST_GATE` signal `pid-<start>` and wait for
/// `list-<start>` before they list; those in `$LIST_FAIL` say the engine
/// found no Vulkan instead of listing.
#[cfg(unix)]
const WORKER: &str = r#"
devices='{"type":"devices","devices":[{"id":"cpu:0","name":"CPU","description":"Test CPU","kind":"cpu","type":"cpu","memoryTotal":0}]}'
listed() { case " $1 " in *" $2 "*) return 0 ;; esac; return 1; }
gate() { while [ ! -e "$DIR/$1" ]; do [ -d "$DIR" ] || exit 4; sleep 0.01; done; }
case " $* " in *" --list-devices "*)
  if listed "${LIST_GATE:-}" "$SPAWN"; then
    printf '%s' "$$" > "$DIR/new-$SPAWN" && mv "$DIR/new-$SPAWN" "$DIR/pid-$SPAWN"
    gate "list-$SPAWN"
  fi
  if listed "${LIST_FAIL:-}" "$SPAWN"; then
    printf '%s\n' '{"type":"error","id":null,"message":"no Vulkan"}'; exit 1
  fi
  printf '%s\n' "$devices"; exit 0 ;;
esac
if [ -n "${DIR:-}" ]; then
  for other in "$DIR"/pid-*; do
    [ -f "$other" ] && kill -0 "$(cat "$other")" 2>/dev/null && : > "$DIR/overlap"
  done
  printf '%s\n' "$*" > "$DIR/args-$SPAWN"
  printf '%s' "$$" > "$DIR/new-$SPAWN" && mv "$DIR/new-$SPAWN" "$DIR/pid-$SPAWN"
fi
listed "${LOAD_GATE:-}" "$SPAWN" && gate "load-$SPAWN"
sleep "${LOAD_DELAY:-0}"
broken=',"langidError":"the language identification model is broken"'
missing=',"langidError":"no language identification model there"'
news=''; listed "${LANGID_FAIL_ON:-}" "$SPAWN" && news=$broken
given=''; previous=''
for arg in "$@"; do [ "$previous" = --langid ] && given=$arg; previous=$arg; done
[ -n "$given" ] && [ ! -e "$given" ] && news=$missing
printf '%s\n' "$devices" '{"type":"loaded","backend":"cpu","device":"Test CPU","ms":5,"warmupMs":2'"${LANGUAGES:+,\"languages\":$LANGUAGES}$news"'}'
run=0
while IFS= read -r header; do
  run=$((run + 1))
  id=$(printf '%s' "$header" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  samples=$(printf '%s' "$header" | sed -n 's/.*"samples":\([0-9]*\).*/\1/p')
  language=$(printf '%s' "$header" | sed -n 's/.*"language":"\([^"]*\)".*/\1/p')
  style=$(printf '%s' "$header" | sed -n 's/.*"style":"\([^"]*\)".*/\1/p')
  preferred=$(printf '%s' "$header" | sed -n 's/.*"preferred":\[\([^]]*\)\].*/\1/p' | tr -d '"')
  identifying=''; lost=''
  carried=$(printf '%s' "$header" | sed -n 's/.*"langid":"\([^"]*\)".*/\1/p')
  if [ -n "$carried" ]; then
    if [ -e "$carried" ]; then identifying=' identifying'
    else identifying=' identifying a missing file'; lost=$missing; fi
  fi
  dd bs=1 count=$((samples * 4)) of=/dev/null 2>/dev/null
  [ "$SPAWN" = "${CRASH_ON:-}" ] && exit 3
  [ -n "${DIR:-}" ] && : > "$DIR/running-$SPAWN-$run"
  if listed "${HELPER_ON:-}" "$SPAWN-$run"; then
    (
      gate "reply-$SPAWN-$run"
      printf '{"type":"error","id":%s,"message":"vulkan: device lost","backend":true}\n' "$id"
    ) &
    exec sleep 60
  fi
  listed "${RUN_GATE:-}" "$SPAWN" && gate "run-$SPAWN-$run"
  sleep "${RUN_DELAY:-0}"
  if listed "${FAIL_ON:-}" "$SPAWN-$run"; then
    printf '{"type":"error","id":%s,"message":"the model refused it"}\n' "$id"
  elif listed "${BACKEND_ON:-}" "$SPAWN-$run"; then
    printf '{"type":"error","id":%s,"message":"vulkan: device lost","backend":true}\n' "$id"
  else
    news=$lost; listed "${RUN_LANGID_FAIL_ON:-}" "$SPAWN-$run" && news=$broken
    printf '{"type":"text","id":%s,"text":"%s %s %s%s%s","ms":1%s%s}\n' "$id" "$samples" "${language:-auto}" "${style:-verbatim}" "${preferred:+ preferring $preferred}" "$identifying" "${language:+,\"language\":\"$language\"}" "$news"
  fi
done
"#;

/// Downloads that do nothing.
pub(crate) fn no_fetch() -> Fetch {
    Box::new(|_, _, _, _| Ok(()))
}

/// The stand-in worker, with `env`, counting its starts in `spawned`.
#[cfg(unix)]
fn parts(spawned: &Arc<AtomicUsize>, env: &[(&'static str, &str)], fetch: Fetch) -> Parts {
    let spawned = spawned.clone();
    let env: Vec<(&'static str, String)> = env
        .iter()
        .map(|(key, value)| (*key, value.to_string()))
        .collect();
    Parts {
        program: Box::new(move || {
            let n = spawned.fetch_add(1, Ordering::SeqCst) + 1;
            let mut command = Command::new("sh");
            command
                .args(["-c", WORKER, "sh"])
                .env("SPAWN", n.to_string());
            for (key, value) in &env {
                command.env(key, value);
            }
            Ok(command)
        }),
        fetch,
        minute: Duration::from_secs(60),
        check: Duration::from_millis(10),
        load_timeout: Duration::from_secs(20),
        run_base: Duration::from_secs(20),
        native: NATIVE,
        stuck_grace: STUCK_GRACE,
    }
}

/// How long a load waits for a stuck stand-in: short, so a test about a
/// worker that stays stuck needn't wait the real grace.
const STUCK_GRACE: Duration = Duration::from_millis(100);

/// Parts whose worker can't start: for what must never get that far.
pub(crate) fn no_worker(fetch: Fetch) -> Parts {
    Parts {
        program: Box::new(|| anyhow::bail!("no worker in this test")),
        fetch,
        minute: Duration::from_secs(60),
        check: Duration::from_millis(10),
        load_timeout: Duration::from_secs(20),
        run_base: Duration::from_secs(20),
        native: NATIVE,
        stuck_grace: STUCK_GRACE,
    }
}

/// The engine downloaded: its folder with the file an unpacked one has.
#[cfg(unix)]
fn install_engine(state: &Path) {
    let dir = fetch::native_dir(state, NATIVE.unwrap());
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("contract.json"), "{}").unwrap();
}

/// A state folder with whisper base downloaded and chosen, plus
/// `settings`, and its dictation.
pub(crate) fn setup(name: &str, settings: Value, parts: Parts) -> (Scratch, Arc<Dictation>) {
    let scratch = Scratch::new(name);
    install(&scratch.0, BASE);
    let mut chosen = json!({"model": BASE});
    for (key, value) in settings.as_object().unwrap() {
        chosen[key] = value.clone();
    }
    let kept = DictationSettings::merged(&DictationSettings::default(), &chosen).unwrap();
    super::super::save(&scratch.0, &kept).unwrap();
    let dictation = Dictation::new(scratch.0.clone(), parts);
    (scratch, dictation)
}

/// A setup whose stand-in signals in a folder of the state folder (the
/// third), with `env` and its starts counted (the fourth); `tune` changes
/// its parts.
#[cfg(unix)]
pub(crate) fn staged(
    name: &str,
    settings: Value,
    env: &[(&'static str, &str)],
    tune: impl FnOnce(&mut Parts),
) -> (Scratch, Arc<Dictation>, PathBuf, Arc<AtomicUsize>) {
    let spawned = Arc::new(AtomicUsize::new(0));
    let signals = Scratch::path(name).join("signals");
    let dir = signals.to_str().unwrap().to_string();
    let mut env = env.to_vec();
    env.push(("DIR", &dir));
    let mut parts = parts(&spawned, &env, no_fetch());
    tune(&mut parts);
    let (scratch, dictation) = setup(name, settings, parts);
    std::fs::create_dir_all(&signals).unwrap();
    (scratch, dictation, signals, spawned)
}

/// Wait for `holds`, up to [`WAIT`].
fn eventually(what: &str, holds: impl Fn() -> bool) {
    let until = Instant::now() + WAIT;
    while !holds() {
        assert!(Instant::now() < until, "never: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Wait for `dictation`'s status to satisfy `ready`.
fn wait_for(dictation: &Dictation, ready: impl Fn(&DictationStatus) -> bool) -> DictationStatus {
    let until = Instant::now() + WAIT;
    loop {
        let status = dictation.status();
        if ready(&status) {
            return status;
        }
        assert!(Instant::now() < until, "still {status:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Wait for the stand-in's signal `name`.
#[cfg(unix)]
pub(crate) fn signalled(signals: &Path, name: &str) {
    eventually(&format!("the signal {name}"), || {
        signals.join(name).exists()
    });
}

/// Let the stand-in waiting for `name` go on.
#[cfg(unix)]
pub(crate) fn open(signals: &Path, name: &str) {
    std::fs::File::create(signals.join(name)).unwrap();
}

/// The process id of the `spawn`th stand-in, once it has started.
#[cfg(unix)]
fn pid(signals: &Path, spawn: usize) -> u32 {
    let name = format!("pid-{spawn}");
    signalled(signals, &name);
    std::fs::read_to_string(signals.join(name))
        .unwrap()
        .parse()
        .unwrap()
}

/// Whether the process `pid` exists, even as a zombie nobody reaped.
#[cfg(unix)]
fn exists(pid: u32) -> bool {
    Command::new("sh")
        .arg("-c")
        .arg(format!("kill -0 {pid} 2>/dev/null"))
        .status()
        .unwrap()
        .success()
}

/// Whether the process `pid` has ended (a zombie nobody reaped yet, or
/// gone).
#[cfg(unix)]
fn finished(pid: u32) -> bool {
    let out = Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    let state = String::from_utf8_lossy(&out.stdout);
    state.trim().is_empty() || state.trim_start().starts_with('Z')
}

/// Kill the process `pid` as a crash would, and wait for it to end.
#[cfg(unix)]
fn crash(pid: u32) {
    assert!(
        Command::new("sh")
            .arg("-c")
            .arg(format!("kill -9 {pid}"))
            .status()
            .unwrap()
            .success()
    );
    eventually(&format!("{pid} ended"), || finished(pid));
}

/// How many transcriptions wait for the worker.
#[cfg(unix)]
pub(crate) fn waiting(dictation: &Dictation) -> usize {
    dictation.lock().waiting
}

/// How many workers are counted alive.
fn workers_alive(dictation: &Dictation) -> usize {
    dictation.alive.slot().alive
}

/// Wait until the idle watcher has looked `times` more times.
#[cfg(unix)]
fn idle_checked(dictation: &Dictation, times: u64) {
    let from = dictation.idle_checks.load(Ordering::SeqCst);
    eventually("the idle watcher looked", || {
        dictation.idle_checks.load(Ordering::SeqCst) >= from + times
    });
}

/// Wait until no download is queued or under way.
fn downloads_done(dictation: &Dictation) {
    eventually("the downloads ended", || {
        !dictation
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .thread
    });
}

#[cfg(unix)]
fn text(dictation: &Arc<Dictation>, samples: usize, language: Option<&str>) -> String {
    dictation
        .transcribe(&vec![0.1; samples], language)
        .unwrap()
        .text
}

/// `transcribe` of `samples` on a thread of its own.
#[cfg(unix)]
pub(crate) fn transcribing(
    dictation: &Arc<Dictation>,
    samples: usize,
) -> std::thread::JoinHandle<Result<String, String>> {
    let dictation = dictation.clone();
    std::thread::spawn(move || {
        dictation
            .transcribe(&vec![0.1; samples], None)
            .map(|text| text.text)
    })
}

/// A thread's result; a failure if it doesn't end within [`WAIT`].
#[cfg(unix)]
pub(crate) fn joined<T: Send + 'static>(thread: std::thread::JoinHandle<T>) -> T {
    eventually("the thread ended", || thread.is_finished());
    thread.join().unwrap()
}

/// Told the state each time it changes.
fn told_states(dictation: &Dictation) -> Arc<Mutex<Vec<DictationStatus>>> {
    let told = Arc::new(Mutex::new(Vec::new()));
    let heard = told.clone();
    dictation.listen(move |status| heard.lock().unwrap().push(status.clone()));
    told
}

#[cfg(unix)]
#[test]
fn preload_returns_at_once_and_a_transcription_meanwhile_waits_for_the_load() {
    let (_scratch, dictation, signals, spawned) =
        staged("preload", json!({}), &[("LOAD_GATE", "1")], |_| {});
    // The worker can't load until its gate opens: preload returned first.
    dictation.preload().unwrap();
    assert_eq!(dictation.status().state, EngineState::Loading);
    pid(&signals, 1);
    // Asked again while loading: still the one load.
    dictation.preload().unwrap();
    let run = transcribing(&dictation, 4);
    eventually("the transcription waits", || waiting(&dictation) == 1);
    open(&signals, "load-1");
    assert_eq!(joined(run), Ok("4 auto verbatim".into()));
    let transcript = dictation.transcribe(&[0.1; 4], None).unwrap();
    assert_eq!(transcript.text, "4 auto verbatim");
    assert_eq!(transcript.ms, 1);
    assert_eq!(transcript.audio_ms, 0);
    let status = dictation.status();
    assert_eq!(status.state, EngineState::Loaded);
    assert_eq!(
        status.loaded,
        Some(LoadedStatus {
            backend: "cpu".into(),
            device: "Test CPU".into(),
            fallback: None,
        })
    );
    assert_eq!(status.installed, vec![BASE.to_string()]);
    assert_eq!(
        status.devices,
        vec![DeviceStatus {
            id: "cpu:0".into(),
            name: "CPU".into(),
            description: "Test CPU".into(),
            kind: "cpu".into(),
            device_type: "cpu".into(),
            memory_total: 0,
        }]
    );
    assert_eq!(spawned.load(Ordering::SeqCst), 1);
}

#[cfg(unix)]
#[test]
fn one_transcription_runs_at_a_time() {
    let spawned = Arc::new(AtomicUsize::new(0));
    let (_scratch, dictation) = setup(
        "one",
        json!({}),
        parts(&spawned, &[("RUN_DELAY", "0.3")], no_fetch()),
    );
    dictation.preload().unwrap();
    wait_for(&dictation, |status| status.state == EngineState::Loaded);
    let started = Instant::now();
    let runs: Vec<_> = (0..2).map(|_| transcribing(&dictation, 2)).collect();
    for run in runs {
        assert_eq!(joined(run), Ok("2 auto verbatim".into()));
    }
    // Each run takes at least 0.3 s: overlapping, both would end sooner.
    assert!(
        started.elapsed() >= Duration::from_millis(600),
        "overlapped"
    );
    assert_eq!(spawned.load(Ordering::SeqCst), 1);
}

/// With a minute of 20 ms, `2m` is 40 ms: an idle model goes; one being
/// transcribed with stays, however often the watcher looks, until the run
/// ends.
#[cfg(unix)]
#[test]
fn an_idle_model_is_unloaded_on_time_but_never_while_busy() {
    let (_scratch, dictation, signals, spawned) = staged(
        "idle",
        json!({"unloadAfter": "2m"}),
        &[("RUN_GATE", "1 2")],
        |parts| parts.minute = Duration::from_millis(20),
    );
    let run = transcribing(&dictation, 1);
    signalled(&signals, "running-1-1");
    eventually("well past due", || {
        dictation.lock().last_use.elapsed() > Duration::from_millis(200)
    });
    idle_checked(&dictation, 5);
    assert_eq!(dictation.status().state, EngineState::Loaded, "while busy");
    open(&signals, "run-1-1");
    assert_eq!(joined(run), Ok("1 auto verbatim".into()));
    wait_for(&dictation, |status| status.state == EngineState::Unloaded);
    assert_eq!(dictation.status().loaded, None);
    // The next use loads it again.
    let run = transcribing(&dictation, 1);
    signalled(&signals, "running-2-1");
    open(&signals, "run-2-1");
    assert_eq!(joined(run), Ok("1 auto verbatim".into()));
    assert_eq!(spawned.load(Ordering::SeqCst), 2);
}

#[cfg(unix)]
#[test]
fn a_model_kept_for_ever_is_never_unloaded() {
    let spawned = Arc::new(AtomicUsize::new(0));
    let mut parts = parts(&spawned, &[], no_fetch());
    parts.minute = Duration::from_millis(1);
    let (_scratch, dictation) = setup("never", json!({"unloadAfter": "never"}), parts);
    assert_eq!(text(&dictation, 1, None), "1 auto verbatim");
    eventually("long idle", || {
        dictation.lock().last_use.elapsed() > Duration::from_millis(100)
    });
    idle_checked(&dictation, 5);
    assert_eq!(dictation.status().state, EngineState::Loaded);
    assert_eq!(spawned.load(Ordering::SeqCst), 1);
}

#[cfg(unix)]
#[test]
fn a_crash_fails_the_engine_and_the_next_use_starts_a_new_worker() {
    let spawned = Arc::new(AtomicUsize::new(0));
    let (_scratch, dictation) = setup(
        "crash",
        json!({}),
        parts(&spawned, &[("CRASH_ON", "1")], no_fetch()),
    );
    let told = told_states(&dictation);
    let error = dictation.transcribe(&[0.1; 3], None).unwrap_err();
    assert!(error.contains("ended"), "{error}");
    let EngineState::Failed(reason) = dictation.status().state else {
        panic!("not failed");
    };
    assert_eq!(reason, error);
    assert!(
        told.lock()
            .unwrap()
            .iter()
            .any(|status| status.state == EngineState::Failed(reason.clone())),
        "the failure was told"
    );
    assert_eq!(text(&dictation, 3, None), "3 auto verbatim");
    assert_eq!(dictation.status().state, EngineState::Loaded);
    assert_eq!(spawned.load(Ordering::SeqCst), 2);
}

/// T2s.1, probe p10: a worker that died while idle, before the idle
/// watcher could find it, is replaced by the next transcription, which
/// gets its text.
#[cfg(unix)]
#[test]
fn a_worker_that_died_while_idle_is_replaced_by_the_next_transcription() {
    let (_scratch, dictation, signals, spawned) = staged("idlecrash", json!({}), &[], |parts| {
        parts.check = Duration::from_secs(3600)
    });
    assert_eq!(text(&dictation, 2, None), "2 auto verbatim");
    crash(pid(&signals, 1));
    assert_eq!(dictation.status().state, EngineState::Loaded);
    assert_eq!(text(&dictation, 2, None), "2 auto verbatim");
    assert_eq!(dictation.status().state, EngineState::Loaded);
    assert_eq!(spawned.load(Ordering::SeqCst), 2);
}

/// T2s.1: the idle watcher finds a worker that died while idle, fails the
/// engine saying how, and tells it; the next use starts a new one.
#[cfg(unix)]
#[test]
fn the_idle_watcher_finds_a_worker_that_died_and_says_so() {
    let (_scratch, dictation, signals, spawned) =
        staged("idledead", json!({"unloadAfter": "never"}), &[], |_| {});
    let told = told_states(&dictation);
    assert_eq!(text(&dictation, 2, None), "2 auto verbatim");
    crash(pid(&signals, 1));
    let status = wait_for(&dictation, |status| {
        matches!(status.state, EngineState::Failed(_))
    });
    let EngineState::Failed(reason) = status.state else {
        unreachable!("it failed")
    };
    assert!(
        reason.starts_with("the dictation worker stopped while idle ("),
        "{reason}"
    );
    assert!(
        told.lock()
            .unwrap()
            .iter()
            .any(|status| status.state == EngineState::Failed(reason.clone()))
    );
    assert_eq!(text(&dictation, 2, None), "2 auto verbatim");
    assert_eq!(spawned.load(Ordering::SeqCst), 2);
}

/// T2s.2: two transcriptions wait for one load; the run that gets the
/// worker crashes it, and the other starts a new worker instead of failing
/// with that crash.
#[cfg(unix)]
#[test]
fn a_waiter_never_inherits_another_runs_crash() {
    let (_scratch, dictation, signals, spawned) = staged(
        "inherit",
        json!({}),
        &[("LOAD_GATE", "1"), ("CRASH_ON", "1")],
        |_| {},
    );
    let runs = [transcribing(&dictation, 1), transcribing(&dictation, 1)];
    eventually("both wait for the load", || waiting(&dictation) == 2);
    open(&signals, "load-1");
    let mut results: Vec<_> = runs.into_iter().map(joined).collect();
    results.sort();
    assert_eq!(results[0], Ok("1 auto verbatim".into()), "{results:?}");
    let error = results[1].clone().unwrap_err();
    assert!(error.contains("ended"), "{error}");
    assert_eq!(spawned.load(Ordering::SeqCst), 2);
}

/// T2s.3: a run that doesn't answer in time kills its worker; the next
/// transcription gets its own text from a new one.
#[cfg(unix)]
#[test]
fn a_timed_out_run_kills_its_worker_and_the_next_gets_a_new_one() {
    let (_scratch, dictation, signals, spawned) =
        staged("timeout", json!({}), &[("RUN_GATE", "1")], |parts| {
            parts.run_base = Duration::from_millis(300)
        });
    // The first worker's gate never opens.
    assert_eq!(
        dictation.transcribe(&[0.1; 2], None).err().as_deref(),
        Some("the dictation worker did not transcribe in time")
    );
    let first = pid(&signals, 1);
    eventually("the first worker is gone", || !exists(first));
    assert_eq!(text(&dictation, 3, None), "3 auto verbatim");
    assert_eq!(spawned.load(Ordering::SeqCst), 2);
}

/// T2s.3: a run the worker answered with an error leaves it in use.
#[cfg(unix)]
#[test]
fn a_run_that_failed_cleanly_keeps_its_worker() {
    let spawned = Arc::new(AtomicUsize::new(0));
    let (_scratch, dictation) = setup(
        "cleanfail",
        json!({}),
        parts(&spawned, &[("FAIL_ON", "1-1")], no_fetch()),
    );
    assert_eq!(
        dictation.transcribe(&[0.1; 2], None).err().as_deref(),
        Some("the model refused it")
    );
    assert_eq!(dictation.status().state, EngineState::Loaded);
    assert_eq!(text(&dictation, 2, None), "2 auto verbatim");
    assert_eq!(spawned.load(Ordering::SeqCst), 1);
}

/// T2s.4, probe p1: a change of device while the model loads kills that
/// worker at once; the next use starts a fresh one.
#[cfg(unix)]
#[test]
fn changing_the_device_while_loading_kills_that_worker_at_once() {
    let (_scratch, dictation, signals, spawned) =
        staged("loadkill", json!({}), &[("LOAD_GATE", "1")], |_| {});
    dictation.preload().unwrap();
    let loading = pid(&signals, 1);
    dictation
        .change(&json!({"device": {"kind": "cpu"}}))
        .unwrap();
    assert_eq!(dictation.status().state, EngineState::Unloaded);
    // Killed without its gate ever opening.
    eventually("the loading worker is gone", || !exists(loading));
    assert_eq!(dictation.status().state, EngineState::Unloaded);
    assert_eq!(text(&dictation, 1, None), "1 auto verbatim");
    assert_eq!(spawned.load(Ordering::SeqCst), 2);
    assert!(!signals.join("overlap").exists(), "two workers at once");
}

/// Probe p2: a transcription waiting for a load that a change overtakes
/// loads again with the new settings and gets its text.
#[cfg(unix)]
#[test]
fn a_transcription_waiting_for_an_overtaken_load_loads_again() {
    let (_scratch, dictation, signals, spawned) =
        staged("overtaken", json!({}), &[("LOAD_GATE", "1")], |_| {});
    let run = transcribing(&dictation, 2);
    pid(&signals, 1);
    dictation
        .change(&json!({"device": {"kind": "cpu", "threads": 2}}))
        .unwrap();
    assert_eq!(joined(run), Ok("2 auto verbatim".into()));
    let args = std::fs::read_to_string(signals.join("args-2")).unwrap();
    assert!(args.contains(r#"{"kind":"cpu","threads":2}"#), "{args}");
    assert_eq!(spawned.load(Ordering::SeqCst), 2);
}

/// T2s.4, probe p3: an unload mid-run returns at once (the run is still
/// held), the run still gets its text, and then its worker is killed.
#[cfg(unix)]
#[test]
fn unloading_mid_run_lets_the_run_finish_then_kills_its_worker() {
    let (_scratch, dictation, signals, spawned) =
        staged("midrun", json!({}), &[("RUN_GATE", "1")], |_| {});
    let run = transcribing(&dictation, 2);
    signalled(&signals, "running-1-1");
    let worker = pid(&signals, 1);
    let unloading = {
        let dictation = dictation.clone();
        std::thread::spawn(move || dictation.unload())
    };
    joined(unloading);
    assert_eq!(dictation.status().state, EngineState::Unloaded);
    assert!(exists(worker), "killed mid-run");
    open(&signals, "run-1-1");
    assert_eq!(joined(run), Ok("2 auto verbatim".into()));
    eventually("the worker is gone", || !exists(worker));
    assert_eq!(dictation.status().state, EngineState::Unloaded);
    assert_eq!(spawned.load(Ordering::SeqCst), 1);
}

/// T2s.4: a load asked for while an unloaded worker still finishes its run
/// starts its worker only once that one is gone.
#[cfg(unix)]
#[test]
fn never_two_workers_at_once() {
    let (_scratch, dictation, signals, spawned) =
        staged("twoworkers", json!({}), &[("RUN_GATE", "1 2")], |_| {});
    let first = transcribing(&dictation, 1);
    signalled(&signals, "running-1-1");
    dictation.unload();
    let second = transcribing(&dictation, 1);
    eventually("a new load", || {
        dictation.status().state == EngineState::Loading
    });
    open(&signals, "run-1-1");
    assert_eq!(joined(first), Ok("1 auto verbatim".into()));
    signalled(&signals, "running-2-1");
    open(&signals, "run-2-1");
    assert_eq!(joined(second), Ok("1 auto verbatim".into()));
    assert!(!signals.join("overlap").exists(), "two workers at once");
    assert_eq!(spawned.load(Ordering::SeqCst), 2);
}

/// Probe p6: a load and a run each get their own time: a run longer than
/// a load's time gets its text; a load longer than it fails.
#[cfg(unix)]
#[test]
fn a_load_and_a_run_each_have_their_own_time() {
    let (_scratch, dictation, signals, _spawned) = staged(
        "times",
        json!({}),
        &[("RUN_GATE", "1"), ("LOAD_GATE", "2")],
        |parts| parts.load_timeout = Duration::from_millis(400),
    );
    let run = transcribing(&dictation, 1);
    signalled(&signals, "running-1-1");
    // Held past a load's time.
    std::thread::sleep(Duration::from_millis(600));
    open(&signals, "run-1-1");
    assert_eq!(joined(run), Ok("1 auto verbatim".into()));
    dictation.unload();
    // The second worker's load gate never opens.
    let error = "the dictation worker did not load the model in time";
    assert_eq!(
        dictation.transcribe(&[0.1], None).err().as_deref(),
        Some(error)
    );
    assert_eq!(dictation.status().state, EngineState::Failed(error.into()));
}

/// T2s.5, probe p7: a model loading is not deleted.
#[cfg(unix)]
#[test]
fn a_model_is_not_deleted_while_it_loads() {
    let (_scratch, dictation, signals, _spawned) =
        staged("delload", json!({}), &[("LOAD_GATE", "1")], |_| {});
    dictation.preload().unwrap();
    pid(&signals, 1);
    assert_eq!(
        dictation.delete(BASE),
        Err("Whisper base (Q5_K_M) is loading; unload it first".to_string())
    );
    assert_eq!(dictation.status().installed, vec![BASE.to_string()]);
    open(&signals, "load-1");
    wait_for(&dictation, |status| status.state == EngineState::Loaded);
}

/// T2s.7, probe p9: the server stopping frees a transcription waiting for
/// a load at once, kills the loading worker, and nothing loads after.
#[cfg(unix)]
#[test]
fn after_shutdown_who_waits_is_told_and_nothing_loads() {
    let (_scratch, dictation, signals, spawned) =
        staged("shutdown", json!({}), &[("LOAD_GATE", "1")], |_| {});
    let run = transcribing(&dictation, 1);
    let loading = pid(&signals, 1);
    eventually("the transcription waits", || waiting(&dictation) == 1);
    dictation.shutdown();
    assert_eq!(joined(run), Err(STOPPING.into()));
    eventually("the loading worker is gone", || !exists(loading));
    assert_eq!(dictation.preload(), Err(STOPPING.into()));
    assert_eq!(
        dictation.transcribe(&[0.1], None).err().as_deref(),
        Some(STOPPING)
    );
    assert_eq!(dictation.status().state, EngineState::Unloaded);
    assert_eq!(spawned.load(Ordering::SeqCst), 1);
}

/// T2s.7: the server stopping kills a worker mid-run too.
#[cfg(unix)]
#[test]
fn shutdown_kills_a_worker_mid_run() {
    let (_scratch, dictation, signals, _spawned) =
        staged("shutrun", json!({}), &[("RUN_GATE", "1")], |_| {});
    let run = transcribing(&dictation, 1);
    signalled(&signals, "running-1-1");
    let worker = pid(&signals, 1);
    dictation.shutdown();
    let error = joined(run).unwrap_err();
    assert!(error.contains("ended"), "{error}");
    eventually("the worker is gone", || !exists(worker));
}

/// T2t.1 (VP3): a run left running by an unload is the run's own worker
/// no longer in the engine; the server stopping kills it all the same.
#[cfg(unix)]
#[test]
fn shutdown_kills_a_run_left_running_by_an_unload() {
    let (_scratch, dictation, signals, _spawned) =
        staged("shutunload", json!({}), &[("RUN_GATE", "1")], |_| {});
    let run = transcribing(&dictation, 1);
    signalled(&signals, "running-1-1");
    let worker = pid(&signals, 1);
    dictation.unload();
    assert!(exists(worker), "killed mid-run by the unload");
    dictation.shutdown();
    let error = joined(run).unwrap_err();
    assert!(error.contains("ended"), "{error}");
    eventually("the worker is gone", || !exists(worker));
}

/// T2t.1/T2t.4 (VP4): a transcription waiting for a load whose client left
/// is told so as soon as the server says a client left, and frees its
/// place, while the load still goes on.
#[cfg(unix)]
#[test]
fn a_waiter_whose_client_left_during_a_load_frees_its_place() {
    let (_scratch, dictation, signals, _spawned) =
        staged("leftload", json!({}), &[("LOAD_GATE", "1")], |_| {});
    let left = Arc::new(AtomicBool::new(false));
    let run = {
        let (dictation, left) = (dictation.clone(), left.clone());
        std::thread::spawn(move || {
            dictation
                .transcribe_for(&[0.1], None, &|| left.load(Ordering::SeqCst), None)
                .map(|text| text.text)
        })
    };
    pid(&signals, 1);
    eventually("the transcription waits", || waiting(&dictation) == 1);
    left.store(true, Ordering::SeqCst);
    dictation.client_left();
    assert_eq!(joined(run), Err(GONE.into()));
    assert_eq!(waiting(&dictation), 0);
    assert_eq!(dictation.status().state, EngineState::Loading);
    open(&signals, "load-1");
    wait_for(&dictation, |status| status.state == EngineState::Loaded);
}

/// T2t.5: a check of the client that panics counts as the client gone: the
/// transcription is told, and its place is freed.
#[cfg(unix)]
#[test]
fn a_gone_check_that_panics_frees_its_place() {
    let (_scratch, dictation, signals, _spawned) =
        staged("gonepanic", json!({}), &[("LOAD_GATE", "1")], |_| {});
    dictation.preload().unwrap();
    pid(&signals, 1);
    let run = {
        let dictation = dictation.clone();
        std::thread::spawn(move || {
            dictation
                .transcribe_for(&[0.1], None, &|| panic!("the host state is poisoned"), None)
                .map(|text| text.text)
        })
    };
    assert_eq!(joined(run), Err(GONE.into()));
    assert_eq!(waiting(&dictation), 0);
    open(&signals, "load-1");
    assert_eq!(text(&dictation, 1, None), "1 auto verbatim");
}

/// T2t.2 (VP5): the run the GPU lost reloads on the CPU even with four
/// others waiting (never told dictation is busy), and runs first there.
#[cfg(unix)]
#[test]
fn a_cpu_fallback_skips_the_waiting_cap_and_keeps_its_place() {
    let (_scratch, dictation, signals, spawned) = staged(
        "fallbackbusy",
        json!({}),
        &[("RUN_GATE", "1 2"), ("BACKEND_ON", "1-1")],
        |_| {},
    );
    let first = transcribing(&dictation, 3);
    signalled(&signals, "running-1-1");
    let others: Vec<_> = (0..MAX_WAITING)
        .map(|_| transcribing(&dictation, 1))
        .collect();
    eventually("four wait", || waiting(&dictation) == MAX_WAITING);
    open(&signals, "run-1-1");
    signalled(&signals, "running-2-1");
    // The four others still wait: the one running is the first.
    assert_eq!(waiting(&dictation), MAX_WAITING);
    open(&signals, "run-2-1");
    assert_eq!(joined(first), Ok("3 auto verbatim".into()));
    for run in 2..=MAX_WAITING + 1 {
        open(&signals, &format!("run-2-{run}"));
    }
    for other in others {
        assert_eq!(joined(other), Ok("1 auto verbatim".into()));
    }
    assert_eq!(spawned.load(Ordering::SeqCst), 2);
}

/// T2t.6: a model is marked as being deleted before its file goes, so a
/// download asked for right after is refused at once.
#[cfg(unix)]
#[test]
fn a_model_marked_for_deletion_refuses_a_download_at_once() {
    let (_scratch, dictation, _signals, _spawned) =
        staged("delmark", json!({"model": SMALL}), &[], |_| {});
    let model = dictation.begin_delete(BASE).unwrap();
    assert_eq!(
        dictation.download(BASE, |_| {}),
        Err("Whisper base (Q5_K_M) is being deleted".to_string())
    );
    assert_eq!(
        dictation.begin_delete(BASE).err().as_deref(),
        Some("Whisper base (Q5_K_M) is being deleted")
    );
    dictation.finish_delete(model).unwrap();
    assert!(dictation.status().installed.is_empty());
    downloads_done(&dictation);
}

/// T2t.7: devices asked for while the model loads start no worker of their
/// own (the loading worker lists them), so two workers never run at once.
#[cfg(unix)]
#[test]
fn listing_devices_while_loading_starts_no_worker() {
    let (_scratch, dictation, signals, spawned) =
        staged("listload", json!({}), &[("LOAD_GATE", "1")], |_| {});
    dictation.preload().unwrap();
    pid(&signals, 1);
    assert_eq!(dictation.list_devices(), Ok(()));
    assert_eq!(spawned.load(Ordering::SeqCst), 1);
    open(&signals, "load-1");
    let status = wait_for(&dictation, |status| status.state == EngineState::Loaded);
    assert_eq!(status.devices.len(), 1);
}

/// T2s.8: one transcription runs and four wait; a sixth is told dictation
/// is busy, and the others all get their text.
#[cfg(unix)]
#[test]
fn at_most_four_transcriptions_wait() {
    let (_scratch, dictation, signals, spawned) =
        staged("busy", json!({}), &[("RUN_GATE", "1")], |_| {});
    let mut runs = vec![transcribing(&dictation, 1)];
    signalled(&signals, "running-1-1");
    runs.extend((0..MAX_WAITING).map(|_| transcribing(&dictation, 1)));
    eventually("four wait", || waiting(&dictation) == MAX_WAITING);
    assert_eq!(
        dictation.transcribe(&[0.1], None).err().as_deref(),
        Some(BUSY)
    );
    for run in 1..=MAX_WAITING + 1 {
        open(&signals, &format!("run-1-{run}"));
    }
    for run in runs {
        assert_eq!(joined(run), Ok("1 auto verbatim".into()));
    }
    assert_eq!(spawned.load(Ordering::SeqCst), 1);
}

/// T2s.8: a transcription waiting whose client left is dropped when its
/// turn comes, never run.
#[cfg(unix)]
#[test]
fn a_waiting_transcription_whose_client_left_is_dropped() {
    let (_scratch, dictation, signals, _spawned) =
        staged("left", json!({}), &[("RUN_GATE", "1")], |_| {});
    let first = transcribing(&dictation, 1);
    signalled(&signals, "running-1-1");
    let left = Arc::new(AtomicBool::new(false));
    let second = {
        let (dictation, left) = (dictation.clone(), left.clone());
        std::thread::spawn(move || {
            dictation
                .transcribe_for(&[0.1], None, &|| left.load(Ordering::SeqCst), None)
                .map(|text| text.text)
        })
    };
    eventually("the second waits", || waiting(&dictation) == 1);
    left.store(true, Ordering::SeqCst);
    open(&signals, "run-1-1");
    assert_eq!(joined(first), Ok("1 auto verbatim".into()));
    assert_eq!(joined(second), Err(GONE.into()));
    // The worker's next run is the next client's.
    let third = transcribing(&dictation, 1);
    signalled(&signals, "running-1-2");
    open(&signals, "run-1-2");
    assert_eq!(joined(third), Ok("1 auto verbatim".into()));
}

/// T2s.13: a run the GPU's backend fails (a device lost after the warm-up)
/// loads the model on the CPU, once, and says why; failing there too is
/// the answer. A change of device tries the GPU again.
#[cfg(unix)]
#[test]
fn a_gpu_lost_mid_run_reloads_on_the_cpu_once_and_says_so() {
    let (_scratch, dictation, signals, spawned) =
        staged("gpulost", json!({}), &[("BACKEND_ON", "1-1 2-1")], |_| {});
    let told = told_states(&dictation);
    assert_eq!(
        dictation.transcribe(&[0.1; 2], None).err().as_deref(),
        Some("vulkan: device lost")
    );
    let args = std::fs::read_to_string(signals.join("args-2")).unwrap();
    assert!(args.contains(r#"--device {"kind":"cpu"}"#), "{args}");
    let reason = "the GPU failed a transcription (vulkan: device lost); dictation runs on the CPU";
    let status = dictation.status();
    assert_eq!(status.state, EngineState::Loaded);
    assert_eq!(
        status.loaded.and_then(|loaded| loaded.fallback).as_deref(),
        Some(reason)
    );
    assert!(told.lock().unwrap().iter().any(|status| {
        status
            .loaded
            .as_ref()
            .and_then(|loaded| loaded.fallback.as_deref())
            == Some(reason)
    }));
    assert_eq!(text(&dictation, 2, None), "2 auto verbatim");
    assert_eq!(spawned.load(Ordering::SeqCst), 2);
    dictation
        .change(&json!({"device": {"kind": "gpu", "id": "cpu:0"}}))
        .unwrap();
    dictation
        .change(&json!({"device": {"kind": "auto"}}))
        .unwrap();
    assert_eq!(text(&dictation, 2, None), "2 auto verbatim");
    let args = std::fs::read_to_string(signals.join("args-3")).unwrap();
    assert!(args.contains(r#"--device {"kind":"auto"}"#), "{args}");
    assert_eq!(dictation.status().loaded.unwrap().fallback, None);
}

/// T4s.1: a transcription given a time for its turn that started its run
/// in time keeps going past that time, the reload on the CPU after a lost
/// GPU included: it gets its text, never [`LATE`].
#[cfg(unix)]
#[test]
fn a_run_started_in_time_reloads_on_the_cpu_past_its_time_for_a_turn() {
    let (_scratch, dictation, signals, spawned) = staged(
        "gpulate",
        json!({}),
        &[("RUN_GATE", "1"), ("BACKEND_ON", "1-1"), ("LOAD_GATE", "2")],
        |_| {},
    );
    let by = Instant::now() + Duration::from_millis(500);
    let run = {
        let dictation = dictation.clone();
        std::thread::spawn(move || {
            dictation
                .transcribe_for(&[0.1], None, &|| false, Some(by))
                .map(|text| text.text)
        })
    };
    signalled(&signals, "running-1-1");
    std::thread::sleep(by.saturating_duration_since(Instant::now()) + Duration::from_millis(100));
    open(&signals, "run-1-1");
    // The CPU's load waits past that time; the run waits for it.
    signalled(&signals, "pid-2");
    open(&signals, "load-2");
    assert_eq!(joined(run), Ok("1 auto verbatim".into()));
    assert_eq!(spawned.load(Ordering::SeqCst), 2);
}

/// T2s.13: the run the GPU lost gets its text on the CPU.
#[cfg(unix)]
#[test]
fn a_run_the_gpu_lost_gets_its_text_on_the_cpu() {
    let spawned = Arc::new(AtomicUsize::new(0));
    let (_scratch, dictation) = setup(
        "gputext",
        json!({}),
        parts(&spawned, &[("BACKEND_ON", "1-1")], no_fetch()),
    );
    assert_eq!(text(&dictation, 3, None), "3 auto verbatim");
    assert!(dictation.status().loaded.unwrap().fallback.is_some());
    assert_eq!(spawned.load(Ordering::SeqCst), 2);
}

/// T2s.13: on the CPU by the settings, a backend failure is only that
/// run's error.
#[cfg(unix)]
#[test]
fn a_backend_failure_on_the_cpu_is_only_that_runs_error() {
    let spawned = Arc::new(AtomicUsize::new(0));
    let (_scratch, dictation) = setup(
        "cpuback",
        json!({"device": {"kind": "cpu"}}),
        parts(&spawned, &[("BACKEND_ON", "1-1")], no_fetch()),
    );
    assert_eq!(
        dictation.transcribe(&[0.1], None).err().as_deref(),
        Some("vulkan: device lost")
    );
    assert_eq!(text(&dictation, 1, None), "1 auto verbatim");
    assert_eq!(dictation.status().loaded.unwrap().fallback, None);
    assert_eq!(spawned.load(Ordering::SeqCst), 1);
}

#[cfg(unix)]
#[test]
fn changing_what_the_model_was_loaded_with_unloads_it() {
    let spawned = Arc::new(AtomicUsize::new(0));
    let (scratch, dictation) = setup("change", json!({}), parts(&spawned, &[], no_fetch()));
    install(&scratch.0, SMALL);
    text(&dictation, 1, None);
    // Not what it was loaded with: it stays.
    dictation
        .change(&json!({"unloadAfter": "10m", "language": "es", "style": "clean"}))
        .unwrap();
    assert_eq!(dictation.status().state, EngineState::Loaded);
    for change in [
        json!({"device": {"kind": "cpu", "threads": 2}}),
        json!({"model": SMALL}),
        json!({"engine": "gentle-voice"}),
    ] {
        if dictation.status().settings.engine == EngineKind::TranscribeCpp {
            text(&dictation, 1, None);
            assert_eq!(dictation.status().state, EngineState::Loaded, "{change}");
        }
        dictation.change(&change).unwrap();
        assert_eq!(dictation.status().state, EngineState::Unloaded, "{change}");
    }
    assert_eq!(spawned.load(Ordering::SeqCst), 3);
    assert_eq!(
        super::super::load(&scratch.0).unwrap().model.as_deref(),
        Some(SMALL)
    );
}

#[cfg(unix)]
#[test]
fn a_loaded_model_is_not_deleted_until_it_is_unloaded() {
    let spawned = Arc::new(AtomicUsize::new(0));
    let (scratch, dictation) = setup("delete", json!({}), parts(&spawned, &[], no_fetch()));
    text(&dictation, 1, None);
    assert_eq!(
        dictation.delete(BASE),
        Err("Whisper base (Q5_K_M) is loaded; unload it first".to_string())
    );
    assert_eq!(dictation.status().installed, vec![BASE.to_string()]);
    dictation.unload();
    assert_eq!(dictation.status().state, EngineState::Unloaded);
    dictation.delete(BASE).unwrap();
    assert!(dictation.status().installed.is_empty());
    assert!(!fetch::model_path(&scratch.0, catalog::model(BASE).unwrap()).exists());
    assert_eq!(
        dictation.delete("whisper-tiny"),
        Err("whisper-tiny is not a dictation model".to_string())
    );
}

#[cfg(unix)]
#[test]
fn the_language_asked_for_wins_over_the_setting_and_the_style_is_sent() {
    let spawned = Arc::new(AtomicUsize::new(0));
    let (_scratch, dictation) = setup(
        "language",
        json!({"language": "es", "style": "clean"}),
        parts(&spawned, &[], no_fetch()),
    );
    assert_eq!(text(&dictation, 2, None), "2 es clean");
    assert_eq!(text(&dictation, 2, Some("fr")), "2 fr clean");
    dictation
        .change(&json!({"language": null, "style": "verbatim"}))
        .unwrap();
    assert_eq!(text(&dictation, 2, None), "2 auto verbatim");
    assert_eq!(spawned.load(Ordering::SeqCst), 1);
}

#[cfg(unix)]
#[test]
fn the_devices_are_listed_by_a_worker_of_their_own_until_one_is_loaded() {
    let spawned = Arc::new(AtomicUsize::new(0));
    let (_scratch, dictation) = setup("devices", json!({}), parts(&spawned, &[], no_fetch()));
    dictation.list_devices().unwrap();
    assert_eq!(dictation.status().devices.len(), 1);
    assert_eq!(dictation.status().state, EngineState::Unloaded);
    assert_eq!(spawned.load(Ordering::SeqCst), 1);
    text(&dictation, 1, None);
    dictation.list_devices().unwrap();
    assert_eq!(spawned.load(Ordering::SeqCst), 2);
}

/// What stops a load before any worker starts is said at once: nothing
/// chosen, a model not downloaded, the engine not there yet, audio that
/// isn't there or is too long.
#[test]
fn what_cannot_be_loaded_or_transcribed_says_why_before_any_worker_starts() {
    let scratch = Scratch::new("why");
    let dictation = Dictation::new(scratch.0.clone(), no_worker(no_fetch()));
    let none = "choose a dictation model first".to_string();
    assert_eq!(dictation.preload(), Err(none.clone()));
    assert_eq!(dictation.transcribe(&[0.1], None).err(), Some(none));
    dictation.change(&json!({"model": SMALL})).unwrap();
    let missing =
        "the model Whisper small (Q5_K_M) (whisper-small-q5_k_m) is not downloaded; download it first"
            .to_string();
    assert_eq!(dictation.preload(), Err(missing.clone()));
    assert_eq!(dictation.transcribe(&[0.1], None).err(), Some(missing));
    dictation
        .change(&json!({"engine": "gentle-voice"}))
        .unwrap();
    assert_eq!(dictation.preload(), Err(NOT_YET.to_string()));
    assert_eq!(dictation.list_devices(), Err(NOT_YET.to_string()));
    assert_eq!(
        dictation.transcribe(&[], None).err().as_deref(),
        Some("no audio to transcribe")
    );
    let too_long = vec![0.0; MAX_AUDIO_SAMPLES + 1];
    assert_eq!(
        dictation.transcribe(&too_long, None).err().as_deref(),
        Some("audio must be at most 5 minutes (4800000 samples at 16 kHz)")
    );
    assert_eq!(dictation.status().state, EngineState::Unloaded);
}

/// T2s.11: where transcribe.cpp has no engine, a load says so before any
/// worker starts.
#[test]
fn a_platform_with_no_engine_says_so() {
    let mut parts = no_worker(no_fetch());
    parts.native = None;
    let (_scratch, dictation) = setup("nolane", json!({}), parts);
    let error = dictation.preload().unwrap_err();
    assert!(
        error.starts_with("transcribe.cpp has no engine for "),
        "{error}"
    );
    assert_eq!(dictation.status().state, EngineState::Unloaded);
}

/// A load a client waits for that fails is its answer; it fails the engine
/// with the reason, and the worker never started more than asked.
#[test]
fn a_load_that_fails_is_the_answer_of_who_waited_for_it() {
    let (_scratch, dictation) = setup("loadfail", json!({}), no_worker(no_fetch()));
    let error = dictation.transcribe(&[0.1], None).unwrap_err();
    assert_eq!(error, "no worker in this test");
    assert_eq!(dictation.status().state, EngineState::Failed(error));
}

#[test]
fn an_invalid_change_keeps_what_was_kept() {
    let scratch = Scratch::new("invalid");
    let dictation = Dictation::new(scratch.0.clone(), no_worker(no_fetch()));
    dictation.change(&json!({"unloadAfter": "1h"})).unwrap();
    let file = scratch.0.join("dictation.json");
    let before = std::fs::read_to_string(&file).unwrap();
    assert_eq!(
        dictation.change(&json!({"unloadAfter": "2m", "style": "pretty"})),
        Err("style must be verbatim or clean".to_string())
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
    assert_eq!(dictation.status().settings.unload_after, UnloadAfter::Hour1);
}

/// Settings kept that can't be read are never overwritten by a change.
#[test]
fn settings_that_cannot_be_read_refuse_a_change() {
    let scratch = Scratch::new("unreadable");
    let file = scratch.0.join("dictation.json");
    std::fs::create_dir_all(&file).unwrap();
    let dictation = Dictation::new(scratch.0.clone(), no_worker(no_fetch()));
    let error = dictation.change(&json!({"language": "es"})).unwrap_err();
    assert!(
        error.starts_with(&format!("could not read {}", file.display())),
        "{error}"
    );
    assert!(file.is_dir(), "the settings were overwritten");
}

/// Changes at once each keep their field: none is lost to another.
#[test]
fn changes_at_once_lose_nothing() {
    let scratch = Scratch::new("race");
    let dictation = Dictation::new(scratch.0.clone(), no_worker(no_fetch()));
    let changes = [
        json!({"language": "es"}),
        json!({"style": "clean"}),
        json!({"unloadAfter": "1h"}),
        json!({"device": {"kind": "cpu", "threads": 3}}),
        json!({"model": SMALL}),
    ];
    std::thread::scope(|scope| {
        for change in &changes {
            let dictation = &dictation;
            scope.spawn(move || dictation.change(change).unwrap());
        }
    });
    let kept = super::super::load(&scratch.0).unwrap();
    assert_eq!(kept.language.as_deref(), Some("es"));
    assert_eq!(kept.style, Style::Clean);
    assert_eq!(kept.unload_after, UnloadAfter::Hour1);
    assert_eq!(kept.device, Device::Cpu(Some(3)));
    assert_eq!(kept.model.as_deref(), Some(SMALL));
    assert_eq!(dictation.status().settings, kept);
}

/// A download that waits for its gate (`engine` for the engine, `models`
/// for a model) to open before it ends, recording each target it is asked
/// for in `asked`, telling 5 of 10 bytes, and, with `keep`, keeping a
/// model once let through (cancelled, nothing).
fn gated(
    asked: &Arc<Mutex<Vec<&'static str>>>,
    engine: &Arc<AtomicBool>,
    models: &Arc<AtomicBool>,
    keep: bool,
) -> Fetch {
    let (asked, engine, models) = (asked.clone(), engine.clone(), models.clone());
    Box::new(move |state, target, progress, cancel| {
        asked.lock().unwrap().push(target.name());
        progress(5, 10);
        let gate = match target {
            Target::Native => &engine,
            Target::Model(_) => &models,
        };
        while !gate.load(Ordering::SeqCst) {
            if cancel.load(Ordering::SeqCst) {
                return Err(FetchError::Cancelled);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        if let Target::Model(model) = target
            && keep
        {
            install(state, model.id);
        }
        Ok(())
    })
}

/// How each download a report was told of ended.
type Reported = mpsc::Receiver<Result<(), String>>;

/// A report that sends how each download it is told of ended.
fn ended() -> (
    impl Fn(Result<(), String>) + Send + Sync + 'static,
    Reported,
) {
    let (sender, receiver) = mpsc::channel();
    (
        move |ended| {
            let _ = sender.send(ended);
        },
        receiver,
    )
}

#[test]
fn a_second_download_of_the_same_model_joins_the_first() {
    let scratch = Scratch::new("join");
    let (asked, open, gate) = (
        Arc::default(),
        Arc::new(AtomicBool::new(true)),
        Arc::new(AtomicBool::new(false)),
    );
    // Nothing kept: a second request not joined would be fetched again.
    let dictation = Dictation::new(
        scratch.0.clone(),
        no_worker(gated(&asked, &open, &gate, false)),
    );
    let (first, first_ended) = ended();
    let (second, second_ended) = ended();
    dictation.download(SMALL, first).unwrap();
    let status = wait_for(&dictation, |status| {
        status
            .download
            .as_ref()
            .is_some_and(|download| download.target == SMALL)
    });
    assert_eq!(
        status.download,
        Some(DownloadStatus {
            target: SMALL.into(),
            done: 5,
            total: 10,
        })
    );
    dictation.download(SMALL, second).unwrap();
    gate.store(true, Ordering::SeqCst);
    assert_eq!(first_ended.recv_timeout(WAIT).unwrap(), Ok(()));
    assert_eq!(second_ended.recv_timeout(WAIT).unwrap(), Ok(()));
    downloads_done(&dictation);
    // The engine came with the model (the stand-in never unpacks it, so
    // each request asks again); the model was fetched once.
    let asked = asked.lock().unwrap();
    assert_eq!(asked[0], "native");
    assert_eq!(asked.iter().filter(|target| **target == SMALL).count(), 1);
    assert_eq!(
        dictation.download("whisper-tiny", |_| {}),
        Err("whisper-tiny is not a dictation model".to_string())
    );
}

#[test]
fn cancel_stops_the_download_under_way_and_drops_those_waiting() {
    let scratch = Scratch::new("cancel");
    let (asked, gate) = (Arc::default(), Arc::new(AtomicBool::new(false)));
    // The engine's download hangs; both models wait behind it.
    let dictation = Dictation::new(
        scratch.0.clone(),
        no_worker(gated(&asked, &gate, &gate, true)),
    );
    let (small, small_ended) = ended();
    let (base, base_ended) = ended();
    dictation.download(SMALL, small).unwrap();
    dictation.download(BASE, base).unwrap();
    wait_for(&dictation, |status| status.download.is_some());
    dictation.cancel();
    let cancelled = Err("the download was cancelled".to_string());
    assert_eq!(small_ended.recv_timeout(WAIT).unwrap(), cancelled);
    assert_eq!(base_ended.recv_timeout(WAIT).unwrap(), cancelled);
    let status = wait_for(&dictation, |status| status.download.is_none());
    assert!(status.installed.is_empty());
    // A cancelled engine download fails nothing.
    assert_eq!(status.state, EngineState::Unloaded);
    assert_eq!(*asked.lock().unwrap(), vec!["native"]);
}

/// Deleting a model whose download is under way stops that download first,
/// and the download doesn't bring it back.
#[test]
fn deleting_a_model_being_downloaded_stops_the_download_first() {
    let scratch = Scratch::new("deldl");
    let (asked, open, gate) = (
        Arc::default(),
        Arc::new(AtomicBool::new(true)),
        Arc::new(AtomicBool::new(false)),
    );
    let dictation = Dictation::new(
        scratch.0.clone(),
        no_worker(gated(&asked, &open, &gate, true)),
    );
    let (model, model_ended) = ended();
    dictation.download(SMALL, model).unwrap();
    wait_for(&dictation, |status| {
        status
            .download
            .as_ref()
            .is_some_and(|download| download.target == SMALL)
    });
    // A file there already (an older copy) goes too.
    install(&scratch.0, SMALL);
    dictation.delete(SMALL).unwrap();
    assert_eq!(
        model_ended.recv_timeout(WAIT).unwrap(),
        Err("the download was cancelled".to_string())
    );
    downloads_done(&dictation);
    assert!(dictation.status().installed.is_empty());
    assert!(!fetch::model_path(&scratch.0, catalog::model(SMALL).unwrap()).exists());
}

/// Deleting a model whose download is only queued drops it from the queue.
#[test]
fn deleting_a_model_queued_for_download_drops_it() {
    let scratch = Scratch::new("delq");
    let (asked, gate) = (Arc::default(), Arc::new(AtomicBool::new(false)));
    let dictation = Dictation::new(
        scratch.0.clone(),
        no_worker(gated(&asked, &gate, &gate, true)),
    );
    let (model, model_ended) = ended();
    // The engine downloads first; the model waits behind it.
    dictation.download(SMALL, model).unwrap();
    wait_for(&dictation, |status| status.download.is_some());
    dictation.delete(SMALL).unwrap();
    assert_eq!(
        model_ended.recv_timeout(WAIT).unwrap(),
        Err("the download was cancelled: the model was deleted".to_string())
    );
    gate.store(true, Ordering::SeqCst);
    downloads_done(&dictation);
    assert_eq!(*asked.lock().unwrap(), vec!["native"]);
    assert!(dictation.status().installed.is_empty());
}

/// T2s.5: while a model is being deleted (its download still stopping) it
/// can't be loaded or downloaded again, nor deleted twice; once deleted,
/// it can be downloaded again.
#[test]
fn a_model_being_deleted_is_neither_loaded_nor_downloaded() {
    let release = Arc::new(AtomicBool::new(false));
    let started = Arc::new(AtomicBool::new(false));
    // The model's download takes its time to stop once cancelled.
    let fetch: Fetch = {
        let (release, started) = (release.clone(), started.clone());
        Box::new(move |_, target, _, _| {
            if let Target::Model(_) = target {
                started.store(true, Ordering::SeqCst);
                while !release.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(2));
                }
                return Err(FetchError::Cancelled);
            }
            Ok(())
        })
    };
    let (_scratch, dictation) = setup("deleting", json!({"model": SMALL}), no_worker(fetch));
    let (report, _reported) = ended();
    dictation.download(SMALL, report).unwrap();
    eventually("the download started", || started.load(Ordering::SeqCst));
    let deleting = {
        let dictation = dictation.clone();
        std::thread::spawn(move || dictation.delete(SMALL))
    };
    eventually("the delete waits", || {
        dictation.lock().deleting.contains(&SMALL)
    });
    let being = "Whisper small (Q5_K_M) is being deleted".to_string();
    assert_eq!(dictation.preload(), Err(being.clone()));
    assert_eq!(
        dictation.transcribe(&[0.1], None).err(),
        Some(being.clone())
    );
    assert_eq!(dictation.download(SMALL, |_| {}), Err(being.clone()));
    assert_eq!(dictation.delete(SMALL), Err(being));
    assert_eq!(dictation.status().state, EngineState::Unloaded);
    release.store(true, Ordering::SeqCst);
    eventually("the delete ended", || deleting.is_finished());
    deleting.join().unwrap().unwrap();
    assert_eq!(dictation.status().installed, vec![BASE.to_string()]);
    assert!(dictation.lock().deleting.is_empty());
    let (report, reported) = ended();
    dictation.download(SMALL, report).unwrap();
    release.store(true, Ordering::SeqCst);
    assert_eq!(
        reported.recv_timeout(WAIT).unwrap(),
        Err("the download was cancelled".into())
    );
}

/// T2s.6: the engine's download failing is told to who asked for the
/// model, and said in the status.
#[test]
fn an_engine_download_that_fails_is_told_to_who_asked_and_in_the_status() {
    let scratch = Scratch::new("enginefail");
    let fetch: Fetch = Box::new(|state, target, _, _| match target {
        Target::Native => Err(FetchError::Failed("no route to github.com".into())),
        Target::Model(model) => {
            install(state, model.id);
            Ok(())
        }
    });
    let dictation = Dictation::new(scratch.0.clone(), no_worker(fetch));
    let told = told_states(&dictation);
    let (report, reported) = ended();
    dictation.download(SMALL, report).unwrap();
    let why = "could not download the transcribe.cpp engine: no route to github.com";
    assert_eq!(reported.recv_timeout(WAIT).unwrap(), Err(why.into()));
    assert_eq!(reported.recv_timeout(WAIT).unwrap(), Ok(()));
    let status = wait_for(&dictation, |status| status.installed == [SMALL]);
    assert_eq!(status.state, EngineState::Failed(why.into()));
    assert!(
        told.lock()
            .unwrap()
            .iter()
            .any(|status| status.state == EngineState::Failed(why.into()))
    );
}

/// T2s.7: once the server stops, no download starts.
#[test]
fn after_shutdown_nothing_downloads() {
    let scratch = Scratch::new("shutdl");
    let asked = Arc::default();
    let open = Arc::new(AtomicBool::new(true));
    let dictation = Dictation::new(
        scratch.0.clone(),
        no_worker(gated(&asked, &open, &open, true)),
    );
    dictation.shutdown();
    let (report, reported) = ended();
    dictation.download(SMALL, report).unwrap();
    assert_eq!(reported.recv_timeout(WAIT).unwrap(), Err(STOPPING.into()));
    assert_eq!(reported.recv_timeout(WAIT).unwrap(), Err(STOPPING.into()));
    assert_eq!(
        dictation.list_devices(),
        Err(STOPPING.into()),
        "the engine was downloaded"
    );
    assert!(asked.lock().unwrap().is_empty());
}

/// Each change of state is told, a download's progress included.
#[test]
fn changes_of_state_are_told() {
    let scratch = Scratch::new("told");
    let (asked, gate) = (Arc::default(), Arc::new(AtomicBool::new(true)));
    let dictation = Dictation::new(
        scratch.0.clone(),
        no_worker(gated(&asked, &gate, &gate, true)),
    );
    let told = told_states(&dictation);
    dictation.change(&json!({"language": "es"})).unwrap();
    let (done, finished) = ended();
    dictation.download(SMALL, done).unwrap();
    finished.recv_timeout(WAIT).unwrap().unwrap();
    eventually("the download's end was told", || {
        told.lock()
            .unwrap()
            .last()
            .is_some_and(|status| status.download.is_none() && status.installed == [SMALL])
    });
    let told = told.lock().unwrap();
    assert_eq!(told[0].settings.language.as_deref(), Some("es"));
    assert!(
        told.iter()
            .any(|status| status.download.as_ref().is_some_and(|d| d.target == SMALL))
    );
}

/// A load gets minutes, not the run's seconds: a first GPU load on a cold
/// driver cache took 47 s.
#[test]
fn the_real_parts_give_a_load_minutes_and_check_idle_every_15_s() {
    let parts = Parts::real();
    assert!(parts.load_timeout >= Duration::from_secs(180));
    assert_eq!(parts.check, Duration::from_secs(15));
    assert_eq!(parts.minute, Duration::from_secs(60));
    assert_eq!(parts.run_base, Duration::from_secs(30));
    assert_eq!(
        parts.native.map(|bundle| bundle.lane),
        catalog::native_lane().map(|bundle| bundle.lane)
    );
}

#[test]
fn the_catalog_lists_every_model_with_its_size_and_error_rate() {
    let entries = catalog();
    assert_eq!(entries.len(), catalog::MODELS.len());
    let base = entries.iter().find(|entry| entry.id == BASE).unwrap();
    assert_eq!(base.label, "Whisper base (Q5_K_M)");
    assert_eq!(base.bytes, 63_786_048);
    assert_eq!(base.wer_centi, 519);
    assert!(base.languages.iter().any(|code| code == "es"));
    assert_eq!(base.license, "apache-2.0");
    // Whisper follows a hint, so it can prefer languages; Parakeet v3
    // writes the same with or without one.
    assert!(base.language_hint && base.language_id);
    let parakeet = entries
        .iter()
        .find(|entry| entry.id == "parakeet-tdt-0.6b-v3-q4_k_m")
        .unwrap();
    assert!(!parakeet.language_hint && !parakeet.language_id);
    // The identification model is not offered.
    assert!(entries.iter().all(|entry| entry.id != catalog::LANGID.id));
}

/// What a loaded model can do with languages: a hint needs the model to
/// advertise codes and to follow one; identification needs a hint and its
/// own model here.
#[test]
fn a_loaded_models_language_abilities_follow_its_codes_its_catalog_entry_and_the_id_model() {
    let codes = vec!["en".to_string(), "es".to_string()];
    let able = |id, languages: &[String], langid| {
        let abilities = abilities(id, languages, langid, false);
        (abilities.language_hint, abilities.language_id)
    };
    assert_eq!(able(BASE, &codes, true), (true, true));
    assert_eq!(able(BASE, &codes, false), (true, false));
    // A worker that couldn't load the identification model can't use it.
    let failed = abilities(BASE, &codes, true, true);
    assert!(failed.language_hint && !failed.language_id);
    assert_eq!(able(BASE, &[], true), (false, false));
    assert_eq!(
        able("parakeet-tdt-0.6b-v3-q4_k_m", &codes, true),
        (false, false)
    );
    assert_eq!(able("not-a-model", &codes, true), (false, false));
}

/// Detection (no language asked for, none set) hands the worker the
/// preferred languages; a language asked for or set is used alone, and the
/// transcript says it.
#[cfg(unix)]
#[test]
fn only_detection_hands_the_worker_the_preferred_languages() {
    let (scratch, dictation, _signals, _spawned) = staged(
        "preferred",
        json!({"preferredLanguages": ["es", "en-US"]}),
        &[],
        |_| {},
    );
    place_langid(&scratch.0);
    let detected = dictation.transcribe(&[0.1; 4], None).unwrap();
    assert_eq!(
        detected.text,
        "4 auto verbatim preferring es,en-US identifying"
    );
    assert_eq!(detected.language, None);
    let asked = dictation.transcribe(&[0.1; 4], Some("fr")).unwrap();
    assert_eq!(asked.text, "4 fr verbatim");
    assert_eq!(asked.language.as_deref(), Some("fr"));
    dictation.change(&json!({"language": "de"})).unwrap();
    let set = dictation.transcribe(&[0.1; 4], None).unwrap();
    assert_eq!(set.text, "4 de verbatim");
    assert_eq!(set.language.as_deref(), Some("de"));
    // None preferred: plain detection, as before.
    dictation
        .change(&json!({"language": null, "preferredLanguages": []}))
        .unwrap();
    assert_eq!(text(&dictation, 4, None), "4 auto verbatim");
}

/// A model a hint doesn't change (Parakeet v3) is handed no preferred
/// codes, nor the identification model.
#[cfg(unix)]
#[test]
fn a_model_a_hint_does_not_change_is_handed_no_preferred_languages() {
    const PARAKEET: &str = "parakeet-tdt-0.6b-v3-q4_k_m";
    let (scratch, dictation, signals, _spawned) = staged(
        "preferred-parakeet",
        json!({"model": PARAKEET, "preferredLanguages": ["es", "en"]}),
        &[],
        |_| {},
    );
    install(&scratch.0, PARAKEET);
    assert_eq!(text(&dictation, 4, None), "4 auto verbatim");
    let args = std::fs::read_to_string(signals.join("args-1")).unwrap();
    assert!(!args.contains("--langid"), "{args}");
}

/// The worker is given where the identification model is kept, and the
/// status says what the loaded model can do with languages: nothing while
/// none is loaded; a hint once it loads advertising codes; identification
/// once its model is here too.
#[cfg(unix)]
#[test]
fn the_status_says_what_the_loaded_model_can_do_with_languages() {
    let (scratch, dictation, signals, _spawned) = staged(
        "abilities",
        json!({}),
        &[("LANGUAGES", r#"["en","es"]"#)],
        |_| {},
    );
    assert_eq!(dictation.status().capabilities, None);
    dictation.preload().unwrap();
    let loaded = wait_for(&dictation, |status| status.state == EngineState::Loaded);
    let abilities = |hint, id| {
        Some(LanguageAbilities {
            language_hint: hint,
            language_id: id,
        })
    };
    assert_eq!(loaded.capabilities, abilities(true, false));
    // No preferred languages: the identification model isn't loaded
    // (T9s.2, R4-001).
    let args = std::fs::read_to_string(signals.join("args-1")).unwrap();
    assert!(!args.contains("--langid"), "{args}");
    let langid = fetch::model_path(&scratch.0, &catalog::LANGID);
    let file = std::fs::File::create(&langid).unwrap();
    file.set_len(catalog::LANGID.bytes).unwrap();
    assert_eq!(dictation.status().capabilities, abilities(true, true));
    dictation.unload();
    assert_eq!(dictation.status().capabilities, None);
}

/// T9s.2/T9s.5: with preferred languages set for a model a hint changes,
/// the worker is started with the identification model, and every run
/// detecting its language carries it (for a worker started before they
/// were set); a fixed language, or none preferred, carries nothing.
#[cfg(unix)]
#[test]
fn preferred_languages_hand_the_worker_the_identification_model() {
    let (scratch, dictation, signals, spawned) = staged(
        "langid-given",
        json!({}),
        &[("LANGUAGES", r#"["en","es"]"#)],
        |_| {},
    );
    place_langid(&scratch.0);
    // Started with none preferred: no identification model.
    assert_eq!(text(&dictation, 2, None), "2 auto verbatim");
    let args = std::fs::read_to_string(signals.join("args-1")).unwrap();
    assert!(!args.contains("--langid"), "{args}");
    // Set while it runs: the same worker is handed it with each run.
    dictation
        .change(&json!({"preferredLanguages": ["es"]}))
        .unwrap();
    assert_eq!(
        text(&dictation, 2, None),
        "2 auto verbatim preferring es identifying"
    );
    assert_eq!(text(&dictation, 2, Some("fr")), "2 fr verbatim");
    assert_eq!(spawned.load(Ordering::SeqCst), 1);
    // The next worker is started with it.
    dictation.unload();
    assert_eq!(
        text(&dictation, 2, None),
        "2 auto verbatim preferring es identifying"
    );
    let args = std::fs::read_to_string(signals.join("args-2")).unwrap();
    let langid = fetch::model_path(&scratch.0, &catalog::LANGID);
    assert!(
        args.contains(&format!("--langid {}", langid.display())),
        "{args}"
    );
    // Cleared: the next worker isn't.
    dictation
        .change(&json!({"preferredLanguages": []}))
        .unwrap();
    assert_eq!(text(&dictation, 2, None), "2 auto verbatim");
    dictation.unload();
    assert_eq!(text(&dictation, 2, None), "2 auto verbatim");
    let args = std::fs::read_to_string(signals.join("args-3")).unwrap();
    assert!(!args.contains("--langid"), "{args}");
}

/// T9s.4 (R3-004/R4-002): a worker that couldn't load the identification
/// model says so, at start or in a run's reply: the status then says
/// identification can't be used and why, for that worker's life; the next
/// worker tries again.
#[cfg(unix)]
#[test]
fn a_worker_that_could_not_load_the_identification_model_says_so_in_the_status() {
    const BROKEN: &str = "the language identification model is broken";
    let (scratch, dictation, _signals, _spawned) = staged(
        "langid-broken",
        json!({"preferredLanguages": ["es"]}),
        &[
            ("LANGUAGES", r#"["en","es"]"#),
            ("LANGID_FAIL_ON", "1"),
            ("RUN_LANGID_FAIL_ON", "2-2"),
        ],
        |_| {},
    );
    let langid = fetch::model_path(&scratch.0, &catalog::LANGID);
    std::fs::create_dir_all(langid.parent().unwrap()).unwrap();
    std::fs::File::create(&langid)
        .unwrap()
        .set_len(catalog::LANGID.bytes)
        .unwrap();
    let told = told_states(&dictation);
    let abilities = |hint, id| {
        Some(LanguageAbilities {
            language_hint: hint,
            language_id: id,
        })
    };
    let langid_status = |error: Option<&str>| {
        Some(LangidStatus {
            id: catalog::LANGID.id.into(),
            installed: true,
            bytes: catalog::LANGID.bytes,
            error: error.map(String::from),
        })
    };
    // Said at start.
    dictation.preload().unwrap();
    let loaded = wait_for(&dictation, |status| status.state == EngineState::Loaded);
    assert_eq!(loaded.capabilities, abilities(true, false));
    assert_eq!(loaded.langid, langid_status(Some(BROKEN)));
    // The next worker tries again, and can.
    dictation.unload();
    assert_eq!(dictation.status().langid, langid_status(None));
    assert_eq!(
        text(&dictation, 2, None),
        "2 auto verbatim preferring es identifying"
    );
    let status = dictation.status();
    assert_eq!(status.capabilities, abilities(true, true));
    assert_eq!(status.langid, langid_status(None));
    // Said by a run that loaded it: told to every client.
    let before = told.lock().unwrap().len();
    text(&dictation, 2, None);
    assert_eq!(dictation.status().langid, langid_status(Some(BROKEN)));
    assert_eq!(dictation.status().capabilities, abilities(true, false));
    let heard = told.lock().unwrap();
    assert!(
        heard[before..]
            .iter()
            .any(|status| status.langid == langid_status(Some(BROKEN))),
        "{heard:?}"
    );
}

/// A worker that advertises no codes takes no hint.
#[cfg(unix)]
#[test]
fn a_model_that_advertises_no_languages_takes_no_hint() {
    let (_scratch, dictation, _signals, _spawned) = staged("no-languages", json!({}), &[], |_| {});
    dictation.preload().unwrap();
    let loaded = wait_for(&dictation, |status| status.state == EngineState::Loaded);
    assert_eq!(
        loaded.capabilities,
        Some(LanguageAbilities {
            language_hint: false,
            language_id: false,
        })
    );
}

/// Setting preferred languages fetches the identification model when it is
/// missing, once; clearing them, or having it, fetches nothing.
#[test]
fn preferring_languages_fetches_the_identification_model_when_missing() {
    let fetched = Arc::new(Mutex::new(Vec::new()));
    let seen = fetched.clone();
    let fetch: Fetch = Box::new(move |state, target, _, _| {
        seen.lock().unwrap().push(target.name().to_string());
        if let Target::Model(model) = target {
            let path = fetch::model_path(state, model);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::File::create(&path)
                .unwrap()
                .set_len(model.bytes)
                .unwrap();
        }
        Ok(())
    });
    let (_scratch, dictation) = setup("fetch-langid", json!({}), no_worker(fetch));
    dictation.change(&json!({"style": "clean"})).unwrap();
    downloads_done(&dictation);
    assert!(fetched.lock().unwrap().is_empty());
    dictation
        .change(&json!({"preferredLanguages": ["es", "en"]}))
        .unwrap();
    eventually("the identification model is fetched", || {
        fetched.lock().unwrap().len() == 1
    });
    downloads_done(&dictation);
    dictation
        .change(&json!({"preferredLanguages": ["en"]}))
        .unwrap();
    downloads_done(&dictation);
    assert_eq!(*fetched.lock().unwrap(), [catalog::LANGID.id]);
    // Not offered among the models downloaded.
    assert!(
        dictation
            .status()
            .installed
            .iter()
            .all(|id| id != catalog::LANGID.id)
    );
}

/// T9s.3 (R3-005, verify mxez4u1j): a model a hint doesn't change
/// (Parakeet v3) fetches no identification model when preferred languages
/// are set; choosing one a hint changes then does.
#[test]
fn preferring_languages_for_a_model_a_hint_does_not_change_fetches_nothing() {
    const PARAKEET: &str = "parakeet-tdt-0.6b-v3-q4_k_m";
    let fetched = Arc::new(Mutex::new(Vec::new()));
    let seen = fetched.clone();
    let fetch: Fetch = Box::new(move |_, target, _, _| {
        seen.lock().unwrap().push(target.name().to_string());
        Ok(())
    });
    let (_scratch, dictation) = setup("fetch-langid-parakeet", json!({}), no_worker(fetch));
    dictation.change(&json!({"model": PARAKEET})).unwrap();
    dictation
        .change(&json!({"preferredLanguages": ["es", "en"]}))
        .unwrap();
    downloads_done(&dictation);
    assert!(fetched.lock().unwrap().is_empty(), "{fetched:?}");
    dictation.change(&json!({"model": BASE})).unwrap();
    downloads_done(&dictation);
    assert_eq!(*fetched.lock().unwrap(), [catalog::LANGID.id]);
}

/// T9s.8: the identification model can be deleted through the relay's
/// `delete`: with no preferred languages, or clearing them with it (else
/// the next load would fetch it again).
#[test]
fn the_language_id_model_can_be_deleted_clearing_the_preferred_languages() {
    let (scratch, dictation) = setup(
        "delete-langid",
        json!({"preferredLanguages": ["es", "en"]}),
        no_worker(no_fetch()),
    );
    let langid = fetch::model_path(&scratch.0, &catalog::LANGID);
    let place = |path: &Path| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::File::create(path)
            .unwrap()
            .set_len(catalog::LANGID.bytes)
            .unwrap();
    };
    place(&langid);
    dictation.delete(catalog::LANGID.id).unwrap();
    assert!(!langid.exists());
    assert!(dictation.status().settings.preferred_languages.is_empty());
    assert!(
        super::super::load(&scratch.0)
            .unwrap()
            .preferred_languages
            .is_empty()
    );
    // With none preferred, it is simply deleted; the other settings stay.
    place(&langid);
    dictation.delete(catalog::LANGID.id).unwrap();
    assert!(!langid.exists());
    assert_eq!(dictation.status().settings.model.as_deref(), Some(BASE));
    // Deleting it when it isn't there is no error.
    dictation.delete(catalog::LANGID.id).unwrap();
}

/// T9s.8: a worker given the identification model holds it: deleting it
/// is refused until the model is unloaded, and the preferred languages
/// stay.
#[cfg(unix)]
#[test]
fn the_language_id_model_is_not_deleted_while_a_worker_holds_it() {
    let (scratch, dictation, signals, _spawned) = staged(
        "delete-langid-held",
        json!({"preferredLanguages": ["es"]}),
        &[("LANGUAGES", r#"["en","es"]"#)],
        |_| {},
    );
    place_langid(&scratch.0);
    dictation.preload().unwrap();
    wait_for(&dictation, |status| status.state == EngineState::Loaded);
    let args = std::fs::read_to_string(signals.join("args-1")).unwrap();
    let langid = fetch::model_path(&scratch.0, &catalog::LANGID);
    assert!(
        args.contains(&format!("--langid {}", langid.display())),
        "{args}"
    );
    assert_eq!(
        dictation.delete(catalog::LANGID.id),
        Err("the language identification model is in use; unload the model first".to_string())
    );
    assert_eq!(
        dictation.status().settings.preferred_languages,
        ["es".to_string()]
    );
    dictation.unload();
    dictation.delete(catalog::LANGID.id).unwrap();
    assert!(dictation.status().settings.preferred_languages.is_empty());
}

/// The identification model placed where it is kept.
#[cfg(unix)]
fn place_langid(state: &Path) -> PathBuf {
    let langid = fetch::model_path(state, &catalog::LANGID);
    std::fs::create_dir_all(langid.parent().unwrap()).unwrap();
    std::fs::File::create(&langid)
        .unwrap()
        .set_len(catalog::LANGID.bytes)
        .unwrap();
    langid
}

/// T9t.1 (L51 R1-001, verify mxf1ani9): a worker started without the
/// identification model holds it from the moment a run carrying it takes
/// the worker: deleting it during that first run is refused, and the file
/// and the preferred languages stay.
#[cfg(unix)]
#[test]
fn the_language_id_model_is_not_deleted_during_the_first_run_that_carries_it() {
    let (scratch, dictation, signals, _spawned) = staged(
        "delete-langid-mid-run",
        json!({}),
        &[("LANGUAGES", r#"["en","es"]"#), ("RUN_GATE", "1")],
        |_| {},
    );
    dictation.preload().unwrap();
    wait_for(&dictation, |status| status.state == EngineState::Loaded);
    let args = std::fs::read_to_string(signals.join("args-1")).unwrap();
    assert!(!args.contains("--langid"), "{args}");
    let langid = place_langid(&scratch.0);
    dictation
        .change(&json!({"preferredLanguages": ["es"]}))
        .unwrap();
    let run = transcribing(&dictation, 2);
    signalled(&signals, "running-1-1");
    assert_eq!(
        dictation.begin_delete(catalog::LANGID.id).err().as_deref(),
        Some(LANGID_IN_USE)
    );
    assert!(langid.exists());
    assert_eq!(
        dictation.status().settings.preferred_languages,
        ["es".to_string()]
    );
    assert_eq!(
        super::super::load(&scratch.0).unwrap().preferred_languages,
        ["es".to_string()]
    );
    open(&signals, "run-1-1");
    assert_eq!(
        joined(run).unwrap(),
        "2 auto verbatim preferring es identifying"
    );
    // Still held once that run is over, until the model is unloaded.
    assert_eq!(
        dictation.begin_delete(catalog::LANGID.id).err().as_deref(),
        Some(LANGID_IN_USE)
    );
    dictation.unload();
    dictation.delete(catalog::LANGID.id).unwrap();
    assert!(!langid.exists());
}

/// T9t follow-up: while the identification model is being deleted,
/// preferred languages set again hand neither a run nor a worker started
/// meanwhile its file (they detect the language as with none preferred).
/// Once the delete ended it is fetched again (review of 9d000b9d,
/// R3-001/R4-001), and until it is back no run nor worker is handed its
/// missing path (R3-002); then runs carry it as usual.
#[cfg(unix)]
#[test]
fn nothing_is_handed_the_language_id_model_while_it_is_being_deleted() {
    let (fetched, fetch) = fetches();
    let (scratch, dictation, signals, _spawned) = staged(
        "langid-while-deleting",
        json!({}),
        &[("LANGUAGES", r#"["en","es"]"#)],
        |parts| parts.fetch = fetch,
    );
    let langid = place_langid(&scratch.0);
    assert_eq!(text(&dictation, 2, None), "2 auto verbatim");
    // Its file goes on a thread of its own: held between the halves.
    let deletion = dictation.begin_delete(catalog::LANGID.id).unwrap();
    dictation
        .change(&json!({"preferredLanguages": ["es"]}))
        .unwrap();
    // A run on the worker loaded before.
    assert_eq!(text(&dictation, 2, None), "2 auto verbatim");
    // A worker started meanwhile.
    dictation.unload();
    assert_eq!(text(&dictation, 2, None), "2 auto verbatim");
    let args = std::fs::read_to_string(signals.join("args-2")).unwrap();
    assert!(!args.contains("--langid"), "{args}");
    downloads_done(&dictation);
    assert!(!asked_for_langid(&fetched), "{fetched:?}");
    dictation.finish_delete(deletion).unwrap();
    assert!(!langid.exists());
    assert_eq!(
        dictation.status().settings.preferred_languages,
        ["es".to_string()]
    );
    eventually("the identification model is fetched again", || {
        asked_for_langid(&fetched)
    });
    downloads_done(&dictation);
    // Not back (this fetch brings nothing): plain detection, on the worker
    // loaded and on a new one.
    assert_eq!(text(&dictation, 2, None), "2 auto verbatim");
    dictation.unload();
    assert_eq!(text(&dictation, 2, None), "2 auto verbatim");
    let args = std::fs::read_to_string(signals.join("args-3")).unwrap();
    assert!(!args.contains("--langid"), "{args}");
    // Back: carried as usual.
    place_langid(&scratch.0);
    assert_eq!(
        text(&dictation, 2, None),
        "2 auto verbatim preferring es identifying"
    );
}

/// Downloads that only record what they were asked for (the targets'
/// names), bringing nothing.
fn fetches() -> (Arc<Mutex<Vec<String>>>, Fetch) {
    let fetched = Arc::new(Mutex::new(Vec::new()));
    let seen = fetched.clone();
    let fetch: Fetch = Box::new(move |_, target, _, _| {
        seen.lock().unwrap().push(target.name().to_string());
        Ok(())
    });
    (fetched, fetch)
}

/// Whether [`fetches`] was asked for the identification model.
fn asked_for_langid(fetched: &Mutex<Vec<String>>) -> bool {
    fetched
        .lock()
        .unwrap()
        .iter()
        .any(|name| name == catalog::LANGID.id)
}

/// Review of 9d000b9d: a delete that won't go on puts back the preferred
/// languages it cleared, kept and told, unmarks the model, and fetches it
/// when it isn't here.
#[test]
fn an_abandoned_language_id_delete_puts_everything_back() {
    let (fetched, fetch) = fetches();
    let (scratch, dictation) = setup(
        "langid-abandoned",
        json!({"preferredLanguages": ["es", "en"]}),
        no_worker(fetch),
    );
    let told = told_states(&dictation);
    let deletion = dictation.begin_delete(catalog::LANGID.id).unwrap();
    assert!(dictation.status().settings.preferred_languages.is_empty());
    assert_eq!(
        dictation.begin_delete(catalog::LANGID.id).err(),
        Some(format!("{} is being deleted", catalog::LANGID.label))
    );
    downloads_done(&dictation);
    assert!(!asked_for_langid(&fetched), "{fetched:?}");
    dictation.abandon_delete(deletion);
    let preferred = ["es".to_string(), "en".to_string()];
    assert_eq!(dictation.status().settings.preferred_languages, preferred);
    assert_eq!(
        super::super::load(&scratch.0).unwrap().preferred_languages,
        preferred
    );
    assert!(dictation.lock().deleting.is_empty());
    assert_eq!(
        told.lock()
            .unwrap()
            .last()
            .map(|status| status.settings.preferred_languages.clone()),
        Some(preferred.to_vec())
    );
    eventually("the identification model is fetched", || {
        asked_for_langid(&fetched)
    });
}

/// T9t.1: a run an unload left going still holds the identification model
/// its worker was given: deleting it is refused until that run ends.
#[cfg(unix)]
#[test]
fn the_language_id_model_is_not_deleted_during_a_run_an_unload_left_going() {
    let (scratch, dictation, signals, _spawned) = staged(
        "delete-langid-unloaded-run",
        json!({"preferredLanguages": ["es"]}),
        &[("LANGUAGES", r#"["en","es"]"#), ("RUN_GATE", "1")],
        |_| {},
    );
    let langid = place_langid(&scratch.0);
    let run = transcribing(&dictation, 2);
    signalled(&signals, "running-1-1");
    dictation.unload();
    assert_eq!(dictation.status().state, EngineState::Unloaded);
    assert_eq!(
        dictation.begin_delete(catalog::LANGID.id).err().as_deref(),
        Some(LANGID_IN_USE)
    );
    assert!(langid.exists());
    open(&signals, "run-1-1");
    joined(run).unwrap();
    dictation.delete(catalog::LANGID.id).unwrap();
    assert!(!langid.exists());
}

/// T9t.2 (L51 R4-002, verify mxf1ani9): a delete of the identification
/// model whose file can't be removed answers why and leaves the preferred
/// languages as they were, kept and told.
#[cfg(unix)]
#[test]
fn a_failed_delete_of_the_language_id_model_keeps_the_preferred_languages() {
    use std::os::unix::fs::PermissionsExt as _;
    let (scratch, dictation) = setup(
        "delete-langid-fails",
        json!({"preferredLanguages": ["es", "en"]}),
        no_worker(no_fetch()),
    );
    let langid = place_langid(&scratch.0);
    let models = langid.parent().unwrap().to_path_buf();
    let writable = |yes: bool| {
        let mode = if yes { 0o755 } else { 0o555 };
        std::fs::set_permissions(&models, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    writable(false);
    // Whoever may write anyway (root) can't make the removal fail.
    if std::fs::File::create(models.join("probe")).is_ok() {
        writable(true);
        eprintln!("skipped: this user writes into a read-only folder");
        return;
    }
    let told = told_states(&dictation);
    let deleted = dictation.delete(catalog::LANGID.id);
    writable(true);
    let why = deleted.unwrap_err();
    assert!(
        why.starts_with(&format!("could not delete {}: ", langid.display())),
        "{why}"
    );
    assert!(langid.exists());
    let preferred = ["es".to_string(), "en".to_string()];
    assert_eq!(dictation.status().settings.preferred_languages, preferred);
    assert_eq!(
        super::super::load(&scratch.0).unwrap().preferred_languages,
        preferred
    );
    assert_eq!(
        told.lock()
            .unwrap()
            .last()
            .map(|status| status.settings.preferred_languages.clone()),
        Some(preferred.to_vec())
    );
    // It is no longer being deleted: a delete that can remove it does.
    dictation.delete(catalog::LANGID.id).unwrap();
    assert!(!langid.exists());
    assert!(dictation.status().settings.preferred_languages.is_empty());
}

/// An invalid preferred list is refused with why, and keeps the file.
#[test]
fn an_invalid_preferred_list_keeps_the_settings_file() {
    let (scratch, dictation) = setup(
        "preferred-invalid",
        json!({"preferredLanguages": ["es"]}),
        no_worker(no_fetch()),
    );
    let kept = std::fs::read_to_string(scratch.0.join("dictation.json")).unwrap();
    assert_eq!(
        dictation.change(&json!({"preferredLanguages": ["es", "not a code"]})),
        Err("preferredLanguages must be a list of at most 16 codes such as es or en-US".into())
    );
    assert_eq!(
        std::fs::read_to_string(scratch.0.join("dictation.json")).unwrap(),
        kept
    );
    assert_eq!(
        dictation.status().settings.preferred_languages,
        ["es".to_string()]
    );
}

#[cfg(target_os = "linux")]
use super::super::worker::tests::freeze_reaping;

/// T2u.1/T2u.2 (verify mxer21sm): a run that times out on a worker stuck
/// in a driver keeps that worker's place until it is reaped: the next load
/// starts no worker, fails at once saying why (in the status too), and
/// listing the devices says the same; once it is reaped, the next
/// transcription starts a new worker.
#[cfg(target_os = "linux")]
#[test]
fn a_stuck_timed_out_worker_keeps_its_place_and_the_next_load_says_so() {
    let (_scratch, dictation, signals, spawned) =
        staged("stuckrun", json!({}), &[("RUN_GATE", "1")], |parts| {
            parts.run_base = Duration::from_secs(3);
        });
    let first = transcribing(&dictation, 1);
    signalled(&signals, "running-1-1");
    let worker = pid(&signals, 1);
    let Some(tracer) = freeze_reaping(worker) else {
        return;
    };
    assert_eq!(
        joined(first),
        Err("the dictation worker did not transcribe in time".into())
    );
    let stuck = stuck_reason(worker);
    let next = transcribing(&dictation, 2);
    assert_eq!(joined(next), Err(stuck.clone()));
    assert_eq!(dictation.status().state, EngineState::Failed(stuck.clone()));
    assert_eq!(dictation.list_devices(), Err(stuck.clone()));
    assert!(exists(worker), "the stuck worker was reaped meanwhile");
    assert_eq!(spawned.load(Ordering::SeqCst), 1);
    assert_eq!(workers_alive(&dictation), 1);
    drop(tracer);
    eventually("the stuck worker is reaped", || {
        workers_alive(&dictation) == 0
    });
    assert!(!exists(worker));
    assert_eq!(text(&dictation, 2, None), "2 auto verbatim");
    assert_eq!(spawned.load(Ordering::SeqCst), 2);
    assert!(!signals.join("overlap").exists(), "two workers at once");
}

/// T2u.2 (R4): the run the GPU lost, whose GPU worker is stuck after its
/// kill, is told why the CPU can't take over instead of waiting for ever;
/// the status says so, and once the stuck worker is reaped the next
/// transcription runs on the CPU.
#[cfg(target_os = "linux")]
#[test]
fn a_cpu_fallback_facing_a_stuck_gpu_worker_says_so() {
    let (_scratch, dictation, signals, spawned) =
        staged("stuckgpu", json!({}), &[("HELPER_ON", "1-1")], |_| {});
    let run = transcribing(&dictation, 1);
    signalled(&signals, "running-1-1");
    let gpu = pid(&signals, 1);
    let Some(tracer) = freeze_reaping(gpu) else {
        return;
    };
    open(&signals, "reply-1-1");
    let stuck = stuck_reason(gpu);
    assert_eq!(joined(run), Err(stuck.clone()));
    assert_eq!(dictation.status().state, EngineState::Failed(stuck));
    assert_eq!(spawned.load(Ordering::SeqCst), 1);
    drop(tracer);
    eventually("the stuck worker is reaped", || {
        workers_alive(&dictation) == 0
    });
    assert_eq!(text(&dictation, 2, None), "2 auto verbatim");
    assert_eq!(spawned.load(Ordering::SeqCst), 2);
    let loaded = dictation.status().loaded.unwrap();
    assert_eq!(
        loaded.fallback.as_deref(),
        Some("the GPU failed a transcription (vulkan: device lost); dictation runs on the CPU")
    );
}

/// T2u.2: a load waiting for the last worker to be gone is told at once
/// when that worker turns out stuck, with no worker started; so is a
/// listing. Once it is gone, the next load starts a worker.
#[cfg(unix)]
#[test]
fn a_load_waiting_for_a_worker_that_turns_out_stuck_is_told_why() {
    let (_scratch, dictation) = setup("stuckslot", json!({}), no_worker(no_fetch()));
    assert_eq!(dictation.alive.claim(&dictation.stopping), Ok(()));
    let run = transcribing(&dictation, 1);
    eventually("the transcription waits for the load", || {
        waiting(&dictation) == 1 && dictation.status().state == EngineState::Loading
    });
    dictation.alive.mark_stuck(4242);
    let stuck = stuck_reason(4242);
    assert_eq!(joined(run), Err(stuck.clone()));
    assert_eq!(dictation.status().state, EngineState::Failed(stuck.clone()));
    assert_eq!(dictation.list_devices(), Err(stuck));
    dictation.alive.release();
    assert_eq!(
        dictation.transcribe(&[0.1], None).err().as_deref(),
        Some("no worker in this test")
    );
    assert_eq!(workers_alive(&dictation), 0);
}

/// T2u.3 (R3-002): the server stopping kills a worker listing the devices
/// at once, and its place is freed.
#[cfg(unix)]
#[test]
fn shutdown_kills_a_worker_listing_the_devices() {
    let (_scratch, dictation, signals, _spawned) =
        staged("shutlist", json!({}), &[("LIST_GATE", "1")], |_| {});
    let listing = {
        let dictation = dictation.clone();
        std::thread::spawn(move || dictation.list_devices())
    };
    let worker = pid(&signals, 1);
    dictation.shutdown();
    assert_eq!(joined(listing), Err(STOPPING.into()));
    eventually("the listing worker is gone", || !exists(worker));
    assert_eq!(workers_alive(&dictation), 0);
}

/// T2u.3: listing the devices while another listing's worker runs starts
/// no second worker and says so.
#[cfg(unix)]
#[test]
fn listing_devices_while_another_listing_runs_says_so() {
    let (_scratch, dictation, signals, spawned) =
        staged("listtwice", json!({}), &[("LIST_GATE", "1")], |_| {});
    let listing = {
        let dictation = dictation.clone();
        std::thread::spawn(move || dictation.list_devices())
    };
    pid(&signals, 1);
    eventually("the listing worker is known", || {
        dictation.lock().listing.is_some()
    });
    assert_eq!(dictation.list_devices(), Err(STILL_LISTING.into()));
    assert_eq!(spawned.load(Ordering::SeqCst), 1);
    open(&signals, "list-1");
    assert_eq!(joined(listing), Ok(()));
    assert_eq!(dictation.status().devices.len(), 1);
    assert_eq!(workers_alive(&dictation), 0);
}

/// T2u.4 (R3-003): devices asked for while the model loads, when that load
/// fails, are listed by a worker of their own, and the status has them.
#[cfg(unix)]
#[test]
fn devices_asked_for_during_a_load_that_fails_are_listed_after_it() {
    let (scratch, dictation, signals, spawned) =
        staged("relist", json!({}), &[("LOAD_GATE", "1")], |_| {});
    install_engine(&scratch.0);
    dictation.preload().unwrap();
    let loading = pid(&signals, 1);
    assert_eq!(dictation.list_devices(), Ok(()));
    assert!(dictation.status().devices.is_empty());
    crash(loading);
    let status = wait_for(&dictation, |status| !status.devices.is_empty());
    assert!(matches!(status.state, EngineState::Failed(_)), "{status:?}");
    assert_eq!(status.devices.len(), 1);
    assert_eq!(spawned.load(Ordering::SeqCst), 2);
    eventually("the listing worker's place is freed", || {
        workers_alive(&dictation) == 0
    });
}

/// T2u.7 (verify probe): shutdown kills a run left running by a change of
/// device.
#[cfg(unix)]
#[test]
fn shutdown_kills_a_run_left_running_by_a_change() {
    let (_scratch, dictation, signals, _spawned) =
        staged("shutchange", json!({}), &[("RUN_GATE", "1")], |_| {});
    let run = transcribing(&dictation, 1);
    signalled(&signals, "running-1-1");
    let worker = pid(&signals, 1);
    dictation
        .change(&json!({"device": {"kind": "cpu", "threads": 2}}))
        .unwrap();
    assert!(exists(worker), "killed mid-run by the change");
    dictation.shutdown();
    let error = joined(run).unwrap_err();
    assert!(error.contains("ended"), "{error}");
    eventually("the worker is gone", || !exists(worker));
    assert!(dictation.lock().running.is_none());
}

/// T2u.7 (verify probe): once a run left by an unload ends, the run under
/// way is the next one's, and that is the worker shutdown kills.
#[cfg(unix)]
#[test]
fn the_run_shutdown_kills_follows_the_next_run_after_an_unload() {
    let (_scratch, dictation, signals, _spawned) =
        staged("runnext", json!({}), &[("RUN_GATE", "1 2")], |_| {});
    let run = transcribing(&dictation, 1);
    signalled(&signals, "running-1-1");
    dictation.unload();
    let next = transcribing(&dictation, 2);
    eventually("the next waits", || waiting(&dictation) == 1);
    open(&signals, "run-1-1");
    assert_eq!(joined(run), Ok("1 auto verbatim".into()));
    signalled(&signals, "running-2-1");
    let second = pid(&signals, 2);
    assert!(dictation.lock().running.is_some());
    dictation.shutdown();
    assert!(joined(next).is_err());
    eventually("the second worker is gone", || !exists(second));
}

/// T2u.7 (verify probe): the run the GPU lost whose client leaves during
/// its CPU reload lets the others take the worker.
#[cfg(unix)]
#[test]
fn a_retry_whose_client_left_does_not_hold_the_others() {
    let (_scratch, dictation, signals, _spawned) = staged(
        "retrygone",
        json!({}),
        &[("RUN_GATE", "1"), ("BACKEND_ON", "1-1"), ("LOAD_GATE", "2")],
        |_| {},
    );
    let left = Arc::new(AtomicBool::new(false));
    let first = {
        let (dictation, left) = (dictation.clone(), left.clone());
        std::thread::spawn(move || {
            dictation
                .transcribe_for(
                    &[0.1, 0.1, 0.1],
                    None,
                    &|| left.load(Ordering::SeqCst),
                    None,
                )
                .map(|text| text.text)
        })
    };
    signalled(&signals, "running-1-1");
    let other = transcribing(&dictation, 1);
    eventually("one waits", || waiting(&dictation) == 1);
    open(&signals, "run-1-1");
    pid(&signals, 2);
    eventually("both wait for the CPU load", || waiting(&dictation) == 2);
    left.store(true, Ordering::SeqCst);
    dictation.client_left();
    assert_eq!(joined(first), Err(GONE.into()));
    assert!(!dictation.lock().retrying);
    open(&signals, "load-2");
    assert_eq!(joined(other), Ok("1 auto verbatim".into()));
    assert_eq!(waiting(&dictation), 0);
}

/// T2u.3/T2u.7 (verify probe): listing the devices while a run left by an
/// unload still holds its worker starts no second worker and says a
/// transcription is finishing; once it has, listing starts its own worker
/// and frees its place.
#[cfg(unix)]
#[test]
fn listing_devices_while_a_run_left_by_an_unload_holds_the_worker_says_so() {
    let (_scratch, dictation, signals, spawned) =
        staged("listending", json!({}), &[("RUN_GATE", "1")], |_| {});
    let run = transcribing(&dictation, 1);
    signalled(&signals, "running-1-1");
    dictation.unload();
    assert_eq!(dictation.list_devices(), Err(STILL_RUNNING.into()));
    assert_eq!(spawned.load(Ordering::SeqCst), 1);
    assert!(!signals.join("overlap").exists());
    open(&signals, "run-1-1");
    assert_eq!(joined(run), Ok("1 auto verbatim".into()));
    assert_eq!(dictation.list_devices(), Ok(()));
    assert_eq!(spawned.load(Ordering::SeqCst), 2);
    assert_eq!(workers_alive(&dictation), 0);
}

/// T2u.7 (verify probe): a listing whose worker can't start frees its
/// place.
#[test]
fn listing_devices_whose_worker_cant_start_frees_its_place() {
    let (_scratch, dictation) = setup("listfail", json!({}), no_worker(no_fetch()));
    assert_eq!(
        dictation.list_devices(),
        Err("no worker in this test".to_string())
    );
    assert_eq!(workers_alive(&dictation), 0);
}

/// T2u.7 (verify probe): a test that fails while a stand-in waits at a
/// gate leaves no stand-in behind.
#[cfg(unix)]
#[test]
fn a_failing_test_leaves_no_stand_in() {
    let (sender, receiver) = std::sync::mpsc::channel();
    let failing = std::thread::spawn(move || {
        let (_scratch, dictation, signals, _spawned) =
            staged("hygiene", json!({}), &[("RUN_GATE", "1")], |_| {});
        let _run = transcribing(&dictation, 1);
        signalled(&signals, "running-1-1");
        sender.send(pid(&signals, 1)).unwrap();
        panic!("a failing test");
    });
    let stand_in = receiver.recv_timeout(WAIT).unwrap();
    assert!(failing.join().is_err());
    eventually("the stand-in is gone", || finished(stand_in));
}

/// T2v.1 (R3-002, verify probe), T2w.2: a listing that ends after a later
/// listing started (paused, once its place was freed, before it cleared
/// what it kept, until the later one's killer is the one kept) leaves the
/// later one's killer, so shutdown still kills it.
#[cfg(unix)]
#[test]
fn a_listing_that_ends_keeps_a_later_listings_killer() {
    let (_scratch, dictation, signals, spawned) =
        staged("listkeep", json!({}), &[("LIST_GATE", "2")], |_| {});
    let (resume, paused) = mpsc::channel();
    *dictation.listing_pause.lock().unwrap() = Some(paused);
    let first = {
        let dictation = dictation.clone();
        std::thread::spawn(move || dictation.list_devices())
    };
    eventually("the first listing freed its place", || {
        spawned.load(Ordering::SeqCst) == 1 && workers_alive(&dictation) == 0
    });
    let second = {
        let dictation = dictation.clone();
        std::thread::spawn(move || dictation.list_devices())
    };
    let later = pid(&signals, 2);
    let kept = || dictation.lock().listing.as_ref().and_then(Killer::pid);
    eventually("the later listing's killer is kept", || {
        kept() == Some(later)
    });
    assert!(!first.is_finished(), "the first listing didn't wait");
    resume.send(()).unwrap();
    assert_eq!(joined(first), Ok(()));
    assert_eq!(
        kept(),
        Some(later),
        "the first listing cleared the later one's killer"
    );
    dictation.shutdown();
    assert_eq!(joined(second), Err(STOPPING.into()));
    eventually("the later listing's worker is gone", || !exists(later));
    assert_eq!(workers_alive(&dictation), 0);
}

/// T2v.2 (R3-004/R4-002, verify probe): once the stuck worker is reaped,
/// the status no longer blames it, and that is told.
#[cfg(target_os = "linux")]
#[test]
fn a_reaped_stuck_worker_no_longer_blames_it_in_the_status() {
    let (_scratch, dictation, signals, _spawned) =
        staged("stalestuck", json!({}), &[("RUN_GATE", "1")], |parts| {
            parts.run_base = Duration::from_secs(3);
        });
    let told = told_states(&dictation);
    let first = transcribing(&dictation, 1);
    signalled(&signals, "running-1-1");
    let worker = pid(&signals, 1);
    let Some(tracer) = freeze_reaping(worker) else {
        return;
    };
    assert!(joined(first).is_err());
    let stuck = EngineState::Failed(stuck_reason(worker));
    assert_eq!(
        joined(transcribing(&dictation, 2)),
        Err(stuck_reason(worker))
    );
    assert_eq!(dictation.status().state, stuck);
    let before = told.lock().unwrap().len();
    drop(tracer);
    eventually("the stuck worker is reaped", || {
        workers_alive(&dictation) == 0
    });
    let status = wait_for(&dictation, |status| status.state != stuck);
    assert_eq!(status.state, EngineState::Unloaded);
    eventually("the reap is told", || {
        told.lock().unwrap()[before..]
            .iter()
            .any(|status| status.state == EngineState::Unloaded)
    });
    assert!(!exists(worker));
}

/// T2v.2 (verify L28): a worker stuck after an idle unload is in the
/// status, told, until it is reaped, which is told too.
#[cfg(target_os = "linux")]
#[test]
fn a_worker_stuck_after_an_idle_unload_is_told_until_it_is_reaped() {
    let (_scratch, dictation, signals, _spawned) =
        staged("idlestuck", json!({"unloadAfter": "never"}), &[], |parts| {
            parts.minute = Duration::from_millis(20);
        });
    let told = told_states(&dictation);
    assert_eq!(text(&dictation, 1, None), "1 auto verbatim");
    let worker = pid(&signals, 1);
    let Some(tracer) = freeze_reaping(worker) else {
        return;
    };
    dictation.change(&json!({"unloadAfter": "2m"})).unwrap();
    let stuck = EngineState::Failed(stuck_reason(worker));
    wait_for(&dictation, |status| status.state == stuck);
    eventually("the stuck worker is told", || {
        told.lock()
            .unwrap()
            .iter()
            .any(|status| status.state == stuck)
    });
    assert!(exists(worker));
    drop(tracer);
    eventually("the stuck worker is reaped", || {
        workers_alive(&dictation) == 0
    });
    wait_for(&dictation, |status| status.state == EngineState::Unloaded);
    eventually("the reap is told", || {
        told.lock()
            .unwrap()
            .last()
            .is_some_and(|status| status.state == EngineState::Unloaded)
    });
    assert!(!exists(worker));
}

/// T2v.3 (R4-001): a load finding the last worker still there after its
/// kill waits a while for it: one that ends meanwhile (a slow teardown)
/// is no failure, and the load goes on.
#[test]
fn a_load_waits_briefly_for_a_stuck_worker_that_ends() {
    let mut parts = no_worker(no_fetch());
    parts.stuck_grace = Duration::from_secs(60);
    let (_scratch, dictation) = setup("stuckgrace", json!({}), parts);
    assert_eq!(dictation.alive.claim(&dictation.stopping), Ok(()));
    dictation.alive.mark_stuck(4242);
    let run = {
        let dictation = dictation.clone();
        std::thread::spawn(move || dictation.transcribe(&[0.1], None).map(|text| text.text))
    };
    eventually("the transcription waits for the load", || {
        dictation.status().state == EngineState::Loading
    });
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        !run.is_finished(),
        "the load gave up on a worker ending within its grace: {:?}",
        dictation.status().state
    );
    dictation.alive.release();
    assert_eq!(run.join().unwrap(), Err("no worker in this test".into()));
    assert_eq!(workers_alive(&dictation), 0);
}

/// T2v.4 (R3-001/R4-003), T2w.1: devices asked for while a load downloads
/// the engine, when that download fails, download nothing again: who asked
/// is told why they can't be listed, and the status keeps the download's
/// failure alone.
#[test]
fn devices_asked_for_during_a_load_whose_engine_download_fails_download_nothing() {
    let natives = Arc::new(AtomicU64::new(0));
    let gate = Arc::new(AtomicBool::new(false));
    let fetch: Fetch = {
        let (natives, gate) = (natives.clone(), gate.clone());
        Box::new(move |_, target, _, cancel| {
            if target != Target::Native {
                return Ok(());
            }
            natives.fetch_add(1, Ordering::SeqCst);
            while !gate.load(Ordering::SeqCst) {
                if cancel.load(Ordering::SeqCst) {
                    return Err(FetchError::Cancelled);
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(FetchError::Failed("no route to github.com".into()))
        })
    };
    let (_scratch, dictation) = setup("relistnodl", json!({}), no_worker(fetch));
    dictation.preload().unwrap();
    eventually("the engine downloads", || {
        natives.load(Ordering::SeqCst) == 1
    });
    let (sender, told) = mpsc::channel();
    assert_eq!(
        dictation.list_devices_for(move |why| {
            let _ = sender.send(why);
        }),
        Ok(())
    );
    gate.store(true, Ordering::SeqCst);
    assert_eq!(told.recv_timeout(WAIT), Ok(NO_ENGINE.to_string()));
    downloads_done(&dictation);
    assert_eq!(
        natives.load(Ordering::SeqCst),
        1,
        "the engine was downloaded again"
    );
    assert_eq!(
        dictation.status().state,
        EngineState::Failed(
            "could not download the transcribe.cpp engine: no route to github.com".into()
        )
    );
}

/// T2v.4 (R3-001/R4-003), T2w.1: devices asked for while the model loads,
/// when that load fails and the listing after it fails too, tell who asked
/// why; the status keeps the load's failure alone.
#[cfg(unix)]
#[test]
fn a_listing_after_a_failed_load_that_fails_is_told_to_who_asked_alone() {
    let (scratch, dictation, signals, spawned) = staged(
        "relistfail",
        json!({}),
        &[("LOAD_GATE", "1"), ("LIST_FAIL", "2")],
        |_| {},
    );
    install_engine(&scratch.0);
    dictation.preload().unwrap();
    let loading = pid(&signals, 1);
    let (sender, told) = mpsc::channel();
    assert_eq!(
        dictation.list_devices_for(move |why| {
            let _ = sender.send(why);
        }),
        Ok(())
    );
    crash(loading);
    assert_eq!(told.recv_timeout(WAIT), Ok("no Vulkan".to_string()));
    let status = dictation.status();
    assert!(
        matches!(&status.state, EngineState::Failed(reason)
            if !reason.contains("no Vulkan") && !reason.contains("could not list")),
        "{status:?}"
    );
    assert!(status.devices.is_empty());
    assert_eq!(spawned.load(Ordering::SeqCst), 2);
    eventually("the listing worker's place is freed", || {
        workers_alive(&dictation) == 0
    });
}

/// T2w.1 (R4-001/R3-relist-turns-unloaded-into-failed): devices asked for
/// while the model loads, when the user unloads it and the listing after
/// that load is told to try again (another worker took the place the
/// killed one freed), leave the engine unloaded: only who asked is told.
#[cfg(unix)]
#[test]
fn a_relist_told_to_try_again_after_an_unload_leaves_the_engine_unloaded() {
    let (scratch, dictation, signals, spawned) =
        staged("relistagain", json!({}), &[("LOAD_GATE", "1")], |_| {});
    install_engine(&scratch.0);
    // Told before the listing after the load starts (the load's end is
    // told on its thread first): the place is taken as soon as it is free.
    let taken = Arc::new(AtomicBool::new(false));
    let states = Arc::new(Mutex::new(Vec::new()));
    {
        let (alive, taken, states) = (dictation.alive.clone(), taken.clone(), states.clone());
        dictation.listen(move |status| {
            states.lock().unwrap().push(status.state.clone());
            if status.state == EngineState::Unloaded
                && !taken.load(Ordering::SeqCst)
                && alive.try_claim(&AtomicBool::new(false)).is_ok()
            {
                taken.store(true, Ordering::SeqCst);
            }
        });
    }
    dictation.preload().unwrap();
    let loading = pid(&signals, 1);
    let (sender, told) = mpsc::channel();
    assert_eq!(
        dictation.list_devices_for(move |why| {
            let _ = sender.send(why);
        }),
        Ok(())
    );
    dictation.unload();
    assert_eq!(told.recv_timeout(WAIT), Ok(STILL_ENDING.to_string()));
    assert!(taken.load(Ordering::SeqCst));
    assert_eq!(dictation.status().state, EngineState::Unloaded);
    let states = states.lock().unwrap().clone();
    assert!(
        !states
            .iter()
            .any(|state| matches!(state, EngineState::Failed(_))),
        "{states:?}"
    );
    assert_eq!(spawned.load(Ordering::SeqCst), 1);
    eventually("the killed worker is gone", || !exists(loading));
    dictation.alive.release();
    assert_eq!(workers_alive(&dictation), 0);
}
