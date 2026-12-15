//! Dictation for the phone's composer, behind every gate of Phone access
//! (`web.rs`: the prefix, the owner, this machine's own pages, a JSON body
//! with a `Content-Length`), on the host's one [`Dictation`]:
//!
//! - `POST /api/transcribe/preload` `{}`: start loading the model now (the
//!   phone starts recording); `{ok:true}` at once.
//! - `POST /api/transcribe` `{audio, language?}`: `audio` is 16 kHz mono
//!   PCM16 little-endian in base64, at most five minutes; `language` a code
//!   such as `es` (else the setting's). Answered `{text, ms, audioMs}`, with
//!   `code: "no_speech"` when it held no words.
//! - `GET /api/transcribe/status`: the voice contract's status,
//!   `{installed, installing, download: {done_bytes, total_bytes}|null,
//!   error}` ([`voice_status`]); recording and transcribing are the phone's.
//!
//! A refusal of either POST is `{error, code}`: its reason as before, and
//! the voice contract's closed code ([`VoiceCode`]): `invalid_request` for
//! a body or audio that isn't what the route takes, `voice_unavailable`
//! while it can't be taken now (another phone's dictation, busy, stopping,
//! its turn too late, an engine that isn't there), `not_installed` without
//! a model chosen and downloaded, else `decode_failed`. The gates every
//! request of Phone access goes through first answer as they do for any.
//!
//! Its limits: a body up to [`LIMIT`] (five minutes of audio as base64),
//! refused by its `Content-Length` before any of it is read (one larger
//! than 1 MiB takes one of the large-body places), arriving within
//! [`BODY_DEADLINE`]; its audio checked by its length before it is decoded;
//! one phone transcription at a time (another is told to try again); and
//! one still waiting for its turn after [`WAIT`] (a first load on the GPU
//! included) is told it took too long. Once its run has started, that wait
//! no longer counts: it answers what the run comes to (its text, or why it
//! failed), within the run's own timeout. A phone that leaves is noticed
//! within [`WATCH_EVERY`]: while its transcription waits, it is dropped
//! and never runs; while it runs, the phone's turn is freed at once (the
//! next phone's transcription waits for that run, which ends on its own and
//! whose text nobody hears). The audio is never written anywhere or
//! logged: its body is let go once parsed, and the audio once it ran.

use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use pi_rpc::remote::dictation::{
    DictationRequest, MAX_AUDIO_BASE64, VoiceCode, unready, voice_status,
};
use serde_json::{Value, json};

use super::{Answer, Request, body};
use crate::dictation::supervisor::{self, Dictation};

/// A refusal of the phone's dictation: its status, its reason, and the
/// voice contract's code for it.
type Refusal = (u16, String, VoiceCode);

/// What a dictation request comes to: its JSON, or its refusal.
type Coded = Result<Value, Refusal>;

/// The longest transcription body: five minutes of audio as base64, and
/// room for the rest of its object.
pub(super) const LIMIT: usize = MAX_AUDIO_BASE64 + 4 * 1024;

/// How long a transcription's body may take to arrive: 12 MiB over a
/// phone's network.
pub(super) const BODY_DEADLINE: Duration = Duration::from_secs(120);

/// How long a transcription may wait for its turn: longer than a load may
/// take (the supervisor's `LOAD_TIMEOUT`). Its run, once started, isn't
/// counted.
const WAIT: Duration = Duration::from_secs(6 * 60);

/// How often a transcription, waiting or running, looks whether its phone
/// is still there (a phone that closes its connection is seen at once).
const WATCH_EVERY: Duration = Duration::from_millis(200);

/// What a phone's transcription is told while another one holds dictation.
const UNDER_WAY: &str = "a dictation from the phone is under way; try again once it ends";

/// The host's dictation as the phone reaches it.
pub(super) struct Voice {
    dictation: Arc<Dictation>,
    /// A phone's transcription holds it: the host's dictation keeps it,
    /// across restarts of Phone access.
    busy: Arc<AtomicBool>,
    /// Its limits in time: the constants above, shorter in tests.
    times: Mutex<Times>,
}

/// How long a transcription's body may take to arrive, how long it may
/// wait for its turn, and how often its phone is looked at.
#[derive(Clone, Copy)]
pub(super) struct Times {
    pub(super) body: Duration,
    pub(super) wait: Duration,
    pub(super) watch: Duration,
}

