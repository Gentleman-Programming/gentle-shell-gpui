//! The voice toggle's keys (`ToggleVoice`) in each mode chosen in
//! Configuration › Dictation (Toggle, or Hold: letting go stops), and the
//! recording bubble over the composer on Gentle Shell's engine, driven by
//! the voice machine's phase. The tab's Desktop channel is fed the records
//! Gentle Shell would send, as in `voice.rs`: the shared slot is held while
//! an action is asked, and the pump's request is taken by hand.

use std::time::Duration;

use gentle_core::dictation::ShortcutMode;
use gentle_core::voice::VoicePhase;
use gpui_kit::{
    Entity, InputEvent as _, KeyBinding, KeyUpEvent, Keystroke, Modifiers, TestAppContext,
    VisualTestContext,
};
use pi_rpc::desktop_rpc::{DesktopMethod, PROMPT_COMMAND, SCHEMA, WIDGET_KEY};
use serde_json::{Value, json};

use super::{SessionView, drawn, response, rooted_tab, widget};
use crate::features::dictation;
use crate::features::session::{CONTEXT, ToggleVoice};
use crate::shared::{language, ui};

/// The voice toggle's default keys, as the app's keymap binds them.
pub(super) const KEYS: &str = "ctrl-shift-space";

/// Bind `keys` to the voice toggle in the composer's context, as the
/// app's keymap (or the user's) does.
pub(super) fn bind(keys: &'static str, cx: &mut VisualTestContext) {
    cx.update(|_, cx| cx.bind_keys([KeyBinding::new(keys, ToggleVoice, Some(CONTEXT))]));
}

/// Record from the keys in `mode`, as Configuration › Dictation chose.
pub(super) fn key_mode(mode: ShortcutMode, cx: &mut VisualTestContext) {
    cx.update(|_, cx| dictation::shortcut::set_for_test(mode, cx));
}

/// Give the composer the keyboard.
pub(super) fn focus(view: &Entity<SessionView>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.activate_window();
        let _ = window.draw(cx);
    });
    view.update_in(cx, |view, window, cx| {
        view.enable_test_composer(cx);
        view.composer
            .update(cx, |state, cx| state.focus(window, cx));
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |view, _| assert!(view.composer_focused));
}

fn keystroke(keys: &str, cx: &mut VisualTestContext) -> Keystroke {
    cx.update(|_, cx| Keystroke::parse_with_os(keys, cx.platform_info().os))
        .expect("a keystroke")
}

/// The keys go down, as the system sends them.
pub(super) fn press(keys: &str, cx: &mut VisualTestContext) {
    let keystroke = keystroke(keys, cx);
    cx.update(|window, cx| {
        window.dispatch_keystroke(keystroke, cx);
    });
    cx.run_until_parked();
}

/// The keys come up: their key with its modifiers still held, as the
/// system sends it when the key goes first.
pub(super) fn release(keys: &str, cx: &mut VisualTestContext) {
    let keystroke = keystroke(keys, cx);
    cx.update(|window, cx| {
        window.dispatch_event(KeyUpEvent { keystroke }.to_platform_input(), cx);
    });
    cx.run_until_parked();
}

/// Time passes while the keys stay down.
pub(super) fn wait(ms: u64, cx: &mut VisualTestContext) {
    cx.executor().advance_clock(Duration::from_millis(ms));
}

fn status(installed: bool, recording: bool, transcribing: bool) -> Value {
    json!({
        "installed": installed, "installing": false, "download": null,
        "recording": recording, "transcribing": transcribing, "error": null,
    })
}

fn event(seq: u64, data: Value) -> pi_rpc::UiRequest {
    widget(json!({
        "schema": SCHEMA, "kind": "event", "seq": seq, "event": "voice_update", "data": data,
    }))
}

