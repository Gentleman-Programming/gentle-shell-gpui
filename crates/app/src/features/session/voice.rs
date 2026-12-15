//! The composer's dictation toggle: the mic button's and keybinding's
//! actions, the install confirmation's answer, Esc's cancel, the send-while-
//! recording cut and the error codes' notices. The recording/install rules
//! live in `gentle_core::voice` (pure, tested); the RPC state in
//! `state::desktop::voice`; the draft's provisional region and the paste
//! path in `submit`. Only a send the user asked for while recording
//! auto-submits, and only the recognized text they saw.
//!
//! On this machine's GPU engine (`ComposerEngine::HostGpu`) the same
//! actions run the app's own take (`features::dictation`, this tab's
//! [`SessionView::dictation_inbox`]) instead of the Shell's `voice_*`, and
//! what the take tells the tab is fed to the same machine as contract
//! snapshots (`gentle_core::voice`'s `host_*` rules).

use gentle_core::attachments::{self, needs_lead};
use gentle_core::dictation::{ShortcutAct, ShortcutMode, Take};
use gentle_core::voice::{
    ComposerEngine, HostFailure, VoiceError, host_error, host_installed, host_snapshot, host_text,
};
use gpui_kit::*;

use super::state::desktop::voice::HostAction;
use super::{CONTEXT, SessionEvent, SessionView, ToggleVoice};
use crate::features::dictation::{self, ComposerTake, TakeProblem, TakeShown, Taker};
use crate::shared::ui;

/// The draft region voice owns while recording, in UTF-8 byte offsets:
/// where the live partial sits, how long it is, and the exact text last
/// written — a user edit inside it detaches the tracking, never clobbered.
#[derive(Debug)]
pub(super) struct Provisional {
    pub start: usize,
    pub len: usize,
    pub text: String,
}

impl SessionView {
    /// `ctrl-shift-space` (or the keys the keymap binds): the mic toggle,
    /// only while the composer has the keyboard (any other focus keeps the
    /// keys for itself). In Hold (Configuration › Dictation), the press
    /// starts and letting go stops ([`Self::voice_key_up`]); the keys the
    /// system repeats while held do nothing.
    pub(super) fn on_toggle_voice(
        &mut self,
        _: &ToggleVoice,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.composer_focused {
            cx.propagate();
            return;
        }
        if dictation::shortcut::current(cx) == ShortcutMode::Toggle {
            self.toggle_voice(cx);
            return;
        }
        self.host_voice_refresh(cx);
        let phase = self.desktop.voice().machine().phase();
        let now = cx.background_executor().now();
        match self
            .live
            .dictation_keys
            .down(ShortcutMode::Hold, phase, now)
        {
            ShortcutAct::Start | ShortcutAct::Stop => self.toggle_voice(cx),
            ShortcutAct::Nothing => {}
        }
        cx.notify();
    }

    /// A key came up: in Hold, the voice toggle's key let go after it was
    /// held past a tap stops the recording, on either engine (or as soon
    /// as the Shell accepts the start on its way).
    pub(super) fn voice_key_up(&mut self, event: &KeyUpEvent, cx: &mut Context<Self>) {
        if !self.live.dictation_keys.pressed()
            || !ui::releases_action(&ToggleVoice, Some(CONTEXT), &event.keystroke.key, cx)
        {
            return;
        }
        let now = cx.background_executor().now();
        if self.live.dictation_keys.up(now) == ShortcutAct::Stop && self.desktop.voice_release() {
            self.sync_voice(cx);
        }
        cx.notify();
    }

    /// The composer lost the keyboard, so the voice toggle's keys come up
    /// where it can't see them: in Hold, a recording they still hold stops
    /// as letting go would stop it (one a tap left running goes on), and
    /// the next press counts as one.
    pub(super) fn voice_keys_lost(&mut self, cx: &mut Context<Self>) {
        let keys = &self.live.dictation_keys;
        if keys.pressed() && keys.holding() && self.desktop.voice_release() {
            self.sync_voice(cx);
        }
        self.live.dictation_keys.reset();
    }

    /// The bubble's Stop: stop and transcribe the recording, whichever
    /// engine records it (a take started without the voice toggle stops
    /// on its own).
    pub(super) fn bubble_stop(&mut self, cx: &mut Context<Self>) {
        if self.desktop.voice_stop() {
            self.sync_voice(cx);
        } else {
            dictation::stop(cx);
        }
        cx.notify();
    }

    /// The bubble's Cancel: drop the recording (its provisional text
    /// leaves; the draft stays), or this tab's take awaiting its text.
    pub(super) fn bubble_cancel(&mut self, cx: &mut Context<Self>) {
        if !self.voice_escape(cx) {
            self.dictation_escape(cx);
        }
    }

    /// The mic toggle: start when idle, stop and transcribe when the mic is
    /// open, the install confirmation on first use.
    pub(super) fn toggle_voice(&mut self, cx: &mut Context<Self>) {
        // The GPU engine's word is read now: whether a model is there, and
        // where this tab's take is.
        self.host_voice_refresh(cx);
        if self.desktop.voice_toggle() {
            self.sync_voice(cx);
        }
        cx.notify();
    }

