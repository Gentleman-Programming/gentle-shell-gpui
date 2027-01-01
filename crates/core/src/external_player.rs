//! An external player for the title bar's ♪: a program on this computer
//! that plays the music and is driven over a loopback WebSocket with JSON
//! messages (docs/integrations.md, Music). This is the protocol and the
//! state it builds; the socket is `features::music` in the app.
//!
//! The player pushes `state-update` messages carrying only the fields that
//! changed, so the state is reduced over them; controls go the other way as
//! `command` messages.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use url::{Host, Url};

/// Where the player listens unless told otherwise.
pub const DEFAULT_URL: &str = "ws://127.0.0.1:8765/ws";
/// Key of the app's `settings.json`.
pub const SETTINGS_KEY: &str = "music";
/// Past this many seconds, "previous" restarts the piece.
const RESTART_AFTER: f64 = 3.;

/// Which player the ♪ button drives.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Source {
    #[default]
    GentleStream,
    /// The player the app carries and runs itself.
    BuiltIn,
    External,
}

impl Source {
    /// The source when nobody chose one, on `os` (`std::env::consts::OS`);
    /// `backend`: agents, and gentle-stream with them, run in one (WSL).
    pub fn default_for(os: &str, backend: bool) -> Self {
        if os == "windows" && !backend {
            Source::BuiltIn
        } else {
            Source::GentleStream
        }
    }
}

/// The `music` key of the app's `settings.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub source: Source,
    pub url: String,
    /// Sent as `?token=`; empty for a player that asks for none.
    pub token: String,
    /// The user's command that starts the player; empty for none.
    pub start_command: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            source: Source::default(),
            url: DEFAULT_URL.to_string(),
            token: String::new(),
            start_command: String::new(),
        }
    }
}

impl Settings {
    /// The saved key; a missing or unreadable field takes its default,
    /// the source `source` ([`Source::default_for`]).
    pub fn from_json(value: Option<&Value>, source: Source) -> Self {
        let defaults = Self::default();
        let text = |key: &str| {
            value
                .and_then(|value| value[key].as_str())
                .map(str::trim)
                .filter(|text| !text.is_empty())
        };
        Self {
            source: match text("source") {
                Some("external") => Source::External,
                Some("built-in") => Source::BuiltIn,
                Some("gentle-stream") => Source::GentleStream,
                _ => source,
            },
            url: text("url").map_or(defaults.url, str::to_string),
            token: text("token").map_or(defaults.token, str::to_string),
            start_command: text("startCommand").map_or(defaults.start_command, str::to_string),
        }
    }

    /// These saved settings with what the user changed on a form that showed
    /// `shown` and now holds `typed`: an untouched field keeps what is saved,
    /// which another window may have written since. A cleared address is the
    /// default one. The source is not on it.
    pub fn with_edits(&self, shown: &Self, typed: &Self) -> Self {
        let pick = |saved: &String, shown: &String, typed: &String| {
            if typed == shown { saved } else { typed }.clone()
        };
        let mut url = pick(&self.url, &shown.url, &typed.url);
        if url.is_empty() {
            url = DEFAULT_URL.to_string();
        }
        Self {
            source: self.source,
            url,
            token: pick(&self.token, &shown.token, &typed.token),
            start_command: pick(
                &self.start_command,
                &shown.start_command,
                &typed.start_command,
            ),
        }
    }

    pub fn to_json(&self) -> Value {
        let source = match self.source {
            Source::GentleStream => "gentle-stream",
            Source::BuiltIn => "built-in",
            Source::External => "external",
        };
        json!({
            "source": source,
            "url": self.url,
            "token": self.token,
            "startCommand": self.start_command,
        })
    }
}

/// Whether going from one source to another must stop gentle-stream.
pub fn stops_gentle_stream(was: Source, now: Source) -> bool {
    was == Source::GentleStream && now != Source::GentleStream
}

/// The arguments the app's Node runs the built-in player with: a port of the
/// system's choosing, so nothing clashes, and it ends when its input does,
/// which is when the app is gone.
pub fn builtin_args(script: &str) -> [String; 4] {
    [script, "--port", "0", "--exit-with-stdin"].map(str::to_string)
}

/// The address in the line the built-in player prints once it listens.
pub fn listening_url(line: &str) -> Option<String> {
    let url = line.trim().strip_prefix("Listening on ")?;
    let port = url.strip_prefix("ws://127.0.0.1:")?.strip_suffix("/ws")?;
    (port.parse::<u16>().ok()? != 0).then(|| url.to_string())
}

/// The line of `errors` that says why the player ended.
pub fn crash_line(errors: &str) -> Option<&str> {
    let said = || {
        errors
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with("Node.js v"))
    };
    // `Error: …`, `TypeError [CODE]: …`: Node's stack follows it.
    let header = |line: &&str| {
        line.split_once(':').is_some_and(|(before, _)| {
            before
                .split_whitespace()
                .next()
                .is_some_and(|name| name.ends_with("Error"))
        })
    };
    said().rfind(header).or_else(|| said().next_back())
}

/// A program the built-in player can't run without.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Needed {
    Node,
    Mpv,
    YtDlp,
}

/// What is missing, in the order it gets installed.
pub fn needed(node: bool, mpv: bool, ytdlp: bool) -> Vec<Needed> {
    [
        (Needed::Node, node),
        (Needed::Mpv, mpv),
        (Needed::YtDlp, ytdlp),
    ]
    .into_iter()
    .filter_map(|(tool, there)| (!there).then_some(tool))
    .collect()
}

/// The program and arguments that run a start command through the system's
/// shell, so it runs as the user wrote it.
pub fn shell_invocation(command: &str, windows: bool) -> (&'static str, Vec<String>) {
    if windows {
        // `/s /c` drops the outer quotes and runs the rest as it is, so the
        // command's own quotes survive; the caller must not quote again.
        let line = format!("\"{command}\"");
        ("cmd", vec!["/d".into(), "/s".into(), "/c".into(), line])
    } else {
        ("/bin/sh", vec!["-c".into(), command.into()])
    }
}

/// Why the start command didn't work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartFailure {
    /// It ran and ended with this exit code.
    Exit(i32),
    /// It could not be run, or ended without a code.
    Other(String),
}

/// After a start, or after the player was last heard from and not lost since, it is taken to be
/// still up or on its way for this long, and the start command doesn't run.
pub const START_GRACE: Duration = Duration::from_secs(30);
/// A start command still running after this counts as over: it may be the
/// player itself. The process goes on.
pub const START_TIMEOUT: Duration = Duration::from_secs(60);

/// What ♪ knows of the player when it opens.
#[derive(Clone, Copy, Debug, Default)]
pub struct Player {
    pub connected: bool,
    /// It refused the connection: it is up, and the token is what's wrong.
    pub refused: bool,
    /// When it last said anything.
    pub heard: Option<Instant>,
    /// When a connection to it was last lost.
    pub lost: Option<Instant>,
}

/// The start command's one run for the whole app. The methods returning
/// `bool` say whether anything changed, so watchers are told only then.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Startup {
    /// Numbers the runs, so an abandoned one says nothing about a newer one.
    run: u64,
    /// ♪ shows it is starting.
    running: bool,
    /// The current run's exit code is still of interest.
    pending: bool,
    /// When the current run began; `None` once it failed.
    started: Option<Instant>,
    failure: Option<StartFailure>,
}

impl Startup {
    /// ♪ opened: the run's number when the caller must run `command` now.
    /// It runs only when the player is probably not up: not connected, not
    /// refusing, not heard from within [`START_GRACE`] without a later loss, and
    /// not started within it.
    pub fn begin(&mut self, command: &str, player: &Player, now: Instant) -> Option<u64> {
        let recent = |at: Option<Instant>| {
            at.is_some_and(|at| now.saturating_duration_since(at) < START_GRACE)
        };
        let lost_since = |heard| player.lost.is_some_and(|lost| lost >= heard);
        if self.running
            || player.connected
            || player.refused
            || recent(player.heard.filter(|&heard| !lost_since(heard)))
            || recent(self.started)
            || command.trim().is_empty()
        {
            return None;
        }
        self.run += 1;
        self.running = true;
        self.pending = true;
        self.started = Some(now);
        self.failure = None;
        Some(self.run)
    }

