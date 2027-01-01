//! ♪ with an external player as its source: the saved choice (the `music`
//! key of the app's `settings.json`), the connection while it is chosen and
//! what the player says. The protocol and the state are
//! `gentle_core::external_player`; the socket is [`super::external`].

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gentle_core::external_player::{
    Control, Found, Message, PlayerSnapshot, SETTINGS_KEY, Search, Searching, Settings, Source,
    StartFailure, Track, UrlError, connect_url,
};
use gpui_kit::*;

use super::{Music, MusicChanged, VOLUME_SETTLE, builtin, covers, external, start};
use crate::shared::{language, themes};

/// The chosen source, shared by every window.
pub struct Chosen(Settings);

impl Global for Chosen {}

/// Set while no source was ever chosen: it is then the default of where
/// agents run now, which can change while the app runs.
struct Unchosen;

impl Global for Unchosen {}

fn saved_value() -> Option<serde_json::Value> {
    themes::store_path().and_then(|path| themes::read_key(&path, SETTINGS_KEY))
}

fn load() -> Settings {
    Settings::from_json(saved_value().as_ref(), default_source())
}

/// The source when the user never chose one.
fn default_source() -> Source {
    let backend = crate::features::backend::saved() != gentle_core::backend::Backend::Local;
    Source::default_for(std::env::consts::OS, backend)
}

pub fn settings(cx: &App) -> Settings {
    let Some(chosen) = cx.try_global::<Chosen>() else {
        return load();
    };
    let mut settings = chosen.0.clone();
    if cx.has_global::<Unchosen>() {
        settings.source = default_source();
    }
    settings
}

/// Keep the saved choice in memory.
fn remember(cx: &mut App) {
    if !cx.has_global::<Chosen>() {
        let value = saved_value();
        let value = value.as_ref();
        // No source of its own: it reads as whatever the default is.
        if Settings::from_json(value, Source::BuiltIn).source
            != Settings::from_json(value, Source::GentleStream).source
        {
            cx.set_global(Unchosen);
        }
        cx.set_global(Chosen(Settings::from_json(value, default_source())));
    }
}

/// Save the choice; every window's ♪ follows it.
pub fn set_settings(settings: Settings, cx: &mut App) {
    // Before writing: without a saved choice in memory, this reads the file.
    let old = self::settings(cx);
    if let Some(path) = themes::store_path()
        && let Err(error) = themes::write_key(&path, SETTINGS_KEY, settings.to_json())
    {
        eprintln!("gentle-shell-gpui: could not save the music source: {error}");
    }
    if old.start_command != settings.start_command {
        start::forget(cx);
    }
    if old.url != settings.url {
        start::unheard(cx);
    }
    if cx.has_global::<Unchosen>() {
        cx.remove_global::<Unchosen>();
    }
    cx.set_global(Chosen(settings));
}

/// The user picked `source`.
pub fn choose_source(source: Source, cx: &mut App) {
    let saved = settings(cx);
    // Saved even when it is the default shown: it then stays.
    set_settings(Settings { source, ..saved }, cx);
}

/// The queue's covers fetched at most, the ones nearest the current piece.
const QUEUE_COVERS: usize = 100;

/// Why there is no connection.
#[derive(Clone, Debug, PartialEq)]
enum Problem {
    Address(UrlError),
    Unreachable,
    Refused(String),
}

/// The catalog key that says why an address is refused.
pub fn address_problem(error: UrlError) -> &'static str {
    match error {
        UrlError::NotWebSocket => "music.external.problem.not_websocket",
        UrlError::Invalid => "music.external.problem.invalid_address",
        UrlError::NotLoopback => "music.external.problem.not_loopback",
    }
}

pub(super) struct Remote {
    settings: Settings,
    /// `None`: the address can't be used.
    client: Option<external::Client>,
    snapshot: PlayerSnapshot,
    connected: bool,
    problem: Option<Problem>,
    /// The player's last reported failure.
    failure: Option<String>,
    covers: covers::Covers,
    search: Search,
    /// The found songs added to the queue since the search.
    added: HashSet<String>,
    /// Ends a search nobody answers.
    search_timeout: Task<()>,
    /// Shows the volume received while the slider was settling.
    volume_sync: Task<()>,
    _events: Task<()>,
}

impl Remote {
    pub(super) fn source(&self) -> Source {
        self.settings.source
    }

