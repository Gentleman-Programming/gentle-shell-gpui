//! The anonymous-usage-telemetry consent (`get_telemetry`, `set_telemetry`,
//! `telemetry_changed`), which gentle-ai owns: the app reads and changes it
//! through the active agent tab's Gentle Shell and never writes its files.
//! The row follows only the `toggle` and `locked` fields the RPC derives;
//! `source` and `reason` are its display text, shown as given. A backend that
//! does not advertise the methods shows the update notice and no selector
//! (issue #312).

use crate::shared::button::ActionButton;
use gpui_kit::assets::IconName;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use pi_rpc::desktop_rpc::{DesktopErrorCode, DesktopMethod, Telemetry, TelemetryToggle};

use super::SettingsView;
use super::layout::{Tone, actions, note, section, setting, switch};
use crate::features::session::{ReadFailure, ReadOutcome, ReadRequest, ReadSupport, ReadTicket};
use crate::shared::language;

/// gentle-ai's telemetry page: what is sent, what never is, and how to opt out.
const DOCS: &str = "https://github.com/Gentleman-Programming/gentle-ai/blob/main/docs/telemetry.md";

/// The row the derived fields ask for: which option is selected (0 Off, 1
/// On), whether the selector is inert, and the sentence under it.
#[derive(Debug, PartialEq)]
pub(super) struct Row {
    pub(super) selected: Option<usize>,
    pub(super) locked: bool,
    pub(super) note: Option<String>,
}

/// Where one answer leaves the row. `text` is the interface language's text
/// for a key, so the decision stays pure.
pub(super) fn row_of(state: &Telemetry, text: &dyn Fn(&'static str) -> String) -> Row {
    let note = match (state.toggle, state.locked) {
        // The environment decides; gentle-ai is named as it named itself.
        (TelemetryToggle::Off, true) => Some(format!(
            "{} {}",
            text("settings.general.telemetry.disabled_by"),
            state.source
        )),
        (TelemetryToggle::On, _) if state.reason == "enrollment_pending" => {
            Some(text("settings.general.telemetry.enrollment_pending"))
        }
        (TelemetryToggle::Unset, _) => Some(text("settings.general.telemetry.unset")),
        _ => None,
    };
    Row {
        selected: match state.toggle {
            TelemetryToggle::On => Some(1),
            TelemetryToggle::Off => Some(0),
            TelemetryToggle::Unset => None,
        },
        locked: state.locked,
        note,
    }
}

/// What General draws for the row.
#[derive(Debug, PartialEq)]
pub(super) enum Shown {
    /// There is no agent tab: nobody to ask, so the row asks for one.
    NoTab,
    /// The tab is still deciding, and nothing has been answered yet.
    Checking,
    /// The backend does not advertise the methods: the update notice, and no
    /// selector at all.
    NeedsUpdate,
    /// Gentle Shell's answer, in the selector and its sentence.
    Reported(Row),
}

/// The row for this backend: `support` is `None` when there is no agent tab at
/// all (nobody to ask, which is not a backend that lacks the methods). A Shell
/// that never decided shows the checking line instead of the update notice, so
/// a starting tab never flashes it; a state already answered stays while the
/// tab starts again.
pub(super) fn shown(
    support: Option<ReadSupport>,
    refused: bool,
    state: Option<&Telemetry>,
    text: &dyn Fn(&'static str) -> String,
) -> Shown {
    let Some(support) = support else {
        return Shown::NoTab;
    };
    if support == ReadSupport::Legacy || refused {
        return Shown::NeedsUpdate;
    }
    match state {
        Some(state) => Shown::Reported(row_of(state, text)),
        None => Shown::Checking,
    }
}

/// What a ticket asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Asked {
    Read,
    Write(bool),
}

/// The decision for one answer, pure so it is testable without a window.
#[derive(Debug, PartialEq)]
pub(super) enum Landed {
    /// The row shows exactly this state: the answer's, never the option the
    /// user clicked.
    State(Telemetry),
    /// The backend does not serve the methods any more.
    Unsupported,
    /// The answer is not this slice's.
    Ignored,
    /// A read or write failed: the state already shown stays, and `writing`
    /// says whether it was the write that failed.
    Failed { writing: bool, failure: ReadFailure },
    /// The backend was replaced or exited: ask again once the tab decides.
    Dropped,
}

pub(super) fn land(asked: Asked, outcome: ReadOutcome) -> Landed {
    match outcome {
        ReadOutcome::Telemetry(state) => Landed::State(state),
        ReadOutcome::Failed(ReadFailure::Dropped) => Landed::Dropped,
        ReadOutcome::Failed(ReadFailure::NotOffered)
        | ReadOutcome::Failed(ReadFailure::Unsupported) => Landed::Unsupported,
        ReadOutcome::Failed(failure) => Landed::Failed {
            writing: matches!(asked, Asked::Write(_)),
            failure,
        },
        _ => Landed::Ignored,
    }
}

/// The sentence a typed `telemetry_*` refusal is said in; `None` for anything
/// the row says in the read failure's own words.
pub(super) fn refusal_text(code: DesktopErrorCode, writing: bool) -> Option<&'static str> {
    match code {
        DesktopErrorCode::TelemetryBinaryMissing => {
            Some("settings.general.telemetry.binary_missing")
        }
        DesktopErrorCode::TelemetryTimeout if writing => {
            Some("settings.general.telemetry.timeout_write")
        }
        DesktopErrorCode::TelemetryTimeout => Some("settings.general.telemetry.timeout"),
        DesktopErrorCode::TelemetryCommandFailed => {
            Some("settings.general.telemetry.command_failed")
        }
        DesktopErrorCode::TelemetryOutputInvalid => {
            Some("settings.general.telemetry.output_invalid")
        }
        DesktopErrorCode::TelemetryPolicyUnsupported => {
            Some("settings.general.telemetry.policy_unsupported")
        }
        _ => None,
    }
}

