//! The composer's voice dictation wiring: the mic toggle's round trip, the
//! install confirmation, Esc's cancel and the transcript's insertion, on a
//! real tab whose Desktop channel is fed the records Gentle Shell would
//! send. No backend runs: while an action is asked the shared slot is held
//! by another request, so the intent queues exactly as it does behind a
//! permission dialog, and the pump's request is taken by hand.

use super::{
    SessionView, composer_text, drawn, press_enter, response, rooted_tab, type_text, warnings,
    widget,
};
use crate::features::session::state::desktop::{Desktop, Send};
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext, rems, size};
use pi_rpc::desktop_rpc::{DesktopMethod, PROMPT_COMMAND, SCHEMA, WIDGET_KEY};
use serde_json::{Value, json};

pub(crate) fn status(installed: bool, recording: bool, transcribing: bool) -> Value {
    json!({
        "installed": installed, "installing": false, "download": null,
        "recording": recording, "transcribing": transcribing, "error": null,
    })
}

/// Gentle Shell takes the request `id`.
#[cfg(unix)]
pub(crate) fn accepted(id: &str) -> pi_rpc::UiRequest {
    answered(id, json!({"ok": true}))
}

/// Gentle Shell answers the request `id` with `data`.
#[cfg(unix)]
pub(crate) fn answered(id: &str, data: Value) -> pi_rpc::UiRequest {
    response(id, data)
}

/// Gentle Shell refuses the request `id`.
pub(crate) fn refused(id: &str, code: &str) -> pi_rpc::UiRequest {
    widget(json!({
        "schema": SCHEMA, "kind": "response", "requestId": id, "ok": false,
        "error": {"code": code, "message": "no"},
    }))
}

pub(crate) fn event(seq: u64, data: Value) -> pi_rpc::UiRequest {
    widget(json!({
        "schema": SCHEMA, "kind": "event", "seq": seq, "event": "voice_update", "data": data,
    }))
}

impl Desktop {
    /// It offers dictation, and nothing was asked of it yet.
    fn advertise_voice(&mut self) {
        let probe = self.ready(true).sends.remove(0);
        let snapshot = self
            .ui(&response(
                probe.request.request_id(),
                json!({
                    "schema": SCHEMA, "command": PROMPT_COMMAND, "widget": WIDGET_KEY,
                    "methods": ["capabilities", "get_snapshot", "voice_status",
                                "voice_install", "voice_start", "voice_stop", "voice_cancel"],
                    "events": ["voice_update"],
                }),
            ))
            .sends
            .remove(0);
        self.ui(&response(
            snapshot.request.request_id(),
            json!({"schema": SCHEMA, "sequence": 1, "state": {}}),
        ));
    }

    /// It offers dictation: the first status it is asked, not answered yet.
    fn ask_voice(&mut self) -> Send {
        self.advertise_voice();
        let seed = self.voice_pump().sends.remove(0);
        assert_eq!(seed.request.method().as_str(), "voice_status");
        seed
    }
}

impl SessionView {
    /// Its channel offers dictation, and its first status was read. One on
    /// another machine is asked nothing: that tab dictates on this computer.
    pub(crate) fn offer_voice(&mut self, installed: bool) {
        if self.local_voice.is_some() {
            self.desktop.advertise_voice();
            assert!(self.desktop.voice_pump().sends.is_empty());
            return;
        }
        let seed = self.desktop.ask_voice();
        self.desktop.voice_apply(&response(
            seed.request.request_id(),
            status(installed, false, false),
        ));
    }

    /// A tab without a backend whose channel offers the dictation settings.
    pub(crate) fn offering_dictation(
        window: &mut gpui_kit::Window,
        cx: &mut gpui_kit::Context<Self>,
    ) -> Self {
        let mut view = Self::new(std::env::temp_dir(), None, window, cx, false);
        view.backend.started = true;
        view.offer_dictation_settings();
        view
    }

    /// Its channel answers the probe, and its shared slot is taken: what is
    /// asked waits for [`Self::answer_dictation_settings`].
    pub(crate) fn offer_dictation_settings(&mut self) {
        let probe = self.desktop.ready(true).sends.remove(0);
        let snapshot = self
            .desktop
            .ui(&response(
                probe.request.request_id(),
                json!({
                    "schema": SCHEMA, "command": PROMPT_COMMAND, "widget": WIDGET_KEY,
                    "methods": ["capabilities", "get_snapshot", "voice_settings",
                                "voice_set_settings", "voice_test_start", "voice_test_stop"],
                    "events": [],
                }),
            ))
            .sends
            .remove(0);
        self.desktop.ui(&response(
            snapshot.request.request_id(),
            json!({"schema": SCHEMA, "sequence": 1, "state": {}}),
        ));
        self.take_slot();
    }

    /// Gentle Shell answers the oldest dictation request: `words` are saved.
    pub(crate) fn answer_dictation_settings(&mut self, words: &[&str]) {
        self.desktop.session().abandon();
        let send = self.desktop.reads_pump().sends.remove(0);
        let _ = self.desktop.reads_apply(&response(
            send.request.request_id(),
            json!({
                "installed": true, "microphone": null, "microphones": null,
                "vocabulary": words, "vocabulary_limit": 100,
            }),
        ));
        self.take_slot();
    }

    /// Gentle Shell takes the oldest dictation request.
    pub(crate) fn accept_dictation_request(&mut self) {
        self.desktop.session().abandon();
        let send = self.desktop.reads_pump().sends.remove(0);
        let _ = self
            .desktop
            .reads_apply(&response(send.request.request_id(), json!({"ok": true})));
        self.take_slot();
    }

    /// Gentle Shell tells of its microphone test.
    pub(crate) fn hear_microphone(&mut self, seq: u64, testing: bool, level: u8) {
        self.desktop.ui(&widget(json!({
            "schema": SCHEMA, "kind": "event", "seq": seq, "event": "voice_microphone",
            "data": {"microphones": null, "testing": testing, "level": level, "error": null},
        })));
    }

    /// Gentle Shell refuses the oldest dictation request.
    pub(crate) fn refuse_dictation_request(&mut self) {
        self.desktop.session().abandon();
        let send = self.desktop.reads_pump().sends.remove(0);
        let _ = self
            .desktop
            .reads_apply(&refused(send.request.request_id(), "voice_failed"));
        self.take_slot();
    }

    /// The backend was replaced: the channel is to be probed again.
    pub(crate) fn restart_desktop(&mut self) {
        self.desktop.reset();
    }

    fn take_slot(&mut self) {
        self.desktop
            .session()
            .issue(DesktopMethod::GetSnapshot)
            .unwrap();
    }

    /// The request of its channel that waits for an answer: id and method.
    #[cfg(unix)]
    pub(crate) fn asked_desktop(&mut self) -> Option<(String, &'static str)> {
        let (id, method) = self.desktop.session().pending()?;
        Some((id.to_string(), method.as_str()))
    }
}

/// A tab whose channel advertises the voice domain and whose first status
/// read has landed.
fn voice_tab(
    installed: bool,
    cx: &mut TestAppContext,
) -> (Entity<SessionView>, &mut VisualTestContext) {
    let (view, cx) = rooted_tab(cx);
    view.update(cx, |view, _| view.offer_voice(installed));
    (view, cx)
}

/// Hold the shared slot, as a permission dialog would: the next voice
/// action queues instead of reaching a transport this test does not run.
fn occupy(view: &Entity<SessionView>, cx: &mut VisualTestContext) {
    view.update(cx, |view, _| {
        view.desktop
            .session()
            .issue(DesktopMethod::GetSnapshot)
            .unwrap();
    });
}