    /// Run `run` ended: its exit code, or why there is none.
    pub fn finish(&mut self, run: u64, result: Result<i32, String>) -> bool {
        if run != self.run || !self.pending {
            return false;
        }
        self.running = false;
        self.pending = false;
        self.failure = match result {
            Ok(0) => None,
            Ok(code) => Some(StartFailure::Exit(code)),
            Err(error) => Some(StartFailure::Other(error)),
        };
        // Nothing is coming up after a failure: no grace to give it.
        if self.failure.is_some() {
            self.started = None;
        }
        true
    }

    /// Run `run` has had [`START_TIMEOUT`]: stop waiting for it.
    pub fn expire(&mut self, run: u64) -> bool {
        if run != self.run || !self.running {
            return false;
        }
        self.running = false;
        true
    }

    /// The player answered: the start is over, however its command ends, and
    /// an old failure no longer matters.
    pub fn answered(&mut self) -> bool {
        let news = self.running || self.pending || self.failure.is_some();
        self.running = false;
        self.pending = false;
        self.failure = None;
        news
    }

    /// The start command changed: nothing about the old one holds.
    pub fn reset(&mut self) -> bool {
        let fresh = Self {
            run: self.run,
            ..Self::default()
        };
        let news = *self != fresh;
        *self = fresh;
        news
    }

    pub fn running(&self) -> bool {
        self.running
    }

    pub fn failure(&self) -> Option<&StartFailure> {
        self.failure.as_ref()
    }
}

/// Why an address can't be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UrlError {
    /// Not a `ws://` address.
    NotWebSocket,
    /// A `ws://` address whose host or port can't be read.
    Invalid,
    /// A host other than this computer: the connection has no TLS.
    NotLoopback,
}

/// The address to connect to: `url` (empty means [`DEFAULT_URL`]), with the
/// token when there is one.
pub fn connect_url(url: &str, token: &str) -> Result<String, UrlError> {
    let url = url.trim();
    let url = if url.is_empty() { DEFAULT_URL } else { url };
    let written_as_ws = url
        .get(..5)
        .is_some_and(|start| start.eq_ignore_ascii_case("ws://"));
    let mut url = Url::parse(url).map_err(|_| {
        if written_as_ws {
            UrlError::Invalid
        } else {
            UrlError::NotWebSocket
        }
    })?;
    if url.scheme() != "ws" {
        return Err(UrlError::NotWebSocket);
    }
    if url.port() == Some(0) {
        return Err(UrlError::Invalid);
    }
    let local = match url.host() {
        Some(Host::Domain(name)) => name.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    };
    if !local {
        return Err(UrlError::NotLoopback);
    }
    if !token.is_empty() {
        url.query_pairs_mut().append_pair("token", token);
    }
    Ok(url.to_string())
}

/// The address of a cover picture: only `http` and `https` ones are fetched.
pub fn cover_url(address: &str) -> Option<String> {
    let url = Url::parse(address).ok()?;
    (matches!(url.scheme(), "http" | "https") && url.has_host()).then(|| address.to_string())
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Track {
    pub id: String,
    pub title: String,
    pub artists: Vec<String>,
    /// The cover's address ([`cover_url`]).
    pub thumbnail: Option<String>,
}

impl Track {
    pub fn artist_line(&self) -> String {
        self.artists.join(", ")
    }
}

/// The fields one `state-update` carries; an absent one didn't change.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StateUpdate {
    /// `Some(None)`: nothing is loaded now.
    pub track: Option<Option<Track>>,
    pub playing: Option<bool>,
    pub volume: Option<u32>,
    pub progress: Option<f64>,
    pub duration: Option<f64>,
    /// The whole queue: the player sends it only when it changes.
    pub queue: Option<Vec<Track>>,
    /// Where in the queue the player is.
    pub position: Option<usize>,
    /// `Some(None)`: the last error is gone.
    pub error: Option<Option<String>>,
    /// The player shows the video in its own window.
    pub video: Option<bool>,
}

/// What the player says.
#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    State(StateUpdate),
    /// The connection was not accepted (a wrong token).
    Refused(String),
    /// The player reports a failure.
    Error(String),
    /// The songs a search found, and the query they answer when the player
    /// says it.
    Results(Option<String>, Vec<Found>),
}

/// One text frame from the player; `None` for what ♪ doesn't use.
pub fn parse(text: &str) -> Option<Message> {
    let value: Value = serde_json::from_str(text).ok()?;
    let said = |key: &str| value[key].as_str().unwrap_or_default().to_string();
    match value["type"].as_str()? {
        "state-update" => Some(Message::State(update_of(value["state"].as_object()?))),
        "auth" if value["success"] == false => Some(Message::Refused(said("message"))),
        "error" => Some(Message::Error(said("error"))),
        "search-results" => Some(Message::Results(
            value["query"].as_str().map(str::to_string),
            found_of(value["results"].as_array()?),
        )),
        _ => None,
    }
}

/// The songs among a search's results, those that can be played.
fn found_of(results: &[Value]) -> Vec<Found> {
    results
        .iter()
        .filter(|result| result["type"] == "song")
        .filter_map(|result| {
            let raw = &result["data"];
            let track = track_of(raw).filter(|track| !track.id.is_empty())?;
            Some(Found {
                duration: raw["duration"].as_f64().map(|seconds| seconds as u64),
                track,
                raw: raw.clone(),
            })
        })
        .collect()
}

fn update_of(state: &serde_json::Map<String, Value>) -> StateUpdate {
    let number = |key: &str| state.get(key).and_then(Value::as_f64);
    StateUpdate {
        track: state.get("currentTrack").map(track_of),
        playing: state.get("isPlaying").and_then(Value::as_bool),
        volume: number("volume").map(|volume| volume.round().clamp(0., 100.) as u32),
        progress: number("progress"),
        duration: number("duration"),
        // Every entry keeps its place: controls go by the player's indices.
        queue: state.get("queue").and_then(Value::as_array).map(|queue| {
            queue
                .iter()
                .map(|t| track_of(t).unwrap_or_default())
                .collect()
        }),
        position: state
            .get("queuePosition")
            .and_then(Value::as_u64)
            .and_then(|at| usize::try_from(at).ok()),
        error: state
            .get("error")
            .map(|error| error.as_str().map(str::to_string)),
        video: state.get("video").and_then(Value::as_bool),
    }
}

fn track_of(track: &Value) -> Option<Track> {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    track.is_object().then(|| Track {
        thumbnail: track["thumbnail"].as_str().and_then(cover_url),
        id: text(&track["videoId"]),
        title: text(&track["title"]),
        artists: track["artists"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|artist| artist["name"].as_str().map(str::to_string))
            .collect(),
    })
}

/// A song a search found.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub track: Track,
    /// The piece's length in seconds.
    pub duration: Option<u64>,
    /// As the player sent it: enqueuing hands it back.
    raw: Value,
}

impl Found {
    /// Put it at the queue's end.
    pub fn enqueue(&self) -> Control {
        Control::Enqueue(self.raw.clone())
    }
}

/// How long a search is waited for.
pub const SEARCH_TIMEOUT: Duration = Duration::from_secs(15);

/// How long an added song is waited for in the queue.
pub const ADD_TIMEOUT: Duration = SEARCH_TIMEOUT;

/// How many unanswered searches are remembered.
const OUTSTANDING_SEARCHES: usize = 16;

/// What ♪ shows of the search.
#[derive(Debug, PartialEq)]
pub enum Searching<'a> {
    /// No search: the queue shows.
    Closed,
    Loading,
    Failed,
    /// Empty when nothing was found.
    Results(&'a [Found]),
}

/// The one search of a connection. An answer that says its query is taken
/// only for the newest search; an older one's only counts that search as
/// answered. One that doesn't say is counted: the one that
/// completes the count is shown, and so is one more for each search that
/// expired, which may be the real one.
#[derive(Debug, Default)]
pub struct Search {
    /// Numbers the searches, so an older one's timeout says nothing.
    run: u64,
    /// The newest search's query, as sent.
    query: String,
    /// The queries sent and not answered yet, oldest first, at most
    /// [`OUTSTANDING_SEARCHES`].
    outstanding: VecDeque<String>,
    /// How many of the oldest of them expired; their answers may still come.
    overdue: usize,
    /// An answer completed the current search.
    answered: bool,
    open: bool,
    found: Option<Vec<Found>>,
}

