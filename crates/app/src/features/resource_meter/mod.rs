//! What Gentle Shell takes of this computer, in the title bar: CPU and memory
//! of the app, its server, its agents with all they run, and its terminals.
//! A press opens the detail, which also goes in a window of its own. Off
//! until it is turned on (Configuration › Appearance, `resourceMeter` in the
//! app's `settings.json`); one sampler for every window, off the UI thread,
//! which measures only while somebody looks. The rules (whose a process is,
//! the figures, what fits) are `gentle_core::resource_meter`.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gentle_core::resource_meter::{Fit, History, KEY, Known, Owner, Setting};
use gpui_kit::*;

use crate::features::workspace::{SessionKey, Workspace};
use crate::shared::pane::PaneId;
use crate::shared::{themes, ui};

mod bar;
mod detail;
mod sampler;
#[cfg(test)]
pub(crate) mod tests;
mod window;

pub(crate) use bar::{Part, measure_left, probe, title_meter};
use sampler::{Computer, Sample, Sampler, Source};

/// How often it measures with only the figures of the bar in sight, and with
/// the detail or its window open.
const WITH_BAR: Duration = Duration::from_secs(5);
const WITH_DETAIL: Duration = Duration::from_secs(2);
/// After the first reading, which has no CPU use yet.
const FIRST: Duration = Duration::from_secs(1);

/// The detail's popover, among those native web views step aside for.
const POPOVER: &str = "resource-meter";

/// Something of the app with processes of its own, and where a press on its
/// row goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PlaceKey {
    Session(SessionKey),
    Terminal(PaneId),
    FloatingTerminal,
}

/// A conversation or a terminal of this computer, as its row names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Place {
    pub key: PlaceKey,
    /// How its processes are told.
    pub known: Known,
    pub title: String,
    /// Its workspace, and what tells it from another.
    pub about: Vec<String>,
}

/// All there are now; those with no process take no row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Places {
    pub known: Vec<Place>,
    /// This computer's server is one that doesn't say which process each of
    /// its agents is.
    pub unnamed: bool,
}

/// Whose a row of the detail is.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Whose {
    Place(Place),
    Agents,
    App,
    Server,
    Left,
}

struct NamedRow {
    whose: Whose,
    cpu: f32,
    memory: u64,
}

/// The last reading.
struct Now {
    /// Share of all the cores, once two readings tell it.
    cpu: Option<f32>,
    memory: u64,
    rows: Vec<NamedRow>,
    computer: Computer,
}

/// The sampler's timer, and how often it runs.
struct Sampling {
    every: Duration,
    _task: Task<()>,
}

pub(crate) struct ResourceMeter {
    /// Where the setting is kept; none in most tests.
    store: Option<PathBuf>,
    setting: Setting,
    workspace: WeakEntity<Workspace>,
    /// What the title bar had room for when last drawn.
    room: Rc<bar::Room>,
    bar: Option<Entity<bar::Bar>>,
    /// Whether the main window can be seen: not minimized nor, where the
    /// system tells, covered whole.
    seen: bool,
    /// The detail is open under the figures.
    open: bool,
    /// The detail's own window, and whether it can be seen.
    window: Option<AnyWindowHandle>,
    window_seen: bool,
    /// It didn't measure for a while, since nobody saw the figures.
    rested: bool,
    sampler: Option<Arc<Mutex<Sampler>>>,
    sampling: Option<Sampling>,
    now: Option<Now>,
    history: History,
    /// What the history counts from.
    epoch: Instant,
    /// Where a test's sampler reads.
    #[cfg(test)]
    told: Option<tests::Told>,
}

struct Shared(Entity<ResourceMeter>);

impl Global for Shared {}

/// Read the saved setting.
pub fn init(cx: &mut App) {
    load(themes::store_path(), cx);
}

fn load(store: Option<PathBuf>, cx: &mut App) {
    let saved = (store.as_ref()).and_then(|path| themes::read_key(path, KEY));
    let setting = Setting::from_json(saved.as_ref());
    let meter = cx.new(|cx| ResourceMeter {
        store,
        setting,
        workspace: WeakEntity::new_invalid(),
        room: Rc::default(),
        bar: None,
        seen: true,
        open: false,
        window: None,
        window_seen: true,
        rested: false,
        sampler: None,
        sampling: None,
        now: None,
        history: History::default(),
        epoch: cx.background_executor().now(),
        #[cfg(test)]
        told: None,
    });
    cx.set_global(Shared(meter));
}

fn get(cx: &App) -> Option<Entity<ResourceMeter>> {
    cx.try_global::<Shared>().map(|shared| shared.0.clone())
}

/// What the bar is set to show.
pub fn setting(cx: &App) -> Setting {
    get(cx).map_or_else(Setting::default, |meter| meter.read(cx).setting)
}

/// Choose and save what the bar shows; every window draws it at once.
/// Written before anything else, so two writes can't land out of order.
pub fn set(setting: Setting, cx: &mut App) {
    let Some(meter) = get(cx) else {
        return;
    };
    meter.update(cx, |meter, cx| {
        meter.setting = setting;
        if let Some(path) = &meter.store
            && let Err(err) = themes::write_key(path, KEY, setting.to_json())
        {
            eprintln!("gentle-shell-gpui: could not save the CPU and memory meter: {err}");
        }
        meter.follow(cx);
        cx.notify();
    });
    cx.refresh_windows();
}