/// Free the slot and take the request the voice pump sends, as (id, wire
/// method), without handing it to a transport.
fn pump(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> (String, String) {
    view.update(cx, |view, _| {
        view.desktop.session().abandon();
        let applied = view.desktop.voice_pump();
        let send = applied.sends.into_iter().next().expect("one request");
        (
            send.request.request_id().to_string(),
            send.request.method().as_str().to_string(),
        )
    })
}

/// Answer the pending voice request and run the wiring's effects.
fn answer(view: &Entity<SessionView>, cx: &mut VisualTestContext, id: &str, data: Value) {
    feed(view, cx, &response(id, data));
}

/// Route the widget through the same stream and repaint path as the backend.
fn feed(view: &Entity<SessionView>, cx: &mut VisualTestContext, request: &pi_rpc::UiRequest) {
    view.update_in(cx, |view, window, cx| {
        view.stream_batch([pi_rpc::Incoming::Ui(request.clone())], window, cx);
    });
    cx.run_until_parked();
}

/// Put the caret at the end of the draft, as typing leaves it (`set_value`
/// resets it to the start on a multi-line input).
fn caret_to_end(view: &Entity<SessionView>, cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| {
        view.composer.update(cx, |state, cx| {
            let end = state.value().len();
            state.set_selected_range(end..end, cx);
        });
    });
}

/// Accept a start and retain its deadline token without a live transport.
fn accepted_start(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> u64 {
    occupy(view, cx);
    view.update(cx, |view, cx| view.toggle_voice(cx));
    let start = view.update(cx, |view, _| {
        view.desktop.session().abandon();
        view.desktop.voice_pump().sends.remove(0)
    });
    assert_eq!(start.request.method(), DesktopMethod::VoiceStart);
    answer(view, cx, start.request.request_id(), json!({"ok": true}));
    start.generation
}

fn recording(view: &Entity<SessionView>, cx: &mut VisualTestContext) {
    accepted_start(view, cx);
    feed(view, cx, &event(2, status(true, true, false)));
}

/// Stop the recording: toggle, take the stop request, answer it.
fn stop(view: &Entity<SessionView>, cx: &mut VisualTestContext) {
    occupy(view, cx);
    view.update(cx, |view, cx| view.toggle_voice(cx));
    let (id, method) = pump(view, cx);
    assert_eq!(method, "voice_stop");
    answer(view, cx, &id, json!({"ok": true}));
}

pub(crate) fn partial_event(seq: u64, text: &str) -> pi_rpc::UiRequest {
    let mut speaking = status(true, true, false);
    speaking["partial"] = json!(text);
    event(seq, speaking)
}

pub(crate) fn final_event(seq: u64, text: &str) -> pi_rpc::UiRequest {
    let mut idle = status(true, false, false);
    idle["transcript"] = json!({"text": text, "truncated": false});
    event(seq, idle)
}

/// The mic keeps one full-size place: opening, listening and transcribing
/// never shrink it or move it.
#[gpui::test]
fn the_mic_keeps_its_size_and_place_in_every_state(cx: &mut TestAppContext) {
    let (view, cx) = voice_tab(true, cx);
    view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    let idle = cx.debug_bounds("voice-button").unwrap();
    let full = cx.update(|window, _| rems(28. / 16.).to_pixels(window.rem_size()));
    assert_eq!(idle.size, size(full, full));

    occupy(&view, cx);
    view.update(cx, |view, cx| view.toggle_voice(cx));
    cx.run_until_parked();
    assert_eq!(cx.debug_bounds("voice-starting").unwrap(), idle);
    let (id, _) = pump(&view, cx);
    answer(&view, cx, &id, json!({"ok": true}));
    feed(&view, cx, &event(2, status(true, true, false)));
    cx.run_until_parked();
    assert_eq!(cx.debug_bounds("voice-button").unwrap(), idle);
    feed(&view, cx, &event(3, status(true, false, true)));
    cx.run_until_parked();
    assert_eq!(cx.debug_bounds("voice-button").unwrap(), idle);
}

/// The halo behind the open mic grows with the voice, so the user sees they
/// are heard. A Shell that reports no level keeps the breathing halo.
#[gpui::test]
fn the_halo_grows_with_the_voice(cx: &mut TestAppContext) {
    let (view, cx) = voice_tab(true, cx);
    recording(&view, cx);
    assert!(drawn(cx, "voice-recording-pulse"));
    let mic = cx.debug_bounds("voice-button").unwrap();
    let mut halo = |seq, level: u64| {
        let mut heard = status(true, true, false);
        heard["level"] = json!(level);
        feed(&view, cx, &event(seq, heard));
        assert!(!drawn(cx, "voice-recording-pulse"));
        assert_eq!(cx.debug_bounds("voice-button").unwrap(), mic);
        cx.debug_bounds("voice-level").unwrap().size.width
    };
    let quiet = halo(3, 2);
    let loud = halo(4, 9);
    let silent = halo(5, 0);
    assert!(silent == mic.size.width && silent < quiet && quiet < loud);

    // The next recording starts without the last one's level.
    feed(&view, cx, &event(6, status(true, false, false)));
    feed(&view, cx, &event(7, status(true, true, false)));
    assert!(drawn(cx, "voice-recording-pulse"));
}

/// The dictation keys go down, as a press or as the keyboard repeating them.
fn voice_keys(cx: &mut VisualTestContext) {
    cx.simulate_keystrokes("ctrl-shift-space");
}

/// How long the dictation keys stayed down, then up.
fn release_voice_keys(cx: &mut VisualTestContext, held: u64) {
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(held));
    cx.simulate_event(gpui_kit::KeyUpEvent {
        keystroke: gpui_kit::Keystroke::parse("ctrl-shift-space").unwrap(),
    });
    cx.run_until_parked();
}

/// A tab with the keyboard in the composer and the dictation keys bound.
fn keyed_tab(cx: &mut TestAppContext) -> (Entity<SessionView>, &mut VisualTestContext) {
    let (view, cx) = voice_tab(true, cx);
    bind_voice_keys(&view, cx);
    occupy(&view, cx);
    (view, cx)
}

/// The keyboard in the composer and the dictation keys bound.
fn bind_voice_keys(view: &Entity<SessionView>, cx: &mut VisualTestContext) {
    cx.update(|_, cx| {
        cx.bind_keys([gpui_kit::KeyBinding::new(
            "ctrl-shift-space",
            super::super::ToggleVoice,
            Some(super::super::CONTEXT),
        )]);
    });
    view.update(cx, |view, cx| view.enable_test_composer(cx));
    cx.run_until_parked();
    view.update_in(cx, |view, window, cx| {
        window.activate_window();
        view.focus_composer(window, cx);
    });
    cx.run_until_parked();
}

#[gpui::test]
fn holding_the_keys_records_until_they_are_released(cx: &mut TestAppContext) {
    let (view, cx) = keyed_tab(cx);
    voice_keys(cx);
    let (id, method) = pump(&view, cx);
    assert_eq!(method, "voice_start");
    answer(&view, cx, &id, json!({"ok": true}));
    feed(&view, cx, &event(2, status(true, true, false)));
    occupy(&view, cx);
    // The keyboard repeats held keys: they are still the same press.
    voice_keys(cx);
    voice_keys(cx);
    view.update(cx, |view, _| {
        view.desktop.session().abandon();
        assert!(view.desktop.voice_pump().sends.is_empty());
    });
    occupy(&view, cx);
    // Ctrl and Shift may come up first: the space still down types nothing.
    let space = |is_held| gpui_kit::KeyDownEvent {
        keystroke: gpui_kit::Keystroke::parse("space").unwrap(),
        is_held,
        prefer_character_input: false,
    };
    let mut types = |event: gpui_kit::KeyDownEvent| {
        cx.update(|window, cx| {
            window
                .dispatch_event(gpui_kit::InputEvent::to_platform_input(event), cx)
                .propagate
        })
    };
    assert!(!types(space(true)));
    assert!(types(space(false)), "a new press is typing");
    release_voice_keys(cx, 900);
    let (_, method) = pump(&view, cx);
    assert_eq!(method, "voice_stop");
    assert_eq!(composer_text(&view, cx), "");
}