/// A write whose re-read timed out may or may not have applied: the policy is
/// read again instead of leaving the row on a guess.
pub(super) fn reread_after(failure: &ReadFailure, writing: bool) -> bool {
    writing && failure.code() == Some(DesktopErrorCode::TelemetryTimeout)
}

/// The telemetry row: Gentle Shell's last answer, the notice of a failure, the
/// ticket in flight, and whether the backend serves the methods at all.
#[derive(Default)]
pub(super) struct TelemetryUi {
    pub(super) state: Option<Telemetry>,
    pub(super) notice: Option<String>,
    /// The backend refused an advertised method: the update notice.
    pub(super) unsupported: bool,
    pending: Option<(ReadTicket, Asked)>,
    /// Asked while the tab's probe had not answered.
    awaiting: bool,
}

impl SettingsView {
    /// Ask the active tab's Gentle Shell for the consent, when it advertises
    /// `get_telemetry`. A Shell that does not is never asked: the row says it
    /// needs an update instead.
    pub(super) fn ask_telemetry(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        if self.telemetry.pending.is_some() {
            return;
        }
        match session.read(cx).read_support(DesktopMethod::GetTelemetry) {
            ReadSupport::Rpc => {}
            ReadSupport::NotReady => {
                self.telemetry.awaiting = true;
                return;
            }
            ReadSupport::Legacy => {
                self.telemetry.awaiting = false;
                self.telemetry.unsupported = true;
                self.telemetry.state = None;
                return;
            }
        }
        self.telemetry.awaiting = false;
        self.telemetry.unsupported = false;
        self.send_telemetry(ReadRequest::Telemetry, Asked::Read, cx);
    }

    fn send_telemetry(&mut self, request: ReadRequest, asked: Asked, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        match session.update(cx, |session, cx| session.read(request, cx)) {
            Ok(ticket) => self.telemetry.pending = Some((ticket, asked)),
            Err(failure) => match land(asked, ReadOutcome::Failed(failure)) {
                Landed::Unsupported => self.telemetry.unsupported = true,
                Landed::Failed { writing, failure } => {
                    self.telemetry.notice = Some(notice_of(&failure, writing, cx))
                }
                _ => {}
            },
        }
    }

