#[cfg(unix)]
use gpui_kit::AppContext as _;
use gpui_kit::TestAppContext;
use pi_rpc::remote::dictation::{
    CatalogEntry, DeviceStatus, DictationSettings, DictationStatus, DownloadStatus, ENGINE_TARGET,
    EngineState,
};
use pi_rpc::remote::relay as wire;
use serde_json::{Value, json};

use super::get;
use crate::features::remote;

/// This machine's server says `message`; whether the app took it (as
/// dictation's or as Remote access's).
fn hear(message: Value, cx: &mut TestAppContext) -> bool {
    cx.update(|cx| remote::heard_from_this_machine(&message, cx))
}

fn status(installed: &[&str], download: Option<&str>) -> DictationStatus {
    DictationStatus {
        settings: DictationSettings {
            model: Some("whisper-base-q5_k_m".into()),
            ..DictationSettings::default()
        },
        state: EngineState::Loaded,
        installed: installed.iter().map(|id| id.to_string()).collect(),
        download: download.map(|target| DownloadStatus {
            target: target.into(),
            done: 1,
            total: 2,
        }),
        ..DictationStatus::default()
    }
}

fn devices_error(cx: &mut TestAppContext) -> Option<String> {
    cx.update(|cx| remote::get(cx)?.devices_error().map(str::to_string))
}

fn dictation_error(cx: &mut TestAppContext) -> Option<String> {
    cx.update(|cx| get(cx)?.error().map(str::to_string))
}

#[gpui::test]
fn every_dictation_message_is_the_whole_state_and_the_catalog_is_kept(cx: &mut TestAppContext) {
    cx.update(|cx| remote::load(None, None, false, cx));
    assert!(hear(wire::dictation_status(&status(&[], None)), cx));
    let entry = CatalogEntry {
        id: "whisper-base-q5_k_m".into(),
        label: "Whisper base".into(),
        bytes: 63_786_048,
        wer_centi: 519,
        languages: vec!["en".into()],
        license: "mit".into(),
    };
    assert!(hear(
        wire::dictation_catalog(std::slice::from_ref(&entry)),
        cx
    ));
    // A later push replaces what was known, field for field.
    let next = DictationStatus {
        state: EngineState::Failed("the GPU ran out of memory".into()),
        ..status(&["whisper-base-q5_k_m"], None)
    };
    assert!(hear(wire::dictation_status(&next), cx));
    cx.update(|cx| {
        let dictation = get(cx).unwrap();
        assert_eq!(dictation.status(), Some(&next));
        assert_eq!(dictation.catalog(), [entry]);
    });
    // The server went: nothing is known of it until it answers again.
    cx.update(remote::this_machine_lost);
    cx.update(|cx| assert_eq!(get(cx).unwrap().status(), None));
}

#[gpui::test]
fn a_refusal_of_a_dictation_request_never_shows_under_paired_devices(cx: &mut TestAppContext) {
    cx.update(|cx| remote::load(None, None, false, cx));
    let refused = json!({
        "type": "error",
        "id": "dictation:delete",
        "message": "Whisper base is loaded; unload it first",
    });
    assert!(hear(refused, cx));
    assert_eq!(
        dictation_error(cx).as_deref(),
        Some("Whisper base is loaded; unload it first")
    );
    assert_eq!(devices_error(cx), None);
    // With nothing of dictation under way, an error without an id is still
    // Remote access's.
    assert!(hear(
        json!({"type": "error", "message": "could not revoke"}),
        cx
    ));
    assert_eq!(devices_error(cx).as_deref(), Some("could not revoke"));
    assert_eq!(
        dictation_error(cx).as_deref(),
        Some("Whisper base is loaded; unload it first")
    );
}

/// While a download runs and a device list is asked for, an error without
/// an id is still Remote access's: a revoke that failed reaches Paired
/// devices, and dictation shows nothing.
#[gpui::test]
fn a_revoke_error_during_a_download_reaches_paired_devices(cx: &mut TestAppContext) {
    cx.update(|cx| remote::load(None, None, false, cx));
    cx.update(|cx| {
        let dictation = cx.default_global::<super::Dictation>();
        dictation.requested.insert("whisper-small-q5_k_m".into());
        dictation.devices_asked = Some(Vec::new());
    });
    assert!(hear(
        wire::dictation_status(&status(&[], Some("whisper-small-q5_k_m"))),
        cx
    ));
    assert!(hear(
        json!({"type": "error", "message": "could not revoke the device"}),
        cx
    ));
    assert_eq!(
        devices_error(cx).as_deref(),
        Some("could not revoke the device")
    );
    assert_eq!(dictation_error(cx), None);
    // Nothing dictation waited for ended because of it.
    cx.update(|cx| {
        let dictation = get(cx).unwrap();
        assert!(dictation.requested("whisper-small-q5_k_m"));
        assert!(dictation.devices_asked());
    });
}

