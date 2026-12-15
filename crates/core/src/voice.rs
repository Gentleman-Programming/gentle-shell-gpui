//! Voice dictation state for the composer's mic toggle
//! (odd/tasks/voice-dictation.md). Pure: the app feeds it the accepted
//! `voice_*` responses and the backend's `voice_status` / `voice_update`
//! snapshots; no audio, no processes, no clock. The contract is async:
//! `voice_start` / `voice_stop` answer immediately, and the recording state,
//! failures and the one-shot transcript arrive as status snapshots, so a
//! recording-limit auto-stop collects its transcript the same way a manual
//! stop does.

use std::fmt;

use serde_json::Value;

use crate::dictation::Take;

/// Every documented voice error code, on responses and in the status
/// `error` field. Codes only, never raw messages: a code outside this set is
/// a server change and is refused instead of shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceError {
    /// The request itself was malformed.
    InvalidRequest,
    /// Voice capture is not available on this platform or backend.
    VoiceUnavailable,
    /// The local model is not installed.
    NotInstalled,
    /// The local model is already installed.
    AlreadyInstalled,
    /// A model download is already running.
    AlreadyInstalling,
    /// A recording session is already open.
    AlreadyRecording,
    /// No recording session is open to stop.
    NotRecording,
    /// The microphone could not be opened or read.
    CaptureFailed,
    /// The recording held no speech.
    NoSpeech,
    /// The local decode failed.
    DecodeFailed,
    /// The model download failed; status-only, never a response error.
    InstallFailed,
}

impl VoiceError {
    /// Every code the contract speaks.
    pub const ALL: [Self; 11] = [
        Self::InvalidRequest,
        Self::VoiceUnavailable,
        Self::NotInstalled,
        Self::AlreadyInstalled,
        Self::AlreadyInstalling,
        Self::AlreadyRecording,
        Self::NotRecording,
        Self::CaptureFailed,
        Self::NoSpeech,
        Self::DecodeFailed,
        Self::InstallFailed,
    ];

    /// The wire code.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidRequest => "invalid_request",
            Self::VoiceUnavailable => "voice_unavailable",
            Self::NotInstalled => "not_installed",
            Self::AlreadyInstalled => "already_installed",
            Self::AlreadyInstalling => "already_installing",
            Self::AlreadyRecording => "already_recording",
            Self::NotRecording => "not_recording",
            Self::CaptureFailed => "capture_failed",
            Self::NoSpeech => "no_speech",
            Self::DecodeFailed => "decode_failed",
            Self::InstallFailed => "install_failed",
        }
    }

    /// Parse a wire code; anything outside the documented set is `None`.
    pub fn parse(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|error| error.as_str() == code)
    }
}

impl fmt::Display for VoiceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// The model download's byte progress, as the status reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VoiceDownload {
    pub done_bytes: u64,
    pub total_bytes: u64,
}

/// A finished decode's text, delivered exactly once per recording.
/// `truncated` marks text the pipeline cut at its length limit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceTranscript {
    pub text: String,
    pub truncated: bool,
}

/// One `voice_status` answer or `voice_update` payload: the backend's actual
/// state, never an echo of a request. `error` is a code, never a raw message.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VoiceSnapshot {
    pub installed: bool,
    pub installing: bool,
    pub download: Option<VoiceDownload>,
    pub recording: bool,
    pub transcribing: bool,
    pub error: Option<VoiceError>,
}

/// The composer mic's state. `Starting` covers the async gap between an
/// accepted `voice_start` and the microphone opening; the UI shows it as
/// recording intent, and only a snapshot moves it on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VoicePhase {
    #[default]
    Idle,
    Starting,
    Recording,
    Transcribing,
}

/// The recording/install state machine. Accepted responses move it
/// optimistically; [`VoiceMachine::apply_status`] reconciles it with the
/// backend, which owns the truth (including the recording-limit auto-stop).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VoiceMachine {
    phase: VoicePhase,
    installed: bool,
    installing: bool,
    download: Option<VoiceDownload>,
    error: Option<VoiceError>,
    transcript: Option<VoiceTranscript>,
    /// The live recognized text while the mic is open: replaced by each
    /// partial, cleared on every exit from recording. Never the draft.
    partial: Option<String>,
}

