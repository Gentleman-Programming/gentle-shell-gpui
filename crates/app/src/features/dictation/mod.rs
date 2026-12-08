//! Dictation, as this machine's `gentle-shell-server` runs it: the app
//! mirrors how it stands and asks it to act, over the same relay connection
//! Remote access uses (`remote::tell_this_machine`). The server owns the
//! settings (`<server state>/dictation.json`) and every download, so
//! nothing here is saved: each `dictation` message is the whole state, the
//! answer to a request and the push after any change alike.
//!
//! Every request carries an id starting with [`ID_PREFIX`] ([`stamp`]),
//! and the server echoes it on every error the request gets, late ones (a
//! download that failed) included. So dictation takes only the errors
//! whose id starts with it; every other error, with another id or none, is
//! Remote access's.

use std::collections::BTreeSet;

use gpui_kit::{App, Global};
use pi_rpc::remote::dictation::{CatalogEntry, DeviceStatus, DictationStatus, EngineState};
use pi_rpc::remote::relay as wire;
use serde_json::{Value, json};

use crate::features::remote;

#[cfg(test)]
mod tests;

/// What every dictation request's id starts with.
pub const ID_PREFIX: &str = "dictation:";

/// What a download request's action is, before its model's id: one id per
/// model, so its error says which model failed.
const DOWNLOAD: &str = "download:";

/// What last went wrong with a request of this page.
enum Problem {
    /// The server refused it, or couldn't do it, and said why.
    Refused(String),
    /// It never left: this machine's server isn't connected.
    NotSent,
}

#[derive(Default)]
pub struct Dictation {
    /// How the server says dictation stands; `None` until it answers, or
    /// while it isn't connected.
    status: Option<DictationStatus>,
    /// The models the server offers.
    catalog: Vec<CatalogEntry>,
    /// What went wrong with the last request, if anything.
    problem: Option<Problem>,
    /// Models asked for that aren't downloaded yet. Each leaves once a
    /// status lists it as downloaded, or its download's error comes.
    requested: BTreeSet<String>,
    /// Models whose download this page's Cancel stopped: the error that
    /// says so is expected, not shown.
    cancelled: BTreeSet<String>,
    /// A new device list was asked for and hasn't come: the devices known
    /// when it was asked. It ends with the request's error, or a status
    /// that lists other devices or has no download under way.
    devices_asked: Option<Vec<DeviceStatus>>,
}

impl Global for Dictation {}

pub fn get(cx: &App) -> Option<&Dictation> {
    cx.try_global::<Dictation>()
}

impl Dictation {
    /// How the server says dictation stands, once it answered.
    pub fn status(&self) -> Option<&DictationStatus> {
        self.status.as_ref()
    }

    pub fn catalog(&self) -> &[CatalogEntry] {
        &self.catalog
    }

    /// Why the server refused the last request, or couldn't do it.
    pub fn error(&self) -> Option<&str> {
        match &self.problem {
            Some(Problem::Refused(reason)) => Some(reason),
            _ => None,
        }
    }

    /// Whether the last request never left, this machine's server not
    /// being connected.
    pub fn not_sent(&self) -> bool {
        matches!(self.problem, Some(Problem::NotSent))
    }

    /// Whether the model `id` was asked for and hasn't arrived yet.
    pub fn requested(&self, id: &str) -> bool {
        self.requested.contains(id)
    }

    /// Whether any model asked for hasn't arrived yet.
    pub fn any_requested(&self) -> bool {
        !self.requested.is_empty()
    }

    /// Whether a new device list is on its way.
    pub fn devices_asked(&self) -> bool {
        self.devices_asked.is_some()
    }

    /// The devices the server listed last.
    fn known_devices(&self) -> Vec<DeviceStatus> {
        self.status
            .as_ref()
            .map(|status| status.devices.clone())
            .unwrap_or_default()
    }

    /// Cancel was sent: every model asked for is no longer waited for, and
    /// the error each one's stopped download brings is expected.
    fn cancelled_now(&mut self) {
        let requested = std::mem::take(&mut self.requested);
        self.cancelled.extend(requested);
    }

    /// Take a new status: models that arrived are no longer waited for,
    /// and the wait for devices ends once the list is another, or nothing
    /// downloads (the engine a listing may need is there).
    fn take_status(&mut self, status: DictationStatus) {
        self.requested
            .retain(|id| !status.installed.iter().any(|installed| installed == id));
        if let Some(known) = &self.devices_asked
            && (status.devices != *known || status.download.is_none())
        {
            self.devices_asked = None;
        }
        self.status = Some(status);
    }

    /// Take the server's refusal of the request whose action (its id after
    /// [`ID_PREFIX`]) is `action`: whatever that request was waited for
    /// ends. A download this page cancelled says so without showing it.
    fn take_error(&mut self, action: &str, reason: &str) {
        if action == "devices" {
            self.devices_asked = None;
        }
        if let Some(model) = action.strip_prefix(DOWNLOAD) {
            if self.cancelled.remove(model) {
                return;
            }
            self.requested.remove(model);
        }
        self.problem = Some(Problem::Refused(reason.to_string()));
    }
}

