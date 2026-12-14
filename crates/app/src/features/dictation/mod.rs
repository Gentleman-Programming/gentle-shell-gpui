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
//!
//! The microphone's takes live here too (the composer's mic and the page's
//! Test): one at a time for the whole app, owned by the view that started
//! it. Starting asks the server to load the model at once (Handy-style, so
//! it is ready when the audio is), stopping sends what the microphone heard
//! (encoded off the UI thread), and the text goes to the owner: into its
//! composer's draft, never sent on its own, or onto the Test's row. Each
//! take has a number: its load is `mic:preload:<n>` and its transcription
//! `mic:<n>`, so an answer for an earlier take never ends a later one.
//!
//! A composer's take is the voice toggle's GPU engine
//! (`gentle_core::voice::ComposerEngine::HostGpu`): its owner is told when
//! it starts transcribing, its text, and why it ended without one
//! ([`ComposerTake`]), and feeds that to the same voice machine the Shell
//! engine drives.

use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gentle_core::dictation::{MicPress, Take, Takes, mic_press, to_pcm16};
use gpui_kit::{App, EntityId, Global, Task};
use pi_rpc::remote::dictation::{
    CatalogEntry, DeviceStatus, DictationStatus, DictationText, EngineState,
};
use pi_rpc::remote::relay as wire;
use serde_json::{Value, json};

use crate::features::remote;
use crate::shared::language;

pub mod bubble;
mod capture;
pub mod engine;
pub mod look;
pub mod shortcut;
#[cfg(test)]
mod tests;

pub use capture::Levels;
use capture::{Mic, MicError, MicState};

/// What every dictation request's id starts with.
pub const ID_PREFIX: &str = "dictation:";

/// What a download request's action is, before its model's id: one id per
/// model, so its error says which model failed.
const DOWNLOAD: &str = "download:";

/// What a take's transcription's action is, before its number.
const MIC: &str = "mic:";

/// What the action of the load a take asks for as it starts is, before
/// the take's number.
const MIC_PRELOAD: &str = "mic:preload:";

/// How often a take under way looks at the microphone: whether it went
/// live, failed or reached the limit, and whether its clock moved on.
const POLL: Duration = Duration::from_millis(50);

/// What a composer's take tells its owner, after the update that moved it
/// (never while the take's state is borrowed).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ComposerTake {
    /// It stopped (by hand or at the limit) and its audio is on its way.
    Transcribing,
    /// The server's text came.
    Text(String),
    /// It ended without text, and why.
    Failed(TakeProblem),
}

/// Tells a composer how its take goes (its voice machine).
pub type Deliver = Rc<dyn Fn(ComposerTake, &mut App)>;

/// Who started a take, and where its text goes: to a composer (through
/// its [`Deliver`]), or onto the Test's row.
pub enum Taker {
    Composer(Deliver),
    Test,
}

/// What a take owes its composer, told once the update is done.
struct Told(Deliver, ComposerTake);

impl Told {
    fn send(self, cx: &mut App) {
        let Told(deliver, outcome) = self;
        cx.defer(move |cx| deliver(outcome, cx));
    }
}

/// Tell `told` (when there is anything to tell).
fn tell_owner(told: Option<Told>, cx: &mut App) {
    if let Some(told) = told {
        told.send(cx);
    }
}

/// The view a take belongs to and where its text goes.
struct Owner {
    view: EntityId,
    taker: Taker,
}

/// The microphone while it records.
struct Recording {
    mic: Mic,
    started: Instant,
    /// The whole seconds its owner last drew the clock at.
    second: u64,
    _poll: Task<()>,
}

/// Why a take ended without text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TakeProblem {
    /// The system has no microphone.
    NoMicrophone,
    /// The system refused the microphone.
    Denied,
    /// The microphone failed, and said why.
    MicFailed(String),
    /// The microphone records in a sample format the app can't read (its
    /// name).
    UnsupportedFormat(String),
    /// This machine's server isn't connected (or went).
    NotSent,
    /// The server refused it, or couldn't do it, and said why.
    Refused(String),
    /// It was stopped before the microphone heard anything.
    NothingHeard,
    /// It was transcribed, but no words were recognized (a muted or
    /// refused microphone records silence).
    NothingRecognized,
}

