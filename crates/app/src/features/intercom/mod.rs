//! Pairing this machine with another for Gentle Shell's LAN intercom: one
//! dialog with two paths (show a code, or type the other machine's code), the
//! three words both owners compare, and the outcomes. The step machine lives
//! in `gentle_core::intercom`; the RPC slice in
//! `session/state/desktop/intercom.rs`; this feature owns the view and its
//! text.

use gentle_core::intercom::{FormError, Outcome, OutcomeKind, Termination};

use crate::shared::language;

mod view;
pub use view::IntercomView;

/// What the dialog asks the window to do.
pub enum IntercomEvent {
    /// Close the screen (the ✕, a backdrop click, a result or ended Close).
    Close,
}

pub(crate) fn outcome_title(cx: &gpui_kit::App, kind: OutcomeKind) -> String {
    language::text(
        cx,
        match kind {
            OutcomeKind::Linked => "intercom.outcome.linked",
            OutcomeKind::Rejected => "intercom.outcome.rejected",
            OutcomeKind::Expired => "intercom.outcome.expired",
            OutcomeKind::Failed => "intercom.outcome.failed",
        },
    )
}

pub(crate) fn outcome_message(cx: &gpui_kit::App, outcome: &Outcome) -> String {
    if let Some(message) = outcome
        .message
        .as_ref()
        .filter(|message| !message.trim().is_empty())
    {
        return message.clone();
    }
    language::text(
        cx,
        match outcome.kind {
            OutcomeKind::Linked => "intercom.outcome.fallback.linked",
            OutcomeKind::Rejected => "intercom.outcome.fallback.rejected",
            OutcomeKind::Expired => "intercom.outcome.fallback.expired",
            OutcomeKind::Failed => "intercom.outcome.fallback.failed",
        },
    )
}

fn states_outcome(kind: OutcomeKind, message: &str) -> bool {
    let message = message.to_lowercase();
    match kind {
        OutcomeKind::Linked => {
            message.contains("linked")
                || message.contains("vinculad")
                || message.contains("vínculo")
                || message.contains("vinculo")
        }
        OutcomeKind::Rejected => message.contains("rejected") || message.contains("rechazad"),
        OutcomeKind::Expired => message.contains("expired") || message.contains("expir"),
        OutcomeKind::Failed => message.contains("failed") || message.contains("fall"),
    }
}

pub(crate) fn outcome_notice(cx: &gpui_kit::App, outcome: &Outcome) -> String {
    let message = outcome_message(cx, outcome);
    if states_outcome(outcome.kind, &message) {
        message
    } else {
        format!("{}: {}", outcome_title(cx, outcome.kind), message)
    }
}

pub(crate) fn form_error_text(cx: &gpui_kit::App, error: &FormError) -> String {
    match error {
        FormError::AddressMissing => language::text(cx, "intercom.error.address_missing"),
        FormError::AddressInvalid => language::text(cx, "intercom.error.address_invalid"),
        FormError::PortInvalid => language::text(cx, "intercom.error.port_invalid"),
        FormError::CodeMissing => language::text(cx, "intercom.error.code_missing"),
        FormError::CodeTooLong => language::text(cx, "intercom.error.code_too_long"),
        FormError::NameTooLong => language::text(cx, "intercom.error.name_too_long"),
        FormError::LinkWaiting => language::text(cx, "intercom.error.link_waiting"),
        FormError::Server(message) => message.clone(),
    }
}

pub(crate) fn termination_text(cx: &gpui_kit::App, reason: Termination) -> String {
    language::text(
        cx,
        match reason {
            Termination::SessionEnded => "intercom.ended.session_ended",
            Termination::TabClosed => "intercom.ended.tab_closed",
        },
    )
}

pub(crate) fn timeout_text(cx: &gpui_kit::App) -> String {
    language::text(cx, "intercom.error.timeout")
}

pub(crate) fn not_handled_text(cx: &gpui_kit::App) -> String {
    language::text(cx, "intercom.error.not_handled")
}
