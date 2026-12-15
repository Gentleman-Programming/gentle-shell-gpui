//! The phone's dictation through Phone access itself: a server on a port of
//! its own, requests over TCP as the phone's page (or another) sends them,
//! and the supervisor's stand-ins (a shell script as the worker, Unix only;
//! no worker at all where a request must never reach one).

use std::io::{Read as _, Write as _};
use std::net::TcpStream;
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;
use std::time::{Duration, Instant};

use pi_rpc::remote::dictation::{MAX_AUDIO_BASE64, VoiceCode, encode_pcm16};
use serde_json::{Value, json};

use super::super::{Running, bind};
use super::*;
use crate::dictation::supervisor::tests as stand_in;
use crate::hub::Hub;
use crate::paths::Paths;

/// Phone access serving `dictation`, with `state` as its state folder, on
/// a port of its own (as with `--web-local`); stopped on drop.
struct Phone {
    port: u16,
    prefix: String,
    running: Option<Running>,
    hub: Arc<Hub>,
}

impl Phone {
    fn serve(state: &Path, dictation: Arc<Dictation>) -> Self {
        let bound = bind(0, state).unwrap();
        let port = bound.listeners[0].local_addr().unwrap().port();
        let hub = Hub::start(Paths::in_dir(state), "web-dictation".into(), &[]);
        let running = bound.serve(hub.clone(), dictation, true).unwrap();
        Self {
            port,
            prefix: running.prefix.clone(),
            running: Some(running),
            hub,
        }
    }

    fn voice(&self) -> &Voice {
        &self.running.as_ref().unwrap().voice
    }

    /// The headers the phone's own page sends with a POST.
    fn own(&self) -> String {
        format!(
            "Content-Type: application/json\r\nOrigin: http://127.0.0.1:{}\r\n\
             Sec-Fetch-Site: same-origin\r\n",
            self.port
        )
    }

    /// A `method` request for `target` under the prefix, with `headers`
    /// and `body`.
    fn request(&self, method: &str, target: &str, headers: &str, body: &str) -> String {
        format!(
            "{method} /{}{target} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{headers}\
             Content-Length: {}\r\n\r\n{body}",
            self.prefix,
            self.port,
            body.len()
        )
    }

    /// A POST of `body` to `target` with `headers`: its status and JSON.
    fn post(&self, target: &str, headers: &str, body: &str) -> (u16, Value) {
        read(&self.raw(&self.request("POST", target, headers, body)))
    }

    /// A GET of `target` with `headers`: its status and JSON.
    fn get(&self, target: &str, headers: &str) -> (u16, Value) {
        read(&self.raw(&self.request("GET", target, headers, "")))
    }

    /// `request` as sent: the answer (empty when the connection closed
    /// first).
    fn raw(&self, request: &str) -> String {
        let mut socket = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        let _ = socket.write_all(request.as_bytes());
        let mut answer = Vec::new();
        let _ = socket.read_to_end(&mut answer);
        String::from_utf8_lossy(&answer).into_owned()
    }

    /// [`Self::raw`] for `request`, then `more` sent after the answer was
    /// read: what a server that stops reading leaves unsent never resets
    /// the connection before its answer is read (macOS and Windows do).
    #[cfg(unix)]
    fn raw_then(&self, request: &str, more: &str) -> String {
        let mut socket = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        let _ = socket.write_all(request.as_bytes());
        let mut answer = Vec::new();
        let _ = socket.read_to_end(&mut answer);
        let _ = socket.write_all(more.as_bytes());
        String::from_utf8_lossy(&answer).into_owned()
    }
}

impl Drop for Phone {
    fn drop(&mut self) {
        if let Some(running) = self.running.take() {
            running.stop();
        }
        self.hub.stop();
    }
}

/// An answer's status and JSON body (null when it isn't JSON).
fn read(answer: &str) -> (u16, Value) {
    let (head, body) = answer.split_once("\r\n\r\n").unwrap_or((answer, ""));
    let status = head
        .split(' ')
        .nth(1)
        .and_then(|status| status.parse().ok())
        .unwrap_or_else(|| panic!("no answer: {answer:?}"));
    assert!(head.contains("Cache-Control: no-store"), "{head}");
    assert!(!head.contains("Access-Control"), "{head}");
    (status, serde_json::from_str(body).unwrap_or(Value::Null))
}

/// A refusal as the phone reads it: its status, its reason and the voice
/// contract's `code`.
fn refusal(status: u16, why: &str, code: &str) -> (u16, Value) {
    (status, json!({"error": why, "code": code}))
}

/// `samples` of silence as the phone sends them.
fn audio(samples: usize) -> String {
    encode_pcm16(&vec![0; samples])
}

/// A transcription's body for `samples` of silence.
fn spoken(samples: usize) -> String {
    json!({ "audio": audio(samples) }).to_string()
}

/// What the stand-in answers for `samples` of silence in no language
/// chosen: its text, and how long that audio is.
#[cfg(unix)]
fn heard(samples: usize) -> (u16, Value) {
    (
        200,
        json!({"text": format!("{samples} auto verbatim"), "ms": 1, "audioMs": samples / 16}),
    )
}

/// Every file under `state` but the stand-in's signals, sorted.
#[cfg(unix)]
fn files(state: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, found: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.file_name().is_some_and(|name| name == "signals") {
                continue;
            }
            if path.is_dir() {
                walk(&path, found);
            } else {
                found.push(path);
            }
        }
    }
    let mut found = Vec::new();
    walk(state, &mut found);
    found.sort();
    found
}