    /// The human approved the ~670 MB local download. On the GPU engine the
    /// card's button opens Configuration › Dictation, where this machine's
    /// models are downloaded.
    pub(super) fn confirm_voice_install(&mut self, cx: &mut Context<Self>) {
        let host = self.desktop.voice().engine() == ComposerEngine::HostGpu;
        let confirming = self.desktop.voice().confirming();
        if self.desktop.voice_confirm_install() {
            self.sync_voice(cx);
        } else if host && confirming {
            cx.emit(SessionEvent::OpenDictation);
        }
        cx.notify();
    }

    /// Configuration › Dictation chose another engine for the mic: what the
    /// other one was doing in this tab stops (its take, its provisional
    /// text), and the new one's word is read.
    pub(super) fn voice_engine_changed(&mut self, cx: &mut Context<Self>) {
        let engine = dictation::engine::current(cx);
        let was_host = self.desktop.voice().engine() == ComposerEngine::HostGpu;
        if !self.desktop.voice_set_engine(engine) {
            return;
        }
        if was_host {
            dictation::cancel_take(cx.entity_id(), cx);
        }
        self.voice_send_pending = false;
        if self.voice_provisional.is_some() {
            self.in_window(cx, |this, window, cx| {
                this.voice_remove_provisional(window, cx);
            });
        }
        self.sync_voice(cx);
        cx.notify();
    }

    /// Whether this machine's dictation can transcribe: its chosen model is
    /// downloaded. Before the server said, it is taken as able: a start
    /// then says whether the server is there.
    fn host_voice_installed(cx: &App) -> bool {
        dictation::get(cx)
            .and_then(|dictation| dictation.status())
            .is_none_or(|status| {
                host_installed(status.settings.model.as_deref(), &status.installed)
            })
    }

    /// This tab's GPU take as the step the contract's snapshot reads.
    fn host_voice_take(&self, cx: &Context<Self>) -> Take {
        match self.dictation_take(cx) {
            None => Take::Idle,
            Some(TakeShown::Recording { .. }) => Take::Recording,
            Some(TakeShown::Transcribing) => Take::Transcribing(0),
        }
    }

    /// On the GPU engine, reconcile the machine with how this tab's take
    /// and this machine's model stand now. Nothing on the Shell's engine.
    fn host_voice_refresh(&mut self, cx: &mut Context<Self>) {
        if self.desktop.voice().engine() != ComposerEngine::HostGpu {
            return;
        }
        let snapshot = host_snapshot(
            self.host_voice_take(cx),
            Self::host_voice_installed(cx),
            None,
        );
        let _ = self.desktop.voice_host_status(snapshot, None);
    }

    /// Run the GPU engine's action the toggle, Esc or a send queued: start
    /// this tab's take (one for the whole app), stop it so its audio is
    /// transcribed, or drop it.
    pub(super) fn run_host_voice(&mut self, action: HostAction, cx: &mut Context<Self>) {
        let view = cx.entity_id();
        match action {
            HostAction::Start => {
                if dictation::get(cx).is_some_and(|d| d.busy_elsewhere(view)) {
                    let applied = self
                        .desktop
                        .voice_host_refused(VoiceError::AlreadyRecording);
                    self.apply_voice(applied, cx);
                    return;
                }
                let deliver = self.dictation_inbox(cx);
                // A server that isn't there tells the take's owner (the
                // inbox), as every other failure does.
                if dictation::start(view, Taker::Composer(deliver), cx) {
                    self.desktop.voice_host_accepted(HostAction::Start);
                    let snapshot =
                        host_snapshot(Take::Recording, Self::host_voice_installed(cx), None);
                    let applied = self.desktop.voice_host_status(snapshot, None);
                    self.apply_voice(applied, cx);
                }
            }
            HostAction::Stop => {
                if matches!(self.dictation_take(cx), Some(TakeShown::Recording { .. })) {
                    self.desktop.voice_host_accepted(HostAction::Stop);
                    dictation::stop(cx);
                } else {
                    self.host_voice_refresh(cx);
                }
            }
            HostAction::Cancel => {
                dictation::cancel_take(view, cx);
                self.desktop.voice_host_accepted(HostAction::Cancel);
            }
        }
        cx.notify();
    }

    /// What this tab's GPU take told it, as the contract's snapshot: its
    /// audio on its way, its text (the one-shot transcript, spaced from the
    /// word before the cursor), or why it ended without one (a closed code;
    /// the toast says it, so the bubble's own card goes).
    pub(super) fn host_voice_told(&mut self, outcome: ComposerTake, cx: &mut Context<Self>) {
        if self.desktop.voice().engine() != ComposerEngine::HostGpu {
            return;
        }
        let installed = Self::host_voice_installed(cx);
        let (take, transcript, error) = match outcome {
            ComposerTake::Transcribing => (Take::Transcribing(0), None, None),
            ComposerTake::Text(text) => match host_text(&text) {
                Ok(mut transcript) => {
                    transcript.text = format!(
                        "{}{}",
                        self.dictation_lead(&transcript.text, cx),
                        transcript.text
                    );
                    (Take::Idle, Some(transcript), None)
                }
                Err(code) => (Take::Idle, None, Some(code)),
            },
            ComposerTake::Failed(problem) => {
                dictation::dismiss_problem(cx.entity_id(), cx);
                let failure = host_failure(&problem);
                (Take::Idle, None, Some(host_error(failure, installed)))
            }
        };
        let snapshot = host_snapshot(take, installed, error);
        let applied = self.desktop.voice_host_status(snapshot, transcript);
        self.apply_voice(applied, cx);
    }

