//! Dictation, as this machine's `gentle-shell-server` runs it: the app
//! mirrors how it stands and asks it to act, over the same relay connection
//! Remote access uses (`remote::tell_this_machine`). The server owns the
//! settings (`<server state>/dictation.json`) and every download, so
//! nothing here is saved: each `dictation` message is the whole state, the
//! answer to a request and the push after any change alike.
//!
//! Every request carries an id starting with [`ID_PREFIX`], so a refusal
//! (`error` with that id) is told apart from what Remote access hears. Two
//! refusals come without one: a download that failed and a device list
//! that couldn't be made. They are taken here while one of those is under
//! way ([`Dictation::claims_errors`]); any other error without an id stays
//! Remote access's.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use gpui_kit::{App, Global};
use pi_rpc::remote::dictation::{CatalogEntry, DictationStatus, EngineState};
use pi_rpc::remote::relay as wire;
use serde_json::{Value, json};

use crate::features::remote;

#[cfg(test)]
mod tests;

/// What every dictation request's id starts with.
pub const ID_PREFIX: &str = "dictation:";

/// How long after a Cancel the errors it causes (one per download it
/// stopped) still come here.
const CANCEL_ECHO: Duration = Duration::from_secs(10);

#[derive(Default)]
pub struct Dictation {
    /// How the server says dictation stands; `None` until it answers, or
    /// while it isn't connected.
    status: Option<DictationStatus>,
    /// The models the server offers.
    catalog: Vec<CatalogEntry>,
    /// Why the server refused the last request, or couldn't do it.
    error: Option<String>,
    /// Models asked for that aren't downloaded yet.
    requested: BTreeSet<String>,
    /// A new device list was asked for and hasn't come.
    devices_asked: bool,
    /// When Cancel was pressed last.
    cancelled: Option<Instant>,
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

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Whether the model `id` was asked for and hasn't arrived yet.
    pub fn requested(&self, id: &str) -> bool {
        self.requested.contains(id)
    }

    /// Whether a new device list is on its way.
    pub fn devices_asked(&self) -> bool {
        self.devices_asked
    }

    /// Whether an `error` without an id is about dictation: a download is
    /// asked for or under way, a device list was asked for, or a Cancel was
    /// pressed a moment ago.
    fn claims_errors(&self) -> bool {
        !self.requested.is_empty()
            || self.devices_asked
            || self.status.as_ref().is_some_and(|s| s.download.is_some())
            || self.cancelled.is_some_and(|at| at.elapsed() < CANCEL_ECHO)
    }

    /// Take a new status: models that arrived are no longer waited for,
    /// and devices listed end the wait for them.
    fn take_status(&mut self, status: DictationStatus) {
        self.requested
            .retain(|id| !status.installed.iter().any(|installed| installed == id));
        if self.devices_asked && !status.devices.is_empty() {
            self.devices_asked = false;
        }
        self.status = Some(status);
    }

    /// Take a refusal of something this page asked.
    fn take_error(&mut self, message: &str, with_id: bool) {
        self.error = Some(message.to_string());
        if !with_id {
            // What failed without an id was a download or the device list:
            // whichever was waited for has ended.
            self.devices_asked = false;
            if self.status.as_ref().is_none_or(|s| s.download.is_none()) {
                self.requested.clear();
            }
        }
    }
}

/// Send `message` (a `dictation` request) to this machine's server with an
/// id for `action`; why not, when it isn't connected, shows as the error.
fn tell(mut message: Value, action: &str, cx: &mut App) -> bool {
    message["id"] = json!(format!("{ID_PREFIX}{action}"));
    let sent = remote::tell_this_machine(&message, cx);
    let dictation = cx.default_global::<Dictation>();
    let told = sent.is_ok();
    dictation.error = sent.err();
    cx.refresh_windows();
    told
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
    if tell(wire::dictation_download(id), "download", cx) {
        cx.default_global::<Dictation>()
            .requested
            .insert(id.to_string());
    }
}

/// Delete the downloaded model `id`.
pub fn delete(id: &str, cx: &mut App) {
    tell(wire::dictation_delete(id), "delete", cx);
}

/// Stop the download under way and those waiting.
pub fn cancel(cx: &mut App) {
    if tell(wire::dictation_action("cancel"), "cancel", cx) {
        let dictation = cx.default_global::<Dictation>();
        dictation.requested.clear();
        dictation.cancelled = Some(Instant::now());
    }
}

/// List the devices again (downloads the engine first when it's missing).
pub fn find_devices(cx: &mut App) {
    if tell(wire::dictation_action("devices"), "devices", cx) {
        cx.default_global::<Dictation>().devices_asked = true;
    }
}

/// This machine's server connected: ask how dictation stands and what it
/// offers, so the page shows it at once.
pub(crate) fn connected(connection: &pi_rpc::remote::Connection) {
    for (mut message, action) in [
        (wire::dictation(), "status"),
        (wire::dictation_action("catalog"), "catalog"),
    ] {
        message["id"] = json!(format!("{ID_PREFIX}{action}"));
        let _ = connection.send(&message);
    }
}

/// This machine's server went: nothing is known of its dictation.
pub(crate) fn lost(cx: &mut App) {
    if !cx.has_global::<Dictation>() {
        return;
    }
    let dictation = cx.global_mut::<Dictation>();
    dictation.status = None;
    dictation.requested.clear();
    dictation.devices_asked = false;
}

/// Take `message` from this machine's server when it is about dictation;
/// whether it was.
pub(crate) fn heard(message: &Value, cx: &mut App) -> bool {
    let id = message["id"].as_str();
    let ours = id.is_some_and(|id| id.starts_with(ID_PREFIX));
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
        Some("error") if ours => {
            let reason = message["message"].as_str().unwrap_or_default();
            cx.default_global::<Dictation>().take_error(reason, true);
        }
        Some("error")
            if id.is_none()
                && message.get("session").is_none()
                && get(cx).is_some_and(Dictation::claims_errors) =>
        {
            let reason = message["message"].as_str().unwrap_or_default();
            cx.default_global::<Dictation>().take_error(reason, false);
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