impl VoiceMachine {
    /// The mic's state.
    pub fn phase(&self) -> VoicePhase {
        self.phase
    }

    /// Whether the local model is installed, as last reported.
    pub fn installed(&self) -> bool {
        self.installed
    }

    /// Whether a model download is running, as last reported.
    pub fn installing(&self) -> bool {
        self.installing
    }

    /// The download's byte progress, when one is running.
    pub fn download(&self) -> Option<VoiceDownload> {
        self.download
    }

    /// The last reported error code, cleared by the next accepted action or
    /// error-free snapshot.
    pub fn error(&self) -> Option<VoiceError> {
        self.error
    }

    /// `voice_start` answered `{ ok: true }`: the session starts in the
    /// background. Only from idle; a second start is refused.
    pub fn start_accepted(&mut self) -> bool {
        if self.phase != VoicePhase::Idle {
            return false;
        }
        self.phase = VoicePhase::Starting;
        self.error = None;
        true
    }

    /// `voice_stop` answered `{ ok: true }`: the worker stops and decodes.
    /// Valid while the mic is opening or open; the transcript arrives later
    /// through [`Self::apply_status`].
    pub fn stop_accepted(&mut self) -> bool {
        if !matches!(self.phase, VoicePhase::Starting | VoicePhase::Recording) {
            return false;
        }
        self.phase = VoicePhase::Transcribing;
        self.error = None;
        self.partial = None;
        true
    }

    /// `voice_cancel` answered `{ ok: true }`: audio discarded without
    /// transcribing. Ok from every phase, including idle.
    pub fn cancel_accepted(&mut self) -> bool {
        self.phase = VoicePhase::Idle;
        self.error = None;
        self.partial = None;
        true
    }

    /// `voice_install` answered `{ started: true }`: the pinned download
    /// runs in the background. Refused while installed or installing.
    pub fn install_accepted(&mut self) -> bool {
        if self.installed || self.installing {
            return false;
        }
        self.installing = true;
        self.download = None;
        self.error = None;
        true
    }

    /// A synchronous refusal of the last action (`not_installed`,
    /// `already_recording`, …): nothing moved, the code is shown.
    pub fn refused(&mut self, code: VoiceError) {
        self.error = Some(code);
    }

    /// Apply a `voice_status` answer or `voice_update` payload, with the
    /// one-shot transcript when the event carries one. The snapshot is
    /// authoritative: it drives the recording-limit auto-stop
    /// (recording → transcribing → idle + transcript) and recovers a
    /// reconnect mid-decode. An idle, error-free snapshot while `Starting`
    /// keeps `Starting`: the mic has not opened yet, and a failed start
    /// always carries an error code.
    pub fn apply_status(&mut self, snapshot: VoiceSnapshot, transcript: Option<VoiceTranscript>) {
        self.installed = snapshot.installed;
        self.installing = snapshot.installing;
        self.download = snapshot.download;
        self.error = snapshot.error;
        self.phase = if snapshot.recording {
            VoicePhase::Recording
        } else if snapshot.transcribing {
            VoicePhase::Transcribing
        } else if snapshot.error.is_some() {
            VoicePhase::Idle
        } else if self.phase == VoicePhase::Starting {
            VoicePhase::Starting
        } else {
            VoicePhase::Idle
        };
        if transcript.is_some() {
            self.transcript = transcript;
        }
        // The live text only lives while the mic is open: every exit from
        // recording (stop, cancel, finish, failure) clears it.
        if self.phase != VoicePhase::Recording {
            self.partial = None;
        }
    }

    /// Take the delivered transcript, once: the composer inserts it and the
    /// machine forgets it, so a later snapshot never re-inserts it.
    pub fn take_transcript(&mut self) -> Option<VoiceTranscript> {
        self.transcript.take()
    }

