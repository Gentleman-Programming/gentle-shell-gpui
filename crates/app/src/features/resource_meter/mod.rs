//! What Gentle Shell takes of this computer, in the title bar: CPU and memory
//! of the app, its server, its agents with all they run, and its terminals.
//! Off until it is turned on (Configuration › Appearance, `resourceMeter` in
//! the app's `settings.json`); one sampler for every window, off the UI
//! thread, which measures only while the figures are in sight. The rules (whose
//! a process is, the figures, what fits) are `gentle_core::resource_meter`.

use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gentle_core::resource_meter::{Fit, KEY, Setting};
use gpui_kit::*;

use crate::shared::themes;

mod bar;
mod sampler;
#[cfg(test)]
pub(crate) mod tests;

pub(crate) use bar::{Part, measure_left, probe, title_meter};
use sampler::{Sample, Sampler, Source};

/// How often it measures.
const EVERY: Duration = Duration::from_secs(5);
/// After the first reading, which has no CPU use yet.
const FIRST: Duration = Duration::from_secs(1);

pub(crate) struct ResourceMeter {
    /// Where the setting is kept; none in most tests.
    store: Option<PathBuf>,
    setting: Setting,
    /// What the title bar had room for when last drawn.
    room: Rc<bar::Room>,
    bar: Option<Entity<bar::Bar>>,
    /// Whether the window can be seen: not minimized nor, where the system
    /// tells, covered whole.
    seen: bool,
    /// The readings and their timer, while it measures.
    sampling: Option<Task<()>>,
    /// The sampler between two readings, and while the window isn't seen.
    sampler: Option<Sampler>,
    /// The last reading.
    now: Option<Sample>,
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
    let meter = cx.new(|_| ResourceMeter {
        store,
        setting,
        room: Rc::default(),
        bar: None,
        seen: true,
        sampling: None,
        sampler: None,
        now: None,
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

impl ResourceMeter {
    /// Measure while the figures or their icons are in sight. Without them it
    /// stops and forgets what was measured; with them in a window nobody
    /// sees, it only rests.
    fn follow(&mut self, cx: &mut Context<Self>) {
        if !self.setting.measures() || self.room.drawn() == Fit::Hidden {
            self.sampler = None;
            let measured = self.now.take().is_some();
            if self.sampling.take().is_some() || measured {
                cx.notify();
            }
            return;
        }
        if !self.seen {
            self.sampling = None;
            return;
        }
        if self.sampling.is_some() {
            return;
        }
        let sampler = self.sampler.take();
        let mut sampler = sampler.unwrap_or_else(|| Sampler::new(self.source()));
        sampler.resume();
        self.sampling = Some(cx.spawn(async move |this, cx| {
            loop {
                let reading = cx.background_executor().spawn(async move {
                    let sample = sampler.sample();
                    (sampler, sample)
                });
                let (back, sample) = reading.await;
                let wait = if sample.cpu_known { EVERY } else { FIRST };
                let measured = this.update(cx, |this, cx| {
                    this.sampler = Some(back);
                    this.measured(sample, cx);
                });
                if measured.is_err() {
                    return;
                }
                cx.background_executor().timer(wait).await;
                let Ok(Some(back)) = this.update(cx, |this, _| this.sampler.take()) else {
                    return;
                };
                sampler = back;
            }
        }));
    }

    #[cfg(not(test))]
    fn source(&self) -> Source {
        Source::default()
    }

    #[cfg(test)]
    fn source(&self) -> Source {
        self.told.clone().map_or_else(Source::default, Source::Told)
    }

    fn measured(&mut self, sample: Sample, cx: &mut Context<Self>) {
        // After a rest, the last figures stay until there is a CPU use.
        if !sample.cpu_known && self.now.is_some() {
            return;
        }
        let before = bar::Figures::new(self, cx);
        self.now = Some(sample);
        // The bar isn't drawn again for the same figures.
        if bar::Figures::new(self, cx) != before {
            cx.notify();
        }
    }
}