/// A person's own shortcut adds to the default one: while one is held, the
/// other's key is only a letter.
#[gpui::test]
fn holding_one_shortcut_ignores_the_key_of_another(cx: &mut TestAppContext) {
    let (view, cx) = keyed_tab(cx);
    cx.update(|_, cx| {
        cx.bind_keys([gpui_kit::KeyBinding::new(
            "ctrl-alt-v",
            super::super::ToggleVoice,
            Some(super::super::CONTEXT),
        )]);
    });
    voice_keys(cx);
    let (id, _) = pump(&view, cx);
    answer(&view, cx, &id, json!({"ok": true}));
    feed(&view, cx, &event(2, status(true, true, false)));
    occupy(&view, cx);
    let v = gpui_kit::Keystroke::parse("v").unwrap();
    cx.simulate_keystrokes("v");
    let typed = cx.update(|window, cx| {
        let repeat = gpui_kit::KeyDownEvent {
            keystroke: v.clone(),
            is_held: true,
            prefer_character_input: false,
        };
        window
            .dispatch_event(gpui_kit::InputEvent::to_platform_input(repeat), cx)
            .propagate
    });
    assert!(typed, "a held letter repeats");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(900));
    cx.simulate_event(gpui_kit::KeyUpEvent { keystroke: v });
    cx.run_until_parked();
    view.update(cx, |view, _| {
        view.desktop.session().abandon();
        assert!(view.desktop.voice_pump().sends.is_empty());
    });
    occupy(&view, cx);
    release_voice_keys(cx, 0);
    let (_, method) = pump(&view, cx);
    assert_eq!(method, "voice_stop");
}

/// With a longer shortcut that starts the same, the press waits for the next
/// key: that one isn't what holds the dictation.
#[gpui::test]
fn a_shortcut_that_waited_ends_with_its_own_key(cx: &mut TestAppContext) {
    let (view, cx) = keyed_tab(cx);
    cx.update(|_, cx| {
        cx.bind_keys([gpui_kit::KeyBinding::new(
            "ctrl-shift-space x",
            super::super::ToggleVoice,
            Some(super::super::CONTEXT),
        )]);
    });
    voice_keys(cx);
    cx.simulate_keystrokes("v");
    let (id, method) = pump(&view, cx);
    assert_eq!(method, "voice_start");
    answer(&view, cx, &id, json!({"ok": true}));
    feed(&view, cx, &event(2, status(true, true, false)));
    occupy(&view, cx);
    release_voice_keys(cx, 900);
    let (_, method) = pump(&view, cx);
    assert_eq!(method, "voice_stop");
}

#[gpui::test]
fn a_tap_keeps_listening_until_the_next_one(cx: &mut TestAppContext) {
    let (view, cx) = keyed_tab(cx);
    voice_keys(cx);
    let (id, _) = pump(&view, cx);
    answer(&view, cx, &id, json!({"ok": true}));
    feed(&view, cx, &event(2, status(true, true, false)));
    release_voice_keys(cx, 150);
    let phase = |view: &Entity<SessionView>, cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| view.desktop.voice().machine().phase())
    };
    assert_eq!(phase(&view, cx), gentle_core::voice::VoicePhase::Recording);
    occupy(&view, cx);
    voice_keys(cx);
    let (_, method) = pump(&view, cx);
    assert_eq!(method, "voice_stop");
    // Letting go late of the tap that stopped it does nothing more.
    release_voice_keys(cx, 900);
}

/// The release goes to whatever has the keyboard then.
#[gpui::test]
fn leaving_the_window_while_holding_ends_the_dictation(cx: &mut TestAppContext) {
    let (view, cx) = keyed_tab(cx);
    voice_keys(cx);
    let (id, _) = pump(&view, cx);
    answer(&view, cx, &id, json!({"ok": true}));
    feed(&view, cx, &event(2, status(true, true, false)));
    occupy(&view, cx);
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(900));
    cx.deactivate_window();
    cx.run_until_parked();
    let (_, method) = pump(&view, cx);
    assert_eq!(method, "voice_stop");
}

#[gpui::test]
fn releasing_before_the_mic_opened_leaves_it_closed(cx: &mut TestAppContext) {
    let (view, cx) = keyed_tab(cx);
    voice_keys(cx);
    let (id, _) = pump(&view, cx);
    answer(&view, cx, &id, json!({"ok": true}));
    occupy(&view, cx);
    release_voice_keys(cx, 900);
    let (_, method) = pump(&view, cx);
    assert_eq!(method, "voice_cancel");
}

#[gpui::test]
fn the_toggle_round_trip_inserts_the_transcript_without_sending(cx: &mut TestAppContext) {
    let (view, cx) = voice_tab(true, cx);
    view.read_with(cx, |view, _| {
        assert!(view.desktop.voice().available());
    });

    occupy(&view, cx);
    view.update(cx, |view, cx| view.toggle_voice(cx));
    cx.run_until_parked();
    assert!(drawn(cx, "voice-starting"));
    assert!(!drawn(cx, "voice-recording-pulse"));
    let (id, method) = pump(&view, cx);
    assert_eq!(method, "voice_start");
    view.update(cx, |view, cx| view.toggle_voice(cx));
    answer(&view, cx, &id, json!({"ok": true}));
    assert!(drawn(cx, "voice-starting"));
    feed(&view, cx, &event(2, status(true, true, false)));
    assert!(!drawn(cx, "voice-starting"));
    assert!(drawn(cx, "voice-recording-pulse"));

    occupy(&view, cx);
    view.update(cx, |view, cx| view.toggle_voice(cx));
    let (id, method) = pump(&view, cx);
    assert_eq!(method, "voice_stop");
    answer(&view, cx, &id, json!({"ok": true}));
    view.read_with(cx, |view, _| {
        assert_eq!(
            view.desktop.voice().machine().phase(),
            gentle_core::voice::VoicePhase::Transcribing
        );
    });

    let mut idle = status(true, false, false);
    idle["transcript"] = json!({"text": "hola mundo", "truncated": false});
    feed(&view, cx, &event(3, idle));
    assert_eq!(composer_text(&view, cx), "hola mundo");
    // Inserted, never sent: no prompt went anywhere, and a later payload
    // never re-inserts the one-shot transcript.
    feed(&view, cx, &event(4, status(true, false, false)));
    assert_eq!(composer_text(&view, cx), "hola mundo");
    view.read_with(cx, |view, _| assert!(view.pasted.is_empty()));
}

#[gpui::test]
fn a_start_without_worker_updates_offers_a_status_check_not_another_start(cx: &mut TestAppContext) {
    let (view, cx) = voice_tab(true, cx);
    type_text(&view, cx, "draft");
    let generation = accepted_start(&view, cx);
    feed(&view, cx, &event(2, status(true, false, false)));
    assert!(drawn(cx, "voice-starting"));

    // The worker exits without a recording or terminal event. Fire the
    // original request's deadline while another slice holds the slot.
    occupy(&view, cx);
    view.update(cx, |view, cx| {
        let applied = view.desktop.voice_expire(generation);
        view.apply_voice(applied, cx);
        view.sync_voice(cx);
        assert_eq!(
            view.desktop.session().pending().unwrap().1,
            DesktopMethod::GetSnapshot
        );
    });
    assert!(drawn(cx, "voice-starting"));
    let (id, method) = pump(&view, cx);
    assert_eq!(method, "voice_status");
    answer(&view, cx, &id, status(true, false, false));
    assert!(!drawn(cx, "voice-starting"));
    assert!(drawn(cx, "voice-button"));
    assert_eq!(composer_text(&view, cx), "draft");
    occupy(&view, cx);
    view.update(cx, |view, cx| view.toggle_voice(cx));
    assert_eq!(pump(&view, cx).1, "voice_status");
}

#[gpui::test]
fn a_failed_start_check_offers_status_not_a_second_start(cx: &mut TestAppContext) {
    let (view, cx) = voice_tab(true, cx);
    let generation = accepted_start(&view, cx);
    view.update(cx, |view, cx| {
        view.desktop.voice_expire(generation);
        // No transport: the normal send path expires the check immediately.
        view.sync_voice(cx);
    });
    assert!(!drawn(cx, "voice-starting"));
    assert!(drawn(cx, "voice-button"));
    occupy(&view, cx);
    view.update(cx, |view, cx| {
        assert!(view.desktop.voice().recording(), "Esc still owns the mic");
        assert!(!view.desktop.voice_stop());
        view.toggle_voice(cx);
    });
    let (id, method) = pump(&view, cx);
    assert_eq!(method, "voice_status");
    answer(&view, cx, &id, status(true, true, false));
    assert!(drawn(cx, "voice-recording-pulse"));
}