    /// The live recognized text so far, while recording: the composer's
    /// quiet line above the input shows it, replaced by each partial.
    pub fn partial(&self) -> Option<&str> {
        self.partial.as_deref()
    }

    /// A live partial from the worker: the full recognized text so far,
    /// replacing the previous one. Only while recording; any other phase
    /// ignores it, and every exit from recording clears it.
    pub fn apply_partial(&mut self, text: String) {
        if self.phase == VoicePhase::Recording {
            self.partial = Some(text);
        }
    }
}

/// Key of the app's `settings.json` that holds which engine the composer's
/// mic uses ([`ComposerEngine`]).
pub const COMPOSER_ENGINE_SETTINGS_KEY: &str = "dictationComposerEngine";

/// What turns the composer's voice into text. The mic, its key, the
/// provisional draft and the [`VoiceMachine`] are the same for both; only
/// where the audio goes differs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ComposerEngine {
    /// Gentle Shell's own voice (`voice_*` over the tab's channel): it
    /// records and transcribes on the CPU with its local model.
    #[default]
    Shell,
    /// This machine's `gentle-shell-server`: the app records and the
    /// server's dictation (transcribe.cpp, on the GPU when it has one)
    /// transcribes with the model chosen in Configuration › Dictation.
    HostGpu,
}

impl ComposerEngine {
    pub const ALL: [Self; 2] = [Self::Shell, Self::HostGpu];

    /// Its name in `settings.json`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Shell => "shell",
            Self::HostGpu => "host-gpu",
        }
    }

    /// The saved value: anything but `host-gpu` reads as the Shell, so a
    /// missing or unknown value never changes what the mic does.
    pub fn from_json(value: &Value) -> Self {
        match value.as_str() {
            Some("host-gpu") => Self::HostGpu,
            _ => Self::Shell,
        }
    }

    pub fn to_json(self) -> Value {
        Value::from(self.as_str())
    }
}

/// Why a take on this machine's server ended without text, without the
/// free-text reason it may carry: only [`host_error`] reads it, and only
/// its closed code reaches the composer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostFailure {
    /// The system has no microphone.
    NoMicrophone,
    /// The system refused the microphone.
    Denied,
    /// The microphone failed.
    MicFailed,
    /// This machine's server isn't connected (or went).
    NotSent,
    /// The server refused the take, or could not transcribe it.
    Refused,
    /// It was stopped before the microphone heard anything.
    NothingHeard,
    /// It was transcribed, but no words were recognized.
    NothingRecognized,
}

/// Whether this machine's dictation can transcribe: the model chosen there
/// (`active`) is among the downloaded ones.
pub fn host_installed(active: Option<&str>, installed: &[String]) -> bool {
    active.is_some_and(|active| installed.iter().any(|id| id == active))
}

/// A take on this machine's server as the contract's snapshot: recording
/// while the app's microphone is open, transcribing while the request is
/// in flight. The host's models are downloaded in Configuration, never
/// from the composer, so nothing installs here.
pub fn host_snapshot(take: Take, installed: bool, error: Option<VoiceError>) -> VoiceSnapshot {
    VoiceSnapshot {
        installed,
        installing: false,
        download: None,
        recording: take == Take::Recording,
        transcribing: matches!(take, Take::Transcribing(_)),
        error,
    }
}

/// The server's text for a take as the one-shot transcript (never cut: the
/// take's own limit stops the recording instead); blank text is
/// [`VoiceError::NoSpeech`].
pub fn host_text(text: &str) -> Result<VoiceTranscript, VoiceError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(VoiceError::NoSpeech);
    }
    Ok(VoiceTranscript {
        text: text.to_string(),
        truncated: false,
    })
}