/// Dictation takes only errors whose id starts with `dictation:`; any other
/// id, or none, is never dictation's, even with a download asked for, a
/// device list asked for and a Cancel just sent.
#[gpui::test]
fn dictation_errors_without_the_dictation_prefix_are_not_taken(cx: &mut TestAppContext) {
    cx.update(|cx| {
        let mut dictation = super::Dictation::default();
        dictation.requested.insert("whisper-base-q5_k_m".into());
        dictation.devices_asked = Some(Vec::new());
        dictation.cancelled.insert("whisper-small-q5_k_m".into());
        cx.set_global(dictation);
    });
    for error in [
        json!({"type": "error", "message": "the download was cancelled"}),
        json!({"type": "error", "id": "download", "message": "timed out"}),
        json!({"type": "error", "id": "pair-1", "message": "no code"}),
        json!({"type": "error", "id": "Dictation:devices", "message": "no"}),
        json!({"type": "error", "id": 7, "message": "no"}),
    ] {
        assert!(
            !cx.update(|cx| super::heard(&error, cx)),
            "dictation took {error}"
        );
    }
    assert_eq!(dictation_error(cx), None);
    cx.update(|cx| {
        let dictation = get(cx).unwrap();
        assert!(dictation.requested("whisper-base-q5_k_m"));
        assert!(dictation.devices_asked());
    });
}

/// A failed download says why under the page, and its model is no longer
/// waited for; a failed device list ends the wait for it.
#[gpui::test]
fn requested_and_devices_asked_clear_on_their_own_error(cx: &mut TestAppContext) {
    cx.update(|cx| remote::load(None, None, false, cx));
    cx.update(|cx| {
        let dictation = cx.default_global::<super::Dictation>();
        dictation.requested.insert("whisper-small-q5_k_m".into());
        dictation.requested.insert("whisper-base-q5_k_m".into());
        dictation.devices_asked = Some(Vec::new());
    });
    assert!(hear(
        json!({"type": "error", "id": "dictation:download:whisper-small-q5_k_m",
            "message": "could not download Whisper small: timed out"}),
        cx
    ));
    assert_eq!(
        dictation_error(cx).as_deref(),
        Some("could not download Whisper small: timed out")
    );
    cx.update(|cx| {
        let dictation = get(cx).unwrap();
        assert!(!dictation.requested("whisper-small-q5_k_m"));
        // Another model's request is untouched.
        assert!(dictation.requested("whisper-base-q5_k_m"));
        assert!(dictation.devices_asked());
    });
    assert!(hear(
        json!({"type": "error", "id": "dictation:devices",
            "message": "the engine could not start"}),
        cx
    ));
    cx.update(|cx| assert!(!get(cx).unwrap().devices_asked()));
    assert_eq!(
        dictation_error(cx).as_deref(),
        Some("the engine could not start")
    );
    assert_eq!(devices_error(cx), None);
}

fn gpu(id: &str) -> DeviceStatus {
    DeviceStatus {
        id: id.into(),
        name: "Vulkan0".into(),
        description: "NVIDIA GeForce RTX 5060 Laptop GPU".into(),
        kind: "vulkan".into(),
        device_type: "gpu".into(),
        memory_total: 8 << 30,
    }
}

/// The wait for a device list ends with a status that lists other devices
/// than were known when it was asked, or one with no download under way
/// (the listing's answer); a download's progress alone doesn't end it.
/// Losing the server ends every wait.
#[gpui::test]
fn devices_asked_clears_once_a_status_shows_the_list_refreshed(cx: &mut TestAppContext) {
    cx.update(|cx| remote::load(None, None, false, cx));
    let with = |devices: Vec<DeviceStatus>, download: Option<&str>| DictationStatus {
        devices,
        ..status(&[], download)
    };
    assert!(hear(
        wire::dictation_status(&with(vec![gpu("a")], None)),
        cx
    ));
    let ask = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            let dictation = cx.global_mut::<super::Dictation>();
            dictation.devices_asked = Some(dictation.known_devices());
        })
    };

    // The same devices, while the engine downloads: still waiting.
    ask(cx);
    assert!(hear(
        wire::dictation_status(&with(vec![gpu("a")], Some(ENGINE_TARGET))),
        cx
    ));
    cx.update(|cx| assert!(get(cx).unwrap().devices_asked()));
    // Another list, even mid-download: refreshed.
    assert!(hear(
        wire::dictation_status(&with(vec![gpu("a"), gpu("b")], Some(ENGINE_TARGET))),
        cx
    ));
    cx.update(|cx| assert!(!get(cx).unwrap().devices_asked()));

    // The same list with nothing downloading: the listing answered.
    ask(cx);
    assert!(hear(
        wire::dictation_status(&with(vec![gpu("a"), gpu("b")], None)),
        cx
    ));
    cx.update(|cx| assert!(!get(cx).unwrap().devices_asked()));
    // An empty list answered: not waited for forever either.
    ask(cx);
    assert!(hear(wire::dictation_status(&with(Vec::new(), None)), cx));
    cx.update(|cx| assert!(!get(cx).unwrap().devices_asked()));

    // The server went: nothing is waited for.
    ask(cx);
    cx.update(|cx| {
        cx.global_mut::<super::Dictation>()
            .requested
            .insert("whisper-base-q5_k_m".into());
    });
    cx.update(remote::this_machine_lost);
    cx.update(|cx| {
        let dictation = get(cx).unwrap();
        assert!(!dictation.devices_asked());
        assert!(!dictation.requested("whisper-base-q5_k_m"));
    });
}