/// A tab on Gentle Shell's engine whose channel offers the voice domain,
/// with the model installed and its first status read landed.
fn shell_tab(cx: &mut TestAppContext) -> (Entity<SessionView>, &mut VisualTestContext) {
    let (view, cx) = rooted_tab(cx);
    view.update(cx, |view, _| {
        let desktop = &mut view.desktop;
        let probe = desktop.ready(true).sends.remove(0);
        let snapshot = desktop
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
        desktop.ui(&response(
            snapshot.request.request_id(),
            json!({"schema": SCHEMA, "sequence": 1, "state": {}}),
        ));
        let seed = desktop.voice_pump().sends.remove(0);
        desktop.voice_apply(&response(
            seed.request.request_id(),
            status(true, false, false),
        ));
    });
    (view, cx)
}

/// Hold the shared slot, so the next voice action queues.
fn occupy(view: &Entity<SessionView>, cx: &mut VisualTestContext) {
    view.update(cx, |view, _| {
        view.desktop
            .session()
            .issue(DesktopMethod::GetSnapshot)
            .unwrap();
    });
}

/// Free the slot and take what the voice pump sends now, as (id, wire
/// method): nothing when no action is owed.
fn pump(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> Option<(String, String)> {
    view.update(cx, |view, _| {
        view.desktop.session().abandon();
        let applied = view.desktop.voice_pump();
        applied.sends.into_iter().next().map(|send| {
            (
                send.request.request_id().to_string(),
                send.request.method().as_str().to_string(),
            )
        })
    })
}

/// Feed one record through the slice and the wiring's effects.
fn feed(view: &Entity<SessionView>, cx: &mut VisualTestContext, request: &pi_rpc::UiRequest) {
    view.update(cx, |view, cx| {
        let applied = view.desktop.voice_apply(request);
        view.apply_voice(applied, cx);
    });
    cx.run_until_parked();
}

/// The pending voice request was `method`: answer it as accepted.
fn accept(view: &Entity<SessionView>, cx: &mut VisualTestContext, method: &str) {
    let (id, sent) = pump(view, cx).unwrap_or_else(|| panic!("{method} was asked"));
    assert_eq!(sent, method);
    feed(view, cx, &response(&id, json!({"ok": true})));
}

fn phase(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> VoicePhase {
    view.read_with(cx, |view, _| view.desktop.voice().machine().phase())
}

/// The keys start a recording: the start is asked and accepted, and the
/// Shell says the microphone is open (`seq`).
fn keys_start(view: &Entity<SessionView>, seq: u64, cx: &mut VisualTestContext) {
    occupy(view, cx);
    press(KEYS, cx);
    accept(view, cx, "voice_start");
    feed(view, cx, &event(seq, status(true, true, false)));
    assert_eq!(phase(view, cx), VoicePhase::Recording);
}

/// The stop was accepted and the Shell went back to idle (`seq`).
fn stopped(view: &Entity<SessionView>, seq: u64, cx: &mut VisualTestContext) {
    accept(view, cx, "voice_stop");
    assert_eq!(phase(view, cx), VoicePhase::Transcribing);
    feed(view, cx, &event(seq, status(true, false, false)));
    assert_eq!(phase(view, cx), VoicePhase::Idle);
}

/// S4: in Hold, the keys start a recording on Gentle Shell's engine and
/// letting go of them stops it; a quick tap keeps it recording until the
/// next press; the system repeating the held keys asks nothing more.
#[gpui::test]
fn hold_stops_a_shell_recording_when_the_keys_come_up(cx: &mut TestAppContext) {
    let (view, cx) = shell_tab(cx);
    bind(KEYS, cx);
    key_mode(ShortcutMode::Hold, cx);
    focus(&view, cx);

    keys_start(&view, 2, cx);
    // Repeats while held: nothing asked.
    occupy(&view, cx);
    press(KEYS, cx);
    assert!(pump(&view, cx).is_none(), "a repeat asks nothing");
    wait(500, cx);
    occupy(&view, cx);
    release(KEYS, cx);
    stopped(&view, 3, cx);

    // A tap: still recording once the keys are up; the next press stops.
    keys_start(&view, 4, cx);
    occupy(&view, cx);
    release(KEYS, cx);
    assert!(pump(&view, cx).is_none(), "a tap stops nothing");
    assert_eq!(phase(&view, cx), VoicePhase::Recording);
    wait(2_000, cx);
    occupy(&view, cx);
    press(KEYS, cx);
    stopped(&view, 5, cx);
    occupy(&view, cx);
    release(KEYS, cx);
    assert!(pump(&view, cx).is_none(), "its release asks nothing");
}

/// S4: held past the start, the keys let go before the Shell accepted
/// it: the recording stops as soon as it starts.
#[gpui::test]
fn a_release_before_the_shell_accepts_the_start_stops_it_once_started(cx: &mut TestAppContext) {
    let (view, cx) = shell_tab(cx);
    bind(KEYS, cx);
    key_mode(ShortcutMode::Hold, cx);
    focus(&view, cx);

    occupy(&view, cx);
    press(KEYS, cx);
    let (id, method) = pump(&view, cx).expect("the start");
    assert_eq!(method, "voice_start");
    // The start holds the slot while the keys stay down and come up.
    wait(500, cx);
    release(KEYS, cx);
    feed(&view, cx, &response(&id, json!({"ok": true})));
    occupy(&view, cx);
    accept(&view, cx, "voice_stop");
    assert_eq!(phase(&view, cx), VoicePhase::Transcribing);
}

/// The composer loses the keyboard: its keys' release goes elsewhere.
fn blur(view: &Entity<SessionView>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.blur(cx));
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |view, _| assert!(!view.composer_focused));
}

