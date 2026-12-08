//! The supervisor with stand-ins: a shell script speaking the worker's
//! protocol (Unix only), downloads that never touch the network, and
//! minutes of milliseconds.

use super::*;
use serde_json::json;
#[cfg(unix)]
use std::sync::atomic::AtomicUsize;

/// A fresh state folder, removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "gss-dictation-supervisor-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const BASE: &str = "whisper-base-q5_k_m";
const SMALL: &str = "whisper-small-q5_k_m";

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

/// A stand-in worker. It lists one CPU, says `loaded` after
/// `$LOAD_DELAY` seconds, then answers each run with
/// `<samples> <language or auto> <style>` after `$RUN_DELAY` seconds; the
/// run of start number `$CRASH_ON` ends it instead. Started with
/// `--list-devices`, it lists the CPU and ends.
#[cfg(unix)]
const WORKER: &str = r#"
devices='{"type":"devices","devices":[{"id":"cpu:0","name":"CPU","description":"Test CPU","kind":"cpu","type":"cpu","memoryTotal":0}]}'
case " $* " in *" --list-devices "*) printf '%s\n' "$devices"; exit 0 ;; esac
sleep "${LOAD_DELAY:-0}"
printf '%s\n' "$devices" '{"type":"loaded","backend":"cpu","device":"Test CPU","ms":5,"warmupMs":2}'
while IFS= read -r header; do
  id=$(printf '%s' "$header" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  samples=$(printf '%s' "$header" | sed -n 's/.*"samples":\([0-9]*\).*/\1/p')
  language=$(printf '%s' "$header" | sed -n 's/.*"language":"\([^"]*\)".*/\1/p')
  style=$(printf '%s' "$header" | sed -n 's/.*"style":"\([^"]*\)".*/\1/p')
  dd bs=1 count=$((samples * 4)) of=/dev/null 2>/dev/null
  [ "$SPAWN" = "${CRASH_ON:-}" ] && exit 3
  sleep "${RUN_DELAY:-0}"
  printf '{"type":"text","id":%s,"text":"%s %s %s","ms":1}\n' "$id" "$samples" "${language:-auto}" "${style:-verbatim}"
done
"#;

/// Downloads that do nothing.
fn no_fetch() -> Fetch {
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
    }
}

/// Parts whose worker can't start: for what must never get that far.
fn no_worker(fetch: Fetch) -> Parts {
    Parts {
        program: Box::new(|| anyhow::bail!("no worker in this test")),
        fetch,
        minute: Duration::from_secs(60),
        check: Duration::from_millis(10),
        load_timeout: Duration::from_secs(20),
    }
}