/// What the user's own Cancel stops answers with each download's id: no
/// danger error, and not Remote access's either. A real failure after it
/// still shows.
#[gpui::test]
fn the_user_s_own_cancel_echo_is_not_shown_as_an_error(cx: &mut TestAppContext) {
    cx.update(|cx| remote::load(None, None, false, cx));
    cx.update(|cx| {
        let dictation = cx.default_global::<super::Dictation>();
        dictation.requested.insert("whisper-small-q5_k_m".into());
        dictation.requested.insert("whisper-base-q5_k_m".into());
        // As `cancel` leaves it once sent.
        dictation.cancelled_now();
    });
    for model in ["whisper-small-q5_k_m", "whisper-base-q5_k_m"] {
        assert!(hear(
            json!({"type": "error", "id": format!("dictation:download:{model}"),
                "message": "the download was cancelled"}),
            cx
        ));
    }
    assert_eq!(dictation_error(cx), None);
    assert_eq!(devices_error(cx), None);
    // Downloaded again later, its failure is shown.
    cx.update(|cx| {
        cx.global_mut::<super::Dictation>()
            .requested
            .insert("whisper-base-q5_k_m".into());
    });
    assert!(hear(
        json!({"type": "error", "id": "dictation:download:whisper-base-q5_k_m",
            "message": "the checksum did not match"}),
        cx
    ));
    assert_eq!(
        dictation_error(cx).as_deref(),
        Some("the checksum did not match")
    );
}

/// What the page sends reaches this machine's server as the relay's
/// `dictation` shapes, each with an id of its own; a model asked for is
/// waited for until a status lists it as downloaded.
#[cfg(unix)]
#[gpui::test]
fn the_page_s_requests_reach_the_server_with_dictation_ids(cx: &mut TestAppContext) {
    use std::time::Duration;

    let received = cx.update(super::fake_server);
    let next = || {
        received
            .recv_timeout(Duration::from_secs(10))
            .expect("a message to the server")
    };

    cx.update(super::refresh);
    assert_eq!(
        next(),
        json!({"type": "dictation", "id": "dictation:status"})
    );
    assert_eq!(
        next(),
        json!({"type": "dictation", "action": "catalog", "id": "dictation:catalog"})
    );
    cx.update(|cx| super::change(json!({"unloadAfter": "10m"}), cx));
    assert_eq!(
        next(),
        json!({"type": "dictation", "settings": {"unloadAfter": "10m"}, "id": "dictation:change"})
    );
    cx.update(super::preload);
    assert_eq!(
        next(),
        json!({"type": "dictation", "action": "preload", "id": "dictation:preload"})
    );
    cx.update(super::unload);
    assert_eq!(
        next(),
        json!({"type": "dictation", "action": "unload", "id": "dictation:unload"})
    );
    cx.update(|cx| super::delete("whisper-base-q5_k_m", cx));
    assert_eq!(
        next(),
        json!({"type": "dictation", "action": "delete", "model": "whisper-base-q5_k_m",
            "id": "dictation:delete"})
    );
    cx.update(super::find_devices);
    assert_eq!(
        next(),
        json!({"type": "dictation", "action": "devices", "id": "dictation:devices"})
    );
    cx.update(|cx| assert!(get(cx).unwrap().devices_asked()));

    cx.update(|cx| super::download("whisper-small-q5_k_m", cx));
    assert_eq!(
        next(),
        json!({"type": "dictation", "action": "download", "model": "whisper-small-q5_k_m",
            "id": "dictation:download:whisper-small-q5_k_m"})
    );
    cx.update(|cx| assert!(get(cx).unwrap().requested("whisper-small-q5_k_m")));
    // Still waiting behind the engine's download.
    assert!(hear(
        wire::dictation_status(&status(&[], Some(ENGINE_TARGET))),
        cx
    ));
    cx.update(|cx| assert!(get(cx).unwrap().requested("whisper-small-q5_k_m")));
    assert!(hear(
        wire::dictation_status(&status(&["whisper-small-q5_k_m"], None)),
        cx
    ));
    cx.update(|cx| assert!(!get(cx).unwrap().requested("whisper-small-q5_k_m")));

    cx.update(|cx| super::download("whisper-base-q5_k_m", cx));
    let _ = next();
    cx.update(super::cancel);
    assert_eq!(
        next(),
        json!({"type": "dictation", "action": "cancel", "id": "dictation:cancel"})
    );
    cx.update(|cx| {
        let dictation = get(cx).unwrap();
        assert!(!dictation.requested("whisper-base-q5_k_m"));
        assert_eq!(dictation.error(), None);
    });
    // What Cancel stopped answers with the download's id: dictation's,
    // shown neither as its error nor as Remote access's.
    assert!(hear(
        json!({"type": "error", "id": "dictation:download:whisper-base-q5_k_m",
            "message": "the download was cancelled"}),
        cx
    ));
    assert_eq!(dictation_error(cx), None);
    assert_eq!(devices_error(cx), None);
}

/// Not connected, a request says it wasn't sent, apart from what the server
/// refuses, instead of vanishing.
#[gpui::test]
fn a_request_while_the_server_is_away_says_it_was_not_sent(cx: &mut TestAppContext) {
    cx.update(|cx| remote::load(None, None, false, cx));
    cx.update(|cx| super::download("whisper-base-q5_k_m", cx));
    cx.update(|cx| {
        let dictation = get(cx).unwrap();
        assert!(dictation.not_sent());
        assert_eq!(dictation.error(), None);
        assert!(!dictation.requested("whisper-base-q5_k_m"));
    });
    cx.update(super::find_devices);
    cx.update(|cx| assert!(!get(cx).unwrap().devices_asked()));
    // A refusal heard later replaces it.
    assert!(hear(
        json!({"type": "error", "id": "dictation:preload", "message": "no model is chosen"}),
        cx
    ));
    cx.update(|cx| {
        let dictation = get(cx).unwrap();
        assert!(!dictation.not_sent());
        assert_eq!(dictation.error(), Some("no model is chosen"));
    });
}