#[gpui::test]
fn first_use_confirms_the_download_before_any_install(cx: &mut TestAppContext) {
    let (view, cx) = voice_tab(false, cx);
    // The toggle opens the app's confirmation; nothing is sent.
    view.update(cx, |view, cx| view.toggle_voice(cx));
    view.update(cx, |view, _| {
        assert!(view.desktop.voice().confirming());
        assert!(view.desktop.session().pending().is_none());
    });
    // Declining sends nothing.
    view.update(cx, |view, cx| view.dismiss_voice_install(cx));
    view.update(cx, |view, cx| view.toggle_voice(cx));
    occupy(&view, cx);
    view.update(cx, |view, cx| view.confirm_voice_install(cx));
    let (id, method) = pump(&view, cx);
    assert_eq!(method, "voice_install");
    answer(&view, cx, &id, json!({"started": true}));
    view.read_with(cx, |view, _| {
        assert!(view.desktop.voice().machine().installing());
    });

    let mut progress = status(false, false, false);
    progress["installing"] = json!(true);
    progress["download"] = json!({"done_bytes": 100, "total_bytes": 670});
    feed(&view, cx, &event(2, progress));
    view.read_with(cx, |view, _| {
        let download = view.desktop.voice().machine().download().expect("progress");
        assert_eq!(download.done_bytes, 100);
        assert_eq!(download.total_bytes, 670);
    });
    feed(&view, cx, &event(3, status(true, false, false)));
    view.read_with(cx, |view, _| {
        assert!(view.desktop.voice().machine().installed());
    });
}

#[gpui::test]
fn esc_while_recording_cancels_and_preserves_the_draft(cx: &mut TestAppContext) {
    let (view, cx) = voice_tab(true, cx);
    type_text(&view, cx, "draft text");
    occupy(&view, cx);
    view.update(cx, |view, cx| view.toggle_voice(cx));
    let (id, _) = pump(&view, cx);
    answer(&view, cx, &id, json!({"ok": true}));
    feed(&view, cx, &event(2, status(true, true, false)));

    // Esc closes the recording first: the cancel queues behind the held
    // slot, exactly as a stop would.
    occupy(&view, cx);
    view.update_in(cx, |view, window, cx| {
        view.abort(&super::super::Abort, window, cx);
    });
    // Enter must neither overwrite a queued cancel nor arm a later
    // transcript for submission while cancel is on the wire.
    press_enter(&view, cx);
    view.read_with(cx, |view, _| assert!(!view.voice_send_pending));
    let (id, method) = pump(&view, cx);
    assert_eq!(method, "voice_cancel");
    press_enter(&view, cx);
    view.read_with(cx, |view, _| assert!(!view.voice_send_pending));
    answer(&view, cx, &id, json!({"ok": true}));
    view.update(cx, |view, _| {
        assert!(view.desktop.voice_pump().sends.is_empty());
        assert_eq!(
            view.desktop.voice().machine().phase(),
            gentle_core::voice::VoicePhase::Idle
        );
    });
    assert_eq!(composer_text(&view, cx), "draft text");
}

#[gpui::test]
fn a_peer_without_voice_or_before_the_seed_shows_no_mic(cx: &mut TestAppContext) {
    // No voice domain at all.
    let (view, cx) = rooted_tab(cx);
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
    view.update(cx, |view, cx| view.toggle_voice(cx));
    view.update(cx, |view, _| {
        assert!(!view.desktop.voice().available());
        assert!(view.desktop.session().pending().is_none());
        assert!(view.desktop.voice_pump().sends.is_empty());
    });

    // The domain offered, but the first status not answered yet.
    let (view, cx) = rooted_tab(cx);
    view.update(cx, |view, _| {
        view.desktop.ask_voice();
        assert!(!view.desktop.voice().available(), "no mic before the seed");
    });
}

/// The first status that comes after its deadline still brings the button,
/// also while the channel waits for something else.
#[gpui::test]
fn a_late_first_status_shows_the_button(cx: &mut TestAppContext) {
    for busy in [false, true] {
        let (view, cx) = rooted_tab(cx);
        let id = view.update(cx, |view, cx| {
            let seed = view.desktop.ask_voice();
            let applied = view.desktop.voice_expire(seed.generation);
            view.apply_voice(applied, cx);
            view.sync_voice(cx);
            assert!(view.desktop.session().pending().is_none(), "asked again");
            seed.request.request_id().to_string()
        });
        assert!(!drawn(cx, "voice-button"));
        if busy {
            occupy(&view, cx);
        }
        answer(&view, cx, &id, status(true, false, false));
        assert!(drawn(cx, "voice-button"), "{busy}");
        view.update(cx, |view, _| {
            let waits = view.desktop.session().pending().map(|(_, method)| method);
            assert_eq!(waits, busy.then_some(DesktopMethod::GetSnapshot));
        });
    }
}

#[gpui::test]
fn an_error_event_notifies_and_preserves_the_draft(cx: &mut TestAppContext) {
    let (view, cx) = voice_tab(true, cx);
    type_text(&view, cx, "draft text");
    occupy(&view, cx);
    view.update(cx, |view, cx| view.toggle_voice(cx));
    let (id, _) = pump(&view, cx);
    answer(&view, cx, &id, json!({"ok": true}));
    feed(&view, cx, &event(2, status(true, true, false)));

    let mut failed = status(true, false, false);
    failed["error"] = json!("capture_failed");
    feed(&view, cx, &event(3, failed));
    view.read_with(cx, |view, _| {
        assert_eq!(
            view.desktop.voice().machine().error(),
            Some(gentle_core::voice::VoiceError::CaptureFailed)
        );
        assert_eq!(
            view.desktop.voice().machine().phase(),
            gentle_core::voice::VoicePhase::Idle
        );
    });
    assert_eq!(composer_text(&view, cx), "draft text");
}

#[gpui::test]
fn partials_live_inside_the_draft_as_a_provisional_region(cx: &mut TestAppContext) {
    let (view, cx) = voice_tab(true, cx);
    type_text(&view, cx, "draft text");
    caret_to_end(&view, cx);
    recording(&view, cx);

    // The mic opens: the button pulses before any text is recognized, and
    // the draft is still exactly the user's.
    assert!(drawn(cx, "voice-recording-pulse"));
    assert_eq!(composer_text(&view, cx), "draft text");

    // The first partial inserts at the cursor; each later one replaces
    // exactly that region, never appending.
    feed(&view, cx, &partial_event(3, "hola"));
    assert_eq!(composer_text(&view, cx), "draft text hola");
    feed(&view, cx, &partial_event(4, "hola mundo"));
    assert_eq!(composer_text(&view, cx), "draft text hola mundo");

    // Text the user types after the region survives the next replacement.
    view.update_in(cx, |view, window, cx| {
        view.composer.update(cx, |state, cx| {
            state.insert(" tail", window, cx);
        });
    });
    feed(&view, cx, &partial_event(5, "hola mundo cruel"));
    assert_eq!(composer_text(&view, cx), "draft text hola mundo cruel tail");

    // Stop: the pulse leaves, the provisional stays until the final commit.
    stop(&view, cx);
    assert!(!drawn(cx, "voice-recording-pulse"));
    assert_eq!(composer_text(&view, cx), "draft text hola mundo cruel tail");
    feed(&view, cx, &final_event(6, "final text"));
    assert_eq!(composer_text(&view, cx), "draft text final text tail");
    view.read_with(cx, |view, _| {
        assert!(view.voice_provisional.is_none(), "committed, tracking gone");
    });
}

