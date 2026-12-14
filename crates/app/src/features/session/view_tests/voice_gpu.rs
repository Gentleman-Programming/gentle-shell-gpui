//! The composer's voice toggle on this machine's GPU engine
//! (`ComposerEngine::HostGpu`): the same mic, keys, provisional draft and
//! `VoiceMachine` as the Shell engine, but the app records and this
//! machine's `gentle-shell-server` transcribes. The server is a socket the
//! test reads ([`super::this_machine`]); its answers are fed as it would
//! send them. No Shell voice domain is offered on these tabs.

use gentle_core::voice::{ComposerEngine, VoiceError, VoicePhase};
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use pi_rpc::desktop_rpc::{PROMPT_COMMAND, SCHEMA, WIDGET_KEY};
use serde_json::json;

use super::{SessionView, drawn, response, rooted_tab};
#[cfg(unix)]
use super::{composer_text, press_enter, type_text, warnings};
use crate::features::dictation;

/// A tab with the GPU engine chosen, whose Shell answered the probe without
/// the voice domain.
fn gpu_tab(cx: &mut TestAppContext) -> (Entity<SessionView>, &mut VisualTestContext) {
    cx.update(|cx| dictation::engine::set_for_test(ComposerEngine::HostGpu, cx));
    let (view, cx) = rooted_tab(cx);
    without_voice_domain(&view, cx);
    (view, cx)
}

/// Answer the tab's probe with a Shell that offers no voice methods.
fn without_voice_domain(view: &Entity<SessionView>, cx: &mut VisualTestContext) {
    view.update(cx, |view, _| {
        let desktop = &mut view.desktop;
        let probe = desktop.ready(true).sends.remove(0);
        let snapshot = desktop
            .ui(&response(
                probe.request.request_id(),
                json!({
                    "schema": SCHEMA, "command": PROMPT_COMMAND, "widget": WIDGET_KEY,
                    "methods": ["capabilities", "get_snapshot"], "events": [],
                }),
            ))
            .sends
            .remove(0);
        desktop.ui(&response(
            snapshot.request.request_id(),
            json!({"schema": SCHEMA, "sequence": 1, "state": {}}),
        ));
    });
}

fn phase(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> VoicePhase {
    view.read_with(cx, |view, _| view.desktop.voice().machine().phase())
}

fn error(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> Option<VoiceError> {
    view.read_with(cx, |view, _| view.desktop.voice().machine().error())
}

/// No request of the Shell's voice domain is on the tab's channel.
fn shell_slot_free(view: &Entity<SessionView>, cx: &mut VisualTestContext) {
    view.update(cx, |view, _| {
        assert!(view.desktop.session().pending().is_none());
        assert!(view.desktop.voice_pump().sends.is_empty());
    });
}

/// This machine's server says how dictation stands: the chosen model, and
/// whether it is downloaded.
#[cfg(unix)]
fn server_status(installed: bool, cx: &mut VisualTestContext) {
    use pi_rpc::remote::dictation::{DictationSettings, DictationStatus};
    let status = DictationStatus {
        settings: DictationSettings {
            model: Some("whisper-base-q5_k_m".into()),
            ..DictationSettings::default()
        },
        installed: if installed {
            vec!["whisper-base-q5_k_m".into()]
        } else {
            Vec::new()
        },
        ..DictationStatus::default()
    };
    cx.update(|_, cx| {
        assert!(crate::features::remote::heard_from_this_machine(
            &pi_rpc::remote::relay::dictation_status(&status),
            cx,
        ));
    });
}

/// This machine's server, with the chosen model downloaded, reading what
/// the app sends it; every take hears a short voice.
#[cfg(unix)]
fn serve(cx: &mut VisualTestContext) -> impl Fn() -> serde_json::Value + use<> {
    let received = super::this_machine(cx);
    server_status(true, cx);
    cx.update(|_, cx| dictation::hear_in_tests(vec![0.1; 1_600], cx));
    move || {
        received
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("a message to the server")
    }
}

/// The server's text for the transcription `id`.
#[cfg(unix)]
fn text_for(id: &serde_json::Value, text: &str, cx: &mut VisualTestContext) {
    cx.update(|_, cx| {
        assert!(crate::features::remote::heard_from_this_machine(
            &pi_rpc::remote::relay::dictation_text(&pi_rpc::remote::dictation::DictationText {
                id: id.as_str().map(str::to_string),
                text: text.into(),
                ms: 20,
                audio_ms: 100,
            }),
            cx,
        ));
    });
    cx.run_until_parked();
}

/// Put the caret at the end of the draft.
#[cfg(unix)]
fn caret_to_end(view: &Entity<SessionView>, cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| {
        view.composer.update(cx, |state, cx| {
            let end = state.value().len();
            state.set_selected_range(end..end, cx);
        });
    });
}

/// Toggle the mic and let what it does run.
fn toggle(view: &Entity<SessionView>, cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| view.toggle_voice(cx));
    cx.run_until_parked();
}