/// This machine's server, as a socket the test reads: what the app sends it
/// comes out of the returned function, one message at a time.
#[cfg(unix)]
fn serve(cx: &mut TestAppContext) -> impl Fn() -> Value + use<> {
    let received = cx.update(super::fake_server);
    move || {
        received
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("a message to the server")
    }
}

/// A composer's taker whose text goes nowhere.
#[cfg(unix)]
fn composer() -> super::Taker {
    super::Taker::Composer(std::rc::Rc::new(|_, _| {}))
}

/// Stop the take that records, and let what it sends go.
#[cfg(unix)]
fn stop(cx: &mut TestAppContext) {
    cx.update(super::stop);
    cx.run_until_parked();
}

/// A view to own takes: any entity's id.
#[cfg(unix)]
fn a_view(cx: &mut TestAppContext) -> gpui_kit::EntityId {
    cx.update(|cx| cx.new(|_| ()).entity_id())
}

/// Where a composer's text would go, and what went there.
#[cfg(unix)]
fn inbox() -> (super::Deliver, std::rc::Rc<std::cell::RefCell<Vec<String>>>) {
    let got = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let into = got.clone();
    (
        std::rc::Rc::new(move |told, _| {
            if let super::ComposerTake::Text(text) = told {
                into.borrow_mut().push(text);
            }
        }),
        got,
    )
}

/// Everything a composer's take tells its owner, in order.
#[cfg(unix)]
fn told() -> (
    super::Deliver,
    std::rc::Rc<std::cell::RefCell<Vec<super::ComposerTake>>>,
) {
    let got = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let into = got.clone();
    (
        std::rc::Rc::new(move |told, _| into.borrow_mut().push(told)),
        got,
    )
}

/// T3: a composer's take tells its owner (the voice toggle's GPU engine)
/// when its audio leaves, its text, and why it ended without one (the
/// server not there, a refusal, nothing heard or recognized), each after
/// the update that moved it; the problem is still kept as before.
#[cfg(unix)]
#[gpui::test]
fn a_composer_s_take_tells_its_owner_how_it_goes(cx: &mut TestAppContext) {
    use super::{ComposerTake, TakeProblem};

    cx.update(|cx| remote::load(None, None, false, cx));
    let view = a_view(cx);
    let (deliver, got) = told();
    assert!(!start(
        view,
        super::Taker::Composer(deliver),
        vec![0.2; 800],
        cx
    ));
    cx.run_until_parked();
    assert_eq!(*got.borrow(), [ComposerTake::Failed(TakeProblem::NotSent)]);

    let next = serve(cx);
    let (deliver, got) = told();
    assert!(start(
        view,
        super::Taker::Composer(deliver),
        vec![0.2; 800],
        cx
    ));
    let _preload = next();
    stop(cx);
    let transcribe = next()["id"].clone();
    assert!(hear(text_for(&transcribe, "hola"), cx));
    cx.run_until_parked();
    assert_eq!(
        *got.borrow(),
        [
            ComposerTake::Transcribing,
            ComposerTake::Text("hola".into())
        ]
    );

    let (deliver, got) = told();
    assert!(start(
        view,
        super::Taker::Composer(deliver),
        vec![0.2; 800],
        cx
    ));
    let preload = next()["id"].clone();
    assert!(hear(refusal(&preload, "no model is chosen"), cx));
    cx.run_until_parked();
    assert_eq!(
        *got.borrow(),
        [ComposerTake::Failed(TakeProblem::Refused(
            "no model is chosen".into()
        ))]
    );
    assert_eq!(
        problem(view, cx),
        Some(TakeProblem::Refused("no model is chosen".into()))
    );

    let (deliver, got) = told();
    assert!(start(view, super::Taker::Composer(deliver), Vec::new(), cx));
    let _preload = next();
    stop(cx);
    assert_eq!(
        *got.borrow(),
        [ComposerTake::Failed(TakeProblem::NothingHeard)]
    );

    let (deliver, got) = told();
    assert!(start(
        view,
        super::Taker::Composer(deliver),
        vec![0.2; 800],
        cx
    ));
    let _preload = next();
    stop(cx);
    let transcribe = next()["id"].clone();
    assert!(hear(text_for(&transcribe, " "), cx));
    cx.run_until_parked();
    assert_eq!(
        *got.borrow(),
        [
            ComposerTake::Transcribing,
            ComposerTake::Failed(TakeProblem::NothingRecognized)
        ]
    );
}

#[cfg(unix)]
fn shown(view: gpui_kit::EntityId, cx: &mut TestAppContext) -> Option<&'static str> {
    cx.update(|cx| {
        get(cx)?.take_of(view).map(|shown| match shown {
            super::TakeShown::Recording { .. } => "recording",
            super::TakeShown::Transcribing => "transcribing",
        })
    })
}

#[cfg(unix)]
fn problem(view: gpui_kit::EntityId, cx: &mut TestAppContext) -> Option<super::TakeProblem> {
    cx.update(|cx| get(cx)?.take_problem(view).cloned())
}

