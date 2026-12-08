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
//! machine once its connection is lost, closes its dialog. The answer names
//! this computer: "this computer" to its own server, its host name to
//! another machine's (whose server names a paired or tailnet caller
//! itself). When another client answered a request shown here, who did
//! (`secret_answered`) goes on to the tab following its session, which
//! says so.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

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

/// Where routed requests go, and the ones shown, by machine and server id.
#[derive(Default)]
pub(super) struct Secrets {
    /// The window's request loop (`app/mod.rs`); none before it runs.
    window: Option<async_channel::Sender<Incoming>>,
    /// The app's id of each request shown and not answered yet: its answer
    /// takes it out, on the thread that sends it.
    shown: Arc<Mutex<HashMap<Shown, u64>>>,
}

/// Hand the servers' `gentle-secret` requests to `window`.
pub(crate) fn route_to(window: async_channel::Sender<Incoming>, cx: &mut App) {
    if cx.has_global::<Remote>() {
        cx.global_mut::<Remote>().secrets.window = Some(window);
    }
}

/// Take `message` from machine `fingerprint` when it is a `gentle-secret`
/// request or its end: whether it was taken. Who answered a request still
/// shown here from that machine isn't: it goes on to the tab following the
/// session.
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
    let handed = secrets.window.as_ref().is_some_and(|window| {
        window
            .try_send(Incoming::ServedSecret {
                id: local,
                machine: fingerprint.to_string(),
                session: session.to_string(),
                request,
                reply,
            })
            .is_ok()
    });
    let key = (fingerprint.to_string(), id.to_string());
    if handed {
        secrets.shown.lock().unwrap().insert(key.clone(), local);
    }
    let shown = secrets.shown.clone();
    let session = session.to_string();
    let _ = std::thread::Builder::new()
        .name("secret-answer".into())
        .spawn(move || {
            // The dialog dropped unanswered (the window closed): `closed`.
            let given = answers
                .recv()
                .unwrap_or_else(|_| error("closed", "the app closed the dialog without answering"));
            {
                let mut shown = shown.lock().unwrap();
                // Only this dialog's: once its machine was lost, the same
                // server id may be another request's by now.
                if shown.get(&key) == Some(&local) {
                    shown.remove(&key);
                }
            }
            answer(&connection, &session, &key.1, &by, given);
        });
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
/// request machine `fingerprint`'s server had shown here: one this app
/// answered left `shown` before its answer went.
fn answered_elsewhere(fingerprint: &str, message: &Value, cx: &App) -> bool {
    cx.try_global::<Remote>().is_some_and(|remote| {
        message["id"].as_str().is_some_and(|id| {
            let key = (fingerprint.to_string(), id.to_string());
            remote.secrets.shown.lock().unwrap().contains_key(&key)
        })
    })
}

/// Send `given` as the answer to request `id`, naming this computer `by`,
/// then overwrite the value.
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
    let local = secrets.shown.lock().unwrap().remove(&key);
    if let (Some(local), Some(window)) = (local, &secrets.window) {
        let _ = window.try_send(Incoming::SecretGone { id: local });
    }
}

/// Machine `fingerprint`'s connection is gone: every dialog its server
/// asked for closes; other machines' stay.
pub(super) fn lost(fingerprint: &str, cx: &mut App) {
    if !cx.has_global::<Remote>() {
        return;
    }
    let secrets = &cx.global::<Remote>().secrets;
    let closed: Vec<u64> = {
        let mut shown = secrets.shown.lock().unwrap();
        let theirs: Vec<Shown> = shown
            .keys()
            .filter(|(machine, _)| machine == fingerprint)
            .cloned()
            .collect();
        theirs.iter().filter_map(|key| shown.remove(key)).collect()
    };
    for local in closed {
        if let Some(window) = &secrets.window {
            let _ = window.try_send(Incoming::SecretGone { id: local });
        }
    }
}