/// `message` with the id of a dictation request for `action`: what the
/// server echoes on every error it gets.
fn stamp(mut message: Value, action: &str) -> Value {
    message["id"] = json!(format!("{ID_PREFIX}{action}"));
    message
}

/// Send `message` (a `dictation` request) to this machine's server with an
/// id for `action`; when it isn't connected, that it wasn't sent shows.
fn tell(message: Value, action: &str, cx: &mut App) -> bool {
    let sent = remote::tell_this_machine(&stamp(message, action), cx).is_ok();
    let dictation = cx.default_global::<Dictation>();
    dictation.problem = (!sent).then_some(Problem::NotSent);
    cx.refresh_windows();
    sent
}

/// Ask how dictation stands and what it offers.
pub fn refresh(cx: &mut App) {
    if tell(wire::dictation(), "status", cx) {
        tell(wire::dictation_action("catalog"), "catalog", cx);
    }
}

/// Change the settings `change` carries (fields left out keep their value);
/// the server answers with the new state, to every app on this machine.
pub fn change(change: Value, cx: &mut App) {
    tell(wire::set_dictation(change), "change", cx);
}

/// Load the chosen model now, in the background.
pub fn preload(cx: &mut App) {
    tell(wire::dictation_action("preload"), "preload", cx);
}

/// Unload the model now, freeing its memory.
pub fn unload(cx: &mut App) {
    tell(wire::dictation_action("unload"), "unload", cx);
}

/// Download the catalog model `id` (and the engine, when it's missing).
pub fn download(id: &str, cx: &mut App) {
    if tell(wire::dictation_download(id), &format!("{DOWNLOAD}{id}"), cx) {
        cx.default_global::<Dictation>()
            .requested
            .insert(id.to_string());
    }
}

/// Delete the downloaded model `id`.
pub fn delete(id: &str, cx: &mut App) {
    tell(wire::dictation_delete(id), "delete", cx);
}

/// Stop the download under way and those waiting (the server cancels them
/// all at once).
pub fn cancel(cx: &mut App) {
    if tell(wire::dictation_action("cancel"), "cancel", cx) {
        cx.default_global::<Dictation>().cancelled_now();
    }
}

/// List the devices again (downloads the engine first when it's missing).
pub fn find_devices(cx: &mut App) {
    if tell(wire::dictation_action("devices"), "devices", cx) {
        let dictation = cx.default_global::<Dictation>();
        dictation.devices_asked = Some(dictation.known_devices());
    }
}

/// This machine's server connected: ask how dictation stands and what it
/// offers, so the page shows it at once.
pub(crate) fn connected(connection: &pi_rpc::remote::Connection) {
    for (message, action) in [
        (wire::dictation(), "status"),
        (wire::dictation_action("catalog"), "catalog"),
    ] {
        let _ = connection.send(&stamp(message, action));
    }
}

/// This machine's server went: nothing is known of its dictation, and
/// nothing asked of it is waited for any more (models asked for, a device
/// list, the errors a Cancel brings). The catalog and the last problem
/// stay: the page says the server isn't answering.
pub(crate) fn lost(cx: &mut App) {
    if !cx.has_global::<Dictation>() {
        return;
    }
    let dictation = cx.global_mut::<Dictation>();
    dictation.status = None;
    dictation.requested.clear();
    dictation.cancelled.clear();
    dictation.devices_asked = None;
}

/// Take `message` from this machine's server when it is about dictation (a
/// `dictation` status, the catalog, or an `error` whose id starts with
/// [`ID_PREFIX`]); whether it was.
pub(crate) fn heard(message: &Value, cx: &mut App) -> bool {
    let action = message["id"]
        .as_str()
        .and_then(|id| id.strip_prefix(ID_PREFIX));
    match message["type"].as_str() {
        Some("dictation") => {
            let Some(status) = wire::parse_dictation_status(message) else {
                return false;
            };
            cx.default_global::<Dictation>().take_status(status);
        }
        Some("dictation_catalog") => {
            let Some(models) = wire::parse_dictation_catalog(message) else {
                return false;
            };
            cx.default_global::<Dictation>().catalog = models;
        }
        Some("error") => {
            let Some(action) = action else {
                return false;
            };
            let reason = message["message"].as_str().unwrap_or_default();
            cx.default_global::<Dictation>().take_error(action, reason);
        }
        _ => return false,
    }
    cx.refresh_windows();
    true
}

/// The server's engine state as the page's [`gentle_core::dictation::Phase`].
pub fn phase(state: &EngineState) -> gentle_core::dictation::Phase {
    use gentle_core::dictation::Phase;
    match state {
        EngineState::Unloaded => Phase::Unloaded,
        EngineState::Loading => Phase::Loading,
        EngineState::Loaded => Phase::Loaded,
        EngineState::Failed(_) => Phase::Failed,
    }
}