/// Start `view`'s take with a microphone that heard `samples`.
#[cfg(unix)]
fn start(
    view: gpui_kit::EntityId,
    taker: super::Taker,
    samples: Vec<f32>,
    cx: &mut TestAppContext,
) -> bool {
    cx.update(|cx| super::start_with(view, taker, || super::Mic::heard(samples), cx))
}

/// S7: starting asks the server to load the model at once (Handy-style);
/// stopping sends what the microphone heard as 16 kHz PCM16 with the take's
/// own id; the reply's text goes to the composer that owns the take, and
/// the take is over.
#[cfg(unix)]
#[gpui::test]
fn a_take_preloads_sends_what_it_heard_and_hands_its_text_to_its_owner(cx: &mut TestAppContext) {
    let next = serve(cx);
    let view = a_view(cx);
    let (deliver, got) = inbox();
    let samples: Vec<f32> = (0..1_600).map(|i| (i as f32 / 1_600.) - 0.5).collect();
    assert!(start(
        view,
        super::Taker::Composer(deliver),
        samples.clone(),
        cx
    ));
    assert_eq!(
        next(),
        json!({"type": "dictation", "action": "preload", "id": "dictation:mic:preload:1"})
    );
    assert_eq!(shown(view, cx), Some("recording"));
    // Another view's mic waits: one take for the whole app.
    let other = a_view(cx);
    cx.update(|cx| {
        assert!(get(cx).unwrap().busy_elsewhere(other));
        assert!(!get(cx).unwrap().busy_elsewhere(view));
        super::press(other, composer(), cx);
    });
    assert_eq!(shown(other, cx), None);

    stop(cx);
    let sent = next();
    assert_eq!(sent["type"], "dictation");
    assert_eq!(sent["action"], "transcribe");
    assert_eq!(sent["id"], "dictation:mic:1");
    assert_eq!(
        sent["audio"],
        pi_rpc::remote::dictation::encode_pcm16(&gentle_core::dictation::to_pcm16(&samples))
    );
    assert_eq!(shown(view, cx), Some("transcribing"));

    assert!(hear(
        wire::dictation_text(&pi_rpc::remote::dictation::DictationText {
            id: Some("dictation:mic:1".into()),
            text: "fix the login bug".into(),
            ms: 38,
            audio_ms: 100,
        }),
        cx
    ));
    cx.run_until_parked();
    assert_eq!(*got.borrow(), ["fix the login bug"]);
    assert_eq!(shown(view, cx), None);
    assert_eq!(problem(view, cx), None);
    // A composer's take leaves the Test's result alone.
    cx.update(|cx| assert_eq!(get(cx).unwrap().tested(), None));
}

/// Esc (cancel) while recording sends nothing; while transcribing, the
/// text that comes later is dropped, never inserted, and the next take
/// waits for its own.
#[cfg(unix)]
#[gpui::test]
fn a_cancelled_take_sends_nothing_and_drops_its_late_text(cx: &mut TestAppContext) {
    let next = serve(cx);
    let view = a_view(cx);
    let (deliver, got) = inbox();
    assert!(start(
        view,
        super::Taker::Composer(deliver),
        vec![0.1; 800],
        cx
    ));
    let _preload = next();
    // Only the owner cancels its take.
    assert!(!cx.update(|cx| super::cancel_take(a_view_in(cx), cx)));
    assert!(cx.update(|cx| super::cancel_take(view, cx)));
    assert_eq!(shown(view, cx), None);
    stop(cx);

    let (deliver, late) = inbox();
    assert!(start(
        view,
        super::Taker::Composer(deliver),
        vec![0.1; 800],
        cx
    ));
    // Nothing was sent for the cancelled take: the next message is this
    // take's preload.
    assert_eq!(next()["id"], "dictation:mic:preload:2");
    stop(cx);
    assert_eq!(next()["id"], "dictation:mic:2");
    assert!(cx.update(|cx| super::cancel_take(view, cx)));
    let text = |id: &str| {
        wire::dictation_text(&pi_rpc::remote::dictation::DictationText {
            id: Some(id.into()),
            text: "too late".into(),
            ms: 1,
            audio_ms: 50,
        })
    };
    // Still dictation's (not Remote access's), but not inserted.
    assert!(hear(text("dictation:mic:2"), cx));
    cx.run_until_parked();
    assert!(got.borrow().is_empty() && late.borrow().is_empty());

    let (deliver, third) = inbox();
    assert!(start(
        view,
        super::Taker::Composer(deliver),
        vec![0.1; 800],
        cx
    ));
    let _preload = next();
    stop(cx);
    assert_eq!(next()["id"], "dictation:mic:3");
    assert!(hear(text("dictation:mic:2"), cx));
    cx.run_until_parked();
    assert!(third.borrow().is_empty(), "an older take's text");
    assert_eq!(shown(view, cx), Some("transcribing"));
    assert!(hear(text("dictation:mic:3"), cx));
    cx.run_until_parked();
    assert_eq!(*third.borrow(), ["too late"]);
}

#[cfg(unix)]
fn a_view_in(cx: &mut gpui_kit::App) -> gpui_kit::EntityId {
    cx.new(|_| ()).entity_id()
}