/// Dictated text is not typing: neither the live partials nor the final
/// transcript blow a kiss (each would keep the frame loop busy for its
/// flight, for the whole dictation), while a keystroke after them does.
#[gpui::test]
fn dictation_blows_no_kiss(cx: &mut TestAppContext) {
    let (view, cx) = voice_tab(true, cx);
    cx.update(|_, cx| cx.set_reduce_motion(false));
    recording(&view, cx);
    assert!(drawn(cx, "voice-recording-pulse"));

    feed(&view, cx, &partial_event(3, "hola"));
    feed(&view, cx, &partial_event(4, "hola mundo"));
    stop(&view, cx);
    feed(&view, cx, &final_event(5, "hola mundo cruel"));
    assert_eq!(composer_text(&view, cx), "hola mundo cruel");
    view.read_with(cx, |view, _| {
        assert_eq!(view.kisses_blown, 0, "the app wrote that text");
    });

    caret_to_end(&view, cx);
    view.update_in(cx, |view, window, cx| {
        view.composer
            .update(cx, |state, cx| state.insert("!", window, cx));
    });
    cx.run_until_parked();
    view.read_with(cx, |view, _| assert_eq!(view.kisses_blown, 1));
}

/// A voice write that drops a paste's token makes the composer renumber
/// the rest, and `[Pasted text#2]` growing to `[Pasted text #1]` is the
/// app's rewrite, not typing: it blows no kiss either.
#[gpui::test]
fn renumbering_after_dictation_blows_no_kiss(cx: &mut TestAppContext) {
    let (view, cx) = voice_tab(true, cx);
    cx.update(|_, cx| cx.set_reduce_motion(false));
    view.update(cx, |view, _| {
        for text in ["first", "second"] {
            view.pasted
                .push(crate::features::session::attachments::PastedText::new(
                    text.into(),
                ));
        }
    });
    type_text(&view, cx, "[Pasted text#2] ");
    caret_to_end(&view, cx);
    recording(&view, cx);
    assert!(drawn(cx, "voice-recording-pulse"));

    feed(&view, cx, &partial_event(3, "[Pasted text #1]"));
    feed(&view, cx, &partial_event(4, "hola"));
    assert_eq!(composer_text(&view, cx), "[Pasted text #1] hola");
    view.read_with(cx, |view, _| {
        assert_eq!(view.kisses_blown, 0, "the app renumbered that token");
    });
}

#[gpui::test]
fn send_while_recording_cuts_commits_and_submits(cx: &mut TestAppContext) {
    let (view, cx) = voice_tab(true, cx);
    caret_to_end(&view, cx);
    recording(&view, cx);
    feed(&view, cx, &partial_event(3, "hola mundo"));
    assert_eq!(composer_text(&view, cx), "hola mundo");

    // Enter cuts the transcription instead of sending the provisional draft.
    occupy(&view, cx);
    press_enter(&view, cx);
    view.read_with(cx, |view, _| assert!(view.voice_send_pending));
    let (id, method) = pump(&view, cx);
    assert_eq!(method, "voice_stop");
    answer(&view, cx, &id, json!({"ok": true}));

    // The final commits over the provisional and the pending send fires.
    // The headless tab has no backend, so submit's send step is the shared
    // no-op the other submit tests document; the consumed flag is the
    // wiring's observable decision.
    feed(&view, cx, &final_event(4, "hola mundo final"));
    assert_eq!(composer_text(&view, cx), "hola mundo final");
    view.read_with(cx, |view, _| {
        assert!(!view.voice_send_pending, "the pending send was consumed");
        assert!(view.voice_provisional.is_none());
    });
}

#[gpui::test]
fn a_no_speech_send_keeps_the_draft_and_does_not_submit(cx: &mut TestAppContext) {
    let (view, cx) = voice_tab(true, cx);
    type_text(&view, cx, "keep me");
    caret_to_end(&view, cx);
    recording(&view, cx);
    feed(&view, cx, &partial_event(3, "hola"));
    assert_eq!(composer_text(&view, cx), "keep me hola");

    occupy(&view, cx);
    press_enter(&view, cx);
    let (id, method) = pump(&view, cx);
    assert_eq!(method, "voice_stop");
    answer(&view, cx, &id, json!({"ok": true}));

    let mut failed = status(true, false, false);
    failed["error"] = json!("no_speech");
    feed(&view, cx, &event(4, failed));
    // The provisional leaves, the user's draft stays, nothing was submitted.
    assert_eq!(composer_text(&view, cx), "keep me");
    view.read_with(cx, |view, _| {
        assert!(!view.voice_send_pending);
        assert!(view.voice_provisional.is_none());
        assert_eq!(
            view.desktop.voice().machine().error(),
            Some(gentle_core::voice::VoiceError::NoSpeech)
        );
    });
}

