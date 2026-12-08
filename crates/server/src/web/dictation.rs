//! Dictation for the phone's composer, behind every gate of Phone access
//! (`web.rs`: the prefix, the owner, this machine's own pages, a JSON body
//! with a `Content-Length`), on the host's one [`Dictation`]:
//!
//! - `POST /api/transcribe/preload` `{}`: start loading the model now (the
//!   phone starts recording); `{ok:true}` at once.
//! - `POST /api/transcribe` `{audio, language?}`: `audio` is 16 kHz mono
//!   PCM16 little-endian in base64, at most five minutes; `language` a code
//!   such as `es` (else the setting's). Answered `{text, ms, audioMs}`.
//!
//! Its limits: a body up to [`LIMIT`] (five minutes of audio as base64),
//! refused by its `Content-Length` before any of it is read (one larger
//! than 1 MiB takes one of the large-body places), arriving within
//! [`BODY_DEADLINE`]; its audio checked by its length before it is decoded;
//! one phone transcription at a time (another is told to try again); and
//! one that waits longer than [`WAIT`] for its turn (a first load on the
//! GPU included) is told it took too long. A phone that leaves while its
//! transcription waits is noticed and its place freed. The audio is never
//! written anywhere or logged: it lives in memory until it is answered.

use std::net::TcpStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use pi_rpc::remote::dictation::{DictationRequest, MAX_AUDIO_BASE64};
use serde_json::{Value, json};

use super::{Answer, Request, body};
use crate::dictation::supervisor::{self, Dictation};

/// The longest transcription body: five minutes of audio as base64, and
/// room for the rest of its object.
pub(super) const LIMIT: usize = MAX_AUDIO_BASE64 + 4 * 1024;

/// How long a transcription's body may take to arrive: 12 MiB over a
/// phone's network.
pub(super) const BODY_DEADLINE: Duration = Duration::from_secs(120);

/// How long a transcription may wait for its turn: longer than a load may
/// take (the supervisor's `LOAD_TIMEOUT`).
const WAIT: Duration = Duration::from_secs(6 * 60);

/// How often a waiting transcription looks whether its phone is still
/// there.
const WATCH_EVERY: Duration = Duration::from_millis(200);

/// What a phone's transcription is told while another one holds dictation.
const UNDER_WAY: &str = "a dictation from the phone is under way; try again once it ends";

/// What a transcription that waited past [`WAIT`] is told.
const TOO_LONG: &str = "dictation took too long to start; try again";

/// The host's dictation as the phone reaches it.
pub(super) struct Voice {
    dictation: Arc<Dictation>,
    /// A phone's transcription holds it.
    busy: AtomicBool,
}

impl Voice {
    pub(super) fn new(dictation: Arc<Dictation>) -> Arc<Self> {
        Arc::new(Self {
            dictation,
            busy: AtomicBool::new(false),
        })
    }

    /// Whether a phone's transcription holds it.
    #[cfg(test)]
    pub(super) fn busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    /// `POST /api/transcribe/preload`.
    pub(super) fn preload(&self, request: &Request) -> Answer {
        body(request)?;
        self.dictation.preload().map_err(refused)?;
        Ok(json!({"ok": true}))
    }

    /// `POST /api/transcribe`, from the phone on `stream`.
    pub(super) fn transcribe(&self, request: &Request, stream: &TcpStream) -> Answer {
        let _turn = Turn::take(&self.busy).ok_or((503, UNDER_WAY.to_string()))?;
        let mut message = body(request)?;
        // What the relay's `transcribe` checks, checked the same way: its
        // audio by its length before it is decoded.
        message["action"] = json!("transcribe");
        message["id"] = Value::Null;
        let DictationRequest::Transcribe { pcm, language, .. } =
            DictationRequest::parse(&message).map_err(|why| (400, why))?
        else {
            unreachable!("a transcribe action parses as one");
        };
        drop(message);
        let watch = Watch::start(stream, &self.dictation);
        let gone = || watch.gone();
        let ran = self
            .dictation
            .transcribe_for(&pcm, language.as_deref(), &gone);
        let late = watch.late();
        drop(watch);
        match ran {
            Ok(text) => Ok(json!({"text": text.text, "ms": text.ms, "audioMs": text.audio_ms})),
            Err(_) if late => Err((504, TOO_LONG.to_string())),
            Err(why) => Err(refused(why)),
        }
    }
}

/// The status of dictation's refusal `why`: try again later when it is
/// busy or stopping; else the engine (a process of its own) didn't do it.
fn refused(why: String) -> (u16, String) {
    let status = if why == supervisor::BUSY || why == supervisor::STOPPING {
        503
    } else {
        502
    };
    (status, why)
}

/// The phone's one transcription, held until dropped.
struct Turn<'a>(&'a AtomicBool);

impl<'a> Turn<'a> {
    fn take(busy: &'a AtomicBool) -> Option<Self> {
        busy.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()
            .map(|_| Self(busy))
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Whether a waiting transcription's phone left, or its wait ran out, as a
/// thread of its own finds while it waits: either tells dictation, so the
/// transcription is dropped from its turn at once. Dropped, it stops
/// looking (within [`WATCH_EVERY`]).
struct Watch {
    flags: Arc<Flags>,
}

#[derive(Default)]
struct Flags {
    left: AtomicBool,
    late: AtomicBool,
    done: AtomicBool,
}

impl Watch {
    fn start(stream: &TcpStream, dictation: &Arc<Dictation>) -> Self {
        let flags = Arc::new(Flags::default());
        let deadline = Instant::now() + WAIT;
        // Without a copy of the socket, or a thread, only the deadline
        // can't be watched; dictation's own limits still hold.
        if let Ok(watched) = stream.try_clone() {
            let (seen, dictation) = (flags.clone(), dictation.clone());
            let _ = std::thread::Builder::new()
                .name("web-dictation-watch".into())
                .spawn(move || watch(&watched, &dictation, deadline, &seen));
        }
        Self { flags }
    }

    fn gone(&self) -> bool {
        self.flags.left.load(Ordering::SeqCst) || self.flags.late.load(Ordering::SeqCst)
    }

    fn late(&self) -> bool {
        self.flags.late.load(Ordering::SeqCst)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.flags.done.store(true, Ordering::SeqCst);
    }
}

/// Look at `stream` until `flags.done`: a phone that closed it has left.
fn watch(stream: &TcpStream, dictation: &Dictation, deadline: Instant, flags: &Flags) {
    if stream.set_read_timeout(Some(WATCH_EVERY)).is_err() {
        return;
    }
    let tell = |flag: &AtomicBool| {
        if !flags.done.load(Ordering::SeqCst) {
            flag.store(true, Ordering::SeqCst);
            dictation.client_left();
        }
    };
    let mut byte = [0u8; 1];
    while !flags.done.load(Ordering::SeqCst) {
        if Instant::now() >= deadline {
            return tell(&flags.late);
        }
        match stream.peek(&mut byte) {
            Ok(0) => return tell(&flags.left),
            // More than its request came: it is there; look again later.
            Ok(_) => std::thread::sleep(WATCH_EVERY),
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::Interrupted
                ) => {}
            Err(_) => return tell(&flags.left),
        }
    }
}

#[cfg(test)]
mod tests;