/// A take's refusals are its owner's to show (the load it asked for, or
/// its transcription), never the page's error nor Remote access's.
#[cfg(unix)]
#[gpui::test]
fn a_take_s_refusal_is_its_owner_s_problem(cx: &mut TestAppContext) {
    let next = serve(cx);
    let view = a_view(cx);
    assert!(start(view, composer(), vec![0.2; 800], cx));
    let _preload = next();
    // The load fails while recording: the take ends, the mic closes.
    assert!(hear(
        json!({"type": "error", "id": "dictation:mic:preload:1", "message": "no model is chosen"}),
        cx
    ));
    assert_eq!(shown(view, cx), None);
    assert_eq!(
        problem(view, cx),
        Some(super::TakeProblem::Refused("no model is chosen".into()))
    );
    assert_eq!(dictation_error(cx), None);
    assert_eq!(devices_error(cx), None);
    // The next take clears it; its transcription refused shows the same way.
    assert!(start(view, composer(), vec![0.2; 800], cx));
    assert_eq!(problem(view, cx), None);
    let _preload = next();
    stop(cx);
    assert_eq!(next()["id"], "dictation:mic:2");
    assert!(hear(
        json!({"type": "error", "id": "dictation:mic:2", "message": "dictation is busy, try again"}),
        cx
    ));
    assert_eq!(
        problem(view, cx),
        Some(super::TakeProblem::Refused(
            "dictation is busy, try again".into()
        ))
    );
    // Another view doesn't see it; dismissing it clears it.
    let other = a_view(cx);
    assert_eq!(problem(other, cx), None);
    cx.update(|cx| super::dismiss_problem(view, cx));
    assert_eq!(problem(view, cx), None);
}

/// Without this machine's server nothing records (the problem says so);
/// stopping before anything was heard sends nothing; the server going
/// while the text is awaited ends the take.
#[cfg(unix)]
#[gpui::test]
fn a_take_needs_the_server_and_something_heard(cx: &mut TestAppContext) {
    cx.update(|cx| remote::load(None, None, false, cx));
    let view = a_view(cx);
    assert!(!start(view, composer(), vec![0.2; 800], cx));
    assert_eq!(shown(view, cx), None);
    assert_eq!(problem(view, cx), Some(super::TakeProblem::NotSent));

    let next = serve(cx);
    assert!(start(view, composer(), Vec::new(), cx));
    let _preload = next();
    stop(cx);
    assert_eq!(shown(view, cx), None);
    assert_eq!(problem(view, cx), Some(super::TakeProblem::NothingHeard));

    assert!(start(view, composer(), vec![0.2; 800], cx));
    let _preload = next();
    stop(cx);
    assert_eq!(next()["action"], "transcribe");
    cx.update(remote::this_machine_lost);
    assert_eq!(shown(view, cx), None);
    assert_eq!(problem(view, cx), Some(super::TakeProblem::NotSent));
}

/// S9: the page's Test goes the same way and keeps the text with how long
/// the model took and the audio's length.
#[cfg(unix)]
#[gpui::test]
fn the_test_keeps_its_text_and_latency(cx: &mut TestAppContext) {
    let next = serve(cx);
    let page = a_view(cx);
    assert!(start(page, super::Taker::Test, vec![0.2; 16_000], cx));
    assert_eq!(next()["id"], "dictation:mic:preload:1");
    stop(cx);
    assert_eq!(next()["id"], "dictation:mic:1");
    let text = pi_rpc::remote::dictation::DictationText {
        id: Some("dictation:mic:1".into()),
        text: "hello world".into(),
        ms: 38,
        audio_ms: 1_000,
    };
    assert!(hear(wire::dictation_text(&text), cx));
    cx.update(|cx| assert_eq!(get(cx).unwrap().tested(), Some(&text)));
    assert_eq!(shown(page, cx), None);
    // A new Test starts without the last one's result.
    assert!(start(page, super::Taker::Test, vec![0.2; 800], cx));
    cx.update(|cx| assert_eq!(get(cx).unwrap().tested(), None));
}

/// The error the server echoes for the request whose id is `id`.
#[cfg(unix)]
fn refusal(id: &Value, message: &str) -> Value {
    json!({"type": "error", "id": id, "message": message})
}

/// The text the server sends for the transcription whose id is `id`.
#[cfg(unix)]
fn text_for(id: &Value, text: &str) -> Value {
    wire::dictation_text(&pi_rpc::remote::dictation::DictationText {
        id: id.as_str().map(str::to_string),
        text: text.into(),
        ms: 12,
        audio_ms: 50,
    })
}

/// A1: each take's load has its own id, so the refusal of a cancelled
/// take's load that comes late leaves the next take recording; the next
/// take's own refusal still ends it.
#[cfg(unix)]
#[gpui::test]
fn a_stale_preload_refusal_leaves_the_next_take_alone(cx: &mut TestAppContext) {
    let next = serve(cx);
    let view = a_view(cx);
    assert!(start(view, composer(), vec![0.2; 800], cx));
    let first = next()["id"].clone();
    assert!(cx.update(|cx| super::cancel_take(view, cx)));
    assert!(start(view, composer(), vec![0.2; 800], cx));
    let second = next()["id"].clone();

    assert!(hear(refusal(&first, "no model is chosen"), cx));
    assert_eq!(shown(view, cx), Some("recording"));
    assert_eq!(problem(view, cx), None);
    assert_eq!(first, "dictation:mic:preload:1");
    assert_eq!(second, "dictation:mic:preload:2");

    assert!(hear(refusal(&second, "no model is chosen"), cx));
    assert_eq!(shown(view, cx), None);
    assert_eq!(
        problem(view, cx),
        Some(super::TakeProblem::Refused("no model is chosen".into()))
    );
}