/// The closed code a failed host take shows. A refusal is the missing
/// model while the chosen one isn't downloaded (`installed`), else a
/// failed decode.
pub fn host_error(failure: HostFailure, installed: bool) -> VoiceError {
    match failure {
        HostFailure::NoMicrophone | HostFailure::Denied | HostFailure::MicFailed => {
            VoiceError::CaptureFailed
        }
        HostFailure::NotSent => VoiceError::VoiceUnavailable,
        HostFailure::Refused if !installed => VoiceError::NotInstalled,
        HostFailure::Refused => VoiceError::DecodeFailed,
        HostFailure::NothingHeard | HostFailure::NothingRecognized => VoiceError::NoSpeech,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recording() -> VoiceSnapshot {
        VoiceSnapshot {
            installed: true,
            recording: true,
            ..VoiceSnapshot::default()
        }
    }

    fn transcribing() -> VoiceSnapshot {
        VoiceSnapshot {
            installed: true,
            transcribing: true,
            ..VoiceSnapshot::default()
        }
    }

    fn idle() -> VoiceSnapshot {
        VoiceSnapshot {
            installed: true,
            ..VoiceSnapshot::default()
        }
    }

    fn transcript(text: &str) -> VoiceTranscript {
        VoiceTranscript {
            text: text.into(),
            truncated: false,
        }
    }

    #[test]
    fn error_codes_round_trip_the_closed_vocabulary() {
        assert_eq!(VoiceError::ALL.len(), 11);
        for code in VoiceError::ALL {
            assert_eq!(VoiceError::parse(code.as_str()), Some(code));
            assert_eq!(code.to_string(), code.as_str());
        }
        // Raw messages and unknown codes never cross as codes.
        for bogus in [
            "",
            "no mic",
            "error: C:\\Users\\x\\model.bin",
            "install_failed ",
        ] {
            assert_eq!(VoiceError::parse(bogus), None);
        }
    }

    #[test]
    fn start_is_accepted_only_from_idle() {
        let mut machine = VoiceMachine::default();
        assert_eq!(machine.phase(), VoicePhase::Idle);
        assert!(machine.start_accepted());
        assert_eq!(machine.phase(), VoicePhase::Starting);
        // A second start while one is opening is refused, nothing moves.
        assert!(!machine.start_accepted());
        assert_eq!(machine.phase(), VoicePhase::Starting);
    }

    #[test]
    fn mic_open_snapshot_moves_starting_to_recording() {
        let mut machine = VoiceMachine::default();
        assert!(machine.start_accepted());
        machine.apply_status(recording(), None);
        assert_eq!(machine.phase(), VoicePhase::Recording);
        assert!(machine.installed());
    }

    #[test]
    fn idle_snapshot_while_starting_keeps_starting() {
        let mut machine = VoiceMachine::default();
        assert!(machine.start_accepted());
        // A status poll racing the mic open must not flicker back to idle.
        machine.apply_status(idle(), None);
        assert_eq!(machine.phase(), VoicePhase::Starting);
    }

    #[test]
    fn stop_moves_recording_to_transcribing_and_is_refused_when_idle() {
        let mut machine = VoiceMachine::default();
        assert!(!machine.stop_accepted());
        assert!(machine.start_accepted());
        machine.apply_status(recording(), None);
        assert!(machine.stop_accepted());
        assert_eq!(machine.phase(), VoicePhase::Transcribing);
        assert!(!machine.stop_accepted());
        assert_eq!(machine.phase(), VoicePhase::Transcribing);
    }

    #[test]
    fn transcript_delivery_returns_idle_and_is_taken_once() {
        let mut machine = VoiceMachine::default();
        assert!(machine.start_accepted());
        machine.apply_status(recording(), None);
        assert!(machine.stop_accepted());
        machine.apply_status(idle(), Some(transcript("hola mundo")));
        assert_eq!(machine.phase(), VoicePhase::Idle);
        assert_eq!(machine.take_transcript(), Some(transcript("hola mundo")));
        assert_eq!(machine.take_transcript(), None);
        // A later snapshot never re-delivers it.
        machine.apply_status(idle(), None);
        assert_eq!(machine.take_transcript(), None);
    }

    #[test]
    fn cap_auto_stop_collects_the_transcript_without_a_stop_call() {
        let mut machine = VoiceMachine::default();
        assert!(machine.start_accepted());
        machine.apply_status(recording(), None);
        // The recording limit stops the session server-side: the same
        // transcribing → idle + transcript path, no stop_accepted.
        machine.apply_status(transcribing(), None);
        assert_eq!(machine.phase(), VoicePhase::Transcribing);
        let mut cut = transcript("partial text");
        cut.truncated = true;
        machine.apply_status(idle(), Some(cut.clone()));
        assert_eq!(machine.phase(), VoicePhase::Idle);
        assert_eq!(machine.take_transcript(), Some(cut));
    }

    #[test]
    fn cancel_returns_idle_from_every_phase_and_is_ok_when_idle() {
        let mut machine = VoiceMachine::default();
        assert!(machine.cancel_accepted());
        assert_eq!(machine.phase(), VoicePhase::Idle);
        assert!(machine.start_accepted());
        assert!(machine.cancel_accepted());
        assert_eq!(machine.phase(), VoicePhase::Idle);
        assert!(machine.start_accepted());
        machine.apply_status(recording(), None);
        assert!(machine.cancel_accepted());
        assert_eq!(machine.phase(), VoicePhase::Idle);
        machine.apply_status(transcribing(), None);
        assert!(machine.cancel_accepted());
        assert_eq!(machine.phase(), VoicePhase::Idle);
    }

    #[test]
    fn install_runs_with_byte_progress_then_completes() {
        let mut machine = VoiceMachine::default();
        assert!(machine.install_accepted());
        assert!(machine.installing());
        assert_eq!(machine.download(), None);
        // A second install while one runs is refused.
        assert!(!machine.install_accepted());
        machine.apply_status(
            VoiceSnapshot {
                installing: true,
                download: Some(VoiceDownload {
                    done_bytes: 100,
                    total_bytes: 670,
                }),
                ..VoiceSnapshot::default()
            },
            None,
        );
        assert!(machine.installing());
        assert_eq!(
            machine.download(),
            Some(VoiceDownload {
                done_bytes: 100,
                total_bytes: 670,
            })
        );
        machine.apply_status(
            VoiceSnapshot {
                installed: true,
                ..VoiceSnapshot::default()
            },
            None,
        );
        assert!(machine.installed());
        assert!(!machine.installing());
        assert_eq!(machine.download(), None);
        assert!(!machine.install_accepted());
    }

    #[test]
    fn install_failed_surfaces_as_a_status_error() {
        let mut machine = VoiceMachine::default();
        assert!(machine.install_accepted());
        machine.apply_status(
            VoiceSnapshot {
                error: Some(VoiceError::InstallFailed),
                ..VoiceSnapshot::default()
            },
            None,
        );
        assert!(!machine.installing());
        assert_eq!(machine.phase(), VoicePhase::Idle);
        assert_eq!(machine.error(), Some(VoiceError::InstallFailed));
    }

    #[test]
    fn capture_and_decode_failures_end_their_phases_with_the_code() {
        let mut machine = VoiceMachine::default();
        assert!(machine.start_accepted());
        machine.apply_status(
            VoiceSnapshot {
                installed: true,
                error: Some(VoiceError::CaptureFailed),
                ..VoiceSnapshot::default()
            },
            None,
        );
        assert_eq!(machine.phase(), VoicePhase::Idle);
        assert_eq!(machine.error(), Some(VoiceError::CaptureFailed));

        for code in [VoiceError::NoSpeech, VoiceError::DecodeFailed] {
            machine.apply_status(recording(), None);
            assert!(machine.stop_accepted());
            machine.apply_status(
                VoiceSnapshot {
                    installed: true,
                    error: Some(code),
                    ..VoiceSnapshot::default()
                },
                None,
            );
            assert_eq!(machine.phase(), VoicePhase::Idle);
            assert_eq!(machine.error(), Some(code));
            assert_eq!(machine.take_transcript(), None);
        }
    }

    #[test]
    fn reconnect_recovers_transcribing_from_a_fresh_machine() {
        // Session attach mid-decode: the first status read restores the
        // spinner, and the transcript still arrives exactly once.
        let mut machine = VoiceMachine::default();
        machine.apply_status(transcribing(), None);
        assert_eq!(machine.phase(), VoicePhase::Transcribing);
        machine.apply_status(idle(), Some(transcript("recovered")));
        assert_eq!(machine.phase(), VoicePhase::Idle);
        assert_eq!(machine.take_transcript(), Some(transcript("recovered")));
    }

    #[test]
    fn a_refusal_records_the_code_without_moving_and_actions_clear_it() {
        let mut machine = VoiceMachine::default();
        machine.refused(VoiceError::NotInstalled);
        assert_eq!(machine.phase(), VoicePhase::Idle);
        assert_eq!(machine.error(), Some(VoiceError::NotInstalled));
        // An accepted action clears the stale alert.
        assert!(machine.install_accepted());
        assert_eq!(machine.error(), None);
        machine.refused(VoiceError::AlreadyRecording);
        assert!(machine.start_accepted());
        assert_eq!(machine.error(), None);
        assert_eq!(machine.phase(), VoicePhase::Starting);
    }

    /// A machine recording with live text already recognized.
    fn recording_with_partial() -> VoiceMachine {
        let mut machine = VoiceMachine::default();
        assert!(machine.start_accepted());
        machine.apply_status(recording(), None);
        machine.apply_partial("live text".into());
        machine
    }

    #[test]
    fn a_partial_replaces_the_previous_one_while_recording() {
        let mut machine = VoiceMachine::default();
        assert!(machine.start_accepted());
        machine.apply_status(recording(), None);
        machine.apply_partial("hola".into());
        assert_eq!(machine.partial(), Some("hola"));
        machine.apply_partial("hola mundo".into());
        assert_eq!(machine.partial(), Some("hola mundo"));
        // A recording snapshot keeps the live text.
        machine.apply_status(recording(), None);
        assert_eq!(machine.partial(), Some("hola mundo"));
    }

    #[test]
    fn partials_are_ignored_outside_recording() {
        let mut machine = VoiceMachine::default();
        machine.apply_partial("idle".into());
        assert_eq!(machine.partial(), None);
        assert!(machine.start_accepted());
        machine.apply_partial("starting".into());
        assert_eq!(machine.partial(), None, "the mic is not open yet");
        machine.apply_status(recording(), None);
        machine.apply_partial("live".into());
        assert!(machine.stop_accepted());
        machine.apply_partial("transcribing".into());
        assert_eq!(machine.partial(), None);
    }

    #[test]
    fn the_composer_engine_defaults_to_the_shell_and_round_trips() {
        assert_eq!(COMPOSER_ENGINE_SETTINGS_KEY, "dictationComposerEngine");
        assert_eq!(ComposerEngine::default(), ComposerEngine::Shell);
        for engine in ComposerEngine::ALL {
            assert_eq!(ComposerEngine::from_json(&engine.to_json()), engine);
        }
        assert_eq!(ComposerEngine::Shell.as_str(), "shell");
        assert_eq!(ComposerEngine::HostGpu.as_str(), "host-gpu");
        // Anything else (missing, a typo, another type) reads as the Shell.
        for other in [
            serde_json::Value::Null,
            serde_json::json!("gpu"),
            serde_json::json!(1),
            serde_json::json!({"engine": "host-gpu"}),
        ] {
            assert_eq!(ComposerEngine::from_json(&other), ComposerEngine::Shell);
        }
    }

    #[test]
    fn the_host_model_is_installed_only_when_the_active_one_is_downloaded() {
        let downloaded = vec!["parakeet".to_string(), "whisper".to_string()];
        assert!(host_installed(Some("whisper"), &downloaded));
        assert!(!host_installed(Some("qwen"), &downloaded));
        assert!(!host_installed(None, &downloaded), "no model chosen");
        assert!(!host_installed(Some("whisper"), &[]));
    }

    #[test]
    fn a_host_take_maps_to_the_contract_s_snapshot() {
        use crate::dictation::Take;
        assert_eq!(
            host_snapshot(Take::Recording, true, None),
            VoiceSnapshot {
                installed: true,
                recording: true,
                ..VoiceSnapshot::default()
            }
        );
        assert_eq!(
            host_snapshot(Take::Transcribing(7), true, None),
            VoiceSnapshot {
                installed: true,
                transcribing: true,
                ..VoiceSnapshot::default()
            }
        );
        assert_eq!(
            host_snapshot(Take::Idle, false, Some(VoiceError::NotInstalled)),
            VoiceSnapshot {
                error: Some(VoiceError::NotInstalled),
                ..VoiceSnapshot::default()
            }
        );
        // The host never installs from the composer: no download shows.
        let snapshot = host_snapshot(Take::Idle, true, None);
        assert!(!snapshot.installing);
        assert_eq!(snapshot.download, None);
    }

    #[test]
    fn a_host_text_is_a_one_shot_transcript_and_blank_is_no_speech() {
        assert_eq!(
            host_text("  hola mundo \n"),
            Ok(VoiceTranscript {
                text: "hola mundo".into(),
                truncated: false,
            })
        );
        for blank in ["", "   ", "\n\t"] {
            assert_eq!(host_text(blank), Err(VoiceError::NoSpeech));
        }
    }

    #[test]
    fn a_host_failure_maps_to_a_closed_code_without_its_reason() {
        let cases = [
            (HostFailure::NoMicrophone, true, VoiceError::CaptureFailed),
            (HostFailure::Denied, true, VoiceError::CaptureFailed),
            (HostFailure::MicFailed, true, VoiceError::CaptureFailed),
            (HostFailure::NotSent, true, VoiceError::VoiceUnavailable),
            (HostFailure::NotSent, false, VoiceError::VoiceUnavailable),
            (HostFailure::Refused, true, VoiceError::DecodeFailed),
            (HostFailure::Refused, false, VoiceError::NotInstalled),
            (HostFailure::NothingHeard, true, VoiceError::NoSpeech),
            (HostFailure::NothingRecognized, true, VoiceError::NoSpeech),
        ];
        for (failure, installed, code) in cases {
            assert_eq!(host_error(failure, installed), code, "{failure:?}");
        }
    }

    #[test]
    fn a_host_failure_ends_the_take_in_the_machine_with_its_code() {
        use crate::dictation::Take;
        let mut machine = VoiceMachine::default();
        assert!(machine.start_accepted());
        machine.apply_status(host_snapshot(Take::Recording, true, None), None);
        assert_eq!(machine.phase(), VoicePhase::Recording);
        assert!(machine.stop_accepted());
        let code = host_error(HostFailure::Refused, false);
        machine.apply_status(host_snapshot(Take::Idle, false, Some(code)), None);
        assert_eq!(machine.phase(), VoicePhase::Idle);
        assert_eq!(machine.error(), Some(VoiceError::NotInstalled));
        assert!(!machine.installed());
    }

    #[test]
    fn every_exit_path_clears_the_live_partial() {
        // A manual stop.
        let mut machine = recording_with_partial();
        assert!(machine.stop_accepted());
        assert_eq!(machine.partial(), None);
        // A cancel.
        let mut machine = recording_with_partial();
        assert!(machine.cancel_accepted());
        assert_eq!(machine.partial(), None);
        // The finished decode: idle with the final transcript.
        let mut machine = recording_with_partial();
        machine.apply_status(idle(), Some(transcript("final text")));
        assert_eq!(machine.partial(), None);
        assert_eq!(machine.take_transcript(), Some(transcript("final text")));
        // The recording-limit auto-stop.
        let mut machine = recording_with_partial();
        machine.apply_status(transcribing(), None);
        assert_eq!(machine.partial(), None);
        // A failure.
        let mut machine = recording_with_partial();
        machine.apply_status(
            VoiceSnapshot {
                installed: true,
                error: Some(VoiceError::CaptureFailed),
                ..VoiceSnapshot::default()
            },
            None,
        );
        assert_eq!(machine.partial(), None);
    }
}