    pub(super) fn connected(&self) -> bool {
        self.connected
    }

    pub(super) fn playing(&self) -> bool {
        self.connected && self.snapshot.playing
    }

    pub(super) fn track(&self) -> Option<&Track> {
        self.snapshot.track.as_ref()
    }

    pub(super) fn snapshot(&self) -> &PlayerSnapshot {
        &self.snapshot
    }

    /// A cover already on disk.
    pub(super) fn cover(&self, url: Option<&str>) -> Option<Arc<Path>> {
        self.covers.get(url)
    }

    pub(super) fn searching(&self) -> Searching<'_> {
        self.search.view()
    }

    /// Ask for `query`'s songs; the search's number, `None` for a blank one.
    pub(super) fn search(&mut self, query: &str) -> Option<u64> {
        let (run, request) = self.search.begin(query)?;
        self.added.clear();
        self.send(request);
        Some(run)
    }

    pub(super) fn wait_for_search(&mut self, timeout: Task<()>) {
        self.search_timeout = timeout;
    }

    pub(super) fn search_expired(&mut self, run: u64) -> bool {
        self.search.expire(run)
    }

    pub(super) fn close_search(&mut self) {
        self.search.clear();
    }

    /// Whether the found song `id` was added to the queue.
    pub(super) fn added(&self, id: &str) -> bool {
        self.added.contains(id)
    }

    /// The result at `index`, if it is still the song `id`.
    fn found(&self, index: usize, id: &str) -> Option<Found> {
        let Searching::Results(found) = self.search.view() else {
            return None;
        };
        found.get(index).filter(|f| f.track.id == id).cloned()
    }

    pub(super) fn play_result(&mut self, index: usize, id: &str) {
        if let Some(found) = self.found(index, id)
            && let Some(control) = self.snapshot.play_now(&found, Instant::now())
        {
            self.send(control);
        }
    }

    pub(super) fn add_result(&mut self, index: usize, id: &str) {
        if let Some(found) = self.found(index, id) {
            // `None`: already on its way, so it counts as added too.
            if let Some(control) = self.snapshot.add(&found, Instant::now()) {
                self.send(control);
            }
            self.added.insert(found.track.id);
        }
    }

    /// The start command is running and the player hasn't answered yet.
    pub(super) fn starting(&self, cx: &App) -> bool {
        !self.connected
            && self.client.is_some()
            && cx
                .try_global::<start::Starting>()
                .is_some_and(|starting| starting.0.running())
    }

    /// What went wrong, to show under the controls.
    pub(super) fn note(&self, cx: &App) -> Option<String> {
        if self.starting(cx) {
            return None;
        }
        // A start that failed says more than "can't reach".
        if let Some(Problem::Unreachable) = &self.problem
            && let Some(failure) = cx
                .try_global::<start::Starting>()
                .and_then(|starting| starting.0.failure())
        {
            let (key, detail) = match failure {
                StartFailure::Exit(code) => ("music.external.problem.start_exit", code.to_string()),
                StartFailure::Other(error) => {
                    ("music.external.problem.start_failed", error.clone())
                }
            };
            return Some(format!("{} {detail}", language::text(cx, key)));
        }
        match &self.problem {
            Some(Problem::Address(error)) => Some(language::text(cx, address_problem(*error))),
            // The app runs that one: it is connecting, or says why not itself.
            Some(Problem::Unreachable) if self.settings.source == Source::BuiltIn => None,
            Some(Problem::Unreachable) => Some(format!(
                "{} {}",
                language::text(cx, "music.external.problem.unreachable"),
                self.settings.url
            )),
            Some(Problem::Refused(reason)) => Some(format!(
                "{} {reason}",
                language::text(cx, "music.external.problem.refused")
            )),
            None => self.failure.clone().or_else(|| self.snapshot.error.clone()),
        }
    }

    fn send(&self, control: Control) {
        if let Some(client) = &self.client {
            client.send(control);
        }
    }

    /// The connection is gone; `true` when that is news.
    fn lose(&mut self, problem: Problem) -> bool {
        let news = self.connected || self.problem.as_ref() != Some(&problem);
        self.connected = false;
        self.snapshot = PlayerSnapshot::default();
        self.failure = None;
        self.search = Search::default();
        self.added.clear();
        self.search_timeout = Task::ready(());
        self.problem = Some(problem);
        news
    }
}