/// S2 (a): with the GPU engine chosen, the mic beside send shows even
/// though the Shell offers no voice domain, and the Shell's slot is never
/// used for it.
#[gpui::test]
fn the_gpu_engine_shows_the_mic_without_the_shell_s_voice_domain(cx: &mut TestAppContext) {
    let (view, cx) = gpu_tab(cx);
    view.read_with(cx, |view, _| {
        assert_eq!(view.desktop.voice().engine(), ComposerEngine::HostGpu);
        assert!(view.desktop.voice().available());
    });
    assert!(drawn(cx, "voice-button"));
    shell_slot_free(&view, cx);
}

/// S2 (d): choosing the Shell engine again puts the mic back on the
/// Shell's word: a Shell without the voice domain shows no mic.
#[gpui::test]
fn back_on_the_shell_engine_the_mic_follows_the_shell_again(cx: &mut TestAppContext) {
    let (view, cx) = gpu_tab(cx);
    assert!(drawn(cx, "voice-button"));
    cx.update(|_, cx| dictation::engine::set_for_test(ComposerEngine::Shell, cx));
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert_eq!(view.desktop.voice().engine(), ComposerEngine::Shell);
        assert!(!view.desktop.voice().available());
    });
    assert!(!drawn(cx, "voice-button"));
    shell_slot_free(&view, cx);
}

/// S2 (b): a GPU take goes recording → transcribing → idle in the same
/// machine, its bubble shows while it records, and the server's text lands
/// in the draft through the voice path, spaced from the word before it and
/// never sent.
#[cfg(unix)]
#[gpui::test]
fn a_gpu_take_s_text_lands_in_the_draft_through_the_voice_path(cx: &mut TestAppContext) {
    let (view, cx) = gpu_tab(cx);
    let next = serve(cx);
    type_text(&view, cx, "please");
    caret_to_end(&view, cx);

    toggle(&view, cx);
    assert_eq!(next()["action"], "preload");
    assert_eq!(phase(&view, cx), VoicePhase::Recording);
    assert!(drawn(cx, "voice-recording-pulse"));
    assert!(drawn(cx, "composer-dictation-bubble"));
    shell_slot_free(&view, cx);

    toggle(&view, cx);
    let transcribe = next();
    assert_eq!(transcribe["action"], "transcribe");
    assert_eq!(transcribe["id"], "dictation:mic:1");
    assert_eq!(phase(&view, cx), VoicePhase::Transcribing);
    assert_eq!(composer_text(&view, cx), "please", "nothing yet");

    text_for(&transcribe["id"], " fix it ", cx);
    assert_eq!(composer_text(&view, cx), "please fix it");
    assert_eq!(phase(&view, cx), VoicePhase::Idle);
    view.read_with(cx, |view, _| {
        assert!(view.pasted.is_empty());
        assert!(view.voice_provisional.is_none());
        assert!(!view.voice_send_pending);
    });
    assert!(!drawn(cx, "composer-dictation-bubble"));
    shell_slot_free(&view, cx);
}