/// A1: once a take is transcribing, a refusal of the load it asked for
/// doesn't end it: its transcription answers for itself, and its text
/// still lands.
#[cfg(unix)]
#[gpui::test]
fn a_preload_refusal_while_transcribing_keeps_the_text(cx: &mut TestAppContext) {
    let next = serve(cx);
    let view = a_view(cx);
    let (deliver, got) = inbox();
    assert!(start(
        view,
        super::Taker::Composer(deliver),
        vec![0.2; 800],
        cx
    ));
    let preload = next()["id"].clone();
    stop(cx);
    let transcribe = next()["id"].clone();
    assert_eq!(transcribe, "dictation:mic:1");

    assert!(hear(refusal(&preload, "the model is still loading"), cx));
    assert_eq!(shown(view, cx), Some("transcribing"));
    assert!(hear(text_for(&transcribe, "fix the login bug"), cx));
    cx.run_until_parked();
    assert_eq!(*got.borrow(), ["fix the login bug"]);
    assert_eq!(problem(view, cx), None);
}

/// The take's audio is encoded off the UI thread before it is sent: a take
/// cancelled meanwhile sends nothing.
#[cfg(unix)]
#[gpui::test]
fn a_take_cancelled_while_its_audio_is_encoded_sends_nothing(cx: &mut TestAppContext) {
    use std::time::Duration;

    let received = cx.update(super::fake_server);
    let view = a_view(cx);
    assert!(start(view, composer(), vec![0.2; 16_000], cx));
    assert_eq!(
        received.recv_timeout(Duration::from_secs(10)).unwrap()["action"],
        "preload"
    );
    cx.update(super::stop);
    assert_eq!(shown(view, cx), Some("transcribing"));
    assert!(cx.update(|cx| super::cancel_take(view, cx)));
    cx.run_until_parked();
    assert!(
        received.recv_timeout(Duration::from_millis(300)).is_err(),
        "a take cancelled before its audio left sends nothing"
    );
    assert_eq!(shown(view, cx), None);
}

/// The take's look at the microphone: one that fails while it records ends
/// the take with that failure as its problem, and nothing is transcribed.
#[cfg(unix)]
#[gpui::test]
fn a_microphone_that_fails_mid_take_ends_it_with_its_problem(cx: &mut TestAppContext) {
    use std::time::Duration;

    let received = cx.update(super::fake_server);
    let view = a_view(cx);
    for (error, expected) in [
        (super::MicError::Denied, super::TakeProblem::Denied),
        (super::MicError::NoDevice, super::TakeProblem::NoMicrophone),
        (
            super::MicError::Failed("the device was unplugged".into()),
            super::TakeProblem::MicFailed("the device was unplugged".into()),
        ),
        (
            super::MicError::Unsupported("dsd-u8".into()),
            super::TakeProblem::UnsupportedFormat("dsd-u8".into()),
        ),
    ] {
        let mic = super::Mic::heard(vec![0.2; 1_600]);
        let fail = mic.failer();
        assert!(cx.update(|cx| super::start_with(view, composer(), move || mic, cx)));
        assert_eq!(
            received.recv_timeout(Duration::from_secs(10)).unwrap()["action"],
            "preload"
        );
        cx.executor().advance_clock(super::POLL);
        cx.run_until_parked();
        assert_eq!(shown(view, cx), Some("recording"), "still live");
        fail(error);
        cx.executor().advance_clock(super::POLL);
        cx.run_until_parked();
        assert_eq!(shown(view, cx), None);
        assert_eq!(problem(view, cx), Some(expected));
    }
    assert!(
        received.recv_timeout(Duration::from_millis(300)).is_err(),
        "a failed microphone's take is not transcribed"
    );
}

/// A take that reaches five minutes, the most one transcription takes,
/// stops by itself and sends all of it.
#[cfg(unix)]
#[gpui::test]
fn a_take_at_the_five_minute_limit_stops_and_sends_by_itself(cx: &mut TestAppContext) {
    use pi_rpc::remote::dictation::{MAX_AUDIO_SAMPLES, decode_pcm16};
    use std::time::Duration;

    let received = cx.update(super::fake_server);
    let view = a_view(cx);
    assert!(start(view, composer(), vec![0.1; MAX_AUDIO_SAMPLES], cx));
    assert_eq!(
        received.recv_timeout(Duration::from_secs(10)).unwrap()["action"],
        "preload"
    );
    assert_eq!(shown(view, cx), Some("recording"));
    cx.executor().advance_clock(super::POLL);
    cx.run_until_parked();
    let sent = received.recv_timeout(Duration::from_secs(30)).unwrap();
    assert_eq!(sent["action"], "transcribe");
    assert_eq!(sent["id"], "dictation:mic:1");
    let audio = decode_pcm16(sent["audio"].as_str().unwrap()).unwrap();
    assert_eq!(audio.len(), MAX_AUDIO_SAMPLES);
    assert_eq!(shown(view, cx), Some("transcribing"));
}