impl Music {
    /// Where agents run changed the default source: follow it. gentle-stream
    /// isn't stopped, since it ran where agents no longer do.
    pub(super) fn follow_default(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if cx.has_global::<Unchosen>() && settings(cx).source != self.source() {
            self.follow_source(window, cx);
            // Whether gentle-stream is there was looked up for the old place.
            if self.external.is_none() {
                self.refresh(cx);
            }
        }
    }

    /// Connect to the external player, or drop the connection, as chosen.
    pub(super) fn follow_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        remember(cx);
        let mut settings = settings(cx);
        match settings.source {
            // Its address is the one it took; it asks for no token or command.
            Source::BuiltIn => {
                settings = Settings {
                    source: Source::BuiltIn,
                    url: builtin::url(cx).unwrap_or_default(),
                    ..Settings::default()
                };
            }
            Source::GentleStream | Source::External => builtin::stop(cx),
        }
        if settings.source == Source::GentleStream {
            if self.external.take().is_none() {
                return;
            }
        } else if self
            .external
            .as_ref()
            .is_some_and(|external| external.settings == settings)
        {
            return;
        } else {
            self.external = Some(connect(settings, window, cx));
        }
        cx.emit(MusicChanged);
        cx.notify();
    }

    /// The popover opens: try again now, run the start command if the
    /// player isn't there, and show the player's volume.
    pub(super) fn open_external(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(external) = &self.external else {
            return;
        };
        if external.settings.source == Source::BuiltIn {
            builtin::open(cx);
        }
        // Nothing starts for an address that can't be used.
        if let Some(client) = &external.client {
            if !external.connected {
                client.retry();
            }
            let refused = matches!(external.problem, Some(Problem::Refused(_)));
            start::open(
                &external.settings.start_command,
                external.connected,
                refused,
                cx,
            );
        }
        self.show_external_volume(window, cx);
        self.seeking = None;
        self.show_external_progress(window, cx);
        self.show_current_in_queue();
        self.fetch_covers(cx);
    }

    /// The start command began or ended: once it has, don't wait out the
    /// reconnection pause.
    pub(super) fn follow_start(&mut self, cx: &mut Context<Self>) {
        let Some(external) = &self.external else {
            return;
        };
        if !external.connected
            && !external.starting(cx)
            && let Some(client) = &external.client
        {
            client.retry();
        }
        cx.notify();
    }

    fn show_external_volume(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(volume) = self.external.as_ref().and_then(|e| e.snapshot.volume) else {
            return;
        };
        let settling = self
            .volume_touched
            .and_then(|at| VOLUME_SETTLE.checked_sub(at.elapsed()));
        if self.sliding {
            return;
        }
        if let Some(left) = settling {
            // A player that only sends changes won't say it again.
            let later = cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(left).await;
                let _ =
                    this.update_in(cx, |this, window, cx| this.show_external_volume(window, cx));
            });
            if let Some(external) = &mut self.external {
                external.volume_sync = later;
            }
            return;
        }
        let volume = volume as f32;
        self.volume
            .update(cx, |s, cx| s.set_value(volume, window, cx));
    }

    fn show_external_progress(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(external) = &self.external else {
            return;
        };
        let (elapsed, duration) = external.snapshot.clock();
        if self.seeking.is_none() && duration > 0 {
            self.seek.update(cx, |s, cx| {
                s.set_max(duration as f32, window, cx);
                s.set_value(elapsed as f32, window, cx);
            });
        }
    }

    fn show_current_in_queue(&self) {
        if let Some(external) = &self.external {
            self.queue_scroll
                .scroll_to_item(external.snapshot.position, ScrollStrategy::Top);
        }
    }

    /// Fetch the covers ♪ shows, while it is open.
    pub(super) fn fetch_covers(&mut self, cx: &mut Context<Self>) {
        if !self.watching {
            return;
        }
        let Some(external) = &mut self.external else {
            return;
        };
        let now = Instant::now();
        let found = match external.search.view() {
            Searching::Results(found) => found,
            _ => &[],
        };
        // What is searched for is looked at first.
        let found = found.iter().filter_map(|f| f.track.thumbnail.as_deref());
        let queue = external.snapshot.covers(QUEUE_COVERS);
        external.covers.want(covers::wanted(found, queue), now);
        while let Some(url) = external.covers.next() {
            let owner = external.covers.owner();
            cx.spawn(async move |this, cx| {
                let job = url.clone();
                let fetched = cx
                    .background_executor()
                    .spawn(async move { covers::fetch(&job) })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    // A new connection has its own covers.
                    let retry = this.external.as_mut().and_then(|external| {
                        external.covers.finish(&owner, url, fetched, Instant::now())
                    });
                    if let Some(retry) = retry {
                        if let Some(wait) = retry {
                            this.fetch_covers_after(wait, cx);
                        }
                        this.fetch_covers(cx);
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    /// A failed cover is wanted again once its pause is over.
    fn fetch_covers_after(&self, wait: Duration, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, cx| this.fetch_covers(cx));
        })
        .detach();
    }

    pub(super) fn external_seek(&mut self, seconds: f32) {
        if let Some(external) = &mut self.external
            && let Some(control) = external.snapshot.seek(f64::from(seconds))
        {
            external.send(control);
        }
    }

    pub(super) fn external_play_at(&mut self, index: usize, id: &str) {
        if let Some(external) = &self.external
            && let Some(control) = external.snapshot.play_at(index, id)
        {
            external.send(control);
        }
    }

    pub(super) fn external_remove_at(&mut self, index: usize, id: &str) {
        if let Some(external) = &self.external
            && let Some(control) = external.snapshot.remove_at(index, id)
        {
            external.send(control);
        }
    }

    fn on_external(&mut self, event: external::Event, window: &mut Window, cx: &mut Context<Self>) {
        let was_playing = self.playing();
        let Some(external) = &mut self.external else {
            return;
        };
        let mut volume = false;
        // The start command is the external player's: what the built-in one
        // does is no news of it.
        let startable = external.settings.source == Source::External;
        let before = (external.snapshot.clock(), external.snapshot.position);
        let changed = match event {
            external::Event::Connected => {
                external.connected = true;
                external.problem = None;
                if startable {
                    start::answered(cx);
                }
                true
            }
            external::Event::Message(Message::State(update)) => {
                if startable {
                    start::heard(cx);
                }
                volume = update.volume.is_some();
                if update.track.is_some() {
                    self.seeking = None;
                    external.failure = None;
                }
                let queued = update.queue.is_some();
                let changed = external.snapshot.apply(update);
                if queued {
                    for control in external.snapshot.finish_play_now(Instant::now()) {
                        external.send(control);
                    }
                }
                changed
            }
            external::Event::Message(Message::Results(query, found)) => {
                external.search.answer(query.as_deref(), found)
            }
            external::Event::Message(Message::Error(error) | Message::Refused(error)) => {
                external.failure = Some(error);
                true
            }
            external::Event::Unreachable => {
                if startable && external.connected {
                    start::lost(cx);
                }
                external.lose(Problem::Unreachable)
            }
            external::Event::Refused(reason) => {
                if startable {
                    start::answered(cx);
                }
                external.lose(Problem::Refused(reason))
            }
        };
        if volume {
            self.show_external_volume(window, cx);
        }
        let Some(external) = &self.external else {
            return;
        };
        // The progress is shown only while ♪ is open.
        let ticked = self.watching && external.snapshot.clock() != before.0;
        if external.snapshot.position != before.1 {
            self.show_current_in_queue();
        }
        if ticked {
            self.show_external_progress(window, cx);
        }
        if changed {
            self.fetch_covers(cx);
        }
        if was_playing != self.playing() {
            cx.emit(MusicChanged);
        }
        // Repeated failures to connect are not news.
        if changed || ticked {
            cx.notify();
        }
    }

    pub(super) fn external_toggle(&mut self) {
        if let Some(external) = &self.external {
            external.send(external.snapshot.toggle());
        }
    }

    pub(super) fn external_toggle_video(&self) {
        if let Some(external) = &self.external {
            external.send(external.snapshot.toggle_video());
        }
    }

    pub(super) fn external_next(&mut self) {
        if let Some(external) = &self.external {
            external.send(Control::Next);
        }
    }

    pub(super) fn external_previous(&mut self) {
        let Some(external) = &mut self.external else {
            return;
        };
        let control = external.snapshot.previous();
        let restarts = control == Control::Restart;
        external.send(control);
        if restarts {
            // A second press right away goes to the piece before.
            external.snapshot.progress = 0.;
        }
    }

    pub(super) fn set_external_volume(&mut self, percent: u32) {
        self.volume_touched = Some(Instant::now());
        if let Some(external) = &mut self.external
            && external.snapshot.volume != Some(percent)
        {
            external.snapshot.volume = Some(percent);
            external.send(Control::Volume(percent));
        }
    }

    /// `/gentle:music` with an external player: its controls; it has no mood.
    pub(super) fn run_external_command(&mut self, args: &str, cx: &mut Context<Self>) {
        let Some(external) = &mut self.external else {
            return;
        };
        external.failure = None;
        match args {
            "" | "status" => {}
            "next" => external.send(Control::Next),
            "play" => external.send(Control::Resume),
            "pause" | "stop" => external.send(Control::Pause),
            _ => external.failure = Some(language::text(cx, "music.external.no_mood")),
        }
        cx.notify();
    }
}

fn connect(settings: Settings, window: &mut Window, cx: &mut Context<Music>) -> Remote {
    let (tx, rx) = async_channel::unbounded();
    // The built-in player has no address until it runs.
    let waiting = settings.source == Source::BuiltIn && settings.url.is_empty();
    let (client, problem) = match connect_url(&settings.url, &settings.token) {
        _ if waiting => (None, None),
        Ok(url) => match external::Client::start(url, tx) {
            Ok(client) => (Some(client), None),
            Err(_) => (None, Some(Problem::Unreachable)),
        },
        Err(error) => (None, Some(Problem::Address(error))),
    };
    let events = cx.spawn_in(window, async move |this, cx| {
        while let Ok(event) = rx.recv().await {
            if this
                .update_in(cx, |this, window, cx| this.on_external(event, window, cx))
                .is_err()
            {
                return;
            }
        }
    });
    Remote {
        settings,
        client,
        snapshot: PlayerSnapshot::default(),
        connected: false,
        problem,
        failure: None,
        covers: covers::Covers::default(),
        search: Search::default(),
        added: HashSet::new(),
        search_timeout: Task::ready(()),
        volume_sync: Task::ready(()),
        _events: events,
    }
}

#[cfg(test)]
mod tests {
    use super::{Chosen, Music, VOLUME_SETTLE, builtin, external, start};
    use crate::features::music::title_button;
    use crate::features::setup::Fix;
    use crate::features::workspace::isolate_test_homes;
    use crate::shared::themes;
    use gentle_core::backend::Backend;
    use gentle_core::external_player::Needed;
    use gentle_core::external_player::{Settings, Source, parse};
    use gentle_core::music::MusicState;
    use gpui_kit::{
        AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _,
        TestAppContext, VisualTestContext, Window, WindowOptions, div, px, size,
    };
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    /// The title bar's end, with the player's button in it, as in the app.
    struct Bar(Entity<Music>);

    impl Render for Bar {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let button = title_button(&self.0, cx);
            div()
                .size_full()
                .flex()
                .justify_end()
                .items_start()
                .children(button)
        }
    }

    fn draw(cx: &mut VisualTestContext) {
        for _ in 0..3 {
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        }
    }

    /// Without a saved choice the default follows where agents run.
    #[gpui::test]
    fn an_unchosen_source_follows_where_agents_run(cx: &mut TestAppContext) {
        if isolate_test_homes(
            "features::music::remote::tests::an_unchosen_source_follows_where_agents_run",
        ) {
            return;
        }
        let local = Source::default_for(std::env::consts::OS, false);
        let backend = Source::default_for(std::env::consts::OS, true);
        cx.update(|cx| {
            super::remember(cx);
            assert_eq!(super::settings(cx).source, local);
            crate::features::backend::save(&Backend::Command {
                prefix: vec!["orb".into()],
            })
            .unwrap();
            assert_eq!(super::settings(cx).source, backend);
            // A choice made is kept.
            let chosen = Settings {
                source: local,
                ..Settings::default()
            };
            super::set_settings(chosen, cx);
            assert_eq!(super::settings(cx).source, local);
        });
    }

    /// The built-in player without its yt-dlp: ♪ says what is missing and
    /// offers to install it, inside the smallest window.
    #[gpui::test]
    fn a_missing_tool_is_offered_in_the_player(cx: &mut TestAppContext) {
        if isolate_test_homes(
            "features::music::remote::tests::a_missing_tool_is_offered_in_the_player",
        ) {
            return;
        }
        cx.update(|cx| {
            gpui_kit::init(cx);
            themes::init(cx);
            crate::features::browser::init(cx);
            cx.set_global(Chosen(Settings {
                source: Source::BuiltIn,
                ..Settings::default()
            }));
        });
        let made = Arc::new(Mutex::new(None));
        let make = made.clone();
        let opening = cx.update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, move |window, cx| {
                let music = cx.new(|cx| Music::new(window, cx));
                *make.lock().unwrap() = Some(music.clone());
                cx.new(|_| Bar(music))
            })
        });
        let (window, _) = cx.foreground_executor().block_test(opening).unwrap();
        let mut cx = VisualTestContext::from_window(window, cx);
        let cx = &mut cx;
        let music = made.lock().unwrap().take().unwrap();
        draw(cx);
        // Without `set_open`: nothing of this computer is looked at.
        music.update(cx, |music, cx| {
            music.watching = true;
            let missing = vec![builtin::Missing {
                tool: Needed::YtDlp,
                fix: Fix::Auto,
            }];
            let error = None;
            builtin::set_state(builtin::State::Missing { missing, error }, cx);
            cx.notify();
        });
        cx.simulate_resize(size(px(720.), px(480.)));
        draw(cx);
        let install = cx
            .debug_bounds("music-builtin-install")
            .expect("the install button");
        assert!(install.bottom() <= px(480.), "{install:?}");
        // It is the built-in one, with no connection until it runs.
        music.read_with(cx, |music, _| {
            let external = music.external.as_ref().expect("a player");
            assert!(external.client.is_none() && external.problem.is_none());
        });
    }

    /// Picking the source already selected still makes it the user's choice.
    #[gpui::test]
    fn picking_the_default_source_keeps_it(cx: &mut TestAppContext) {
        if isolate_test_homes("features::music::remote::tests::picking_the_default_source_keeps_it")
        {
            return;
        }
        cx.update(|cx| {
            super::remember(cx);
            let shown = super::settings(cx).source;
            super::choose_source(shown, cx);
            assert!(!cx.has_global::<super::Unchosen>());
            crate::features::backend::save(&Backend::Command {
                prefix: vec!["orb".into()],
            })
            .unwrap();
            assert_eq!(super::settings(cx).source, shown);
        });
    }

    /// ♪ in a window, with `settings` chosen.
    fn player(settings: Settings, cx: &mut TestAppContext) -> (Entity<Music>, VisualTestContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            themes::init(cx);
            crate::features::browser::init(cx);
            cx.set_global(Chosen(settings));
        });
        let made = Arc::new(Mutex::new(None));
        let make = made.clone();
        let opening = cx.update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, move |window, cx| {
                let music = cx.new(|cx| Music::new(window, cx));
                *make.lock().unwrap() = Some(music.clone());
                cx.new(|_| Bar(music))
            })
        });
        let (window, _) = cx.foreground_executor().block_test(opening).unwrap();
        let mut cx = VisualTestContext::from_window(window, cx);
        let music = made.lock().unwrap().take().unwrap();
        draw(&mut cx);
        (music, cx)
    }

    fn external_player() -> Settings {
        Settings {
            source: Source::External,
            url: "ws://127.0.0.1:9/ws".into(),
            ..Settings::default()
        }
    }

    fn says(music: &mut Music, state: &str, window: &mut Window, cx: &mut Context<Music>) {
        let message = format!(r#"{{"type":"state-update","state":{state}}}"#);
        let message = parse(&message).expect("a state");
        music.on_external(external::Event::Message(message), window, cx);
    }

    fn slider(music: &Entity<Music>, cx: &mut VisualTestContext) -> f32 {
        music.read_with(cx, |music, cx| music.volume.read(cx).value().start())
    }

    /// A poll answered after the switch.
    #[gpui::test]
    fn a_late_gentle_stream_answer_leaves_the_external_volume(cx: &mut TestAppContext) {
        if isolate_test_homes(
            "features::music::remote::tests::a_late_gentle_stream_answer_leaves_the_external_volume",
        ) {
            return;
        }
        let (music, mut cx) = player(external_player(), cx);
        music.update_in(&mut cx, |music, window, cx| {
            says(music, r#"{"volume":30}"#, window, cx);
            let late = MusicState {
                volume: 0.9,
                ..MusicState::default()
            };
            music.apply(Ok(Some(late)), window, cx);
        });
        assert_eq!(slider(&music, &mut cx), 30.);
    }

    /// Another client's change just after this window's shows once the
    /// slider settles, with nothing more from the player.
    #[gpui::test]
    fn a_volume_received_while_settling_shows_afterwards(cx: &mut TestAppContext) {
        if isolate_test_homes(
            "features::music::remote::tests::a_volume_received_while_settling_shows_afterwards",
        ) {
            return;
        }
        let (music, mut cx) = player(external_player(), cx);
        let left = Duration::from_millis(500);
        music.update_in(&mut cx, |music, window, cx| {
            let before = music.volume.read(cx).value().start();
            music.volume_touched = Some(Instant::now() - (VOLUME_SETTLE - left));
            says(music, r#"{"volume":30}"#, window, cx);
            assert_eq!(music.volume.read(cx).value().start(), before);
        });
        std::thread::sleep(left);
        cx.executor().advance_clock(VOLUME_SETTLE);
        cx.run_until_parked();
        assert_eq!(slider(&music, &mut cx), 30.);
    }

    /// What the built-in player says is no news of the external one, whose
    /// start command must still run.
    #[gpui::test]
    fn the_built_in_player_is_not_the_external_one(cx: &mut TestAppContext) {
        if isolate_test_homes(
            "features::music::remote::tests::the_built_in_player_is_not_the_external_one",
        ) {
            return;
        }
        let built_in = Settings {
            source: Source::BuiltIn,
            ..Settings::default()
        };
        let (music, mut cx) = player(built_in, cx);
        music.update_in(&mut cx, |music, window, cx| {
            music.on_external(external::Event::Connected, window, cx);
            says(music, r#"{"isPlaying":true}"#, window, cx);
        });
        cx.update(|_, cx| {
            start::open("exit 0", false, false, cx);
            let starting = cx.try_global::<start::Starting>();
            assert!(starting.is_some_and(|starting| starting.0.running()));
        });
    }

    /// As with gentle-stream: the island never goes past the window, and what
    /// doesn't fit scrolls.
    #[gpui::test]
    fn an_external_player_fits_a_short_window(cx: &mut TestAppContext) {
        if isolate_test_homes(
            "features::music::remote::tests::an_external_player_fits_a_short_window",
        ) {
            return;
        }
        cx.update(|cx| {
            gpui_kit::init(cx);
            themes::init(cx);
            crate::features::browser::init(cx);
            cx.set_global(Chosen(Settings {
                source: Source::External,
                url: "ws://127.0.0.1:9/ws".into(),
                ..Settings::default()
            }));
        });
        // As the app opens its windows, so the interface size applies.
        let made = Arc::new(Mutex::new(None));
        let make = made.clone();
        let opening = cx.update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, move |window, cx| {
                let music = cx.new(|cx| Music::new(window, cx));
                *make.lock().unwrap() = Some(music.clone());
                cx.new(|_| Bar(music))
            })
        });
        let (window, _) = cx.foreground_executor().block_test(opening).unwrap();
        let mut cx = VisualTestContext::from_window(window, cx);
        let cx = &mut cx;
        let music = made.lock().unwrap().take().unwrap();
        draw(cx);
        music.update_in(cx, |music, window, cx| {
            music.set_open(true, window, cx);
            let queue: Vec<String> = (0..12)
                .map(|at| format!(r#"{{"videoId":"v{at}","title":"Song {at}"}}"#))
                .collect();
            let state = format!(
                r#"{{"type":"state-update","state":{{"isPlaying":true,"queue":[{}],
                "queuePosition":0,"currentTrack":{{"videoId":"v0","title":"Song 0"}},
                "duration":200,"progress":10}}}}"#,
                queue.join(",")
            );
            music.on_external(external::Event::Connected, window, cx);
            let message = parse(&state).expect("a state");
            music.on_external(external::Event::Message(message), window, cx);
        });
        for scale in [0.8, 1., 1.5] {
            cx.update(|_, cx| {
                gpui_kit::component::Theme::global_mut(cx).font_size = px(16. * scale)
            });
            // The smallest window the app allows.
            cx.simulate_resize(size(px(720.), px(480.)));
            draw(cx);
            let player = cx.debug_bounds("music-player").expect("the player");
            assert!(player.bottom() <= px(480.), "{scale}: {player:?}");
        }
    }
}