    /// Write the consent. Nothing is shown optimistically: the row moves only
    /// when the answer says what the policy is now.
    fn set_telemetry(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let locked = self
            .telemetry
            .state
            .as_ref()
            .is_some_and(|state| state.locked);
        if locked || self.telemetry.pending.is_some() || self.telemetry.unsupported {
            return;
        }
        self.telemetry.notice = None;
        self.send_telemetry(
            ReadRequest::SetTelemetry { enabled },
            Asked::Write(enabled),
            cx,
        );
        cx.notify();
    }

    /// The tab changed: a probe that answered, a pushed `telemetry_changed`,
    /// or the answer to the telemetry ticket.
    pub(super) fn telemetry_changed(&mut self, cx: &mut Context<Self>) {
        // A change made elsewhere (the CLI, another process) is exactly the
        // `get_telemetry` payload: re-render the row from it.
        if let Some(session) = self.session.clone()
            && let Some(state) = session.update(cx, |session, _| session.take_telemetry_event())
        {
            self.telemetry.state = Some(state);
            self.telemetry.unsupported = false;
            self.telemetry.notice = None;
            cx.notify();
        }

        if self.telemetry.awaiting {
            let decided = self.session.as_ref().is_some_and(|session| {
                session.read(cx).read_support(DesktopMethod::GetTelemetry) != ReadSupport::NotReady
            });
            if decided {
                self.ask_telemetry(cx);
                cx.notify();
            }
            return;
        }
        let (Some((ticket, asked)), Some(session)) = (self.telemetry.pending, self.session.clone())
        else {
            return;
        };
        let Some(outcome) = session.update(cx, |session, _| session.take_read(ticket)) else {
            return;
        };
        self.telemetry.pending = None;
        match land(asked, outcome) {
            Landed::State(state) => {
                self.telemetry.state = Some(state);
                self.telemetry.notice = None;
            }
            Landed::Unsupported => {
                self.telemetry.unsupported = true;
                self.telemetry.state = None;
            }
            Landed::Dropped => self.telemetry.awaiting = true,
            Landed::Failed { writing, failure } => {
                self.telemetry.notice = Some(notice_of(&failure, writing, cx));
                if reread_after(&failure, writing) {
                    // The write may or may not have applied: read it again.
                    self.send_telemetry(ReadRequest::Telemetry, Asked::Read, cx);
                }
            }
            Landed::Ignored => {}
        }
        cx.notify();
    }

    /// General › the telemetry consent: the switch, what is and is not sent,
    /// gentle-ai's docs, and the notice of a failure.
    pub(super) fn telemetry_section(&self, cx: &mut Context<Self>) -> Div {
        let support = self
            .session
            .as_ref()
            .map(|session| session.read(cx).read_support(DesktopMethod::GetTelemetry));
        let (drawing, sentence) = {
            let text = |key: &'static str| language::text(cx, key);
            let drawing = shown(
                support,
                self.telemetry.unsupported,
                self.telemetry.state.as_ref(),
                &text,
            );
            let note = note_of(&drawing, &text);
            (drawing, note)
        };
        let pending = self.telemetry.pending.is_some();
        // A locked policy is drawn inert: it is not clickable, and it is dimmed.
        let selector = match &drawing {
            Shown::Reported(row) => Some(
                switch(
                    "usage-telemetry",
                    row.selected == Some(1),
                    cx.listener(|this, on: &bool, _, cx| this.set_telemetry(*on, cx)),
                )
                .disabled(row.locked),
            ),
            _ => None,
        };
        section(
            IconName::Activity,
            language::text(cx, "settings.general.telemetry.section"),
        )
        .child(setting(
            language::text(cx, "settings.general.telemetry.send_usage"),
            Some(language::text(cx, "settings.general.telemetry.note").into()),
            h_flex()
                .gap_2()
                .when(pending, |d| d.child(Spinner::new().xsmall()))
                .when_some(selector, |d, selector| d.child(selector)),
        ))
        .when_some(sentence, |d, text| d.child(note(Tone::Info, text)))
        .when_some(self.telemetry.notice.clone(), |d, notice| {
            d.child(div().pt_2().child(note(Tone::Danger, notice)))
        })
        .child(
            actions().mt_3().child(
                ActionButton::new("telemetry-docs")
                    .secondary()
                    .small()
                    .icon(Icon::new(IconName::ExternalLink))
                    .label(language::text(cx, "settings.general.telemetry.docs"))
                    .on_click(|_, _, cx| cx.open_url(DOCS)),
            ),
        )
    }
}