#[gpui::test]
fn esc_removes_the_provisional_and_preserves_the_draft(cx: &mut TestAppContext) {
    let (view, cx) = voice_tab(true, cx);
    type_text(&view, cx, "draft text");
    caret_to_end(&view, cx);
    recording(&view, cx);
    feed(&view, cx, &partial_event(3, "hola"));
    assert_eq!(composer_text(&view, cx), "draft text hola");

    occupy(&view, cx);
    view.update_in(cx, |view, window, cx| {
        view.abort(&super::super::Abort, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(composer_text(&view, cx), "draft text");
    let (id, method) = pump(&view, cx);
    assert_eq!(method, "voice_cancel");
    answer(&view, cx, &id, json!({"ok": true}));
    assert_eq!(composer_text(&view, cx), "draft text");
}

#[gpui::test]
fn a_long_dictation_stays_as_text_the_user_can_edit(cx: &mut TestAppContext) {
    let (view, cx) = voice_tab(true, cx);
    type_text(&view, cx, "keep ");
    caret_to_end(&view, cx);
    recording(&view, cx);
    feed(&view, cx, &partial_event(3, "short"));
    stop(&view, cx);

    let long = "dictated words ".repeat(80).trim_end().to_string();
    assert!(gentle_core::attachments::is_long_paste(&long));
    feed(&view, cx, &final_event(4, &long));
    assert_eq!(composer_text(&view, cx), format!("keep {long}"));
    view.read_with(cx, |view, _| {
        assert!(view.pasted.is_empty());
        assert!(view.voice_provisional.is_none());
    });
}

/// Edit the draft as the user would: replace `range`, caret after `text`.
fn edit(
    view: &Entity<SessionView>,
    cx: &mut VisualTestContext,
    range: std::ops::Range<usize>,
    text: &str,
) {
    view.update_in(cx, |view, window, cx| {
        view.composer.update(cx, |state, cx| {
            state.set_selected_range(range, cx);
            state.replace(text.to_string(), window, cx);
        });
    });
    cx.run_until_parked();
}

#[gpui::test]
fn editing_the_live_text_keeps_the_edit_and_adds_only_new_words(cx: &mut TestAppContext) {
    let (view, cx) = voice_tab(true, cx);
    recording(&view, cx);
    feed(&view, cx, &partial_event(3, "hola mundo"));
    edit(&view, cx, 0..4, "Buenas");
    assert_eq!(composer_text(&view, cx), "Buenas mundo");

    feed(&view, cx, &partial_event(4, "hola mundo cruel"));
    assert_eq!(composer_text(&view, cx), "Buenas mundo cruel");
    feed(&view, cx, &partial_event(5, "hola mundo cruel y frío"));
    assert_eq!(composer_text(&view, cx), "Buenas mundo cruel y frío");
    stop(&view, cx);
    feed(&view, cx, &final_event(6, "hola mundo cruel y frío."));
    assert_eq!(composer_text(&view, cx), "Buenas mundo cruel y frío.");
}

#[gpui::test]
fn esc_after_an_edit_removes_only_what_voice_still_owns(cx: &mut TestAppContext) {
    let (view, cx) = voice_tab(true, cx);
    recording(&view, cx);
    feed(&view, cx, &partial_event(3, "hola mundo"));
    // The edit replaces the end of the live text and the user types on.
    edit(&view, cx, 5..10, "a todos,");
    feed(&view, cx, &partial_event(4, "hola mundo cruel"));
    assert_eq!(composer_text(&view, cx), "hola a todos, cruel");

    occupy(&view, cx);
    view.update_in(cx, |view, window, cx| {
        view.abort(&super::super::Abort, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(composer_text(&view, cx), "hola a todos,");
}

#[gpui::test]
fn editing_before_the_live_text_keeps_replacing_it_in_place(cx: &mut TestAppContext) {
    let (view, cx) = voice_tab(true, cx);
    type_text(&view, cx, "uno");
    caret_to_end(&view, cx);
    recording(&view, cx);
    feed(&view, cx, &partial_event(3, "hola"));
    edit(&view, cx, 0..3, "primero");
    feed(&view, cx, &partial_event(4, "hola mundo"));
    assert_eq!(composer_text(&view, cx), "primero hola mundo");

    // The caret stays where the user is typing instead of jumping to the end.
    view.read_with(cx, |view, cx| {
        assert_eq!(view.composer.read(cx).cursor(), "primero".len());
    });
}

#[gpui::test]
fn dictation_inside_a_sentence_is_spaced_on_both_sides(cx: &mut TestAppContext) {
    let (view, cx) = voice_tab(true, cx);
    type_text(&view, cx, "abre archivo");
    edit(&view, cx, 4..5, "");
    recording(&view, cx);
    feed(&view, cx, &partial_event(3, "el"));
    assert_eq!(composer_text(&view, cx), "abre el archivo");
}

#[gpui::test]
fn a_failed_decode_keeps_the_text_already_shown_and_never_submits(cx: &mut TestAppContext) {
    let (view, cx) = voice_tab(true, cx);
    type_text(&view, cx, "draft");
    caret_to_end(&view, cx);
    recording(&view, cx);
    feed(&view, cx, &partial_event(3, "hola mundo"));
    occupy(&view, cx);
    press_enter(&view, cx);
    let (id, _) = pump(&view, cx);
    answer(&view, cx, &id, json!({"ok": true}));

    let mut failed = status(true, false, false);
    failed["error"] = json!("decode_failed");
    feed(&view, cx, &event(4, failed));
    assert_eq!(composer_text(&view, cx), "draft hola mundo");
    view.read_with(cx, |view, _| {
        assert!(!view.voice_send_pending);
        assert!(view.voice_provisional.is_none());
    });
}

/// Text an input method is still composing (a dead key, pinyin) is never
/// written over: live text waits, and the final text keeps it.
#[gpui::test]
fn dictation_never_overwrites_text_being_composed(cx: &mut TestAppContext) {
    use gpui_kit::EntityInputHandler as _;
    let (view, cx) = voice_tab(true, cx);
    recording(&view, cx);
    feed(&view, cx, &partial_event(3, "ok"));
    view.update_in(cx, |view, window, cx| {
        view.composer.update(cx, |state, cx| {
            // A tab without a backend keeps the keyboard out of its composer.
            state.set_disabled(false, cx);
            state.set_selected_range(0..0, cx);
            state.replace_and_mark_text_in_range(None, "zhongwen", None, window, cx);
            assert!(state.is_composing());
        });
    });
    cx.run_until_parked();
    feed(&view, cx, &partial_event(4, "ok ya"));
    feed(&view, cx, &partial_event(5, "ok ya mas"));
    assert_eq!(composer_text(&view, cx), "zhongwenok");
    stop(&view, cx);
    feed(&view, cx, &final_event(6, "ok ya mas"));
    assert_eq!(composer_text(&view, cx), "zhongwen ok ya mas");
}

#[gpui::test]
fn dictation_does_not_join_the_selection_it_started_with(cx: &mut TestAppContext) {
    let (view, cx) = voice_tab(true, cx);
    type_text(&view, cx, "foo");
    view.update(cx, |view, cx| {
        view.composer
            .update(cx, |state, cx| state.set_selected_range(0..3, cx));
    });
    recording(&view, cx);
    feed(&view, cx, &partial_event(3, "hola"));
    assert_eq!(composer_text(&view, cx), "foo hola");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.composer.read(cx).selected_range(), 8..8);
    });
}

#[gpui::test]
fn repeating_the_live_text_after_it_keeps_what_was_typed(cx: &mut TestAppContext) {
    let (view, cx) = voice_tab(true, cx);
    recording(&view, cx);
    feed(&view, cx, &partial_event(3, "no"));
    edit(&view, cx, 2..2, " no");
    edit(&view, cx, 5..5, "!");
    feed(&view, cx, &partial_event(4, "no puedo"));
    assert_eq!(composer_text(&view, cx), "no puedo no!");
}

/// The channel answers a probe gets: capabilities with the voice domain,
/// then an empty snapshot.
fn voice_capabilities() -> Value {
    json!({
        "schema": SCHEMA, "command": PROMPT_COMMAND, "widget": WIDGET_KEY,
        "methods": ["capabilities", "get_snapshot", "voice_status",
                    "voice_install", "voice_start", "voice_stop", "voice_cancel"],
        "events": ["voice_update"],
    })
}

/// A tab following a session on another machine whose channel offers the
/// voice domain with the model installed there: the machine that must not
/// record. No process is started for it or for this computer's dictation.
fn remote_voice_tab(cx: &mut TestAppContext) -> (Entity<SessionView>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
        cx.set_global(super::super::InertTestBackend(std::rc::Rc::default()));
    });
    let mut built = None;
    let (_root, cx) = cx.add_window_view(|window, cx| {
        let tab = cx.new(|cx| {
            let at = crate::features::remote::SessionRef {
                machine: "ssh://me@studio".into(),
                machine_name: "studio".into(),
                session: "7".into(),
                title: "agent".into(),
            };
            let mut view = SessionView::new_remote(std::env::temp_dir(), at, window, cx);
            view.backend.started = true;
            view
        });
        built = Some(tab.clone());
        gpui_kit::base::Root::new(tab, window, cx)
    });
    let view = built.expect("the tab was built");
    view.update(cx, |view, _| {
        let desktop = &mut view.desktop;
        let probe = desktop.ready(true).sends.remove(0);
        let snapshot = desktop
            .ui(&response(probe.request.request_id(), voice_capabilities()))
            .sends
            .remove(0);
        desktop.ui(&response(
            snapshot.request.request_id(),
            json!({"schema": SCHEMA, "sequence": 1, "state": {}}),
        ));
    });
    (view, cx)
}

/// What the tab sent to this computer's Gentle Shell since the last look,
/// as (id, wire method).
fn sent_here(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> Vec<(String, String)> {
    view.update(cx, |view, _| {
        let local = view
            .local_voice
            .as_mut()
            .expect("a remote tab dictates here");
        std::mem::take(&mut local.sent)
            .into_iter()
            .map(|send| {
                (
                    send.request.request_id().to_string(),
                    send.request.method().as_str().to_string(),
                )
            })
            .collect()
    })
}

/// One record from this computer's Gentle Shell.
fn from_here(view: &Entity<SessionView>, cx: &mut VisualTestContext, request: pi_rpc::UiRequest) {
    view.update(cx, |view, cx| {
        view.local_voice_incoming(pi_rpc::Incoming::Ui(request), cx);
    });
    cx.run_until_parked();
}

/// Bring up this computer's dictation after the first mic press: Pi lists
/// the Desktop command, the probe lands, and the status read is answered.
fn dictate_here(view: &Entity<SessionView>, cx: &mut VisualTestContext, installed: bool) {
    view.update(cx, |view, cx| view.local_voice_ready(true, cx));
    let probe = sent_here(view, cx);
    assert_eq!(probe.len(), 1);
    assert_eq!(probe[0].1, "capabilities");
    from_here(view, cx, response(&probe[0].0, voice_capabilities()));
    let snapshot = sent_here(view, cx);
    assert_eq!(snapshot[0].1, "get_snapshot");
    from_here(
        view,
        cx,
        response(
            &snapshot[0].0,
            json!({"schema": SCHEMA, "sequence": 1, "state": {}}),
        ),
    );
    let seed = sent_here(view, cx);
    assert_eq!(seed[0].1, "voice_status");
    from_here(
        view,
        cx,
        response(&seed[0].0, status(installed, false, false)),
    );
}

#[gpui::test]
fn a_remote_tab_records_and_installs_on_this_computer(cx: &mut TestAppContext) {
    // The other machine offers voice: the mic press asks this computer.
    let (view, cx) = remote_voice_tab(cx);
    assert!(drawn(cx, "voice-button"), "the mic is offered");
    view.update(cx, |view, cx| view.toggle_voice(cx));
    cx.run_until_parked();
    view.update(cx, |view, _| {
        assert!(
            view.desktop.session().pending().is_none(),
            "nothing went there"
        );
        assert!(view.desktop.voice_pump().sends.iter().all(|send| {
            !matches!(
                send.request.method(),
                DesktopMethod::VoiceInstall | DesktopMethod::VoiceStart
            )
        }));
    });
    // Without the model here, the press opens the app's confirmation, and
    // the download is asked of this computer.
    dictate_here(&view, cx, false);
    assert!(drawn(cx, "voice-install-confirm"));
    view.update(cx, |view, cx| view.confirm_voice_install(cx));
    let install = sent_here(&view, cx);
    assert_eq!(install.len(), 1);
    assert_eq!(install[0].1, "voice_install");
    view.update(cx, |view, _| {
        assert!(view.desktop.session().pending().is_none())
    });
}

#[gpui::test]
fn a_remote_tab_inserts_what_this_computer_heard(cx: &mut TestAppContext) {
    let (view, cx) = remote_voice_tab(cx);
    view.update(cx, |view, cx| view.toggle_voice(cx));
    // With the model here, the press that started it opens this mic.
    dictate_here(&view, cx, true);
    let start = sent_here(&view, cx);
    assert_eq!(start.len(), 1);
    assert_eq!(start[0].1, "voice_start");
    from_here(&view, cx, response(&start[0].0, json!({"ok": true})));
    from_here(&view, cx, event(2, status(true, true, false)));

    view.update(cx, |view, cx| view.toggle_voice(cx));
    let stop = sent_here(&view, cx);
    assert_eq!(stop[0].1, "voice_stop");
    from_here(&view, cx, response(&stop[0].0, json!({"ok": true})));
    let mut idle = status(true, false, false);
    idle["transcript"] = json!({"text": "hola mundo", "truncated": false});
    from_here(&view, cx, event(3, idle));
    assert_eq!(composer_text(&view, cx), "hola mundo");

    // A transcript the other machine broadcasts is not this tab's.
    let mut theirs = status(true, false, false);
    theirs["transcript"] = json!({"text": "de allá", "truncated": false});
    view.update(cx, |view, cx| {
        view.handle_desktop_ui(&event(2, theirs), cx);
    });
    cx.run_until_parked();
    assert_eq!(composer_text(&view, cx), "hola mundo");
    view.update(cx, |view, _| {
        assert!(view.desktop.session().pending().is_none())
    });
}

#[gpui::test]
fn a_remote_tab_never_records_there_without_dictation_here(cx: &mut TestAppContext) {
    let (view, cx) = remote_voice_tab(cx);
    let before = warnings(cx);
    view.update(cx, |view, cx| view.toggle_voice(cx));
    // This computer's Gentle Shell lists no Desktop command.
    view.update(cx, |view, cx| view.local_voice_ready(false, cx));
    cx.run_until_parked();
    assert_eq!(warnings(cx), before + 1, "the press says why");
    assert!(sent_here(&view, cx).is_empty());
    view.update(cx, |view, _| {
        assert!(view.desktop.session().pending().is_none());
        assert!(!view.desktop.voice().confirming());
    });
    assert!(!drawn(cx, "voice-install-confirm"));
}

#[gpui::test]
fn a_remote_tab_stays_off_there_after_that_channel_reconnects(cx: &mut TestAppContext) {
    // The other machine's channel is reset (a reconnect) and probed again,
    // still advertising voice: it adopts none, and its transcript is not
    // this tab's.
    let (view, cx) = remote_voice_tab(cx);
    view.update(cx, |view, _| {
        let desktop = &mut view.desktop;
        desktop.reset();
        let probe = desktop.ready(true).sends.remove(0);
        let snapshot = desktop
            .ui(&response(probe.request.request_id(), voice_capabilities()))
            .sends
            .remove(0);
        desktop.ui(&response(
            snapshot.request.request_id(),
            json!({"schema": SCHEMA, "sequence": 1, "state": {}}),
        ));
        assert!(!desktop.voice().supported(), "no voice from there");
        assert!(desktop.voice_pump().sends.is_empty());
    });
    let mut theirs = status(true, false, false);
    theirs["transcript"] = json!({"text": "de allá", "truncated": false});
    view.update(cx, |view, cx| {
        view.handle_desktop_ui(&event(2, theirs), cx);
    });
    cx.run_until_parked();
    assert_eq!(composer_text(&view, cx), "");
}

#[gpui::test]
fn a_remote_tab_says_why_when_this_computer_offers_no_voice(cx: &mut TestAppContext) {
    let (view, cx) = remote_voice_tab(cx);
    let before = warnings(cx);
    view.update(cx, |view, cx| view.toggle_voice(cx));
    // This computer's Gentle Shell has the Desktop channel, without voice.
    view.update(cx, |view, cx| view.local_voice_ready(true, cx));
    let probe = sent_here(&view, cx);
    assert_eq!(probe[0].1, "capabilities");
    from_here(
        &view,
        cx,
        response(
            &probe[0].0,
            json!({
                "schema": SCHEMA, "command": PROMPT_COMMAND, "widget": WIDGET_KEY,
                "methods": ["capabilities", "get_snapshot"], "events": [],
            }),
        ),
    );
    let snapshot = sent_here(&view, cx);
    assert_eq!(snapshot[0].1, "get_snapshot");
    from_here(
        &view,
        cx,
        response(
            &snapshot[0].0,
            json!({"schema": SCHEMA, "sequence": 1, "state": {}}),
        ),
    );
    assert_eq!(warnings(cx), before + 1, "the press says why");
    assert!(sent_here(&view, cx).is_empty(), "nothing recorded here");
    view.update(cx, |view, _| {
        assert!(view.desktop.session().pending().is_none(), "nor there");
    });
    assert!(!drawn(cx, "voice-install-confirm"));
}

#[gpui::test]
fn a_remote_tab_tries_again_on_the_next_press(cx: &mut TestAppContext) {
    let (view, cx) = remote_voice_tab(cx);
    view.update(cx, |view, cx| view.toggle_voice(cx));
    view.update(cx, |view, cx| view.local_voice_ready(false, cx));
    cx.run_until_parked();
    let warned = warnings(cx);
    // Gentle Shell was installed here meanwhile: the next press starts over
    // and, once it is up, opens this mic.
    view.update(cx, |view, cx| view.toggle_voice(cx));
    dictate_here(&view, cx, true);
    let start = sent_here(&view, cx);
    assert_eq!(start.len(), 1);
    assert_eq!(start[0].1, "voice_start");
    assert_eq!(warnings(cx), warned);
}

#[gpui::test]
fn a_remote_tab_ignores_the_lost_helpers_late_timers(cx: &mut TestAppContext) {
    let (view, cx) = remote_voice_tab(cx);
    view.update(cx, |view, cx| view.toggle_voice(cx));
    view.update(cx, |view, cx| view.local_voice_ready(true, cx));
    let old = view.update(cx, |view, _| {
        let local = view.local_voice.as_mut().expect("a remote tab");
        let probe = local.sent.remove(0);
        assert_eq!(probe.request.method(), DesktopMethod::Capabilities);
        probe.generation
    });
    // The helper exits before answering; the press says so.
    view.update(cx, |view, cx| {
        view.local_voice_incoming(pi_rpc::Incoming::Exited(None), cx);
    });
    cx.run_until_parked();
    let warned = warnings(cx);
    // The next press starts a new helper; the old probe's timer and late
    // answer then fire.
    view.update(cx, |view, cx| view.toggle_voice(cx));
    view.update(cx, |view, cx| {
        view.local_voice_expire(old, DesktopMethod::Capabilities, cx);
        view.local_voice_outer(old, DesktopMethod::Capabilities, false, cx);
    });
    cx.run_until_parked();
    assert_eq!(warnings(cx), warned, "no second warning");
    // The new attempt still runs its press once its status arrives.
    dictate_here(&view, cx, true);
    let start = sent_here(&view, cx);
    assert_eq!(start.len(), 1);
    assert_eq!(start[0].1, "voice_start");
}

#[gpui::test]
fn a_remote_tab_shows_the_press_waiting_for_this_computer(cx: &mut TestAppContext) {
    // Gentle Shell takes seconds to start here: the press shows as starting
    // until its first status, then the install confirmation takes over.
    let (view, cx) = remote_voice_tab(cx);
    assert!(drawn(cx, "voice-button"));
    assert!(!drawn(cx, "voice-starting"), "nothing was pressed yet");
    view.update(cx, |view, cx| view.toggle_voice(cx));
    cx.run_until_parked();
    assert!(
        drawn(cx, "voice-starting"),
        "the press shows it is starting"
    );
    assert!(!drawn(cx, "voice-button"));
    dictate_here(&view, cx, false);
    assert!(!drawn(cx, "voice-starting"));
    assert!(drawn(cx, "voice-button"));
    assert!(drawn(cx, "voice-install-confirm"));

    // A start that fails gives the mic back, for another try.
    let (view, cx) = remote_voice_tab(cx);
    view.update(cx, |view, cx| view.toggle_voice(cx));
    cx.run_until_parked();
    assert!(drawn(cx, "voice-starting"));
    view.update(cx, |view, cx| view.local_voice_ready(false, cx));
    cx.run_until_parked();
    assert!(!drawn(cx, "voice-starting"));
    assert!(drawn(cx, "voice-button"));
}

#[gpui::test]
fn a_remote_tab_stops_starting_when_the_first_status_times_out(cx: &mut TestAppContext) {
    let (view, cx) = remote_voice_tab(cx);
    let before = warnings(cx);
    view.update(cx, |view, cx| view.toggle_voice(cx));
    view.update(cx, |view, cx| view.local_voice_ready(true, cx));
    let probe = sent_here(&view, cx);
    from_here(&view, cx, response(&probe[0].0, voice_capabilities()));
    let snapshot = sent_here(&view, cx);
    from_here(
        &view,
        cx,
        response(
            &snapshot[0].0,
            json!({"schema": SCHEMA, "sequence": 1, "state": {}}),
        ),
    );
    assert!(drawn(cx, "voice-starting"));
    view.update(cx, |view, cx| {
        let local = view.local_voice.as_mut().expect("a remote tab");
        let seed = local.sent.remove(0);
        assert_eq!(seed.request.method(), DesktopMethod::VoiceStatus);
        view.local_voice_expire(seed.generation, DesktopMethod::VoiceStatus, cx);
    });
    cx.run_until_parked();
    assert!(!drawn(cx, "voice-starting"), "nothing is starting any more");
    assert_eq!(warnings(cx), before + 1, "the press says why");
    // The next press starts over.
    view.update(cx, |view, cx| view.toggle_voice(cx));
    dictate_here(&view, cx, true);
    let start = sent_here(&view, cx);
    assert_eq!(start.len(), 1);
    assert_eq!(start[0].1, "voice_start");
}

#[gpui::test]
fn esc_drops_a_press_waiting_for_this_computer(cx: &mut TestAppContext) {
    // With the model here the owed press would open the mic, and without it
    // the install confirmation: after Esc, neither.
    for installed in [true, false] {
        let (view, cx) = remote_voice_tab(cx);
        view.update(cx, |view, cx| view.toggle_voice(cx));
        cx.run_until_parked();
        assert!(drawn(cx, "voice-starting"));
        view.update_in(cx, |view, window, cx| {
            view.abort(&super::super::Abort, window, cx);
        });
        cx.run_until_parked();
        assert!(!drawn(cx, "voice-starting"), "Esc gives the mic back");
        assert!(drawn(cx, "voice-button"));

        // The helper kept starting: its status opens nothing by itself.
        dictate_here(&view, cx, installed);
        assert!(sent_here(&view, cx).is_empty(), "no voice_start");
        assert!(!drawn(cx, "voice-starting"));
        assert!(!drawn(cx, "voice-install-confirm"));

        // The next press finds it up.
        view.update(cx, |view, cx| view.toggle_voice(cx));
        cx.run_until_parked();
        if installed {
            assert_eq!(sent_here(&view, cx)[0].1, "voice_start");
        } else {
            assert!(drawn(cx, "voice-install-confirm"));
        }
    }
}

#[gpui::test]
fn holding_the_keys_on_a_remote_tab_records_here_until_released(cx: &mut TestAppContext) {
    let (view, cx) = remote_voice_tab(cx);
    bind_voice_keys(&view, cx);
    voice_keys(cx);
    dictate_here(&view, cx, true);
    let start = sent_here(&view, cx);
    assert_eq!(start[0].1, "voice_start");
    from_here(&view, cx, response(&start[0].0, json!({"ok": true})));
    from_here(&view, cx, event(2, status(true, true, false)));
    release_voice_keys(cx, 900);
    let stop = sent_here(&view, cx);
    assert_eq!(stop.len(), 1);
    assert_eq!(stop[0].1, "voice_stop");
}

#[gpui::test]
fn releasing_held_keys_drops_the_press_waiting_for_this_computer(cx: &mut TestAppContext) {
    let (view, cx) = remote_voice_tab(cx);
    bind_voice_keys(&view, cx);
    voice_keys(cx);
    assert!(drawn(cx, "voice-starting"));
    release_voice_keys(cx, 900);
    assert!(!drawn(cx, "voice-starting"));
    dictate_here(&view, cx, true);
    assert!(sent_here(&view, cx).is_empty(), "nobody holds the keys");
}

#[gpui::test]
fn an_error_with_this_mic_open_keeps_voice_on_its_text(cx: &mut TestAppContext) {
    let (view, cx) = remote_voice_tab(cx);
    view.update(cx, |view, cx| view.toggle_voice(cx));
    dictate_here(&view, cx, true);
    let start = sent_here(&view, cx);
    from_here(&view, cx, response(&start[0].0, json!({"ok": true})));
    from_here(&view, cx, event(2, status(true, true, false)));
    from_here(&view, cx, partial_event(3, "hola"));
    // Another action failed: the mic is still open, and voice goes on
    // replacing its own text.
    let mut failed = status(true, true, false);
    failed["error"] = json!("already_recording");
    from_here(&view, cx, event(4, failed));
    from_here(&view, cx, partial_event(5, "hola mundo"));
    assert_eq!(composer_text(&view, cx), "hola mundo");
    view.read_with(cx, |view, _| assert!(!view.voice_provisional.is_none()));
}

/// Every voice method the other machine is asked for when its channel
/// offers dictation and the person presses the mic, accepting the download
/// when it is offered.
fn asked_there(installed: bool, cx: &mut TestAppContext) -> Vec<String> {
    let (view, cx) = remote_voice_tab(cx);
    let mut asked = Vec::new();
    let seed = view.update(cx, |view, _| view.desktop.voice_pump().sends);
    for send in seed {
        asked.push(send.request.method().as_str().to_string());
        let request = response(send.request.request_id(), status(installed, false, false));
        feed(&view, cx, &request);
    }
    occupy(&view, cx);
    view.update(cx, |view, cx| {
        view.toggle_voice(cx);
        view.confirm_voice_install(cx);
    });
    let sends = view.update(cx, |view, _| {
        view.desktop.session().abandon();
        view.desktop.voice_pump().sends
    });
    asked.extend(
        sends
            .iter()
            .map(|send| send.request.method().as_str().to_string()),
    );
    asked
}

#[gpui::test]
fn a_remote_tab_never_asks_the_other_machine_to_record(cx: &mut TestAppContext) {
    assert_eq!(asked_there(true, cx), Vec::<String>::new());
}

#[gpui::test]
fn a_remote_tab_never_asks_the_other_machine_to_install(cx: &mut TestAppContext) {
    assert_eq!(asked_there(false, cx), Vec::<String>::new());
}