/// A take as its owner draws it.
#[derive(Clone)]
pub enum TakeShown {
    /// The microphone is on (or opening): for how long, and its levels.
    Recording { elapsed_ms: u64, levels: Levels },
    /// What it heard was sent; the text is on its way.
    Transcribing,
}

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
    /// Whether the catalog came (it stays once it did): until then a
    /// chosen model's languages are on their way, not unknown.
    catalog_known: bool,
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
    /// The microphone's take: one for the whole app.
    takes: Takes,
    /// Whose take it is, while there is one.
    owner: Option<Owner>,
    /// The microphone, while it records.
    recording: Option<Recording>,
    /// How each view's last take ended without text, until its next take,
    /// until it is dismissed, or until the view drops its take.
    take_problem: HashMap<EntityId, TakeProblem>,
    /// The last Test's text, how long the model took and the audio's
    /// length.
    tested: Option<DictationText>,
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

    /// Whether the server's catalog came.
    pub fn catalog_known(&self) -> bool {
        self.catalog_known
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

    /// Take a new status: models that arrived are no longer waited for
    /// (nor their cancel's error), and the wait for devices ends once the list is another, or nothing
    /// downloads (the engine a listing may need is there).
    fn take_status(&mut self, status: DictationStatus) {
        self.requested
            .retain(|id| !status.installed.iter().any(|installed| installed == id));
        // A download that ended as Cancel was sent answers no error: its
        // model's next download may fail on its own.
        self.cancelled
            .retain(|id| !status.installed.iter().any(|installed| installed == id));
        if let Some(known) = &self.devices_asked
            && (status.devices != *known || status.download.is_none())
        {
            self.devices_asked = None;
        }
        self.status = Some(status);
    }

    /// The take `view` owns, as it draws it.
    pub fn take_of(&self, view: EntityId) -> Option<TakeShown> {
        if self.owner.as_ref()?.view != view {
            return None;
        }
        match self.takes.now() {
            Take::Idle => None,
            Take::Recording => {
                let recording = self.recording.as_ref()?;
                Some(TakeShown::Recording {
                    elapsed_ms: recording.started.elapsed().as_millis() as u64,
                    levels: recording.mic.levels(),
                })
            }
            Take::Transcribing(_) => Some(TakeShown::Transcribing),
        }
    }

    /// Whether another view's take holds the microphone.
    pub fn busy_elsewhere(&self, view: EntityId) -> bool {
        self.takes.now() != Take::Idle && self.owner.as_ref().is_some_and(|o| o.view != view)
    }

    /// How `view`'s last take ended without text.
    pub fn take_problem(&self, view: EntityId) -> Option<&TakeProblem> {
        self.take_problem.get(&view)
    }

    /// The last Test's text and latency.
    pub fn tested(&self) -> Option<&DictationText> {
        self.tested.as_ref()
    }

    /// The take ended without text: its owner shows why, and a composer
    /// is told (what is returned, to send once this update is done).
    #[must_use]
    fn take_failed(&mut self, problem: TakeProblem) -> Option<Told> {
        self.takes.cancel();
        self.recording = None;
        let owner = self.owner.take()?;
        self.take_problem.insert(owner.view, problem.clone());
        match owner.taker {
            Taker::Composer(deliver) => Some(Told(deliver, ComposerTake::Failed(problem))),
            Taker::Test => None,
        }
    }

    /// Take the server's refusal of the request whose action (its id after
    /// [`ID_PREFIX`]) is `action`: whatever that request was waited for
    /// ends. A download this page cancelled says so without showing it.
    /// What a composer is owed, to send once this update is done.
    #[must_use]
    fn take_error(&mut self, action: &str, reason: &str) -> Option<Told> {
        if let Some(take) = action.strip_prefix(MIC) {
            // A take's: its own load (only while it records: once it is
            // transcribing, its transcription answers) or its transcription
            // failed. One for an earlier take, cancelled since, is dropped.
            let ends = match action.strip_prefix(MIC_PRELOAD) {
                Some(id) => id.parse().is_ok_and(|id| self.takes.load_refused(id)),
                None => take.parse().is_ok_and(|id| self.takes.heard(id)),
            };
            if ends {
                return self.take_failed(TakeProblem::Refused(reason.to_string()));
            }
            return None;
        }
        if action == "devices" {
            self.devices_asked = None;
        }
        if let Some(model) = action.strip_prefix(DOWNLOAD) {
            if self.cancelled.remove(model) {
                return None;
            }
            self.requested.remove(model);
        }
        self.problem = Some(Problem::Refused(reason.to_string()));
        None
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

/// Start a take for `view`: the server is asked to load the model now and
/// the microphone opens. Whether it started: not while another take runs,
/// nor while the server isn't connected (that shows as `view`'s problem).
pub fn start(view: EntityId, taker: Taker, cx: &mut App) -> bool {
    match test_mic(cx) {
        Some(mic) => start_with(view, taker, move || mic, cx),
        None => start_with(view, taker, Mic::open, cx),
    }
}

/// The microphone of a test: tests never open the real one, theirs hears
/// what [`hear_in_tests`] gave (nothing, without it).
#[cfg(test)]
fn test_mic(cx: &App) -> Option<Mic> {
    let samples = cx
        .try_global::<HeardInTests>()
        .map(|heard| heard.0.clone())
        .unwrap_or_default();
    Some(Mic::heard(samples))
}

/// Outside tests, the real microphone.
#[cfg(not(test))]
fn test_mic(_: &App) -> Option<Mic> {
    None
}

/// What the microphone hears in tests for takes started the way the app
/// starts them (the mic button, the shortcut).
#[cfg(test)]
struct HeardInTests(Vec<f32>);

#[cfg(test)]
impl Global for HeardInTests {}

/// Every take started from now on in this test hears `samples` (16 kHz
/// mono).
#[cfg(all(test, unix))]
pub(crate) fn hear_in_tests(samples: Vec<f32>, cx: &mut App) {
    cx.set_global(HeardInTests(samples));
}

/// [`start`] with a microphone that heard `samples` (16 kHz mono): no
/// device, for tests of the views that own takes.
#[cfg(all(test, unix))]
pub(crate) fn start_heard(view: EntityId, taker: Taker, samples: Vec<f32>, cx: &mut App) -> bool {
    start_with(view, taker, || Mic::heard(samples), cx)
}

/// [`start`] with the microphone `open` gives.
fn start_with(view: EntityId, taker: Taker, open: impl FnOnce() -> Mic, cx: &mut App) -> bool {
    let Some(take) = cx.default_global::<Dictation>().takes.start() else {
        return false;
    };
    let preload = stamp(
        wire::dictation_action("preload"),
        &format!("{MIC_PRELOAD}{take}"),
    );
    let sent = remote::tell_this_machine(&preload, cx).is_ok();
    let dictation = cx.global_mut::<Dictation>();
    if !sent {
        dictation.takes.cancel();
        dictation.take_problem.insert(view, TakeProblem::NotSent);
        if let Taker::Composer(deliver) = taker {
            Told(deliver, ComposerTake::Failed(TakeProblem::NotSent)).send(cx);
        }
        cx.refresh_windows();
        return false;
    }
    dictation.take_problem.remove(&view);
    if matches!(taker, Taker::Test) {
        dictation.tested = None;
    }
    dictation.owner = Some(Owner { view, taker });
    let poll = cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(POLL).await;
            if !cx.update(poll) {
                break;
            }
        }
    });
    let mic = open();
    cx.global_mut::<Dictation>().recording = Some(Recording {
        mic,
        started: Instant::now(),
        second: 0,
        _poll: poll,
    });
    cx.notify(view);
    true
}