impl Search {
    /// Search for `query`: the search's number, for [`Self::expire`], and
    /// what to send; `None` for a blank one.
    pub fn begin(&mut self, query: &str) -> Option<(u64, Control)> {
        let query = query.trim();
        if query.is_empty() {
            return None;
        }
        self.run += 1;
        if self.outstanding.len() == OUTSTANDING_SEARCHES {
            self.outstanding.pop_front();
            self.overdue = self.overdue.saturating_sub(1);
        }
        self.outstanding.push_back(query.to_string());
        self.answered = false;
        self.open = true;
        self.found = None;
        self.query = query.to_string();
        Some((self.run, Control::Search(query.to_string())))
    }

    /// Results arrived, with the query they answer if the player says it;
    /// `true` when they are now shown. Another query's, or with none due,
    /// they are a stale search's or another client's.
    pub fn answer(&mut self, query: Option<&str>, found: Vec<Found>) -> bool {
        if let Some(query) = query {
            if query != self.query {
                // An older search of ours is answered; else another client's.
                let Some(older) = self.outstanding.iter().position(|sent| sent == query) else {
                    return false;
                };
                let was_waiting = older >= self.overdue;
                self.outstanding.remove(older);
                if !was_waiting {
                    self.overdue -= 1;
                    return false;
                }
                // It may complete the count of what came without a query.
                self.answered = self.waiting() == 0;
                return self.open && self.answered;
            }
            self.outstanding.truncate(self.overdue);
            self.answered = true;
        } else if self.waiting() > 0 {
            self.outstanding.remove(self.overdue);
            self.answered = self.waiting() == 0;
        } else if self.overdue > 0 {
            self.outstanding.pop_front();
            self.overdue -= 1;
            if !self.answered {
                return false;
            }
        } else {
            return false;
        }
        self.found = Some(found);
        self.open && self.waiting() == 0
    }

    /// Search `run` has had [`SEARCH_TIMEOUT`]: show what came, else that
    /// it failed. `true` when that is news.
    pub fn expire(&mut self, run: u64) -> bool {
        if run != self.run || self.waiting() == 0 {
            return false;
        }
        self.overdue = self.outstanding.len();
        self.open
    }

    /// Searches still waited for.
    fn waiting(&self) -> usize {
        self.outstanding.len() - self.overdue
    }

    /// Back to the queue.
    pub fn clear(&mut self) {
        self.open = false;
        self.found = None;
    }

    pub fn view(&self) -> Searching<'_> {
        match &self.found {
            _ if !self.open => Searching::Closed,
            _ if self.waiting() > 0 => Searching::Loading,
            Some(found) => Searching::Results(found),
            None => Searching::Failed,
        }
    }
}

/// What the player is doing, built from its updates.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlayerSnapshot {
    pub track: Option<Track>,
    pub playing: bool,
    /// 0–100; `None` until the player says.
    pub volume: Option<u32>,
    /// Seconds into the piece.
    pub progress: f64,
    /// The piece's length in seconds, 0 when unknown.
    pub duration: f64,
    pub queue: Vec<Track>,
    /// The index in `queue` of the piece the player is on.
    pub position: usize,
    pub error: Option<String>,
    pub video: bool,
    /// The songs added and not yet seen in the queue.
    adding: Vec<Adding>,
}

/// A song on its way into the queue.
#[derive(Clone, Debug, PartialEq)]
struct Adding {
    id: String,
    /// How many copies the queue had when it was added.
    copies: usize,
    /// When to stop waiting for it.
    until: Instant,
    /// Whether to jump to it once it lands: a "play now".
    play: bool,
}

impl PlayerSnapshot {
    /// Take an update. `true` when something ♪ shows changed: the progress
    /// and duration ticking along don't count.
    pub fn apply(&mut self, update: StateUpdate) -> bool {
        fn set<T: PartialEq>(field: &mut T, value: Option<T>) -> bool {
            let Some(value) = value else { return false };
            let changed = *field != value;
            *field = value;
            changed
        }
        set(&mut self.progress, update.progress);
        set(&mut self.duration, update.duration);
        // Every field is applied: no short circuit.
        set(&mut self.track, update.track)
            | set(&mut self.playing, update.playing)
            | set(&mut self.volume, update.volume.map(Some))
            | set(&mut self.queue, update.queue)
            | set(&mut self.position, update.position)
            | set(&mut self.error, update.error)
            | set(&mut self.video, update.video)
    }

    /// Add a found song at the queue's end. `None` while the same song is
    /// still on its way there, for at most [`ADD_TIMEOUT`].
    pub fn add(&mut self, found: &Found, now: Instant) -> Option<Control> {
        let id = &found.track.id;
        self.adding.retain(|adding| now < adding.until);
        if self.adding.iter().any(|adding| adding.id == *id) {
            return None;
        }
        self.adding.push(Adding {
            id: id.clone(),
            copies: self.copies(id),
            until: now + ADD_TIMEOUT,
            play: false,
        });
        Some(found.enqueue())
    }

    /// Play a found song at once. The player only adds at the queue's end
    /// (behind what autoplay keeps there), so it is added, and once the
    /// queue shows it, [`Self::finish_play_now`] brings it next. A song
    /// already on its way is not added again; the latest "play now" wins.
    pub fn play_now(&mut self, found: &Found, now: Instant) -> Option<Control> {
        let control = self.add(found, now);
        for adding in &mut self.adding {
            adding.play = adding.id == found.track.id;
            if adding.play {
                adding.until = now + ADD_TIMEOUT;
            }
        }
        control
    }

    /// After a queue update: forget the added songs it shows, and those
    /// waited for too long; move the song of a "play now" right after the
    /// current one, keeping what was coming, and jump to it.
    pub fn finish_play_now(&mut self, now: Instant) -> Vec<Control> {
        let mut play = None;
        let mut adding = std::mem::take(&mut self.adding);
        adding.retain(|adding| {
            if now >= adding.until {
                return false;
            }
            let landed = self.copies(&adding.id) > adding.copies;
            if landed && adding.play {
                play = self.queue.iter().rposition(|track| track.id == adding.id);
            }
            !landed
        });
        self.adding = adding;
        let Some(from) = play else {
            return Vec::new();
        };
        let to = match self.track {
            Some(_) => (self.position + 1).min(from),
            None => from,
        };
        let moved = (to != from).then_some(Control::Move { from, to });
        moved.into_iter().chain([Control::PlayAt(to)]).collect()
    }

    fn copies(&self, id: &str) -> usize {
        self.queue.iter().filter(|track| track.id == id).count()
    }

    /// Show the video, or hide it when the player says it shows.
    pub fn toggle_video(&self) -> Control {
        Control::Video(!self.video)
    }

    /// The main button: pause what plays, else resume.
    pub fn toggle(&self) -> Control {
        if self.playing {
            Control::Pause
        } else {
            Control::Resume
        }
    }

    /// The progress and length in whole seconds, as they are shown.
    pub fn clock(&self) -> (u64, u64) {
        // A cast from a float saturates: negative and NaN read as 0.
        (self.progress as u64, self.duration as u64)
    }

    /// Jump to `seconds` into the piece; `None` while its length is unknown.
    pub fn seek(&mut self, seconds: f64) -> Option<Control> {
        if self.duration < 1. {
            return None;
        }
        let to = seconds.clamp(0., self.duration).round() as u32;
        self.progress = f64::from(to);
        Some(Control::Seek(to))
    }

    /// Play the queue's `index`, if it still holds the track `id` (the queue
    /// may have moved since it was drawn) and isn't the current one.
    pub fn play_at(&self, index: usize, id: &str) -> Option<Control> {
        self.other_item(index, id).then_some(Control::PlayAt(index))
    }

    /// Take the queue's `index` out, on the same terms as [`Self::play_at`].
    pub fn remove_at(&self, index: usize, id: &str) -> Option<Control> {
        self.other_item(index, id).then_some(Control::Remove(index))
    }

    fn other_item(&self, index: usize, id: &str) -> bool {
        index != self.position && self.queue.get(index).is_some_and(|track| track.id == id)
    }

    /// The covers worth having, at most `limit`, nearest first: the current
    /// track's, the ones coming up, then the ones played.
    pub fn covers(&self, limit: usize) -> Vec<&str> {
        let (played, coming) = self.queue.split_at(self.position.min(self.queue.len()));
        let mut covers: Vec<&str> = Vec::new();
        for track in self.track.iter().chain(coming).chain(played) {
            if covers.len() == limit {
                break;
            }
            if let Some(url) = track.thumbnail.as_deref()
                && !covers.contains(&url)
            {
                covers.push(url);
            }
        }
        covers
    }