/// The sentence under the selector: the row's own, the update notice when
/// there is no selector, the hint to open a tab when there is none, or the
/// checking line while the tab decides.
fn note_of(shown: &Shown, text: &dyn Fn(&'static str) -> String) -> Option<String> {
    let key = match shown {
        Shown::Reported(row) => return row.note.clone(),
        Shown::NoTab => "settings.general.telemetry.open_a_tab",
        Shown::NeedsUpdate => "settings.general.telemetry.update_needed",
        Shown::Checking => "settings.general.shell.checking",
    };
    Some(text(key))
}

/// What a failed read or write says on the row.
fn notice_of(failure: &ReadFailure, writing: bool, cx: &App) -> String {
    failure
        .code()
        .and_then(|code| refusal_text(code, writing))
        .map_or_else(
            || failure.message(&ReadFailure::words(cx)),
            |key| language::text(cx, key),
        )
}

#[cfg(test)]
mod tests {
    use pi_rpc::desktop_rpc::{DesktopErrorCode, DesktopRecord, SCHEMA, Telemetry, decode_payload};
    use serde_json::{Value, json};

    use super::{
        Asked, Landed, Row, Shown, land, note_of, refusal_text, reread_after, row_of, shown,
    };
    use crate::features::session::{ReadFailure, ReadOutcome, ReadSupport};

    /// The text every sentence is drawn with in English.
    fn english() -> impl Fn(&'static str) -> String {
        let catalog = gentle_core::locale::Catalog::builtin();
        move |key| catalog.text("en", key).to_string()
    }

    /// Decode through the adapter's own parser, on the real wire shape.
    fn answer(data: Value) -> Telemetry {
        let line = json!({
            "schema": SCHEMA, "kind": "response", "requestId": "desktop-110", "ok": true, "data": data,
        })
        .to_string();
        match decode_payload(&line).unwrap() {
            DesktopRecord::Response(response) => response.telemetry().unwrap(),
            other => panic!("expected a response, got {other:?}"),
        }
    }

    /// The four rows of the derivation table, plus the exact sentence each one
    /// adds. Only `toggle` and `locked` decide; `source` and `reason` are
    /// repeated as they arrived, never interpreted.
    #[test]
    fn the_row_follows_toggle_and_locked_alone() {
        let row = |data| row_of(&answer(data), &english());
        assert_eq!(
            row(
                json!({"enabled": true, "source": "state", "reason": "enabled", "toggle": "on", "locked": false})
            ),
            Row {
                selected: Some(1),
                locked: false,
                note: None,
            }
        );
        assert_eq!(
            row(
                json!({"enabled": false, "source": "default", "reason": "enrollment_pending", "toggle": "on", "locked": false})
            ),
            Row {
                selected: Some(1),
                locked: false,
                note: Some("Sending starts after the first-run notice".to_string()),
            }
        );
        assert_eq!(
            row(
                json!({"enabled": false, "source": "state", "reason": "disabled", "toggle": "off", "locked": false})
            ),
            Row {
                selected: Some(0),
                locked: false,
                note: None,
            }
        );
        assert_eq!(
            row(
                json!({"enabled": false, "source": "DO_NOT_TRACK", "reason": "disabled", "toggle": "off", "locked": true})
            ),
            Row {
                selected: Some(0),
                locked: true,
                note: Some("Disabled by DO_NOT_TRACK".to_string()),
            },
            "the source is repeated as it arrived"
        );
        assert_eq!(
            row(
                json!({"enabled": false, "source": "state", "reason": "state_unavailable", "toggle": "unset", "locked": false})
            ),
            Row {
                selected: None,
                locked: false,
                note: Some("Not set up yet".to_string()),
            }
        );
    }

    /// A backend that does not advertise the methods shows the update notice
    /// and no selector at all; one still deciding shows the checking line, so
    /// the notice never flashes while the tab starts.
    #[test]
    fn an_unadvertised_backend_asks_for_an_update() {
        let text = english();
        assert_eq!(
            shown(Some(ReadSupport::Legacy), false, None, &text),
            Shown::NeedsUpdate
        );
        assert_eq!(
            shown(Some(ReadSupport::NotReady), false, None, &text),
            Shown::Checking,
            "a starting tab is not a decision"
        );
        let state = answer(
            json!({"enabled": false, "source": "state", "reason": "disabled", "toggle": "off", "locked": false}),
        );
        assert_eq!(
            shown(Some(ReadSupport::Rpc), false, Some(&state), &text),
            Shown::Reported(Row {
                selected: Some(0),
                locked: false,
                note: None,
            })
        );
        assert_eq!(
            shown(Some(ReadSupport::NotReady), false, Some(&state), &text),
            Shown::Reported(Row {
                selected: Some(0),
                locked: false,
                note: None,
            }),
            "the last real state stays while the tab restarts"
        );
        let update = shown(Some(ReadSupport::Rpc), true, None, &text);
        assert_eq!(
            update,
            Shown::NeedsUpdate,
            "a server that refused an advertised method is not asked again"
        );
        assert_eq!(
            note_of(&update, &text),
            Some("Gentle Shell needs an update to control this.".to_string())
        );
        assert_eq!(
            note_of(&Shown::Checking, &text),
            Some("Checking…".to_string())
        );
    }

    /// With no agent tab there is nobody to ask: the note stays, a hint asks
    /// for a tab, and no selector is offered, because there is no policy to
    /// select.
    #[test]
    fn no_agent_tab_asks_for_one() {
        let text = english();
        let drawing = shown(None, false, None, &text);
        assert_eq!(
            drawing,
            Shown::NoTab,
            "no tab is its own case, not a backend without the methods"
        );
        assert_eq!(
            note_of(&drawing, &text),
            Some("Open an agent tab to see or change this.".to_string())
        );
        assert!(
            !matches!(drawing, Shown::Reported(_)),
            "no selector: there is no policy to select"
        );
        // A starting tab is not the same case, and neither is a backend
        // without the methods.
        assert_eq!(
            shown(Some(ReadSupport::NotReady), false, None, &text),
            Shown::Checking
        );
        assert_eq!(
            shown(Some(ReadSupport::Legacy), false, None, &text),
            Shown::NeedsUpdate
        );
    }

    /// The row shows the state the answer returned, never the option that was
    /// clicked: the request's `enabled` is no input of the row at all.
    #[test]
    fn the_answer_decides_the_row() {
        let answered = answer(
            json!({"enabled": false, "source": "state", "reason": "disabled", "toggle": "off", "locked": false}),
        );
        assert_eq!(
            land(Asked::Write(true), ReadOutcome::Telemetry(answered.clone())),
            Landed::State(answered.clone())
        );
        assert_eq!(
            shown(Some(ReadSupport::Rpc), false, Some(&answered), &english()),
            Shown::Reported(Row {
                selected: Some(0),
                locked: false,
                note: None,
            }),
            "Off, although On was clicked"
        );
    }

    /// Each typed `telemetry_*` refusal is said in its own words, and a
    /// failure carries no state: the one already shown stays.
    #[test]
    fn typed_refusals_are_notices_and_keep_the_state() {
        let before = answer(
            json!({"enabled": true, "source": "state", "reason": "enabled", "toggle": "on", "locked": false}),
        );
        for (code, asked, key) in [
            (
                DesktopErrorCode::TelemetryBinaryMissing,
                Asked::Read,
                "settings.general.telemetry.binary_missing",
            ),
            (
                DesktopErrorCode::TelemetryTimeout,
                Asked::Read,
                "settings.general.telemetry.timeout",
            ),
            (
                DesktopErrorCode::TelemetryCommandFailed,
                Asked::Write(true),
                "settings.general.telemetry.command_failed",
            ),
            (
                DesktopErrorCode::TelemetryOutputInvalid,
                Asked::Read,
                "settings.general.telemetry.output_invalid",
            ),
            (
                DesktopErrorCode::TelemetryPolicyUnsupported,
                Asked::Read,
                "settings.general.telemetry.policy_unsupported",
            ),
        ] {
            let writing = matches!(asked, Asked::Write(_));
            let failure = ReadFailure::Refused {
                code: Some(code),
                message: format!("fixed {} message", code.as_str()),
            };
            assert_eq!(
                land(asked, ReadOutcome::Failed(failure.clone())),
                Landed::Failed { writing, failure },
                "{code}"
            );
            assert_eq!(refusal_text(code, writing), Some(key), "{code}");
            assert_eq!(
                shown(Some(ReadSupport::Rpc), false, Some(&before), &english()),
                Shown::Reported(Row {
                    selected: Some(1),
                    locked: false,
                    note: None,
                }),
                "{code} keeps the state that was shown"
            );
        }
        // A generic failure keeps the read's own words: no telemetry code, no
        // telemetry sentence.
        assert_eq!(refusal_text(DesktopErrorCode::InternalError, false), None);
    }

    /// A write that timed out may or may not have applied: it says so, and the
    /// policy is read again. A timeout on a read just says it timed out.
    #[test]
    fn a_write_that_timed_out_is_read_again() {
        let failure = ReadFailure::Refused {
            code: Some(DesktopErrorCode::TelemetryTimeout),
            message: "fixed telemetry_timeout message".to_string(),
        };
        assert_eq!(
            refusal_text(DesktopErrorCode::TelemetryTimeout, true),
            Some("settings.general.telemetry.timeout_write")
        );
        assert_eq!(
            refusal_text(DesktopErrorCode::TelemetryTimeout, false),
            Some("settings.general.telemetry.timeout")
        );
        assert!(reread_after(&failure, true));
        assert!(!reread_after(&failure, false));
        assert!(!reread_after(&ReadFailure::Timeout, true));
    }

    /// A backend that was replaced, or one that refused a method it
    /// advertised, never turns into a made-up state.
    #[test]
    fn a_dropped_or_refused_read_is_not_a_state() {
        assert_eq!(
            land(Asked::Read, ReadOutcome::Failed(ReadFailure::Dropped)),
            Landed::Dropped
        );
        assert_eq!(
            land(Asked::Read, ReadOutcome::Failed(ReadFailure::Unsupported)),
            Landed::Unsupported
        );
        assert_eq!(
            land(Asked::Read, ReadOutcome::Failed(ReadFailure::NotOffered)),
            Landed::Unsupported
        );
    }

    /// `telemetry_changed` carries exactly the `get_telemetry` payload, so the
    /// row is re-rendered from it.
    #[test]
    fn a_pushed_change_re_renders_the_row() {
        let line = json!({
            "schema": SCHEMA, "kind": "event", "seq": 4, "event": "telemetry_changed",
            "data": {"enabled": true, "source": "state", "reason": "enabled", "toggle": "on", "locked": false},
        })
        .to_string();
        let DesktopRecord::Event(event) = decode_payload(&line).unwrap() else {
            panic!("an event");
        };
        let pushed = event.telemetry_changed().unwrap();
        assert_eq!(
            row_of(&pushed, &english()),
            Row {
                selected: Some(1),
                locked: false,
                note: None,
            }
        );
    }
}