/// S2: a send while a GPU take records cuts it, and the text that comes
/// commits and submits once; Esc on the next take drops it, nothing sent
/// and the draft kept.
#[cfg(unix)]
#[gpui::test]
fn send_cuts_a_gpu_take_and_esc_drops_one(cx: &mut TestAppContext) {
    let (view, cx) = gpu_tab(cx);
    let next = serve(cx);

    toggle(&view, cx);
    assert_eq!(next()["action"], "preload");
    press_enter(&view, cx);
    cx.run_until_parked();
    let transcribe = next();
    assert_eq!(transcribe["action"], "transcribe");
    view.read_with(cx, |view, _| assert!(view.voice_send_pending));
    // A second send while the cut awaits its text starts nothing.
    press_enter(&view, cx);
    cx.run_until_parked();
    text_for(&transcribe["id"], "hola mundo", cx);
    assert_eq!(composer_text(&view, cx), "hola mundo");
    view.read_with(cx, |view, _| {
        assert!(!view.voice_send_pending, "the pending send was consumed");
    });

    type_text(&view, cx, "draft text");
    toggle(&view, cx);
    assert_eq!(next()["action"], "preload");
    view.update_in(cx, |view, window, cx| {
        view.abort(&super::super::Abort, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(phase(&view, cx), VoicePhase::Idle);
    let tab = view.entity_id();
    cx.update(|_, cx| assert!(dictation::get(cx).unwrap().take_of(tab).is_none()));
    assert_eq!(composer_text(&view, cx), "draft text");
}

/// S2 (c): a take that fails shows its closed code (never the server's
/// words) through the voice path: a refusal while the model is downloaded
/// is a failed decode, one after it went is the missing model, a blank text
/// is no speech; the draft stays and the bubble's own card doesn't repeat
/// it.
#[cfg(unix)]
#[gpui::test]
fn a_failing_gpu_take_surfaces_its_mapped_code(cx: &mut TestAppContext) {
    let (view, cx) = gpu_tab(cx);
    let next = serve(cx);
    type_text(&view, cx, "keep me");
    let before = warnings(cx);

    toggle(&view, cx);
    let _preload = next();
    toggle(&view, cx);
    let transcribe = next();
    cx.update(|_, cx| {
        assert!(crate::features::remote::heard_from_this_machine(
            &json!({"type": "error", "id": transcribe["id"], "message": "C:\\worker crashed"}),
            cx,
        ));
    });
    cx.run_until_parked();
    assert_eq!(error(&view, cx), Some(VoiceError::DecodeFailed));
    assert_eq!(phase(&view, cx), VoicePhase::Idle);
    assert_eq!(composer_text(&view, cx), "keep me");
    assert!(warnings(cx) > before, "the code is notified");
    assert!(!drawn(cx, "composer-dictation-problem"));

    // Blank text: no speech.
    toggle(&view, cx);
    let _preload = next();
    toggle(&view, cx);
    let transcribe = next();
    text_for(&transcribe["id"], "  ", cx);
    assert_eq!(error(&view, cx), Some(VoiceError::NoSpeech));
    assert_eq!(composer_text(&view, cx), "keep me");

    // The model was deleted while the take recorded: its refusal is the
    // missing model.
    toggle(&view, cx);
    let preload = next();
    server_status(false, cx);
    cx.update(|_, cx| {
        assert!(crate::features::remote::heard_from_this_machine(
            &json!({"type": "error", "id": preload["id"], "message": "not downloaded"}),
            cx,
        ));
    });
    cx.run_until_parked();
    assert_eq!(error(&view, cx), Some(VoiceError::NotInstalled));
    assert_eq!(phase(&view, cx), VoicePhase::Idle);
    assert_eq!(composer_text(&view, cx), "keep me");
}

/// S2 (c): without this machine's server the take can't start: the voice
/// path says the voice is unavailable.
#[cfg(unix)]
#[gpui::test]
fn a_gpu_take_without_the_server_is_unavailable(cx: &mut TestAppContext) {
    let (view, cx) = gpu_tab(cx);
    cx.update(|_, cx| {
        crate::features::remote::load(None, None, false, cx);
        dictation::hear_in_tests(vec![0.1; 1_600], cx);
    });
    toggle(&view, cx);
    assert_eq!(error(&view, cx), Some(VoiceError::VoiceUnavailable));
    assert_eq!(phase(&view, cx), VoicePhase::Idle);
    assert!(!drawn(cx, "composer-dictation-problem"));
}

/// S2: with no model downloaded on this machine, the mic's card says so
/// and leads to Configuration › Dictation instead of a Shell install;
/// nothing is sent anywhere.
#[cfg(unix)]
#[gpui::test]
fn without_a_model_the_gpu_card_leads_to_configuration(cx: &mut TestAppContext) {
    use std::cell::RefCell;
    use std::rc::Rc;

    let (view, cx) = gpu_tab(cx);
    let received = super::this_machine(cx);
    server_status(false, cx);
    let asked: Rc<RefCell<usize>> = Rc::default();
    let seen = asked.clone();
    let _subscription = cx.cx.update(|cx| {
        cx.subscribe(&view, move |_, event: &super::super::SessionEvent, _| {
            if matches!(event, super::super::SessionEvent::OpenDictation) {
                *seen.borrow_mut() += 1;
            }
        })
    });

    toggle(&view, cx);
    view.read_with(cx, |view, _| assert!(view.desktop.voice().confirming()));
    assert!(drawn(cx, "voice-install-confirm"));
    assert!(drawn(cx, "voice-install-host"), "the GPU engine's own text");
    view.update(cx, |view, cx| view.confirm_voice_install(cx));
    cx.run_until_parked();
    assert_eq!(*asked.borrow(), 1, "Configuration › Dictation opens");
    view.read_with(cx, |view, _| assert!(!view.desktop.voice().confirming()));
    assert_eq!(phase(&view, cx), VoicePhase::Idle);
    shell_slot_free(&view, cx);
    assert!(
        received
            .recv_timeout(std::time::Duration::from_millis(200))
            .is_err(),
        "no take started"
    );
}

/// S4: in Hold, the keys start a GPU take and letting go of them stops it,
/// so its audio is transcribed and lands in the draft; a quick tap keeps
/// it recording until the next press.
#[cfg(unix)]
#[gpui::test]
fn hold_stops_a_gpu_take_when_the_keys_come_up(cx: &mut TestAppContext) {
    use super::voice_keys::{KEYS, bind, focus, key_mode, press, release, wait};
    use gentle_core::dictation::ShortcutMode;

    let (view, cx) = gpu_tab(cx);
    let next = serve(cx);
    bind(KEYS, cx);
    key_mode(ShortcutMode::Hold, cx);
    focus(&view, cx);

    press(KEYS, cx);
    assert_eq!(next()["action"], "preload");
    assert_eq!(phase(&view, cx), VoicePhase::Recording);
    press(KEYS, cx);
    assert_eq!(phase(&view, cx), VoicePhase::Recording, "a repeat");
    wait(500, cx);
    release(KEYS, cx);
    let transcribe = next();
    assert_eq!(transcribe["action"], "transcribe");
    assert_eq!(phase(&view, cx), VoicePhase::Transcribing);
    text_for(&transcribe["id"], "hola", cx);
    assert_eq!(phase(&view, cx), VoicePhase::Idle);
    assert_eq!(composer_text(&view, cx), "hola");

    // A tap: still recording once the keys are up; the next press stops.
    press(KEYS, cx);
    assert_eq!(next()["action"], "preload");
    release(KEYS, cx);
    assert_eq!(phase(&view, cx), VoicePhase::Recording);
    press(KEYS, cx);
    assert_eq!(next()["action"], "transcribe");
    assert_eq!(phase(&view, cx), VoicePhase::Transcribing);
    release(KEYS, cx);
    assert_eq!(phase(&view, cx), VoicePhase::Transcribing);
    shell_slot_free(&view, cx);
}
