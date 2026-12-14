//! `gentle-secret` requests a server routes here by the asking agent's
//! token, for the tabs following its sessions (every tab following a
//! server's session attaches taking secrets, [`super::follow`]): this
//! machine's server, for its local tabs, and another machine's (over SSH,
//! the tailnet or a pairing link), for the tabs following that machine's
//! sessions. Each goes to the window under an id of the app's own
//! (`instance::next_secret_id`, shared with the requests that come over
//! the instance record, so two machines numbering theirs alike never
//! meet), as `Incoming::ServedSecret` naming the machine; the dialog's
//! answer goes back over that machine's connection under that server's
//! id, and a request that server says is gone, or every request of a
//! machine once its connection is lost, closes its dialog. A dialog that
//! closes after its request stopped being this app's sends nothing back.
//!
//! What the window can't show is still answered, as an error: no tab
//! follows the session (`no_session`), its conversation already shows a
//! dialog (`busy`), the window is gone (`closed`). The server takes an
//! error answer as this app declining: other clients still showing it may
//! answer, and if this app was the last one showing it, the server offers
//! it again to the session's other clients still there, or, with none,
//! ends it with this app's error.
//!
//! The answer names this computer: "this computer" to its own server, its
//! host name to another machine's (whose server names a paired or tailnet
//! caller itself). When another client answered a request shown here, who
//! did (`secret_answered`) goes on to the tab following its session, which
//! says so; the server never tells the client whose answer won.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gentle_core::remote_machines::THIS_MACHINE;
use gentle_core::secret::{Request, error, wipe_answer};
use gpui_kit::App;
use pi_rpc::remote::Connection;
use pi_rpc::remote::relay as wire;
use serde_json::Value;

use super::Remote;
use crate::platform::instance::{self, Incoming};

/// A request shown here: the machine whose server asked (its key) and that
/// server's id for it.
type Shown = (String, String);

/// How long a request this app replied to is remembered, so who answered
/// it in the end still reaches its tab: long enough for the owner to get to
/// the phone after this app declined, short enough that the record stays
/// small.
const REPLIED_FOR: Duration = Duration::from_secs(10 * 60);

/// Where routed requests go, and the ones shown, by machine and server id.
/// Kept across remote access being set up again ([`kept`]).
#[derive(Default, Clone)]
pub(super) struct Secrets {
    /// The window's request loop (`app/mod.rs`); none before it runs.
    window: Option<async_channel::Sender<Incoming>>,
    ledger: Arc<Mutex<Ledger>>,
}

/// The requests shown here, under one lock, so a request moving from
/// shown to replied is never in neither.
#[derive(Default)]
struct Ledger {
    /// The app's id of each request shown and not answered yet: its answer
    /// takes it out, on the thread that sends it.
    shown: HashMap<Shown, u64>,
    /// Requests this app replied to, and when; `true` for an answer the
    /// user gave here (a value, a cancel, a confirm), `false` for an error
    /// that declined it.
    replied: HashMap<Shown, (Instant, bool)>,
}

/// The routing to keep when remote access is set up again: the window's
/// route and the requests shown (their dialogs still wait).
pub(super) fn kept(cx: &App) -> Secrets {
    cx.try_global::<Remote>()
        .map(|remote| remote.secrets.clone())
        .unwrap_or_default()
}

/// Hand the servers' `gentle-secret` requests to `window`.
pub(crate) fn route_to(window: async_channel::Sender<Incoming>, cx: &mut App) {
    if cx.has_global::<Remote>() {
        cx.global_mut::<Remote>().secrets.window = Some(window);
    } else {
        eprintln!(
            "gentle-shell-gpui: remote access isn't set up, so no server's secret request can reach the window"
        );
    }
}

/// Take `message` from machine `fingerprint` when it is a `gentle-secret`
/// request or its end: whether it was taken. Who answered a request shown
/// here from that machine isn't, unless this app's own answer won: it goes
/// on to the tab following the session.
pub(super) fn heard(fingerprint: &str, message: &Value, cx: &mut App) -> bool {
    let kind = message["type"].as_str();
    if kind == Some("secret_answered") {
        return !answered_elsewhere(fingerprint, message, cx);
    }
    if !matches!(kind, Some("secret" | "secret_gone")) {
        return false;
    }
    if !cx.has_global::<Remote>() {
        return true;
    }
    let (Some(session), Some(id)) = (message["session"].as_str(), message["id"].as_str()) else {
        return true;
    };
    if kind == Some("secret") {
        asked(fingerprint, session, id, &message["request"], cx);
    } else {
        gone(fingerprint, id, cx);
    }
    true
}