/// Look at the take under way: a failed microphone ends it, one at the
/// limit stops it, and its owner redraws when the clock's second moves on.
/// Whether to look again.
fn poll(cx: &mut App) -> bool {
    let Some((state, full, second, drawn, view)) = cx.try_global::<Dictation>().and_then(|d| {
        let recording = d.recording.as_ref()?;
        Some((
            recording.mic.state(),
            recording.mic.full(),
            recording.started.elapsed().as_secs(),
            recording.second,
            d.owner.as_ref().map(|owner| owner.view),
        ))
    }) else {
        return false;
    };
    if let MicState::Failed(error) = state {
        let told = cx.global_mut::<Dictation>().take_failed(mic_problem(error));
        tell_owner(told, cx);
        redraw(view, cx);
        return false;
    }
    if full {
        stop(cx);
        return false;
    }
    if second != drawn {
        if let Some(recording) = cx.global_mut::<Dictation>().recording.as_mut() {
            recording.second = second;
        }
        redraw(view, cx);
    }
    true
}

/// The take's problem for its microphone's failure.
fn mic_problem(error: MicError) -> TakeProblem {
    match error {
        MicError::NoDevice => TakeProblem::NoMicrophone,
        MicError::Denied => TakeProblem::Denied,
        MicError::Failed(reason) => TakeProblem::MicFailed(reason),
        MicError::Unsupported(format) => TakeProblem::UnsupportedFormat(format),
    }
}