/// The detail opened or closed under the figures.
fn set_open(open: bool, window: &mut Window, cx: &mut App) {
    let Some(meter) = get(cx) else {
        return;
    };
    meter.update(cx, |meter, cx| {
        if meter.open != open {
            meter.open = open;
            meter.follow(cx);
            cx.notify();
        }
    });
    crate::features::browser::popover_open(POPOVER, open, window, cx);
}

impl ResourceMeter {
    /// Whether the title bar has the figures or their icons.
    fn in_bar(&self) -> bool {
        self.setting.measures() && self.room.drawn() != Fit::Hidden
    }

    /// How often it has to measure for who looks; never with nobody, as when
    /// the windows with its figures are minimized or covered.
    fn every(&self) -> Option<Duration> {
        if self.window.is_some() && self.window_seen || self.open && self.seen {
            Some(WITH_DETAIL)
        } else if self.in_bar() && self.seen {
            Some(WITH_BAR)
        } else {
            None
        }
    }

    /// Measure as often as who looks needs, at once when that changed. With
    /// its figures nowhere, stop and forget what was measured; with them in
    /// windows nobody sees, only rest.
    fn follow(&mut self, cx: &mut Context<Self>) {
        if !(self.in_bar() || self.open || self.window.is_some()) {
            if self.sampler.take().is_some() {
                self.sampling = None;
                self.rested = false;
                self.now = None;
                self.history = History::default();
                cx.notify();
            }
            return;
        }
        let every = self.every();
        if every == self.sampling.as_ref().map(|sampling| sampling.every) {
            return;
        }
        let Some(every) = every else {
            self.sampling = None;
            self.rested = true;
            return;
        };
        let source = self.source();
        let sampler = self
            .sampler
            .get_or_insert_with(|| Arc::new(Mutex::new(Sampler::new(source))))
            .clone();
        let task = cx.spawn(async move |this, cx| {
            loop {
                let now = this.update(cx, |this, cx| (this.places(cx), this.rested));
                let Ok((places, rested)) = now else {
                    return;
                };
                let sampler = sampler.clone();
                let known = places.known.iter().map(|place| place.known.clone());
                let known = known.collect();
                let sample = cx
                    .background_executor()
                    .spawn(async move {
                        // Nothing a reading does leaves it half done.
                        let mut sampler = sampler.lock().unwrap_or_else(|held| held.into_inner());
                        if rested {
                            sampler.resume();
                        }
                        sampler.sample(known, places.unnamed)
                    })
                    .await;
                let wait = if sample.cpu_known { every } else { FIRST };
                let measured = |this: &mut Self, cx: &mut Context<Self>| {
                    this.measured(sample, places.known, cx)
                };
                if this.update(cx, measured).is_err() {
                    return;
                }
                cx.background_executor().timer(wait).await;
            }
        });
        self.sampling = Some(Sampling { every, _task: task });
    }

    #[cfg(not(test))]
    fn source(&self) -> Source {
        Source::default()
    }

    #[cfg(test)]
    fn source(&self) -> Source {
        self.told.clone().map_or_else(Source::default, Source::Told)
    }

    fn places(&self, cx: &App) -> Places {
        self.workspace
            .upgrade()
            .map(|workspace| workspace.read(cx).measured_places(cx))
            .unwrap_or_default()
    }

    fn measured(&mut self, sample: Sample, known: Vec<Place>, cx: &mut Context<Self>) {
        self.rested = false;
        // After a rest, the last figures stay until there is a CPU use.
        if !sample.cpu_known && self.now.is_some() {
            return;
        }
        let Sample {
            reading,
            cpu_known,
            computer,
        } = sample;
        let rows = reading.rows.into_iter().map(|row| NamedRow {
            whose: match row.owner {
                Owner::Known(place) => Whose::Place(known[place].clone()),
                Owner::Agents => Whose::Agents,
                Owner::App => Whose::App,
                Owner::Server => Whose::Server,
                Owner::Left => Whose::Left,
            },
            cpu: row.cpu,
            memory: row.memory,
        });
        let now = Now {
            cpu: cpu_known.then_some(reading.cpu),
            memory: reading.memory,
            rows: rows.collect(),
            computer,
        };
        // The first one says nothing of the CPU: the lines start at the next.
        if let Some(cpu) = now.cpu {
            let at = cx.background_executor().now();
            let at = at.saturating_duration_since(self.epoch);
            self.history.push(at, cpu, now.memory);
        }
        let before = bar::Figures::new(self, cx);
        self.now = Some(now);
        // Whoever reads this draws again: with only the bar in sight, not
        // for the same figures.
        let detailed = self.open || self.window.is_some();
        if detailed || bar::Figures::new(self, cx) != before {
            cx.notify();
        }
    }

    /// Go to the tab of `key`, in the main window; from the detail's own one
    /// that window comes forward.
    fn go_to(&self, key: PlaceKey, window: &Window, cx: &mut App) {
        let here = window.window_handle();
        let main = if ui::is_side_window(here.window_id(), cx) {
            ui::main_window(cx)
        } else {
            Some(here)
        };
        let (Some(main), workspace) = (main, self.workspace.clone()) else {
            return;
        };
        cx.defer(move |cx| {
            let _ = main.update(cx, |_, window, cx| {
                if main != here {
                    window.activate_window();
                }
                let _ = workspace.update(cx, |workspace, cx| {
                    workspace.show_measured(&key, window, cx)
                });
            });
        });
    }
}