/// Reduced motion: the wave rests in one shape whatever the microphone
/// hears, so the redraw of the clock each second doesn't step its bars.
#[test]
fn the_wave_holds_still_with_reduced_motion() {
    use super::bubble::{BARS, wave_heights};

    let quiet = super::Mic::heard(vec![0.; 3_200]).levels().levels();
    let loud = super::Mic::heard(vec![0.5; 3_200]).levels().levels();
    assert_ne!(
        wave_heights(&quiet, false),
        wave_heights(&loud, false),
        "the wave follows the voice"
    );
    let still = wave_heights(&quiet, true);
    assert_eq!(still.len(), BARS);
    assert_eq!(still, wave_heights(&loud, true), "held still");
}

/// An empty transcription is a composer's problem; the Test still shows
/// it on its row ("nothing was recognized" there), with its latency.
#[cfg(unix)]
#[gpui::test]
fn an_empty_test_transcription_stays_on_the_test_s_row(cx: &mut TestAppContext) {
    let next = serve(cx);
    let page = a_view(cx);
    assert!(start(page, super::Taker::Test, vec![0.2; 1_600], cx));
    let _preload = next();
    stop(cx);
    let transcribe = next()["id"].clone();
    assert!(hear(text_for(&transcribe, " "), cx));
    cx.update(|cx| {
        let tested = get(cx).unwrap().tested().cloned().expect("the Test's row");
        assert_eq!(tested.text, " ");
    });
    assert_eq!(problem(page, cx), None);
    // A composer's empty text is its problem instead, nothing delivered.
    let view = a_view(cx);
    let (deliver, got) = inbox();
    assert!(start(
        view,
        super::Taker::Composer(deliver),
        vec![0.2; 1_600],
        cx
    ));
    let _preload = next();
    stop(cx);
    let transcribe = next()["id"].clone();
    assert!(hear(text_for(&transcribe, ""), cx));
    cx.run_until_parked();
    assert!(got.borrow().is_empty());
    assert_eq!(
        problem(view, cx),
        Some(super::TakeProblem::NothingRecognized)
    );
    assert_eq!(shown(view, cx), None);
}

/// A microphone that failed before Stop, its failure not looked at yet:
/// the take ends with that failure, and what it heard is not sent.
#[cfg(unix)]
#[gpui::test]
fn a_microphone_that_failed_before_stop_ends_the_take_with_its_problem(cx: &mut TestAppContext) {
    use std::time::Duration;

    let received = cx.update(super::fake_server);
    let view = a_view(cx);
    let mic = super::Mic::heard(vec![0.2; 1_600]);
    let fail = mic.failer();
    assert!(cx.update(|cx| super::start_with(view, composer(), move || mic, cx)));
    assert_eq!(
        received.recv_timeout(Duration::from_secs(10)).unwrap()["action"],
        "preload"
    );
    fail(super::MicError::NoDevice);
    stop(cx);
    assert_eq!(shown(view, cx), None);
    assert_eq!(problem(view, cx), Some(super::TakeProblem::NoMicrophone));
    assert!(
        received.recv_timeout(Duration::from_millis(300)).is_err(),
        "a failed microphone's take is not transcribed"
    );
}

/// The app's own reason for a microphone it can't read is in the
/// interface language, the device's format named as it is.
#[gpui::test]
fn an_unsupported_microphone_format_is_told_in_the_interface_language(cx: &mut TestAppContext) {
    cx.update(|cx| {
        crate::shared::language::use_for_test("es", cx);
        let told = super::problem_text(&super::TakeProblem::UnsupportedFormat("dsd-u8".into()), cx);
        assert_eq!(
            told,
            "El micrófono graba en un formato que la app no admite (dsd-u8)."
        );
    });
}

/// A download that ended as Cancel was sent never answers with an error:
/// once its model shows as downloaded, the error of a later download of
/// the same model shows, and that download is no longer waited for.
#[gpui::test]
fn a_download_that_ended_before_its_cancel_leaves_no_expected_error(cx: &mut TestAppContext) {
    cx.update(|cx| remote::load(None, None, false, cx));
    let model = "whisper-base-q5_k_m";
    cx.update(|cx| {
        let dictation = cx.default_global::<super::Dictation>();
        dictation.requested.insert(model.into());
        dictation.cancelled_now();
    });
    assert!(hear(wire::dictation_status(&status(&[model], None)), cx));
    // Deleted since, and downloaded again: this time it fails.
    cx.update(|cx| {
        cx.global_mut::<super::Dictation>()
            .requested
            .insert(model.into());
    });
    assert!(hear(
        json!({"type": "error", "id": format!("dictation:download:{model}"),
            "message": "the checksum did not match"}),
        cx
    ));
    assert_eq!(
        dictation_error(cx).as_deref(),
        Some("the checksum did not match")
    );
    cx.update(|cx| assert!(!get(cx).unwrap().requested(model)));
}

/// The codes this machine's server answers the phone with are the voice
/// contract's, as the composer reads them: none outside its closed set.
#[test]
fn the_phones_dictation_codes_are_the_voice_contracts() {
    use gentle_core::voice::VoiceError;
    use pi_rpc::remote::dictation::VoiceCode;
    for code in VoiceCode::ALL {
        let error = VoiceError::parse(code.as_str());
        assert_eq!(error.map(VoiceError::as_str), Some(code.as_str()));
    }
}