fn redraw(view: Option<EntityId>, cx: &mut App) {
    match view {
        Some(view) => cx.notify(view),
        None => cx.refresh_windows(),
    }
}

/// Stop the take that records and send what the microphone heard, once it
/// is encoded off the UI thread (a take cancelled meanwhile sends
/// nothing); its text comes later ([`heard`]). Nothing heard, or the
/// server not connected, ends it with that problem.
pub fn stop(cx: &mut App) {
    if !cx.has_global::<Dictation>() {
        return;
    }
    let dictation = cx.global_mut::<Dictation>();
    let Some(recording) = dictation.recording.take() else {
        return;
    };
    let view = dictation.owner.as_ref().map(|owner| owner.view);
    // A microphone that failed since it was last looked at ends the take
    // with its failure: what it heard before isn't the recording.
    let samples = match recording.mic.finish() {
        Ok(samples) => samples,
        Err(error) => {
            let told = dictation.take_failed(mic_problem(error));
            tell_owner(told, cx);
            redraw(view, cx);
            return;
        }
    };
    if samples.is_empty() {
        let told = dictation.take_failed(TakeProblem::NothingHeard);
        tell_owner(told, cx);
        redraw(view, cx);
        return;
    }
    let Some(id) = dictation.takes.stop() else {
        return;
    };
    let told = match &dictation.owner {
        Some(Owner {
            taker: Taker::Composer(deliver),
            ..
        }) => Some(Told(deliver.clone(), ComposerTake::Transcribing)),
        _ => None,
    };
    tell_owner(told, cx);
    let encode = cx.background_executor().spawn(async move {
        stamp(
            wire::dictation_transcribe(None, &to_pcm16(&samples), None),
            &format!("{MIC}{id}"),
        )
    });
    cx.spawn(async move |cx| {
        let message = encode.await;
        cx.update(|cx| send_take(id, &message, cx));
    })
    .detach();
    redraw(view, cx);
}

/// Send take `id`'s encoded audio, unless the take ended meanwhile
/// (cancelled, refused, or its server gone); the server not connected
/// ends it with that problem.
fn send_take(id: u64, message: &Value, cx: &mut App) {
    let awaited = cx
        .try_global::<Dictation>()
        .is_some_and(|dictation| dictation.takes.now() == Take::Transcribing(id));
    if !awaited || remote::tell_this_machine(message, cx).is_ok() {
        return;
    }
    let dictation = cx.global_mut::<Dictation>();
    let view = dictation.owner.as_ref().map(|owner| owner.view);
    let told = dictation.take_failed(TakeProblem::NotSent);
    tell_owner(told, cx);
    redraw(view, cx);
}

/// Drop `view`'s take, recording or awaited: nothing more is sent, and a
/// text that comes for it is not taken; why its last take ended goes too.
/// Whether it had one.
pub fn cancel_take(view: EntityId, cx: &mut App) -> bool {
    if !cx.has_global::<Dictation>() {
        return false;
    }
    let dictation = cx.global_mut::<Dictation>();
    dictation.take_problem.remove(&view);
    if dictation
        .owner
        .as_ref()
        .is_none_or(|owner| owner.view != view)
    {
        return false;
    }
    dictation.owner = None;
    dictation.recording = None;
    let had = dictation.takes.cancel();
    cx.notify(view);
    had
}

/// What a press of `view`'s microphone does: start a take, stop it, or
/// nothing while its text is on its way or another view records.
pub fn press(view: EntityId, taker: Taker, cx: &mut App) {
    let dictation = cx.default_global::<Dictation>();
    if dictation.busy_elsewhere(view) {
        return;
    }
    match mic_press(dictation.takes.now()) {
        MicPress::Start => {
            start(view, taker, cx);
        }
        MicPress::Stop => stop(cx),
        MicPress::Wait => {}
    }
}

/// Forget why `view`'s last take ended without text.
pub fn dismiss_problem(view: EntityId, cx: &mut App) {
    if cx
        .try_global::<Dictation>()
        .and_then(|dictation| dictation.take_problem(view))
        .is_some()
    {
        cx.global_mut::<Dictation>().take_problem.remove(&view);
        cx.notify(view);
    }
}