    /// "Previous": restart the piece once it is a few seconds in (the
    /// player's own `PREVIOUS` does not seek), else the one before.
    pub fn previous(&self) -> Control {
        if self.progress > RESTART_AFTER {
            Control::Restart
        } else {
            Control::Previous
        }
    }
}

/// A control or a request, as the player takes it.
#[derive(Clone, Debug, PartialEq)]
pub enum Control {
    Pause,
    Resume,
    Next,
    Previous,
    Restart,
    /// 0–100.
    Volume(u32),
    /// Seconds into the piece.
    Seek(u32),
    /// Play the queue's item at this index.
    PlayAt(usize),
    /// Take the queue's item at this index out.
    Remove(usize),
    /// Put a track, as the player sent it, at the queue's end.
    Enqueue(Value),
    /// Move the queue's item `from` to `to`.
    Move {
        from: usize,
        to: usize,
    },
    /// Show or hide the video.
    Video(bool),
    /// Look songs up.
    Search(String),
}

impl Control {
    /// The `command` message carrying this control.
    pub fn encode(&self) -> String {
        let action = match *self {
            // The one that is not a `command`.
            Control::Search(ref query) => {
                return json!({"type": "search-request", "query": query, "searchType": "songs"})
                    .to_string();
            }
            Control::Enqueue(ref track) => json!({"category": "ADD_TO_QUEUE", "track": track}),
            Control::Move { from, to } => {
                json!({"category": "MOVE_QUEUE_ITEM", "fromIndex": from, "toIndex": to})
            }
            Control::Video(enabled) => json!({"category": "SET_VIDEO", "enabled": enabled}),
            Control::Pause => json!({"category": "PAUSE"}),
            Control::Resume => json!({"category": "RESUME"}),
            Control::Next => json!({"category": "NEXT"}),
            Control::Previous => json!({"category": "PREVIOUS"}),
            Control::Restart => json!({"category": "SEEK", "position": 0}),
            Control::Volume(volume) => {
                json!({"category": "SET_VOLUME", "volume": volume.min(100)})
            }
            Control::Seek(position) => json!({"category": "SEEK", "position": position}),
            Control::PlayAt(position) => {
                json!({"category": "SET_QUEUE_POSITION", "position": position})
            }
            Control::Remove(index) => json!({"category": "REMOVE_FROM_QUEUE", "index": index}),
        };
        json!({"type": "command", "action": action}).to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn update(text: &str) -> StateUpdate {
        match parse(text) {
            Some(Message::State(update)) => update,
            other => panic!("not a state update: {other:?}"),
        }
    }

    const FULL: &str = r#"{"type":"state-update","state":{"currentTrack":{"videoId":"abc","title":"Song","artists":[{"artistId":"1","name":"One"},{"artistId":"2","name":"Two"}],"duration":200},"isPlaying":true,"volume":42,"progress":7.5,"duration":200,"error":null,"queue":[],"video":false}}"#;

    #[test]
    fn reads_the_settings_and_keeps_defaults_for_what_is_missing() {
        assert_eq!(
            Settings::from_json(None, Source::GentleStream),
            Settings::default()
        );
        let only_source = json!({"source": "external"});
        assert_eq!(
            Settings::from_json(Some(&only_source), Source::GentleStream),
            Settings {
                source: Source::External,
                ..Settings::default()
            }
        );
        let odd = json!({"source": "radio", "url": "  ", "token": 3});
        assert_eq!(
            Settings::from_json(Some(&odd), Source::GentleStream),
            Settings::default()
        );
    }

    #[test]
    fn the_player_is_at_port_8765_unless_saved_otherwise() {
        assert_eq!(Settings::default().url, "ws://127.0.0.1:8765/ws");
        assert_eq!(connect_url("", ""), Ok("ws://127.0.0.1:8765/ws".into()));
    }

    #[test]
    fn a_saved_address_is_kept() {
        let saved = json!({"source": "external", "url": "ws://127.0.0.1:8080/ws"});
        assert_eq!(
            Settings::from_json(Some(&saved), Source::GentleStream).url,
            "ws://127.0.0.1:8080/ws"
        );
    }

    #[test]
    fn settings_round_trip() {
        let settings = Settings {
            source: Source::External,
            url: "ws://localhost:9000/ws".into(),
            token: "secret".into(),
            start_command: r#"run "C:\My Player\start.ps1" -Port 8097"#.into(),
        };
        assert_eq!(
            Settings::from_json(Some(&settings.to_json()), Source::GentleStream),
            settings
        );
    }

    #[test]
    fn reads_the_start_command_trimmed_and_none_when_blank() {
        let read =
            |value: Value| Settings::from_json(Some(&value), Source::GentleStream).start_command;
        assert_eq!(Settings::default().start_command, "");
        assert_eq!(
            read(json!({"startCommand": "  player start  "})),
            "player start"
        );
        assert_eq!(read(json!({"startCommand": "   "})), "");
        assert_eq!(read(json!({"startCommand": 3})), "");
    }

    #[test]
    fn a_start_command_goes_to_the_shell_as_written() {
        let command = r#""C:\a b\p.exe" --x "y z" && echo ok"#;
        assert_eq!(
            shell_invocation(command, true),
            (
                "cmd",
                ["/d", "/s", "/c", &format!("\"{command}\"")]
                    .map(String::from)
                    .to_vec()
            )
        );
        assert_eq!(
            shell_invocation(command, false),
            ("/bin/sh", ["-c", command].map(String::from).to_vec())
        );
    }

    fn down() -> Player {
        Player::default()
    }

    #[test]
    fn starts_only_with_a_command_and_no_connection() {
        let mut startup = Startup::default();
        let now = Instant::now();
        let up = Player {
            connected: true,
            ..down()
        };
        assert_eq!(startup.begin("", &down(), now), None);
        assert_eq!(startup.begin("  ", &down(), now), None);
        assert_eq!(startup.begin("player", &up, now), None);
        assert!(!startup.running());
        assert!(startup.begin("player", &down(), now).is_some());
        assert!(startup.running());
        // One at a time.
        assert_eq!(startup.begin("player", &down(), now + START_GRACE), None);
    }

    #[test]
    fn a_player_that_is_probably_up_is_not_started() {
        let mut startup = Startup::default();
        let now = Instant::now();
        let refused = Player {
            refused: true,
            ..down()
        };
        assert_eq!(startup.begin("player", &refused, now), None);
        let heard = Player {
            heard: Some(now),
            ..down()
        };
        let soon = now + START_GRACE - Duration::from_secs(1);
        assert_eq!(startup.begin("player", &heard, soon), None);
        assert!(startup.begin("player", &heard, now + START_GRACE).is_some());
    }

    #[test]
    fn a_player_lost_since_it_was_heard_from_is_started_at_once() {
        let mut startup = Startup::default();
        let now = Instant::now();
        let soon = now + Duration::from_secs(1);
        // Heard again since the loss: it is back.
        let back = Player {
            heard: Some(soon),
            lost: Some(now),
            ..down()
        };
        assert_eq!(startup.begin("player", &back, soon), None);
        // Lost after, or as, it was last heard from: it is down.
        for lost in [now, soon] {
            let gone = Player {
                heard: Some(now),
                lost: Some(lost),
                ..down()
            };
            assert!(Startup::default().begin("player", &gone, soon).is_some());
        }
        // A start that didn't fail still gets its time, lost or not.
        let gone = Player {
            lost: Some(now),
            ..down()
        };
        let run = startup.begin("player", &down(), now).unwrap();
        startup.finish(run, Ok(0));
        assert_eq!(startup.begin("player", &gone, soon), None);
    }

    #[test]
    fn a_command_still_running_after_the_timeout_can_be_run_again() {
        let mut startup = Startup::default();
        let now = Instant::now();
        let old = startup.begin("player", &down(), now).unwrap();
        assert!(startup.expire(old));
        let new = startup
            .begin("player", &down(), now + START_TIMEOUT)
            .unwrap();
        assert!(!startup.finish(old, Ok(1)));
        assert!(startup.expire(new));
        assert!(startup.answered());
        assert!(!startup.finish(new, Ok(1)));
        assert_eq!(startup.failure(), None);
    }

    #[test]
    fn a_start_that_worked_is_given_time_before_another() {
        let mut startup = Startup::default();
        let now = Instant::now();
        let run = startup.begin("player", &down(), now).unwrap();
        assert!(startup.finish(run, Ok(0)));
        let soon = now + START_GRACE - Duration::from_secs(1);
        assert_eq!(startup.begin("player", &down(), soon), None);
        assert!(
            startup
                .begin("player", &down(), now + START_GRACE)
                .is_some()
        );
    }

    #[test]
    fn a_failed_start_is_kept_until_the_next_one_or_a_connection() {
        let mut startup = Startup::default();
        let now = Instant::now();
        let run = startup.begin("player", &down(), now).unwrap();
        startup.finish(run, Ok(3));
        assert!(!startup.running());
        assert_eq!(startup.failure(), Some(&StartFailure::Exit(3)));
        // Opening without running anything keeps what there is to say.
        assert_eq!(startup.begin("", &down(), now), None);
        assert_eq!(startup.failure(), Some(&StartFailure::Exit(3)));
        // A failure needs no grace period: nothing is coming up.
        let run = startup.begin("player", &down(), now).unwrap();
        assert_eq!(startup.failure(), None);
        startup.finish(run, Err("no shell".into()));
        assert_eq!(
            startup.failure(),
            Some(&StartFailure::Other("no shell".into()))
        );
        assert!(startup.answered());
        assert_eq!(startup.failure(), None);
        // Nothing left to forget: no news.
        assert!(!startup.answered());
    }

    #[test]
    fn a_start_that_never_ends_is_over_once_the_player_answers() {
        let mut startup = Startup::default();
        let now = Instant::now();
        let run = startup.begin("player", &down(), now).unwrap();
        assert!(startup.answered());
        assert!(!startup.running());
        assert!(
            startup
                .begin("player", &down(), now + START_GRACE)
                .is_some()
        );
        // The older command ending says nothing about the newer one.
        assert!(!startup.finish(run, Ok(1)));
        assert!(startup.running());
        // Nor does it matter once the player has answered.
        let mut startup = Startup::default();
        let run = startup.begin("player", &down(), now).unwrap();
        startup.answered();
        assert!(!startup.finish(run, Ok(1)));
        assert_eq!(startup.failure(), None);
    }

    #[test]
    fn a_start_that_never_ends_is_over_after_a_while() {
        let mut startup = Startup::default();
        let now = Instant::now();
        let run = startup.begin("player", &down(), now).unwrap();
        assert!(startup.expire(run));
        assert!(!startup.running());
        assert!(!startup.expire(run));
        // A late failure is still worth saying.
        assert!(startup.finish(run, Ok(2)));
        assert_eq!(startup.failure(), Some(&StartFailure::Exit(2)));
        let next = startup.begin("player", &down(), now).unwrap();
        assert!(!startup.expire(run));
        assert!(startup.expire(next));
    }

    #[test]
    fn another_start_command_forgets_the_old_one() {
        let mut startup = Startup::default();
        let now = Instant::now();
        assert!(!startup.reset());
        let run = startup.begin("player", &down(), now).unwrap();
        startup.finish(run, Ok(3));
        assert!(startup.reset());
        assert_eq!(startup.failure(), None);
        // One still running or just run is not waited for.
        let old = startup.begin("player", &down(), now).unwrap();
        assert!(startup.reset());
        assert!(!startup.running());
        let new = startup.begin("other", &down(), now).unwrap();
        assert_ne!(old, new);
        assert!(!startup.finish(old, Ok(1)));
        assert!(startup.running());
    }

    #[test]
    fn connects_only_to_this_computer() {
        assert_eq!(connect_url("", ""), Ok(DEFAULT_URL.into()));
        assert_eq!(
            connect_url(" ws://localhost:9000/ws ", ""),
            Ok("ws://localhost:9000/ws".into())
        );
        assert_eq!(
            connect_url("ws://[::1]:8080/ws", ""),
            Ok("ws://[::1]:8080/ws".into())
        );
        assert_eq!(
            connect_url("ws://127.0.0.2/ws", ""),
            Ok("ws://127.0.0.2/ws".into())
        );
        assert_eq!(
            connect_url("ws://192.168.1.5:8080/ws", ""),
            Err(UrlError::NotLoopback)
        );
        assert_eq!(
            connect_url("ws://localhost.example.com/ws", ""),
            Err(UrlError::NotLoopback)
        );
        assert_eq!(
            connect_url("wss://127.0.0.1/ws", ""),
            Err(UrlError::NotWebSocket)
        );
        assert_eq!(connect_url("8080", ""), Err(UrlError::NotWebSocket));
    }

    #[test]
    fn a_bad_port_or_address_says_so() {
        for url in [
            "ws://127.0.0.1:99999/ws",
            "ws://127.0.0.1:abc/ws",
            "WS://localhost:-1/ws",
            "ws://127.0.0.1:0/ws",
            "ws://[::1/ws",
            "ws://999.0.0.1/ws",
            "ws://",
        ] {
            assert_eq!(connect_url(url, ""), Err(UrlError::Invalid), "{url}");
        }
        for url in ["127.0.0.1:8080", "http://127.0.0.1:99999/ws"] {
            assert_eq!(connect_url(url, ""), Err(UrlError::NotWebSocket), "{url}");
        }
    }

    #[test]
    fn look_alike_hosts_are_refused() {
        for url in [
            "ws://0.0.0.0/ws",
            "ws://[::]/ws",
            "ws://[::ffff:127.0.0.1]/ws",
            "ws://127.0.0.1.nip.io/ws",
            "ws://localhost./ws",
            "ws://127.0.0.1@evil.com/ws",
            "ws://127.0.0.1:80@evil.com/ws",
        ] {
            assert_eq!(connect_url(url, ""), Err(UrlError::NotLoopback), "{url}");
        }
    }

    /// Nobody chose: ♪ works on Windows, where gentle-stream can't run, with
    /// the built-in player; elsewhere it stays gentle-stream.
    #[test]
    fn the_default_source_per_system() {
        use Source::{BuiltIn, GentleStream};
        assert_eq!(Source::default_for("windows", false), BuiltIn);
        // A backend (WSL) runs gentle-stream.
        assert_eq!(Source::default_for("windows", true), GentleStream);
        for os in ["macos", "linux"] {
            assert_eq!(Source::default_for(os, false), GentleStream, "{os}");
        }
        assert_eq!(Settings::from_json(None, BuiltIn).source, BuiltIn);
        let odd = json!({"source": "other"});
        assert_eq!(Settings::from_json(Some(&odd), BuiltIn).source, BuiltIn);
    }

    #[test]
    fn a_saved_source_is_kept_whatever_the_default() {
        use Source::{BuiltIn, External, GentleStream};
        for source in [BuiltIn, External, GentleStream] {
            let saved = Settings {
                source,
                ..Settings::default()
            }
            .to_json();
            for default in [BuiltIn, GentleStream] {
                assert_eq!(Settings::from_json(Some(&saved), default).source, source);
            }
        }
    }

    /// The built-in player takes a port of the system's choosing, and dies
    /// with the app.
    #[test]
    fn how_the_built_in_player_is_started() {
        assert_eq!(
            builtin_args("/data/player/player.mjs"),
            [
                "/data/player/player.mjs",
                "--port",
                "0",
                "--exit-with-stdin"
            ]
        );
        assert_eq!(
            listening_url("Listening on ws://127.0.0.1:50123/ws\n").as_deref(),
            Some("ws://127.0.0.1:50123/ws")
        );
        for other in [
            "",
            "Port 0 is not available",
            "Listening on ws://10.0.0.1:5/ws",
            "Listening on ws://127.0.0.1:0/ws",
            "Listening on ws://127.0.0.1:abc/ws",
        ] {
            assert_eq!(listening_url(other), None, "{other}");
        }
    }

    #[test]
    fn only_a_whole_loopback_address_is_taken_from_the_player() {
        for other in [
            "Listening on ws://127.0.0.1:70000/ws",
            "Listening on ws://127.0.0.1:80/ws/x",
            "Listening on ws://127.0.0.1:80@evil.com/ws",
            "warning Listening on ws://127.0.0.1:80/ws",
        ] {
            assert_eq!(listening_url(other), None, "{other}");
        }
    }

    #[test]
    fn a_crash_is_said_by_its_error_not_nodes_version() {
        let missing = "node:internal/modules/cjs/loader:1228\n  throw err;\n  ^\n\n\
            Error: Cannot find module 'x'\n    at Module._resolve (a.js:1:1) {\n  \
            code: 'MODULE_NOT_FOUND'\n}\n\nNode.js v22.19.0\n";
        assert_eq!(crash_line(missing), Some("Error: Cannot find module 'x'"));
        assert_eq!(
            crash_line("TypeError [ERR_X]: bad\n    at f\nNode.js v22.1.0"),
            Some("TypeError [ERR_X]: bad")
        );
        assert_eq!(
            crash_line("a warning\nPort 0 is not available\n\nNode.js v22.1.0\n"),
            Some("Port 0 is not available")
        );
        assert_eq!(crash_line("\nNode.js v22.1.0\n"), None);
        assert_eq!(crash_line(""), None);
    }

    #[test]
    fn what_the_built_in_player_is_missing() {
        use Needed::{Mpv, Node, YtDlp};
        assert_eq!(needed(true, true, true), []);
        assert_eq!(needed(false, false, false), [Node, Mpv, YtDlp]);
        assert_eq!(needed(true, false, true), [Mpv]);
        assert_eq!(needed(true, true, false), [YtDlp]);
    }

    #[test]
    fn an_odd_music_key_keeps_gentle_stream() {
        for v in [
            json!(null),
            json!("x"),
            json!([1]),
            json!({}),
            json!({"source": null}),
        ] {
            assert_eq!(
                Settings::from_json(Some(&v), Source::GentleStream).source,
                Source::GentleStream,
                "{v}"
            );
        }
    }

    #[test]
    fn a_form_saves_only_what_the_user_changed() {
        let shown = Settings {
            source: Source::External,
            ..Settings::default()
        };
        // Another window saved all of these after the form was filled.
        let saved = Settings {
            source: Source::External,
            url: "ws://localhost:9000/ws".into(),
            token: "new".into(),
            start_command: "start".into(),
        };
        assert_eq!(saved.with_edits(&shown, &shown), saved);
        let typed = Settings {
            token: "typed".into(),
            ..shown.clone()
        };
        assert_eq!(
            saved.with_edits(&shown, &typed),
            Settings {
                token: "typed".into(),
                ..saved.clone()
            }
        );
        // Clearing a field is a change too.
        let cleared = Settings {
            start_command: String::new(),
            ..saved.clone()
        };
        assert_eq!(saved.with_edits(&saved, &cleared), cleared);
    }

    #[test]
    fn only_leaving_gentle_stream_stops_it() {
        use Source::{External, GentleStream};
        assert!(stops_gentle_stream(GentleStream, External));
        assert!(!stops_gentle_stream(External, External));
        assert!(!stops_gentle_stream(External, GentleStream));
        assert!(!stops_gentle_stream(GentleStream, GentleStream));
    }

    #[test]
    fn a_token_goes_in_the_query_encoded() {
        assert_eq!(
            connect_url(DEFAULT_URL, "a b&c"),
            Ok("ws://127.0.0.1:8765/ws?token=a+b%26c".into())
        );
    }

    #[test]
    fn a_full_update_fills_the_state() {
        let mut state = PlayerSnapshot::default();
        assert!(state.apply(update(FULL)));
        let track = state.track.as_ref().unwrap();
        assert_eq!(track.id, "abc");
        assert_eq!(track.title, "Song");
        assert_eq!(track.artist_line(), "One, Two");
        assert!(state.playing);
        assert_eq!(state.volume, Some(42));
        assert_eq!(state.progress, 7.5);
        assert_eq!(state.duration, 200.);
        assert_eq!(state.error, None);
    }

    #[test]
    fn a_partial_update_changes_only_what_it_carries() {
        let mut state = PlayerSnapshot::default();
        state.apply(update(FULL));
        let before = state.clone();
        // Progress alone ticks along without being news to the view.
        assert!(!state.apply(update(
            r#"{"type":"state-update","state":{"progress":8.5}}"#
        )));
        assert_eq!(state.progress, 8.5);
        assert_eq!(state.track, before.track);
        assert!(state.apply(update(
            r#"{"type":"state-update","state":{"isPlaying":false,"error":"no stream"}}"#
        )));
        assert!(!state.playing);
        assert_eq!(state.error.as_deref(), Some("no stream"));
        assert_eq!(state.volume, Some(42));
        assert!(state.apply(update(
            r#"{"type":"state-update","state":{"currentTrack":null,"error":null}}"#
        )));
        assert_eq!(state.track, None);
        assert_eq!(state.error, None);
    }

    #[test]
    fn volume_is_kept_within_bounds() {
        let over = update(r#"{"type":"state-update","state":{"volume":130.6}}"#);
        assert_eq!(over.volume, Some(100));
        let part = update(r#"{"type":"state-update","state":{"volume":19.6}}"#);
        assert_eq!(part.volume, Some(20));
    }

    #[test]
    fn reads_refusals_and_errors_and_ignores_the_rest() {
        assert_eq!(
            parse(r#"{"type":"auth","success":false,"message":"Authentication failed"}"#),
            Some(Message::Refused("Authentication failed".into()))
        );
        assert_eq!(
            parse(r#"{"type":"error","error":"boom"}"#),
            Some(Message::Error("boom".into()))
        );
        for ignored in [
            r#"{"type":"auth","success":true}"#,
            r#"{"type":"event","event":"client-connected"}"#,
            r#"{"type":"state-update"}"#,
            "not json",
        ] {
            assert_eq!(parse(ignored), None, "{ignored}");
        }
    }

    #[test]
    fn toggle_pauses_what_plays_and_resumes_the_rest() {
        let mut state = PlayerSnapshot::default();
        assert_eq!(state.toggle(), Control::Resume);
        state.playing = true;
        assert_eq!(state.toggle(), Control::Pause);
    }

    #[test]
    fn previous_restarts_past_three_seconds() {
        let mut state = PlayerSnapshot {
            progress: 3.,
            ..Default::default()
        };
        assert_eq!(state.previous(), Control::Previous);
        state.progress = 3.1;
        assert_eq!(state.previous(), Control::Restart);
    }

    #[test]
    fn encodes_each_control_as_a_command() {
        let sent = |control: Control| {
            serde_json::from_str::<Value>(&control.encode()).expect("a JSON command")
        };
        let command = |action: Value| json!({"type": "command", "action": action});
        assert_eq!(sent(Control::Pause), command(json!({"category": "PAUSE"})));
        assert_eq!(
            sent(Control::Resume),
            command(json!({"category": "RESUME"}))
        );
        assert_eq!(sent(Control::Next), command(json!({"category": "NEXT"})));
        assert_eq!(
            sent(Control::Previous),
            command(json!({"category": "PREVIOUS"}))
        );
        assert_eq!(
            sent(Control::Restart),
            command(json!({"category": "SEEK", "position": 0}))
        );
        assert_eq!(
            sent(Control::Volume(150)),
            command(json!({"category": "SET_VOLUME", "volume": 100}))
        );
    }

    fn queue_state() -> PlayerSnapshot {
        let mut state = PlayerSnapshot::default();
        state.apply(update(
            r#"{"type":"state-update","state":{"currentTrack":{"videoId":"b","title":"B","artists":[],"thumbnail":"https://img.test/b.jpg"},"queue":[{"videoId":"a","title":"A","thumbnail":"https://img.test/a.jpg"},{"videoId":"b","title":"B","thumbnail":"https://img.test/b.jpg"},{"videoId":"c","title":"C"},{"videoId":"d","title":"D","thumbnail":"http://img.test/d.webp"}],"queuePosition":1,"progress":7.5,"duration":200}}"#,
        ));
        state
    }

    #[test]
    fn only_web_pictures_are_covers() {
        for url in ["https://img.test/a.jpg", "http://127.0.0.1:9/a.png"] {
            assert_eq!(cover_url(url).as_deref(), Some(url));
        }
        for url in [
            "",
            "a.jpg",
            "file:///etc/passwd",
            "data:image/png;base64,AAAA",
            "ftp://img.test/a.png",
            "https://",
        ] {
            assert_eq!(cover_url(url), None, "{url}");
        }
    }

    #[test]
    fn reads_the_cover_of_a_track() {
        assert_eq!(
            queue_state().track.unwrap().thumbnail.as_deref(),
            Some("https://img.test/b.jpg")
        );
        let odd = update(
            r#"{"type":"state-update","state":{"currentTrack":{"videoId":"b","thumbnail":"file:///x"}}}"#,
        );
        assert_eq!(odd.track.unwrap().unwrap().thumbnail, None);
    }

    #[test]
    fn reads_the_queue_and_where_the_player_is_in_it() {
        let mut state = queue_state();
        let titles: Vec<_> = state.queue.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles, ["A", "B", "C", "D"]);
        assert_eq!(state.position, 1);
        assert!(state.apply(update(
            r#"{"type":"state-update","state":{"queuePosition":2}}"#
        )));
        assert_eq!((state.position, state.queue.len()), (2, 4));
        // An unreadable entry keeps its place, so indices stay the player's.
        assert!(state.apply(update(
            r#"{"type":"state-update","state":{"queue":[null,{"videoId":"z","title":"Z"}]}}"#
        )));
        assert_eq!(state.queue.len(), 2);
        assert_eq!(state.queue[1].id, "z");
    }

    #[test]
    fn the_clock_moves_by_the_second() {
        let mut state = queue_state();
        assert_eq!(state.clock(), (7, 200));
        state.progress = 7.9;
        assert_eq!(state.clock(), (7, 200));
        state.progress = 8.1;
        assert_eq!(state.clock(), (8, 200));
        state.progress = -1.;
        assert_eq!(state.clock(), (0, 200));
    }

    #[test]
    fn seeking_stays_within_the_piece() {
        let mut state = queue_state();
        assert_eq!(state.seek(95.4), Some(Control::Seek(95)));
        // The bar stays where it was let go until the player says.
        assert_eq!(state.clock(), (95, 200));
        assert_eq!(state.seek(999.), Some(Control::Seek(200)));
        assert_eq!(state.seek(-3.), Some(Control::Seek(0)));
        let mut unknown = PlayerSnapshot::default();
        assert_eq!(unknown.seek(10.), None);
    }

    #[test]
    fn a_queue_row_acts_only_while_it_still_holds_its_track() {
        let state = queue_state();
        assert_eq!(state.play_at(3, "d"), Some(Control::PlayAt(3)));
        assert_eq!(state.remove_at(0, "a"), Some(Control::Remove(0)));
        for (index, id) in [(3, "a"), (9, "d"), (1, "b")] {
            assert_eq!(state.play_at(index, id), None, "{index} {id}");
            assert_eq!(state.remove_at(index, id), None, "{index} {id}");
        }
    }

    #[test]
    fn covers_are_wanted_nearest_first_and_once() {
        let state = queue_state();
        assert_eq!(
            state.covers(10),
            [
                "https://img.test/b.jpg",
                "http://img.test/d.webp",
                "https://img.test/a.jpg"
            ]
        );
        assert_eq!(state.covers(1), ["https://img.test/b.jpg"]);
    }

    #[test]
    fn encodes_seek_and_the_queue_controls() {
        let sent = |control: Control| {
            serde_json::from_str::<Value>(&control.encode()).expect("a JSON command")
        };
        let command = |action: Value| json!({"type": "command", "action": action});
        assert_eq!(
            sent(Control::Seek(95)),
            command(json!({"category": "SEEK", "position": 95}))
        );
        assert_eq!(
            sent(Control::PlayAt(2)),
            command(json!({"category": "SET_QUEUE_POSITION", "position": 2}))
        );
        assert_eq!(
            sent(Control::Remove(3)),
            command(json!({"category": "REMOVE_FROM_QUEUE", "index": 3}))
        );
    }

    const RESULTS: &str = r#"{"type":"search-results","results":[{"type":"song","data":{"videoId":"s1","title":"One","artists":[{"name":"A"}],"duration":200,"thumbnail":"https://img.test/1.jpg","album":{"name":"X"}}},{"type":"artist","data":{"name":"A"}},{"type":"song","data":{"title":"no id"}},{"type":"song","data":{"videoId":"s2","title":"Two","thumbnail":"file:///x"}}]}"#;

    fn found() -> Vec<Found> {
        match parse(RESULTS) {
            Some(Message::Results(None, found)) => found,
            other => panic!("not results: {other:?}"),
        }
    }

    #[test]
    fn reads_the_songs_a_search_found() {
        let found = found();
        let ids: Vec<_> = found.iter().map(|f| f.track.id.as_str()).collect();
        assert_eq!(ids, ["s1", "s2"]);
        assert_eq!(found[0].track.title, "One");
        assert_eq!(found[0].track.artist_line(), "A");
        assert_eq!(found[0].duration, Some(200));
        assert_eq!(
            found[0].track.thumbnail.as_deref(),
            Some("https://img.test/1.jpg")
        );
        assert_eq!(
            (found[1].duration, &found[1].track.thumbnail),
            (None, &None)
        );
    }

    #[test]
    fn a_search_loads_until_answered_and_closes_when_cleared() {
        let mut search = Search::default();
        assert_eq!(search.view(), Searching::Closed);
        assert_eq!(search.begin("   "), None);
        let (_, control) = search.begin("  lo fi ").unwrap();
        assert_eq!(control, Control::Search("lo fi".into()));
        assert_eq!(search.view(), Searching::Loading);
        assert!(search.answer(None, found()));
        assert_eq!(search.view(), Searching::Results(&found()));
        // Another client's search says nothing about this one.
        assert!(!search.answer(None, Vec::new()));
        search.clear();
        assert_eq!(search.view(), Searching::Closed);
        assert!(!search.answer(None, found()));
        assert_eq!(search.view(), Searching::Closed);
        search.begin("x").unwrap();
        search.answer(None, Vec::new());
        assert_eq!(search.view(), Searching::Results(&[]));
    }

    #[test]
    fn a_late_reply_does_not_cost_the_newer_search_its_results() {
        let mut search = Search::default();
        let (first, _) = search.begin("a").unwrap();
        assert!(search.expire(first));
        search.begin("b").unwrap();
        // The late reply can't be told from b's: it shows until b's comes.
        assert!(search.answer(None, Vec::new()));
        assert!(search.answer(None, found()));
        assert_eq!(search.view(), Searching::Results(&found()));
        assert!(!search.answer(None, Vec::new()));

        // Late, with no newer search: not shown, and nothing is owed.
        let (third, _) = search.begin("c").unwrap();
        assert!(search.expire(third));
        assert!(!search.answer(None, found()));
        assert_eq!(search.view(), Searching::Failed);
        search.begin("d").unwrap();
        assert!(search.answer(None, found()));
        assert!(!search.answer(None, Vec::new()));
        assert_eq!(search.view(), Searching::Results(&found()));
    }

    #[test]
    fn a_labelled_reply_is_taken_only_for_the_newest_search() {
        let labelled = r#"{"type":"search-results","query":"a","results":[]}"#;
        assert_eq!(
            parse(labelled),
            Some(Message::Results(Some("a".into()), Vec::new()))
        );
        let newer_first = [("b", found()), ("a", Vec::new())];
        let older_first = [("a", Vec::new()), ("b", found())];
        for replies in [newer_first, older_first] {
            let mut search = Search::default();
            let (first, _) = search.begin("a").unwrap();
            assert!(search.expire(first));
            search.begin("b").unwrap();
            for (query, results) in replies {
                assert_eq!(search.answer(Some(query), results), query == "b");
            }
            assert_eq!(search.view(), Searching::Results(&found()));
        }

        // Nothing is counted: another client's search leaves it loading, and
        // the newest one's reply is taken even after its timeout.
        let mut search = Search::default();
        let (run, _) = search.begin(" c ").unwrap();
        assert!(!search.answer(Some("x"), Vec::new()));
        assert_eq!(search.view(), Searching::Loading);
        assert!(search.expire(run));
        assert!(search.answer(Some("c"), found()));
        assert_eq!(search.view(), Searching::Results(&found()));
        search.clear();
        assert!(!search.answer(Some("c"), found()));
        assert_eq!(search.view(), Searching::Closed);
    }

    #[test]
    fn a_cleared_address_is_the_default_whatever_was_saved_meanwhile() {
        let shown = Settings::default();
        let saved = Settings {
            url: "ws://127.0.0.1:9999/ws".into(),
            ..shown.clone()
        };
        let typed = Settings {
            url: String::new(),
            ..shown.clone()
        };
        assert_eq!(saved.with_edits(&shown, &typed).url, DEFAULT_URL);
        assert_eq!(saved.with_edits(&shown, &shown).url, saved.url);
    }

    #[test]
    fn an_older_labelled_reply_consumes_its_search_without_showing() {
        let mut search = Search::default();
        search.begin("a").unwrap();
        search.begin("b").unwrap();
        // Another client's search consumes nothing of ours.
        assert!(!search.answer(Some("x"), Vec::new()));
        assert!(!search.answer(Some("a"), Vec::new()));
        assert_eq!(search.view(), Searching::Loading);
        assert!(search.answer(None, found()));
        assert_eq!(search.view(), Searching::Results(&found()));

        // The newer one answered first: the older one's reply completes it.
        search.begin("c").unwrap();
        search.begin("d").unwrap();
        assert!(!search.answer(Some("x"), Vec::new()));
        assert!(search.answer(Some("d"), found()));
        assert!(!search.answer(Some("c"), Vec::new()));
        assert_eq!(search.view(), Searching::Results(&found()));

        // An expired search answered by its label is owed no more.
        let (run, _) = search.begin("e").unwrap();
        assert!(search.expire(run));
        search.begin("f").unwrap();
        assert!(!search.answer(Some("e"), Vec::new()));
        assert!(search.answer(None, found()));
        assert!(!search.answer(None, Vec::new()));
        assert_eq!(search.view(), Searching::Results(&found()));
    }

    #[test]
    fn an_older_searchs_answer_is_not_taken_for_the_newer_one() {
        let mut search = Search::default();
        let (old, _) = search.begin("a").unwrap();
        search.clear();
        let (new, _) = search.begin("b").unwrap();
        assert!(!search.answer(None, Vec::new()));
        assert_eq!(search.view(), Searching::Loading);
        assert!(!search.expire(old));
        assert!(search.answer(None, found()));
        assert_eq!(search.view(), Searching::Results(&found()));
        assert!(!search.expire(new));
    }

    #[test]
    fn a_search_nobody_answers_fails_or_shows_what_came() {
        let mut search = Search::default();
        let (run, _) = search.begin("a").unwrap();
        assert!(search.expire(run));
        assert_eq!(search.view(), Searching::Failed);
        // The next one starts clean.
        search.begin("b").unwrap();
        search.answer(None, found());
        assert_eq!(search.view(), Searching::Results(&found()));
        // The first of two never answered: the one answer is shown.
        search.begin("c").unwrap();
        let (run, _) = search.begin("d").unwrap();
        search.answer(None, Vec::new());
        assert!(search.expire(run));
        assert_eq!(search.view(), Searching::Results(&[]));
    }

    fn queue_update(state: &mut PlayerSnapshot, ids: &[&str], position: usize) {
        let queue: Vec<Value> = ids.iter().map(|id| json!({"videoId": id})).collect();
        let state_json = json!({"queue": queue, "queuePosition": position});
        let text = json!({"type": "state-update", "state": state_json});
        state.apply(update(&text.to_string()));
    }

    #[test]
    fn play_now_adds_then_moves_the_song_next_and_jumps_to_it() {
        let mut state = queue_state();
        let songs = found();
        let now = Instant::now();
        assert_eq!(state.play_now(&songs[0], now), Some(songs[0].enqueue()));
        // A queue that doesn't have it yet: wait.
        queue_update(&mut state, &["a", "b", "c"], 1);
        assert_eq!(state.finish_play_now(now), []);
        queue_update(&mut state, &["a", "b", "c", "s1"], 1);
        assert_eq!(
            state.finish_play_now(now),
            [Control::Move { from: 3, to: 2 }, Control::PlayAt(2)]
        );
        assert_eq!(state.finish_play_now(now), []);
    }

    #[test]
    fn play_now_waits_for_one_more_copy_and_jumps_in_place_when_it_can() {
        let songs = found();
        // Already queued once: the new copy is the one to play.
        let mut state = queue_state();
        queue_update(&mut state, &["s1", "b"], 1);
        let now = Instant::now();
        state.play_now(&songs[0], now);
        queue_update(&mut state, &["s1", "b"], 1);
        assert_eq!(state.finish_play_now(now), []);
        queue_update(&mut state, &["s1", "b", "s1"], 1);
        assert_eq!(state.finish_play_now(now), [Control::PlayAt(2)]);
        // Nothing loaded: play it where it landed.
        let mut idle = PlayerSnapshot::default();
        idle.play_now(&songs[0], now);
        queue_update(&mut idle, &["a", "s1"], 0);
        assert_eq!(idle.finish_play_now(now), [Control::PlayAt(1)]);
    }

    #[test]
    fn a_play_now_that_did_not_land_in_time_is_forgotten() {
        let songs = found();
        let start = Instant::now();
        let mut state = queue_state();
        state.play_now(&songs[0], start);
        // Autoplay or another client adds it later: no jump.
        queue_update(&mut state, &["a", "b", "c", "s1"], 1);
        assert_eq!(state.finish_play_now(start + ADD_TIMEOUT), []);
        // Just in time, it still counts.
        let mut state = queue_state();
        state.play_now(&songs[0], start);
        queue_update(&mut state, &["a", "b", "c", "s1"], 1);
        let late = start + ADD_TIMEOUT - Duration::from_millis(1);
        assert_eq!(state.finish_play_now(late).len(), 2);
    }

    #[test]
    fn a_song_being_added_is_not_added_twice() {
        let songs = found();
        let now = Instant::now();
        let enqueue = Some(songs[0].enqueue());
        // A double click on add, or on play now.
        let mut state = queue_state();
        assert_eq!(state.add(&songs[0], now), enqueue);
        assert_eq!(state.add(&songs[0], now), None);
        let mut state = queue_state();
        assert_eq!(state.play_now(&songs[0], now), enqueue);
        assert_eq!(state.play_now(&songs[0], now), None);
        assert_eq!(state.add(&songs[0], now), None);
        // Add, then play now: the one on its way is played.
        let mut state = queue_state();
        state.add(&songs[0], now);
        assert_eq!(state.play_now(&songs[0], now), None);
        queue_update(&mut state, &["a", "b", "c", "s1"], 1);
        assert_eq!(
            state.finish_play_now(now),
            [Control::Move { from: 3, to: 2 }, Control::PlayAt(2)]
        );
        // Once it landed, or after the timeout, it can be added again.
        assert_eq!(state.add(&songs[0], now), enqueue);
        assert_eq!(state.add(&songs[0], now + ADD_TIMEOUT), enqueue);
    }

    #[test]
    fn a_plain_add_is_not_jumped_to() {
        let songs = found();
        let now = Instant::now();
        let mut state = queue_state();
        state.add(&songs[0], now);
        queue_update(&mut state, &["a", "b", "c", "s1"], 1);
        assert_eq!(state.finish_play_now(now), []);
    }

    #[test]
    fn the_video_is_off_until_the_player_says_and_toggles() {
        let mut state = PlayerSnapshot::default();
        assert!(!state.video);
        assert_eq!(state.toggle_video(), Control::Video(true));
        assert!(state.apply(update(r#"{"type":"state-update","state":{"video":true}}"#)));
        assert!(state.video);
        assert_eq!(state.toggle_video(), Control::Video(false));
    }

    #[test]
    fn encodes_search_enqueue_move_and_video() {
        let sent = |control: Control| {
            serde_json::from_str::<Value>(&control.encode()).expect("a JSON message")
        };
        let command = |action: Value| json!({"type": "command", "action": action});
        assert_eq!(
            sent(Control::Search("lo fi".into())),
            json!({"type": "search-request", "query": "lo fi", "searchType": "songs"})
        );
        // The track goes back whole, fields ♪ doesn't read included.
        let track = json!({"videoId": "s1", "title": "One", "artists": [{"name": "A"}],
            "duration": 200, "thumbnail": "https://img.test/1.jpg", "album": {"name": "X"}});
        assert_eq!(
            sent(found()[0].enqueue()),
            command(json!({"category": "ADD_TO_QUEUE", "track": track}))
        );
        assert_eq!(
            sent(Control::Move { from: 3, to: 2 }),
            command(json!({"category": "MOVE_QUEUE_ITEM", "fromIndex": 3, "toIndex": 2}))
        );
        assert_eq!(
            sent(Control::Video(true)),
            command(json!({"category": "SET_VIDEO", "enabled": true}))
        );
    }
}