/// S4: in Hold, the composer losing the keyboard while the keys are held
/// stops the recording (their release won't reach it); a recording a
/// tap left running goes on.
#[gpui::test]
fn hold_stops_a_held_recording_when_the_composer_loses_the_keyboard(cx: &mut TestAppContext) {
    let (view, cx) = shell_tab(cx);
    bind(KEYS, cx);
    key_mode(ShortcutMode::Hold, cx);
    focus(&view, cx);

    keys_start(&view, 2, cx);
    wait(500, cx);
    occupy(&view, cx);
    blur(&view, cx);
    stopped(&view, 3, cx);

    // A tap: still recording once the keys are up, and after the blur.
    focus(&view, cx);
    keys_start(&view, 4, cx);
    occupy(&view, cx);
    release(KEYS, cx);
    assert!(pump(&view, cx).is_none(), "a tap stops nothing");
    occupy(&view, cx);
    blur(&view, cx);
    assert!(pump(&view, cx).is_none(), "its recording goes on");
    assert_eq!(phase(&view, cx), VoicePhase::Recording);
}

/// S4: Toggle (the default) is the voice toggle as it always was: the
/// keys' release does nothing, the next press stops.
#[gpui::test]
fn in_toggle_the_keys_release_does_not_stop(cx: &mut TestAppContext) {
    let (view, cx) = shell_tab(cx);
    bind(KEYS, cx);
    cx.update(|_, cx| assert_eq!(dictation::shortcut::current(cx), ShortcutMode::Toggle));
    focus(&view, cx);

    keys_start(&view, 2, cx);
    wait(1_000, cx);
    occupy(&view, cx);
    release(KEYS, cx);
    assert!(pump(&view, cx).is_none(), "the release stops nothing");
    assert_eq!(phase(&view, cx), VoicePhase::Recording);
    occupy(&view, cx);
    press(KEYS, cx);
    stopped(&view, 3, cx);
}

