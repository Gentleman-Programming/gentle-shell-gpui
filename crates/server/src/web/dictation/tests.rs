//! The phone's dictation through Phone access itself: a server on a port of
//! its own, requests over TCP as the phone's page (or another) sends them,
//! and the supervisor's stand-ins (a shell script as the worker, Unix only;
//! no worker at all where a request must never reach one).

use std::io::{Read as _, Write as _};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use pi_rpc::remote::dictation::{MAX_AUDIO_BASE64, encode_pcm16};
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
fn heard(samples: usize) -> (u16, Value) {
    (
        200,
        json!({"text": format!("{samples} auto verbatim"), "ms": 1, "audioMs": samples / 16}),
    )
}

/// Every file under `state` but the stand-in's signals, sorted.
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
        (400, json!({"error": "audio must be base64 text"}))
    );
    // Longer audio than five minutes, by its length alone.
    let long = json!({"audio": "A".repeat(MAX_AUDIO_BASE64 + 4)}).to_string();
    assert!(long.len() <= LIMIT);
    assert_eq!(
        phone.post("/api/transcribe", &own, &long),
        (
            400,
            json!({"error": "audio must be at most 5 minutes (4800000 samples at 16 kHz)"})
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
            (400, json!({"error": why})),
            "{body}"
        );
    }
    assert_eq!(
        phone.post("/api/transcribe/preload", &own, "[]"),
        (400, json!({"error": "the body must be a JSON object"}))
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
            (503, json!({"error": UNDER_WAY}))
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