/// A state folder with whisper base downloaded and chosen, plus
/// `settings`, and its dictation.
fn setup(name: &str, settings: Value, parts: Parts) -> (Scratch, Arc<Dictation>) {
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

/// Wait up to five seconds for `dictation`'s status to satisfy `ready`.
fn wait_for(dictation: &Dictation, ready: impl Fn(&DictationStatus) -> bool) -> DictationStatus {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let status = dictation.status();
        if ready(&status) {
            return status;
        }
        assert!(Instant::now() < until, "still {status:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(unix)]
fn text(dictation: &Arc<Dictation>, samples: usize, language: Option<&str>) -> String {
    dictation
        .transcribe(&vec![0.1; samples], language)
        .unwrap()
        .text
}

#[cfg(unix)]
#[test]
fn preload_returns_at_once_and_a_transcription_meanwhile_waits_for_the_load() {
    let spawned = Arc::new(AtomicUsize::new(0));
    let (_scratch, dictation) = setup(
        "preload",
        json!({}),
        parts(&spawned, &[("LOAD_DELAY", "0.5")], no_fetch()),
    );
    let asked = Instant::now();
    dictation.preload().unwrap();
    assert!(asked.elapsed() < Duration::from_millis(300), "{asked:?}");
    assert_eq!(dictation.status().state, EngineState::Loading);
    // Asked again while loading: still the one load.
    dictation.preload().unwrap();
    let transcript = dictation.transcribe(&[0.1; 4], None).unwrap();
    assert!(asked.elapsed() >= Duration::from_millis(450));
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
    let runs: Vec<_> = (0..2)
        .map(|_| {
            let dictation = dictation.clone();
            std::thread::spawn(move || text(&dictation, 2, None))
        })
        .collect();
    for run in runs {
        assert_eq!(run.join().unwrap(), "2 auto verbatim");
    }
    assert!(
        started.elapsed() >= Duration::from_millis(600),
        "overlapped"
    );
    assert_eq!(spawned.load(Ordering::SeqCst), 1);
}

/// With a minute of 20 ms, `2m` is 40 ms: an idle model goes, one being
/// transcribed with stays until the run ends.
#[cfg(unix)]
#[test]
fn an_idle_model_is_unloaded_on_time_but_never_while_busy() {
    let spawned = Arc::new(AtomicUsize::new(0));
    let mut parts = parts(&spawned, &[("RUN_DELAY", "0.3")], no_fetch());
    parts.minute = Duration::from_millis(20);
    let (_scratch, dictation) = setup("idle", json!({"unloadAfter": "2m"}), parts);
    let run = {
        let dictation = dictation.clone();
        std::thread::spawn(move || text(&dictation, 1, None))
    };
    wait_for(&dictation, |status| status.state == EngineState::Loaded);
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(dictation.status().state, EngineState::Loaded, "while busy");
    assert_eq!(run.join().unwrap(), "1 auto verbatim");
    wait_for(&dictation, |status| status.state == EngineState::Unloaded);
    assert_eq!(dictation.status().loaded, None);
    // The next use loads it again.
    assert_eq!(text(&dictation, 1, None), "1 auto verbatim");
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
    std::thread::sleep(Duration::from_millis(300));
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
    let told = Arc::new(Mutex::new(Vec::new()));
    let heard = told.clone();
    dictation.listen(move |status| heard.lock().unwrap().push(status.state.clone()));
    let error = dictation.transcribe(&[0.1; 3], None).unwrap_err();
    assert!(error.contains("ended"), "{error}");
    let EngineState::Failed(reason) = dictation.status().state else {
        panic!("not failed");
    };
    assert_eq!(reason, error);
    assert!(
        told.lock()
            .unwrap()
            .contains(&EngineState::Failed(reason.clone())),
        "the failure was told"
    );
    assert_eq!(text(&dictation, 3, None), "3 auto verbatim");
    assert_eq!(dictation.status().state, EngineState::Loaded);
    assert_eq!(spawned.load(Ordering::SeqCst), 2);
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

/// A callback that sends how its download ended.
fn ended() -> (Done, mpsc::Receiver<Result<(), String>>) {
    let (sender, receiver) = mpsc::channel();
    (
        Box::new(move |ended| {
            let _ = sender.send(ended);
        }),
        receiver,
    )
}

const WAIT: Duration = Duration::from_secs(5);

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
    wait_for(&dictation, |status| status.download.is_none());
    std::thread::sleep(Duration::from_millis(50));
    // The engine came with the model (the stand-in never unpacks it, so
    // each request asks again); the model was fetched once.
    let asked = asked.lock().unwrap();
    assert_eq!(asked[0], "native");
    assert_eq!(asked.iter().filter(|target| **target == SMALL).count(), 1);
    assert_eq!(
        dictation.download("whisper-tiny", Box::new(|_| {})),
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
    std::thread::sleep(Duration::from_millis(50));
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
    wait_for(&dictation, |status| status.download.is_none());
    assert_eq!(*asked.lock().unwrap(), vec!["native"]);
    assert!(dictation.status().installed.is_empty());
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
    let told = Arc::new(Mutex::new(Vec::<DictationStatus>::new()));
    let heard = told.clone();
    dictation.listen(move |status| heard.lock().unwrap().push(status.clone()));
    dictation.change(&json!({"language": "es"})).unwrap();
    let (done, finished) = ended();
    dictation.download(SMALL, done).unwrap();
    finished.recv_timeout(WAIT).unwrap().unwrap();
    wait_for(&dictation, |status| status.download.is_none());
    std::thread::sleep(Duration::from_millis(20));
    let told = told.lock().unwrap();
    assert_eq!(told[0].settings.language.as_deref(), Some("es"));
    assert!(
        told.iter()
            .any(|status| status.download.as_ref().is_some_and(|d| d.target == SMALL))
    );
    assert_eq!(told.last().unwrap().installed, vec![SMALL.to_string()]);
}

/// A load gets minutes, not the run's seconds: a first GPU load on a cold
/// driver cache took 47 s.
#[test]
fn the_real_parts_give_a_load_minutes_and_check_idle_every_15_s() {
    let parts = Parts::real();
    assert!(parts.load_timeout >= Duration::from_secs(180));
    assert_eq!(parts.check, Duration::from_secs(15));
    assert_eq!(parts.minute, Duration::from_secs(60));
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
}