/// The sentence that says why a take ended without text.
pub fn problem_text(problem: &TakeProblem, cx: &App) -> String {
    match problem {
        TakeProblem::NoMicrophone => language::text(cx, "dictation.take.no_microphone"),
        TakeProblem::Denied => language::text(cx, "dictation.take.denied"),
        TakeProblem::MicFailed(reason) => {
            language::text(cx, "dictation.take.mic_failed").replace("{}", reason)
        }
        TakeProblem::UnsupportedFormat(format) => {
            language::text(cx, "dictation.take.mic_format").replace("{format}", format)
        }
        TakeProblem::NotSent => language::text(cx, "dictation.take.not_sent"),
        TakeProblem::Refused(reason) => {
            language::text(cx, "dictation.take.refused").replace("{}", reason)
        }
        TakeProblem::NothingHeard => language::text(cx, "dictation.take.nothing_heard"),
        TakeProblem::NothingRecognized => language::text(cx, "dictation.take.nothing_recognized"),
    }
}

/// A take's text came: the take is over, and the text goes to its owner
/// (into a composer's draft once this update is done, or onto the Test).
/// A composer's text with no words says so instead, as the take's problem.
/// A text for a take cancelled since is dropped.
fn take_text(text: DictationText, cx: &mut App) {
    let Some(id) = text.id.as_deref().and_then(|id| {
        id.strip_prefix(ID_PREFIX)?
            .strip_prefix(MIC)?
            .parse::<u64>()
            .ok()
    }) else {
        return;
    };
    let dictation = cx.default_global::<Dictation>();
    if !dictation.takes.heard(id) {
        return;
    }
    let Some(owner) = dictation.owner.take() else {
        return;
    };
    let view = owner.view;
    match owner.taker {
        Taker::Test => dictation.tested = Some(text),
        Taker::Composer(deliver) if text.text.trim().is_empty() => {
            dictation
                .take_problem
                .insert(view, TakeProblem::NothingRecognized);
            Told(
                deliver,
                ComposerTake::Failed(TakeProblem::NothingRecognized),
            )
            .send(cx);
        }
        Taker::Composer(deliver) => {
            Told(deliver, ComposerTake::Text(text.text)).send(cx);
        }
    }
    cx.notify(view);
}

/// This machine's server, faked for tests: a socket the app is connected
/// to as this machine's, whose every message (each a JSON line) arrives on
/// the returned channel.
#[cfg(all(test, unix))]
pub(crate) fn fake_server(cx: &mut App) -> std::sync::mpsc::Receiver<Value> {
    use std::io::BufRead as _;

    remote::load(None, None, false, cx);
    let (ours, theirs) = std::os::unix::net::UnixStream::pair().expect("a socket pair");
    let connection = pi_rpc::remote::Connection::plain(
        pi_rpc::remote::Stream::Unix(ours),
        "this machine".into(),
    )
    .expect("a connection over the socket pair");
    let (sent, received) = std::sync::mpsc::channel::<Value>();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(theirs).lines() {
            let Ok(line) = line else { break };
            if let Ok(message) = serde_json::from_str(&line) {
                let _ = sent.send(message);
            }
        }
    });
    remote::serve_this_machine(connection, Vec::new(), cx);
    received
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
/// list, the errors a Cancel brings). The catalog and the last problem stay:
/// the page says the server isn't answering.
pub(crate) fn lost(cx: &mut App) {
    if !cx.has_global::<Dictation>() {
        return;
    }
    let dictation = cx.global_mut::<Dictation>();
    dictation.status = None;
    dictation.requested.clear();
    dictation.cancelled.clear();
    dictation.devices_asked = None;
    // A text awaited from the server that went won't come. A take still
    // recording goes on: stopping it says the server isn't there.
    if matches!(dictation.takes.now(), Take::Transcribing(_)) {
        let view = dictation.owner.as_ref().map(|owner| owner.view);
        let told = dictation.take_failed(TakeProblem::NotSent);
        tell_owner(told, cx);
        redraw(view, cx);
    }
}

/// Take `message` from this machine's server when it is about dictation (a
/// `dictation` status, the catalog, a take's `dictation_text`, or an
/// `error` whose id starts with [`ID_PREFIX`]); whether it was.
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
            let dictation = cx.default_global::<Dictation>();
            dictation.catalog = models;
            dictation.catalog_known = true;
        }
        Some("dictation_text") => {
            let Some(text) = wire::parse_dictation_text(message).filter(|_| action.is_some())
            else {
                return false;
            };
            take_text(text, cx);
        }
        Some("error") => {
            let Some(action) = action else {
                return false;
            };
            let reason = message["message"].as_str().unwrap_or_default();
            let told = cx.default_global::<Dictation>().take_error(action, reason);
            tell_owner(told, cx);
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