impl Voice {
    pub(super) fn new(dictation: Arc<Dictation>) -> Arc<Self> {
        Arc::new(Self {
            busy: dictation.phone_turn().clone(),
            dictation,
            times: Mutex::new(Times {
                body: BODY_DEADLINE,
                wait: WAIT,
                watch: WATCH_EVERY,
            }),
        })
    }

    fn times(&self) -> Times {
        *self.times.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How long a transcription's body may take to arrive.
    pub(super) fn body_deadline(&self) -> Duration {
        self.times().body
    }

    /// Change its limits in time.
    #[cfg(test)]
    pub(super) fn set_times(&self, change: impl FnOnce(&mut Times)) {
        change(&mut self.times.lock().unwrap());
    }

    /// Whether a phone's transcription holds it.
    #[cfg(test)]
    pub(super) fn busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    /// `GET /api/transcribe/status`.
    pub(super) fn status(&self) -> Answer {
        Ok(voice_status(&self.dictation.status()))
    }

    /// `POST /api/transcribe/preload`, answered on `stream`.
    pub(super) fn preload(&self, request: &Request, stream: &mut TcpStream) {
        let answer = body(request)
            .map_err(invalid)
            .and_then(|_| self.dictation.preload().map_err(|why| self.refused(why)))
            .map(|()| json!({"ok": true}));
        let _ = write(stream, answer);
    }

    /// `POST /api/transcribe`, from the phone on `stream`: answered on it.
    pub(super) fn transcribe(&self, request: &mut Request, stream: &mut TcpStream) {
        let (answer, watch) = self.transcription(request, stream);
        let _ = write(stream, answer);
        // Its connection ends now, and the watcher's copy of it goes.
        drop(watch);
    }

    /// Dictation's refusal `why`, with the code for how it stands now.
    fn refused(&self, why: String) -> Refusal {
        let standing = match why.as_str() {
            supervisor::BUSY | supervisor::STOPPING | supervisor::LATE => None,
            _ => unready(&self.dictation.status()),
        };
        refused(why, standing)
    }

    /// What a transcription comes to, with its watcher while there is one.
    /// The phone's turn is free again before it is answered.
    fn transcription(&self, request: &mut Request, stream: &TcpStream) -> (Coded, Option<Watch>) {
        let Some(turn) = Turn::take(&self.busy) else {
            let why = UNDER_WAY.to_string();
            return (Err((503, why, VoiceCode::VoiceUnavailable)), None);
        };
        let message = body(request);
        // Its body, as large as the audio, is let go once parsed.
        request.body = Vec::new();
        let (pcm, language) = match message.and_then(parse) {
            Ok(parsed) => parsed,
            Err(why) => return (Err(invalid(why)), None),
        };
        let times = self.times();
        let watch = Watch::start(stream, &self.dictation, turn.release(), times.watch);
        let gone = || watch.as_ref().is_some_and(Watch::left);
        let ran = self.dictation.transcribe_for(
            &pcm,
            language.as_deref(),
            &gone,
            Some(Instant::now() + times.wait),
        );
        drop((pcm, turn));
        let answer = match ran {
            Ok(text) => {
                let mut answer =
                    json!({"text": text.text, "ms": text.ms, "audioMs": text.audio_ms});
                if text.text.trim().is_empty() {
                    answer["code"] = json!(VoiceCode::NoSpeech.as_str());
                }
                Ok(answer)
            }
            Err(why) => Err(self.refused(why)),
        };
        (answer, watch)
    }
}

/// Write `answer` on `stream`: its JSON, or `{error, code}` with its
/// status.
fn write(stream: &mut TcpStream, answer: Coded) -> std::io::Result<()> {
    match answer {
        Ok(body) => super::reply(stream, 200, &body),
        Err((status, why, code)) => super::reply(
            stream,
            status,
            &json!({"error": why, "code": code.as_str()}),
        ),
    }
}

/// A body or audio the route doesn't take.
fn invalid((status, why): (u16, String)) -> Refusal {
    (status, why, VoiceCode::InvalidRequest)
}

/// What the relay's `transcribe` checks, checked the same way: its audio by
/// its length before it is decoded. Its audio and language; `message` (the
/// audio as base64) is let go once decoded.
fn parse(mut message: Value) -> Result<(Vec<f32>, Option<String>), (u16, String)> {
    message["action"] = json!("transcribe");
    message["id"] = Value::Null;
    match DictationRequest::parse(&message).map_err(|why| (400, why))? {
        DictationRequest::Transcribe { pcm, language, .. } => Ok((pcm, language)),
        _ => unreachable!("a transcribe action parses as one"),
    }
}

/// The status and code of dictation's refusal `why`: try again later when
/// it is busy or stopping, or (504) when it waited too long for its turn,
/// voice unavailable either way; else the engine (a process of its own)
/// didn't do it, for the reason dictation as it stands can't transcribe
/// (`unready`: no model, no engine) or else a failed decode.
fn refused(why: String, unready: Option<VoiceCode>) -> Refusal {
    let (status, code) = match why.as_str() {
        supervisor::BUSY | supervisor::STOPPING => (503, VoiceCode::VoiceUnavailable),
        supervisor::LATE => (504, VoiceCode::VoiceUnavailable),
        _ => (502, unready.unwrap_or(VoiceCode::DecodeFailed)),
    };
    (status, why, code)
}

/// The phone's one transcription, held until dropped or released by its
/// watcher, whichever comes first.
struct Turn(Release);

/// What frees a [`Turn`], from any thread, once.
#[derive(Clone)]
struct Release {
    busy: Arc<AtomicBool>,
    /// The turn is still this one's: once released, it may be another's.
    held: Arc<AtomicBool>,
}

impl Turn {
    fn take(busy: &Arc<AtomicBool>) -> Option<Self> {
        busy.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()
            .map(|_| {
                Self(Release {
                    busy: busy.clone(),
                    held: Arc::new(AtomicBool::new(true)),
                })
            })
    }