/// S3: on Gentle Shell's engine the bubble floats over the composer while
/// the mic records (the clock, a still wave: the Shell sends no levels,
/// Stop and Cancel), shows Transcribing… once stopped (no Cancel: the
/// Shell can't drop a decode) and goes when the mic is idle. Its Stop and
/// Cancel ask the Shell.
#[gpui::test]
fn the_bubble_shows_while_the_shell_engine_records(cx: &mut TestAppContext) {
    let (view, cx) = shell_tab(cx);
    bind(KEYS, cx);
    focus(&view, cx);
    assert!(drawn(cx, "voice-button"));
    assert!(!drawn(cx, "composer-dictation-bubble"), "idle: no bubble");

    keys_start(&view, 2, cx);
    for selector in [
        "composer-dictation-bubble",
        "composer-dictation-wave",
        "composer-dictation-clock",
        "composer-dictation-hint",
        "composer-dictation-stop",
        "composer-dictation-cancel",
    ] {
        assert!(drawn(cx, selector), "{selector} while recording");
    }
    occupy(&view, cx);
    let stop = cx
        .debug_bounds("composer-dictation-stop")
        .expect("Stop")
        .center();
    cx.simulate_click(stop, Modifiers::none());
    accept(&view, cx, "voice_stop");
    assert_eq!(phase(&view, cx), VoicePhase::Transcribing);
    assert!(drawn(cx, "composer-dictation-bubble"), "transcribing");
    assert!(!drawn(cx, "composer-dictation-stop"));
    assert!(!drawn(cx, "composer-dictation-cancel"));
    feed(&view, cx, &event(3, status(true, false, false)));
    assert!(!drawn(cx, "composer-dictation-bubble"), "idle again");

    keys_start(&view, 4, cx);
    occupy(&view, cx);
    let cancel = cx
        .debug_bounds("composer-dictation-cancel")
        .expect("Cancel")
        .center();
    cx.simulate_click(cancel, Modifiers::none());
    accept(&view, cx, "voice_cancel");
    assert_eq!(phase(&view, cx), VoicePhase::Idle);
    assert!(!drawn(cx, "composer-dictation-bubble"));
}

/// S4: the bubble's stop hint names the keys the voice toggle is bound to
/// now (the keymap's, whatever they are) and how they stop it in the mode
/// chosen: press again (Toggle), release (Hold, held), press (Hold, after
/// a tap).
#[gpui::test]
fn the_bubble_s_stop_hint_names_the_voice_toggle_s_keys(cx: &mut TestAppContext) {
    let (view, cx) = shell_tab(cx);
    bind(KEYS, cx);
    focus(&view, cx);
    fn hint(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> String {
        view.update(cx, |view, cx| view.dictation_stop_hint(cx))
            .expect("a hint while the keys are bound")
    }
    fn says(key: &'static str, keys: &str, cx: &mut VisualTestContext) -> String {
        cx.update(|_, cx| language::text(cx, key).replace("{keys}", &ui::keys_text(keys)))
    }

    keys_start(&view, 2, cx);
    assert_eq!(
        hint(&view, cx),
        says("dictation.bubble.press_again", KEYS, cx)
    );
    // Other keys bound in the keymap: the hint follows them.
    bind("alt-f9", cx);
    assert_eq!(
        hint(&view, cx),
        says("dictation.bubble.press_again", "alt-f9", cx)
    );
    occupy(&view, cx);
    press("alt-f9", cx);
    stopped(&view, 3, cx);

    key_mode(ShortcutMode::Hold, cx);
    occupy(&view, cx);
    press("alt-f9", cx);
    accept(&view, cx, "voice_start");
    feed(&view, cx, &event(4, status(true, true, false)));
    assert_eq!(
        hint(&view, cx),
        says("dictation.bubble.release", "alt-f9", cx)
    );
    occupy(&view, cx);
    release("alt-f9", cx);
    assert!(pump(&view, cx).is_none(), "a tap");
    assert_eq!(
        hint(&view, cx),
        says("dictation.bubble.press", "alt-f9", cx)
    );
}