    /// The space dictated `text` needs before it, spaced from the word
    /// before the cursor; none for a text long enough to become a paste
    /// chip, which spaces itself.
    fn dictation_lead(&self, text: &str, cx: &App) -> &'static str {
        if attachments::is_long_paste(text) {
            return "";
        }
        let state = self.composer.read(cx);
        let value = state.value();
        let before = value[..state.cursor().min(value.len())].chars().next_back();
        if needs_lead(before) { " " } else { "" }
    }

    /// The human declined the download: nothing is sent.
    pub(super) fn dismiss_voice_install(&mut self, cx: &mut Context<Self>) {
        self.desktop.voice_dismiss_install();
        cx.notify();
    }

    /// Discard the recording without transcribing.
    pub(super) fn cancel_voice(&mut self, cx: &mut Context<Self>) {
        if self.desktop.voice_cancel() {
            self.sync_voice(cx);
        }
        cx.notify();
    }

    /// Esc while the mic is opening or open: the recording closes before
    /// anything else Esc would stop (the abort chain's close step). The
    /// provisional region leaves with it; the user's draft stays.
    pub(super) fn voice_escape(&mut self, cx: &mut Context<Self>) -> bool {
        if self.desktop.voice().recording() {
            self.voice_send_pending = false;
            self.in_window(cx, |this, window, cx| {
                this.voice_remove_provisional(window, cx);
            });
            self.cancel_voice(cx);
            true
        } else {
            false
        }
    }

    /// Enter or send while recording: cut the transcription; its final text
    /// commits over the provisional region and submits once. A second send
    /// while the cut is awaiting its transcript starts nothing.
    pub(super) fn voice_send_cut(&mut self, cx: &mut Context<Self>) {
        if self.desktop.voice_stop() {
            self.voice_send_pending = true;
            self.sync_voice(cx);
        }
        cx.notify();
    }

    /// The backend or conversation was replaced: voice owns nothing any
    /// more. The tracking detaches and any recognized text stays in the
    /// draft as plain text — never clobbered on a reset.
    pub(super) fn voice_detach(&mut self) {
        self.voice_provisional = None;
        self.voice_send_pending = false;
    }

    /// A composer change: if the provisional region no longer holds exactly
    /// the text voice wrote (a user edit inside it, or before it shifting
    /// the offsets), detach the tracking and leave the text as-is. Voice's
    /// own writes are guarded by `voice_writing`.
    pub(super) fn voice_provisional_check(&mut self, cx: &App) {
        if self.voice_writing {
            return;
        }
        let Some(provisional) = &self.voice_provisional else {
            return;
        };
        let value = self.composer.read(cx).value();
        let end = provisional.start + provisional.len;
        if value.get(provisional.start..end) != Some(provisional.text.as_str()) {
            self.voice_provisional = None;
        }
    }
}

/// A failed GPU take's problem without its free-text reason.
fn host_failure(problem: &TakeProblem) -> HostFailure {
    match problem {
        TakeProblem::NoMicrophone => HostFailure::NoMicrophone,
        TakeProblem::Denied => HostFailure::Denied,
        TakeProblem::MicFailed(_) | TakeProblem::UnsupportedFormat(_) => HostFailure::MicFailed,
        TakeProblem::NotSent => HostFailure::NotSent,
        TakeProblem::Refused(_) => HostFailure::Refused,
        TakeProblem::NothingHeard => HostFailure::NothingHeard,
        TakeProblem::NothingRecognized => HostFailure::NothingRecognized,
    }
}

/// The notice a voice error code is shown with: one locale key per code,
/// never the server's raw message.
pub(super) fn error_key(code: VoiceError) -> &'static str {
    match code {
        VoiceError::InvalidRequest => "session.voice.error.invalid_request",
        VoiceError::VoiceUnavailable => "session.voice.error.voice_unavailable",
        VoiceError::NotInstalled => "session.voice.error.not_installed",
        VoiceError::AlreadyInstalled => "session.voice.error.already_installed",
        VoiceError::AlreadyInstalling => "session.voice.error.already_installing",
        VoiceError::AlreadyRecording => "session.voice.error.already_recording",
        VoiceError::NotRecording => "session.voice.error.not_recording",
        VoiceError::CaptureFailed => "session.voice.error.capture_failed",
        VoiceError::NoSpeech => "session.voice.error.no_speech",
        VoiceError::DecodeFailed => "session.voice.error.decode_failed",
        VoiceError::InstallFailed => "session.voice.error.install_failed",
    }
}