/// Wait for `holds`, up to ten seconds.
fn until(what: &str, holds: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !holds() {
        assert!(Instant::now() < deadline, "never: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The phone's audio goes to the host's dictation and comes back as text
/// (in the language it asks for, else the setting's); a preload is
/// answered at once; and nothing of the audio is kept.
#[cfg(unix)]
#[test]
fn the_phones_audio_comes_back_as_text_and_none_of_it_is_kept() {
    let (scratch, dictation, _signals, spawned) =
        stand_in::staged("web-text", json!({}), &[], |_| {});
    let phone = Phone::serve(&scratch.0, dictation);
    let kept = files(&scratch.0);
    let own = phone.own();
    assert_eq!(
        phone.post("/api/transcribe/preload", &own, "{}"),
        (200, json!({"ok": true}))
    );
    assert_eq!(
        phone.post("/api/transcribe", &own, &spoken(1600)),
        heard(1600)
    );
    let spanish = json!({"audio": audio(3200), "language": "es"}).to_string();
    assert_eq!(
        phone.post("/api/transcribe", &own, &spanish),
        (
            200,
            json!({"text": "3200 es verbatim", "ms": 1, "audioMs": 200})
        )
    );
    assert_eq!(spawned.load(Ordering::SeqCst), 1, "one worker, preloaded");
    assert_eq!(files(&scratch.0), kept, "nothing of the audio is kept");
    assert!(!phone.voice().busy());
}

/// The route answers the phone's own page, and every gate of Phone access
/// refuses the rest before its audio is read: audio that can't be decoded
/// would otherwise get 400.
#[cfg(unix)]
#[test]
fn a_transcription_goes_through_every_gate_of_phone_access_before_its_audio_is_read() {
    let (scratch, dictation, signals, _spawned) =
        stand_in::staged("web-gates", json!({}), &[], |_| {});
    let phone = Phone::serve(&scratch.0, dictation);
    assert_eq!(
        phone.post("/api/transcribe", &phone.own(), &spoken(800)),
        heard(800)
    );
    stand_in::signalled(&signals, "running-1-1");

    let bad = json!({"audio": "not base64!"}).to_string();
    let json = "Content-Type: application/json\r\n";
    for target in ["/api/transcribe", "/api/transcribe/preload"] {
        for (headers, status) in [
            // Another site's page.
            (format!("{json}Origin: https://evil.example\r\n"), 403),
            (format!("{json}Origin: null\r\n"), 403),
            (format!("{json}Sec-Fetch-Site: cross-site\r\n"), 403),
            // Someone who isn't this machine's owner in Tailscale.
            (
                format!("{json}Tailscale-User-Login: intruder@example.com\r\n"),
                403,
            ),
            // A form's body, or none said.
            ("Content-Type: text/plain\r\n".to_string(), 415),
            (String::new(), 415),
        ] {
            assert_eq!(
                phone.post(target, &headers, &bad).0,
                status,
                "{target} {headers:?}"
            );
        }
        // Not under the prefix: nothing there.
        let elsewhere = phone.request("POST", target, &phone.own(), &bad).replacen(
            &format!("/{}", phone.prefix),
            "",
            1,
        );
        assert_eq!(read(&phone.raw(&elsewhere)).0, 404, "{target}");
        let other = phone.request("POST", target, &phone.own(), &bad).replacen(
            &phone.prefix,
            &"0".repeat(64),
            1,
        );
        assert_eq!(read(&phone.raw(&other)).0, 404, "{target}");
        // Only a POST.
        let get = phone.request("GET", target, "", "");
        assert_eq!(read(&phone.raw(&get)).0, 405, "{target}");
        // A body only with a Content-Length.
        let chunked = format!(
            "POST /{}{target} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{}\
             Transfer-Encoding: chunked\r\n\r\n{:x}\r\n{bad}\r\n0\r\n\r\n",
            phone.prefix,
            phone.port,
            phone.own(),
            bad.len()
        );
        assert_eq!(read(&phone.raw(&chunked)).0, 411, "{target}");
        // Refused from its head: its body, never sent, isn't waited for.
        let head = format!(
            "POST /{}{target} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{json}\
             Origin: https://evil.example\r\nContent-Length: 100000\r\n\r\n",
            phone.prefix, phone.port
        );
        assert_eq!(read(&phone.raw(&head)).0, 403, "{target}");
    }
    assert!(
        !signals.join("running-1-2").exists(),
        "no other audio reached the worker"
    );
}

/// A body past five minutes of audio is refused by its length, before it is
/// read; one at the limit is read, and its audio is checked by its length
/// before it is decoded.
#[test]
fn audio_past_five_minutes_is_refused_by_its_size_before_it_is_read_or_decoded() {
    let _serial = super::super::LARGE_TESTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let (scratch, dictation) = stand_in::setup(
        "web-size",
        json!({}),
        stand_in::no_worker(stand_in::no_fetch()),
    );
    let phone = Phone::serve(&scratch.0, dictation);
    let own = phone.own();
    let past = format!(
        "POST /{}/api/transcribe HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{own}\
         Content-Length: {}\r\n\r\n",
        phone.prefix,
        phone.port,
        LIMIT + 1
    );
    let (status, answer) = read(&phone.raw(&past));
    assert_eq!(
        (status, answer),
        (
            413,
            json!({"error": format!("a body may be at most {LIMIT} bytes")})
        )
    );
    // The limit itself is read: what it carries is then refused.
    let mut padded = r#"{"audio": "!"}"#.to_string();
    padded.push_str(&" ".repeat(LIMIT - padded.len()));
    assert_eq!(
        phone.post("/api/transcribe", &own, &padded),
        refusal(400, "audio must be base64 text", "invalid_request")
    );
    // Longer audio than five minutes, by its length alone.
    let long = json!({"audio": "A".repeat(MAX_AUDIO_BASE64 + 4)}).to_string();
    assert!(long.len() <= LIMIT);
    assert_eq!(
        phone.post("/api/transcribe", &own, &long),
        refusal(
            400,
            "audio must be at most 5 minutes (4800000 samples at 16 kHz)",
            "invalid_request"
        )
    );
    assert!(!phone.voice().busy());
}

/// Audio that isn't 16-bit PCM in base64, or a body that isn't what the
/// route takes, is refused and reaches no worker (there is none to reach
/// here: one reached would answer 502).
#[test]
fn malformed_audio_is_refused_and_reaches_no_worker() {
    let (scratch, dictation) = stand_in::setup(
        "web-malformed",
        json!({}),
        stand_in::no_worker(stand_in::no_fetch()),
    );
    let phone = Phone::serve(&scratch.0, dictation);
    let own = phone.own();
    let good = audio(16);
    let wrong_language = json!({"audio": good, "language": "not a language!"}).to_string();
    for (body, why) in [
        ("[]", "the body must be a JSON object"),
        ("{", "the body must be a JSON object"),
        (r#"{"language": "en"}"#, "audio must be base64 text"),
        (r#"{"audio": 12}"#, "audio must be base64 text"),
        (r#"{"audio": "not base64!"}"#, "audio must be base64 text"),
        (r#"{"audio": ""}"#, "no audio to transcribe"),
        (
            r#"{"audio": "AAAA"}"#,
            "audio must be 16-bit samples: an even number of bytes",
        ),
        (
            wrong_language.as_str(),
            "language must be a code such as es or en-US",
        ),
    ] {
        assert_eq!(
            phone.post("/api/transcribe", &own, body),
            refusal(400, why, "invalid_request"),
            "{body}"
        );
    }
    assert_eq!(
        phone.post("/api/transcribe/preload", &own, "[]"),
        refusal(400, "the body must be a JSON object", "invalid_request")
    );
    assert!(!phone.voice().busy());
}

/// One phone transcription at a time: another while it runs is told to try
/// again, and goes once it has ended.
#[cfg(unix)]
#[test]
fn one_phone_transcription_runs_at_a_time() {
    let (scratch, dictation, signals, _spawned) =
        stand_in::staged("web-one", json!({}), &[("RUN_GATE", "1")], |_| {});
    let phone = Phone::serve(&scratch.0, dictation);
    let own = phone.own();
    std::thread::scope(|scope| {
        let first = scope.spawn(|| phone.post("/api/transcribe", &own, &spoken(1600)));
        stand_in::signalled(&signals, "running-1-1");
        assert!(phone.voice().busy());
        assert_eq!(
            phone.post("/api/transcribe", &own, &spoken(800)),
            refusal(503, UNDER_WAY, "voice_unavailable")
        );
        stand_in::open(&signals, "run-1-1");
        assert_eq!(first.join().unwrap(), heard(1600));
    });
    assert!(!phone.voice().busy());
    stand_in::open(&signals, "run-1-2");
    assert_eq!(
        phone.post("/api/transcribe", &own, &spoken(800)),
        heard(800)
    );
}

/// Phone access turned off and on while a phone's transcription runs: the
/// phone's turn is still that one's, so another phone is told to try
/// again instead of waiting behind it.
#[cfg(unix)]
#[test]
fn the_phone_turn_outlives_a_restart_of_phone_access() {
    let (scratch, dictation, signals, _spawned) =
        stand_in::staged("web-restart", json!({}), &[("RUN_GATE", "1")], |_| {});
    let mut phone = Phone::serve(&scratch.0, dictation.clone());
    let own = phone.own();
    let again = scratch.0.join("again");
    std::fs::create_dir_all(&again).unwrap();
    std::thread::scope(|scope| {
        let (port, prefix) = (phone.port, phone.prefix.clone());
        let first = scope.spawn(move || {
            let request = format!(
                "POST /{prefix}/api/transcribe HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{own}\
                 Content-Length: {}\r\n\r\n{}",
                spoken(1600).len(),
                spoken(1600)
            );
            let mut socket = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let _ = socket.write_all(request.as_bytes());
            let mut answer = Vec::new();
            let _ = socket.read_to_end(&mut answer);
            read(&String::from_utf8_lossy(&answer))
        });
        stand_in::signalled(&signals, "running-1-1");
        phone.running.take().unwrap().stop();
        let restarted = Phone::serve(&again, dictation.clone());
        // Were it to wait, it would be told it waited too long instead.
        restarted
            .voice()
            .set_times(|times| times.wait = Duration::from_millis(300));
        assert_eq!(
            restarted.post("/api/transcribe", &restarted.own(), &spoken(800)),
            refusal(503, UNDER_WAY, "voice_unavailable")
        );
        stand_in::open(&signals, "run-1-1");
        assert_eq!(first.join().unwrap(), heard(1600));
    });
}

/// A phone that leaves while its transcription waits for the model frees
/// its place at once: the next one goes, and is the only audio the worker
/// gets.
#[cfg(unix)]
#[test]
fn a_phone_that_leaves_while_its_transcription_waits_frees_its_place() {
    let (scratch, dictation, signals, _spawned) =
        stand_in::staged("web-left", json!({}), &[("LOAD_GATE", "1")], |_| {});
    let phone = Phone::serve(&scratch.0, dictation);
    let own = phone.own();
    let mut leaving = TcpStream::connect(("127.0.0.1", phone.port)).unwrap();
    leaving
        .write_all(
            phone
                .request("POST", "/api/transcribe", &own, &spoken(1600))
                .as_bytes(),
        )
        .unwrap();
    stand_in::signalled(&signals, "pid-1");
    assert!(phone.voice().busy());
    drop(leaving);
    until("the place is freed", || !phone.voice().busy());
    std::thread::scope(|scope| {
        let next = scope.spawn(|| phone.post("/api/transcribe", &own, &spoken(800)));
        until("the next one waits", || phone.voice().busy());
        stand_in::open(&signals, "load-1");
        assert_eq!(next.join().unwrap(), heard(800));
    });
    assert!(signals.join("running-1-1").exists());
    assert!(
        !signals.join("running-1-2").exists(),
        "the audio of the phone that left never ran"
    );
}

/// A transcription that waits past its time for a turn (the model still
/// loading here) is told it took too long, and frees the phone's turn; the
/// load goes on, and the next transcription is answered.
#[cfg(unix)]
#[test]
fn a_transcription_that_waits_too_long_for_its_turn_is_told_so() {
    let (scratch, dictation, signals, _spawned) =
        stand_in::staged("web-late", json!({}), &[("LOAD_GATE", "1")], |_| {});
    let phone = Phone::serve(&scratch.0, dictation);
    phone
        .voice()
        .set_times(|times| times.wait = Duration::from_secs(1));
    let own = phone.own();
    assert_eq!(
        phone.post("/api/transcribe", &own, &spoken(800)),
        refusal(504, supervisor::LATE, "voice_unavailable")
    );
    assert!(!phone.voice().busy());
    stand_in::open(&signals, "load-1");
    assert_eq!(
        phone.post("/api/transcribe", &own, &spoken(800)),
        heard(800)
    );
    assert!(
        !signals.join("running-1-2").exists(),
        "the late one never ran"
    );
}

/// A run that started within its time for a turn answers what it comes to,
/// however long it takes: its own failure here, never that it took too
/// long to start.
#[cfg(unix)]
#[test]
fn a_run_that_started_in_time_answers_its_own_failure_however_long_it_takes() {
    let (scratch, dictation, signals, _spawned) = stand_in::staged(
        "web-runlate",
        json!({}),
        &[("RUN_GATE", "1"), ("FAIL_ON", "1-2")],
        |_| {},
    );
    let phone = Phone::serve(&scratch.0, dictation);
    let own = phone.own();
    // The model loaded, so the next one starts at once.
    stand_in::open(&signals, "run-1-1");
    assert_eq!(
        phone.post("/api/transcribe", &own, &spoken(800)),
        heard(800)
    );
    phone
        .voice()
        .set_times(|times| times.wait = Duration::from_secs(1));
    std::thread::scope(|scope| {
        let failing = scope.spawn(|| phone.post("/api/transcribe", &own, &spoken(800)));
        stand_in::signalled(&signals, "running-1-2");
        // Past its time for a turn, while it runs.
        std::thread::sleep(Duration::from_millis(1500));
        stand_in::open(&signals, "run-1-2");
        assert_eq!(
            failing.join().unwrap(),
            refusal(502, "the model refused it", "decode_failed")
        );
    });
    assert!(!phone.voice().busy());
}

/// A phone that leaves while its transcription runs frees the phone's turn
/// at once: the next phone's transcription isn't told one is under way; it
/// waits for the host's run (which ends on its own) and is then answered.
#[cfg(unix)]
#[test]
fn a_phone_that_leaves_mid_run_frees_the_phone_turn_at_once() {
    let (scratch, dictation, signals, _spawned) =
        stand_in::staged("web-midrun", json!({}), &[("RUN_GATE", "1")], |_| {});
    let phone = Phone::serve(&scratch.0, dictation);
    let own = phone.own();
    let mut leaving = TcpStream::connect(("127.0.0.1", phone.port)).unwrap();
    leaving
        .write_all(
            phone
                .request("POST", "/api/transcribe", &own, &spoken(1600))
                .as_bytes(),
        )
        .unwrap();
    stand_in::signalled(&signals, "running-1-1");
    assert!(phone.voice().busy());
    drop(leaving);
    until("the phone's turn is freed while the run goes on", || {
        !phone.voice().busy()
    });
    std::thread::scope(|scope| {
        let next = scope.spawn(|| phone.post("/api/transcribe", &own, &spoken(800)));
        until("the next one takes the turn", || phone.voice().busy());
        stand_in::open(&signals, "run-1-1");
        stand_in::signalled(&signals, "running-1-2");
        stand_in::open(&signals, "run-1-2");
        assert_eq!(next.join().unwrap(), heard(800));
    });
    assert!(!phone.voice().busy());
}

/// The phone hears the end of its answer as soon as it is written, however
/// seldom its connection is looked at meanwhile.
#[cfg(unix)]
#[test]
fn the_phone_hears_the_end_of_its_answer_at_once() {
    let (scratch, dictation, _signals, _spawned) =
        stand_in::staged("web-end", json!({}), &[], |_| {});
    let phone = Phone::serve(&scratch.0, dictation);
    phone
        .voice()
        .set_times(|times| times.watch = Duration::from_secs(20));
    let started = Instant::now();
    assert_eq!(
        phone.post("/api/transcribe", &phone.own(), &spoken(800)),
        heard(800)
    );
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "the connection closed only after {:?}",
        started.elapsed()
    );
}

/// A body whose length isn't told honestly is refused: one sent in chunks
/// (411), and one longer than its `Content-Length`, read only as far as
/// that says (not the JSON object it should be: 400); either way the
/// phone's turn is free afterwards. Unix only: what these leave unread may
/// reset the connection before Windows lets the answer be read.
#[cfg(unix)]
#[test]
fn a_transcription_without_an_honest_length_is_refused() {
    let (scratch, dictation) = stand_in::setup(
        "web-length",
        json!({}),
        stand_in::no_worker(stand_in::no_fetch()),
    );
    let phone = Phone::serve(&scratch.0, dictation);
    let own = phone.own();
    let body = spoken(400_000);
    // Refused on its head alone: the chunks follow the answer.
    let chunked = format!(
        "POST /{}/api/transcribe HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{own}\
         Transfer-Encoding: chunked\r\n\r\n",
        phone.prefix, phone.port
    );
    let chunks = format!("{:x}\r\n{body}\r\n0\r\n\r\n", body.len());
    assert_eq!(
        read(&phone.raw_then(&chunked, &chunks)),
        (
            411,
            json!({"error": "a body must come with a Content-Length"})
        )
    );
    // Answered after the 20 bytes its Content-Length tells: the rest of
    // the longer body follows the answer, never read.
    let lie = format!(
        "POST /{}/api/transcribe HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{own}\
         Content-Length: 20\r\n\r\n{}",
        phone.prefix,
        phone.port,
        &body[..20]
    );
    assert_eq!(
        read(&phone.raw_then(&lie, &body[20..])),
        refusal(400, "the body must be a JSON object", "invalid_request")
    );
    assert!(!phone.voice().busy());
}

/// A body slower than its deadline is refused once that runs out (408),
/// and the phone's turn stays free.
#[test]
fn a_transcription_whose_body_is_too_slow_is_refused() {
    let (scratch, dictation) = stand_in::setup(
        "web-slow",
        json!({}),
        stand_in::no_worker(stand_in::no_fetch()),
    );
    let phone = Phone::serve(&scratch.0, dictation);
    phone
        .voice()
        .set_times(|times| times.body = Duration::from_millis(300));
    let slow = format!(
        "POST /{}/api/transcribe HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{}\
         Content-Length: 100\r\n\r\n{{\"audio\": ",
        phone.prefix,
        phone.port,
        phone.own()
    );
    let started = Instant::now();
    assert_eq!(
        read(&phone.raw(&slow)),
        (408, json!({"error": "the request took too long"}))
    );
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
    assert!(!phone.voice().busy());
}

/// While two bodies over 1 MiB are read, a third transcription that large
/// is refused from its head (503); once they go, the places are free.
#[test]
fn a_third_large_transcription_is_refused_while_two_are_read() {
    let _serial = super::super::LARGE_TESTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let (scratch, dictation) = stand_in::setup(
        "web-large",
        json!({}),
        stand_in::no_worker(stand_in::no_fetch()),
    );
    let phone = Phone::serve(&scratch.0, dictation);
    let head = |length: usize| {
        format!(
            "POST /{}/api/transcribe HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{}\
             Content-Length: {length}\r\n\r\n",
            phone.prefix,
            phone.port,
            phone.own()
        )
    };
    let large = || super::super::LARGE_READING.load(Ordering::SeqCst);
    let holding: Vec<TcpStream> = (0..2)
        .map(|_| {
            let mut socket = TcpStream::connect(("127.0.0.1", phone.port)).unwrap();
            let started = format!("{}0123456789", head(2_000_000));
            socket.write_all(started.as_bytes()).unwrap();
            socket
        })
        .collect();
    until("both large places are taken", || large() == 2);
    assert_eq!(
        read(&phone.raw(&head(spoken(600_000).len()))),
        (503, json!({"error": "too many large requests at once"}))
    );
    drop(holding);
    until("the large places are free", || large() == 0);
    assert!(!phone.voice().busy());
}

/// Once dictation stops, a transcription and a preload are told so, to
/// try again later (503).
#[test]
fn a_transcription_once_dictation_stops_is_told_to_try_again_later() {
    let (scratch, dictation) = stand_in::setup(
        "web-stopping",
        json!({}),
        stand_in::no_worker(stand_in::no_fetch()),
    );
    let phone = Phone::serve(&scratch.0, dictation.clone());
    dictation.shutdown();
    let own = phone.own();
    let stopping = refusal(503, supervisor::STOPPING, "voice_unavailable");
    assert_eq!(phone.post("/api/transcribe", &own, &spoken(800)), stopping);
    assert_eq!(phone.post("/api/transcribe/preload", &own, "{}"), stopping);
    assert!(!phone.voice().busy());
}

/// A transcription past dictation's places to wait (taken by this
/// machine's own clients here) is told it is busy, to try again (503).
#[cfg(unix)]
#[test]
fn a_transcription_past_dictations_places_to_wait_is_told_it_is_busy() {
    let (scratch, dictation, signals, _spawned) =
        stand_in::staged("web-busy", json!({}), &[("RUN_GATE", "1")], |_| {});
    let phone = Phone::serve(&scratch.0, dictation.clone());
    let mut runs = vec![stand_in::transcribing(&dictation, 1)];
    stand_in::signalled(&signals, "running-1-1");
    runs.extend((0..supervisor::MAX_WAITING).map(|_| stand_in::transcribing(&dictation, 1)));
    until("dictation's places to wait are taken", || {
        stand_in::waiting(&dictation) == supervisor::MAX_WAITING
    });
    assert_eq!(
        phone.post("/api/transcribe", &phone.own(), &spoken(800)),
        refusal(503, supervisor::BUSY, "voice_unavailable")
    );
    assert!(!phone.voice().busy());
    for run in 1..=supervisor::MAX_WAITING + 1 {
        stand_in::open(&signals, &format!("run-1-{run}"));
    }
    for run in runs {
        assert_eq!(stand_in::joined(run), Ok("1 auto verbatim".into()));
    }
}

/// Dictation's refusals by their kind, as the shared texts tell them:
/// busy or stopping is to try again later (503), a wait for a turn that
/// ran out 504, both voice unavailable; any other (the engine's own) 502,
/// whose code is why dictation as it stands can't transcribe (no model,
/// no engine), else a failed decode.
#[test]
fn dictations_refusals_answer_by_their_kind() {
    use VoiceCode::*;
    for (why, unready, status, code) in [
        (supervisor::BUSY, None, 503, VoiceUnavailable),
        (
            supervisor::STOPPING,
            Some(NotInstalled),
            503,
            VoiceUnavailable,
        ),
        (supervisor::LATE, None, 504, VoiceUnavailable),
        ("the model refused it", None, 502, DecodeFailed),
        (
            "choose a dictation model first",
            Some(NotInstalled),
            502,
            NotInstalled,
        ),
        ("not yet", Some(VoiceUnavailable), 502, VoiceUnavailable),
    ] {
        assert_eq!(
            refused(why.to_string(), unready),
            (status, why.to_string(), code)
        );
    }
}

/// A transcription or a preload with no model chosen, the chosen one not
/// downloaded, or an engine that isn't there yet is refused (502, as
/// before) with the code for it; a model there that fails to load is a
/// failed decode. None reaches a worker (there is none here).
#[test]
fn a_missing_model_or_engine_is_refused_by_its_code() {
    for (name, settings, code) in [
        ("web-nomodel", json!({"model": null}), "not_installed"),
        (
            "web-notdownloaded",
            json!({"model": "whisper-small-q5_k_m"}),
            "not_installed",
        ),
        (
            "web-noengine",
            json!({"engine": "gentle-voice"}),
            "voice_unavailable",
        ),
        ("web-noload", json!({}), "decode_failed"),
    ] {
        let (scratch, dictation) =
            stand_in::setup(name, settings, stand_in::no_worker(stand_in::no_fetch()));
        let phone = Phone::serve(&scratch.0, dictation);
        let own = phone.own();
        for (target, body) in [
            ("/api/transcribe", spoken(800)),
            ("/api/transcribe/preload", "{}".to_string()),
        ] {
            if (target, code) == ("/api/transcribe/preload", "decode_failed") {
                // A preload starts the load and answers at once.
                continue;
            }
            let (status, answer) = phone.post(target, &own, &body);
            assert_eq!(
                (status, &answer["code"]),
                (502, &json!(code)),
                "{name} {target}"
            );
            assert!(answer["error"].is_string(), "{name} {target}: {answer}");
        }
        assert!(!phone.voice().busy());
    }
}

/// Audio the model heard no words in is answered as before (200, its
/// empty text and times) with the code `no_speech`.
#[cfg(unix)]
#[test]
fn audio_with_no_words_is_answered_no_speech() {
    let (scratch, dictation, _signals, _spawned) =
        stand_in::staged("web-nospeech", json!({}), &[("EMPTY_ON", "1-1")], |_| {});
    let phone = Phone::serve(&scratch.0, dictation);
    let own = phone.own();
    assert_eq!(
        phone.post("/api/transcribe", &own, &spoken(800)),
        (
            200,
            json!({"text": "", "ms": 1, "audioMs": 50, "code": "no_speech"})
        )
    );
    // Words come back without a code.
    assert_eq!(
        phone.post("/api/transcribe", &own, &spoken(800)),
        heard(800)
    );
}

/// `GET /api/transcribe/status` reads the voice contract's status from the
/// host's dictation, behind Phone access's gates for a read: the prefix,
/// the owner, a GET only.
#[test]
fn the_voice_status_reads_as_the_contract_and_only_through_phone_access() {
    let (scratch, dictation) = stand_in::setup(
        "web-status",
        json!({}),
        stand_in::no_worker(stand_in::no_fetch()),
    );
    let phone = Phone::serve(&scratch.0, dictation.clone());
    let ready = json!({"installed": true, "installing": false, "download": null, "error": null});
    assert_eq!(phone.get("/api/transcribe/status", ""), (200, ready));
    dictation.change(&json!({"model": null})).unwrap();
    assert_eq!(
        phone.get("/api/transcribe/status", ""),
        (
            200,
            json!({"installed": false, "installing": false, "download": null, "error": null})
        )
    );
    // Someone who isn't this machine's owner in Tailscale.
    let intruder = "Tailscale-User-Login: intruder@example.com\r\n";
    assert_eq!(phone.get("/api/transcribe/status", intruder).0, 403);
    // Not under the prefix.
    let elsewhere = phone
        .request("GET", "/api/transcribe/status", "", "")
        .replacen(&format!("/{}", phone.prefix), "", 1);
    assert_eq!(read(&phone.raw(&elsewhere)).0, 404);
    // Only a GET.
    assert_eq!(
        phone.post("/api/transcribe/status", &phone.own(), "{}").0,
        405
    );
}

/// The POST gates and refusal statuses of /api/transcribe and its preload,
/// pinned so the coded answers never move a status.
mod post_gates {
    use super::*;

    /// Every POST gate and coded refusal status of /api/transcribe and
    /// /api/transcribe/preload, as numbers only, so baseline and candidate
    /// compare.
    #[test]
    fn post_statuses_unchanged() {
        let (scratch, dictation) = stand_in::setup(
            "vp-post",
            json!({"model": null}),
            stand_in::no_worker(stand_in::no_fetch()),
        );
        let phone = Phone::serve(&scratch.0, dictation);
        let own = phone.own();
        let json_ct = "Content-Type: application/json\r\n";
        let mut seen = Vec::new();
        for target in ["/api/transcribe", "/api/transcribe/preload"] {
            let body = if target == "/api/transcribe" {
                spoken(800)
            } else {
                "{}".to_string()
            };
            let cases: Vec<(&str, String, String)> = vec![
                ("own", own.clone(), body.clone()),
                ("malformed", own.clone(), "[]".to_string()),
                (
                    "cross-origin",
                    format!("{json_ct}Origin: https://evil.example\r\n"),
                    body.clone(),
                ),
                (
                    "cross-site",
                    format!("{json_ct}Sec-Fetch-Site: cross-site\r\n"),
                    body.clone(),
                ),
                (
                    "intruder",
                    format!("{json_ct}Tailscale-User-Login: intruder@example.com\r\n"),
                    body.clone(),
                ),
                (
                    "text/plain",
                    "Content-Type: text/plain\r\n".to_string(),
                    body.clone(),
                ),
            ];
            for (name, headers, body) in cases {
                let (status, answer) = phone.post(target, &headers, &body);
                println!("PROBE {target} {name} -> {status} {answer}");
                seen.push(status);
            }
            let foreign = phone.request("POST", target, &own, &body).replacen(
                &format!("Host: 127.0.0.1:{}", phone.port),
                "Host: evil.example",
                1,
            );
            let (status, answer) = read(&phone.raw(&foreign));
            println!("PROBE {target} foreign-host -> {status} {answer}");
            seen.push(status);
            let get = phone.request("GET", target, "", "");
            let (status, answer) = read(&phone.raw(&get));
            println!("PROBE {target} GET -> {status} {answer}");
            seen.push(status);
            let big = format!(
                "POST /{}{target} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{own}Content-Length: {}\r\n\r\n",
                phone.prefix,
                phone.port,
                if target == "/api/transcribe" {
                    LIMIT + 1
                } else {
                    1024 * 1024 + 1
                }
            );
            let (status, answer) = read(&phone.raw(&big));
            println!("PROBE {target} oversize -> {status} {answer}");
            seen.push(status);
        }
        assert_eq!(
            seen,
            [
                502, 400, 403, 403, 403, 415, 403, 405, 413, 502, 400, 403, 403, 403, 415, 403,
                405, 413
            ]
        );
    }
}

/// GET /api/transcribe/status behind Phone access: its gates, and a body
/// holding only the voice contract's status fields.
mod status_route {
    use super::*;

    fn get_as(phone: &Phone, target: &str, host: &str, headers: &str) -> (u16, Value) {
        let req = format!(
            "GET /{}{target} HTTP/1.1\r\nHost: {host}\r\n{headers}Content-Length: 0\r\n\r\n",
            phone.prefix
        );
        read(&phone.raw(&req))
    }

    fn contract_only(body: &Value) {
        let mut keys: Vec<&String> = body.as_object().unwrap().keys().collect();
        keys.sort();
        assert_eq!(
            keys,
            ["download", "error", "installed", "installing"],
            "{body}"
        );
        assert!(
            body["installed"].is_boolean() && body["installing"].is_boolean(),
            "{body}"
        );
        match &body["download"] {
            Value::Null => {}
            Value::Object(d) => {
                let mut k: Vec<&String> = d.keys().collect();
                k.sort();
                assert_eq!(k, ["done_bytes", "total_bytes"]);
                assert!(d.values().all(Value::is_u64));
            }
            other => panic!("download {other}"),
        }
        match &body["error"] {
            Value::Null => {}
            Value::String(code) => {
                assert!(VoiceCode::ALL.iter().any(|c| c.as_str() == code), "{code}")
            }
            other => panic!("error {other}"),
        }
    }

    #[test]
    fn status_gates() {
        let (scratch, dictation) = stand_in::setup(
            "vp-gates",
            json!({}),
            stand_in::no_worker(stand_in::no_fetch()),
        );
        let phone = Phone::serve(&scratch.0, dictation);
        let host = format!("127.0.0.1:{}", phone.port);
        for target in ["/api/transcribe/status", "/api/push"] {
            for (name, h, headers, want) in [
                ("foreign-host", "evil.example", "", 403u16),
                ("foreign-ts-host", "other.tail1234.ts.net", "", 403),
                ("no-host", "", "", 403),
                (
                    "intruder",
                    host.as_str(),
                    "Tailscale-User-Login: intruder@example.com\r\n",
                    403,
                ),
            ] {
                let (status, answer) = get_as(&phone, target, h, headers);
                println!("PROBE GET {target} {name} -> {status} {answer}");
                assert_eq!(status, want, "{target} {name}");
            }
            let wrong = format!(
                "GET /{}{target} HTTP/1.1\r\nHost: {host}\r\n\r\n",
                "0".repeat(phone.prefix.len())
            );
            let none = format!("GET {target} HTTP/1.1\r\nHost: {host}\r\n\r\n");
            let short = format!(
                "GET /{}{target} HTTP/1.1\r\nHost: {host}\r\n\r\n",
                &phone.prefix[..phone.prefix.len() - 1]
            );
            for (name, req) in [
                ("wrong-prefix", wrong),
                ("no-prefix", none),
                ("short-prefix", short),
            ] {
                let (status, answer) = read(&phone.raw(&req));
                println!("PROBE GET {target} {name} -> {status} {answer}");
                assert_eq!(status, 404, "{target} {name}");
            }
        }
        // A GET from another site's page: the same rule as any GET (not
        // same-site checked; no CORS headers, which `read` asserts).
        let cross = "Origin: https://evil.example\r\nSec-Fetch-Site: cross-site\r\n";
        let (a, body) = get_as(&phone, "/api/transcribe/status", &host, cross);
        let (b, push) = get_as(&phone, "/api/push", &host, cross);
        println!("PROBE cross-site GET status -> {a} {body}; push -> {b} {push}");
        assert_ne!(b, 403);
        assert_eq!(a, 200);
        for method in ["POST", "PUT", "DELETE", "PATCH"] {
            let req = format!(
                "{method} /{}/api/transcribe/status HTTP/1.1\r\nHost: {host}\r\n{}Content-Length: 2\r\n\r\n{{}}",
                phone.prefix,
                phone.own()
            );
            let (status, answer) = read(&phone.raw(&req));
            println!("PROBE {method} status -> {status} {answer}");
            assert_eq!(status, 405, "{method}");
        }
        let req = format!(
            "POST /{}/api/transcribe/status HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nOrigin: https://evil.example\r\nContent-Length: 2\r\n\r\n{{}}",
            phone.prefix
        );
        assert_eq!(
            read(&phone.raw(&req)).0,
            403,
            "cross-origin POST before 405"
        );
        let (status, body) = get_as(&phone, "/api/transcribe/status?x=1", &host, "");
        println!("PROBE query -> {status} {body}");
        assert_eq!(status, 200);
        assert_eq!(get_as(&phone, "/api/transcribe/status/", &host, "").0, 404);
        assert_eq!(get_as(&phone, "/api/transcribe/STATUS", &host, "").0, 404);
        let big = format!(
            "GET /{}/api/transcribe/status HTTP/1.1\r\nHost: {host}\r\nContent-Length: {}\r\n\r\n",
            phone.prefix,
            1024 * 1024 + 1
        );
        assert_eq!(read(&phone.raw(&big)).0, 413);
    }

    #[test]
    fn status_without_owner_when_not_local() {
        let (scratch, dictation) = stand_in::setup(
            "vp-owner",
            json!({}),
            stand_in::no_worker(stand_in::no_fetch()),
        );
        let bound = bind(0, &scratch.0).unwrap();
        let port = bound.listeners[0].local_addr().unwrap().port();
        let hub = Hub::start(Paths::in_dir(&scratch.0), "vp-owner".into(), &[]);
        let running = bound.serve(hub.clone(), dictation, false).unwrap();
        let phone = Phone {
            port,
            prefix: running.prefix.clone(),
            running: Some(running),
            hub,
        };
        for target in ["/api/transcribe/status", "/api/push"] {
            let (status, answer) = phone.get(target, "");
            println!("PROBE not-local no-login GET {target} -> {status} {answer}");
            assert_eq!(status, 403);
        }
    }

    #[test]
    fn status_body_leaks_nothing() {
        for (name, settings, want_error) in [
            ("vp-leak-noload", json!({}), Some("decode_failed")),
            ("vp-leak-nomodel", json!({"model": null}), None),
            (
                "vp-leak-notdl",
                json!({"model": "whisper-small-q5_k_m"}),
                None,
            ),
            (
                "vp-leak-noengine",
                json!({"engine": "gentle-voice"}),
                Some("voice_unavailable"),
            ),
        ] {
            let (scratch, dictation) =
                stand_in::setup(name, settings, stand_in::no_worker(stand_in::no_fetch()));
            let phone = Phone::serve(&scratch.0, dictation.clone());
            let (st, refused) = phone.post("/api/transcribe", &phone.own(), &spoken(800));
            println!("PROBE {name} transcribe -> {st} {refused}");
            let reason = refused["error"].as_str().unwrap_or_default().to_string();
            let full = dictation.status();
            let raw = phone.raw(&phone.request("GET", "/api/transcribe/status", "", ""));
            let (status, body) = read(&raw);
            println!(
                "PROBE {name} status -> {status} {body} (internal state {:?})",
                full.state
            );
            assert_eq!(status, 200);
            contract_only(&body);
            assert_eq!(body["error"].as_str(), want_error, "{name}");
            let text = body.to_string();
            assert!(
                reason.is_empty() || !text.contains(&reason),
                "{name}: {text}"
            );
            for needle in ["/", "\\", "whisper", "ggml", ".bin", "vulkan", "cuda"] {
                assert!(
                    !text.to_lowercase().contains(needle),
                    "{name}: {needle} in {text}"
                );
            }
            for device in &full.devices {
                assert!(!text.contains(&device.name), "{name}: device");
            }
            if let Some(model) = &full.settings.model {
                assert!(!text.contains(model.as_str()), "{name}: model id");
            }
        }
    }
}