/// Show request `id` of `session` on machine `fingerprint` in the window;
/// its answer goes back to that machine's server on a thread of its own.
fn asked(fingerprint: &str, session: &str, id: &str, request: &Value, cx: &mut App) {
    let Some(connection) = super::machines::connection_of(fingerprint, cx) else {
        return;
    };
    let by = answered_by(fingerprint);
    let request = match Request::parse(&request.to_string()) {
        Ok(request) => request,
        Err(why) => {
            answer(&connection, session, id, &by, error("bad_request", why));
            return;
        }
    };
    let secrets = &mut cx.global_mut::<Remote>().secrets;
    let local = instance::next_secret_id();
    let (reply, answers) = std::sync::mpsc::channel();
    let handed = match &secrets.window {
        Some(window) => window
            .try_send(Incoming::ServedSecret {
                id: local,
                machine: fingerprint.to_string(),
                session: session.to_string(),
                request,
                reply,
            })
            .is_ok(),
        None => {
            no_window_yet();
            false
        }
    };
    let key = (fingerprint.to_string(), id.to_string());
    if handed {
        secrets
            .ledger
            .lock()
            .unwrap()
            .shown
            .insert(key.clone(), local);
    }
    let ledger = secrets.ledger.clone();
    let session = session.to_string();
    let _ = std::thread::Builder::new()
        .name("secret-answer".into())
        .spawn(move || {
            // The dialog dropped unanswered (the window closed, or never
            // took it): `closed`.
            let mut given = answers
                .recv()
                .unwrap_or_else(|_| error("closed", "the app closed the dialog without answering"));
            {
                let mut ledger = ledger.lock().unwrap();
                // Only this dialog's: once its server said it's gone or its
                // machine was lost, the same server id may be another
                // request's by now, and the server needs nothing more from
                // this one.
                let ours = ledger.shown.get(&key) == Some(&local);
                if handed && !ours {
                    drop(ledger);
                    wipe_answer(&mut given);
                    return;
                }
                // One the window never took is still answered, but a dialog
                // shown under the same server id stays that dialog's.
                if ours {
                    ledger.shown.remove(&key);
                }
                ledger
                    .replied
                    .retain(|_, (at, _)| at.elapsed() < REPLIED_FOR);
                let answered = given.get("error").is_none();
                ledger
                    .replied
                    .insert(key.clone(), (Instant::now(), answered));
            }
            answer(&connection, &session, &key.1, &by, given);
        });
}

/// Say once that a server's request came before the window could take it
/// (it is answered `closed`).
fn no_window_yet() {
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Ordering::Relaxed) {
        eprintln!(
            "gentle-shell-gpui: a server's secret request came before the window could take it; it was answered `closed`"
        );
    }
}

/// Who this computer is to machine `fingerprint`'s server: "this computer"
/// to its own, its host name (without its domain) to another machine's,
/// where "this computer" would name that machine.
fn answered_by(fingerprint: &str) -> String {
    if fingerprint == THIS_MACHINE {
        return wire::BY_THIS_COMPUTER.to_string();
    }
    let name = sysinfo::System::host_name().unwrap_or_default();
    match name.split('.').next() {
        Some(short) if !short.is_empty() => short.to_string(),
        _ => wire::BY_THIS_COMPUTER.to_string(),
    }
}

/// Whether `message` (a `secret_answered`) says another client answered a
/// request machine `fingerprint`'s server showed here: one still shown, or
/// one this app replied to whose reply didn't win (an error declining it,
/// or an answer that came after another client's). The server tells only
/// the clients whose answer lost; a `by` naming this computer after this
/// app's own answer is taken as that answer winning all the same.
fn answered_elsewhere(fingerprint: &str, message: &Value, cx: &App) -> bool {
    let (Some(remote), Some(id)) = (cx.try_global::<Remote>(), message["id"].as_str()) else {
        return false;
    };
    let key = (fingerprint.to_string(), id.to_string());
    let mut ledger = remote.secrets.ledger.lock().unwrap();
    if ledger.shown.contains_key(&key) {
        return true;
    }
    match ledger.replied.remove(&key) {
        Some((_, true)) => {
            let by = wire::answer_label(message["by"].as_str().unwrap_or_default());
            by != answered_by(fingerprint)
        }
        Some((_, false)) => true,
        None => false,
    }
}

/// Send `given` as the answer to request `id`, naming this computer `by`,
/// then overwrite the value. The line `Connection::send` serializes is
/// its own and isn't wiped.
fn answer(connection: &Arc<Connection>, session: &str, id: &str, by: &str, given: Value) {
    let mut message = wire::secret_answer_by(session, id, &Value::Null, by);
    message["answer"] = given;
    let _ = connection.send(&message);
    wipe_answer(&mut message["answer"]);
}

/// Request `id` of machine `fingerprint` needs no answer any more: its
/// dialog closes.
fn gone(fingerprint: &str, id: &str, cx: &mut App) {
    let secrets = &cx.global::<Remote>().secrets;
    let key = (fingerprint.to_string(), id.to_string());
    let local = secrets.ledger.lock().unwrap().shown.remove(&key);
    if let (Some(local), Some(window)) = (local, &secrets.window) {
        let _ = window.try_send(Incoming::SecretGone { id: local });
    }
}

/// Machine `fingerprint`'s connection is gone: every dialog its server
/// asked for closes, and what this app replied to it is forgotten (a
/// server that comes back may number its requests anew); other machines'
/// stay.
pub(super) fn lost(fingerprint: &str, cx: &mut App) {
    if !cx.has_global::<Remote>() {
        return;
    }
    let secrets = &cx.global::<Remote>().secrets;
    let closed: Vec<u64> = {
        let mut ledger = secrets.ledger.lock().unwrap();
        ledger
            .replied
            .retain(|(machine, _), _| machine != fingerprint);
        let theirs: Vec<Shown> = ledger
            .shown
            .keys()
            .filter(|(machine, _)| machine == fingerprint)
            .cloned()
            .collect();
        theirs
            .iter()
            .filter_map(|key| ledger.shown.remove(key))
            .collect()
    };
    for local in closed {
        if let Some(window) = &secrets.window {
            let _ = window.try_send(Incoming::SecretGone { id: local });
        }
    }
}