    fn release(&self) -> Release {
        self.0.clone()
    }
}

impl Release {
    fn now(&self) {
        if self.held.swap(false, Ordering::SeqCst) {
            self.busy.store(false, Ordering::SeqCst);
        }
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        self.0.now();
    }
}

/// Whether a transcription's phone left, as a thread of its own finds by
/// looking at its connection every [`Times::watch`] until the answer is
/// written. A phone that left frees the phone's turn and tells dictation,
/// so a transcription still waiting is dropped from its turn at once.
/// Dropped once the answer is written, it ends the connection, which wakes
/// the thread to let its copy of the socket go.
struct Watch {
    flags: Arc<Flags>,
    socket: Arc<TcpStream>,
}

#[derive(Default)]
struct Flags {
    left: AtomicBool,
    done: AtomicBool,
}

impl Watch {
    /// None without a copy of the socket or a thread for it: then a phone
    /// that leaves isn't noticed, and its transcription keeps the phone's
    /// turn until it is answered, within its wait for a turn ([`WAIT`],
    /// which dictation keeps) and its run's own timeout.
    fn start(
        stream: &TcpStream,
        dictation: &Arc<Dictation>,
        turn: Release,
        every: Duration,
    ) -> Option<Self> {
        let socket = Arc::new(stream.try_clone().ok()?);
        let flags = Arc::new(Flags::default());
        let (watched, seen, dictation) = (socket.clone(), flags.clone(), dictation.clone());
        std::thread::Builder::new()
            .name("web-dictation-watch".into())
            .spawn(move || watch(&watched, &dictation, every, &seen, &turn))
            .ok()?;
        Some(Self { flags, socket })
    }

    fn left(&self) -> bool {
        self.flags.left.load(Ordering::SeqCst)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.flags.done.store(true, Ordering::SeqCst);
        let _ = self.socket.shutdown(Shutdown::Both);
    }
}

/// Look at `stream` until `flags.done`: a phone that closed it has left.
fn watch(
    stream: &TcpStream,
    dictation: &Dictation,
    every: Duration,
    flags: &Flags,
    turn: &Release,
) {
    if stream.set_read_timeout(Some(every)).is_err() {
        return;
    }
    let mut byte = [0u8; 1];
    while !flags.done.load(Ordering::SeqCst) {
        match stream.peek(&mut byte) {
            Ok(0) => break,
            // More than its request came: it is there; look again later.
            Ok(_) => std::thread::sleep(every),
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::Interrupted
                ) => {}
            Err(_) => break,
        }
    }
    if !flags.done.load(Ordering::SeqCst) {
        flags.left.store(true, Ordering::SeqCst);
        turn.now();
        dictation.client_left();
    }
}

#[cfg(test)]
mod tests;
